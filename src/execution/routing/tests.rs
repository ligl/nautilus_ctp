impl ExecutionRoutes {
    fn deliver(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent) -> Result<()> {
        self.deliver_live(generation, day, emitter, event, None)
    }
}

use nautilus_core::{UUID4, time::get_atomic_clock_realtime};
use nautilus_model::orders::Order;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use nautilus_common::{cache::{Cache, CacheView},
    clock::VirtualClock, messages::ExecutionEvent, msgbus::get_message_bus};
use nautilus_execution::engine::ExecutionEngine;
use nautilus_model::{enums::OrderStatus, identifiers::{ClientId, TraderId}};
use rust_decimal::Decimal;
use super::*;
use crate::{
    common::enums::CtpExchange,
    ctp_api::{CommissionRateObservations, Offset, TraderPrivateEvent},
};
use nautilus_common::messages::{ExecutionReport, execution::CancelOrder};
use nautilus_model::{
    enums::OrderSide,
    events::OrderEventAny,
    identifiers::{AccountId, ClientOrderId},
    types::{Currency, Money, Quantity},
};
use crate::{
    config::{CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig},
    ctp_api::{CtpOrderSide, LocalOrderIdentity},
    execution::{CtpExecutionClient, commands::tests::contract},
};

#[test]
fn report_witness_capacity_reserved_before_private_delivery() -> Result<()> {
    let at = native_facts::event_time("20261201", "09:05:00")?;
    let account = AccountId::from("CTP-TEST");
    let cache = Cache::default();
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
    for public in [true, false] {
        let routes = ExecutionRoutes::default();
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() },
            &cache, &mass, &[], &[], public)?;
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        let local = if public { 0 } else { super::super::orders::MAX_LOCAL_ORDER_WITNESSES };
        assert!(live.native_orders.is_empty() && live.trades.is_empty());
        assert!(live.native_orders.capacity() >= MAX_REPORT_ORDER_WITNESSES + local);
        assert!(live.trades.capacity() >= MAX_TRADE_WITNESSES);
    }
    Ok(())
}

#[test]
#[ignore = "opt-in Release M5 local path benchmark"]
fn benchmark_m5_report_delivery() -> Result<()> {
    use super::super::tests::{M5Samples, m5_measure, m5_samples};
    use nautilus_model::enums::AccountType;
    let day = "20261201";
    let at = native_facts::event_time(day, "09:05:00")?;
    let executed = native_facts::event_time(day, "09:01:00")?;
    let account = AccountId::from("CTP-TEST");
    for scale in [256_usize, 2048, MAX_REPORT_ORDER_WITNESSES] {
        let definition = contract();
        let id = definition.id();
        let mut cache = Cache::default();
        cache.add_instrument(definition)?;
        let routes = ExecutionRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], true)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
        let expected = Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?;
        let mut order_samples = M5Samples::with_capacity(scale);
        let mut fill_samples = M5Samples::with_capacity(scale);
        let mut replay_samples = M5Samples::with_capacity(scale);
        let mut terminal_samples = M5Samples::with_capacity(scale);
        for i in 1..=scale {
            let system = i.to_string();
            let row = TradeSnapshot {
                order_ref: system.clone(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                system_id: system.clone(), trade_id: system.clone(), side: Some(CtpOrderSide::Buy),
                offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
                date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
            };
            let native = OrderSnapshot {
                local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: system.clone() },
                order_status: b'3' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: system.clone(),
                side: row.side, offset: row.offset, state: Some(OrderState::Resting),
                order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
                price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
                cancel_time: String::new(), trading_day: day.into(),
            };
            let terminal = OrderSnapshot { order_status: b'0' as i8, state: Some(OrderState::Filled),
                traded: 1, remaining: 0, ..native.clone() };
            let order = TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(native, "test", "investor", "funds", &system)));
            m5_measure(&mut order_samples, || routes.deliver_live(1, day, &emitter, order, Some(&rates)))?;
            assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
            let observation = Arc::new(InvestorRow::trade_for_test(row, "test", "investor"));
            let fill = TraderPrivateEvent::Trade(at, Arc::clone(&observation));
            m5_measure(&mut fill_samples, || routes.deliver_live(1, day, &emitter, fill, Some(&rates)))?;
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected measured standard fill");
            };
            assert_eq!(fill.commission, expected);
            assert_eq!(fill.trade_id, native_facts::trade_id(id, day, &system)?);
            let end = TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(terminal, "test", "investor", "funds", &system)));
            m5_measure(&mut terminal_samples, || routes.deliver_live(1, day, &emitter, end, Some(&rates)))?;
            assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
            let replay = TraderPrivateEvent::Trade(at, observation);
            m5_measure(&mut replay_samples, || routes.deliver_live(1, day, &emitter, replay, None))?;
            assert!(events.try_recv().is_err(), "duplicate fill must not be published");
        }
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert_eq!(live.native_orders.len(), scale);
            assert_eq!(live.trades.len(), scale);
            assert!(live.held.is_empty());
        }
        for (name, values) in [("report_order", &mut order_samples), ("report_fill", &mut fill_samples),
            ("report_terminal", &mut terminal_samples), ("report_duplicate_fill", &mut replay_samples)] {
            m5_samples(name, scale, values);
        }
    }
    Ok(())
}

#[test]
fn six_market_fee_matrix_projects_standard_fill_reports() -> Result<()> {
    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_execution::reconciliation::reconcile_fill_report;
    let day = "20261201";
    let at = native_facts::event_time(day, "09:05:00")?;
    let executed = native_facts::event_time(day, "09:01:00")?;
    let account = AccountId::from("CTP-TEST");
    for (market, raw, product) in [
        (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
        (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
        (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
    ] {
        let definition: InstrumentAny = parse_future(CtpInstrument {
            instrument_id: raw, exchange_id: market.as_str(), product_id: product,
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default())?.into();
        let id = definition.id();
        // Generic Close is only unambiguous here because the two
        // tiers agree. Explicit offsets test report projection only.
        for offset in [Offset::Open, Offset::Close, Offset::CloseToday, Offset::CloseYesterday] {
            for (money, volume, expected) in [
                (0.0001, 0.0, "6.20"), (0.0, 1.25, "2.50"),
                (0.0001, 1.25, "8.70"), (0.0, 0.0, "0"),
            ] {
                let rates = CommissionRateObservations::matrix_fixture(
                    id, executed.as_u64() - 1, offset, money, volume);
                for side in [CtpOrderSide::Buy, CtpOrderSide::Sell] {
                    use nautilus_model::{enums::TimeInForce, events::{OrderAccepted, OrderSubmitted},
                        identifiers::StrategyId, orders::{LimitOrder, OrderAny}, types::Price};
                    let trader = TraderId::from("TESTER-001");
                    let strategy = StrategyId::from("CTP-001");
                    let owner = ClientOrderId::from("MATRIX");
                    let venue = native_facts::order_id(id, day, "42")?;
                    let direction = if matches!(side, CtpOrderSide::Buy) { OrderSide::Buy } else { OrderSide::Sell };
                    let mut order = OrderAny::Limit(LimitOrder::new(
                        trader, strategy, id, owner, direction, Quantity::from(2),
                        Price::from("3100"), TimeInForce::Day, None, false, offset != Offset::Open, false,
                        None, None, None, None, None, None, None, None, None, None, None,
                        UUID4::new(), 0.into(),
                    ));
                    order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                        trader, strategy, id, owner, account, UUID4::new(), 0.into(), 0.into(), None,
                    )))?;
                    order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                        trader, strategy, id, owner, venue, account, UUID4::new(), 0.into(), 0.into(), false, None,
                    )))?;
                    let mut cache = Cache::default();
                    cache.add_instrument(definition.clone())?;
                    cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
                    cache.build_index();
                    let row = TradeSnapshot {
                        order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
                        system_id: "42".into(), trade_id: "75".into(), side: Some(side),
                        offset: Some(offset), speculative: true, quantity: 2,
                        price: Some(Decimal::from(3100)), date: day.into(),
                        time: "09:01:00".into(), trading_day: day.into(),
                    };
                    let rows = [InvestorRow::trade_for_test(row, "test", "investor")];
                    let query = |rates| reports::independent_fill_reports(
                        &rows, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, rates,
                        None, reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() });
                    assert!(query(None).is_err());
                    let fills = query(Some(&rates))?;
                    assert_eq!(fills.len(), 1);
                    assert_eq!(fills[0].instrument_id, id);
                    assert_eq!(fills[0].commission,
                        Money::from_decimal_exact(expected.parse()?, Currency::CNY())?);
                    let event = reconcile_fill_report(&cache.order(&owner).unwrap(), &fills[0],
                        &definition, at, false).context("Core did not reconcile new fill")?;
                    cache.update_order(&event)?;
                    // The reconciled event has no adapter info. Scoped native
                    // identities must recover the original fee without rates.
                    let restored = reports::independent_fill_reports(
                        &rows, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, None,
                        None, reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() })?;
                    assert_eq!(restored.len(), 1);
                    assert_eq!(restored[0].commission, fills[0].commission);
                    let order = cache.order(&owner).unwrap();
                    assert!(reconcile_fill_report(&order, &restored[0], &definition, at, false).is_none());
                    assert_eq!(order.filled_qty(), Quantity::from(2));
                    assert_eq!(order.trade_ids().len(), 1);
                    assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fills[0].commission));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn all_market_external_private_fee_shares_bound_rates_without_repricing() -> Result<()> {
    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_model::enums::AccountType;
    use nautilus_common::messages::ExecutionEvent;
    let day = "20261201";
    let at = native_facts::event_time(day, "09:05:00")?;
    let executed = native_facts::event_time(day, "09:01:00")?;
    let account = AccountId::from("CTP-TEST");
    for (market, raw, product) in [
        (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
        (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
        (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
    ] {
        let definition: InstrumentAny = parse_future(CtpInstrument {
            instrument_id: raw, exchange_id: market.as_str(), product_id: product,
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default())?.into();
        let id = definition.id();
        let mut cache = Cache::default();
        cache.add_instrument(definition)?;
        let routes = ExecutionRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], true)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
        let late = CommissionRateObservations::for_fee_test_contract(executed.as_u64(), id);
        let row = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
        };
        let event = |row: &TradeSnapshot| TraderPrivateEvent::Trade(at, Arc::new(
            InvestorRow::trade_for_test(row.clone(), "test", "investor")));
        // A rate observed too late is not a fee witness.
        assert!(routes.deliver_with_fee(1, day, &emitter, event(&row), |_, _| None, Some(&late)).is_err());
        assert!(events.try_recv().is_err());
        assert!(routes.active.lock().unwrap().as_ref().unwrap().held.is_empty());
        // This fresh isolated call supplies a verified earlier rate;
        // production worker would retire the failed generation instead.
        let observation = Arc::new(InvestorRow::trade_for_test(row.clone(), "test", "investor"));
        routes.deliver_with_fee(1, day, &emitter, TraderPrivateEvent::Trade(at, Arc::clone(&observation)),
            |_, _| None, Some(&rates))?;
        assert!(events.try_recv().is_err());
        let trade = native_facts::trade_id(id, day, "75")?;
        assert!(Arc::ptr_eq(&routes.active.lock().unwrap().as_ref().unwrap()
            .trades.get(&trade).unwrap().native, &observation));
        let expected = Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?;
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades.get(&trade).unwrap().commission, Some(expected));
        let venue = native_facts::order_id(id, day, "42")?;
        let queried = vec![InvestorRow::trade_for_test(row.clone(), "test", "investor")];
        let query = |rate: Option<&CommissionRateObservations>| reports::independent_fill_reports(
            &queried, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, rate,
            Some((&routes, 1)), reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() });
        // This fixture has independently validated native order terms
        // for the simulated mass report. The fee must survive missing
        // or later rate observations, before association and Core apply.
        assert_eq!(query(None)?[0].commission, expected);
        assert_eq!(query(Some(&late))?[0].commission, expected);
        let mut conflict = row.clone();
        conflict.quantity = 2;
        assert!(routes.query_commission(1, account, trade, venue, &conflict).is_err());
        assert!(routes.query_commission(2, account, trade, venue, &row).is_err());
        routes.deliver_with_fee(1, day, &emitter, event(&row),
            |_, _| panic!("Held fee must not be recalculated"), Some(&late))?;
        let native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(market), instrument: raw.into(), system_id: row.system_id.clone(),
            side: row.side, offset: row.offset, state: Some(OrderState::Resting),
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
            price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        routes.deliver_live(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(native.clone(), "test", "investor", "funds", "42"))), Some(&late))?;
        let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
            anyhow::bail!("Expected order report");
        };
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected held fill");
        };
        assert_eq!(fill.commission, expected);
        assert_eq!(fill.instrument_id, id);
        assert_eq!(fill.trade_id, trade);
        assert_eq!(query(None)?[0].commission, expected);
        assert_eq!(query(Some(&late))?[0].commission, expected);
        routes.deliver_with_fee(1, day, &emitter, event(&row),
            |_, _| panic!("Delivered fee must not be recalculated"), Some(&late))?;
        assert!(events.try_recv().is_err());
        // An actual original witness is retained even if the rate is
        // unfit for a new calculation. The amount below is a fixture
        // oracle. Independent historical queries retain their fee gate.
        let other = TradeSnapshot { system_id: "43".into(), order_ref: "102".into(),
            trade_id: "76".into(), ..row };
        routes.deliver_with_fee(1, day, &emitter, event(&other), |_, _| Some(Money::from("2 CNY")), Some(&late))?;
        let other_id = native_facts::trade_id(id, day, "76")?;
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades.get(&other_id).unwrap().commission,
            Some(Money::from("2 CNY")));

        // Query-first, including before native order association. The
        // query's rate-derived fee must survive a later private callback
        // without rates. It must not suppress that private report.
        let first_query = TradeSnapshot { system_id: "44".into(), order_ref: "103".into(),
            trade_id: "77".into(), ..other.clone() };
        let first_id = native_facts::trade_id(id, day, "77")?;
        let first_venue = native_facts::order_id(id, day, "44")?;
        let rows = vec![InvestorRow::trade_for_test(first_query.clone(), "test", "investor")];
        let query_first = |rate: Option<&CommissionRateObservations>| reports::independent_fill_reports(
            &rows, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, rate,
            Some((&routes, 1)), reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() });
        // A failed multi-row projection never commits the first row.
        let mut duplicate = rows.clone();
        duplicate.extend(rows.clone());
        assert!(reports::independent_fill_reports(&duplicate, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account }, Some(&rates), Some((&routes, 1)),
            reports::FillScope::ValidatedMass { orders: &[], canceled_fill_deltas: &HashMap::new() }).is_err());
        assert_eq!(routes.query_commission(1, account, first_id, first_venue, &first_query)?, None);
        if market == CtpExchange::Dce {
            // Failed estimation must not retain an invented first fee.
            assert!(query_first(Some(&late)).is_err());
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert!(!live.trades.contains_key(&first_id));
        }
        assert_eq!(query_first(Some(&rates))?[0].commission, expected);
        assert_eq!(query_first(None)?[0].commission, expected);
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades[&first_id].coverage, TradeCoverage::Query);
        assert!(routes.query_commission(1, AccountId::from("CTP-OTHER"), first_id, first_venue, &first_query).is_err());
        routes.deliver_with_fee(1, day, &emitter, event(&first_query),
            |_, _| panic!("Query fee must not be recalculated"), None)?;
        assert!(events.try_recv().is_err());
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert!(live.held[&first_venue].contains(&first_id));
            assert!(matches!(live.trades[&first_id].coverage, TradeCoverage::HeldReport { .. }));
            assert_eq!(live.trades[&first_id].commission, Some(expected));
        }
        let next_order = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: first_query.order_ref.clone() },
            system_id: first_query.system_id.clone(), ..native
        };
        routes.deliver_live(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(next_order, "test", "investor", "funds", "44"))), None)?;
        let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
            anyhow::bail!("Expected query-first order report");
        };
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected query-first private fill");
        };
        assert_eq!(fill.trade_id, first_id);
        assert_eq!(fill.commission, expected);
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades[&first_id].coverage, TradeCoverage::ReportEnqueued);
        routes.deliver_live(1, day, &emitter, event(&first_query), None)?;
        assert!(events.try_recv().is_err());
    }
    Ok(())
}

#[test]
fn all_market_late_private_fill_uses_prior_rate_without_repricing() -> Result<()> {
    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_model::{enums::{AccountType, TimeInForce},
        identifiers::{ClientOrderId, StrategyId}, orders::{LimitOrder, OrderAny}, types::Price};
    let day = "20261201";
    let at = native_facts::event_time(day, "09:05:00")?;
    let executed = native_facts::event_time(day, "09:01:00")?;
    let account = AccountId::from("CTP-TEST");
    let trader = TraderId::from("TESTER-001");
    for (market, raw, product) in [
        (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
        (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
        (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
    ] {
        let definition: InstrumentAny = parse_future(CtpInstrument {
            instrument_id: raw, exchange_id: market.as_str(), product_id: product,
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default())?.into();
        let id = definition.id();
        let mut cache = Cache::default();
        cache.add_instrument(definition)?;
        let routes = ExecutionRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
        routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], true)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            trader, account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let owner = ClientOrderId::from("O-LATE");
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        let native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() },
            order_status: b'5' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(market), instrument: raw.into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: "09:02:00".into(), trading_day: day.into(),
        };
        let row = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
        };
        let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
        let late = CommissionRateObservations::for_fee_test_contract(executed.as_u64(), id);
        let observation = Arc::new(InvestorRow::trade_for_test(row, "test", "investor"));
        // Isolated direct calls deliberately vary rate evidence. The
        // real worker retires its generation on a delivery error.
        let canceled_at = Some(native_facts::event_time(day, "09:02:00")?);
        assert!(routes.deliver_recovered_trade(PrivateDelivery { generation: 1, day, emitter: &emitter },
            ReceivedTrade { received: at, native: &observation }, RecoveredOrder { context, native: &native, canceled_at }, |_, _| None, Some(&late)).is_err());
        assert!(events.try_recv().is_err());
        routes.deliver_recovered_trade(PrivateDelivery { generation: 1, day, emitter: &emitter },
            ReceivedTrade { received: at, native: &observation }, RecoveredOrder { context, native: &native, canceled_at }, |_, _| None, Some(&rates))?;
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected recovered standard FillReport");
        };
        assert_eq!(fill.client_order_id, Some(owner));
        assert_eq!(fill.instrument_id, id);
        assert_eq!(fill.commission, Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?);
        routes.deliver_recovered_trade(PrivateDelivery { generation: 1, day, emitter: &emitter },
            ReceivedTrade { received: at, native: &observation }, RecoveredOrder { context, native: &native, canceled_at }, |_, _| panic!("Replayed fee must not be evaluated"), Some(&late))?;
        assert!(events.try_recv().is_err());
    }
    Ok(())
}

#[rstest::rstest]
#[case::before_cancel("09:01:59", true, false)]
#[case::at_cancel("09:02:00", true, false)]
#[case::after_cancel("09:02:01", false, false)]
#[case::fill_first_before_cancel("09:01:59", true, true)]
#[case::fill_first_at_cancel("09:02:00", true, true)]
#[case::fill_first_conflict("09:02:01", false, true)]
fn private_report_fill_respects_native_cancel_time(
    #[case] executed: &str,
    #[case] allowed: bool,
    #[case] fill_first: bool,
) -> Result<()> {
    use nautilus_model::enums::AccountType;

    let definition = contract();
    let id = definition.id();
    let day = "20261201";
    let observed = native_facts::event_time(day, "09:03:00")?;
    let account = AccountId::from("CTP-TEST");
    let mut cache = Cache::default();
    cache.add_instrument(definition)?;
    let routes = ExecutionRoutes::default();
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), observed, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], true)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
        TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let quantity = if fill_first { 3 } else { 2 };
    let native = OrderSnapshot {
        local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() },
        order_status: b'5' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity, traded: quantity - 1, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: "09:02:00".into(), trading_day: day.into(),
    };
    let order_event = |row| TraderPrivateEvent::Order(observed, Arc::new(
        InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
    let row = TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: executed.into(), trading_day: day.into(),
    };
    let trade = native_facts::trade_id(id, day, &row.trade_id)?;
    let trade_event = |row| TraderPrivateEvent::Trade(observed, Arc::new(
        InvestorRow::trade_for_test(row, "test", "investor")));
    let event = trade_event(row.clone());
    let fee = Money::from("2 CNY");
    let canceled_at = native_facts::event_time(day, "09:02:00")?;
    if fill_first {
        let resting = OrderSnapshot {
            order_status: b'3' as i8, state: Some(OrderState::Resting),
            traded: 0, remaining: quantity, cancel_time: String::new(), ..native.clone()
        };
        routes.deliver(1, day, &emitter, order_event(resting))?;
        assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
        routes.deliver_with_fee(1, day, &emitter, event.clone(), |_, _| Some(fee), None)?;
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
            anyhow::bail!("Expected the fill before cancellation");
        };
        assert_eq!(fill.trade_id, trade);
        assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
        // The last arrival is not the latest execution.
        let earlier = TradeSnapshot { trade_id: "76".into(), time: "09:01:58".into(), ..row };
        let earlier_id = native_facts::trade_id(id, day, &earlier.trade_id)?;
        routes.deliver_with_fee(1, day, &emitter, trade_event(earlier), |_, _| Some(fee), None)?;
        let ExecutionEvent::Report(ExecutionReport::Fill(earlier)) = events.try_recv()? else {
            anyhow::bail!("Expected the earlier execution to be delivered");
        };
        assert_eq!(earlier.trade_id, earlier_id);
        let partial = OrderSnapshot {
            order_status: b'1' as i8, state: Some(OrderState::Partial), cancel_time: String::new(), ..native.clone()
        };
        routes.deliver(1, day, &emitter, order_event(partial))?;
        let ExecutionEvent::Report(ExecutionReport::Order(partial)) = events.try_recv()? else {
            anyhow::bail!("Expected the native partial status");
        };
        assert_eq!(partial.order_status, OrderStatus::PartiallyFilled);
        let query = routes.query_cancellations(1, [&native], None, observed);
        if allowed {
            assert_eq!(query?[&fill.venue_order_id], (quantity - 1, canceled_at));
        } else {
            assert!(query.unwrap_err().to_string().contains("CTP cancellation timestamp precedes retained fill"));
        }
        let cancellation = order_event(native);
        let result = routes.deliver(1, day, &emitter, cancellation.clone());
        if allowed {
            result?;
            for replay in [false, true] {
                if replay { routes.deliver(1, day, &emitter, cancellation.clone())?; }
                let ExecutionEvent::Report(ExecutionReport::Order(report)) = events.try_recv()? else {
                    anyhow::bail!("Expected the native cancellation");
                };
                assert_eq!((report.order_status, report.ts_last), (OrderStatus::Canceled, canceled_at));
            }
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("CTP cancellation timestamp precedes retained fill"), "{error:#}");
            assert_eq!(routes.queried_fill_cancellation(1, account, fill.venue_order_id)?, None);
        }
        routes.deliver(1, day, &emitter, event)?;
        assert!(events.try_recv().is_err());
        return Ok(());
    }
    routes.deliver(1, day, &emitter, order_event(native))?;
    let ExecutionEvent::Report(ExecutionReport::Order(canceled)) = events.try_recv()? else {
        anyhow::bail!("Expected the native canceled order report");
    };
    assert_eq!(canceled.order_status, OrderStatus::Canceled);
    assert_eq!(canceled.ts_last, canceled_at);
    let result = routes.deliver_with_fee(1, day, &emitter, event.clone(), |_, _| Some(fee), None);
    if allowed {
        result?;
        let ExecutionEvent::Report(ExecutionReport::Fill(report)) = events.try_recv()? else {
            anyhow::bail!("Expected the late private fill");
        };
        assert_eq!((report.trade_id, report.venue_order_id, report.commission),
            (trade, canceled.venue_order_id, fee));
        assert_eq!(report.ts_event, native_facts::event_time(day, executed)?);
        routes.deliver(1, day, &emitter, event)?;
    } else {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("CTP private trade timestamp follows retained cancellation"), "{error:#}");
        routes.ensure_unclaimed_trade(1, trade)?;
    }
    assert!(events.try_recv().is_err());
    Ok(())
}

#[rstest::rstest]
#[case::claimed(false, false)]
#[case::unclaimed(true, false)]
#[case::external_fallback(false, true)]
fn held_report_preserves_original_fee_and_never_infers_mixed_close_allocation(#[case] unclaimed: bool, #[case] fallback: bool) -> Result<()> {
    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_model::enums::AccountType;
    use nautilus_common::messages::ExecutionEvent;
    let day = "20261201";
    let definition: InstrumentAny = parse_future(CtpInstrument {
        instrument_id: "m2701", exchange_id: "DCE", product_id: "m",
        product_class: "1", delivery_year: 2027, delivery_month: 1,
        open_date: "20260102", expire_date: "20270115",
        volume_multiple: 10, price_tick: Decimal::ONE,
    }, UnixNanos::default(), UnixNanos::default())?.into();
    let id = definition.id();
    let account = AccountId::from("CTP-TEST");
    let at = native_facts::event_time(day, "09:05:00")?;
    let mut cache = Cache::default();
    cache.add_instrument(definition)?;
    let routes = ExecutionRoutes::default();
    let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
    routes.activate(RouteActivation { generation: 1, current: &AtomicU64::new(1), evidence: &TraderSessionEvidence::for_test() }, &cache, &mass, &[], &[], true)?;
    let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
        TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
    emitter.set_sender(tx);
    let rates = CommissionRateObservations::for_fee_test_contract(1, id);
    let trade = |system: &str, reference: &str, tid: &str, side, offset, qty, time: &str| {
        TradeSnapshot {
            order_ref: reference.into(), exchange: Ok(CtpExchange::Dce),
            instrument: "m2701".into(), system_id: system.into(), trade_id: tid.into(),
            side: Some(side), offset: Some(offset), speculative: true, quantity: qty,
            price: Some(Decimal::from(3100)), date: day.into(), time: time.into(), trading_day: day.into(),
        }
    };
    let event = |row: &TradeSnapshot| TraderPrivateEvent::Trade(at, Arc::new(
        InvestorRow::trade_for_test(row.clone(), "test", "investor")));
    let opening = trade("42", "101", "75", CtpOrderSide::Buy, Offset::Open, 2, "09:01:00");
    let closing = trade("43", "102", "76", CtpOrderSide::Sell, Offset::Close, 3, "09:02:00");
    routes.deliver_live(1, day, &emitter, event(&opening), Some(&rates))?;
    routes.deliver_live(1, day, &emitter, event(&opening), Some(&rates))?;
    // An original fee is evidence, unlike a synthetic quota seed.
    routes.deliver_with_fee(1, day, &emitter, event(&closing),
        |_, _| Some(Money::from("13 CNY")), Some(&rates))?;
    routes.deliver_with_fee(1, day, &emitter, event(&closing),
        |_, _| panic!("Held original fee must not be recalculated"), None)?;
    {
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        assert_eq!(live.held_count, 2);
        assert_eq!(live.trades.get(&native_facts::trade_id(id, day, "76")?).unwrap().commission,
            Some(Money::from("13 CNY")));
    }
    assert!(events.try_recv().is_err());
    let held_rows = [&opening, &closing].into_iter().map(|row|
        InvestorRow::trade_for_test(row.clone(), "test", "investor")).collect::<Vec<_>>();
    routes.validate_repeat_snapshot(1, &[], &held_rows, &reports::MassScope::default())?;
    assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().held_count, 2);
    // Fill the remaining shared witness slots with isolated synthetic
    // occupancy, not delivered economic facts. Held trades already own
    // their slots and must be deliverable even at the exact limit.
    let filler_ids = {
        let mut active = routes.active.lock().unwrap();
        let live = active.as_mut().unwrap();
        let mut filler_ids = Vec::new();
        for i in 0..(MAX_TRADE_WITNESSES - live.trades.len()) {
            let raw_id = (1000 + i).to_string();
            let mut row = opening.clone();
            row.trade_id = raw_id.clone();
            let tid = native_facts::trade_id(id, day, &raw_id)?;
            assert!(live.trades.insert(tid, TradeWitness {
                native: Arc::new(InvestorRow::trade_for_test(row, "test", "investor")), venue: native_facts::order_id(id, day, "42")?,
                commission: Some(Money::from("2 CNY")), coverage: TradeCoverage::Query,
            }).is_none());
            filler_ids.push(tid);
        }
        assert_eq!(live.trades.len(), MAX_TRADE_WITNESSES);
        filler_ids
    };
    let overflow = trade("44", "103", "77", CtpOrderSide::Buy, Offset::Open, 1, "09:03:00");
    let error = routes.deliver_live(1, day, &emitter, event(&overflow), Some(&rates)).unwrap_err();
    assert!(error.to_string().contains("trade witness capacity exhausted"));
    assert!(events.try_recv().is_err());
    // Associate in reverse order: the first fee must remain unchanged.
    for row in [&closing, &opening] {
        let native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Dce), instrument: "m2701".into(), system_id: row.system_id.clone(),
            side: row.side, offset: row.offset, state: Some(OrderState::Resting),
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: row.quantity, traded: 0, remaining: row.quantity,
            price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        routes.deliver(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(native, "test", "investor", "funds", &row.system_id))))?;
        let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
            anyhow::bail!("Expected native order report");
        };
        if row.offset == Some(Offset::Close) {
            // The worker has no current Core position attribution. Preserve
            // exactly the same fee and native quantity until a safe query.
            let live = routes.active.lock().unwrap();
            let witness = live.as_ref().unwrap().trades.get(&native_facts::trade_id(id, day, "76")?).unwrap();
            assert_eq!(witness.commission, Some(Money::from("13 CNY")));
            assert_eq!(witness.native.quantity, 3);
            assert!(matches!(witness.coverage, TradeCoverage::HeldReport { .. }));
            assert!(events.try_recv().is_err());
        } else {
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected held opening fill");
            };
            assert_eq!(fill.trade_id, native_facts::trade_id(id, day, "75")?);
        }
        routes.deliver_live(1, day, &emitter, event(row), Some(&rates))?;
        assert!(events.try_recv().is_err());
    }
    {
        let mut active = routes.active.lock().unwrap();
        let live = active.as_mut().unwrap();
        assert_eq!(live.held_count, 1);
        assert_eq!(live.held.len(), 1);
        assert_eq!(live.held[&native_facts::order_id(id, day, "43")?], vec![native_facts::trade_id(id, day, "76")?]);
        assert_eq!(live.trades.len(), MAX_TRADE_WITNESSES);
        for tid in filler_ids {
            assert!(live.trades.remove(&tid).is_some());
        }
        assert_eq!(live.trades.len(), 2);
    }
    // An account-wide repeat query must cover each previously witnessed
    // native order and trade. It must not re-apply existing fills.
    let (orders, trades) = {
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        (live.native_orders.values().map(|row| row.native.as_ref().clone()).collect::<Vec<_>>(),
            [&opening, &closing].into_iter().map(|row|
                InvestorRow::trade_for_test(row.clone(), "test", "investor")).collect::<Vec<_>>())
    };
    routes.validate_repeat_snapshot(1, &orders, &trades, &reports::MassScope::default())?;
    assert!(routes.validate_repeat_snapshot(1, &orders, &trades[..1], &reports::MassScope::default()).is_err());
    let other_instrument = crate::execution::commands::tests::contract();
    let selected = [other_instrument.id()];
    cache.add_instrument(other_instrument)?;
    let other_scope = reports::MassScope::new(&cache, &selected)?;
    routes.validate_repeat_snapshot(1, &[], &[], &other_scope)?;
    let selected = [id];
    let same_scope = reports::MassScope::new(&cache, &selected)?;
    assert!(routes.validate_repeat_snapshot(1, &orders, &trades[..1], &same_scope).is_err());
    // A repeat query may discover a new trade without claiming delivery.
    let discovered = trade("44", "103", "77", CtpOrderSide::Buy, Offset::Open, 1, "09:03:00");
    let mut extended = trades.clone();
    extended.push(InvestorRow::trade_for_test(discovered, "test", "investor"));
    routes.validate_repeat_snapshot(1, &orders, &extended, &reports::MassScope::default())?;
    assert!(routes.validate_repeat_snapshot(1, &orders[..1], &trades, &reports::MassScope::default()).is_err());
    // Core's current Netting ownership can resolve this deferred
    // trade via the ordinary independent query, without a venue position ID.
    {
        use nautilus_model::{enums::{LiquiditySide, OmsType, OrderType, TimeInForce},
            events::{OrderAccepted, OrderFilled, OrderSubmitted}, identifiers::{PositionId, StrategyId},
            orders::OrderAny, position::Position, types::Price};
        let trader = TraderId::from("TESTER-001");
        let strategy = if unclaimed { StrategyId::external() } else { StrategyId::from("CTP-001") };
        let owner = ClientOrderId::from("EXTERNAL-CLOSE");
        let venue = native_facts::order_id(id, day, "43")?;
        let mut init = crate::execution::commands::tests::command().order_init;
        init.instrument_id = id;
        init.strategy_id = strategy;
        init.client_order_id = owner;
        init.order_side = OrderSide::Sell;
        init.quantity = Quantity::from(3);
        init.time_in_force = TimeInForce::Day;
        init.reduce_only = true;
        init.reconciliation = true;
        init.tags = None;
        let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)])?;
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, id, owner, account, UUID4::new(), at, at, None,
        )))?;
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, id, owner, venue, account, UUID4::new(), at, at, false, None,
        )))?;
        cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
        cache.set_strategy_oms_type(strategy, OmsType::Netting);
        cache.build_index();
        let query = |cache: &Cache| reports::independent_fill_reports(
            std::slice::from_ref(&held_rows[1]), day, at,
            reports::ReportContext { cache, client: ClientId::from("CTP"), account }, None,
            Some((&routes, 1)), reports::FillScope::Query { instrument: Some(id), venue: Some(venue), window: None },
        );
        assert!(query(&cache).is_err());
        let position_strategy = if fallback { StrategyId::external() } else { strategy };
        cache.set_strategy_oms_type(position_strategy, OmsType::Netting);
        let position_id = if position_strategy.is_external() {
            cache.external_netting_position_id(id, account).unwrap()
        } else { PositionId::new(format!("{id}-{strategy}")) };
        let seed_at = native_facts::event_time("20261130", "09:00:01")?;
        let seed = OrderFilled::new(trader, position_strategy, id, ClientOrderId::from("O-POSITION"),
            native_facts::order_id(id, "20261130", "41")?, account,
            native_facts::trade_id(id, "20261130", "74")?, OrderSide::Buy, OrderType::Limit,
            Quantity::from(3), Price::from("3100"), Currency::CNY(), LiquiditySide::NoLiquiditySide,
            UUID4::new(), seed_at, seed_at, false, Some(position_id), Some(Money::from("6 CNY")), None, None);
        let position = Position::new(cache.instrument(&id).unwrap(), seed);
        cache.add_position_without_order(&position, OmsType::Netting)?;
        // A targeted query must also account for another unapplied close
        // of the same Core strategy in the full native trade query.
        if !unclaimed { cache.register_external_order_claims(strategy, &[id])?; }
        if fallback {
            let strategy = StrategyId::from("OTHER-002");
            let owner = ClientOrderId::from("OTHER-CLOSE");
            let venue = native_facts::order_id(id, day, "44")?;
            let mut init = crate::execution::commands::tests::command().order_init;
            init.instrument_id = id;
            init.strategy_id = strategy;
            init.client_order_id = owner;
            init.order_side = OrderSide::Sell;
            init.quantity = Quantity::from(1);
            init.time_in_force = TimeInForce::Day;
            init.reduce_only = true;
            init.reconciliation = true;
            init.tags = None;
            let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)])?;
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, id, owner, account, UUID4::new(), at, at, None,
            )))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, id, owner, venue, account, UUID4::new(), at, at, true, None,
            )))?;
            cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
            cache.set_strategy_oms_type(strategy, OmsType::Netting);
        }
        let other = trade("44", "103", "77", CtpOrderSide::Sell, Offset::Close, 1, "09:03:00");
        let full_rows = [held_rows[1].clone(), InvestorRow::trade_for_test(other, "test", "investor")];
        let scoped = reports::independent_fill_reports(
            &full_rows, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account },
            None, Some((&routes, 1)), reports::FillScope::Query { instrument: Some(id), venue: Some(venue), window: None },
        );
        assert!(format!("{:#}", scoped.unwrap_err()).contains("close fills exceed claimed Core Netting position"));
        // A granular query cannot credit an opening trade that Core has not applied.
        let addition = trade("46", "105", "79", CtpOrderSide::Buy, Offset::Open, 1, "09:01:00");
        let mut with_addition = full_rows.to_vec();
        with_addition.push(InvestorRow::trade_for_test(addition, "test", "investor"));
        let scoped = reports::independent_fill_reports(
            &with_addition, day, at, reports::ReportContext { cache: &cache, client: ClientId::from("CTP"), account },
            None, Some((&routes, 1)), reports::FillScope::Query { instrument: Some(id), venue: Some(venue), window: None },
        );
        let reason = if fallback { "CTP shared EXTERNAL close has a competing strategy opening" }
            else { "close fills exceed claimed Core Netting position" };
        assert!(format!("{:#}", scoped.unwrap_err()).contains(reason));
        let reports = query(&cache)?;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].client_order_id, Some(owner));
        assert_eq!(reports[0].venue_position_id, None);
        assert_eq!(reports[0].commission, Money::from("13 CNY"));
        assert_eq!(reports[0].last_qty, Quantity::from(3));
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().held_count, 0);
        routes.deliver_live(1, day, &emitter, event(&closing), Some(&rates))?;
        assert!(events.try_recv().is_err());
    }
    // Even earlier opening trades do not certify an allocation for a
    // generic close. No fee, witness, or event may be invented.
    let failed = trade("45", "104", "78", CtpOrderSide::Sell, Offset::Close, 1, "09:04:00");
    let failure = routes.deliver_live(1, day, &emitter, event(&failed), Some(&rates)).unwrap_err();
    assert!(format!("{failure:#}").contains("generic close needs today's allocation"));
    let failed_id = native_facts::trade_id(id, day, "78")?;
    assert!(!routes.active.lock().unwrap().as_ref().unwrap().trades.contains_key(&failed_id));
    assert!(events.try_recv().is_err());
    Ok(())
}

#[test]
fn native_trade_validation_is_independent_of_fee_and_order_attribution() -> Result<()> {
    let definition = contract();
    let observed = native_facts::event_time("20261201", "09:02:00")?;
    let row = TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: "20261201".into(), time: "09:01:00".into(), trading_day: "20261201".into(),
    };
    let fact = native_facts::validated_trade(&row, &definition, observed)?;
    assert_eq!(fact.id, native_facts::trade_id(definition.id(), "20261201", "75")?);
    assert_eq!(fact.venue, native_facts::order_id(definition.id(), "20261201", "42")?);
    assert_eq!(fact.price.as_decimal(), Decimal::from(3100));
    assert_eq!(fact.at, native_facts::event_time("20261201", "09:01:00")?);
    let order = OrderSnapshot {
        local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: row.exchange.clone(), instrument: row.instrument.clone(),
        system_id: row.system_id.clone(), side: row.side, offset: row.offset,
        state: Some(OrderState::Resting), order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
        quantity: 2, traded: 0, remaining: 2, price: row.price,
        insert_date: row.date.clone(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: row.trading_day.clone(),
    };
    fact.check_order(&order, &definition)?;
    for invalid in [
        OrderSnapshot { system_id: "43".into(), ..order.clone() },
        OrderSnapshot { offset: Some(Offset::CloseToday), ..order.clone() },
        OrderSnapshot { quantity: 0, ..order.clone() },
        OrderSnapshot { price: Some(Decimal::from(3099)), ..order.clone() },
        OrderSnapshot { insert_time: "09:01:01".into(), ..order.clone() },
        OrderSnapshot { exchange: Ok(CtpExchange::Dce), ..order.clone() },
    ] {
        assert!(fact.check_order(&invalid, &definition).is_err());
    }
    for invalid in [
        TradeSnapshot { quantity: 0, ..row.clone() },
        TradeSnapshot { trade_id: "a:b".into(), ..row.clone() },
        TradeSnapshot { price: None, ..row.clone() },
        TradeSnapshot { offset: None, ..row.clone() },
        TradeSnapshot { time: "09:03:00".into(), ..row.clone() },
        TradeSnapshot { instrument: "other".into(), ..row.clone() },
    ] {
        assert!(native_facts::validated_trade(&invalid, &definition, observed).is_err());
    }
    Ok(())
}

#[test]
fn runtime_external_order_uses_core_registration_before_acceptance() -> Result<()> {
    let instrument = contract();
    let id = instrument.id();
    let account = AccountId::from("CTP-TEST");
    let client = ClientId::from("CTP");
    // Runtime external creation takes the trader identity from the bus.
    let trader: TraderId = get_message_bus().borrow().trader_id;
    let mut cache = Cache::default();
    cache.add_instrument(instrument)?;
    use nautilus_model::{accounts::{AccountAny, MarginAccount}, enums::AccountType, events::AccountState, types::AccountBalance};
    cache.add_account(AccountAny::Margin(MarginAccount::new(AccountState::new(
        account, AccountType::Margin,
        vec![AccountBalance::new(Money::from("100000 CNY"), Money::from("0 CNY"), Money::from("100000 CNY"))],
        vec![], true, UUID4::new(), UnixNanos::default(), UnixNanos::default(), Some(Currency::CNY()),
    ), false)))?;
    let cache = Rc::new(RefCell::new(cache));
    let adapter = CtpExecutionClient::new(trader, client, CacheView::new(cache.clone()),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "test".into(),
                    user_id: "test".into(), password: "test".into() },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe], account_id: account,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
            close_priority: None,
            account_refresh_interval: None,
        })?;
    adapter.generation.store(1, Ordering::Release);
    let routes = Arc::clone(&adapter.execution_routes);
    let at = native_facts::event_time("20261201", "09:02:00")?;
    let mass = ExecutionMassStatus::new(client, account, ctp_venue(), at, None);
    let session_evidence = TraderSessionEvidence::for_test();
    assert!(routes.activate(RouteActivation { generation: 2, current: &adapter.generation, evidence: &session_evidence }, &cache.borrow(), &mass, &[], &[], true).is_err());
    assert!(!routes.is_active(2));
    routes.activate(RouteActivation { generation: 1, current: &adapter.generation, evidence: &session_evidence }, &cache.borrow(), &mass, &[], &[], true)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
    let mut emitter = adapter.emitter.clone();
    emitter.set_sender(tx);
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let mut engine = ExecutionEngine::new(clock, cache.clone(), None);
    engine.register_client(Box::new(adapter))?;

    let mut native = OrderSnapshot {
        local: LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "101".into() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
        insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: "20261201".into(),
    };
    let event = |row: &OrderSnapshot| TraderPrivateEvent::Order(at, Arc::new(
        InvestorRow::order_for_test(row.clone(), "test", "investor", "funds", "     42")));
    let venue = native_facts::order_id(id, "20261201", "42")?;

    routes.deliver(1, "20261201", &emitter, event(&native))?;
    let ExecutionEvent::Report(ExecutionReport::Order(first)) = rx.try_recv()? else {
        anyhow::bail!("Expected the adapter's standard external order report");
    };
    assert!(first.client_order_id.is_none());
    assert_eq!(first.venue_order_id, venue);
    engine.reconcile_execution_report(&ExecutionReport::Order(first));
    let owner = {
        let cache = cache.borrow();
        let owner = *cache.client_order_id(&venue).context("Core did not register the external order")?;
        assert_eq!(cache.order(&owner).unwrap().status(), OrderStatus::Accepted);
        owner
    };
    // The actual runtime consumer invoked the adapter's trait hook while
    // the external order was initialized, not yet accepted.
    routes.ensure_healthy(1)?;
    assert_eq!(routes.project_order(1, "20261201", account, at,
        &InvestorRow::order_for_test(native.clone(), "test", "investor", "funds", "     42"))?.client_order_id, Some(owner));

    let cmd: CancelIntent = CancelOrder::new(trader, Some(client), cache.borrow().order(&owner).unwrap().strategy_id(),
        id, owner, Some(venue), UUID4::new(), at, None, None, None).into();
    {
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        assert_eq!(live.cancel_target("20261201", &cmd, &CommandAttempts::default())?.raw_system_id(), Some("     42"));
        assert!(live.cancel_target("20261202", &cmd, &CommandAttempts::default()).is_err());
        let mut foreign = cmd;
        foreign.client_order_id = "WRONG-ORDER".into();
        assert!(live.cancel_target("20261201", &foreign, &CommandAttempts::default()).is_err());
        foreign = cmd;
        foreign.venue_order_id = None;
        assert!(live.cancel_target("20261201", &foreign, &CommandAttempts::default()).is_err());
    }
    native.state = Some(OrderState::Canceled);
    native.order_status = b'5' as i8;
    native.cancel_time = "09:01:00".into();
    routes.deliver(1, "20261201", &emitter, event(&native))?;
    let ExecutionEvent::Report(ExecutionReport::Order(canceled)) = rx.try_recv()? else {
        anyhow::bail!("Expected a registered external cancel report");
    };
    assert_eq!(canceled.client_order_id, Some(owner));
    engine.reconcile_execution_report(&ExecutionReport::Order(canceled));
    assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Canceled);
    assert_eq!(cache.borrow().order(&owner).unwrap().filled_qty(), Quantity::from(0));
    assert!(routes.active.lock().unwrap().as_ref().unwrap().cancel_target("20261201", &cmd, &CommandAttempts::default()).is_err());

    // Report-only attribution retains the actual Core identity for
    // late evidence; it does not retain a live command context.
    routes.deliver(1, "20261201", &emitter, event(&native))?;
    let ExecutionEvent::Report(ExecutionReport::Order(repeated)) = rx.try_recv()? else {
        anyhow::bail!("Expected repeat terminal report");
    };
    assert_eq!(repeated.client_order_id, Some(owner));
    engine.reconcile_execution_report(&ExecutionReport::Order(repeated));
    assert_eq!(cache.borrow().orders_refs(None, None, None, Some(&account), None).len(), 1);
    assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Canceled);

    assert!(routes.deliver(2, "20261201", &emitter, event(&native)).is_err());
    assert!(routes.deliver(1, "20261202", &emitter, event(&native)).is_err());
    native.traded = 1; // Canceled with full quantity is not a valid native status.
    assert!(routes.deliver(1, "20261201", &emitter, event(&native)).is_err());
    let trade = TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: "20261201".into(), time: "09:01:00".into(), trading_day: "20261201".into(),
    };
    let observed_trade = Arc::new(InvestorRow::trade_for_test(trade.clone(), "test", "investor"));
    let error = routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
        Arc::clone(&observed_trade))).unwrap_err();
    assert!(error.downcast_ref::<super::super::commission::UnpricedTrade>().is_some());
    let trade_id = native_facts::trade_id(id, "20261201", "75")?;
    assert_eq!(routes.trade_coverage(1, account, trade_id, venue, &trade)?, None);
    assert!(rx.try_recv().is_err(), "No fabricated fill or invalid status may reach Core");
    assert!(cache.borrow().order(&owner).unwrap().trade_ids().is_empty());

    // A late new trade with a real independent original-fee witness
    // takes the recovered report path; never construct a typed lifecycle
    // event using a terminal context. This is an isolated oracle only.
    native.traded = 0;
    let context = {
        let cache = cache.borrow();
        let order = cache.order(&owner).context("Missing external Core order")?;
        OrderContext::from(&*order)
    };
    let fee = Money::from("2 CNY");
    routes.deliver_recovered_trade(PrivateDelivery { generation: 1, day: "20261201", emitter: &emitter },
            ReceivedTrade { received: at, native: &observed_trade }, RecoveredOrder { context, native: &native, canceled_at: None }, |actual_venue, _| (actual_venue == venue).then_some(fee), None)?;
    let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
        anyhow::bail!("Expected recovered standard FillReport");
    };
    assert_eq!(fill.client_order_id, Some(owner));
    assert_eq!(fill.venue_order_id, venue);
    assert_eq!(fill.commission, fee);
    assert_eq!(fill.last_qty, Quantity::from(1));
    assert!(routes.ensure_unclaimed_trade(1, fill.trade_id).is_err());
    let report = ExecutionReport::Fill(fill);
    engine.reconcile_execution_report(&report);
    engine.reconcile_execution_report(&report);
    {
        let cache = cache.borrow();
        let order = cache.order(&owner).unwrap();
        assert_eq!(order.filled_qty(), Quantity::from(1));
        assert_eq!(order.trade_ids().len(), 1);
        assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
    }
    // Proof dedup is shared by recovered and external report routes.
    routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Trade(at, observed_trade))?;
    assert!(rx.try_recv().is_err());
    {
        let cache = cache.borrow();
        let positions = cache.positions_open_refs(None, None, None, Some(&account), None);
        assert_eq!(positions.len(), 1);
        assert_eq!(positions[0].quantity, Quantity::from(1));
        assert_eq!(positions[0].commissions(), vec![fee]);
    }
    // A known-fee external trade before its order remains held. Sending
    // it immediately would let Core create a fill-only Market order.
    let mut later_order = native.clone();
    later_order.local.order_ref = "104".into();
    later_order.system_id = "44".into();
    later_order.state = Some(OrderState::Resting);
    later_order.order_status = b'3' as i8;
    later_order.cancel_time.clear();
    later_order.quantity = 2;
    later_order.remaining = 2;
    let mut failed_order = later_order.clone();
    failed_order.system_id = "45".into();
    failed_order.local.order_ref = "105".into();
    failed_order.quantity = 1;
    failed_order.remaining = 1;
    let mut later_trade = trade.clone();
    later_trade.order_ref = "104".into();
    later_trade.system_id = "44".into();
    later_trade.trade_id = "76".into();
    let later_venue = native_facts::order_id(id, "20261201", "44")?;
    let first_pending = native_facts::trade_id(id, "20261201", "76")?;
    let mut second_trade = later_trade.clone();
    second_trade.trade_id = "74".into();
    let second_pending = native_facts::trade_id(id, "20261201", "74")?;
    let second_fee = Money::from("3 CNY");
    routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
        Arc::new(InvestorRow::trade_for_test(later_trade, "test", "investor"))), |_, _| Some(fee), None)?;
    routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
        Arc::new(InvestorRow::trade_for_test(second_trade, "test", "investor"))), |_, _| Some(second_fee), None)?;
    {
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        assert_eq!(live.held_count, 2);
        assert_eq!(live.held[&later_venue], vec![first_pending, second_pending]);
    }
    assert!(rx.try_recv().is_err(), "trade without order must not materialize an invented Market order");
    routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Order(at,
        Arc::new(InvestorRow::order_for_test(later_order, "test", "investor", "funds", "     44"))))?;
    let ExecutionEvent::Report(ExecutionReport::Order(order)) = rx.try_recv()? else {
        anyhow::bail!("Expected order report before held trade");
    };
    assert_eq!(order.venue_order_id, later_venue);
    let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
        anyhow::bail!("Expected released held fill report");
    };
    assert_eq!(fill.venue_order_id, later_venue);
    assert_eq!(fill.trade_id, first_pending);
    assert_eq!(fill.commission, fee);
    let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
        anyhow::bail!("Expected second held fill in native arrival order");
    };
    assert_eq!(fill.venue_order_id, later_venue);
    assert_eq!(fill.trade_id, second_pending);
    assert_eq!(fill.commission, second_fee);
    {
        let active = routes.active.lock().unwrap();
        let live = active.as_ref().unwrap();
        assert!(live.held.is_empty());
        assert_eq!(live.held_count, 0);
    }
    // Same identity with changed economics cannot be silently deduplicated.
    let mut conflict = trade.clone();
    conflict.quantity += 1;
    let error = routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
        Arc::new(InvestorRow::trade_for_test(conflict, "test", "investor"))),
        |_, _| panic!("replay must not reprice the original commission"), None).unwrap_err();
    assert!(error.to_string().contains("conflicting replayed private trade"));
    assert!(rx.try_recv().is_err());
    // A new report observation survives a closed delivery channel,
    // without becoming an enqueue proof or allowing a second estimate.
    let failed_venue = native_facts::order_id(id, "20261201", "45")?;
    routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Order(at,
        Arc::new(InvestorRow::order_for_test(failed_order, "test", "investor", "funds", "     45"))))?;
    assert!(matches!(rx.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
    drop(rx);
    let mut failed_trade = trade.clone();
    failed_trade.system_id = "45".into();
    failed_trade.order_ref = "105".into();
    failed_trade.trade_id = "79".into();
    let failed_id = native_facts::trade_id(id, "20261201", "79")?;
    let event = || TraderPrivateEvent::Trade(at, Arc::new(
        InvestorRow::trade_for_test(failed_trade.clone(), "test", "investor")));
    assert!(routes.deliver_with_fee(1, "20261201", &emitter, event(), |_, _| Some(fee), None).is_err());
    assert_eq!(routes.trade_coverage(1, account, failed_id, failed_venue, &failed_trade)?,
        Some(TradeCoverage::ReportObserved));
    assert_eq!(routes.query_commission(1, account, failed_id, failed_venue, &failed_trade)?, Some(fee));
    assert!(routes.deliver_with_fee(1, "20261201", &emitter, event(),
        |_, _| panic!("Failed report must not be repriced or resent"), None).is_err());
    routes.record_fault(1, "conflicting attribution".into());
    assert!(routes.ensure_healthy(1).is_err());
    Ok(())
}
