//! Read-only Trader sessions for bootstrap queries.

mod snapshot;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use nautilus_common::live::dst::time;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use super::{
    CallbackSink, CallbackStream, NativeFront, Response, callback_queue, check_send,
    keep_sdk_loaded, put, sdk_decimal, sdk_path, text, user_login,
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, UnknownCtpExchange},
    },
    config::{CtpFronts, CtpMultiDataClientConfig},
};

pub(crate) use snapshot::{
    ExecutionCoverage, Offset, OrderSide, OrderSnapshot, OrderState, PositionBucket, PositionSide,
    PositionSnapshot, TradeSnapshot,
};

const AUTHENTICATE_ID: i32 = 1;
const LOGIN_ID: i32 = 2;
const FIRST_QUERY_ID: i32 = 3;
const QUERY_INTERVAL: Duration = Duration::from_millis(1100);
const QUERY_FLOW_CONTROL_RETRIES: usize = 1;

pub(crate) struct AccountSnapshot {
    pub currency_id: String,
    pub balance: Option<Decimal>,
    pub available: Option<Decimal>,
    pub position_profit: Option<Decimal>,
}

pub(crate) struct InstrumentDefinition {
    pub instrument_id: String,
    pub exchange: CtpExchange,
    pub product_id: String,
    pub product_class: i8,
    pub open_date: String,
    pub expire_date: String,
    pub volume_multiple: i32,
    pub price_tick: Option<Decimal>,
}

enum Event {
    Connected,
    Disconnected(i32),
    PrivateUpdate,
    Authentication(Response),
    Login(Response, Option<String>),
    Instrument(
        Response,
        Option<Result<InstrumentDefinition, UnknownCtpExchange>>,
    ),
    Account(Response, Option<AccountSnapshot>),
    Order(Response, Option<OrderSnapshot>),
    Position(Response, Option<PositionSnapshot>),
    Trade(Response, Option<TradeSnapshot>),
    Error(Response),
}

struct Callbacks {
    events: CallbackSink<Event>,
    private_update: Arc<AtomicBool>,
    session_valid: Arc<AtomicBool>,
}

impl TraderSpi for Callbacks {
    fn on_front_connected(&mut self) {
        self.events.emit(Event::Connected);
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.session_valid.store(false, Ordering::Release);
        self.events.emit(Event::Disconnected(reason));
    }

    fn on_rsp_authenticate(
        &mut self,
        _: Option<&CThostFtdcRspAuthenticateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events
            .emit(Event::Authentication(Response::new(info, id, last)));
    }

    fn on_rsp_user_login(
        &mut self,
        login: Option<&CThostFtdcRspUserLoginField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Login(
            Response::new(info, id, last),
            login.map(|row| text(&row.TradingDay)),
        ));
    }

    fn on_rsp_qry_instrument(
        &mut self,
        row: Option<&CThostFtdcInstrumentField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        let definition = row.map(|row| {
            Ok(InstrumentDefinition {
                instrument_id: text(&row.InstrumentID),
                exchange: text(&row.ExchangeID).parse()?,
                product_id: text(&row.ProductID),
                product_class: row.ProductClass,
                open_date: text(&row.OpenDate),
                expire_date: text(&row.ExpireDate),
                volume_multiple: row.VolumeMultiple,
                price_tick: sdk_decimal(row.PriceTick),
            })
        });
        self.events
            .emit(Event::Instrument(Response::new(info, id, last), definition));
    }

    fn on_rsp_error(&mut self, info: Option<&CThostFtdcRspInfoField>, id: i32, last: bool) {
        self.events
            .emit(Event::Error(Response::new(info, id, last)));
    }

    fn on_rsp_qry_trading_account(
        &mut self,
        row: Option<&CThostFtdcTradingAccountField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        let account = row.map(|row| AccountSnapshot {
            currency_id: text(&row.CurrencyID),
            balance: sdk_decimal(row.Balance),
            available: sdk_decimal(row.Available),
            position_profit: sdk_decimal(row.PositionProfit),
        });
        self.events
            .emit(Event::Account(Response::new(info, id, last), account));
    }

    fn on_rsp_qry_investor_position(
        &mut self,
        row: Option<&CThostFtdcInvestorPositionField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Position(
            Response::new(info, id, last),
            row.map(PositionSnapshot::from),
        ));
    }

    fn on_rsp_qry_order(
        &mut self,
        row: Option<&CThostFtdcOrderField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Order(
            Response::new(info, id, last),
            row.map(OrderSnapshot::from),
        ));
    }

    fn on_rsp_qry_trade(
        &mut self,
        row: Option<&CThostFtdcTradeField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Trade(
            Response::new(info, id, last),
            row.map(TradeSnapshot::from),
        ));
    }

    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        if row.is_some() {
            self.events.release.mark_callback();
            if !self.private_update.swap(true, Ordering::AcqRel) {
                self.events.emit(Event::PrivateUpdate);
            }
        }
    }

    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        if row.is_some() {
            self.events.release.mark_callback();
            if !self.private_update.swap(true, Ordering::AcqRel) {
                self.events.emit(Event::PrivateUpdate);
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct TraderHealth {
    pub(crate) private_update: Arc<AtomicBool>,
    pub(crate) session_valid: Arc<AtomicBool>,
}

impl TraderHealth {
    pub(crate) fn is_current(&self) -> bool {
        self.session_valid.load(Ordering::Acquire) && !self.private_update.load(Ordering::Acquire)
    }
}

pub(crate) struct TraderSession {
    api: NativeFront<TraderApi, dyn TraderSpi>,
    events: CallbackStream<Event>,
    queries: QueryPacing,
    login_trading_day: Option<String>,
    private_update: Arc<AtomicBool>,
    session_valid: Arc<AtomicBool>,
}

impl Drop for TraderSession {
    fn drop(&mut self) {
        self.session_valid.store(false, Ordering::Release);
    }
}

impl TraderSession {
    pub(crate) fn health(&self) -> TraderHealth {
        TraderHealth {
            private_update: Arc::clone(&self.private_update),
            session_valid: Arc::clone(&self.session_valid),
        }
    }

    pub(crate) async fn close(mut self) -> Result<()> {
        self.session_valid.store(false, Ordering::Release);
        self.api.close().await
    }

    fn open(fronts: &CtpFronts) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-td-")
            .tempdir()?;
        let path = sdk_path(&fronts.trader_library)?;
        let mut api = std::panic::catch_unwind(|| {
            TraderApiBuilder::new()
                .with_dynlib(&path)
                .flow_path(format!("{}/", flow.path().display()))
                .production_mode(fronts.production_mode)
                .build()
        })
        .map_err(|_| {
            anyhow::anyhow!(
                "Could not initialize CTP Trader SDK from {}",
                path.display()
            )
        })?
        .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP Trader API constructor returned null"
        );
        keep_sdk_loaded(path, api.dynlib.take());
        let (sender, events) = callback_queue(128);
        let private_update = Arc::new(AtomicBool::new(false));
        let session_valid = Arc::new(AtomicBool::new(true));
        let release = Arc::clone(&sender.release);
        let mut callbacks: Box<dyn TraderSpi> = Box::new(Callbacks {
            events: sender,
            private_update: Arc::clone(&private_update),
            session_valid: Arc::clone(&session_valid),
        });
        api.register_spi(std::ptr::from_mut(callbacks.as_mut()));
        api.register_front(&fronts.trader_address);
        let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
        #[cfg(feature = "openctp-v6_7_11")]
        api.subscribe_private_topic(quick);
        #[cfg(feature = "ctp-v6_7_13")]
        api.subscribe_private_topic(quick, 1);
        api.subscribe_public_topic(quick);
        api.init();
        Ok(Self {
            api: NativeFront::new(api, callbacks, flow, release, TraderApi::release),
            events,
            queries: QueryPacing::new(),
            login_trading_day: None,
            private_update,
            session_valid,
        })
    }

    pub(crate) async fn connect(
        fronts: &CtpFronts,
        credentials: &CtpCredentials,
        timeout: Duration,
    ) -> Result<Self> {
        let mut session = Self::open(fronts)?;
        let result = time::timeout(timeout, session.login(credentials))
            .await
            .context("CTP Trader login timed out")
            .and_then(|login| login);
        if let Err(error) = result {
            session
                .close()
                .await
                .with_context(|| format!("CTP Trader bootstrap failed: {error:#}"))?;
            return Err(error);
        }
        Ok(session)
    }

    async fn next(&mut self, request_id: i32) -> Result<Event> {
        next_event(&mut self.events, request_id).await
    }

    async fn login(&mut self, credentials: &CtpCredentials) -> Result<()> {
        while !matches!(self.next(0).await?, Event::Connected) {}

        if let Some(auth) = &credentials.authentication {
            let mut request = CThostFtdcReqAuthenticateField::default();
            put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
            put(&mut request.UserID, &credentials.user_id, "UserID")?;
            put(&mut request.AppID, &auth.app_id, "AppID")?;
            put(
                &mut request.AuthCode,
                auth.auth_code.expose_secret(),
                "AuthCode",
            )?;
            let code = self.api.req_authenticate(&mut request, AUTHENTICATE_ID);
            request.AuthCode.fill(0);
            check_send(code, "Trader authentication")?;
            loop {
                if let Event::Authentication(response) = self.next(AUTHENTICATE_ID).await?
                    && response.request_id == AUTHENTICATE_ID
                {
                    response.check("Trader authentication")?;
                    if response.last {
                        break;
                    }
                }
            }
        }

        let mut login = user_login(credentials)?;
        let code = self.api.req_user_login(&mut login, LOGIN_ID);
        login.Password.fill(0);
        check_send(code, "Trader login")?;
        loop {
            if let Event::Login(response, trading_day) = self.next(LOGIN_ID).await?
                && response.request_id == LOGIN_ID
            {
                response.check("Trader login")?;
                if response.last {
                    let day = trading_day.context("CTP Trader login omitted its result")?;
                    self.login_trading_day = Some(day).filter(|day| !day.is_empty());
                    break;
                }
            }
        }
        Ok(())
    }

    async fn lookup(&mut self, instrument_id: InstrumentId) -> Result<InstrumentDefinition> {
        let mut request = CThostFtdcQryInstrumentField::default();
        let symbol = instrument_id.symbol.as_str();
        put(&mut request.InstrumentID, symbol, "InstrumentID")?;
        let exchange = instrument_id.venue.try_into()?;
        let api: &TraderApi = &self.api;
        let id = self
            .queries
            .send(&mut self.events, "instrument query", |id| {
                api.req_qry_instrument(&mut request, id)
            })
            .await?;
        collect_definition(self, id, symbol, exchange).await
    }

    pub(crate) async fn account(
        &mut self,
        credentials: &CtpCredentials,
        timeout: Duration,
    ) -> Result<AccountSnapshot> {
        time::timeout(timeout, self.query_account(credentials))
            .await
            .context("CTP account query timed out")?
    }

    async fn query_account(&mut self, credentials: &CtpCredentials) -> Result<AccountSnapshot> {
        let mut request = CThostFtdcQryTradingAccountField::default();
        put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
        put(&mut request.CurrencyID, "CNY", "CurrencyID")?;
        let api: &TraderApi = &self.api;
        let request_id = self
            .queries
            .send(&mut self.events, "account query", |id| {
                api.req_qry_trading_account(&mut request, id)
            })
            .await?;
        let mut account = None;
        loop {
            if let Event::Account(response, row) = self.next(request_id).await?
                && response.request_id == request_id
            {
                response.check("account query")?;
                if let Some(row) = row
                    && row.currency_id == "CNY"
                {
                    ensure!(account.is_none(), "CTP returned duplicate CNY account rows");
                    account = Some(row);
                }
                if response.last {
                    return account.context("CTP did not return a CNY account");
                }
            }
        }
    }

    pub(crate) async fn execution_coverage(
        &mut self,
        credentials: &CtpCredentials,
        timeout: Duration,
    ) -> Result<ExecutionCoverage> {
        time::timeout(timeout, async {
            let positions = self.query_positions(credentials).await?;
            let orders = self.query_orders(credentials).await?;
            let trades = self.query_trades(credentials).await?;
            Ok(ExecutionCoverage {
                login_trading_day: self.login_trading_day.clone(),
                positions,
                orders,
                trades,
                private_update: Arc::clone(&self.private_update),
                session_valid: Arc::clone(&self.session_valid),
            })
        })
        .await
        .context("CTP execution queries timed out")?
    }

    async fn query_positions(
        &mut self,
        credentials: &CtpCredentials,
    ) -> Result<Vec<PositionSnapshot>> {
        let mut request = CThostFtdcQryInvestorPositionField::default();
        put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
        let api: &TraderApi = &self.api;
        let id = self
            .queries
            .send(&mut self.events, "position query", |id| {
                api.req_qry_investor_position(&mut request, id)
            })
            .await?;
        self.collect_query(id, "position query", |event| match event {
            Event::Position(response, row) => Some((response, row)),
            _ => None,
        })
        .await
    }

    async fn query_trades(&mut self, credentials: &CtpCredentials) -> Result<Vec<TradeSnapshot>> {
        let mut request = CThostFtdcQryTradeField::default();
        put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
        let api: &TraderApi = &self.api;
        let id = self
            .queries
            .send(&mut self.events, "trade query", |id| {
                api.req_qry_trade(&mut request, id)
            })
            .await?;
        self.collect_query(id, "trade query", |event| match event {
            Event::Trade(response, row) => Some((response, row)),
            _ => None,
        })
        .await
    }

    async fn query_orders(&mut self, credentials: &CtpCredentials) -> Result<Vec<OrderSnapshot>> {
        let mut request = CThostFtdcQryOrderField::default();
        put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
        let api: &TraderApi = &self.api;
        let id = self
            .queries
            .send(&mut self.events, "order snapshot query", |id| {
                api.req_qry_order(&mut request, id)
            })
            .await?;
        self.collect_query(id, "order snapshot query", |event| match event {
            Event::Order(response, row) => Some((response, row)),
            _ => None,
        })
        .await
    }

    async fn collect_query<T>(
        &mut self,
        id: i32,
        operation: &str,
        extract: impl Fn(Event) -> Option<(Response, Option<T>)>,
    ) -> Result<Vec<T>> {
        let mut rows = Vec::new();
        loop {
            if let Some((response, row)) = extract(self.next(id).await?)
                && response.request_id == id
            {
                response.check(operation)?;
                rows.extend(row);
                if response.last {
                    return Ok(rows);
                }
            }
        }
    }

    pub(crate) async fn wait_for_disconnect(&mut self, watch_private_updates: bool) -> Result<()> {
        ensure!(
            !watch_private_updates || self.health().is_current(),
            "CTP Trader account snapshot is stale"
        );
        loop {
            match self.next(0).await? {
                Event::Connected => bail!("CTP Trader reconnected without an account bootstrap"),
                Event::PrivateUpdate if watch_private_updates => {
                    bail!("CTP Trader account snapshot is stale")
                }
                _ => {}
            }
        }
    }
}

async fn next_event(events: &mut CallbackStream<Event>, request_id: i32) -> Result<Event> {
    loop {
        match events.next().await? {
            Event::Disconnected(reason) => bail!("CTP Trader disconnected ({reason})"),
            Event::Connected if request_id != 0 => {
                bail!("CTP Trader connection changed during a request");
            }
            Event::Error(response)
                if response.request_id == request_id || response.request_id == 0 =>
            {
                response.check("Trader")?;
            }
            Event::Error(_) => {}
            event => return Ok(event),
        }
    }
}

/// Minimum spacing between SDK query attempts on one serialized Trader session.
struct QueryPacing {
    next_id: i32,
    next_at: time::Instant,
}

impl QueryPacing {
    fn new() -> Self {
        Self {
            next_id: FIRST_QUERY_ID,
            next_at: time::Instant::now(),
        }
    }

    async fn send(
        &mut self,
        events: &mut CallbackStream<Event>,
        operation: &str,
        mut submit: impl FnMut(i32) -> i32,
    ) -> Result<i32> {
        let mut retries = QUERY_FLOW_CONTROL_RETRIES;
        loop {
            let id = self.next_id;
            loop {
                tokio::select! {
                    biased;
                    event = next_event(events, id) => { event?; }
                    () = time::sleep_until(self.next_at) => break,
                }
            }
            self.next_id = id
                .checked_add(1)
                .context("CTP Trader request IDs exhausted")?;
            self.next_at = time::Instant::now() + QUERY_INTERVAL;
            let code = submit(id);
            log::debug!("CTP Trader {operation} request {id} returned {code}");
            // Only immediate flow-control responses indicate an attempt was not queued.
            if matches!(code, -2 | -3) && retries > 0 {
                retries -= 1;
                continue;
            }
            check_send(code, operation)?;
            return Ok(id);
        }
    }
}

async fn collect_definition(
    session: &mut TraderSession,
    request_id: i32,
    symbol: &str,
    exchange: CtpExchange,
) -> Result<InstrumentDefinition> {
    let mut definition = None;
    loop {
        if let Event::Instrument(response, row) = session.next(request_id).await?
            && response.request_id == request_id
        {
            response.check("instrument query")?;
            if let Some(row) = row.transpose()?
                && row.instrument_id == symbol
            {
                // MD subscriptions are symbol-only, and quotes may omit ExchangeID.
                ensure!(
                    row.exchange == exchange,
                    "CTP symbol {symbol:?} resolves to exchange {}, expected {exchange}",
                    row.exchange
                );
                ensure!(
                    definition.is_none(),
                    "CTP returned duplicate contract definitions"
                );
                definition = Some(row);
            }
            if response.last {
                return definition.context("CTP did not return the configured instrument");
            }
        }
    }
}

pub(crate) async fn query_instruments(
    config: &CtpMultiDataClientConfig,
) -> Result<Vec<InstrumentDefinition>> {
    let mut session =
        TraderSession::connect(&config.fronts, &config.credentials, config.connect_timeout).await?;
    let result = async {
        let mut definitions = Vec::with_capacity(config.instrument_ids.len());
        for &id in &config.instrument_ids {
            definitions.push(
                time::timeout(config.connect_timeout, session.lookup(id))
                    .await
                    .with_context(|| format!("CTP instrument query timed out for {id}"))??,
            );
        }
        Ok(definitions)
    }
    .await;
    session.close().await?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    #[case(-2)]
    #[case(-3)]
    #[tokio::test(start_paused = true)]
    async fn query_attempts_share_pacing_and_retry_with_a_fresh_id(#[case] flow_control: i32) {
        let (_sink, mut events) = callback_queue(2);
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
        let (_sink, mut events) = callback_queue(2);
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
        let (_sink, mut events) = callback_queue(2);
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

    #[tokio::test]
    async fn order_callbacks_keep_the_exchange_identity_and_signal_private_updates() {
        let (sink, mut events) = callback_queue(3);
        let private_update = Arc::new(AtomicBool::new(false));
        let mut callbacks = Callbacks {
            events: sink,
            private_update: Arc::clone(&private_update),
            session_valid: Arc::new(AtomicBool::new(true)),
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

        let Event::Order(response, Some(order)) = events.next().await.unwrap() else {
            panic!("Expected an owned order snapshot");
        };
        assert_eq!(response.request_id, 8);
        assert!(!response.last);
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
}
