use crate::{common::enums::CtpExchange, config::{CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig}};
use super::super::commands::CommandAttempts;
use std::{sync::{Mutex, atomic::AtomicU64}, time::Duration};
use nautilus_common::{cache::Cache, messages::DataEvent};
use nautilus_model::types::Money;
use super::*;
use anyhow::Result;
use nautilus_common::messages::ExecutionReport;
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{enums::{LiquiditySide, OrderSide}, events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, ClientOrderId}, types::{Currency, Quantity}};
use crate::ctp_api::{CtpOrderSide, InvestorRow, LocalOrderIdentity, Offset, OrderSnapshot,
    CommissionRateObservations, TradeSnapshot, TraderPrivateEvent};
use super::super::{commission::CommissionObservation, inventory::PhysicalAvailability,
    native_facts::{self, order_id}, routing::{OrderRoute, ExecutionRoutes, TradeCoverage, RouteActivation, ReceivedTrade}};
use std::sync::Arc;
use rust_decimal::Decimal;
use nautilus_model::{
    enums::TimeInForce,
    identifiers::{ClientId, StrategyId, TradeId, TraderId},
    orders::{LimitOrder, OrderAny},
    types::Price,
};

fn test_worker(emitter: ExecutionEventEmitter, rates: Option<CommissionRateObservations>,
    routes: Arc<ExecutionRoutes>, physical: PhysicalAvailability) -> TraderWorker {
    TraderWorker {
        config: CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "test".into(),
                    user_id: "test".into(), password: "test".into() }, authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe], account_id: emitter.account_id(),
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
            close_priority: None,
            account_refresh_interval: None,
        },
        native_slot: Default::default(), emitter, generation: Arc::new(AtomicU64::new(1)),
        generation_sequence: Arc::new(AtomicU64::new(1)), session_evidence: Arc::new(Mutex::new(None)),
        execution_routes: routes, rates: rates.map(Arc::new), local_orders: LocalOrders::default(),
        physical: Some(physical), attempts: CommandAttempts::default(),
        baseline_day: None, command_scope: Vec::new(), blocked_commands: Default::default(),
        unknown_fee: false, pending_local: 0,
    }
}

#[test]
fn admitted_order_reserves_its_terminal_receipt() -> Result<()> {
    use crate::execution::commands::tests::contract;
    use nautilus_model::enums::AccountType;
    let instrument = contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let account = AccountId::from("CTP-TEST");
    let emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
        account, AccountType::Margin, Some(Currency::CNY()));
    let (data, _rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
    let physical = PhysicalAvailability::new(account, data.into());
    let mut worker = test_worker(emitter, None, Arc::new(ExecutionRoutes::default()), physical);
    for i in 0..MAX_LOCAL_ORDER_WITNESSES {
        assert!(worker.local_orders.can_admit());
        let owner = ClientOrderId::from(format!("O-{i}").as_str());
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None,
            UUID4::new(), UnixNanos::default(),
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: i.to_string() };
        worker.local_orders.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: 1, market_depth: None, instrument: instrument.clone(),
            local, insert: None, cancel: None, first_cancel_reserved: false, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: true,
        });
        // Leave half the admitted orders awaiting retirement.
        if i % 2 == 0 { worker.retire(owner)?; }
    }
    assert!(!worker.local_orders.can_admit());
    assert_eq!(worker.local_orders.orders.len(), MAX_LOCAL_ORDER_WITNESSES / 2);
    let remaining: Vec<_> = worker.local_orders.orders.keys().copied().collect();
    for owner in remaining {
        worker.retire(owner)?;
        assert!(!worker.local_orders.can_admit());
    }
    assert!(worker.local_orders.orders.is_empty());
    assert_eq!(worker.local_orders.terminal.len(), MAX_LOCAL_ORDER_WITNESSES);
    Ok(())
}

#[test]
fn bound_local_order_rejects_changed_insert_time_from_spi_and_query() -> Result<()> {
    use crate::{ctp_api::{OrderState, TraderSessionEvidence}, execution::commands::tests::contract};
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
    use tokio::sync::mpsc::unbounded_channel;
    for from_query in [false, true] {
        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-BOUND");
        let day = "20261201";
        let at = native_facts::event_time(day, "09:02:00")?;
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        let routes = Arc::new(ExecutionRoutes::default());
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let physical = PhysicalAvailability::new(account, data.into());
        let mut worker = test_worker(emitter, None, routes, physical);
        worker.baseline_day = Some(day.into());
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        worker.local_orders.by_local.insert(local.clone(), owner);
        worker.local_orders.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: 1, market_depth: None, instrument,
            local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
        });
        let native = OrderSnapshot {
            local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        let event = |row| TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
        worker.observe_private(1, day, event(native.clone()))?;
        assert!(matches!(events.try_recv()?, ExecutionEvent::Order(OrderEventAny::Accepted(_))));
        let mut observe = |row: &OrderSnapshot| {
            if from_query {
                worker.observe_query_rows(std::iter::once(row), at)
            } else {
                worker.observe_private(1, day, event(row.clone()))
            }
        };
        observe(&native)?;
        assert!(events.try_recv().is_err());
        let mut changed = native.clone();
        changed.insert_time = "09:00:01".into();
        let error = observe(&changed).unwrap_err();
        assert!(error.to_string().contains("conflicting native order terms"));
        assert!(events.try_recv().is_err());
        assert!(!worker.ready());
        assert!(worker.local_orders.terminal.is_empty());
        let order = &worker.local_orders.orders[&owner];
        assert_eq!(order.venue.as_ref().unwrap().1.insert_time, "09:00:00");
    }
    Ok(())
}

#[test]
fn report_owned_venue_cannot_be_bound_by_local_selector() -> Result<()> {
    use crate::ctp_api::{OrderState, TraderSessionEvidence};
    use crate::execution::commands::tests::contract;
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
        use tokio::sync::mpsc::unbounded_channel;

    let instrument = contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let account = AccountId::from("CTP-TEST");
    let owner = ClientOrderId::from("O-LOCAL");
    let day = "20261201";
    let at = native_facts::event_time(day, "09:02:00")?;
    let mut cache = Cache::default();
    cache.add_instrument(instrument.clone())?;
    let routes = Arc::new(ExecutionRoutes::default());
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], false)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
        account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let (data, _rx) = unbounded_channel::<DataEvent>();
    let physical = PhysicalAvailability::new(account, data.into());
    let mut worker = test_worker(emitter, None, Arc::clone(&routes), physical);
    worker.baseline_day = Some(day.into());
    let native = OrderSnapshot {
        local: LocalOrderIdentity { front_id: 2, session_id: 3, order_ref: "99".into() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: day.into(),
    };
    let event = |row| TraderPrivateEvent::Order(at, Arc::new(
        InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
    // The same serialized callback path first sees an external order.
    worker.observe_private(1, day, event(native.clone()))?;
    let venue = order_id(id, day, "42")?;
    let ExecutionEvent::Report(ExecutionReport::Order(report)) = events.try_recv()? else {
        anyhow::bail!("Expected external order report");
    };
    assert_eq!(report.venue_order_id, venue);
    assert_eq!(routes.order_route(1, venue)?, Some(OrderRoute::Report));

    // A different local selector cannot subsequently claim that venue.
    let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
    let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
        trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
        Price::from("3100"), TimeInForce::Day, None, false, false, false,
        None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
    )));
    worker.local_orders.by_local.insert(local.clone(), owner);
    worker.local_orders.orders.insert(owner, Tracked {
        context, offset: Offset::Open, native_quantity: 1, market_depth: None, instrument,
        local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
        query_binding: false, acceptance_report_pending: false, cancel_report: None,
        fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false,
        rejected: false,
    });
    let conflicting = OrderSnapshot { local, ..native };
    let error = worker.observe_private(1, day, event(conflicting)).unwrap_err();
    assert!(error.to_string().contains("conflicting native owners"));
    assert!(!worker.ready());
    assert_eq!(routes.order_route(1, venue)?, Some(OrderRoute::Report));
    assert!(worker.local_orders.orders[&owner].venue.is_none());
    assert!(events.try_recv().is_err());
    Ok(())
}

#[rstest::rstest]
#[case::pending_identity(None, false)]
#[case::delivered_replay(Some("09:01:00"), true)]
#[case::at_cancel(Some("09:02:00"), true)]
#[case::after_cancel(Some("09:02:01"), false)]
fn recovered_trade_cannot_bypass_a_pending_trade_identity(
    #[case] fill_time: Option<&str>,
    #[case] allowed: bool,
) -> Result<()> {
    use crate::ctp_api::{OrderState, TraderSessionEvidence};
    use crate::execution::{commands::tests::contract, routing::ExecutionRoutes};
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
    use tokio::sync::mpsc::unbounded_channel;

    let instrument = contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let account = AccountId::from("CTP-TEST");
    let owner = ClientOrderId::from("O-CANCELED");
    let day = "20261201";
    let cancel_at = native_facts::event_time(day, "09:02:00")?;
    let at = native_facts::event_time(day, "09:03:00")?;
    let venue = order_id(id, day, "42")?;
    let trade = TradeId::from("rb2701-XSGE.CTP:20261201:75");
    let mut cache = Cache::default();
    cache.add_instrument(instrument)?;
    let routes = Arc::new(ExecutionRoutes::default());
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], false)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
        account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let (data, _rx) = unbounded_channel::<DataEvent>();
    let rates = CommissionRateObservations::fixture_by_volume(day, id, native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3));
    let physical = PhysicalAvailability::new(account, data.into());
    let mut worker = test_worker(emitter, Some(rates), Arc::clone(&routes), physical);
    worker.baseline_day = Some(day.into());
    let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
        trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
        Price::from("3100"), TimeInForce::Day, None, false, false, false,
        None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
    )));
    let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
    let native = OrderSnapshot {
        local: local.clone(), order_status: b'5' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: "09:02:00".into(), trading_day: day.into(),
    };
    // The immutable native selector was bound before cancellation.
    // Only the terminal receipt carries the confirmed cancel time.
    let binding = OrderSnapshot {
        order_status: b'3' as i8, state: Some(OrderState::Resting), cancel_time: String::new(),
        ..native.clone()
    };
    let binding = Arc::new(InvestorRow::order_for_test(binding, "test", "investor", "funds", "     42"));
    routes.bind_local_order(1, venue, owner, Arc::clone(&binding))?;
    worker.local_orders.by_local.insert(local.clone(), owner);
    worker.local_orders.terminal.insert(owner, TerminalReceipt {
        context, raw_symbol: "rb2701".into(), local, offset: Offset::Open, native_quantity: 1, market_depth: None,
        venue: Some((venue, binding)), filled: 0,
        canceled: Some((0, cancel_at)), rejected: false,
    });
    let fill = |system: &str, reference: &str| Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
        order_ref: reference.into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: system.into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: fill_time.unwrap_or("09:01:00").into(), trading_day: day.into(),
    }, "test", "investor"));
    // A terminal replay must obey the same cancellation quantity
    // contract as an ordinary native report. Both documented remaining
    // representations are accepted; impossible values are not duplicates.
    let receipt = &worker.local_orders.terminal[&owner];
    let mut replay = native;
    for remaining in [0, 1] {
        replay.remaining = remaining;
        receipt.verify_order(&replay, at)?;
    }
    for remaining in [-1, 2] {
        replay.remaining = remaining;
        assert!(receipt.verify_order(&replay, at).is_err());
    }
    if let Some(executed) = fill_time {
        use crate::close::{CloseBucket, CloseInventory, ClosePosition};
        use nautilus_model::enums::PositionSide;

        worker.physical.as_mut().unwrap().rebase(&[])?;
        let closing = |worker: &TraderWorker| {
            worker.native_close_available(id, day, CtpOrderSide::Sell, Offset::CloseToday)
        };
        assert_eq!(closing(&worker)?, Quantity::from(0));
        let original = fill("42", "101");
        let result = worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&original)));
        if !allowed {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("CTP private trade timestamp follows retained cancellation"), "{error:#}");
            assert!(events.try_recv().is_err());
            assert!(closing(&worker).is_err());
            routes.ensure_unclaimed_trade(1, trade)?;
            return Ok(());
        }
        result?;
        let ExecutionEvent::Report(ExecutionReport::Fill(report)) = events.try_recv()? else {
            anyhow::bail!("Expected the first late fill to become a standard report");
        };
        assert_eq!(report.trade_id, trade);
        assert_eq!(report.client_order_id, Some(owner));
        assert_eq!(report.commission, Money::from("2 CNY"));
        assert_eq!(report.ts_event, native_facts::event_time(day, executed)?);
        assert!(closing(&worker).is_err());

        let zero = CloseBucket { quantity: Quantity::from(0), reserved: Quantity::from(0) };
        let physical = [CloseInventory {
            instrument_id: id,
            side: PositionSide::Long,
            position: ClosePosition::Dated {
                today: CloseBucket { quantity: Quantity::from(1), ..zero },
                yesterday: zero,
            },
        }];
        replay.remaining = 1;
        let observed = |row| InvestorRow::order_for_test(row, "test", "investor", "funds", "     42");
        assert!(worker.install_physical_refresh(day, &[observed(replay.clone())], &physical, at).is_err());
        assert!(closing(&worker).is_err());
        let corrected = OrderSnapshot {
            order_status: b'0' as i8, state: Some(OrderState::Filled), traded: 1, remaining: 0,
            cancel_time: String::new(), ..replay
        };
        worker.install_physical_refresh(day, &[observed(corrected)], &physical, at)?;
        worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&original)))?;
        assert_eq!(closing(&worker)?, Quantity::from(1));
        assert!(events.try_recv().is_err());

        let mut conflict = original.trade().clone();
        conflict.price = Some(Decimal::from(3099));
        let conflict = Arc::new(InvestorRow::trade_for_test(conflict, "test", "investor"));
        let error = worker.observe_private(1, day, TraderPrivateEvent::Trade(at, conflict)).unwrap_err();
        assert!(error.to_string().contains("conflicting native trade identity"));
        assert!(closing(&worker).is_err());
        assert!(events.try_recv().is_err());
        return Ok(());
    }
    // The same TradeID is already awaiting an order with a different OrderSysID.
    let held_venue = order_id(id, day, "43")?;
    let pending = fill("43", "102");
    routes.retain_held_local(1, account, trade, held_venue, ReceivedTrade { received: at, native: &pending },
        CommissionObservation::unknown())?;
    worker.pending_local = 1;
    let event = TraderPrivateEvent::Trade(at, fill("42", "101"));
    let error = worker.observe_private(1, day, event).unwrap_err();
    assert!(error.to_string().contains("conflicting held local trade identity"));
    assert!(events.try_recv().is_err());
    assert!(!worker.ready());
    routes.ensure_unclaimed_trade(1, trade)?;
    Ok(())
}

#[rstest::rstest]
#[case::before_cancel("09:01:59", true, false)]
#[case::at_cancel("09:02:00", true, false)]
#[case::after_cancel("09:02:01", false, false)]
#[case::fill_first_before_cancel("09:01:59", true, true)]
#[case::fill_first_at_cancel("09:02:00", true, true)]
#[case::fill_first_conflict("09:02:01", false, true)]
fn pending_local_fill_respects_native_cancel_time(
    #[case] executed: &str,
    #[case] allowed: bool,
    #[case] fill_first: bool,
) -> Result<()> {
    use crate::{ctp_api::{OrderState, TraderSessionEvidence}, execution::commands::tests::contract};
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
    use tokio::sync::mpsc::unbounded_channel;

    let instrument = contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let account = AccountId::from("CTP-TEST");
    let owner = ClientOrderId::from("O-CANCEL-PENDING-FILL");
    let day = "20261201";
    let observed = native_facts::event_time(day, "09:03:00")?;
    let canceled_at = native_facts::event_time(day, "09:02:00")?;
    let venue = order_id(id, day, "42")?;
    let mut cache = Cache::default();
    cache.add_instrument(instrument.clone())?;
    let routes = Arc::new(ExecutionRoutes::default());
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, observed, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], false)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
        account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let (data, _rx) = unbounded_channel::<DataEvent>();
    let mut physical = PhysicalAvailability::new(account, data.into());
    physical.rebase(&[])?;
    let rates = CommissionRateObservations::fixture_by_volume(day, id,
        native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3));
    let mut worker = test_worker(emitter, Some(rates), Arc::clone(&routes), physical);
    worker.baseline_day = Some(day.into());
    let quantity = if fill_first { 3 } else { 2 };
    let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
        trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(quantity),
        Price::from("3100"), TimeInForce::Day, None, false, false, false,
        None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), observed,
    )));
    let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
    worker.local_orders.by_local.insert(local.clone(), owner);
    worker.local_orders.orders.insert(owner, Tracked {
        context, offset: Offset::Open, native_quantity: quantity, market_depth: None, instrument,
        local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
        query_binding: false, acceptance_report_pending: false, cancel_report: None,
        fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
    });
    let mut native = OrderSnapshot {
        local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity, traded: 0, remaining: quantity,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: day.into(),
    };
    let order_event = |row| TraderPrivateEvent::Order(observed, Arc::new(
        InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
    worker.observe_private(1, day, order_event(native.clone()))?;
    assert!(matches!(events.try_recv()?, ExecutionEvent::Order(OrderEventAny::Accepted(_))));
    native.state = Some(OrderState::Canceled);
    native.order_status = b'5' as i8;
    native.traded = quantity - 1;
    native.remaining = 1;
    native.cancel_time = "09:02:00".into();
    let cancel_event = order_event(native);
    let available = |worker: &TraderWorker| worker.native_close_available(id, day, CtpOrderSide::Sell, Offset::CloseToday);
    assert_eq!(available(&worker)?, Quantity::from(0));
    let row = Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: executed.into(), trading_day: day.into(),
    }, "test", "investor"));
    let trade_id = native_facts::trade_id(id, day, &row.trade_id)?;
    let event = TraderPrivateEvent::Trade(observed, Arc::clone(&row));
    if fill_first {
        worker.observe_private(1, day, event.clone())?;
        let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected the local fill before cancellation");
        };
        assert_eq!(fill.trade_id, trade_id);
        assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
        let earlier = TradeSnapshot { trade_id: "76".into(), time: "09:01:58".into(), ..row.trade().clone() };
        let earlier_id = native_facts::trade_id(id, day, &earlier.trade_id)?;
        worker.observe_private(1, day, TraderPrivateEvent::Trade(observed,
            Arc::new(InvestorRow::trade_for_test(earlier, "test", "investor"))))?;
        let ExecutionEvent::Order(OrderEventAny::Filled(earlier)) = events.try_recv()? else {
            anyhow::bail!("Expected the earlier execution to be delivered");
        };
        assert_eq!(earlier.trade_id, earlier_id);
        assert_eq!(available(&worker)?, Quantity::from(2));
        let result = worker.observe_private(1, day, cancel_event.clone());
        if allowed {
            result?;
            let ExecutionEvent::Order(OrderEventAny::Canceled(canceled)) = events.try_recv()? else {
                anyhow::bail!("Expected cancellation after the fill");
            };
            assert_eq!((canceled.client_order_id, canceled.ts_event), (owner, canceled_at));
            assert_eq!(worker.local_orders.terminal[&owner].filled, 2);
            worker.observe_private(1, day, cancel_event)?;
            worker.observe_private(1, day, event)?;
            assert_eq!(available(&worker)?, Quantity::from(2));
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("CTP cancellation timestamp precedes retained fill"), "{error:#}");
            let order = &worker.local_orders.orders[&owner];
            assert_eq!((order.filled, order.canceled, order.cancel_emitted), (2, None, false));
            assert!(!worker.local_orders.terminal.contains_key(&owner));
            assert!(available(&worker).is_err());
        }
        assert!(events.try_recv().is_err());
        return Ok(());
    }
    worker.observe_private(1, day, cancel_event)?;
    assert_eq!(worker.local_orders.orders[&owner].canceled, Some((1, canceled_at)));
    assert_eq!(worker.local_orders.orders[&owner].filled, 0);
    assert!(events.try_recv().is_err());
    if allowed {
        worker.observe_private(1, day, event.clone())?;
        let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected fill before the cancellation");
        };
        assert_eq!((fill.client_order_id, fill.venue_order_id, fill.trade_id, fill.last_qty),
            (owner, venue, trade_id, Quantity::from(1)));
        assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
        assert_eq!(fill.commission, Some(Money::from("2 CNY")));
        let ExecutionEvent::Order(OrderEventAny::Canceled(canceled)) = events.try_recv()? else {
            anyhow::bail!("Expected cancellation after the fill");
        };
        assert_eq!((canceled.client_order_id, canceled.ts_event), (owner, canceled_at));
        assert_eq!(worker.local_orders.terminal[&owner].filled, 1);
        worker.observe_private(1, day, event)?;
        assert_eq!(available(&worker)?, Quantity::from(1));
    } else {
        // Verify the quantity before observe_private's existing error
        // handling deliberately invalidates the inventory projection.
        let order = worker.local_orders.orders.get_mut(&owner).unwrap();
        let identity = native_facts::TradeIdentity::new(row.trade(), id)?;
        let result = order.fill(&worker.emitter, worker.physical.as_mut().unwrap(),
            &mut worker.unknown_fee, worker.rates.as_deref(), super::witness::FillObservation { received: observed, native: &row, trade_identity: identity, observed_commission: None }, (&routes, 1));
        let error = result.unwrap_err();
        assert!(error.to_string().contains("CTP local trade timestamp follows retained cancellation"), "{error:#}");
        assert_eq!(available(&worker)?, Quantity::from(0));
        let error = worker.observe_private(1, day, event).unwrap_err();
        assert!(error.to_string().contains("CTP local trade timestamp follows retained cancellation"), "{error:#}");
        let order = &worker.local_orders.orders[&owner];
        assert_eq!((order.filled, order.fill_count, order.cancel_emitted), (0, 0, false));
        assert!(!worker.local_orders.terminal.contains_key(&owner));
        assert!(available(&worker).is_err());
        routes.ensure_unclaimed_trade(1, trade_id)?;
    }
    assert!(events.try_recv().is_err());
    Ok(())
}

#[test]
fn local_held_trade_keeps_first_fee_and_duplicate_does_not_reprice() -> Result<()> {
    use crate::ctp_api::{OrderState, TraderSessionEvidence};
    use nautilus_model::reports::ExecutionMassStatus;
        use crate::execution::commands::tests::contract;
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::enums::AccountType;
    use tokio::sync::mpsc::unbounded_channel;

    let instrument = contract();
    let id = instrument.id();
    let trader = TraderId::from("TESTER-001");
    let account = AccountId::from("CTP-TEST");
    let owner = ClientOrderId::from("O-HELD");
    let day = "20261201";
    let at = native_facts::event_time(day, "09:02:00")?;
    let venue = order_id(id, day, "42")?;
    let trade_id = native_facts::trade_id(id, day, "75")?;
    let fee = Money::from("2 CNY");
    let mut cache = Cache::default();
    cache.add_instrument(instrument.clone())?;
    let routes = Arc::new(ExecutionRoutes::default());
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], false)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
        account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let (data, _rx) = unbounded_channel::<DataEvent>();
    let physical = PhysicalAvailability::new(account, data.into());
    let mut worker = test_worker(emitter, Some(CommissionRateObservations::fixture_by_volume(day, id,
        native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3))), Arc::clone(&routes), physical);
    worker.baseline_day = Some(day.into());
    let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
        trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
        Price::from("3100"), TimeInForce::Day, None, false, false, false,
        None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
    )));
    let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
    worker.local_orders.by_local.insert(local.clone(), owner);
    worker.local_orders.orders.insert(owner, Tracked {
        context, offset: Offset::Open, native_quantity: 1, market_depth: None, instrument,
        local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
        query_binding: false, acceptance_report_pending: false, cancel_report: None,
        fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false,
        rejected: false,
    });
    let row = Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
    }, "test", "investor"));
    assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, None);
    assert!(routes.ensure_query_estimate_scope(1, account).is_err());
    let query_rows = vec![row.as_ref().clone()];
    let query = || reports::independent_fill_reports(
        &query_rows, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, None,
        Some((&routes, 1)), reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() });
    assert!(query().is_err());
    worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
    assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, Some(fee));
    assert_eq!(query()?[0].commission, fee);
    let (retained, _, commission) = routes.held_local(1, account, trade_id, venue)?;
    assert!(Arc::ptr_eq(&retained, &row));
    assert_eq!(commission.fee, Some(fee));
    assert!(events.try_recv().is_err());
    // Deliberately change fixture evidence: neither the duplicate
    // observation nor later association may use the replacement.
    worker.rates = Some(Arc::new(CommissionRateObservations::fixture_by_volume(day, id,
        native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(9), Decimal::from(3))));
    worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
    assert_eq!(worker.pending_local, 1);
    assert_eq!(routes.local_pending(1, venue)?, vec![trade_id]);
    let (retained, _, commission) = routes.held_local(1, account, trade_id, venue)?;
    assert!(Arc::ptr_eq(&retained, &row));
    assert_eq!(commission.fee, Some(fee));
    let native = OrderSnapshot {
        local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: day.into(),
    };
    worker.observe_private(1, day, TraderPrivateEvent::Order(at, Arc::new(
        InvestorRow::order_for_test(native, "test", "investor", "funds", "     42"))))?;
    assert_eq!(worker.pending_local, 0);
    assert!(routes.local_pending(1, venue)?.is_empty());
    assert!(routes.held_local(1, account, trade_id, venue).is_err());
    assert!(worker.local_orders.terminal.contains_key(&owner));
    let mut fills = 0;
    while let Ok(event) = events.try_recv() {
        if let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = event {
            assert_eq!(fill.commission, Some(fee));
            fills += 1;
        }
    }
    assert_eq!(fills, 1);
    assert_eq!(query()?[0].commission, fee);
    assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, Some(fee));
    let mut unknown = row.trade().clone();
    unknown.trade_id = "76".into();
    let unknown_id = native_facts::trade_id(id, day, "76")?;
    let unknown_native = Arc::new(InvestorRow::trade_for_test(unknown.clone(), "test", "investor"));
    routes.retain_held_local(1, account, unknown_id, venue, ReceivedTrade { received: at, native: &unknown_native }, CommissionObservation::unknown())?;
    assert!(routes.query_commission(1, account, unknown_id, venue, &unknown).is_err());
    assert!(routes.retain_held_local(1, account, unknown_id, venue, ReceivedTrade { received: at, native: &unknown_native },
        CommissionObservation { fee: Some(fee), ..CommissionObservation::unknown() }).is_err());
    worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
    assert!(events.try_recv().is_err());
    assert_eq!(routes.trade_coverage(1, account, trade_id, venue, row.trade())?, Some(TradeCoverage::LocalEnqueued));
    let mut conflict = row.trade().clone();
    conflict.quantity = 2;
    assert!(routes.trade_coverage(1, account, trade_id, venue, &conflict).is_err());
    assert!(routes.trade_coverage(1, account, trade_id, order_id(id, day, "43")?, row.trade()).is_err());

    // A first native fee survives failure to enqueue. It is not a
    // delivered fill and a second attempt cannot overwrite or resend it.
    drop(events);
    let mut failed = row.trade().clone();
    failed.trade_id = "77".into();
    let failed_id = native_facts::trade_id(id, day, "77")?;
    let failed_native = Arc::new(InvestorRow::trade_for_test(failed.clone(), "test", "investor"));
    let fill = |commission| OrderFilled::new(
        trader, StrategyId::from("CTP-001"), id, owner, venue, account,
        failed_id, OrderSide::Buy, nautilus_model::enums::OrderType::Limit,
        Quantity::from(1), Price::from("3100"), Currency::CNY(),
        LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
        None, commission, None, None,
    );
    assert!(routes.enqueue_local_fill(1, &worker.emitter, &failed_native, fill(Some(fee))).is_err());
    assert_eq!(routes.trade_coverage(1, account, failed_id, venue, &failed)?,
        Some(TradeCoverage::LocalObserved));
    assert_eq!(routes.query_commission(1, account, failed_id, venue, &failed)?, Some(fee));
    assert!(routes.enqueue_local_fill(1, &worker.emitter, &failed_native,
        fill(Some(Money::from("9 CNY")))).is_err());
    assert_eq!(routes.query_commission(1, account, failed_id, venue, &failed)?, Some(fee));
    Ok(())
}

#[test]
fn report_fee_failure_keeps_private_route_available_for_replay() -> Result<()> {
    use crate::{ctp_api::{OrderState, TraderSessionEvidence}, execution::commands::tests::contract};
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
    use tokio::sync::mpsc::unbounded_channel;

    let definition = contract();
    let id = definition.id();
    let account = AccountId::from("CTP-TEST");
    let day = "20261201";
    let at = native_facts::event_time(day, "09:02:00")?;
    let venue = order_id(id, day, "42")?;
    let trade_id = native_facts::trade_id(id, day, "75")?;
    let mut cache = Cache::default();
    cache.add_instrument(definition)?;
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
    let order = OrderSnapshot {
        local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: day.into(),
    };
    let trade = Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
    }, "test", "investor"));
    let event = || TraderPrivateEvent::Trade(at, Arc::clone(&trade));
    for (public, scoped) in [(true, false), (false, false), (false, true)] {
        let routes = Arc::new(ExecutionRoutes::default());
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1),
            evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], public)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let mut worker = test_worker(emitter, None, Arc::clone(&routes), PhysicalAvailability::new(account, data.into()));
        if public {
            worker.physical = None;
        } else {
            worker.baseline_day = Some(day.into());
            if scoped { worker.command_scope = vec!["hc2701-XSGE.CTP".parse()?]; }
            worker.physical.as_mut().unwrap().install(Some(Default::default()), []);
        }
        worker.observe_private(1, day, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(order.clone(), "test", "investor", "funds", "     42"))))?;
        assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
        worker.observe_private(1, day, event())?;
        assert!(events.try_recv().is_err());
        assert_eq!(routes.trade_coverage(1, account, trade_id, venue, trade.trade())?, None);
        assert!(worker.consumes_private(1));
        if !public {
            assert!(worker.unknown_fee);
            assert!(!worker.command_allowed(id));
            assert_eq!(worker.physical.as_ref().unwrap().is_valid(), scoped);
        }
        // The fixture supplies an independently proven pre-execution observation.
        worker.rates = Some(Arc::new(CommissionRateObservations::fixture_by_volume(day, id,
            native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3))));
        worker.observe_private(1, day, event())?;
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected repaired standard fill report");
        };
        assert_eq!((fill.trade_id, fill.commission), (trade_id, Money::from("2 CNY")));
        worker.observe_private(1, day, event())?;
        assert!(events.try_recv().is_err());
    }
    Ok(())
}
