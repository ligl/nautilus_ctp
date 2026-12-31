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
    instruments::{CtpInstrument, parse_future},
    config::{
        CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig,
        CtpMarketDataMode,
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
        let schedule = if venue == "DCE" { schedule.replace("\"RB\", \"HC\", \"BU\"", "\"M\", \"RB\"") } else { schedule };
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
async fn distinct_ctp_markets_share_the_gateway_venue() {
    let shfe = data_config("rb2701-XSGE.CTP");
    let dce = data_config("m2701-XDCE.CTP");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));

    let shfe_client = CtpDataClientFactory
        .create("CTP-SHFE", &shfe, cache.clone(), clock.clone())
        .unwrap();
    let dce_client = CtpDataClientFactory
        .create("CTP-DCE", &dce, cache, clock)
        .unwrap();
    assert_eq!(shfe_client.client_id(), ClientId::from("CTP-SHFE"));
    assert_eq!(shfe_client.venue(), Some(Venue::from("CTP")));
    assert_eq!(dce_client.client_id(), ClientId::from("CTP-DCE"));
    assert_eq!(dce_client.venue(), Some(Venue::from("CTP")));
    let shfe_routing = shfe.routing();
    let dce_routing = dce.routing();
    assert_eq!(shfe_routing.venues.as_deref().unwrap(), ["CTP"]);
    assert_eq!(dce_routing.venues.as_deref().unwrap(), ["CTP"]);

    // Both clients advertise the same gateway; do not register two competing
    // default routes for that Venue. The multi-market node below uses one client.
}

#[tokio::test]
async fn one_ctp_market_data_client_routes_multiple_markets() {
    let mut config = data_config("rb2701-XSGE.CTP");
    config.instrument_ids.extend([
        "m2701-XDCE.CTP".parse::<InstrumentId>().unwrap(),
        "hc2701-XSGE.CTP".parse::<InstrumentId>().unwrap(),
    ]);
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpDataClientFactory
        .create("CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), Some(Venue::from("CTP")));
    let routing = config.routing();
    assert_eq!(routing.venues.as_deref().unwrap(), ["CTP"]);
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

    let mut duplicate = config.clone();
    duplicate.instrument_ids.push("rb2701-XSGE.CTP".parse().unwrap());
    let error = CtpDataClientFactory.create("CTP", &duplicate, cache, clock)
        .err().unwrap();
    assert!(error.to_string().contains("Duplicate CTP instrument"));
}

#[tokio::test]
async fn distinct_market_ids_with_same_raw_symbol_are_rejected_before_md_connect() {
    let mut config = data_config("rb2701-XSGE.CTP");
    config.instrument_ids.push("rb2701-XDCE.CTP".parse().unwrap());
    config.market_data_mode = CtpMarketDataMode::HistoricalTest;
    let mut cache = Cache::default();
    for exchange in ["SHFE", "DCE"] {
        let contract = parse_future(CtpInstrument {
            instrument_id: "rb2701", exchange_id: exchange, product_id: "rb",
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260116", expire_date: "20270115",
            volume_multiple: 10, price_tick: rust_decimal::Decimal::ONE,
        }, 0.into(), 0.into()).unwrap();
        cache.add_instrument(contract.into()).unwrap();
    }
    let cache = CacheView::new(Rc::new(RefCell::new(cache)));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let mut client = CtpDataClientFactory.create("CTP", &config, cache, clock).unwrap();
    let error = client.connect().await.unwrap_err();
    assert!(error.to_string().contains("Duplicate CTP wire symbol rb2701"), "{error:#}");
    assert!(!client.is_connected());
}

#[tokio::test]
async fn missing_instrument_query_fails_before_native_connect() {
    let config = data_config("rb2701-XSGE.CTP");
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
    let data = data_config("m2701-XDCE.CTP");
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
        close_priority: None,
        account_refresh_interval: None,
    };
    let trader = TraderId::from("CTPROUTE-002");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpExecutionClientFactory
        .create(trader, "CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), Venue::from("CTP"));
    assert!(!client.handles_order_venue(Venue::from("SHFE")));
    assert!(!client.handles_order_venue(Venue::from("DCE")));
    assert!(!client.handles_order_venue(Venue::from("CFFEX")));
    assert!(client.handles_order_venue(Venue::from("CTP")));
    assert!(!client.handles_order_venue(Venue::from("BINANCE")));
    assert_eq!(config.routing().venues.as_deref().unwrap(), ["CTP"]);
    let mut duplicate = config.clone();
    duplicate.exchanges.push(CtpExchange::Dce);
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &duplicate, cache.clone(), clock.clone()).is_err());
    let mut bad_rates = config.clone();
    bad_rates.rate_instruments = vec!["rb2701-XSGE.CTP".parse().unwrap(), "rb2701-XSGE.CTP".parse().unwrap()];
    assert!(CtpExecutionClientFactory.create(trader, "CTP", &bad_rates, cache.clone(), clock.clone()).is_err());
    bad_rates.rate_instruments = vec!["IF2701-CCFX.CTP".parse().unwrap()];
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
