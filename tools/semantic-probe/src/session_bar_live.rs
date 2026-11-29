//! Actual LiveNode data-client -> DataEngine -> Strategy proof, with public sidecar data.
use crate::model::{self, Candidate, Emission};
use anyhow::{Result, ensure};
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
use std::{any::Any, cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};
const CONTEXT: &str = "CtpSessionBarContext";
fn client() -> ClientId {
    ClientId::from("CTP-BAR-MD")
}
#[derive(Debug)]
struct State {
    case: Value,
    replay: Option<Vec<(Bar, CustomData)>>,
    handle: RefCell<Option<LiveNodeHandle>>,
    observed: RefCell<Vec<Value>>,
    context_events: RefCell<Vec<Value>>,
    errors: RefCell<Vec<String>>,
    subscription_trace: RefCell<Vec<String>>,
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
            self.publish(agg.snapshot(snapshot)?)?;
        }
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
        let instrument = FuturesContract::builder()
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
            .build()?;
        get_data_event_sender()
            .send(DataEvent::Data(
                nautilus_model::instruments::InstrumentAny::from(instrument).into(),
            ))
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
    run_input(case, None).await
}
pub async fn replay(case: Value, rows: Vec<(Bar, CustomData)>) -> Result<Value> {
    run_input(case, Some(rows)).await
}
async fn run_input(case: Value, replay: Option<Vec<(Bar, CustomData)>>) -> Result<Value> {
    let state = Rc::new(State {
        case,
        replay,
        handle: RefCell::new(None),
        observed: RefCell::new(vec![]),
        context_events: RefCell::new(vec![]),
        errors: RefCell::new(vec![]),
        subscription_trace: RefCell::new(vec![]),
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
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await?;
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
    let assertions = json!({"node_completed":result.is_ok(),"strategy_matches_golden":json!(actual)==state.case["expected"],
        "consumer_policy_matches_golden":json!(state.context_events.borrow().iter().map(model::context_policy).collect::<Vec<_>>())==state.case["expected_contexts"],
        "deterministic_timers_close_at_deadline":state.context_events.borrow().iter().all(|v|v["emitted_at_ns"]==v["ts_event"]),
        "all_contexts_received":state.context_events.borrow().len()==actual.len(),"no_consumer_errors":state.errors.borrow().is_empty(),
        "cache_count":cached["count"]==json!(actual.len()),"cache_last_bar":cached["last"]["ts_event"]==actual.last().unwrap()["ts_event"],
        "public_subscriptions_reached_client":state.subscription_trace.borrow().len()==2});
    node.dispose();
    ensure!(state.errors.borrow().is_empty(), "Consumer errors");
    Ok(
        json!({"process_id":std::process::id(),"case_id":state.case["id"],"run_error":result.err().map(|e|format!("{e:#}")),
        "observed":actual,"context_events":state.context_events.borrow().clone(),"subscriptions":state.subscription_trace.borrow().clone(),"cache":cached,
        "assertions":assertions,"matched":assertions.as_object().unwrap().values().all(|v|v==true)}),
    )
}
