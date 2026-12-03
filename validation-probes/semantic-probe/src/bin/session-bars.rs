//! CTP-specific session/trading-day differences, native comparison and public consumer proof.
#[path = "../session_bar_live.rs"]
mod live;
#[path = "../session_bars.rs"]
mod model;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
fn read(p: impl AsRef<Path>) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn write(p: impl AsRef<Path>, v: &Value) -> Result<()> {
    fs::write(p, serde_json::to_vec_pretty(v)?)?;
    Ok(())
}

#[cfg(feature = "session-backtest")]
fn compare_backtest(fixture: &str, directory: &str, output: &str) -> Result<()> {
    let spec = read(fixture)?;
    let cases = spec["cases"].as_array().context("Missing cases")?;
    ensure!(!cases.is_empty(), "No cases selected");
    fs::create_dir(directory)?;
    let root = Path::new(directory);
    write(root.join("spec.json"), &spec)?;
    let executable = std::env::current_exe()?;
    let mut results = Vec::new();
    for case in cases {
        let id = case["id"].as_str().context("Missing case id")?;
        let mut observed = Vec::new();
        for mode in ["node", "backtest"] {
            let path = root.join(format!("{id}-{mode}.json"));
            let log = fs::File::create(root.join(format!("{id}-{mode}.log")))?;
            let status = Command::new(&executable)
                .args([format!("--{mode}").as_str(), id, directory])
                .arg(&path)
                .stdout(log.try_clone()?)
                .stderr(log)
                .status()?;
            ensure!(status.success(), "{id} {mode} failed; inspect its log");
            observed.push(read(path)?);
        }
        let [live, backtest] = observed.as_slice() else {
            unreachable!()
        };
        let matched = live["matched"] == true
            && backtest["matched"] == true
            && live["observed"] == backtest["observed"]
            && live["context_events"] == backtest["context_events"];
        results.push(json!({"id":id,"matched":matched,"live":live,"backtest":backtest}));
    }
    let matched = results.iter().all(|row| row["matched"] == true);
    write(
        output,
        &json!({"origin":spec["origin"],"matched":matched,"results":results}),
    )?;
    ensure!(
        matched,
        "LiveNode and BacktestEngine do not match the independent expectations"
    );
    Ok(())
}
fn negative(case: &Value, id: &str) -> Result<String> {
    let mut altered = case.clone();
    match id {
        "wrong_trading_day" => altered["snapshots"][0]["TradingDay"] = json!("20261111"),
        "off_session" => {
            let mut raw = altered["snapshots"][0].clone();
            raw["UpdateTime"] = json!("09:30:00");
            raw["Volume"] = json!(2);
            let input = altered["snapshots"].as_array_mut().unwrap();
            input.push(raw);
            input.sort_by_key(|v| model::raw_time(v).unwrap());
        }
        "midnight_volume_reset" => altered["snapshots"][2]["Volume"] = json!(1),
        _ => anyhow::bail!("Unknown negative case"),
    }
    Ok(model::candidate(&altered)
        .err()
        .context("Expected negative rejection")?
        .to_string())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, spec, journal, output] = args.as_slice() {
        if mode == "--watch-live" {
            let case = read(spec)?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = rt.block_on(live::watch(case, journal.into()))?;
            write(output, &result)?;
            ensure!(result["matched"] == true, "Live journal assertions failed");
            return Ok(());
        }
    }
    #[cfg(feature = "session-backtest")]
    if let [mode, case, directory, output] = args.as_slice() {
        if mode == "--compare-backtest" {
            return compare_backtest(case, directory, output);
        }
        if mode == "--backtest" {
            let spec = read(Path::new(directory).join("spec.json"))?;
            let case = spec["cases"]
                .as_array()
                .context("Missing cases")?
                .iter()
                .find(|candidate| candidate["id"] == *case)
                .context("Unknown backtest case")?
                .clone();
            return write(output, &live::backtest::run(case)?);
        }
    }
    if args.first().is_some_and(|a| a == "--node") {
        ensure!(args.len() == 4, "--node case directory output");
        let spec = read(Path::new(&args[2]).join("spec.json"))?;
        let case = spec["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == args[1])
            .context("Unknown node case")?
            .clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        return write(&args[3], &rt.block_on(live::run(case))?);
    }
    ensure!(
        args.len() == 3,
        "session-bars <fixture> <new-directory> <output>"
    );
    let spec = read(&args[0])?;
    ensure!(
        spec["id"] == "CTP-SESSION-BAR-009"
            && spec["origin"]
                == "synthetic_authored_session_calendar_and_ctp_shaped_snapshots_not_counter_data"
            && spec["calendar_policy"] == "AUTHORED_INTERVALS_NOT_CURRENT_EXCHANGE_RULES",
        "Explicit synthetic profile required"
    );
    let root = Path::new(&args[1]);
    ensure!(!root.exists(), "Use a new directory");
    fs::create_dir_all(root)?;
    write(root.join("spec.json"), &spec)?;
    let exe = std::env::current_exe()?;
    let mut records = vec![];
    for case in spec["cases"].as_array().context("Missing cases")? {
        let id = case["id"].as_str().unwrap();
        let (emissions, normalized) = model::candidate(case)?;
        let actual: Vec<_> = emissions.iter().map(model::canonical_emission).collect();
        let native: Vec<_> = case["native_variants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| model::native(case, v))
            .collect::<Result<_>>()?;
        let output = root.join(format!("{id}.json"));
        let log = fs::File::create(root.join(format!("{id}.log")))?;
        let status = Command::new(&exe)
            .args(["--node", id])
            .arg(root)
            .arg(&output)
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        ensure!(
            status.success(),
            "LiveNode case {id} failed; inspect its log"
        );
        let node = read(output)?;
        let assertions = json!({"candidate_matches_independent_golden":json!(actual)==case["expected"],
            "candidate_context_policy_matches_golden":json!(emissions.iter().map(|e|model::context_policy(&e.context)).collect::<Vec<_>>())==case["expected_contexts"],
            "native_verdicts_match_spec":native.iter().all(|v|v["verdict_matches_spec"]==true),
            "live_node_consumer_and_cache":node["matched"]==true,
            "offline_and_node_consumer_equal":json!(actual)==node["observed"],
            "volume_conserved":actual.iter().map(|b|b["volume"].as_str().unwrap().parse::<u64>().unwrap()).sum::<u64>()==normalized.iter().map(|t|t["size"].as_u64().unwrap()).sum::<u64>()});
        records.push(json!({"id":id,"expected":case["expected"],"candidate":actual,"contexts":emissions.iter().map(|e|e.context.clone()).collect::<Vec<_>>(),
            "normalized_snapshots":normalized,"native":native,"node":node,"assertions":assertions,
            "matched":assertions.as_object().unwrap().values().all(|v|v==true)}));
    }
    let mut negative_results = vec![];
    for n in spec["negative_cases"].as_array().unwrap() {
        let case = spec["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == n["base"])
            .unwrap();
        let reason = negative(case, n["id"].as_str().unwrap())?;
        negative_results
            .push(json!({"id":n["id"],"reason":reason,"matched":reason==n["expected_reason"]}));
    }
    let mut pids: Vec<_> = records
        .iter()
        .map(|r| r["node"]["process_id"].as_u64().unwrap())
        .collect();
    pids.sort();
    pids.dedup();
    let matched = records.iter().all(|r| r["matched"] == true)
        && negative_results.iter().all(|r| r["matched"] == true)
        && pids.len() == spec["cases"].as_array().unwrap().len();
    write(
        &args[2],
        &json!({"id":"CTP-SESSION-BAR-009","origin":spec["origin"],"spec":spec,"experiment_completed":true,
        "expectations_matched":matched,"real_live_node_runs":pids.len(),"native_time_bar_runs":records.iter().map(|r|r["native"].as_array().unwrap().len()).sum::<usize>(),
        "ctp_full_compatibility":"UNVERIFIED","results":records,"negative_results":negative_results}),
    )?;
    ensure!(matched, "Session expectations unmet; inspect saved output");
    println!("Session/trading-day differences and public External Bar consumer recorded");
    Ok(())
}
