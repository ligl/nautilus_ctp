//! Reported CTP funds and fee-knowledge probes through real Core consumers.
#[path = "../close_buckets.rs"]
mod close_buckets;
#[path = "../file_cache.rs"]
mod file_cache;
#[path = "../submit_gate.rs"]
mod submit_gate;
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    actor::DataActor,
    cache::CacheView,
    clients::{DataClient, ExecutionClient},
    clock::Clock,
    enums::Environment,
    factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
    live::runner::{get_data_event_sender, get_exec_event_sender},
    messages::data::SubscribeCustomData,
    messages::execution::{CancelOrder, ExecutionReport, SubmitOrder},
    messages::{DataEvent, ExecutionEvent},
    msgbus::{self, MessagingSwitchboard, TypedHandler},
};
use nautilus_core::{Params, UUID4, UnixNanos};
use nautilus_live::{
    builder::LiveNodeBuilder,
    config::LiveNodeConfig,
    node::{LiveNode, LiveNodeHandle, NodeRunMode},
};
use nautilus_model::{
    accounts::{Account, AccountAny},
    data::{CustomData, Data, DataType, HasTsInit, QuoteTick, custom::CustomDataTrait},
    enums::{
        AccountType, AssetClass, LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType,
        PositionAdjustmentType, PositionSide, TimeInForce,
    },
    events::{
        AccountState, OrderAccepted, OrderCanceled, OrderDenied, OrderEventAny, OrderFilled,
        OrderRejected, OrderSubmitted, PositionAdjusted, PositionEvent,
    },
    identifiers::{
        AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, Symbol, TradeId, TraderId,
        Venue, VenueOrderId,
    },
    instruments::{FuturesContract, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance, Money, Price, Quantity},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

const BASE: u64 = 1_794_300_000_000_000_000;
const FEE_CONFIRMATION: &str = "CtpFeeConfirmation";

#[derive(Clone, Debug, PartialEq)]
struct FeeConfirmation {
    payload: Value,
    timestamp: UnixNanos,
}

impl HasTsInit for FeeConfirmation {
    fn ts_init(&self) -> UnixNanos {
        self.timestamp
    }
}

impl CustomDataTrait for FeeConfirmation {
    fn type_name(&self) -> &'static str {
        FEE_CONFIRMATION
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn ts_event(&self) -> UnixNanos {
        self.timestamp
    }
    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.payload)?)
    }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}
fn account() -> AccountId {
    AccountId::from("FUNDCTP-A")
}
fn client() -> ClientId {
    ClientId::from("FUND-CLIENT")
}
fn instrument() -> InstrumentId {
    InstrumentId::from("I.FUNDCTP")
}
fn pid() -> PositionId {
    PositionId::from("A-I-L")
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}
fn d(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}
fn money(value: &str) -> Money {
    Money::from_decimal(value.parse().unwrap(), Currency::CNY()).unwrap()
}

/// Candidate adapter policy, not a Nautilus or exchange built-in rule.
pub fn parse_ctp_offset(tags: &[String]) -> Result<String> {
    let offsets: Vec<_> = tags
        .iter()
        .filter_map(|t| t.strip_prefix("ctp.offset="))
        .collect();
    ensure!(offsets.len() == 1, "CTP_OFFSET_REQUIRES_EXACTLY_ONE_TAG");
    match offsets[0] {
        "OPEN" | "CLOSE_TODAY" | "CLOSE_YESTERDAY" => Ok(offsets[0].to_owned()),
        "CLOSE" => bail!("CTP_CLOSE_AMBIGUOUS_IN_SYNTHETIC_PROFILE"),
        _ => bail!("CTP_OFFSET_INVALID_VALUE"),
    }
}

struct Shared {
    fixture: Value,
    projection: Option<Value>,
    fee: Option<Value>,
    handle: RefCell<Option<LiveNodeHandle>>,
    started: Cell<bool>,
    terminal: Cell<usize>,
    events: RefCell<Vec<Value>>,
    submissions: RefCell<Vec<Value>>,
    account_seen: Cell<usize>,
    mass_requests: Cell<usize>,
    mass_input: RefCell<Option<ExecutionMassStatus>>,
    buckets: RefCell<close_buckets::Book>,
    gate: submit_gate::State,
}
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FundsFeeProbeState")
    }
}
impl Shared {
    fn funds(&self) -> bool {
        self.projection.is_some()
    }
    fn route(&self) -> &str {
        self.fee.as_ref().map_or("funds", |v| s(v, "route"))
    }
    fn stop(&self) {
        if let Some(h) = self.handle.borrow().as_ref() {
            h.stop();
        }
    }
    fn event(&self, kind: &str, event: Value) {
        self.events
            .borrow_mut()
            .push(json!({"kind":kind,"event":event}));
    }
    fn account_event(&self, post: bool, ts: UnixNanos) -> Result<AccountState> {
        let values = if self.funds() {
            self.projection.as_ref().unwrap()
        } else {
            &self.fixture["fee_account"]
        };
        let fee = self.fee.as_ref();
        let total = if post {
            s(fee.unwrap(), "post_total")
        } else {
            s(values, "total")
        };
        let free = if post {
            s(fee.unwrap(), "post_free")
        } else {
            s(values, "free")
        };
        let balance =
            AccountBalance::new_checked(money(total), money(s(values, "locked")), money(free))?;
        let mut raw = self.fixture["ctp_account"].clone();
        if !self.funds() {
            raw["Balance"] = json!(total);
            raw["Available"] = json!(free);
            raw["PositionProfit"] = json!("0");
            raw["Commission"] = if post {
                fee.unwrap()["aggregate_fee"].clone()
            } else if matches!(self.route(), "recovery_history" | "recovery_fee_adjustment") {
                fee.unwrap()["aggregate_fee"].clone()
            } else {
                json!("0")
            };
        }
        let info: Params = serde_json::from_value(
            json!({"ctp":raw,"phase":if post{"post"}else{"initial"},
            "fee_knowledge":fee.map(|v|v["knowledge"].clone()),"projection":self.projection.as_ref().map(|v|v["id"].clone())}),
        )?;
        Ok(AccountState::new(
            account(),
            AccountType::Margin,
            vec![balance],
            vec![MarginBalance::new(money("40"), money("100"), None)],
            true,
            UUID4::new(),
            ts,
            ts,
            Some(Currency::CNY()),
        )
        .with_info(Some(info)))
    }
    fn mass(&self) -> ExecutionMassStatus {
        if matches!(self.route(), "recovery_history" | "close_buckets") {
            return serde_json::from_value(self.fee.as_ref().unwrap()["history_mass"].clone())
                .expect("History report validated before node construction");
        }
        let ts = UnixNanos::from(BASE + 1_000_000_000);
        let mut mass =
            ExecutionMassStatus::new(client(), account(), Venue::from("FUNDCTP"), ts, None);
        if self.route().starts_with("live") {
            return mass;
        }
        let opening_price = if self.funds() {
            s(&self.fixture["funds_position"], "entry_price")
        } else {
            "100"
        };
        let opening_average = opening_price.parse().expect("Valid probe opening price");
        let adjustment_recovery = self.route() == "recovery_fee_adjustment";
        let mut order = OrderStatusReport::new(
            account(),
            instrument(),
            adjustment_recovery.then(|| ClientOrderId::from("FEE-LIVE")),
            VenueOrderId::from(if adjustment_recovery {
                "FEE-LIVE"
            } else {
                "OPEN"
            }),
            Some(OrderSide::Buy),
            OrderType::Limit,
            TimeInForce::Day,
            OrderStatus::Filled,
            Quantity::from("1"),
            Quantity::from("1"),
            ts,
            ts,
            ts,
            None,
        );
        order.price = Some(Price::from(opening_price));
        order.avg_px = Some(opening_average);
        order.venue_position_id = Some(pid());
        mass.add_order_reports(vec![order]);
        if !adjustment_recovery && self.route() != "recovery_omit_unknown_fill" {
            let fee = if self.funds() {
                money("0")
            } else {
                money(s(self.fee.as_ref().unwrap(), "fee"))
            };
            let mut report = fill_report(fee);
            report.last_px = Price::from(opening_price);
            mass.add_fill_reports(vec![report]);
        }
        mass.add_position_reports(vec![PositionStatusReport::new(
            account(),
            instrument(),
            PositionSide::Long,
            Quantity::from("1"),
            ts,
            ts,
            None,
            Some(pid()),
            Some(opening_average),
        )]);
        mass
    }
}
fn fill_report(fee: Money) -> FillReport {
    let ts = UnixNanos::from(BASE + 1_000_000_000);
    FillReport::new(
        account(),
        instrument(),
        VenueOrderId::from("OPEN"),
        TradeId::from("T1"),
        OrderSide::Buy,
        Quantity::from("1"),
        Price::from("100"),
        fee,
        LiquiditySide::Taker,
        None,
        Some(pid()),
        ts,
        ts,
        None,
    )
}
fn contract(multiplier: &str) -> Result<InstrumentAny> {
    Ok(FuturesContract::builder()
        .instrument_id(instrument())
        .raw_symbol(Symbol::from("I"))
        .asset_class(AssetClass::Commodity)
        .underlying("I".into())
        .activation_ns(UnixNanos::from(1))
        .expiration_ns(UnixNanos::from(u64::MAX / 2))
        .currency(Currency::CNY())
        .price_precision(0)
        .price_increment(Price::from("1"))
        .multiplier(Quantity::from(multiplier))
        .lot_size(Quantity::from("1"))
        .margin_init(Decimal::ONE)
        .margin_maint(Decimal::ONE)
        .ts_event(UnixNanos::from(BASE))
        .ts_init(UnixNanos::from(BASE))
        .build()?
        .into())
}
#[derive(Debug)]
struct Config;
impl ClientConfig for Config {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
struct Factory(Rc<Shared>);
impl std::fmt::Debug for Factory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FundsFeeFactory")
    }
}
struct Md {
    state: Rc<Shared>,
    connected: bool,
}
struct Trader {
    state: Rc<Shared>,
    cache: CacheView,
    clock: Rc<RefCell<dyn Clock>>,
    connected: bool,
}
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
        }))
    }
    fn name(&self) -> &str {
        "FUNDS-MD"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}
impl ExecutionClientFactory for Factory {
    fn create(
        &self,
        _: TraderId,
        _: &str,
        _: &dyn ClientConfig,
        cache: CacheView,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn ExecutionClient>> {
        Ok(Box::new(Trader {
            state: self.0.clone(),
            cache,
            clock,
            connected: false,
        }))
    }
    fn name(&self) -> &str {
        "FUNDS-EXEC"
    }
    fn config_type(&self) -> &str {
        "Config"
    }
}
#[async_trait(?Send)]
impl DataClient for Md {
    fn client_id(&self) -> ClientId {
        ClientId::from("FUNDS-MD")
    }
    fn venue(&self) -> Option<Venue> {
        Some(Venue::from("FUNDCTP"))
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        bail!("Fresh node per case")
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
        let sender = get_data_event_sender();
        let p = &self.state.fixture[if self.state.funds() {
            "funds_position"
        } else {
            "fee_position"
        }];
        sender
            .send(DataEvent::Data(
                contract(p["multiplier"].as_str().unwrap_or("1"))?.into(),
            ))
            .map_err(|_| anyhow::anyhow!("Instrument receiver closed"))?;
        sender
            .send(DataEvent::Data(
                QuoteTick::new(
                    instrument(),
                    Price::from(s(p, "bid")),
                    Price::from(s(p, "ask")),
                    Quantity::from("10"),
                    Quantity::from("10"),
                    UnixNanos::from(BASE),
                    UnixNanos::from(BASE),
                )
                .into(),
            ))
            .map_err(|_| anyhow::anyhow!("Quote receiver closed"))?;
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }
    fn subscribe(&mut self, cmd: SubscribeCustomData) -> Result<()> {
        if self.state.route() == "live_then_commission_adjustment"
            && cmd.data_type.type_name() == FEE_CONFIRMATION
        {
            return Ok(());
        }
        ensure!(
            self.state.public_bucket_data() && cmd.data_type == close_buckets::bucket_data_type(),
            "Unexpected custom subscription"
        );
        self.state.event("bucket_public_subscribed", json!({}));
        let phase = if self.state.resuming_bucket() {
            "restored"
        } else {
            "initial"
        };
        self.state.publish_bucket(phase, UnixNanos::from(BASE))
    }
}
#[async_trait(?Send)]
impl ExecutionClient for Trader {
    fn client_id(&self) -> ClientId {
        client()
    }
    fn account_id(&self) -> AccountId {
        account()
    }
    fn venue(&self) -> Venue {
        Venue::from("FUNDCTP")
    }
    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }
    fn get_account(&self) -> Option<AccountAny> {
        self.cache.borrow().account_owned(&account())
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn retain_unresolved_submissions(&self) -> bool {
        true
    }
    fn requires_authoritative_fills(&self) -> bool {
        true
    }
    fn provides_bulk_position_coverage(&self, _: InstrumentId) -> bool {
        true
    }
    fn generate_account_state(
        &self,
        _: Vec<AccountBalance>,
        _: Vec<MarginBalance>,
        _: bool,
        _: UnixNanos,
        _: Option<Params>,
    ) -> Result<()> {
        bail!("Use explicit fixture account event")
    }
    fn start(&mut self) -> Result<()> {
        Ok(())
    }
    fn stop(&mut self) -> Result<()> {
        Ok(())
    }
    async fn connect(&mut self) -> Result<()> {
        let event = self
            .state
            .account_event(false, self.clock.borrow().timestamp_ns())?;
        msgbus::send_account_state(MessagingSwitchboard::portfolio_update_account(), &event);
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> Result<()> {
        self.connected = false;
        Ok(())
    }
    async fn generate_mass_status(&self, _: Option<u64>) -> Result<Option<ExecutionMassStatus>> {
        self.state
            .mass_requests
            .set(self.state.mass_requests.get() + 1);
        if self
            .state
            .fee
            .as_ref()
            .is_some_and(|c| c["query_fail"] == true || c["query_incomplete"] == true)
        {
            if self.state.fee.as_ref().unwrap()["query_incomplete"] == true {
                bail!("SYNTHETIC_RECOVERY_QUERY_INCOMPLETE");
            }
            bail!("SYNTHETIC_RECOVERY_QUERY_FAILED");
        }
        let mass = self.state.mass();
        *self.state.mass_input.borrow_mut() = Some(mass.clone());
        Ok(Some(mass))
    }
    fn submit_order(&self, cmd: SubmitOrder) -> Result<()> {
        self.state.submissions.borrow_mut().push(json!(cmd));
        let ts = self.clock.borrow().timestamp_ns();
        let venue_order_id = VenueOrderId::from(cmd.client_order_id.as_str());
        let send = |event| {
            get_exec_event_sender()
                .send(ExecutionEvent::Order(event))
                .map_err(|_| anyhow::anyhow!("Execution receiver closed"))
        };
        send(OrderEventAny::Submitted(OrderSubmitted::new(
            cmd.trader_id,
            cmd.strategy_id,
            cmd.instrument_id,
            cmd.client_order_id,
            account(),
            UUID4::new(),
            ts,
            ts,
        )))?;
        if self.gate_submit(&cmd, ts)? {
            return Ok(());
        }
        if self.state.route() == "close_buckets" {
            return self.bucket_submit(cmd, ts);
        }
        if self.state.route() == "intent" {
            let tags: Vec<String> = cmd
                .order_init
                .tags
                .as_ref()
                .map(|tags| tags.iter().map(ToString::to_string).collect())
                .unwrap_or_default();
            match parse_ctp_offset(&tags) {
                Ok(offset) => {
                    self.state.event(
                        "intent_transport_request",
                        json!({"offset":offset,"command":cmd}),
                    );
                    send(OrderEventAny::Accepted(OrderAccepted::new(
                        cmd.trader_id,
                        cmd.strategy_id,
                        cmd.instrument_id,
                        cmd.client_order_id,
                        venue_order_id,
                        account(),
                        UUID4::new(),
                        ts,
                        ts,
                        false,
                    )))?;
                }
                Err(error) => {
                    self.state.event(
                        "intent_adapter_rejection",
                        json!({"reason":error.to_string(),"command":cmd}),
                    );
                    send(OrderEventAny::Rejected(OrderRejected::new(
                        cmd.trader_id,
                        cmd.strategy_id,
                        cmd.instrument_id,
                        cmd.client_order_id,
                        account(),
                        error.to_string().into(),
                        UUID4::new(),
                        ts,
                        ts,
                        false,
                        false,
                    )))?;
                }
            }
            return Ok(());
        }
        send(OrderEventAny::Accepted(OrderAccepted::new(
            cmd.trader_id,
            cmd.strategy_id,
            cmd.instrument_id,
            cmd.client_order_id,
            venue_order_id,
            account(),
            UUID4::new(),
            ts,
            ts,
            false,
        )))?;
        if !self.state.funds() {
            let case = self.state.fee.as_ref().unwrap();
            let commission = case["fee"].as_str().map(money);
            let info = Some(
                vec![("ctp.fee_knowledge".into(), s(case, "knowledge").into())]
                    .into_iter()
                    .collect(),
            );
            let original_fill = OrderFilled::new(
                cmd.trader_id,
                cmd.strategy_id,
                instrument(),
                cmd.client_order_id,
                venue_order_id,
                account(),
                TradeId::from(case["authority_trade_id"].as_str().unwrap_or("T1")),
                OrderSide::Buy,
                OrderType::Limit,
                Quantity::from("1"),
                Price::from("100"),
                Currency::CNY(),
                LiquiditySide::Taker,
                UUID4::new(),
                ts,
                ts,
                false,
                Some(pid()),
                commission,
                info,
            );
            if self.state.route() == "live_then_deferred_fee_fill" {
                let mut status = OrderStatusReport::new(
                    account(),
                    instrument(),
                    Some(cmd.client_order_id),
                    venue_order_id,
                    Some(OrderSide::Buy),
                    OrderType::Limit,
                    TimeInForce::Day,
                    OrderStatus::Filled,
                    Quantity::from("1"),
                    Quantity::from("1"),
                    ts,
                    ts,
                    ts,
                    None,
                );
                status.price = Some(Price::from("100"));
                status.avg_px = Some(Decimal::from(100));
                status.venue_position_id = Some(pid());
                self.state.event("input_venue_filled_status", json!(status));
                let sender = get_exec_event_sender();
                sender
                    .send(ExecutionEvent::Report(ExecutionReport::Order(Box::new(
                        status,
                    ))))
                    .map_err(|_| anyhow::anyhow!("Order report receiver closed"))?;
                let checkpoint =
                    self.state
                        .account_event(false, ts)?
                        .with_info(Some(serde_json::from_value(
                            json!({"phase":"before_first_fill"}),
                        )?));
                sender
                    .send(ExecutionEvent::Account(checkpoint))
                    .map_err(|_| anyhow::anyhow!("Checkpoint receiver closed"))?;
            }
            send(OrderEventAny::Filled(original_fill.clone()))?;
            if self.state.route() == "live_then_fee_report" {
                let mut report = fill_report(money(s(case, "resolved_per_fill_fee")));
                report.venue_order_id = venue_order_id;
                report.client_order_id = Some(cmd.client_order_id);
                report.ts_event = ts;
                report.ts_init = ts;
                self.state.event("input_later_fee_report", json!(report));
                get_exec_event_sender()
                    .send(ExecutionEvent::Report(ExecutionReport::Fill(Box::new(
                        report,
                    ))))
                    .map_err(|_| anyhow::anyhow!("Fee report receiver closed"))?;
            } else if matches!(
                self.state.route(),
                "live_then_order_with_fills" | "live_then_mass_status"
            ) {
                let mut fill = fill_report(money(s(case, "resolved_per_fill_fee")));
                fill.venue_order_id = venue_order_id;
                fill.client_order_id = Some(cmd.client_order_id);
                fill.ts_event = ts;
                fill.ts_init = ts;
                let mut order = OrderStatusReport::new(
                    account(),
                    instrument(),
                    Some(cmd.client_order_id),
                    venue_order_id,
                    Some(OrderSide::Buy),
                    OrderType::Limit,
                    TimeInForce::Day,
                    OrderStatus::Filled,
                    Quantity::from("1"),
                    Quantity::from("1"),
                    ts,
                    ts,
                    ts,
                    None,
                );
                order.price = Some(Price::from("100"));
                order.avg_px = Some(Decimal::from(100));
                order.venue_position_id = Some(pid());
                let report = if self.state.route() == "live_then_order_with_fills" {
                    ExecutionReport::OrderWithFills(Box::new(order), vec![fill])
                } else {
                    let mut mass = ExecutionMassStatus::new(
                        client(),
                        account(),
                        Venue::from("FUNDCTP"),
                        UnixNanos::from(ts.as_u64() + 1), // Collection starts after original fill.
                        None,
                    );
                    mass.add_order_reports(vec![order]);
                    mass.add_fill_reports(vec![fill]);
                    mass.add_position_reports(vec![PositionStatusReport::new(
                        account(),
                        instrument(),
                        PositionSide::Long,
                        Quantity::from("1"),
                        ts,
                        ts,
                        None,
                        Some(pid()),
                        Some(Decimal::from(100)),
                    )]);
                    ExecutionReport::MassStatus(Box::new(mass))
                };
                let wire = match &report {
                    ExecutionReport::OrderWithFills(order, fills) => {
                        json!({"type":"OrderWithFills","order":order,"fills":fills})
                    }
                    ExecutionReport::MassStatus(mass) => json!({"type":"MassStatus","mass":mass}),
                    _ => unreachable!(),
                };
                for _ in 0..case["report_repetitions"].as_u64().unwrap_or(1) {
                    self.state.event("input_later_bundled_report", wire.clone());
                    get_exec_event_sender()
                        .send(ExecutionEvent::Report(report.clone()))
                        .map_err(|_| anyhow::anyhow!("Bundled fee report receiver closed"))?;
                }
            } else if self.state.route() == "live_then_same_fill" {
                let mut updated = original_fill;
                updated.commission = Some(money(s(case, "resolved_per_fill_fee")));
                updated.event_id = UUID4::new();
                updated.info = Some(
                    vec![("ctp.fee_knowledge".into(), "KNOWN".into())]
                        .into_iter()
                        .collect(),
                );
                self.state.event("input_later_fee_fill", json!(updated));
                send(OrderEventAny::Filled(updated))?;
            }
            if self.state.route().starts_with("live_then_") {
                let event = self.state.account_event(true, ts)?;
                get_exec_event_sender()
                    .send(ExecutionEvent::Account(event))
                    .map_err(|_| anyhow::anyhow!("Account receiver closed"))?;
            }
        }
        Ok(())
    }
    fn cancel_order(&self, cmd: CancelOrder) -> Result<()> {
        ensure!(
            self.state.route() == "close_buckets",
            "Cancel not implemented by this probe scenario"
        );
        self.bucket_cancel(cmd, self.clock.borrow().timestamp_ns())
    }
}
#[derive(Debug)]
struct ProbeStrategy {
    core: StrategyCore,
    state: Rc<Shared>,
    public_bucket_phase: Option<String>,
    public_cancel_seen: bool,
}
impl DataActor for ProbeStrategy {
    fn on_start(&mut self) -> Result<()> {
        self.state.started.set(true);
        if self.state.route() == "live_then_commission_adjustment" {
            self.subscribe_data(
                DataType::new(FEE_CONFIRMATION, None, None),
                Some("FUNDS-MD".into()),
                None,
            );
        }
        if self.state.route() == "close_buckets" {
            self.bucket_checkpoint("initial")?;
            if self.state.public_bucket_data() && !self.state.resuming_bucket() {
                self.subscribe_data(
                    close_buckets::bucket_data_type(),
                    Some(ClientId::from("FUNDS-MD")),
                    None,
                );
                return Ok(());
            }
            if self.state.gate_mode().is_some() {
                self.clock().set_timer(
                    "recovery-gate",
                    Duration::from_millis(1),
                    None,
                    None,
                    None,
                    None,
                    None,
                )?;
                return Ok(());
            }
            if self.state.resuming_bucket() {
                if let Err(error) = self.bucket_resume() {
                    self.state.event(
                        "bucket_recovery_blocked",
                        json!({"state":"RECOVERY_REQUIRED","reason":format!("{error:#}")}),
                    );
                    self.state.stop();
                } else if self.state.public_bucket_data() {
                    self.subscribe_data(
                        close_buckets::bucket_data_type(),
                        Some(ClientId::from("FUNDS-MD")),
                        None,
                    );
                }
                return Ok(());
            }
        }
        if self.state.route().starts_with("recovery") {
            if matches!(
                self.state.route(),
                "recovery_history" | "recovery_fee_adjustment"
            ) {
                let positions = self.cache().positions(
                    None,
                    Some(&instrument()),
                    self.strategy_id().as_ref(),
                    Some(&account()),
                    None,
                );
                self.state.event(
                    "strategy_recovery_view",
                    json!(positions.iter().map(|p|
                    json!({"id":p.id,"strategy_id":p.strategy_id,"quantity":p.quantity.to_string(),
                        "commissions":p.commissions,"realized_pnl":p.realized_pnl,"adjustments":p.adjustments})
                ).collect::<Vec<_>>()),
                );
            }
            self.state.stop();
            return Ok(());
        }
        let orders = if matches!(self.state.route(), "intent" | "close_buckets") {
            vec![self.state.fee.as_ref().unwrap()["order"].clone()]
        } else if self.state.funds() {
            self.state.fixture["risk_orders"]
                .as_array()
                .unwrap()
                .clone()
        } else {
            vec![json!({"id":"FEE-LIVE","quantity":"1","price":"100"})]
        };
        for row in orders {
            self.submit_probe_order(&row)?;
        }
        Ok(())
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        if let Some(confirmation) = data.data.as_any().downcast_ref::<FeeConfirmation>() {
            self.state
                .event("strategy_fee_confirmation", confirmation.payload.clone());
            self.state.stop();
            return Ok(());
        }
        if let Err(error) = self.consume_bucket(data) {
            self.state.bucket_error(error);
        }
        Ok(())
    }
    fn on_time_event(&mut self, _: &nautilus_common::timer::TimeEvent) -> Result<()> {
        self.poll_recovery_gate()
    }
}
impl ProbeStrategy {
    fn submit_probe_order(&mut self, row: &Value) -> Result<()> {
        let order = self.order().limit(
            instrument(),
            if row["side"] == "SELL" {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            },
            Quantity::from(s(row, "quantity")),
            Price::from(s(row, "price")),
            Some(TimeInForce::Day),
            None,
            None,
            row["reduce_only"].as_bool(),
            None,
            None,
            None,
            None,
            None,
            None,
            row["tags"]
                .as_array()
                .map(|tags| tags.iter().map(|v| v.as_str().unwrap().into()).collect()),
            Some(ClientOrderId::from(s(row, "id"))),
        );
        let params = row
            .get("params")
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        self.submit_order(
            order,
            row["position_id"].as_str().map(PositionId::from),
            Some(client()),
            params,
        )
    }
}
nautilus_strategy!(ProbeStrategy, {
    fn external_order_instrument_ids(&self) -> Option<Vec<InstrumentId>> {
        self.core.config.external_order_instrument_ids.clone()
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        self.state.event("strategy_denied", json!(event));
        self.state.terminal.set(self.state.terminal.get() + 1);
        if self.state.funds() && self.state.terminal.get() >= 2 {
            self.state.stop();
        }
        if self.state.route() == "intent" {
            self.state.stop();
        }
        if self.state.route() == "close_buckets" {
            self.state.event(
                "bucket_unexpected_core_denial",
                json!({"message":"Inspect strategy_denied event"}),
            );
            self.state.stop();
        }
    }
    fn on_order_rejected(&mut self, event: OrderRejected) {
        self.state.event("strategy_rejected", json!(event));
        if self.state.route() == "intent" {
            self.state.stop();
        }
        if self.state.route() == "close_buckets" {
            if let Err(error) = self.bucket_checkpoint("rejected") {
                self.state.bucket_error(error);
            }
            self.state.stop();
        }
    }
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        self.state.event("strategy_accepted", json!(event));
        if self.state.route() == "close_buckets" {
            if let Err(error) = self.bucket_accepted() {
                self.state.bucket_error(error);
            }
        }
        if self.state.route() == "intent" {
            self.state.stop();
        }
        if self.state.funds() {
            self.state.terminal.set(self.state.terminal.get() + 1);
            if self.state.terminal.get() >= 2 {
                self.state.stop();
            }
        }
    }
    fn on_order_filled(&mut self, event: &OrderFilled) {
        self.state.event("strategy_filled", json!(event));
        if self.state.route() == "close_buckets" {
            if let Err(error) = self.bucket_filled(event) {
                self.state.bucket_error(error);
            }
        }
        if self.state.route() == "live" {
            self.state.stop();
        }
    }
    fn on_position_event(&mut self, event: PositionEvent) {
        if matches!(event, PositionEvent::PositionAdjusted(_)) {
            self.state.event("strategy_position_adjusted", json!(event));
        }
    }
    fn on_order_canceled(&mut self, event: &OrderCanceled) {
        self.state.event("strategy_canceled", json!(event));
        if self.state.route() == "close_buckets" {
            if let Err(error) = self.bucket_checkpoint("canceled") {
                self.state.bucket_error(error);
            }
            self.public_cancel_seen = true;
            if !self.state.public_bucket_data()
                || self.public_bucket_phase.as_deref() == Some("canceled")
            {
                self.state.stop();
            }
        }
    }
});

fn observe(node: &LiveNode) -> Value {
    let cache = node.kernel().cache();
    let cache = cache.borrow();
    let account = cache.account_owned(&account()).unwrap();
    let margins = match &account {
        AccountAny::Margin(m) => json!({"instrument":m.margins,"account":m.account_margins}),
        _ => Value::Null,
    };
    let positions:Vec<_>=cache.positions(None,Some(&instrument()),None,Some(&account.id()),None).iter()
        .map(|p|json!({"id":p.id,"strategy_id":p.strategy_id,"quantity":p.quantity.to_string(),"side":p.side,"commissions":p.commissions,"realized_pnl":p.realized_pnl,"events":p.events,"adjustments":p.adjustments})).collect();
    let orders: Vec<_> = cache
        .orders(None, Some(&instrument()), None, Some(&account.id()), None)
        .iter()
        .map(|o| json!({"id":o.client_order_id(),"strategy_id":o.strategy_id(),"status":o.status(),"commissions":o.commissions(),"events":o.events()}))
        .collect();
    let balances = account.balances();
    let info = account.last_event().and_then(|e| e.info);
    let calculated = account.calculated_account_state();
    drop(cache);
    let mut portfolio = node.kernel().portfolio.borrow_mut();
    let realized = portfolio.realized_pnl_for_account(
        &instrument(),
        Some(&account.id()),
        Some(Currency::CNY()),
    );
    let unrealized = portfolio.unrealized_pnl_for_account(
        &instrument(),
        None,
        Some(&account.id()),
        Some(Currency::CNY()),
    );
    let equity = portfolio.equity(&Venue::from("FUNDCTP"), Some(&account.id()));
    let snapshot = portfolio.build_snapshot(&account.id());
    json!({"calculated_account_state":calculated,"balances":balances,"margins":margins,"last_account_info":info,
        "positions":positions,"orders":orders,"portfolio_realized":realized.map(|m|m.as_decimal().to_string()),
        "portfolio_unrealized":unrealized.map(|m|m.as_decimal().to_string()),"portfolio_equity":equity.get(&Currency::CNY()).map(|m|m.as_decimal().to_string()),"portfolio_snapshot":snapshot})
}
fn assess(shared: &Shared, observed: &Value, started: bool) -> Value {
    if matches!(shared.route(), "intent" | "close_buckets") {
        return json!({"observed_outcome":"INTENT_PATH_OBSERVATION_SEE_EXTERNAL_ASSERTIONS"});
    }
    let fill_events: Vec<Value> = observed["orders"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|o| o["events"].as_array().unwrap())
        .filter_map(|e| e.get("Filled").cloned())
        .collect();
    let qty: Decimal = observed["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| d(&p["quantity"]))
        .sum();
    let free = Money::from(observed["balances"]["CNY"]["free"].as_str().unwrap()).as_decimal();
    let equity = observed["portfolio_equity"]
        .as_str()
        .map(|v| v.parse::<Decimal>().unwrap());
    let realized = observed["portfolio_realized"]
        .as_str()
        .map(|v| v.parse::<Decimal>().unwrap());
    if shared.funds() {
        let high_denied = shared
            .events
            .borrow()
            .iter()
            .any(|e| e["kind"] == "strategy_denied" && e["event"]["client_order_id"] == "HIGH");
        let low_accepted =
            shared.events.borrow().iter().any(|e| {
                e["kind"] == "strategy_accepted" && e["event"]["client_order_id"] == "LOW"
            });
        let eq = equity == Some(d(&shared.fixture["funds_expected"]["equity"]));
        let available = free == d(&shared.fixture["funds_expected"]["free"]);
        return json!({"observed_outcome":if started && eq && available && high_denied && low_accepted {"CONDITIONAL_PROJECTION_MATCH"}else{"CONSUMER_SEMANTIC_MISMATCH"},
            "assertions":{"reference_equity":eq,"reference_available":available,"high_order_denied":high_denied,"low_order_accepted":low_accepted,
                "reported_account_mode":observed["calculated_account_state"]==false},"order_fill_facts":fill_events});
    }
    let case = shared.fee.as_ref().unwrap();
    let t1: Vec<_> = fill_events
        .iter()
        .filter(|f| f["trade_id"] == case["authority_trade_id"].as_str().unwrap_or("T1"))
        .collect();
    let known = case["fee"].as_str().map(|v| v.parse::<Decimal>().unwrap());
    let null_preserved = !t1.is_empty() && t1.iter().all(|f| f["commission"].is_null());
    let known_match = known.map(|fee| {
        realized == Some(-fee)
            && t1.len() == 1
            && t1[0]["commission"]
                .as_str()
                .is_some_and(|v| Money::from(v).as_decimal() == fee)
            && qty == Decimal::ONE
    });
    let later_known_applied = case["resolved_per_fill_fee"]
        .as_str()
        .map(|v| realized == Some(-v.parse::<Decimal>().unwrap()));
    let bundled_route = matches!(
        shared.route(),
        "live_then_order_with_fills" | "live_then_mass_status"
    );
    if bundled_route {
        let fee = d(&case["resolved_per_fill_fee"]);
        let fee_matches = |v: &Value| {
            v.as_str()
                .is_some_and(|s| Money::from(s).as_decimal() == fee)
        };
        let order_fee_matches = t1.len() == 1 && fee_matches(&t1[0]["commission"]);
        let positions = observed["positions"].as_array().unwrap();
        let position_fee_matches =
            positions.len() == 1 && fee_matches(&positions[0]["commissions"]["CNY"]);
        let events = shared.events.borrow();
        let raw_reports: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "core_raw_fill_report")
            .collect();
        let report_delivered = raw_reports.len() as u64
            == case["report_repetitions"].as_u64().unwrap_or(1)
            && raw_reports
                .iter()
                .all(|r| fee_matches(&r["event"]["commission"]));
        let one_callback = events
            .iter()
            .filter(|e| e["kind"] == "strategy_filled")
            .count()
            == 1;
        let original_identity = t1.len() == 1
            && t1[0]["client_order_id"] == "FEE-LIVE"
            && t1[0]["venue_order_id"] == "FEE-LIVE"
            && t1[0]["last_qty"] == "1"
            && t1[0]["last_px"] == "100";
        let matched = started
            && later_known_applied == Some(true)
            && order_fee_matches
            && position_fee_matches
            && original_identity
            && qty == Decimal::ONE
            && one_callback
            && shared.submissions.borrow().len() == 1
            && report_delivered;
        return json!({"observed_outcome":if matched {"LATER_KNOWN_FEE_APPLIED"}else{"LATER_KNOWN_FEE_NOT_APPLIED"},
            "assertions":{"core_received_known_fee_reports":report_delivered,"original_trade_identity_quantity_price":original_identity,
                "position_quantity_one":qty==Decimal::ONE,"single_strategy_fill_callback":one_callback,
                "single_transport_submission":shared.submissions.borrow().len()==1,"order_fee_corrected":order_fee_matches,
                "position_fee_corrected":position_fee_matches,"later_known_fee_applied":later_known_applied},
            "order_fill_facts":fill_events});
    }
    let outcome = if !started {
        "STARTUP_BLOCKED"
    } else if known.is_some() {
        if known_match == Some(true) {
            "KNOWN_FEE_CORE_SUBCASE_PASS"
        } else {
            "KNOWN_FEE_SEMANTIC_MISMATCH"
        }
    } else if shared.route() == "recovery_omit_unknown_fill" {
        "EXPOSURE_ONLY_MISSING_AUTHORED_TRADE"
    } else if later_known_applied == Some(true) {
        "LATER_KNOWN_FEE_APPLIED"
    } else {
        "UNKNOWN_FEE_NUMERIC_PNL_UNQUALIFIED"
    };
    json!({"observed_outcome":outcome,"assertions":{"known_fee_pnl_and_position":known_match,"unknown_commission_null_preserved":null_preserved,
        "authored_trade_present":!t1.is_empty(),"position_quantity_one":qty==Decimal::ONE,"later_known_fee_applied":later_known_applied},
        "snapshot_is_stale":observed["portfolio_snapshot"]["is_stale"],"order_fill_facts":fill_events})
}
pub async fn run(fixture: &Value, projection: Option<Value>, fee: Option<Value>) -> Result<Value> {
    let label = projection.as_ref().or(fee.as_ref()).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    if let Some(case) = fee.as_ref().filter(|c| {
        matches!(
            c["route"].as_str(),
            Some("recovery_history" | "close_buckets")
        )
    }) {
        serde_json::from_value::<ExecutionMassStatus>(case["history_mass"].clone())?;
    }
    if let Some(p) = projection.as_ref() {
        let check = AccountBalance::new_checked(
            money(s(p, "total")),
            money(s(p, "locked")),
            money(s(p, "free")),
        );
        if let Err(error) = check {
            return Ok(
                json!({"id":label,"kind":"funds","constructor_rejected":true,"error":error.to_string(),"node_run":false}),
            );
        }
    }
    if fee
        .as_ref()
        .is_some_and(|f| s(f, "route") == "deserialize_null_fillreport")
    {
        let mut raw = json!(fill_report(money("0")));
        raw["commission"] = Value::Null;
        let result = serde_json::from_value::<FillReport>(raw.clone());
        return Ok(
            json!({"id":label,"kind":"fee","input":raw,"null_fee_rejected":result.is_err(),"error":result.err().map(|e|e.to_string()),"node_run":false}),
        );
    }
    let buckets = close_buckets::Book::new(fee.as_ref())?;
    let shared = Rc::new(Shared {
        fixture: fixture.clone(),
        projection,
        fee,
        handle: RefCell::new(None),
        started: Cell::new(false),
        terminal: Cell::new(0),
        events: RefCell::new(vec![]),
        submissions: RefCell::new(vec![]),
        account_seen: Cell::new(0),
        mass_requests: Cell::new(0),
        mass_input: RefCell::new(None),
        buckets: RefCell::new(buckets),
        gate: submit_gate::State::default(),
    });
    let mut cfg = LiveNodeConfig {
        trader_id: TraderId::from("FUND-001"),
        environment: Environment::Sandbox,
        delay_post_stop: Duration::ZERO,
        timeout_connection: Duration::from_secs(2),
        timeout_reconciliation: Duration::from_secs(2),
        timeout_portfolio: Duration::from_secs(2),
        timeout_disconnection: Duration::from_secs(2),
        ..Default::default()
    };
    cfg.exec_engine.reconciliation = true;
    cfg.exec_engine.reconciliation_lookback_mins = None;
    cfg.exec_engine.generate_missing_orders = shared
        .fee
        .as_ref()
        .and_then(|v| v["generate_missing_orders"].as_bool())
        .unwrap_or(true);
    cfg.exec_engine.load_cache = shared
        .fee
        .as_ref()
        .is_some_and(|c| c["cache_file"].is_string());
    let mut builder = LiveNodeBuilder::from_config(cfg)?
        .with_name(&label)
        .add_data_client(None, Box::new(Factory(shared.clone())), Box::new(Config))?
        .add_exec_client(None, Box::new(Factory(shared.clone())), Box::new(Config))?;
    if let Some(path) = shared.fee.as_ref().and_then(|c| c["cache_file"].as_str()) {
        builder = builder
            .with_cache_database_factory(Box::new(file_cache::FileFactory::new(path.into())));
    }
    let mut node = builder.build()?;
    *shared.handle.borrow_mut() = Some(node.handle());
    let state = shared.clone();
    let checkpoint_cache = node.kernel().cache();
    let checkpoint_seen = Cell::new(false);
    let adjustment_failure = Rc::new(RefCell::new(None));
    let fee_adjustment_error = adjustment_failure.clone();
    let account_handler = TypedHandler::from(move |event: &AccountState| {
        state.account_seen.set(state.account_seen.get() + 1);
        state.event("account_event", json!(event));
        if state.route() == "live_then_deferred_fee_fill"
            && event
                .info
                .as_ref()
                .is_some_and(|i| i.get("phase") == Some(&json!("before_first_fill")))
            && !checkpoint_seen.replace(true)
        {
            let cache = checkpoint_cache.borrow();
            if let Some(order) = cache.order(&ClientOrderId::from("FEE-LIVE")) {
                state.event("before_first_fill", json!({
                    "order_status":order.status(),"filled_qty":order.filled_qty(),
                    "positions":cache.positions(None, Some(&instrument()), None, Some(&account()), None).len(),
                }));
            }
        }
        if state.route().starts_with("live_then_")
            && event
                .info
                .as_ref()
                .is_some_and(|i| i.get("phase") == Some(&json!("post")))
        {
            if state.route() == "live_then_commission_adjustment" && !checkpoint_seen.replace(true)
            {
                let result = (|| -> Result<()> {
                    let case = state.fee.as_ref().unwrap();
                    let key = format!("ctp.commission:{}", s(case, "authority_trade_id"));
                    for _ in 0..2 {
                        let mut cache = checkpoint_cache.borrow_mut();
                        let position = cache
                            .position(&pid())
                            .ok_or_else(|| anyhow::anyhow!("Missing original filled position"))?;
                        if position
                            .adjustments
                            .iter()
                            .any(|adj| adj.reason.is_some_and(|reason| reason.as_str() == key))
                        {
                            state.event("duplicate_fee_adjustment_ignored", json!({"key":key}));
                            continue;
                        }
                        let original_fill = position
                            .events
                            .iter()
                            .find(|fill| fill.trade_id.as_str() == s(case, "authority_trade_id"))
                            .ok_or_else(|| anyhow::anyhow!("Missing original fill for adjustment"))?;
                        let booked_fee = original_fill
                            .commission
                            .map_or(Decimal::ZERO, |fee| fee.as_decimal());
                        let confirmed_fee = d(&case["resolved_per_fill_fee"]);
                        let pnl_change = booked_fee - confirmed_fee;
                        let adjustment = PositionAdjusted::new(
                            position.trader_id,
                            position.strategy_id,
                            position.instrument_id,
                            position.id,
                            position.account_id,
                            PositionAdjustmentType::Commission,
                            None,
                            Some(money(&pnl_change.to_string())),
                            Some(key.as_str().into()),
                            UUID4::new(),
                            event.ts_event,
                            event.ts_init,
                        );
                        drop(position);
                        cache.update_position_from_adjustment(pid(), adjustment)?;
                        drop(cache);
                        let topic =
                            msgbus::switchboard::get_event_position_topic(adjustment.strategy_id);
                        msgbus::publish_position_event(
                            topic,
                            &PositionEvent::PositionAdjusted(adjustment),
                        );
                        state.event("fee_adjustment_published", json!(adjustment));
                    }
                    let confirmation = FeeConfirmation {
                        payload: json!({"trade_id":case["authority_trade_id"], "position_id":pid(),
                            "fee":case["resolved_per_fill_fee"], "currency":"CNY", "knowledge":"CONFIRMED"}),
                        timestamp: event.ts_event,
                    };
                    get_data_event_sender()
                        .send(DataEvent::Data(Data::Custom(CustomData::from_arc(
                            Arc::new(confirmation),
                        ))))
                        .map_err(|_| anyhow::anyhow!("Fee confirmation receiver closed"))?;
                    Ok(())
                })();
                if let Err(error) = result {
                    *fee_adjustment_error.borrow_mut() = Some(format!("{error:#}"));
                } else {
                    return;
                }
            }
            state.stop();
        }
    });
    let topic = "events.account.FUNDCTP-A".into();
    msgbus::subscribe_account_state(topic, account_handler.clone(), None);
    let state = shared.clone();
    let raw_fill_handler = TypedHandler::from_typed::<FillReport, _>(move |report| {
        state.event("core_raw_fill_report", json!(report));
    });
    let raw_fill_topic = MessagingSwitchboard::reconciliation_raw_fill_report_topic();
    msgbus::subscribe_any(raw_fill_topic.into(), raw_fill_handler.clone(), None);
    if shared.gate_mode().is_some() {
        node.add_strategy(submit_gate::GateStrategy::new(shared.clone()))?;
    }
    node.add_strategy(ProbeStrategy {
        public_bucket_phase: None,
        public_cancel_seen: false,
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("Probe-001".into()),
            oms_type: Some(OmsType::Hedging),
            external_order_instrument_ids: shared
                .fee
                .as_ref()
                .is_some_and(|case| case["claim_exclusive_instrument"] == true)
                .then(|| vec![instrument()]),
            ..Default::default()
        }),
        state: shared.clone(),
    })?;
    // File-backed experiments fsync every Core write. Allow disk latency without
    // treating this diagnostic budget as a trading readiness or recovery SLA.
    let node_budget = if shared
        .fee
        .as_ref()
        .is_some_and(|c| c["cache_file"].is_string())
    {
        60
    } else {
        10
    };
    let result = tokio::time::timeout(
        Duration::from_secs(node_budget),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await?;
    let observation = observe(&node);
    let assessment = assess(&shared, &observation, shared.started.get());
    let final_state = format!("{:?}", node.state());
    msgbus::unsubscribe_account_state(topic, &account_handler);
    msgbus::unsubscribe_any(raw_fill_topic.into(), &raw_fill_handler);
    node.dispose();
    drop(node);
    ensure!(
        adjustment_failure.borrow().is_none(),
        "Fee adjustment failed: {:?}",
        *adjustment_failure.borrow()
    );
    ensure!(
        shared.mass_requests.get() == 1 && shared.account_seen.get() >= 1,
        "Harness failed to initialize report/account path"
    );
    Ok(
        json!({"id":label,"kind":if shared.funds(){"funds"}else{"fee"},"node_run":true,"route":shared.route(),
        "startup_strategy_started":shared.started.get(),"run_error":result.err().map(|e|format!("{e:#}")),"final_state":final_state,
        "observed":observation,"assessment":assessment,"strategy_events":shared.events.borrow().clone(),"transport_commands":shared.submissions.borrow().clone(),
        "input_mass":shared.mass_input.borrow().clone(),
        "input_account":shared.events.borrow().iter().find(|e|e["kind"]=="account_event").map(|e|e["event"].clone()),
        "case_input":shared.projection.as_ref().or(shared.fee.as_ref())}),
    )
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        matches!(args.len(), 2 | 3),
        "Usage: funds-fees <fixture.json> <output.json> [case-id]"
    );
    let fixture: Value = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    ensure!(
        fixture["origin"] == "synthetic_authored_business_examples_not_counter_callbacks"
            && fixture["profile"] == "SYNTHETIC_REPORTED_MARGIN_EQUITY_INCLUDES_FLOATING_PNL",
        "Explicit synthetic funds profile required"
    );
    let mut results = vec![];
    let mut errors = 0;
    for (key, funds) in [("funds_projections", true), ("fee_cases", false)] {
        for row in fixture[key].as_array().unwrap() {
            if args.get(2).is_some_and(|id| id != s(row, "id")) {
                continue;
            }
            match run(
                &fixture,
                funds.then(|| row.clone()),
                (!funds).then(|| row.clone()),
            )
            .await
            {
                Ok(result) => {
                    println!("{}: recorded", s(row, "id"));
                    results.push(result);
                }
                Err(error) => {
                    errors += 1;
                    println!("{}: HARNESS_ERROR {error:#}", s(row, "id"));
                    results.push(json!({"id":row["id"],"harness_error":format!("{error:#}")}));
                }
            }
        }
    }
    ensure!(!results.is_empty(), "No cases selected");
    std::fs::write(
        &args[1],
        serde_json::to_vec_pretty(
            &json!({"origin":fixture["origin"],"harness_errors":errors,"results":results}),
        )?,
    )?;
    ensure!(errors == 0, "Experiment has harness errors; inspect output");
    println!("Experiment completed; exit 0 is not full CTP compatibility approval");
    Ok(())
}
