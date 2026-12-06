//! Candidate reconstruction for a scoped, synthetic SHFE long position snapshot.
use anyhow::{Context, Result, bail, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::PositionSide,
    identifiers::{AccountId, InstrumentId, PositionId},
    reports::PositionStatusReport,
    types::Quantity,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

fn text<'a>(row: &'a Value, field: &str) -> Result<&'a str> {
    row[field]
        .as_str()
        .with_context(|| format!("Missing {field}"))
}

fn count(row: &Value, field: &str) -> Result<u64> {
    row[field]
        .as_u64()
        .with_context(|| format!("Invalid {field}"))
}

fn stream<'a>(input: &'a Value, kind: &str, request: i32) -> Result<Vec<&'a Value>> {
    let fragments = input.as_array().context("MISSING_QUERY")?;
    let (terminal, prior) = fragments.split_last().context("INCOMPLETE_QUERY")?;
    ensure!(
        terminal["is_last"] == true && prior.iter().all(|r| r["is_last"] == false),
        "INCOMPLETE_QUERY"
    );
    ensure!(
        fragments.iter().all(|r| r["domain"] == "Trader"
            && r["kind"] == kind
            && r["request_id"] == request
            && r.get("error_id").is_some_and(|v| v.is_null() || *v == 0)
            && r.get("data").is_some()),
        "QUERY_ERROR_OR_WRONG_REQUEST"
    );
    Ok(fragments
        .iter()
        .filter_map(|r| (!r["data"].is_null()).then_some(&r["data"]))
        .collect())
}

fn check_scope(row: &Value, scope: &Value, hedge_field: &str) -> Result<()> {
    for key in [
        "account_alias",
        "ExchangeID",
        "InstrumentID",
        "TradingDay",
        "InvestUnitID",
    ] {
        ensure!(
            text(row, key)? == text(scope, key)?,
            "SCOPE_MISMATCH: {key}"
        );
    }
    ensure!(
        text(row, hedge_field)? == text(scope, "HedgeFlag")?,
        "SCOPE_MISMATCH: {hedge_field}"
    );
    Ok(())
}

#[derive(Default, PartialEq, Eq)]
struct Buckets {
    today: u64,
    yesterday: u64,
}

impl Buckets {
    fn add(&mut self, today: bool, volume: u64) -> Result<()> {
        let bucket = if today {
            &mut self.today
        } else {
            &mut self.yesterday
        };
        *bucket = bucket
            .checked_add(volume)
            .context("POSITION_VOLUME_OVERFLOW")?;
        Ok(())
    }
}

pub(crate) fn reconstruct(input: &Value, scope: &Value) -> Result<Value> {
    reconstruct_at(input, scope, (11, 15, 12), None)
}

fn reconstruct_at(
    input: &Value,
    scope: &Value,
    requests: (i32, i32, i32),
    ordinary_tts_lot: Option<&str>,
) -> Result<Value> {
    // Fixtures represent a scoped, quiescent window established independently of query terminators.
    ensure!(
        scope["ExchangeID"] == "SHFE" && scope["account_alias"] == "A",
        "UNSUPPORTED_SCOPE"
    );
    ensure!(input["coherent_cut"] == true, "SNAPSHOT_BOUNDARY_UNKNOWN");
    let trading_day = Date::strptime("%Y%m%d", text(scope, "TradingDay")?)?;
    let mut gross = Buckets::default();
    let mut counter_frozen = Buckets::default();
    let mut position_dates = [false; 2];
    for row in stream(&input["position"], "position", requests.0)? {
        check_scope(row, scope, "HedgeFlag")?;
        ensure!(row["PosiDirection"] == "2", "UNSUPPORTED_POSITION_SIDE");
        let date = match text(row, "PositionDate")? {
            "1" => 0,
            "2" => 1,
            _ => bail!("UNKNOWN_POSITION_DATE"),
        };
        ensure!(!position_dates[date], "DUPLICATE_POSITION_BUCKET");
        position_dates[date] = true;
        let position = count(row, "Position")?;
        let today = count(row, "TodayPosition")?;
        count(row, "YdPosition")?; // Preserved in the fixture as the start-of-day quantity.
        ensure!(
            today == if date == 0 { position } else { 0 },
            "INCONSISTENT_POSITION_DATE"
        );
        gross.add(date == 0, position)?;
        counter_frozen.add(date == 0, count(row, "ShortFrozen")?)?;
    }

    let mut detail = Buckets::default();
    let mut lots = BTreeSet::new();
    for row in stream(&input["position_detail"], "position_detail", requests.1)? {
        check_scope(row, scope, "HedgeFlag")?;
        let trade_id = text(row, "TradeID")?.trim();
        let ordinary = row["SpecPosiType"] == "#"
            || (row["SpecPosiType"] == "" && ordinary_tts_lot == Some(trade_id));
        ensure!(
            row["Direction"] == "0"
                && row["TradeType"] == "0"
                && ordinary
                && row["CombInstrumentID"] == "",
            "UNSUPPORTED_POSITION_DETAIL"
        );
        let date = Date::strptime("%Y%m%d", text(row, "OpenDate")?)?;
        ensure!(date <= trading_day, "FUTURE_OPEN_DATE");
        ensure!(
            !trade_id.is_empty() && lots.insert((date, trade_id)),
            "UNCERTAIN_LOT_ID"
        );
        detail.add(date == trading_day, count(row, "Volume")?)?;
    }
    ensure!(gross == detail, "POSITION_DETAIL_MISMATCH");

    let mut order_frozen = Buckets::default();
    let mut active_closes = BTreeMap::new();
    for row in stream(&input["order"], "order", requests.2)? {
        check_scope(row, scope, "CombHedgeFlag")?;
        match text(row, "OrderStatus")? {
            "0" | "2" | "4" | "5" => continue,
            "1" | "3" => {}
            _ => bail!("ORDER_ACTIVITY_UNKNOWN"),
        }
        ensure!(row["OrderSubmitStatus"] == "3", "ACTIVE_ORDER_UNCONFIRMED");
        let offset = text(row, "CombOffsetFlag")?;
        if offset == "0" {
            continue; // Active opening orders do not reserve the position being closed.
        }
        let today = match offset {
            "3" => true,
            "4" => false,
            _ => bail!("CLOSE_BUCKET_UNRESOLVED"),
        };
        ensure!(row["Direction"] == "1", "UNSUPPORTED_ORDER_SIDE");
        let remaining = count(row, "VolumeTotal")?;
        ensure!(
            remaining > 0
                && count(row, "VolumeTotalOriginal")?.checked_sub(count(row, "VolumeTraded")?)
                    == Some(remaining),
            "INCONSISTENT_ORDER_REMAINDER"
        );
        let order_id = text(row, "OrderSysID")?.trim();
        ensure!(!order_id.is_empty(), "ACTIVE_ORDER_ID_UNKNOWN");
        ensure!(
            active_closes
                .insert(order_id, json!({"offset":offset,"remaining":remaining}))
                .is_none(),
            "DUPLICATE_ACTIVE_ORDER"
        );
        order_frozen.add(today, remaining)?;
    }
    ensure!(counter_frozen == order_frozen, "FROZEN_ORDER_MISMATCH");
    let available_today = gross
        .today
        .checked_sub(order_frozen.today)
        .context("FROZEN_EXCEEDS_POSITION")?;
    let available_yesterday = gross
        .yesterday
        .checked_sub(order_frozen.yesterday)
        .context("FROZEN_EXCEEDS_POSITION")?;
    let total = gross
        .today
        .checked_add(gross.yesterday)
        .context("POSITION_VOLUME_OVERFLOW")?;
    ensure!(total > 0, "NO_NONEMPTY_LONG_POSITION");
    let symbol = text(scope, "InstrumentID")?;
    let identity = format!(
        "A-SHFE-{symbol}-LONG-{}-{}",
        text(scope, "HedgeFlag")?,
        text(scope, "InvestUnitID")?
    );
    let report = PositionStatusReport::new(
        AccountId::from("SHFE-CTP-A"),
        InstrumentId::from(format!("{symbol}.SHFE").as_str()),
        PositionSide::Long,
        Quantity::from(total.to_string().as_str()),
        UnixNanos::from(1),
        UnixNanos::from(1),
        None,
        Some(PositionId::from(identity.as_str())),
        None,
    );
    Ok(json!({
        "book":{"today":gross.today,"yesterday":gross.yesterday,"frozen_today":order_frozen.today,
            "frozen_yesterday":order_frozen.yesterday,"available_today":available_today,"available_yesterday":available_yesterday},
        "active_closes":active_closes,
        "core":{"side":report.position_side,"quantity":report.quantity.to_string()},
    }))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, directory, base, output] = args.as_slice()
        && mode == "--v3-cut"
    {
        return verify_v3_cut(directory, base.parse()?, output);
    }
    if let [mode, directory, output] = args.as_slice()
        && mode == "--tts-capture"
    {
        return verify_tts_capture(directory, output);
    }
    ensure!(
        args.len() == 2,
        "ctp-close-reconstruction <fixture> <output>"
    );
    let fixture: Value = serde_json::from_slice(&fs::read(&args[0])?)?;
    ensure!(
        fixture["origin"] == "synthetic_shfe_split_long_position_candidate",
        "Expected candidate profile fixture"
    );
    let mut results = vec![];
    for case in fixture["cases"].as_array().context("Missing cases")? {
        let mut input = fixture["base"].clone();
        for (pointer, replacement) in case["changes"]
            .as_object()
            .context("Missing case changes")?
        {
            *input
                .pointer_mut(pointer)
                .with_context(|| format!("Unknown fixture path {pointer}"))? = replacement.clone();
        }
        let observed = match reconstruct(&input, &fixture["scope"]) {
            Ok(result) => result,
            Err(error) => json!({"error":error.to_string()}),
        };
        results.push(json!({"id":case["id"],"matched":observed==case["expected"],"observed":observed,"expected":case["expected"]}));
    }
    let matched = results.iter().all(|case| case["matched"] == true);
    fs::write(
        &args[1],
        serde_json::to_vec_pretty(
            &json!({"id":"CTP-CLOSE-RECONSTRUCTION-014","origin":fixture["origin"],
        "expectations_matched":matched,"results":results}),
        )?,
    )?;
    ensure!(matched, "Reconstruction expectations unmet");
    println!(
        "All {} candidate reconstruction cases matched",
        results.len()
    );
    Ok(())
}

fn verify_tts_capture(directory: &str, output: &str) -> Result<()> {
    let summary: Value = serde_json::from_slice(&fs::read(format!("{directory}/summary.json"))?)?;
    let recovery = summary["mode"] == "--working-close-recovery";
    ensure!(
        summary["environment"] == "tts-7x24"
            && summary["sdk_version"] == "6.7.11"
            && (summary["mode"] == "--one-lot-test" || recovery)
            && summary["status"] == "PASS"
            && summary["orders_submitted"] == 3,
        "Expected completed one-lot TTS 6.7.11 capture"
    );
    let events = fs::read_to_string(format!("{directory}/events.jsonl"))?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(
        summary["event_count"] == events.len(),
        "Missing captured events"
    );
    let response = |id: i32| -> Value {
        json!(
            events
                .iter()
                .filter(|event| event["domain"] == "Trader" && event["request_id"] == id)
                .collect::<Vec<_>>()
        )
    };
    let original_trade = response(63);
    let opens = stream(&original_trade, "trade", 63)?;
    let [open] = opens.as_slice() else {
        bail!("Expected one opening trade")
    };
    ensure!(
        open["InstrumentID"] == "rb2701"
            && open["ExchangeID"] == "SHFE"
            && open["Direction"] == "0"
            && open["OffsetFlag"] == "0"
            && open["HedgeFlag"] == "1"
            && open["Volume"] == 1,
        "Opening trade identity mismatch"
    );
    let trade_id = text(open, "TradeID")?.trim();
    let scope = json!({"account_alias":"A","ExchangeID":"SHFE","InstrumentID":"rb2701",
        "TradingDay":open["TradingDay"],"InvestUnitID":"","HedgeFlag":"1"});
    let mut results = vec![];
    let mut phases = vec![("opened", 60, 1), ("resting_close", 80, 0)];
    if recovery {
        phases.push(("replacement_session", 130, 0));
    }
    phases.push(("after_cancel", 90, 1));
    for (phase, base, expected_available) in phases {
        let first = events
            .iter()
            .position(|e| e["kind"] == "position" && e["request_id"] == base)
            .context("Missing position callback")?;
        let last = events
            .iter()
            .position(|e| {
                e["kind"] == "order" && e["request_id"] == base + 2 && e["is_last"] == true
            })
            .context("Missing order terminal")?;
        ensure!(
            first <= last
                && !events[first..=last].iter().any(|e| matches!(
                    e["kind"].as_str(),
                    Some("order_update" | "trade_update" | "front_disconnected")
                )),
            "Execution updated during the sampled read window"
        );
        let input = json!({"coherent_cut":true,"position":response(base),"position_detail":response(base+1),"order":response(base+2)});
        let requests = (base, base + 1, base + 2);
        let strict_error = reconstruct_at(&input, &scope, requests, None)
            .err()
            .context("Blank special type must fail strict profile")?;
        ensure!(
            strict_error.to_string() == "UNSUPPORTED_POSITION_DETAIL",
            "Unexpected strict profile failure"
        );
        // Only the lot linked to the observed ordinary opening trade may use the vendor's blank flag.
        let snapshot = reconstruct_at(&input, &scope, requests, Some(trade_id))?;
        ensure!(
            snapshot["core"] == json!({"side":"LONG","quantity":"1"})
                && snapshot["book"]
                    == json!({"today":1,"yesterday":0,"frozen_today":1-expected_available,
                "frozen_yesterday":0,"available_today":expected_available,"available_yesterday":0}),
            "Recorded availability does not match the one-lot scenario"
        );
        results.push(
            json!({"phase":phase,"strict_error":strict_error.to_string(),"snapshot":snapshot}),
        );
    }
    let active = results[1]["snapshot"]["active_closes"]
        .as_object()
        .context("Missing active close")?;
    ensure!(
        active.len() == 1 && active.values().next() == Some(&json!({"offset":"3","remaining":1})),
        "Expected one active CloseToday"
    );
    let close_id = active
        .keys()
        .next()
        .context("Missing CloseToday system order ID")?;
    let session_evidence = if recovery {
        let index = |kind: &str, request: i32| {
            events
                .iter()
                .position(|e| e["kind"] == kind && e["request_id"] == request)
                .with_context(|| format!("Missing {kind} {request}"))
        };
        let start = index("login", 1)?;
        let connected = index("login", 120)?;
        let released = events
            .iter()
            .position(|e| e["kind"] == "test_trader_released")
            .context("Original Trader release not recorded")?;
        let queried = index("position", 130)?;
        let cancel = index("test_cancel", 71)?;
        let login = &events[start]["data"];
        let replacement = &events[connected]["data"];
        let cancel_request = &events[cancel]["data"];
        let old_orders = response(82);
        let new_orders = response(132);
        let working = |row: &&Value| row["OrderSysID"] == *close_id;
        let old_rows = stream(&old_orders, "order", 82)?;
        let new_rows = stream(&new_orders, "order", 132)?;
        let original_order = old_rows
            .iter()
            .copied()
            .find(working)
            .context("Missing original order")?;
        let recovered_order = new_rows
            .iter()
            .copied()
            .find(working)
            .context("Missing recovered order")?;
        ensure!(
            start < connected
                && connected < released
                && released < queried
                && queried < cancel
                && login["TradingDay"] == scope["TradingDay"]
                && replacement["TradingDay"] == scope["TradingDay"]
                && login["SessionID"] != replacement["SessionID"]
                && original_order == recovered_order
                && recovered_order["SessionID"] == login["SessionID"]
                && cancel_request["SessionID"] == login["SessionID"]
                && cancel_request["FrontID"] == login["FrontID"]
                && cancel_request["current_session"] == replacement["SessionID"]
                && cancel_request["OrderSysID"] == *close_id
                && results[1]["snapshot"] == results[2]["snapshot"]
                && !events[index("test_insert", 70)? + 1..cancel]
                    .iter()
                    .any(|e| e["kind"] == "test_insert"),
            "Replacement session did not recover the original order with zero resubmissions"
        );
        json!({
            "venue_order_id":close_id,"same_trading_day":true,"distinct_sessions":true,
            "original_released_before_recovery_queries":true,"cancel_from_replacement_session":true,
            "old_order_resubmissions":0,
        })
    } else {
        Value::Null
    };
    let canceled = response(92);
    ensure!(
        stream(&canceled, "order", 92)?
            .iter()
            .any(|r| r["OrderSysID"] == *close_id
                && r["OrderStatus"] == "5"
                && r["VolumeTotal"] == 1),
        "Canceled close is not the original resting close"
    );
    let positions = response(110);
    let orders = response(112);
    let trades = response(113);
    ensure!(
        stream(&positions, "position", 110)?
            .iter()
            .all(|r| r["Position"] == 0)
            && stream(&orders, "order", 112)?
                .iter()
                .all(|r| matches!(r["OrderStatus"].as_str(), Some("0" | "5")))
            && stream(&trades, "trade", 113)?
                .iter()
                .any(|r| r["OffsetFlag"] == "3" && r["Volume"] == 1),
        "Final account or CloseToday trade did not reconcile"
    );
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({
            "id":if recovery {"CTP-TTS-WORKING-018"} else {"CTP-TTS-FREEZE-016"},
            "origin":"captured_tts_7x24_6_7_11","run_directory":directory,
            "scope":scope,"snapshots":results,"flat_cleanup_verified":true,
            "working_order_absent_after_cancel":true,"matched":true,"session_recovery":session_evidence,
        }))?,
    )?;
    println!("Captured TTS open, freeze, cancel and flat cleanup matched");
    Ok(())
}


/// Check the two native order keys inside one account/day capture. This does
/// not establish the broker's global uniqueness range or the Core ID encoding.
fn native_links(orders: &[&Value], trades: &[&Value]) -> Result<Value> {
    let mut local = BTreeMap::new();
    let mut exchange = BTreeMap::new();
    for row in orders {
        let day = text(row, "TradingDay")?;
        let market = text(row, "ExchangeID")?;
        let symbol = text(row, "InstrumentID")?;
        let front = row["FrontID"].as_i64().context("MISSING_FRONT_ID")?;
        let session = row["SessionID"].as_i64().context("MISSING_SESSION_ID")?;
        let reference = text(row, "OrderRef")?.trim();
        ensure!(!day.is_empty() && !market.is_empty() && !symbol.is_empty()
            && !reference.is_empty(), "INCOMPLETE_LOCAL_ORDER_KEY");
        let key = (day, front, session, reference);
        ensure!(local.insert(key, *row).is_none(), "DUPLICATE_LOCAL_ORDER_KEY");
        let sys = text(row, "OrderSysID")?.trim();
        if !sys.is_empty() {
            ensure!(exchange.insert((day, market, symbol, sys), key).is_none(),
                "DUPLICATE_EXCHANGE_ORDER_KEY");
        } else {
            ensure!(!matches!(row["OrderStatus"].as_str(), Some("0" | "1" | "3")),
                "ACCEPTED_ORDER_EXCHANGE_KEY_MISSING");
        }
    }
    let mut seen = BTreeSet::new();
    let mut linked_volume = BTreeMap::new();
    let mut unmatched = 0usize;
    let mut offset_differences = 0usize;
    for row in trades {
        let day = text(row, "TradingDay")?;
        let market = text(row, "ExchangeID")?;
        let symbol = text(row, "InstrumentID")?;
        let trade = text(row, "TradeID")?.trim();
        let sys = text(row, "OrderSysID")?.trim();
        ensure!(!day.is_empty() && !market.is_empty() && !symbol.is_empty()
            && !trade.is_empty() && !sys.is_empty(), "INCOMPLETE_TRADE_KEY");
        ensure!(seen.insert((day, market, symbol, trade)), "DUPLICATE_TRADE_KEY");
        let qty = count(row, "Volume")?;
        ensure!(qty > 0, "ZERO_TRADE_VOLUME");
        if let Some(key) = exchange.get(&(day, market, symbol, sys)) {
            let order = local.get(key).context("MISSING_ORDER_LINK")?;
            ensure!(row["Direction"] == order["Direction"] && row["HedgeFlag"] == order["CombHedgeFlag"],
                "TRADE_ORDER_ATTRIBUTE_MISMATCH");
            // Offset normalization is a provider-specific question. Preserve a
            // difference as an unresolved relationship, not a rewritten fact.
            if row["OffsetFlag"] != order["CombOffsetFlag"] { offset_differences += 1; }
            let total = linked_volume.entry(*key).or_insert(0u64);
            *total = total.checked_add(qty).context("LINKED_VOLUME_OVERFLOW")?;
            ensure!(*total <= count(order, "VolumeTraded")?, "TRADE_VOLUME_EXCEEDS_ORDER");
        } else {
            unmatched += 1;
        }
    }
    let incomplete_orders = local.iter().filter(|(key, row)| {
        row["VolumeTraded"].as_u64() != Some(linked_volume.get(*key).copied().unwrap_or(0))
    }).count();
    Ok(json!({"local_order_count":local.len(),"exchange_order_count":exchange.len(),
        "trade_count":seen.len(),"unmatched_trades":unmatched,
        "orders_with_unmatched_cumulative_volume":incomplete_orders,
        "order_trade_offset_differences":offset_differences,
        "observed_link_coverage":if unmatched==0 && incomplete_orders==0 && offset_differences==0 {"MATCHED"}else{"INCOMPLETE"},
        "global_key_uniqueness":"UNPROVEN","core_id_encoding":"UNPROVEN"}))
}

fn verify_v3_cut(directory: &str, base: i32, output: &str) -> Result<()> {
    ensure!(base > 0 && base <= i32::MAX - 4, "INVALID_QUERY_BASE");
    let summary: Value = serde_json::from_slice(&fs::read(format!("{directory}/summary.json"))?)?;
    let events = fs::read_to_string(format!("{directory}/events.jsonl"))?
        .lines().map(serde_json::from_str::<Value>).collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(summary["status"] == "PASS" && summary["event_count"] == events.len(),
        "INCOMPLETE_CAPTURE");
    let markers = |kind: &str| -> Vec<usize> {
        events.iter().enumerate().filter(|(_,e)| e["kind"] == kind && e["request_id"] == base)
            .map(|(i,_)|i).collect()
    };
    let starts = markers("test_query_cut_begin");
    let ends = markers("test_query_cut_end");
    let ([start], [end]) = (starts.as_slice(), ends.as_slice()) else {
        bail!("QUERY_CUT_NOT_UNIQUE");
    };
    ensure!(start < end, "INVALID_QUERY_CUT");
    let begin = &events[*start]["data"];
    let finish = &events[*end]["data"];
    let connection = text(begin, "connection")?;
    let day = text(begin, "trading_day")?;
    let epoch = begin["execution_epoch"].as_u64().context("MISSING_EXECUTION_EPOCH")?;
    let window = &events[*start+1..*end];
    // Malformed evidence must not count as an observed dirty-cut counterexample.
    ensure!(matches!(connection, "primary" | "replacement")
        && Date::strptime("%Y%m%d",day).is_ok()
        && matches!(finish["connection"].as_str(),Some("primary"|"replacement"))
        && finish["trading_day"].as_str().is_some_and(|s|Date::strptime("%Y%m%d",s).is_ok())
        && begin["front_id"].as_i64().is_some()
        && begin["session_id"].as_i64().is_some()
        && finish["front_id"].as_i64().is_some()
        && finish["session_id"].as_i64().is_some()
        && finish["execution_epoch"].as_u64().is_some()
        && ["same_session","epoch_unchanged","queue_and_epoch_valid"].iter().all(|k|finish[*k].is_boolean()),
        "MALFORMED_CUT_MARKER");
    let same_session=finish["front_id"]==begin["front_id"]
        && finish["session_id"]==begin["session_id"]
        && finish["connection"]==begin["connection"]
        && finish["trading_day"]==begin["trading_day"];
    let same_epoch=finish["execution_epoch"].as_u64()==Some(epoch);
    ensure!(finish["same_session"]==same_session && finish["epoch_unchanged"]==same_epoch,
        "INCONSISTENT_CUT_MARKER");
    let clean = same_session && same_epoch
        && finish["front_id"]==begin["front_id"]
        && finish["session_id"]==begin["session_id"]
        && finish["connection"] == begin["connection"]
        && finish["trading_day"] == begin["trading_day"]
        && finish["execution_epoch"].as_u64() == Some(epoch)
        && finish["same_session"] == true
        && finish["epoch_unchanged"] == true
        && finish["queue_and_epoch_valid"] == true
        && !window.iter().any(|e|e["domain"]=="Trader" &&
            matches!(e["kind"].as_str(),Some("order_update"|"trade_update"|"front_disconnected")));
    let mut result = json!({"query_base":base,"connection":connection,"trading_day":day,
        "observed_cut_clean":clean,"server_atomic_snapshot":"UNPROVEN",
        "publishable_inventory":false,"production_acceptance":false});
    let login = events[..*start].iter().rev().find(|e| e["domain"]=="Trader"
        && e["connection"]==connection && e["kind"]=="login" && e["is_last"]==true)
        .context("QUERY_LOGIN_EVIDENCE_MISSING")?;
    ensure!(login["data"]["TradingDay"]==day && login["data"]["FrontID"]==begin["front_id"]
        && login["data"]["SessionID"]==begin["session_id"]
        && login["data"]["identity_evidence"]["broker"]=="MATCH"
        && login["data"]["identity_evidence"]["subject_vs_login_user"]=="MATCH"
        && login.get("error_id").is_some_and(|v|v.is_null()||*v==0),
        "QUERY_LOGIN_EVIDENCE_MISMATCH");
    let mut fragments = BTreeMap::new();
    let mut previous_end = None;
    for (offset, kind) in ["position","position_detail","order","trade","account"].into_iter().enumerate() {
        let id = base + offset as i32;
        let matching: Vec<_> = window.iter().enumerate().filter(|(_,e)|
            e["domain"]=="Trader" && e["kind"]==kind && e["request_id"]==id).collect();
        let first = matching.first().context("MISSING_QUERY_STREAM")?.0;
        ensure!(previous_end.is_none_or(|last|first>last), "QUERY_STREAM_ORDER_MISMATCH");
        previous_end = matching.last().map(|(i,_)|*i);
        ensure!(matching.iter().all(|(_,e)|e["connection"]==connection), "WRONG_QUERY_CONNECTION");
        ensure!(matching.iter().all(|(_,e)| e["data"].is_object() ||
            e["data"].is_null() && e["is_last"]==true), "INVALID_QUERY_PAYLOAD");
        let response = json!(matching.iter().map(|(_,e)|*e).collect::<Vec<_>>());
        let payloads = stream(&response,kind,id)?;
        ensure!(finish["row_counts"][kind].as_u64()==Some(payloads.len() as u64),
            "QUERY_ROW_COUNT_MISMATCH");
        for row in payloads {
            let subject=if kind=="account" {"AccountID"}else{"InvestorID"};
            ensure!(row["account_alias"]=="A" && row["identity_subject"]==subject
                && row["TradingDay"]==day && row["identity_evidence"]["broker"]=="MATCH"
                && row["identity_evidence"]["subject_vs_login_user"]=="MATCH",
                "QUERY_IDENTITY_OR_DAY_UNVERIFIED");
        }
        fragments.insert(kind,response);
    }
    let accounts=stream(&fragments["account"],"account",base+4)?;
    ensure!(accounts.len()==1 && accounts[0]["CurrencyID"]=="CNY", "ACCOUNT_SCOPE_UNVERIFIED");
    if !clean {
        result["status"]=json!("DIRTY_CUT_REJECTED");
        fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        return Ok(());
    }
    let positions=stream(&fragments["position"],"position",base)?;
    let orders=stream(&fragments["order"],"order",base+2)?;
    let trades=stream(&fragments["trade"],"trade",base+3)?;
    result["native_links"]=native_links(&orders,&trades)?;
    if let Some(pos)=positions.iter().find(|p|p["Position"].as_u64().is_some_and(|q|q>0)) {
        let scope=json!({"account_alias":"A","ExchangeID":pos["ExchangeID"],"InstrumentID":pos["InstrumentID"],
            "TradingDay":day,"InvestUnitID":pos["InvestUnitID"],"HedgeFlag":pos["HedgeFlag"]});
        // The legacy candidate expects an independently established coherent cut.
        // Here this flag only enables diagnostic reconstruction after the observed
        // ingress checks. It never certifies an atomic server snapshot.
        let input=json!({"coherent_cut":true,"position":fragments["position"],
            "position_detail":fragments["position_detail"],"order":fragments["order"]});
        let open:Vec<_>=trades.iter().filter(|t|t["ExchangeID"]==scope["ExchangeID"]
            && t["InstrumentID"]==scope["InstrumentID"] && t["TradingDay"]==day
            && t["Direction"]=="0" && t["OffsetFlag"]=="0" && t["HedgeFlag"]==scope["HedgeFlag"]).collect();
        let ordinary=if summary["environment"]=="tts-7x24" && summary["sdk_version"]=="6.7.11"
            && scope["InvestUnitID"]=="" && scope["HedgeFlag"]=="1" && open.len()==1 {
            open[0]["TradeID"].as_str().map(str::trim)
        }else{None};
        match reconstruct_at(&input,&scope,(base,base+1,base+2),ordinary) {
            Ok(snapshot)=>{result["inventory_candidate"]=snapshot["book"].clone();
                result["status"]=json!("CANDIDATE_ONLY");}
            Err(error)=>{result["status"]=json!("INCOMPLETE");
                result["inventory_reconstruction_error"]=json!(error.to_string());}
        }
    } else {
        result["status"]=json!("INCOMPLETE");
        result["inventory_reconstruction_error"]=json!("NO_NONEMPTY_POSITION");
    }
    fs::write(output,serde_json::to_vec_pretty(&result)?)?;
    Ok(())
}

#[cfg(test)]
mod v3_tests {
    use super::*;
    fn order(session:i64, sys:&str)->Value {
        json!({"TradingDay":"20261201","ExchangeID":"SHFE","InstrumentID":"rb2701",
            "FrontID":1,"SessionID":session,"OrderRef":"1","OrderSysID":sys,
            "OrderStatus":"0","Direction":"0","CombOffsetFlag":"0","CombHedgeFlag":"1","VolumeTraded":1})
    }
    fn trade(id:&str,sys:&str)->Value {
        json!({"TradingDay":"20261201","ExchangeID":"SHFE","InstrumentID":"rb2701",
            "TradeID":id,"OrderSysID":sys,"Direction":"0","OffsetFlag":"0","HedgeFlag":"1","Volume":1})
    }
    #[test]
    fn local_reference_reuse_is_not_exchange_identity() {
        let a=order(1," 101");let b=order(2,"102");let t=trade("T1","101 ");let u=trade("T2","102");
        let v=native_links(&[&a,&b],&[&t,&u]).unwrap();
        assert_eq!(v["observed_link_coverage"],"MATCHED");
        assert_eq!(v["local_order_count"],2);
        assert!(native_links(&[&a,&a],&[]).is_err());
        let collision=order(2,"101");
        assert!(native_links(&[&a,&collision],&[]).is_err());
        assert!(native_links(&[&a],&[&t,&t]).is_err());
        let overfill=trade("T3","101");
        assert!(native_links(&[&a],&[&t,&overfill]).is_err());
        assert_eq!(native_links(&[&a],&[&u]).unwrap()["observed_link_coverage"],"INCOMPLETE");
        let mut changed=t.clone();changed["OffsetFlag"]=json!("1");
        assert_eq!(native_links(&[&a],&[&changed]).unwrap()["observed_link_coverage"],"INCOMPLETE");
    }
}
