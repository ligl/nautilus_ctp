//! Process-isolated replay of adapter-owned facts through public startup reports.
#[allow(dead_code)]
#[path = "funds-fees.rs"]
mod probe;

use anyhow::{Result, ensure};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::{
    enums::{OrderSide, OrderStatus, PositionSide, TimeInForce},
    events::OrderFilled,
    identifiers::{ClientId, Venue},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{Currency, Money},
};
use serde_json::{Value, json};
use std::{collections::HashSet, fs, io::Write, path::Path, process::Command};

fn read(path: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn persist(path: impl AsRef<Path>, value: &Value) -> Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    Ok(())
}
fn binding(fill: &Value) -> Value {
    let mut key = json!({});
    for field in [
        "account_id",
        "instrument_id",
        "venue_order_id",
        "trade_id",
        "ts_event",
    ] {
        key[field] = fill[field].clone();
    }
    key
}
fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn stage(id: &str, dir: &Path, output: &Path) -> Result<()> {
    let spec = read(dir.join("spec.json"))?;
    let mut fixture = spec["base_fixture"].clone();
    if id == "source" {
        let mut result = runtime()?.block_on(probe::run(
            &fixture,
            None,
            Some(json!({"id":"history_source","route":"live","fee":null,"knowledge":"UNKNOWN"})),
        ))?;
        result["process_id"] = json!(std::process::id());
        persist(output, &result)?;
        return Ok(());
    }
    let mut ledger = read(dir.join("ledger.json"))?;
    let mut authority = read(dir.join("fee-authority.json"))?;
    match id {
        "unknown_fee" => authority["amount"] = Value::Null,
        "wrong_binding" => authority["binding"]["trade_id"] = json!("OTHER-TRADE"),
        "incomplete_history" => ledger["coverage"]["complete_from_empty"] = json!(false),
        "ambiguous_owner" => ledger["ownership"]["exclusive_instrument"] = json!(false),
        "no_claim" | "claim_first" | "claim_second" => {}
        _ => anyhow::bail!("Unknown stage {id}"),
    }
    let raw = &ledger["source_fill"];
    let reason = if authority["amount"].is_null() {
        Some("PENDING_PER_FILL_FEE")
    } else if authority["binding"] != binding(raw) {
        Some("FEE_BINDING_MISMATCH")
    } else if ledger["coverage"]["complete_from_empty"] != true {
        Some("INCOMPLETE_HISTORY")
    } else if ledger["ownership"]["exclusive_instrument"] != true {
        Some("AMBIGUOUS_OWNERSHIP")
    } else {
        None
    };
    if let Some(reason) = reason {
        persist(
            output,
            &json!({"id":id,"process_id":std::process::id(),"node_run":false,
            "adapter_gate":reason,"ledger_input":ledger,"fee_authority_input":authority}),
        )?;
        return Ok(());
    }
    // Bounded adapter projection: one opening fill, complete history from empty.
    let fill: OrderFilled = serde_json::from_value(raw.clone())?;
    ensure!(fill.order_side == OrderSide::Buy && fill.commission.is_none());
    ensure!(
        raw["strategy_id"] == "Probe-001"
            && ledger["ownership"]["strategy_id"] == raw["strategy_id"]
    );
    let fee = Money::from_decimal(
        authority["amount"].as_str().unwrap().parse()?,
        Currency::CNY(),
    )?;
    let collection = UnixNanos::from(fill.ts_event.as_u64() + 1);
    let mut mass = ExecutionMassStatus::new(
        ClientId::from("FUND-CLIENT"),
        fill.account_id,
        Venue::from("FUNDCTP"),
        collection,
        None,
    );
    let mut order = OrderStatusReport::new(
        fill.account_id,
        fill.instrument_id,
        Some(fill.client_order_id),
        fill.venue_order_id,
        Some(fill.order_side),
        fill.order_type,
        TimeInForce::Day,
        OrderStatus::Filled,
        fill.last_qty,
        fill.last_qty,
        fill.ts_event,
        fill.ts_event,
        collection,
        Some(UUID4::new()),
    );
    order.price = Some(fill.last_px);
    order.avg_px = Some(fill.last_px.as_decimal());
    order.venue_position_id = fill.position_id;
    mass.add_order_reports(vec![order]);
    mass.add_fill_reports(vec![FillReport::new(
        fill.account_id,
        fill.instrument_id,
        fill.venue_order_id,
        fill.trade_id,
        fill.order_side,
        fill.last_qty,
        fill.last_px,
        fee,
        fill.liquidity_side,
        Some(fill.client_order_id),
        fill.position_id,
        fill.ts_event,
        collection,
        None,
    )]);
    mass.add_position_reports(vec![PositionStatusReport::new(
        fill.account_id,
        fill.instrument_id,
        PositionSide::Long,
        fill.last_qty,
        collection,
        collection,
        None,
        fill.position_id,
        Some(fill.last_px.as_decimal()),
    )]);
    fixture["fee_account"] = spec["resolved_account"].clone();
    let case = json!({"id":id,"route":"recovery_history","fee":authority["amount"],"knowledge":"KNOWN",
        "aggregate_fee":authority["amount"],"history_mass":mass,"generate_missing_orders":false,
        "claim_exclusive_instrument":id!="no_claim"});
    let mut result = runtime()?.block_on(probe::run(&fixture, None, Some(case)))?;
    result["process_id"] = json!(std::process::id());
    result["ledger_input"] = ledger;
    result["fee_authority_input"] = authority;
    persist(output, &result)?;
    Ok(())
}

fn checks(source: &Value, result: &Value) -> Value {
    let fills = result["assessment"]["order_fill_facts"].as_array().unwrap();
    let positions = result["observed"]["positions"].as_array().unwrap();
    let orders = result["observed"]["orders"].as_array().unwrap();
    let identity_fields = [
        "account_id",
        "instrument_id",
        "client_order_id",
        "venue_order_id",
        "trade_id",
        "position_id",
        "ts_event",
        "order_side",
        "order_type",
        "last_qty",
        "last_px",
        "currency",
    ];
    let identity = fills.len() == 1 && identity_fields.iter().all(|f| fills[0][*f] == source[*f]);
    let ownership = fills.len() == 1
        && positions.len() == 1
        && orders.len() == 1
        && fills[0]["strategy_id"] == source["strategy_id"]
        && positions[0]["strategy_id"] == source["strategy_id"]
        && orders[0]["strategy_id"] == source["strategy_id"];
    let fee = fills.len() == 1
        && fills[0]["commission"] == "2.50 CNY"
        && positions.len() == 1
        && positions[0]["commissions"]["CNY"] == "2.50 CNY";
    let strategy_view = result["strategy_events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "strategy_recovery_view")
        .unwrap()["event"]
        .as_array()
        .unwrap();
    let strategy_reads_owned = strategy_view.len() == 1
        && strategy_view[0]["id"] == source["position_id"]
        && strategy_view[0]["quantity"] == "1"
        && strategy_view[0]["commissions"]["CNY"] == "2.50 CNY"
        && strategy_view[0]["realized_pnl"] == "-2.50 CNY";
    json!({"original_identity_quantity_price_time":identity,"strategy_ownership_preserved":ownership,
        "position_id_and_quantity":positions.len()==1 && positions[0]["id"]==source["position_id"] && positions[0]["quantity"]=="1",
        "order_and_position_fee":fee,"portfolio_net_pnl":result["observed"]["portfolio_realized"]=="-2.50",
        "strategy_reads_owned_position_and_fee":strategy_reads_owned,
        "authoritative_account_equity":result["observed"]["portfolio_equity"]=="997.50",
        "no_transport_resubmission":result["transport_commands"].as_array().unwrap().is_empty(),
        "startup_reached_strategy":result["startup_strategy_started"]==true && result["run_error"].is_null()})
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--stage") {
        ensure!(args.len() == 4, "--stage <id> <directory> <output>");
        return stage(&args[1], Path::new(&args[2]), Path::new(&args[3]));
    }
    ensure!(
        args.len() == 3,
        "fee-history <spec.json> <new-work-directory> <output.json>"
    );
    let spec = read(&args[0])?;
    ensure!(spec["origin"] == "synthetic_authored_business_examples_not_counter_callbacks");
    let dir = Path::new(&args[1]);
    ensure!(
        !dir.exists(),
        "Use a new work directory so old files cannot supply recovery inputs"
    );
    fs::create_dir_all(dir)?;
    persist(dir.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let launch = |id: &str| -> Result<Value> {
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
        read(output)
    };
    let source = launch("source")?; // Child fully exits before recovery inputs exist.
    ensure!(source["run_error"].is_null() && source["startup_strategy_started"] == true);
    let receipts: Vec<_> = source["strategy_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "strategy_filled")
        .collect();
    ensure!(receipts.len() == 1 && source["transport_commands"].as_array().unwrap().len() == 1);
    let fill = receipts[0]["event"].clone();
    ensure!(fill["commission"].is_null() && source["observed"]["portfolio_realized"] == "0.00");
    persist(
        dir.join("ledger.json"),
        &json!({"origin":spec["origin"],"source_fill":fill,
        "source_command":source["transport_commands"][0],"coverage":spec["coverage"],"ownership":spec["ownership"]}),
    )?;
    persist(
        dir.join("fee-authority.json"),
        &json!({"origin":spec["origin"],"binding":binding(&fill),
        "amount":spec["resolved_per_fill_fee"],"authority_note":spec["authority_note"]}),
    )?;
    let ledger_bytes = fs::read(dir.join("ledger.json"))?;
    let authority_bytes = fs::read(dir.join("fee-authority.json"))?;
    let mut results = vec![json!({"stage":"source","result":source})];
    let mut pids = HashSet::new();
    pids.insert(results[0]["result"]["process_id"].as_u64().unwrap());
    for id in [
        "no_claim",
        "claim_first",
        "claim_second",
        "unknown_fee",
        "wrong_binding",
        "incomplete_history",
        "ambiguous_owner",
    ] {
        let result = launch(id)?;
        ensure!(
            pids.insert(result["process_id"].as_u64().unwrap()),
            "Stages must use distinct processes"
        );
        let assertions = if result["node_run"] == true {
            checks(&fill, &result)
        } else {
            json!({"adapter_gate_prevented_core_run":true})
        };
        if matches!(id, "claim_first" | "claim_second") {
            ensure!(
                assertions.as_object().unwrap().values().all(|v| v == true),
                "Claimed replay failed {id}: {assertions}"
            );
        } else if id == "no_claim" {
            ensure!(
                assertions["strategy_ownership_preserved"] == false,
                "Control unexpectedly kept ownership"
            );
            ensure!(
                assertions
                    .as_object()
                    .unwrap()
                    .iter()
                    .all(|(k, v)| matches!(
                        k.as_str(),
                        "strategy_ownership_preserved" | "strategy_reads_owned_position_and_fee"
                    ) || v == true)
            );
            ensure!(assertions["strategy_reads_owned_position_and_fee"] == false);
        } else {
            let expected = match id {
                "unknown_fee" => "PENDING_PER_FILL_FEE",
                "wrong_binding" => "FEE_BINDING_MISMATCH",
                "incomplete_history" => "INCOMPLETE_HISTORY",
                _ => "AMBIGUOUS_OWNERSHIP",
            };
            ensure!(result["adapter_gate"] == expected && result["node_run"] == false);
        }
        results.push(json!({"stage":id,"assertions":assertions,"result":result}));
    }
    ensure!(
        ledger_bytes == fs::read(dir.join("ledger.json"))?
            && authority_bytes == fs::read(dir.join("fee-authority.json"))?,
        "Recovery stages must not overwrite source facts or authority"
    );
    persist(
        &args[2],
        &json!({"id":"FEE-HISTORY-003","origin":spec["origin"],"experiment_completed":true,
        "ctp_full_compatibility":"UNVERIFIED","distinct_child_processes":pids.len(),
        "source_unknown_commission_preserved":read(dir.join("ledger.json"))?["source_fill"]["commission"].is_null(),
        "persisted_ledger_and_authority_bytes_unchanged":true,
        "spec":spec,"results":results}),
    )?;
    println!(
        "4 real nodes, 4 adapter gates, 8 independent processes recorded; full CTP support remains unverified"
    );
    Ok(())
}
