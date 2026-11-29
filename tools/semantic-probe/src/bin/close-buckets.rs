//! Real Core close flow compared against independently authored bucket traces.
#[allow(dead_code)]
#[path = "funds-fees.rs"]
mod probe;

use anyhow::{Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    identifiers::{AccountId, ClientId, InstrumentId, PositionId, TradeId, Venue, VenueOrderId},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{Currency, Money, Price, Quantity},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command};

fn read(path: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write(path: impl AsRef<Path>, v: &Value) -> Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(&serde_json::to_vec_pretty(v)?)?;
    f.sync_all()?;
    Ok(())
}
pub fn seed() -> ExecutionMassStatus {
    let account = AccountId::from("FUNDCTP-A");
    let instrument = InstrumentId::from("I.FUNDCTP");
    let pid = PositionId::from("A-I-L");
    let now = UnixNanos::from(1_794_300_001_000_000_000);
    let mut mass = ExecutionMassStatus::new(
        ClientId::from("FUND-CLIENT"),
        account,
        Venue::from("FUNDCTP"),
        now,
        None,
    );
    for (id, qty, ts) in [
        ("YESTERDAY-OPEN", "2", 1_794_213_600_000_000_000),
        ("TODAY-OPEN", "3", 1_794_300_000_000_000_000),
    ] {
        let ts = UnixNanos::from(ts);
        let venue = VenueOrderId::from(id);
        let qty = Quantity::from(qty);
        let mut order = OrderStatusReport::new(
            account,
            instrument,
            None,
            venue,
            Some(OrderSide::Buy),
            OrderType::Limit,
            TimeInForce::Day,
            OrderStatus::Filled,
            qty,
            qty,
            ts,
            ts,
            now,
            None,
        );
        order.price = Some(Price::from("100"));
        order.avg_px = Some(Decimal::from(100));
        order.venue_position_id = Some(pid);
        mass.add_order_reports(vec![order]);
        mass.add_fill_reports(vec![FillReport::new(
            account,
            instrument,
            venue,
            TradeId::from(id),
            OrderSide::Buy,
            qty,
            Price::from("100"),
            Money::new(0.0, Currency::CNY()),
            LiquiditySide::Taker,
            None,
            Some(pid),
            ts,
            now,
            None,
        )]);
    }
    mass.add_position_reports(vec![PositionStatusReport::new(
        account,
        instrument,
        PositionSide::Long,
        Quantity::from("5"),
        now,
        now,
        None,
        Some(pid),
        Some(Decimal::from(100)),
    )]);
    mass
}
pub async fn run_case(fixture: &Value, case: Value) -> Result<Value> {
    probe::run(fixture, None, Some(case)).await
}
fn assess(case: &Value, result: &Value, legacy_book: bool) -> Value {
    let events = result["strategy_events"].as_array().unwrap();
    let checkpoints: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "bucket_checkpoint")
        .map(|e| e["event"].clone())
        .collect();
    let mut trace = vec![];
    for (index, expected) in case["expected_trace"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let actual = checkpoints.get(index).cloned().unwrap_or(Value::Null);
        let positions = actual["strategy_positions"].as_array();
        let order = &actual["core_order"];
        let order_match = if expected["status"].is_null() {
            order.is_null()
        } else {
            order["status"] == expected["status"]
                && order["filled"] == expected["filled"]
                && order["leaves"] == expected["leaves"]
                && order["strategy_id"] == "Probe-001"
                && order["id"] == "BUCKET-CLOSE"
        };
        let position_match = positions.is_some_and(|ps| {
            ps.len() == 1
                && ps[0]["id"] == "A-I-L"
                && ps[0]["strategy_id"] == "Probe-001"
                && ps[0]["side"] == "LONG"
                && ps[0]["quantity"] == expected["core_quantity"]
        });
        trace.push(json!({"phase":expected["phase"],"phase_matches":actual["phase"]==expected["phase"],
            "bucket_state_matches":if legacy_book {actual["book"]==expected["book"]} else {actual["book"].is_null()},"core_order_matches":order_match,
            "strategy_position_matches":position_match,"expected":expected,"actual":actual}));
    }
    let count = |kind: &str| events.iter().filter(|e| e["kind"] == kind).count() as u64;
    let frozen_before_ack = if case["expected_cancels"] == 0 {
        true
    } else {
        let request = events
            .iter()
            .find(|e| e["kind"] == "bucket_transport_cancel")
            .unwrap();
        let expected = case["expected_trace"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["phase"] == "filled")
            .unwrap();
        request["event"]["book_before_ack"] == expected["book"]
    };
    let trace_matches = checkpoints.len() == trace.len()
        && trace.iter().all(|r| {
            [
                "phase_matches",
                "bucket_state_matches",
                "core_order_matches",
                "strategy_position_matches",
            ]
            .iter()
            .all(|k| r[*k] == true)
        });
    let assertions = json!({"node_completed":result["run_error"].is_null() && result["startup_strategy_started"]==true,
        "trace_matches":trace_matches,"client_submit_once":result["transport_commands"].as_array().unwrap().len()==1,
        "simulated_submit_count":count("bucket_transport_submit")==case["expected_sends"].as_u64().unwrap(),
        "strategy_cancel_reaches_client":count("bucket_transport_cancel")==case["expected_cancels"].as_u64().unwrap(),
        "cancel_ack_count":count("bucket_input_cancel_ack")==case["expected_cancels"].as_u64().unwrap(),
        "cancel_request_retains_frozen_before_ack":frozen_before_ack,
        "one_or_zero_strategy_fill":count("strategy_filled")==case["expected_fills"].as_u64().unwrap(),
        "counter_input_fill_count":count("bucket_input_fill")==case["expected_input_fills"].as_u64().unwrap(),
        "adapter_duplicate_count":events.iter().filter(|e|e["kind"]=="bucket_input_fill"&&e["event"]["disposition"]=="DUPLICATE").count() as u64==case["expected_duplicates"].as_u64().unwrap(),
        "no_harness_or_unexpected_risk_error":count("bucket_harness_error")==0 && count("bucket_unexpected_core_denial")==0,
        "portfolio_final_realized":result["observed"]["portfolio_realized"]==case["expected_final_realized"],
        "rejection_reason":case["expected_rejection"].is_null() || events.iter().any(|e|e["kind"]=="strategy_rejected" && e["event"]["reason"]==case["expected_rejection"])});
    json!({"assertions":assertions,"matched":assertions.as_object().unwrap().values().all(|v|v==true),"trace":trace})
}

fn assess_public(case: &Value, result: &Value) -> Value {
    let events = result["strategy_events"].as_array().unwrap();
    let public: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "bucket_public_observed")
        .map(|e| json!({"phase": e["event"]["phase"], "book": e["event"]["book"]}))
        .collect();
    let expected = case["expected_trace"].as_array().unwrap();
    let should_submit = case["expected_sends"] != 0;
    let expected: Vec<_> = expected
        .iter()
        .take(if should_submit { expected.len() } else { 1 })
        .map(|e| json!({"phase": e["phase"], "book": e["book"]}))
        .collect();
    let count = |kind| events.iter().filter(|e| e["kind"] == kind).count();
    let decision = events
        .iter()
        .find(|e| e["kind"] == "bucket_public_decision")
        .map(|e| &e["event"]);
    let expected_offset = case["order"]["tags"][0]
        .as_str()
        .unwrap()
        .strip_prefix("ctp.offset=")
        .unwrap();
    let expected_available = &expected[0]["book"][if expected_offset == "CLOSE_TODAY" {
        "available_today"
    } else {
        "available_yesterday"
    }];
    let expected_quantity = case["order"]["quantity"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let execution = if should_submit {
        assess(case, result, false)
    } else {
        json!({"matched": result["transport_commands"].as_array().unwrap().is_empty()
            && count("strategy_rejected") == 0 && count("strategy_denied") == 0
            && result["observed"]["positions"].as_array().is_some_and(|p| p.len() == 1 && p[0]["quantity"] == "5")})
    };
    let source_index = events
        .iter()
        .position(|e| e["kind"] == "bucket_public_observed");
    let submission = events
        .iter()
        .enumerate()
        .find(|(_, e)| e["kind"] == "bucket_transport_submit");
    let public_before_submit = if should_submit {
        source_index
            .zip(submission)
            .is_some_and(|(source_index, (command_index, e))| {
                source_index < command_index
                    && e["event"]["offset"] == expected_offset
                    && e["event"]["command"]["order_init"]["tags"] == case["order"]["tags"]
                    && e["event"]["command"]["position_id"] == case["order"]["position_id"]
            })
    } else {
        submission.is_none()
    };
    let checks = json!({
        "node_completed":result["run_error"].is_null() && result["startup_strategy_started"]==true,
        "one_public_subscription":count("bucket_public_subscribed")==1,
        "public_business_trace_matches":public==expected,
        "decision_uses_correct_bucket": count("bucket_public_decision")==1 && decision.is_some_and(|d| {
            d["offset"] == expected_offset && d["quantity"] == expected_quantity && d["available"] == *expected_available
        }),
        "strategy_skips_excess_quantity":count("bucket_public_skip")==usize::from(!should_submit),
        "public_data_precedes_matching_execution_command":public_before_submit,
        "expected_execution_result":execution["matched"]==true,
        "no_harness_error":count("bucket_harness_error")==0,
    });
    json!({"assertions":checks,"matched":checks.as_object().unwrap().values().all(|v|v==true),
        "public_trace":public,"expected_public_trace":expected,"execution":execution})
}

fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--stage") {
        ensure!(args.len() == 4, "--stage <case> <directory> <output>");
        let dir = Path::new(&args[2]);
        let spec = read(dir.join("spec.json"))?;
        let case = spec["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == args[1])
            .unwrap();
        let row = json!({"id":case["id"],"route":"close_buckets","fee":"0","knowledge":"KNOWN",
            "order":case["order"],"history_mass":seed(),"bucket_initial":spec["bucket_initial"],
            "fill_repetitions":case["fill_repetitions"],"claim_exclusive_instrument":true,"generate_missing_orders":false,
            "public_bucket_data":spec["public_bucket_data"]});
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut result = runtime.block_on(probe::run(&spec["base_fixture"], None, Some(row)))?;
        result["process_id"] = json!(std::process::id());
        return write(&args[3], &result);
    }
    let public = args.first().is_some_and(|a| a == "--public");
    if public {
        args.remove(0);
    }
    ensure!(
        args.len() == 3,
        "close-buckets [--public] <spec> <new-directory> <output>"
    );
    let mut spec = read(&args[0])?;
    ensure!(spec["origin"] == "synthetic_authored_business_examples_not_counter_callbacks");
    if public {
        spec["public_bucket_data"] = json!(true);
    }
    let dir = Path::new(&args[1]);
    ensure!(!dir.exists(), "Use a new directory");
    fs::create_dir_all(dir)?;
    write(dir.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let mut records = vec![];
    for case in spec["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let output = dir.join(format!("{id}.json"));
        let log = fs::File::create(dir.join(format!("{id}.log")))?;
        let status = Command::new(&exe)
            .args(["--stage", id])
            .arg(dir)
            .arg(&output)
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        ensure!(
            status.success(),
            "Stage {id} failed: {status}; inspect stage log"
        );
        let result = read(output)?;
        let assessment = if public {
            assess_public(case, &result)
        } else {
            assess(case, &result, true)
        };
        records.push(json!({"id":id,"case":case,"assessment":assessment,"result":result}));
    }
    let matched = records.iter().all(|r| r["assessment"]["matched"] == true);
    write(
        &args[2],
        &json!({"id":if public {"CTP-CLOSE-AVAILABILITY-013"} else {"CLOSE-BUCKETS-005"},"origin":spec["origin"],"spec":spec,
        "experiment_completed":true,"expectations_matched":matched,"ctp_full_compatibility":"UNVERIFIED","results":records}),
    )?;
    ensure!(
        matched,
        "Business trace did not match; inspect saved output"
    );
    println!("Five real Core traces matched; complete G1-04 and CTP remain unverified");
    Ok(())
}
