//! Independent Core feasibility probe. Synthetic inputs only; no SDK/network/orders.
//! Run one case per process to isolate the hosted LiveNode/message bus.
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    actor::DataActor, cache::CacheView, clients::{DataClient, ExecutionClient},
    clock::Clock, enums::Environment, factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
    live::runner::{get_data_event_sender, get_exec_event_sender},
    messages::{DataEvent, ExecutionEvent, execution::{ExecutionReport, QueryAccount, QueryOrder, SubmitOrder}},
    msgbus::{self, MessagingSwitchboard, TypedHandler, switchboard::get_order_fill_declined_topic},
};
use nautilus_core::{Params, UUID4, UnixNanos};
use nautilus_live::{execution::submission::SubmissionRecoveryExhausted, builder::LiveNodeBuilder, config::{LiveNodeConfig, RoutingConfig}, node::{LiveNodeHandle, NodeRunMode}};
use nautilus_model::{
    accounts::{Account, AccountAny},
    data::QuoteTick,
    enums::{AccountType, AssetClass, LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::{AccountState, OrderAccepted, OrderDenied, OrderEventAny, OrderRejected, OrderSubmitted, OrderFilled},
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, StrategyId, Symbol, TradeId, TraderId, Venue, VenueOrderId},
    instruments::{FuturesContract, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance, Money, Price, Quantity},
};
use nautilus_trading::{nautilus_strategy, strategy::{Strategy, StrategyConfig, StrategyCore}};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{any::Any, cell::{Cell, RefCell}, rc::Rc, time::Duration};

fn account() -> AccountId { AccountId::from("CTP-PROBE") }
fn client() -> ClientId { ClientId::from("CTP-PROBE-EXEC") }
fn other_account() -> AccountId { AccountId::from("CTP-OTHER") }
fn other_client() -> ClientId { ClientId::from("CTP-OTHER-EXEC") }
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
    balance_event(account(), 100000, free, ts)
}
fn balance_event(id: AccountId, total: i64, free: i64, ts: UnixNanos) -> Result<AccountState> {
    Ok(AccountState::new(
        id, AccountType::Margin,
        vec![AccountBalance::new_checked(money(total), money(total-free), money(free))?],
        vec![], true, UUID4::new(), ts, ts, Some(Currency::CNY()),
    ))
}
fn mass(case: Case, ts: UnixNanos) -> ExecutionMassStatus {
    let mut mass = ExecutionMassStatus::new(client(), account(), provider(), ts, None);
    if !matches!(case, Case::Equity | Case::MetadataReady | Case::ApplicationComplete | Case::ApplicationFiltered | Case::ApplicationDisabled | Case::ApplicationClaim) && !case.gate() { return mass; }
    // Independent arithmetic oracle: 100 * (1000 - 950) = 5000,
    // 100 * (1000 - 1020) = -2000; both quotes are exactly 1000.
    for second in [false, true] {
        let id = instrument(second);
        let venue_order_id = VenueOrderId::from(if second { "NATIVE-B" } else { "NATIVE-A" });
        let trade_id = TradeId::from(if second { "TRADE-B" } else { "TRADE-A" });
        let position_id = PositionId::from(if second { "POS-B" } else { "POS-A" });
        let entry = if second { "1020" } else { "950" };
        let price = Price::from(entry);
        let average = entry.parse::<Decimal>().unwrap();
        let quantity = Quantity::from("100");
        let mut order = OrderStatusReport::new(
            account(), id, None, venue_order_id, Some(OrderSide::Buy), OrderType::Limit,
            TimeInForce::Day, OrderStatus::Filled, quantity, quantity, ts, ts, ts, None,
        );
        order.price = Some(price);
        order.avg_px = Some(average);
        order.venue_position_id = Some(position_id);
        mass.add_order_reports(vec![order]);
        mass.add_fill_reports(vec![FillReport::new(
            account(), id, venue_order_id, trade_id, OrderSide::Buy, quantity, price,
            money(0), LiquiditySide::NoLiquiditySide, None, Some(position_id), ts, ts, None,
        )]);
        mass.add_position_reports(vec![PositionStatusReport::new(
            account(), id, PositionSide::Long, quantity, ts, ts, None,
            Some(position_id), Some(average),
        )]);
    }
    mass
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
enum Case { Route, Inflight, AcceptedStale, AcceptedReflected, Equity, TwoAccounts, TwoAccountsLow, AmbiguousAccounts, MetadataReady, LateDefinition, MassNone, ApplicationComplete, ApplicationFiltered, ApplicationDisabled, RuntimeDeclined, RetainedSubmission, GateCurrent, GateOldGeneration, GateOldRevision, ApplicationClaim, RuntimeFillRetry }
impl Case {
    fn read_only(self) -> bool { matches!(self, Self::Equity | Self::MetadataReady | Self::LateDefinition | Self::MassNone | Self::ApplicationComplete | Self::ApplicationFiltered | Self::ApplicationDisabled | Self::ApplicationClaim) }
    fn application(self) -> bool { matches!(self, Self::ApplicationComplete | Self::ApplicationFiltered | Self::ApplicationDisabled | Self::ApplicationClaim) }
    fn gate(self) -> bool { matches!(self,Self::GateCurrent|Self::GateOldGeneration|Self::GateOldRevision) }
    fn runtime_fill(self) -> bool { matches!(self, Self::RuntimeDeclined | Self::RuntimeFillRetry) }
    fn runtime(self) -> bool { self.runtime_fill() || self==Self::RetainedSubmission }
    fn two_accounts(self) -> bool { matches!(self, Self::TwoAccounts | Self::TwoAccountsLow | Self::AmbiguousAccounts) }
    fn parse(s: &str) -> Result<Self> {
        match s {
            "route" => Ok(Self::Route), "inflight" => Ok(Self::Inflight),
            "accepted-stale" => Ok(Self::AcceptedStale),
            "accepted-reflected" => Ok(Self::AcceptedReflected), "equity" => Ok(Self::Equity),
            "two-accounts" => Ok(Self::TwoAccounts), "two-accounts-low" => Ok(Self::TwoAccountsLow),
            "ambiguous-accounts" => Ok(Self::AmbiguousAccounts),
            "metadata-ready" => Ok(Self::MetadataReady), "late-definition" => Ok(Self::LateDefinition),
            "mass-none" => Ok(Self::MassNone),
            "application-complete" => Ok(Self::ApplicationComplete),
            "application-filtered" => Ok(Self::ApplicationFiltered),
            "application-disabled" => Ok(Self::ApplicationDisabled),
            "runtime-declined" => Ok(Self::RuntimeDeclined),
            "runtime-fill-retry" => Ok(Self::RuntimeFillRetry),
            "retained-submission" => Ok(Self::RetainedSubmission),
            "gate-current" => Ok(Self::GateCurrent),
            "gate-old-generation" => Ok(Self::GateOldGeneration),
            "gate-old-revision" => Ok(Self::GateOldRevision),
            "application-claim" => Ok(Self::ApplicationClaim),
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
    submitted_identity: Cell<Option<(TraderId,StrategyId,UnixNanos)>>,
    version: Cell<(u64,u64)>,
    receipt: Cell<Option<(u64,u64)>>,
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
struct Factory(Rc<Shared>, bool);
struct Md { connected: bool, clock: Rc<RefCell<dyn Clock>>, case: Case }
struct Exec { connected: bool, shared: Rc<Shared>, cache: CacheView, clock: Rc<RefCell<dyn Clock>>, other: bool }
impl DataClientFactory for Factory {
    fn create(&self, _: &str, _: &dyn ClientConfig, _: CacheView, clock: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn DataClient>> {
        Ok(Box::new(Md { connected:false, clock, case:self.0.case }))
    }
    fn name(&self) -> &str { "CTP-PROBE-MD" }
    fn config_type(&self) -> &str { "Config" }
}
impl ExecutionClientFactory for Factory {
    fn create(&self, _: TraderId, _: &str, _: &dyn ClientConfig, cache: CacheView, clock: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn ExecutionClient>> {
        Ok(Box::new(Exec { connected:false, shared:self.0.clone(), cache, clock, other:self.1 }))
    }
    fn name(&self) -> &str { if self.1 { "CTP-OTHER-EXEC" } else { "CTP-PROBE-EXEC" } }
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
            if second && self.case==Case::LateDefinition { continue; }
            sender.send(DataEvent::Data(contract(second,ts)?.into())).map_err(|_| anyhow::anyhow!("instrument receiver closed"))?;
            if second && self.case==Case::MetadataReady { continue; }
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
    fn client_id(&self) -> ClientId { if self.other { other_client() } else { client() } }
    fn account_id(&self) -> AccountId { if self.other { other_account() } else { account() } }
    fn venue(&self) -> Venue { provider() }
    fn oms_type(&self) -> OmsType { OmsType::Hedging }
    fn handles_order_venue(&self, venue: Venue) -> bool {
        venue == Venue::from("SHFE") || venue == Venue::from("DCE")
    }
    fn get_account(&self) -> Option<AccountAny> { self.cache.borrow().account_owned(&self.account_id()) }
    fn is_connected(&self) -> bool { self.connected }
    fn requires_authoritative_fills(&self) -> bool { true }
    fn retain_unresolved_submissions(&self) -> bool { true }
    fn generate_account_state(&self, _: Vec<AccountBalance>, _: Vec<MarginBalance>, _: bool, _: UnixNanos, _: Option<Params>) -> Result<()> {
        bail!("use explicit synthetic account event")
    }
    fn start(&mut self) -> Result<()> { Ok(()) }
    fn stop(&mut self) -> Result<()> { Ok(()) }
    async fn connect(&mut self) -> Result<()> {
        let total=if self.other && self.shared.case==Case::TwoAccountsLow {40000} else {100000};
        let e=balance_event(self.account_id(),total,total,self.clock.borrow().timestamp_ns())?;
        msgbus::send_account_state(MessagingSwitchboard::portfolio_update_account(), &e);
        self.connected=true; Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> { self.connected=false; Ok(()) }
    async fn generate_mass_status(&self, _: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
        self.shared.mass_calls.set(self.shared.mass_calls.get()+1);
        let ts=self.clock.borrow().timestamp_ns();
        if self.shared.case==Case::MassNone {
            self.shared.log("mass_none",json!(true));
            return Ok(None);
        }
        if self.shared.case==Case::LateDefinition {
            let before=self.cache.borrow().instrument(&instrument(true)).is_some();
            get_data_event_sender().send(DataEvent::Data(contract(true,ts)?.into()))
                .map_err(|_| anyhow::anyhow!("late instrument receiver closed"))?;
            // Yield to the scheduler, not a fixed delay. The ordinary data queue
            // has no application receipt while startup awaits this report.
            tokio::task::yield_now().await;
            let after=self.cache.borrow().instrument(&instrument(true)).is_some();
            self.shared.log("late_definition",json!({"before":before,"after":after}));
            ensure!(after,"PROBE_REQUIRED_INSTRUMENT_NOT_APPLIED");
            bail!("PROBE_UNEXPECTED_LATE_DEFINITION_VISIBLE");
        }
        if self.shared.case==Case::MetadataReady {
            let cached=self.cache.borrow();
            ensure!(cached.instrument(&instrument(true)).is_some(),"required instrument not preloaded");
            self.shared.log("metadata_ready",json!({"definition":true,"quote":cached.quote(&instrument(true)).is_some()}));
        }
        Ok(Some(if self.other { ExecutionMassStatus::new(self.client_id(),self.account_id(),provider(),ts,None) } else { mass(self.shared.case,ts) }))
    }
    fn register_external_order(&self, client_order_id:ClientOrderId, venue_order_id:VenueOrderId,
        instrument_id:InstrumentId, strategy_id:StrategyId, _ts_init:UnixNanos) {
        // Read-only observation of what Core has already applied at the hook.
        let cached=self.cache.borrow();
        let status=cached.order(&client_order_id).map(|o|o.status());
        let actual_account=cached.order(&client_order_id).and_then(|o|o.account_id());
        self.shared.log("external_registered",json!({"id":client_order_id,"venue_order_id":venue_order_id,
            "instrument":instrument_id,"strategy":strategy_id,"client":self.client_id(),
            "status":status,"account":actual_account}));
    }
    fn query_account(&self, cmd: QueryAccount) -> Result<()> {
        let valid=cmd.account_id==self.account_id();
        self.shared.log("query_route",json!({"requested":cmd.account_id,"client":self.client_id(),"account":self.account_id(),"admitted":valid}));
        // The probe records the Core route, then refuses wrong-account transport.
        // It does not simulate a successful query for an unrelated account.
        ensure!(valid,"wrong-account query refused before native transport");
        Ok(())
    }
    fn query_order(&self, cmd: QueryOrder) -> Result<()> {
        if self.shared.case==Case::RetainedSubmission {
            self.shared.log("unknown_query",json!({"client_order_id":cmd.client_order_id}));
            // No definitive venue evidence. A query attempt is not a rejection.
        }
        Ok(())
    }
    fn submit_order(&self, cmd: SubmitOrder) -> Result<()> {
        ensure!(!self.shared.case.read_only(), "read-only case must not submit any order");
        let second=cmd.client_order_id==order_id(true);
        ensure!(cmd.client_order_id==order_id(second) && cmd.instrument_id==instrument(second && !self.shared.case.two_accounts()),"unexpected command identity");
        if self.shared.case.two_accounts() && self.other!=second {
            self.shared.fail("submit routed to wrong account");
            bail!("submit routed to wrong account");
        }
        if self.shared.case.gate() {
            let current=self.shared.version.get();
            let receipt=self.shared.receipt.get();
            let admitted=receipt==Some(current) && cmd.client_order_id==order_id(false);
            self.shared.log("owner_receipt_check",json!({"current":current,"receipt":receipt,"admitted":admitted}));
            if !admitted {
                let ts=self.clock.borrow().timestamp_ns();
                let event=OrderRejected::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,cmd.client_order_id,
                    self.account_id(),"RECOVERY_RECEIPT_STALE".into(),UUID4::new(),ts,ts,false,false);
                get_exec_event_sender().send(ExecutionEvent::Order(OrderEventAny::Rejected(event)))
                    .map_err(|_|anyhow::anyhow!("execution receiver closed"))?;
                return Ok(());
            }
        }
        self.shared.log("transport",json!({"id":cmd.client_order_id,"instrument":cmd.instrument_id,"client":self.client_id(),"account":self.account_id()}));
        let ts=self.clock.borrow().timestamp_ns();
        let send=|event| get_exec_event_sender().send(ExecutionEvent::Order(event)).map_err(|_| anyhow::anyhow!("execution receiver closed"));
        send(OrderEventAny::Submitted(OrderSubmitted::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,cmd.client_order_id,self.account_id(),UUID4::new(),ts,ts)))?;
        if self.shared.case==Case::RetainedSubmission {
            self.shared.submitted_identity.set(Some((cmd.trader_id,cmd.strategy_id,ts)));
            self.shared.log("submitted_without_outcome",json!({"id":cmd.client_order_id,
                "trader":cmd.trader_id,"strategy":cmd.strategy_id,"instrument":cmd.instrument_id}));
            return Ok(());
        }
        if !second && self.shared.case==Case::Inflight { return Ok(()); }
        if !second && (self.shared.case==Case::AcceptedReflected || self.shared.case.two_accounts()) {
            get_exec_event_sender().send(ExecutionEvent::Account(account_event(40000,ts)?)).map_err(|_| anyhow::anyhow!("account receiver closed"))?;
        }
        send(OrderEventAny::Accepted(OrderAccepted::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,cmd.client_order_id,VenueOrderId::from(cmd.client_order_id.as_str()),self.account_id(),UUID4::new(),ts,ts,false)))?;
        if self.shared.case.runtime_fill() {
            // Same queue: a fill for an unknown order, then a real fill for A.
            // The later fill's strategy callback is the progress witness.
            for valid in [false,true] {
                if valid && self.shared.case==Case::RuntimeFillRetry {
                    let report=FillReport::new(self.account_id(),cmd.instrument_id,
                        VenueOrderId::from(cmd.client_order_id.as_str()),TradeId::from("RUNTIME-DECLINED"),
                        OrderSide::Buy,Quantity::from("1"),Price::from("1000"),money(0),
                        LiquiditySide::Taker,None,None,ts,ts,None);
                    get_exec_event_sender().send(ExecutionEvent::Report(ExecutionReport::Fill(Box::new(report))))
                        .map_err(|_|anyhow::anyhow!("fill report receiver closed"))?;
                    self.shared.log("fill_report_enqueued",json!({"trade_id":"RUNTIME-DECLINED"}));
                    continue;
                }
                let fill=OrderFilled::new(cmd.trader_id,cmd.strategy_id,cmd.instrument_id,
                    if valid {cmd.client_order_id}else{ClientOrderId::from("MISSING-ORDER")},
                    if valid {VenueOrderId::from(cmd.client_order_id.as_str())}else{VenueOrderId::from("MISSING-VENUE")},
                    self.account_id(),TradeId::from(if valid {"RUNTIME-VALID"}else{"RUNTIME-DECLINED"}),
                    OrderSide::Buy,OrderType::Limit,Quantity::from("1"),Price::from("1000"),
                    Currency::CNY(),LiquiditySide::Taker,UUID4::new(),ts,ts,false,None,Some(money(0)),None);
                let id=fill.trade_id;
                send(OrderEventAny::Filled(fill))?;
                self.shared.log("fill_enqueued",json!({"trade_id":id,"valid":valid}));
            }
        }
        Ok(())
    }
}
#[derive(Debug)]
struct Probe { core: StrategyCore, shared: Rc<Shared> }
impl Probe {
    fn submit(&mut self, second: bool) -> Result<()> {
        let qty=if second && self.shared.case==Case::Route { "30" } else { "60" };
        let order=self.order().limit(
            instrument(second && !self.shared.case.two_accounts()),OrderSide::Buy,Quantity::from(qty),Price::from("1000"),
            Some(TimeInForce::Day),None,None,Some(false),None,None,None,None,None,None,None,Some(order_id(second)),
        );
        // In two-account cases, A uses the default route; B explicitly selects its own account client.
        let selected=if second && self.shared.case.two_accounts() {Some(other_client())} else {None};
        self.submit_order(order,None,selected,None)
    }
    fn next(&mut self) {
        if self.shared.second_started.replace(true) { return; }
        // Snapshot actually visible to Core at the trigger; do not infer it from elapsed time.
        let target=if self.shared.case.two_accounts() {other_account()} else {account()};
        let free=self.cache().account(&target)
            .and_then(|a| a.balance_free(Some(Currency::CNY())))
            .map(|m|m.as_decimal().to_string());
        *self.shared.trigger_free.borrow_mut()=free;
        if let Err(e)=self.submit(true) { self.shared.fail(e); }
    }
}
impl DataActor for Probe {
    fn on_start(&mut self) -> Result<()> {
        if self.shared.case.application() || self.shared.case.gate() {
            // Host-thread, read-only observation after startup reconciliation,
            // before a strategy could send a command. Raw reports alone are not
            // an application receipt. This is a bounded probe, not a general gate.
            let cache=self.cache();
            let orders=cache.orders(None,None,None,Some(&account()),None);
            let positions=cache.positions_open(None,None,None,Some(&account()),None);
            let mut checks=Vec::new();
            for second in [false,true] {
                let id=instrument(second);
                let expected_trade=TradeId::from(if second {"TRADE-B"}else{"TRADE-A"});
                let expected_venue=VenueOrderId::from(if second {"NATIVE-B"}else{"NATIVE-A"});
                let expected_price=Price::from(if second {"1020"}else{"950"});
                let matching_orders:Vec<_>=orders.iter().filter(|o|o.instrument_id()==id).collect();
                let matching_positions:Vec<_>=positions.iter().filter(|p|p.instrument_id==id).collect();
                let fills:Vec<_>=matching_orders.iter().flat_map(|o|o.events())
                    .filter_map(|e|if let OrderEventAny::Filled(f)=e {Some(f)}else{None}).collect();
                let expected_strategy=if self.shared.case==Case::ApplicationClaim && !second {
                    *self.strategy_id().as_ref().context("missing claim strategy identity")?
                }else{StrategyId::from("EXTERNAL")};
                let order_ok=matching_orders.len()==1 && matching_orders.iter().all(|o|
                    o.strategy_id()==expected_strategy && o.account_id()==Some(account()) && o.venue_order_id()==Some(expected_venue)
                    && o.status()==OrderStatus::Filled);
                let fill_ok=fills.len()==1 && fills.iter().all(|f|f.trade_id==expected_trade
                    && f.last_qty==Quantity::from("100") && f.last_px==expected_price);
                let position_ok=matching_positions.len()==1 && matching_positions.iter().all(|p|
                    p.account_id==account() && p.strategy_id==expected_strategy && p.side==PositionSide::Long && p.quantity==Quantity::from("100"));
                checks.push(json!({"instrument":id,"order":order_ok,"fill":fill_ok,"position":position_ok,
                    "order_count":matching_orders.len(),"fill_count":fills.len(),"position_count":matching_positions.len(),
                    "expected_strategy":expected_strategy,"actual_order_strategies":matching_orders.iter().map(|o|o.strategy_id()).collect::<Vec<_>>(),
                    "actual_position_strategies":matching_positions.iter().map(|p|p.strategy_id).collect::<Vec<_>>()}));
            }
            let account_ok=cache.account(&account()).is_some_and(|a|!a.calculated_account_state()
                && a.balance_free(Some(Currency::CNY())).map(|m|m.as_decimal())==Some(Decimal::from(100000)));
            let applied=account_ok && orders.len()==2 && positions.len()==2 &&
                checks.iter().all(|r|r["order"]==true && r["fill"]==true && r["position"]==true);
            self.shared.log("host_application_observation",json!({"account":account_ok,"checks":checks,
                "observed_all_expected":applied,"order_count":orders.len(),"position_count":positions.len(),
                "ready_candidate":applied,"production_ready":false}));
            if self.shared.case.gate() {
                if !applied {self.shared.fail("expected complete host observation");return Ok(());}
                self.shared.receipt.set(Some(self.shared.version.get()));
                // Artificial ingress/version changes after the host observation.
                // They are not real broker changes; the command traverses real Core.
                match self.shared.case {
                    Case::GateOldGeneration=>self.shared.version.set((2,1)),
                    Case::GateOldRevision=>self.shared.version.set((1,2)),
                    _=>{}
                }
                return self.submit(false);
            }
            self.shared.stop();
            return Ok(());
        }
        if self.shared.case.read_only() {
            self.shared.log("equity_started", json!(true));
            self.shared.stop();
            Ok(())
        } else {
            if self.shared.case.two_accounts() {
                self.query_account(other_account(),None,None)?;
                self.query_account(other_account(),Some(other_client()),None)?;
            }
            self.submit(false)
        }
    }
}
nautilus_strategy!(Probe, {
    fn external_order_instrument_ids(&self) -> Option<Vec<InstrumentId>> {
        (self.shared.case==Case::ApplicationClaim).then(||vec![instrument(false)])
    }
    fn on_order_submitted(&mut self, event: OrderSubmitted) {
        self.shared.log("submitted",json!(event));
        if event.client_order_id==order_id(false) && self.shared.case==Case::Inflight { self.next(); }
    }
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        self.shared.log("accepted",json!(event));
        if self.shared.case.gate() { self.shared.finish("gate_accepted");return; }
        if self.shared.case.runtime_fill() { return; }
        if self.shared.case==Case::RetainedSubmission { self.shared.finish("late_accepted"); return; }
        if event.client_order_id==order_id(false) && self.shared.case!=Case::Inflight { self.next(); }
        else if event.client_order_id==order_id(true) { self.shared.finish("accepted"); }
    }
    fn on_order_filled(&mut self, event: &OrderFilled) {
        if self.shared.case.runtime_fill() {
            self.shared.log("strategy_fill",json!(event));
            self.shared.finish("valid_fill_applied");
        }
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        self.shared.log("denied",json!(event));
        if event.client_order_id==order_id(true) { self.shared.finish("denied"); }
        else { self.shared.fail("first order unexpectedly denied"); }
    }
    fn on_order_rejected(&mut self, event: OrderRejected) {
        self.shared.log("rejected",json!(event));
        if self.shared.case.gate() {self.shared.finish("gate_rejected");return;}
        self.shared.fail("unexpected rejection from synthetic transport");
    }
});
#[tokio::main(flavor="current_thread")]
async fn main() -> Result<()> {
    let mut args=std::env::args().skip(1);
    let label=args.next().context("usage: provider-account <route|inflight|accepted-stale|accepted-reflected|equity|two-accounts|two-accounts-low|ambiguous-accounts|metadata-ready|late-definition|mass-none|application-complete|application-filtered|application-disabled|runtime-declined|runtime-fill-retry|retained-submission|gate-current|gate-old-generation|gate-old-revision|application-claim> <result.json>")?;
    let case=Case::parse(&label)?;
    let output=args.next().context("missing result path")?;
    ensure!(args.next().is_none(),"unexpected argument");
    let shared=Rc::new(Shared {case,handle:RefCell::new(None),trace:RefCell::new(vec![]),second_started:Cell::new(false),second_outcome:RefCell::new(None),mass_calls:Cell::new(0),trigger_free:RefCell::new(None),failure:RefCell::new(None),submitted_identity:Cell::new(None),version:Cell::new((1,1)),receipt:Cell::new(None)});
    let mut config=LiveNodeConfig {
        trader_id:TraderId::from("PROVIDER-001"),environment:Environment::Sandbox,
        delay_post_stop:Duration::ZERO,timeout_connection:Duration::from_secs(2),
        timeout_reconciliation:Duration::from_secs(2),timeout_portfolio:Duration::from_secs(2),
        timeout_disconnection:Duration::from_secs(2),..Default::default()
    };
    config.exec_engine.reconciliation=case!=Case::ApplicationDisabled;
    if case==Case::ApplicationFiltered { config.exec_engine.reconciliation_instrument_ids=Some(vec![instrument(false).to_string()]); }
    config.exec_engine.reconciliation_lookback_mins=None;
    config.exec_engine.generate_missing_orders=false;
    config.exec_engine.load_cache=false;
    config.exec_engine.reconciliation_startup_delay_secs=0.0;
    if case==Case::RetainedSubmission {
        config.exec_engine.inflight_check_interval_ms=20;
        config.exec_engine.inflight_check_threshold_ms=20;
        config.exec_engine.inflight_check_retries=2;
    }
    let routing=RoutingConfig{venues:Some(vec!["SHFE".into(),"DCE".into()]),..Default::default()};
    let exec_routing=RoutingConfig{
        default:case.two_accounts() && case!=Case::AmbiguousAccounts,
        ..routing.clone()
    };
    let mut builder=LiveNodeBuilder::from_config(config)?.with_name(&label)
        .add_data_client_with_routing(None,Box::new(Factory(shared.clone(),false)),Box::new(Config),routing)?
        .add_exec_client_with_routing(None,Box::new(Factory(shared.clone(),false)),Box::new(Config),exec_routing)?;
    if case.two_accounts() {
        builder=builder.add_exec_client_with_routing(
            None,Box::new(Factory(shared.clone(),true)),Box::new(Config),RoutingConfig::default(),
        )?;
    }
    let built=builder.build();
    if case==Case::AmbiguousAccounts {
        let error=match built {
            Ok(mut node) => {node.dispose(); None},
            Err(e)=>Some(e.to_string()),
        };
        let passed=error.as_deref().is_some_and(|e|e.contains("Multiple execution clients for venue CTP"));
        let verdict=if passed {"PASS_AMBIGUOUS_PROVIDER_REJECTED"} else {"AMBIGUOUS_PROVIDER_NOT_PROVED"};
        std::fs::write(output,serde_json::to_vec_pretty(&json!({"synthetic":true,"case":label,"verdict":verdict,"error":error}))?)?;
        println!("{verdict}");
        ensure!(passed,"ambiguous provider route not rejected for expected reason");
        return Ok(());
    }
    let mut node=built?;
    *shared.handle.borrow_mut()=Some(node.handle());
    node.add_strategy(Probe {core:StrategyCore::new(StrategyConfig {strategy_id:Some("Probe-001".into()),oms_type:Some(OmsType::Hedging),external_order_instrument_ids:(case==Case::ApplicationClaim).then(||vec![instrument(false)]),..Default::default()}),shared:shared.clone()})?;
    if case.application() {
        let state=shared.clone();
        let h=TypedHandler::from_typed::<OrderStatusReport,_>(move |r|state.log("raw_order",json!(r)));
        msgbus::subscribe_any(MessagingSwitchboard::reconciliation_raw_order_status_report_topic().into(),h,None);
        let state=shared.clone();
        let h=TypedHandler::from_typed::<FillReport,_>(move |r|state.log("raw_fill",json!(r)));
        msgbus::subscribe_any(MessagingSwitchboard::reconciliation_raw_fill_report_topic().into(),h,None);
        let state=shared.clone();
        let h=TypedHandler::from_typed::<PositionStatusReport,_>(move |r|state.log("raw_position",json!(r)));
        msgbus::subscribe_any(MessagingSwitchboard::reconciliation_raw_position_status_report_topic().into(),h,None);
    }
    if case.runtime_fill() {
        let state=shared.clone();
        let h=TypedHandler::from(move |event:&OrderEventAny| {
            if let OrderEventAny::Filled(fill)=event {
                state.log("fill_declined",json!({"trade_id":fill.trade_id,"order_id":fill.client_order_id}));
            }
        });
        msgbus::subscribe_order_events(get_order_fill_declined_topic(instrument(false)).into(),h,None);
    }
    if case==Case::RetainedSubmission {
        let state=shared.clone();
        let host_cache=node.kernel().cache();
        let h=TypedHandler::from_typed::<SubmissionRecoveryExhausted,_>(move |d| {
            if d.client_order_id!=order_id(false) {state.fail("unexpected exhaustion identity");return;}
            // Native exhaustion is a real trigger, not a wall-clock guess.
            let Some((trader,strategy,ts))=state.submitted_identity.get() else {state.fail("missing original submission");return;};
            let status=host_cache.borrow().order(&d.client_order_id).map(|o|o.status());
            state.log("submission_exhausted",json!({"id":d.client_order_id,"retry_count":d.retry_count,
                "source":format!("{:?}",d.source),"status_before_late_evidence":status}));
            if status!=Some(OrderStatus::Submitted) || d.retry_count!=2 {
                state.fail("submission was not retained at expected exhaustion");return;
            }
            let event=OrderAccepted::new(trader,strategy,instrument(false),order_id(false),
                VenueOrderId::from("LATE-ORIGINAL"),account(),UUID4::new(),ts,ts,false);
            if get_exec_event_sender().send(ExecutionEvent::Order(OrderEventAny::Accepted(event))).is_err() {
                state.fail("late evidence queue closed");
            }
        });
        msgbus::subscribe_any(MessagingSwitchboard::submission_recovery_exhausted_topic().into(),h,None);
    }
    let run=tokio::time::timeout(Duration::from_secs(20),node.run_with_mode(NodeRunMode::Hosted)).await;
    let cache=node.kernel().cache();
    let cached=cache.borrow();
    let a=cached.account_owned(&account());
    let binding=cached.account_id_for_client(&client()).copied();
    let routes=[Venue::from("SHFE"),Venue::from("DCE")].map(|v|cached.client_id_for_venue(&v).copied());
    let first_status=cached.order(&order_id(false)).map(|o|o.status());
    let second_status=cached.order(&order_id(true)).map(|o|o.status());
    let orders:Vec<_>=cached.orders(None,None,None,Some(&account()),None).iter().map(|o|json!({"id":o.client_order_id(),"status":o.status(),"account":o.account_id(),"instrument":o.instrument_id()})).collect();
    let other_a=cached.account_owned(&other_account());
    let other_binding=cached.account_id_for_client(&other_client()).copied();
    let issuer_ambiguous=cached.account_for_venue(&provider()).is_none();
    let order_a_account=cached.order(&order_id(false)).and_then(|o|o.account_id());
    let order_b_account=cached.order(&order_id(true)).and_then(|o|o.account_id());
    let order_b_client=cached.client_id(&order_id(true)).copied();
    drop(cached);
    if case.gate() {
        let trace=shared.trace.borrow().clone();
        let checks:Vec<_>=trace.iter().filter(|e|e["kind"]=="owner_receipt_check").collect();
        let transports=trace.iter().filter(|e|e["kind"]=="transport").count();
        let host=trace.iter().filter(|e|e["kind"]=="host_application_observation" && e["value"]["ready_candidate"]==true).count();
        let common=matches!(&run,Ok(Ok(()))) && shared.failure.borrow().is_none() && host==1 && checks.len()==1
            && shared.mass_calls.get()==1;
        let passed=common && if case==Case::GateCurrent {
            checks[0]["value"]["admitted"]==true && transports==1 && first_status==Some(OrderStatus::Accepted)
        }else{
            checks[0]["value"]["admitted"]==false && transports==0 && first_status==Some(OrderStatus::Rejected)
                && trace.iter().any(|e|e["kind"]=="rejected" && e["value"]["reason"]=="RECOVERY_RECEIPT_STALE")
        };
        let result=json!({"synthetic":true,"case":label,"matched":passed,"run":format!("{run:?}"),
            "transport_count":transports,"status":first_status,"production_ready":false,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        ensure!(passed,"receipt gate expectations not proved");
        return Ok(());
    }
    if case.runtime() {
        let trace=shared.trace.borrow().clone();
        let common=matches!(&run,Ok(Ok(()))) && shared.failure.borrow().is_none()
            && trace.iter().filter(|e|e["kind"]=="transport").count()==1
            && !trace.iter().any(|e|matches!(e["kind"].as_str(),Some("rejected"|"denied")));
        let cached=cache.borrow();
        let order=cached.order(&order_id(false));
        let fills:Vec<_>=order.as_ref().map(|o|o.events().into_iter().filter_map(|e|if let OrderEventAny::Filled(f)=e{Some(f.trade_id)}else{None}).collect()).unwrap_or_default();
        let position_qty:Decimal=cached.positions_open(None,None,None,Some(&account()),None).iter().map(|p|p.quantity.as_decimal()).sum();
        let status=order.as_ref().map(|o|o.status());
        let venue_id=order.as_ref().and_then(|o|o.venue_order_id());
        let passed=common && match case {
            Case::RuntimeDeclined=>trace.iter().filter(|e|e["kind"]=="fill_enqueued").count()==2
                && trace.iter().filter(|e|e["kind"]=="fill_declined").count()==1
                && trace.iter().any(|e|e["kind"]=="fill_declined" && e["value"]["trade_id"]=="RUNTIME-DECLINED")
                && trace.iter().filter(|e|e["kind"]=="strategy_fill").count()==1
                && fills==vec![TradeId::from("RUNTIME-VALID")] && position_qty==Decimal::ONE
                && status==Some(OrderStatus::PartiallyFilled)
                && cached.order(&ClientOrderId::from("MISSING-ORDER")).is_none(),
            Case::RuntimeFillRetry=>trace.iter().filter(|e|e["kind"]=="fill_enqueued").count()==1
                && trace.iter().filter(|e|e["kind"]=="fill_report_enqueued").count()==1
                && trace.iter().filter(|e|e["kind"]=="fill_declined").count()==1
                && trace.iter().any(|e|e["kind"]=="fill_declined" && e["value"]["trade_id"]=="RUNTIME-DECLINED")
                && trace.iter().filter(|e|e["kind"]=="strategy_fill").count()==1
                && fills==vec![TradeId::from("RUNTIME-DECLINED")] && position_qty==Decimal::ONE
                && status==Some(OrderStatus::PartiallyFilled)
                && cached.order(&ClientOrderId::from("MISSING-ORDER")).is_none(),
            Case::RetainedSubmission=>trace.iter().filter(|e|e["kind"]=="submission_exhausted").count()==1
                && trace.iter().any(|e|e["kind"]=="unknown_query")
                && trace.iter().any(|e|e["kind"]=="submission_exhausted" && e["value"]["status_before_late_evidence"]=="SUBMITTED")
                && status==Some(OrderStatus::Accepted) && venue_id==Some(VenueOrderId::from("LATE-ORIGINAL"))
                && fills.is_empty() && position_qty==Decimal::ZERO,
            _=>false,
        };
        drop(order);drop(cached);
        let result=json!({"synthetic":true,"case":label,"matched":passed,"run":format!("{run:?}"),
            "status":status,"venue_order_id":venue_id,"fills":fills,"position_quantity":position_qty.to_string(),
            "production_ready":false,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        ensure!(passed,"runtime execution expectations not proved");
        return Ok(());
    }
    if case.application() {
        let trace=shared.trace.borrow().clone();
        let raw_counts=["raw_order","raw_fill","raw_position"].map(|kind|trace.iter().filter(|e|e["kind"]==kind).count());
        let observations:Vec<_>=trace.iter().filter(|e|e["kind"]=="host_application_observation").collect();
        let receipt=observations.first().map(|e|e["value"].clone()).unwrap_or(Value::Null);
        let actual=|i:usize|receipt["checks"][i]["order"]==true && receipt["checks"][i]["fill"]==true && receipt["checks"][i]["position"]==true;
        let absent=|i:usize|receipt["checks"][i]["order_count"]==0 && receipt["checks"][i]["fill_count"]==0 && receipt["checks"][i]["position_count"]==0;
        let common=matches!(&run,Ok(Ok(()))) && observations.len()==1 && receipt["account"]==true
            && !trace.iter().any(|e|e["kind"]=="transport");
        let passed=common && match case {
            Case::ApplicationComplete | Case::ApplicationClaim=>shared.mass_calls.get()==1 && raw_counts==[2,2,2]
                && actual(0) && actual(1) && receipt["ready_candidate"]==true,
            Case::ApplicationFiltered=>shared.mass_calls.get()==1 && raw_counts==[2,2,2]
                && actual(0) && absent(1) && receipt["ready_candidate"]==false,
            Case::ApplicationDisabled=>shared.mass_calls.get()==0 && raw_counts==[0,0,0]
                && absent(0) && absent(1) && receipt["ready_candidate"]==false,
            _=>false,
        };
        let result=json!({"synthetic":true,"case":label,"matched":passed,"run":format!("{run:?}"),
            "mass_calls":shared.mass_calls.get(),"raw_counts":raw_counts,"host_observation":receipt,
            "production_ready":false,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        ensure!(passed,"application observation expectations not proved");
        return Ok(());
    }
    if case.two_accounts() {
        let trace=shared.trace.borrow().clone();
        let transports:Vec<_>=trace.iter().filter(|x|x["kind"]=="transport").map(|x|x["value"].clone()).collect();
        let queries:Vec<_>=trace.iter().filter(|x|x["kind"]=="query_route").map(|x|x["value"].clone()).collect();
        let expected_a=json!({"id":order_id(false),"instrument":instrument(false),"client":client(),"account":account()});
        let expected_b=json!({"id":order_id(true),"instrument":instrument(false),"client":other_client(),"account":other_account()});
        let expected_queries=vec![
            json!({"requested":other_account(),"client":client(),"account":account(),"admitted":false}),
            json!({"requested":other_account(),"client":other_client(),"account":other_account(),"admitted":true}),
        ];
        let free=|a:&Option<AccountAny>|a.as_ref().and_then(|a|a.balance_free(Some(Currency::CNY()))).map(|m|m.as_decimal());
        let expected_b_free=if case==Case::TwoAccountsLow {40000} else {100000};
        let observed_free=shared.trigger_free.borrow().clone();
        let common=matches!(&run,Ok(Ok(()))) && shared.failure.borrow().is_none()
            && shared.mass_calls.get()==2 && binding==Some(account()) && other_binding==Some(other_account())
            && routes==[Some(client()),Some(client())] && issuer_ambiguous
            && first_status==Some(OrderStatus::Accepted) && order_a_account==Some(account())
            && a.as_ref().is_some_and(|a|!a.calculated_account_state())
            && other_a.as_ref().is_some_and(|a|!a.calculated_account_state())
            && free(&a)==Some(Decimal::from(40000)) && free(&other_a)==Some(Decimal::from(expected_b_free))
            && observed_free.as_ref().and_then(|s|s.parse::<Decimal>().ok())==Some(Decimal::from(expected_b_free))
            && queries==expected_queries;
        let expected_denial=trace.iter().any(|entry|entry["kind"]=="denied"
            && entry["value"]["client_order_id"]==json!(order_id(true))
            && entry["value"]["reason"].as_str().is_some_and(|r|r.starts_with("INITIAL_MARGIN_EXCEEDS_FREE_BALANCE:") || r.starts_with("CUMULATIVE_INITIAL_MARGIN_EXCEEDS_FREE_BALANCE:")));
        let passed=common && if case==Case::TwoAccountsLow {
            transports==vec![expected_a] && second_status==Some(OrderStatus::Denied) && expected_denial
        } else {
            transports==vec![expected_a,expected_b] && second_status==Some(OrderStatus::Accepted)
                && order_b_account==Some(other_account()) && order_b_client==Some(other_client())
        };
        let verdict=if passed {"PASS_ACCOUNT_ISOLATION_AND_QUERY_ROUTING"} else {"ACCOUNT_ISOLATION_NOT_PROVED"};
        let result=json!({"synthetic":true,"case":label,"verdict":verdict,"run":format!("{run:?}"),"failure":shared.failure.borrow().clone(),
            "common":common,"routes":routes,"account_binding":binding,"other_binding":other_binding,"issuer_ambiguous":issuer_ambiguous,
            "first_status":first_status,"second_status":second_status,"order_a_account":order_a_account,"order_b_account":order_b_account,
            "order_b_client":order_b_client,"a_free":free(&a),"b_free":free(&other_a),"trigger_free":observed_free,
            "queries":queries,"transports":transports,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        println!("{verdict}");
        ensure!(passed,"account isolation or routing not proved; inspect result");
        return Ok(());
    }
    if matches!(case,Case::LateDefinition | Case::MassNone) {
        let trace=shared.trace.borrow().clone();
        let started=trace.iter().any(|entry|entry["kind"]=="equity_started");
        let no_orders=!trace.iter().any(|entry|entry["kind"]=="transport");
        let passed=shared.mass_calls.get()==1 && no_orders && match case {
            Case::LateDefinition => !started
                && matches!(&run,Ok(Err(e)) if format!("{e:#}").contains("PROBE_REQUIRED_INSTRUMENT_NOT_APPLIED"))
                && trace.iter().any(|e|e["kind"]=="late_definition" && e["value"]["before"]==false && e["value"]["after"]==false),
            Case::MassNone => started && matches!(&run,Ok(Ok(()))) && trace.iter().any(|e|e["kind"]=="mass_none"),
            _ => false,
        };
        let verdict=if passed {
            if case==Case::LateDefinition {"PASS_LATE_DEFINITION_BOUNDARY"} else {"MASS_NONE_STARTUP_CONTINUES_OBSERVED"}
        } else {"STARTUP_BOUNDARY_NOT_PROVED"};
        let result=json!({"synthetic":true,"case":label,"verdict":verdict,"run":format!("{run:?}"),
            "strategy_started":started,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        println!("{verdict}");
        ensure!(passed,"startup boundary not proved");
        return Ok(());
    }
    if matches!(case,Case::Equity | Case::MetadataReady) {
        let cache = cache.borrow();
        let positions = cache.positions_open(None,None,None,Some(&account()),None);
        let positions_json: Vec<_> = positions.iter().map(|p| json!({
            "instrument":p.instrument_id,"side":p.side,"quantity":p.quantity.to_string(),"events":p.events,
        })).collect();
        let valid_positions = positions.len() == 2 && [false,true].into_iter().all(|second|
            positions.iter().any(|p| p.instrument_id == instrument(second)
                && p.side == PositionSide::Long && p.quantity == Quantity::from("100")));
        let cached_orders = cache.orders(None,None,None,Some(&account()),None);
        let mut applied_trades = Vec::new();
        for order in &cached_orders {
            for event in order.events() {
                if let OrderEventAny::Filled(fill) = event {
                    applied_trades.push(fill.trade_id.to_string());
                }
            }
        }
        applied_trades.sort();
        let exact_fills = cached_orders.len() == 2 && applied_trades == ["TRADE-A".to_owned(),"TRADE-B".to_owned()]
            && [false,true].into_iter().all(|second| cached_orders.iter().any(|order| {
                order.instrument_id()==instrument(second) && order.account_id()==Some(account())
                    && order.status()==OrderStatus::Filled
                    && order.events().iter().any(|event| match event {
                        OrderEventAny::Filled(fill) => fill.trade_id==TradeId::from(if second {"TRADE-B"} else {"TRADE-A"})
                            && fill.last_qty==Quantity::from("100")
                            && fill.last_px==Price::from(if second {"1020"} else {"950"}),
                        _=>false,
                    })
            }));
        let extra_definition=cache.instrument(&instrument(true)).is_some();
        let extra_quote=cache.quote(&instrument(true)).is_some();
        drop(cached_orders);
        drop(positions);
        drop(cache);
        let mut portfolio = node.kernel().portfolio.borrow_mut();
        let snapshot = portfolio.build_snapshot(&account());
        let equities = [provider(),Venue::from("SHFE"),Venue::from("DCE")].map(|venue|
            portfolio.equity(&venue,Some(&account())).get(&Currency::CNY()).copied());
        drop(portfolio);
        let expected_equity = snapshot.as_ref().is_some_and(|s| s.account_id==account()
            && !s.is_stale && s.unpriced_instruments.is_empty()
            && s.total_equity.iter().find(|m|m.currency==Currency::CNY()).map(|m|m.as_decimal())==Some(Decimal::from(103000))
            && s.unrealized_pnls.iter().find(|m|m.currency==Currency::CNY()).map(|m|m.as_decimal())==Some(Decimal::from(3000)));
        let trace=shared.trace.borrow().clone();
        let external_hooks:Vec<_>=trace.iter().filter(|entry|entry["kind"]=="external_registered").map(|e|e["value"].clone()).collect();
        let external_applied=external_hooks.len()==2 && [false,true].into_iter().all(|second|
            external_hooks.iter().any(|e|e["instrument"]==json!(instrument(second))
                && e["venue_order_id"]==json!(VenueOrderId::from(if second {"NATIVE-B"} else {"NATIVE-A"}))
                && e["account"]==json!(account()) && e["client"]==json!(client())
                && e["status"]==json!(OrderStatus::Filled)));
        let passed = matches!(&run,Ok(Ok(()))) && shared.mass_calls.get()==1
            && trace.iter().any(|entry|entry["kind"]=="equity_started")
            && !trace.iter().any(|entry|entry["kind"]=="transport")
            && a.as_ref().is_some_and(|a|!a.calculated_account_state())
            && binding==Some(account()) && routes==[Some(client()),Some(client())]
            && valid_positions && exact_fills && external_applied
            && if case==Case::MetadataReady {
                extra_definition && !extra_quote && trace.iter().any(|e|e["kind"]=="metadata_ready" && e["value"]["quote"]==false)
            } else {
                expected_equity && equities.map(|m|m.map(|m|m.as_decimal())) == [Some(Decimal::from(100000)),Some(Decimal::from(105000)),Some(Decimal::from(98000))]
            };
        let verdict=if passed {
            if case==Case::MetadataReady {"PASS_UNSUBSCRIBED_INSTRUMENT_RECOVERY"} else {"PASS_MIXED_MASS_EQUITY"}
        } else {"MIXED_MASS_EVIDENCE_NOT_PROVED"};
        let result=json!({"synthetic":true,"case":label,"verdict":verdict,
            "run":format!("{run:?}"),"routes":routes,"account_binding":binding,"positions":positions_json,
            "orders":orders,"applied_trade_ids":applied_trades,"exact_fills":exact_fills,"external_applied":external_applied,"extra_definition":extra_definition,"extra_quote":extra_quote,"snapshot":snapshot,"venue_equities":equities,"trace":trace});
        node.dispose();
        std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
        println!("{verdict}");
        ensure!(passed,"mixed mass/equity not proved; inspect result");
        return Ok(());
    }
    let snapshot=node.kernel().portfolio.borrow_mut().build_snapshot(&account());
    let trace=shared.trace.borrow().clone();
    let reached:Vec<_>=trace.iter().filter(|x|x["kind"]=="transport").map(|x|x["value"]["id"].clone()).collect();
    let first=serde_json::to_value(order_id(false))?;
    let second=serde_json::to_value(order_id(true))?;
    let second_outcome=*shared.second_outcome.borrow();
    let observed_free=shared.trigger_free.borrow().clone();
    let expected_free=if case==Case::AcceptedReflected {Decimal::from(40000)} else {Decimal::from(100000)};
    // The inflight case intentionally leaves A unresolved. The locked LiveNode
    // reports this as an error at shutdown when retain_unresolved_submissions=true.
    // Accept ONLY that exact error with A still Submitted and B Denied; never
    // treat a timeout, disconnect/report failure or arbitrary run error as success.
    let expected_shutdown_error = format!(
        "Submission recovery incomplete at shutdown: unresolved client order IDs {:?}",
        vec![order_id(false)],
    );
    let unresolved_shutdown_observed = matches!(&run, Ok(Err(e)) if e.to_string() == expected_shutdown_error)
        && first_status == Some(OrderStatus::Submitted)
        && second_status == Some(OrderStatus::Denied);
    let run_ok = if case == Case::Inflight {
        unresolved_shutdown_observed
    } else {
        matches!(&run,Ok(Ok(())))
    };
    let preconditions=run_ok && shared.failure.borrow().is_none() && shared.mass_calls.get()==1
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
        Case::Inflight if margin_denied => "PASS_RISK_CONTROL_AND_UNRESOLVED_SHUTDOWN",
        Case::AcceptedReflected if margin_denied => "PASS_RISK_CONTROL",
        Case::AcceptedStale if admitted => "STALE_BALANCE_GAP_OBSERVED",
        Case::AcceptedStale if margin_denied => "STALE_BALANCE_MARGIN_DENIED_INSPECT_REASON",
        _ => "UNEXPECTED_OUTCOME",
    }};
    let result=json!({"synthetic":true,"case":label,"verdict":verdict,"run":format!("{run:?}"),"failure":shared.failure.borrow().clone(),"routes":routes,"account_binding":binding,"trigger_free":observed_free,"second_outcome":second_outcome,"margin_denied":margin_denied,"first_status":first_status,"second_status":second_status,"unresolved_shutdown_observed":unresolved_shutdown_observed,"preconditions":preconditions,"account":a.as_ref().map(|a|a.balances()),"portfolio_snapshot":snapshot,"orders":orders,"trace":trace});
    node.dispose();
    std::fs::write(output,serde_json::to_vec_pretty(&result)?)?;
    println!("{verdict}");
    ensure!(!matches!(verdict,"HARNESS_FAILURE"|"UNEXPECTED_OUTCOME"),"{verdict}");
    Ok(())
}


#[cfg(test)]
mod report_task_boundary_tests {
    use super::*;
    use nautilus_common::clients::ExecutionReportTask;
    use std::thread;
    use tokio::sync::oneshot;

    #[test]
    fn native_emitter_reports_missing_and_closed_sender() {
        use nautilus_core::time::get_atomic_clock_static;
        use nautilus_live::ExecutionEventEmitter;
        use tokio::sync::mpsc;
        let mut emitter=ExecutionEventEmitter::new(get_atomic_clock_static(),
            TraderId::from("PROVIDER-001"),account(),AccountType::Margin,Some(Currency::CNY()));
        let cloned=emitter.clone();
        let event=||account_event(100000,UnixNanos::from(1)).unwrap();
        assert!(cloned.try_send_account_state(event()).unwrap_err().to_string().contains("sender not initialized"));
        let (tx,rx)=mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        drop(rx);
        assert!(cloned.try_send_account_state(event()).is_err());
        let (tx,mut rx)=mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        assert!(cloned.try_send_account_state(event()).is_ok());
        match rx.try_recv().unwrap() {
            ExecutionEvent::Account(state)=>assert_eq!(state.account_id,account()),
            _=>panic!("Unexpected native egress event"),
        }
        // Receiver observed the event. No Core state application was executed.
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(flavor="current_thread")]
    async fn worker_collection_is_not_host_application() {
        let host=thread::current().id();
        let observed=Rc::new(Cell::new(false));
        let receipt=observed.clone();
        let task=ExecutionReportTask::new(async {Ok(thread::current().id())},move |worker| {
            ensure!(thread::current().id()==host && worker!=host,"worker/host boundary not preserved");
            receipt.set(true);
            Ok(17u64)
        });
        let ExecutionReportTask {collection,finish}=task;
        thread::spawn(move || tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(collection))
            .join().unwrap();
        assert!(!observed.get(),"collection completion is not continuation");
        assert_eq!(finish().unwrap(),17);
        assert!(observed.get());
    }

    #[tokio::test(flavor="current_thread")]
    async fn failed_or_unfinished_collection_never_finalizes() {
        let observed=Rc::new(Cell::new(false));
        let called=observed.clone();
        let task=ExecutionReportTask::new(async {anyhow::bail!("COLLECTION_FAILED")},move |_:u64| {
            called.set(true);Ok(())
        });
        let ExecutionReportTask {collection,finish}=task;
        collection.await;
        assert!(finish().unwrap_err().to_string().contains("COLLECTION_FAILED"));
        assert!(!observed.get());

        let called=observed.clone();
        let task=ExecutionReportTask::new(async {Ok(1u64)},move |_|{called.set(true);Ok(())});
        let ExecutionReportTask {collection,finish}=task;
        assert!(finish().is_err());
        drop(collection);
        assert!(!observed.get());
    }

    #[tokio::test(flavor="current_thread")]
    async fn canceled_collection_never_finalizes() {
        let observed=Rc::new(Cell::new(false));
        let called=observed.clone();
        let (entered,entry)=oneshot::channel();
        let task=ExecutionReportTask::new(async move {
            let _=entered.send(());
            std::future::pending::<anyhow::Result<u64>>().await
        },move |_|{called.set(true);Ok(())});
        let ExecutionReportTask {collection,finish}=task;
        let worker=tokio::spawn(collection);
        entry.await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        // Deliberately attempt native finish after cancellation to test protection.
        // The LiveNode facade does not invoke it on canceled collection.
        assert!(finish().is_err());
        assert!(!observed.get());
    }

    #[tokio::test(flavor="current_thread")]
    async fn old_generation_or_revision_rejected_by_host_continuation() {
        for now in [(2,1),(1,2),(1,1)] {
            let current=Rc::new(Cell::new((1u64,1u64)));
            let version=current.clone();
            let task=ExecutionReportTask::new(async {Ok(((1u64,1u64),42u64))},move |(captured,data)| {
                ensure!(version.get()==captured,"STALE_REPORT_COLLECTION");
                Ok(data)
            });
            let ExecutionReportTask {collection,finish}=task;
            collection.await;
            current.set(now);
            let outcome=finish();
            if now==(1,1) {assert_eq!(outcome.unwrap(),42);}
            else {assert!(outcome.unwrap_err().to_string().contains("STALE_REPORT_COLLECTION"));}
        }
    }

    #[tokio::test(flavor="current_thread")]
    async fn dropping_completed_task_does_not_run_continuation() {
        let observed=Rc::new(Cell::new(false));
        let called=observed.clone();
        let task=ExecutionReportTask::new(async {Ok(1u64)},move |_|{called.set(true);Ok(())});
        let ExecutionReportTask {collection,finish}=task;
        collection.await;
        drop(finish);
        assert!(!observed.get());
    }
}
