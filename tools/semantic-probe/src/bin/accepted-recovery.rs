//! Resume a real accepted order using Core-owned persistent cache loading.
#[allow(dead_code)]
#[path = "ctp-close-reconstruction.rs"]
mod reconstruction;
#[allow(dead_code)]
#[path = "close-buckets.rs"]
mod workflow;
use anyhow::{Context, Result, ensure};
use nautilus_common::messages::execution::SubmitOrder;
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{OrderStatus, TimeInForce},
    identifiers::VenueOrderId,
    reports::OrderStatusReport,
    types::{Price, Quantity},
};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command};
fn read(path: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write(path: impl AsRef<Path>, data: &Value) -> Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(&serde_json::to_vec_pretty(data)?)?;
    f.sync_all()?;
    Ok(())
}
fn events<'a>(r: &'a Value, kind: &str) -> Vec<&'a Value> {
    r["strategy_events"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|e| e["kind"] == kind)
                .map(|e| &e["event"])
                .collect()
        })
        .unwrap_or_default()
}
fn row(spec: &Value, cache: &Path) -> Value {
    json!({"id":"accepted_source","route":"close_buckets","fee":"0","knowledge":"KNOWN","order":spec["order"],
        "history_mass":workflow::seed(),"bucket_initial":spec["bucket_initial"],"claim_exclusive_instrument":true,
        "generate_missing_orders":false,"fill_repetitions":1,"cache_file":cache.to_str().unwrap()})
}

fn attach_ctp_query(
    id: &str,
    fixture: &Value,
    accepted: &Value,
    frame: &mut Value,
) -> Result<Value> {
    let mut input = fixture["base"].clone();
    let system_id = accepted["venue_order_id"]
        .as_str()
        .context("RECOVERY_VENUE_ID_MISSING")?;
    let active = &mut input["order"][0]["data"];
    // The raw-shaped fixture emulates a complete query for the source's accepted, unfilled order.
    active["VolumeTotalOriginal"] = json!(2);
    active["VolumeTraded"] = json!(0);
    active["OrderStatus"] = json!("3");
    active["OrderSysID"] = json!(system_id);
    match id {
        "ctp_query_resume" => {}
        "ctp_query_wrong_id" => active["OrderSysID"] = json!("SYNTHETIC-OTHER-SYSTEM-ID"),
        "ctp_query_wrong_offset" => {
            active["CombOffsetFlag"] = json!("4");
            input["position"][0]["data"]["ShortFrozen"] = json!(0);
            input["position"][1]["data"]["ShortFrozen"] = json!(2);
        }
        "ctp_query_incomplete" => input["order"][1]["is_last"] = json!(false),
        "ctp_query_uncertain_cut" => input["coherent_cut"] = json!(false),
        _ => anyhow::bail!("Unknown CTP query stage"),
    }
    let snapshot = reconstruction::reconstruct(&input, &fixture["scope"])?;
    let active = snapshot["active_closes"]
        .as_object()
        .context("RECOVERY_ACTIVE_QUERY_MISSING")?;
    ensure!(
        active.len() == 1 && active.contains_key(system_id),
        "RECOVERY_CTP_ORDER_ID_MISMATCH"
    );
    ensure!(
        active[system_id]["offset"] == "3"
            && frame["command"]["order_init"]["tags"] == json!(["ctp.offset=CLOSE_TODAY"]),
        "RECOVERY_CTP_OFFSET_MISMATCH"
    );
    ensure!(
        snapshot["book"] == frame["book"] && active[system_id]["remaining"] == frame["remaining"],
        "RECOVERY_CTP_FREEZE_MISMATCH"
    );
    // Feed the reconstructed book into the actual recovery path after the cross-check.
    frame["book"] = snapshot["book"].clone();
    Ok(
        json!({"scope":fixture["scope"],"restored_venue_order_id":system_id,
        "active_order":input["order"][0]["data"],"snapshot":snapshot}),
    )
}

pub(crate) fn stage(id: &str, dir: &Path) -> Result<Value> {
    let spec = read(dir.join("spec.json"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if id == "source" {
        let mut case = row(&spec, &dir.join("source-cache.json"));
        case["stop_at_accepted"] = json!(true);
        let mut result = runtime.block_on(workflow::run_case(&spec["base_fixture"], case))?;
        let frames = events(&result, "bucket_durable_state");
        ensure!(
            frames.len() == 1,
            "Source must reach real Accepted and save its actual reservation"
        );
        write(dir.join("source-freeze.json"), frames[0])?;
        result["process_id"] = json!(std::process::id());
        return Ok(result);
    }
    let source = read(dir.join("source.json"))?;
    let freeze = dir.join(format!("{id}-freeze.json"));
    if id == "freeze_corrupt" {
        fs::write(&freeze, b"{broken")?;
    } else if id != "freeze_missing" {
        fs::copy(dir.join("source-freeze.json"), &freeze)?;
    }
    let mut frame = match read(&freeze) {
        Ok(frame) => frame,
        Err(error) => {
            return Ok(
                json!({"node_run":false,"business_state":"RECOVERY_REQUIRED",
            "reason":format!("RECOVERY_FREEZE_UNREADABLE: {error}"),"process_id":std::process::id()}),
            );
        }
    };
    let mut database = read(dir.join("source-cache.json"))?;
    match id {
        "freeze_mismatch" => frame["book"]["frozen_today"] = json!(1),
        "stage_unknown" => frame["stage"] = json!("UNKNOWN"),
        "tags_lost" => database["orders"]["BUCKET-CLOSE"][0]["Initialized"]["tags"] = Value::Null,
        "position_index_lost" => {
            database["index_position"]
                .as_object_mut()
                .unwrap()
                .remove("BUCKET-CLOSE");
        }
        "client_index_lost" => {
            database["index_client"]
                .as_object_mut()
                .unwrap()
                .remove("BUCKET-CLOSE");
        }
        "resume_first"
        | "resume_second"
        | "query_fail"
        | "query_incomplete"
        | "query_order_missing"
        | "ctp_query_resume"
        | "ctp_query_wrong_id"
        | "ctp_query_wrong_offset"
        | "ctp_query_incomplete"
        | "ctp_query_uncertain_cut" => {}
        _ => anyhow::bail!("Unknown stage {id}"),
    }
    let cache = dir.join(format!("{id}-cache.json"));
    write(&cache, &database)?;
    let cmd: SubmitOrder = serde_json::from_value(frame["command"].clone())?;
    let target = source["observed"]["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == "BUCKET-CLOSE")
        .unwrap();
    let accepted = target["events"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| e.get("Accepted"))
        .unwrap();
    let mut ctp_query = None;
    if id.starts_with("ctp_query_") {
        match attach_ctp_query(id, &spec["ctp_query_fixture"], accepted, &mut frame) {
            Ok(snapshot) => ctp_query = Some(snapshot),
            Err(error) => {
                return Ok(
                    json!({"node_run":false,"business_state":"RECOVERY_REQUIRED",
                "reason":error.to_string(),"process_id":std::process::id()}),
                );
            }
        }
    }
    let ts = UnixNanos::from(accepted["ts_event"].as_u64().unwrap());
    let mut mass = workflow::seed();
    mass.ts_init = UnixNanos::from(ts.as_u64() + 1);
    let report_identity = ctp_query
        .as_ref()
        .map_or(cmd.client_order_id.as_str(), |query| {
            query["restored_venue_order_id"]
                .as_str()
                .expect("Validated query order identity")
        });
    let (report_quantity, report_filled) =
        ctp_query
            .as_ref()
            .map_or((Quantity::from("2"), Quantity::from("0")), |query| {
                let active = &query["active_order"];
                (
                    Quantity::from(active["VolumeTotalOriginal"].to_string().as_str()),
                    Quantity::from(active["VolumeTraded"].to_string().as_str()),
                )
            });
    let mut report = OrderStatusReport::new(
        accepted["account_id"].as_str().unwrap().into(),
        cmd.instrument_id,
        Some(cmd.client_order_id),
        VenueOrderId::from(report_identity),
        Some(cmd.order_init.order_side),
        cmd.order_init.order_type,
        TimeInForce::Day,
        OrderStatus::Accepted,
        report_quantity,
        report_filled,
        ts,
        ts,
        mass.ts_init,
        None,
    );
    report.price = Some(Price::from("105"));
    report.venue_position_id = cmd.position_id;
    if id != "query_order_missing" {
        mass.add_order_reports(vec![report]);
    }
    let mut case = row(&spec, &cache);
    case["id"] = json!(id);
    case["history_mass"] = json!(mass);
    case["resume_accepted"] = json!(true);
    case["submit_gate_mode"] = spec["submit_gate_mode"].clone();
    case["bucket_restore"] = frame.clone();
    case["public_bucket_data"] = json!(ctp_query.is_some());
    case["query_fail"] = json!(id == "query_fail");
    case["query_incomplete"] = json!(id == "query_incomplete");
    let result = runtime.block_on(workflow::run_case(&spec["base_fixture"], case));
    let mut result = match result {
        Ok(result) => result,
        Err(error) if error.to_string().starts_with("RECOVERY_") => {
            json!({"node_run":false,"business_state":"RECOVERY_REQUIRED","reason":error.to_string()})
        }
        Err(error) => return Err(error),
    };
    result["process_id"] = json!(std::process::id());
    result["persisted_freeze_input"] = frame;
    if let Some(query) = ctp_query {
        result["ctp_query"] = query;
    }
    Ok(result)
}
fn assess(id: &str, result: &Value, spec: &Value) -> Value {
    let ready = events(result, "bucket_recovery_ready").len() == 1;
    let submissions = result["transport_commands"].as_array().map_or(0, Vec::len);
    let checkpoints = events(result, "bucket_checkpoint");
    let trace:Vec<_>=checkpoints.iter().map(|c|json!({"phase":c["phase"],"book":c["book"],"core_order":c["core_order"],"strategy_positions":c["strategy_positions"]})).collect();
    if id == "source" {
        let count = events(result, "bucket_transport_submit").len();
        return json!({"outcome":"SOURCE_ACCEPTED_SAVED","assertions":{"one_submit":count==1 && submissions==1,
            "node_completed":result["node_run"]==true && result["run_error"].is_null(),
            "accepted_frozen_snapshot":checkpoints.last().is_some_and(|c|c["phase"]=="accepted"&&c["book"]==spec["expected_ready_book"]),
            "no_fill_before_exit":events(result,"strategy_filled").is_empty(),"one_durable_frame":events(result,"bucket_durable_state").len()==1},"trace":trace});
    }
    let no_submit = submissions == 0 && events(result, "bucket_transport_submit").is_empty();
    if id.starts_with("ctp_query_") {
        if id == "ctp_query_resume" {
            let public = events(result, "bucket_public_observed");
            let matched = public.len() == 3
                && public
                    .iter()
                    .zip([
                        ("restored", "initial"),
                        ("filled", "filled"),
                        ("canceled", "canceled"),
                    ])
                    .all(|(row, (observed, expected))| {
                        row["phase"] == observed
                            && row["book"] == spec["expected_resume"][expected]["book"]
                    });
            let orders_match = trace.len() == 3
                && trace
                    .iter()
                    .zip(["initial", "filled", "canceled"])
                    .all(|(row, phase)| {
                        let expected = &spec["expected_resume"][phase];
                        row["phase"] == phase
                            && row["core_order"]["status"] == expected["status"]
                            && row["core_order"]["filled"] == expected["filled"]
                            && row["core_order"]["leaves"] == expected["leaves"]
                            && row["core_order"]["id"] == "BUCKET-CLOSE"
                            && row["core_order"]["strategy_id"] == "Probe-001"
                            && row["strategy_positions"]
                                .as_array()
                                .is_some_and(|positions| {
                                    positions.len() == 1
                                        && positions[0]["quantity"] == expected["core_quantity"]
                                        && positions[0]["id"] == "A-I-L"
                                        && positions[0]["strategy_id"] == "Probe-001"
                                })
                    });
            return json!({"outcome":"CTP_QUERY_RESUME_PASS","assertions":{
                "node_completed":result["node_run"]==true && result["run_error"].is_null(),
                "reconciled_query_used":result["ctp_query"]["snapshot"]["book"]==spec["expected_ready_book"],
                "public_restored_and_followup_buckets":matched,"core_order_and_position_trace":orders_match,
                "no_resubmit":no_submit,"business_ready":ready,
                "one_fill_one_cancel":events(result,"strategy_filled").len()==1 && events(result,"strategy_canceled").len()==1,
                "no_harness_error":events(result,"bucket_harness_error").is_empty()},"core_trace":trace,"public_trace":public});
        }
        let expected_reason = match id {
            "ctp_query_wrong_id" => "RECOVERY_CTP_ORDER_ID_MISMATCH",
            "ctp_query_wrong_offset" => "RECOVERY_CTP_OFFSET_MISMATCH",
            "ctp_query_incomplete" => "INCOMPLETE_QUERY",
            "ctp_query_uncertain_cut" => "SNAPSHOT_BOUNDARY_UNKNOWN",
            _ => unreachable!(),
        };
        return json!({"outcome":"RECOVERY_REQUIRED_PROTECTION","assertions":{
            "failed_before_node":result["node_run"]==false && result["business_state"]=="RECOVERY_REQUIRED",
            "expected_reason":result["reason"]==expected_reason,"no_resubmit":no_submit,
            "no_public_availability":events(result,"bucket_public_observed").is_empty()}});
    }
    if ready {
        let phases = ["initial", "filled", "canceled"];
        let trace_match = checkpoints.len() == 3
            && checkpoints.iter().zip(phases).all(|(actual, phase)| {
                let expected = &spec["expected_resume"][phase];
                let positions = actual["strategy_positions"].as_array().unwrap();
                actual["phase"] == phase
                    && actual["book"] == expected["book"]
                    && actual["core_order"]["status"] == expected["status"]
                    && actual["core_order"]["filled"] == expected["filled"]
                    && actual["core_order"]["leaves"] == expected["leaves"]
                    && actual["core_order"]["id"] == "BUCKET-CLOSE"
                    && actual["core_order"]["strategy_id"] == "Probe-001"
                    && positions.len() == 1
                    && positions[0]["id"] == "A-I-L"
                    && positions[0]["strategy_id"] == "Probe-001"
                    && positions[0]["quantity"] == expected["core_quantity"]
            });
        return json!({"outcome":"ACCEPTED_LIVE_RESUME_PASS",
            "assertions":{"expected_positive_case":matches!(id,"resume_first"|"resume_second"),
                "node_completed":result["node_run"]==true && result["run_error"].is_null(),
                "no_resubmit":no_submit,"native_live_resume_ready":ready,"trace_matches":trace_match,
                "one_fill_one_cancel":events(result,"strategy_filled").len()==1 && events(result,"bucket_transport_cancel").len()==1 && events(result,"strategy_canceled").len()==1,
                "no_harness_error":events(result,"bucket_harness_error").is_empty(),"portfolio_realized":result["observed"]["portfolio_realized"]=="5.00"},"trace":trace});
    }
    let protected = if result["node_run"] == false {
        result["business_state"] == "RECOVERY_REQUIRED"
    } else {
        !events(result, "bucket_recovery_blocked").is_empty()
            || result["startup_strategy_started"] == false
    };
    json!({"outcome":"RECOVERY_REQUIRED_PROTECTION","assertions":{"no_resubmit":no_submit,"not_business_ready":!ready,
        "protected":protected,"no_fill_or_cancel":events(result,"strategy_filled").is_empty()&&events(result,"bucket_transport_cancel").is_empty(),
        "frozen_not_released":checkpoints.iter().all(|c|c["book"]==spec["expected_ready_book"])},"trace":trace})
}
fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--stage") {
        ensure!(args.len() == 4, "--stage id dir output");
        return write(&args[3], &stage(&args[1], Path::new(&args[2]))?);
    }
    let ctp_query = if args.first().is_some_and(|a| a == "--ctp-query") {
        ensure!(
            args.len() == 5,
            "--ctp-query <query-fixture> <spec> <new-directory> <output>"
        );
        args.remove(0);
        Some(read(args.remove(0))?)
    } else {
        None
    };
    ensure!(
        args.len() == 3,
        "accepted-recovery <spec> <new-directory> <output>"
    );
    let mut spec = read(&args[0])?;
    ensure!(spec["origin"] == "synthetic_authored_business_examples_not_counter_callbacks");
    let query_mode = ctp_query.is_some();
    if let Some(fixture) = ctp_query {
        ensure!(fixture["origin"] == "synthetic_shfe_split_long_position_candidate");
        spec["ctp_query_fixture"] = fixture;
    }
    let dir = Path::new(&args[1]);
    ensure!(!dir.exists(), "Use a new directory");
    fs::create_dir_all(dir)?;
    write(dir.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let mut records = vec![];
    let mut source_bytes = None;
    let default_stages = [
        "source",
        "resume_first",
        "resume_second",
        "tags_lost",
        "position_index_lost",
        "client_index_lost",
        "freeze_missing",
        "freeze_corrupt",
        "freeze_mismatch",
        "stage_unknown",
        "query_fail",
        "query_incomplete",
        "query_order_missing",
    ];
    let query_stages = [
        "source",
        "ctp_query_resume",
        "ctp_query_wrong_id",
        "ctp_query_wrong_offset",
        "ctp_query_incomplete",
        "ctp_query_uncertain_cut",
    ];
    for &id in if query_mode {
        &query_stages[..]
    } else {
        &default_stages[..]
    } {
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
            "Stage {id} failed: {status}; inspect its log"
        );
        let result = read(output)?;
        let assessment = assess(id, &result, &spec);
        if id == "source" {
            source_bytes = Some((
                fs::read(dir.join("source-cache.json"))?,
                fs::read(dir.join("source-freeze.json"))?,
            ));
        }
        records.push(json!({"id":id,"assessment":assessment,"result":result}));
    }
    let bytes = source_bytes.unwrap();
    ensure!(
        bytes.0 == fs::read(dir.join("source-cache.json"))?
            && bytes.1 == fs::read(dir.join("source-freeze.json"))?,
        "Source evidence changed"
    );
    let matched = records.iter().all(|r| {
        r["assessment"]["assertions"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == true)
    }) && records
        .iter()
        .filter(|r| matches!(r["id"].as_str(), Some("resume_first" | "resume_second")))
        .all(|r| r["assessment"]["outcome"] == "ACCEPTED_LIVE_RESUME_PASS");
    write(
        &args[2],
        &json!({"id":if query_mode {"CTP-CLOSE-QUERY-RESTART-015"} else {"ACCEPTED-RECOVERY-006"},"origin":spec["origin"],"spec":spec,"experiment_completed":true,
        "expectations_matched":matched,"ctp_full_compatibility":"UNVERIFIED","source_files_unchanged":true,"results":records}),
    )?;
    ensure!(matched, "Recovery expectations unmet; inspect saved output");
    println!("Accepted recovery experiment recorded; complete CTP remains unverified");
    Ok(())
}
