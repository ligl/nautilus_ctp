//! Replay real TTS reports in deliberately interleaved recovery windows.
#[path = "fill_retry.rs"]
pub(crate) mod fill;
#[path = "reconnect_probe.rs"]
pub(crate) mod reconnect;

use super::{
    Replay, added_rows, assemble, capture, fs, json, long_snapshot, one, query, received, run_node,
    same_query,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

const QUERIES: [&str; 5] = ["position", "position_detail", "order", "trade", "account"];
const REQUEST: i32 = 200;

fn query_rows(events: &[Value], base: i32, index: usize) -> impl Iterator<Item = &Value> {
    events
        .iter()
        .filter(move |e| e["domain"] == "Trader" && e["request_id"] == base + index as i32)
}

fn attempt(
    events: &[Value],
    position_base: i32,
    remainder_base: i32,
    activity: &[&Value],
    after_queries: bool,
) -> Vec<Value> {
    let mut rows = Vec::new();
    for (i, _) in QUERIES.iter().enumerate() {
        let base = if i == 0 {
            position_base
        } else {
            remainder_base
        };
        rows.extend(query_rows(events, base, i).map(|e| {
            let mut row = e.clone();
            row["request_id"] = json!(REQUEST + i as i32);
            row
        }));
        if i == if after_queries { 4 } else { 0 } {
            rows.extend(activity.iter().map(|e| (*e).clone()));
        }
    }
    rows
}

fn inventory(events: &[Value], day: &Value) -> Result<Value> {
    inventory_at(events, day, REQUEST, &[], &[])
}

fn inventory_at(
    events: &[Value],
    day: &Value,
    base: i32,
    prior_orders: &[&Value],
    prior_trades: &[&Value],
) -> Result<Value> {
    // The caller supplies the entire receive window from query issue through publication.
    // A private execution update invalidates the whole cut, even after the last response.
    ensure!(
        !events.iter().any(|e| matches!(
            e["kind"].as_str(),
            Some("order_update" | "trade_update" | "front_disconnected")
        )),
        "EXECUTION_ACTIVITY_BEFORE_PUBLICATION"
    );
    let position = &one(events, "position", base)?["data"];
    let details = query(events, "position_detail", base + 1)?;
    let orders = query(events, "order", base + 2)?;
    let trades = query(events, "trade", base + 3)?;
    let account = &one(events, "account", base + 4)?["data"];
    let scoped = |row: &Value| {
        row["TradingDay"] == *day
            && row["account_alias"] == "A"
            && row["InstrumentID"] == "rb2701"
            && row["ExchangeID"] == "SHFE"
    };
    ensure!(
        scoped(position)
            && details
                .iter()
                .all(|e| scoped(&e["data"]) && e["data"]["OpenDate"] == *day)
            && orders.iter().chain(&trades).all(|e| scoped(&e["data"]))
            && account["TradingDay"] == *day
            && account["account_alias"] == "A"
            && account["CurrencyID"] == "CNY"
            && position["PosiDirection"] == "2"
            && position["PositionDate"] == "1"
            && position["LongFrozen"] == 0
            && position["YdPosition"] == 0,
        "RECOVERY_SCOPE_MISMATCH"
    );
    let size = position["Position"]
        .as_u64()
        .context("Invalid position size")?;
    let frozen = position["ShortFrozen"]
        .as_u64()
        .context("Invalid short frozen")?;
    let orders = added_rows(prior_orders, &orders, "OrderSysID")?;
    let trades = added_rows(prior_trades, &trades, "TradeID")?;
    let mut pending = 0u64;
    for order in orders {
        let row = &order["data"];
        match row["OrderStatus"].as_str() {
            Some("0" | "5") => continue,
            Some("3")
                if row["CombOffsetFlag"] == "3"
                    && row["Direction"] == "1"
                    && row["OrderSubmitStatus"] == "3"
                    && row["VolumeTraded"] == 0 =>
            {
                let remaining = row["VolumeTotal"]
                    .as_u64()
                    .context("Invalid order remainder")?;
                ensure!(
                    row["VolumeTotalOriginal"] == remaining,
                    "Inconsistent order remainder"
                );
                pending = pending
                    .checked_add(remaining)
                    .context("Frozen volume overflow")?;
            }
            _ => anyhow::bail!("UNSUPPORTED_ORDER_STATE"),
        }
    }
    let (buys, sells) = trades
        .iter()
        .try_fold((0u64, 0u64), |(buys, sells), trade| {
            match (
                trade["data"]["Direction"].as_str(),
                trade["data"]["OffsetFlag"].as_str(),
            ) {
                (Some("0"), Some("0")) if trade["data"]["Volume"] == 1 => Ok((buys + 1, sells)),
                (Some("1"), Some("3")) if trade["data"]["Volume"] == 1 => Ok((buys, sells + 1)),
                _ => anyhow::bail!("UNSUPPORTED_TRADE_HISTORY"),
            }
        })?;
    let detail_size = details.iter().try_fold(0u64, |total, e| {
        let size = e["data"]["Volume"]
            .as_u64()
            .context("Invalid position detail volume")?;
        ensure!(
            size == 0
                || trades.iter().any(|t| t["data"]["OffsetFlag"] == "0"
                    && t["data"]["TradeID"] == e["data"]["TradeID"]),
            "Position detail does not match an opening fill"
        );
        total
            .checked_add(size)
            .context("Position detail volume overflow")
    })?;
    ensure!(
        position["TodayPosition"] == size
            && detail_size == size
            && buys.checked_sub(sells) == Some(size),
        "POSITION_DETAIL_TRADE_MISMATCH"
    );
    ensure!(pending == frozen && frozen <= size, "FROZEN_ORDER_MISMATCH");
    Ok(
        json!({"today":size,"frozen_today":frozen,"available_today":size-frozen,
        "working_close_remaining":pending,"matched_trade_rows":trades.len()}),
    )
}

fn update<'a>(events: &'a [Value], kind: &str, order: &Value) -> Result<&'a Value> {
    let mut matches = events.iter().filter(|e| {
        e["domain"] == "Trader"
            && e["kind"] == kind
            && e["data"]["OrderSysID"] == order["OrderSysID"]
            && (kind != "order_update" || e["data"]["OrderStatus"] == order["OrderStatus"])
    });
    let found = matches
        .next()
        .with_context(|| format!("Missing {kind} for race replay"))?;
    ensure!(matches.next().is_none(), "Ambiguous {kind}");
    Ok(found)
}

pub(crate) async fn run(execution_dir: &str, fee_dir: &str, output: &str) -> Result<()> {
    let events = capture(execution_dir, "--working-close-recovery", 3)?;
    let fee_events = capture(fee_dir, "--read-only", 0)?;
    let before = one(&events, "account", 44)?;
    let replay = || Replay::with_account(fee_events.clone(), "rb2701", before);
    let history = assemble(&replay()?, &events, &fee_events)?;
    let day = &history.evidence["trading_day"];
    let canceled = query(&events, "order", 92)?;
    let canceled = canceled
        .iter()
        .find(|r| r["data"]["OrderStatus"] == "5")
        .context("Missing canceled order")?;
    let canceled = update(&events, "order_update", &canceled["data"])?;
    let trades = query(&events, "trade", 113)?;
    let close_trade = trades
        .iter()
        .find(|r| r["data"]["OffsetFlag"] == "3")
        .context("Missing CloseToday fill")?;
    let close_trade = update(&events, "trade_update", &close_trade["data"])?;
    let final_orders = query(&events, "order", 112)?;
    let close_order = final_orders
        .iter()
        .find(|r| r["data"]["OrderSysID"] == close_trade["data"]["OrderSysID"])
        .context("Missing filled CloseToday order")?;
    let close_order = update(&events, "order_update", &close_order["data"])?;

    let mut rejected = Vec::new();
    for (name, start, end, updates, after_queries, expected) in [
        (
            "cancel_during_queries",
            130,
            90,
            vec![canceled],
            false,
            "EXECUTION_ACTIVITY_BEFORE_PUBLICATION",
        ),
        (
            "cancel_after_last_query",
            130,
            130,
            vec![canceled],
            true,
            "EXECUTION_ACTIVITY_BEFORE_PUBLICATION",
        ),
        (
            "cancel_callback_missing",
            130,
            90,
            vec![],
            false,
            "FROZEN_ORDER_MISMATCH",
        ),
        (
            "fill_during_queries",
            90,
            110,
            vec![close_order, close_trade],
            false,
            "EXECUTION_ACTIVITY_BEFORE_PUBLICATION",
        ),
        (
            "fill_callbacks_missing",
            90,
            110,
            vec![],
            false,
            "POSITION_DETAIL_TRADE_MISMATCH",
        ),
    ] {
        let window = attempt(&events, start, end, &updates, after_queries);
        let error = inventory(&window, day)
            .err()
            .context("Invalid recovery batch passed")?;
        ensure!(
            error.to_string() == expected,
            "Case {name} rejected for wrong reason: {error}"
        );
        let core = run_node(replay()?, Err(error)).await?;
        rejected.push(json!({"case":name,"core":core}));
    }
    let cancel_retry = inventory(&attempt(&events, 90, 90, &[], false), day)?;
    let fill_retry = inventory(&attempt(&events, 110, 110, &[], false), day)?;
    ensure!(
        cancel_retry
            == json!({"today":1,"frozen_today":0,"available_today":1,
            "working_close_remaining":0,"matched_trade_rows":1})
            && fill_retry
                == json!({"today":0,"frozen_today":0,"available_today":0,
                "working_close_remaining":0,"matched_trade_rows":2}),
        "Fresh query batch differs from the TTS terminal state"
    );
    let [opening_trade] = query(&events, "trade", 93)?
        .try_into()
        .ok()
        .context("Expected one opening fill after cancel")?;
    let orders_after_cancel = query(&events, "order", 92)?;
    let expected_orders: Vec<_> = final_orders
        .iter()
        .copied()
        .filter(|r| r["data"]["OrderSysID"] != close_trade["data"]["OrderSysID"])
        .collect();
    ensure!(
        same_query(&orders_after_cancel, &expected_orders)
            && opening_trade["data"]["TradeID"] == history.fills[0].trade_id.as_str(),
        "Post-cancel order and fill identity mismatch"
    );
    let canceled_report = history
        .orders
        .iter()
        .find(|r| r.venue_order_id.as_str() == canceled["data"]["OrderSysID"])
        .context("Missing canceled report")?
        .clone();
    let after_cancel = long_snapshot(
        history.clone(),
        canceled_report,
        received(one(&events, "position", 90)?)?,
        received(one(&events, "account", 94)?)?,
    )?;
    let canceled_core = run_node(replay()?, Ok(after_cancel)).await?;
    let recovered = run_node(replay()?, Ok(history)).await?;
    let result = json!({
        "id":"CTP-TTS-QUERY-RACE-019","assertions":"PASS",
        "raw_execution_fields":"CAPTURED_TTS_7X24",
        "receive_interleavings":"CONSTRUCTED_OFFLINE", "new_orders_sent":0,
        "rejected":rejected,
        "fresh_query_after_cancel":{"inventory":cancel_retry,"core":canceled_core["core"]},
        "fresh_query_after_fill":{"inventory":fill_retry,"core":recovered["core"]},
    });
    fs::write(output, serde_json::to_string_pretty(&result)? + "\n")?;
    println!("Captured query race replay passed; evidence: {output}");
    Ok(())
}

pub(crate) async fn run_native(
    execution_dir: &str,
    fee_dir: &str,
    baseline_dir: &str,
    output: &str,
) -> Result<()> {
    let events = capture(execution_dir, "--working-close-query-retry", 3)?;
    let fee_events = capture(fee_dir, "--read-only", 0)?;
    let baseline = capture(baseline_dir, "--working-close-recovery", 3)?;
    let prior_orders = query(&events, "order", 42)?;
    let prior_trades = query(&events, "trade", 43)?;
    ensure!(
        same_query(&prior_orders, &query(&baseline, "order", 112)?)
            && same_query(&prior_trades, &query(&baseline, "trade", 113)?)
            && one(&events, "account", 44)?["data"] == one(&baseline, "account", 114)?["data"],
        "Earlier same-day activity is not anchored to the baseline capture"
    );
    let boot_account = one(&baseline, "account", 44)?;
    let replay = || Replay::with_account(fee_events.clone(), "rb2701", boot_account);
    let history = assemble(&replay()?, &events, &fee_events)?;
    let trading_day = history.evidence["trading_day"].clone();
    let day = &trading_day;
    ensure!(
        boot_account["data"]["TradingDay"] == *day,
        "Earlier account baseline belongs to another trading day"
    );
    ensure!(
        query(&fee_events, "position", 11)?
            .iter()
            .all(|row| row["data"]["Position"] == 0)
            && query(&fee_events, "order", 12)?
                .iter()
                .all(|row| { matches!(row["data"]["OrderStatus"].as_str(), Some("0" | "5")) }),
        "Independent read-only capture did not verify flat cleanup"
    );

    let unique_index = |kind: &str| -> Result<usize> {
        let mut matches = events.iter().enumerate().filter(|(_, e)| e["kind"] == kind);
        let (index, _) = matches.next().with_context(|| format!("Missing {kind}"))?;
        ensure!(matches.next().is_none(), "Duplicate {kind}");
        Ok(index)
    };
    let release = unique_index("test_trader_released")?;
    let rejected = unique_index("test_recovery_batch_rejected")?;
    let accepted = unique_index("test_recovery_batch_accepted")?;
    let cancel = unique_index("test_cancel")?;
    let replacement = &one(&events, "login", 120)?["data"];
    let original = &one(&events, "login", 1)?["data"];
    let cancel_request = &events[cancel]["data"];
    let mixed_position = one(&events, "position", 130)?;
    let old_account = one(&events, "account", 134)?;
    let retry_position = one(&events, "position", 140)?;
    let retry_account = one(&events, "account", 144)?;
    let mixed_orders = query(&events, "order", 132)?;
    let retry_orders = query(&events, "order", 142)?;
    let recovered_order = retry_orders
        .iter()
        .find(|row| {
            row["data"]["OrderSysID"] == cancel_request["OrderSysID"]
                && row["data"]["OrderStatus"] == "5"
        })
        .context("Missing original order in new query")?;
    let cancel_update = update(&events, "order_update", &recovered_order["data"])?;
    ensure!(
        release < cancel
            && cancel < rejected
            && rejected < accepted
            && received(&events[release])? < received(mixed_position)?
            && received(mixed_position)? < received(&events[cancel])?
            && received(&events[cancel])? < received(cancel_update)?
            && received(cancel_update)? < received(old_account)?
            && received(old_account)? < received(&events[rejected])?
            && received(&events[rejected])? < received(retry_position)?
            && received(retry_account)? < received(&events[accepted])?
            && mixed_position["data"]["ShortFrozen"] == 1
            && retry_position["data"]["ShortFrozen"] == 0
            && original["TradingDay"] == *day
            && replacement["TradingDay"] == *day
            && original["SessionID"] != replacement["SessionID"]
            && cancel_request["current_session"] == replacement["SessionID"]
            && cancel_request["SessionID"] == original["SessionID"]
            && recovered_order["data"]["SessionID"] == original["SessionID"]
            && recovered_order["data"]["CombOffsetFlag"] == "3"
            && same_query(&mixed_orders, &retry_orders)
            && !events[release..accepted]
                .iter()
                .any(|e| e["kind"] == "test_insert"),
        "Native cancellation did not occur during the original recovery query"
    );
    let mixed = &events[release + 1..rejected];
    let fresh = &events[rejected + 1..accepted];
    let invalid = inventory_at(mixed, day, 130, &prior_orders, &prior_trades)
        .err()
        .context("Mixed native query unexpectedly passed")?;
    let silent: Vec<_> = mixed
        .iter()
        .filter(|e| e["kind"] != "order_update")
        .cloned()
        .collect();
    let without_callback = inventory_at(&silent, day, 130, &prior_orders, &prior_trades)
        .err()
        .context("Mixed native rows unexpectedly passed without cancellation callback")?;
    ensure!(
        invalid.to_string() == "EXECUTION_ACTIVITY_BEFORE_PUBLICATION"
            && without_callback.to_string() == "FROZEN_ORDER_MISMATCH",
        "Native batch rejected for an unrelated reason"
    );
    let inventory = inventory_at(fresh, day, 140, &prior_orders, &prior_trades)?;
    ensure!(
        inventory
            == json!({"today":1,"frozen_today":0,"available_today":1,
            "working_close_remaining":0,"matched_trade_rows":1}),
        "Complete native retry did not restore CloseToday availability"
    );

    let original_close = history
        .orders
        .iter()
        .find(|report| report.venue_order_id.as_str() == recovered_order["data"]["OrderSysID"])
        .context("Missing cancellation in captured history delta")?
        .clone();
    let retry_trades = query(&events, "trade", 143)?;
    let retry_fills = added_rows(&prior_trades, &retry_trades, "TradeID")?;
    ensure!(
        matches!(retry_fills.as_slice(), [row] if row["data"]["TradeID"] == history.fills[0].trade_id.as_str()),
        "Native retry opening fill differs from the captured order history"
    );
    let open_snapshot = long_snapshot(
        history,
        original_close,
        received(retry_position)?,
        received(retry_account)?,
    )?;
    let rejected_core = run_node(replay()?, Err(invalid)).await?;
    let accepted_core = run_node(replay()?, Ok(open_snapshot)).await?;
    let result = json!({
        "id":"CTP-TTS-NATIVE-QUERY-RETRY-020","assertions":"PASS",
        "trading_day":day,
        "native_retry":{"discarded_request_base":130,"accepted_request_base":140,
            "old_order_resubmissions":0,"same_replacement_session":true,
            "mixed_frozen":1,"mixed_order_status":"CANCELED",
            "old_close_system_id":recovered_order["data"]["OrderSysID"],
            "no_callback_control":without_callback.to_string(),
            "inventory":inventory},
        "earlier_history":{"orders":prior_orders.len(),"fills":prior_trades.len(),
            "present_in_both_batches":true},
        "core_start_with_mixed_batch":rejected_core,
        "core_start_with_retry_batch":accepted_core["core"],
        "core_new_orders_sent":0,
        "flat_cleanup_verified":true,
    });
    fs::write(output, serde_json::to_string_pretty(&result)? + "\n")?;
    println!("Native query retry replay passed; evidence: {output}");
    Ok(())
}
