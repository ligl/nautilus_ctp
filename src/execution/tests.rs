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
            account_refresh_interval: None,
        },
    )
    .unwrap();
    assert!(client.generate_mass_status(None).await.is_err());

    let (queries, mut requests) = mpsc::channel(1);
    client.worker_requests = Some(queries);
    client.generation.store(1, Ordering::Release);
    *client.health.lock().unwrap() = Some(TraderHealth::for_test());
    // No automatic missing-order resolution until unbound identities and
    // coverage are supported. Direct confirmed-ID queries are tested below.
    let instrument = "m2701-XDCE.CTP".parse().unwrap();
    let uuid = nautilus_core::UUID4::new();
    let ts = UnixNanos::default();
    assert!(!client.supports_order_status_query(instrument));
    assert!(!client.provides_bulk_position_coverage(instrument));
    assert!(client.generate_order_status_report(&GenerateOrderStatusReport::new(
        uuid, ts, Some(instrument), Some(nautilus_model::identifiers::ClientOrderId::from("UNKNOWN")), None, None, None)).await.is_err());
    assert!(client.generate_order_status_reports(&GenerateOrderStatusReports::new(
        uuid, ts, true, Some(instrument), Some(ts), None, None, None)).await.is_err());
    assert!(client.generate_fill_reports(GenerateFillReports::new(
        uuid, ts, Some(instrument), None, Some(ts), None, None, None)).await.is_err());
    assert!(client.generate_position_status_reports(&GeneratePositionStatusReports::new(
        uuid, ts, Some(instrument), Some(ts), None, None, None)).await.is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    let venue = nautilus_model::identifiers::VenueOrderId::from("m2701-XDCE.CTP:20261116:123");
    let cmd = GenerateOrderStatusReport::new(uuid, ts, Some(instrument), None, Some(venue), None, None);
    let make_row = || OrderSnapshot {
        local: crate::ctp_api::LocalOrderIdentity::default(),
        order_status: b'3' as i8, order_submit_status: b'3' as i8,
        exchange: Ok(CtpExchange::Dce), instrument: "m2701".into(), system_id: "123".into(),
        side: Some(CtpOrderSide::Sell), state: Some(OrderState::Resting),
        offset: Some(Offset::Open), is_speculative_limit_day: true,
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
        account_id, uuid, ts, None, None);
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
    let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
        let WorkerRequest::Report { generation, query: ReportQuery::Orders(None), response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected mass order source") };
        assert_eq!(generation, 1);
        let orders = (0..rows)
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
                is_speculative_limit_day: true,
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
        let orders = ExecutionCoverage::for_test("20261116".into(), vec![],
            orders, vec![], TraderHealth::for_test()).orders;
        let batch = |rows| ReportBatch { trading_day: "20261116".into(),
            observed: get_atomic_clock_realtime().get_time_ns(), rows };
        assert!(response.send(Ok(batch(ReportRows::Orders(orders)).into())).is_ok());
        let WorkerRequest::Report { generation, query: ReportQuery::Trades, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected mass trade source") };
        assert_eq!(generation, 1);
        assert!(response.send(Ok(batch(ReportRows::Trades(vec![])).into())).is_ok());
        let WorkerRequest::Report { generation, query: ReportQuery::Positions, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected mass position source") };
        assert_eq!(generation, 1);
        assert!(response.send(Ok(batch(ReportRows::Positions(vec![])).into())).is_ok());
    });
    if !succeeds {
        assert!(report.is_err());
        return;
    }
    let report = report.unwrap().unwrap();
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
    let cmd_bulk = GenerateOrderStatusReports::new(uuid, ts, true, Some(instrument), None, None, None, None);
    let bulk_task = client.generate_order_status_reports_task(&cmd_bulk).unwrap();
    let ((), ()) = tokio::join!(bulk_task.collection, async {
        let WorkerRequest::Report { generation, query, include_cancellations: false, response } = requests.recv().await.unwrap()
            else { panic!("unexpected independent bulk order request") };
        assert_eq!(generation, 1);
        assert!(matches!(query, ReportQuery::Orders(Some((id, raw))) if id == instrument && raw == "m2701"));
        let rows = ExecutionCoverage::for_test("20261116".into(), vec![],
            vec![make_row()], vec![], TraderHealth::for_test()).orders;
        assert!(response.send(Ok(ReportBatch {
            trading_day: "20261116".into(), observed: get_atomic_clock_realtime().get_time_ns(),
            rows: ReportRows::Orders(rows),
        }.into())).is_ok());
    });
    let bulk = (bulk_task.finish)().unwrap();
    assert_eq!(bulk.len(), 1);
    assert_eq!(bulk[0].venue_order_id, venue);
    let fill_cmd = GenerateFillReports::new(uuid, ts, Some(instrument), None, None, None, None, None);
    let (fills, ()) = tokio::join!(client.generate_fill_reports(fill_cmd), async {
        let WorkerRequest::Report { query: ReportQuery::Trades, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent trade query") };
        assert!(response.send(Ok(ReportBatch { trading_day: "20261116".into(),
            observed: get_atomic_clock_realtime().get_time_ns(), rows: ReportRows::Trades(vec![]) }.into())).is_ok());
    });
    assert!(fills.unwrap().is_empty());
    let position_cmd = GeneratePositionStatusReports::new(uuid, ts, Some(instrument), None, None, None, None);
    let (positions, ()) = tokio::join!(client.generate_position_status_reports(&position_cmd), async {
        let WorkerRequest::Report { query: ReportQuery::Positions, response, .. } =
            requests.recv().await.unwrap() else { panic!("unexpected independent position query") };
        assert!(response.send(Err(anyhow::anyhow!("native position query rejected"))).is_ok());
    });
    assert!(positions.is_err());
    let callback_health = client.health.lock().unwrap().clone().unwrap();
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
    assert!(client.generate_mass_status(None).await.is_err());
    // A collected targeted order report also expires across generations,
    // independently of whether the old transport's invalidation has arrived.
    let task = client.generate_order_status_report_task(&cmd).unwrap();
    let ((), ()) = tokio::join!(task.collection, async {
        let WorkerRequest::QueryOrders { generation, response, .. } = requests.recv().await.unwrap()
            else { panic!("unexpected order query request") };
        assert_eq!(generation, 1);
        assert!(response.send(Ok(vec![make_row()].into())).is_ok());
    });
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
        account_refresh_interval: idle_account.as_ref().map(|_| Duration::from_secs(3)),
    };
    let mut client = CtpExecutionClient::new(TraderId::from("TESTER-001"), ClientId::from("CTP"),
        CacheView::new(Rc::new(RefCell::new(Cache::default()))), config)?;
    client.emitter.set_sender(exec_tx);

    async fn socket(rx: &mut tokio::sync::mpsc::UnboundedReceiver<SystemEvent>, expected: SocketState) -> Result<()> {
        let SystemEvent::SocketState(change) = tokio::time::timeout(Duration::from_secs(25), rx.recv())
            .await?.context("Fixture system channel ended")?;
        assert_eq!(change.endpoint.as_str(), "ctp-trader-front");
        assert_eq!(change.state, expected);
        Ok(())
    }
    async fn account(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ExecutionEvent>,
        day: &str, funds: Money) -> Result<()> {
        let ExecutionEvent::Account(state) = tokio::time::timeout(Duration::from_secs(25), rx.recv())
            .await?.context("Fixture execution channel ended")? else {
                anyhow::bail!("Expected authoritative AccountState, not a stale execution event");
            };
        assert!(state.is_reported);
        assert_eq!(state.balances[0].total, funds);
        assert_eq!(state.info.as_ref().unwrap().get("ctp_account").unwrap()["trading_day"], day);
        Ok(())
    }
    client.connect().await?;
    socket(&mut systems, SocketState::Connected).await?;
    account(&mut events, "20261201", Money::from("1000000 CNY")).await?;
    assert!(client.is_connected());
    let first = client.generation.load(Ordering::Acquire);
    let prior_health = client.health.lock().unwrap().clone().unwrap();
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
    assert!(!client.report_routes.is_active(second), "account bootstrap is not execution recovery");

    let mass = client.generate_mass_status(None).await?.context("Missing fresh startup mass")?;
    assert!(mass.order_reports().is_empty());
    assert!(mass.fill_reports().is_empty());
    assert!(mass.position_reports().is_empty());
    assert!(client.report_routes.is_active(second));
    assert!(client.generate_mass_status(None).await.is_err(), "do not reinstall live routes");

    if let Some(marker) = idle_account {
        let health = client.health.lock().unwrap().clone().unwrap();
        let revision = health.activity_revision();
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
        assert_eq!(health.activity_revision(), revision);
        println!("native Trader idle account observation: PASS");
    }
    std::fs::write(&disconnect, b"disconnect activated native handle")?;
    socket(&mut systems, SocketState::Disconnected).await?;
    assert!(!client.is_connected());
    assert!(client.disconnect().await.is_err(), "active execution loss must reach the owner");
    assert!(client.native_slot.ensure_idle().is_ok());
    assert!(client.health.lock().unwrap().is_none());
    assert!(events.try_recv().is_err(), "old handle's release callbacks must not reach Core");
    assert!(systems.try_recv().is_err());
    println!("native Trader lifecycle generation {expected_day}: PASS");
    Ok(())
}
