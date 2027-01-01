use std::{cell::RefCell, rc::Rc};

use nautilus_common::cache::Cache;
use nautilus_model::{
    enums::{OrderSide, OrderStatus},
    types::Quantity,
};
use rstest::rstest;
use rust_decimal::Decimal;

use super::*;
use crate::{
    common::enums::CtpExchange,
    common::parse::{CtpInstrument, parse_future},
    config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig},
    ctp_api::{CtpOrderSide, ExecutionCoverage, Offset, OrderSnapshot, OrderState},
};

#[rstest]
#[case::empty(0, 0, CtpExchange::Dce, false, true)]
#[case::one_unfilled_order(1, 0, CtpExchange::Dce, false, true)]
#[case::duplicate(2, 0, CtpExchange::Dce, false, false)]
#[case::partial_fill(1, 1, CtpExchange::Dce, false, false)]
#[case::missing_other_exchange_definition(1, 0, CtpExchange::Shfe, false, false)]
#[case::two_markets_one_account(2, 0, CtpExchange::Dce, true, true)]
#[tokio::test]
async fn startup_report_requires_complete_consistent_queries(
    #[case] rows: usize,
    #[case] traded: i32,
    #[case] exchange: CtpExchange,
    #[case] with_peer: bool,
    #[case] succeeds: bool,
) {
    let account_id = AccountId::from("CTP-TEST");
    let mut cache = Cache::default();
    let instrument = parse_future(
        CtpInstrument {
            instrument_id: "m2701",
            exchange_id: "DCE",
            product_id: "m",
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260102",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: Decimal::ONE,
        },
        UnixNanos::default(),
        UnixNanos::default(),
    )
    .unwrap();
    cache.add_instrument(instrument.into()).unwrap();
    if with_peer {
        let peer = parse_future(
            CtpInstrument {
                instrument_id: "rb2701",
                exchange_id: "SHFE",
                product_id: "rb",
                product_class: "1",
                delivery_year: 2027,
                delivery_month: 1,
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            UnixNanos::default(),
            UnixNanos::default(),
        ).unwrap();
        cache.add_instrument(peer.into()).unwrap();
    }
    let mut client = CtpExecutionClient::new(
        TraderId::from("TEST-001"),
        ClientId::from("CTP"),
        CacheView::new(Rc::new(RefCell::new(cache))),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library: "unused".into(),
                    addresses: vec!["tcp://127.0.0.1:1".to_owned()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "test".to_owned(),
                    user_id: "test".to_owned(),
                    password: "test".into(),
                },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Dce],
            account_id,
            investor_id: "investor".into(),
            native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1),
            rate_instruments: Vec::new(),
            close_priority: None,
            account_refresh_interval: None,
        },
    )
    .unwrap();
    assert!(client.requires_authoritative_fills());
    assert!(client.calculate_commission(&commands::tests::contract(),
        nautilus_model::types::Quantity::from(1), nautilus_model::types::Price::from("3100"),
        nautilus_model::enums::LiquiditySide::NoLiquiditySide).is_err());
    assert!(client.generate_mass_status(None).await.is_err());

    let (queries, mut requests) = mpsc::channel(1);
    client.worker_requests = Some(queries);
    client.generation.store(1, Ordering::Release);
    *client.session_evidence.lock().unwrap() = Some(TraderSessionEvidence::for_test());
    // No automatic missing-order resolution until unbound identities and
    // coverage are supported. Direct confirmed-ID queries are tested below.
    let instrument = "m2701-XDCE.CTP".parse().unwrap();
    let uuid = nautilus_core::UUID4::new();
    let ts = UnixNanos::default();
    assert!(!client.supports_order_status_query(instrument));
    assert!(!client.provides_bulk_position_coverage(instrument));
    assert!(client.generate_order_status_report(&GenerateOrderStatusReport::new(
        uuid, ts, Some(instrument), Some(nautilus_model::identifiers::ClientOrderId::from("UNKNOWN")), None, None, None, None)).await.is_err());
    assert!(client.generate_order_status_reports(&GenerateOrderStatusReports::new(
        uuid, ts, true, Some(instrument), Some(ts), None, None, None, None)).await.is_err());
    assert!(client.generate_fill_reports(GenerateFillReports::new(
        uuid, ts, Some(instrument), None, Some(ts), None, None, None, None)).await.is_err());
    assert!(client.generate_position_status_reports(&GeneratePositionStatusReports::new(
        uuid, ts, Some(instrument), Some(ts), None, None, None, None)).await.is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    let venue = nautilus_model::identifiers::VenueOrderId::from("m2701-XDCE.CTP:20261116:123");
    let cmd = GenerateOrderStatusReport::new(uuid, ts, Some(instrument), None, Some(venue), None, None, None);
    let make_row = || OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity::default(),
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Dce), instrument: "m2701".into(), system_id: "123".into(),
        side: Some(CtpOrderSide::Sell), state: Some(OrderState::Resting),
        offset: Some(Offset::Open), order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
        quantity: 2, traded: 0, remaining: 2, price: Some(Decimal::from(3238)),
        insert_date: "20261113".into(), insert_time: "21:00:00".into(),
        cancel_time: String::new(), trading_day: "20261116".into(),
    };
    let (targeted, ()) = tokio::join!(client.generate_order_status_report(&cmd), async {
        let WorkerRequest::QueryOrders { generation, instrument: actual, raw_symbol, trading_day, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected order query request") };
        assert_eq!(generation, 1);
        assert_eq!(actual, instrument);
        assert_eq!(raw_symbol, "m2701");
        assert_eq!(trading_day, "20261116");
        let row = make_row();
        assert!(response.send(Ok(vec![row].into())).is_ok());
    });
    let targeted = targeted.unwrap().unwrap();
    assert_eq!(targeted.venue_order_id, venue);
    assert_eq!(targeted.order_status, OrderStatus::Accepted);
    assert!(targeted.client_order_id.is_none());
    let (missing, ()) = tokio::join!(client.generate_order_status_report(&cmd), async {
        let WorkerRequest::QueryOrders { response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert!(response.send(Ok(vec![].into())).is_ok());
    });
    assert!(missing.is_err());
    // QueryAccount is a standard asynchronous command, not a mass report.
    let query = QueryAccount::new(client.trader_id, Some(client.client_id),
        account_id, uuid, ts, None, None, None);
    let mut foreign = query.clone();
    foreign.account_id = AccountId::from("CTP-OTHER");
    assert!(client.query_account(foreign).is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    client.query_account(query.clone()).unwrap();
    // The bounded worker queue cannot silently accept a second command.
    assert!(client.query_account(query.clone()).is_err());
    match requests.try_recv().unwrap() {
        WorkerRequest::QueryAccount { generation, command_id } => {
            assert_eq!(generation, 1);
            assert_eq!(command_id, uuid);
        }
        _ => panic!("unexpected worker request"),
    }
    // No installed route can account for callbacks before the first snapshot.
    let dirty = TraderSessionEvidence::for_test();
    dirty.mark_private_update_for_test();
    *client.session_evidence.lock().unwrap() = Some(dirty);
    assert!(client.generate_mass_status(None).await.is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    *client.session_evidence.lock().unwrap() = Some(TraderSessionEvidence::for_test());
    let initial_orders: Vec<OrderSnapshot> = (0..rows)
        .map(|index| OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity::default(),
            order_status: b'3' as i8,
            order_submit_status: b'3' as i8,
            exchange: Ok(if with_peer && index == 1 { CtpExchange::Shfe } else { exchange }),
            instrument: if with_peer && index == 1 { "rb2701" } else { "m2701" }.into(),
            system_id: "123".into(),
            side: Some(CtpOrderSide::Sell),
            state: Some(OrderState::Resting),
            offset: Some(Offset::Open),
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day),
            quantity: 2,
            traded,
            remaining: 2 - traded,
            price: Some(Decimal::from(3238)),
            insert_date: "20261113".into(),
            insert_time: "21:00:00".into(),
            cancel_time: String::new(),
            trading_day: "20261116".into(),
        })
        .collect();
    let (report, collected_from) = tokio::join!(client.generate_mass_status(None), async {
        let WorkerRequest::Coverage(request) = requests.recv().await.unwrap()
            else { panic!("unexpected initial mass collection") };
        assert_eq!(request.generation, 1);
        let coverage = ExecutionCoverage::for_test("20261116".into(), vec![],
            initial_orders.clone(), vec![], client.session_evidence.lock().unwrap().clone().unwrap());
        let collected_from = coverage.collected_from;
        assert!(request.response.send(Ok((coverage, None))).is_ok());
        collected_from
    });
    if !succeeds {
        assert!(report.is_err());
        return;
    }
    let report = report.unwrap().unwrap();
    assert_eq!(report.ts_init, collected_from);
    assert!(report.ts_init.as_u64() > 0);
    assert_eq!(report.account_id, account_id);
    assert_eq!(report.client_id, ClientId::from("CTP"));
    assert_eq!(report.venue, Venue::from("CTP"));
    let orders = report.order_reports();
    assert_eq!(orders.len(), rows);
    if with_peer {
        // SHFE is not a configured command route. It still belongs to
        // the account and must appear in the complete recovery report.
        assert!(orders.values().any(|order| order.instrument_id.to_string() == "rb2701-XSGE.CTP"));
        assert!(orders.values().all(|order| order.account_id == account_id));
    }
    if let Some(order) = orders.values().find(|order| order.instrument_id.to_string() == "m2701-XDCE.CTP") {
        assert_eq!(order.venue_order_id.as_str(), "m2701-XDCE.CTP:20261116:123");
        assert_eq!(order.ts_accepted.as_u64(), 1_794_574_800_000_000_000);
        assert_eq!(order.order_status, OrderStatus::Accepted);
        assert_eq!(order.order_side, Some(OrderSide::Sell));
        assert_eq!(order.filled_qty, Quantity::from(0));
        assert!(order.client_order_id.is_none());
    }
    assert!(report.fill_reports().is_empty());
    assert!(report.position_reports().is_empty());
    // The three granular report methods use standard worker collection,
    // not fake empty results for unimplemented history windows.
    let cmd_bulk = GenerateOrderStatusReports::new(uuid, ts, true, Some(instrument), None, None, None, None, None);
    let bulk_task = client.generate_order_status_reports_task(&cmd_bulk).unwrap();
    let ((), ()) = tokio::join!(bulk_task.collection, async {
        let WorkerRequest::Report { generation, query, include_cancellations: false, response } = requests.recv().await.unwrap()
            else { panic!("unexpected independent bulk order request") };
        assert_eq!(generation, 1);
        assert!(matches!(query, ReportQuery::Orders(Some((id, raw))) if id == instrument && raw == "m2701"));
        let rows = ExecutionCoverage::for_test("20261116".into(), vec![],
            vec![make_row()], vec![], TraderSessionEvidence::for_test()).orders;
        assert!(response.send(Ok(ReportBatch { rates: None, bound_at: UnixNanos::default(),
            trading_day: "20261116".into(), observed: get_atomic_clock_realtime().get_time_ns(),
            rows: ReportRows::Orders(rows),
        }.into())).is_ok());
    });
    let bulk = (bulk_task.finish)().unwrap();
    assert_eq!(bulk.len(), 1);
    assert_eq!(bulk[0].venue_order_id, venue);
    let fill_cmd = GenerateFillReports::new(uuid, ts, Some(instrument), None, None, None, None, None, None);
    let (fills, ()) = tokio::join!(client.generate_fill_reports(fill_cmd), async {
        let WorkerRequest::Report { query: ReportQuery::Trades, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent trade query") };
        assert!(response.send(Ok(ReportBatch { rates: None, bound_at: UnixNanos::default(), trading_day: "20261116".into(),
            observed: get_atomic_clock_realtime().get_time_ns(), rows: ReportRows::Trades(vec![]) }.into())).is_ok());
    });
    assert!(fills.unwrap().is_empty());
    // Runtime position reconciliation asks for both bounds. An empty
    // response proves nothing outside the observed session.
    for (start, end, covered) in [(10, 20, true), (9, 20, false), (10, 21, false)] {
        let cmd = GenerateFillReports::new(uuid, ts, Some(instrument), None,
            Some(UnixNanos::from(start as u64)), Some(UnixNanos::from(end as u64)), None, None, None);
        let (result, ()) = tokio::join!(client.generate_fill_reports(cmd), async {
            let WorkerRequest::Report { query: ReportQuery::Trades, response, .. } =
                requests.recv().await.unwrap() else { panic!("unexpected bounded trade query") };
            assert!(response.send(Ok(ReportBatch {
                rates: None, bound_at: UnixNanos::from(10_u64), trading_day: "20261116".into(),
                observed: UnixNanos::from(20_u64), rows: ReportRows::Trades(vec![]),
            }.into())).is_ok());
        });
        assert_eq!(result.is_ok(), covered);
    }
    let position_cmd = GeneratePositionStatusReports::new(uuid, ts, Some(instrument), None, None, None, None, None);
    let (positions, ()) = tokio::join!(client.generate_position_status_reports(&position_cmd), async {
        let WorkerRequest::Report { query: ReportQuery::Positions, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent position query") };
        assert!(response.send(Err(anyhow::anyhow!("native position query rejected"))).is_ok());
    });
    assert!(positions.is_err());
    let callback_health = client.session_evidence.lock().unwrap().clone().unwrap();
    assert!(client.is_connected());
    // A complete valid row is collected, then local activity occurs before
    // the Core-thread finalizer. This must fail specifically for staleness.
    let task = client.generate_order_status_report_task(&cmd).unwrap();
    let ((), ()) = tokio::join!(task.collection, async {
        let WorkerRequest::QueryOrders { response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert!(response.send(Ok(vec![make_row()].into())).is_ok());
    });
    callback_health.mark_private_update_for_test();
    let error = (task.finish)().unwrap_err();
    assert!(error.to_string().contains("evidence changed"));
    assert!(client.is_connected());
    // A new exact query after normal private activity remains possible.
    let (report, ()) = tokio::join!(client.generate_order_status_report(&cmd), async {
        let WorkerRequest::QueryOrders { response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert!(response.send(Ok(vec![make_row()].into())).is_ok());
    });
    assert_eq!(report.unwrap().unwrap().venue_order_id, venue);
    assert!(!client.has_initial_execution_evidence());
    // A private callback invalidates the restricted startup report, not
    // the standard read-only funds query.
    client.query_account(query.clone()).unwrap();
    assert!(matches!(requests.try_recv(), Ok(WorkerRequest::QueryAccount { generation: 1, .. })));
    assert!(!client.has_initial_execution_evidence());
    assert!(client.get_account().is_none()); // no account was added to this mock Core cache
    // A repeat observation may start after private activity. Activity
    // during collection invalidates the batch without removing the route.
    // A quiet account-wide query still has to include retained order IDs,
    // including the peer exchange's order with the same raw OrderSysID.
    for (interrupt, omit_order) in [(true, false), (false, true), (false, false)] {
        if omit_order && initial_orders.is_empty() {
            continue;
        }
        let mut repeated = initial_orders.clone();
        if omit_order {
            repeated.pop();
        }
        let repeat_orders = ExecutionCoverage::for_test("20261116".into(), vec![],
            repeated, vec![], TraderSessionEvidence::for_test()).orders;
        let (mass, first_request) = tokio::join!(client.generate_mass_status(None), async {
            let mut first_request = None;
            for rows in [ReportRows::Orders(repeat_orders), ReportRows::Trades(vec![]), ReportRows::Positions(vec![])] {
                let WorkerRequest::Report { response, .. } = requests.recv().await.unwrap()
                    else { panic!("unexpected repeat mass request") };
                first_request.get_or_insert_with(|| get_atomic_clock_realtime().get_time_ns());
                let changed = interrupt && matches!(rows, ReportRows::Trades(_));
                if changed { callback_health.mark_private_update_for_test(); }
                assert!(response.send(Ok(ReportBatch { rates: None, bound_at: UnixNanos::default(), trading_day: "20261116".into(),
                    observed: get_atomic_clock_realtime().get_time_ns(), rows }.into())).is_ok());
                if changed { break; }
            }
            first_request.unwrap()
        });
        if interrupt {
            assert!(mass.unwrap_err().to_string().contains("evidence changed"));
        } else if omit_order {
            assert!(mass.unwrap_err().to_string().contains("CTP repeat mass omits a retained native order"));
        } else {
            let mass = mass.unwrap().unwrap();
            assert!(mass.ts_init <= first_request && mass.ts_init.as_u64() > 0);
            assert_eq!(mass.order_reports().len(), initial_orders.len());
        }
        assert!(client.execution_routes.is_active(1));
    }
    // A collected targeted order report also expires across generations,
    // independently of whether the old transport's invalidation has arrived.
    let task = client.generate_order_status_report_task(&cmd).unwrap();
    let ((), ()) = tokio::join!(task.collection, async {
        let WorkerRequest::QueryOrders { generation, response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert_eq!(generation, 1);
        assert!(response.send(Ok(vec![make_row()].into())).is_ok());
    });
    // A route fault is visible before the native worker has cleared the
    // generation. Keep the transport and revision unchanged in this mock.
    let targeted = client.generate_order_status_report_task(&cmd).unwrap();
    let ((), ()) = tokio::join!(targeted.collection, async {
        let WorkerRequest::QueryOrders { response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert!(response.send(Ok(vec![make_row()].into())).is_ok());
    });
    let projection_ran = Rc::new(std::cell::Cell::new(false));
    let flag = Rc::clone(&projection_ran);
    let independent = client.prepare_report_task(ReportQuery::Positions, move |_, _, _| {
        flag.set(true);
        Ok(())
    }).unwrap();
    let ((), ()) = tokio::join!(independent.collection, async {
        let WorkerRequest::Report { query: ReportQuery::Positions, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent position query") };
        assert!(response.send(Ok(ReportBatch {
            rates: None, bound_at: UnixNanos::default(), trading_day: "20261116".into(),
            observed: get_atomic_clock_realtime().get_time_ns(), rows: ReportRows::Positions(vec![]),
        }.into())).is_ok());
    });
    // Faulting during projection must also prevent publication of its result.
    let routes = Arc::clone(&client.execution_routes);
    let during_projection = client.prepare_report_task(ReportQuery::Positions, move |_, _, _| {
        routes.record_fault(1, "conflicting Core attribution".into());
        Ok(())
    }).unwrap();
    let ((), ()) = tokio::join!(during_projection.collection, async {
        let WorkerRequest::Report { query: ReportQuery::Positions, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent position query") };
        assert!(response.send(Ok(ReportBatch {
            rates: None, bound_at: UnixNanos::default(), trading_day: "20261116".into(),
            observed: get_atomic_clock_realtime().get_time_ns(), rows: ReportRows::Positions(vec![]),
        }.into())).is_ok());
    });
    let revision = callback_health.activity_revision();
    assert!((during_projection.finish)().unwrap_err().to_string().contains("route invalidated"));
    assert!(callback_health.is_transport_valid());
    assert_eq!(callback_health.activity_revision(), revision);
    assert_eq!(client.generation.load(Ordering::Acquire), 1);
    assert!((targeted.finish)().unwrap_err().to_string().contains("route invalidated"));
    assert!((independent.finish)().unwrap_err().to_string().contains("route invalidated"));
    assert!(!projection_ran.get());
    assert!(client.generate_order_status_report_task(&cmd).is_none());
    assert!(client.generate_position_status_reports_task(&position_cmd).is_none());

    client.generation.store(2, Ordering::Release);
    assert!((task.finish)().is_err());
    callback_health.invalidate_for_test();
    assert!(client.query_account(query).is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
}


#[cfg(unix)]
mod native_protocol;
#[cfg(unix)]
mod standard_execution;

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires compiled isolated local Trader SDK fixture"]
async fn native_trader_lifecycle_generation() -> Result<()> {
    use std::path::PathBuf;
    use nautilus_common::{live::runner::set_system_event_sender,
        messages::{ExecutionEvent, SystemEvent, system::SocketState}};
    use nautilus_model::types::Money;
    use crate::config::CtpAuthentication;

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "Isolated fixture required");
    let disconnect = PathBuf::from(std::env::var("CTP_FIXTURE_DISCONNECT_FILE")?);
    let phase = PathBuf::from(std::env::var("CTP_FIXTURE_LIFECYCLE_PHASE_FILE")?);
    ensure!(!disconnect.exists() && !phase.exists(), "Fixture trigger files must start absent");
    let expected_day = if std::env::var_os("CTP_FIXTURE_LIFECYCLE_NEXT_DAY").is_some() { "20261202" } else { "20261201" };
    let idle_account = std::env::var_os("CTP_FIXTURE_IDLE_ACCOUNT_FILE").map(PathBuf::from);
    ensure!(idle_account.as_ref().is_none_or(|path| !path.exists()), "Idle account marker must start absent");
    let (system_tx, mut systems) = tokio::sync::mpsc::unbounded_channel::<SystemEvent>();
    set_system_event_sender(system_tx);
    let (exec_tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
    let config = CtpExecutionClientConfig {
        trader: CtpTraderConfig {
            front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
            credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
            authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
        },
        exchanges: vec![CtpExchange::Shfe], account_id: AccountId::from("CTP-TEST"),
        investor_id: "investor".into(), native_account_id: "funds".into(),
        connect_timeout: Duration::from_secs(20), rate_instruments: vec![],
        close_priority: None,
        account_refresh_interval: idle_account.as_ref().map(|_| Duration::from_secs(3)),
    };
    let cache = Rc::new(RefCell::new(Cache::default()));
    let trader = nautilus_common::msgbus::get_message_bus().borrow().trader_id;
    let client_id = ClientId::from("CTP");
    let mut client = CtpExecutionClient::new(trader, client_id, CacheView::new(cache.clone()), config)?;
    client.emitter.set_sender(exec_tx);

    async fn socket(rx: &mut tokio::sync::mpsc::UnboundedReceiver<SystemEvent>, expected: SocketState) -> Result<()> {
        let SystemEvent::SocketState(change) = tokio::time::timeout(Duration::from_secs(25), rx.recv())
            .await?.context("Fixture system channel ended")?;
        assert_eq!(change.endpoint.as_str(), "ctp-trader-front");
        assert_eq!(change.state, expected);
        Ok(())
    }
    async fn account(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ExecutionEvent>,
        day: &str, funds: Money) -> Result<AccountAny> {
        let ExecutionEvent::Account(state) = tokio::time::timeout(Duration::from_secs(25), rx.recv())
            .await?.context("Fixture execution channel ended")? else {
                anyhow::bail!("Expected authoritative AccountState, not a stale execution event");
            };
        assert!(state.is_reported);
        assert_eq!(state.balances[0].total, funds);
        assert_eq!(state.info.as_ref().unwrap().get("ctp_account").unwrap()["trading_day"], day);
        Ok(state.into())
    }
    if let Ok(scenario) = std::env::var("CTP_FIXTURE_EXPLICIT_RECONCILIATION") {
        use nautilus_common::clock::VirtualClock;
        use nautilus_execution::engine::ExecutionEngine;

        let instrument = commands::tests::contract();
        let id = instrument.id();
        let venue = native_facts::order_id(id, "20261201", "42")?;
        cache.borrow_mut().add_instrument(instrument)?;
        let generation = Arc::clone(&client.generation);
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let mut engine = ExecutionEngine::new(clock, cache.clone(), None);
        engine.register_client(Box::new(client))?;
        engine.connect().await?;
        socket(&mut systems, SocketState::Connected).await?;
        account(&mut events, "20261201", Money::from("1000000 CNY")).await?;
        let first = generation.load(Ordering::Acquire);
        let initial = engine.generate_mass_status(&client_id, None).await?.context("Missing initial mass")?;
        engine.reconcile_execution_mass_status(&initial);
        let owner = *cache.borrow().client_order_id(&venue).context("Missing external order")?;
        assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Accepted);

        std::fs::write(&disconnect, b"disconnect active route")?;
        socket(&mut systems, SocketState::Disconnected).await?;
        assert!(engine.check_disconnected());
        assert!(engine.generate_mass_status(&client_id, None).await.is_err());
        assert!(engine.disconnect().await.is_err(), "active loss must reach the host");
        assert!(events.try_recv().is_err() && systems.try_recv().is_err());
        std::fs::write(&phase, b"venue changed the order during the gap")?;
        engine.connect().await?;
        socket(&mut systems, SocketState::Connected).await?;
        let current = account(&mut events, "20261201", Money::from("1000001 CNY")).await?;
        cache.borrow_mut().add_account(current)?;
        let second = generation.load(Ordering::Acquire);
        assert!(second > first);
        if scenario != "explicit" {
            use nautilus_core::UUID4;
            use nautilus_model::{
                enums::{LiquiditySide, OrderType}, events::{OrderEventAny, OrderFilled},
                identifiers::TradeId, types::Price,
            };
            let (qty, status) = match scenario.as_str() {
                "partial" => (Quantity::from(1), OrderStatus::PartiallyFilled),
                "full" => (Quantity::from(2), OrderStatus::Filled),
                _ => bail!("Unexpected lifecycle scenario"),
            };
            let adapter = engine.get_client(&client_id).context("Missing registered client")?;
            let now = get_atomic_clock_realtime().get_time_ns();
            let orders = adapter.generate_order_status_reports(&GenerateOrderStatusReports::new(
                UUID4::new(), now, false, Some(id), None, None, None, None, None,
            )).await?;
            assert_eq!(orders.len(), 1);
            let row = &orders[0];
            assert_eq!((row.client_order_id, row.venue_order_id), (Some(owner), venue));
            assert_eq!((row.order_status, row.quantity, row.filled_qty), (status, Quantity::from(2), qty));
            let positions = adapter.generate_position_status_reports(&GeneratePositionStatusReports::new(
                UUID4::new(), now, Some(id), None, None, None, None, None,
            )).await?;
            assert_eq!(positions.len(), 1);
            assert_eq!(positions[0].instrument_id, id);
            assert_eq!(positions[0].position_side, nautilus_model::enums::PositionSide::Long);
            assert_eq!(positions[0].quantity, qty);
            let error = adapter.generate_fill_reports(GenerateFillReports::new(
                UUID4::new(), now, Some(id), Some(venue), None, None, None, None, None,
            )).await.unwrap_err();
            assert!(format!("{error:#}").contains("no proven original commission"), "{error:#}");
            engine.reconcile_order_status_report(row);
            let error = engine.generate_mass_status(&client_id, None).await.unwrap_err();
            assert!(format!("{error:#}").contains("no proven original commission"), "{error:#}");
            let strategy = {
                let cache = cache.borrow();
                let order = cache.order(&owner).unwrap();
                assert_eq!(order.status(), OrderStatus::Accepted);
                assert!(order.filled_qty().is_zero() && order.trade_ids().is_empty());
                assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
                order.strategy_id()
            };

            // Separate control: an independently booked Core event with original
            // fee and CTP metadata. Native trade history alone cannot supply it.
            let at = native_facts::event_time("20261201", "09:00:01")?;
            let trade = TradeId::new_checked(format!("{id}:20261201:75"))?;
            let fee = Money::from("2 CNY");
            let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), "20261201".into())]
                .into_iter().collect();
            engine.process(&OrderEventAny::Filled(OrderFilled::new(
                trader, strategy, id, owner, venue, AccountId::from("CTP-TEST"), trade,
                OrderSide::Buy, OrderType::Limit, qty, Price::from("3100"), Currency::CNY(),
                LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, true, None, Some(fee), Some(info), None,
            )));
            let check = || {
                let cache = cache.borrow();
                let order = cache.order(&owner).unwrap();
                assert_eq!(order.status(), status);
                assert_eq!(order.filled_qty(), qty);
                assert_eq!(order.trade_ids().len(), 1);
                assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
                let positions = cache.positions_open_refs(None, None, None, None, None);
                assert_eq!(positions.len(), 1);
                let position = &positions[0];
                assert_eq!(position.quantity, qty);
                assert_eq!(position.side, nautilus_model::enums::PositionSide::Long);
                assert_eq!(position.events.len(), 1);
                assert_eq!(position.events[0].trade_id, trade);
                (order.events().len(), position.id, position.realized_pnl)
            };
            let before = check();
            for _ in 0..2 {
                let mass = engine.generate_mass_status(&client_id, None).await?.context("Missing covered mass")?;
                assert_eq!(mass.order_reports()[&venue].order_status, status);
                assert_eq!(mass.order_reports()[&venue].filled_qty, qty);
                assert_eq!(mass.position_reports()[&id][0].quantity, qty);
                let fills = mass.fill_reports();
                assert_eq!(fills[&venue].len(), 1);
                let fill = &fills[&venue][0];
                assert_eq!((fill.trade_id, fill.last_qty, fill.commission), (trade, qty, fee));
                engine.reconcile_execution_mass_status(&mass);
                assert_eq!(check(), before);
                engine.reconcile_fill_report(fill);
                assert_eq!(check(), before);
                assert_eq!(generation.load(Ordering::Acquire), second);
            }
            println!("{scenario} gap fee gate and covered replay: PASS");
        } else {
            for expected in [OrderStatus::Accepted, OrderStatus::Canceled] {
                let start = get_atomic_clock_realtime().get_time_ns();
                let mass = engine.generate_mass_status(&client_id, None).await?.context("Missing new mass")?;
                assert!(mass.ts_init >= start);
                assert_eq!(mass.order_reports().len(), 1);
                let row = &mass.order_reports()[&venue];
                assert_eq!(row.client_order_id, Some(owner));
                assert_eq!(row.order_status, OrderStatus::Canceled);
                assert!(mass.ts_init <= row.ts_init);
                assert!(mass.fill_reports().is_empty() && mass.position_reports().is_empty());
                assert_eq!(cache.borrow().order(&owner).unwrap().status(), expected);
                engine.reconcile_execution_mass_status(&mass);
                assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Canceled);
                assert_eq!(cache.borrow().orders_refs(None, None, None, None, None).len(), 1);
                assert_eq!(cache.borrow().order(&owner).unwrap().events().into_iter()
                    .filter(|event| matches!(event, nautilus_model::events::OrderEventAny::Canceled(_))).count(), 1);
                assert_eq!(generation.load(Ordering::Acquire), second);
            }
        }
        engine.disconnect().await?;
        socket(&mut systems, SocketState::Disconnected).await?;
        assert!(events.try_recv().is_err() && systems.try_recv().is_err());
        println!("explicit Core reconciliation after active disconnect: PASS");
        return Ok(());
    }
    client.connect().await?;
    socket(&mut systems, SocketState::Connected).await?;
    account(&mut events, "20261201", Money::from("1000000 CNY")).await?;
    assert!(client.is_connected());
    let first = client.generation.load(Ordering::Acquire);
    let prior_health = client.session_evidence.lock().unwrap().clone().unwrap();
    client.connect().await?;
    assert_eq!(client.generation.load(Ordering::Acquire), first);

    let task = client.prepare_report_task(ReportQuery::Positions, |batch, _, _| Ok(batch))?;
    task.collection.await;
    std::fs::write(&phase, b"new account observation")?;
    std::fs::write(&disconnect, b"disconnect first native handle")?;
    socket(&mut systems, SocketState::Disconnected).await?;
    assert!(!client.is_connected());
    assert!(client.connect().await.is_err(), "retained queue must not certify connectivity");
    socket(&mut systems, SocketState::Connected).await?;
    account(&mut events, expected_day, Money::from("1000001 CNY")).await?;
    let second = client.generation.load(Ordering::Acquire);
    assert!(second > first && client.is_connected());
    assert!(!prior_health.is_transport_valid());
    assert!((task.finish)().is_err(), "stale Core continuation must fail");
    // A later batch of an old mass must not be admitted to the new native
    // generation, even when both sessions belong to the same trading day.
    assert!(client.collect_mass_report_batch(first, ReportQuery::Trades).await.is_err());
    assert!(client.collect_mass_report_batch(0, ReportQuery::Positions).await.is_err());
    assert!(!client.execution_routes.is_active(second), "account bootstrap is not execution recovery");

    let mass = client.generate_mass_status(None).await?.context("Missing fresh startup mass")?;
    assert!(mass.order_reports().is_empty());
    assert!(mass.fill_reports().is_empty());
    assert!(mass.position_reports().is_empty());
    assert!(client.execution_routes.is_active(second));
    let repeated = client.generate_mass_status(None).await?.context("Missing repeat status")?;
    assert!(repeated.ts_init >= mass.ts_init);
    assert!(client.execution_routes.is_active(second));
    assert_eq!(client.generation.load(Ordering::Acquire), second);

    if let Some(marker) = idle_account {
        let session_evidence = client.session_evidence.lock().unwrap().clone().unwrap();
        let revision = session_evidence.activity_revision();
        std::fs::write(&marker, b"new funds without order or trade activity")?;
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let ExecutionEvent::Account(state) = events.recv().await.context("Missing idle account report")? else {
                    anyhow::bail!("Unexpected execution event during idle account observation");
                };
                assert!(state.is_reported);
                assert_eq!(state.info.as_ref().unwrap().get("ctp_account").unwrap()["trading_day"], expected_day);
                if state.balances[0].total == Money::from("1000002 CNY") {
                    assert_eq!(state.balances[0].free, Money::from("1000002 CNY"));
                    break;
                }
                assert_eq!(state.balances[0].total, Money::from("1000001 CNY"));
            }
            Ok::<_, anyhow::Error>(())
        }).await??;
        assert_eq!(client.generation.load(Ordering::Acquire), second);
        assert_eq!(session_evidence.activity_revision(), revision);
        println!("native Trader idle account observation: PASS");
    }
    std::fs::write(&disconnect, b"disconnect activated native handle")?;
    socket(&mut systems, SocketState::Disconnected).await?;
    assert!(!client.is_connected());
    assert!(client.disconnect().await.is_err(), "active execution loss must reach the owner");
    assert!(client.native_slot.ensure_idle().is_ok());
    assert!(client.session_evidence.lock().unwrap().is_none());
    assert!(events.try_recv().is_err(), "old handle's release callbacks must not reach Core");
    assert!(systems.try_recv().is_err());
    println!("native Trader lifecycle generation {expected_day}: PASS");
    Ok(())
}

// Native report task cancellation is not native request cancellation.
// Keep this separate from the LiveNode stop tests: the public task
// contract is exercised directly, with a deterministic SDK completion
// marker rather than timing an undocumented Core log or adding a hook.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires compiled isolated local Trader SDK fixture"]
async fn native_report_timeout_continuity() -> Result<()> {
    use std::path::PathBuf;
    use nautilus_common::{live::runner::set_system_event_sender,
        messages::{ExecutionEvent, SystemEvent, system::SocketState}};
    use crate::config::CtpAuthentication;

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "Isolated fixture required");
    let scenario = std::env::var("CTP_FIXTURE_REPORT_CONTINUITY")?;
    ensure!(matches!(scenario.as_str(), "late-completion" | "native-timeout"), "Unknown report continuity scenario");
    let marker = PathBuf::from(std::env::var("CTP_FIXTURE_RUNTIME_ORDER_FILE")?);
    let finish_marker = marker.with_extension("finish");
    ensure!(!marker.exists() && !finish_marker.exists(), "Report fixture markers must start absent");
    let (system_tx, mut systems) = mpsc::unbounded_channel::<SystemEvent>();
    set_system_event_sender(system_tx);
    let (exec_tx, mut events) = mpsc::unbounded_channel::<ExecutionEvent>();
    let cache = Rc::new(RefCell::new(Cache::default()));
    let instrument = commands::tests::contract();
    let id = instrument.id();
    cache.borrow_mut().add_instrument(instrument)?;
    let trader = nautilus_common::msgbus::get_message_bus().borrow().trader_id;
    let mut client = CtpExecutionClient::new(trader, ClientId::from("CTP"), CacheView::new(cache.clone()),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
                authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
            },
            exchanges: vec![CtpExchange::Shfe], account_id: AccountId::from("CTP-TEST"),
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(12), rate_instruments: vec![], close_priority: None, account_refresh_interval: None,
        })?;
    client.emitter.set_sender(exec_tx);
    client.connect().await?;
    let SystemEvent::SocketState(connected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
        .await?.context("Missing connected event")?;
    assert_eq!(connected.state, SocketState::Connected);
    let ExecutionEvent::Account(account) = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await?.context("Missing reported account")? else { bail!("Expected account event"); };
    assert!(account.is_reported);
    let generation = client.generation.load(Ordering::Acquire);
    assert_ne!(generation, 0);
    let mass = client.generate_mass_status(None).await?.context("Missing initial mass")?;
    assert!(mass.order_reports().is_empty() && mass.fill_reports().is_empty() && mass.position_reports().is_empty());
    assert!(client.execution_routes.is_active(generation));
    let command = || GenerateOrderStatusReports::new(nautilus_core::UUID4::new(),
        get_atomic_clock_realtime().get_time_ns(), true, Some(id), None, None, None, None, None);
    let task = client.generate_order_status_reports_task(&command()).context("Missing report task")?;
    let mut collection = task.collection;
    // Prove the native request was accepted before canceling its caller.
    tokio::select! {
        _ = &mut collection => bail!("Report unexpectedly completed before native marker"),
        result = tokio::time::timeout(Duration::from_secs(5), async {
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            while !marker.is_file() { tick.tick().await; }
        }) => result?,
    }
    if scenario == "late-completion" {
        // A consumer deadline abandons collection and its continuation.
        // Do not invalidate or cancel the native worker's accepted query.
        assert!(tokio::time::timeout(Duration::from_millis(100), collection).await.is_err());
        let error = (task.finish)().unwrap_err();
        assert!(format!("{error:#}").contains("report collection stopped without a result"), "{error:#}");
        assert!(client.is_connected());
        assert_eq!(client.generation.load(Ordering::Acquire), generation);
        println!("Consumer report collection canceled with native query pending");
        std::fs::write(&finish_marker, b"complete original query")?;
        // The next report is collected through the same worker and
        // generation. Its SDK call emits the old request ID again first.
        let rows = tokio::time::timeout(Duration::from_secs(10),
            client.generate_order_status_reports(&command())).await??;
        assert_eq!(rows.len(), 1, "Old response must not enter fresh result");
        assert_eq!(rows[0].venue_order_id, native_facts::order_id(id, "20261201", "43")?);
        assert_eq!(rows[0].order_status, OrderStatus::Accepted);
        assert!(client.is_connected() && client.execution_routes.is_active(generation));
        assert_eq!(client.generation.load(Ordering::Acquire), generation);
        assert!(events.try_recv().is_err(), "Report query must not publish an execution event");
        assert!(systems.try_recv().is_err(), "No second transport lifecycle");
        client.disconnect().await?;
        let SystemEvent::SocketState(disconnected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
            .await?.context("Missing clean disconnect event")?;
        assert_eq!(disconnected.state, SocketState::Disconnected);
    } else {
        // In contrast, an accepted SDK query with no terminal response
        // exceeds its own deadline. QueryGuard invalidates the generation.
        tokio::time::timeout(Duration::from_secs(20), collection).await?;
        let error = (task.finish)().unwrap_err();
        assert!(format!("{error:#}").contains("CTP independent report query timed out"), "{error:#}");
        let SystemEvent::SocketState(disconnected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
            .await?.context("Missing invalidated transport event")?;
        assert_eq!(disconnected.state, SocketState::Disconnected);
        assert!(!client.is_connected());
        assert_eq!(client.generation.load(Ordering::Acquire), 0);
        assert!(client.generate_order_status_reports(&command()).await.is_err());
        assert!(client.disconnect().await.is_err(), "Native timeout must reach the owner");
    }
    assert!(client.native_slot.ensure_idle().is_ok());
    assert!(client.session_evidence.lock().unwrap().is_none());
    assert!(cache.borrow().orders_refs(None, None, None, None, None).is_empty(),
        "Collection must not apply Core events");
    assert!(events.try_recv().is_err() && systems.try_recv().is_err());
    println!("native report timeout continuity: {scenario} PASS");
    Ok(())
}

// Collect a genuine native receipt, hold its Core-thread continuation,
// then apply a newer private fill through Nautilus's standard consumer.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires compiled isolated local Trader SDK fixture"]
async fn native_report_receipt_private_fill() -> Result<()> {
    use std::path::PathBuf;
    use nautilus_common::{clock::VirtualClock, live::runner::set_system_event_sender,
        messages::{ExecutionEvent, ExecutionReport, SystemEvent, system::SocketState}};
    use nautilus_execution::engine::ExecutionEngine;
    use nautilus_model::types::Money;
    use crate::config::CtpAuthentication;

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "Isolated fixture required");
    ensure!(std::env::var_os("CTP_FIXTURE_RECEIPT_FILL").is_some(), "Receipt fixture required");
    let marker = PathBuf::from(std::env::var("CTP_FIXTURE_RUNTIME_ORDER_FILE")?);
    ensure!(!marker.exists(), "Receipt marker must start absent");
    let day = std::env::var("CTP_FIXTURE_LOGIN_DAY")?;
    let (system_tx, mut systems) = mpsc::unbounded_channel::<SystemEvent>();
    set_system_event_sender(system_tx);
    let (exec_tx, mut events) = mpsc::unbounded_channel::<ExecutionEvent>();
    let cache = Rc::new(RefCell::new(Cache::default()));
    let instrument = commands::tests::contract();
    let id = instrument.id();
    cache.borrow_mut().add_instrument(instrument)?;
    let trader = nautilus_common::msgbus::get_message_bus().borrow().trader_id;
    let client_id = ClientId::from("CTP");
    let account_id = AccountId::from("CTP-TEST");
    let mut client = CtpExecutionClient::new(trader, client_id, CacheView::new(cache.clone()),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
                authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
            },
            exchanges: vec![CtpExchange::Shfe], account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(20), rate_instruments: vec![id], close_priority: None, account_refresh_interval: None,
        })?;
    client.emitter.set_sender(exec_tx);
    let generation = Arc::clone(&client.generation);
    // connect installs a fresh ExecutionRoutes Arc for its native worker.
    // Capture that generation's route, not the pre-connect empty route.
    client.connect().await?;
    let routes = Arc::clone(&client.execution_routes);
    let mut engine = ExecutionEngine::new(Rc::new(RefCell::new(VirtualClock::new())), cache.clone(), None);
    engine.register_client(Box::new(client))?;
    assert!(engine.check_connected());
    let SystemEvent::SocketState(connected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
        .await?.context("Missing connected event")?;
    assert_eq!(connected.state, SocketState::Connected);
    let ExecutionEvent::Account(account) = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await?.context("Missing reported account")? else { bail!("Expected account event"); };
    assert!(account.is_reported);
    cache.borrow_mut().add_account(account.into())?;
    let epoch = generation.load(Ordering::Acquire);
    assert_ne!(epoch, 0);
    assert!(!routes.healthy_active(epoch)?, "Account connection is not initial reconciliation");
    let venue = native_facts::order_id(id, &day, "43")?;
    let mass = engine.generate_mass_status(&client_id, None).await?.context("Missing initial mass")?;
    assert_eq!(mass.order_reports().len(), 1);
    assert_eq!(mass.order_reports()[&venue].order_status, OrderStatus::Accepted);
    assert!(mass.fill_reports().is_empty() && mass.position_reports().is_empty());
    assert!(routes.healthy_active(epoch)?, "Initial mass must install the connected generation's route");
    engine.reconcile_execution_mass_status(&mass);
    let owner = *cache.borrow().client_order_id(&venue).context("Missing Core order")?;
    assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Accepted);
    let command = || GenerateOrderStatusReports::new(nautilus_core::UUID4::new(),
        get_atomic_clock_realtime().get_time_ns(), false, Some(id), None, None, None, None, None);
    let task = engine.get_client(&client_id).context("Missing client")?
        .generate_order_status_reports_task(&command()).context("Missing report task")?;
    tokio::time::timeout(Duration::from_secs(10), task.collection).await?;
    // The SDK is not allowed to emit the private fill until collection
    // has completed. Neither the receipt nor the fill has been applied.
    assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Accepted);
    println!("Core continuation held after native collection");
    std::fs::write(&marker, b"deliver newer private fill")?;
    let fee = Money::from_decimal_exact("3.1062".parse()?, Currency::CNY())?;
    let trade = nautilus_model::identifiers::TradeId::new_checked(format!("{id}:{day}:73"))?;
    let mut seen = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.context("Missing private execution event")?;
            match event {
                ExecutionEvent::Report(ExecutionReport::Fill(fill)) => {
                    ensure!(seen.is_none(), "Duplicate private fill enqueued");
                    assert_eq!((fill.venue_order_id, fill.trade_id, fill.commission, fill.last_qty),
                        (venue, trade, fee, Quantity::from(1)));
                    engine.reconcile_execution_report(&ExecutionReport::Fill(fill.clone()));
                    seen = Some(fill);
                }
                ExecutionEvent::Report(ExecutionReport::Order(order)) => {
                    assert_eq!(order.venue_order_id, venue);
                    assert_eq!(order.order_status, OrderStatus::Filled);
                    ensure!(seen.is_some(), "Terminal order preceded the private fill");
                    engine.reconcile_execution_report(&ExecutionReport::Order(order));
                    break;
                }
                ExecutionEvent::Account(state) => {
                    assert!(state.is_reported);
                    assert_eq!(state.account_id, account_id);
                }
                _ => bail!("Unexpected event before terminal private order"),
            }
        }
        Ok::<(), anyhow::Error>(())
    }).await??;
    let error = (task.finish)().unwrap_err();
    assert!(format!("{error:#}").contains("CTP independent report query evidence changed"), "{error:#}");
    println!("Collected receipt rejected after private fill application");
    let check = || {
        let cache = cache.borrow();
        let order = cache.order(&owner).unwrap();
        assert_eq!(order.status(), OrderStatus::Filled);
        assert_eq!(order.filled_qty(), Quantity::from(1));
        assert_eq!(order.trade_ids(), vec![&trade]);
        assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
        let positions = cache.positions_open_refs(None, None, None, None, None);
        assert_eq!(positions.len(), 1);
        let position = &positions[0];
        assert_eq!(position.quantity, Quantity::from(1));
        assert_eq!(position.side, nautilus_model::enums::PositionSide::Long);
        assert_eq!(position.events.len(), 1);
        assert_eq!(position.events[0].trade_id, trade);
        assert_eq!(position.commissions(), vec![fee]);
        (order.events().len(), position.id, position.realized_pnl)
    };
    let before = check();
    // A fresh report is permitted on the same route. Replay the accepted
    // fill through Core as an additional independent idempotence check.
    let rows = engine.get_client(&client_id).context("Missing client")?
        .generate_order_status_reports(&command()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].venue_order_id, venue);
    assert_eq!(rows[0].order_status, OrderStatus::Filled);
    engine.reconcile_order_status_report(&rows[0]);
    let fill = seen.context("Missing private fill")?;
    engine.reconcile_fill_report(fill.as_ref());
    assert_eq!(check(), before);
    assert_eq!(generation.load(Ordering::Acquire), epoch);
    assert!(routes.healthy_active(epoch)?, "Current route must remain active and healthy");
    assert!(engine.check_connected());
    assert!(systems.try_recv().is_err());
    engine.disconnect().await?;
    let SystemEvent::SocketState(disconnected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
        .await?.context("Missing clean disconnect")?;
    assert_eq!(disconnected.state, SocketState::Disconnected);
    // Activity-driven account refresh is allowed, not another fill.
    while let Ok(event) = events.try_recv() {
        assert!(matches!(event, ExecutionEvent::Account(_)));
    }
    assert!(systems.try_recv().is_err());
    println!("native report receipt private fill: PASS");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires isolated Trader SDK fixture"]
async fn native_canceled_fill_query_recovery() -> Result<()> {
    use std::path::PathBuf;

    use nautilus_common::{clock::VirtualClock, live::runner::set_system_event_sender,
        messages::{ExecutionEvent, ExecutionReport, SystemEvent, system::SocketState}};
    use nautilus_core::UUID4;
    use nautilus_execution::engine::ExecutionEngine;
    use nautilus_model::{
        enums::{PositionSide, TimeInForce},
        events::{OrderAccepted, OrderCanceled, OrderEventAny, OrderSubmitted},
        identifiers::{StrategyId, TradeId},
        orders::{LimitOrder, OrderAny},
        types::{Money, Price},
    };
    use crate::config::CtpAuthentication;

    let library = PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so"),
        "Isolated fixture required");
    let case = std::env::var("CTP_FIXTURE_RUNTIME_CANCELED_FILL")?;
    let expected_error = match case.as_str() {
        "partial" | "full" | "queued-valid" => None,
        "missing-fee" => Some("no proven original commission"),
        "trade-after-cancel" | "queued-after-cancel" => Some("CTP queried trade timestamp follows retained cancellation"),
        "over-cancel-quantity" | "queued-over-cancel-quantity" => Some("CTP queried trades exceed retained cancellation quantity"),
        _ => bail!("Unexpected runtime canceled fill fixture {case}"),
    };
    let queued_cancel = case.starts_with("queued-");
    let day = std::env::var("CTP_FIXTURE_LOGIN_DAY")?;
    let (system_tx, mut systems) = mpsc::unbounded_channel::<SystemEvent>();
    set_system_event_sender(system_tx);
    let (exec_tx, mut events) = mpsc::unbounded_channel::<ExecutionEvent>();
    let cache = Rc::new(RefCell::new(Cache::default()));
    let instrument = commands::tests::contract();
    let id = instrument.id();
    let trader = nautilus_common::msgbus::get_message_bus().borrow().trader_id;
    let strategy = StrategyId::from("FIXTURE-001");
    let client_id = ClientId::from("CTP");
    let account_id = AccountId::from("CTP-TEST");
    let owner = ClientOrderId::from("O-CANCELED-QUERY");
    let venue = native_facts::order_id(id, &day, "123")?;
    let at = native_facts::event_time(&day, "00:00:00")?;
    let quantity = Quantity::from(if case == "full" { 1 } else { 2 });
    let mut order = OrderAny::Limit(LimitOrder::new(
        trader, strategy, id, owner, OrderSide::Buy, quantity, Price::from("3100"),
        TimeInForce::Day, None, false, false, false, None, None, None, None, None,
        None, None, None, None, None, Some(vec!["ctp.offset=OPEN".into()]), UUID4::new(), at,
    ));
    order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
        trader, strategy, id, owner, account_id, UUID4::new(), at, at, None,
    )))?;
    order.apply(OrderEventAny::Accepted(OrderAccepted::new(
        trader, strategy, id, owner, venue, account_id, UUID4::new(), at, at, false, None,
    )))?;
    if !queued_cancel {
        order.apply(OrderEventAny::Canceled(OrderCanceled::new(
            trader, strategy, id, owner, UUID4::new(), at, at, false, Some(venue), Some(account_id), None, None,
        )))?;
    }
    {
        let mut cache = cache.borrow_mut();
        cache.add_instrument(instrument)?;
        cache.add_order(order, None, Some(client_id), false)?;
        cache.build_index();
    }
    let mut client = CtpExecutionClient::new(trader, client_id, CacheView::new(cache.clone()),
        CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig { library, addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                credentials: CtpCredentials { broker_id: "0000".into(), user_id: "fixture".into(), password: "fixture".into() },
                authentication: Some(CtpAuthentication { app_id: "fixture".into(), auth_code: "fixture".into() }),
            },
            exchanges: vec![CtpExchange::Shfe], account_id,
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(20),
            rate_instruments: if case == "missing-fee" { vec![] } else { vec![id] },
            close_priority: None,
            account_refresh_interval: None,
        })?;
    client.emitter.set_sender(exec_tx);
    client.connect().await?;
    let mut engine = ExecutionEngine::new(Rc::new(RefCell::new(VirtualClock::new())), cache.clone(), None);
    engine.register_client(Box::new(client))?;
    let SystemEvent::SocketState(connected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
        .await?.context("Missing connected event")?;
    assert_eq!(connected.state, SocketState::Connected);
    let ExecutionEvent::Account(account) = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await?.context("Missing reported account")? else { bail!("Expected account event"); };
    cache.borrow_mut().add_account(account.into())?;
    let query_start = get_atomic_clock_realtime().get_time_ns();
    let mass = engine.generate_mass_status(&client_id, None).await?.context("Missing initial mass")?;
    assert!(mass.fill_reports().is_empty() && mass.position_reports().is_empty());
    assert_eq!(mass.order_reports().contains_key(&venue),
        queued_cancel || matches!(case.as_str(), "trade-after-cancel" | "over-cancel-quantity"));
    engine.reconcile_execution_mass_status(&mass);
    let assert_unfilled = || {
        let cache = cache.borrow();
        let order = cache.order(&owner).unwrap();
        assert_eq!(order.status(), if queued_cancel { OrderStatus::Accepted } else { OrderStatus::Canceled });
        assert!(order.filled_qty().is_zero() && order.trade_ids().is_empty());
        assert!(cache.positions_open_refs(None, None, None, None, None).is_empty());
    };
    assert_unfilled();
    let queued_report = if queued_cancel {
        let marker = PathBuf::from(std::env::var("CTP_FIXTURE_QUERY_CANCEL_NOTICE")?);
        ensure!(!marker.exists(), "Private cancellation marker must start absent");
        std::fs::write(marker, b"deliver the private cancellation")?;
        let order = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await.context("Missing private cancellation report")? {
                    ExecutionEvent::Report(ExecutionReport::Order(order)) => return Ok(order),
                    ExecutionEvent::Account(state) => assert_eq!(state.account_id, account_id),
                    _ => bail!("Unexpected event while waiting for private cancellation"),
                }
            }
        }).await??;
        assert_eq!((order.venue_order_id, order.client_order_id, order.order_status),
            (venue, Some(owner), OrderStatus::Canceled));
        assert_eq!(order.filled_qty, Quantity::from(if case == "queued-over-cancel-quantity" { 0 } else { 1 }));
        assert_unfilled();
        Some(order)
    } else { None };
    let query = |engine: &ExecutionEngine| {
        let end = get_atomic_clock_realtime().get_time_ns();
        let command = GenerateFillReports::new(UUID4::new(), end,
            Some(id), None, Some(query_start), Some(end), None, None, None);
        let task = engine.get_client(&client_id).context("Missing client").and_then(|client|
            client.generate_fill_reports_task(&command).context("Missing fill report task"));
        async move {
            let task = task?;
            tokio::time::timeout(Duration::from_secs(10), task.collection).await?;
            (task.finish)()
        }
    };
    let result = query(&engine).await;
    assert_unfilled();
    if let Some(expected_error) = expected_error {
        let error = result.unwrap_err();
        assert!(format!("{error:#}").contains(expected_error), "{error:#}");
    } else {
        let fills = result?;
        let fee = Money::from_decimal_exact("3.1062".parse()?, Currency::CNY())?;
        let trade = TradeId::new_checked(format!("{id}:{day}:73"))?;
        let [fill] = fills.as_slice() else { bail!("Expected a single native fill"); };
        assert_eq!((fill.venue_order_id, fill.trade_id, fill.commission, fill.last_qty),
            (venue, trade, fee, Quantity::from(1)));
        engine.reconcile_fill_report(fill);
        if let Some(order) = queued_report {
            assert_eq!(fill.ts_event, order.ts_last);
            assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::PartiallyFilled);
            engine.reconcile_order_status_report(&order);
        }
        let check = || {
            let cache = cache.borrow();
            let order = cache.order(&owner).unwrap();
            assert_eq!(order.status(), if case == "full" { OrderStatus::Filled } else { OrderStatus::Canceled });
            assert_eq!(order.filled_qty(), Quantity::from(1));
            assert_eq!(order.trade_ids(), vec![&trade]);
            assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fee));
            let positions = cache.positions_open_refs(None, None, None, None, None);
            assert_eq!(positions.len(), 1);
            let position = &positions[0];
            assert_eq!((position.side, position.quantity), (PositionSide::Long, Quantity::from(1)));
            assert_eq!(position.events.len(), 1);
            assert_eq!(position.events[0].trade_id, trade);
            assert_eq!(position.commissions(), vec![fee]);
            (order.events().len(), position.id, position.realized_pnl)
        };
        let before = check();
        let replay = query(&engine).await?;
        let [replayed] = replay.as_slice() else { bail!("Expected a single replayed native fill"); };
        assert_eq!((replayed.trade_id, replayed.commission), (trade, fee));
        engine.reconcile_fill_report(replayed);
        assert_eq!(check(), before);
    }
    assert!(engine.check_connected());
    engine.disconnect().await?;
    let SystemEvent::SocketState(disconnected) = tokio::time::timeout(Duration::from_secs(5), systems.recv())
        .await?.context("Missing clean disconnect")?;
    assert_eq!(disconnected.state, SocketState::Disconnected);
    assert!(systems.try_recv().is_err());
    while let Ok(event) = events.try_recv() {
        assert!(matches!(event, ExecutionEvent::Account(_)));
    }
    println!("native canceled fill query recovery: {case} PASS");
    Ok(())
}

// Shared test-only measurement. Sample timings include Instant overhead;
// never subtract an assumed timer cost or treat sampled rate as end-to-end throughput.
// Keep the original Vec/timing implementation in ordinary builds. The
// allocation build runs the same operations but emits no latency claims.
#[cfg(not(feature = "hotpath-alloc"))]
pub(super) type M5Samples = Vec<u64>;

#[cfg(feature = "hotpath-alloc")]
pub(super) struct M5Samples {
    samples: usize,
    counts: crate::hotpath_alloc::Counts,
}

#[cfg(feature = "hotpath-alloc")]
impl M5Samples {
    pub(super) fn with_capacity(_: usize) -> Self {
        Self { samples: 0, counts: Default::default() }
    }
}

#[cfg(feature = "hotpath-alloc")]
pub(super) fn m5_samples(path: &str, scale: usize, samples: &mut M5Samples) {
    crate::hotpath_alloc::report(path, scale, samples.samples, samples.counts);
}

#[cfg(feature = "hotpath-alloc")]
pub(super) fn m5_measure<T>(samples: &mut M5Samples, f: impl FnOnce() -> T) -> T {
    let (result, counts) = crate::hotpath_alloc::measure(f);
    samples.samples += 1;
    samples.counts.add(counts);
    result
}

#[cfg(not(feature = "hotpath-alloc"))]
pub(super) fn m5_samples(path: &str, scale: usize, samples: &mut [u64]) {
    assert!(!samples.is_empty());
    samples.sort_unstable();
    let n = samples.len();
    let q = |percent: usize| samples[(n * percent).div_ceil(100).saturating_sub(1)];
    let total: u128 = samples.iter().map(|&ns| u128::from(ns)).sum();
    println!("M5_BENCH {}", serde_json::json!({
        "path": path, "scale": scale, "samples": n, "sum_ns": total,
        "min_ns": samples[0], "p50_ns": q(50), "p95_ns": q(95),
        "p99_ns": q(99), "max_ns": samples[n-1],
        "sampled_ops_per_sec": n as f64 * 1e9 / (total.max(1) as f64),
    }));
}

#[cfg(not(feature = "hotpath-alloc"))]
pub(super) fn m5_measure<T>(samples: &mut Vec<u64>, f: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let result = std::hint::black_box(f());
    samples.push(start.elapsed().as_nanos() as u64);
    result
}
