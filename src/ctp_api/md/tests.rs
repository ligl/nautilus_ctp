use crate::{common::enums::CtpExchange, market_data::CtpTick};

use super::*;
use super::callback::raw_snapshot;
use super::super::protocol::put;

#[test]
fn md_recovery_classifies_only_supported_failure_facts() {
    use MdRecoveryAction::*;
    for reason in [0x1001, 0x1002, 0x2001, 0x2002] {
        let error = anyhow::Error::new(NativeSessionFailure::Disconnected(reason)).context("outer");
        assert_eq!(MdRecoveryAction::for_error(&error), TryNextFront);
    }
    let unspecified_disconnect = anyhow::Error::new(NativeSessionFailure::Disconnected(0));
    assert_eq!(MdRecoveryAction::for_error(&unspecified_disconnect),
        if cfg!(feature = "openctp") { TryNextFront } else { RetryCurrent });
    for failure in [NativeSessionFailure::Invalid, NativeSessionFailure::CallbackOverflow,
        NativeSessionFailure::Disconnected(0x2003), NativeSessionFailure::Disconnected(-1)] {
        assert_eq!(MdRecoveryAction::for_error(&failure.into()), RetryCurrent);
    }
    for failure in [MdBootstrapFailure::LocalSetup, MdBootstrapFailure::Credentials, MdBootstrapFailure::LoginIdentity] {
        assert_eq!(MdRecoveryAction::for_error(&failure.into()), Stop);
    }
    assert_eq!(MdRecoveryAction::for_error(&MdBootstrapFailure::ConnectTimeout.into()), TryNextFront);
    assert_eq!(MdRecoveryAction::for_error(&MdBootstrapFailure::LoginTimeout.into()), TryNextFront);
    for error_id in [3, 4, 11, 12, 48, 49, 63, 64, 75, 131, 132, 140, 145, 4042, 4043, 4060] {
        let response = Response { request_id: LOGIN_ID, error_id, last: true };
        let error = check_login_response(response).unwrap_err();
        assert_eq!(MdRecoveryAction::for_error(&error), Stop);
        assert_eq!(MdRecoveryAction::for_error(&response.check("MD subscribe").unwrap_err()), RetryCurrent);
    }
    for error_id in [5, 35, 99999] {
        let error = check_login_response(Response { request_id: LOGIN_ID, error_id, last: true }).unwrap_err();
        assert_eq!(MdRecoveryAction::for_error(&error), RetryCurrent);
    }
    assert_eq!(MdRecoveryAction::for_error(&check_send(-3, "MD login").unwrap_err()), RetryCurrent);
    let error = anyhow::Error::new(NativeReleaseError::Unconfirmed).context(MdBootstrapFailure::LocalSetup);
    assert_eq!(MdRecoveryAction::for_error(&error), Stop);
    assert_eq!(MdRecoveryAction::for_error(&anyhow::anyhow!("CTP MD front connection timed out")), RetryCurrent);
}

#[tokio::test]
async fn md_login_validates_supplied_identity_and_current_native_session() {
    let (sink, mut events) = callback_queue(4);
    let validity = sink.validity();
    let mut callbacks = Callbacks {
        events: sink,
    };
    callbacks.on_front_connected();
    assert!(matches!(events.next().await.unwrap(), Event::Connected));
    let mut row = CThostFtdcRspUserLoginField::default();
    put(&mut row.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut row.UserID, "test", "UserID").unwrap();
    put(&mut row.TradingDay, "20261207", "TradingDay").unwrap();
    callbacks.on_rsp_user_login(Some(&row), None, 1, true);
    let Event::Login(response, login) = events.next().await.unwrap() else {
        panic!("Expected owned MD login reply");
    };
    let mut login = login.unwrap();
    fn validate(response: Response, login: Option<&MdLogin>) -> Result<bool> {
        validate_login_reply(response, login, "9999", "test")
    }
    assert!(validate(response, Some(&login)).unwrap());
    assert!(!validate(Response { request_id: 2, ..response }, Some(&login)).unwrap());
    assert_eq!(
        validate(Response { request_id: 0, ..response }, Some(&login)).unwrap(),
        cfg!(feature = "ctp")
    );
    assert!(!validate(Response { last: false, ..response }, Some(&login)).unwrap());
    assert_eq!(login.trading_day, "20261207");
    assert!(!validity.is_valid());
    login.trading_day.clear();
    assert!(validate(response, Some(&login)).unwrap());
    login.trading_day = "20260230".into();
    assert!(validate(response, Some(&login)).is_err());
    login.trading_day.clear();
    login.broker_id = "wrong".into();
    assert!(validate(response, Some(&login)).is_err());
    assert!(validate(response, None).is_err());
    assert!(validate(Response { error_id: 7, ..response }, None).is_err());

    callbacks.on_front_disconnected(4097);
    assert!(validity.confirm_login().is_err());
    assert!(!validity.is_valid());
}

#[test]
fn md_login_accepts_missing_echoes_but_rejects_conflicting_identity() {
    let response = Response { request_id: LOGIN_ID, error_id: 0, last: true };
    for broker in ["", "9999", "wrong"] {
        for user in ["", "test", "wrong"] {
            let login = MdLogin {
                broker_id: broker.into(),
                user_id: user.into(),
                trading_day: "20261207".into(),
            };
            let result = validate_login_reply(response, Some(&login), "9999", "test");
            if broker == "wrong" || user == "wrong" {
                let error = result.unwrap_err();
                assert_eq!(MdRecoveryAction::for_error(&error), MdRecoveryAction::Stop);
            } else {
                assert!(result.unwrap());
            }
        }
    }
    let login = MdLogin {
        broker_id: String::new(),
        user_id: String::new(),
        trading_day: "20261207".into(),
    };
    assert_eq!(
        validate_login_reply(Response { request_id: 0, ..response }, Some(&login), "9999", "test").unwrap(),
        cfg!(feature = "ctp"),
    );
    assert!(!validate_login_reply(Response { request_id: 2, ..response }, Some(&login), "9999", "test").unwrap());
    assert!(!validate_login_reply(Response { last: false, ..response }, Some(&login), "9999", "test").unwrap());
    assert!(validate_login_reply(Response { error_id: 7, ..response }, Some(&login), "9999", "test").is_err());
    assert!(validate_login_reply(response, None, "9999", "test").is_err());
}

#[tokio::test]
async fn md_disconnect_reason_is_available_before_callback_dequeue() {
    let (sink, mut events) = callback_queue(4);
    let validity = sink.validity();
    let mut callbacks = Callbacks { events: sink };
    callbacks.on_front_connected();
    assert!(matches!(events.next().await.unwrap(), Event::Connected));
    validity.confirm_login().unwrap();

    callbacks.on_front_disconnected(0x2001);
    assert!(!validity.is_valid());
    assert_eq!(validity.failure(), NativeSessionFailure::Disconnected(0x2001));
    assert_eq!(events.queued(), 1);
    assert!(matches!(events.next().await.unwrap(), Event::Disconnected(0x2001)));
}

#[test]
fn quote_events_carry_one_inline_raw_payload() {
    use std::mem::{align_of, size_of};
    let raw = size_of::<RawMarketData>();
    let quote = size_of::<MdEvent>();
    let event = size_of::<Event>();
    // Rust's exact repr is not an ABI. Check the relative contract:
    // each enum owns one raw payload, not a pointer or a second frame.
    assert!((raw..=raw + 2 * align_of::<MdEvent>()).contains(&quote));
    assert!((quote..=quote + 2 * align_of::<Event>()).contains(&event));
    println!("MD_EVENT_LAYOUT raw={raw} quote={quote} event={event}");
}

#[cfg(feature = "hotpath-alloc")]
#[test]
fn quote_event_construction_preserves_allocation_free_copy() {
    let mut sdk = CThostFtdcDepthMarketDataField::default();
    put(&mut sdk.InstrumentID, "rb2701", "InstrumentID").unwrap();
    put(&mut sdk.ExchangeID, "SHFE", "ExchangeID").unwrap();
    sdk.LastPrice = 3100.0;
    sdk.Volume = 42;
    let (event, counts) = crate::hotpath_alloc::measure(|| {
        Event::Md(MdEvent::Quote(raw_snapshot(std::hint::black_box(&sdk), 100.into())))
    });
    let Event::Md(MdEvent::Quote(raw)) = event else {
        panic!("Expected one owned MD callback");
    };
    assert_eq!(raw.sdk_instrument_id.as_str(), "rb2701");
    assert_eq!(raw.last_price, Some(3100.0));
    assert_eq!(raw.volume, 42);
    // The queue itself may allocate blocks; this isolates the snapshot and
    // the enum wrappers without imposing a queue allocator policy.
    assert_eq!(counts.alloc_calls + counts.zeroed_calls + counts.realloc_calls, 0);
}

#[cfg(feature = "hotpath-alloc")]
#[test]
#[ignore = "opt-in Release allocation benchmark"]
fn benchmark_hotpath_alloc_md_ingress() -> Result<()> {
    let mut sdk = CThostFtdcDepthMarketDataField::default();
    put(&mut sdk.InstrumentID, "rb2701", "InstrumentID")?;
    put(&mut sdk.ExchangeID, "SHFE", "ExchangeID")?;
    put(&mut sdk.ExchangeInstID, "rb2701", "ExchangeInstID")?;
    put(&mut sdk.TradingDay, "20261214", "TradingDay")?;
    put(&mut sdk.ActionDay, "20261214", "ActionDay")?;
    put(&mut sdk.UpdateTime, "09:00:00", "UpdateTime")?;
    sdk.LastPrice = 3100.0;
    sdk.Volume = 42;
    let mut total = crate::hotpath_alloc::Counts::default();
    for _ in 0..1024 {
        std::hint::black_box(raw_snapshot(&sdk, 100.into()));
    }
    for _ in 0..20_000 {
        let (raw, counts) = crate::hotpath_alloc::measure(|| {
            raw_snapshot(std::hint::black_box(&sdk), 100.into())
        });
        total.add(counts);
        assert_eq!(raw.sdk_instrument_id.as_str(), "rb2701");
        assert_eq!(raw.trading_day.as_str(), "20261214");
        assert_eq!(raw.last_price, Some(3100.0));
    }
    crate::hotpath_alloc::report("md_raw_snapshot", 1, 20_000, total);
    // Source-copy allocation contract only; queue/FFI/SDK excluded.
    assert_eq!(total.alloc_calls + total.zeroed_calls + total.realloc_calls, 0);
    Ok(())
}

#[test]
fn distinguishes_a_missing_exchange_from_an_unknown_code() {
    let mut sdk = CThostFtdcDepthMarketDataField::default();
    assert_eq!(raw_snapshot(&sdk, 100.into()).exchange().unwrap(), None);
    put(&mut sdk.ExchangeID, "DCE", "ExchangeID").unwrap();
    assert_eq!(raw_snapshot(&sdk, 100.into()).exchange().unwrap(), Some(CtpExchange::Dce));
    put(&mut sdk.ExchangeID, "X", "ExchangeID").unwrap();
    let raw = raw_snapshot(&sdk, 100.into());
    assert_eq!(raw.exchange_id.as_str(), "X");
    assert!(raw.exchange().is_err());
}

#[tokio::test]
async fn depth_callback_transfers_one_owned_raw_event_per_callback() {
    let (sink, mut events) = callback_queue(4);
    let mut callbacks = Callbacks { events: sink };
    let mut sdk = CThostFtdcDepthMarketDataField {
        LastPrice: 3100.0,
        BidPrice1: f64::MAX,
        BidVolume1: 5,
        Volume: 42,
        ..Default::default()
    };
    put(&mut sdk.InstrumentID, "rb2701", "InstrumentID").unwrap();
    put(&mut sdk.ExchangeID, "X", "ExchangeID").unwrap();
    callbacks.on_rtn_depth_market_data(Some(&sdk));
    assert_eq!(events.queued(), 1);

    // The native SDK may reuse the same row for the next callback.
    sdk.LastPrice = 3101.0;
    sdk.Volume = 43;
    callbacks.on_rtn_depth_market_data(Some(&sdk));
    assert_eq!(events.queued(), 2);
    let Event::Md(MdEvent::Quote(raw)) = events.next().await.unwrap() else {
        panic!("Expected one owned MD callback");
    };
    assert_eq!(raw.sdk_instrument_id.as_str(), "rb2701");
    assert_eq!(raw.exchange_id.as_str(), "X");
    assert!(raw.exchange().is_err());
    assert_eq!(raw.last_price, Some(3100.0));
    assert_eq!(raw.volume, 42);
    assert_eq!(raw.bids[0].price, Some(f64::MAX));
    assert_eq!(raw.bids[0].volume, 5);
    assert_eq!(events.queued(), 1);

    let Event::Md(MdEvent::Quote(next)) = events.next().await.unwrap() else {
        panic!("Expected second owned MD callback");
    };
    assert_eq!(next.sdk_instrument_id.as_str(), raw.sdk_instrument_id.as_str());
    assert_eq!(next.last_price, Some(3101.0));
    assert_eq!(next.volume, 43);
    assert_eq!(events.queued(), 0);
}

#[test]
fn raw_market_data_keeps_native_precision_and_unavailable_fields() {
    let sdk = CThostFtdcDepthMarketDataField {
        LastPrice: f64::MAX,
        PreClosePrice: f64::NAN,
        BidPrice4: 1.234_567_890_123_456_7,
        BidVolume4: 7,
        ..Default::default()
    };
    let id = "rb2701-XSGE.CTP".parse().unwrap();
    let raw = raw_snapshot(&sdk, 100.into()).into_tick(id, None);
    assert_eq!(raw.last_price, Some(f64::MAX));
    assert_eq!(raw.prev_close_price, None);
    assert_eq!(raw.bids[3].price, Some(sdk.BidPrice4));
    assert_eq!(raw.bids[3].volume, 7);
    assert_eq!(raw.exchange_timestamp, None);
    let json = serde_json::to_string(&raw).unwrap();
    assert_eq!(serde_json::from_str::<CtpTick>(&json).unwrap(), raw);
    assert_ne!(
        CtpTick::data_type(id),
        CtpTick::data_type("bu2701-XSGE.CTP".parse().unwrap()),
    );
}

#[test]
fn subscription_reply_resolves_terminal_row_without_symbol() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    let row = Response { request_id: 0, error_id: 0, last: false };
    assert!(state.acknowledge(true, row, Some("rb2701"))
        .unwrap().is_none());
    assert!(state.pending.is_some());
    let final_row = Response { last: true, ..row };
    let event = state.acknowledge(true, final_row, None).unwrap();
    assert!(matches!(event, Some(MdEvent::SubscriptionAck { subscribe: true, error_id: 0, symbol }) if symbol == "rb2701"));
    assert!(state.pending.is_none());
    assert!(state.acknowledge(true, final_row, None).is_err());
}

#[test]
fn subscription_reply_must_match_direction_and_symbol() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    let row = Response { request_id: 0, error_id: 0, last: false };
    assert!(state.acknowledge(false, row, Some("rb2701")).is_err());
    assert!(state.acknowledge(true, row, Some("cu2701")).is_err());
    assert!(state.pending.is_some());
}

#[test]
fn subscription_error_does_not_finish_request_before_terminal_reply() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    let row = Response { request_id: 0, error_id: 6000, last: false };
    assert!(state.acknowledge(true, row, Some("rb2701"))
        .unwrap().is_none());
    assert!(state.pending.is_some());
    let final_row = Response { error_id: 0, last: true, ..row };
    let event = state.acknowledge(true, final_row, None).unwrap();
    assert!(matches!(event, Some(MdEvent::SubscriptionAck { subscribe: true, error_id: 6000, symbol }) if symbol == "rb2701"));
    assert!(state.pending.is_none());
}

#[tokio::test(start_paused = true)]
async fn subscription_receive_cancellation_does_not_restart_the_deadline() {
    let (_sink, mut events) = callback_queue(4);
    let timeout = Duration::from_secs(4);
    let pending = PendingSubscription::new("rb2701", true, timeout);
    let started = time::Instant::now();
    for _ in 0..3 {
        assert!(time::timeout(Duration::from_secs(1), MdSession::receive_callback(&mut events, Some(&pending)))
            .await.is_err());
    }
    let error = MdSession::receive_callback(&mut events, Some(&pending)).await.err().unwrap();
    assert!(error.to_string().contains("acknowledgement timed out"));
    assert_eq!(time::Instant::now() - started, timeout);
    assert!(pending.ensure_not_expired().is_err());
}

#[tokio::test(start_paused = true)]
async fn pending_subscription_consumes_only_one_callback_per_receive() {
    let (sink, mut events) = callback_queue(4);
    let pending = PendingSubscription::new("rb2701", true, Duration::from_secs(4));
    let response = Response { request_id: 0, error_id: 0, last: false };
    sink.emit(Event::Subscription(true, response, Some("rb2701".into())));
    sink.emit(Event::Subscription(true, Response { last: true, ..response }, None));
    assert!(matches!(MdSession::receive_callback(&mut events, Some(&pending)).await.unwrap(),
        Event::Subscription(true, Response { last: false, .. }, _)));
    assert_eq!(events.queued(), 1);
    assert!(matches!(MdSession::receive_callback(&mut events, Some(&pending)).await.unwrap(),
        Event::Subscription(true, Response { last: true, .. }, _)));
    assert_eq!(events.queued(), 0);
}

#[tokio::test(start_paused = true)]
async fn expired_subscription_does_not_consume_a_buffered_acknowledgement() {
    let (sink, mut events) = callback_queue(4);
    let timeout = Duration::from_secs(2);
    let pending = PendingSubscription::new("rb2701", true, timeout);
    time::sleep(timeout).await;
    sink.emit(Event::Subscription(true, Response {
        request_id: 0, error_id: 0, last: true,
    }, None));
    assert!(MdSession::receive_callback(&mut events, Some(&pending)).await.is_err());
    assert_eq!(events.queued(), 1);
}

fn terminal_subscription_response(error_id: i32) -> Response {
    Response { request_id: 0, error_id, last: true }
}

fn begin_subscription(state: &mut MdSubscriptions) {
    let (symbol, subscribe) = state.next_change().expect("subscription change");
    let mut pending = PendingSubscription::new(symbol, subscribe, Duration::from_secs(1));
    if subscribe {
        pending.instance = state.desired.get(symbol).copied();
    }
    state.pending = Some(pending);
}

#[test]
fn native_subscription_intents_coalesce_without_a_request_queue() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    state.set_desired("rb2701", Some(1));
    state.set_desired("rb2701", None);
    assert!(state.is_unsubscribed());
    assert_eq!(state.next_change(), None);
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    state.set_desired("m2701", Some(1));
    assert_eq!(state.next_change(), None);
    state.set_desired("rb2701", None);
    assert!(!state.is_unsubscribed());
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    assert!(!state.accepts("rb2701"));
    assert_eq!(state.next_change(), Some(("rb2701", false)));
    begin_subscription(&mut state);
    state.acknowledge(false, terminal_subscription_response(0), None).unwrap();
    assert_eq!(state.next_change(), Some(("m2701", true)));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    assert!(state.accepts("m2701"));
    state.set_desired("m2701", None);
    begin_subscription(&mut state);
    assert!(!state.is_unsubscribed());
    state.acknowledge(false, terminal_subscription_response(0), None).unwrap();
    assert!(state.is_unsubscribed());
}

#[test]
fn stable_subscription_scan_can_be_cleared_until_actual_intent_changes() {
    let mut state = MdSubscriptions::default();
    assert!(!state.dirty);
    state.set_desired("rb2701", Some(1));
    assert!(state.dirty);
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    assert!(state.dirty);
    assert_eq!(state.next_change(), None);
    // The actual sender clears dirty only after a complete no-diff scan.
    state.dirty = false;
    state.set_desired("rb2701", Some(1));
    state.set_desired("m2701", None);
    assert!(!state.dirty);
    assert!(state.accepts("rb2701"));
    state.set_desired("rb2701", Some(2));
    assert!(state.dirty);
    assert_eq!(state.next_change(), None);
    state.dirty = false;
    state.set_desired("rb2701", None);
    assert_eq!(state.next_change(), Some(("rb2701", false)));
}

#[test]
fn subscription_rejection_is_local_and_duplicate_intent_does_not_retry() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(6000), None).unwrap();
    state.set_desired("rb2701", Some(1));
    assert!(!state.accepts("rb2701"));
    assert_eq!(state.next_change(), None);
    state.set_desired("m2701", Some(1));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    assert!(state.accepts("m2701"));
    state.set_desired("rb2701", None);
    state.set_desired("rb2701", Some(1));
    assert_eq!(state.next_change(), Some(("rb2701", true)));
    // Reconnect uses a fresh native generation; replay current caller intent.
    let mut next = MdSubscriptions::default();
    next.set_desired("m2701", Some(1));
    assert_eq!(next.next_change(), Some(("m2701", true)));
}

#[test]
fn newer_native_intent_retries_only_the_obsolete_rejection() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    state.set_desired("rb2701", Some(2));
    state.acknowledge(true, terminal_subscription_response(6000), None).unwrap();
    assert!(!state.accepts("rb2701"));
    assert_eq!(state.next_change(), Some(("rb2701", true)));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(6000), None).unwrap();
    state.set_desired("rb2701", Some(2));
    assert_eq!(state.next_change(), None);
    state.set_desired("rb2701", Some(3));
    assert_eq!(state.next_change(), Some(("rb2701", true)));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    state.set_desired("rb2701", Some(4));
    assert!(state.accepts("rb2701"));
    assert_eq!(state.next_change(), None);
}

#[test]
fn pending_native_unsubscribe_does_not_admit_old_generation_quotes() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    state.set_desired("rb2701", None);
    begin_subscription(&mut state);
    state.set_desired("rb2701", Some(2));
    assert!(!state.accepts("rb2701"));
    state.acknowledge(false, terminal_subscription_response(0), None).unwrap();
    assert!(!state.accepts("rb2701"));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    assert!(state.accepts("rb2701"));
}

#[test]
fn rejected_unsubscribe_does_not_claim_venue_subscription_is_gone() {
    let mut state = MdSubscriptions::default();
    state.set_desired("rb2701", Some(1));
    begin_subscription(&mut state);
    state.acknowledge(true, terminal_subscription_response(0), None).unwrap();
    state.set_desired("rb2701", None);
    begin_subscription(&mut state);
    assert!(state.acknowledge(false, terminal_subscription_response(6000), None).is_err());
    assert!(!state.is_unsubscribed());
    assert!(!state.accepts("rb2701"));
}
