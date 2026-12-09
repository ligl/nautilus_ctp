//! Exchange identity through the public Nautilus factory interfaces.

use std::{cell::RefCell, rc::Rc, sync::{Arc, Mutex}, time::Duration};

use nautilus_common::{
    cache::{Cache, CacheView},
    clock::VirtualClock,
    enums::Environment,
    factories::{DataClientFactory, ExecutionClientFactory},
    logging::logger::LoggerConfig,
};
use nautilus_ctp::{
    calendar::TradingCalendar,
    common::enums::CtpExchange,
    config::{
        CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig,
    },
    factories::{CtpDataClientFactory, CtpExecutionClientFactory},
};
use nautilus_live::node::LiveNode;
use nautilus_model::identifiers::{AccountId, ClientId, InstrumentId, TraderId, Venue};
use rstest::rstest;

// Nautilus LiveNode owns process-global runtime state. Serialize only the
// node-building sections of these tests, retaining the lease until the node
// is dropped (dispose alone does not release upstream process ownership).
static LIVE_NODE_TEST_LOCK: Mutex<()> = Mutex::new(());

// Keep the process-global Nautilus logger quiet in integration tests.
fn test_logging() -> LoggerConfig {
    LoggerConfig::from_env()
        .unwrap_or_else(|_| LoggerConfig::from_spec("stdout=Warn").expect("valid test logging spec"))
}

// Synthetic routing-only fixture. DCE rules here are not production data.
fn routing_calendar() -> Arc<TradingCalendar> {
    let root = tempfile::tempdir().unwrap();
    let schedule = include_str!("../../test_data/trading-calendar/SHFE/schedule.toml");
    let year = include_str!("../../test_data/trading-calendar/SHFE/2026.toml");
    for venue in ["SHFE", "DCE"] {
        let directory = root.path().join(venue);
        std::fs::create_dir(&directory).unwrap();
        let schedule = schedule.replace("SHFE", venue);
        let schedule = if venue == "DCE" { schedule.replace("\"RB\", \"HC\", \"BU\"", "\"M\"") } else { schedule };
        std::fs::write(directory.join("schedule.toml"), schedule).unwrap();
        std::fs::write(directory.join("2026.toml"), year.replace("SHFE", venue)).unwrap();
    }
    Arc::new(TradingCalendar::load(root.path()).unwrap())
}

fn data_config(instrument: &str) -> CtpDataClientConfig {
    CtpDataClientConfig {
        market_data_mode: Default::default(),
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
        instrument_query: None,
        instrument_ids: vec![instrument.parse::<InstrumentId>().unwrap()],
        connect_timeout: Duration::from_secs(1),
        calendar: routing_calendar(),
    }
}

#[tokio::test]
async fn a_node_can_register_data_routes_for_distinct_ctp_exchanges() {
    let trader = TraderId::from("CTPROUTE-001");
    let shfe = data_config("rb2701.SHFE");
    let dce = data_config("m2701.DCE");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));

    let shfe_client = CtpDataClientFactory
        .create("CTP-SHFE", &shfe, cache.clone(), clock.clone())
        .unwrap();
    let dce_client = CtpDataClientFactory
        .create("CTP-DCE", &dce, cache, clock)
        .unwrap();
    assert_eq!(shfe_client.client_id(), ClientId::from("CTP-SHFE"));
    assert_eq!(shfe_client.venue(), None);
    assert_eq!(dce_client.client_id(), ClientId::from("CTP-DCE"));
    assert_eq!(dce_client.venue(), None);
    let shfe_routing = shfe.routing();
    let dce_routing = dce.routing();
    assert_eq!(shfe_routing.venues.as_deref().unwrap(), ["SHFE"]);
    assert_eq!(dce_routing.venues.as_deref().unwrap(), ["DCE"]);

    let _node_guard = LIVE_NODE_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut node = LiveNode::builder(trader, Environment::Sandbox)
        .unwrap()
        .with_logging(test_logging())
        .add_data_client_with_routing(
            Some("CTP-SHFE".into()),
            Box::new(CtpDataClientFactory),
            Box::new(shfe),
            shfe_routing,
        )
        .unwrap()
        .add_data_client_with_routing(
            Some("CTP-DCE".into()),
            Box::new(CtpDataClientFactory),
            Box::new(dce),
            dce_routing,
        )
        .unwrap()
        .build()
        .unwrap();
    node.dispose();
    drop(node);
    drop(_node_guard);
}

#[tokio::test]
async fn one_ctp_market_data_client_routes_multiple_venues() {
    let mut config = data_config("rb2701.SHFE");
    config.instrument_ids.extend([
        "m2701.DCE".parse::<InstrumentId>().unwrap(),
        "hc2701.SHFE".parse::<InstrumentId>().unwrap(),
    ]);
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpDataClientFactory
        .create("CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), None);
    let routing = config.routing();
    assert_eq!(routing.venues.as_deref().unwrap(), ["DCE", "SHFE"]);
    let _node_guard = LIVE_NODE_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut node = LiveNode::builder(TraderId::from("CTPROUTE-003"), Environment::Sandbox)
        .unwrap()
        .with_logging(test_logging())
        .add_data_client_with_routing(
            None,
            Box::new(CtpDataClientFactory),
            Box::new(config.clone()),
            routing,
        )
        .unwrap()
        .build()
        .unwrap();
    node.dispose();
    drop(node);
    drop(_node_guard);

    let mut empty = config.clone();
    empty.instrument_ids.clear();
    let error = CtpDataClientFactory
        .create("CTP", &empty, cache.clone(), clock.clone())
        .err()
        .unwrap();
    assert!(error.to_string().contains("CTP instruments are empty"));

    config.instrument_ids.push("rb2701.DCE".parse().unwrap());
    let error = CtpDataClientFactory
        .create("CTP", &config, cache, clock)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Duplicate CTP wire symbol rb2701")
    );
}

#[tokio::test]
async fn missing_instrument_query_fails_before_native_connect() {
    let config = data_config("rb2701.SHFE");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let mut client = CtpDataClientFactory
        .create("CTP", &config, cache, clock)
        .unwrap();
    let error = client.connect().await.unwrap_err();
    assert!(error.to_string().contains("instrument definitions require an InstrumentProvider"), "{error:#}");
    assert!(!client.is_connected());
}

#[rstest]
fn execution_factory_rejects_a_mismatched_account_issuer() {
    let data = data_config("m2701.DCE");
    let mut config = CtpExecutionClientConfig {
        trader: CtpTraderConfig {
            front: CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:2".to_owned()],
                production_mode: false,
            },
            credentials: data.credentials,
            authentication: None,
        },
        exchanges: vec![CtpExchange::Dce, CtpExchange::Shfe],
        account_id: AccountId::from("CTP-TEST"),
        investor_id: "investor".into(),
        native_account_id: "funds".into(),
        connect_timeout: data.connect_timeout,
        rate_instruments: Vec::new(),
        settled_trade_fees: Vec::new(),
        settled_execution_history: None,
        intent_store: None,
    };
    let trader = TraderId::from("CTPROUTE-002");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpExecutionClientFactory
        .create(trader, "CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), Venue::from("CTP"));
    assert!(client.handles_order_venue(Venue::from("SHFE")));
    assert!(client.handles_order_venue(Venue::from("DCE")));
    assert!(!client.handles_order_venue(Venue::from("CFFEX")));
    assert!(!client.handles_order_venue(Venue::from("CTP")));
    assert!(!client.handles_order_venue(Venue::from("BINANCE")));
    assert_eq!(config.routing().venues.as_deref().unwrap(), ["DCE", "SHFE"]);
    let mut duplicate = config.clone();
    duplicate.exchanges.push(CtpExchange::Dce);
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &duplicate, cache.clone(), clock.clone()).is_err());
    let mut bad_rates = config.clone();
    bad_rates.rate_instruments = vec!["rb2701.SHFE".parse().unwrap(), "rb2701.SHFE".parse().unwrap()];
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &bad_rates, cache.clone(), clock.clone()).is_err());
    bad_rates.rate_instruments = vec!["IF2701.CFFEX".parse().unwrap()];
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &bad_rates, cache.clone(), clock.clone()).is_err());
    let mut empty = config.clone();
    empty.exchanges.clear();
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &empty, cache.clone(), clock.clone()).is_err());

    let mut invalid = config.clone();
    invalid.trader.front.addresses.push("tcp://127.0.0.1:3".into());
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &invalid, cache.clone(), clock.clone()).is_err());
    let mut invalid = config.clone();
    invalid.investor_id.clear();
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &invalid, cache.clone(), clock.clone()).err().unwrap().to_string().contains("account binding identity"));
    let mut invalid = config.clone();
    invalid.native_account_id.clear();
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &invalid, cache.clone(), clock.clone()).err().unwrap().to_string().contains("account binding identity"));
    let routing = config.routing();
    let _node_guard = LIVE_NODE_TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut node = LiveNode::builder(trader, Environment::Sandbox)
        .unwrap()
        .with_logging(test_logging())
        .add_exec_client_with_routing(
            None,
            Box::new(CtpExecutionClientFactory),
            Box::new(config.clone()),
            routing,
        )
        .unwrap()
        .build()
        .unwrap();
    node.dispose();
    drop(node);
    drop(_node_guard);

    config.account_id = AccountId::from("SHFE-TEST");
    let result = CtpExecutionClientFactory.create(trader, "CTP", &config, cache, clock);
    assert!(result.err().unwrap().to_string().contains("account issuer"));
}
