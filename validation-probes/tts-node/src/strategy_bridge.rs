//! Bounded custody of native submit/cancel commands through Nautilus public clients.
#[path = "native_strategy_crash.rs"]
pub(crate) mod crash;
use super::{Config, Factory, Link, Mode, Replay, received, shanghai_time, text};
use anyhow::{Context, Result, ensure};
use nautilus_common::{
    actor::DataActor,
    enums::Environment,
    live::runner::get_exec_event_sender,
    messages::{
        ExecutionEvent,
        execution::{CancelOrder, SubmitOrder},
    },
    timer::TimeEvent,
};
use nautilus_core::UUID4;
use nautilus_live::{builder::LiveNodeBuilder, config::LiveNodeConfig, node::NodeRunMode};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderType, TimeInForce},
    events::{OrderAccepted, OrderCanceled, OrderEventAny, OrderFilled, OrderSubmitted},
    identifiers::{
        AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, TradeId, VenueOrderId,
    },
    orders::{Order, OrderAny},
    reports::ExecutionMassStatus,
    types::{Currency, Price, Quantity},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    rc::Rc,
    time::Duration,
};

const CLIENT: &str = "CTP-PROBE-TRADER";

#[derive(Debug)]
struct State {
    ownership: bool,
    input: Option<ChildStdin>,
    next: Option<Value>,
    dispatched: Option<Value>,
    submitted: BTreeMap<String, SubmitOrder>,
    refs: BTreeMap<String, String>,
    withheld_origin: Option<Value>,
    working_query: Option<Value>,
    query_ack: Option<String>,
    test_query_ack: bool,
    venues: BTreeMap<String, ClientOrderId>,
    accepted: BTreeSet<ClientOrderId>,
    fills: BTreeSet<TradeId>,
    recovered: Option<(OrderAny, Value)>,
    strategy_events: Vec<Value>,
    commands: Vec<Value>,
    error: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Bridge(RefCell<State>);
impl Bridge {
    fn new(input: Option<ChildStdin>, test_query_ack: bool) -> Self {
        Self(RefCell::new(State {
            ownership: false,
            input,
            next: None,
            dispatched: None,
            submitted: BTreeMap::new(),
            refs: BTreeMap::new(),
            withheld_origin: None,
            working_query: None,
            query_ack: None,
            test_query_ack,
            venues: BTreeMap::new(),
            accepted: BTreeSet::new(),
            fills: BTreeSet::new(),
            recovered: None,
            strategy_events: Vec::new(),
            commands: Vec::new(),
            error: None,
        }))
    }

    fn write(
        state: &mut State,
        request: &Value,
        client_order: ClientOrderId,
        native: Value,
    ) -> Result<()> {
        ensure!(
            request["data"] == native,
            "SDK phase and Nautilus command disagree"
        );
        let input = state.input.as_mut().context("Native stdin closed")?;
        let message = json!({"request_id":request["request_id"],"client_order_id":client_order,"order":native});
        writeln!(input, "{message}")?;
        input.flush()?;
        state.commands.push(message);
        Ok(())
    }

    pub fn submit(&self, command: SubmitOrder, account: AccountId) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let request = state.dispatched.take().context("No scoped native phase")?;
        let order = &command.order_init;
        let tags = order
            .tags
            .as_deref()
            .context("Explicit CTP offset required")?;
        let ownership = state.ownership;
        if ownership {
            let (owner, side, position, close) = match request["request_id"].as_i64() {
                Some(51) => ("OwnerA-001", OrderSide::Buy, "OWN-A-LONG", false),
                Some(52) => ("OwnerB-002", OrderSide::Sell, "OWN-B-SHORT", false),
                Some(53) => ("OwnerA-001", OrderSide::Sell, "OWN-A-LONG", true),
                _ => anyhow::bail!("Unexpected ownership command phase"),
            };
            ensure!(
                command.strategy_id.as_str() == owner
                    && order.order_side == side
                    && command
                        .position_id
                        .is_some_and(|id| id.as_str() == position)
                    && order.reduce_only == close,
                "Wrong strategy, side or position for ownership phase"
            );
        }
        let offset = match tags
            .iter()
            .map(|tag| tag.as_str())
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["ctp.offset=OPEN"]
                if (order.order_side == OrderSide::Buy || ownership) && !order.reduce_only =>
            {
                "0"
            }
            ["ctp.offset=CLOSE_TODAY"]
                if order.order_side == OrderSide::Sell && order.reduce_only =>
            {
                "3"
            }
            _ => anyhow::bail!("Unsupported CTP order intent"),
        };
        ensure!(
            command.instrument_id
                == InstrumentId::from(if ownership {
                    "rb2705.SHFE"
                } else {
                    "rb2701.SHFE"
                })
                && order.quantity == Quantity::from(1)
                && order.order_type == OrderType::Limit
                && order.time_in_force == TimeInForce::Day
                && command.exec_algorithm_id.is_none(),
            "Unsupported bounded order shape"
        );
        let price = order.price.context("Limit price missing")?.as_f64();
        let native = json!({"operation":"insert","side":if order.order_side==OrderSide::Buy {"0"} else {"1"},
            "offset":offset,"price":price,"quantity":1});
        let id = command.client_order_id;
        ensure!(
            !state.submitted.contains_key(id.as_str()),
            "Repeated Nautilus ClientOrderId"
        );
        Self::write(&mut state, &request, id, native)?;
        send(OrderEventAny::Submitted(OrderSubmitted::new(
            command.trader_id,
            command.strategy_id,
            command.instrument_id,
            id,
            account,
            UUID4::new(),
            command.ts_init,
            command.ts_init,
        )))?;
        state.submitted.insert(id.to_string(), command);
        Ok(())
    }

    pub fn cancel(&self, command: CancelOrder) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let request = state
            .dispatched
            .take()
            .context("No scoped native cancel phase")?;
        let venue_order = command
            .venue_order_id
            .context("Missing venue order ID in strategy cancellation")?;
        ensure!(
            state.venues.get(venue_order.as_str()) == Some(&command.client_order_id),
            "Cancellation identity does not match the accepted order"
        );
        Self::write(
            &mut state,
            &request,
            command.client_order_id,
            json!({"operation":"cancel","venue_order_id":venue_order}),
        )
    }

    fn ingest(&self, mut event: Value, account: AccountId) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let mut from_query = false;
        if state.test_query_ack && event["kind"] == "order" {
            ensure!(
                event["request_id"] == 82
                    && event
                        .get("error_id")
                        .is_some_and(|error| error.is_null() || error == 0),
                "Recovery query has an unexpected request or error"
            );
            let order = &event["data"];
            if let Some(intent) = &state.withheld_origin
                && [
                    "TradingDay",
                    "FrontID",
                    "SessionID",
                    "OrderRef",
                    "ExchangeID",
                    "InstrumentID",
                    "Direction",
                    "CombOffsetFlag",
                    "VolumeTotalOriginal",
                ]
                .iter()
                .all(|field| intent[field] == order[field])
            {
                ensure!(
                    state.working_query.is_none()
                        && order["OrderStatus"] == "3"
                        && order["VolumeTraded"] == 0
                        && order["VolumeTotal"] == 1
                        && text(order, "LimitPrice")?.parse::<f64>().ok()
                            == intent["LimitPrice"].as_f64(),
                    "Recovery query identity is ambiguous or changed"
                );
                state.working_query = Some(event.clone());
            }
            if event["is_last"] != true {
                return Ok(());
            }
            event = state
                .working_query
                .take()
                .context("No exact query identity for unacknowledged order")?;
            event["kind"] = json!("order_update");
            from_query = true;
        }
        let raw = &event["data"];
        match event["kind"].as_str() {
            Some("command_required") => {
                ensure!(
                    state.next.is_none() && state.dispatched.is_none(),
                    "Overlapping native command phases"
                );
                state.next = Some(event);
                return Ok(());
            }
            Some("test_insert") => {
                if state.ownership && raw["nautilus_client_order_id"].is_null() {
                    return Ok(());
                }
                let client = text(raw, "nautilus_client_order_id")?;
                ensure!(
                    state.submitted.contains_key(client),
                    "Native insert lacks an originating strategy command"
                );
                if state.test_query_ack && event["request_id"] == 70 {
                    state.withheld_origin = Some(raw.clone());
                }
                state
                    .refs
                    .insert(text(raw, "OrderRef")?.into(), client.into());
                return Ok(());
            }
            Some("test_cancel") => return Ok(()),
            Some("order_update" | "trade_update") => {}
            _ => return Ok(()),
        }
        if let Some((order, original)) = &state.recovered
            && raw["OrderRef"] == original["OrderRef"]
        {
            ensure!(
                event["kind"] == "order_update"
                    && [
                        "InstrumentID",
                        "ExchangeID",
                        "TradingDay",
                        "FrontID",
                        "SessionID",
                        "OrderSysID"
                    ]
                    .iter()
                    .all(|field| raw[field] == original[field])
                    && raw["VolumeTraded"] == 0,
                "Unexpected execution for the recovered close"
            );
            if raw["OrderStatus"] == "5" {
                let timestamp = received(&event)?;
                send(OrderEventAny::Canceled(OrderCanceled::new(
                    order.trader_id(),
                    order.strategy_id(),
                    order.instrument_id(),
                    order.client_order_id(),
                    UUID4::new(),
                    timestamp,
                    timestamp,
                    false,
                    Some(VenueOrderId::from(text(raw, "OrderSysID")?.trim())),
                    Some(account),
                    None,
                )))?;
                state.recovered = None;
            }
            return Ok(());
        }
        let Some(client) = state.refs.get(text(raw, "OrderRef")?) else {
            return Ok(());
        };
        let cmd = state
            .submitted
            .get(client)
            .context("Unknown native order reference")?
            .clone();
        if state.test_query_ack
            && event["kind"] == "order_update"
            && client == "CTP-STRATEGY-70"
            && raw["OrderStatus"] == "3"
            && !from_query
        {
            return Ok(());
        }
        let venue = text(raw, "OrderSysID")?.trim();
        if venue.is_empty() {
            return Ok(());
        }
        let venue_order = VenueOrderId::from(venue);
        let received = received(&event)?;
        if event["kind"] == "order_update" {
            // SimNow can give NoTradeQueueing only for working orders and go
            // straight to AllTraded when marketable. The raw trade still supplies the fill.
            if matches!(raw["OrderStatus"].as_str(), Some("3" | "0"))
                && state.accepted.insert(cmd.client_order_id)
            {
                state.venues.insert(venue.to_owned(), cmd.client_order_id);
                if from_query {
                    state.query_ack = Some(venue.to_owned());
                }
                send(OrderEventAny::Accepted(OrderAccepted::new(
                    cmd.trader_id,
                    cmd.strategy_id,
                    cmd.instrument_id,
                    cmd.client_order_id,
                    venue_order,
                    account,
                    UUID4::new(),
                    received,
                    received,
                    false,
                )))?;
            } else if raw["OrderStatus"] == "5" {
                send(OrderEventAny::Canceled(OrderCanceled::new(
                    cmd.trader_id,
                    cmd.strategy_id,
                    cmd.instrument_id,
                    cmd.client_order_id,
                    UUID4::new(),
                    received,
                    received,
                    false,
                    Some(venue_order),
                    Some(account),
                    None,
                )))?;
            }
        } else {
            ensure!(
                state.venues.get(venue) == Some(&cmd.client_order_id),
                "Trade has no accepted venue order"
            );
            let id = TradeId::from(text(raw, "TradeID")?.trim());
            if state.fills.insert(id) {
                let ts = shanghai_time(text(raw, "TradeDate")?, text(raw, "TradeTime")?, 0)?;
                let side = if raw["Direction"] == "0" {
                    OrderSide::Buy
                } else {
                    OrderSide::Sell
                };
                ensure!(
                    raw["Volume"] == 1
                        && side == cmd.order_init.order_side
                        && raw["OffsetFlag"] == if cmd.order_init.reduce_only { "3" } else { "0" },
                    "Trade differs from strategy intent"
                );
                send(OrderEventAny::Filled(OrderFilled::new(
                    cmd.trader_id,
                    cmd.strategy_id,
                    cmd.instrument_id,
                    cmd.client_order_id,
                    venue_order,
                    account,
                    id,
                    side,
                    OrderType::Limit,
                    Quantity::from(1),
                    Price::from(text(raw, "Price")?),
                    Currency::CNY(),
                    LiquiditySide::NoLiquiditySide,
                    UUID4::new(),
                    ts,
                    received,
                    false,
                    cmd.position_id,
                    None,
                    None,
                )))?;
            }
        }
        Ok(())
    }
}
fn send(event: OrderEventAny) -> Result<()> {
    get_exec_event_sender()
        .send(ExecutionEvent::Order(event))
        .map_err(|_| anyhow::anyhow!("Core execution ingress closed"))
}

#[derive(Debug)]
struct ProbeStrategy {
    core: StrategyCore,
    bridge: Rc<Bridge>,
    ownership_role_b: Option<bool>,
}
impl ProbeStrategy {
    fn command(&mut self, request: &Value) -> Result<()> {
        let data = &request["data"];
        let client = Some(ClientId::from(CLIENT));
        if data["operation"] == "cancel" {
            let id = self
                .bridge
                .0
                .borrow()
                .venues
                .get(text(data, "venue_order_id")?)
                .copied()
                .context("No accepted strategy order for cancel")?;
            return self.cancel_order(id, client, None);
        }
        let id = ClientOrderId::from(format!("CTP-STRATEGY-{}", request["request_id"]).as_str());
        let close = data["offset"] == "3";
        let price = Price::new(data["price"].as_f64().context("Missing limit")?, 0);
        let order = self.order().limit(
            InstrumentId::from(if self.ownership_role_b.is_some() {
                "rb2705.SHFE"
            } else {
                "rb2701.SHFE"
            }),
            if data["side"] == "1" {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            },
            Quantity::from(1),
            price,
            Some(TimeInForce::Day),
            None,
            None,
            Some(close),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(vec![if close {
                "ctp.offset=CLOSE_TODAY".into()
            } else {
                "ctp.offset=OPEN".into()
            }]),
            Some(id),
        );
        self.submit_order(
            order,
            Some(PositionId::from(match self.ownership_role_b {
                Some(false) => "OWN-A-LONG",
                Some(true) => "OWN-B-SHORT",
                None => "CTP-STRATEGY-RB-LONG",
            })),
            client,
            None,
        )
    }
}
impl DataActor for ProbeStrategy {
    fn on_start(&mut self) -> Result<()> {
        self.clock().set_timer(
            "ctp-strategy-test",
            Duration::from_millis(8),
            None,
            None,
            None,
            None,
            None,
        )?;
        Ok(())
    }
    fn on_time_event(&mut self, _: &TimeEvent) -> Result<()> {
        if let Some(role_b) = self.ownership_role_b
            && self
                .bridge
                .0
                .borrow()
                .next
                .as_ref()
                .is_some_and(|e| (e["request_id"] == 52) != role_b)
        {
            return Ok(());
        }
        let next = self.bridge.0.borrow_mut().next.take();
        if let Some(request) = next {
            self.bridge.0.borrow_mut().dispatched = Some(request.clone());
            if let Err(error) = self.command(&request) {
                self.bridge.0.borrow_mut().error = Some(format!("{error:#}"));
            }
        }
        Ok(())
    }
}
nautilus_strategy!(ProbeStrategy, {
    fn on_order_accepted(&mut self, e: OrderAccepted) {
        self.bridge
            .0
            .borrow_mut()
            .strategy_events
            .push(json!({"kind":"accepted","client":e.client_order_id,"venue":e.venue_order_id}));
    }
    fn on_order_filled(&mut self, e: &OrderFilled) {
        let mut state = self.bridge.0.borrow_mut();
        let mut event =
            json!({"kind":"filled","client":e.client_order_id,"trade":e.trade_id,"qty":e.last_qty});
        if state.ownership {
            event["strategy"] = json!(e.strategy_id);
        }
        state.strategy_events.push(event);
    }
    fn on_order_canceled(&mut self, e: &OrderCanceled) {
        self.bridge
            .0
            .borrow_mut()
            .strategy_events
            .push(json!({"kind":"canceled","client":e.client_order_id}));
    }
});

pub(crate) fn rows(directory: &str) -> Result<Vec<Value>> {
    fs::read_to_string(std::path::Path::new(directory).join("events.jsonl"))?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

pub(crate) fn output_lines(child: &mut Child) -> Result<std::sync::mpsc::Receiver<String>> {
    let output = BufReader::new(child.stdout.take().context("No native output")?);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in output.lines().map_while(std::result::Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    Ok(rx)
}

#[path = "tts_ownership_bridge.rs"]
pub(crate) mod ownership;

pub(crate) async fn run(
    probe: &str,
    profile: &str,
    market: &str,
    output: &str,
    local: Option<&str>,
) -> Result<()> {
    let market_data = rows(market)?;
    let crash_dir = if local.is_none() {
        std::env::var_os("CTP_BRIDGE_CRASH_DIR").map(std::path::PathBuf::from)
    } else {
        None
    };
    let mut transport = Command::new(probe);
    transport.arg(profile);
    if let Some(path) = local {
        transport.arg(path);
    }
    let mut child = transport
        .arg("--strategy-bridge-test")
        .env("CTP_TTS_INSTRUMENT", "rb2701")
        .env("CTP_SIMNOW_INSTRUMENT", "rb2701")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let rx = output_lines(&mut child)?;
    if let Some(dir) = &crash_dir {
        fs::write(dir.join("native-pid"), child.id().to_string())?;
    }
    let bridge = Rc::new(Bridge::new(
        child.stdin.take(),
        local.is_none() && std::env::var("CTP_BRIDGE_QUERY_ACK").as_deref() == Ok("1"),
    ));
    // The first command request follows native flat/no-active-order checks. Do not
    // start Core with a scoped blank report until that handshake has arrived.
    let first = tokio::time::timeout(Duration::from_secs(35), async {
        let mut preflight_account = None;
        loop {
            match rx.try_recv() {
                Ok(line) => {
                    if let Some(value) = line.strip_prefix("CTP_BRIDGE ") {
                        let event: Value = serde_json::from_str(value)?;
                        if event["kind"] == "account" && event["request_id"] == 44 {
                            ensure!(
                                event["is_last"] == true
                                    && event["data"].is_object()
                                    && preflight_account.is_none(),
                                "Incomplete native account before strategy startup"
                            );
                            preflight_account = Some(event);
                            continue;
                        }
                        ensure!(
                            event["kind"] == "command_required" && event["request_id"] == 50,
                            "Unexpected native preflight"
                        );
                        return Ok::<_, anyhow::Error>((
                            event,
                            preflight_account.context("Missing live account callback")?,
                        ));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(4)).await
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("Native preflight ended before an opening command")
                }
            }
        }
    })
    .await;
    let (first_request, native_account) = match first {
        Ok(Ok(result)) => result,
        other => {
            bridge.0.borrow_mut().input.take();
            let _ = child.wait()?;
            other.context("Native preflight timed out")??;
            unreachable!()
        }
    };
    if let Some(dir) = &crash_dir {
        fs::write(
            dir.join("preflight-account.json"),
            serde_json::to_vec(&native_account)?,
        )?;
    }
    let account_replay = Replay::with_risk_account(market_data, "rb2701", &native_account, true);
    let mut replay = match account_replay {
        Ok(replay) => replay,
        Err(error) => {
            bridge.0.borrow_mut().input.take();
            let _ = child.wait()?;
            return Err(error);
        }
    };
    let account = replay.account.account_id;
    let instrument = replay.instrument.id;
    bridge.ingest(first_request, account)?;
    replay.execution_mass = Some(Ok(ExecutionMassStatus::new(
        ClientId::from(CLIENT),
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
        trader_id: "CTPBRIDGE-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        ..Default::default()
    };
    config.exec_engine.reconciliation = true;
    config.exec_engine.generate_missing_orders = false;
    config.exec_engine.load_cache = crash_dir.is_some();
    let mut builder = LiveNodeBuilder::from_config(config)?
        .with_name("TTS-Strategy-Bridge")
        .add_data_client(None, Box::new(Factory(link.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(link.clone())), Box::new(Config))?;
    if let Some(dir) = &crash_dir {
        builder = builder.with_cache_database_factory(Box::new(
            crate::file_cache::FileFactory::new(dir.join("core-cache.json")),
        ));
    }
    let mut node = builder.build()?;
    node.add_strategy(ProbeStrategy {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("CtpTts-001".into()),
            ..Default::default()
        }),
        bridge: bridge.clone(),
        ownership_role_b: None,
    })?;
    let handle = node.handle();
    let cache = node.kernel().cache();
    let drive = async {
        let mut native_dir = None;
        let result = async {
            while !handle.is_running() {
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
            loop {
                if let Some(dir) = &crash_dir && dir.join("broker-has-order.json").is_file() {
                    let id = ClientOrderId::from("CTP-STRATEGY-70");
                    let cache = cache.borrow();
                    let order = cache.order(&id).context("Core has no submitted closing order")?;
                    let positions = cache.positions_open(None, Some(&instrument), None, Some(&account), None);
                    ensure!(order.status() == nautilus_model::enums::OrderStatus::Submitted
                        && order.venue_order_id().is_none()
                        && matches!(positions.as_slice(), [pos] if pos.quantity == Quantity::from(1)),
                        "Crash checkpoint already received a Core acknowledgement");
                    let marker = json!({"client_order_id":id,"state":"SUBMITTED","strategy_id":order.strategy_id(),
                        "venue_order_id":null,"position_quantity":1,"controller_pid":std::process::id()});
                    fs::write(dir.join("controller.pending"), serde_json::to_vec(&marker)?)?;
                    fs::rename(dir.join("controller.pending"), dir.join("controller-ready.json"))?;
                    std::future::pending::<()>().await;
                }
                if let Some(error) = bridge.0.borrow().error.clone() {
                    anyhow::bail!(error);
                }
                match rx.try_recv() {
                    Ok(line) => {
                        if let Some(value) = line.strip_prefix("CTP_BRIDGE ") {
                            bridge.ingest(serde_json::from_str(value)?, account)?;
                        } else if let Some(directory) = line.strip_prefix("Evidence directory: ") {
                            native_dir = Some(directory.to_string());
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(5)).await
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                }
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        bridge.0.borrow_mut().input.take();
        handle.stop();
        result?;
        native_dir.context("Missing native evidence directory")
    };
    let result = tokio::time::timeout(Duration::from_secs(130), async {
        tokio::join!(node.run_with_mode(NodeRunMode::Hosted), drive)
    })
    .await;
    bridge.0.borrow_mut().input.take();
    let status = child.wait()?;
    let (lifecycle, native_dir) = result.context("Strategy bridge timeout")?;
    lifecycle?;
    let native_dir = native_dir?;
    ensure!(status.success(), "Native strategy-command run failed");
    let portfolio = node.kernel().portfolio().net_position(&instrument);
    let state = bridge.0.borrow();
    ensure!(
        portfolio.is_zero()
            && state.commands.len() == 4
            && (!state.test_query_ack || state.query_ack.is_some())
            && state
                .strategy_events
                .iter()
                .filter(|e| e["kind"] == "filled")
                .count()
                == 2
            && state
                .strategy_events
                .iter()
                .filter(|e| e["kind"] == "canceled")
                .count()
                == 1,
        "Incomplete strategy callbacks or nonflat Core"
    );
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({"status":"PASS","native_capture":native_dir,
        "strategy_commands":state.commands,"strategy_events":state.strategy_events,
        "core_net_position":portfolio.to_string(),"live_fee_knowledge":"UNKNOWN",
        "resting_order_ack_from_complete_query":state.query_ack,
        "account_initialization":"SAME_NATIVE_SESSION_FLAT_AVAILABLE_CASH"}))?,
    )?;
    println!("Native strategy path passed; evidence: {output}");
    Ok(())
}
