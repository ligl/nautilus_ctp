//! Deliver a durable TTS fill through the running node, then exercise restart windows.
#[path = "dual_store.rs"]
pub(crate) mod dual_store;
use super::{
    History, Replay, assemble, build_node_with_database, capture, long_snapshot, one,
    race::fill::journal, received, run_node_with_database,
};
use anyhow::{Context, Result, ensure};
use nautilus_common::{
    live::runner::get_exec_event_sender,
    messages::{ExecutionEvent, execution::ExecutionReport},
};
use nautilus_core::UUID4;
use nautilus_live::node::{NodeRunMode, NodeState};
use nautilus_model::{
    enums::{OrderStatus, OrderType},
    events::{OrderEventAny, OrderFilled},
    orders::Order,
    types::Quantity,
};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn source(execution: &str, fees: &str) -> Result<(Replay, History, Vec<Value>)> {
    let events = capture(execution, "--working-close-recovery", 3)?;
    let fees = capture(fees, "--read-only", 0)?;
    let before = one(&events, "account", 44)?;
    let replay = Replay::with_account(fees.clone(), "rb2701", before)?;
    let history = assemble(&replay, &events, &fees)?;
    Ok((replay, history, events))
}

fn raw_fills(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|e| e["kind"] == "trade_update")
        .map(|e| &e["data"])
        .collect()
}

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn signal_checkpoint(dir: &Path, stage: &str, observed: &Value) -> Result<()> {
    let temp = dir.join("checkpoint.pending");
    fs::write(&temp, serde_json::to_vec(observed)?)?;
    fs::rename(temp, dir.join(format!("{stage}.ready")))?;
    loop {
        thread::park();
    }
}

pub(crate) async fn worker(execution: &str, fees: &str, dir: &Path, stage: &str) -> Result<()> {
    worker_with_cache(execution, fees, dir, stage, None).await
}

async fn worker_with_cache(
    execution: &str,
    fees: &str,
    dir: &Path,
    stage: &str,
    cache_path: Option<&Path>,
) -> Result<()> {
    let (mut replay, history, events) = source(execution, fees)?;
    let observed = raw_fills(&events);
    let mut database =
        cache_path.map(|path| crate::file_cache::FileFactory::new(path.to_path_buf()));
    if stage == "restart" {
        let rows = journal::read_rows(dir)?;
        ensure!(
            rows.len() == observed.len() && observed.iter().all(|row| rows.contains(row)),
            "Restart did not read the complete committed fill set"
        );
        let result = run_node_with_database(replay, Ok(history), database).await?;
        fs::write(
            dir.join("restart.json"),
            serde_json::to_vec_pretty(&result["core"])?,
        )?;
        return Ok(());
    }
    ensure!(
        matches!(
            stage,
            "steady"
                | "before-dispatch"
                | "after-dispatch"
                | "terminal-before-trade"
                | "between-order-position"
        ),
        "Unknown online case"
    );
    let fill = history
        .fills
        .last()
        .context("Missing closing fill")?
        .clone();
    let client_order = fill.client_order_id.context("Missing close identity")?;
    let id = fill.instrument_id;
    let account = fill.account_id;
    let expected_pnl = history.net;
    let mut close = history
        .orders
        .iter()
        .find(|o| o.venue_order_id == fill.venue_order_id)
        .context("Missing closing order")?
        .clone();
    let terminal = close.clone();
    close.order_status = OrderStatus::Accepted;
    close.filled_qty = Quantity::zero(0);
    close.avg_px = None;
    close.ts_last = close.ts_accepted;
    let start_time = close.ts_accepted;
    let canceled = history
        .orders
        .iter()
        .find(|o| o.order_status == OrderStatus::Canceled)
        .context("Missing resting order cancellation")?
        .clone();
    let mut initial = long_snapshot(
        history,
        close,
        received(one(&events, "position", 90)?)?,
        start_time,
    )?;
    initial.mass.add_order_reports(vec![canceled]);
    replay.execution_mass = Some(Ok(initial.mass));
    if stage == "between-order-position" {
        database
            .as_mut()
            .context("Missing persistent Core cache")?
            .pause_after_fill = Some((fill.trade_id, dir.join("between-order-position.ready")));
    }
    let (mut node, link) = build_node_with_database(replay, "TTS-Online-Fill", database)?;
    let handle = node.handle();
    let cache = node.kernel().cache();
    let clock = node.kernel().clock();
    let trader_id = node.kernel().trader_id();
    let close_input = dir.join("close.json");
    let drive = async {
        let result = async {
            while !handle.is_running() {
                ensure!(handle.state() != NodeState::Stopped, "LiveNode stopped before runtime delivery");
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let strategy_id = {
                let cache = cache.borrow();
                let order = cache.order(&client_order).context("Missing accepted close before fill")?;
                ensure!(order.status() == OrderStatus::Accepted
                    && cache.positions_open(None, Some(&id), None, Some(&account), None).len() == 1,
                    "Initial state is not accepted close and open position");
                order.strategy_id()
            };
            let rows_before = journal::read_rows(dir)?;
            ensure!(rows_before.len() == 1 && &rows_before[0] == observed[0], "Only the opening fill should be committed");
            let sender = get_exec_event_sender();
            let mut terminal_without_fill = None;
            if stage == "terminal-before-trade" {
                let terminal_callback = events.iter().find(|e| {
                    e["kind"] == "order_update"
                        && e["data"]["OrderSysID"] == fill.venue_order_id.as_str()
                        && e["data"]["OrderStatus"] == "0"
                }).context("No terminal CTP order callback")?;
                let trade_callback = events.iter().find(|e| {
                    e["kind"] == "trade_update" && e["data"]["TradeID"] == fill.trade_id.as_str()
                }).context("No authoritative CTP trade callback")?;
                ensure!(received(terminal_callback)? < received(trade_callback)?,
                    "CTP capture does not show the terminal-order-first sequence");
                let dispatched = handle.metrics_snapshot().exec_events.dispatched;
                sender.send(ExecutionEvent::Report(ExecutionReport::Order(Box::new(terminal))))
                    .map_err(|_| anyhow::anyhow!("Terminal order ingress closed"))?;
                while handle.metrics_snapshot().exec_events.dispatched == dispatched {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let cache = cache.borrow();
                let order = cache.order(&client_order).context("Missing closing order after report")?;
                let positions = cache.positions_open(None, Some(&id), None, Some(&account), None);
                ensure!(
                    order.status() == OrderStatus::Accepted && order.filled_qty().is_zero()
                        && matches!(positions.as_slice(), [position] if position.quantity == Quantity::from(1))
                        && journal::read_rows(dir)? == rows_before,
                    "Terminal order report changed inventory before the authoritative fill"
                );
                terminal_without_fill = Some(json!({
                    "core_order":"ACCEPTED","core_fill_quantity":"0","open_position_quantity":"1",
                    "durable_fills":1,"captured_terminal_order_preceded_trade":true,
                }));
            }
            journal::worker(dir, &close_input, "none")?;
            let rows_after = journal::read_rows(dir)?;
            ensure!(rows_after.len() == 2 && observed.iter().all(|row| rows_after.contains(row)),
                "Close was not durably committed before dispatch");
            if stage == "before-dispatch" {
                let status = cache.borrow().order(&client_order).map(|o| o.status());
                ensure!(status == Some(OrderStatus::Accepted), "Closing event applied before dispatch");
                signal_checkpoint(dir, stage, &json!({"closing_status":"ACCEPTED","committed_fills":2,"closing_applied":false}))?;
            }
            let ts_init = clock.borrow().timestamp_ns();
            let direct = OrderFilled::new(
                trader_id, strategy_id, id, client_order, fill.venue_order_id, account,
                fill.trade_id, fill.order_side, OrderType::Limit, fill.last_qty, fill.last_px,
                fill.commission.currency, fill.liquidity_side, UUID4::new(), fill.ts_event, ts_init,
                false, fill.venue_position_id, Some(fill.commission), None,
            );
            let counter = handle.metrics_snapshot().exec_events.dispatched;
            sender.send(ExecutionEvent::Order(OrderEventAny::Filled(direct)))
                .map_err(|_| anyhow::anyhow!("Live fill ingress closed"))?;
            while handle.metrics_snapshot().exec_events.dispatched < counter + 1 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let inspect = || -> Result<Value> {
                let cache = cache.borrow();
                let order = cache.order(&client_order).context("Missing online closing order")?;
                let positions = cache.positions(None, Some(&id), None, Some(&account), None);
                let [position] = positions.as_slice() else {
                    anyhow::bail!("Expected one Core position");
                };
                let fills: Vec<_> = order.events().into_iter().filter_map(|event| match event {
                    OrderEventAny::Filled(fill) => Some(fill),
                    _ => None,
                }).collect();
                let [actual] = fills.as_slice() else {
                    anyhow::bail!("Expected one closing event, got {}", fills.len());
                };
                ensure!(
                    order.status() == OrderStatus::Filled && position.is_closed()
                        && position.quantity.is_zero() && position.realized_pnl == Some(expected_pnl)
                        && actual.trade_id == fill.trade_id && actual.commission == Some(fill.commission)
                        && actual.last_px == fill.last_px && actual.last_qty == fill.last_qty
                        && actual.venue_order_id == fill.venue_order_id && actual.ts_event == fill.ts_event,
                    "Online closing fill differs from the captured trade"
                );
                Ok(json!({"closing_status":"FILLED","committed_fills":2,"closing_applied":true,
                    "closing_trade_id":actual.trade_id,"closing_fill_events":fills.len(),
                    "position_quantity":position.quantity.to_string(),
                    "realized_pnl_cny":expected_pnl.as_decimal().to_string()}))
            };
            let online = inspect()?;
            if stage == "after-dispatch" {
                signal_checkpoint(dir, stage, &online)?;
            }
            let duplicate_counter = handle.metrics_snapshot().exec_events.dispatched;
            sender.send(ExecutionEvent::Report(ExecutionReport::Fill(Box::new(fill.clone()))))
                .map_err(|_| anyhow::anyhow!("Duplicate report ingress closed"))?;
            while handle.metrics_snapshot().exec_events.dispatched < duplicate_counter + 1 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            ensure!(inspect()? == online, "Query duplicate changed applied execution state");
            fs::write(dir.join("online.json"), serde_json::to_vec_pretty(&json!({
                "first_delivery":online,"duplicate_report_dispatched":true,"after_duplicate_unchanged":true,
                "terminal_report_without_fill":terminal_without_fill,
            }))?)?;
            Ok::<(), anyhow::Error>(())
        }.await;
        handle.stop();
        result
    };
    let (lifecycle, result) = tokio::time::timeout(Duration::from_secs(7), async {
        tokio::join!(node.run_with_mode(NodeRunMode::Hosted), drive)
    })
    .await
    .context("Online fill experiment timed out")?;
    lifecycle?;
    result?;
    ensure!(
        node.state() == NodeState::Stopped && link.count("Trader", "submit_rejected") == 0,
        "LiveNode teardown or submission check failed"
    );
    node.dispose();
    Ok(())
}

fn launch(exe: &Path, execution: &str, fees: &str, dir: &Path, stage: &str) -> Result<Child> {
    let log = File::create(dir.join(format!("{stage}.log")))?;
    Ok(Command::new(exe)
        .arg("--tts-online-fill-worker")
        .arg(execution)
        .arg(fees)
        .arg(dir)
        .arg(stage)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?)
}

fn completed(mut child: Child, log: &Path) -> Result<()> {
    let status = child.wait()?;
    ensure!(
        status.success(),
        "Online worker failed; see {}",
        log.display()
    );
    Ok(())
}

pub(crate) fn run(execution: &str, fees: &str, output: &Path) -> Result<()> {
    let (_, _, events) = source(execution, fees)?;
    let rows = raw_fills(&events);
    let [open, close] = rows.as_slice() else {
        anyhow::bail!("Expected real opening and closing fills");
    };
    let root = journal::run_directory(output, "online-fill")?;
    let exe = std::env::current_exe()?;
    let mut cases = Vec::new();
    let mut canonical = None;
    for stage in [
        "steady",
        "terminal-before-trade",
        "before-dispatch",
        "after-dispatch",
    ] {
        let dir = root.join(stage);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let input = journal::input(&dir, "open", &[*open])?;
        journal::input(&dir, "close", &[*close])?;
        journal::worker(&dir, &input, "none")?;
        let mut child = launch(&exe, execution, fees, &dir, stage)?;
        let observed = if matches!(stage, "steady" | "terminal-before-trade") {
            completed(child, &dir.join(format!("{stage}.log")))?;
            read(&dir.join("online.json"))?
        } else {
            let marker = dir.join(format!("{stage}.ready"));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !marker.is_file() && Instant::now() < deadline {
                ensure!(
                    child.try_wait()?.is_none(),
                    "Worker exited before {stage}; see {}",
                    dir.display()
                );
                thread::sleep(Duration::from_millis(10));
            }
            child.kill()?;
            ensure!(
                child.wait()?.signal() == Some(9) && marker.is_file(),
                "Failed to interrupt online process at {stage}; see {}",
                dir.display()
            );
            read(&marker)?
        };
        let committed = fs::read(dir.join("fills.json"))?;
        completed(
            launch(&exe, execution, fees, &dir, "restart")?,
            &dir.join("restart.log"),
        )?;
        let restart = read(&dir.join("restart.json"))?;
        ensure!(
            restart["matched_fills"] == 2
                && restart["portfolio_net_position"] == "0"
                && fs::read(dir.join("fills.json"))? == committed,
            "Recovery lost or re-applied a committed fill"
        );
        if let Some(expected) = &canonical {
            ensure!(
                *expected == restart,
                "Recovery diverged among online crash points"
            );
        } else {
            canonical = Some(restart);
        }
        cases.push(
            json!({"case":stage,"observed":observed,"restart_matched_fills":2,
            "restart_journal_unchanged":true}),
        );
    }
    let report = json!({"id":"CTP-TTS-LIVE-FILL-023","assertions":"PASS","cases":cases,
        "canonical_restart":canonical,"new_orders_sent":0,"core_runtime_storage":"IN_MEMORY"});
    fs::write(output, serde_json::to_string_pretty(&report)? + "\n")?;
    println!(
        "Online fill experiment passed; evidence: {}",
        output.display()
    );
    Ok(())
}
