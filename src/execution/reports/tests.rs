use anyhow::Result;
use nautilus_common::{cache::Cache, messages::execution::GenerateOrderStatusReport};
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, ClientId, InstrumentId, TradeId, Venue, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, OrderStatusReport},
    types::{Currency, Price, Quantity},
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, ctp_venue},
    ctp_api::{
        CommissionRateObservations, CtpOrderSide, CtpPositionSide, ExecutionCoverage, InvestorRow,
        Offset, OrderSnapshot, OrderState, PositionBucket, PositionSnapshot, ReportBatch,
        ReportRows, TradeSnapshot,
    },
    execution::native_facts::{ValidatedTrade, cancellation_time, event_time, order_id},
};

use super::{
    fills::covered_fill_report,
    mass::{MassEvidence, compose_mass_rows, ensure_cache_covered, validate_order_trade_rows},
    orders::correlate_cached_order,
    *,
};

/// Test helper for the shared startup report projection.
fn build_mass_status(
    coverage: ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
) -> Result<ExecutionMassStatus> {
    project_mass_status(
        &coverage,
        cache,
        client_id,
        account,
        venue,
        None,
        &MassScope::default(),
    )
}

/// Query responses must cover every actual fill represented by the
/// cumulative order quantities. This is a transient validation index, not
/// an OMS or an assertion of remote atomicity or complete historical data.
fn validate_order_trade_coverage(
    coverage: &ExecutionCoverage,
    cache: &Cache,
    account: AccountId,
    observed: UnixNanos,
) -> Result<Vec<OrderStatusReport>> {
    let result = validate_order_trade_rows(
        &coverage.orders,
        &coverage.trades,
        cache,
        account,
        observed,
        &CancelTimes::new(),
    )?;
    coverage.ensure_current()?;
    Ok(result)
}

fn order_report(
    row: &OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    instrument: &InstrumentAny,
) -> Result<OrderStatusReport> {
    order_report_with_cancel_witness(row, account, observed, instrument, None)
}

#[test]
fn cancellation_date_requires_a_unique_supported_candidate() {
    let at = |date, time| event_time(date, time).unwrap();
    let observed = at("20261212", "12:00:00");
    let resolve = |date, day, inserted, canceled, observed| {
        cancellation_time(date, day, canceled, at(date, inserted), observed)
    };
    assert_eq!(
        resolve("20261201", "20261201", "09:00:00", "09:01:00", observed).unwrap(),
        at("20261201", "09:01:00"),
    );
    assert_eq!(
        resolve("20261201", "20261202", "23:30:00", "00:30:00", observed).unwrap(),
        at("20261202", "00:30:00"),
    );
    assert_eq!(
        resolve("20261201", "20261202", "21:30:00", "09:30:00", observed).unwrap(),
        at("20261202", "09:30:00"),
    );
    // Receipt before the second possible occurrence excludes that date.
    assert_eq!(
        resolve(
            "20261201",
            "20261202",
            "21:00:00",
            "21:30:00",
            at("20261201", "22:00:00")
        )
        .unwrap(),
        at("20261201", "21:30:00"),
    );
    // A later observation does not resolve two possible civil dates.
    assert!(resolve("20261201", "20261202", "21:00:00", "21:30:00", observed).is_err());
    // Friday -> Monday: do not silently assign midnight to the weekend.
    assert!(resolve("20261204", "20261207", "23:30:00", "00:30:00", observed).is_err());
    assert!(resolve("20261201", "20261201", "09:00:00", "08:59:00", observed).is_err());
    assert!(
        resolve(
            "20261201",
            "20261202",
            "21:30:00",
            "09:30:00",
            at("20261202", "09:29:59")
        )
        .is_err()
    );
    assert!(resolve("20261202", "20261201", "09:00:00", "09:01:00", observed).is_err());
    assert!(resolve("20261201", "20261201", "09:00:00", "", observed).is_err());
}

#[test]
fn immediate_limit_terminal_report_keeps_native_tif_and_first_observation() {
    let instrument = super::super::commands::tests::contract();
    let account = AccountId::from("CTP-TEST");
    let at = |clock| event_time("20261201", clock).unwrap();
    for (tif, traded, state, status) in [
        (TimeInForce::Ioc, 0, OrderState::Canceled, OrderStatus::Canceled),
        (TimeInForce::Ioc, 1, OrderState::Canceled, OrderStatus::Canceled),
        (TimeInForce::Ioc, 2, OrderState::Filled, OrderStatus::Filled),
        (TimeInForce::Fok, 0, OrderState::Canceled, OrderStatus::Canceled),
        (TimeInForce::Fok, 2, OrderState::Filled, OrderStatus::Filled),
    ] {
        let mut row = OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
            order_status: if traded == 2 { b'0' as i8 } else { b'5' as i8 },
            order_submit_status: b'3' as i8, exchange: Ok(CtpExchange::Shfe),
            instrument: "rb2701".into(), system_id: "42".into(), side: Some(CtpOrderSide::Buy),
            state: Some(state), offset: Some(Offset::Open), order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(tif),
            quantity: 2, traded, remaining: 0, price: Some(Decimal::from(3100)),
            insert_date: "20261201".into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let report = order_report(&row, account, at("09:00:03"), &instrument).unwrap();
        assert_eq!(report.time_in_force, tif);
        assert_eq!(report.order_status, status);
        assert_eq!(report.filled_qty, Quantity::from(traded as u64));
        if status == OrderStatus::Canceled {
            assert_eq!(report.ts_last, at("09:00:03"));
            let repeated = order_report_with_cancel_witness(&row, account, at("09:00:10"),
                &instrument, Some((traded, report.ts_last))).unwrap();
            assert_eq!(repeated.ts_last, report.ts_last);
            row.time_in_force = Some(TimeInForce::Day);
            assert!(order_report(&row, account, at("09:00:03"), &instrument).is_err());
        }
        let prior = row.clone();
        row.time_in_force = None;
        assert!(super::super::native_facts::check_native_order_terms(&row, &prior).is_err());
        assert!(order_report(&row, account, at("09:00:03"), &instrument).is_err());
    }
}

#[test]
fn market_report_and_trade_do_not_invent_a_limit_price() -> Result<()> {
    let account = AccountId::from("CTP-TEST");
    let at = |clock| event_time("20261201", clock).unwrap();
    use crate::common::exchange_rules::MarketDepth;
    for (exchange, tif, raw, depth) in [
        (CtpExchange::Dce, TimeInForce::Ioc, "m2701", None),
        (CtpExchange::Dce, TimeInForce::Fok, "m2701", None),
        (CtpExchange::Czce, TimeInForce::Ioc, "MA701", None),
        (CtpExchange::Gfex, TimeInForce::Ioc, "si2701", None),
        (CtpExchange::Gfex, TimeInForce::Fok, "si2701", None),
        (CtpExchange::Cffex, TimeInForce::Ioc, "IF2701", Some(MarketDepth::One)),
        (CtpExchange::Cffex, TimeInForce::Ioc, "IF2701", Some(MarketDepth::Five)),
    ] {
        let instrument = super::super::commands::tests::market_contract(exchange);
        let mut row = OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
            order_status: b'0' as i8, order_submit_status: b'3' as i8, exchange: Ok(exchange),
            instrument: raw.into(), system_id: "42".into(), side: Some(CtpOrderSide::Buy),
            state: Some(OrderState::Filled), offset: Some(Offset::Open),
            order_type: Some(OrderType::Market), market_depth: depth, time_in_force: Some(tif),
            quantity: 2, traded: 2, remaining: 0, price: None,
            insert_date: "20261201".into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let report = order_report(&row, account, at("09:00:03"), &instrument)?;
        assert_eq!(report.order_type, OrderType::Market);
        assert_eq!(report.price, None);
        assert_eq!(report.time_in_force, tif);
        if let Some(depth) = depth {
            let mut other = row.clone();
            other.market_depth = Some(match depth {
                MarketDepth::One => MarketDepth::Five,
                MarketDepth::Five => MarketDepth::One,
            });
            assert!(super::super::native_facts::check_native_order_terms(&other, &row).is_err());
            // Both types project the same economic facts to Core; the native
            // witness, not the standard report, distinguishes them.
            assert_eq!(order_report(&other, account, at("09:00:03"), &instrument)?.order_type, OrderType::Market);
        }
        if depth.is_some() || exchange == CtpExchange::Gfex {
            let mut partial = row.clone();
            partial.state = Some(OrderState::Canceled);
            partial.traded = 1;
            partial.order_status = b'2' as i8;
            partial.cancel_time = "09:00:02".into();
            let report = order_report(&partial, account, at("09:00:03"), &instrument)?;
            assert_eq!(report.filled_qty, Quantity::from(1));
            assert_eq!(report.order_status, OrderStatus::Canceled);
            assert_eq!(report.price, None);
        }
        let trade = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(exchange), instrument: raw.into(),
            system_id: "42".into(), trade_id: "1".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 2,
            price: Some(Decimal::from(3200)), date: "20261201".into(), time: "09:00:01".into(),
            trading_day: "20261201".into(),
        };
        let validated = super::super::native_facts::validated_trade(&trade, &instrument, at("09:00:03"))?;
        validated.check_order(&row, &instrument)?;
        row.price = Some(Decimal::from(3100));
        assert!(order_report(&row, account, at("09:00:03"), &instrument).is_err());
        assert!(validated.check_order(&row, &instrument).is_err());
        row.order_type = Some(OrderType::Limit);
        assert!(validated.check_order(&row, &instrument).is_err(), "limit guard must remain");
        row.order_type = Some(OrderType::Market);
        row.price = None;
        row.state = Some(OrderState::Canceled);
        row.traded = 0;
        row.order_status = b'5' as i8;
        row.cancel_time = "09:00:02".into();
        let canceled = order_report(&row, account, at("09:00:03"), &instrument)?;
        assert_eq!(canceled.order_status, OrderStatus::Canceled);
        assert_eq!(canceled.price, None);
    }
    Ok(())
}

#[test]
fn known_cffex_market_reports_compare_original_depth_not_generic_market() -> Result<()> {
    use crate::common::exchange_rules::MarketDepth;
    use nautilus_model::{events::{OrderAccepted, OrderSubmitted}, orders::{MarketOrder, OrderAny}};
    use nautilus_core::UUID4;
    let cmd = super::super::commands::tests::command();
    let instrument = super::super::commands::tests::market_contract(CtpExchange::Cffex);
    let account = AccountId::from("CTP-TEST");
    let client = ClientId::from("CTP");
    let at = event_time("20261201", "09:00:00")?;
    let venue = order_id(instrument.id(), "20261201", "42")?;
    let mut row = OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
        order_status: b'5' as i8, order_submit_status: b'3' as i8, exchange: Ok(CtpExchange::Cffex),
        instrument: "IF2701".into(), system_id: "42".into(), side: Some(CtpOrderSide::Buy),
        state: Some(OrderState::Canceled), offset: Some(Offset::Open),
        order_type: Some(OrderType::Market), market_depth: Some(MarketDepth::One), time_in_force: Some(TimeInForce::Ioc),
        quantity: 2, traded: 0, remaining: 0, price: None,
        insert_date: "20261201".into(), insert_time: "09:00:00".into(),
        cancel_time: "09:00:02".into(), trading_day: "20261201".into(),
    };
    let mut order = OrderAny::Market(MarketOrder::new(
        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
        OrderSide::Buy, Quantity::from(2), TimeInForce::Ioc, UUID4::new(), at, false, false,
        None, None, None, None, None, None, None, Some(vec!["ctp.market_depth=1".into()]),
    ));
    order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id, account, UUID4::new(), at, at, None,
    )))?;
    order.apply(OrderEventAny::Accepted(OrderAccepted::new(
        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id, venue, account, UUID4::new(), at, at, false, None,
    )))?;
    let mut cache = Cache::default();
    cache.add_instrument(instrument.clone())?;
    // Unknown external venue identity can be projected without an invented tag.
    super::orders::check_cached_market_depth(&cache, venue, &row)?;
    cache.add_order(order, None, Some(client), false)?;
    cache.build_index();
    super::orders::check_cached_market_depth(&cache, venue, &row)?;
    assert_eq!(expected_market_depth(&cache, venue)?, Some(MarketDepth::One));
    let working = OrderSnapshot { state: Some(OrderState::Resting), order_status: b'3' as i8,
        remaining: row.quantity, cancel_time: String::new(), ..row.clone() };
    let report = order_report(&working, account, at, &instrument)?;
    let mut mass = ExecutionMassStatus::new(client, account, ctp_venue(), at, None);
    mass.add_order_reports(vec![report]);
    let routes = super::super::routing::ExecutionRoutes::default();
    routes.activate(
        crate::execution::routing::RouteActivation {
            generation: 1,
            current: &std::sync::atomic::AtomicU64::new(1),
            evidence: &crate::ctp_api::TraderSessionEvidence::for_test(),
        }, &cache, &mass,
        &[InvestorRow::order_for_test(working.clone(), "test", "investor", "funds", "42")],
        &[], true,
    )?;
    assert!(routes.query_cancellations(1, [&working], None, at)?.is_empty());
    let changed = OrderSnapshot { market_depth: Some(MarketDepth::Five), ..working };
    assert!(routes.query_cancellations(1, [&changed], None, at).is_err());
    row.market_depth = Some(MarketDepth::Five);
    assert!(super::orders::check_cached_market_depth(&cache, venue, &row).is_err());
    row.market_depth = None;
    assert!(super::orders::check_cached_market_depth(&cache, venue, &row).is_err());
    Ok(())
}

#[test]
fn cancellation_replay_preserves_the_first_proven_civil_date() {
    let instrument = super::super::commands::tests::contract();
    let account = AccountId::from("CTP-TEST");
    let at = |date, clock| event_time(date, clock).unwrap();
    let mut row = OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity {
            front_id: 1,
            session_id: 2,
            order_ref: "101".into(),
        },
        order_status: b'5' as i8,
        order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        side: Some(CtpOrderSide::Buy),
        state: Some(OrderState::Canceled),
        offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
        quantity: 2,
        traded: 0,
        remaining: 2,
        price: Some(Decimal::from(3100)),
        insert_date: "20261201".into(),
        insert_time: "21:00:00".into(),
        cancel_time: "21:30:00".into(),
        trading_day: "20261202".into(),
    };
    let first = order_report(&row, account, at("20261201", "22:00:00"), &instrument).unwrap();
    let later = at("20261203", "09:00:00");
    assert!(order_report(&row, account, later, &instrument).is_err());
    let witness = Some((0, first.ts_last));
    let replay =
        order_report_with_cancel_witness(&row, account, later, &instrument, witness).unwrap();
    assert_eq!(replay.ts_last, first.ts_last);
    let venue = first.venue_order_id;
    let client = ClientId::from("CTP");
    let mut cache = Cache::default();
    cache.add_instrument(instrument.clone()).unwrap();
    let mut mass = ExecutionMassStatus::new(client, account, ctp_venue(), later, None);
    mass.add_order_reports(vec![first.clone()]);
    let rows = [InvestorRow::order_for_test(
        row.clone(),
        "test",
        "investor",
        "funds",
        "     42",
    )];
    let routes = super::super::routing::ExecutionRoutes::default();
    routes
        .activate(
            crate::execution::routing::RouteActivation {
                generation: 1,
                current: &std::sync::atomic::AtomicU64::new(1),
                evidence: &crate::ctp_api::TraderSessionEvidence::for_test(),
            },
            &cache,
            &mass,
            &rows,
            &[],
            true,
        )
        .unwrap();
    let times = routes.query_cancellations(1, [&row], None, later).unwrap();
    let snapshot = routes
        .validate_repeat_snapshot(1, &rows, &[], &MassScope::default())
        .unwrap();
    assert_eq!(snapshot, times);
    let repeated =
        validate_order_trade_rows(&rows, &[], &cache, account, later, &snapshot).unwrap();
    assert_eq!(repeated[0].ts_last, first.ts_last);
    let mut stale = rows.clone();
    stale[0].state = Some(OrderState::Resting);
    assert!(
        routes
            .validate_repeat_snapshot(1, &stale, &[], &MassScope::default())
            .is_err()
    );
    assert!(
        routes
            .validate_repeat_snapshot(2, &rows, &[], &MassScope::default())
            .is_err()
    );
    assert!(routes.query_cancellations(2, [&row], None, later).is_err());
    let mut foreign = row.clone();
    foreign.local.order_ref = "102".into();
    assert!(
        routes
            .query_cancellations(1, [&foreign], None, later)
            .is_err()
    );
    let targeted = |row: &OrderSnapshot, times: &CancelTimes| {
        project_targeted_report(
            account,
            &instrument,
            venue,
            "20261202",
            std::slice::from_ref(row),
            times,
            later,
        ).map(|(report, _)| report)
    };
    assert!(targeted(&row, &CancelTimes::new()).is_err());
    assert_eq!(targeted(&row, &times).unwrap().ts_last, first.ts_last);
    let bulk = independent_order_reports(
        &rows,
        "20261202",
        later,
        ReportContext {
            cache: &cache,
            client,
            account,
        },
        None,
        false,
        &times,
    )
    .unwrap();
    assert_eq!(bulk[0].ts_last, first.ts_last);
    row.cancel_time = "21:29:00".into();
    assert!(targeted(&row, &times).is_err());
    assert!(order_report_with_cancel_witness(&row, account, later, &instrument, witness).is_err());
    row.cancel_time = "21:30:00".into();
    row.traded = 1;
    row.remaining = 1;
    assert!(order_report_with_cancel_witness(&row, account, later, &instrument, witness).is_err());
}

#[test]
fn account_cache_checks_include_other_markets_but_not_other_accounts() {
    use nautilus_core::UUID4;
    use nautilus_model::{
        events::{OrderAccepted, OrderEventAny, OrderSubmitted},
        identifiers::{ClientOrderId, StrategyId, TraderId},
        orders::{LimitOrder, OrderAny},
    };

    let client = ClientId::from("CTP");
    let account = AccountId::from("CTP-TEST");
    let other = AccountId::from("CTP-OTHER");
    let trader = TraderId::from("TESTER-001");
    let strategy = StrategyId::from("CTP-001");
    let id: InstrumentId = "m2701-XDCE.CTP".parse().unwrap();
    let make_order = |name: &str, account: AccountId| {
        let order_id = ClientOrderId::new_checked(name).unwrap();
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader,
            strategy,
            id,
            order_id,
            OrderSide::Buy,
            Quantity::from(1),
            Price::from("3100"),
            TimeInForce::Gtc,
            None,
            false,
            false,
            false,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            UUID4::new(),
            0.into(),
        ));
        order
            .apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader,
                strategy,
                id,
                order_id,
                account,
                UUID4::new(),
                0.into(),
                0.into(), None,
            )))
            .unwrap();
        order
            .apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader,
                strategy,
                id,
                order_id,
                VenueOrderId::new_checked(name).unwrap(),
                account,
                UUID4::new(),
                0.into(),
                0.into(),
                false, None,
            )))
            .unwrap();
        order
    };
    let mut cache = Cache::default();
    cache
        .add_order(
            make_order("OTHER", other),
            None,
            Some(ClientId::from("OTHER")),
            false,
        )
        .unwrap();
    cache.build_index();
    let empty = ExecutionMassStatus::new(client, account, Venue::from("CTP"), 0.into(), None);
    assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default(), &std::collections::HashMap::new()).is_ok());
    cache
        .add_order(make_order("OWN", account), None, Some(client), false)
        .unwrap();
    cache.build_index();
    assert_eq!(
        cache
            .orders_open_refs(None, None, None, Some(&account), None)
            .len(),
        1
    );
    assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default(), &std::collections::HashMap::new()).is_err());
}

#[test]
fn confirmed_prior_day_omission_is_not_command_coverage() {
    use nautilus_core::UUID4;
    use nautilus_model::{
        events::{OrderAccepted, OrderEventAny, OrderSubmitted},
        identifiers::{ClientOrderId, StrategyId, TraderId},
        orders::{LimitOrder, OrderAny},
    };
    let client = ClientId::from("CTP");
    let account = AccountId::from("CTP-TEST");
    let trader = TraderId::from("TESTER-001");
    let strategy = StrategyId::from("CTP-001");
    let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
    let id = ClientOrderId::from("PRIOR");
    let venue = order_id(instrument, "20261201", "42").unwrap();
    let mut order = OrderAny::Limit(LimitOrder::new(
        trader,
        strategy,
        instrument,
        id,
        OrderSide::Buy,
        Quantity::from(1),
        Price::from("3100"),
        TimeInForce::Day,
        None,
        false,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        UUID4::new(),
        0.into(),
    ));
    order
        .apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader,
            strategy,
            instrument,
            id,
            account,
            UUID4::new(),
            0.into(),
            0.into(), None,
        )))
        .unwrap();
    order
        .apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader,
            strategy,
            instrument,
            id,
            venue,
            account,
            UUID4::new(),
            0.into(),
            0.into(),
            false, None,
        )))
        .unwrap();
    let mut cache = Cache::default();
    cache.add_order(order, None, Some(client), false).unwrap();
    cache.build_index();
    let empty = ExecutionMassStatus::new(client, account, ctp_venue(), 0.into(), None);
    assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default(), &std::collections::HashMap::new()).is_ok());
    assert!(ensure_cache_covered(&cache, &empty, "20261201", &MassScope::default(), &std::collections::HashMap::new()).is_err());
    assert!(ensure_cache_covered(&cache, &empty, "20261130", &MassScope::default(), &std::collections::HashMap::new()).is_err());
    assert!(ensure_active_order_coverage(&cache, &empty, None, &MassScope::default()).is_err());
    assert_eq!(cache.order(&id).unwrap().status(), OrderStatus::Accepted);
}

#[test]
fn known_venue_identity_is_restored_from_core_and_never_from_order_terms() {
    use nautilus_core::UUID4;
    use nautilus_model::{
        events::{OrderAccepted, OrderEventAny, OrderSubmitted},
        identifiers::{ClientOrderId, StrategyId, TraderId},
        orders::{LimitOrder, OrderAny},
    };

    let client = ClientId::from("CTP");
    let account = AccountId::from("CTP-TEST");
    let trader = TraderId::from("TESTER-001");
    let strategy = StrategyId::from("CTP-001");
    let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
    let id = ClientOrderId::from("CORE-1");
    let venue = order_id(instrument, "20261210", "123").unwrap();
    let price = Price::from("3100");
    let mut order = OrderAny::Limit(LimitOrder::new(
        trader,
        strategy,
        instrument,
        id,
        OrderSide::Buy,
        Quantity::from(1),
        price,
        TimeInForce::Day,
        None,
        false,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        UUID4::new(),
        0.into(),
    ));
    order
        .apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader,
            strategy,
            instrument,
            id,
            account,
            UUID4::new(),
            0.into(),
            0.into(), None,
        )))
        .unwrap();
    let unconfirmed = order.clone();
    order
        .apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader,
            strategy,
            instrument,
            id,
            venue,
            account,
            UUID4::new(),
            0.into(),
            0.into(),
            false, None,
        )))
        .unwrap();
    let mut cache = Cache::default();
    cache.add_order(order, None, Some(client), false).unwrap();
    cache.build_index();

    let report = || {
        OrderStatusReport::new(
            account,
            instrument,
            None,
            venue,
            Some(OrderSide::Buy),
            OrderType::Limit,
            TimeInForce::Day,
            OrderStatus::Accepted,
            Quantity::from(1),
            Quantity::from(0),
            0.into(),
            0.into(),
            0.into(),
            None,
        )
        .with_price(price)
    };

    let mut known = report();
    correlate_cached_order(&cache, client, &mut known, Offset::Open).unwrap();
    assert_eq!(known.client_order_id, Some(id));

    let mut external = report();
    external.venue_order_id = order_id(instrument, "20261210", "124").unwrap();
    correlate_cached_order(&cache, client, &mut external, Offset::Open).unwrap();
    assert_eq!(external.client_order_id, None);

    let mut foreign = report();
    foreign.account_id = AccountId::from("CTP-OTHER");
    assert!(correlate_cached_order(&cache, client, &mut foreign, Offset::Open).is_err());
    assert!(correlate_cached_order(&cache, ClientId::from("OTHER"), &mut report(), Offset::Open).is_err());

    let mut mismatch = report();
    mismatch.quantity = Quantity::from(2);
    assert!(correlate_cached_order(&cache, client, &mut mismatch, Offset::Open).is_err());
    assert_eq!(mismatch.client_order_id, None);

    let mut unresolved_cache = Cache::default();
    unresolved_cache
        .add_order(unconfirmed, None, Some(client), false)
        .unwrap();
    unresolved_cache.build_index();
    // A new session/process has the persisted Core submission, but
    // neither a native local selector nor a confirmed venue index.
    // The same account, contract and economic terms do not prove identity.
    assert!(correlate_cached_order(&unresolved_cache, client, &mut report(), Offset::Open).is_err());
    let empty = ExecutionMassStatus::new(client, account, ctp_venue(), 0.into(), None);
    assert!(
        ensure_cache_covered(&unresolved_cache, &empty, "20261211", &MassScope::default(), &std::collections::HashMap::new()).is_ok()
    );
    assert!(ensure_active_order_coverage(&unresolved_cache, &empty, None, &MassScope::default()).is_err());
    let cmd = GenerateOrderStatusReport::new(
        UUID4::new(),
        0.into(),
        Some(instrument),
        Some(id),
        None,
        None,
        None, None,
    );
    assert!(resolve_query_identity(&unresolved_cache, client, account, &cmd).is_err());
    let pending = unresolved_cache.order(&id).unwrap();
    assert_eq!(pending.status(), OrderStatus::Submitted);
    assert!(pending.venue_order_id().is_none());
    assert_eq!(pending.filled_qty(), Quantity::from(0));
    let mut unrelated_account = report();
    unrelated_account.account_id = AccountId::from("CTP-OTHER");
    correlate_cached_order(&unresolved_cache, client, &mut unrelated_account, Offset::Open).unwrap();

    // A later private callback must observe the same ownership restriction
    // as the startup query, including when the initial report was empty.
    drop(pending);
    unresolved_cache.add_instrument(crate::execution::commands::tests::contract()).unwrap();
    use crate::execution::routing::{ExecutionRoutes, RouteActivation};
    use nautilus_common::messages::ExecutionEvent;
    use nautilus_live::execution::emitter::ExecutionEventEmitter;
    let day = "20261211";
    let at = event_time(day, "09:02:00").unwrap();
    let row = OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "101".into() },
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "123".into(),
        side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
        price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
        cancel_time: String::new(), trading_day: day.into(),
    };
    let trade = TradeSnapshot {
        order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
        system_id: "123".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
        date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
    };
    for public in [true, false] {
        let routes = ExecutionRoutes::default();
        routes.activate(RouteActivation { generation: 1, current: &std::sync::atomic::AtomicU64::new(1),
            evidence: &crate::ctp_api::TraderSessionEvidence::for_test() },
            &unresolved_cache, &empty, &[], &[], public).unwrap();
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader, account,
            nautilus_model::enums::AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        for event in [
            crate::ctp_api::TraderPrivateEvent::Order(at, std::sync::Arc::new(InvestorRow::order_for_test(
                row.clone(), "test", "investor", "funds", "    123"))),
            crate::ctp_api::TraderPrivateEvent::Trade(at, std::sync::Arc::new(InvestorRow::trade_for_test(
                trade.clone(), "test", "investor"))),
        ] {
            let error = routes.deliver_live(1, day, &emitter, event, None).unwrap_err();
            assert!(error.to_string().contains("unconfirmed local order prevents external identity classification"));
            assert!(rx.try_recv().is_err());
        }
    }

    assert_eq!(unrelated_account.client_order_id, None);
}

#[test]
fn native_query_trade_coverage_requires_exact_real_fills() {
    let mut cache = Cache::default();
    let definition = crate::execution::commands::tests::contract();
    cache.add_instrument(definition.clone()).unwrap();
    let account = AccountId::from("CTP-TEST");
    let observed = event_time("20261201", "10:00:00").unwrap();
    let order = OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity {
            front_id: 1,
            session_id: 2,
            order_ref: "101".into(),
        },
        order_status: b'0' as i8,
        order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        side: Some(CtpOrderSide::Buy),
        state: Some(OrderState::Filled),
        offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
        quantity: 2,
        traded: 2,
        remaining: 0,
        price: Some(Decimal::from(3100)),
        insert_date: "20261201".into(),
        insert_time: "09:00:00".into(),
        cancel_time: String::new(),
        trading_day: "20261201".into(),
    };
    let trade = TradeSnapshot {
        order_ref: "101".into(),
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        trade_id: "75".into(),
        side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open),
        speculative: true,
        quantity: 1,
        price: Some(Decimal::from(3099)),
        date: "20261201".into(),
        time: "09:01:00".into(),
        trading_day: "20261201".into(),
    };
    let mut other = trade.clone();
    other.trade_id = "76".into();
    let validate = |rows| {
        let coverage = ExecutionCoverage::for_test(
            "20261201".into(),
            vec![],
            vec![order.clone()],
            rows,
            crate::ctp_api::TraderSessionEvidence::for_test(),
        );
        validate_order_trade_coverage(&coverage, &cache, account, observed)
    };
    let reports = validate(vec![trade.clone(), other.clone()]).unwrap();
    assert_eq!(reports[0].avg_px, Some(Decimal::from(3099)));
    assert_eq!(
        reports[0].ts_last,
        event_time("20261201", "09:01:00").unwrap()
    );
    assert!(validate(vec![trade.clone()]).is_err());
    assert!(validate(vec![trade.clone(), trade.clone()]).is_err());
    other.offset = Some(Offset::CloseToday);
    assert!(validate(vec![trade.clone(), other.clone()]).is_err());
    other.offset = Some(Offset::Open);
    other.price = Some(Decimal::from(3101));
    assert!(validate(vec![trade.clone(), other.clone()]).is_err());
    other.price = trade.price;
    other.system_id = "43".into();
    assert!(validate(vec![trade.clone(), other.clone()]).is_err());
    other.system_id = trade.system_id.clone();
    other.quantity = 2;
    assert!(validate(vec![trade, other]).is_err());
}

#[test]
fn position_report_does_not_net_or_invent_venue_identity() {
    let definition = crate::execution::commands::tests::contract();
    let account = AccountId::from("CTP-TEST");
    let mut cache = Cache::default();
    cache.add_instrument(definition).unwrap();
    let row = |side, quantity| PositionSnapshot {
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        side: Some(side),
        bucket: Some(PositionBucket::Today),
        speculative: true,
        quantity,
        today: quantity,
        long_frozen: 0,
        short_frozen: 0,
        trading_day: "20261201".into(),
    };
    let long = row(CtpPositionSide::Long, 3);
    let short = row(CtpPositionSide::Short, 2);
    let project = |rows: &[PositionSnapshot]| {
        independent_position_reports(
            rows,
            "20261201",
            1.into(),
            &cache,
            account,
            PositionReportScope::Query(None),
        )
    };
    let reports = project(std::slice::from_ref(&long)).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].quantity, Quantity::from(3));
    assert_eq!(reports[0].position_side, PositionSide::Long);
    assert!(reports[0].venue_position_id.is_none() && reports[0].avg_px_open.is_none());
    let native_positions = [long.clone(), short];
    let both = project(&native_positions).unwrap();
    assert_eq!(both.len(), 2);
    assert_eq!(
        (both[0].position_side, both[0].quantity),
        (PositionSide::Long, Quantity::from(3))
    );
    assert_eq!(
        (both[1].position_side, both[1].quantity),
        (PositionSide::Short, Quantity::from(2))
    );
    assert!(
        both.iter()
            .all(|report| report.venue_position_id.is_none() && report.avg_px_open.is_none())
    );
    let error = compose_mass_rows(
        MassEvidence {
            day: "20261201",
            native_orders: &[],
            native_trades: &[],
            native_positions: &native_positions,
            observed: 1.into(),
            rates: None,
        },
        ReportContext {
            cache: &cache,
            client: ClientId::from("CTP"),
            account,
        },
        ctp_venue(),
        1.into(),
        &CancelTimes::new(),
        None,
        &MassScope::default(),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot be reconciled at startup without venue position identity")
    );
    assert!(project(&[long.clone(), long]).is_err());
    let mut mass =
        ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), 1.into(), None);
    mass.add_position_reports(reports);
    assert!(
        ensure_cache_covered(&Cache::default(), &mass, "20261202", &MassScope::default(), &std::collections::HashMap::new()).is_ok()
    );
}

#[test]
fn independent_position_projection_does_not_require_history_or_freeze_consistency() {
    let definition = crate::execution::commands::tests::contract();
    let id = definition.id();
    let account = AccountId::from("CTP-TEST");
    let mut cache = Cache::default();
    cache.add_instrument(definition).unwrap();
    let row = |side, bucket, quantity| PositionSnapshot {
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        side: Some(side),
        bucket: Some(bucket),
        speculative: true,
        quantity,
        today: if bucket == PositionBucket::Today {
            quantity
        } else {
            0
        },
        long_frozen: 0,
        short_frozen: 1,
        trading_day: "20261201".into(),
    };
    let long = row(CtpPositionSide::Long, PositionBucket::Today, 2);
    let old = row(CtpPositionSide::Long, PositionBucket::Yesterday, 3);
    let project = |rows: &[PositionSnapshot]| {
        independent_position_reports(
            rows,
            "20261201",
            1.into(),
            &cache,
            account,
            PositionReportScope::Query(Some(id)),
        )
    };
    let reports = project(&[long.clone(), old.clone()]).unwrap();
    assert_eq!(reports[0].quantity, Quantity::from(5));
    assert_eq!(reports[0].position_side, PositionSide::Long);
    assert!(reports[0].venue_position_id.is_none());
    let zero = row(CtpPositionSide::Long, PositionBucket::Today, 0);
    let explicit_long = project(std::slice::from_ref(&zero)).unwrap();
    assert_eq!(explicit_long.len(), 1);
    assert_eq!(
        (explicit_long[0].position_side, explicit_long[0].quantity),
        (PositionSide::Long, Quantity::from(0))
    );
    let zero_short = row(CtpPositionSide::Short, PositionBucket::Today, 0);
    let both_zero = [zero, zero_short.clone()];
    let flat = project(&both_zero).unwrap();
    assert_eq!(
        flat.iter()
            .map(|row| (row.position_side, row.quantity))
            .collect::<Vec<_>>(),
        vec![
            (PositionSide::Long, Quantity::from(0)),
            (PositionSide::Short, Quantity::from(0))
        ]
    );
    let startup = independent_position_reports(
        &both_zero,
        "20261201",
        1.into(),
        &cache,
        account,
        PositionReportScope::Startup(&std::collections::HashSet::new()),
    )
    .unwrap();
    assert_eq!(startup.len(), 1);
    assert_eq!(
        (startup[0].position_side, startup[0].quantity),
        (PositionSide::Flat, Quantity::from(0))
    );
    let one_sided = project(&[long.clone(), zero_short]).unwrap();
    assert_eq!(
        one_sided
            .iter()
            .map(|row| (row.position_side, row.quantity))
            .collect::<Vec<_>>(),
        vec![
            (PositionSide::Long, Quantity::from(2)),
            (PositionSide::Short, Quantity::from(0))
        ]
    );
    assert!(project(&[]).unwrap().is_empty());
    assert!(project(&[long.clone(), long.clone()]).is_err());
    let short = row(CtpPositionSide::Short, PositionBucket::Today, 1);
    let both = project(&[long, old, short]).unwrap();
    assert_eq!(both.len(), 2);
    assert_eq!(
        (both[0].position_side, both[0].quantity),
        (PositionSide::Long, Quantity::from(5))
    );
    assert_eq!(
        (both[1].position_side, both[1].quantity),
        (PositionSide::Short, Quantity::from(1))
    );
}

#[test]
fn position_totals_are_never_added_to_their_today_component() {
    use crate::common::parse::{CtpInstrument, parse_future};
    for (exchange, raw, product) in [
        (CtpExchange::Ine, "sc2701", "sc"),
        (CtpExchange::Dce, "jd2701", "jd"),
        (CtpExchange::Czce, "SR701", "SR"),
        (CtpExchange::Cffex, "IF2701", "IF"),
        (CtpExchange::Gfex, "si2701", "si"),
    ] {
        let definition = parse_future(
            CtpInstrument {
                instrument_id: raw,
                exchange_id: exchange.as_str(),
                product_id: product,
                product_class: "1",
                delivery_year: 2027,
                delivery_month: 1,
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            1.into(),
            1.into(),
        )
        .unwrap();
        let id = definition.id;
        let mut cache = Cache::default();
        cache.add_instrument(definition.into()).unwrap();
        let project = |rows: &[PositionSnapshot]| {
            independent_position_reports(
                rows,
                "20261201",
                1.into(),
                &cache,
                AccountId::from("CTP-TEST"),
                PositionReportScope::Query(Some(id)),
            )
        };
        let mut row = PositionSnapshot {
            exchange: Ok(exchange),
            instrument: raw.into(),
            side: Some(CtpPositionSide::Long),
            bucket: Some(PositionBucket::Today),
            speculative: true,
            quantity: 5,
            today: 2,
            long_frozen: 0,
            short_frozen: 0,
            trading_day: "20261201".into(),
        };
        let old = PositionSnapshot {
            bucket: Some(PositionBucket::Yesterday),
            quantity: 3,
            today: 0,
            ..row.clone()
        };
        if exchange == CtpExchange::Ine {
            assert!(project(&[row.clone()]).is_err());
            row.quantity = 2;
            assert_eq!(
                project(&[row.clone(), old]).unwrap()[0].quantity,
                Quantity::from(5)
            );
        } else {
            let report = project(&[row.clone()]).unwrap();
            assert_eq!(report[0].instrument_id, id);
            assert_eq!(report[0].quantity, Quantity::from(5));
            assert!(project(&[row.clone(), old]).is_err());
        }
        row.today = 6;
        assert!(project(&[row]).is_err());
    }
}

#[test]
fn historical_fee_is_original_and_unknown_never_becomes_zero() {
    use nautilus_core::UUID4;
    use nautilus_model::{
        identifiers::{ClientOrderId, StrategyId, TraderId},
        types::Money,
    };
    let definition = crate::execution::commands::tests::contract();
    let instrument = definition.id();
    let account = AccountId::from("CTP-TEST");
    let client = ClientOrderId::from("O-OPEN");
    let venue = order_id(instrument, "20261201", "42").unwrap();
    let id = TradeId::new_checked(format!("{instrument}:20261201:75")).unwrap();
    let at = event_time("20261130", "21:01:00").unwrap();
    let row = TradeSnapshot {
        order_ref: "101".into(),
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        trade_id: "75".into(),
        side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open),
        speculative: true,
        quantity: 1,
        price: Some(Decimal::from(3100)),
        date: "20261130".into(),
        time: "21:01:00".into(),
        trading_day: "20261201".into(),
    };
    let trade = ValidatedTrade {
        row: &row,
        instrument,
        venue,
        id,
        price: Price::from("3100"),
        at,
    };
    let info = [
        ("ctp.offset".into(), "Open".into()),
        ("ctp.trading_day".into(), "20261201".into()),
    ]
    .into_iter()
    .collect();
    let mut prior = OrderFilled::new(
        TraderId::from("TESTER-001"),
        StrategyId::from("CTP-001"),
        instrument,
        client,
        venue,
        account,
        id,
        OrderSide::Buy,
        OrderType::Limit,
        Quantity::from(1),
        trade.price,
        Currency::CNY(),
        LiquiditySide::NoLiquiditySide,
        UUID4::new(),
        at,
        at,
        false,
        None,
        None,
        Some(info), None,
    );
    assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
    prior.commission = Some(Money::from("2 CNY"));
    let report = covered_fill_report(&trade, &prior, account, client, at).unwrap();
    assert_eq!(report.commission, Money::from("2 CNY"));
    assert!(report.venue_position_id.is_none());
    prior.info = None;
    assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
    prior.reconciliation = true;
    assert_eq!(
        covered_fill_report(&trade, &prior, account, client, at)
            .unwrap()
            .commission,
        report.commission
    );
    prior.last_qty = Quantity::from(2);
    assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
}

#[test]
fn complete_native_batch_projects_original_core_history_without_economic_reconstruction() {
    use crate::ctp_api::{
        CtpPositionSide, PositionBucket, PositionSnapshot, TraderSessionEvidence,
    };
    use nautilus_core::UUID4;
    use nautilus_model::{
        enums::OmsType,
        events::{OrderAccepted, OrderSubmitted},
        identifiers::{ClientOrderId, PositionId, StrategyId, TraderId},
        orders::{LimitOrder, OrderAny},
        position::Position,
        types::Money,
    };
    let instrument = crate::execution::commands::tests::contract();
    let id = instrument.id();
    let account = AccountId::from("CTP-TEST");
    let client = ClientId::from("CTP");
    let trader = TraderId::from("TESTER-001");
    let strategy = StrategyId::from("CTP-001");
    let client_order = ClientOrderId::from("O-OPEN");
    let venue = order_id(id, "20261201", "42").unwrap();
    let trade_id = TradeId::new_checked(format!("{id}:20261201:75")).unwrap();
    let at = event_time("20261201", "09:01:00").unwrap();
    let accepted = event_time("20261201", "09:00:00").unwrap();
    let px = Price::from("3100");
    let position_id = PositionId::from("P-1");
    let mut order = OrderAny::Limit(LimitOrder::new(
        trader,
        strategy,
        id,
        client_order,
        OrderSide::Buy,
        Quantity::from(1),
        px,
        TimeInForce::Day,
        None,
        false,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        UUID4::new(),
        accepted,
    ));
    order
        .apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader,
            strategy,
            id,
            client_order,
            account,
            UUID4::new(),
            accepted,
            accepted, None,
        )))
        .unwrap();
    order
        .apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader,
            strategy,
            id,
            client_order,
            venue,
            account,
            UUID4::new(),
            accepted,
            accepted,
            false, None,
        )))
        .unwrap();
    let info = [
        ("ctp.offset".into(), "Open".into()),
        ("ctp.trading_day".into(), "20261201".into()),
    ]
    .into_iter()
    .collect();
    let mut pending = Cache::default();
    pending.add_instrument(instrument.clone()).unwrap();
    pending
        .add_order(order.clone(), None, Some(client), false)
        .unwrap();
    pending.build_index();
    let fill = OrderFilled::new(
        trader,
        strategy,
        id,
        client_order,
        venue,
        account,
        trade_id,
        OrderSide::Buy,
        OrderType::Limit,
        Quantity::from(1),
        px,
        Currency::CNY(),
        LiquiditySide::NoLiquiditySide,
        UUID4::new(),
        at,
        at,
        false,
        Some(position_id),
        Some(Money::from("2 CNY")),
        Some(info), None,
    );
    order.apply(OrderEventAny::Filled(fill.clone())).unwrap();
    let position = Position::new(&instrument, fill.clone());
    // A net match must not conceal two logical sides when the native report
    // has no position identity and Core compares a single direction to net.
    let mut gross_cache = Cache::default();
    let mut long_fill = fill.clone();
    long_fill.last_qty = Quantity::from(2);
    let mut short_fill = fill;
    short_fill.order_side = OrderSide::Sell;
    short_fill.position_id = Some(PositionId::from("P-SHORT"));
    short_fill.client_order_id = ClientOrderId::from("O-SHORT");
    short_fill.trade_id = TradeId::from("T-SHORT");
    gross_cache.add_instrument(instrument.clone()).unwrap();
    for fill in [long_fill, short_fill] {
        gross_cache.add_position_without_order(&Position::new(&instrument, fill), OmsType::Hedging).unwrap();
    }
    gross_cache.build_index();
    let mut gross_mass = ExecutionMassStatus::new(client, account, ctp_venue(), at, None);
    gross_mass.add_position_reports(vec![nautilus_model::reports::PositionStatusReport::new(
        account, id, PositionSide::Long, Quantity::from(1), at, at, None, None, None,
    )]);
    assert!(ensure_cache_covered(&gross_cache, &gross_mass, "20261201", &MassScope::default(), &std::collections::HashMap::new()).is_err());

    let mut cache = Cache::default();
    cache.add_instrument(instrument).unwrap();
    cache
        .add_order(order, Some(position_id), Some(client), false)
        .unwrap();
    cache
        .add_position_without_order(&position, OmsType::Hedging)
        .unwrap();
    cache.build_index();
    let native_order = OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity {
            front_id: 1,
            session_id: 2,
            order_ref: "101".into(),
        },
        order_status: b'0' as i8,
        order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        side: Some(CtpOrderSide::Buy),
        state: Some(OrderState::Filled),
        offset: Some(Offset::Open),
        order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
        quantity: 1,
        traded: 1,
        remaining: 0,
        price: Some(Decimal::from(3100)),
        insert_date: "20261201".into(),
        insert_time: "09:00:00".into(),
        cancel_time: String::new(),
        trading_day: "20261201".into(),
    };
    let trade = TradeSnapshot {
        order_ref: "101".into(),
        exchange: Ok(CtpExchange::Shfe),
        instrument: "rb2701".into(),
        system_id: "42".into(),
        trade_id: "75".into(),
        side: Some(CtpOrderSide::Buy),
        offset: Some(Offset::Open),
        speculative: true,
        quantity: 1,
        price: Some(Decimal::from(3100)),
        date: "20261201".into(),
        time: "09:01:00".into(),
        trading_day: "20261201".into(),
    };
    let mut coverage = ExecutionCoverage::for_test(
        "20261201".into(),
        vec![PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe),
            instrument: "rb2701".into(),
            side: Some(CtpPositionSide::Long),
            bucket: Some(PositionBucket::Today),
            speculative: true,
            quantity: 1,
            today: 1,
            long_frozen: 0,
            short_frozen: 0,
            trading_day: "20261201".into(),
        }],
        vec![native_order],
        vec![trade],
        TraderSessionEvidence::for_test(),
    );
    // Missing freeze/order agreement cannot prevent a valid standard
    // position report, and lot history is not a required input.
    coverage.positions[0].short_frozen = 1;
    assert!(super::super::inventory::project_close_constraints(&coverage, &cache).is_err());
    assert!(
        project_mass_status(
            &coverage,
            &cache,
            client,
            account,
            ctp_venue(),
            None,
            &MassScope::default()
        )
        .is_ok()
    );
    coverage.positions[0].short_frozen = 0;
    assert!(super::super::inventory::project_close_constraints(&coverage, &cache).is_ok());
    let observed = get_atomic_clock_realtime().get_time_ns();
    let query = |instrument, venue| FillScope::Query {
        instrument,
        venue,
        window: None,
    };
    let rate = CommissionRateObservations::for_fee_test(accepted.as_u64());
    let late = CommissionRateObservations::for_fee_test(at.as_u64() + 1);
    // An attributed non-ReduceOnly order can be a native close. Recovery
    // must preserve the original Core flag and use the actual offset for
    // gross coverage of the missing execution.
    {
        let close_id = ClientOrderId::from("O-REVERSE-CLOSE");
        let close_venue = order_id(id, "20261201", "43").unwrap();
        let original = cache.order(&client_order).unwrap();
        let OrderEventAny::Initialized(init) = original.events()[0] else { panic!("missing initialization"); };
        let mut init = init.clone();
        init.client_order_id = close_id;
        init.order_side = OrderSide::Sell;
        init.event_id = UUID4::new();
        let mut close_order = OrderAny::from_events(vec![OrderEventAny::Initialized(init)]).unwrap();
        close_order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, id, close_id, account, UUID4::new(), accepted, accepted, None,
        ))).unwrap();
        close_order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, id, close_id, close_venue, account, UUID4::new(), accepted, accepted, false, None,
        ))).unwrap();
        let mut closing_cache = Cache::default();
        closing_cache.add_instrument(cache.instrument(&id).unwrap().clone()).unwrap();
        closing_cache.add_position_without_order(&position, OmsType::Hedging).unwrap();
        closing_cache.add_order(close_order, Some(position_id), Some(client), false).unwrap();
        closing_cache.build_index();
        let mut native_close = coverage.orders[0].order().clone();
        native_close.local.order_ref = "102".into();
        native_close.system_id = "43".into();
        native_close.side = Some(CtpOrderSide::Sell);
        native_close.offset = Some(Offset::CloseToday);
        let mut native_trade = coverage.trades[0].trade().clone();
        native_trade.order_ref = "102".into();
        native_trade.system_id = "43".into();
        native_trade.trade_id = "76".into();
        native_trade.side = Some(CtpOrderSide::Sell);
        native_trade.offset = Some(Offset::CloseToday);
        let mut positions = coverage.positions.clone();
        positions[0].quantity = 0;
        positions[0].today = 0;
        let closing = ExecutionCoverage::for_test(
            "20261201".into(), positions, vec![native_close], vec![native_trade],
            TraderSessionEvidence::for_test(),
        );
        let mass = project_mass_status(
            &closing, &closing_cache, client, account, ctp_venue(),
            Some(&rate), &MassScope::default(),
        ).unwrap();
        let reports = mass.order_reports();
        assert_eq!(reports[&close_venue].client_order_id, Some(close_id));
        assert!(!reports[&close_venue].reduce_only);
        let fills = mass.fill_reports();
        assert_eq!(fills[&close_venue].len(), 1);
        assert_eq!(fills[&close_venue][0].last_qty, Quantity::from(1));
        assert_eq!(closing_cache.position(&position_id).unwrap().quantity, Quantity::from(1));
        assert_eq!(closing_cache.order(&close_id).unwrap().filled_qty(), Quantity::zero(0));
    }
    // Mixed startup: both previously booked and external history
    // use one report owner. Both fees retain their original evidence.
    {
        let mut external_order = coverage.orders[0].order().clone();
        external_order.local.order_ref = "102".into();
        external_order.system_id = "43".into();
        let mut external_trade = coverage.trades[0].trade().clone();
        external_trade.order_ref = "102".into();
        external_trade.system_id = "43".into();
        external_trade.trade_id = "76".into();
        let external_venue = order_id(id, "20261201", "43").unwrap();
        let external_id = super::super::native_facts::trade_id(id, "20261201", "76").unwrap();
        let mut positions = coverage.positions.clone();
        positions[0].quantity = 2;
        positions[0].today = 2;
        let session_evidence = TraderSessionEvidence::for_test();
        let mixed = ExecutionCoverage::for_test(
            "20261201".into(),
            positions,
            vec![coverage.orders[0].order().clone(), external_order],
            vec![coverage.trades[0].trade().clone(), external_trade.clone()],
            session_evidence.clone(),
        );
        assert!(
            project_mass_status(
                &mixed,
                &cache,
                client,
                account,
                ctp_venue(),
                None,
                &MassScope::default()
            )
            .is_err()
        );
        assert!(
            project_mass_status(
                &mixed,
                &cache,
                client,
                account,
                ctp_venue(),
                Some(&late),
                &MassScope::default()
            )
            .is_err()
        );
        let mass = project_mass_status(
            &mixed,
            &cache,
            client,
            account,
            ctp_venue(),
            Some(&rate),
            &MassScope::default(),
        )
        .unwrap();
        let (unknown_fee, blocked) = super::super::commands::validate_recovered_commands(
            &mixed, ReportContext { cache: &cache, client, account }, &mass, trader,
            &[CtpExchange::Shfe], &MassScope::default(),
        ).unwrap();
        assert!(!unknown_fee && blocked.is_empty());
        let routes = super::super::routing::ExecutionRoutes::default();
        routes
            .activate(
                crate::execution::routing::RouteActivation {
                    generation: 1,
                    current: &std::sync::atomic::AtomicU64::new(1),
                    evidence: &session_evidence,
                },
                &cache,
                &mass,
                &mixed.orders,
                &mixed.trades,
                false,
            )
            .unwrap();
        assert_eq!(
            routes
                .query_commission(1, account, external_id, external_venue, &external_trade)
                .unwrap(),
            Some(Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY()).unwrap())
        );
        assert_eq!(
            routes
                .query_commission(1, account, trade_id, venue, mixed.trades[0].trade())
                .unwrap(),
            Some(Money::from("2 CNY"))
        );
        assert_eq!(
            routes
                .resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe), "20261201", "42")
                .unwrap(),
            (id, venue, Some(super::super::routing::OrderRoute::Report))
        );
        assert_eq!(
            routes
                .resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe), "20261201", "43")
                .unwrap(),
            (
                id,
                external_venue,
                Some(super::super::routing::OrderRoute::Report)
            )
        );
        assert_eq!(
            routes
                .resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe), "20261201", "44")
                .unwrap(),
            (id, order_id(id, "20261201", "44").unwrap(), None)
        );
        assert!(
            routes
                .resolve_native_order(2, "rb2701", &Ok(CtpExchange::Shfe), "20261201", "42")
                .is_err()
        );
        assert!(
            routes
                .resolve_native_order(1, "unregistered", &Ok(CtpExchange::Shfe), "20261201", "42")
                .is_err()
        );
        let replay = crate::ctp_api::TraderPrivateEvent::Trade(
            at,
            std::sync::Arc::new(mixed.trades[0].clone()),
        );
        assert!(routes.is_covered_replay(1, &replay).unwrap());
        let replay = crate::ctp_api::TraderPrivateEvent::Order(
            at,
            std::sync::Arc::new(mixed.orders[0].clone()),
        );
        assert!(routes.is_covered_replay(1, &replay).unwrap());
        let mut changed = mixed.trades[0].trade().clone();
        changed.quantity = 2;
        let conflict = crate::ctp_api::TraderPrivateEvent::Trade(
            at,
            std::sync::Arc::new(InvestorRow::trade_for_test(changed, "test", "investor")),
        );
        assert!(!routes.is_covered_replay(1, &conflict).unwrap());
        assert_eq!(
            cache
                .order(&client_order)
                .unwrap()
                .commissions()
                .get(&Currency::CNY()),
            Some(&Money::from("2 CNY"))
        );
        assert!(cache.client_order_id(&external_venue).is_none());
    }
    let scoped_fees = |orders: &Cache, rates: &CommissionRateObservations| {
        independent_fill_reports(
            &coverage.trades,
            "20261201",
            observed,
            ReportContext {
                cache: orders,
                client,
                account,
            },
            Some(rates),
            None,
            query(Some(id), Some(venue)),
        )
    };
    assert_eq!(
        scoped_fees(&pending, &rate).unwrap()[0]
            .commission
            .as_decimal(),
        Decimal::new(31062, 4)
    );
    assert!(scoped_fees(&pending, &late).is_err());
    assert_eq!(
        scoped_fees(&cache, &rate).unwrap()[0].commission,
        Money::from("2 CNY")
    );
    assert_eq!(
        scoped_fees(&cache, &late).unwrap()[0].commission,
        Money::from("2 CNY")
    );
    let independent = independent_fill_reports(
        &coverage.trades,
        "20261201",
        observed,
        ReportContext {
            cache: &cache,
            client,
            account,
        },
        None,
        None,
        query(Some(id), Some(venue)),
    )
    .unwrap();
    let windowed = |start, end| {
        independent_fill_reports(
            &coverage.trades,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account,
            },
            None,
            None,
            FillScope::Query {
                instrument: Some(id),
                venue: None,
                window: Some(start..=end),
            },
        )
        .unwrap()
    };
    assert_eq!(windowed(at, at)[0].commission, Money::from("2 CNY"));
    assert!(windowed(accepted, accepted).is_empty());
    assert_eq!(independent.len(), 1);
    assert_eq!(independent[0].commission, Money::from("2 CNY"));
    let mut mixed = coverage.trades.clone();
    let mut unrelated = mixed[0].trade().clone();
    unrelated.instrument = "rb2705".into();
    mixed.insert(
        0,
        InvestorRow::trade_for_test(unrelated, "test", "investor"),
    );
    let scoped = independent_fill_reports(
        &mixed,
        "20261201",
        observed,
        ReportContext {
            cache: &cache,
            client,
            account,
        },
        None,
        None,
        query(None, Some(venue)),
    )
    .unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].trade_id, trade_id);
    assert_eq!(scoped[0].commission, Money::from("2 CNY"));
    assert!(
        independent_fill_reports(
            &mixed,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            None,
            None,
            query(None, None)
        )
        .is_err()
    );
    assert!(
        independent_fill_reports(
            &mixed,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            None,
            None,
            query(Some("rb2705-XSGE.CTP".parse().unwrap()), Some(venue))
        )
        .is_err()
    );
    assert!(
        independent_fill_reports(
            &[],
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            None,
            None,
            query(Some(id), Some(venue))
        )
        .is_err()
    );

    // Identity is proven, but the queried cumulative state differs from
    // Core's already filled order. This is a report, not a matching gate.
    let mut differing = coverage.orders.clone();
    differing[0].state = Some(OrderState::Resting);
    differing[0].order_status = b'3' as i8;
    differing[0].traded = 0;
    differing[0].remaining = 1;
    let reports = independent_order_reports(
        &differing,
        "20261201",
        observed,
        ReportContext {
            cache: &cache,
            client,
            account,
        },
        Some(id),
        false,
        &CancelTimes::new(),
    )
    .unwrap();
    assert_eq!(reports[0].client_order_id, Some(client_order));
    assert_eq!(reports[0].order_status, OrderStatus::Accepted);
    assert_eq!(reports[0].filled_qty, Quantity::from(0));
    for submit_status in *b"15" {
        differing[0].state = None;
        differing[0].order_submit_status = submit_status as i8;
        let reports = independent_order_reports(
            &differing,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account,
            },
            Some(id),
            true,
            &CancelTimes::new(),
        )
        .unwrap();
        assert_eq!(reports[0].order_status, OrderStatus::Accepted);
        assert_eq!(reports[0].client_order_id, Some(client_order));
        assert_eq!(
            differing[0].state, None,
            "report does not imply native command eligibility"
        );
    }
    differing[0].order_status = b'5' as i8;
    differing[0].order_submit_status = b'4' as i8;
    differing[0].system_id.clear();
    // Construct an actual empty original selector as well as empty normalized ID.
    differing[0] = InvestorRow::order_for_test(
        differing[0].order().clone(),
        "test",
        "investor",
        "funds",
        "",
    );
    assert!(
        independent_order_reports(
            &differing,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            Some(id),
            true,
            &CancelTimes::new()
        )
        .unwrap()
        .is_empty()
    );
    assert!(
        independent_order_reports(
            &differing,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            Some(id),
            false,
            &CancelTimes::new()
        )
        .is_err()
    );
    differing[0].traded = 1;
    assert!(
        independent_order_reports(
            &differing,
            "20261201",
            observed,
            ReportContext {
                cache: &cache,
                client,
                account
            },
            Some(id),
            true,
            &CancelTimes::new()
        )
        .is_err()
    );

    let batch = |rows| ReportBatch {
        rates: None,
        bound_at: UnixNanos::default(),
        trading_day: "20261201".into(),
        observed,
        rows,
    };
    let mass = compose_read_only_mass(
        MassBatches {
            orders: &batch(ReportRows::Orders(coverage.orders.clone())),
            trades: &batch(ReportRows::Trades(coverage.trades.clone())),
            positions: &batch(ReportRows::Positions(coverage.positions.clone())),
        },
        ReportContext {
            cache: &cache,
            client,
            account,
        },
        ctp_venue(),
        observed,
        &CancelTimes::new(),
        None,
        &MassScope::default(),
    )
    .unwrap();
    // Retain raw sources for the later forward-status case, not a
    // second runtime state. The legacy fixture remains separately tested.
    let mut native_orders = coverage.orders.clone();
    let native_trades = coverage.trades.clone();
    let native_positions = coverage.positions.clone();
    assert!(build_mass_status(coverage, &cache, client, account, ctp_venue()).is_ok());
    assert_eq!(
        mass.order_reports()[&venue].client_order_id,
        Some(client_order)
    );
    let fills = mass.fill_reports();
    assert_eq!(fills[&venue].len(), 1);
    assert_eq!(fills[&venue][0].commission, Money::from("2 CNY"));
    assert_eq!(fills[&venue][0].trade_id, trade_id);
    assert!(fills[&venue][0].venue_position_id.is_none());
    let positions = mass.position_reports();
    assert_eq!(positions[&id].len(), 1);
    assert_eq!(positions[&id][0].quantity, Quantity::from(1));
    assert!(positions[&id][0].venue_position_id.is_none());
    assert_eq!(
        cache.order(&client_order).unwrap().filled_qty(),
        Quantity::from(1)
    );
    assert_eq!(
        cache.position(&position_id).unwrap().quantity,
        Quantity::from(1)
    );
    let absent = ExecutionCoverage::for_test(
        "20261201".into(),
        vec![],
        vec![],
        vec![],
        TraderSessionEvidence::for_test(),
    );
    assert!(build_mass_status(absent, &cache, client, account, ctp_venue()).is_err());

    // Feed the adapter's actual reports into the locked Core consumer.
    // The cache is the recovered starting state, not a second ledger.
    // No SDK session is required to consume a collected mass snapshot.
    use super::super::{CacheView, CtpExecutionClient, CtpExecutionClientConfig};
    use crate::config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig};
    use nautilus_common::clock::VirtualClock;
    use nautilus_execution::engine::ExecutionEngine;
    use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
    use std::{cell::RefCell, rc::Rc};

    use nautilus_model::{accounts::{AccountAny, MarginAccount}, enums::AccountType,
        events::AccountState, types::AccountBalance};
    cache.add_account(AccountAny::Margin(MarginAccount::new(AccountState::new(
        account, AccountType::Margin,
        vec![AccountBalance::new(Money::from("100000 CNY"), Money::from("0 CNY"), Money::from("100000 CNY"))],
        vec![], true, UUID4::new(), at, at, Some(Currency::CNY()),
    ), false))).unwrap();
    let cache = Rc::new(RefCell::new(cache));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let adapter = CtpExecutionClient::new(
        trader,
        client,
        CacheView::new(cache.clone()),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "test".into(),
                    user_id: "test".into(),
                    password: "test".into(),
                },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe],
            account_id: account,
            investor_id: "investor".into(),
            native_account_id: "funds".into(),
            connect_timeout: std::time::Duration::from_secs(1),
            rate_instruments: Vec::new(),
            close_priority: None,
            account_refresh_interval: None,
        },
    )
    .unwrap();
    let engine = RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None));
    engine
        .borrow_mut()
        .register_client(Box::new(adapter))
        .unwrap();
    let mut manager = ExecutionManager::new(clock, cache.clone(), ExecutionManagerConfig {
        generate_missing_orders: false,
        ..ExecutionManagerConfig::default()
    }).unwrap();
    let before = {
        let cache = cache.borrow();
        let order = cache.order(&client_order).unwrap();
        let position = cache.position(&position_id).unwrap();
        (
            order.events().len(),
            position.events.clone(),
            position.realized_pnl,
        )
    };
    for _ in 0..2 {
        let result = manager.reconcile_execution_mass_status(&mass, &engine);
        assert!(
            result.events.is_empty(),
            "already covered history must not emit another order event"
        );
        assert!(
            result.external_orders.is_empty(),
            "known history must not create external orders"
        );
        assert!(
            result.unresolved_positions.is_empty(),
            "matching gross position must reconcile"
        );
        let cache = cache.borrow();
        let order = cache.order(&client_order).unwrap();
        let position = cache.position(&position_id).unwrap();
        assert_eq!(order.status(), OrderStatus::Filled);
        assert_eq!(order.filled_qty(), Quantity::from(1));
        assert_eq!(order.trade_ids().len(), 1);
        assert_eq!(
            order.commissions().get(&Currency::CNY()),
            Some(&Money::from("2 CNY"))
        );
        assert_eq!(order.events().len(), before.0);
        assert_eq!(position.quantity, Quantity::from(1));
        assert_eq!(position.events, before.1);
        assert_eq!(position.realized_pnl, before.2);
        assert_eq!(
            cache
                .orders_refs(None, None, None, Some(&account), None)
                .len(),
            1
        );
        assert_eq!(
            cache
                .positions_open_refs(None, None, None, Some(&account), None)
                .len(),
            1
        );
    }

    // The standard reports can carry an explicit venue difference. Core,
    // with synthetic position corrections disabled, detects the unresolved
    // quantity without touching the original order, fill or position.
    for quantity in [2, 0] {
        let differing_mass = {
            let cache = cache.borrow();
            let mut positions = native_positions.clone();
            positions[0].quantity = quantity;
            positions[0].today = quantity;
            compose_read_only_mass(
                MassBatches {
                    orders: &batch(ReportRows::Orders(native_orders.clone())),
                    trades: &batch(ReportRows::Trades(native_trades.clone())),
                    positions: &batch(ReportRows::Positions(positions)),
                },
                ReportContext { cache: &cache, client, account },
                ctp_venue(), observed, &CancelTimes::new(), None, &MassScope::default(),
            ).unwrap()
        };
        assert_eq!(differing_mass.position_reports()[&id][0].quantity, Quantity::from(quantity as u64));
        let result = manager.try_reconcile_execution_mass_status(&differing_mass, &engine).unwrap();
        assert_eq!(result.unresolved_positions.len(), 1);
        assert!(result.unresolved_positions[0].contains("generate_missing_orders is disabled"));
        assert!(result.events.is_empty() && result.external_orders.is_empty());
        let cache = cache.borrow();
        assert_eq!(cache.order(&client_order).unwrap().events().len(), before.0);
        let position = cache.position(&position_id).unwrap();
        assert_eq!(position.events, before.1);
        assert_eq!(position.realized_pnl, before.2);
    }
    let missing_position = compose_read_only_mass(
        MassBatches {
            orders: &batch(ReportRows::Orders(native_orders.clone())),
            trades: &batch(ReportRows::Trades(native_trades.clone())),
            positions: &batch(ReportRows::Positions(vec![])),
        },
        ReportContext { cache: &cache.borrow(), client, account },
        ctp_venue(), observed, &CancelTimes::new(), None, &MassScope::default(),
    ).unwrap_err();
    assert!(missing_position.to_string().contains("absent from native coverage"));

    // A valid forward status difference is not a pre-matching error.
    // Preserve all existing economic facts and add an accepted order
    // whose actual native status is now canceled without executions.
    let cancel_id = ClientOrderId::from("O-CANCEL-REPORT");
    let cancel_venue = order_id(id, "20261201", "43").unwrap();
    let mut order = OrderAny::Limit(LimitOrder::new(
        trader,
        strategy,
        id,
        cancel_id,
        OrderSide::Buy,
        Quantity::from(1),
        px,
        TimeInForce::Day,
        None,
        false,
        false,
        false,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        UUID4::new(),
        accepted,
    ));
    order
        .apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader,
            strategy,
            id,
            cancel_id,
            account,
            UUID4::new(),
            accepted,
            accepted, None,
        )))
        .unwrap();
    order
        .apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader,
            strategy,
            id,
            cancel_id,
            cancel_venue,
            account,
            UUID4::new(),
            accepted,
            accepted,
            false, None,
        )))
        .unwrap();
    {
        let mut cache = cache.borrow_mut();
        cache.add_order(order, None, Some(client), false).unwrap();
        cache.build_index();
    }
    let mut canceled = native_orders[0].clone();
    canceled.local.order_ref = "102".into();
    canceled.system_id = "43".into();
    canceled.state = Some(OrderState::Canceled);
    canceled.order_status = b'5' as i8;
    canceled.traded = 0;
    canceled.remaining = 1;
    canceled.cancel_time = "09:01:00".into();
    native_orders.push(canceled);
    let changed = {
        let cache = cache.borrow();
        let mut isolated = ExecutionCoverage::for_test(
            "20261201".into(),
            vec![],
            vec![],
            vec![],
            TraderSessionEvidence::for_test(),
        );
        isolated.orders = native_orders.clone();
        isolated.trades = native_trades.clone();
        isolated.positions = native_positions.clone();
        let isolated_mass = project_mass_status(
            &isolated,
            &cache,
            client,
            account,
            ctp_venue(),
            None,
            &MassScope::default(),
        )
        .unwrap();
        let public_mass = compose_read_only_mass(
            MassBatches {
                orders: &batch(ReportRows::Orders(native_orders)),
                trades: &batch(ReportRows::Trades(native_trades)),
                positions: &batch(ReportRows::Positions(native_positions)),
            },
            ReportContext {
                cache: &cache,
                client,
                account,
            },
            ctp_venue(),
            observed,
            &CancelTimes::new(),
            None,
            &MassScope::default(),
        )
        .unwrap();
        // Different collection timestamps are expected; the native
        // economic facts and forward status must agree.
        let public = &public_mass.order_reports()[&cancel_venue];
        let candidate = &isolated_mass.order_reports()[&cancel_venue];
        assert_eq!(candidate.client_order_id, public.client_order_id);
        assert_eq!(candidate.order_status, public.order_status);
        assert_eq!(candidate.filled_qty, public.filled_qty);
        assert_eq!(candidate.ts_last, public.ts_last);
        public_mass
    };
    assert_eq!(
        changed.order_reports()[&cancel_venue].client_order_id,
        Some(cancel_id)
    );
    assert_eq!(
        changed.order_reports()[&cancel_venue].order_status,
        OrderStatus::Canceled
    );
    let result = manager.reconcile_execution_mass_status(&changed, &engine);
    assert!(result.unresolved_positions.is_empty());
    let cache = cache.borrow();
    assert_eq!(
        cache.order(&cancel_id).unwrap().status(),
        OrderStatus::Canceled
    );
    assert_eq!(
        cache.order(&cancel_id).unwrap().filled_qty(),
        Quantity::from(0)
    );
    assert_eq!(
        cache.position(&position_id).unwrap().quantity,
        Quantity::from(1)
    );
}

#[test]
fn stale_native_coverage_is_rejected() {
    use crate::ctp_api::TraderSessionEvidence;
    let cache = Cache::default();
    let account = AccountId::from("CTP-TEST");
    let client = ClientId::from("CTP");
    let session_evidence = TraderSessionEvidence::for_test();
    let coverage = ExecutionCoverage::for_test(
        "20261201".into(),
        vec![],
        vec![],
        vec![],
        session_evidence.clone(),
    );
    session_evidence.invalidate_for_test();
    assert!(build_mass_status(coverage, &cache, client, account, Venue::from("CTP")).is_err());
}
