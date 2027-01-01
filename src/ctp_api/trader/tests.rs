use super::*;
use super::{
    bootstrap::{AUTHENTICATE_ID, LOGIN_ID, TraderSessionPurpose},
    callback::Callbacks,
    query::{FIRST_REQUEST_ID, MAX_PRIVATE_OBSERVATIONS, QUERY_INTERVAL, QueryGuard},
};
use super::super::{
    callback::callback_queue, native::NativeFrontSlot, protocol::put,
};
use anyhow::{Context, ensure};
use ctp2rs::v1alpha1::*;
use rust_decimal::Decimal;
use std::{sync::atomic::Ordering, time::Duration};
use crate::{
    common::{credential::CtpCredentials, enums::{CtpExchange, future_id, split_future_id}},
    config::{CtpFrontConfig, CtpTraderConfig},
};

impl<T> std::ops::DerefMut for InvestorRow<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.row
    }
}

impl InvestorRow<TradeSnapshot> {
    pub(crate) fn trade_for_test(row: TradeSnapshot, broker: &str, investor: &str) -> Self {
        Self { broker_id: broker.into(), investor_id: investor.into(), invest_unit_id: String::new(),
            account_id: None, currency_id: None, raw_system_id: None, row }
    }
}

impl InvestorRow<OrderSnapshot> {
    pub(crate) fn order_for_test(row: OrderSnapshot, broker: &str, investor: &str,
        account: &str, raw_system_id: &str) -> Self {
        Self {
            broker_id: broker.into(), investor_id: investor.into(), invest_unit_id: String::new(),
            account_id: Some(account.into()), currency_id: Some("CNY".into()),
            raw_system_id: Some(raw_system_id.into()), row,
        }
    }
}

impl TraderSessionEvidence {
    pub(crate) fn for_test() -> Self {
        Self {
            command_revision: Arc::new(AtomicU64::new(0)),
            private_revision: Arc::new(AtomicU64::new(0)),
            session_valid: Arc::new(NativeSessionValidity::valid_for_test()),
        }
    }

    pub(crate) fn invalidate_for_test(&self) {
        self.session_valid.invalidate();
    }

    pub(crate) fn mark_private_update_for_test(&self) {
        self.private_revision.fetch_add(1, Ordering::AcqRel);
    }
}


#[tokio::test]
async fn funds_and_investor_rows_require_the_explicit_native_binding() {
    let (sink, mut events) = callback_queue(4);
    let mut callbacks = Callbacks {
        events: sink,
        private_revision: Arc::new(AtomicU64::new(0)),
        discovery: false,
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
    raw.PreBalance = 1000.0;
    raw.PreMargin = 100.0;
    raw.Deposit = 10.0;
    raw.Withdraw = 2.0;
    raw.CloseProfit = -5.0;
    raw.CashIn = 0.0;
    raw.Commission = 3.11;
    raw.CurrMargin = 200.0;
    raw.FrozenMargin = 20.0;
    raw.FrozenCash = f64::MAX;
    raw.FrozenCommission = 3.114;
    callbacks.on_rsp_qry_trading_account(Some(&raw), None, 3, true);
    let Event::Account(response, Some(mut account)) = events.next().await.unwrap() else {
        panic!("Expected owned account reply");
    };
    assert!(response.last);
    assert_eq!(account.snapshot.trading_day, "20261207");
    assert!(account.snapshot.received_at.as_u64() > 0);
    assert_eq!(account.snapshot.pre_balance, Some(Decimal::from(1000)));
    assert_eq!(account.snapshot.pre_margin, Some(Decimal::from(100)));
    assert_eq!(account.snapshot.deposit, Some(Decimal::from(10)));
    assert_eq!(account.snapshot.withdraw, Some(Decimal::from(2)));
    assert_eq!(account.snapshot.close_profit, Some(Decimal::from(-5)));
    assert_eq!(account.snapshot.cash_in, Some(Decimal::ZERO));
    assert_eq!(account.snapshot.commission, Some(Decimal::new(311, 2)));
    assert_eq!(account.snapshot.current_margin, Some(Decimal::from(200)));
    assert_eq!(account.snapshot.frozen_margin, Some(Decimal::from(20)));
    assert_eq!(account.snapshot.frozen_cash, None);
    assert_eq!(account.snapshot.frozen_commission, Some(Decimal::new(3114, 3)));
    account.validate(&login, &binding.account_id).unwrap();
    assert!(account.validate(&login, &login.user_id).is_err());
    account.snapshot.trading_day = "20261208".into();
    assert!(account.validate(&login, &binding.account_id).is_err());
    account.snapshot.trading_day = login.trading_day.clone();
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
        private_revision: Arc::new(AtomicU64::new(0)),
        discovery: false,
    };
    let config = CtpTraderConfig {
        front: CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into()],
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
    let (sink, events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(events);
    let mut pacing = TraderRequests::new();
    let started = time::Instant::now();

    let initial = pacing
        .send(&mut events, "account query", |id| {
            assert_eq!(id, FIRST_REQUEST_ID);
            assert_eq!(time::Instant::now(), started);
            0
        })
        .await
        .unwrap();
    assert_eq!(initial, FIRST_REQUEST_ID);

    let mut attempts = Vec::new();
    let accepted = pacing
        .send(&mut events, "position query", |id| {
            attempts.push((id, started.elapsed()));
            if attempts.len() == 1 { flow_control } else { 0 }
        })
        .await
        .unwrap();
    assert_eq!(accepted, FIRST_REQUEST_ID + 2);
    assert_eq!(
        attempts,
        [
            (FIRST_REQUEST_ID + 1, QUERY_INTERVAL),
            (FIRST_REQUEST_ID + 2, QUERY_INTERVAL * 2),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn command_request_ids_share_query_sequence_without_consuming_query_spacing() {
    let (sink, stream) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(stream);
    let mut requests = TraderRequests::new();
    let started = time::Instant::now();

    assert_eq!(requests.send(&mut events, "first query", |_| 0).await.unwrap(), FIRST_REQUEST_ID);
    let deadline = requests.next_query_at();
    assert_eq!(requests.reserve_id().unwrap(), FIRST_REQUEST_ID + 1);
    assert_eq!(requests.reserve_id().unwrap(), FIRST_REQUEST_ID + 2);
    assert_eq!(requests.next_query_at(), deadline);
    assert_eq!(time::Instant::now(), started);
    assert_eq!(requests.send(&mut events, "next query", |_| 0).await.unwrap(), FIRST_REQUEST_ID + 3);
    assert_eq!(time::Instant::now(), deadline);
}

#[rstest::rstest]
#[case(-3, 2)]
#[case(-1, 1)]
#[tokio::test(start_paused = true)]
async fn query_retry_is_bounded_and_excludes_other_errors(
    #[case] code: i32,
    #[case] expected: u32,
) {
    let (sink, events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(events);
    let mut pacing = TraderRequests::new();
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
    let (sink, events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(events);
    let mut pacing = TraderRequests::new();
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
    let (sink, events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(events);
    let mut pacing = TraderRequests::new();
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
    let session_evidence = TraderSessionEvidence::for_test();
    let validity = Arc::clone(&session_evidence.session_valid);
    let result = time::timeout(Duration::from_secs(1), async {
        let _guard = QueryGuard::new(&validity);
        std::future::pending::<()>().await;
    }).await;
    assert!(result.is_err());
    assert!(!session_evidence.initial_evidence_unchanged());
}

#[tokio::test(start_paused = true)]
async fn pacing_does_not_submit_after_generation_is_invalidated() {
    let (sink, events) = callback_queue(2);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut events = TraderEvents::new(events);
    let mut pacing = TraderRequests::new();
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
async fn order_callbacks_keep_the_exchange_identity_and_signal_private_revisions() {
    let (sink, mut events) = callback_queue(5);
    let private_revision = Arc::new(AtomicU64::new(0));
    let mut callbacks = Callbacks {
        events: sink,
        private_revision: Arc::clone(&private_revision),
        discovery: false,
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
        FrontID: 7,
        SessionID: -42,
        ..Default::default()
    };
    put(&mut raw.InstrumentID, "m2701", "InstrumentID").unwrap();
    put(&mut raw.ExchangeID, "DCE", "ExchangeID").unwrap();
    put(&mut raw.OrderSysID, "     123", "OrderSysID").unwrap();
    put(&mut raw.OrderRef, "27", "OrderRef").unwrap();
    put(&mut raw.CombOffsetFlag, "0", "CombOffsetFlag").unwrap();
    put(&mut raw.CombHedgeFlag, "1", "CombHedgeFlag").unwrap();
    callbacks.on_rsp_qry_order(Some(&raw), None, 8, false);
    callbacks.on_rsp_qry_order(None, None, 8, true);
    assert_eq!(private_revision.load(Ordering::Acquire), 0);
    callbacks.on_rtn_order(Some(&raw));
    raw.VolumeTotal = 1;
    callbacks.on_rtn_order(Some(&raw));
    let mut trade = CThostFtdcTradeField { Volume: 1, ..Default::default() };
    put(&mut trade.OrderRef, "27", "OrderRef").unwrap();
    put(&mut trade.TradeID, "71", "TradeID").unwrap();
    callbacks.on_rtn_trade(Some(&trade));
    assert_eq!(private_revision.load(Ordering::Acquire), 3);

    let Event::Order(response, Some(scoped)) = events.next().await.unwrap() else {
        panic!("Expected an owned order snapshot");
    };
    assert_eq!(response.request_id, 8);
    assert!(!response.last);
    let order = scoped.row;
    assert_eq!(order.exchange.unwrap(), CtpExchange::Dce);
    assert_eq!(order.system_id, "123");
    assert_eq!(order.local.front_id, 7);
    assert_eq!(order.local.session_id, -42);
    assert_eq!(order.local.order_ref, "27");
    assert!(order.local.is_complete());
    assert_eq!(order.order_status, THOST_FTDC_OST_NoTradeQueueing as i8);
    assert_eq!(order.order_submit_status, THOST_FTDC_OSS_Accepted as i8);
    assert_eq!(order.instrument, "m2701");
    assert_eq!(order.state, Some(OrderState::Resting));
    assert_eq!(order.limit_time_in_force, Some(nautilus_model::enums::TimeInForce::Day));
    assert_eq!(order.offset, Some(Offset::Open));
    assert!(matches!(order.side, Some(OrderSide::Sell)));
    assert!(
        matches!(events.next().await.unwrap(), Event::Order(response, None) if response.last)
    );
    let Event::Private(TraderPrivateEvent::Order(receipt, first)) = events.next().await.unwrap() else {
        panic!("Missing first private order");
    };
    assert!(receipt.as_u64() > 0);
    assert_eq!(first.row.remaining, 2);
    assert_eq!(first.row.local.order_ref, "27");
    let Event::Private(TraderPrivateEvent::Order(_, second)) = events.next().await.unwrap() else {
        panic!("Missing second private order");
    };
    assert_eq!(second.row.remaining, 1);
    let Event::Private(TraderPrivateEvent::Trade(_, trade)) = events.next().await.unwrap() else {
        panic!("Missing private trade");
    };
    assert_eq!(trade.row.trade_id, "71");
    assert_eq!(trade.row.order_ref, "27");
    assert_eq!(trade.row.quantity, 1);
}


/// Real read-only all-instrument query, deliberately excluded from normal
/// cargo test. Measures the existing owned-event transport with a test-only
/// larger bounded queue; does not implement or publish Provider load_all.
#[tokio::test]
#[ignore = "requires configured real CTP test front and trusted SDK"]
async fn instrument_discovery_native_probe() -> Result<()> {
    use std::{collections::{BTreeMap, BTreeSet}, env, hash::{DefaultHasher, Hash, Hasher}, time::Instant};
    use serde_json::json;

    let config = discovery_probe_config()?;
    let slot = NativeFrontSlot::default();
    let mut session = TraderSession::connect_for(
        &config, Duration::from_secs(12), &slot,
        TraderSessionPurpose::InstrumentQuery, 65_536,
    ).await?;
    let exchange_filter = env::var("CTP_DISCOVERY_EXCHANGE").unwrap_or_default();
    if !exchange_filter.is_empty() {
        let _: CtpExchange = exchange_filter.parse()?;
    }
    let result = time::timeout(Duration::from_secs(60), async {
        let mut request = CThostFtdcQryInstrumentField::default();
        if !exchange_filter.is_empty() {
            put(&mut request.ExchangeID, &exchange_filter, "ExchangeID")?;
        }
        let guard = QueryGuard::new(&session.session_valid);
        let start = Instant::now();
        let api: &TraderApi = &session.api;
        let request_id = session.requests.send(&mut session.events, "instrument discovery probe",
            |id| api.req_qry_instrument(&mut request, id)).await?;
        let mut rows = 0usize;
        let mut responses = 0usize;
        let mut unknown_exchange = 0usize;
        let mut unknown_by_exchange_class = BTreeMap::<String, usize>::new();
        let mut unknown_samples = BTreeMap::<String, Vec<serde_json::Value>>::new();
        let mut future_conversion_errors = 0usize;
        let mut conversion_samples = Vec::new();
        let mut future_facts = BTreeMap::<String, BTreeMap<String, String>>::new();
        let mut outside_filter = 0usize;
        let mut duplicates = 0usize;
        let mut ids = BTreeSet::new();
        let mut classes = BTreeMap::<String, usize>::new();
        let mut exchanges = BTreeMap::<String, usize>::new();
        let mut futures_by_exchange = BTreeMap::<String, usize>::new();
        let mut observed_queue_peak = session.events.outstanding();
        let mut first_ms = None;
        let mut last_ms = 0u128;
        let mut max_observed_gap_ms = 0u128;
        let mut first_128 = None;
        let mut null_rows = 0usize;
        loop {
            observed_queue_peak = observed_queue_peak.max(session.events.outstanding());
            if let Event::Instrument(response, row) = session.next(request_id).await?
                && response.request_id == request_id
            {
                response.check("instrument discovery probe")?;
                responses += 1;
                let elapsed = start.elapsed().as_millis();
                if first_ms.is_some() {
                    max_observed_gap_ms = max_observed_gap_ms.max(elapsed - last_ms);
                }
                first_ms.get_or_insert(elapsed);
                last_ms = elapsed;
                if responses == 128 { first_128 = Some(elapsed); }
                // Count every payload, including unsupported classes and bad
                // exchanges. Never claim the returned set is valid from count alone.
                match row {
                    Some(Ok(row)) => {
                        rows += 1;
                        let exchange = row.exchange.as_str().to_owned();
                        let class = char::from(row.product_class as u8).to_string();
                        if !exchange_filter.is_empty() && exchange != exchange_filter {
                            outside_filter += 1;
                        }
                        *classes.entry(class.clone()).or_default() += 1;
                        *exchanges.entry(exchange.clone()).or_default() += 1;
                        if !ids.insert((exchange.clone(), row.instrument_id.clone())) { duplicates += 1; }
                        if class == "1" {
                            *futures_by_exchange.entry(exchange.clone()).or_default() += 1;
                            let symbol = row.instrument_id.clone();
                            let facts = json!([row.product_id, row.open_date, row.expire_date,
                                row.volume_multiple, row.price_tick.map(|v| v.normalize().to_string())]).to_string();
                            future_facts.entry(exchange.clone()).or_default().insert(symbol.clone(), facts);
                            let converted = (|| -> Result<()> {
                                ensure!(!symbol.is_empty() && symbol.bytes().all(|b| b.is_ascii_alphanumeric()),
                                    "Invalid CTP futures instrument code");
                                let id = future_id(row.exchange, &row.product_id, row.delivery_year, row.delivery_month)?;
                                crate::provider::checked_batch(&[id], vec![row], 0.into())?;
                                Ok(())
                            })();
                            if let Err(error) = converted {
                                future_conversion_errors += 1;
                                if conversion_samples.len() < 16 {
                                    conversion_samples.push(json!({"symbol":symbol,"exchange":exchange,"error":format!("{error:#}")}));
                                }
                            }
                        }
                    }
                    Some(Err(row)) => {
                        rows += 1;
                        unknown_exchange += 1;
                        let class = char::from(row.product_class as u8).to_string();
                        let group = format!("{:?}/{}", row.exchange_id, class);
                        *unknown_by_exchange_class.entry(group.clone()).or_default() += 1;
                        let samples = unknown_samples.entry(group).or_default();
                        if samples.len() < 5 {
                            samples.push(json!({"exchange":row.exchange_id,"class":class,
                                "instrument":row.instrument_id,"product":row.product_id}));
                        }
                    }
                    None => { null_rows += 1; }
                }
                ensure!(responses <= 65_536, "Discovery research response limit exceeded");
                if response.last { break; }
            }
        }
        guard.complete()?;
        // Deterministic within the same Rust build; comparison aid, not a
        // cryptographic hash or evidence of server-side completeness.
        let fingerprints: BTreeMap<_, _> = future_facts.iter().map(|(exchange, facts)| {
            let mut hasher = DefaultHasher::new();
            facts.hash(&mut hasher);
            (exchange.clone(), format!("{:016x}", hasher.finish()))
        }).collect();
        Ok::<_, anyhow::Error>(json!({
            "unknown_by_exchange_class": unknown_by_exchange_class,
            "unknown_samples": unknown_samples,
            "future_conversion_errors": future_conversion_errors,
            "conversion_samples": conversion_samples,
            "future_fingerprints": fingerprints,
            "exchange_filter": exchange_filter, "responses": responses, "rows": rows,
            "null_rows": null_rows, "unknown_exchange": unknown_exchange,
            "outside_filter": outside_filter, "duplicate_ids": duplicates,
            "classes_known_exchange": classes, "exchanges": exchanges,
            "futures_by_exchange": futures_by_exchange,
            "first_response_ms": first_ms, "response_128_ms": first_128,
            "last_response_ms": last_ms, "max_observed_gap_ms": max_observed_gap_ms,
            "observed_queue_peak_lower_bound": observed_queue_peak,
            "queue_capacity": 65_536, "event_inline_bytes": std::mem::size_of::<Event>(),
            "terminal": true
        }))
    }).await.context("Instrument discovery research timed out").and_then(|result| result);
    session.close().await?;
    slot.wait_idle(Duration::from_secs(2)).await?;
    let summary = result?;
    println!("INSTRUMENT_DISCOVERY {summary}");
    Ok(())
}


#[tokio::test]
async fn discovery_filters_payloads_but_preserves_error_and_terminal() {
    let (sink, mut events) = callback_queue(4);
    let mut callbacks = Callbacks {
        events: sink,
        private_revision: Arc::new(AtomicU64::new(0)),
        discovery: true,
    };
    let mut row = CThostFtdcInstrumentField::default();
    put(&mut row.ExchangeID, "SHFE", "ExchangeID").unwrap();
    row.ProductClass = b'2' as i8;
    for _ in 0..10_000 {
        callbacks.on_rsp_qry_instrument(Some(&row), None, 3, false);
    }
    assert_eq!(events.queued(), 0);
    put(&mut row.ExchangeID, "UNKNOWN", "ExchangeID").unwrap();
    row.ProductClass = b'1' as i8;
    callbacks.on_rsp_qry_instrument(Some(&row), None, 3, false);
    assert_eq!(events.queued(), 0);
    callbacks.on_rsp_qry_instrument(Some(&row), None, 3, true);
    assert!(matches!(events.next().await.unwrap(),
        Event::Instrument(response, None) if response.last && response.request_id == 3));
    let info = CThostFtdcRspInfoField {
        ErrorID: 42,
        ..Default::default()
    };
    callbacks.on_rsp_qry_instrument(Some(&row), Some(&info), 3, false);
    assert!(matches!(events.next().await.unwrap(),
        Event::Instrument(response, None) if response.error_id == 42 && !response.last));
    row.ExchangeID.fill(0);
    callbacks.on_rsp_qry_instrument(Some(&row), None, 3, false);
    assert!(matches!(events.next().await.unwrap(), Event::Instrument(_, Some(Err(_)))));
    put(&mut row.ExchangeID, "SHFE", "ExchangeID").unwrap();
    row.ProductClass = b'?' as i8;
    callbacks.on_rsp_qry_instrument(Some(&row), None, 3, false);
    assert!(matches!(events.next().await.unwrap(), Event::Instrument(_, Some(Ok(row))) if row.product_class == b'?' as i8));
}

fn discovery_probe_config() -> Result<CtpTraderConfig> {
    use std::env;
    use crate::config::CtpAuthentication;
    let setting = |name: &str| env::var(name).with_context(|| format!("Missing {name}"));
    let authentication = match (env::var("CTP_APP_ID"), env::var("CTP_AUTH_CODE")) {
        (Ok(app_id), Ok(auth_code)) if !app_id.is_empty() && !auth_code.is_empty() =>
            Some(CtpAuthentication { app_id, auth_code: auth_code.into() }),
        (Err(env::VarError::NotPresent), Err(env::VarError::NotPresent)) => None,
        _ => anyhow::bail!("Provide both authentication fields or neither"),
    };
    Ok(CtpTraderConfig {
        front: CtpFrontConfig {
            library: setting("CTP_TRADER_LIBRARY")?.into(),
            addresses: vec![setting("CTP_TRADER_FRONT")?],
            production_mode: setting("CTP_PRODUCTION_MODE")?.parse()?,
        },
        credentials: CtpCredentials {
            broker_id: setting("CTP_BROKER_ID")?,
            user_id: setting("CTP_USER_ID")?,
            password: setting("CTP_PASSWORD")?.into(),
        },
        authentication,
    })
}

#[tokio::test]
#[ignore = "requires configured real CTP test front and trusted SDK"]
async fn instrument_provider_discovery_native_probe() -> Result<()> {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc, time::Instant};
    use nautilus_common::{clock::VirtualClock, providers::InstrumentProvider};
    use nautilus_model::instruments::InstrumentAny;
    use crate::provider::CtpInstrumentProvider;
    let mut provider = CtpInstrumentProvider::new(
        discovery_probe_config()?, Duration::from_secs(60),
        Rc::new(RefCell::new(VirtualClock::new())),
    )?;
    let start = Instant::now();
    provider.load_all(None).await?;
    provider.wait_idle().await?;
    ensure!(provider.store().is_initialized());
    let mut futures_by_exchange = BTreeMap::<String, usize>::new();
    for (id, instrument) in provider.store().get_all() {
        let InstrumentAny::FuturesContract(future) = instrument else {
            anyhow::bail!("Unexpected non-futures instrument {id}");
        };
        crate::common::parse::validate_definition(*id, future)?;
        let (_, exchange) = split_future_id(id)?;
        *futures_by_exchange.entry(exchange.as_str().to_owned()).or_default() += 1;
    }
    println!("INSTRUMENT_DISCOVERY {}", serde_json::json!({
        "mode": "provider_load_all", "initialized": true,
        "futures": provider.store().count(), "futures_by_exchange": futures_by_exchange,
        "elapsed_ms": start.elapsed().as_millis()
    }));
    Ok(())
}


#[tokio::test(start_paused = true)]
async fn private_observations_survive_pacing_and_query_collection_in_order() {
    let (sink, stream) = callback_queue(8);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let private_revision = Arc::new(AtomicU64::new(0));
    let session_evidence = TraderSessionEvidence {
        session_valid: Arc::clone(&validity),
        private_revision: Arc::clone(&private_revision),
        command_revision: Arc::new(AtomicU64::new(0)),
    };
    let mut callbacks = Callbacks { events: sink, private_revision, discovery: false };
    let mut events = TraderEvents::new(stream);
    let mut pacing = TraderRequests::new();
    pacing.send(&mut events, "first query", |_| 0).await.unwrap();
    let mut order = CThostFtdcOrderField::default();
    put(&mut order.OrderRef, "27", "OrderRef").unwrap();
    order.VolumeTotal = 2;
    callbacks.on_rtn_order(Some(&order));
    let mut trade = CThostFtdcTradeField { Volume: 1, ..Default::default() };
    put(&mut trade.TradeID, "71", "TradeID").unwrap();
    callbacks.on_rtn_trade(Some(&trade));
    callbacks.on_rtn_trade(Some(&trade)); // retain repeat; no economic emission
    trade.Volume = 2;
    callbacks.on_rtn_trade(Some(&trade)); // conflicting same raw TradeID
    assert!(session_evidence.is_transport_valid());
    assert!(!session_evidence.initial_evidence_unchanged()); // callback invalidates before dequeue
    let id = pacing.send(&mut events, "next query", |_| 0).await.unwrap();
    assert_eq!(events.private_observations().len(), 4);
    order.VolumeTotal = 1;
    callbacks.on_rtn_order(Some(&order));
    callbacks.on_rsp_qry_order(None, None, id, true);
    assert!(matches!(events.next(id).await.unwrap(), Event::PrivateActivity));
    assert!(matches!(events.next(id).await.unwrap(), Event::Order(response, None) if response.request_id == id && response.last));
    let [TraderPrivateEvent::Order(_, first), TraderPrivateEvent::Trade(_, trade1), TraderPrivateEvent::Trade(_, trade2), TraderPrivateEvent::Trade(_, conflict), TraderPrivateEvent::Order(_, last)] =
        events.private_observations() else { panic!("private observations lost or reordered") };
    assert_eq!(first.row.remaining, 2);
    assert_eq!(last.row.remaining, 1);
    assert_eq!(trade1.row.trade_id, "71");
    assert_eq!(trade2.row.trade_id, "71");
    assert_eq!(trade1.row.quantity, 1);
    assert_eq!(trade2.row.quantity, 1);
    assert_eq!(conflict.row.trade_id, "71");
    assert_eq!(conflict.row.quantity, 2);
    assert!(session_evidence.is_transport_valid());
    assert!(!session_evidence.initial_evidence_unchanged());
}

#[tokio::test]
async fn unresolved_private_observations_are_bounded_without_silent_eviction() {
    let (sink, stream) = callback_queue(1);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut callbacks = Callbacks {
        events: sink, private_revision: Arc::new(AtomicU64::new(0)), discovery: false,
    };
    let mut events = TraderEvents::new(stream);
    let mut trade = CThostFtdcTradeField::default();
    for i in 0..MAX_PRIVATE_OBSERVATIONS {
        trade.Volume = i as i32 + 1;
        callbacks.on_rtn_trade(Some(&trade));
        assert!(matches!(events.next(0).await.unwrap(), Event::PrivateActivity));
    }
    callbacks.on_rtn_trade(Some(&trade));
    let Err(error) = events.next(0).await else { panic!("expected explicit private overflow") };
    assert!(error.to_string().contains("capacity exceeded"));
    assert!(!validity.is_valid());
    assert_eq!(events.private_observations().len(), MAX_PRIVATE_OBSERVATIONS);
    assert!(matches!(events.private_observations().first(), Some(TraderPrivateEvent::Trade(_, row)) if row.row.quantity == 1));
}

#[tokio::test]
async fn null_private_callback_is_an_explicit_gap_not_a_quiet_heartbeat() {
    let (sink, stream) = callback_queue(1);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let private_revision = Arc::new(AtomicU64::new(0));
    let session_evidence = TraderSessionEvidence {
        session_valid: Arc::clone(&validity), private_revision: Arc::clone(&private_revision),
        command_revision: Arc::new(AtomicU64::new(0)),
    };
    let mut callbacks = Callbacks { events: sink, private_revision, discovery: false };
    let mut events = TraderEvents::new(stream);
    callbacks.on_rtn_trade(None);
    assert!(!session_evidence.initial_evidence_unchanged());
    let Err(error) = events.next(0).await else { panic!("expected explicit private gap") };
    assert!(error.to_string().contains("omitted its row"));
    assert!(!session_evidence.is_transport_valid());
}


#[tokio::test(start_paused = true)]
async fn native_command_replies_survive_query_pacing_without_claiming_execution() {
    use super::commands::{CommandSource, CommandPayload};
    let (sink, stream) = callback_queue(8);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let private_revision = Arc::new(AtomicU64::new(0));
    let session_evidence = TraderSessionEvidence {
        session_valid: Arc::clone(&validity), private_revision: Arc::clone(&private_revision),
        command_revision: Arc::new(AtomicU64::new(0)),
    };
    let mut callbacks = Callbacks { events: sink, private_revision, discovery: false };
    let mut events = TraderEvents::new(stream);
    let mut pacing = TraderRequests::new();
    pacing.send(&mut events, "first query", |_| 0).await.unwrap();
    let mut order = CThostFtdcInputOrderField::default();
    put(&mut order.OrderRef, "27", "OrderRef").unwrap();
    order.RequestID = -9; // distinct from callback argument, never normalize
    let info = CThostFtdcRspInfoField { ErrorID: 31, ..Default::default() };
    callbacks.on_rsp_order_insert(Some(&order), None, 55, false);
    callbacks.on_err_rtn_order_insert(Some(&order), Some(&info));
    let mut action = CThostFtdcInputOrderActionField {
        RequestID: 42,
        OrderActionRef: 3,
        FrontID: 7,
        SessionID: -12,
        ..Default::default()
    };
    put(&mut action.OrderSysID, "    71", "OrderSysID").unwrap();
    callbacks.on_rsp_order_action(Some(&action), None, 56, true);
    let err_action = CThostFtdcOrderActionField {
        RequestID: 42,
        OrderActionRef: 3,
        ..Default::default()
    };
    callbacks.on_err_rtn_order_action(Some(&err_action), Some(&info));
    callbacks.on_rsp_order_insert(None, None, 57, true);
    assert!(!session_evidence.initial_evidence_unchanged());
    assert!(session_evidence.is_transport_valid());
    pacing.send(&mut events, "next query", |_| 0).await.unwrap();
    let [TraderPrivateEvent::Command(_, response), TraderPrivateEvent::Command(_, insert_error),
        TraderPrivateEvent::Command(_, cancel_response), TraderPrivateEvent::Command(_, cancel_error),
        TraderPrivateEvent::Command(_, no_row)] = events.private_observations()
        else { panic!("command observations were lost or reordered") };
    assert_eq!(response.source, CommandSource::InsertResponse);
    assert_eq!(response.api_request_id, Some(55));
    assert_eq!(response.last, Some(false));
    assert_eq!(response.error_id, None);
    let Some(CommandPayload::Insert(insert)) = &response.payload else { panic!("missing insert echo") };
    assert_eq!(insert.order_ref, "27");
    assert_eq!(insert.request_id, -9);
    assert_eq!(insert_error.source, CommandSource::InsertError);
    assert_eq!(insert_error.api_request_id, None);
    assert_eq!(insert_error.last, None);
    assert_eq!(insert_error.error_id, Some(31));
    assert_eq!(cancel_response.source, CommandSource::CancelResponse);
    assert_eq!(cancel_response.api_request_id, Some(56));
    assert_eq!(cancel_response.last, Some(true));
    let Some(CommandPayload::Cancel(cancel)) = &cancel_response.payload else { panic!("missing cancel echo") };
    assert_eq!(cancel.request_id, 42);
    assert_eq!(cancel.action_ref, 3);
    assert_eq!(cancel.local.session_id, -12);
    assert_eq!(cancel.system_id, "    71");
    assert_eq!(cancel_error.source, CommandSource::CancelError);
    assert_eq!(cancel_error.error_id, Some(31));
    let Some(CommandPayload::Cancel(cancel)) = &cancel_error.payload else { panic!("missing cancel error echo") };
    assert_eq!(cancel.request_id, 42);
    assert_eq!(cancel.action_ref, 3);
    assert_eq!(no_row.api_request_id, Some(57));
    assert!(no_row.payload.is_none());
    assert!(session_evidence.is_transport_valid());
    assert!(!session_evidence.initial_evidence_unchanged());
}



#[tokio::test]
async fn generic_trader_errors_preserve_unmatched_request_evidence() {
    use super::commands::CommandSource;
    let (sink, stream) = callback_queue(4);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let private_revision = Arc::new(AtomicU64::new(0));
    let session_evidence = TraderSessionEvidence {
        session_valid: Arc::clone(&validity), private_revision: Arc::clone(&private_revision),
        command_revision: Arc::new(AtomicU64::new(0)),
    };
    let mut callbacks = Callbacks { events: sink, private_revision, discovery: false };
    let mut events = TraderEvents::new(stream);
    let info = CThostFtdcRspInfoField { ErrorID: 42, ..Default::default() };
    callbacks.on_rsp_error(Some(&info), 77, true);
    assert!(!session_evidence.initial_evidence_unchanged());
    assert!(matches!(events.next(88).await.unwrap(), Event::PrivateActivity));
    let revision = session_evidence.activity_revision();
    let [TraderPrivateEvent::Command(_, observation)] = events.private_observations()
        else { panic!("unmatched error was lost") };
    assert_eq!(observation.source, CommandSource::GeneralError);
    assert_eq!(observation.api_request_id, Some(77));
    assert_eq!(observation.error_id, Some(42));
    assert!(observation.payload.is_none());
    callbacks.on_rsp_error(None, 88, true);
    assert_ne!(session_evidence.activity_revision(), revision);
    let Err(error) = events.next(88).await else { panic!("expected generic query error") };
    assert!(error.to_string().contains("CTP Trader error"));
    assert_eq!(events.private_observations().len(), 2);
}


#[test]
fn command_activity_invalidates_initial_coverage_without_fabricating_callbacks() {
    let session_evidence = TraderSessionEvidence::for_test();
    let copy = session_evidence.clone();
    let foreign = TraderSessionEvidence::for_test();
    let coverage = ExecutionCoverage::for_test("20261201".into(), vec![], vec![], vec![], session_evidence.clone());
    assert!(coverage.ensure_current().is_ok());
    session_evidence.record_followup_command().unwrap();
    assert_eq!(copy.activity_revision(), (1, 0));
    assert!(copy.is_transport_valid());
    assert!(!copy.initial_evidence_unchanged());
    assert!(coverage.ensure_current().is_err());
    assert!(foreign.initial_evidence_unchanged());
    assert!(!copy.same_generation(&foreign));
    session_evidence.mark_private_update_for_test();
    assert_eq!(copy.activity_revision(), (1, 1));
    assert!(coverage.ensure_current().is_err());
}
#[test]
fn account_query_activity_witness_is_independent_of_initial_execution_coverage() {
    let session_evidence = TraderSessionEvidence::for_test();
    assert_eq!(session_evidence.activity_revision(), (0, 0));
    session_evidence.record_followup_command().unwrap();
    assert!(!session_evidence.initial_evidence_unchanged());
    assert!(session_evidence.is_transport_valid());
    let before = session_evidence.activity_revision();
    assert_eq!(before, (1, 0));
    session_evidence.mark_private_update_for_test();
    assert_ne!(session_evidence.activity_revision(), before);
    assert!(!session_evidence.initial_evidence_unchanged());
    assert!(session_evidence.is_transport_valid());
}

#[tokio::test(start_paused = true)]
async fn pacing_delivers_private_facts_before_the_next_query_send() {
    let (sink, stream) = callback_queue(8);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut callbacks = Callbacks {
        events: sink, private_revision: Arc::new(AtomicU64::new(0)), discovery: false,
    };
    let mut events = TraderEvents::new(stream);
    let mut pacing = TraderRequests::new();
    pacing.send(&mut events, "first", |_| 0).await.unwrap();
    let mut order = CThostFtdcOrderField::default();
    put(&mut order.OrderRef, "27", "OrderRef").unwrap();
    callbacks.on_rtn_order(Some(&order));
    let delivered = std::sync::atomic::AtomicUsize::new(0);
    pacing.send_with(&mut events, "account", |_| {
        assert_eq!(delivered.load(Ordering::Acquire), 1);
        0
    }, &mut |events| {
        events.consume_private(|event| {
            assert!(matches!(event, TraderPrivateEvent::Order(..)));
            delivered.fetch_add(1, Ordering::Release);
            Ok(())
        })
    }).await.unwrap();
    assert!(events.private_observations().is_empty());
}

#[tokio::test]
async fn private_delivery_retires_only_successful_prefix_and_never_retries_failed_generation() {
    for fail_at in [0, 1, 2] {
        let (sink, stream) = callback_queue(8);
        let validity = sink.validity();
        validity.front_connected();
        validity.confirm_login().unwrap();
        let mut callbacks = Callbacks {
            events: sink, private_revision: Arc::new(AtomicU64::new(0)), discovery: false,
        };
        let mut events = TraderEvents::new(stream);
        for quantity in 1..=3 {
            let trade = CThostFtdcTradeField { Volume: quantity, ..Default::default() };
            callbacks.on_rtn_trade(Some(&trade));
            assert!(matches!(events.next(0).await.unwrap(), Event::PrivateActivity));
        }
        let mut attempted = Vec::new();
        let error = events.consume_private(|event| {
            let TraderPrivateEvent::Trade(_, row) = event else { panic!("Expected trade") };
            attempted.push(row.row.quantity);
            ensure!(attempted.len() - 1 != fail_at, "injected delivery error");
            Ok(())
        }).unwrap_err();
        assert!(error.to_string().contains("injected delivery error"));
        assert_eq!(attempted, (1..=fail_at as i32 + 1).collect::<Vec<_>>());
        assert_eq!(events.private_observations().iter().map(|event| {
            let TraderPrivateEvent::Trade(_, row) = event else { panic!("Expected retained trade") };
            row.row.quantity
        }).collect::<Vec<_>>(), (fail_at as i32 + 1..=3).collect::<Vec<_>>());
        assert!(!validity.is_valid());
        assert!(events.consume_private(|_| panic!("Retired generation must not redeliver")).is_err());
    }
}

#[tokio::test]
async fn private_scope_failure_retains_bad_row_and_later_valid_trade() {
    let (sink, stream) = callback_queue(8);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut callbacks = Callbacks {
        events: sink, private_revision: Arc::new(AtomicU64::new(0)), discovery: false,
    };
    let mut events = TraderEvents::new(stream);
    for (quantity, investor) in [(1, "investor"), (2, "foreign"), (3, "investor")] {
        let mut raw = CThostFtdcTradeField { Volume: quantity, ..Default::default() };
        put(&mut raw.BrokerID, "9999", "BrokerID").unwrap();
        put(&mut raw.InvestorID, investor, "InvestorID").unwrap();
        callbacks.on_rtn_trade(Some(&raw));
        assert!(matches!(events.next(0).await.unwrap(), Event::PrivateActivity));
    }
    let mut delivered = Vec::new();
    let error = events.consume_scoped_private("9999", "investor", "funds", |event| {
        let TraderPrivateEvent::Trade(_, row) = event else { panic!("Expected trade") };
        delivered.push(row.row.quantity);
        Ok(())
    }).unwrap_err();
    assert!(error.to_string().contains("different investor"));
    assert_eq!(delivered, vec![1]);
    assert_eq!(events.private_observations().len(), 2);
    assert!(matches!(&events.private_observations()[0], TraderPrivateEvent::Trade(_, row) if row.row.quantity == 2));
    assert!(matches!(&events.private_observations()[1], TraderPrivateEvent::Trade(_, row) if row.row.quantity == 3));
    assert!(!validity.is_valid());
}

#[tokio::test(start_paused = true)]
async fn pacing_failure_never_sends_next_query_or_retires_failed_fact() {
    let (sink, stream) = callback_queue(8);
    let validity = sink.validity();
    validity.front_connected();
    validity.confirm_login().unwrap();
    let mut callbacks = Callbacks {
        events: sink, private_revision: Arc::new(AtomicU64::new(0)), discovery: false,
    };
    let mut events = TraderEvents::new(stream);
    let mut pacing = TraderRequests::new();
    pacing.send(&mut events, "first", |_| 0).await.unwrap();
    callbacks.on_rtn_trade(Some(&CThostFtdcTradeField { Volume: 1, ..Default::default() }));
    let result = pacing.send_with(&mut events, "next", |_| panic!("Query must not be sent"),
        &mut |events| events.consume_private(|_| anyhow::bail!("injected consumer failure"))).await;
    assert!(result.is_err());
    assert_eq!(events.private_observations().len(), 1);
    assert!(!validity.is_valid());
}
