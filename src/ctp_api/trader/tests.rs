use super::*;
use super::query::{FIRST_QUERY_ID, QUERY_INTERVAL};

#[tokio::test]
async fn funds_and_investor_rows_require_the_explicit_native_binding() {
    let (sink, mut events) = callback_queue(4);
    let mut callbacks = Callbacks {
        events: sink,
        private_update: Arc::new(AtomicBool::new(false)),
        session_valid: Arc::new(NativeSessionValidity::valid_for_test()),
    };
    let login = TraderLogin {
        broker_id: "9999".into(),
        user_id: "login".into(),
        trading_day: "20261207".into(),
        front_id: 1,
        session_id: 2,
        max_order_ref: "3".into(),
    };
    let binding = AccountBinding {
        investor_id: "investor".into(),
        account_id: "funds".into(),
    };
    let mut raw = CThostFtdcTradingAccountField::default();
    put(&mut raw.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw.AccountID, "funds", "AccountID").unwrap();
    put(&mut raw.TradingDay, "20261207", "TradingDay").unwrap();
    put(&mut raw.CurrencyID, "CNY", "CurrencyID").unwrap();
    callbacks.on_rsp_qry_trading_account(Some(&raw), None, 3, true);
    let Event::Account(response, Some(mut account)) = events.next().await.unwrap() else {
        panic!("Expected owned account reply");
    };
    assert!(response.last);
    account.validate(&login, &binding.account_id).unwrap();
    assert!(account.validate(&login, &login.user_id).is_err());
    account.trading_day = "20261208".into();
    assert!(account.validate(&login, &binding.account_id).is_err());
    account.trading_day = login.trading_day.clone();
    account.broker_id = "other".into();
    assert!(account.validate(&login, &binding.account_id).is_err());
    account.broker_id = login.broker_id.clone();
    account.snapshot.currency_id = "USD".into();
    assert!(account.validate(&login, &binding.account_id).is_err());

    let mut raw_order = CThostFtdcOrderField::default();
    put(&mut raw_order.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw_order.InvestorID, "investor", "InvestorID").unwrap();
    put(&mut raw_order.AccountID, "funds", "AccountID").unwrap();
    put(&mut raw_order.CurrencyID, "CNY", "CurrencyID").unwrap();
    callbacks.on_rsp_qry_order(Some(&raw_order), None, 4, true);
    let Event::Order(_, Some(mut order)) = events.next().await.unwrap() else {
        panic!("Expected scoped order reply");
    };
    order.validate(&login, &binding).unwrap();
    order.investor_id = login.user_id.clone();
    assert!(order.validate(&login, &binding).is_err());
    order.investor_id = binding.investor_id.clone();
    order.account_id = Some("wrong".into());
    assert!(order.validate(&login, &binding).is_err());
    order.account_id = Some(binding.account_id.clone());
    order.invest_unit_id = "unit".into();
    assert!(order.validate(&login, &binding).is_err());

    let mut raw_position = CThostFtdcInvestorPositionField::default();
    put(&mut raw_position.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw_position.InvestorID, "investor", "InvestorID").unwrap();
    callbacks.on_rsp_qry_investor_position(Some(&raw_position), None, 5, true);
    let Event::Position(_, Some(position)) = events.next().await.unwrap() else {
        panic!("Expected scoped position reply");
    };
    position.validate(&login, &binding).unwrap();

    let mut raw_trade = CThostFtdcTradeField::default();
    put(&mut raw_trade.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw_trade.InvestorID, "other", "InvestorID").unwrap();
    callbacks.on_rsp_qry_trade(Some(&raw_trade), None, 6, true);
    let Event::Trade(_, Some(trade)) = events.next().await.unwrap() else {
        panic!("Expected scoped trade reply");
    };
    assert!(trade.validate(&login, &binding).is_err());
}

#[test]
fn trader_handle_is_valid_only_after_login_and_cannot_be_revived() {
    let state = NativeSessionValidity::new();
    assert!(!state.is_valid());
    assert!(state.confirm_login().is_err());
    state.front_connected();
    assert!(!state.is_valid());
    state.confirm_login().unwrap();
    assert!(state.is_valid());
    state.invalidate();
    state.front_connected();
    assert!(state.confirm_login().is_err());
    assert!(!state.is_valid());

    let state = NativeSessionValidity::new();
    state.front_connected();
    state.invalidate();
    assert!(state.confirm_login().is_err());
    assert!(!state.is_valid());

    let state = NativeSessionValidity::new();
    state.front_connected();
    state.front_connected();
    assert!(state.confirm_login().is_err());

    let state = NativeSessionValidity::new();
    state.front_connected();
    state.confirm_login().unwrap();
    state.mark_overflow();
    assert!(!state.is_valid());
}

#[tokio::test]
async fn trader_callbacks_preserve_authentication_and_login_facts() {
    use crate::config::CtpAuthentication;

    let (sink, mut events) = callback_queue(4);
    let validity = sink.validity();
    let mut callbacks = Callbacks {
        events: sink,
        private_update: Arc::new(AtomicBool::new(false)),
        session_valid: Arc::clone(&validity),
    };
    let config = CtpTraderConfig {
        front: CtpFrontConfig {
            library: "unused".into(),
            address: "tcp://127.0.0.1:1".into(),
            production_mode: false,
        },
        credentials: CtpCredentials {
            broker_id: "9999".into(),
            user_id: "test".into(),
            password: "test".into(),
        },
        authentication: Some(CtpAuthentication {
            app_id: "test_app".into(),
            auth_code: "test".into(),
        }),
    };
    callbacks.on_front_connected();
    assert!(matches!(events.next().await.unwrap(), Event::Connected));

    let mut raw_auth = CThostFtdcRspAuthenticateField::default();
    put(&mut raw_auth.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw_auth.UserID, "test", "UserID").unwrap();
    put(&mut raw_auth.AppID, "test_app", "AppID").unwrap();
    callbacks.on_rsp_authenticate(Some(&raw_auth), None, AUTHENTICATE_ID, true);
    let Event::Authentication(response, Some(mut auth)) = events.next().await.unwrap() else {
        panic!("Expected owned authentication reply");
    };
    assert_eq!(response.request_id, AUTHENTICATE_ID);
    assert!(response.last);
    auth.validate(&config).unwrap();
    auth.app_id = "other".into();
    assert!(auth.validate(&config).is_err());

    let mut raw_login = CThostFtdcRspUserLoginField::default();
    put(&mut raw_login.BrokerID, "9999", "BrokerID").unwrap();
    put(&mut raw_login.UserID, "test", "UserID").unwrap();
    put(&mut raw_login.TradingDay, "20261207", "TradingDay").unwrap();
    put(&mut raw_login.MaxOrderRef, "123", "MaxOrderRef").unwrap();
    raw_login.FrontID = 7;
    raw_login.SessionID = 42;
    callbacks.on_rsp_user_login(Some(&raw_login), None, LOGIN_ID, true);
    let Event::Login(response, Some(mut login)) = events.next().await.unwrap() else {
        panic!("Expected owned login reply");
    };
    assert_eq!(response.request_id, LOGIN_ID);
    assert!(response.last);
    login.validate(&config.credentials).unwrap();
    assert_eq!((login.front_id, login.session_id), (7, 42));
    assert_eq!(login.max_order_ref, "123");
    assert!(!validity.is_valid());

    login.trading_day = "20260230".into();
    assert!(login.validate(&config.credentials).is_err());
    login.trading_day = "20261207".into();
    login.user_id = "other".into();
    assert!(login.validate(&config.credentials).is_err());

    callbacks.on_front_disconnected(4097);
    assert!(validity.confirm_login().is_err());
    assert!(!validity.is_valid());
}

#[rstest::rstest]
#[case(-2)]
#[case(-3)]
#[tokio::test(start_paused = true)]
async fn query_attempts_share_pacing_and_retry_with_a_fresh_id(#[case] flow_control: i32) {
    let (sink, mut events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut pacing = QueryPacing::new();
    let started = time::Instant::now();

    let initial = pacing
        .send(&mut events, "account query", |id| {
            assert_eq!(id, FIRST_QUERY_ID);
            assert_eq!(time::Instant::now(), started);
            0
        })
        .await
        .unwrap();
    assert_eq!(initial, FIRST_QUERY_ID);

    let mut attempts = Vec::new();
    let accepted = pacing
        .send(&mut events, "position query", |id| {
            attempts.push((id, started.elapsed()));
            if attempts.len() == 1 { flow_control } else { 0 }
        })
        .await
        .unwrap();
    assert_eq!(accepted, FIRST_QUERY_ID + 2);
    assert_eq!(
        attempts,
        [
            (FIRST_QUERY_ID + 1, QUERY_INTERVAL),
            (FIRST_QUERY_ID + 2, QUERY_INTERVAL * 2),
        ]
    );
}

#[rstest::rstest]
#[case(-3, 2)]
#[case(-1, 1)]
#[tokio::test(start_paused = true)]
async fn query_retry_is_bounded_and_excludes_other_errors(
    #[case] code: i32,
    #[case] expected: u32,
) {
    let (sink, mut events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut pacing = QueryPacing::new();
    let mut sent = 0;
    let result = pacing
        .send(&mut events, "trade query", |_| {
            sent += 1;
            code
        })
        .await;
    assert_eq!(sent, expected);
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("CTP trade query returned {code}")
    );
}

#[tokio::test(start_paused = true)]
async fn a_disconnect_during_flow_control_wait_prevents_resend() {
    let (sink, mut events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut pacing = QueryPacing::new();
    let mut sent = 0;
    let result = pacing
        .send(&mut events, "order query", |_| {
            sent += 1;
            sink.emit(Event::Disconnected(4097));
            -3
        })
        .await;
    assert_eq!(sent, 1);
    assert_eq!(
        result.unwrap_err().to_string(),
        "CTP Trader disconnected (4097)"
    );
}

#[tokio::test(start_paused = true)]
async fn query_timeout_cancels_the_scheduled_resend() {
    let (sink, mut events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut pacing = QueryPacing::new();
    let mut sent = 0;
    let result = time::timeout(
        QUERY_INTERVAL / 2,
        pacing.send(&mut events, "order query", |_| {
            sent += 1;
            -3
        }),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(sent, 1);
}

#[test]
fn unsuccessful_query_scope_retires_generation_but_success_preserves_it() {
    let validity = Arc::new(NativeSessionValidity::valid_for_test());
    QueryGuard::new(&validity).complete().unwrap();
    assert!(validity.is_valid());
    drop(QueryGuard::new(&validity));
    assert!(!validity.is_valid());
    assert!(QueryGuard::new(&validity).complete().is_err());
}

#[tokio::test(start_paused = true)]
async fn cancelled_query_scope_invalidates_previously_issued_health() {
    let health = TraderHealth::for_test();
    let validity = Arc::clone(&health.session_valid);
    let result = time::timeout(Duration::from_secs(1), async {
        let _guard = QueryGuard::new(&validity);
        std::future::pending::<()>().await;
    }).await;
    assert!(result.is_err());
    assert!(!health.is_current());
}

#[tokio::test(start_paused = true)]
async fn pacing_does_not_submit_after_generation_is_invalidated() {
    let (sink, mut events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut pacing = QueryPacing::new();
    pacing.send(&mut events, "initial query", |_| 0).await.unwrap();
    let (result, ()) = tokio::join!(
        pacing.send(&mut events, "next query", |_| panic!("invalid generation submitted")),
        async {
            time::sleep(QUERY_INTERVAL / 2).await;
            validity.invalidate();
        },
    );
    assert!(result.is_err());
}

#[tokio::test]
async fn order_callbacks_keep_the_exchange_identity_and_signal_private_updates() {
    let (sink, mut events) = callback_queue(3);
    let private_update = Arc::new(AtomicBool::new(false));
    let mut callbacks = Callbacks {
        events: sink,
        private_update: Arc::clone(&private_update),
        session_valid: Arc::new(NativeSessionValidity::valid_for_test()),
    };
    let mut raw = CThostFtdcOrderField {
        OrderSubmitStatus: THOST_FTDC_OSS_Accepted as i8,
        OrderStatus: THOST_FTDC_OST_NoTradeQueueing as i8,
        OrderPriceType: THOST_FTDC_OPT_LimitPrice as i8,
        TimeCondition: THOST_FTDC_TC_GFD as i8,
        VolumeCondition: THOST_FTDC_VC_AV as i8,
        ContingentCondition: THOST_FTDC_CC_Immediately as i8,
        ForceCloseReason: THOST_FTDC_FCC_NotForceClose as i8,
        Direction: THOST_FTDC_D_Sell as i8,
        LimitPrice: 3238.0,
        VolumeTotalOriginal: 2,
        VolumeTotal: 2,
        ..Default::default()
    };
    put(&mut raw.InstrumentID, "m2701", "InstrumentID").unwrap();
    put(&mut raw.ExchangeID, "DCE", "ExchangeID").unwrap();
    put(&mut raw.OrderSysID, "     123", "OrderSysID").unwrap();
    put(&mut raw.CombOffsetFlag, "0", "CombOffsetFlag").unwrap();
    put(&mut raw.CombHedgeFlag, "1", "CombHedgeFlag").unwrap();
    callbacks.on_rsp_qry_order(Some(&raw), None, 8, false);
    callbacks.on_rsp_qry_order(None, None, 8, true);
    assert!(!private_update.load(Ordering::Acquire));
    callbacks.on_rtn_order(Some(&raw));
    assert!(private_update.load(Ordering::Acquire));

    let Event::Order(response, Some(scoped)) = events.next().await.unwrap() else {
        panic!("Expected an owned order snapshot");
    };
    assert_eq!(response.request_id, 8);
    assert!(!response.last);
    let order = scoped.row;
    assert_eq!(order.exchange.unwrap(), CtpExchange::Dce);
    assert_eq!(order.system_id, "123");
    assert_eq!(order.instrument, "m2701");
    assert_eq!(order.state, Some(OrderState::Resting));
    assert!(order.is_speculative_limit_day);
    assert_eq!(order.offset, Some(Offset::Open));
    assert!(matches!(order.side, Some(OrderSide::Sell)));
    assert!(
        matches!(events.next().await.unwrap(), Event::Order(response, None) if response.last)
    );
    assert!(matches!(events.next().await.unwrap(), Event::PrivateUpdate));
}
