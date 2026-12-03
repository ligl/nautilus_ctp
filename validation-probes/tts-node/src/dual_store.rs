//! Check the consistency boundary between the durable fill journal and Core's persistent cache.
use super::super::{History, build_replay_node};
use super::{completed, raw_fills, read, source, worker_with_cache};
use crate::{file_cache::FileFactory, read_only::execution::race::fill::journal};
use anyhow::{Context, Result, ensure};
use nautilus_model::types::Quantity;
use nautilus_model::{
    events::{OrderEventAny, OrderFilled},
    orders::Order,
    position::Position,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn persisted(path: &Path, history: &History) -> Result<Value> {
    let state = read(path)?;
    let close = history.fills.last().context("Missing closing fill")?;
    let matches_report = |actual: &OrderFilled| {
        history.fills.iter().any(|expected| {
            actual.trade_id == expected.trade_id
                && actual.venue_order_id == expected.venue_order_id
                && actual.account_id == expected.account_id
                && actual.instrument_id == expected.instrument_id
                && Some(actual.client_order_id) == expected.client_order_id
                && actual.position_id == expected.venue_position_id
                && actual.order_side == expected.order_side
                && actual.ts_event == expected.ts_event
                && actual.last_qty == expected.last_qty
                && actual.last_px == expected.last_px
                && actual.commission == Some(expected.commission)
        })
    };
    let mut order_trades = BTreeSet::new();
    let mut order_fills = 0;
    let mut payloads_match = true;
    for order in state["orders"]
        .as_object()
        .context("No persisted orders")?
        .values()
    {
        let events: Vec<OrderEventAny> = serde_json::from_value(order.clone())?;
        for event in events {
            if let OrderEventAny::Filled(fill) = event {
                order_fills += usize::from(fill.trade_id == close.trade_id);
                payloads_match &= matches_report(&fill) && order_trades.insert(fill.trade_id);
            }
        }
    }
    let positions = state["positions"]
        .as_object()
        .context("No persisted positions")?;
    let position = positions.values().next().context("No persisted position")?;
    ensure!(positions.len() == 1, "Expected one persisted position");
    let position: Position = serde_json::from_value(position.clone())?;
    let mut position_trades = BTreeSet::new();
    let mut position_fills = 0;
    for fill in &position.events {
        position_fills += usize::from(fill.trade_id == close.trade_id);
        payloads_match &= matches_report(fill) && position_trades.insert(fill.trade_id);
    }
    let opening_exists = history
        .fills
        .first()
        .is_some_and(|open| order_trades.contains(&open.trade_id));
    let logical_quantity = Quantity::from(u64::from(!position_trades.contains(&close.trade_id)));
    Ok(json!({
        "order_closing_fill_count":order_fills,"position_closing_fill_count":position_fills,
        "position_quantity":position.quantity.to_string(),"fill_payloads_match_capture":payloads_match,
        "structurally_consistent":payloads_match && opening_exists
            && order_trades == position_trades && position.quantity == logical_quantity,
    }))
}

async fn inspect_unguarded(
    execution: &str,
    fees: &str,
    dir: &Path,
    generate_missing_orders: bool,
) -> Result<()> {
    let (mut replay, history, _) = source(execution, fees)?;
    let id = replay.instrument.id;
    let account = replay.account.account_id;
    replay.execution_mass = Some(Ok(history.mass.clone()));
    let database = FileFactory::new(dir.join("core-cache.json"));
    let (mut node, link) = build_replay_node(
        replay,
        "TTS-Unguarded-Persisted-Cache",
        Some(database),
        generate_missing_orders,
    )?;
    let start = node.start().await;
    let running = node.is_running();
    let current = {
        let cache_handle = node.kernel().cache();
        let cache = cache_handle.borrow();
        let positions = cache.positions(None, Some(&id), None, Some(&account), None);
        let orders = cache.orders(None, Some(&id), None, Some(&account), None);
        let unknown_orders = orders
            .iter()
            .filter(|order| {
                !history
                    .orders
                    .iter()
                    .any(|report| Some(report.venue_order_id) == order.venue_order_id())
            })
            .count();
        let unknown_position_fills = positions
            .iter()
            .flat_map(|position| &position.events)
            .filter(|fill| {
                !history
                    .fills
                    .iter()
                    .any(|report| report.trade_id == fill.trade_id)
            })
            .count();
        json!({
            "position_quantity":positions.first().map(|position|position.quantity.to_string()),
            "realized_pnl_cny":positions.first().and_then(|position|position.realized_pnl)
                .map(|pnl|pnl.as_decimal().to_string()),
            "unknown_orders":unknown_orders,"unknown_position_fills":unknown_position_fills,
        })
    };
    if running {
        node.stop().await?;
    }
    node.dispose();
    ensure!(
        link.count("Trader", "submit_rejected") == 0,
        "Control attempted order submission"
    );
    let result = json!({
        "entered_running":running, "core_after_start":current, "generate_missing_orders":generate_missing_orders,
        "startup_error":start.err().map(|error|format!("{error:#}")),
    });
    fs::write(
        dir.join("unguarded.json"),
        serde_json::to_vec_pretty(&result)?,
    )?;
    Ok(())
}

pub(crate) async fn worker(execution: &str, fees: &str, dir: &Path, stage: &str) -> Result<()> {
    if matches!(stage, "unguarded" | "generate-missing-enabled") {
        return inspect_unguarded(execution, fees, dir, stage == "generate-missing-enabled").await;
    }
    if stage == "guarded-restart" {
        let (_, history, _) = source(execution, fees)?;
        let cache = dir.join("core-cache.json");
        let state = persisted(&cache, &history)?;
        ensure!(
            state["structurally_consistent"] == true,
            "RECOVERY_REQUIRED: Core persisted order and position disagree"
        );
        return worker_with_cache(execution, fees, dir, "restart", Some(&cache)).await;
    }
    let file = if stage == "reconstruct" {
        "core-rebuild.json"
    } else {
        "core-cache.json"
    };
    let actual_stage = if stage == "reconstruct" {
        "restart"
    } else {
        stage
    };
    worker_with_cache(execution, fees, dir, actual_stage, Some(&dir.join(file))).await
}

fn launch(exe: &Path, execution: &str, fees: &str, dir: &Path, stage: &str) -> Result<Child> {
    let log = File::create(dir.join(format!("{stage}.log")))?;
    Ok(Command::new(exe)
        .arg("--tts-dual-fill-worker")
        .arg(execution)
        .arg(fees)
        .arg(dir)
        .arg(stage)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?)
}

pub(crate) fn run(execution: &str, fees: &str, output: &Path) -> Result<()> {
    let (_, history, events) = source(execution, fees)?;
    let raw = raw_fills(&events);
    let [open, close] = raw.as_slice() else {
        anyhow::bail!("Expected two original simulated fills");
    };
    let dir = journal::run_directory(output, "dual-fill")?;
    let exe = std::env::current_exe()?;
    let mut cases = Vec::new();
    let mut canonical = None;
    for (stage, expected) in [
        ("before-dispatch", (0, 0, "1")),
        ("after-dispatch", (1, 1, "0")),
        ("between-order-position", (1, 0, "1")),
    ] {
        let case = dir.join(stage);
        fs::DirBuilder::new().mode(0o700).create(&case)?;
        let open_input = journal::input(&case, "open", &[*open])?;
        journal::input(&case, "close", &[*close])?;
        journal::worker(&case, &open_input, "none")?;
        let mut child = launch(&exe, execution, fees, &case, stage)?;
        let marker = case.join(format!("{stage}.ready"));
        let start = Instant::now();
        while !marker.is_file() && start.elapsed() < Duration::from_secs(10) {
            ensure!(
                child.try_wait()?.is_none(),
                "Worker exited before {stage}; see {}",
                case.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
        child.kill()?;
        ensure!(
            marker.is_file() && child.wait()?.signal() == Some(9),
            "Worker was not killed at {stage}; see {}",
            case.display()
        );
        let cache = case.join("core-cache.json");
        let original_cache = fs::read(&cache)?;
        let state = persisted(&cache, &history)?;
        let durable = fs::read(case.join("fills.json"))?;
        let committed = journal::read_rows(&case)?;
        ensure!(
            committed.len() == 2
                && committed.contains(open)
                && committed.contains(close)
                && state["order_closing_fill_count"] == expected.0
                && state["position_closing_fill_count"] == expected.1
                && state["position_quantity"] == expected.2,
            "Unexpected state at {stage}: {state}"
        );
        let mut recovery = "LOAD_PERSISTED_CACHE";
        let mut unguarded = Vec::new();
        if state["structurally_consistent"] == false {
            for mode in ["unguarded", "generate-missing-enabled"] {
                let control = case.join(mode);
                fs::DirBuilder::new().mode(0o700).create(&control)?;
                fs::write(control.join("core-cache.json"), &original_cache)?;
                completed(
                    launch(&exe, execution, fees, &control, mode)?,
                    &control.join(format!("{mode}.log")),
                )?;
                unguarded.push(read(&control.join("unguarded.json"))?);
            }
            ensure!(
                unguarded[0]["entered_running"] == false
                    && unguarded[0]["core_after_start"]["position_quantity"] == "1"
                    && unguarded[0]["startup_error"]
                        .as_str()
                        .is_some_and(|error| error.contains("Unresolved positions"))
                    && unguarded[1]["entered_running"] == true
                    && unguarded[1]["core_after_start"]["position_quantity"] == "0"
                    && unguarded[1]["core_after_start"]["unknown_orders"] == 1
                    && unguarded[1]["core_after_start"]["unknown_position_fills"] == 1
                    && unguarded[1]["core_after_start"]["realized_pnl_cny"] == "-3.11",
                "Torn-state controls no longer match the observed Core reconciliation behavior"
            );
            let rejected = launch(&exe, execution, fees, &case, "guarded-restart")?.wait()?;
            ensure!(
                !rejected.success()
                    && fs::read_to_string(case.join("guarded-restart.log"))?
                        .contains("RECOVERY_REQUIRED: Core persisted order and position disagree")
                    && fs::read(&cache)? == original_cache,
                "Torn Core cache was not rejected intact"
            );
            completed(
                launch(&exe, execution, fees, &case, "reconstruct")?,
                &case.join("reconstruct.log"),
            )?;
            ensure!(
                fs::read(&cache)? == original_cache,
                "Torn source was overwritten during fresh rebuild"
            );
            recovery = "GUARD_REJECTED_THEN_REBUILT_FRESH_CACHE";
        } else {
            completed(
                launch(&exe, execution, fees, &case, "guarded-restart")?,
                &case.join("guarded-restart.log"),
            )?;
        }
        let result = read(&case.join("restart.json"))?;
        ensure!(
            result["matched_fills"] == 2
                && result["portfolio_net_position"] == "0"
                && fs::read(case.join("fills.json"))? == durable,
            "Dual-store restart diverged from the authoritative fill journal"
        );
        let rebuilt = case.join(if state["structurally_consistent"] == true {
            "core-cache.json"
        } else {
            "core-rebuild.json"
        });
        let state_after = persisted(&rebuilt, &history)?;
        ensure!(
            state_after["order_closing_fill_count"] == 1
                && state_after["position_closing_fill_count"] == 1
                && state_after["position_quantity"] == "0"
                && state_after["structurally_consistent"] == true,
            "Durable Core state did not finish reconciliation"
        );
        if let Some(prior) = &canonical {
            ensure!(*prior == result, "Recovery differs between crash points");
        } else {
            canonical = Some(result);
        }
        cases.push(
            json!({"kill_point":stage,"committed_journal_fills":2,"core_before_restart":state,
            "recovery":recovery,"core_after_restart":state_after,"unguarded_copies":unguarded}),
        );
    }
    let evidence = json!({"id":"CTP-TTS-DUAL-STORE-024","assertions":"PASS","cases":cases,
        "canonical_restart":canonical,"core_load_api":"CACHE_DATABASE_FACTORY","new_orders_sent":0});
    fs::write(output, serde_json::to_string_pretty(&evidence)? + "\n")?;
    println!("Dual store recovery passed; evidence: {}", output.display());
    Ok(())
}
