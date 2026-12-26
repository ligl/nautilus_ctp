//! Client bootstrap, host subscription intent, shutdown and native front selection.

use super::*;

#[tokio::test]
async fn md_front_sweep_is_bounded_sticky_and_wraps() {
    use std::{future::ready, io::ErrorKind};
    let mut fronts = FrontSelection::new(3).unwrap();
    let mut visited = Vec::new();
    let session = try_md_fronts(&mut fronts, |index| {
        visited.push(index);
        ready(if index == 1 { Ok(index) } else { Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()) })
    }, scripted_recovery_action).await.unwrap();
    assert_eq!(session, 1);
    assert_eq!(visited, [0, 1]);
    assert_eq!(fronts.index(), 1);

    // Active endpoint fails: start from its successor, not the primary.
    fronts.advance();
    visited.clear();
    let result = try_md_fronts::<(), _>(&mut fronts, |index| {
        visited.push(index);
        ready(Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()))
    }, scripted_recovery_action).await;
    assert!(result.is_err());
    assert_eq!(visited, [2, 0, 1]);
    assert_eq!(fronts.index(), 2);
}

#[tokio::test]
async fn md_front_sweep_does_not_rotate_on_local_or_fatal_failure() {
    use std::{future::ready, io::ErrorKind};
    for kind in [ErrorKind::Other, ErrorKind::PermissionDenied] {
        let mut fronts = FrontSelection::new(3).unwrap();
        fronts.advance();
        let mut visited = Vec::new();
        let result = try_md_fronts::<(), _>(&mut fronts, |index| {
            visited.push(index);
            ready(Err(std::io::Error::from(kind).into()))
        }, scripted_recovery_action).await;
        assert!(result.is_err());
        assert_eq!(visited, [1]);
        assert_eq!(fronts.index(), 1);
    }
    let mut fronts = FrontSelection::new(1).unwrap();
    let mut visited = Vec::new();
    assert!(try_md_fronts::<(), _>(&mut fronts, |index| {
        visited.push(index);
        ready(Err(std::io::Error::from(ErrorKind::ConnectionRefused).into()))
    }, scripted_recovery_action).await.is_err());
    assert_eq!(visited, [0]);
    assert_eq!(fronts.index(), 0);
    assert!(FrontSelection::new(0).is_err());
}

#[tokio::test]
async fn existing_host_instrument_needs_no_trader_and_is_not_republished() {
    use nautilus_common::{cache::Cache, clock::VirtualClock};

    let host = Rc::new(RefCell::new(Cache::default()));
    let future = instrument();
    let id = future.id;
    host.borrow_mut().add_instrument(future.into()).unwrap();
    let mut config = CtpDataClientConfig {
        front: crate::config::CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: crate::config::CtpCredentials {
            broker_id: "test".into(),
            user_id: "test".into(),
            password: "test".into(),
        },
        instrument_query: None,
        instrument_ids: vec![id],
        connect_timeout: Duration::from_secs(1),
        market_data_mode: CtpMarketDataMode::Live,
        calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
    };
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let mut client = CtpDataClient::new(
        ClientId::from("CTP"),
        CacheView::new(host.clone()),
        config.clone(),
        clock.clone(),
    )
    .unwrap();
    let (mut definitions, missing) = client.load_definitions().await.unwrap();
    assert!(missing.is_empty());
    assert_eq!(definitions.len(), 1);
    assert!(client.pending_definitions(&mut definitions, &missing).unwrap().is_empty());

    // A definition that differs in its market facts cannot replace the
    // host definition, even when the instrument ID compares equal.
    definitions.get_mut(&id).unwrap().multiplier = Quantity::from(20);
    assert!(client.pending_definitions(&mut definitions, &missing).is_err());

    config.instrument_query = Some(crate::config::CtpTraderConfig {
        front: crate::config::CtpFrontConfig {
            library: "must-not-load-trader-sdk".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: config.credentials.clone(),
        authentication: None,
    });
    let mut client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host.clone()),
        config.clone(), clock.clone()).unwrap();
    let (_, missing) = client.load_definitions().await.unwrap();
    assert!(missing.is_empty());
    assert!(client.provider.as_ref().unwrap().store().is_empty());
    config.instrument_query = None;
    config.instrument_ids.push("hc2701-XSGE.CTP".parse().unwrap());
    let mut client = CtpDataClient::new(
        ClientId::from("CTP"),
        CacheView::new(host),
        config,
        clock,
    )
    .unwrap();
    let error = client.load_definitions().await.unwrap_err();
    assert!(error.to_string().contains("instrument definitions require an InstrumentProvider"));
}

#[test]
fn mixed_instrument_bootstrap_rechecks_cache_before_publication() {
    use nautilus_common::{cache::Cache, clock::VirtualClock};

    let host = Rc::new(RefCell::new(Cache::default()));
    let rb = instrument();
    let hc = shfe_test_instrument("hc2701");
    let rb_id = rb.id;
    let hc_id = hc.id;
    host.borrow_mut().add_instrument(rb.clone().into()).unwrap();
    let config = CtpDataClientConfig {
        front: crate::config::CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: crate::config::CtpCredentials {
            broker_id: "test".into(),
            user_id: "test".into(),
            password: "test".into(),
        },
        instrument_query: None,
        instrument_ids: vec![rb_id, hc_id],
        connect_timeout: Duration::from_secs(1),
        market_data_mode: CtpMarketDataMode::Live,
        calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
    };
    let client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host.clone()),
        config, Rc::new(RefCell::new(VirtualClock::new()))).unwrap();

    // Model the selection after the missing HC definition has been loaded.
    // The provider is not allowed to write into the host cache.
    let selected = BTreeMap::from([(rb_id, rb.clone()), (hc_id, hc.clone())]);
    let missing = [hc_id];
    let mut definitions = selected.clone();
    assert_eq!(client.pending_definitions(&mut definitions, &missing).unwrap(), [hc_id]);
    assert!(host.borrow().instrument(&hc_id).is_none());

    // Another source may publish HC while the native query or MD login
    // is in flight. Preserve the authoritative host metadata and don't
    // publish a duplicate when market facts agree.
    let mut authoritative = hc.clone();
    authoritative.ts_init = 123.into();
    host.borrow_mut().add_instrument(authoritative.into()).unwrap();
    let mut definitions = selected.clone();
    assert!(client.pending_definitions(&mut definitions, &missing).unwrap().is_empty());
    assert_eq!(definitions[&hc_id].ts_init.as_u64(), 123);

    // Same ID but conflicting multiplier must fail before publication.
    let mut conflict = selected;
    conflict.get_mut(&hc_id).unwrap().multiplier = Quantity::from(20);
    assert!(client.pending_definitions(&mut conflict, &missing).unwrap_err()
        .to_string().contains("Conflicting CTP instrument definition"));
    let cache = host.borrow();
    let current = cached_future(hc_id, cache.instrument(&hc_id).unwrap()).unwrap();
    assert_eq!(current.multiplier, hc.multiplier);
    assert_eq!(current.ts_init.as_u64(), 123);
}

#[test]
fn market_calendar_requires_the_actual_instrument_product() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    assert!(require_market_product(&instrument(), exchange).is_ok());
    assert!(require_market_product(&shfe_test_instrument("ag2701"), exchange).is_err());
}

#[tokio::test]
async fn live_client_rejects_unknown_product_and_uncovered_date_before_native_connect() {
    use nautilus_common::{cache::Cache, clock::VirtualClock};

    for (symbol, day, expected) in [
        ("ag2701", "20261008", "no product AG"),
        ("rb2701", "20261130", "does not cover"),
    ] {
        let instrument = shfe_test_instrument(symbol);
        let id = instrument.id;
        let host = Rc::new(RefCell::new(Cache::default()));
        host.borrow_mut().add_instrument(instrument.into()).unwrap();
        let mut clock = VirtualClock::new();
        clock.advance_time(trade_snapshot(day, day, "09:00:00", 0, 3100).received, true);
        let config = CtpDataClientConfig {
            front: crate::config::CtpFrontConfig {
                library: "unused".into(),
                addresses: vec!["tcp://127.0.0.1:1".into()],
                production_mode: false,
            },
            credentials: crate::config::CtpCredentials {
                broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
            },
            instrument_query: None,
            instrument_ids: vec![id],
            connect_timeout: Duration::from_secs(1),
            market_data_mode: CtpMarketDataMode::Live,
            calendar: Arc::new(test_calendar()),
        };
        let mut client = CtpDataClient::new(ClientId::from("CTP"), CacheView::new(host), config,
            Rc::new(RefCell::new(clock))).unwrap();
        let error = client.connect().await.unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
        assert!(!client.is_connected());
    }
}

#[test]
fn replay_client_rejects_unknown_product_at_construction() {
    let clock = Rc::new(RefCell::new(nautilus_common::clock::VirtualClock::new()));
    let result = replay::CtpReplayDataClient::new(ClientId::from("CTP"),
        vec![shfe_test_instrument("ag2701")], Arc::new(test_calendar()), clock);
    assert!(result.err().unwrap().to_string().contains("no product AG"));
}

#[test]
fn cached_definition_must_match_ctp_market_facts() {
    let mut future = instrument();
    let id = future.id;
    validate_definition(id, &future).unwrap();
    future.lot_size = Quantity::from(2);
    assert!(validate_definition(id, &future).is_err());
    future.lot_size = Quantity::from(1);
    future.raw_symbol = nautilus_model::identifiers::Symbol::new_checked("other").unwrap();
    assert!(validate_definition(id, &future).is_err());
}

#[tokio::test]
async fn shutdown_confirmation_cannot_be_satisfied_by_the_initial_state() {
    let (commands, mut requests) = watch::channel(Some(SubscriptionSet::new()));
    let (ack, mut confirmed) = watch::channel(false);
    commands.send(None).unwrap();
    assert!(!*confirmed.borrow());
    requests.changed().await.unwrap();
    assert!(requests.borrow_and_update().is_none());
    ack.send_replace(true);
    assert!(*confirmed.wait_for(|done| *done).await.unwrap());
}

#[test]
fn coalesced_consumer_changes_keep_instances_and_native_demand_distinct() {
    let mut requests = Subscriptions::default();
    requests.set_quotes(true).unwrap();
    let quote = requests.quotes;
    let native = requests.native_instance;
    requests.set_quotes(true).unwrap();
    assert_eq!(requests.quotes, quote);
    requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
    requests.set_book(BookChannel::Depth, Some(1)).unwrap();
    requests.set_raw(true).unwrap();
    requests.set_trades(true).unwrap();
    let old_delta = requests.book_deltas;
    let old_depth = requests.book_depth;
    let old_raw = requests.raw_market_data;
    let old_trade = requests.trade_ticks;
    requests.set_book(BookChannel::Deltas, None).unwrap();
    requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
    requests.set_book(BookChannel::Depth, Some(2)).unwrap();
    requests.set_raw(false).unwrap();
    requests.set_raw(true).unwrap();
    requests.set_quotes(false).unwrap();
    requests.set_quotes(true).unwrap();
    assert_ne!(requests.book_deltas, old_delta);
    assert_ne!(requests.book_depth, old_depth);
    assert_ne!(requests.raw_market_data, old_raw);
    assert_ne!(requests.quotes, quote);
    assert_eq!(requests.trade_ticks, old_trade);
    assert_eq!(requests.native_instance, native);
    let delta = requests.book_deltas;
    requests.set_book(BookChannel::Deltas, Some(5)).unwrap();
    assert_eq!(requests.book_deltas, delta);
    requests.set_book(BookChannel::Deltas, None).unwrap();
    requests.set_book(BookChannel::Depth, None).unwrap();
    requests.set_raw(false).unwrap();
    requests.set_trades(false).unwrap();
    requests.set_quotes(false).unwrap();
    assert_eq!(requests.native_instance, None);
    requests.set_quotes(true).unwrap();
    assert_ne!(requests.native_instance, native);
}

#[test]
fn client_rejects_missing_exchange_calendar_before_native_connect() {
    use nautilus_common::clock::VirtualClock;

    let id = instrument().id;
    let other: InstrumentId = "m2701-XDCE.CTP".parse().unwrap();
    let config = CtpDataClientConfig {
        front: crate::config::CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: crate::config::CtpCredentials {
            broker_id: "test".into(),
            user_id: "test".into(),
            password: "test".into(),
        },
        instrument_query: None,
        instrument_ids: vec![id, other],
        connect_timeout: Duration::from_secs(1),
        market_data_mode: CtpMarketDataMode::Live,
        calendar: Arc::new(test_calendar()),
    };
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
    let error = CtpDataClient::new(ClientId::from("CTP"), cache, config, clock).err().unwrap();
    assert!(error.to_string().contains("CTP calendar has no DCE data"));
}

#[tokio::test]
async fn live_shutdown_with_retained_intent_requires_host_reset() {
    use nautilus_common::clock::VirtualClock;
    let id = instrument().id;
    let client_id = ClientId::from("CTP");
    let config = CtpDataClientConfig {
        front: crate::config::CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: crate::config::CtpCredentials {
            broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
        },
        instrument_query: None,
        instrument_ids: vec![id],
        connect_timeout: Duration::from_secs(1),
        market_data_mode: CtpMarketDataMode::Live,
        calendar: Arc::new(test_calendar()),
    };
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
    let mut client = CtpDataClient::new(client_id, cache, config, clock.clone()).unwrap();
    let (mut replay, _) = replay::CtpReplayDataClient::new(
        client_id, vec![instrument()], Arc::new(test_calendar()), clock,
    ).unwrap();
    let unsupported = || nautilus_common::messages::data::SubscribeInstrument::new(
        id, Some(client_id), None, Default::default(), 0.into(), None, None,
    );
    assert!(client.subscribe_instrument(unsupported()).is_err());
    assert!(replay.subscribe_instrument(unsupported()).is_err());
    let (commands, receiver) = watch::channel(Some(SubscriptionSet::new()));
    client.commands = Some(commands);
    client.set_trade_subscription(&[id], true).unwrap();
    assert!(receiver.borrow().as_ref().unwrap()[&id].requires_market_data());
    // Retained intent and an open worker channel do not establish login.
    assert!(!client.is_connected());
    assert!(client.connect().await.unwrap_err().to_string().contains("recovering"));
    assert!(receiver.borrow().as_ref().unwrap()[&id].requires_market_data());
    client.connected.store(true, Ordering::Release);
    client.connect().await.unwrap();
    assert!(client.is_connected());
    // An explicit disconnect must remember the intent even after it
    // sends the terminal watch value. No native connection is needed.
    let (ack, shutdown_ack) = watch::channel(true);
    client.shutdown_ack = Some(shutdown_ack);
    client.disconnect().await.unwrap();
    drop(ack);
    // Core may dispatch the actor's queued unsubscriptions after stop.
    client.stop().unwrap();
    client.set_trade_subscription(&[id], false).unwrap();
    client.set_subscription(&[id], false).unwrap();
    client.set_raw_subscription(&CtpTick::data_type(id), false).unwrap();
    client.set_book_subscription(&[id], BookChannel::Deltas, None).unwrap();
    client.set_bar_subscription(&[test_bar_type(id, "1-MINUTE")], false, false).unwrap();
    assert!(client.set_trade_subscription(&[id], true).is_err());
    assert!(client.set_subscription(&["rb2705-XSGE.CTP".parse().unwrap()], false).is_err());
    assert!(client.restart_requires_reset);
    assert!(client.connect().await.unwrap_err().to_string().contains("reset DataEngine"));
    client.reset().unwrap();
    assert!(!client.restart_requires_reset);

    // A stopped empty worker has not discarded any host subscription.
    let (commands, _receiver) = watch::channel(Some(SubscriptionSet::new()));
    client.commands = Some(commands);
    client.stop().unwrap();
    assert!(!client.restart_requires_reset);
}

#[test]
fn standard_bar_commands_track_each_subscription_independently() {
    use nautilus_common::clock::VirtualClock;

    let id = instrument().id;
    let config = CtpDataClientConfig {
        front: crate::config::CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
            production_mode: false,
        },
        credentials: crate::config::CtpCredentials {
            broker_id: "test".into(),
            user_id: "test".into(),
            password: "test".into(),
        },
        instrument_query: None,
        instrument_ids: vec![id],
        connect_timeout: Duration::from_secs(1),
        market_data_mode: CtpMarketDataMode::Live,
        calendar: Arc::new(TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap()),
    };
    let client_id = ClientId::from("CTP");
    let mut clock = VirtualClock::new();
    clock.advance_time(
        trade_snapshot("20261009", "20261009", "09:00:00", 0, 100).received,
        true,
    );
    let clock = Rc::new(RefCell::new(clock));
    let cache = CacheView::new(Rc::new(RefCell::new(nautilus_common::cache::Cache::default())));
    let mut client = CtpDataClient::new(client_id, cache, config, clock.clone()).unwrap();
    let (commands, receiver) =
        watch::channel(Some(SubscriptionSet::from([(id, Subscriptions::default())])));
    client.commands = Some(commands);
    client.definitions.insert(id, instrument());
    let reader = || receiver.borrow().as_ref().unwrap().clone();

    let short = test_bar_type(id, "3-MINUTE");
    let long = test_bar_type(id, "1-HOUR");
    let daily = test_bar_type(id, "2-DAY");
    let weekly = test_bar_type(id, "2-WEEK");
    let subscribe = |bar_types: Vec<_>| {
        SubscribeBars::new(
            bar_types,
            Some(client_id),
            Some(id.venue),
            Default::default(),
            0.into(),
            None,
            None,
        )
    };
    let book = |book_type, depth| {
        SubscribeBookDepth::new(
            id,
            book_type,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            std::num::NonZeroUsize::new(depth),
            false,
            None,
            None,
        )
    };
    assert!(client.subscribe_book_depth(book(BookType::L3_MBO, 5)).is_err());
    assert!(client.subscribe_book_depth(book(BookType::L2_MBP, 10)).is_err());
    assert!(client.subscribe_book_depth(book(BookType::L1_MBP, 2)).is_err());
    client.subscribe_book_depth(book(BookType::L2_MBP, 5)).unwrap();
    assert_eq!(reader()[&id].book_depth.map(|book| book.depth), Some(CTP_BOOK_LEVELS));
    client
        .subscribe_book_deltas(SubscribeBookDeltas::new(
            id,
            BookType::L1_MBP,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            None,
            true,
            None,
            None,
        ))
        .unwrap();
    assert_eq!(reader()[&id].book_deltas.map(|book| book.depth), Some(1));
    let subscribe_trades = || {
        SubscribeTrades::new(
            id,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            None,
            None,
        )
    };
    client.subscribe_trades(subscribe_trades()).unwrap();
    let trade_instance = reader()[&id].trade_ticks.unwrap();
    client.config.market_data_mode = CtpMarketDataMode::HistoricalTest;
    let historical = client.subscribe_bars(subscribe(vec![short])).unwrap_err();
    assert!(historical.to_string().contains("require live market data mode"));
    assert!(reader()[&id].bars.is_empty());
    client.config.market_data_mode = CtpMarketDataMode::Live;
    client.subscribe_trades(subscribe_trades()).unwrap();
    assert_eq!(reader()[&id].trade_ticks, Some(trade_instance));
    assert!(reader()[&id].bars.is_empty());
    client
        .unsubscribe_book_depth(&UnsubscribeBookDepth::new(
            id,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            None,
            None,
        ))
        .unwrap();
    assert_eq!(reader()[&id].book_depth, None);
    assert_eq!(reader()[&id].book_deltas.map(|book| book.depth), Some(1));
    client
        .unsubscribe_book_deltas(&UnsubscribeBookDeltas::new(
            id,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            None,
            None,
        ))
        .unwrap();
    assert_eq!(reader()[&id].book_deltas, None);
    assert_eq!(reader()[&id].trade_ticks, Some(trade_instance));
    client
        .subscribe_bars(subscribe(vec![short, long, daily, weekly]))
        .unwrap();
    client
        .unsubscribe_trades(&UnsubscribeTrades::new(
            id,
            Some(client_id),
            None,
            Default::default(),
            0.into(),
            None,
            None,
        ))
        .unwrap();
    assert_eq!(reader()[&id].trade_ticks, None);
    client.subscribe_trades(subscribe_trades()).unwrap();
    assert_ne!(reader()[&id].trade_ticks.unwrap(), trade_instance);
    assert_eq!(
        reader()[&id].bars[&daily].period,
        BarPeriod::Calendar(periods::CalendarPeriod::Days(2))
    );
    assert_eq!(
        reader()[&id].bars[&weekly].period,
        BarPeriod::Calendar(periods::CalendarPeriod::Weeks(2))
    );
    let initial = reader()[&id].bars[&short].instance;
    client.subscribe_bars(subscribe(vec![short])).unwrap();
    assert_eq!(reader()[&id].bars[&short].instance, initial);
    client
        .unsubscribe_bars(&UnsubscribeBars::new(
            short,
            Some(client_id),
            Some(id.venue),
            Default::default(),
            0.into(),
            None,
            None,
        ))
        .unwrap();
    assert_eq!(
        reader()[&id].bars.keys().copied().collect::<Vec<_>>(),
        [long, daily, weekly]
    );
    let unsupported = test_bar_type(id, "1-SECOND");
    assert!(
        client
            .subscribe_bars(subscribe(vec![short, unsupported]))
            .is_err()
    );
    assert_eq!(reader()[&id].bars.len(), 3);
    client.subscribe_bars(subscribe(vec![short])).unwrap();
    assert!(reader()[&id].bars[&short].instance > initial);
    assert_eq!(
        reader()[&id].bars[&long].period,
        BarPeriod::Intraday(3600 * bar_schedule::SECOND)
    );
    // Use the fixed fixture for the missing-coverage case; production calendars extend annually.
    client.config.calendar = Arc::new(test_calendar());
    clock.borrow_mut().advance_time(
        trade_snapshot("20261231", "20261231", "09:00:00", 0, 100).received,
        true,
    );
    let pending = test_bar_type(id, "1-MINUTE");
    let error = client.subscribe_bars(subscribe(vec![pending])).unwrap_err();
    assert!(error.to_string().contains("does not cover"));
    assert!(!reader()[&id].bars.contains_key(&pending));
}
