//! Audit a native fill arriving between the position and trade queries.
#[path = "fill_journal.rs"]
pub(crate) mod journal;

use super::super::{assemble_with_fee_basis, decimal, rated_fee};
use super::{
    Replay, added_rows, assemble, capture, fs, inventory_at, json, one, query, received, run_node,
    same_query, update,
};
use anyhow::{Context, Result, ensure};
use nautilus_model::reports::ExecutionMassStatus;
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeMap;

fn fill_key(raw: &Value) -> Result<[&str; 5]> {
    let [account, day, venue, instrument, trade] = [
        "account_alias",
        "TradingDay",
        "ExchangeID",
        "InstrumentID",
        "TradeID",
    ]
    .map(|key| {
        raw[key]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .with_context(|| format!("Missing fill identity field {key}"))
    });
    Ok([account?, day?, venue?, instrument?, trade?])
}

fn unique_fills<'a>(observations: impl IntoIterator<Item = &'a Value>) -> Result<Vec<&'a Value>> {
    let mut fills = BTreeMap::new();
    for event in observations {
        let raw = &event["data"];
        if let Some(previous) = fills.insert(fill_key(raw)?, raw) {
            ensure!(previous == raw, "CONFLICTING_FILL_IDENTITY");
        }
    }
    Ok(fills.into_values().collect())
}

fn fee_checkpoints(
    opening: &[Value],
    previous: &[Value],
    current: &[Value],
    rate: &Value,
    multiplier: Decimal,
) -> Result<(Decimal, Vec<Value>)> {
    let mut previous_count = 0;
    let mut before_current = Decimal::ZERO;
    let mut checkpoints = Vec::new();
    for events in [opening, previous, current] {
        for request in [64, 114] {
            let rows = query(events, "trade", request - 1)?;
            ensure!(
                rows.len() == previous_count + 1,
                "Expected one additional fill at each fee checkpoint"
            );
            let mut total = Decimal::ZERO;
            for row in &rows {
                total += rated_fee(rate, &row["data"], multiplier)?;
            }
            let observed = decimal(&one(events, "account", request)?["data"], "Commission")?;
            ensure!(
                total.round_dp(2) == observed,
                "Unrounded cumulative fee did not match a TTS checkpoint"
            );
            checkpoints.push(json!({"fill_count":rows.len(),"rate_sum_before_rounding":total.normalize().to_string(),
                "account_commission_cny":observed.to_string()}));
            previous_count = rows.len();
            if previous_count == 4 {
                before_current = total;
            }
        }
    }
    Ok((before_current, checkpoints))
}

pub(crate) async fn run(
    execution_dir: &str,
    fee_dir: &str,
    previous_dir: &str,
    opening_dir: &str,
    output: &str,
) -> Result<()> {
    run_projection(
        execution_dir,
        fee_dir,
        previous_dir,
        opening_dir,
        output,
        None,
    )
    .await
}

async fn run_projection(
    execution_dir: &str,
    fee_dir: &str,
    previous_dir: &str,
    opening_dir: &str,
    output: &str,
    persisted: Option<&[Value]>,
) -> Result<()> {
    let events = capture(execution_dir, "--working-close-fill-retry", 3)?;
    let fees = capture(fee_dir, "--read-only", 0)?;
    let previous = capture(previous_dir, "--working-close-query-retry", 3)?;
    let opening = capture(opening_dir, "--working-close-recovery", 3)?;
    let boot_account = one(&opening, "account", 44)?;
    let prior_orders = query(&events, "order", 42)?;
    let prior_trades = query(&events, "trade", 43)?;
    ensure!(
        same_query(&prior_orders, &query(&previous, "order", 112)?)
            && same_query(&prior_trades, &query(&previous, "trade", 113)?)
            && one(&events, "account", 44)?["data"] == one(&previous, "account", 114)?["data"]
            && one(&previous, "account", 44)?["data"] == one(&opening, "account", 114)?["data"]
            && boot_account["data"]["TradingDay"]
                == one(&events, "login", 1)?["data"]["TradingDay"],
        "Previously observed execution history is not anchored to the same-day baseline"
    );
    let replay = || Replay::with_account(fees.clone(), "rb2701", boot_account);
    let initial_replay = replay()?;
    let strict = assemble(&initial_replay, &events, &fees)
        .err()
        .context("Strict per-fill account delta unexpectedly matched")?;
    ensure!(
        strict.to_string() == "Fee rate and isolated account delta disagree",
        "Unrelated strict fee rejection"
    );
    let rate = &one(&fees, "commission_rate", 16)?["data"];
    let (unrounded_before, checkpoints) = fee_checkpoints(
        &opening,
        &previous,
        &events,
        rate,
        initial_replay.instrument.multiplier.as_decimal(),
    )?;
    let mut history =
        assemble_with_fee_basis(&initial_replay, &events, &fees, Some(unrounded_before))?;
    let day = history.evidence["trading_day"].clone();
    let index = |kind: &str, request: Option<i32>| {
        events
            .iter()
            .position(|e| e["kind"] == kind && e["request_id"] == json!(request))
            .with_context(|| format!("Missing {kind} {request:?}"))
    };
    let released = index("test_trader_released", None)?;
    let mixed_end = index("test_recovery_batch_rejected", Some(130))?;
    let clean_end = index("test_recovery_batch_accepted", Some(140))?;
    let position = one(&events, "position", 130)?;
    let activity = index("test_insert", Some(100))?;
    let mixed_trades = query(&events, "trade", 133)?;
    let fresh_trades = query(&events, "trade", 143)?;
    let mixed_new = added_rows(&prior_trades, &mixed_trades, "TradeID")?;
    let fresh_new = added_rows(&prior_trades, &fresh_trades, "TradeID")?;
    let sell = mixed_new
        .iter()
        .find(|e| e["data"]["OffsetFlag"] == "3")
        .context("Missing closing trade in the mixed query")?;
    let callback = update(&events, "trade_update", &sell["data"])?;
    let terminal_account = one(&events, "account", 134)?;
    let clean_account = one(&events, "account", 144)?;
    let original = &one(&events, "login", 1)?["data"];
    let new = &one(&events, "login", 120)?["data"];
    ensure!(
        released < activity
            && activity < mixed_end
            && mixed_end < clean_end
            && received(&events[released])? < received(position)?
            && received(position)? < received(&events[activity])?
            && received(&events[activity])? < received(callback)?
            && received(callback)? < received(terminal_account)?
            && received(terminal_account)? < received(&events[mixed_end])?
            && received(clean_account)? < received(&events[clean_end])?
            && position["data"]["Position"] == 1
            && sell["data"]["Volume"] == 1
            && one(&events, "position", 140)?["data"]["Position"] == 0
            && original["TradingDay"] == day
            && new["TradingDay"] == day
            && original["SessionID"] != new["SessionID"]
            && events[clean_end]["data"]["execution_epoch"]
                .as_u64()
                .is_some_and(|epoch| epoch > 0)
            && !events[activity + 1..clean_end]
                .iter()
                .any(|e| e["kind"] == "test_insert"),
        "Closing trade did not cross the observed native recovery window"
    );
    let mixed = &events[released + 1..mixed_end];
    let clean = &events[mixed_end + 1..clean_end];
    let blocked = inventory_at(mixed, &day, 130, &prior_orders, &prior_trades)
        .err()
        .context("Native mixed fill batch unexpectedly accepted")?;
    let without_updates: Vec<_> = mixed
        .iter()
        .filter(|e| !matches!(e["kind"].as_str(), Some("order_update" | "trade_update")))
        .cloned()
        .collect();
    let silent = inventory_at(&without_updates, &day, 130, &prior_orders, &prior_trades)
        .err()
        .context("Mixed fill rows unexpectedly accepted after suppressing callbacks")?;
    ensure!(
        blocked.to_string() == "EXECUTION_ACTIVITY_BEFORE_PUBLICATION"
            && silent.to_string() == "POSITION_DETAIL_TRADE_MISMATCH",
        "Mixed fill batches rejected for wrong reason"
    );
    let inventory = inventory_at(clean, &day, 140, &prior_orders, &prior_trades)?;
    ensure!(
        inventory
            == json!({"today":0,"frozen_today":0,"available_today":0,
            "working_close_remaining":0,"matched_trade_rows":2})
            && same_query(&mixed_trades, &fresh_trades)
            && same_query(&fresh_trades, &query(&events, "trade", 113)?)
            && same_query(
                &query(&events, "order", 142)?,
                &query(&events, "order", 112)?
            )
            && clean_account["data"] == one(&events, "account", 114)?["data"]
            && query(&fees, "position", 11)?
                .iter()
                .all(|e| e["data"]["Position"] == 0)
            && query(&fees, "order", 12)?
                .iter()
                .all(|e| matches!(e["data"]["OrderStatus"].as_str(), Some("0" | "5"))),
        "Native retry did not reconcile the closing fill and independent flat query"
    );

    let notifications: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "trade_update")
        .collect();
    let observations = notifications.iter().chain(&mixed_new).chain(&fresh_new);
    let observed_count = observations.clone().count();
    let unique = unique_fills(observations.copied())?;
    ensure!(
        observed_count == 6 && unique.len() == 2,
        "Repeated observations did not normalize to two fills"
    );
    let source = if let Some(rows) = persisted {
        ensure!(
            rows.len() == unique.len() && unique.iter().all(|raw| rows.contains(raw)),
            "Committed fill journal does not match the complete captured observations"
        );
        rows.iter().collect()
    } else {
        unique.clone()
    };
    let reports = source
        .iter()
        .map(|row| {
            history
                .fills
                .iter()
                .find(|report| {
                    report.trade_id.as_str() == row["TradeID"]
                        && report.venue_order_id.as_str() == row["OrderSysID"]
                })
                .cloned()
                .context("Missing typed report for unique fill")
        })
        .collect::<Result<Vec<_>>>()?;
    let original = &history.mass;
    let mut mass = ExecutionMassStatus::new(
        original.client_id,
        original.account_id,
        original.venue,
        received(one(&events, "position", 140)?)?,
        None,
    );
    mass.add_order_reports(history.orders.clone());
    mass.add_position_reports(
        original
            .position_reports()
            .into_values()
            .flatten()
            .collect(),
    );
    mass.add_fill_reports(reports.clone());
    history.fills = reports;
    history.mass = mass;
    let mut conflict = (*callback).clone();
    conflict["data"]["Volume"] = json!(2);
    let conflict_error = unique_fills([callback, &conflict])
        .err()
        .context("Conflicting fill passed")?;
    ensure!(
        conflict_error.to_string() == "CONFLICTING_FILL_IDENTITY",
        "Wrong conflicting-fill result"
    );

    let candidate_net = history.net.as_decimal();
    let start = &one(&events, "account", 44)?["data"];
    let account_net = decimal(&clean_account["data"], "CloseProfit")?
        - decimal(start, "CloseProfit")?
        - (decimal(&clean_account["data"], "Commission")? - decimal(start, "Commission")?);
    ensure!(
        candidate_net - account_net == Decimal::new(1, 2),
        "Expected a one-cent fee rounding difference"
    );
    let source_fills = history.evidence["fills"].clone();
    let rejected = run_node(replay()?, Err(blocked)).await?;
    let fee_gate = run_node(replay()?, Err(strict)).await?;
    let recovered = run_node(replay()?, Ok(history)).await?;
    let report = json!({
        "id":"CTP-TTS-NATIVE-FILL-RETRY-021","assertions":"PASS","trading_day":day,
        "native_retry":{"discarded_request_base":130,"accepted_request_base":140,
            "old_position":1,"closing_trade_id":sell["data"]["TradeID"],"inventory":inventory,
            "no_callback_control":silent.to_string(),"closing_order_submissions":1},
        "deduplication":{"raw_observations":observed_count,"unique_fills":unique.len(),
            "conflicting_payload":"REJECTED","earlier_fills_excluded":prior_trades.len()},
        "core_start_with_mixed_batch":rejected, "core_strict_fee_gate":fee_gate,
        "core_research_replay_per_fill_rounding":recovered["core"],
        "captured_fills":source_fills,"fee_checkpoints":checkpoints,
        "account_net_from_captured_deltas_cny":account_net.to_string(),
        "candidate_position_realized_pnl_cny":candidate_net.to_string(),
        "candidate_minus_account_cny":(candidate_net-account_net).to_string(),
        "core_new_orders_sent":0,"independent_flat_cleanup_verified":true,
    });
    fs::write(output, serde_json::to_string_pretty(&report)? + "\n")?;
    println!("Native fill retry replay passed; evidence: {output}");
    Ok(())
}
