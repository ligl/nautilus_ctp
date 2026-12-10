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

#[cfg(unix)]
mod live_fixture;

fn scoped_fixture_config() -> Result<CtpExecutionClientConfig> {
    let library = std::path::PathBuf::from(std::env::var("CTP_FIXTURE_COMMAND_LIBRARY")?);
    ensure!(
        library.is_absolute() && library.file_name().is_some_and(|name| name == "fixture-trader.so")
            && std::env::var("CTP_FIXTURE_SCOPED_ORDER_QUERY").as_deref() == Ok("1"),
        "This test requires the compiled scoped-order fixture"
    );
    Ok(CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library,
                    addresses: vec!["tcp://127.0.0.1:1".to_owned()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "0000".to_owned(),
                    user_id: "fixture".to_owned(),
                    password: "fixture".into(),
                },
                authentication: Some(crate::config::CtpAuthentication {
                    app_id: "fixture".into(),
                    auth_code: "fixture".into(),
                }),
            },
            exchanges: vec![CtpExchange::Shfe, CtpExchange::Dce],
            account_id: AccountId::from("CTP-TEST"),
            investor_id: "investor".to_owned(),
            native_account_id: "funds".to_owned(),
            connect_timeout: Duration::from_secs(15),
            rate_instruments: Vec::new(),
            intent_store: None,
    })
}

#[tokio::test]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_scoped_order_query() -> Result<()> {
    let config = scoped_fixture_config()?;
    let mut cache = Cache::default();
    let instrument_id = "rb2701.SHFE".parse()?;
    cache.add_instrument(intent::tests::contract())?;
    let trader = TraderId::from("TESTER-001");
    let client_id = ClientId::from("CTP");
    let account_id = config.account_id;
    let mut client = CtpExecutionClient::new(
        trader, client_id, CacheView::new(Rc::new(RefCell::new(cache))), config,
    )?;
    let (events, mut receiver) = mpsc::unbounded_channel();
    client.emitter.set_sender(events);
    client.connect().await?;
    assert!(matches!(receiver.try_recv()?, nautilus_common::messages::ExecutionEvent::Account(_)));
    let command = |day, system_id| -> Result<GenerateOrderStatusReport> {
        Ok(GenerateOrderStatusReport::new(
            nautilus_core::UUID4::new(), UnixNanos::default(), Some(instrument_id), None,
            Some(reconciliation::order_id(instrument_id, day, system_id)?), None, None,
        ))
    };
    let present = command("20261201", "42")?;
    let task = client.generate_order_status_report_task(&present).unwrap();
    task.collection.await;
    let report = (task.finish)()?.context("Missing native order report")?;
    assert_eq!(report.venue_order_id, present.venue_order_id.unwrap());
    assert_eq!(report.account_id, account_id);
    assert_eq!(report.instrument_id, instrument_id);
    assert_eq!(report.order_status, OrderStatus::Accepted);
    assert_eq!(report.quantity, Quantity::from(1));
    assert_eq!(report.filled_qty, Quantity::from(0));
    assert!(client.generate_order_status_report(&command("20261201", "999")?).await?.is_none());
    assert!(client.generate_order_status_report(&command("20261130", "42")?).await.is_err());
    assert!(receiver.try_recv().is_err(), "report collection emitted an execution event");

    use nautilus_common::messages::ExecutionEvent;
    use nautilus_model::{events::OrderEventAny, identifiers::{ClientOrderId, StrategyId}};
    let strategy = StrategyId::from("TEST-001");
    let order = ClientOrderId::from("O-001");
    let cancel = CancelOrder::new(
        trader, Some(client_id), strategy, instrument_id, order, present.venue_order_id,
        nautilus_core::UUID4::new(), UnixNanos::default(), None, None,
    );
    let modify = ModifyOrder::new(
        trader, Some(client_id), strategy, instrument_id, order, present.venue_order_id,
        Some(Quantity::from(2)), None, None, nautilus_core::UUID4::new(), UnixNanos::default(),
        None, None,
    );
    client.cancel_order(cancel.clone())?;
    client.modify_order(modify.clone())?;
    let ExecutionEvent::Order(OrderEventAny::CancelDenied(event)) = receiver.try_recv()? else {
        anyhow::bail!("Expected a standard cancel denial");
    };
    assert_eq!(event.causation_id, Some(cancel.command_id));
    let ExecutionEvent::Order(OrderEventAny::ModifyDenied(event)) = receiver.try_recv()? else {
        anyhow::bail!("Expected a standard modify denial");
    };
    assert_eq!(event.causation_id, Some(modify.command_id));
    assert!(receiver.try_recv().is_err());
    client.disconnect().await?;
    println!("native scoped order query PASS");
    Ok(())
}

#[tokio::test]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_live_node_provider_account() -> Result<()> {
    use nautilus_common::enums::Environment;
    use nautilus_live::{config::LiveExecutionEngineConfig, node::{LiveNode, NodeRunMode}};
    use nautilus_model::accounts::Account;

    let config = scoped_fixture_config()?;
    let account_id = config.account_id;
    let routing = config.routing();
    assert_eq!(routing.venues.as_deref().unwrap(), ["DCE", "SHFE"]);
    let mut node = LiveNode::builder(TraderId::from("TESTER-001"), Environment::Sandbox)?
        .with_delay_post_stop_secs(0)
        .with_exec_engine_config(LiveExecutionEngineConfig {
            reconciliation: true,
            generate_missing_orders: false,
            ..Default::default()
        })
        .add_exec_client_with_routing(
            Some("CTP".to_owned()), Box::new(crate::factories::CtpExecutionClientFactory),
            Box::new(config), routing,
        )?
        .build()?;
    let handle = node.handle();
    let cache = node.kernel().cache();
    let inspect = async {
        tokio::time::timeout(Duration::from_secs(20), async {
            while !handle.is_running() {
                tokio::task::yield_now().await;
            }
        }).await.context("Fixture LiveNode did not finish startup")?;
        let cache = cache.borrow();
        assert_eq!(cache.account_id_for_client(&ClientId::from("CTP")), Some(&account_id));
        assert_eq!(cache.accounts_all_refs().count(), 1);
        for venue in [Venue::from("SHFE"), Venue::from("DCE")] {
            let route = cache.client_id_for_venue(&venue).context("Missing Core execution route")?;
            assert_eq!(cache.account_id_for_client(route), Some(&account_id));
            assert!(cache.account_for_venue(&venue).is_none());
        }
        let account = cache.account(&account_id).context("Core did not consume CTP account state")?;
        assert!(matches!(&*account, AccountAny::Margin(_)));
        assert!(!account.calculated_account_state());
        let balance = account.balance(Some(Currency::CNY())).context("Missing CNY balance")?;
        assert_eq!(balance.total.as_decimal(), Decimal::from(1_000_000));
        assert_eq!(balance.free.as_decimal(), Decimal::from(1_000_000));
        assert_eq!(balance.locked.as_decimal(), Decimal::ZERO);
        Ok::<_, anyhow::Error>(())
    };
    let (run, inspected) = tokio::join!(node.run_with_mode(NodeRunMode::Hosted), async {
        let result = inspect.await;
        handle.stop();
        result
    });
    run?;
    inspected?;
    node.dispose();
    println!("native provider account PASS");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn configured_intent_owner_requires_explicit_initialization_and_excludes_peer() {
    use crate::config::CtpIntentStoreConfig;
    let parent = tempfile::tempdir().unwrap();
    let directory = parent.path().join("account");
    let config = CtpExecutionClientConfig {
        trader: CtpTraderConfig {
            front: CtpFrontConfig {
                library: "unused".into(), addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: CtpCredentials {
                broker_id: "0000".into(), user_id: "investor".into(), password: "test".into(),
            },
            authentication: None,
        },
        exchanges: vec![CtpExchange::Shfe],
        account_id: AccountId::from("CTP-TEST"),
        investor_id: "investor".into(), native_account_id: "funds".into(),
        connect_timeout: Duration::from_secs(1),
        rate_instruments: vec![],
        intent_store: Some(CtpIntentStoreConfig { namespace: "fixture".into(), directory: directory.clone() }),
    };
    let trader = TraderId::from("TESTER-001");
    let client_id = ClientId::from("CTP");
    let build = || CtpExecutionClient::new(trader, client_id,
        CacheView::new(Rc::new(RefCell::new(Cache::default()))), config.clone()).unwrap();
    let mut first = build();
    let mut peer = build();
    assert!(first.acquire_intent_owner().is_err());
    assert!(!directory.exists());
    config.initialize_intent_store(trader, client_id).unwrap();
    assert!(config.initialize_intent_store(trader, client_id).is_err());
    first.acquire_intent_owner().unwrap();
    first.acquire_intent_owner().unwrap();
    assert!(peer.acquire_intent_owner().is_err());
    first.begin_shutdown();
    assert!(peer.acquire_intent_owner().is_err());
    first.disconnect().await.unwrap();
    peer.acquire_intent_owner().unwrap();
}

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
            intent_store: None,
        },
    )
    .unwrap();
    assert!(client.generate_mass_status(None).await.is_err());

    let (queries, mut requests) = mpsc::channel(1);
    client.worker_requests = Some(queries);
    client.generation.store(1, Ordering::Release);
    *client.health.lock().unwrap() = Some(TraderHealth::for_test());
    // Even a queryable session cannot provide independent granular
    // reports. Verify the public trait contract before using the native
    // request channel: unsupported is not a successful empty snapshot.
    let instrument = "m2701.DCE".parse().unwrap();
    let uuid = nautilus_core::UUID4::new();
    let ts = UnixNanos::default();
    assert!(!client.supports_order_status_query(instrument));
    assert!(!client.provides_bulk_position_coverage(instrument));
    assert!(client.generate_order_status_report(&GenerateOrderStatusReport::new(
        uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
    assert!(client.generate_order_status_reports(&GenerateOrderStatusReports::new(
        uuid, ts, true, Some(instrument), None, None, None, None)).await.is_err());
    assert!(client.generate_fill_reports(GenerateFillReports::new(
        uuid, ts, Some(instrument), None, None, None, None, None)).await.is_err());
    assert!(client.generate_position_status_reports(&GeneratePositionStatusReports::new(
        uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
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
        let WorkerRequest::Coverage(reply) = requests.recv().await.unwrap()
            else { panic!("unexpected private snapshot request") };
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
        assert!(
            reply
                .response
                .send(Ok(ExecutionCoverage::for_test(
                    "20261116".into(),
                    Vec::new(),
                    orders,
                    Vec::new(),
                    TraderHealth::for_test(),
                )))
                .is_ok()
        );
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
        assert!(orders.values().any(|order| order.instrument_id.to_string() == "rb2701.SHFE"));
        assert!(orders.values().all(|order| order.account_id == account_id));
    }
    if let Some(order) = orders.values().find(|order| order.instrument_id.to_string() == "m2701.DCE") {
        assert_eq!(order.venue_order_id.as_str(), "m2701.DCE:20261116:123");
        assert_eq!(order.ts_accepted.as_u64(), 1_794_574_800_000_000_000);
        assert_eq!(order.order_status, OrderStatus::Accepted);
        assert_eq!(order.order_side, Some(OrderSide::Sell));
        assert_eq!(order.filled_qty, Quantity::from(0));
        assert!(order.client_order_id.is_none());
    }
    assert!(report.fill_reports().is_empty());
    assert!(report.position_reports().is_empty());
    let callback_health = client.health.lock().unwrap().clone().unwrap();
    assert!(client.is_connected());
    callback_health.mark_private_update_for_test();
    assert!(client.is_connected());
    assert!(!client.has_current_account_evidence());
    assert!(client.query_account(query).is_err());
    assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    assert!(client.get_account().is_none());
    assert!(client.generate_mass_status(None).await.is_err());
}
