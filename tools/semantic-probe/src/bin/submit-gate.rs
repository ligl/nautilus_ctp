//! Exercise real independent-strategy submissions across account recovery readiness.
#[allow(dead_code)]
#[path = "accepted-recovery.rs"]
mod recovery;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command};
fn read(path: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn write(path: impl AsRef<Path>, data: &Value) -> Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(&serde_json::to_vec_pretty(data)?)?;
    file.sync_all()?;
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
fn assess(id: &str, r: &Value, spec: &Value) -> Value {
    let sends = events(r, "gate_transport_submit");
    let checks = events(r, "gate_client_check");
    let rejected = events(r, "gate_strategy_rejected");
    let accepted = events(r, "gate_strategy_accepted");
    let ready = events(r, "bucket_recovery_ready");
    let checkpoints = events(r, "bucket_checkpoint");
    let resumed = id == "ready";
    let control = id == "unguarded";
    let golden = spec["gate_cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap();
    let expected_attempts = golden["attempts"].as_u64().unwrap() as usize;
    let attempts = events(r, "gate_strategy_attempt");
    let original_submit = r["transport_commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["client_order_id"] == "BUCKET-CLOSE")
        .count();
    let mut assertions = json!({
        "independent_golden_counts":sends.len() as u64==golden["sends"].as_u64().unwrap()
            && rejected.len() as u64==golden["rejections"].as_u64().unwrap()
            && accepted.len() as u64==golden["acceptances"].as_u64().unwrap()
            && (!ready.is_empty())==golden["ready"].as_bool().unwrap(),
        "node_completed":r["node_run"]==true && r["run_error"].is_null() && r["startup_strategy_started"]==true,
        "independent_strategy_attempts":attempts.len()==expected_attempts && attempts.iter().all(|a|a["strategy"]=="Gate-002"),
        "every_attempt_reaches_client":checks.len()==expected_attempts && r["transport_commands"].as_array().unwrap().len()==expected_attempts,
        "no_original_resubmit":original_submit==0 && events(r,"bucket_transport_submit").is_empty(),
        "pre_attempt_before_ready":attempts.first().is_some_and(|a|a["id"]=="GATE-PRE"&&a["ready"]==false&&a["checked"]==false),
        "no_unexpected_denial_or_harness_error":events(r,"gate_unexpected_denial").is_empty()&&events(r,"bucket_harness_error").is_empty(),
    });
    if control {
        assertions["unguarded_exposure_observed"] = json!(
            sends.len() == 1
                && sends[0]["ready"] == false
                && accepted.len() == 1
                && rejected.is_empty()
                && ready.is_empty()
        );
    } else {
        assertions["pre_rejected_with_recovery_reason"] = json!(
            rejected
                .iter()
                .any(|e| e["client_order_id"] == "GATE-PRE" && e["reason"] == "RECOVERY_REQUIRED")
        );
        assertions["post_after_recovery_check"] = json!(
            attempts
                .last()
                .is_some_and(|a| a["id"] == "GATE-POST" && a["checked"] == true)
        );
        assertions["blocked_checks_keep_original_freeze"] = json!(
            checks
                .iter()
                .filter(|c| c["blocked"] == true)
                .all(|c| c["book"] == spec["expected_ready_book"])
        );
        if resumed {
            assertions["ready_then_one_new_send"] = json!(
                ready.len() == 1
                    && sends.len() == 1
                    && sends[0]["ready"] == true
                    && sends[0]["command"]["client_order_id"] == "GATE-POST"
            );
            assertions["new_order_accepted_by_independent_strategy"] = json!(
                accepted.len() == 1
                    && accepted[0]["client_order_id"] == "GATE-POST"
                    && accepted[0]["strategy_id"] == "Gate-002"
                    && rejected.len() == 1
            );
            assertions["original_fill_cancel_once"] = json!(
                events(r, "strategy_filled").len() == 1
                    && events(r, "bucket_transport_cancel").len() == 1
                    && events(r, "strategy_canceled").len() == 1
            );
            assertions["original_trace_matches"] = json!(
                checkpoints.len() == 3
                    && checkpoints
                        .iter()
                        .zip(["initial", "filled", "canceled"])
                        .all(|(c, phase)| {
                            let expected = &spec["expected_resume"][phase];
                            c["phase"] == phase
                                && c["book"] == expected["book"]
                                && c["core_order"]["status"] == expected["status"]
                                && c["core_order"]["filled"] == expected["filled"]
                                && c["core_order"]["leaves"] == expected["leaves"]
                                && c["strategy_positions"].as_array().is_some_and(|ps| {
                                    ps.len() == 1
                                        && ps[0]["id"] == "A-I-L"
                                        && ps[0]["strategy_id"] == "Probe-001"
                                        && ps[0]["quantity"] == expected["core_quantity"]
                                })
                        })
            );
            assertions["realized_pnl_five"] = json!(r["observed"]["portfolio_realized"] == "5.00");
        } else {
            assertions["both_rejected_no_ready_or_sends"] = json!(
                rejected.len() == 2
                    && accepted.is_empty()
                    && sends.is_empty()
                    && ready.is_empty()
                    && events(r, "bucket_recovery_blocked").len() == 1
            );
            assertions["original_frozen_no_fill_cancel"] = json!(
                checkpoints.len() == 1
                    && checkpoints[0]["book"] == spec["expected_ready_book"]
                    && events(r, "strategy_filled").is_empty()
                    && events(r, "bucket_transport_cancel").is_empty()
            );
        }
    }
    json!({"outcome":if control{"UNGUARDED_SUBMISSION_EXPOSED"}else if resumed{"GATED_RESUME_AND_NEW_ORDER_PASS"}else{"RECOVERY_REQUIRED_BOTH_ATTEMPTS_REJECTED"},
        "matched":assertions.as_object().unwrap().values().all(|v|v==true),"assertions":assertions})
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--stage") {
        ensure!(args.len() == 4, "--stage id directory output");
        let mut r = recovery::stage(&args[1], Path::new(&args[2]))?;
        r["process_id"] = json!(std::process::id());
        return write(&args[3], &r);
    }
    ensure!(
        args.len() == 3,
        "submit-gate <accepted-recovery-spec> <new-directory> <output>"
    );
    let spec = read(&args[0])?;
    ensure!(spec["origin"] == "synthetic_authored_business_examples_not_counter_callbacks");
    let root = Path::new(&args[1]);
    ensure!(!root.exists(), "Use a new directory");
    fs::create_dir_all(root)?;
    write(root.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let run = |stage: &str, dir: &Path, output: &Path| -> Result<Value> {
        let log = fs::File::create(output.with_extension("log"))?;
        let status = Command::new(&exe)
            .args(["--stage", stage])
            .arg(dir)
            .arg(output)
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        ensure!(
            status.success(),
            "Stage {stage} failed; inspect {}",
            output.with_extension("log").display()
        );
        read(output)
    };
    let source = run("source", root, &root.join("source.json"))?;
    let original_cache = fs::read(root.join("source-cache.json"))?;
    let original_freeze = fs::read(root.join("source-freeze.json"))?;
    let mut records = vec![];
    for golden in spec["gate_cases"].as_array().unwrap() {
        let id = golden["id"].as_str().unwrap();
        let stage = golden["stage"].as_str().unwrap();
        let mode = golden["mode"].as_str().unwrap();
        let dir = root.join(id);
        fs::create_dir(&dir)?;
        for file in ["source.json", "source-cache.json", "source-freeze.json"] {
            fs::copy(root.join(file), dir.join(file))?;
        }
        let mut case = spec.clone();
        case["submit_gate_mode"] = json!(mode);
        write(dir.join("spec.json"), &case)?;
        let result = run(stage, &dir, &dir.join("result.json"))?;
        let assessment = assess(id, &result, &spec);
        records.push(json!({"id":id,"golden":golden,"assessment":assessment,"result":result}));
    }
    let immutable = fs::read(root.join("source-cache.json"))? == original_cache
        && fs::read(root.join("source-freeze.json"))? == original_freeze;
    let mut pids: Vec<_> = records
        .iter()
        .map(|r| r["result"]["process_id"].as_u64().unwrap())
        .collect();
    pids.push(source["process_id"].as_u64().unwrap());
    pids.sort();
    pids.dedup();
    let matched =
        immutable && pids.len() == 7 && records.iter().all(|r| r["assessment"]["matched"] == true);
    write(
        &args[2],
        &json!({"id":"RECOVERY-SUBMIT-GATE-007","origin":spec["origin"],"experiment_completed":true,
        "expectations_matched":matched,"source_files_unchanged":immutable,"distinct_child_processes":pids.len(),
        "ctp_full_compatibility":"UNVERIFIED","spec":spec,"source":source,"results":records}),
    )?;
    ensure!(matched, "Gate expectations unmet; inspect output");
    println!("Independent strategy submission gate recorded; complete CTP remains unverified");
    Ok(())
}
