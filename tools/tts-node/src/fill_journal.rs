//! Durable raw fill identity for the one-account TTS recovery experiment.
use super::{capture, fill_key, query, run_projection};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn read(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path)?).with_context(|| format!("Invalid {}", path.display()))
}

fn validate(raw: &Value) -> Result<[&str; 5]> {
    let key = fill_key(raw)?;
    ensure!(
        key[0] == "A"
            && key[2] == "SHFE"
            && key[3] == "rb2701"
            && key[1].len() == 8
            && key[1].bytes().all(|byte| byte.is_ascii_digit())
            && raw["Volume"] == 1
            && raw["commission_source"] == "ABSENT_FROM_CTP_TRADE",
        "Fill is outside the captured journal scope"
    );
    Ok(key)
}

pub(crate) fn read_rows(dir: &Path) -> Result<Vec<Value>> {
    let path = dir.join("fills.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let document: Value =
        serde_json::from_slice(&bytes).context("Invalid committed fill journal")?;
    ensure!(
        document["version"] == 1 && document["environment"] == "tts-7x24",
        "Fill journal schema or environment mismatch"
    );
    let rows = document["fills"]
        .as_array()
        .context("Missing committed fills")?;
    let mut index = BTreeMap::new();
    for raw in rows {
        ensure!(
            index.insert(validate(raw)?, raw).is_none(),
            "Duplicate committed fill key"
        );
    }
    Ok(rows.clone())
}

fn park_for_crash(dir: &Path, phase: &str) -> Result<()> {
    let ready = dir.join(format!("{phase}.ready"));
    fs::write(ready, b"ready")?;
    loop {
        thread::park();
    }
}

pub(crate) fn worker(dir: &Path, input: &Path, crash: &str) -> Result<()> {
    ensure!(
        matches!(crash, "none" | "before-rename" | "after-commit"),
        "Unknown crash phase"
    );
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("fills.lock"))?;
    lock.lock()?;
    let prior = read_rows(dir)?;
    let incoming = read(input)?;
    let incoming = incoming.as_array().context("Missing incoming fills")?;
    let mut indexed = BTreeMap::new();
    for raw in &prior {
        indexed.insert(validate(raw)?, raw);
    }
    let mut inserted = 0;
    for raw in incoming {
        let key = validate(raw)?;
        if let Some(previous) = indexed.get(&key) {
            ensure!(*previous == raw, "CONFLICTING_FILL_IDENTITY");
        } else {
            indexed.insert(key, raw);
            inserted += 1;
        }
    }
    if inserted > 0 {
        let pending = dir.join("fills.pending");
        let mut file = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&pending)?;
        let document = json!({"version":1,"environment":"tts-7x24",
            "fills":indexed.values().collect::<Vec<_>>()});
        serde_json::to_writer(&mut file, &document)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        if crash == "before-rename" {
            return park_for_crash(dir, crash);
        }
        fs::rename(pending, dir.join("fills.json"))?;
        File::open(dir)?.sync_all()?;
        if crash == "after-commit" {
            return park_for_crash(dir, crash);
        }
    }
    println!(
        "{}",
        json!({"inserted":inserted,"duplicates":incoming.len()-inserted,"committed":indexed.len()})
    );
    Ok(())
}

fn check(output: Output) -> Result<Value> {
    ensure!(
        output.status.success(),
        "Worker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn child(exe: &Path, dir: &Path, input: &Path, crash: &str) -> Result<Child> {
    Ok(Command::new(exe)
        .arg("--tts-fill-journal-worker")
        .arg(dir)
        .arg(input)
        .arg(crash)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

fn crash_at(exe: &Path, dir: &Path, input: &Path, phase: &str) -> Result<()> {
    let mut child = child(exe, dir, input, phase)?;
    let ready = dir.join(format!("{phase}.ready"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.is_file() && Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("Crash worker stopped before {phase}: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let reached_checkpoint = ready.is_file();
    child.kill()?;
    let result = child.wait()?;
    ensure!(
        reached_checkpoint && result.signal() == Some(9),
        "Did not interrupt at {phase}"
    );
    Ok(())
}

pub(crate) fn input(dir: &Path, name: &str, rows: &[&Value]) -> Result<PathBuf> {
    let path = dir.join(format!("{name}.json"));
    fs::write(&path, serde_json::to_vec(rows)?)?;
    Ok(path)
}

pub(crate) async fn project(dir: &Path, sources: &[String], output: &str) -> Result<()> {
    let [execution, fee, previous, opening] = sources else {
        anyhow::bail!("Expected four capture paths");
    };
    let persisted = read_rows(dir)?;
    run_projection(execution, fee, previous, opening, output, Some(&persisted)).await
}

pub(crate) fn run_directory(output: &Path, prefix: &str) -> Result<PathBuf> {
    let root = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let unique = nautilus_core::UUID4::new();
    let dir = root.join(format!("{prefix}-{unique}"));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

pub(crate) fn run(sources: &[String], output: &Path) -> Result<()> {
    let [execution, _, _, _] = sources else {
        anyhow::bail!("Expected four capture paths");
    };
    let events = capture(execution, "--working-close-fill-retry", 3)?;
    let [open, close] = events
        .iter()
        .filter(|e| e["kind"] == "trade_update")
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .context("Expected two trade updates")?;
    let open = &open["data"];
    let close = &close["data"];
    let trades = query(&events, "trade", 143)?;
    let queried = |id: &Value| {
        trades
            .iter()
            .find(|event| event["data"]["TradeID"] == id["TradeID"])
            .map(|event| &event["data"])
            .context("Missing queried fill")
    };
    let (open_query, close_query) = (queried(open)?, queried(close)?);
    ensure!(
        open_query == open && close_query == close,
        "Query and notification differ"
    );
    let dir = run_directory(output, "fill-journal")?;
    let exe = std::env::current_exe()?;
    let opening = input(&dir, "open-callback", &[open])?;
    let from_query = input(&dir, "query", &[close_query, open_query])?;
    let from_callback = input(&dir, "callbacks", &[open, close])?;
    let mut conflict = open.clone();
    conflict["Price"] = json!("1");
    let with_conflict = input(&dir, "conflict", &[close, &conflict])?;

    crash_at(&exe, &dir, &opening, "before-rename")?;
    ensure!(
        read_rows(&dir)?.is_empty(),
        "Uncommitted fill survived an interrupted write"
    );
    crash_at(&exe, &dir, &opening, "after-commit")?;
    let opening_only = fs::read(dir.join("fills.json"))?;
    ensure!(
        read_rows(&dir)? == [open.clone()],
        "Committed opening fill missing after process kill"
    );
    let redelivered = check(child(&exe, &dir, &opening, "none")?.wait_with_output()?)?;
    ensure!(
        redelivered == json!({"inserted":0,"duplicates":1,"committed":1}),
        "Redelivery after durable commit was applied again"
    );
    let failed = child(&exe, &dir, &with_conflict, "none")?.wait_with_output()?;
    ensure!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stderr).contains("CONFLICTING_FILL_IDENTITY")
            && fs::read(dir.join("fills.json"))? == opening_only,
        "Conflicting batch changed the durable journal"
    );
    let query_worker = child(&exe, &dir, &from_query, "none")?;
    let callback_worker = child(&exe, &dir, &from_callback, "none")?;
    let left = check(query_worker.wait_with_output()?)?;
    let right = check(callback_worker.wait_with_output()?)?;
    let ordered: Vec<_> = [&left, &right]
        .into_iter()
        .map(|row| row["inserted"].as_u64())
        .collect();
    ensure!(
        ordered == [Some(0), Some(1)] || ordered == [Some(1), Some(0)],
        "Concurrent workers did not commit the closing fill exactly once"
    );
    let committed = fs::read(dir.join("fills.json"))?;
    ensure!(
        read_rows(&dir)?.len() == 2,
        "Unexpected number of committed fills"
    );
    let corrupt = dir.join("corrupt-control");
    fs::DirBuilder::new().mode(0o700).create(&corrupt)?;
    let damaged_bytes = b"{\"version\":1";
    fs::write(corrupt.join("fills.json"), damaged_bytes)?;
    let refused = child(&exe, &corrupt, &from_query, "none")?.wait_with_output()?;
    ensure!(
        !refused.status.success()
            && String::from_utf8_lossy(&refused.stderr).contains("Invalid committed fill journal")
            && fs::read(corrupt.join("fills.json"))? == damaged_bytes
            && !corrupt.join("fills.pending").exists(),
        "Corrupt committed fill history was overwritten"
    );

    let paths = [
        dir.join("node-restart-1.json"),
        dir.join("node-restart-2.json"),
    ];
    for path in &paths {
        let output = Command::new(&exe)
            .arg("--tts-project-fill-journal")
            .arg(&dir)
            .args(sources)
            .arg(path)
            .output()?;
        ensure!(
            output.status.success(),
            "Core projection failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    ensure!(
        fs::read(&paths[0])? == fs::read(&paths[1])?
            && fs::read(dir.join("fills.json"))? == committed,
        "Fresh node replay changed the execution outcome or committed journal"
    );
    let replay = read(&paths[0])?;
    let core = &replay["core_research_replay_per_fill_rounding"];
    ensure!(
        core["matched_fills"] == 2
            && core["portfolio_net_position"] == "0"
            && replay["core_strict_fee_gate"]["entered_running"] == false,
        "Journal restart did not reconcile exact execution identity and fee gate"
    );
    let report = json!({
        "id":"CTP-TTS-FILL-JOURNAL-022","assertions":"PASS",
        "kill_before_rename":{"uncommitted_fill_visible":false},
        "kill_after_commit":{"fill_survived":true,"redelivery":redelivered},
        "conflicting_batch":{"rejected":true,"whole_batch_unchanged":true},
        "corrupt_committed_state":{"rejected":true,"original_bytes_preserved":true},
        "concurrent_workers":{"workers":2,"inserted_once":true,"committed_unique_fills":2},
        "independent_core_restarts":{"nodes":2,"identical_projection":true,"journal_unchanged":true,"core":core},
        "strict_fee_gate_remains_closed":true,"new_orders_sent":0,
    });
    fs::write(output, serde_json::to_string_pretty(&report)? + "\n")?;
    println!(
        "Persistent fill replay passed; evidence: {}",
        output.display()
    );
    Ok(())
}
