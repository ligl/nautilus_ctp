use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use nautilus_common::{
    actor::DataActor,
    cache::{CacheConfig, database::CacheDatabaseFactory},
    clock::Clock,
    enums::Environment,
    factories::{ClientConfig, ExecutionClientFactory},
};
use nautilus_infrastructure::redis::cache::RedisCacheConfig;
use nautilus_live::{
    config::LiveExecutionEngineConfig,
    node::{LiveNode, LiveNodeHandle, NodeRunMode},
    runner::AsyncRunner,
};
use nautilus_model::{
    data::Data,
    enums::TimeInForce,
    events::{
        OrderAccepted, OrderCancelRejected, OrderCanceled, OrderDenied, OrderFilled, OrderRejected,
        OrderSubmitted,
    },
    identifiers::{ClientOrderId, PositionId, TradeId},
    orders::Order,
    types::{Money, Price},
};
use nautilus_trading::{
    nautilus_strategy,
    strategy::{Strategy, StrategyConfig, StrategyCore},
};

use super::*;
use crate::execution::live_orders::ExecutionFixture;

fn core_redis_config() -> Result<RedisCacheConfig> {
    Ok(RedisCacheConfig {
        host: Some("127.0.0.1".into()),
        port: Some(std::env::var("CTP_FIXTURE_REDIS_PORT")?.parse()?),
        number_of_retries: 0,
        ..Default::default()
    })
}

fn core_cache_config() -> CacheConfig {
    CacheConfig {
        use_trader_prefix: true,
        use_instance_id: false,
        buffer_interval_ms: Some(0),
        ..Default::default()
    }
}

#[derive(Debug)]
struct FixtureFactory;

impl ExecutionClientFactory for FixtureFactory {
    fn create(
        &self,
        trader: TraderId,
        name: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn ExecutionClient>> {
        let config = config
            .as_any()
            .downcast_ref::<CtpExecutionClientConfig>()
            .context("Expected CTP fixture config")?;
        let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
        let mut fees = HashMap::new();
        if matches!(scenario.as_str(), "r1-fill" | "r1-partial" | "r1-query") {
            let facts = [("42", "75", "2 CNY"), ("43", "76", "3 CNY")];
            for (system, trade, fee) in
                facts
                    .into_iter()
                    .take(if scenario == "r1-fill" { 2 } else { 1 })
            {
                let venue = reconciliation::order_id("rb2701.SHFE".parse()?, "20261201", system)?;
                let trade = TradeId::new_checked(format!("rb2701.SHFE:20261201:{trade}"))?;
                fees.insert((venue, trade), Money::from(fee));
            }
        }
        let mut client =
            CtpExecutionClient::new(trader, ClientId::new_checked(name)?, cache, config.clone())?;
        client.fixture_execution = Some(ExecutionFixture { fees });
        Ok(Box::new(client))
    }

    fn name(&self) -> &str {
        "CTP"
    }

    fn config_type(&self) -> &str {
        "CtpExecutionClientConfig"
    }
}

#[derive(Debug)]
struct FixtureStrategy {
    core: StrategyCore,
    handle: LiveNodeHandle,
    scenario: String,
    identity_dir: PathBuf,
    opening_position: Rc<RefCell<Option<PositionId>>>,
    terminal: Rc<RefCell<Option<OrderStatus>>>,
}

impl FixtureStrategy {
    fn submit(&mut self, position: Option<PositionId>) -> Result<()> {
        let opening = position.is_none();
        let order = self.order().limit(
            "rb2701.SHFE".parse()?,
            if opening {
                OrderSide::Buy
            } else {
                OrderSide::Sell
            },
            Quantity::from(if self.scenario == "r1-partial" { 2 } else { 1 }),
            Price::from("3100"),
            Some(TimeInForce::Day),
            None,
            None,
            Some(!opening),
            None,
            None,
            None,
            None,
            None,
            None,
            Some(vec![if opening {
                "ctp.offset=OPEN".into()
            } else {
                "ctp.offset=CLOSE_TODAY".into()
            }]),
            Some(ClientOrderId::from(if opening {
                "O-OPEN"
            } else {
                "O-CLOSE"
            })),
        );
        self.submit_order(order, position, None, None)
    }

    fn finish(&self, status: OrderStatus) {
        self.terminal.replace(Some(status));
        self.handle.stop();
    }
}

impl DataActor for FixtureStrategy {
    fn on_start(&mut self) -> Result<()> {
        use nautilus_common::messages::DataEvent;
        AsyncRunner::handle_data_event(DataEvent::Data(Data::from(intent::tests::contract())));
        if self.scenario == "intent-write-error" {
            std::fs::write(self.identity_dir.join("intent.pending"), "interrupted")?;
        }
        self.submit(None)
    }

    fn on_stop(&mut self) -> Result<()> {
        Ok(())
    }
}

nautilus_strategy!(FixtureStrategy, {
    fn on_order_accepted(&mut self, event: OrderAccepted) {
        if self.scenario == "r1-query" {
            let order = self.cache().order(&event.client_order_id).unwrap();
            self.query_order(&order, None, None).unwrap();
        }
        if matches!(
            self.scenario.as_str(),
            "success" | "cancel-error" | "r1-partial"
        ) {
            self.cancel_order(event.client_order_id, None, None)
                .unwrap();
        }
    }

    fn on_order_canceled(&mut self, _: &OrderCanceled) {
        self.finish(OrderStatus::Canceled);
    }

    fn on_order_denied(&mut self, event: OrderDenied) {
        assert_eq!(self.scenario, "intent-write-error", "{}", event.reason);
        assert!(
            event.reason.as_str().contains("intent.pending")
                || event.reason.as_str().contains("File exists")
        );
        self.finish(OrderStatus::Denied);
    }

    fn on_order_rejected(&mut self, _: OrderRejected) {
        self.finish(OrderStatus::Rejected);
    }

    fn on_order_cancel_rejected(&mut self, event: OrderCancelRejected) {
        assert_eq!(self.scenario, "cancel-error");
        assert!(event.causation_id.is_some());
        self.finish(OrderStatus::Accepted);
    }

    fn on_order_submitted(&mut self, _: OrderSubmitted) {
        if self.scenario == "insert-unknown-no-reply" {
            self.finish(OrderStatus::Submitted);
        }
    }

    fn on_order_filled(&mut self, event: &OrderFilled) {
        if event.client_order_id == ClientOrderId::from("O-OPEN") {
            let id = event
                .position_id
                .expect("Core associates opening fill with a position");
            assert_eq!(event.commission, Some(Money::from("2 CNY")));
            self.opening_position.replace(Some(id));
            if self.scenario == "r1-fill" {
                self.submit(Some(id)).unwrap();
            } else if self.scenario == "r1-query" {
                self.finish(OrderStatus::Filled);
            }
        } else {
            assert_eq!(event.commission, Some(Money::from("3 CNY")));
            assert_eq!(event.position_id, *self.opening_position.borrow());
            let snapshot = self
                .portfolio()
                .build_snapshot(&event.account_id)
                .expect("Core account snapshot");
            assert_eq!(snapshot.account_id, AccountId::from("CTP-TEST"));
            assert_eq!(snapshot.realized_pnls, vec![Money::from("-5 CNY")]);
            assert_eq!(snapshot.total_equity, vec![Money::from("1000000 CNY")]);
            self.finish(OrderStatus::Filled);
        }
    }
});

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the local C++ SDK fixture compiled by run-native-command-fixture.py"]
async fn native_live_node_orders() -> Result<()> {
    let mut config = scoped_fixture_config()?;
    let scenario = std::env::var("CTP_FIXTURE_SEND_SCENARIO")?;
    let expected = match scenario.as_str() {
        "success" | "r1-partial" => OrderStatus::Canceled,
        "insert-error" | "insert-rejected" => OrderStatus::Rejected,
        "cancel-error" => OrderStatus::Accepted,
        "insert-unknown-no-reply" | "r1-takeover" => OrderStatus::Submitted,
        "r1-fill" | "r1-query" => OrderStatus::Filled,
        "intent-write-error" => OrderStatus::Denied,
        _ => anyhow::bail!("Unsupported R1 LiveNode fixture scenario"),
    };
    let identity_dir = PathBuf::from(std::env::var("CTP_FIXTURE_IDENTITY_DIR")?);
    ensure!(
        identity_dir.is_absolute() && !identity_dir.exists(),
        "Fixture requires a fresh identity directory"
    );
    config.intent_store = Some(crate::config::CtpIntentStoreConfig {
        namespace: "fixture".into(),
        directory: identity_dir.clone(),
    });
    let trader = TraderId::from("TESTER-001");
    let client_id = ClientId::from("CTP");
    config.initialize_intent_store(trader, client_id)?;
    let scope = intent_scope(&config, trader, client_id)?;
    let routing = config.routing();
    let mut builder = LiveNode::builder(trader, Environment::Sandbox)?
        .with_delay_post_stop_secs(0)
        .with_exec_engine_config(LiveExecutionEngineConfig {
            reconciliation: true,
            load_cache: false,
            generate_missing_orders: false,
            ..Default::default()
        })
        .add_exec_client_with_routing(
            Some("CTP".to_owned()),
            Box::new(FixtureFactory),
            Box::new(config),
            routing,
        )?;
    if std::env::var_os("CTP_FIXTURE_REDIS_PORT").is_some() {
        builder = builder
            .with_cache_config(core_cache_config())
            .with_cache_database_factory(Box::new(core_redis_config()?));
    }
    let mut node = builder.build()?;
    let terminal = Rc::new(RefCell::new(None));
    let opening_position = Rc::new(RefCell::new(None));
    let handle = node.handle();
    node.add_strategy(FixtureStrategy {
        core: StrategyCore::new(StrategyConfig {
            strategy_id: Some("FIXTURE-001".into()),
            order_id_tag: Some("001".into()),
            ..Default::default()
        }),
        handle: handle.clone(),
        scenario: scenario.clone(),
        identity_dir: identity_dir.clone(),
        opening_position: opening_position.clone(),
        terminal: terminal.clone(),
    })?;
    let cache = node.kernel().cache();
    let run = tokio::time::timeout(
        Duration::from_secs(30),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await;
    if run.is_err() {
        handle.stop();
    }
    let run = run.context("Fixture timed out before expected terminal event")?;
    if expected == OrderStatus::Submitted {
        assert!(
            run.unwrap_err()
                .to_string()
                .to_lowercase()
                .contains("unresolved")
        );
    } else {
        run?;
    }
    assert_eq!(*terminal.borrow(), Some(expected));
    let count = if scenario == "r1-fill" { 2 } else { 1 };
    {
        let cache = cache.borrow();
        assert_eq!(cache.orders_refs(None, None, None, None, None).len(), count);
        let opening = cache
            .order(&ClientOrderId::from("O-OPEN"))
            .context("Missing Core opening order")?;
        assert_eq!(opening.status(), expected);
        if scenario == "r1-fill" {
            let position = cache
                .position(&opening_position.borrow().unwrap())
                .context("Missing Core position")?;
            assert!(position.is_closed());
            assert_eq!(position.quantity, Quantity::from(0));
            assert_eq!(position.realized_pnl, Some(Money::from("-5 CNY")));
            let close = cache
                .order(&ClientOrderId::from("O-CLOSE"))
                .context("Missing Core closing order")?;
            assert_eq!(close.status(), OrderStatus::Filled);
            assert_eq!(opening.trade_ids().len(), 1);
            assert_eq!(close.trade_ids().len(), 1);
        } else if matches!(scenario.as_str(), "r1-partial" | "r1-query") {
            assert_eq!(
                opening.quantity(),
                Quantity::from(if scenario == "r1-partial" { 2 } else { 1 })
            );
            assert_eq!(opening.filled_qty(), Quantity::from(1));
            assert_eq!(opening.trade_ids().len(), 1);
            let position = cache
                .position(&opening_position.borrow().unwrap())
                .context("Missing Core position")?;
            assert_eq!(position.quantity, Quantity::from(1));
        }
    }
    node.dispose();
    drop(node);
    if expected == OrderStatus::Denied {
        assert_eq!(
            std::fs::read(identity_dir.join("intent.pending"))?,
            b"interrupted"
        );
        assert!(!identity_dir.join("intent.20261201.7.-42.101.json").exists());
    } else {
        assert_durable_identity(&identity_dir, scope, count)?;
    }
    println!("native LiveNode orders: {scenario} PASS");
    Ok(())
}

fn assert_durable_identity(directory: &Path, scope: AccountScope, count: usize) -> Result<()> {
    let store = IntentStore::open(directory, scope)?;
    for (index, id) in ["O-OPEN", "O-CLOSE"].into_iter().take(count).enumerate() {
        let native = store
            .identity(ClientOrderId::from(id))
            .context("Missing durable native identity")?;
        assert_eq!(native.local.order_ref, (index + 101).to_string());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires an isolated fixture process terminated inside the native insert"]
async fn native_live_node_retained_identity_blocks_startup() -> Result<()> {
    let mut config = scoped_fixture_config()?;
    let directory = PathBuf::from(std::env::var("CTP_FIXTURE_IDENTITY_DIR")?);
    config.intent_store = Some(crate::config::CtpIntentStoreConfig {
        namespace: "fixture".into(),
        directory: directory.clone(),
    });
    let trader = TraderId::from("TESTER-001");
    let client = ClientId::from("CTP");
    let scope = intent_scope(&config, trader, client)?;
    assert_durable_identity(&directory, scope.clone(), 1)?;
    let routing = config.routing();
    let mut node = LiveNode::builder(trader, Environment::Sandbox)?
        .with_delay_post_stop_secs(0)
        .with_exec_engine_config(LiveExecutionEngineConfig {
            reconciliation: true,
            generate_missing_orders: false,
            ..Default::default()
        })
        .add_exec_client_with_routing(
            Some("CTP".to_owned()),
            Box::new(FixtureFactory),
            Box::new(config),
            routing,
        )?
        .build()?;
    let error = tokio::time::timeout(
        Duration::from_secs(20),
        node.run_with_mode(NodeRunMode::Hosted),
    )
    .await?
    .expect_err("Retained CTP identity must prevent a successful startup");
    assert!(
        format!("{error:#}").contains("Retained CTP native identities"),
        "{error:#}"
    );
    assert!(
        node.kernel()
            .cache()
            .borrow()
            .orders_refs(None, None, None, None, None)
            .is_empty()
    );
    node.dispose();
    drop(node);
    assert_durable_identity(&directory, scope, 1)?;
    println!("native LiveNode retained identity PASS");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an isolated Redis Cache written by the standard LiveNode fixture"]
async fn native_live_node_restores_core_order_and_position() -> Result<()> {
    let config = core_cache_config();
    let database = core_redis_config()?
        .create(
            TraderId::from("TESTER-001"),
            nautilus_core::UUID4::new(),
            config.clone(),
        )
        .await?;
    let mut cache = Cache::new(Some(config), Some(database));
    cache.cache_all().await?;
    cache.build_index();
    let open = ClientOrderId::from("O-OPEN");
    let close = ClientOrderId::from("O-CLOSE");
    let position_id = *cache
        .position_id(&open)
        .context("Core opening position index was not restored")?;
    assert_eq!(cache.position_id(&close), Some(&position_id));
    for (id, system, trade, tag) in [
        (open, "42", "75", "ctp.offset=OPEN"),
        (close, "43", "76", "ctp.offset=CLOSE_TODAY"),
    ] {
        let order = cache.order(&id).context("Core order was not restored")?;
        assert_eq!(order.status(), OrderStatus::Filled);
        assert_eq!(order.strategy_id().as_str(), "FIXTURE-001");
        assert_eq!(order.account_id(), Some(AccountId::from("CTP-TEST")));
        assert_eq!(order.position_id(), Some(position_id));
        assert_eq!(cache.client_id(&id), Some(&ClientId::from("CTP")));
        assert_eq!(
            order.venue_order_id(),
            Some(reconciliation::order_id(
                "rb2701.SHFE".parse()?,
                "20261201",
                system,
            )?)
        );
        assert_eq!(
            order.trade_ids(),
            vec![&TradeId::new_checked(format!(
                "rb2701.SHFE:20261201:{trade}"
            ))?]
        );
        assert!(
            order
                .tags()
                .is_some_and(|tags| tags.iter().any(|value| value.as_str() == tag))
        );
    }
    let position = cache
        .position(&position_id)
        .context("Core position was not restored")?;
    assert_eq!(position.id, position_id);
    assert!(position.is_closed());
    assert_eq!(position.realized_pnl, Some(Money::from("-5 CNY")));
    drop(position);
    cache.dispose();
    println!("native LiveNode Core Redis restore PASS");
    Ok(())
}
