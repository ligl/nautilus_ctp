//! CTP callback evidence collector with a separately gated TTS one-lot test.
//! Owned callback records feed one receiver; SDK threads never touch Nautilus state.
#[cfg(not(any(feature = "tts", feature = "simnow", feature = "localctp")))]
compile_error!("Enable a single SDK feature");
#[cfg(any(
    all(feature = "tts", feature = "simnow"),
    all(feature = "localctp", any(feature = "simnow", feature = "tts"))
))]
compile_error!("Build each SDK separately");

#[cfg(feature = "localctp")]
pub mod localctp;
#[cfg(not(feature = "localctp"))]
mod one_lot;
#[cfg(feature = "simnow")]
pub mod simnow;
#[cfg(feature = "simnow")]
mod fee_survey;

use std::sync::atomic::AtomicU64;

use std::{
    env, fs,
    io::{BufWriter, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
#[cfg(not(feature = "localctp"))]
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(not(feature = "localctp"))]
use std::{collections::HashSet, os::unix::fs::DirBuilderExt, path::PathBuf};

const REVISION: &str = "c116be6813aded017e155e36daf77d3dda84b33a";

#[cfg(feature = "simnow")]
fn native_diagnostics() -> bool {
    env::var("CTP_CAPTURE_NATIVE_DIAGNOSTICS").as_deref() == Ok("1")
}

#[cfg(feature = "simnow")]
fn native_id_bytes(raw: &[i8]) -> Vec<u8> {
    raw.iter().take_while(|b| **b != 0).map(|b| *b as u8).collect()
}

#[cfg(feature = "simnow")]
fn is_6713_version(version: &str) -> bool {
    version.strip_prefix("v6.7.13").is_some_and(|suffix|
        suffix.is_empty() || suffix.starts_with('_') || suffix.starts_with(' '))
}

mod callbacks;
mod collector;
mod profile;
mod session;
#[cfg(not(feature = "localctp"))]
mod runner;

use callbacks::*;
use collector::*;
use profile::*;
use session::*;
#[cfg(feature = "simnow")]
use runner::{order_experiment, run_collector};

#[cfg(feature = "tts")]
pub use runner::run;
#[cfg(feature = "tts")]
pub use session::FrontSession;

fn put(dst: &mut [i8], value: &str, field: &str) -> Result<()> {
    ensure!(
        value.is_ascii() && !value.as_bytes().contains(&0),
        "{field} must be ASCII without NUL"
    );
    ensure!(value.len() < dst.len(), "{field} exceeds SDK field length");
    dst.fill(0);
    for (to, from) in dst.iter_mut().zip(value.bytes()) {
        *to = from as i8;
    }
    Ok(())
}
fn text(value: &[i8]) -> String {
    // Identifiers/time fields are kept as ASCII; unexpected bytes are escaped, not replaced.
    value
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| {
            let c = c as u8;
            if c.is_ascii_graphic() || c == b' ' {
                (c as char).to_string()
            } else {
                format!("\\x{c:02x}")
            }
        })
        .collect()
}
fn flag(value: i8) -> String {
    text(&[value])
}
fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "simnow")]
    #[test]
    fn settlement_status_callback_preserves_scope_and_empty_terminal() -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(4);
        let failed = Arc::new(AtomicBool::new(false));
        let mut callbacks = TraderCallbacks(Sink {
            domain: "Trader", connection: "primary", tx, failed: failed.clone(),
            execution_ingress: None,
            expected_identity: Some(Arc::new(("9999".into(), "test-user".into()))),
        });
        let mut row = CThostFtdcSettlementInfoConfirmField::default();
        put(&mut row.BrokerID, "9999", "BrokerID")?;
        put(&mut row.InvestorID, "test-user", "InvestorID")?;
        put(&mut row.AccountID, "test-user", "AccountID")?;
        put(&mut row.CurrencyID, "CNY", "CurrencyID")?;
        put(&mut row.ConfirmDate, "20261211", "ConfirmDate")?;
        put(&mut row.ConfirmTime, "20:30:00", "ConfirmTime")?;
        callbacks.on_rsp_qry_settlement_info_confirm(Some(&row), None, 27, false);
        put(&mut row.AccountID, "other-acct", "AccountID")?;
        callbacks.on_rsp_qry_settlement_info_confirm(Some(&row), None, 27, false);
        callbacks.on_rsp_qry_settlement_info_confirm(None, None, 27, true);
        let matched = rx.try_recv()?;
        assert_eq!(matched["data"]["identity_evidence"]["broker"], "MATCH");
        assert_eq!(matched["data"]["identity_evidence"]["subject_vs_login_user"], "MATCH");
        assert_eq!(matched["data"]["account_vs_login_user"], "MATCH");
        assert_eq!(matched["data"]["ConfirmDate"], "20261211");
        assert!(!matched.to_string().contains("test-user"));
        let foreign = rx.try_recv()?;
        assert_eq!(foreign["data"]["account_vs_login_user"], "DIFFERENT");
        assert!(!foreign.to_string().contains("other-acct"));
        let terminal = rx.try_recv()?;
        assert_eq!(terminal["request_id"], 27);
        assert_eq!(terminal["is_last"], true);
        assert!(terminal["data"].is_null());
        assert!(!failed.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn replay_rejection_is_not_current_query_or_login_error() {
        let e = json!({"domain":"Trader","connection":"primary","kind":"insert_error",
            "request_id":200,"error_id":42});
        assert!(replay_command_rejection(true,&e));
        assert!(!replay_command_rejection(false,&e));
        for kind in ["login","error","position","authenticate","front_disconnected"] {
            let mut other=e.clone();
            other["kind"]=json!(kind);
            assert!(!replay_command_rejection(true,&other));
        }
        let mut md=e.clone();
        md["domain"]=json!("MD");
        assert!(!replay_command_rejection(true,&md));
        let mut other=e.clone();
        other["connection"]=json!("other");
        assert!(!replay_command_rejection(true,&other));
        let mut ok=e;
        ok["error_id"]=json!(0);
        assert!(!replay_command_rejection(true,&ok));
    }
    #[test]
    fn capture_revision_matches_manifest_pin() {
        assert!(include_str!("../Cargo.toml").contains(&format!("rev = \"{REVISION}\"")));
    }
    #[cfg(feature = "simnow")]
    #[test]
    fn original_version_and_native_id_bytes_are_not_guessed() {
        assert!(is_6713_version("v6.7.13_20260225 14:16:30.12079"));
        assert!(!is_6713_version("v6.7.130"));
        assert!(!is_6713_version("v6.7.11"));
        assert_eq!(native_id_bytes(&[32, 32, 49, 0, 50]), vec![32, 32, 49]);
    }
    #[test]
    fn login_completion_matches_domain_and_final_payload() {
        let mut event = json!({
            "domain":"MD","kind":"login","request_id":2,"is_last":true,
            "data":{"TradingDay":"20261126"}
        });
        assert!(login_completed(&event, "MD", 2));
        event["request_id"] = json!(0);
        assert_eq!(login_completed(&event, "MD", 2), cfg!(feature = "simnow"));
        event["domain"] = json!("Trader");
        assert!(!login_completed(&event, "Trader", 1));
        event["request_id"] = json!(1);
        assert!(login_completed(&event, "Trader", 1));
        event["is_last"] = json!(false);
        assert!(!login_completed(&event, "Trader", 1));
        event["is_last"] = json!(true);
        event["data"] = Value::Null;
        assert!(!login_completed(&event, "Trader", 1));
    }

    #[test]
    fn identity_evidence_distinguishes_absence_and_mismatch() {
        let mut raw = [0; 16];
        assert_eq!(identity_relation(&raw, Some("expected")), "EMPTY");
        put(&mut raw, "expected", "test").unwrap();
        assert_eq!(identity_relation(&raw, Some("expected")), "MATCH");
        assert_eq!(identity_relation(&raw, Some("other")), "DIFFERENT");
        assert_eq!(identity_relation(&raw, None), "UNVERIFIED");
    }

    #[test]
    fn fixed_fields_reject_truncation_and_nul() {
        let mut field = [0; 4];
        assert!(put(&mut field, "abcd", "test").is_err());
        assert!(put(&mut field, "a\0", "test").is_err());
        put(&mut field, "abc", "test").unwrap();
        assert_eq!(text(&field), "abc");
    }
    #[test]
    fn null_terminal_and_queue_failure_are_distinct() {
        let (tx, rx) = mpsc::sync_channel(1);
        let failed = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            domain: "Trader",
            connection: "primary",
            tx,
            failed: failed.clone(),
            execution_ingress: None,
            expected_identity: None,
        };
        sink.emit("position", Some(7), Some(true), None, None);
        sink.emit("position", Some(8), Some(true), None, None);
        assert!(failed.load(Ordering::Acquire));
        let event = rx.recv().unwrap();
        assert!(event["data"].is_null() && event["error_id"].is_null());
        assert_eq!(event["request_id"], 7);
        assert_eq!(event["connection"], "primary");
        assert_eq!(event["is_last"], true);
    }

    #[cfg(feature = "tts")]
    #[test]
    fn execution_ingress_marks_a_query_dirty_before_the_consumer_drains_it() {
        let (tx, rx) = mpsc::sync_channel(4);
        let epoch = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let trader = Sink {
            domain: "Trader",
            connection: "primary",
            tx,
            failed: failed.clone(),
            execution_ingress: Some(epoch.clone()),
            expected_identity: None,
        };
        let md = Sink {
            domain: "MD",
            ..trader.clone()
        };
        let before_queries = epoch.load(Ordering::Acquire);
        trader.emit("account", Some(144), Some(true), None, None);
        md.emit("quote_snapshot", None, None, None, None);
        assert_eq!(epoch.load(Ordering::Acquire), before_queries);
        std::thread::scope(|scope| {
            scope.spawn(|| trader.emit("trade_update", None, None, None, None));
        });
        assert_eq!(epoch.load(Ordering::Acquire), before_queries + 1);
        assert_eq!(rx.try_recv().unwrap()["kind"], "account");
        assert_eq!(rx.try_recv().unwrap()["kind"], "quote_snapshot");
        assert_eq!(rx.try_recv().unwrap()["kind"], "trade_update");
        assert!(!failed.load(Ordering::Acquire));
        trader.emit("front_disconnected", None, None, None, None);
        assert_eq!(epoch.load(Ordering::Acquire), before_queries + 2);
    }
}
