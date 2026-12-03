//! Two live strategy clients against one isolated TTS contract.
use super::*;
use nautilus_common::cache::Cache;
use nautilus_common::messages::execution::ExecutionReport;
use nautilus_model::enums::{OmsType, OrderStatus, PositionSide};
use nautilus_model::identifiers::StrategyId;
use nautilus_model::reports::{OrderStatusReport, PositionStatusReport};
use std::path::Path;

const SYMBOL: &str = "rb2705";
const POSITIONS: [&str; 3] = ["OWN-A-LONG", "OWN-B-SHORT", "OWN-EXTERNAL-LONG"];
const OWNERS: [&str; 3] = ["OwnerA-001", "OwnerB-002", "EXTERNAL"];

fn broker_order(
    event: &Value,
    account: AccountId,
    instrument: InstrumentId,
    client: Option<ClientOrderId>,
) -> Result<OrderStatusReport> {
    let raw = &event["data"];
    let (status, done) = match raw["OrderStatus"].as_str() {
        Some("3") => (OrderStatus::Accepted, 0),
        Some("0") => (OrderStatus::Filled, 1),
        _ => anyhow::bail!("Unexpected scoped broker order status"),
    };
    let ts = received(event)?;
    let side = if raw["Direction"] == "0" {
        OrderSide::Buy
    } else {
        OrderSide::Sell
    };
    let mut report = OrderStatusReport::new(
        account,
        instrument,
        client,
        VenueOrderId::from(text(raw, "OrderSysID")?.trim()),
        Some(side),
        OrderType::Limit,
        TimeInForce::Day,
        status,
        Quantity::from(1),
        Quantity::from(done),
        ts,
        ts,
        ts,
        None,
    );
    report.price = Some(Price::from(text(raw, "LimitPrice")?));
    Ok(report)
}

fn view(cache: &Cache) -> Result<Vec<Value>> {
    POSITIONS.iter().zip(OWNERS).enumerate().map(|(i,(id,owner))| {
        let pos = cache.position(&PositionId::from(*id)).context("Missing owner position")?;
        ensure!(pos.strategy_id.as_str()==owner && pos.quantity==Quantity::from(u64::from(i!=0))
            && pos.events.len()==if i==0 {2} else {1}, "Wrong position quantity, owner or fill count");
        Ok(json!({"owner":owner,"position":id,"quantity":pos.quantity,
            "trades":pos.events.iter().map(|e|json!({"id":e.trade_id,"client":e.client_order_id,"venue":e.venue_order_id})).collect::<Vec<_>>(),
            "pnl":pos.realized_pnl.map(|value|value.as_decimal().to_string())}))
    }).collect()
}

async fn deliver_external(
    events: &[Value],
    cache: &Rc<RefCell<Cache>>,
    account: AccountId,
    instrument: InstrumentId,
) -> Result<()> {
    let external = events
        .iter()
        .find(|e| e["kind"] == "test_insert" && e["request_id"] == 50)
        .context("Missing external submission")?;
    let matches = |e: &&Value| e["data"]["OrderRef"] == external["data"]["OrderRef"];
    let order = events
        .iter()
        .filter(matches)
        .find(|e| e["kind"] == "order_update" && e["data"]["OrderStatus"] == "3")
        .or_else(|| {
            events
                .iter()
                .filter(matches)
                .find(|e| e["kind"] == "order_update" && e["data"]["OrderStatus"] == "0")
        })
        .context("Missing external native working or final callback")?;
    let trade = events
        .iter()
        .filter(matches)
        .find(|e| e["kind"] == "trade_update")
        .context("Missing external native fill callback")?;
    let mut report = broker_order(order, account, instrument, None)?;
    // On a native all-traded-first stream, establish the external order before applying its fill.
    report.order_status = OrderStatus::Accepted;
    report.filled_qty = Quantity::from(0);
    let venue = report.venue_order_id;
    ensure!(
        text(&trade["data"], "OrderSysID")?.trim() == venue.as_str()
            && trade["data"]["Volume"] == 1
            && trade["data"]["Direction"] == "0"
            && trade["data"]["OffsetFlag"] == "0",
        "Invalid external trade"
    );
    get_exec_event_sender()
        .send(ExecutionEvent::Report(ExecutionReport::Order(Box::new(
            report,
        ))))
        .map_err(|_| anyhow::anyhow!("Core execution ingress closed"))?;
    let (client, trader) = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(o) = cache
                .borrow()
                .orders(None, Some(&instrument), None, Some(&account), None)
                .into_iter()
                .find(|o| o.venue_order_id() == Some(venue))
            {
                ensure!(
                    o.strategy_id().as_str() == "EXTERNAL" && o.status() == OrderStatus::Accepted,
                    "External order was claimed by an internal strategy"
                );
                return Ok::<_, anyhow::Error>((o.client_order_id(), o.trader_id()));
            }
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    })
    .await
    .context("External order did not reach Core")??;
    let raw = &trade["data"];
    let time = received(trade)?;
    send(OrderEventAny::Filled(OrderFilled::new(
        trader,
        StrategyId::from("EXTERNAL"),
        instrument,
        client,
        venue,
        account,
        TradeId::from(text(raw, "TradeID")?.trim()),
        OrderSide::Buy,
        OrderType::Limit,
        Quantity::from(1),
        Price::from(text(raw, "Price")?),
        Currency::CNY(),
        LiquiditySide::NoLiquiditySide,
        UUID4::new(),
        time,
        time,
        false,
        Some(PositionId::from(POSITIONS[2])),
        None,
        None,
    )))
}

pub(crate) async fn run(
    probe: &str,
    profile: &str,
    market: &str,
    root: &Path,
    local: Option<&str>,
) -> Result<()> {
    let market = rows(market)?;
    let mut command = Command::new(probe);
    command.arg(profile);
    if let Some(local) = local {
        command.arg(local);
    }
    let mut child = command
        .arg("--ownership-ordering-test")
        .env("CTP_TTS_INSTRUMENT", SYMBOL)
        .env("CTP_SIMNOW_INSTRUMENT", SYMBOL)
        .env("CTP_OWNERSHIP_BRIDGE", "1")
        .env("CTP_CARRY_DIR", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let rx = output_lines(&mut child)?;
    let bridge = Rc::new(Bridge::new(child.stdin.take(), false));
    bridge.0.borrow_mut().ownership = true;
    let result = tokio::time::timeout(Duration::from_secs(165), async {
        let mut prefix = Vec::new();
        let first = loop {
            match rx.try_recv() {
                Ok(line) => {
                    if let Some(raw) = line.strip_prefix("CTP_BRIDGE ") {
                        let event: Value = serde_json::from_str(raw)?;
                        if event["kind"] == "command_required" {
                            ensure!(event["request_id"] == 51, "Unexpected first internal phase");
                            break event;
                        }
                        prefix.push(event);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(3)).await
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("Native setup interrupted")
                }
            }
        };
        let funds = prefix
            .iter()
            .find(|e| e["kind"] == "account" && e["request_id"] == 44 && e["is_last"] == true)
            .context("No live preflight account")?;
        let mut replay = Replay::with_scoped_risk_account(market, SYMBOL, funds)?;
        let account = replay.account.account_id;
        let instrument = replay.instrument.id;
        replay.execution_mass = Some(Ok(ExecutionMassStatus::new(
            CLIENT.into(),
            account,
            instrument.venue,
            replay.account.ts_init,
            None,
        )));
        let link = Rc::new(Link {
            mode: Mode::ReadOnly,
            session: Default::default(),
            journal: Default::default(),
            md_connected: Default::default(),
            td_connected: Default::default(),
            replay: Some(Rc::new(replay)),
            strategy_bridge: Some(bridge.clone()),
            flatten_dispatch: None,
        });
        let mut config = LiveNodeConfig {
            trader_id: "CTPOWNER-001".into(),
            environment: Environment::Sandbox,
            delay_post_stop: Duration::ZERO,
            ..Default::default()
        };
        config.exec_engine.reconciliation = true;
        config.exec_engine.generate_missing_orders = false;
        config.exec_engine.load_cache = true;
        let mut node = LiveNodeBuilder::from_config(config)?
            .with_name("TTS-Ownership")
            .with_cache_database_factory(Box::new(crate::file_cache::FileFactory::new(
                root.join("core.json"),
            )))
            .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
            .add_exec_client(None, Box::new(Factory(link)), Box::new(Config))?
            .build()?;
        for role in [false, true] {
            node.add_strategy(ProbeStrategy {
                core: StrategyCore::new(StrategyConfig {
                    strategy_id: Some(OWNERS[usize::from(role)].into()),
                    oms_type: Some(OmsType::Hedging),
                    ..Default::default()
                }),
                bridge: bridge.clone(),
                ownership_role_b: Some(role),
            })?;
        }
        let handle = node.handle();
        let cache = node.kernel().cache();
        let drive = async {
            let outcome = async {
                while !handle.is_running() {
                    tokio::time::sleep(Duration::from_millis(3)).await;
                }
                deliver_external(&prefix, &cache, account, instrument).await?;
                bridge.ingest(first, account)?;
                loop {
                    if let Some(error) = bridge.0.borrow().error.clone() {
                        anyhow::bail!(error);
                    }
                    if root.join("observation.json").is_file() && bridge.0.borrow().fills.len() == 3
                    {
                        break;
                    }
                    match rx.try_recv() {
                        Ok(line) => {
                            if let Some(raw) = line.strip_prefix("CTP_BRIDGE ") {
                                bridge.ingest(serde_json::from_str(raw)?, account)?;
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            tokio::time::sleep(Duration::from_millis(3)).await
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            anyhow::bail!(
                                "Native process exited before the cold-recovery checkpoint"
                            )
                        }
                    }
                }
                let state = bridge.0.borrow();
                let fills: Vec<_> = state
                    .strategy_events
                    .iter()
                    .filter(|e| e["kind"] == "filled")
                    .collect();
                ensure!(
                    state.commands.len() == 3
                        && fills.len() == 3
                        && fills[0]["strategy"] == OWNERS[0]
                        && fills[1]["strategy"] == OWNERS[1]
                        && fills[2]["strategy"] == OWNERS[0],
                    "Wrong strategy callbacks"
                );
                Ok::<_, anyhow::Error>(
                    json!({"native":fs::read_to_string(root.join("native-dir"))?,
                    "positions":view(&cache.borrow())?,"commands":state.commands,
                    "strategy_fills":fills,"pid":std::process::id()}),
                )
            }
            .await;
            handle.stop();
            outcome
        };
        let (lifecycle, proof) = tokio::join!(node.run_with_mode(NodeRunMode::Hosted), drive);
        lifecycle?;
        proof
    })
    .await;
    bridge.0.borrow_mut().input.take();
    let checkpoint = result
        .context("Ownership bridge timed out")
        .and_then(|proof| {
            fs::write(
                root.join("online.pending"),
                serde_json::to_vec_pretty(&proof?)?,
            )?;
            fs::rename(root.join("online.pending"), root.join("online.json"))?;
            Ok(())
        });
    let status = child.wait()?;
    checkpoint?;
    ensure!(status.success(), "Native ownership did not finish");
    Ok(())
}

pub(crate) async fn restore(market: &str, observation: &str, root: &Path) -> Result<()> {
    let online: Value = serde_json::from_slice(&fs::read(root.join("online.json"))?)?;
    let native: Value = serde_json::from_slice(&fs::read(root.join("observation.json"))?)?;
    let observation = rows(observation)?;
    let funds = observation
        .iter()
        .find(|e| e["kind"] == "account" && e["is_last"] == true)
        .context("Missing recovered account")?;
    let mut replay = Replay::with_scoped_risk_account(rows(market)?, SYMBOL, funds)?;
    let account = replay.account.account_id;
    let instrument = replay.instrument.id;
    let ts = replay.account.ts_init;
    let recovery_login = observation
        .iter()
        .find(|e| e["kind"] == "login" && e["domain"] == "Trader")
        .context("Missing independent login")?;
    let read_kind = |kind: &str| -> Result<Vec<&Value>> {
        let stream: Vec<_> = observation.iter().filter(|e| e["kind"] == kind).collect();
        ensure!(
            stream.last().is_some_and(|e| e["is_last"] == true)
                && stream
                    .iter()
                    .all(|e| e["error_id"].is_null() || e["error_id"] == 0),
            "Incomplete independent {kind} query"
        );
        Ok(stream
            .into_iter()
            .filter(|e| e["data"]["InstrumentID"] == SYMBOL)
            .collect())
    };
    let raw_positions = read_kind("position")?;
    ensure!(
        raw_positions.len() == 2
            && raw_positions.iter().all(|e| e["data"]["Position"] == 1
                && e["data"]["TodayPosition"] == 1
                && e["data"]["ShortFrozen"] == 0
                && e["data"]["LongFrozen"] == 0)
            && raw_positions
                .iter()
                .any(|e| e["data"]["PosiDirection"] == "2")
            && raw_positions
                .iter()
                .any(|e| e["data"]["PosiDirection"] == "3")
            && recovery_login["data"]["TradingDay"] == native["day"],
        "Unexpected independent inventory"
    );
    let raw_trades = read_kind("trade")?;
    let raw_orders = read_kind("order")?;
    let details = read_kind("position_detail")?;
    ensure!(
        raw_orders.iter().all(|e| matches!(
            e["data"]["OrderStatus"].as_str(),
            Some("0" | "2" | "4" | "5")
        )),
        "Unexpected working order on the scoped symbol"
    );
    for expected in native["details"]
        .as_array()
        .context("Missing original details")?
    {
        ensure!(
            details
                .iter()
                .any(|e| e["data"]["TradeID"] == expected["TradeID"]
                    && e["data"]["Volume"] == expected["Volume"]),
            "Native detailed lots changed"
        );
    }
    ensure!(
        raw_orders
            .iter()
            .all(|e| e["data"]["SessionID"] != recovery_login["data"]["SessionID"]),
        "Recovery query did not use a distinct session"
    );
    let mut mass = ExecutionMassStatus::new(CLIENT.into(), account, instrument.venue, ts, None);
    for pos in online["positions"]
        .as_array()
        .context("Missing saved ownership")?
    {
        for trade in pos["trades"]
            .as_array()
            .context("Missing saved trade identities")?
        {
            let venue = text(trade, "venue")?;
            let order = raw_orders
                .iter()
                .find(|e| e["data"]["OrderSysID"].as_str().map(str::trim) == Some(venue))
                .context("Lost original order")?;
            ensure!(
                raw_trades
                    .iter()
                    .any(
                        |e| e["data"]["OrderSysID"].as_str().map(str::trim) == Some(venue)
                            && e["data"]["TradeID"].as_str().map(str::trim) == trade["id"].as_str()
                    ),
                "Lost original fill"
            );
            mass.add_order_reports(vec![broker_order(
                order,
                account,
                instrument,
                Some(text(trade, "client")?.into()),
            )?]);
        }
    }
    for (id, side) in [
        (POSITIONS[1], PositionSide::Short),
        (POSITIONS[2], PositionSide::Long),
    ] {
        mass.add_position_reports(vec![PositionStatusReport::new(
            account,
            instrument,
            side,
            Quantity::from(1),
            ts,
            ts,
            None,
            Some(id.into()),
            None,
        )]);
    }
    replay.execution_mass = Some(Ok(mass));
    let link = Rc::new(Link {
        mode: Mode::ReadOnly,
        session: Default::default(),
        journal: Default::default(),
        md_connected: Default::default(),
        td_connected: Default::default(),
        replay: Some(Rc::new(replay)),
        strategy_bridge: None,
        flatten_dispatch: None,
    });
    let mut config = LiveNodeConfig {
        trader_id: "CTPOWNER-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        ..Default::default()
    };
    config.exec_engine.reconciliation = true;
    config.exec_engine.load_cache = true;
    config.exec_engine.generate_missing_orders = false;
    let mut node = LiveNodeBuilder::from_config(config)?
        .with_name("TTS-Ownership-Restart")
        .with_cache_database_factory(Box::new(crate::file_cache::FileFactory::new(
            root.join("core.json"),
        )))
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .build()?;
    node.start().await?;
    let recovered = view(&node.kernel().cache().borrow())?;
    ensure!(
        json!(recovered) == online["positions"] && link.count("Trader", "submit_rejected") == 0,
        "Cold recovery changed ownership, PnL or fill identity"
    );
    node.stop().await?;
    node.dispose();
    fs::write(
        root.join("restore.json"),
        serde_json::to_vec_pretty(&json!({
            "positions":recovered,"new_orders":0,"broker_session":recovery_login["data"]["SessionID"],
            "pid":std::process::id(),"status":"PASS"
        }))?,
    )?;
    Ok(())
}
