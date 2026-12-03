//! Fault injection on captured TTS recovery batches and LocalCTP execution rows.
use super::*;
use std::collections::BTreeMap;

const ACTIVE_GENERATION: u64 = 2;
const RETRY_AFTER_MS: u64 = 1000;

#[derive(Default)]
struct RecoveryGate {
    trader_ready: bool,
    md_fresh: bool,
    retry_at_ms: u64,
}

impl RecoveryGate {
    fn begin_query(&mut self, now_ms: u64) -> bool {
        if now_ms < self.retry_at_ms {
            return false;
        }
        self.trader_ready = false;
        true
    }

    fn observe(&mut self, row: &Value) {
        match (row["domain"].as_str(), row["kind"].as_str()) {
            (Some("MD"), Some("quote_snapshot")) => self.md_fresh = true,
            (Some("MD"), Some("front_disconnected")) => self.md_fresh = false,
            (Some("Trader"), Some("front_disconnected"))
                if row["probe_generation"] == ACTIVE_GENERATION =>
            {
                self.trader_ready = false;
            }
            _ => {}
        }
    }

    fn finish(&mut self, window: &[Value], day: &Value, now_ms: u64) -> Result<Value> {
        for row in window {
            self.observe(row);
        }
        let inventory = batch_state(window, day);
        self.trader_ready = inventory.is_ok();
        if inventory
            .as_ref()
            .is_err_and(|err| err.to_string() == "QUERY_THROTTLED")
        {
            self.retry_at_ms = now_ms.saturating_add(RETRY_AFTER_MS);
        }
        inventory
    }
}

fn batch_state(window: &[Value], day: &Value) -> Result<Value> {
    ensure!(
        !window.iter().any(|row| row["kind"] == "front_disconnected"
            && row["domain"] == "Trader"
            && row["probe_generation"] == ACTIVE_GENERATION),
        "TRADER_DISCONNECTED"
    );
    ensure!(
        !window.iter().any(|row| row["domain"] == "Trader"
            && matches!(row["kind"].as_str(), Some("order_update" | "trade_update"))),
        "EXECUTION_ACTIVITY_BEFORE_PUBLICATION"
    );
    if let Some(failure) = window.iter().find(|row| row["kind"] == "query_send_failed") {
        match failure["return_code"].as_i64() {
            Some(-2 | -3) => anyhow::bail!("QUERY_THROTTLED"),
            _ => anyhow::bail!("QUERY_SEND_FAILED"),
        }
    }
    let current: Vec<_> = window
        .iter()
        .filter(|row| row["probe_generation"] == ACTIVE_GENERATION && row["domain"] == "Trader")
        .cloned()
        .collect();
    inventory(&current, day)
}

fn marked(rows: Vec<Value>, generation: u64) -> Vec<Value> {
    rows.into_iter()
        .map(|mut row| {
            row["probe_generation"] = json!(generation);
            row
        })
        .collect()
}

type Origin<'a> = (&'a str, &'a str, i64, i64, &'a str);
type VenueKey<'a> = (&'a str, &'a str, &'a str, &'a str);

fn origin(row: &Value) -> Result<Origin<'_>> {
    Ok((
        field(row, "account_alias")?,
        field(row, "TradingDay")?,
        row["FrontID"].as_i64().context("Missing FrontID")?,
        row["SessionID"].as_i64().context("Missing SessionID")?,
        field(row, "OrderRef")?,
    ))
}

fn venue(row: &Value) -> Result<VenueKey<'_>> {
    Ok((
        field(row, "account_alias")?,
        field(row, "TradingDay")?,
        field(row, "ExchangeID")?,
        field(row, "OrderSysID")?,
    ))
}

fn field<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("Missing {key}"))
}

fn identity(local: &str) -> Result<Value> {
    let input = fs::read_to_string(std::path::Path::new(local).join("events.jsonl"))?;
    let rows = input
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<Vec<Value>, _>>()?;
    let find = |kind: &str, reference: &str| -> Result<&Value> {
        rows.iter()
            .find(|row| {
                row["kind"] == kind
                    && row["data"]["OrderRef"] == reference
                    && (kind != "order_update" || row["data"]["OrderStatus"] == "3")
            })
            .map(|row| &row["data"])
            .context("Missing LocalCTP order or fill")
    };
    let old = find("order_update", "50")?;
    let old_trade = find("trade_update", "50")?;
    let mut replacement = find("order_update", "52")?.clone();
    let mut replacement_trade = find("trade_update", "52")?.clone();
    // Preserve actual session/system identities while injecting an OrderRef collision.
    replacement["OrderRef"] = old["OrderRef"].clone();
    replacement_trade["OrderRef"] = old["OrderRef"].clone();
    let old_key = origin(old)?;
    let new_key = origin(&replacement)?;
    let old_venue = venue(old)?;
    let replacement_venue = venue(&replacement)?;
    ensure!(
        old_key != new_key && old_key.4 == new_key.4 && old_venue != replacement_venue,
        "Expected an ambiguous bare OrderRef"
    );

    let origins = BTreeMap::from([(old_key, "old"), (new_key, "new")]);
    let mut established = BTreeMap::<VenueKey<'_>, &str>::new();
    let mut pending = Vec::new();
    let mut fills = BTreeMap::new();
    let mut published = Vec::new();
    for (is_order, row) in [
        (false, &replacement_trade),
        (true, old),
        (false, old_trade),
        (false, old_trade),
        (true, &replacement),
        (false, &replacement_trade),
    ] {
        let key = venue(row)?;
        if is_order {
            let owner = origins.get(&origin(row)?).context("Order origin unknown")?;
            ensure!(
                origins.len() == 2 && established.insert(key, *owner).is_none(),
                "Conflicting order identity"
            );
        } else {
            pending.push(row);
        }
        let mut unresolved = Vec::new();
        for trade in pending.drain(..) {
            let trade_venue = venue(trade)?;
            let Some(&owner) = established.get(&trade_venue) else {
                unresolved.push(trade);
                continue;
            };
            let fill_key = (trade_venue, field(trade, "TradeID")?);
            if let Some(previous) = fills.insert(fill_key, trade) {
                ensure!(previous == trade, "Conflicting payload for known trade");
            } else {
                published.push((owner, field(trade, "TradeID")?));
            }
        }
        pending = unresolved;
    }
    ensure!(
        pending.is_empty()
            && published
                == [
                    ("old", field(old_trade, "TradeID")?),
                    ("new", field(&replacement_trade, "TradeID")?),
                ],
        "Wrong ownership or duplicate fill"
    );

    let mut unknown = replacement_trade.clone();
    unknown["TradingDay"] = json!("20250409");
    ensure!(
        !established.contains_key(&venue(&unknown)?),
        "Cross-day callback resolved using an old-day venue key"
    );

    Ok(
        json!({"source":"LocalCTP ownership-reduce, references 50 and 52",
        "bare_reference_collision":true,"trade_before_order_buffered":true,
        "late_old_trade_owner":published[0].0,"new_trade_owner":published[1].0,
        "duplicate_trade_callbacks":2,"published_fills":published.len(),
        "unmatched_cross_day_trade_pending":true}),
    )
}

pub(crate) async fn run(
    execution_dir: &str,
    fee_dir: &str,
    local: &str,
    output: &str,
) -> Result<()> {
    let events = capture(execution_dir, "--working-close-recovery", 3)?;
    let fee_events = capture(fee_dir, "--read-only", 0)?;
    let initial = one(&events, "account", 44)?;
    let replay = || Replay::with_account(fee_events.clone(), "rb2701", initial);
    let history = assemble(&replay()?, &events, &fee_events)?;
    let day = history.evidence["trading_day"].clone();
    let fresh = || marked(attempt(&events, 110, 110, &[], false), ACTIVE_GENERATION);
    let mut approved = fresh();
    let open_count = approved.len();
    approved.insert(
        1,
        json!({"domain":"MD","kind":"front_disconnected","probe_generation":2}),
    );
    approved.extend(marked(attempt(&events, 90, 90, &[], false), 1));
    approved.push(json!({"domain":"Trader","kind":"front_disconnected","probe_generation":1}));
    let mut gate = RecoveryGate::default();
    gate.observe(&json!({"domain":"MD","kind":"quote_snapshot"}));
    ensure!(gate.md_fresh && gate.begin_query(0) && !gate.trader_ready);
    let final_inventory = gate.finish(&approved, &day, 0)?;
    ensure!(
        gate.trader_ready && !gate.md_fresh,
        "MD loss changed the Trader readiness decision"
    );
    ensure!(
        final_inventory
            == json!({"today":0,"frozen_today":0,"available_today":0,
        "working_close_remaining":0,"matched_trade_rows":2}),
        "Fresh batch terminal inventory mismatch"
    );
    let mut rejections = Vec::new();

    for (case, expected) in [
        ("trader_disconnect_mid_query", "TRADER_DISCONNECTED"),
        ("trader_disconnect_again_after_final", "TRADER_DISCONNECTED"),
        (
            "timeout_with_old_generation_terminal",
            "incomplete trade query",
        ),
        (
            "late_current_execution",
            "EXECUTION_ACTIVITY_BEFORE_PUBLICATION",
        ),
        (
            "late_old_private_execution",
            "EXECUTION_ACTIVITY_BEFORE_PUBLICATION",
        ),
        ("asynchronous_query_error", "failed trade query"),
        ("immediate_pending_limit", "QUERY_THROTTLED"),
        ("immediate_rate_limit", "QUERY_THROTTLED"),
    ] {
        let mut input = fresh();
        match case {
            "trader_disconnect_mid_query" | "trader_disconnect_again_after_final" => {
                let index = if case.ends_with("final") {
                    open_count
                } else {
                    1
                };
                input.insert(
                    index,
                    json!({"domain":"Trader","kind":"front_disconnected","probe_generation":2}),
                );
            }
            "timeout_with_old_generation_terminal" => {
                let terminal = input
                    .iter_mut()
                    .find(|row| row["kind"] == "trade" && row["is_last"] == true)
                    .context("Missing trade terminal")?;
                terminal["probe_generation"] = json!(1);
            }
            "late_current_execution" | "late_old_private_execution" => {
                let mut callback = events
                    .iter()
                    .find(|row| row["kind"] == "trade_update" && row["data"]["OffsetFlag"] == "3")
                    .context("Missing TTS sell fill")?
                    .clone();
                callback["probe_generation"] = json!(if case == "late_current_execution" {
                    2
                } else {
                    1
                });
                input.push(callback);
            }
            "asynchronous_query_error" => {
                let terminal = input
                    .iter_mut()
                    .find(|row| row["kind"] == "trade" && row["is_last"] == true)
                    .context("Missing trade terminal")?;
                terminal["error_id"] = json!(90);
            }
            _ => input.insert(
                1,
                json!({"kind":"query_send_failed",
                 "return_code": if case.ends_with("pending_limit") {-2} else {-3}}),
            ),
        }
        let mut gate = RecoveryGate::default();
        gate.finish(&fresh(), &day, 0)?;
        gate.observe(&json!({"domain":"MD","kind":"quote_snapshot"}));
        ensure!(gate.trader_ready && gate.md_fresh && gate.begin_query(25) && !gate.trader_ready);
        let error = gate
            .finish(&input, &day, 25)
            .err()
            .context("Recovery unexpectedly finished")?;
        ensure!(
            !gate.trader_ready && gate.md_fresh,
            "Trader recovery fault affected MD state"
        );
        ensure!(
            error.to_string().contains(expected),
            "Unexpected cause in {case}: {error:#}"
        );
        let core = run_node(replay()?, Err(error)).await?;
        let mut result = json!({"case":case,"core":core,"md_fresh":gate.md_fresh,
            "new_trade_allowed":gate.trader_ready});
        if expected == "QUERY_THROTTLED" {
            ensure!(!gate.begin_query(1024) && gate.begin_query(1025) && !gate.trader_ready);
            ensure!(gate.finish(&fresh(), &day, 1025)? == final_inventory && gate.trader_ready);
            result["retry"] = json!({"early_attempt_allowed":false,"delay_ms":RETRY_AFTER_MS,
                "ready_after_fresh_batch":true});
        }
        rejections.push(result);
    }
    let result = json!({"id":"CTP-RECOVERY-056","assertions":"PASS",
        "source":"captured TTS arrays with injected connection and query events",
        "md_disconnect":{"quote_fresh":gate.md_fresh,"trader_recovery_batch_accepted":gate.trader_ready},
        "late_generation_ignored":true,
        "blocked":rejections,
        "fresh":{"inventory":final_inventory,"core":run_node(replay()?, Ok(history)).await?},
        "identity":identity(local)?,
    });
    fs::write(output, serde_json::to_string_pretty(&result)? + "\n")?;
    println!("CTP recovery fault matrix passed. Evidence: {output}");
    Ok(())
}
