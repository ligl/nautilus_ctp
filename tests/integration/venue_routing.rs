//! Exchange identity through the public Nautilus factory interfaces.

use std::{cell::RefCell, rc::Rc, time::Duration};

use nautilus_common::{
    cache::{Cache, CacheView},
    clock::VirtualClock,
    enums::Environment,
    factories::{DataClientFactory, ExecutionClientFactory},
};
use nautilus_ctp::{
    common::enums::CtpExchange,
    config::{
        CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig, CtpFronts,
        CtpMultiDataClientConfig,
    },
    factories::{CtpDataClientFactory, CtpExecutionClientFactory},
};
use nautilus_live::node::LiveNode;
use nautilus_model::identifiers::{AccountId, ClientId, InstrumentId, TraderId, Venue};
use rstest::rstest;

fn data_config(instrument: &str) -> CtpDataClientConfig {
    CtpDataClientConfig {
        fronts: CtpFronts {
            md_library: "unused".into(),
            trader_library: "unused".into(),
            md_address: "tcp://127.0.0.1:1".to_owned(),
            trader_address: "tcp://127.0.0.1:2".to_owned(),
            production_mode: false,
        },
        credentials: CtpCredentials {
            broker_id: "test".to_owned(),
            user_id: "test".to_owned(),
            password: "test".into(),
            authentication: None,
        },
        instrument_id: instrument.parse::<InstrumentId>().unwrap(),
        connect_timeout: Duration::from_secs(1),
        calendar: None,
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
    assert_eq!(shfe_client.venue(), Some(Venue::from("SHFE")));
    assert_eq!(dce_client.client_id(), ClientId::from("CTP-DCE"));
    assert_eq!(dce_client.venue(), Some(Venue::from("DCE")));

    let mut node = LiveNode::builder(trader, Environment::Sandbox)
        .unwrap()
        .add_data_client(
            Some("CTP-SHFE".into()),
            Box::new(CtpDataClientFactory),
            Box::new(shfe),
        )
        .unwrap()
        .add_data_client(
            Some("CTP-DCE".into()),
            Box::new(CtpDataClientFactory),
            Box::new(dce),
        )
        .unwrap()
        .build()
        .unwrap();
    node.dispose();
}

#[tokio::test]
async fn one_ctp_market_data_client_routes_multiple_venues() {
    let shfe = data_config("rb2701.SHFE");
    let mut config = CtpMultiDataClientConfig {
        fronts: shfe.fronts,
        credentials: shfe.credentials,
        instrument_ids: vec![
            shfe.instrument_id,
            "m2701.DCE".parse().unwrap(),
            "hc2701.SHFE".parse().unwrap(),
        ],
        connect_timeout: shfe.connect_timeout,
        calendar: None,
    };
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpDataClientFactory
        .create("CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), None);
    let routing = config.routing();
    assert_eq!(routing.venues.as_deref().unwrap(), ["DCE", "SHFE"]);
    let mut node = LiveNode::builder(TraderId::from("CTPROUTE-003"), Environment::Sandbox)
        .unwrap()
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

#[rstest]
fn execution_factory_rejects_a_mismatched_account_issuer() {
    let data = data_config("m2701.DCE");
    let mut config = CtpExecutionClientConfig {
        fronts: data.fronts,
        credentials: data.credentials,
        exchange: CtpExchange::Dce,
        account_id: AccountId::from("DCE-TEST"),
        connect_timeout: data.connect_timeout,
        settled_trade_fees: Vec::new(),
        settled_execution_history: None,
    };
    let trader = TraderId::from("CTPROUTE-002");
    let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let client = CtpExecutionClientFactory
        .create(trader, "CTP", &config, cache.clone(), clock.clone())
        .unwrap();
    assert_eq!(client.venue(), Venue::from("DCE"));

    config.account_id = AccountId::from("SHFE-TEST");
    let result = CtpExecutionClientFactory.create(trader, "CTP", &config, cache, clock);
    assert!(result.err().unwrap().to_string().contains("account issuer"));
}
