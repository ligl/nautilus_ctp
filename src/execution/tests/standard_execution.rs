//! Real Nautilus LiveNode with the compiled local CTP SDK fixture.
//! No alternative OMS, independent identity files, or public test commands.
use std::path::PathBuf;
use nautilus_common::{actor::{DataActor, DataActorNative}, clock::Clock, enums::Environment,
    factories::{ClientConfig, ExecutionClientFactory}, messages::DataEvent,
    msgbus::{self, TypedHandler}};
use nautilus_live::{config::LiveExecutionEngineConfig, node::{LiveNode, LiveNodeHandle, NodeRunMode},
    runner::AsyncRunner};
use nautilus_model::{accounts::Account, data::{CustomData, Data}, enums::{PositionSide, TimeInForce},
    events::{AccountState, OrderAccepted, OrderCanceled, OrderCancelDenied, OrderCancelRejected, OrderDenied, OrderFilled, OrderModifyDenied, OrderRejected, OrderSubmitted},
    identifiers::{ClientOrderId, PositionId, TradeId}, orders::Order, types::{Money, Price}};
use nautilus_trading::{nautilus_strategy, strategy::{Strategy, StrategyConfig, StrategyCore}};
use super::*;
use crate::{config::CtpAuthentication, close::{CloseAvailability, ClosePriority, Offset, allocate_close, plan_position_close}};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the compiled local SDK fixture, no broker access"]
async fn native_periodic_canceled_fill_recovery() -> Result<()> {
    use std::cell::Cell;

    use nautilus_common::logging::logger::LoggerConfig;
    use nautilus_core::UUID4;
    use nautilus_model::{
        events::{OrderEventAny, PositionEvent},
        identifiers::StrategyId,
        orders::{LimitOrder, OrderAny},
    };

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "Isolated fixture required");
    let mode = std::env::var("CTP_FIXTURE_RUNTIME_CANCELED_FILL")?;
    let opposing = match mode.as_str() {
        "periodic" => OrderSide::Buy,
        "periodic-gross" | "periodic-zero" => OrderSide::Sell,
        _ => bail!("Periodic canceled fill fixture required"),
    };
    let closes = mode == "periodic-zero";
    let opened_marker = if closes {
        let marker = PathBuf::from(std::env::var("CTP_FIXTURE_PERIODIC_OPENED")?);
        ensure!(!marker.exists(), "Periodic fixture marker must start absent");
        Some(marker)
    } else { None };
    let day = std::env::var("CTP_FIXTURE_LOGIN_DAY")?;
    let instrument = commands::tests::contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let strategy = StrategyId::from("FIXTURE-001");
    let account = AccountId::from("CTP-TEST");
    let client = ClientId::from("CTP");
    let config = CtpExecutionClientConfig {
        trader: CtpTraderConfig {
            front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
            credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
            authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
        },
        exchanges: vec![CtpExchange::Shfe], account_id: account,
        investor_id: "investor".into(), native_account_id: "funds".into(),
        connect_timeout: Duration::from_secs(20), rate_instruments: vec![id], close_priority: None, account_refresh_interval: None,
    };
    let routing = config.routing();
    let mut node = LiveNode::builder(trader, Environment::Sandbox)?
        .with_logging(LoggerConfig::from_spec("stdout=Warn;is_colored=false")?)
        .with_delay_post_stop_secs(0)
        .with_timeout_reconciliation_secs(15)
        .with_exec_engine_config(LiveExecutionEngineConfig {
            reconciliation: true,
            generate_missing_orders: false,
            position_check_interval_secs: Some(1.0),
            position_check_lookback_mins: 1,
            position_check_threshold_ms: 0,
            // Schedule the first periodic check after its full lookback is
            // inside the observed session. The fixture waits for that query.
            reconciliation_startup_delay_secs: 61.0,
            ..Default::default()
        })
        .add_exec_client_with_routing(Some("CTP".into()),
            Box::new(crate::factories::CtpExecutionClientFactory), Box::new(config), routing)?
        .build()?;
    let mut orders = vec![
        ("O-PERIODIC-PARTIAL", "123", "73", OrderSide::Buy, 2, OrderStatus::Canceled, false),
        ("O-PERIODIC-FULL", "124", "74", opposing, 1, OrderStatus::Filled, false),
    ];
    if closes {
        orders.extend([
            ("O-PERIODIC-CLOSE-LONG", "125", "75", OrderSide::Sell, 1, OrderStatus::Filled, true),
            ("O-PERIODIC-CLOSE-SHORT", "126", "76", OrderSide::Buy, 1, OrderStatus::Filled, true),
        ]);
    }
    let at = native_facts::event_time(&day, "00:00:00")?;
    let cache = node.kernel().cache();
    {
        let mut cache = cache.borrow_mut();
        cache.add_instrument(instrument)?;
        for &(owner, native_venue, _, side, quantity, _, close) in &orders {
            let owner = ClientOrderId::from(owner);
            let venue = native_facts::order_id(id, &day, native_venue)?;
            let offset = if close { "ctp.offset=CLOSE_TODAY" } else { "ctp.offset=OPEN" };
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, strategy, id, owner, side, Quantity::from(quantity), Price::from("3100"),
                TimeInForce::Day, None, false, close, false, None, None, None, None, None, None,
                None, None, None, None, Some(vec![offset.into()]), UUID4::new(), at,
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, id, owner, account, UUID4::new(), at, at, None,
            )))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, id, owner, venue, account, UUID4::new(), at, at, false, None,
            )))?;
            order.apply(OrderEventAny::Canceled(OrderCanceled::new(
                trader, strategy, id, owner, UUID4::new(), at, at, false, Some(venue), Some(account), None, None,
            )))?;
            cache.add_order(order, None, Some(client), false)?;
        }
        cache.build_index();
    }
    let handle = node.handle();
    let position_events = Rc::new(Cell::new(0));
    let handler = {
        let position_events = position_events.clone();
        TypedHandler::from(move |event: &PositionEvent| {
            assert_eq!((event.instrument_id(), event.account_id()), (id, account));
            let count = position_events.get() + 1;
            if count <= 2 {
                assert!(matches!(event, PositionEvent::PositionOpened(_) | PositionEvent::PositionChanged(_)));
            } else {
                assert!(closes && matches!(event, PositionEvent::PositionClosed(_)));
            }
            position_events.set(count);
            match (count, &opened_marker) {
                (2, Some(marker)) => std::fs::write(marker, b"both openings applied").expect("Signal fixture after openings"),
                (2, None) | (4, Some(_)) => handle.stop(),
                _ => {}
            }
        })
    };
    let topic = "events.position.FIXTURE-001";
    msgbus::subscribe_position_events(topic.into(), handler.clone(), None);
    let run = tokio::time::timeout(Duration::from_secs(100), node.run_with_mode(NodeRunMode::Hosted)).await;
    msgbus::unsubscribe_position_events(topic.into(), &handler);
    run.context("Periodic reconciliation did not apply all expected fills")??;
    assert_eq!(position_events.get(), orders.len());
    let open_fee = Money::from_decimal_exact("3.1062".parse()?, Currency::CNY())?;
    let close_fee = Money::from_decimal_exact("3.1372".parse()?, Currency::CNY())?;
    {
        let cache = cache.borrow();
        let mut expected_trades = std::collections::HashMap::new();
        for (owner, venue, native_trade, side, _, status, close) in orders {
            let owner = ClientOrderId::from(owner);
            let order = cache.order(&owner).context("Missing reconciled order")?;
            assert_eq!(order.venue_order_id(), Some(native_facts::order_id(id, &day, venue)?));
            assert_eq!(order.order_side(), side);
            assert_eq!((order.status(), order.filled_qty()), (status, Quantity::from(1)));
            let trade = TradeId::new_checked(format!("{id}:{day}:{native_trade}"))?;
            let fee = if close { close_fee } else { open_fee };
            assert_eq!(order.trade_ids(), vec![&trade]);
            assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
            let [OrderEventAny::Filled(fill)] = &order.events()[4..] else {
                bail!("Expected one event after the original cancellation of {owner}");
            };
            assert!(fill.reconciliation);
            assert_eq!(fill.commission, Some(fee));
            assert!(expected_trades.insert(trade, fee).is_none());
        }
        let open = cache.positions_open_refs(None, None, None, None, None);
        let quantity = |side| open.iter().filter(|position| position.side == side)
            .map(|position| position.quantity.as_decimal()).sum::<Decimal>();
        let positions = if closes {
            assert!(open.is_empty());
            let closed = cache.positions_closed_refs(None, None, None, None, None);
            assert_eq!(closed.len(), 2);
            for position in &closed {
                let [opening, closing] = position.events.as_slice() else { bail!("Expected one opening and one closing fill"); };
                assert_ne!(opening.order_side, closing.order_side);
                assert_eq!((opening.commission, closing.commission), (Some(open_fee), Some(close_fee)));
            }
            closed
        } else {
            let expected = if opposing == OrderSide::Sell { (Decimal::ONE, Decimal::ONE) }
                else { (Decimal::from(2), Decimal::ZERO) };
            assert_eq!((quantity(PositionSide::Long), quantity(PositionSide::Short)), expected);
            open
        };
        for fill in positions.iter().flat_map(|position| &position.events) {
            let fee = expected_trades.remove(&fill.trade_id).context("Unexpected or repeated position fill")?;
            assert_eq!(fill.commission, Some(fee));
        }
        assert!(expected_trades.is_empty());
    }
    node.dispose();
    println!("LiveNode {mode} canceled fill recovery: PASS");
    Ok(())
}

#[derive(Debug)]
struct FixtureFactory;

impl ExecutionClientFactory for FixtureFactory {
    fn create(&self, trader: TraderId, name: &str, config: &dyn ClientConfig, cache: CacheView,
        _: Rc<RefCell<dyn Clock>>) -> Result<Box<dyn ExecutionClient>> {
        let config = config.as_any().downcast_ref::<CtpExecutionClientConfig>().context("CTP fixture config")?;
        ensure!(config.trader.front.library.is_absolute()
            && config.trader.front.library.file_name().is_some_and(|name| name == "fixture-trader.so")
            && !config.trader.front.production_mode
            && config.trader.front.addresses == ["tcp://127.0.0.1:1"],
            "Isolated fixture required");
        let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
        let fee_mode = std::env::var("CTP_FIXTURE_FEE_MODE").unwrap_or_default();
        let mut client = CtpExecutionClient::new(trader, ClientId::new_checked(name)?, cache, config.clone())?;
        client.native_send_enabled = true;
        // Historical wire fixtures provide synthetic rate facts, never a fee
        // oracle or a special production arithmetic/time-admission policy.
        if !matches!(fee_mode.as_str(), "rates" | "rates-missing" | "settlement-rates") {
            let day = if scenario == "r4-rollover" { "20261202" } else { "20261201" };
            let time = if fee_mode == "unknown" { "09:00:02" } else { "08:59:59" };
            let (open, close) = if fee_mode == "settlement-cents" {
                (Decimal::new(311, 2), Decimal::new(314, 2))
            } else { (Decimal::from(2), Decimal::from(3)) };
            let id = if lifecycle_tif(&scenario).is_some() || scenario.starts_with("e5-market-") || working_close_recovery(&scenario) || scenario.starts_with("e7-netting-gross-") || scenario.starts_with("e8-release-") || scenario.starts_with("e9-external-close-") {
                let symbol = std::env::var("CTP_FIXTURE_FEE_SYMBOL").unwrap_or_else(|_| "rb2701".into());
                crate::common::enums::future_id(config.exchanges[0], symbol.trim_end_matches(|c: char| c.is_ascii_digit()), 2027, 1)?
            } else { "rb2701-XSGE.CTP".parse()? };
            let observed = native_facts::event_time(day, time)?.as_u64();
            let mut rates = crate::ctp_api::CommissionRateObservations::fixture_by_volume(day, id, observed, open, close);
            if scenario == "e5-list-mixed" {
                rates.fixture_add_by_volume(commands::tests::market_contract(CtpExchange::Dce).id(), observed, open, close);
            }
            client.fixture_rates = Some(rates);
        }
        Ok(Box::new(client))
    }
    fn name(&self) -> &str { "CTP" }
    fn config_type(&self) -> &str { "CtpExecutionClientConfig" }
    fn requires_order_retention_on_command_timeout(&self) -> bool { true }
}

#[derive(Debug)]
struct FixtureStrategy {
    core: StrategyCore,
    core_cache: Rc<RefCell<nautilus_common::cache::Cache>>,
    handle: LiveNodeHandle,
    scenario: String,
    fee_mode: String,
    instrument_id: nautilus_model::identifiers::InstrumentId,
    opening_position: Rc<RefCell<Option<PositionId>>>,
    terminal: Rc<RefCell<Option<OrderStatus>>>,
    availability_close_sent: bool,
    rejected_cancel: Option<nautilus_core::UUID4>,
    local_denials: usize,
}

fn position_lifecycle(scenario: &str) -> bool {
    matches!(scenario, "e6-hedging" | "e6-netting" | "e6-hedging-implicit" | "e6-hedging-implicit-list")
}

fn working_close_recovery(scenario: &str) -> bool {
    matches!(scenario, "r3-close-working" | "e6-hedging-recovery" | "e6-netting-recovery")
}

fn fixture_oms(scenario: &str) -> OmsType {
    if scenario.starts_with("e6-netting") || scenario.starts_with("e7-netting-gross-") || (scenario.starts_with("e9-external-close-") && !scenario.starts_with("e9-external-close-hedging")) { OmsType::Netting } else { OmsType::Hedging }
}

fn lifecycle_tif(scenario: &str) -> Option<TimeInForce> {
    match scenario {
        "e4-limit-day" | "e6-hedging" | "e6-netting" | "e6-hedging-implicit" | "e6-hedging-implicit-list" => Some(TimeInForce::Day),
        "e4-limit-ioc" | "e5-market-ioc" | "e5-market-one" | "e5-market-five"
        | "e5-list" | "e5-list-open" | "e5-list-reject" | "e5-list-mixed" | "e5-market-ioc-no-quote" => Some(TimeInForce::Ioc),
        "e4-limit-fok" | "e5-market-fok" => Some(TimeInForce::Fok),
        _ => None,
    }
}

fn immediate_limit_scenario(scenario: &str) -> Option<(TimeInForce, u64)> {
    match scenario {
        "e3-ioc-full" => Some((TimeInForce::Ioc, 2)),
        "e3-ioc-partial" => Some((TimeInForce::Ioc, 1)),
        "e3-ioc-empty" => Some((TimeInForce::Ioc, 0)),
        "e3-fok-full" => Some((TimeInForce::Fok, 2)),
        "e3-fok-empty" | "e5-market-fok-empty" => Some((TimeInForce::Fok, 0)),
        "e5-market-ioc-partial" | "e5-market-five-partial" => Some((TimeInForce::Ioc, 1)),
        "e5-market-ioc-empty" | "e5-market-one-empty" => Some((TimeInForce::Ioc, 0)),
        _ => None,
    }
}

impl FixtureStrategy {
    fn lifecycle_order(&self, name: &str, side: OrderSide, qty: u64,
        reduce_only: bool, tif: TimeInForce) -> nautilus_model::orders::OrderAny {
        if self.scenario.starts_with("e5-market-") && name != "O-CANCEL" {
            let tags = if self.scenario.starts_with("e5-market-one") {
                Some(vec!["ctp.market_depth=1".into()])
            } else if self.scenario.starts_with("e5-market-five") {
                Some(vec!["ctp.market_depth=5".into()])
            } else { None };
            self.order().market()
                .instrument_id(self.instrument_id).order_side(side).quantity(Quantity::from(qty))
                .time_in_force(tif).reduce_only(reduce_only).maybe_tags(tags)
                .client_order_id(ClientOrderId::from(name)).call()
        } else {
            self.order().limit()
                .instrument_id(self.instrument_id).order_side(side).quantity(Quantity::from(qty))
                .price(Price::from("3100")).time_in_force(tif).reduce_only(reduce_only)
                .client_order_id(ClientOrderId::from(name)).call()
        }
    }

    fn submit_lifecycle_order(&mut self, name: &str, side: OrderSide, qty: u64,
        position: Option<PositionId>, reduce_only: bool) -> Result<()> {
        let tif = if name == "O-CANCEL" { TimeInForce::Day } else {
            lifecycle_tif(&self.scenario).context("Missing fixture TIF")?
        };
        let order = self.lifecycle_order(name, side, qty, reduce_only, tif);
        let position = if fixture_oms(&self.scenario) == OmsType::Netting { None } else { position };
        self.submit_order(order, position, None, None)
    }

    fn submit(&mut self, position: Option<PositionId>) -> Result<()> {
        let opening = position.is_none();
        let retry = opening && (self.opening_position.borrow().is_some()
            || (matches!(self.scenario.as_str(), "commission-empty" | "r3-unconfirmed")
                && self.cache().order(&ClientOrderId::from("O-OPEN")).is_some()));
        let immediate = immediate_limit_scenario(&self.scenario);
        let order = self.order().limit()
            .instrument_id("rb2701-XSGE.CTP".parse()?)
            .order_side(if opening { OrderSide::Buy } else { OrderSide::Sell })
            .quantity(Quantity::from(if self.scenario == "r1-partial" || immediate.is_some() { 2 } else { 1 }))
            .price(Price::from("3100")).time_in_force(immediate.map_or(TimeInForce::Day, |(tif, _)| tif))
            .reduce_only(!opening)
            .maybe_tags(if (opening && matches!(self.scenario.as_str(), "r1-partial" | "r3-seed"))
                || (!opening && matches!(self.scenario.as_str(), "r1-fill" | "r4-rollover")) {
                None // Standard Nautilus order, with no CTP-specific tag.
            } else {
                Some(vec![if opening { "ctp.offset=OPEN".into() }
                    else if self.scenario == "r2-close-yesterday-empty" { "ctp.offset=CLOSE_YESTERDAY".into() }
                    else { "ctp.offset=CLOSE_TODAY".into() }])
            })
            .client_order_id(ClientOrderId::from(if retry { "O-RETRY" } else if opening { "O-OPEN" } else { "O-CLOSE" }))
            .call();
        self.submit_order(order, position, None, None)
    }
    // Core execution and DataEngine events have different queues. Consume
    // only after both the actual Core position and the native view exist.
    fn advance_availability(&mut self) -> Result<()> {
        if !matches!(self.scenario.as_str(), "r2-availability" | "r3-physical-refresh") { return Ok(()); }
        let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse()?);
        let Some(data) = self.cache().custom_data(&data_type) else { return Ok(()) };
        let view = data.data.as_any().downcast_ref::<CloseAvailability>()
            .context("Unexpected native close data type")?;
        assert_eq!(view.account_id, AccountId::from("CTP-TEST"));
        assert_eq!(view.instrument_id, "rb2701-XSGE.CTP".parse::<nautilus_model::identifiers::InstrumentId>().unwrap());
        assert_eq!(view.trading_day, "20261201");
        let instrument = "rb2701-XSGE.CTP".parse()?;
        let Some((today, yesterday)) = view.available(instrument, PositionSide::Long)?
            else { return Ok(()) };
        let position_id = *self.opening_position.borrow();
        let Some(position_id) = position_id else { return Ok(()) };
        if !self.availability_close_sent && today == Quantity::from(1) {
            assert_eq!(yesterday, Quantity::from(0));
            let legs = allocate_close(Quantity::from(1), Quantity::from(1),
                Some((today, yesterday)), ClosePriority::TodayFirst)?;
            assert_eq!(legs, vec![(Offset::CloseToday, Quantity::from(1))]);
            self.availability_close_sent = true;
            let order = self.order().limit()
                .instrument_id(instrument).order_side(OrderSide::Sell).quantity(legs[0].1)
                .price(Price::from("3100")).time_in_force(TimeInForce::Day).reduce_only(true)
                .tags(vec!["ctp.offset=CLOSE_TODAY".into()])
                .client_order_id(ClientOrderId::from("O-CLOSE")).call();
            // This is the normal Strategy OrderList entry: Core creates
            // list identity and owns the independently submitted close.
            self.submit_order_list(vec![order], Some(position_id), None, None)?;
        }
        if self.availability_close_sent && *self.terminal.borrow() == Some(OrderStatus::Filled) {
            let rows = view.inventory.as_ref().context("Missing native inventory")?;
            let row = rows.iter().find(|row| row.instrument_id == instrument
                && row.side == PositionSide::Long).context("Missing long inventory")?;
            let (today_bucket, _) = row.dated_buckets()?;
            if today_bucket.quantity == Quantity::from(0) {
                assert_eq!(today_bucket.reserved, Quantity::from(0));
                assert_eq!(today, Quantity::from(0));
                assert_eq!(yesterday, Quantity::from(0));
                println!("Strategy observed Core-cached native close availability and flat inventory");
                self.handle.stop();
            }
        }
        Ok(())
    }

    // Two independent standard orders through the locked Core RiskEngine.
    fn advance_split_close(&mut self) -> Result<()> {
        let instrument = "rb2701-XSGE.CTP".parse()?;
        let account = AccountId::from("CTP-TEST");
        let position_id = (*self.opening_position.borrow()).context("Missing split position")?;
        let data_type = CloseAvailability::data_type(account, instrument);
        let legs = {
            let cache = DataActorNative::cache_ref(self);
            let Some(data) = cache.custom_data(&data_type) else { return Ok(()) };
            let view = data.data.as_any().downcast_ref::<CloseAvailability>()
                .context("Unexpected split close data")?;
            if self.availability_close_sent {
                let filled = ["O-CLOSE-TODAY", "O-CLOSE-YESTERDAY"].iter().all(|name|
                    cache.order(&ClientOrderId::from(*name)).is_some_and(|order| order.status() == OrderStatus::Filled));
                if filled && view.inventory.as_ref().is_some_and(|rows| rows.iter().all(|row|
                    row.dated_buckets().is_ok_and(|(today, yesterday)|
                        today.quantity.is_zero() && today.reserved.is_zero()
                        && yesterday.quantity.is_zero() && yesterday.reserved.is_zero()))) {
                    assert!(cache.position(&position_id).unwrap().is_closed());
                    self.terminal.replace(Some(OrderStatus::Filled));
                    println!("Strategy observed two independent reducing closes and flat inventory");
                    self.handle.stop();
                }
                return Ok(());
            }
            if view.available(instrument, PositionSide::Long)?
                != Some((Quantity::from(1), Quantity::from(1))) { return Ok(()) }
            plan_position_close(&cache, position_id, Quantity::from(2), Some(ClosePriority::TodayFirst))?
        };
        assert_eq!(legs, vec![(Offset::CloseToday, Quantity::from(1)),
            (Offset::CloseYesterday, Quantity::from(1))]);
        self.availability_close_sent = true;
        for (offset, quantity) in legs {
            let (tag, id) = match offset {
                Offset::CloseToday => ("ctp.offset=CLOSE_TODAY", "O-CLOSE-TODAY"),
                Offset::CloseYesterday => ("ctp.offset=CLOSE_YESTERDAY", "O-CLOSE-YESTERDAY"),
                _ => unreachable!("dated plan"),
            };
            let tif = if self.scenario == "e3-split-reducing" {
                if offset == Offset::CloseToday { TimeInForce::Ioc } else { TimeInForce::Fok }
            } else { TimeInForce::Day };
            let order = self.order().limit()
                .instrument_id(instrument).order_side(OrderSide::Sell).quantity(quantity)
                .price(Price::from("3100")).time_in_force(tif).reduce_only(true)
                .tags(vec![tag.into()]).client_order_id(ClientOrderId::from(id)).call();
            self.submit_order(order, Some(position_id), None, None)?;
        }
        Ok(())
    }

    fn advance_recovered_close_cancel(&mut self) -> Result<()> {
        let instrument = self.instrument_id;
        let external = self.scenario == "e9-external-close-cancel";
        let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), instrument);
        let Some(data) = self.cache().custom_data(&data_type) else { return Ok(()) };
        let view = data.data.as_any().downcast_ref::<CloseAvailability>().context("Unexpected recovery availability")?;
        let Some(rows) = &view.inventory else { return Ok(()) };
        let row = rows.iter().find(|row| row.side == PositionSide::Long).context("Missing recovered long inventory")?;
        use crate::close::{CloseCapacity, ClosePosition};
        let (reserved, available) = match row.position {
            ClosePosition::Dated { today, yesterday } => {
                let (bucket, other) = if external { (yesterday, today) } else { (today, yesterday) };
                assert_eq!(bucket.quantity, Quantity::from(1));
                assert_eq!(other.quantity, Quantity::from(0));
                assert_eq!(other.reserved, Quantity::from(0));
                (bucket.reserved, bucket.available()?)
            }
            ClosePosition::Undated { today, yesterday, reserved } => {
                assert_eq!(today, Quantity::from(u64::from(!external)));
                assert_eq!(yesterday, Quantity::from(u64::from(external)));
                let CloseCapacity::Undated { total } = row.capacity()? else { unreachable!() };
                (reserved, total)
            }
        };
        if !self.availability_close_sent {
            assert_eq!(reserved, Quantity::from(1));
            assert_eq!(available, Quantity::from(0));
            self.availability_close_sent = true;
            let owner = if external {
                let venue = native_facts::order_id(instrument, "20261201", "43")?;
                let cache = self.cache();
                cache.client_order_id(&venue).context("Missing claimed external close")?
            } else { ClientOrderId::from("O-CLOSE") };
            self.cancel_order(owner, None, None)?;
        } else if *self.terminal.borrow() == Some(OrderStatus::Canceled) && reserved == Quantity::from(0) {
            assert_eq!(available, Quantity::from(1));
            println!("Strategy observed recovered reservation released exactly once");
            self.handle.stop();
        }
        Ok(())
    }

    fn advance_recovered_close_fill(&mut self) -> Result<()> {
        let instrument = "rb2701-XSGE.CTP".parse()?;
        let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), instrument);
        let Some(data) = self.cache().custom_data(&data_type) else { return Ok(()) };
        let view = data.data.as_any().downcast_ref::<CloseAvailability>().context("Unexpected recovery availability")?;
        let Some(rows) = &view.inventory else { return Ok(()) };
        if !self.availability_close_sent {
            let row = rows.iter().find(|row| row.side == PositionSide::Long).context("Missing recovered long inventory")?;
            let (today, yesterday) = row.dated_buckets()?;
            assert_eq!(today.quantity, Quantity::from(1));
            assert_eq!(today.reserved, Quantity::from(1));
            assert_eq!(yesterday.quantity, Quantity::from(0));
            assert_eq!(self.cache().order(&ClientOrderId::from("O-CLOSE")).unwrap().status(), OrderStatus::Accepted);
            self.availability_close_sent = true;
            std::fs::write(std::env::var("CTP_FIXTURE_PRIVATE_TRADE_FILE")?, [])?;
        } else if *self.terminal.borrow() == Some(OrderStatus::Filled)
            && rows.iter().all(|row| row.dated_buckets().is_ok_and(|(today, yesterday)|
                today.quantity == Quantity::from(0) && today.reserved == Quantity::from(0)
                && yesterday.quantity == Quantity::from(0) && yesterday.reserved == Quantity::from(0))) {
            let cache = self.cache();
            let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing reported account")?;
            if account.balance_total(Some(Currency::CNY())) == Some(Money::from("999995 CNY")) {
                println!("Strategy observed recovered fill, flat native inventory and reported funds");
                self.handle.stop();
            }
        }
        Ok(())
    }

    fn finish_mixed_cancel(&self) {
        let done = {
            let cache = self.cache();
            let id = "rb2701-XSGE.CTP".parse().unwrap();
            let status = |sys| {
                let venue = native_facts::order_id(id, "20261201", sys).unwrap();
                let owner = cache.client_order_id(&venue).unwrap();
                cache.order(&owner).unwrap().status()
            };
            assert_eq!(status("44"), OrderStatus::Accepted);
            status("42") == OrderStatus::Accepted && status("43") == OrderStatus::Canceled
                && self.rejected_cancel.is_some()
        };
        if done { self.finish(OrderStatus::Canceled); }
    }

    fn finish(&self, status: OrderStatus) {
        self.terminal.replace(Some(status));
        self.handle.stop();
    }
}

impl DataActor for FixtureStrategy {
    fn on_start(&mut self) -> Result<()> {
        if self.scenario == "e9-external-close-cancel" {
            let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), self.instrument_id);
            self.subscribe_data(data_type, None, None);
            return self.advance_recovered_close_cancel();
        }
        if self.scenario.starts_with("e9-external-close-") {
            self.finish(if self.scenario == "e9-external-close-terminal" { OrderStatus::Canceled } else { OrderStatus::Filled });
            return Ok(());
        }
        if self.scenario == "e8-release-recovery" {
            self.terminal.replace(Some(OrderStatus::Denied));
            anyhow::bail!("Strategy started after lossy Core order recovery");
        }
        if self.scenario.starts_with("e8-release-") {
            use nautilus_model::enums::TriggerType;
            if self.scenario == "e8-release-seed" {
                AsyncRunner::handle_data_event(DataEvent::Data(Data::from(commands::tests::contract())));
            }
            let at = self.clock().timestamp_ns();
            AsyncRunner::handle_data_event(DataEvent::Data(Data::Quote(nautilus_model::data::QuoteTick::new(
                self.instrument_id, Price::from("3097"), Price::from("3098"),
                Quantity::from(10), Quantity::from(10), at, at,
            ))));
            let order = if matches!(self.scenario.as_str(), "e8-release-market" | "e8-release-protected-denied") {
                let tags = if self.scenario == "e8-release-protected-denied" {
                    Some(vec!["ctp.protection_price=3102".into()])
                } else if crate::common::enums::split_future_id(&self.instrument_id)?.1 == CtpExchange::Cffex {
                    Some(vec!["ctp.market_depth=1".into()])
                } else { None };
                self.order().stop_market().instrument_id(self.instrument_id).order_side(OrderSide::Buy)
                    .quantity(Quantity::from(1)).trigger_price(Price::from("3100"))
                    .emulation_trigger(TriggerType::BidAsk).time_in_force(TimeInForce::Ioc)
                    .maybe_tags(tags).client_order_id(ClientOrderId::from("O-OPEN")).call()
            } else {
                self.order().stop_limit().instrument_id(self.instrument_id).order_side(OrderSide::Buy)
                    .quantity(Quantity::from(1)).trigger_price(Price::from("3100")).price(Price::from("3100"))
                    .emulation_trigger(TriggerType::BidAsk)
                    .time_in_force(if self.scenario == "e8-release-seed" { TimeInForce::Day } else { TimeInForce::Ioc })
                    .client_order_id(ClientOrderId::from("O-OPEN")).call()
            };
            return self.submit_order(order, None, None, None);
        }
        if self.scenario.starts_with("e7-netting-gross-") {
            self.finish(OrderStatus::Filled);
            return Ok(());
        }
        if self.scenario == "e5-market-ioc-no-quote" {
            return self.submit_lifecycle_order("O-OPEN", OrderSide::Buy, 1, None, false);
        }
        if self.scenario.starts_with("e5-market-") {
            let at = self.clock().timestamp_ns();
            AsyncRunner::handle_data_event(DataEvent::Data(Data::Quote(nautilus_model::data::QuoteTick::new(
                self.instrument_id, Price::from("3099"), Price::from("3101"),
                Quantity::from(10), Quantity::from(10), at, at,
            ))));
            if let Some((tif, _)) = immediate_limit_scenario(&self.scenario) {
                let order = self.lifecycle_order("O-OPEN", OrderSide::Buy, 2, false, tif);
                return self.submit_order(order, None, None, None);
            }
        }
        if matches!(self.scenario.as_str(), "e5-list-open" | "e5-list-reject" | "e5-list-mixed") {
            let first = self.lifecycle_order("O-OPEN", OrderSide::Buy, 1, false, TimeInForce::Ioc);
            let second = if self.scenario == "e5-list-mixed" {
                self.order().limit()
                    .instrument_id(commands::tests::market_contract(CtpExchange::Dce).id())
                    .order_side(OrderSide::Buy).quantity(Quantity::from(1)).price(Price::from("3100"))
                    .time_in_force(TimeInForce::Fok).client_order_id(ClientOrderId::from("O-ADD")).call()
            } else {
                self.lifecycle_order("O-ADD", OrderSide::Buy, 1, false, TimeInForce::Fok)
            };
            return self.submit_order_list(vec![first, second], None, None, None);
        }
        if lifecycle_tif(&self.scenario).is_some() {
            return self.submit_lifecycle_order("O-OPEN", OrderSide::Buy, 1, None, false);
        }
        if matches!(self.scenario.as_str(), "e2-split-reducing" | "e3-split-reducing") {
            self.subscribe_data(CloseAvailability::data_type(AccountId::from("CTP-TEST"),
                "rb2701-XSGE.CTP".parse()?), None, None);
            return self.advance_split_close();
        }
        if matches!(self.scenario.as_str(), "startup-stop" | "startup-hosted-stop" | "startup-timeout") {
            // Mark accidental strategy start even if a Core callback error
            // is caught by the host. No command may run before reconciliation.
            self.terminal.replace(Some(OrderStatus::Denied));
            anyhow::bail!("Strategy started despite incomplete startup reconciliation");
        }
        if matches!(self.scenario.as_str(), "runtime-stop" | "runtime-private-stop" | "runtime-timeout-recovery") {
            println!("Strategy started after complete initial coverage");
            return Ok(());
        }
        if self.scenario == "r4-prior-active-observe" {
            {
                let cache = self.cache();
                let instrument = "rb2701-XSGE.CTP".parse()?;
                let old = ClientOrderId::from("O-OPEN");
                let prior = cache.order(&old).context("Missing retained prior-day order")?;
                let current_venue = native_facts::order_id(instrument, "20261202", "42")?;
                let current = cache.client_order_id(&current_venue).context("Missing independent current-day order")?;
                ensure!(current != old && prior.status() == OrderStatus::Accepted
                    && cache.order(&current).context("Missing current-day Core order")?.status() == OrderStatus::Accepted,
                    "Missing-order omission must not close or alias either order");
            }
            self.finish(OrderStatus::Accepted);
            return Ok(());
        }
        if self.scenario == "r3-unconfirmed" {
            {
                let cache = self.cache();
                let order = cache.order(&ClientOrderId::from("O-OPEN")).context("Missing persisted unresolved order")?;
                ensure!(order.status() == OrderStatus::Submitted && order.venue_order_id().is_none()
                    && order.trade_ids().is_empty(), "Core changed unresolved submission without native evidence");
            }
            return self.submit(None);
        }
        if self.scenario == "commission-bootstrap-empty" {
            self.handle.stop();
            return Ok(());
        }
        if matches!(self.scenario.as_str(), "public-rates" | "public-mass" | "public-replay") {
            if matches!(self.scenario.as_str(), "public-mass" | "public-replay") {
                let cache = self.cache();
                let positions = cache.positions_open(None, None, None, None, None);
                ensure!(positions.len() == 1 && positions[0].quantity == Quantity::from(1)
                    && positions[0].commissions() == vec![Money::from_decimal_exact("3.1062".parse()?, Currency::CNY())?],
                    "Missing exact startup fee or opening position");
                self.opening_position.replace(Some(positions[0].id));
            }
            if self.scenario == "public-mass" && std::env::var_os("CTP_FIXTURE_REDIS_PORT").is_some() {
                // The database attaches after build. Publish the contract
                // through DataEngine so the position can load on restart.
                AsyncRunner::handle_data_event(DataEvent::Data(Data::from(commands::tests::contract())));
                self.finish(OrderStatus::Filled);
                return Ok(());
            }
            std::fs::write(std::env::var("CTP_FIXTURE_PRIVATE_TRADE_FILE")?, [])?;
            return Ok(());
        }
        if matches!(self.scenario.as_str(), "r3-covered" | "r4-rollover" | "r3-physical-refresh") {
            // In the persisted case this index MUST come from Core load_cache.
            let position = {
                let cache = self.cache();
                let order_id = ClientOrderId::from("O-OPEN");
                let order = cache.order(&order_id).context("Missing recovered Core opening order")?;
                ensure!(order.status() == OrderStatus::Filled && order.trade_ids().len() == 1,
                    "Recovered opening history differs from original fill");
                let position_id = cache.position_id(&order_id).context("Missing recovered Core position index")?;
                let position = cache.position(&position_id).context("Missing recovered Core position")?;
                ensure!(position.quantity == Quantity::from(1) && position.side == PositionSide::Long
                    && order.commissions().get(&Currency::CNY()) == Some(&Money::from("2 CNY")),
                    "Recovered Core position or original commission differs");
                position_id
            };
            self.opening_position.replace(Some(position));
            if self.scenario == "r3-physical-refresh" {
                let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse()?);
                self.subscribe_data(data_type, None, None);
                // Startup reconciliation succeeded even though physical
                // coverage was initially inconsistent. No close until a
                // valid, independent native projection reaches Core.
                return self.advance_availability();
            }
            return self.submit(Some(position));
        }
        if self.scenario == "r3-working" {
            return self.cancel_order(ClientOrderId::from("O-OPEN"), None, None);
        }
        if matches!(self.scenario.as_str(), "batch-cancel" | "cancel-all" | "batch-cancel-rejected" | "batch-cancel-late" | "modify-denied" | "batch-modify-denied" | "cancel-denied" | "batch-cancel-denied") {
            let id = "rb2701-XSGE.CTP".parse()?;
            let targets = {
                let cache = self.cache();
                ["42", "43"].into_iter().map(|sys| -> Result<ClientOrderId> {
                    let venue = native_facts::order_id(id, "20261201", sys)?;
                    cache.client_order_id(&venue).context("Missing external cancellation target")
                }).collect::<Result<Vec<_>>>()?
            };
            if matches!(self.scenario.as_str(), "cancel-denied" | "batch-cancel-denied") {
                let params = Some(nautilus_core::Params::new([("unsupported".to_owned(), serde_json::json!(true))].into()));
                return if self.scenario == "cancel-denied" {
                    self.cancel_order(targets[0], None, params)
                } else {
                    self.cancel_orders(targets, None, params)
                };
            }
            if self.scenario == "modify-denied" {
                return self.modify_order(targets[0], None, Some(Price::from("3101")), None, None, None);
            }
            if self.scenario == "batch-modify-denied" {
                return self.modify_orders(targets.into_iter().map(|id|
                    (id, None, Some(Price::from("3101")), None)).collect(), None, None);
            }
            if matches!(self.scenario.as_str(), "batch-cancel" | "batch-cancel-rejected" | "batch-cancel-late") {
                return self.cancel_orders(targets, None, None);
            }
            return self.cancel_all_orders(id, Some(OrderSide::Buy), None, false, None);
        }
        if self.scenario == "external-cancel-retry" {
            let owner = {
                let cache = self.cache();
                let venue = native_facts::order_id("rb2701-XSGE.CTP".parse()?, "20261201", "42")?;
                cache.client_order_id(&venue).context("Missing startup external order")?
            };
            return self.cancel_order(owner, None, None);
        }
        if matches!(self.scenario.as_str(), "r3-close-offset-conflict" | "r4-prior-active-conflict") {
            let target = ClientOrderId::from(if self.scenario == "r3-close-offset-conflict" { "O-CLOSE" } else { "O-OPEN" });
            return self.cancel_order(target, None, None);
        }
        if self.scenario == "r3-recovered-close-fill" {
            let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse()?);
            self.subscribe_data(data_type, None, None);
            return self.advance_recovered_close_fill();
        }
        if working_close_recovery(&self.scenario) {
            let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), self.instrument_id);
            self.subscribe_data(data_type, None, None);
            return self.advance_recovered_close_cancel();
        }
        AsyncRunner::handle_data_event(DataEvent::Data(Data::from(commands::tests::contract())));
        if matches!(self.scenario.as_str(), "r2-availability" | "insert-conflicting-reply") {
            let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse()?);
            self.subscribe_data(data_type, None, None);
        }
        self.submit(None)
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        if matches!(self.scenario.as_str(), "e2-split-reducing" | "e3-split-reducing") {
            return self.advance_split_close();
        }
        if self.scenario == "insert-conflicting-reply" {
            let view = data.data.as_any().downcast_ref::<CloseAvailability>()
                .context("Unexpected conflict availability data")?;
            if view.inventory.is_none() {
                // Native routing fault has invalidated the generation. Stop
                // only after its actual invalidation reaches Core, not on
                // the Submitted event which precedes the SDK call.
                self.finish(OrderStatus::Submitted);
            }
            return Ok(());
        }
        if self.scenario == "r3-recovered-close-fill" {
            return self.advance_recovered_close_fill();
        }
        if working_close_recovery(&self.scenario) || self.scenario == "e9-external-close-cancel" {
            return self.advance_recovered_close_cancel();
        }
        if matches!(self.scenario.as_str(), "r2-availability" | "r3-physical-refresh") {
            let data_type = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse()?);
            assert_eq!(data.data_type, data_type);
            assert_eq!(self.cache().custom_data(&data_type).as_ref(), Some(data));
            assert!(self.cache().custom_data(&CloseAvailability::data_type(AccountId::from("CTP-OTHER"), "rb2701-XSGE.CTP".parse()?)).is_none());
            self.advance_availability()?;
        }
        Ok(())
    }
    fn on_stop(&mut self) -> Result<()> { Ok(()) }
}

nautilus_strategy!(FixtureStrategy, {
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        if self.scenario.starts_with("e8-release-") {
            if self.scenario == "e8-release-seed" {
                self.finish(OrderStatus::Accepted);
            }
            return;
        }
        if lifecycle_tif(&self.scenario).is_some() {
            if event.client_order_id == ClientOrderId::from("O-CANCEL") {
                if position_lifecycle(&self.scenario) {
                    let position = *self.opening_position.borrow();
                    self.submit_lifecycle_order("O-OVER", OrderSide::Sell, 2, position, false).unwrap();
                } else {
                    self.cancel_order(event.client_order_id, None, None).unwrap();
                }
            }
            return;
        }
        if matches!(self.scenario.as_str(), "runtime-private-stop" | "runtime-timeout-recovery") {
            assert!(event.reconciliation);
            let id = "rb2701-XSGE.CTP".parse().unwrap();
            let expected = native_facts::order_id(id, "20261201", "43").unwrap();
            assert_eq!(event.venue_order_id, expected);
            assert_eq!(event.account_id, AccountId::from("CTP-TEST"));
            assert_eq!(event.instrument_id, id);
            println!("Strategy observed authoritative private order while collection was pending");
            if self.scenario == "runtime-timeout-recovery" {
                assert!(self.terminal.replace(Some(OrderStatus::Accepted)).is_none());
            } else {
                self.finish(OrderStatus::Accepted);
            }
            return;
        }
        assert_ne!(self.scenario, "insert-conflicting-reply",
            "Conflicting reply must not install a venue identity");
        if matches!(self.scenario.as_str(), "r1-query" | "r1-query-canceled") {
            let order = {
                let cache = self.cache();
                cache.order(&event.client_order_id).expect("Core accepted order").clone()
            };
            self.query_order(&order, None, None).unwrap();
            return;
        }
        if matches!(self.scenario.as_str(), "success" | "cancel-error" | "cancel-unknown" | "cancel-retry" | "r1-partial"
            | "insert-unknown-accepted" | "insert-accepted-no-response" | "insert-unknown-query") {
            if self.scenario == "insert-unknown-query" {
                assert!(event.reconciliation, "Pending acceptance must enter through standard report");
            }
            self.cancel_order(event.client_order_id, None, None).unwrap();
        }
    }
    fn on_order_canceled(&mut self, event: &OrderCanceled) {
        if self.scenario == "e9-external-close-cancel" {
            assert!(event.reconciliation);
            self.terminal.replace(Some(OrderStatus::Canceled));
            self.advance_recovered_close_cancel().unwrap();
            return;
        }
        if lifecycle_tif(&self.scenario).is_some() {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-CANCEL"));
            let position = *self.opening_position.borrow();
            let reduce_only = !position_lifecycle(&self.scenario);
            self.submit_lifecycle_order("O-CLOSE", OrderSide::Sell, 2, position, reduce_only).unwrap();
            return;
        }
        if self.scenario == "runtime-timeout-recovery" {
            assert!(event.reconciliation);
            assert_eq!(*self.terminal.borrow(), Some(OrderStatus::Accepted));
            let id = "rb2701-XSGE.CTP".parse().unwrap();
            let expected = native_facts::order_id(id, "20261201", "43").unwrap();
            {
                let cache = self.cache();
                let order = cache.order(&event.client_order_id).expect("Known private order");
                assert_eq!(order.venue_order_id(), Some(expected));
                assert_eq!(order.status(), OrderStatus::Canceled);
                assert!(order.trade_ids().is_empty());
            }
            println!("Strategy observed fresh reconciliation cancellation after timeout");
            self.finish(OrderStatus::Canceled);
            return;
        }
        if self.scenario == "batch-cancel-rejected" {
            assert!(event.reconciliation);
            self.finish_mixed_cancel();
            return;
        }
        if matches!(self.scenario.as_str(), "batch-cancel" | "cancel-all" | "batch-cancel-late") {
            let done = {
                let cache = self.cache();
                let id = "rb2701-XSGE.CTP".parse().unwrap();
                assert!(event.reconciliation);
                let status = |sys| {
                    let venue = native_facts::order_id(id, "20261201", sys).unwrap();
                    let owner = cache.client_order_id(&venue).unwrap();
                    cache.order(&owner).unwrap().status()
                };
                assert_eq!(status("44"), OrderStatus::Accepted, "Non-target sell must remain working");
                status("42") == OrderStatus::Canceled && status("43") == OrderStatus::Canceled
            };
            if done { self.finish(OrderStatus::Canceled); }
            return;
        }
        if working_close_recovery(&self.scenario) {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-CLOSE"));
            assert!(event.reconciliation, "Recovered order follows the standard report lifecycle");
            self.terminal.replace(Some(OrderStatus::Canceled));
            self.advance_recovered_close_cancel().unwrap();
            return;
        }
        if matches!(self.scenario.as_str(), "r1-query-canceled" | "external-cancel-retry" | "r3-working") {
            assert!(event.reconciliation, "terminal fact must enter through Core reconciliation");
        }
        if self.scenario == "external-cancel-retry" { assert!(self.rejected_cancel.is_some()); }
        if self.scenario == "cancel-retry" {
            assert!(self.rejected_cancel.is_some());
            assert!(!event.reconciliation);
        }
        assert_ne!(self.fee_mode, "unknown", "Unpriced execution cannot terminalize the order");
        self.finish(OrderStatus::Canceled);
    }
    fn on_order_denied(&mut self, event: OrderDenied) {
        if self.scenario == "e8-release-protected-denied" {
            assert!(event.reason.as_str().contains("CTP protected market wire and report contract not validated"), "{event:?}");
            self.finish(OrderStatus::Denied);
            return;
        }
        if self.scenario == "e8-release-halted" {
            assert!(event.reason.as_str().contains("HALTED"), "{event:?}");
            self.finish(OrderStatus::Denied);
            return;
        }
        if self.scenario.starts_with("e6-hedging-implicit") && event.client_order_id == ClientOrderId::from("O-IMPLICIT") {
            assert!(event.reason.as_str().contains("CTP Hedging reduce-only requires an existing Core order-position association"), "{event:?}");
            let position = *self.opening_position.borrow();
            self.submit_lifecycle_order("O-CANCEL", OrderSide::Sell, 1, position, true).unwrap();
            return;
        }
        if position_lifecycle(&self.scenario) {
            assert!(event.reason.as_str().contains("CTP insufficient logical close availability"), "{event:?}");
            let position = *self.opening_position.borrow();
            match event.client_order_id.as_str() {
                "O-FLIP" => self.submit_lifecycle_order("O-ADD", OrderSide::Buy, 1, position, false).unwrap(),
                "O-OVER" => self.cancel_order(ClientOrderId::from("O-CANCEL"), None, None).unwrap(),
                _ => panic!("Unexpected lifecycle denial {event:?}"),
            }
            return;
        }
        if self.scenario == "e5-market-ioc-no-quote" {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-OPEN"));
            let reason = nautilus_model::events::OrderDeniedReason::MarketPriceUnavailable {
                order_type: nautilus_model::enums::OrderType::Market, instrument_id: self.instrument_id,
            };
            assert_eq!(event.reason.as_str(), reason.to_string());
            self.finish(OrderStatus::Denied);
            return;
        }
        if std::env::var("CTP_FIXTURE_MASS_SCOPE").as_deref() == Ok("funded-bad-ref") {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-OPEN"));
            assert_eq!(event.reason.as_str(), "CTP execution unavailable before send");
            self.finish(OrderStatus::Denied);
            return;
        }
        if self.scenario == "r3-unconfirmed" {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-RETRY"));
            assert_eq!(event.reason.as_str(), "CTP native command scope unavailable");
            self.finish(OrderStatus::Denied);
            return;
        }
        if self.scenario == "commission-empty" {
            assert_eq!(event.reason.as_str(), "CTP opening commission rate unavailable");
            if event.client_order_id == ClientOrderId::from("O-OPEN") {
                self.submit(None).unwrap();
            } else {
                assert_eq!(event.client_order_id, ClientOrderId::from("O-RETRY"));
                self.finish(OrderStatus::Denied);
            }
            return;
        }
        if self.scenario == "r2-close-yesterday-empty" {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-CLOSE"));
            assert_eq!(event.reason.as_str(), "CTP insufficient physical close availability");
            self.finish(OrderStatus::Filled);
            return;
        }
        panic!("Unexpected denied order: {event:?}");
    }
    fn on_order_cancel_denied(&mut self, event: OrderCancelDenied) {
        if matches!(self.scenario.as_str(), "r3-close-offset-conflict" | "r4-prior-active-conflict") {
            assert_eq!(event.reason.as_str(), "CTP execution unavailable before send");
            assert!(event.causation_id.is_some());
            self.finish(OrderStatus::Accepted);
            return;
        }
        assert!(matches!(self.scenario.as_str(), "cancel-denied" | "batch-cancel-denied"));
        let reason = if self.scenario == "cancel-denied" {
            "Unsupported CTP cancellation parameters"
        } else { "CTP batch cancellation validation failed" };
        assert_eq!(event.reason.as_str(), reason);
        assert!(event.causation_id.is_some());
        self.local_denials += 1;
        if self.local_denials == if self.scenario == "cancel-denied" { 1 } else { 2 } {
            self.finish(OrderStatus::Accepted);
        }
    }
    fn on_order_modify_denied(&mut self, event: OrderModifyDenied) {
        assert!(matches!(self.scenario.as_str(), "modify-denied" | "batch-modify-denied"));
        assert_eq!(event.reason.as_str(), "CTP order modification unsupported");
        assert!(event.causation_id.is_some());
        self.local_denials += 1;
        if self.local_denials == if self.scenario == "modify-denied" { 1 } else { 2 } {
            self.finish(OrderStatus::Accepted);
        }
    }
    fn on_order_rejected(&mut self, event: OrderRejected) {
        if self.scenario == "e5-list-reject" {
            assert_eq!(event.client_order_id, ClientOrderId::from("O-ADD"));
        }
        self.finish(OrderStatus::Rejected);
    }
    fn on_order_cancel_rejected(&mut self, event: OrderCancelRejected) {
        if self.scenario == "batch-cancel-rejected" {
            assert_eq!(event.venue_order_id, Some(native_facts::order_id("rb2701-XSGE.CTP".parse().unwrap(), "20261201", "42").unwrap()));
            assert!(self.rejected_cancel.replace(event.causation_id.expect("Original cancel causation")).is_none());
            self.finish_mixed_cancel();
            return;
        }
        assert!(matches!(self.scenario.as_str(), "cancel-error" | "cancel-retry" | "external-cancel-retry"));
        let command = event.causation_id.expect("Cancel rejection has its original causation");
        if matches!(self.scenario.as_str(), "cancel-retry" | "external-cancel-retry") {
            assert!(self.rejected_cancel.replace(command).is_none(),
                "A duplicate rejection must not affect the second command");
            self.cancel_order(event.client_order_id, None, None).unwrap();
        } else {
            self.finish(OrderStatus::Accepted);
        }
    }
    fn on_order_submitted(&mut self, event: OrderSubmitted) {
        if self.scenario == "insert-unknown-no-reply" { self.finish(OrderStatus::Submitted); }
        if self.scenario == "insert-unknown-query" {
            let order = {
                let cache = self.cache();
                let order = cache.order(&event.client_order_id).expect("Core submitted order");
                assert!(order.venue_order_id().is_none());
                order.clone()
            };
            self.query_order(&order, None, None).unwrap();
        }
    }
    fn on_order_filled(&mut self, event: &OrderFilled) {
        if self.scenario.starts_with("e8-release-") {
            assert_eq!(event.last_qty, Quantity::from(1));
            if self.scenario == "e8-release-close" {
                if event.client_order_id == ClientOrderId::from("O-OPEN") {
                    assert_eq!(event.commission, Some(Money::from("2 CNY")));
                    self.opening_position.replace(event.position_id);
                    let order = self.order().stop_limit().instrument_id(self.instrument_id)
                        .order_side(OrderSide::Sell).quantity(Quantity::from(1))
                        .trigger_price(Price::from("3100")).price(Price::from("3100"))
                        .emulation_trigger(nautilus_model::enums::TriggerType::BidAsk)
                        .time_in_force(TimeInForce::Ioc).reduce_only(true)
                        .client_order_id(ClientOrderId::from("O-CLOSE")).call();
                    self.submit_order(order, event.position_id, None, None).unwrap();
                    return;
                }
                assert_eq!(event.client_order_id, ClientOrderId::from("O-CLOSE"));
                assert_eq!(event.position_id, *self.opening_position.borrow());
                assert_eq!(event.commission, Some(Money::from("3 CNY")));
            } else {
                assert_eq!(event.client_order_id, ClientOrderId::from("O-OPEN"));
                assert_eq!(event.commission, Some(Money::from("2 CNY")));
            }
            self.finish(OrderStatus::Filled);
            return;
        }
        if matches!(self.scenario.as_str(), "e5-list-open" | "e5-list-reject" | "e5-list-mixed") {
            assert_eq!(event.last_qty, Quantity::from(1));
            assert_eq!(event.commission, Some(Money::from("2 CNY")));
            let complete = {
                let cache = self.cache();
                ["O-OPEN", "O-ADD"].into_iter().all(|id|
                    cache.order(&ClientOrderId::from(id)).is_some_and(|order| order.status() == OrderStatus::Filled))
            };
            if complete { self.finish(OrderStatus::Filled); }
            return;
        }
        if lifecycle_tif(&self.scenario).is_some() {
            assert!(!event.reconciliation);
            assert_eq!(event.instrument_id, self.instrument_id);
            match event.client_order_id.as_str() {
                "O-OPEN" => {
                    assert_eq!(event.last_qty, Quantity::from(1));
                    assert_eq!(event.commission, Some(Money::from("2 CNY")));
                    self.opening_position.replace(event.position_id);
                    if position_lifecycle(&self.scenario) {
                        self.submit_lifecycle_order("O-FLIP", OrderSide::Sell, 2, event.position_id, false).unwrap();
                    } else if self.scenario == "e5-list" {
                        let add = self.lifecycle_order("O-ADD", OrderSide::Buy, 1, false, TimeInForce::Ioc);
                        let close = self.lifecycle_order("O-CANCEL", OrderSide::Sell, 1, true, TimeInForce::Day);
                        self.submit_order_list(vec![add, close], event.position_id, None, None).unwrap();
                    } else {
                        self.submit_lifecycle_order("O-ADD", OrderSide::Buy, 1, event.position_id, false).unwrap();
                    }
                }
                "O-ADD" => {
                    assert_eq!(event.position_id, *self.opening_position.borrow());
                    assert_eq!(event.last_qty, Quantity::from(1));
                    assert_eq!(event.commission, Some(Money::from("2 CNY")));
                    if self.scenario.starts_with("e6-hedging-implicit") {
                        let probe = self.lifecycle_order("O-IMPLICIT", OrderSide::Sell, 1, true, TimeInForce::Day);
                        if self.scenario.ends_with("-list") {
                            self.submit_order_list(vec![probe], None, None, None).unwrap();
                        } else {
                            self.submit_order(probe, None, None, None).unwrap();
                        }
                    } else if self.scenario != "e5-list" {
                        self.submit_lifecycle_order("O-CANCEL", OrderSide::Sell, 1, event.position_id,
                            !position_lifecycle(&self.scenario)).unwrap();
                    }
                }
                "O-CLOSE" => {
                    assert_eq!(event.position_id, *self.opening_position.borrow());
                    assert_eq!(event.last_qty, Quantity::from(2));
                    assert_eq!(event.commission, Some(Money::from("6 CNY")));
                    if position_lifecycle(&self.scenario) {
                        // Core closed the existing cycle before reopening the same ID.
                        assert!(self.cache().position(&event.position_id.unwrap()).unwrap().is_closed());
                        self.submit_lifecycle_order("O-REOPEN", OrderSide::Sell, 1, event.position_id, false).unwrap();
                    } else { self.finish(OrderStatus::Filled); }
                }
                "O-REOPEN" if position_lifecycle(&self.scenario) => {
                    assert_eq!(event.position_id, *self.opening_position.borrow());
                    assert_eq!(event.commission, Some(Money::from("2 CNY")));
                    {
                        let cache = self.cache();
                        let position = cache.position(&event.position_id.unwrap()).unwrap();
                        assert_eq!(position.side, PositionSide::Short);
                        assert_eq!(position.quantity, Quantity::from(1));
                    }
                    if self.scenario.starts_with("e6-hedging-implicit") {
                        use nautilus_common::{messages::execution::{SubmitOrder, TradingCommand}, msgbus::MessagingSwitchboard};
                        let order = self.lifecycle_order("O-END", OrderSide::Buy, 1, true, TimeInForce::Day);
                        let init = order.init_event().clone();
                        // The host already owns the Core association; the command omits it.
                        self.core_cache.borrow_mut().add_order(order, event.position_id, Some(ClientId::from("CTP")), false).unwrap();
                        let command = SubmitOrder::new(event.trader_id, Some(ClientId::from("CTP")), event.strategy_id,
                            event.instrument_id, init.client_order_id, init, None, None, None,
                            nautilus_core::UUID4::new(), event.ts_event, None, None);
                        msgbus::send_trading_command(MessagingSwitchboard::risk_engine_queue_execute(), TradingCommand::SubmitOrder(command));
                    } else {
                        self.submit_lifecycle_order("O-END", OrderSide::Buy, 1, event.position_id, true).unwrap();
                    }
                }
                "O-END" if position_lifecycle(&self.scenario) => {
                    assert_eq!(event.position_id, *self.opening_position.borrow());
                    assert_eq!(event.last_qty, Quantity::from(1));
                    assert_eq!(event.commission, Some(Money::from("3 CNY")));
                    self.finish(OrderStatus::Filled);
                }
                _ => panic!("Unexpected six-market fill: {event:?}"),
            }
            return;
        }
        if let Some((_, filled)) = immediate_limit_scenario(&self.scenario) {
            assert!(filled > 0);
            assert_eq!(event.client_order_id, ClientOrderId::from("O-OPEN"));
            assert_eq!(event.last_qty, Quantity::from(filled));
            assert_eq!(event.commission, Some(Money::from_decimal_exact(
                Decimal::from(2 * filled), Currency::CNY()).unwrap()));
            self.opening_position.replace(Some(event.position_id.unwrap()));
            if filled == 2 { self.finish(OrderStatus::Filled); }
            return;
        }
        if matches!(self.scenario.as_str(), "e2-split-reducing" | "e3-split-reducing") {
            let offset = match event.client_order_id.as_str() {
                "O-CLOSE-TODAY" => "CloseToday",
                "O-CLOSE-YESTERDAY" => "CloseYesterday",
                _ => panic!("Unexpected split close fill"),
            };
            assert_eq!(event.position_id, *self.opening_position.borrow());
            assert_eq!(event.last_qty, Quantity::from(1));
            assert_eq!(event.commission, Some(Money::from("3 CNY")));
            assert!(event.info.as_ref().unwrap().iter().any(|(k, v)|
                k.as_str() == "ctp.offset" && v.as_str() == offset));
            self.advance_split_close().unwrap();
            return;
        }
        if matches!(self.scenario.as_str(), "public-rates" | "public-mass" | "public-replay") {
            assert!(event.reconciliation);
            let opening = event.order_side == OrderSide::Buy;
            let amount = if opening { "3.1062" } else { "3.1372" };
            assert_eq!(event.commission, Some(Money::from_decimal_exact(amount.parse().unwrap(), Currency::CNY()).unwrap()));
            let snapshot = self.portfolio().build_snapshot(&event.account_id).expect("Core account snapshot");
            assert_eq!(snapshot.realized_pnls, vec![Money::from(if opening { "-3.11 CNY" } else { "-6.24 CNY" })]);
            if opening {
                assert_ne!(self.scenario, "public-replay", "replayed opening charged again");
                if self.scenario == "public-mass" { return; }
                self.opening_position.replace(Some(event.position_id.unwrap()));
                std::fs::write(std::env::var("CTP_FIXTURE_PRIVATE_TRADE_FILE").unwrap(), []).unwrap();
                return;
            }
            assert_eq!(event.position_id, *self.opening_position.borrow());
            self.finish(OrderStatus::Filled);
            return;
        }
        if matches!(self.fee_mode.as_str(), "settlement-cents" | "settlement-rates") {
            // At the fill callback, before the final broker report is applied,
            // Core must retain the most recent authoritative account balances.
            let cache = self.cache();
            let account = cache.account(&event.account_id).expect("Core reported account");
            assert!(!account.calculated_account_state());
            let report = account.last_event().expect("Original account report");
            assert!(report.is_reported);
            let balance = report.balances.iter().find(|b| b.total.currency == Currency::CNY()).unwrap();
            assert_eq!(account.balance_total(Some(Currency::CNY())), Some(balance.total));
            assert_eq!(account.balance_free(Some(Currency::CNY())), Some(balance.free));
            assert_eq!(account.balance_locked(Some(Currency::CNY())), Some(balance.locked));
            assert!(balance.total == Money::from("1000000 CNY") ||
                (event.client_order_id == ClientOrderId::from("O-CLOSE")
                    && balance.total == Money::from("999996.89 CNY")),
                "A fill must not debit the reported balance or observe a future report");
        }
        if event.client_order_id == ClientOrderId::from("O-OPEN") {
            assert!(!matches!(self.scenario.as_str(), "r3-covered" | "r4-rollover" | "r3-physical-refresh" | "r3-recovered-close-fill"),
                "covered opening trade must never be delivered again");
            let id = event.position_id.expect("Core associates opening fill with a position");
            let expected = match self.fee_mode.as_str() {
                "rates" => Some(Money::from_decimal_exact("3.105".parse().unwrap(), Currency::CNY()).unwrap()),
                "settlement-rates" => Some(Money::from_decimal_exact("3.1062".parse().unwrap(), Currency::CNY()).unwrap()),
                "settlement-cents" => Some(Money::from("3.11 CNY")),
                "unknown" => panic!("Unpriced execution must not enter Core"),
                _ => Some(Money::from("2 CNY")),
            };
            assert_eq!(event.commission, expected);
            let source = event.info.as_ref().unwrap().iter()
                .find(|(key, _)| key.as_str() == "ctp.commission_source").unwrap().1.as_str();
            assert_eq!(source, "calculated_from_rate");
            let receipt = event.info.as_ref().unwrap().iter()
                .find(|(key, _)| key.as_str() == "ctp.rate_received_at_ns");
            assert!(receipt.unwrap().1.as_str().parse::<u64>().unwrap() < event.ts_event.as_u64());
            self.opening_position.replace(Some(id));
            self.advance_availability().unwrap();
            if matches!(self.scenario.as_str(), "r1-fill" | "r2-close-yesterday-empty") {
                self.submit(Some(id)).unwrap();
            }
            if self.scenario == "r1-query" {
                assert!(!event.reconciliation, "real callback fill must not be inferred from report");
                self.finish(OrderStatus::Filled);
            } else if self.scenario == "r3-seed" {
                assert!(!event.reconciliation, "real callback fill must not be inferred from report");
                // Persist a converged reported account as well as the open position.
                self.terminal.replace(Some(OrderStatus::Filled));
            }
        } else {
            let expected = if matches!(self.fee_mode.as_str(), "rates") {
                Money::from_decimal_exact("3.141".parse().unwrap(), Currency::CNY()).unwrap()
            } else if self.fee_mode == "settlement-rates" { Money::from_decimal_exact("3.1372".parse().unwrap(), Currency::CNY()).unwrap() }
            else if self.fee_mode == "settlement-cents" { Money::from("3.14 CNY") }
            else { Money::from("3 CNY") };
            assert_eq!(event.commission, Some(expected));
            assert_eq!(event.position_id, *self.opening_position.borrow());
            if self.scenario == "r3-recovered-close-fill" {
                assert!(event.reconciliation, "recovered order must use standard report route");
                assert_eq!(event.client_order_id, ClientOrderId::from("O-CLOSE"));
                assert_eq!(event.trade_id.as_str(), "rb2701-XSGE.CTP:20261201:76");
            }
            if self.scenario == "r1-fill" {
                let info = event.info.as_ref().unwrap();
                assert!(info.iter().any(|(k,v)| k.as_str() == "ctp.offset" && v.as_str() == "CloseToday"));
            }
            if self.scenario == "r4-rollover" {
                let info = event.info.as_ref().unwrap();
                assert!(info.iter().any(|(k,v)| k.as_str() == "ctp.offset" && v.as_str() == "CloseYesterday"));
                assert!(info.iter().any(|(k,v)| k.as_str() == "ctp.trading_day" && v.as_str() == "20261202"));
                let reuse = std::env::var_os("CTP_FIXTURE_ROLLOVER_REUSE_IDS").is_some();
                assert_eq!(event.trade_id.as_str(), if reuse { "rb2701-XSGE.CTP:20261202:75" } else { "rb2701-XSGE.CTP:20261202:76" });
                assert_eq!(event.venue_order_id, native_facts::order_id(event.instrument_id, "20261202", if reuse { "42" } else { "43" }).unwrap());
            }
            let snapshot = self.portfolio().build_snapshot(&event.account_id).expect("Core account snapshot");
            assert_eq!(snapshot.realized_pnls, vec![Money::from(if self.fee_mode == "settlement-rates" { "-6.24 CNY" } else if matches!(self.fee_mode.as_str(), "rates" | "settlement-cents") { "-6.25 CNY" } else { "-5 CNY" })]);
            // The final real fill must reach Core before the authoritative
            // funds report; the account-state subscriber stops the node.
            self.terminal.replace(Some(OrderStatus::Filled));
            if self.scenario == "r3-recovered-close-fill" {
                self.advance_recovered_close_fill().unwrap();
            }
            self.advance_availability().unwrap();
        }
    }
});

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the compiled local SDK fixture, no broker access"]
async fn native_live_node_orders() -> Result<()> {
    let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
    let startup_abort = matches!(scenario.as_str(), "startup-stop" | "startup-hosted-stop" | "startup-timeout");
    let runtime_recovery = scenario == "runtime-timeout-recovery";
    let runtime_abort = matches!(scenario.as_str(), "runtime-stop" | "runtime-private-stop") || runtime_recovery;
    let pending_order = if startup_abort || runtime_abort {
        let variable = if runtime_abort { "CTP_FIXTURE_RUNTIME_ORDER_FILE" } else { "CTP_FIXTURE_PENDING_ORDER_FILE" };
        let path = PathBuf::from(std::env::var(variable)?);
        ensure!(!path.exists(), "Startup query marker must start absent");
        Some(path)
    } else { None };
    let expected = match scenario.as_str() {
        "e9-external-close-cancel" | "e9-external-close-terminal" => OrderStatus::Canceled,
        scenario if scenario.contains("-roundtrip") || scenario.contains("-joint") || scenario.contains("-fallback") => OrderStatus::Filled,
        scenario if scenario.starts_with("e9-external-close-hedging-unclaimed") || scenario.starts_with("e9-external-close-netting-unclaimed") => OrderStatus::Filled,
        "e9-external-close-filled" | "e9-external-close-unclaimed" | "e9-external-close-over" | "e9-external-close-hedging" | "e9-external-close-hedging-ambiguous" | "e9-external-close-hedging-partial" | "e9-external-close-hedging-indexed" | "e9-external-close-hedging-indexed-both" | "e9-external-close-hedging-indexed-over" => OrderStatus::Filled,
        "e8-release-limit" | "e8-release-market" | "e8-release-close" => OrderStatus::Filled,
        "e8-release-seed" => OrderStatus::Accepted,
        "e8-release-recovery" => OrderStatus::Accepted,
        "e8-release-halted" | "e8-release-protected-denied" => OrderStatus::Denied,
        "success" | "cancel-retry" | "r1-partial" | "insert-unknown-accepted" | "insert-accepted-no-response" | "insert-unknown-query"
            | "r1-query-canceled" | "r3-working" | "r3-close-working" | "e6-hedging-recovery" | "e6-netting-recovery" | "r3-close-offset-conflict" | "r4-prior-active-conflict"
            | "external-cancel-retry" | "batch-cancel" | "cancel-all" | "batch-cancel-rejected" | "batch-cancel-late" => OrderStatus::Canceled,
        "insert-error" | "insert-rejected" | "e5-list-reject" => OrderStatus::Rejected,
        "e5-market-ioc-no-quote" => OrderStatus::Denied,
        "r3-unconfirmed" | "r3-unconfirmed-ambiguous" | "commission-empty" | "commission-bootstrap-empty" | "startup-stop" | "startup-hosted-stop" | "startup-timeout" | "runtime-stop" => OrderStatus::Denied,
        "runtime-private-stop" | "r4-prior-active-observe" => OrderStatus::Accepted,
        "runtime-timeout-recovery" => OrderStatus::Canceled,
        "cancel-error" | "modify-denied" | "batch-modify-denied" | "cancel-denied" | "batch-cancel-denied" => OrderStatus::Accepted,
        "cancel-unknown" => OrderStatus::PendingCancel,
        "insert-unknown-no-reply" | "insert-conflicting-reply" => OrderStatus::Submitted,
        "public-rates" | "public-mass" | "public-replay" | "r1-fill" | "r1-query" | "r2-close-yesterday-empty" | "r2-availability" | "r3-covered" | "r3-physical-refresh" | "r3-seed" | "r4-rollover" | "r3-recovered-close-fill" | "e2-split-reducing" | "e3-split-reducing" | "e3-ioc-full" | "e3-fok-full" => OrderStatus::Filled,
        "e3-ioc-partial" | "e3-ioc-empty" | "e3-fok-empty" | "e5-market-ioc-partial"
        | "e5-market-ioc-empty" | "e5-market-fok-empty" | "e5-market-one-empty"
        | "e5-market-five-partial" => OrderStatus::Canceled,
        _ if lifecycle_tif(&scenario).is_some() || scenario.starts_with("e7-netting-gross-") => OrderStatus::Filled,
        _ => anyhow::bail!("Unsupported R1 fixture scenario"),
    };
    let fee_mode = std::env::var("CTP_FIXTURE_FEE_MODE").unwrap_or_default();
    let market = std::env::var("CTP_FIXTURE_FEE_MARKET").unwrap_or_else(|_| "SHFE".into());
    let symbol = std::env::var("CTP_FIXTURE_FEE_SYMBOL").unwrap_or_else(|_| "rb2701".into());
    let definition = crate::common::parse::parse_future(crate::common::parse::CtpInstrument {
        instrument_id: &symbol, exchange_id: &market, product_id: symbol.trim_end_matches(|c: char| c.is_ascii_digit()),
        product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260102", expire_date: "20270115",
        volume_multiple: 10, price_tick: Decimal::ONE,
    }, UnixNanos::default(), UnixNanos::default())?;
    let fee_id = definition.id;
    let canceled_recovery = std::env::var("CTP_FIXTURE_CANCELED_RECOVERY").ok();
    let partial_recovery = matches!(canceled_recovery.as_deref(), Some("partial" | "trade-after-cancel"));
    let mass_scope = std::env::var("CTP_FIXTURE_MASS_SCOPE").ok();
    let other_definition = mass_scope.as_ref().map(|_| {
        crate::common::parse::parse_future(crate::common::parse::CtpInstrument {
            instrument_id: "hc2701", exchange_id: "SHFE", product_id: "hc",
            product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default())
    }).transpose()?;
    let reconciliation_instrument_ids = match mass_scope.as_deref() {
        None | Some("account") => None,
        Some("funded" | "funded-position-difference" | "funded-flat-difference" | "funded-submit" | "funded-bad-ref") => Some(vec![fee_id.to_string()]),
        Some("unpriced") => Some(vec![other_definition.as_ref().unwrap().id.to_string()]),
        Some(value) => anyhow::bail!("Unknown startup fixture scope {value}"),
    };
    let config = CtpExecutionClientConfig {
        trader: CtpTraderConfig {
            front: CtpFrontConfig {
                library: PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?),
                addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false,
            },
            credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
            authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
        },
        exchanges: if scenario == "e5-list-mixed" { vec![CtpExchange::Shfe, CtpExchange::Dce] }
            else { vec![market.parse()?] }, account_id: AccountId::from("CTP-TEST"),
        investor_id: "investor".into(), native_account_id: "funds".into(),
        connect_timeout: Duration::from_secs(25), rate_instruments: if matches!(fee_mode.as_str(), "rates" | "settlement-rates") { vec![fee_id] } else { vec![] },
        close_priority: match scenario.as_str() {
            "r4-rollover" => Some(ClosePriority::YesterdayFirst),
            // Explicit CloseToday list still wins over the automatic policy.
            "r2-availability" => Some(ClosePriority::YesterdayOnly),
            // Explicit insufficient yesterday bucket must not fall back to today.
            "r2-close-yesterday-empty" => Some(ClosePriority::TodayFirst),
            _ => None,
        },
        account_refresh_interval: None,
    };
    let routing = config.routing();
    let redis_port = std::env::var("CTP_FIXTURE_REDIS_PORT").ok().map(|value| value.parse::<u16>()).transpose()?;
    ensure!(redis_port.is_none() || matches!(scenario.as_str(), "public-mass" | "public-replay" | "r3-seed" | "r3-covered" | "r4-rollover" | "insert-unknown-no-reply" | "r3-unconfirmed" | "r3-unconfirmed-ambiguous" | "e8-release-seed" | "e8-release-recovery"),
        "Redis persistence is scoped to the two-process recovery fixture");
    ensure!(scenario != "r3-seed" || redis_port.is_some(), "Persistence seed requires the isolated Redis fixture");
    let factory: Box<dyn ExecutionClientFactory> = if matches!(scenario.as_str(), "r4-prior-active-observe" | "public-rates" | "public-mass" | "public-replay" | "commission-bootstrap-empty" | "startup-stop" | "startup-hosted-stop" | "startup-timeout" | "runtime-stop" | "runtime-private-stop" | "runtime-timeout-recovery") {
        ensure!(config.trader.front.library.is_absolute()
            && config.trader.front.library.file_name().is_some_and(|name| name == "fixture-trader.so"),
            "Isolated fixture required");
        Box::new(crate::factories::CtpExecutionClientFactory)
    } else { Box::new(FixtureFactory) };
    use nautilus_common::logging::logger::LoggerConfig;
    let logging = if !runtime_recovery && std::env::var_os("NAUTILUS_LOG").is_some() {
        LoggerConfig::from_env()?
    } else {
        LoggerConfig::from_spec("stdout=Warn;is_colored=false")?
    };
    let mut exec_config = LiveExecutionEngineConfig {
        reconciliation: true, load_cache: redis_port.is_some() && matches!(scenario.as_str(), "public-replay" | "r3-covered" | "r4-rollover" | "r3-unconfirmed" | "r3-unconfirmed-ambiguous" | "e8-release-recovery"),
        generate_missing_orders: false,
        reconciliation_instrument_ids,
        ..Default::default()
    };
    if runtime_abort {
        exec_config.open_check_interval_secs = Some(1.0);
        exec_config.open_check_lookback_mins = None;
        // Exercise the actual runtime check immediately after startup,
        // without changing timing or lookback for other fixtures.
        exec_config.reconciliation_startup_delay_secs = 0.0;
        if runtime_recovery {
            // A complete follow-up report must be allowed to carry a
            // terminal order, not merely an open-order omission.
            exec_config.open_check_open_only = false;
            exec_config.open_check_threshold_ms = 0;
        }
    }
    let mut builder = LiveNode::builder(TraderId::from("TESTER-001"), Environment::Sandbox)?
        .with_logging(logging)
        .with_delay_post_stop_secs(0)
        .with_exec_engine_config(exec_config)
        .add_exec_client_with_routing(Some("CTP".into()), factory, Box::new(config), routing)?;
    if runtime_abort {
        // Keep startup and runtime report collection within the host
        // deadline, leaving time to stop before the native query times out.
        builder = builder.with_timeout_reconciliation_secs(if runtime_recovery { 8 } else { 20 });
    }
    if startup_abort {
        // Core owns the startup deadline; the native query deadline is 25s.
        // Give the explicit-stop case time to observe the native marker.
        builder = builder.with_timeout_reconciliation_secs(if scenario == "startup-stop" { 20 } else { 8 });
    }
    if let Some(port) = redis_port {
        use nautilus_common::cache::config::CacheConfig;
        use nautilus_infrastructure::redis::cache::RedisCacheConfig;
        ensure!(port != 0, "Invalid isolated Redis port");
        builder = builder.with_cache_config(CacheConfig {
            use_instance_id: false, flush_on_start: false, ..Default::default()
        }).with_cache_database_factory(Box::new(RedisCacheConfig {
            host: Some("127.0.0.1".into()), port: Some(port), ..Default::default()
        }));
    }
    let mut node = builder.build()?;
    if lifecycle_tif(&scenario).is_some() || scenario.starts_with("e5-market-") || scenario.starts_with("e8-release-") {
        node.kernel().cache().borrow_mut().add_instrument(definition.clone().into())?;
        if scenario == "e5-list-mixed" {
            node.kernel().cache().borrow_mut().add_instrument(commands::tests::market_contract(CtpExchange::Dce))?;
        }
    }
    if let Some(other) = other_definition {
        node.kernel().cache().borrow_mut().add_instrument(other.into())?;
    }
    if matches!(mass_scope.as_deref(), Some("funded-submit" | "funded-bad-ref")) {
        node.kernel().cache().borrow_mut().add_instrument(definition.clone().into())?;
    }
    if scenario == "e8-release-halted" {
        node.kernel().risk_engine().borrow_mut().set_trading_state(nautilus_model::enums::TradingState::Halted);
    }
    let terminal = Rc::new(RefCell::new(None));
    let opening_position = Rc::new(RefCell::new(None));
    if scenario.contains("-roundtrip") {
        use nautilus_model::identifiers::StrategyId;
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        cache.add_instrument(definition.clone().into())?;
        let strategy = if scenario.ends_with("-claimed") { StrategyId::from("FIXTURE-001") } else { StrategyId::external() };
        cache.set_strategy_oms_type(strategy, fixture_oms(&scenario));
        drop(cache);
        if !strategy.is_external() { node.register_external_order_claims(strategy, &[fee_id])?; }
    } else if scenario.starts_with("e9-external-close-") {
        use nautilus_core::UUID4;
        use nautilus_model::{enums::{LiquiditySide, OrderType}, events::OrderEventAny,
            identifiers::StrategyId, orders::{LimitOrder, OrderAny}, position::Position};
        let instrument: nautilus_model::instruments::InstrumentAny = definition.clone().into();
        let trader = TraderId::from("TESTER-001");
        let unclaimed = scenario.contains("-unclaimed") && scenario != "e9-external-close-unclaimed";
        let fallback = scenario.contains("-fallback");
        let strategy = if fallback && scenario.ends_with("-missing") { StrategyId::from("OTHER-002") }
            else if unclaimed || fallback { StrategyId::external() } else { StrategyId::from("FIXTURE-001") };
        let account = if (unclaimed || fallback) && scenario.ends_with("-other") { AccountId::from("CTP-OTHER") } else { AccountId::from("CTP-TEST") };
        let owner = ClientOrderId::from("O-OPEN");
        let client = ClientId::from("CTP");
        let joint = scenario.contains("-joint");
        let day = if joint && !scenario.ends_with("-mixed") { "20261201" } else { "20261130" };
        let at = native_facts::event_time(day, if joint { "08:59:00" } else { "09:00:00" })?;
        let venue = native_facts::order_id(fee_id, day, "42")?;
        let oms = fixture_oms(&scenario);
        let position_id = if oms == OmsType::Netting && strategy.is_external() && !scenario.ends_with("-legacy") {
            nautilus_common::cache::external_netting_position_id(fee_id, account)
        } else if oms == OmsType::Netting {
            PositionId::new(format!("{fee_id}-{strategy}"))
        } else {
            PositionId::from("P-CLAIMED")
        };
        let px = Price::from("3100");
        let seed_qty = if scenario.ends_with("-fallback-shared") { 3 } else if scenario.ends_with("-fallback-shared-over") { 2 } else { 1 };
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        cache.add_instrument(instrument.clone())?;
        cache.set_strategy_oms_type(strategy, oms);
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, fee_id, owner, OrderSide::Buy, Quantity::from(seed_qty), px,
            TimeInForce::Day, None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, None, UUID4::new(), at,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
        )))?;
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, false, None,
        )))?;
        let fill_at = native_facts::event_time(day, if scenario.ends_with("-joint-history") { "09:00:03" } else if joint { "08:59:01" } else { "09:00:01" })?;
        let fill = OrderFilled::new(trader, strategy, fee_id, owner, venue, account,
            native_facts::trade_id(fee_id, day, "75")?, OrderSide::Buy, OrderType::Limit,
            Quantity::from(seed_qty), px, Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(),
            fill_at, fill_at, joint, Some(position_id), Some(Money::from(format!("{} CNY", 2 * seed_qty).as_str())), None, None);
        order.apply(OrderEventAny::Filled(fill.clone()))?;
        cache.add_order(order, Some(position_id), Some(client), false)?;
        cache.add_position(&Position::new(&instrument, fill.clone()), oms)?;
        if scenario.ends_with("-ambiguous") || scenario.starts_with("e9-external-close-hedging-indexed") || scenario.ends_with("-fallback-indexed") {
            let mut second = fill;
            let second_strategy = if scenario.ends_with("-fallback-indexed") { StrategyId::from("FIXTURE-001") } else { strategy };
            second.strategy_id = second_strategy;
            second.position_id = Some(if oms == OmsType::Netting { PositionId::new(format!("{fee_id}-{second_strategy}")) } else { PositionId::from("P-SECOND") });
            second.client_order_id = ClientOrderId::from("O-SECOND");
            second.venue_order_id = native_facts::order_id(fee_id, day, "44")?;
            second.trade_id = native_facts::trade_id(fee_id, day, "77")?;
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, second_strategy, fee_id, second.client_order_id, OrderSide::Buy, Quantity::from(1), px,
                TimeInForce::Day, None, false, false, false, None, None, None, None, None,
                None, None, None, None, None, None, UUID4::new(), at,
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(trader, second_strategy, fee_id,
                second.client_order_id, account, UUID4::new(), at, at, None)))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(trader, second_strategy, fee_id,
                second.client_order_id, second.venue_order_id, account, UUID4::new(), at, at, false, None)))?;
            order.apply(OrderEventAny::Filled(second.clone()))?;
            cache.add_order(order, second.position_id, Some(client), false)?;
            cache.add_position(&Position::new(&instrument, second), oms)?;
        }
        if scenario.starts_with("e9-external-close-hedging-indexed") {
            let at = native_facts::event_time("20261201", "09:00:00")?;
            let mut targets = vec![("O-EXTERNAL-CLOSE", "43", position_id)];
            if scenario == "e9-external-close-hedging-indexed-both" {
                targets.push(("O-EXTERNAL-CLOSE-SECOND", "45", PositionId::from("P-SECOND")));
            }
            for (owner, system, target) in targets {
                let owner = ClientOrderId::from(owner);
                let venue = native_facts::order_id(fee_id, "20261201", system)?;
                let order = OrderAny::Limit(LimitOrder::new(
                    trader, strategy, fee_id, owner, OrderSide::Sell,
                    Quantity::from(if scenario == "e9-external-close-hedging-indexed-over" { 2 } else { 1 }), px,
                    TimeInForce::Day, None, false, true, false, None, None, None, None, None,
                    None, None, None, None, None, None, UUID4::new(), at,
                ));
                let mut init = order.init_event().clone();
                init.reconciliation = true;
                let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)])?;
                order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                    trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
                )))?;
                order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                    trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, true, None,
                )))?;
                cache.add_order(order, Some(target), Some(client), false)?;
            }
        }
        if joint && oms == OmsType::Hedging {
            let competing = scenario.contains("-competitor");
            if !competing || scenario.ends_with("-indexed") {
                let (name, system, side, quantity, reduce_only) = if competing {
                    ("O-JOINT-CLOSE", "43", OrderSide::Sell, 1, true)
                } else {
                    ("O-JOINT-ADD", "45", OrderSide::Buy, if scenario.contains("-partial") { 2 } else { 1 }, false)
                };
                let owner = ClientOrderId::from(name);
                let at = native_facts::event_time("20261201", "09:00:00")?;
                let venue = native_facts::order_id(fee_id, "20261201", system)?;
                let order = OrderAny::Limit(LimitOrder::new(
                    trader, strategy, fee_id, owner, side, Quantity::from(quantity),
                    if scenario.ends_with("-prices") { Price::from("3120") } else { px },
                    TimeInForce::Day, None, false, reduce_only, false, None, None, None, None, None,
                    None, None, None, None, None, None, UUID4::new(), at,
                ));
                let mut init = order.init_event().clone();
                init.reconciliation = reduce_only;
                let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)])?;
                order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                    trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
                )))?;
                order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                    trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, reduce_only, None,
                )))?;
                cache.add_order(order, Some(position_id), Some(client), false)?;
            }
        }
        if fallback {
            let claimed = StrategyId::from("FIXTURE-001");
            let other = StrategyId::from("OTHER-002");
            cache.set_strategy_oms_type(claimed, OmsType::Netting);
            cache.set_strategy_oms_type(other, OmsType::Netting);
            let mut recovered = Vec::new();
            if scenario.contains("-fallback-shared") {
                recovered.push(("O-OTHER-CLOSE", "45", other, OrderSide::Sell, None));
                recovered.push(("O-EXTERNAL-CLOSE", "46", StrategyId::external(), OrderSide::Sell, None));
            } else if scenario.ends_with("-fallback-indexed") {
                recovered.push(("O-INDEXED-CLOSE", "43", claimed, OrderSide::Sell, Some(position_id)));
            } else if scenario.ends_with("-fallback-competing") {
                recovered.push(("O-COMPETING-OPEN", "45", claimed, OrderSide::Buy, None));
            }
            for (owner, system, strategy, side, target) in recovered {
                let owner = ClientOrderId::from(owner);
                let at = native_facts::event_time("20261201", "09:00:00")?;
                let venue = native_facts::order_id(fee_id, "20261201", system)?;
                let order = OrderAny::Limit(LimitOrder::new(
                    trader, strategy, fee_id, owner, side, Quantity::from(1), px,
                    TimeInForce::Day, None, false, side == OrderSide::Sell, false, None, None, None, None, None,
                    None, None, None, None, None, None, UUID4::new(), at,
                ));
                let mut init = order.init_event().clone();
                init.reconciliation = side == OrderSide::Sell;
                let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)])?;
                order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                    trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
                )))?;
                order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                    trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, true, None,
                )))?;
                cache.add_order(order, target, Some(client), false)?;
            }
        }
        cache.build_index();
        drop(cache);
        opening_position.replace(Some(position_id));
        if !unclaimed && !matches!(scenario.as_str(), "e9-external-close-unclaimed" | "e9-external-close-terminal") {
            node.register_external_order_claims(if fallback { StrategyId::from("FIXTURE-001") } else { strategy }, &[fee_id])?;
        }
    }
    if scenario.starts_with("e7-netting-gross-") {
        use nautilus_core::UUID4;
        use nautilus_model::{enums::{LiquiditySide, OrderType}, events::OrderEventAny,
            identifiers::StrategyId, orders::{LimitOrder, OrderAny}, position::Position};
        let instrument: nautilus_model::instruments::InstrumentAny = definition.clone().into();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        cache.add_instrument(instrument.clone())?;
        for (name, strategy, side, sys, trade) in [
            ("O-GROSS-LONG", "FIXTURE-001", OrderSide::Buy, "42", "74"),
            ("O-GROSS-SHORT", "OTHER-002", OrderSide::Sell, "43", "75"),
        ] {
            let strategy = StrategyId::from(strategy);
            let owner = ClientOrderId::from(name);
            let oms = if side == OrderSide::Sell && scenario == "e7-netting-gross-mixed" {
                OmsType::Hedging
            } else { OmsType::Netting };
            cache.set_strategy_oms_type(strategy, oms);
            let missing = side == OrderSide::Sell && scenario == "e7-netting-gross-fill";
            let day = if missing { "20261201" } else { "20261130" };
            let at = native_facts::event_time(day, "09:00:00")?;
            let venue = native_facts::order_id(fee_id, day, sys)?;
            let price = Price::from("3100");
            let position_id = PositionId::new(format!("{fee_id}-{strategy}"));
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, strategy, fee_id, owner, side, Quantity::from(1), price,
                TimeInForce::Day, None, false, false, false, None, None, None, None, None,
                None, None, None, None, None, Some(vec!["ctp.offset=OPEN".into()]), UUID4::new(), at,
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
            )))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, false, None,
            )))?;
            if missing {
                cache.add_order(order, None, Some(client), false)?;
            } else {
                let trade = TradeId::new_checked(format!("{fee_id}:{day}:{trade}"))?;
                let fill_at = native_facts::event_time(day, "09:00:01")?;
                let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), day.into())]
                    .into_iter().collect();
                let fill = OrderFilled::new(trader, strategy, fee_id, owner, venue, account, trade,
                    side, OrderType::Limit, Quantity::from(1), price, Currency::CNY(),
                    LiquiditySide::NoLiquiditySide, UUID4::new(), fill_at, fill_at, false,
                    Some(position_id), Some(Money::from("2 CNY")), Some(info), None);
                order.apply(OrderEventAny::Filled(fill.clone()))?;
                cache.add_order(order, Some(position_id), Some(client), false)?;
                cache.add_position(&Position::new(&instrument, fill), oms)?;
            }
        }
        cache.build_index();
    }
    if matches!(scenario.as_str(), "e2-split-reducing" | "e3-split-reducing") {
        use nautilus_core::UUID4;
        use nautilus_model::{enums::{LiquiditySide, OrderType, TradingState},
            events::OrderEventAny, identifiers::StrategyId,
            orders::{LimitOrder, OrderAny}, position::Position};
        let instrument = commands::tests::contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("FIXTURE-001");
        let account = AccountId::from("CTP-TEST");
        let position_id = PositionId::from("P-SPLIT");
        let px = Price::from("3100");
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        cache.add_instrument(instrument.clone())?;
        let mut position: Option<Position> = None;
        for (name, day, sys, trade) in [
            ("O-OPEN-YESTERDAY", "20261130", "124", "74"),
            ("O-OPEN-TODAY", "20261201", "123", "73"),
        ] {
            let owner = ClientOrderId::from(name);
            let venue = native_facts::order_id(id, day, sys)?;
            let trade = TradeId::new_checked(format!("{id}:{day}:{trade}"))?;
            let accepted = native_facts::event_time(day, "09:00:00")?;
            let at = native_facts::event_time(day, "09:00:01")?;
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, strategy, id, owner, OrderSide::Buy, Quantity::from(1), px,
                TimeInForce::Day, None, false, false, false, None, None, None, None, None,
                None, None, None, None, None, Some(vec!["ctp.offset=OPEN".into()]), UUID4::new(), accepted,
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, id, owner, account, UUID4::new(), accepted, accepted, None,
            )))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, id, owner, venue, account, UUID4::new(), accepted, accepted, false, None,
            )))?;
            let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), day.into())]
                .into_iter().collect();
            let fill = OrderFilled::new(trader, strategy, id, owner, venue, account, trade,
                OrderSide::Buy, OrderType::Limit, Quantity::from(1), px, Currency::CNY(),
                LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
                Some(position_id), Some(Money::from("2 CNY")), Some(info), None);
            order.apply(OrderEventAny::Filled(fill.clone()))?;
            if let Some(position) = &mut position { position.apply(&fill); }
            else { position = Some(Position::new(&instrument, fill)); }
            cache.add_order(order, Some(position_id), Some(ClientId::from("CTP")), false)?;
        }
        cache.add_position(&position.unwrap(), OmsType::Hedging)?;
        cache.build_index();
        drop(cache);
        opening_position.replace(Some(position_id));
        node.kernel().risk_engine().borrow_mut().set_trading_state(TradingState::Reducing);
    }
    if redis_port.is_none() && matches!(scenario.as_str(), "r3-covered" | "r3-physical-refresh" | "r3-working" | "r3-close-working" | "e6-hedging-recovery" | "e6-netting-recovery" | "r3-close-offset-conflict" | "r4-rollover" | "r4-prior-active-conflict" | "r4-prior-active-observe" | "r3-recovered-close-fill") {
        use nautilus_core::UUID4;
        use nautilus_model::{enums::{LiquiditySide, OrderType}, identifiers::StrategyId,
            orders::{LimitOrder, OrderAny}, events::OrderEventAny, position::Position};
        let instrument = if working_close_recovery(&scenario) { definition.clone().into() } else { commands::tests::contract() };
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("FIXTURE-001");
        let client_order = ClientOrderId::from("O-OPEN");
        let account = AccountId::from("CTP-TEST");
        let venue = native_facts::order_id(id, "20261201", "42")?;
        let trade = TradeId::new_checked(format!("{id}:20261201:75"))?;
        let position_id = if fixture_oms(&scenario) == OmsType::Netting {
            PositionId::new(format!("{id}-{strategy}"))
        } else { PositionId::from("P-RECOVERED") };
        let accepted = native_facts::event_time("20261201", "09:00:00")?;
        let at = native_facts::event_time("20261201", "09:00:01")?;
        let px = Price::from("3100");
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, id, client_order, OrderSide::Buy, Quantity::from(1), px,
            TimeInForce::Day, None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, if scenario == "r3-working" { None }
                else { Some(vec!["ctp.offset=OPEN".into()]) }, UUID4::new(), accepted,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, id, client_order, account, UUID4::new(), accepted, accepted, None,
        )))?;
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, id, client_order, venue, account, UUID4::new(), accepted, accepted, false, None,
        )))?;
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        if !matches!(scenario.as_str(), "r3-working" | "r4-prior-active-conflict" | "r4-prior-active-observe") {
            let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), "20261201".into())]
                .into_iter().collect();
            let fill = OrderFilled::new(trader, strategy, id, client_order, venue, account, trade,
                OrderSide::Buy, OrderType::Limit, Quantity::from(1), px, Currency::CNY(),
                LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
                Some(position_id), Some(Money::from("2 CNY")), Some(info), None);
            order.apply(OrderEventAny::Filled(fill.clone()))?;
            let position = Position::new(&instrument, fill);
            cache.add_instrument(instrument)?;
            cache.add_order(order, Some(position_id), Some(ClientId::from("CTP")), false)?;
            cache.add_position(&position, fixture_oms(&scenario))?;
            opening_position.replace(Some(position_id));
            if working_close_recovery(&scenario) || matches!(scenario.as_str(), "r3-close-offset-conflict" | "r3-recovered-close-fill") {
                let close_id = ClientOrderId::from("O-CLOSE");
                let close_venue = native_facts::order_id(id, "20261201", "43")?;
                let at = native_facts::event_time("20261201", "09:01:00")?;
                let tags = if scenario == "r3-close-offset-conflict" {
                    Some(vec!["ctp.offset=CLOSE_YESTERDAY".into()])
                } else {
                    None // Recover the selected offset from the confirmed native order.
                };
                let mut close = OrderAny::Limit(LimitOrder::new(
                    trader, strategy, id, close_id, OrderSide::Sell, Quantity::from(1), px,
                    TimeInForce::Day, None, false, !scenario.starts_with("e6-"), false, None, None, None, None, None,
                    None, None, None, None, None, tags, UUID4::new(), at,
                ));
                close.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                    trader, strategy, id, close_id, account, UUID4::new(), at, at, None,
                )))?;
                close.apply(OrderEventAny::Accepted(OrderAccepted::new(
                    trader, strategy, id, close_id, close_venue, account, UUID4::new(), at, at, false, None,
                )))?;
                cache.add_order(close, (fixture_oms(&scenario) == OmsType::Hedging).then_some(position_id),
                    Some(ClientId::from("CTP")), false)?;
            }
        } else {
            cache.add_instrument(instrument)?;
            cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
        }
        cache.build_index();
    }
    if matches!(scenario.as_str(), "r4-prior-active-observe" | "public-rates" | "public-mass" | "public-replay" | "external-cancel-retry" | "batch-cancel" | "cancel-all" | "batch-cancel-rejected" | "batch-cancel-late" | "modify-denied" | "batch-modify-denied" | "cancel-denied" | "batch-cancel-denied" | "runtime-stop" | "runtime-private-stop" | "runtime-timeout-recovery") {
        node.kernel().cache().borrow_mut().add_instrument(definition.into())?;
        node.register_external_order_claims("FIXTURE-001".into(), &[fee_id])?;
    }
    if canceled_recovery.is_some() {
        use nautilus_core::UUID4;
        use nautilus_model::{events::OrderEventAny, orders::{LimitOrder, OrderAny}};
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("FIXTURE-001");
        let owner = ClientOrderId::from("O-CANCELED-RECOVERY");
        let account = AccountId::from("CTP-TEST");
        let day = std::env::var("CTP_FIXTURE_LOGIN_DAY")?;
        let venue = native_facts::order_id(fee_id, &day, "123")?;
        let at = native_facts::event_time(&day, "00:00:00")?;
        let quantity = Quantity::from(if partial_recovery { 2 } else { 1 });
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, fee_id, owner, OrderSide::Buy, quantity, Price::from("3100"),
            TimeInForce::Day, None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, Some(vec!["ctp.offset=OPEN".into()]), UUID4::new(), at,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, fee_id, owner, account, UUID4::new(), at, at, None,
        )))?;
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, fee_id, owner, venue, account, UUID4::new(), at, at, false, None,
        )))?;
        order.apply(OrderEventAny::Canceled(OrderCanceled::new(
            trader, strategy, fee_id, owner, UUID4::new(), at, at, false,
            Some(venue), Some(account), None, None,
        )))?;
        let cache = node.kernel().cache();
        let mut cache = cache.borrow_mut();
        cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
        cache.build_index();
    }
    let handle = node.handle();
    let core_cache = node.kernel().cache();
    node.add_strategy(FixtureStrategy {
        core_cache,
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("FIXTURE-001".into()), order_id_tag: Some("001".into()),
            oms_type: Some(fixture_oms(&scenario)), ..Default::default()
        }),
        handle: handle.clone(), scenario: scenario.clone(), fee_mode: fee_mode.clone(), instrument_id: fee_id, opening_position: opening_position.clone(),
        terminal: terminal.clone(), availability_close_sent: false, rejected_cancel: None, local_denials: 0,
    })?;
    let cache = node.kernel().cache();
    let release_handler = (scenario.starts_with("e8-release-") && scenario != "e8-release-recovery").then(|| {
        let cache = cache.clone();
        let handler = TypedHandler::from(move |event: &nautilus_model::events::OrderEventAny| {
            if let nautilus_model::events::OrderEventAny::Emulated(event) = event {
                {
                    let cache = cache.borrow();
                    let order = cache.order(&event.client_order_id).unwrap();
                    assert_eq!(order.status(), OrderStatus::Emulated);
                    assert!(order.venue_order_id().is_none());
                    assert!(!commands::native_initialization(&order).unwrap().1);
                }
                let at = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
                nautilus_common::live::runner::get_data_event_sender().send(DataEvent::Data(Data::Quote(
                    nautilus_model::data::QuoteTick::new(fee_id, Price::from("3099"), Price::from("3101"),
                        Quantity::from(10), Quantity::from(10), at, at),
                ))).unwrap();
                println!("Fixture observed held order before trigger quote");
            }
        });
        msgbus::subscribe_order_events("events.order.FIXTURE-001".into(), handler.clone(), None);
        handler
    });
    // The standard Portfolio account-state topic is published only after
    // Core applies the report. No polling, artificial delay or shadow ledger.
    let seed = scenario == "r3-seed";
    let final_balance = Money::from(if seed { "999998 CNY" } else if matches!(fee_mode.as_str(), "rates" | "settlement-cents" | "settlement-rates") { "999993.75 CNY" } else { "999995 CNY" });
    let final_free = if seed { Money::from("996898 CNY") } else { final_balance };
    let final_locked = Money::from(if seed { "3100 CNY" } else { "0 CNY" });
    let report_seen = Rc::new(RefCell::new(false));
    let recovered_fill = scenario == "r3-recovered-close-fill";
    let handler = matches!(scenario.as_str(), "r1-fill" | "r3-seed" | "r3-covered" | "r4-rollover" | "r3-recovered-close-fill").then(|| {
        let cache = cache.clone();
        let handle = handle.clone();
        let terminal = terminal.clone();
        let report_seen = report_seen.clone();
        let handler = TypedHandler::from(move |event: &AccountState| {
            if !event.balances.iter().any(|balance| balance.total == final_balance) {
                return;
            }
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
            assert!(event.is_reported);
            let cache = cache.borrow();
            let account = cache.account(&event.account_id).expect("Core owns reported account");
            assert!(!account.calculated_account_state());
            assert_eq!(account.balance_total(Some(Currency::CNY())), Some(final_balance));
            assert_eq!(account.balance_free(Some(Currency::CNY())), Some(final_free));
            assert_eq!(account.balance_locked(Some(Currency::CNY())), Some(final_locked));
            assert_eq!(account.last_event().unwrap().event_id, event.event_id);
            *report_seen.borrow_mut() = true;
            let stop = if recovered_fill {
                let kind = CloseAvailability::data_type(AccountId::from("CTP-TEST"), "rb2701-XSGE.CTP".parse().unwrap());
                cache.custom_data(&kind).and_then(|data| {
                    data.data.as_any().downcast_ref::<CloseAvailability>().map(|view|
                        view.inventory.as_ref().is_some_and(|rows| rows.iter().all(|row|
                            row.dated_buckets().is_ok_and(|(t,y)| t.quantity == Quantity::from(0)
                                && t.reserved == Quantity::from(0) && y.quantity == Quantity::from(0)
                                && y.reserved == Quantity::from(0)))))
                }).unwrap_or(false)
            } else { true };
            drop(account);
            drop(cache);
            if stop { handle.stop(); }
        });
        msgbus::subscribe_account_state("events.account.CTP-TEST".into(), handler.clone(), None);
        handler
    });
    let ambiguous_cancel_handler = (scenario == "cancel-unknown").then(|| {
        let cache = cache.clone();
        let handle = handle.clone();
        let terminal = terminal.clone();
        let handler = TypedHandler::from(move |event: &AccountState| {
            if !event.balances.iter().any(|balance| balance.total == Money::from("1000001 CNY")) {
                return;
            }
            assert!(event.is_reported);
            let cache = cache.borrow();
            let order = cache.order(&ClientOrderId::from("O-OPEN")).expect("Core cancel target");
            assert_eq!(order.status(), OrderStatus::PendingCancel);
            assert!(order.venue_order_id().is_some());
            assert!(order.trade_ids().is_empty());
            terminal.replace(Some(OrderStatus::PendingCancel));
            handle.stop();
        });
        msgbus::subscribe_account_state("events.account.CTP-TEST".into(), handler.clone(), None);
        handler
    });
    // Locked Core: Hosted mode has no signal future to wake a pending
    // startup mass-status collection. Its handle only sets STOP_REQUESTED.
    // Owned mode owns SIGTERM and can interrupt that same collection.
    let mode = if scenario == "startup-stop" { NodeRunMode::Owned } else { NodeRunMode::Hosted };
    let run = if fee_mode == "unknown" {
        let engine = node.kernel().exec_engine().clone();
        let stopped = async {
            tokio::time::timeout(Duration::from_secs(20), async {
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                loop {
                    let submitted = cache.try_borrow().is_ok_and(|cache|
                        cache.order(&ClientOrderId::from("O-OPEN"))
                            .is_some_and(|order| order.venue_order_id().is_some()));
                    let disconnected = engine.try_borrow().is_ok_and(|engine|
                        engine.get_client(&ClientId::from("CTP"))
                            .is_some_and(|client| !client.is_connected()));
                    if submitted && disconnected { break; }
                    tick.tick().await;
                }
            }).await.context("Missing unpriced fill session stop")?;
            handle.stop();
            Ok::<(), anyhow::Error>(())
        };
        let (run, stopped) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(45), node.run_with_mode(mode)), stopped,
        );
        stopped?;
        run
    } else if runtime_recovery {
        let marker = pending_order.as_ref().context("Missing runtime query marker")?;
        let finish_marker = marker.with_extension("finish");
        ensure!(!finish_marker.exists(), "Runtime completion marker must start absent");
        let complete_late = async {
            tokio::time::timeout(Duration::from_secs(15), async {
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                while !marker.is_file() || *terminal.borrow() != Some(OrderStatus::Accepted) {
                    tick.tick().await;
                }
            }).await.context("Missing partial query and private Core order")?;
            // Only the fixture controls the delayed SDK terminal response.
            // The Core report deadline is 8s, the native deadline is 25s.
            // The Python runner also requires Core's actual timeout warning.
            tokio::time::sleep(Duration::from_secs(9)).await;
            assert_eq!(handle.state(), nautilus_live::node::NodeState::Running);
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Accepted));
            std::fs::write(finish_marker, b"finish abandoned runtime query")?;
            Ok::<(), anyhow::Error>(())
        };
        let (run, completed) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(45), node.run_with_mode(mode)),
            complete_late,
        );
        completed?;
        run
    } else if matches!(scenario.as_str(), "startup-stop" | "startup-hosted-stop" | "runtime-stop") {
        // Marker proves the native query is pending and the Owned signal
        // future has already been polled. This isolated, exact test process
        // is the only target of the signal, never cargo or the parent shell.
        let marker = pending_order.as_ref().context("Missing pending-query marker")?;
        let stop = async {
            tokio::time::timeout(Duration::from_secs(20), async {
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                while !marker.exists() { tick.tick().await; }
                if scenario == "startup-stop" {
                    assert_eq!(handle.state(), nautilus_live::node::NodeState::Starting);
                    let status = std::process::Command::new("kill")
                        .arg("-TERM").arg(std::process::id().to_string()).status()?;
                    ensure!(status.success(), "Failed to signal isolated Owned node");
                    println!("Fixture requested Owned startup SIGTERM");
                } else {
                    let expected = if scenario == "startup-hosted-stop" {
                        nautilus_live::node::NodeState::Starting
                    } else {
                        nautilus_live::node::NodeState::Running
                    };
                    assert_eq!(handle.state(), expected);
                    handle.stop();
                    assert!(handle.should_stop());
                    println!("Fixture requested Hosted handle stop");
                }
                Ok::<(), anyhow::Error>(())
            }).await.context("Native pending query was never observed")?
        };
        let (run, stopped) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(45), node.run_with_mode(mode)),
            stop,
        );
        stopped?;
        run
    } else {
        tokio::time::timeout(Duration::from_secs(45), node.run_with_mode(mode)).await
    };
    if let Some(handler) = &release_handler {
        msgbus::unsubscribe_order_events("events.order.FIXTURE-001".into(), handler);
    }
    if let Some(handler) = &ambiguous_cancel_handler {
        msgbus::unsubscribe_account_state("events.account.CTP-TEST".into(), handler);
    }
    if let Some(handler) = &handler {
        msgbus::unsubscribe_account_state("events.account.CTP-TEST".into(), handler);
    }
    if run.is_err() { handle.stop(); }
    let run = run.context("Fixture timed out before terminal event or authoritative funds report")?;
    if scenario.contains("-roundtrip-dual") {
        let oms = fixture_oms(&scenario);
        let both = scenario.ends_with("-both") || scenario.ends_with("-missing");
        let long = scenario.ends_with("-long");
        let short = scenario.ends_with("-short");
        let tail = scenario.ends_with("-tail");
        let open_only = scenario.ends_with("-open-only");
        let blocked = oms == OmsType::Netting || both || scenario.ends_with("-tie")
            || scenario.ends_with("-ambiguous") || scenario.ends_with("-over");
        if blocked {
            let error = run.expect_err("Unrepresentable dual-sided startup must fail");
            let reason = if scenario.ends_with("-both") { "CTP gross dual-sided position cannot be reconciled at startup" }
                else if scenario.ends_with("-missing") { "CTP projected Core gross position cannot be reconciled" }
                else if scenario.ends_with("-ambiguous") { "CTP same-batch Hedging close lacks a unique opening order" }
                else if scenario.ends_with("-over") { "CTP same-batch close exceeds prior opening exposure" }
                else { "CTP same-batch fills have ambiguous execution order" };
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(terminal.borrow().is_none());
        } else {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            let positions = cache.positions_refs(None, None, None, None, None);
            if blocked {
                assert!(orders.is_empty());
                assert!(positions.is_empty());
            } else {
                assert_eq!(orders.len(), if tail { 6 } else { 4 });
                assert_eq!(positions.len(), if tail { 4 } else if open_only { 3 } else { 2 });
                let mut expected = vec![
                    ("42", "75", OrderSide::Buy, if long { 2 } else { 1 }, false),
                    ("43", "76", OrderSide::Sell, 1, true),
                    ("45", "78", OrderSide::Sell, if short { 2 } else { 1 }, false),
                    ("46", "79", OrderSide::Buy, 1, true),
                ];
                if tail {
                    expected.extend([("47", "80", OrderSide::Buy, 1, false), ("48", "81", OrderSide::Buy, 1, false)]);
                } else if open_only {
                    expected.retain(|(system, ..)| *system != "43");
                    expected.push(("47", "80", OrderSide::Buy, 1, false));
                }
                let mut associations = std::collections::HashMap::new();
                for (system, trade, side, qty, reduce_only) in expected {
                    let venue = native_facts::order_id(fee_id, "20261201", system)?;
                    let order = cache.order(cache.client_order_id(&venue).unwrap()).unwrap();
                    assert_eq!(order.status(), OrderStatus::Filled);
                    assert_eq!(order.order_side(), side);
                    assert_eq!(order.is_reduce_only(), reduce_only);
                    assert_eq!(order.strategy_id().is_external(), !scenario.ends_with("-claimed"));
                    assert_eq!(order.filled_qty(), Quantity::from(qty));
                    assert_eq!(order.trade_ids(), vec![&native_facts::trade_id(fee_id, "20261201", trade)?]);
                    let fee = if reduce_only { 3 * qty } else { 2 * qty };
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from(format!("{fee} CNY").as_str())));
                    let target = order.position_id().unwrap();
                    assert_eq!(cache.oms_type(&target), Some(OmsType::Hedging));
                    associations.insert(system, target);
                }
                if !open_only { assert_eq!(associations["42"], associations["43"]); }
                assert_eq!(associations["45"], associations["46"]);
                assert_ne!(associations["42"], associations["45"]);
                let long_position = cache.position(&associations["42"]).unwrap();
                let short_position = cache.position(&associations["45"]).unwrap();
                assert_eq!(long_position.quantity, Quantity::from(u64::from(long || open_only)));
                assert_eq!(short_position.quantity, Quantity::from(u64::from(short)));
                assert_eq!(long_position.entry, OrderSide::Buy);
                assert_eq!(short_position.entry, OrderSide::Sell);
                assert_eq!(long_position.events.len(), if open_only { 1 } else { 2 });
                assert_eq!(short_position.events.len(), 2);
                if tail || open_only {
                    assert_ne!(associations["47"], associations["42"]);
                    let systems: &[&str] = if tail { &["47", "48"] } else { &["47"] };
                    for system in systems {
                        let position = cache.position(&associations[*system]).unwrap();
                        assert_eq!(position.entry, OrderSide::Buy);
                        assert_eq!(position.quantity, Quantity::from(1));
                        assert_eq!(position.events.len(), 1);
                    }
                    if tail { assert_ne!(associations["47"], associations["48"]); }
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario.contains("-roundtrip") {
        let oms = fixture_oms(&scenario);
        let multiple = scenario.ends_with("-multiple");
        let multi_close = scenario.ends_with("-multi-close");
        let partial_open = scenario.ends_with("-partial-open");
        let partial_close = scenario.ends_with("-partial-close");
        let partial_over = scenario.ends_with("-partial-over");
        let sequential = scenario.ends_with("-sequential");
        let interleaved = scenario.contains("-roundtrip-interleaved");
        let interleaved_over = scenario.ends_with("-interleaved-over");
        let residual = partial_close || (interleaved && !interleaved_over);
        let blocked = scenario.ends_with("-reverse") || scenario.ends_with("-tie")
            || scenario.ends_with("-roundtrip-over") || scenario.ends_with("-yesterday")
            || oms == OmsType::Hedging && (multiple || partial_over || interleaved_over);
        if blocked {
            let error = run.expect_err("Unproven same-batch close must fail startup");
            let reason = if scenario.ends_with("-roundtrip-over") || scenario.ends_with("-reverse") { "CTP same-batch close exceeds prior opening exposure" }
                else if multiple { "CTP same-batch Hedging close lacks a unique opening order" }
                else if partial_over || interleaved_over { "CTP same-batch Hedging close exceeds available full remaining quantity" }
                else if scenario.ends_with("-yesterday") { "CTP same-batch close does not reduce current-day exposure" }
                else { "CTP same-batch fills have ambiguous execution order" };
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(terminal.borrow().is_none());
        } else {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            let positions = cache.positions_refs(None, None, None, None, None);
            if blocked {
                assert!(orders.is_empty());
                assert!(positions.is_empty());
            } else {
                let mut expected_orders = vec![
                    ("42", "75", OrderSide::Buy, if interleaved { 3 } else if multi_close || partial_close { 2 } else { 1 },
                        if partial_open { OrderStatus::Canceled } else { OrderStatus::Filled }),
                    ("43", "76", OrderSide::Sell, if interleaved_over { 3 } else if multiple || interleaved { 2 } else { 1 },
                        if partial_close || partial_over { OrderStatus::Canceled } else { OrderStatus::Filled }),
                ];
                if multiple || sequential {
                    expected_orders.push(("45", "78", OrderSide::Buy, 1, OrderStatus::Filled));
                }
                if multi_close {
                    expected_orders.push(("45", "78", OrderSide::Sell, 1, OrderStatus::Filled));
                }
                if sequential {
                    expected_orders.push(("46", "79", OrderSide::Sell, 1, OrderStatus::Filled));
                }
                assert_eq!(orders.len(), expected_orders.len());
                assert_eq!(positions.len(), if sequential && oms == OmsType::Hedging { 2 } else { 1 });
                for position in &positions {
                    assert_eq!(position.is_closed(), !residual);
                    assert_eq!(position.quantity, Quantity::from(u64::from(residual)));
                    assert_eq!(position.strategy_id.is_external(), !scenario.ends_with("-claimed"));
                    assert_eq!(cache.oms_type(&position.id), Some(oms));
                    if !sequential {
                        assert_eq!(position.events.len(), expected_orders.len() + if interleaved { 2 } else { 0 });
                    } else if oms == OmsType::Hedging {
                        assert_eq!(position.events.len(), 2);
                    }
                }
                let mut associations = std::collections::HashMap::new();
                for (system, trade, side, qty, status) in expected_orders {
                    let venue = native_facts::order_id(fee_id, "20261201", system)?;
                    let owner = cache.client_order_id(&venue).unwrap();
                    let order = cache.order(owner).unwrap();
                    let position_id = order.position_id().unwrap();
                    let position = cache.position(&position_id).unwrap();
                    associations.insert(system, position_id);
                    assert_eq!(order.status(), status);
                    assert_eq!(order.order_side(), side);
                    assert_eq!(order.strategy_id(), position.strategy_id);
                    assert_eq!(order.is_reduce_only(), side == OrderSide::Sell);
                    assert_eq!(order.filled_qty(), Quantity::from(qty));
                    let mut expected_trade_ids = vec![native_facts::trade_id(fee_id, "20261201", trade)?];
                    if interleaved {
                        expected_trade_ids.push(native_facts::trade_id(fee_id, "20261201", if side == OrderSide::Buy { "79" } else { "80" })?);
                    }
                    assert_eq!(order.trade_ids(), expected_trade_ids.iter().collect::<Vec<_>>());
                    let fee = if side == OrderSide::Buy { 2 * qty } else { 3 * qty };
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from(format!("{fee} CNY").as_str())));
                }
                assert_eq!(associations["42"], associations["43"]);
                if sequential {
                    assert_eq!(associations["45"], associations["46"]);
                    assert_eq!(associations["42"] == associations["45"], oms == OmsType::Netting);
                } else if multiple || multi_close {
                    assert_eq!(associations["42"], associations["45"]);
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario.contains("-joint") {
        let competitor = scenario.contains("-competitor");
        let indexed = scenario.ends_with("-indexed");
        let mixed = scenario.ends_with("-mixed");
        let partial = scenario.contains("-partial");
        let blocked = (competitor && !indexed) || scenario.ends_with("-reverse") || scenario.ends_with("-tie")
            || scenario.ends_with("-history") || scenario.ends_with("-yesterday") || scenario.ends_with("-over");
        if blocked {
            let error = run.expect_err("Unproven joint recovery must fail startup");
            let reason = if competitor { "CTP same-batch Hedging close has competing opening exposure" }
                else if scenario.ends_with("-history") { "CTP same-batch addition is not after retained Core position history" }
                else if scenario.ends_with("-tie") { "CTP same-batch addition and reduction have ambiguous execution order" }
                else if scenario.ends_with("-yesterday") { "CTP same-batch addition cannot cover a non-current-day close" }
                else { "CTP same-batch close exceeds prior opening exposure" };
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(terminal.borrow().is_none());
        } else {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let position_id = opening_position.borrow().unwrap();
            let position = cache.position(&position_id).unwrap();
            let orders = cache.orders_refs(None, None, None, None, None);
            let positions = cache.positions_refs(None, None, None, None, None);
            if blocked {
                assert_eq!(position.quantity, Quantity::from(1));
                assert_eq!(position.events.len(), 1);
                assert_eq!(positions.len(), 1);
                assert_eq!(orders.len(), if fixture_oms(&scenario) == OmsType::Hedging && !competitor { 2 } else { 1 });
                if orders.len() == 2 {
                    assert_eq!(cache.order(&ClientOrderId::from("O-JOINT-ADD")).unwrap().status(), OrderStatus::Accepted);
                }
            } else {
                assert!(position.is_closed());
                assert_eq!(positions.len(), if competitor { 2 } else { 1 });
                assert_eq!(orders.len(), if mixed { 4 } else { 3 });
                assert_eq!(position.events.len(), if competitor { 2 } else if mixed { 4 } else { 3 });
                if scenario.ends_with("-prices") {
                    assert_eq!(position.avg_px_open, Decimal::from(3110));
                    assert_eq!(position.avg_px_close, Some(Decimal::from(3130)));
                    let pnl = Decimal::from(40) * position.multiplier.as_decimal() - Decimal::from(10);
                    assert_eq!(position.realized_pnl, Some(Money::from_decimal_exact(pnl, Currency::CNY())?));
                }
                let mut expected = vec![("45", "78", OrderSide::Buy, 1, if partial { OrderStatus::Canceled } else { OrderStatus::Filled }),
                    ("43", "76", OrderSide::Sell, if mixed || competitor { 1 } else { 2 }, OrderStatus::Filled)];
                if mixed { expected.push(("46", "79", OrderSide::Sell, 1, OrderStatus::Filled)); }
                for (system, trade, side, qty, status) in expected {
                    let venue = native_facts::order_id(fee_id, "20261201", system)?;
                    let order = cache.order(cache.client_order_id(&venue).unwrap()).unwrap();
                    assert_eq!(order.status(), status);
                    assert_eq!(order.order_side(), side);
                    assert_eq!(order.strategy_id(), position.strategy_id);
                    let target = order.position_id().unwrap();
                    if competitor && side == OrderSide::Buy {
                        assert_ne!(target, position_id);
                        assert_eq!(cache.position(&target).unwrap().quantity, Quantity::from(1));
                    } else {
                        assert_eq!(target, position_id);
                    }
                    assert_eq!(order.filled_qty(), Quantity::from(qty));
                    assert_eq!(order.trade_ids(), vec![&native_facts::trade_id(fee_id, "20261201", trade)?]);
                    let fee = if side == OrderSide::Buy { 2 * qty } else { 3 * qty };
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from(format!("{fee} CNY").as_str())));
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario.contains("-fallback") {
        let shared = scenario.contains("-fallback-shared");
        let indexed = scenario.ends_with("-indexed");
        let opening_before = scenario.ends_with("-open-before");
        let opening_after = scenario.ends_with("-open-after");
        let blocked = scenario.ends_with("-over") || scenario.ends_with("-ambiguous")
            || scenario.ends_with("-other") || scenario.ends_with("-missing") || scenario.ends_with("-competing");
        if blocked {
            let error = run.expect_err("Unsafe shared EXTERNAL recovery must fail startup");
            let reason = if scenario.ends_with("-over") { "CTP external close fills exceed claimed Core Netting position" }
                else if scenario.ends_with("-competing") { "CTP shared EXTERNAL close has a competing strategy opening" }
                else { "CTP external close lacks a unique open Core position" };
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(terminal.borrow().is_none());
        } else {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let position_id = opening_position.borrow().unwrap();
            let position = cache.position(&position_id).unwrap();
            let orders = cache.orders_refs(None, None, None, None, None);
            let positions = cache.positions_refs(None, None, None, None, None);
            if blocked {
                assert_eq!(position.quantity, Quantity::from(if shared { 2 } else { 1 }));
                assert_eq!(position.events.len(), 1);
                assert_eq!(positions.len(), if scenario.ends_with("-ambiguous") { 2 } else { 1 });
                assert_eq!(orders.len(), if shared { 3 } else if scenario.ends_with("-ambiguous") || scenario.ends_with("-competing") { 2 } else { 1 });
            } else {
                assert!(position.strategy_id.is_external());
                assert_eq!(position.is_closed(), !opening_before);
                assert_eq!(position.events.len(), if shared { 4 } else if opening_before { 1 } else { 2 });
                assert_eq!(positions.len(), if indexed || opening_before || opening_after { 2 } else { 1 });
                assert_eq!(orders.len(), if shared { 4 } else if indexed || opening_before || opening_after { 3 } else { 2 });
                let mut expected = vec![("43", "76", "FIXTURE-001")];
                if shared { expected.extend([("45", "78", "OTHER-002"), ("46", "79", "EXTERNAL")]); }
                for (system, trade, strategy) in expected {
                    let venue = native_facts::order_id(fee_id, "20261201", system)?;
                    let order = cache.order(cache.client_order_id(&venue).unwrap()).unwrap();
                    assert_eq!(order.status(), OrderStatus::Filled);
                    assert!(order.is_reduce_only());
                    assert_eq!(order.strategy_id().as_str(), strategy);
                    let target = if opening_before { PositionId::new(format!("{fee_id}-FIXTURE-001")) } else { position_id };
                    assert_eq!(order.position_id(), Some(target));
                    assert_eq!(order.filled_qty(), Quantity::from(1));
                    assert_eq!(order.trade_ids(), vec![&native_facts::trade_id(fee_id, "20261201", trade)?]);
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from("3 CNY")));
                }
                if indexed || opening_before || opening_after {
                    let id = PositionId::new(format!("{fee_id}-FIXTURE-001"));
                    assert_eq!(cache.position(&id).unwrap().quantity, Quantity::from(u64::from(!opening_before)));
                    if opening_before || opening_after {
                        let venue = native_facts::order_id(fee_id, "20261201", "45")?;
                        let open = cache.order(cache.client_order_id(&venue).unwrap()).unwrap();
                        assert_eq!(open.status(), OrderStatus::Filled);
                        assert_eq!(open.position_id(), Some(id));
                        assert_eq!(open.trade_ids(), vec![&native_facts::trade_id(fee_id, "20261201", "78")?]);
                        assert_eq!(open.commissions().get(&Currency::CNY()), Some(&Money::from("2 CNY")));
                    }
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario.starts_with("e9-external-close-") {
        let unclaimed = scenario.contains("-unclaimed") && scenario != "e9-external-close-unclaimed";
        let unclaimed_blocked = unclaimed && (scenario.ends_with("-other") || scenario.ends_with("-ambiguous") || scenario.ends_with("-over"));
        let blocked = unclaimed_blocked || matches!(scenario.as_str(), "e9-external-close-unclaimed" | "e9-external-close-over" | "e9-external-close-hedging-ambiguous" | "e9-external-close-hedging-partial" | "e9-external-close-hedging-indexed-over");
        if blocked {
            let error = run.expect_err("External close fill requires sufficient attributed Core exposure");
            let reason = if scenario == "e9-external-close-unclaimed" || scenario.ends_with("-unclaimed-other") { "CTP external close lacks a unique open Core position" }
                else if scenario == "e9-external-close-netting-unclaimed-ambiguous" { "CTP external Netting position identity is ambiguous" }
                else if scenario.ends_with("hedging-ambiguous") || scenario.ends_with("hedging-unclaimed-ambiguous") { "CTP external close lacks a unique open Core position" }
                else if matches!(scenario.as_str(), "e9-external-close-hedging-partial" | "e9-external-close-hedging-indexed-over" | "e9-external-close-hedging-unclaimed-over") { "CTP external close fills exceed claimed Core Hedging position" }
                else { "CTP external close fills exceed claimed Core Netting position" };
            assert!(format!("{error:#}").contains(reason), "{error:#}");
            assert!(terminal.borrow().is_none());
        } else {
            run?;
            assert_eq!(*terminal.borrow(), Some(expected));
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let position_id = opening_position.borrow().unwrap();
            let position = cache.position(&position_id).unwrap();
            let indexed = scenario.starts_with("e9-external-close-hedging-indexed");
            let both = scenario == "e9-external-close-hedging-indexed-both";
            let filled = ((indexed || unclaimed) && !blocked) || matches!(scenario.as_str(), "e9-external-close-filled" | "e9-external-close-hedging");
            assert_eq!(position.is_closed(), filled);
            assert_eq!(position.events.len(), if filled { 2 } else { 1 });
            let venue = native_facts::order_id(fee_id, "20261201", "43")?;
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), if both { 4 } else if indexed { 3 } else if blocked && !scenario.ends_with("-ambiguous") { 1 } else { 2 });
            if indexed || scenario.ends_with("-ambiguous") {
                let second_id = if scenario == "e9-external-close-netting-unclaimed-ambiguous" {
                    PositionId::new(format!("{fee_id}-EXTERNAL"))
                } else { PositionId::from("P-SECOND") };
                let second = cache.position(&second_id).unwrap();
                assert_eq!(second.is_closed(), both);
                assert_eq!(second.events.len(), if both { 2 } else { 1 });
                if both {
                    let venue = native_facts::order_id(fee_id, "20261201", "45")?;
                    let owner = cache.client_order_id(&venue).unwrap();
                    let order = cache.order(owner).unwrap();
                    assert_eq!(order.status(), OrderStatus::Filled);
                    assert_eq!(order.position_id(), Some(second.id));
                    assert_eq!(order.trade_ids().len(), 1);
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from("3 CNY")));
                }
            }
            if !blocked {
                let owner = cache.client_order_id(&venue).unwrap();
                let order = cache.order(owner).unwrap();
                assert!(order.is_reduce_only() && order.init_event().reconciliation);
                assert_eq!(order.strategy_id().is_external(), unclaimed || scenario == "e9-external-close-terminal");
                assert_eq!(order.status(), expected);
                assert_eq!(order.filled_qty(), Quantity::from(u64::from(filled)));
                assert_eq!(order.trade_ids().len(), usize::from(filled));
                if filled {
                    assert_eq!(order.position_id(), Some(position_id));
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from("3 CNY")));
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario == "e8-release-recovery" {
        let error = run.expect_err("Redis restoration lost the transformed native initialization");
        assert!(format!("{error:#}").contains("CTP release lacks a transformed initialization"), "{error:#}");
        assert!(terminal.borrow().is_none());
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let order = cache.order(&ClientOrderId::from("O-OPEN")).context("Missing persisted order")?;
            assert_eq!(order.order_type(), nautilus_model::enums::OrderType::StopLimit);
            assert_eq!(order.status(), OrderStatus::Accepted);
            assert!(order.venue_order_id().is_some());
            assert!(order.trade_ids().is_empty());
            assert!(commands::native_initialization(&order).is_err());
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 1);
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} BLOCKED");
        return Ok(());
    }
    if scenario.starts_with("e8-release-") {
        run?;
        assert_eq!(*terminal.borrow(), Some(expected));
        {
            let cache = cache.borrow();
            let id = ClientOrderId::from("O-OPEN");
            let order = cache.order(&id).context("Missing released order")?;
            let closes = scenario == "e8-release-close";
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), if closes { 2 } else { 1 });
            assert_eq!(order.status(), expected);
            let (init, released) = commands::native_initialization(&order)?;
            assert!(released);
            assert_eq!(init.order_type, if matches!(scenario.as_str(), "e8-release-market" | "e8-release-protected-denied") { nautilus_model::enums::OrderType::Market } else { nautilus_model::enums::OrderType::Limit });
            assert_eq!(order.filled_qty(), Quantity::from(u64::from(expected == OrderStatus::Filled)));
            assert_eq!(order.trade_ids().len(), usize::from(expected == OrderStatus::Filled));
            assert_eq!(order.venue_order_id().is_some(), expected != OrderStatus::Denied);
            if expected != OrderStatus::Denied {
                let recovered = commands::SubmitIntent::from_recovered_order(&cache, id, order.trader_id(),
                    ClientId::from("CTP"), AccountId::from("CTP-TEST"), &[market.parse()?], None)?;
                assert_eq!(recovered.order_type, init.order_type);
                assert_eq!(recovered.quantity, 1);
                assert_eq!(recovered.offset, Some(Offset::Open));
            }
            if closes {
                let id = ClientOrderId::from("O-CLOSE");
                let close = cache.order(&id).context("Missing released close order")?;
                assert_eq!(close.status(), OrderStatus::Filled);
                assert!(close.is_reduce_only() && commands::native_initialization(&close)?.1);
                assert_eq!(close.filled_qty(), Quantity::from(1));
                assert_eq!(close.trade_ids().len(), 1);
                let recovered = commands::SubmitIntent::from_recovered_order(&cache, id, close.trader_id(),
                    ClientId::from("CTP"), AccountId::from("CTP-TEST"), &[market.parse()?], None)?;
                assert_ne!(recovered.offset, Some(Offset::Open));
                assert_eq!(close.position_id(), order.position_id());
                assert!(cache.position(&close.position_id().unwrap()).unwrap().is_closed());
            }
            assert_eq!(cache.positions_open_refs(None, None, None, None, None).len(), usize::from(expected == OrderStatus::Filled && !closes));
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario.starts_with("e7-netting-gross-") {
        let success = matches!(scenario.as_str(), "e7-netting-gross-match" | "e7-netting-gross-fill");
        if success {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        } else {
            let error = run.expect_err("Unresolved gross position must stop startup");
            let expected = if matches!(scenario.as_str(), "e7-netting-gross-difference" | "e7-netting-gross-zero") {
                "Unresolved positions during startup reconciliation"
            } else { "cannot be reconciled" };
            assert!(format!("{error:#}").contains(expected), "{error:#}");
            assert!(terminal.borrow().is_none(), "Strategy ran despite unresolved gross position");
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 2);
            let positions = cache.positions_open_refs(None, Some(&fee_id), None, None, None);
            assert_eq!(positions.len(), 2);
            for (name, side, strategy) in [
                ("O-GROSS-LONG", PositionSide::Long, "FIXTURE-001"),
                ("O-GROSS-SHORT", PositionSide::Short, "OTHER-002"),
            ] {
                let order = cache.order(&ClientOrderId::from(name)).unwrap();
                let position = positions.iter().find(|p| p.side == side).unwrap();
                assert_eq!(position.id, PositionId::new(format!("{fee_id}-{strategy}")));
                assert_eq!(position.quantity, Quantity::from(1));
                assert_eq!(position.events.len(), 1);
                assert_eq!(position.commissions(), vec![Money::from("2 CNY")]);
                assert_eq!(order.status(), OrderStatus::Filled);
                assert_eq!(order.trade_ids().len(), 1);
                assert_eq!(order.filled_qty(), Quantity::from(1));
                assert_eq!(order.position_id(), Some(position.id));
                assert_eq!(cache.oms_type(&position.id), Some(if side == PositionSide::Short
                    && scenario == "e7-netting-gross-mixed" { OmsType::Hedging } else { OmsType::Netting }));
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if let Some(expected) = match canceled_recovery.as_deref() {
        Some("missing-fee") => Some("no proven original commission"),
        Some("missing-trade") => Some("lacks authoritative trade coverage"),
        Some("trade-after-cancel") => Some("real trade timestamp follows terminal cancellation"),
        _ => None,
    } {
        let error = run.expect_err("Incomplete recovery evidence must fail startup");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        {
            let cache = cache.borrow();
            let order = cache.order(&ClientOrderId::from("O-CANCELED-RECOVERY")).unwrap();
            assert_eq!(order.status(), OrderStatus::Canceled);
            assert!(order.trade_ids().is_empty());
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
        }
        assert!(terminal.borrow().is_none(), "Strategy ran without complete recovery evidence");
        node.dispose();
        println!("Canceled startup recovery refused: {expected}");
        return Ok(());
    }
    if matches!(scenario.as_str(), "r3-unconfirmed" | "r3-unconfirmed-ambiguous") {
        if scenario == "r3-unconfirmed" {
            run?;
            assert_eq!(*terminal.borrow(), Some(OrderStatus::Denied));
        } else {
            let error = run.expect_err("Ambiguous native ownership must prevent startup");
            assert!(format!("{error:#}").contains("unconfirmed local order prevents external identity classification"), "{error:#}");
            assert!(terminal.borrow().is_none());
        }
        {
            let cache = cache.borrow();
            let order = cache.order(&ClientOrderId::from("O-OPEN")).context("Missing persisted submission")?;
            assert_eq!(order.status(), OrderStatus::Submitted);
            assert!(order.venue_order_id().is_none());
            assert!(order.trade_ids().is_empty());
            assert_eq!(order.filled_qty(), Quantity::from(0));
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            let orders = cache.orders_refs(None, None, None, None, None);
            assert_eq!(orders.len(), if scenario == "r3-unconfirmed" { 2 } else { 1 });
            if scenario == "r3-unconfirmed" {
                let retry = cache.order(&ClientOrderId::from("O-RETRY")).context("Missing denied retry")?;
                assert_eq!(retry.status(), OrderStatus::Denied);
                assert!(retry.venue_order_id().is_none());
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if fee_mode == "unknown" {
        let error = run.expect_err("An unpriced local execution must end native command ownership");
        assert!(format!("{error:#}").contains("Failed to disconnect execution clients: CTP"), "{error:#}");
        assert!(terminal.borrow().is_none());
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            assert_eq!(orders.len(), 1);
            let order = &orders[0];
            assert_eq!(order.status(), OrderStatus::PendingCancel);
            assert_eq!(order.filled_qty(), Quantity::from(0));
            assert!(order.trade_ids().is_empty());
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
        }
        node.dispose();
        println!("Unpriced local execution left pending for authoritative reconciliation");
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if mass_scope.as_deref() == Some("funded-bad-ref") {
        run?;
        assert_eq!(*terminal.borrow(), Some(OrderStatus::Denied));
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            assert_eq!(orders.len(), 1);
            assert_eq!(orders[0].status(), OrderStatus::Denied);
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
        }
        node.dispose();
        println!("Scoped startup report remained usable despite unavailable native order allocator");
        return Ok(());
    }
    if matches!(mass_scope.as_deref(), Some("funded-position-difference" | "funded-flat-difference")) {
        let error = run.expect_err("Unresolved native position must fail startup in Core");
        assert!(format!("{error:#}").contains("Unresolved positions during startup reconciliation"), "{error:#}");
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        assert!(terminal.borrow().is_none(), "Strategy ran despite unresolved startup position");
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            assert_eq!(orders.len(), 1);
            assert_eq!(orders[0].status(), OrderStatus::Filled);
            assert_eq!(orders[0].filled_qty(), Quantity::from(1));
            assert_eq!(orders[0].trade_ids().len(), 1);
            let positions = cache.positions_open_refs(None, None, None, None, None);
            assert_eq!(positions.len(), 1);
            assert_eq!(positions[0].quantity, Quantity::from(1));
            assert_eq!(positions[0].commissions(), vec![Money::from_decimal_exact("3.1062".parse()?, Currency::CNY())?]);
        }
        node.dispose();
        println!("Scoped startup Core retained unresolved position after applying the native fill");
        return Ok(());
    }
    if matches!(mass_scope.as_deref(), Some("unpriced" | "account")) {
        let error = run.expect_err("Missing in-scope commission must fail startup");
        assert!(format!("{error:#}").contains("Missing bound CTP commission rate"), "{error:#}");
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        assert!(terminal.borrow().is_none(), "Strategy ran despite missing startup commission");
        assert!(cache.borrow().orders_refs(None, None, None, None, None).is_empty());
        node.dispose();
        println!("Scoped startup rejected missing commission as expected");
        return Ok(());
    }
    if runtime_abort {
        run?;
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        assert!(pending_order.as_ref().unwrap().is_file(), "Missing runtime query witness");
        let actual = scenario == "runtime-private-stop" || runtime_recovery;
        let final_status = if runtime_recovery { OrderStatus::Canceled } else { OrderStatus::Accepted };
        assert_eq!(*terminal.borrow(), actual.then_some(final_status));
        {
            let cache = cache.borrow();
            let id = "rb2701-XSGE.CTP".parse()?;
            let partial = native_facts::order_id(id, "20261201", "42")?;
            let private = native_facts::order_id(id, "20261201", "43")?;
            assert!(cache.client_order_id(&partial).is_none(), "Incomplete response became a Core order");
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), if actual { 1 } else { 0 });
            if actual {
                let owner = cache.client_order_id(&private).context("Missing private order in Core")?;
                let order = cache.order(owner).context("Missing private order")?;
                assert_eq!(order.venue_order_id(), Some(private));
                assert_eq!(order.status(), final_status);
                assert!(order.trade_ids().is_empty());
            } else {
                assert!(cache.client_order_id(&private).is_none());
            }
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing reported account")?;
            assert!(!account.calculated_account_state());
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode runtime abort: {scenario} PASS");
        return Ok(());
    }
    if startup_abort {
        assert!(pending_order.as_ref().unwrap().is_file(), "Missing native query witness");
        if matches!(scenario.as_str(), "startup-timeout" | "startup-hosted-stop") {
            let error = run.expect_err("Incomplete Hosted mass status must time out at the host");
            let message = format!("{error:#}");
            assert!(message.contains("Startup reconciliation timeout reached while requesting mass status"), "{message}");
            assert!(!message.contains("failed to finalize startup abort"), "{message}");
        } else {
            run?;
        }
        assert_eq!(node.state(), nautilus_live::node::NodeState::Stopped);
        assert_eq!(handle.should_stop(), scenario != "startup-timeout",
            "Stop request must be observed independently of the timeout result");
        assert!(terminal.borrow().is_none(), "Strategy ran before startup completed");
        {
            let cache = cache.borrow();
            assert!(cache.orders_refs(None, None, None, None, None).is_empty());
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            assert!(cache.account(&AccountId::from("CTP-TEST")).is_some(),
                "Startup must reach the reported-account phase");
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode startup abort: {scenario} PASS");
        return Ok(());
    }
    if scenario == "commission-bootstrap-empty" {
        run?;
        {
            let cache = cache.borrow();
            assert!(cache.orders_refs(None, None, None, None, None).is_empty());
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing reported account")?;
            assert!(!account.calculated_account_state());
            assert_eq!(account.balance_total(Some(Currency::CNY())), Some(Money::from("1000000 CNY")));
            let state = account.last_event().context("Missing reported account event")?;
            assert!(state.is_reported);
            let facts = state.info.as_ref().and_then(|info| info.get("ctp_rates")).context("Missing commission observations")?;
            assert_eq!(facts["schema_version"], 2);
            assert_eq!(facts.get("broker_params"), Some(&serde_json::Value::Null));
            assert_eq!(facts["effective_time_verified"], false);
            assert!(facts["contracts"].as_array().context("Missing contracts")?.is_empty());
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if scenario == "r4-prior-active-observe" {
        run?;
        assert_eq!(*terminal.borrow(), Some(OrderStatus::Accepted));
        {
            let cache = cache.borrow();
            let id = "rb2701-XSGE.CTP".parse()?;
            let old_venue = native_facts::order_id(id, "20261201", "42")?;
            let new_venue = native_facts::order_id(id, "20261202", "42")?;
            let old_id = ClientOrderId::from("O-OPEN");
            assert_eq!(cache.client_order_id(&old_venue), Some(&old_id));
            let new_id = cache.client_order_id(&new_venue).context("Missing current-day order index")?;
            assert_ne!(*new_id, old_id);
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 2);
            for (client_id, venue_id) in [(&old_id, old_venue), (new_id, new_venue)] {
                let order = cache.order(client_id).context("Missing Core order")?;
                assert_eq!(order.status(), OrderStatus::Accepted);
                assert_eq!(order.venue_order_id(), Some(venue_id));
                assert!(order.trade_ids().is_empty());
                assert!(order.commissions().is_empty());
            }
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing reported account")?;
            assert!(!account.calculated_account_state());
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "r3-close-offset-conflict" | "r4-prior-active-conflict") {
        run?;
        assert_eq!(*terminal.borrow(), Some(OrderStatus::Accepted));
        let target = ClientOrderId::from(if scenario == "r3-close-offset-conflict" { "O-CLOSE" } else { "O-OPEN" });
        assert_eq!(cache.borrow().order(&target).context("Missing retained order")?.status(), OrderStatus::Accepted);
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "r1-fill" | "r3-seed" | "r3-covered" | "r4-rollover" | "r3-recovered-close-fill") {
        assert!(*report_seen.borrow(), "missing standard Core funds report");
    }
    if expected == OrderStatus::Submitted {
        let error = run.expect_err("Unresolved submission must fail clean shutdown");
        let detail = format!("{error:#}").to_lowercase();
        assert!(detail.contains("unresolved"), "{detail}");
    } else { run?; }
    assert_eq!(*terminal.borrow(), Some(expected));
    if scenario == "e5-market-ioc-no-quote" {
        {
            let cache = cache.borrow();
            let order = cache.order(&ClientOrderId::from("O-OPEN")).context("Missing risk-denied market order")?;
            assert_eq!(order.status(), OrderStatus::Denied);
            assert!(order.venue_order_id().is_none());
            assert!(order.trade_ids().is_empty());
            assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "e5-list-open" | "e5-list-reject" | "e5-list-mixed") {
        {
            let cache = cache.borrow();
            let open = cache.order(&ClientOrderId::from("O-OPEN")).context("First list member missing")?;
            let add = cache.order(&ClientOrderId::from("O-ADD")).context("Second list member missing")?;
            assert_eq!(open.status(), OrderStatus::Filled);
            let rejected = scenario == "e5-list-reject";
            assert_eq!(add.status(), if rejected { OrderStatus::Rejected } else { OrderStatus::Filled });
            assert_eq!(open.time_in_force(), TimeInForce::Ioc);
            assert_eq!(add.time_in_force(), TimeInForce::Fok);
            assert!(open.order_list_id().is_some());
            assert_eq!(open.order_list_id(), add.order_list_id());
            assert_ne!(open.venue_order_id(), add.venue_order_id());
            assert_eq!(open.instrument_id(), fee_id);
            assert_eq!(add.instrument_id(), if scenario == "e5-list-mixed" {
                commands::tests::market_contract(CtpExchange::Dce).id()
            } else { fee_id });
            assert_ne!(open.position_id(), add.position_id());
            assert_eq!(cache.positions_open_refs(None, None, None, None, None).len(), if rejected { 1 } else { 2 });
            if rejected {
                assert!(add.venue_order_id().is_none());
                assert!(add.trade_ids().is_empty());
                assert_eq!(open.filled_qty(), Quantity::from(1));
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if position_lifecycle(&scenario) {
        {
            let cache = cache.borrow();
            let position_id = opening_position.borrow().unwrap();
            let position = cache.position(&position_id).context("Missing reopened Core position")?;
            assert!(position.is_closed());
            assert_eq!(cache.oms_type(&position_id), Some(fixture_oms(&scenario)));
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), if scenario.starts_with("e6-hedging-implicit") { 9 } else { 8 });
            if scenario.starts_with("e6-hedging-implicit") {
                let id = ClientOrderId::from("O-IMPLICIT");
                let order = cache.order(&id).unwrap();
                assert_eq!(order.status(), OrderStatus::Denied);
                assert!(order.venue_order_id().is_none() && cache.position_id(&id).is_none());
                assert_eq!(order.order_list_id().is_some(), scenario.ends_with("-list"));
            }
            for (name, status, filled, reduce_only) in [
                ("O-OPEN", OrderStatus::Filled, 1, false), ("O-FLIP", OrderStatus::Denied, 0, false),
                ("O-ADD", OrderStatus::Filled, 1, false), ("O-CANCEL", OrderStatus::Canceled, 0, scenario.starts_with("e6-hedging-implicit")),
                ("O-OVER", OrderStatus::Denied, 0, false), ("O-CLOSE", OrderStatus::Filled, 2, false),
                ("O-REOPEN", OrderStatus::Filled, 1, false), ("O-END", OrderStatus::Filled, 1, true),
            ] {
                let id = ClientOrderId::from(name);
                let order = cache.order(&id).context("Missing logical lifecycle order")?;
                assert_eq!(order.status(), status, "{name}");
                assert_eq!(order.filled_qty(), Quantity::from(filled as u64));
                assert_eq!(order.is_reduce_only(), reduce_only);
                assert_eq!(order.trade_ids().len(), usize::from(filled > 0));
                if filled > 0 {
                    assert_eq!(order.position_id(), Some(position_id), "{name}");
                    if fixture_oms(&scenario) == OmsType::Hedging || cache.position_id(&id).is_some() {
                        assert_eq!(cache.position_id(&id), Some(&position_id), "{name}");
                    }
                    let recovered = commands::SubmitIntent::from_recovered_order(&cache, id, order.trader_id(),
                        ClientId::from("CTP"), AccountId::from("CTP-TEST"), &[market.parse()?], None)?;
                    assert_eq!(recovered.offset == Some(Offset::Open), matches!(name, "O-OPEN" | "O-ADD" | "O-REOPEN"));
                }
                if status == OrderStatus::Denied { assert!(order.venue_order_id().is_none()); }
                if scenario.starts_with("e6-hedging-implicit") && name == "O-CANCEL" {
                    assert_eq!(cache.position_id(&id), Some(&position_id));
                    let restored = commands::SubmitIntent::from_recovered_order(&cache, id, order.trader_id(),
                        ClientId::from("CTP"), AccountId::from("CTP-TEST"), &[market.parse()?], Some(if matches!(market.as_str(), "SHFE" | "INE") { Offset::CloseToday } else { Offset::Close }))?;
                    assert_eq!(restored.position_id, Some(position_id));
                }
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if let Some(tif) = lifecycle_tif(&scenario) {
        {
            let cache = cache.borrow();
            let position_id = (*opening_position.borrow()).context("Missing six-market Core position")?;
            let position = cache.position(&position_id).context("Missing six-market position")?;
            assert!(position.is_closed());
            assert_eq!(position.realized_pnl, Some(Money::from("-10 CNY")));
            assert_eq!(cache.orders_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).len(), 4);
            let mut venues = std::collections::HashSet::new();
            for (id, order_status, qty, filled) in [("O-OPEN", OrderStatus::Filled, 1, 1),
                ("O-ADD", OrderStatus::Filled, 1, 1), ("O-CANCEL", OrderStatus::Canceled, 1, 0),
                ("O-CLOSE", OrderStatus::Filled, 2, 2)] {
                let id = ClientOrderId::from(id);
                let order = cache.order(&id).context("Missing six-market Core order")?;
                assert_eq!(order.status(), order_status);
                assert_eq!(order.quantity(), Quantity::from(qty as u64));
                assert_eq!(order.filled_qty(), Quantity::from(filled as u64));
                if scenario.starts_with("e5-market-") && order_status != OrderStatus::Canceled {
                    assert_eq!(order.order_type(), nautilus_model::enums::OrderType::Market);
                    assert!(order.price().is_none());
                }
                if scenario == "e5-list" {
                    if matches!(id.as_str(), "O-ADD" | "O-CANCEL") {
                        assert!(order.order_list_id().is_some());
                    } else { assert!(order.order_list_id().is_none()); }
                }
                assert_eq!(order.time_in_force(), if order_status == OrderStatus::Canceled { TimeInForce::Day } else { tif });
                assert_eq!(cache.position_id(&id), Some(&position_id));
                assert!(venues.insert(order.venue_order_id().unwrap()));
                assert_eq!(order.trade_ids().len(), usize::from(filled > 0));
                let recovered = commands::SubmitIntent::from_recovered_order(&cache, id, order.trader_id(),
                    ClientId::from("CTP"), AccountId::from("CTP-TEST"), &[market.parse()?], None)?;
                assert_eq!(recovered.quantity, qty);
            }
        }
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "public-rates" | "public-mass" | "public-replay") {
        {
            let cache = cache.borrow();
            let orders = cache.orders_refs(None, None, None, None, None);
            let seed_only = scenario == "public-mass" && redis_port.is_some();
            assert_eq!(orders.len(), if seed_only { 1 } else { 2 });
            let recovered_order_id = ClientOrderId::from("O-CANCELED-RECOVERY");
            if matches!(canceled_recovery.as_deref(), Some("covered" | "partial")) {
                let recovered = cache.order(&recovered_order_id).unwrap();
                assert_eq!(recovered.filled_qty(), Quantity::from(1));
                assert_eq!(recovered.trade_ids().len(), 1);
                if partial_recovery {
                    assert_eq!(recovered.quantity(), Quantity::from(2));
                    assert!(!recovered.is_open());
                }
            }
            for order in orders {
                assert_eq!(order.instrument_id(), fee_id);
                let status = if partial_recovery && order.client_order_id() == recovered_order_id {
                    OrderStatus::Canceled
                } else {
                    OrderStatus::Filled
                };
                assert_eq!(order.status(), status);
                assert_eq!(order.trade_ids().len(), 1);
                let amount = if order.is_reduce_only() { "3.1372" } else { "3.1062" };
                let fee = Money::from_decimal_exact(amount.parse()?, Currency::CNY())?;
                assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
            }
            let position = cache.position(&opening_position.borrow().unwrap()).unwrap();
            assert_eq!(position.is_closed(), !seed_only);
            let total = Money::from_decimal_exact(if seed_only { "3.1062" } else { "6.2434" }.parse()?, Currency::CNY())?;
            assert_eq!(position.commissions(), vec![total]);
            assert_eq!(position.realized_pnl, Some(-total));
            let account = cache.account(&AccountId::from("CTP-TEST")).unwrap();
            assert_eq!(account.balance_total(Some(Currency::CNY())), Some(Money::from("1000000 CNY")));
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "modify-denied" | "batch-modify-denied" | "cancel-denied" | "batch-cancel-denied") {
        {
            let cancel = matches!(scenario.as_str(), "cancel-denied" | "batch-cancel-denied");
            use nautilus_model::events::OrderEventAny;
            let cache = cache.borrow();
            let id = "rb2701-XSGE.CTP".parse()?;
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 3);
            for sys in ["42", "43", "44"] {
                let venue = native_facts::order_id(id, "20261201", sys)?;
                let owner = cache.client_order_id(&venue).context("Missing Core order")?;
                let order = cache.order(owner).context("Missing Core order")?;
                assert_eq!(order.status(), OrderStatus::Accepted);
                assert_eq!(order.price(), Some(Price::from("3100")));
                assert_eq!(order.venue_order_id(), Some(venue));
                assert!(order.trade_ids().is_empty());
                let events = order.events();
                let pending: Vec<_> = events.iter().filter_map(|event| match event {
                    OrderEventAny::PendingUpdate(event) if !cancel => Some(event.causation_id),
                    OrderEventAny::PendingCancel(event) if cancel => Some(event.causation_id),
                    _ => None,
                }).collect();
                let denied: Vec<_> = events.iter().filter_map(|event| match event {
                    OrderEventAny::ModifyDenied(event) if !cancel => Some(event.causation_id),
                    OrderEventAny::CancelDenied(event) if cancel => Some(event.causation_id),
                    _ => None,
                }).collect();
                let target = sys == "42" || (sys == "43" && matches!(scenario.as_str(), "batch-modify-denied" | "batch-cancel-denied"));
                assert_eq!(pending.len(), usize::from(target));
                assert_eq!(denied, pending, "Denial must resolve the same Core command");
                assert!(denied.iter().all(Option::is_some));
            }
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "batch-cancel" | "cancel-all" | "batch-cancel-rejected" | "batch-cancel-late") {
        {
            let cache = cache.borrow();
            let id = "rb2701-XSGE.CTP".parse()?;
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 3);
            let first_status = if scenario == "batch-cancel-rejected" { OrderStatus::Accepted } else { OrderStatus::Canceled };
            for (sys, status) in [("42", first_status), ("43", OrderStatus::Canceled), ("44", OrderStatus::Accepted)] {
                let venue = native_facts::order_id(id, "20261201", sys)?;
                let owner = cache.client_order_id(&venue).context("Missing Core order")?;
                let order = cache.order(owner).context("Missing Core order")?;
                assert_eq!(order.status(), status);
                assert!(order.trade_ids().is_empty());
                let count = order.events().iter().filter(|event|
                    matches!(event, nautilus_model::events::OrderEventAny::Canceled(_))).count();
                assert_eq!(count, usize::from(status == OrderStatus::Canceled));
                if matches!(scenario.as_str(), "batch-cancel-rejected" | "batch-cancel-late") {
                    use nautilus_model::events::OrderEventAny;
                    let events = order.events();
                    let pending: Vec<_> = events.iter().filter_map(|event| match event {
                        OrderEventAny::PendingCancel(event) => Some(event.causation_id),
                        _ => None,
                    }).collect();
                    let rejected: Vec<_> = events.iter().filter_map(|event| match event {
                        OrderEventAny::CancelRejected(event) => Some(event.causation_id),
                        _ => None,
                    }).collect();
                    assert_eq!(pending.len(), usize::from(sys != "44"));
                    assert!(pending.iter().all(Option::is_some));
                    if sys == "42" && scenario == "batch-cancel-rejected" {
                        assert_eq!(rejected, pending);
                    } else {
                        assert!(rejected.is_empty());
                    }
                    assert!(!events.iter().any(|event| matches!(event, OrderEventAny::CancelDenied(_))));
                }
            }
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
        }
        node.dispose();
        drop(node);
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    if matches!(scenario.as_str(), "e2-split-reducing" | "e3-split-reducing") {
        assert_eq!(node.kernel().risk_engine().borrow().trading_state(),
            nautilus_model::enums::TradingState::Reducing);
        {
            let cache = cache.borrow();
            let position_id = opening_position.borrow().unwrap();
            let position = cache.position(&position_id).context("Missing split position")?;
            assert!(position.is_closed());
            assert_eq!(position.quantity, Quantity::from(0));
            assert_eq!(position.events.len(), 4);
            assert_eq!(position.commissions(), vec![Money::from("10 CNY")]);
            assert_eq!(cache.orders_refs(None, None, None, None, None).len(), 4);
            let mut venues = std::collections::HashSet::new();
            for (name, sys, trade) in [("O-CLOSE-TODAY", "42", "75"), ("O-CLOSE-YESTERDAY", "43", "76")] {
                let id = ClientOrderId::from(name);
                let order = cache.order(&id).context("Missing independent close")?;
                assert_eq!(order.status(), OrderStatus::Filled);
                assert!(order.is_reduce_only());
                assert_eq!(order.time_in_force(), if scenario == "e3-split-reducing" {
                    if name == "O-CLOSE-TODAY" { TimeInForce::Ioc } else { TimeInForce::Fok }
                } else { TimeInForce::Day });
                assert!(order.order_list_id().is_none());
                assert_eq!(cache.position_id(&id), Some(&position_id));
                let venue = native_facts::order_id(order.instrument_id(), "20261201", sys)?;
                assert_eq!(order.venue_order_id(), Some(venue));
                assert!(venues.insert(venue));
                assert_eq!(order.trade_ids().len(), 1);
                assert_eq!(order.trade_ids()[0].as_str(), format!("{}:20261201:{trade}", order.instrument_id()).as_str());
            }
        }
        assert_eq!(*terminal.borrow(), Some(OrderStatus::Filled));
        node.dispose();
        println!("standard LiveNode execution: {scenario} PASS");
        return Ok(());
    }
    {
        let cache = cache.borrow();
        assert_eq!(cache.orders_refs(None, None, None, None, None).len(), if working_close_recovery(&scenario) || matches!(scenario.as_str(), "commission-empty" | "r1-fill" | "r2-close-yesterday-empty" | "r2-availability" | "r3-covered" | "r3-physical-refresh" | "r4-rollover" | "r3-recovered-close-fill") { 2 } else { 1 });
        let opening_id = if scenario == "external-cancel-retry" {
            let venue = native_facts::order_id("rb2701-XSGE.CTP".parse()?, "20261201", "42")?;
            *cache.client_order_id(&venue).context("Missing reconciled external order identity")?
        } else { ClientOrderId::from("O-OPEN") };
        let open = cache.order(&opening_id).context("Missing Core opening order")?;
        assert_eq!(open.status(), if working_close_recovery(&scenario) { OrderStatus::Filled } else { expected });
        if scenario == "commission-empty" {
            let retry = cache.order(&ClientOrderId::from("O-RETRY")).context("Missing second denied order")?;
            for order in [&open, &retry] {
                assert_eq!(order.status(), OrderStatus::Denied);
                assert!(order.venue_order_id().is_none());
                assert!(order.trade_ids().is_empty());
                assert!(order.commissions().is_empty());
                assert!(!order.events().iter().any(|event| matches!(event,
                    nautilus_model::events::OrderEventAny::Submitted(_))));
            }
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
        }
        if matches!(scenario.as_str(), "insert-conflicting-reply" | "cancel-unknown") {
            use nautilus_model::events::OrderEventAny;
            assert!(open.trade_ids().is_empty());
            assert!(!open.events().iter().any(|event| matches!(event,
                OrderEventAny::Canceled(_) | OrderEventAny::Rejected(_) | OrderEventAny::CancelRejected(_))));
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
            if scenario == "insert-conflicting-reply" {
                assert!(open.venue_order_id().is_none());
                assert!(cache.venue_order_id(&opening_id).is_none());
                assert!(!open.events().iter().any(|event| matches!(event, OrderEventAny::Accepted(_))));
            }
        }
        if scenario == "external-cancel-retry" {
            assert_eq!(open.strategy_id().as_str(), "FIXTURE-001");
            assert!(open.events().iter().any(|event| matches!(event,
                nautilus_model::events::OrderEventAny::Initialized(init) if init.reconciliation)));
            assert!(open.trade_ids().is_empty());
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
        }
        if scenario == "r3-working" {
            assert!(open.tags().is_none_or(|tags| tags.is_empty()));
            assert!(open.trade_ids().is_empty());
            assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
        }
        if matches!(scenario.as_str(), "r1-fill" | "r2-availability" | "r3-covered" | "r3-physical-refresh" | "r4-rollover" | "r3-recovered-close-fill") {
            let position = cache.position(&opening_position.borrow().unwrap()).context("Missing Core position")?;
            let close = cache.order(&ClientOrderId::from("O-CLOSE")).context("Missing Core closing order")?;
            if matches!(scenario.as_str(), "r1-fill" | "r4-rollover" | "r3-recovered-close-fill") {
                assert!(close.tags().is_none_or(|tags| tags.is_empty()));
            }
            assert!(position.is_closed());
            assert_eq!(position.quantity, Quantity::from(0));
            // Position retains exact commissions; Portfolio snapshot and broker cash use currency cents.
            let realized = if matches!(fee_mode.as_str(), "rates") {
                Money::from_decimal_exact("-6.246".parse()?, Currency::CNY())?
            } else if fee_mode == "settlement-rates" { Money::from_decimal_exact("-6.2434".parse()?, Currency::CNY())? }
            else if fee_mode == "settlement-cents" { Money::from("-6.25 CNY") }
            else { Money::from("-5 CNY") };
            assert_eq!(position.realized_pnl, Some(realized));
            if matches!(fee_mode.as_str(), "settlement-cents" | "settlement-rates") {
                let (opening, closing) = if fee_mode == "settlement-rates" { ("3.1062", "3.1372") } else { ("3.11", "3.14") };
                assert_eq!(open.commissions().get(&Currency::CNY()), Some(&Money::from_decimal_exact(opening.parse()?, Currency::CNY())?));
                assert_eq!(close.commissions().get(&Currency::CNY()), Some(&Money::from_decimal_exact(closing.parse()?, Currency::CNY())?));
            }
            assert_eq!(close.status(), OrderStatus::Filled);
            assert_eq!(open.trade_ids().len(), 1);
            assert_eq!(close.trade_ids().len(), 1);
            assert_eq!(cache.position_id(&open.client_order_id()), cache.position_id(&close.client_order_id()));
            if scenario == "r4-rollover" {
                let reused = std::env::var_os("CTP_FIXTURE_ROLLOVER_REUSE_IDS").is_some();
                let id = open.instrument_id();
                let old_venue = native_facts::order_id(id, "20261201", "42")?;
                let new_venue = native_facts::order_id(id, "20261202", if reused { "42" } else { "43" })?;
                assert_ne!(old_venue, new_venue);
                assert_eq!(open.venue_order_id(), Some(old_venue));
                assert_eq!(close.venue_order_id(), Some(new_venue));
                assert_eq!(cache.client_order_id(&old_venue), Some(&open.client_order_id()));
                assert_eq!(cache.client_order_id(&new_venue), Some(&close.client_order_id()));
                assert_eq!(open.trade_ids()[0].as_str(), "rb2701-XSGE.CTP:20261201:75");
                assert_eq!(close.trade_ids()[0].as_str(), if reused { "rb2701-XSGE.CTP:20261202:75" } else { "rb2701-XSGE.CTP:20261202:76" });
                assert_eq!(open.commissions().get(&Currency::CNY()), Some(&Money::from("2 CNY")));
                assert_eq!(close.commissions().get(&Currency::CNY()), Some(&Money::from("3 CNY")));
                assert_eq!(position.commissions(), vec![Money::from("5 CNY")]);
                assert_eq!(position.events.len(), 2);
                for order in [&open, &close] {
                    assert_eq!(order.events().iter().filter(|e| matches!(e, nautilus_model::events::OrderEventAny::Filled(_))).count(), 1);
                }
                assert!(cache.positions_open_refs(None, None, None, Some(&AccountId::from("CTP-TEST")), None).is_empty());
                let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing rollover account")?;
                assert!(!account.calculated_account_state());
                assert_eq!(account.balance_total(Some(Currency::CNY())), Some(Money::from("999995 CNY")));
                assert_eq!(account.balance_free(Some(Currency::CNY())), Some(Money::from("999995 CNY")));
                assert_eq!(account.balance_locked(Some(Currency::CNY())), Some(Money::from("0 CNY")));
                println!("Fixture Core persisted position identity {}", position.id);
            }
            if scenario == "r3-recovered-close-fill" {
                let account = cache.account(&AccountId::from("CTP-TEST")).context("Missing recovered fill account")?;
                assert!(!account.calculated_account_state());
                assert_eq!(account.balance_total(Some(Currency::CNY())), Some(Money::from("999995 CNY")));
                assert_eq!(account.balance_free(Some(Currency::CNY())), Some(Money::from("999995 CNY")));
                assert_eq!(account.balance_locked(Some(Currency::CNY())), Some(Money::from("0 CNY")));
                assert_eq!(open.commissions().get(&Currency::CNY()), Some(&Money::from("2 CNY")));
                assert_eq!(close.commissions().get(&Currency::CNY()), Some(&Money::from("3 CNY")));
                assert_eq!(position.commissions(), vec![Money::from("5 CNY")]);
                assert_eq!(open.events().iter().filter(|e| matches!(e, nautilus_model::events::OrderEventAny::Filled(_))).count(), 1);
                assert_eq!(close.events().iter().filter(|e| matches!(e, nautilus_model::events::OrderEventAny::Filled(_))).count(), 1);
            }
        } else if working_close_recovery(&scenario) {
            let close = cache.order(&ClientOrderId::from("O-CLOSE")).context("Missing recovered close")?;
            assert_eq!(close.status(), OrderStatus::Canceled);
            assert_eq!(close.is_reduce_only(), !scenario.starts_with("e6-"));
            assert!(close.trade_ids().is_empty());
            assert_eq!(open.trade_ids().len(), 1);
            assert_eq!(cache.position(&opening_position.borrow().unwrap()).unwrap().quantity, Quantity::from(1));
        } else if scenario == "r2-close-yesterday-empty" {
            assert_eq!(open.filled_qty(), Quantity::from(1));
            assert_eq!(open.trade_ids().len(), 1);
            let position = cache.position(&opening_position.borrow().unwrap()).context("Missing Core position")?;
            assert_eq!(position.quantity, Quantity::from(1));
            let close = cache.order(&ClientOrderId::from("O-CLOSE")).context("Missing denied close")?;
            assert_eq!(close.status(), OrderStatus::Denied);
            assert_eq!(close.filled_qty(), Quantity::from(0));
        } else if matches!(scenario.as_str(), "r1-query" | "r3-seed") {
            assert_eq!(open.filled_qty(), Quantity::from(1));
            assert_eq!(open.trade_ids().len(), 1);
            let position = cache.position(&opening_position.borrow().unwrap()).context("Missing Core position")?;
            assert_eq!(position.quantity, Quantity::from(1));
            if scenario == "r3-seed" {
                assert!(open.tags().is_none_or(|tags| tags.is_empty()));
                assert_eq!(position.events.len(), 1);
                assert_eq!(position.commissions(), vec![Money::from("2 CNY")]);
                println!("Fixture Core persisted position identity {}", position.id);
            }
        } else if let Some((tif, filled)) = immediate_limit_scenario(&scenario) {
            assert_eq!(open.time_in_force(), tif);
            if scenario.starts_with("e5-market-") {
                assert_eq!(open.order_type(), nautilus_model::enums::OrderType::Market);
                assert!(open.price().is_none());
            }
            assert_eq!(open.quantity(), Quantity::from(2));
            assert_eq!(open.filled_qty(), Quantity::from(filled));
            assert_eq!(open.trade_ids().len(), usize::from(filled != 0));
            assert!(open.venue_order_id().is_some());
            if filled == 0 {
                assert!(opening_position.borrow().is_none());
                assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
            } else {
                assert_eq!(cache.position(&opening_position.borrow().unwrap()).unwrap().quantity, Quantity::from(filled));
            }
        } else if scenario == "r1-partial" {
            assert!(open.tags().is_none_or(|tags| tags.is_empty()));
            assert_eq!(open.filled_qty(), Quantity::from(1));
            assert_eq!(open.trade_ids().len(), 1);
            let position = cache.position(&opening_position.borrow().unwrap()).context("Missing Core position")?;
            assert_eq!(position.quantity, Quantity::from(1));
        } else {
            assert_eq!(open.filled_qty(), Quantity::from(0));
        }
    }
    node.dispose();
    drop(node);
    println!("standard LiveNode execution: {scenario} PASS");
    Ok(())
}
