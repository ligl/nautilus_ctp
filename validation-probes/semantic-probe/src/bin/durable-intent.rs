//! V4a process-crash checkpoint probe. The transport is a synthetic file-backed
//! observation, not a CTP SDK or a Nautilus execution application receipt.
#[path = "../../../checkpoint.rs"]
mod checkpoint;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs, io::{self, BufRead, BufReader, Write}, path::Path,
    process::{Command, Stdio},
};

const CUTS: [(&str, bool, bool, bool); 7] = [
    // (cut, pending intent, committed intent, simulated transport observation)
    ("before_intent", false, false, false),
    ("written", true, false, false),
    ("file_synced", true, false, false),
    ("renamed", false, true, false),
    ("directory_synced", false, true, false),
    ("after_send", false, true, true),
    ("after_result", false, true, true),
];

fn intent() -> Value {
    json!({"schema":1,"account":"SYNTHETIC-A","trading_day":"20261201",
        "front":1,"session":1,"reference":"27","client_order_id":"SYNTHETIC-27",
        "instrument":"rb2701.SHFE","direction":"1","offset":"3","quantity":1,
        "price":"3100"})
}

fn stop_at(cut: &str, current: &str) -> Result<()> {
    if cut == current {
        println!("CUT {current}");
        io::stdout().flush()?;
        // Parent owns the write end and kills this child after the marker.
        // No elapsed time is used as evidence of a completed boundary.
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        bail!("Parent did not terminate at requested cut");
    }
    Ok(())
}

fn child(dir: &Path, cut: &str) -> Result<()> {
    ensure!(CUTS.iter().any(|(name,_,_,_)| *name == cut), "Unknown cut");
    stop_at(cut,"before_intent")?;
    checkpoint::publish_with_boundary(dir,"intent.json",&intent(),|stage|stop_at(cut,stage))?;
    // Models the external side effect surviving the adapter process, not SDK behavior.
    checkpoint::publish_checkpoint(dir,"synthetic-transport.json",
        &json!({"intent":intent(),"observed":true}))?;
    stop_at(cut,"after_send")?;
    checkpoint::publish_checkpoint(dir,"send-result.json",
        &json!({"intent":intent(),"synthetic_return_code":0}))?;
    stop_at(cut,"after_result")?;
    bail!("Requested cut not reached")
}

fn read_optional(path: &Path) -> Result<Option<Value>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind()==io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn recovery(dir: &Path) -> Result<Value> {
    let pending=dir.join("intent.json.pending").exists();
    let committed=read_optional(&dir.join("intent.json"))?;
    let transport=read_optional(&dir.join("synthetic-transport.json"))?;
    let result=read_optional(&dir.join("send-result.json"))?;
    let expected=intent();
    ensure!(committed.as_ref().is_none_or(|v|v==&expected),"INTENT_CONTENT_MISMATCH");
    ensure!(!pending || committed.is_none(),"CONFLICTING_INTENT_FILES");
    ensure!(transport.as_ref().is_none_or(|v|v["intent"]==expected && v["observed"]==true),
        "TRANSPORT_CONTENT_MISMATCH");
    ensure!(result.as_ref().is_none_or(|v|v["intent"]==expected && v["synthetic_return_code"]==0),
        "RESULT_CONTENT_MISMATCH");
    ensure!(transport.is_none() || committed.is_some(),"TRANSPORT_WITHOUT_COMMITTED_INTENT");
    ensure!(result.is_none() || transport.is_some(),"RESULT_WITHOUT_TRANSPORT");
    // Even an observed local result is not proof of broker acceptance or Core application.
    let state=if committed.is_some() {"RECONCILIATION_REQUIRED"}
        else if pending {"UNCOMMITTED_CHECKPOINT"} else {"NO_COMMITTED_INTENT"};
    Ok(json!({"pending":pending,"committed":committed.is_some(),
        "synthetic_transport":transport.is_some(),"local_result":result.is_some(),
        "recovery_state":state,"automatic_resubmit_allowed":false,
        "broker_acceptance":"UNPROVEN","core_application":"UNPROVEN"}))
}

fn run(root: &Path, output: &Path) -> Result<()> {
    fs::create_dir(root).context("Use a new probe directory")?;
    let exe=std::env::current_exe()?;
    let mut cases=Vec::new();
    for (cut,pending,committed,sent) in CUTS {
        let dir=root.join(cut);
        fs::create_dir(&dir)?;
        let mut process=Command::new(&exe).args(["--child",cut]).arg(&dir)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let marker=(|| -> Result<String> {
            let mut reader=BufReader::new(process.stdout.take().context("Missing child stdout")?);
            let mut line=String::new();
            reader.read_line(&mut line)?;
            Ok(line)
        })();
        // Always reap the child even when the marker is missing or invalid.
        let killed=process.kill();
        let status=process.wait()?;
        let marker=marker?;
        ensure!(marker.trim()==format!("CUT {cut}") && killed.is_ok() && !status.success(),
            "Process crash handshake failed at {cut}");
        let observed=recovery(&dir)?;
        let expected_state=if committed {"RECONCILIATION_REQUIRED"}
            else if pending {"UNCOMMITTED_CHECKPOINT"} else {"NO_COMMITTED_INTENT"};
        let matched=observed["pending"]==pending && observed["committed"]==committed
            && observed["synthetic_transport"]==sent && observed["local_result"]==(cut=="after_result")
            && observed["recovery_state"]==expected_state && observed["automatic_resubmit_allowed"]==false;
        cases.push(json!({"cut":cut,"matched":matched,"observed":observed}));
    }

    let conflict=root.join("existing");
    fs::create_dir(&conflict)?;
    checkpoint::publish_checkpoint(&conflict,"intent.json",&intent())?;
    let before=fs::read(conflict.join("intent.json"))?;
    let duplicate_rejected=checkpoint::publish_checkpoint(&conflict,"intent.json",&json!({"other":true})).is_err()
        && fs::read(conflict.join("intent.json"))?==before;
    let blocked=root.join("blocked");
    fs::create_dir(&blocked)?;
    fs::write(blocked.join("intent.json.pending"),b"interrupted")?;
    let pending_rejected=checkpoint::publish_checkpoint(&blocked,"intent.json",&intent()).is_err()
        && !blocked.join("intent.json").exists() && !blocked.join("synthetic-transport.json").exists();
    let corrupt=root.join("corrupt");
    fs::create_dir(&corrupt)?;
    fs::write(corrupt.join("intent.json"),b"{")?;
    let corrupt_rejected=recovery(&corrupt).is_err();
    let all_matched=cases.iter().all(|c|c["matched"]==true)
        && duplicate_rejected && pending_rejected && corrupt_rejected;
    fs::write(output,serde_json::to_vec_pretty(&json!({
        "synthetic":true,"process_crash_only":true,"power_loss":"UNPROVEN",
        "sdk_transport":"NOT_RUN","core_application":"NOT_RUN","matched":all_matched,
        "cases":cases,"duplicate_checkpoint_rejected":duplicate_rejected,
        "interrupted_pending_rejected":pending_rejected,"corrupt_committed_rejected":corrupt_rejected
    }))?)?;
    ensure!(all_matched,"V4a checkpoint expectations not met");
    Ok(())
}

fn main() -> Result<()> {
    let args:Vec<_>=std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode,cut,dir] if mode=="--child"=>child(Path::new(dir),cut),
        [dir,output]=>run(Path::new(dir),Path::new(output)),
        _=>bail!("durable-intent <new-directory> <result.json>"),
    }
}
