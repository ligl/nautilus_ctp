//! Minimal CTP field-loss witnesses relative to reviewed official adapter mappings.
use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    identifiers::{AccountId, InstrumentId, PositionId, VenueOrderId},
    reports::{OrderStatusReport, PositionStatusReport},
    types::{Price, Quantity},
};
use serde_json::{Value, json};
use std::{fs, path::Path};
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().with_context(|| format!("Missing string {k}"))
}
fn count(v: &Value, k: &str) -> Result<u64> {
    v[k].as_u64()
        .with_context(|| format!("Missing unsigned {k}"))
}
fn identity(row: &Value, attributes: bool) -> Result<PositionId> {
    let mut key = vec![];
    for field in [
        "BrokerID",
        "InvestorID",
        "ExchangeID",
        "InstrumentID",
        "PosiDirection",
    ] {
        key.push(text(row, field)?);
    }
    if attributes {
        for field in ["HedgeFlag", "InvestUnitID"] {
            key.push(text(row, field)?);
        }
    }
    // Structured encoding avoids accidental collisions from concatenated components.
    Ok(PositionId::new(format!(
        "CTP:{}",
        serde_json::to_string(&key)?
    )))
}
fn business_report(mut v: Value) -> Value {
    for field in ["report_id", "ts_last", "ts_init", "ts_accepted"] {
        v.as_object_mut().unwrap().remove(field);
    }
    v
}
fn project(state: &Value, attributes: bool) -> Result<Value> {
    let row = &state["position_row"];
    ensure!(
        row["PosiDirection"] == "2",
        "Bounded long-side counterexample only"
    );
    ensure!(
        row["BrokerID"] == "TEST"
            && row["InvestorID"] == "A"
            && row["InstrumentID"] == "I"
            && row["ExchangeID"] == "SYNTHETIC",
        "Bounded synthetic identity only"
    );
    let quantity = Quantity::from(count(row, "Position")?.to_string().as_str());
    let report = PositionStatusReport::new(
        AccountId::from("CTP-A"),
        InstrumentId::from("I.CTP"),
        PositionSide::Long,
        quantity,
        UnixNanos::from(1),
        UnixNanos::from(1),
        None,
        Some(identity(row, attributes)?),
        Some(text(state, "avg_px_assumption")?.parse()?),
    );
    Ok(business_report(json!(report)))
}
fn book(state: &Value, request: &Value) -> Result<Value> {
    let row = &state["position_row"];
    let total = count(row, "Position")?;
    let today = count(row, "TodayPosition")?;
    ensure!(today <= total, "Invalid historical aggregate profile");
    let yesterday = total - today;
    let (mut ft, mut fy) = (0u64, 0u64);
    for envelope in state["active_close_orders"]
        .as_array()
        .context("Expected active order array")?
    {
        ensure!(
            envelope["acknowledged_assumption"] == true,
            "Only explicit accepted orders modeled"
        );
        let order = &envelope["fields"];
        ensure!(
            order["CombHedgeFlag"] == row["HedgeFlag"]
                && order["InvestUnitID"] == row["InvestUnitID"]
                && order["Direction"] == "1",
            "Active reservation identity mismatch"
        );
        ensure!(
            count(order, "VolumeTraded")? == 0,
            "Only unfilled active orders modeled"
        );
        let remaining = count(order, "VolumeTotal")?;
        match text(order, "CombOffsetFlag")? {
            "3" => ft += remaining,
            "4" => fy += remaining,
            _ => anyhow::bail!("Only explicit close offsets modeled"),
        }
    }
    ensure!(
        ft <= today && fy <= yesterday,
        "Reservation exceeds explicit bucket"
    );
    let available = today - ft;
    ensure!(
        request["Direction"] == "1" && request["CombOffsetFlag"] == "3",
        "Bounded close-today request only"
    );
    let identity_matches = request["CombHedgeFlag"] == row["HedgeFlag"]
        && request["InvestUnitID"] == row["InvestUnitID"];
    Ok(
        json!({"total":total,"today":today,"yesterday":yesterday,"raw_YdPosition":row["YdPosition"],
        "frozen_today":ft,"frozen_yesterday":fy,"available_today":available,"available_yesterday":yesterday-fy,
        "request_permitted":identity_matches&&count(request,"VolumeTotalOriginal")?<=available}),
    )
}
fn order_report(raw: &Value) -> Result<Value> {
    ensure!(
        raw["Direction"] == "1" && raw["OrderStatus"] == "3",
        "Synthetic accepted sell order only"
    );
    ensure!(
        matches!(text(raw, "CombOffsetFlag")?, "3" | "4"),
        "Explicit close offsets only"
    );
    let mut report = OrderStatusReport::new(
        AccountId::from("CTP-A"),
        InstrumentId::from("I.CTP"),
        None,
        VenueOrderId::from(text(raw, "OrderSysID")?),
        Some(OrderSide::Sell),
        OrderType::Limit,
        TimeInForce::Day,
        OrderStatus::Accepted,
        Quantity::from(count(raw, "VolumeTotalOriginal")?.to_string().as_str()),
        Quantity::from(count(raw, "VolumeTraded")?.to_string().as_str()),
        UnixNanos::from(1),
        UnixNanos::from(1),
        UnixNanos::from(1),
        None,
    )
    .with_reduce_only(true);
    report.price = Some(Price::from(text(raw, "LimitPrice")?));
    Ok(business_report(json!(report)))
}
fn run(spec: &Value) -> Result<Value> {
    ensure!(
        spec["id"] == "CTP-FIELD-DIFF-008"
            && spec["origin"]
                == "synthetic_authored_ctp_shaped_counterexamples_not_captured_callbacks"
            && spec["profile"]
                == "HISTORICAL_GUIDE_AGGREGATE_PLUS_EXPLICIT_ACTIVE_CLOSE_ORDERS_NOT_CURRENT_MARKET_RULES",
        "Explicit artificial profile required"
    );
    let mut records = vec![];
    for case in spec["cases"].as_array().context("Expected cases")? {
        let (a, b) = (&case["a"], &case["b"]);
        let (observed, details) = if case["kind"] == "position" {
            let (pa, pb) = (project(a, false)?, project(b, false)?);
            let (aa, ab) = (project(a, true)?, project(b, true)?);
            let (ba, bb) = (book(a, &case["request"])?, book(b, &case["request"])?);
            (
                json!({"side_projection_equal":pa==pb,"attribute_identity_differs":aa["venue_position_id"]!=ab["venue_position_id"],
                "raw_position_row_equal":a["position_row"]==b["position_row"],
                "available_today":[ba["available_today"],bb["available_today"]],"request_permitted":[ba["request_permitted"],bb["request_permitted"]]}),
                json!({"side_projection_a":pa,"side_projection_b":pb,"attribute_projection_a":aa,"attribute_projection_b":ab,"business_a":ba,"business_b":bb}),
            )
        } else {
            ensure!(case["kind"] == "order", "Unknown case kind");
            let (pa, pb) = (order_report(a)?, order_report(b)?);
            (
                json!({"common_order_report_equal":pa==pb,"raw_offset_differs":a["CombOffsetFlag"]!=b["CombOffsetFlag"]}),
                json!({"order_report_a":pa,"order_report_b":pb}),
            )
        };
        let matched = observed == case["expected"];
        records.push(json!({"id":case["id"],"matched":matched,"observed":observed,"expected":case["expected"],"details":details}));
    }
    Ok(
        json!({"id":"CTP-FIELD-DIFF-008","origin":spec["origin"],"spec":spec,"experiment_completed":true,
        "expectations_matched":records.iter().all(|r|r["matched"]==true),"live_node_runs":0,
        "official_adapter_runtime_executed":false,"ctp_full_compatibility":"UNVERIFIED","results":records}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(args.len() == 2, "ctp-field-differences <fixture> <output>");
    let spec: Value = serde_json::from_slice(&fs::read(&args[0])?)?;
    let output = run(&spec)?;
    fs::write(Path::new(&args[1]), serde_json::to_vec_pretty(&output)?)?;
    ensure!(
        output["expectations_matched"] == true,
        "Difference expectations unmet; inspect output"
    );
    println!("CTP field-loss witnesses recorded; no adapter support verdict inferred");
    Ok(())
}
