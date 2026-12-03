//! Actual LiveNode data-client -> DataEngine -> Strategy proof, with public sidecar data.
use crate::model::{self, Candidate, Emission};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use nautilus_common::{
    actor::DataActor,
    cache::CacheView,
    clients::DataClient,
    clock::Clock,
    enums::Environment,
    factories::{ClientConfig, DataClientFactory},
    live::runner::get_data_event_sender,
    messages::{
        DataEvent,
        data::{SubscribeBars, SubscribeCustomData},
    },
};
use nautilus_core::UnixNanos;
use nautilus_live::{
    builder::LiveNodeBuilder,
    config::LiveNodeConfig,
    node::{LiveNodeHandle, NodeRunMode},
};
use nautilus_model::{
    data::{Bar, CustomData, Data, DataType, HasTsInit, custom::CustomDataTrait},
    enums::AssetClass,
    identifiers::{ClientId, Symbol, Venue},
    instruments::FuturesContract,
    types::{Currency, Price, Quantity},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{StrategyConfig, StrategyCore},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    any::Any,
    cell::RefCell,
    collections::BTreeMap,
    io::BufRead,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
const CONTEXT: &str = "CtpSessionBarContext";
#[cfg(feature = "session-backtest")]
#[path = "session_bar_backtest.rs"]
pub mod backtest;

fn client() -> ClientId {
    ClientId::from("CTP-BAR-MD")
}
#[derive(Debug)]
struct State {
    case: Value,
    replay: Option<Vec<(Bar, CustomData)>>,
    journal: Option<PathBuf>,
    handle: RefCell<Option<LiveNodeHandle>>,
    observed: RefCell<Vec<Value>>,
    context_events: RefCell<Vec<Value>>,
    errors: RefCell<Vec<String>>,
    subscription_trace: RefCell<Vec<String>>,
    wall_receipts: RefCell<Vec<u64>>,
    reconnect_stats: RefCell<Value>,
    md_health_events: RefCell<Vec<Value>>,
}
impl State {
    fn stop(&self) {
        if let Some(h) = self.handle.borrow().as_ref() {
            h.stop();
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
struct BarContext(Value);
impl HasTsInit for BarContext {
    fn ts_init(&self) -> UnixNanos {
        UnixNanos::from(self.0["ts_event"].as_u64().unwrap())
    }
}
impl CustomDataTrait for BarContext {
    fn type_name(&self) -> &'static str {
        CONTEXT
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn ts_event(&self) -> UnixNanos {
        self.ts_init()
    }
    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.0)?)
    }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|v| v == self)
    }
}
#[derive(Debug)]
struct Config;
impl ClientConfig for Config {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
#[derive(Debug)]
struct Factory(Rc<State>);
impl DataClientFactory for Factory {
    fn create(
        &self,
        _: &str,
        _: &dyn ClientConfig,
        _: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        Ok(Box::new(Md {
            state: self.0.clone(),
            connected: false,
            bars: false,
            context: false,
            sent: false,
        }))
    }
    fn name(&self) -> &str {
        "CTP-SESSION-MD"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}
#[derive(Debug)]
struct Md {
    state: Rc<State>,
    connected: bool,
    bars: bool,
    context: bool,
    sent: bool,
}
impl Md {
    fn publish(&self, emissions: Vec<Emission>) -> Result<()> {
        let sender = get_data_event_sender();
        for e in emissions {
            let context = CustomData::from_arc(Arc::new(BarContext(e.context)));
            sender
                .send(DataEvent::Data(Data::Custom(context)))
                .map_err(|_| anyhow::anyhow!("Closed data channel"))?;
            sender
                .send(DataEvent::Data(e.bar.into()))
                .map_err(|_| anyhow::anyhow!("Closed data channel"))?;
        }
        Ok(())
    }
    fn maybe_stream(&mut self) -> Result<()> {
        if !self.bars || !self.context || self.sent {
            return Ok(());
        }
        self.sent = true;
        if let Some(path) = self.state.journal.clone() {
            let state = self.state.clone();
            let sender = get_data_event_sender();
            let mut case = state.case.clone();
            let task = tokio::spawn(async move {
                let seed_from_previous = case["use_previous_snapshot_as_seed"] == true;
                let mut candidate = (!seed_from_previous)
                    .then(|| Candidate::new(&case))
                    .transpose()?;
                let mut previous_volume: Option<(u64, u64)> = None;
                let session_bounds: Vec<_> = case["sessions"]
                    .as_array()
                    .context("Missing sessions")?
                    .iter()
                    .map(|s| {
                        Ok((
                            s["start_ns"].as_u64().context("Missing start")?,
                            s["end_ns"].as_u64().context("Missing end")?,
                        ))
                    })
                    .collect::<Result<_>>()?;
                let finish = case["finish_ns"].as_u64().context("Missing finish")?;
                let first = session_bounds.first().context("Missing first session")?.0;
                let mut reader = std::io::BufReader::new(std::fs::File::open(path)?);
                let mut pending = Vec::new();
                loop {
                    while reader.read_until(b'\n', &mut pending)? > 0 && pending.ends_with(b"\n") {
                        let record: Value = serde_json::from_slice(&pending)?;
                        pending.clear();
                        let raw = &record["data"];
                        if record["kind"] == "quote_snapshot" && raw["InstrumentID"] == "rb2701" {
                            let ts = model::raw_time(raw)?;
                            if seed_from_previous
                                && ts < first
                                && raw["TradingDay"] == case["sessions"][0]["trading_day"]
                                && previous_volume.is_none_or(|(previous, _)| ts >= previous)
                            {
                                previous_volume = Some((
                                    ts,
                                    raw["Volume"]
                                        .as_u64()
                                        .context("Missing pre-window volume")?,
                                ));
                            }
                            if session_bounds
                                .iter()
                                .any(|&(start, end)| start <= ts && ts < end)
                            {
                                if candidate.is_none() {
                                    case["initial_cumulative_volume"] = json!(
                                        previous_volume
                                            .context("Missing pre-window volume baseline")?
                                            .1
                                    );
                                    candidate = Some(Candidate::new(&case)?);
                                }
                                ensure!(
                                    candidate.as_mut().unwrap().snapshot(raw)?.is_empty(),
                                    "Unexpected close while ingesting live snapshots"
                                );
                            }
                        }
                    }
                    // Drain the capture journal before closing to allow for callback delivery.
                    if wall_ns()? >= finish + 2_000_000_000 {
                        let mut candidate =
                            candidate.context("No live snapshots reached the window")?;
                        for e in candidate.advance(finish) {
                            sender
                                .send(DataEvent::Data(Data::Custom(CustomData::from_arc(
                                    Arc::new(BarContext(e.context)),
                                ))))
                                .map_err(|_| anyhow::anyhow!("Closed live context channel"))?;
                            sender
                                .send(DataEvent::Data(e.bar.into()))
                                .map_err(|_| anyhow::anyhow!("Closed live bar channel"))?;
                        }
                        ensure!(
                            !candidate.normalized.is_empty(),
                            "No live snapshots were applied"
                        );
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
            // The watchdog reports the worker error and stops the node promptly.
            let handle = self
                .state
                .handle
                .borrow()
                .clone()
                .context("Missing live node handle")?;
            tokio::spawn(async move {
                match task.await {
                    Ok(Ok(())) => {}
                    failure => {
                        eprintln!("Live journal failed: {failure:?}");
                        handle.stop();
                    }
                }
            });
            return Ok(());
        }
        if let Some(rows) = &self.state.replay {
            let sender = get_data_event_sender();
            for (bar, context) in rows {
                sender
                    .send(DataEvent::Data(Data::Custom(context.clone())))
                    .map_err(|_| anyhow::anyhow!("Closed replay channel"))?;
                sender
                    .send(DataEvent::Data((*bar).into()))
                    .map_err(|_| anyhow::anyhow!("Closed replay channel"))?;
            }
            return Ok(());
        }
        let mut agg = Candidate::new(&self.state.case)?;
        for snapshot in self.state.case["snapshots"].as_array().unwrap() {
            let previous = (snapshot["md_disconnected"] == true
                || snapshot["reconnect_baseline"] == true)
                .then(|| agg.reconnect_stats());
            self.publish(agg.input(snapshot)?)?;
            let Some(previous) = previous else { continue };
            let current = agg.reconnect_stats();
            let health = if current["disconnects"] != previous["disconnects"] {
                Some(false)
            } else if current["baselines"] != previous["baselines"] {
                Some(true)
            } else {
                None
            };
            if let Some(quote_fresh) = health {
                let status = BarContext(json!({"kind":"md_health", "quote_fresh":quote_fresh,
                    "ts_event":model::input_time(snapshot)?}));
                get_data_event_sender()
                    .send(DataEvent::Data(Data::Custom(CustomData::from_arc(
                        Arc::new(status),
                    ))))
                    .map_err(|_| anyhow::anyhow!("Closed market data health channel"))?;
            }
        }
        *self.state.reconnect_stats.borrow_mut() = agg.reconnect_stats();
        self.publish(agg.advance(self.state.case["finish_ns"].as_u64().unwrap()))
    }
}
#[async_trait(?Send)]
impl DataClient for Md {
    fn client_id(&self) -> ClientId {
        client()
    }
    fn venue(&self) -> Option<Venue> {
        Some(Venue::from("CTPBAR"))
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        anyhow::bail!("Fresh process per case")
    }
    fn dispose(&mut self) -> Result<()> {
        Ok(())
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn is_disconnected(&self) -> bool {
        !self.connected
    }
    async fn connect(&mut self) -> Result<()> {
        let instrument = probe_instrument()?;
        get_data_event_sender()
            .send(DataEvent::Data(instrument.into()))
            .map_err(|_| anyhow::anyhow!("Closed data channel"))?;
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }
    fn subscribe(&mut self, _: SubscribeCustomData) -> Result<()> {
        self.context = true;
        self.state
            .subscription_trace
            .borrow_mut()
            .push("custom_data".into());
        self.maybe_stream()
    }
    fn subscribe_bars(&mut self, _: SubscribeBars) -> Result<()> {
        self.bars = true;
        self.state
            .subscription_trace
            .borrow_mut()
            .push("external_bars".into());
        self.maybe_stream()
    }
}
fn probe_instrument() -> Result<nautilus_model::instruments::InstrumentAny> {
    Ok(FuturesContract::builder()
        .instrument_id(model::instrument())
        .raw_symbol(Symbol::from("I"))
        .asset_class(AssetClass::Commodity)
        .underlying("I".into())
        .activation_ns(UnixNanos::from(1))
        .expiration_ns(UnixNanos::from(u64::MAX / 2))
        .currency(Currency::CNY())
        .price_precision(0)
        .price_increment(Price::from("1"))
        .multiplier(Quantity::from("1"))
        .lot_size(Quantity::from("1"))
        .margin_init(Decimal::ONE)
        .margin_maint(Decimal::ONE)
        .ts_event(UnixNanos::from(1))
        .ts_init(UnixNanos::from(1))
        .build()?
        .into())
}

#[derive(Debug)]
struct Consumer {
    core: StrategyCore,
    state: Rc<State>,
    contexts: BTreeMap<(String, u64), Value>,
}
impl DataActor for Consumer {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_data(DataType::new(CONTEXT, None, None), Some(client()), None);
        self.subscribe_bars(
            model::bar_type(
                &self.state.case,
                nautilus_model::enums::AggregationSource::External,
            )?,
            Some(client()),
            None,
        );
        Ok(())
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        ensure!(data.data.type_name() == CONTEXT, "Wrong custom data type");
        let context: Value = serde_json::from_str(&data.data.to_json()?)?;
        if context["kind"] == "md_health" {
            self.state.md_health_events.borrow_mut().push(context);
            return Ok(());
        }
        let key = (
            context["bar_type"].as_str().unwrap().to_owned(),
            context["ts_event"].as_u64().unwrap(),
        );
        self.contexts.insert(key, context.clone());
        self.state.context_events.borrow_mut().push(context);
        Ok(())
    }
    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        let key = (bar.bar_type.to_string(), bar.ts_event.as_u64());
        let Some(context) = self.contexts.remove(&key) else {
            self.state
                .errors
                .borrow_mut()
                .push("BAR_CONTEXT_MISSING".into());
            self.state.stop();
            return Ok(());
        };
        let mut row = model::canonical(bar);
        row["trading_day"] = context["trading_day"].clone();
        row["partial"] = context["partial"].clone();
        self.state.observed.borrow_mut().push(row);
        if self.state.journal.is_some() {
            self.state.wall_receipts.borrow_mut().push(wall_ns()?);
        }
        if self.state.observed.borrow().len()
            == self.state.case["expected"].as_array().unwrap().len()
        {
            self.state.stop();
        }
        Ok(())
    }
}
nautilus_strategy!(Consumer, {});
pub async fn run(case: Value) -> Result<Value> {
    run_input(case, None, None).await
}
pub async fn replay(case: Value, rows: Vec<(Bar, CustomData)>) -> Result<Value> {
    run_input(case, Some(rows), None).await
}
pub async fn watch(case: Value, journal: PathBuf) -> Result<Value> {
    let one_minute = case["aggregation"] == "MINUTE"
        && case["sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.len() == 1)
        && case["sessions"][0]["start_ns"]
            .as_u64()
            .and_then(|start| start.checked_add(60_000_000_000))
            == case["sessions"][0]["end_ns"].as_u64()
        && case["sessions"][0]["end_ns"].as_u64() == case["finish_ns"].as_u64();
    ensure!(
        (case["aggregation"] == "DAY" || one_minute)
            && case["expected"]
                .as_array()
                .is_some_and(|rows| rows.len() == 1),
        "Live journal requires one complete daily or one-minute window"
    );
    ensure!(
        case["sessions"][0]["start_ns"]
            .as_u64()
            .context("Missing first session")?
            > wall_ns()?,
        "Start before the first window"
    );
    run_input(case, None, Some(journal)).await
}

fn wall_ns() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_nanos()
        .try_into()?)
}

async fn run_input(
    case: Value,
    replay: Option<Vec<(Bar, CustomData)>>,
    journal: Option<PathBuf>,
) -> Result<Value> {
    let timeout = if journal.is_some() {
        Duration::from_nanos(
            case["finish_ns"]
                .as_u64()
                .context("Missing finish")?
                .saturating_sub(wall_ns()?),
        ) + Duration::from_secs(15)
    } else {
        Duration::from_secs(15)
    };
    let state = Rc::new(State {
        case,
        replay,
        journal,
        handle: RefCell::new(None),
        observed: RefCell::new(vec![]),
        context_events: RefCell::new(vec![]),
        errors: RefCell::new(vec![]),
        subscription_trace: RefCell::new(vec![]),
        wall_receipts: RefCell::new(vec![]),
        reconnect_stats: RefCell::new(Value::Null),
        md_health_events: RefCell::new(vec![]),
    });
    let mut cfg = LiveNodeConfig {
        trader_id: "SESSION-001".into(),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    cfg.exec_engine.reconciliation = false;
    let mut node = LiveNodeBuilder::from_config(cfg)?
        .with_name("ctp-session-bars")
        .add_data_client(None, Box::new(Factory(state.clone())), Box::new(Config))?
        .build()?;
    *state.handle.borrow_mut() = Some(node.handle());
    node.add_strategy(Consumer {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Session-001".into()),
            ..Default::default()
        }),
        state: state.clone(),
        contexts: BTreeMap::new(),
    })?;
    let result = tokio::time::timeout(timeout, node.run_with_mode(NodeRunMode::Hosted)).await?;
    let bt = model::bar_type(
        &state.case,
        nautilus_model::enums::AggregationSource::External,
    )?;
    let cached = {
        let cache = node.kernel().cache();
        let c = cache.borrow();
        json!({"count":c.bar_count(&bt),"last":c.bar(&bt).map(model::canonical)})
    };
    let actual = state.observed.borrow().clone();
    let mut assertions = json!({"node_completed":result.is_ok(),
        "consumer_policy_matches_golden":json!(state.context_events.borrow().iter().map(model::context_policy).collect::<Vec<_>>())==state.case["expected_contexts"],
        "deterministic_timers_close_at_deadline":state.context_events.borrow().iter().all(|v|v["emitted_at_ns"]==v["ts_event"]),
        "all_contexts_received":state.context_events.borrow().len()==actual.len(),"no_consumer_errors":state.errors.borrow().is_empty(),
        "cache_count":cached["count"]==json!(actual.len()),"cache_last_bar":actual.last().is_some_and(|row|cached["last"]["ts_event"]==row["ts_event"]),
        "public_subscriptions_reached_client":state.subscription_trace.borrow().len()==2});
    if state.journal.is_some() {
        let finish = state.case["finish_ns"]
            .as_u64()
            .context("Missing live deadline")?;
        let receipts = state.wall_receipts.borrow();
        assertions["wall_received_once_after_close"] =
            json!(receipts.len() == 1 && (finish..=finish + 5_000_000_000).contains(&receipts[0]));
    } else {
        assertions["strategy_matches_golden"] = json!(json!(actual) == state.case["expected"]);
    }
    if let Some(expected) = state.case.get("expected_reconnect_stats") {
        assertions["reconnect_stats_match_golden"] =
            json!(*state.reconnect_stats.borrow() == *expected);
    }
    if let Some(expected) = state.case.get("expected_md_health") {
        assertions["strategy_observes_md_health"] =
            json!(json!(*state.md_health_events.borrow()) == *expected);
    }
    node.dispose();
    ensure!(state.errors.borrow().is_empty(), "Consumer errors");
    Ok(
        json!({"process_id":std::process::id(),"case_id":state.case["id"],"run_error":result.err().map(|e|format!("{e:#}")),
        "observed":actual,"context_events":state.context_events.borrow().clone(),"subscriptions":state.subscription_trace.borrow().clone(),"cache":cached,
        "wall_receipts_ns":state.wall_receipts.borrow().clone(),
        "reconnect_stats":*state.reconnect_stats.borrow(),
        "md_health_events":*state.md_health_events.borrow(),
        "assertions":assertions,"matched":assertions.as_object().unwrap().values().all(|v|v==true)}),
    )
}
