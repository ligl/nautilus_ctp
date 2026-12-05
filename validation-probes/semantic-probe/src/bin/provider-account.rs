//! Independent Core feasibility probe. Synthetic inputs only; no SDK/network/orders.
//! Run one case per process to isolate the hosted LiveNode/message bus.
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    actor::DataActor, cache::CacheView, clients::{DataClient, ExecutionClient},
    clock::Clock, enums::Environment, factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
    live::runner::{get_data_event_sender, get_exec_event_sender},
    messages::{DataEvent, ExecutionEvent, execution::SubmitOrder},
    msgbus::{self, MessagingSwitchboard},
};
use nautilus_core::{Params, UUID4, UnixNanos};
use nautilus_live::{builder::LiveNodeBuilder, config::{LiveNodeConfig, RoutingConfig}, node::{LiveNode, LiveNodeHandle, NodeRunMode}};
use nautilus_model::{
    accounts::{Account, AccountAny},
    data::QuoteTick,
    enums::{AccountType, AssetClass, OmsType, OrderSide, TimeInForce},
    events::{AccountState, OrderAccepted, OrderDenied, OrderEventAny, OrderRejected, OrderSubmitted},
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, Symbol, TraderId, Venue, VenueOrderId},
    instruments::{FuturesContract, InstrumentAny},
    orders::Order,
    reports::ExecutionMassStatus,
    types::{AccountBalance, Currency, MarginBalance, Money, Price, Quantity},
};
use nautilus_trading::{nautilus_strategy, strategy::{Strategy, StrategyConfig, StrategyCore}};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{any::Any, cell::{Cell, RefCell}, rc::Rc, time::Duration};

fn account() -> AccountId { AccountId::from("CTP-PROBE") }
fn client() -> ClientId { ClientId::from("CTP-PROBE-EXEC") }
fn provider() -> Venue { Venue::from("CTP") }
fn instrument(second: bool) -> InstrumentId {
    InstrumentId::from(if second { "I2.DCE" } else { "I1.SHFE" })
}
fn order_id(second: bool) -> ClientOrderId {
    ClientOrderId::from(if second { "P-B" } else { "P-A" })
}
fn money(value: i64) -> Money {
    Money::from_decimal(Decimal::from(value), Currency::CNY()).unwrap()
}
fn account_event(free: i64, ts: UnixNanos) -> Result<AccountState> {
    Ok(AccountState::new(
        account(), AccountType::Margin,
        vec![AccountBalance::new_checked(money(100000), money(100000-free), money(free))?],
        vec![], true, UUID4::new(), ts, ts, Some(Currency::CNY()),
    ))
}
fn contract(second: bool, ts: UnixNanos) -> Result<InstrumentAny> {
    let symbol = if second { "I2" } else { "I1" };
    Ok(FuturesContract::builder()
        .instrument_id(instrument(second)).raw_symbol(Symbol::from(symbol))
        .asset_class(AssetClass::Commodity).underlying(symbol.into())
        .activation_ns(UnixNanos::from(1)).expiration_ns(UnixNanos::from(u64::MAX / 2))
        .currency(Currency::CNY()).price_precision(0).price_increment(Price::from("1"))
        .multiplier(Quantity::from("1")).lot_size(Quantity::from("1"))
        .margin_init(Decimal::ONE).margin_maint(Decimal::ONE)
        .ts_event(ts).ts_init(ts).build()?.into())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case { Route, Inflight, AcceptedStale, AcceptedReflected }
impl Case {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "route" => Ok(Self::Route), "inflight" => Ok(Self::Inflight),
            "accepted-stale" => Ok(Self::AcceptedStale),
            "accepted-reflected" => Ok(Self::AcceptedReflected),
            _ => bail!("unknown case {s}"),
        }
    }
}
struct Shared {
    case: Case,
    handle: RefCell<Option<LiveNodeHandle>>,
    trace: RefCell<Vec<Value>>,
    second_started: Cell<bool>,
    second_outcome: RefCell<Option<&'static str>>,
    mass_calls: Cell<usize>,
    trigger_free: RefCell<Option<String>>,
    failure: RefCell<Option<String>>,
}
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderAccountProbe").field("case", &self.case).finish_non_exhaustive()
    }
}
impl Shared {
    fn log(&self, kind: &str, value: Value) {
        self.trace.borrow_mut().push(json!({"kind":kind,"value":value}));
    }
    fn stop(&self) {
        if let Some(h) = self.handle.borrow().as_ref() { h.stop(); }
    }
    fn fail(&self, error: impl ToString) {
        *self.failure.borrow_mut() = Some(error.to_string());
        self.stop();
    }
    fn finish(&self, outcome: &'static str) {
        *self.second_outcome.borrow_mut() = Some(outcome);
        self.stop();
    }
}
#[derive(Debug)]
struct Config;
impl ClientConfig for Config {
    fn as_any(&self) -> &dyn Any { self }
}
#[derive(Debug)]
struct Factory(Rc<Shared>);
struct Md { connected: bool, clock: Rc<RefCell<dyn Clock>> }
struct Exec { connected: bool, shared: Rc<Shared>, cache: CacheView, clock: Rc<RefCell<dyn Clock>> }
impl DataClientFactory for Factory {
    fn create(&self, _: &str, _: &dyn ClientConfig, _: CacheView, clock: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn DataClient>> {
        Ok(Box::new(Md { connected:false, clock }))
    }
    fn name(&self) -> &str { "CTP-PROBE-MD" }
    fn config_type(&self) -> &str { "Config" }
}
impl ExecutionClientFactory for Factory {
    fn create(&self, _: TraderId, _: &str, _: &dyn ClientConfig, cache: CacheView, clock: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn ExecutionClient>> {
        Ok(Box::new(Exec { connected:false, shared:self.0.clone(), cache, clock }))
    }
    fn name(&self) -> &str { "CTP-PROBE-EXEC" }
    fn config_type(&self) -> &str { "Config" }
}
#[async_trait(?Send)]
impl DataClient for Md {
    fn client_id(&self) -> ClientId { ClientId::from("CTP-PROBE-MD") }
    fn venue(&self) -> Option<Venue> { None }
    fn start(&mut self) -> Result<()> { Ok(()) }
    fn stop(&mut self) -> Result<()> { Ok(()) }
    fn reset(&mut self) -> Result<()> { bail!("fresh node per case") }
    fn dispose(&mut self) -> Result<()> { Ok(()) }
    fn is_connected(&self) -> bool { self.connected }
    fn is_disconnected(&self) -> bool { !self.connected }
    async fn connect(&mut self) -> Result<()> {
        let ts = self.clock.borrow().timestamp_ns();
        let sender = get_data_event_sender();
        for second in [false,true] {
            sender.send(DataEvent::Data(contract(second,ts)?.into())).map_err(|_| anyhow::anyhow!("instrument receiver closed"))?;
            sender.send(DataEvent::Data(QuoteTick::new(
                instrument(second),Price::from("1000"),Price::from("1000"),
                Quantity::from("100"),Quantity::from("100"),ts,ts,
            ).into())).map_err(|_| anyhow::anyhow!("quote receiver closed"))?;
        }
        self.connected=true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> { self.connected=false; Ok(()) }
}
#[async_trait(?Send)]
impl ExecutionClient for Exec {
    fn client_id(&self) -> ClientId { client() }
    fn account_id(&self) -> AccountId { account() }
    fn venue(&self) -> Venue { provider() }
    fn oms_type(&self) -> OmsType { OmsType::Hedging }
    fn handles_order_venue(&self, venue: Venue) -> bool {
        venue == Venue::from("SHFE") || venue == Venue::from("DCE")
    }
    fn get_account(&self) -> Option<AccountAny> { self.cache.borrow().account_owned(&account()) }
    fn is_connected(&self) -> bool { self.connected }
    fn requires_authoritative_fills(&self) -> bool { true }
    fn retain_unresolved_submissions(&self) -> bool { true }
    fn generate_account_state(&self, _: Vec<AccountBalance>, _: Vec<MarginBalance>, _: bool, _: UnixNanos, _: Option<Params>) -> Result<()> {
        bail!("use explicit synthetic account event")
    }
    fn start(&mut self) -> Result<()> { Ok(()) }
    fn stop(&mut self) -> Result<()> { Ok(()) }
    async fn connect(&mut self) -> Result<()> {
        let e=account_event(100000,self.clock.borrow().timestamp_ns())?;
        msgbus::send_account_state(MessagingSwitchboard::portfolio_update_account(), &e);
        self.connected=true; Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> { self.connected=false; Ok(()) }
    async fn generate_mass_status(&self, _: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
        self.shared.mass_calls.set(self.shared.mass_calls.get()+1);
        Ok(Some(ExecutionMassStatus::new(client(),account(),provider(),self.clock.borrow().timestamp_ns(),None)))
    }
    fn submit_order(&self, cmd: SubmitOrder) -> Result<()> {
        let second=cmd.client_order_id==order_id(true);
        ensure!(cmd.client_order_id==order_id(second) && cmd.instrument_id==instrument(second),"unexpected command identity");
        self.shared.log("transport",json!({"id":cmd.client_order_id,"instrument":cmd.instrument_id,"client":client(),"account":account()}));
        let ts=self.clock.borrow().timestamp_ns();
        let send=|event| get_exec_event_sender().send(ExecutionEvent::Order(event)).map_err(|_| anyhow::anyhow!("execution receiver closed"));
        send(OrderEventAny::Submitted(OrderSubmitted::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,cmd.client_order_id,account(),UUID4::new(),ts,ts)))?;
        if !second && self.shared.case==Case::Inflight { return Ok(()); }
        if !second && self.shared.case==Case::AcceptedReflected {
            get_exec_event_sender().send(ExecutionEvent::Account(account_event(40000,ts)?)).map_err(|_| anyhow::anyhow!("account receiver closed"))?;
        }
        send(OrderEventAny::Accepted(OrderAccepted::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,cmd.client_order_id,VenueOrderId::from(cmd.client_order_id.as_str()),account(),UUID4::new(),ts,ts,false)))
    }
}
#[derive(Debug)]
struct Probe { core: StrategyCore, shared: Rc<Shared> }
impl Probe {
    fn submit(&mut self, second: bool) -> Result<()> {
        let qty=if second && self.shared.case==Case::Route { "30" } else { "60" };
        let order=self.order().limit(
            instrument(second),OrderSide::Buy,Quantity::from(qty),Price::from("1000"),
            Some(TimeInForce::Day),None,None,Some(false),None,None,None,None,None,None,None,Some(order_id(second)),
        );
        // Deliberately omit client_id: venue routing must resolve the provider.
        self.submit_order(order,None,None,None)
    }
    fn next(&mut self) {
        if self.shared.second_started.replace(true) { return; }
        // Snapshot actually visible to Core at the trigger; do not infer it from elapsed time.
        let free=self.cache().account(&account())
            .and_then(|a| a.balance_free(Some(Currency::CNY())))
            .map(|m|m.as_decimal().to_string());
        *self.shared.trigger_free.borrow_mut()=free;
        if let Err(e)=self.submit(true) { self.shared.fail(e); }
    }
}
impl DataActor for Probe {
    fn on_start(&mut self) -> Result<()> { self.submit(false) }
}
nautilus_strategy!(Probe, {
    fn on_order_submitted(&mut self, event: OrderSubmitted) {
        self.shared.log("submitted",json!(event));
        if event.client_order_id==order_id(false) && self.shared.case==Case::Inflight { self.next(); }
    }
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        self.shared.log("accepted",json!(event));
        if event.client_order_id==order_id(false) && self.shared.case!=Case::Inflight { self.next(); }
        else if event.client_order_id==order_id(true) { self.shared.finish("accepted"); }
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        self.shared.log("denied",json!(event));
        if event.client_order_id==order_id(true) { self.shared.finish("denied"); }
        else { self.shared.fail("first order unexpectedly denied"); }
    }
    fn on_order_rejected(&mut self, event: OrderRejected) {
        self.shared.log("rejected",json!(event));
        self.shared.fail("unexpected rejection from synthetic transport");
    }
});
#[tokio::main(flavor="current_thread")]
async fn main() -> Result<()> {
    let mut args=std::env::args().skip(1);
    let label=args.next().context("usage: provider-account <route|inflight|accepted-stale|accepted-reflected> <result.json>")?;
    let case=Case::parse(&label)?;
    let output=args.next().context("missing result path")?;
    ensure!(args.next().is_none(),"unexpected argument");
    let shared=Rc::new(Shared {case,handle:RefCell::new(None),trace:RefCell::new(vec![]),second_started:Cell::new(false),second_outcome:RefCell::new(None),mass_calls:Cell::new(0),trigger_free:RefCell::new(None),failure:RefCell::new(None)});
    let mut config=LiveNodeConfig {
        trader_id:TraderId::from("PROVIDER-001"),environment:Environment::Sandbox,
        delay_post_stop:Duration::ZERO,timeout_connection:Duration::from_secs(2),
        timeout_reconciliation:Duration::from_secs(2),timeout_portfolio:Duration::from_secs(2),
        timeout_disconnection:Duration::from_secs(2),..Default::default()
    };
    config.exec_engine.reconciliation=true;
    config.exec_engine.reconciliation_lookback_mins=None;
    config.exec_engine.generate_missing_orders=false;
    config.exec_engine.load_cache=false;
    config.exec_engine.reconciliation_startup_delay_secs=0.0;
    let routing=RoutingConfig{venues:Some(vec!["SHFE".into(),"DCE".into()]),..Default::default()};
    let mut node=LiveNodeBuilder::from_config(config)?.with_name(&label)
        .add_data_client_with_routing(None,Box::new(Factory(shared.clone())),Box::new(Config),routing.clone())?
        .add_exec_client_with_routing(None,Box::new(Factory(shared.clone())),Box::new(Config),routing)?
        .build()?;
    *shared.handle.borrow_mut()=Some(node.handle());
    node.add_strategy(Probe {core:StrategyCore::new(StrategyConfig {strategy_id:Some("Probe-001".into()),oms_type:Some(OmsType::Hedging),..Default::default()}),shared:shared.clone()})?;
    let run=tokio::time::timeout(Duration::from_secs(20),node.run_with_mode(NodeRunMode::Hosted)).await;
    let cache=node.kernel().cache();
    let cached=cache.borrow();
    let a=cached.account_owned(&account());
    let binding=cached.account_id_for_client(&client()).copied();
    let routes=[Venue::from("SHFE"),Venue::from("DCE")].map(|v|cached.client_id_for_venue(&v).copied());
    let orders:Vec<_>=cached.orders(None,None,None,Some(&account()),None).iter().map(|o|json!({"id":o.client_order_id(),"status":o.status(),"account":o.account_id(),"instrument":o.instrument_id()})).collect();
    drop(cached);
    let snapshot=node.kernel().portfolio.borrow_mut().build_snapshot(&account());
    let trace=shared.trace.borrow().clone();
    let reached:Vec<_>=trace.iter().filter(|x|x["kind"]=="transport").map(|x|x["value"]["id"].clone()).collect();
    let first=serde_json::to_value(order_id(false))?;
    let second=serde_json::to_value(order_id(true))?;
    let second_outcome=*shared.second_outcome.borrow();
    let observed_free=shared.trigger_free.borrow().clone();
    let expected_free=if case==Case::AcceptedReflected {Decimal::from(40000)} else {Decimal::from(100000)};
    let preconditions=matches!(&run,Ok(Ok(()))) && shared.failure.borrow().is_none() && shared.mass_calls.get()==1
        && a.as_ref().is_some_and(|a|!a.calculated_account_state()) && binding==Some(account())
        && routes==[Some(client()),Some(client())]
        && observed_free.as_ref().and_then(|s|s.parse::<Decimal>().ok())==Some(expected_free)
        && snapshot.is_some() && reached.first()==Some(&first);
    let admitted=reached==vec![first.clone(),second] && second_outcome==Some("accepted");
    let denied=reached==vec![first] && second_outcome==Some("denied");
    // Confirm the actual denial category; a route or unrelated failure cannot pass risk.
    let margin_denied=denied && trace.iter().any(|entry| entry["kind"]=="denied"
        && entry["value"]["reason"].as_str().is_some_and(|reason| reason.starts_with("INITIAL_MARGIN_EXCEEDS_FREE_BALANCE:") || reason.starts_with("CUMULATIVE_INITIAL_MARGIN_EXCEEDS_FREE_BALANCE:")));
    let verdict=if !preconditions { "HARNESS_FAILURE" } else { match case {
        Case::Route if admitted => "PASS_ROUTE",
        Case::Inflight | Case::AcceptedReflected if margin_denied => "PASS_RISK_CONTROL",
        Case::AcceptedStale if admitted => "STALE_BALANCE_GAP_OBSERVED",
        Case::AcceptedStale if margin_denied => "STALE_BALANCE_MARGIN_DENIED_INSPECT_REASON",
        _ => "UNEXPECTED_OUTCOME",
    }};
    let result=json!({"synthetic":true,"case":label,"verdict":verdict,"run":format!("{run:?}"),"failure":shared.failure.borrow().clone(),"routes":routes,"account_binding":binding,"trigger_free":observed_free,"second_outcome":second_outcome,"margin_denied":margin_denied,"account":a.as_ref().map(|a|a.balances()),"portfolio_snapshot":snapshot,"orders":orders,"trace":trace});
    node.dispose();
    std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
    println!("{verdict}");
    ensure!(!matches!(verdict,"HARNESS_FAILURE"|"UNEXPECTED_OUTCOME"),"{verdict}");
    Ok(())
}
