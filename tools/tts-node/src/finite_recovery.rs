//! Admission controls for incomplete CTP history and an unacknowledged native send.
use super::{
    Replay, assemble, capture, fs, json, one, query, run_node, same_query, working_snapshot,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

fn resolve_unknown<'a>(intent: &Value, origin: &Value, orders: &[&'a Value]) -> Result<&'a Value> {
    let mut matches = orders.iter().map(|event| &event["data"]).filter(|row| {
        [
            "ExchangeID",
            "InstrumentID",
            "OrderRef",
            "Direction",
            "CombOffsetFlag",
            "VolumeTotalOriginal",
        ]
        .iter()
        .all(|field| row[field] == intent[field])
            && ["FrontID", "SessionID", "TradingDay"]
                .iter()
                .all(|field| row[field] == origin[field])
            && row["LimitPrice"]
                .as_str()
                .and_then(|price| price.parse::<f64>().ok())
                == intent["LimitPrice"].as_f64()
    });
    let found = matches
        .next()
        .context("UNKNOWN_SUBMISSION_NO_EXACT_IDENTITY")?;
    ensure!(
        matches.next().is_none(),
        "UNKNOWN_SUBMISSION_AMBIGUOUS_IDENTITY"
    );
    ensure!(
        found["OrderStatus"] == "3"
            && found["VolumeTotal"] == 1
            && found["VolumeTraded"] == 0
            && found["OrderSysID"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty()),
        "UNKNOWN_SUBMISSION_NO_AUTHORITATIVE_ACCEPTANCE"
    );
    Ok(found)
}

fn require_fills<'a>(
    orders: &[&Value],
    query_rows: &[&'a Value],
    journal: &[&'a Value],
) -> Result<()> {
    let mut merged = std::collections::BTreeMap::new();
    for row in query_rows.iter().chain(journal) {
        let raw = &row["data"];
        let identity = (
            raw["TradingDay"].as_str().context("Unknown trading day")?,
            raw["ExchangeID"].as_str().context("Unknown exchange")?,
            raw["InstrumentID"].as_str().context("Unknown instrument")?,
            raw["TradeID"].as_str().context("Unknown trade identity")?,
        );
        if let Some(prior) = merged.insert(identity, raw) {
            ensure!(prior == raw, "CONFLICTING_AUTHORITATIVE_FILL");
        }
    }
    for order in orders {
        let order = &order["data"];
        let expected = order["VolumeTraded"]
            .as_u64()
            .context("No reported filled quantity")?;
        let mut count = 0u64;
        for trade in merged.values().filter(|trade| {
            [
                "TradingDay",
                "ExchangeID",
                "InstrumentID",
                "OrderSysID",
                "OrderRef",
                "Direction",
            ]
            .iter()
            .all(|field| trade[field] == order[field])
                && trade["OffsetFlag"] == order["CombOffsetFlag"]
        }) {
            count = count
                .checked_add(trade["Volume"].as_u64().context("No fill quantity")?)
                .context("Fill quantity overflow")?;
        }
        ensure!(
            count == expected,
            "FINITE_HISTORY_MISSING_AUTHORITATIVE_FILL"
        );
    }
    ensure!(
        merged.len() == 2,
        "Unexpected additional fill in finite-history sample"
    );
    Ok(())
}

pub(crate) async fn run(execution: &str, rate: &str, output: &str) -> Result<()> {
    let events = capture(execution, "--working-close-recovery", 3)?;
    let fee = capture(rate, "--read-only", 0)?;
    let before = one(&events, "account", 44)?;
    let replay = || Replay::with_account(fee.clone(), "rb2701", before);
    let history = assemble(&replay()?, &events, &fee)?;
    let orders = query(&events, "order", 112)?;
    let queried = query(&events, "trade", 113)?;
    let notices: Vec<_> = events
        .iter()
        .filter(|event| event["kind"] == "trade_update")
        .collect();
    ensure!(
        same_query(&queried, &notices),
        "Journal input differs from the authoritative capture"
    );

    let finite: Vec<_> = queried
        .iter()
        .copied()
        .filter(|trade| trade["data"]["OffsetFlag"] == "3")
        .collect();
    let no_local = require_fills(&orders, &finite, &[])
        .err()
        .context("Truncated history passed")?;
    require_fills(&orders, &finite, &notices)?;
    let mut changed = (*finite[0]).clone();
    changed["data"]["Price"] = json!("1");
    let conflict = require_fills(&orders, &[&changed], &notices)
        .err()
        .context("Conflicting trade passed")?;
    ensure!(
        no_local.to_string() == "FINITE_HISTORY_MISSING_AUTHORITATIVE_FILL"
            && conflict.to_string() == "CONFLICTING_AUTHORITATIVE_FILL",
        "Wrong history rejection"
    );

    let intent = &events
        .iter()
        .find(|e| e["kind"] == "test_insert" && e["request_id"] == 70)
        .context("No original CTP insert intent")?["data"];
    let origin = &one(&events, "login", 1)?["data"];
    let active = query(&events, "order", 132)?;
    let resolved = resolve_unknown(intent, origin, &active)?;
    let absent: Vec<_> = active
        .iter()
        .copied()
        .filter(|row| row["data"]["OrderRef"] != intent["OrderRef"])
        .collect();
    let unresolved = resolve_unknown(intent, origin, &absent)
        .err()
        .context("Unknown order absence passed")?;
    let mut reused = (*active
        .iter()
        .find(|row| row["data"] == *resolved)
        .context("Missing accepted row")?)
    .clone();
    reused["data"]["SessionID"] = one(&events, "login", 120)?["data"]["SessionID"].clone();
    let wrong = resolve_unknown(intent, origin, &[&reused])
        .err()
        .context("Reused order reference passed")?;
    ensure!(
        unresolved.to_string() == "UNKNOWN_SUBMISSION_NO_EXACT_IDENTITY"
            && wrong.to_string() == "UNKNOWN_SUBMISSION_NO_EXACT_IDENTITY",
        "Wrong identity rejection"
    );

    let history_block = run_node(replay()?, Err(no_local)).await?;
    let fill_conflict = run_node(replay()?, Err(conflict)).await?;
    let unknown_block = run_node(replay()?, Err(unresolved)).await?;
    let wrong_origin = run_node(replay()?, Err(wrong)).await?;
    let active_recovered =
        run_node(replay()?, Ok(working_snapshot(history.clone(), &events)?)).await?;
    let historical = run_node(replay()?, Ok(history)).await?;
    let evidence = json!({
        "id":"CTP-TTS-FINITE-RECOVERY-026","assertions":"PASS","offline_controls":true,
        "finite_without_local_history":history_block,"same_trade_conflict":fill_conflict,
        "finite_with_verified_local_history":historical["core"],
        "acknowledgement_missing_and_no_exact_query_match":unknown_block,
        "same_order_ref_wrong_session":wrong_origin,
        "matching_replacement_query":{"same_system_id":resolved["OrderSysID"],"core":active_recovered["core"]},
        "old_order_resubmissions":0,
    });
    fs::write(output, serde_json::to_string_pretty(&evidence)? + "\n")?;
    println!("Finite history and unknown submission audit passed; evidence: {output}");
    Ok(())
}
