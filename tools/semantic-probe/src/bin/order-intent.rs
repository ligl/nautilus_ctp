//! G1-04 transport slice; event reconstruction is separate from live node restore.
#[allow(dead_code)]
#[path = "funds-fees.rs"]
mod probe;

use anyhow::{Result, ensure};
use nautilus_common::messages::execution::SubmitOrder;
use nautilus_model::{
    events::OrderEventAny,
    orders::{Order, OrderAny},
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
fn check_live(case: &Value, result: &Value) -> Value {
    let commands = result["transport_commands"].as_array().unwrap();
    let events = result["strategy_events"].as_array().unwrap();
    let requests: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "intent_transport_request")
        .collect();
    let rejected: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "strategy_rejected")
        .collect();
    let order = result["observed"]["orders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == case["order"]["id"])
        .unwrap();
    let expected = case["expected_offset"].as_str();
    let expected_tags = case["order"].get("tags").cloned().unwrap_or(Value::Null);
    let same = commands.len() == 1
        && commands[0]["order_init"]["tags"] == expected_tags
        && commands[0]["order_init"]["reduce_only"] == case["order"]["reduce_only"]
        && commands[0]["order_init"]["order_side"] == case["order"]["side"]
        && commands[0]["position_id"] == case["order"]["position_id"]
        && commands[0]["params"] == case["order"]["params"];
    let accepted = events
        .iter()
        .filter(|e| e["kind"] == "strategy_accepted")
        .count();
    json!({"strategy_started_and_node_completed":result["startup_strategy_started"]==true && result["run_error"].is_null(),
        "client_received_one_intact_command":same,
        "simulated_transport_matches_expected":if let Some(offset)=expected {requests.len()==1 && requests[0]["event"]["offset"]==offset} else {requests.is_empty()},
        "core_status_and_strategy_callback":if expected.is_some() {order["status"]=="ACCEPTED" && accepted==1 && rejected.is_empty()} else {order["status"]=="REJECTED" && rejected.len()==1 && accepted==0},
        "rejection_reason":expected.is_some() || (rejected.len()==1 && rejected[0]["event"]["reason"]==case["expected_rejection"]),
        "no_fill_generated":events.iter().all(|e| e["kind"]!="strategy_filled")})
}
fn replay(dir: &Path) -> Result<Value> {
    let captures = read(dir.join("captures.json"))?;
    let mut records = vec![];
    for entry in captures.as_array().unwrap() {
        let case = &entry["case"];
        let live = &entry["result"];
        let source = live["observed"]["orders"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == case["order"]["id"])
            .unwrap();
        let events: Vec<OrderEventAny> = serde_json::from_value(source["events"].clone())?;
        let order = OrderAny::from_events(events)?;
        let tags: Vec<String> = order
            .tags()
            .unwrap_or_default()
            .iter()
            .map(ToString::to_string)
            .collect();
        let offset = probe::parse_ctp_offset(&tags);
        let command: SubmitOrder = serde_json::from_value(live["transport_commands"][0].clone())?;
        let roundtrip = json!(command);
        let assertions = json!({"core_event_replay_preserves_initialization":json!(order.init_event())==live["transport_commands"][0]["order_init"],
            "core_event_replay_preserves_tags_flags_status":json!(order.tags())==live["transport_commands"][0]["order_init"]["tags"]
                && json!(order.is_reduce_only())==case["order"]["reduce_only"] && json!(order.status())==source["status"],
            "command_serde_preserves_position_id_params_and_identity":roundtrip==live["transport_commands"][0],
            "replayed_tag_decision_matches":match case["expected_offset"].as_str() {Some(s)=>offset.as_ref().is_ok_and(|v|v==s),None=>offset.as_ref().is_err_and(|e|e.to_string()==case["expected_rejection"].as_str().unwrap())}});
        ensure!(
            assertions.as_object().unwrap().values().all(|v| v == true),
            "Event replay assertions failed {}: {assertions}",
            case["id"]
        );
        records.push(json!({"id":case["id"],"assertions":assertions,"rebuilt_initialization":order.init_event(),
            "rebuilt_status":order.status(),"offset":offset.ok(),"command_roundtrip":roundtrip}));
    }
    Ok(
        json!({"process_id":std::process::id(),"node_run":false,"mode":"public_order_event_reconstruction_only","records":records}),
    )
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--stage") {
        ensure!(
            args.len() == 4,
            "--stage <case-id|replay> <directory> <output>"
        );
        let dir = Path::new(&args[2]);
        let result = if args[1] == "replay" {
            replay(dir)?
        } else {
            let spec = read(dir.join("spec.json"))?;
            let case = spec["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == args[1])
                .unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let mut result=runtime.block_on(probe::run(&spec["base_fixture"],None,Some(json!({
                "id":case["id"],"route":"intent","fee":"0","knowledge":"KNOWN",
                "order":case["order"],"claim_exclusive_instrument":true,"generate_missing_orders":false
            }))))?;
            result["process_id"] = json!(std::process::id());
            result
        };
        return write(&args[3], &result);
    }
    ensure!(
        args.len() == 3,
        "order-intent <spec.json> <new-directory> <output.json>"
    );
    let spec = read(&args[0])?;
    ensure!(spec["origin"] == "synthetic_authored_business_examples_not_counter_callbacks");
    let dir = Path::new(&args[1]);
    ensure!(!dir.exists(), "Use a new work directory");
    fs::create_dir_all(dir)?;
    write(dir.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let launch = |id: &str| -> Result<Value> {
        let log = fs::File::create(dir.join(format!("{id}.log")))?;
        let output = dir.join(format!("{id}.json"));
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
        read(output)
    };
    let mut captures = vec![];
    for case in spec["cases"].as_array().unwrap() {
        let result = launch(case["id"].as_str().unwrap())?;
        let assertions = check_live(case, &result);
        // Persist observations even if a candidate fails a business expectation.
        captures.push(json!({"case":case,"assertions":assertions,"result":result}));
    }
    write(dir.join("captures.json"), &json!(captures))?;
    let replay = launch("replay")?;
    let all_matched = captures.iter().all(|e| {
        e["assertions"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == true)
    });
    write(
        &args[2],
        &json!({"id":"ORDER-INTENT-004","origin":spec["origin"],"spec":spec,
        "experiment_completed":true,"live_expectations_matched":all_matched,"ctp_full_compatibility":"UNVERIFIED",
        "results":captures,"replay":replay}),
    )?;
    ensure!(
        all_matched,
        "Business expectations not met; inspect saved observations"
    );
    println!(
        "Intent transport and separate-process order-event reconstruction recorded; G1-04 remains incomplete"
    );
    Ok(())
}
