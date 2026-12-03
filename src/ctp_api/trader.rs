//! Read-only Trader sessions for bootstrap queries.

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
use rust_decimal::Decimal;

use super::{
    CallbackSink, CallbackStream, FrontRelease, Response, callback_queue, check_send, put,
    sdk_decimal, text, user_login,
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, UnknownCtpExchange},
    },
    config::{CtpDataClientConfig, CtpFronts},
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
    Authentication(Response),
    Login(Response, bool),
    Instrument(
        Response,
        Option<Result<InstrumentDefinition, UnknownCtpExchange>>,
    ),
    Account(Response, Option<AccountSnapshot>),
    Order(Response, Option<OrderSnapshot>),
    Record(QueryKind, Response, bool),
    Error(Response),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueryKind {
    Position,
    Trade,
}

pub(crate) struct ExecutionCoverage {
    pub positions: usize,
    pub orders: Vec<OrderSnapshot>,
    pub trades: usize,
    pub private_update: Arc<AtomicBool>,
    pub session_valid: Arc<AtomicBool>,
}

pub(crate) struct OrderSnapshot {
    pub exchange: Result<CtpExchange, UnknownCtpExchange>,
    pub instrument: String,
    pub system_id: String,
    pub side: Option<OrderSide>,
    pub is_accepted_and_resting: bool,
    pub is_speculative_limit_day_open: bool,
    pub quantity: i32,
    pub traded: i32,
    pub remaining: i32,
    pub price: Option<Decimal>,
    pub insert_date: String,
    pub insert_time: String,
    pub trading_day: String,
}

#[derive(Clone, Copy)]
pub(crate) enum OrderSide {
    Buy,
    Sell,
}

impl From<&CThostFtdcOrderField> for OrderSnapshot {
    fn from(row: &CThostFtdcOrderField) -> Self {
        let side = match row.Direction as u8 {
            code if code == THOST_FTDC_D_Buy => Some(OrderSide::Buy),
            code if code == THOST_FTDC_D_Sell => Some(OrderSide::Sell),
            _ => None,
        };
        Self {
            exchange: text(&row.ExchangeID).parse(),
            instrument: text(&row.InstrumentID),
            system_id: text(&row.OrderSysID).trim().to_owned(),
            side,
            is_accepted_and_resting: row.OrderSubmitStatus as u8 == THOST_FTDC_OSS_Accepted
                && row.OrderStatus as u8 == THOST_FTDC_OST_NoTradeQueueing,
            is_speculative_limit_day_open: row.OrderPriceType as u8 == THOST_FTDC_OPT_LimitPrice
                && row.TimeCondition as u8 == THOST_FTDC_TC_GFD
                && row.VolumeCondition as u8 == THOST_FTDC_VC_AV
                && row.ContingentCondition as u8 == THOST_FTDC_CC_Immediately
                && row.ForceCloseReason as u8 == THOST_FTDC_FCC_NotForceClose
                && row.IsAutoSuspend == 0
                && row.UserForceClose == 0
                && row.CombOffsetFlag[0] as u8 == THOST_FTDC_OF_Open
                && row.CombHedgeFlag[0] as u8 == THOST_FTDC_HF_Speculation
                && row.CombOffsetFlag[1..].iter().all(|flag| *flag == 0)
                && row.CombHedgeFlag[1..].iter().all(|flag| *flag == 0),
            quantity: row.VolumeTotalOriginal,
            traded: row.VolumeTraded,
            remaining: row.VolumeTotal,
            price: sdk_decimal(row.LimitPrice),
            insert_date: text(&row.InsertDate),
            insert_time: text(&row.InsertTime),
            trading_day: text(&row.TradingDay),
        }
    }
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
        self.events
            .emit(Event::Login(Response::new(info, id, last), login.is_some()));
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
        self.events.emit(Event::Record(
            QueryKind::Position,
            Response::new(info, id, last),
            row.is_some_and(|row| {
                row.Position != 0
                    || row.TodayPosition != 0
                    || row.LongFrozen != 0
                    || row.ShortFrozen != 0
            }),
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
        self.events.emit(Event::Record(
            QueryKind::Trade,
            Response::new(info, id, last),
            row.is_some(),
        ));
    }

    fn on_rtn_order(&mut self, row: Option<&CThostFtdcOrderField>) {
        if row.is_some() {
            self.events.release.mark_callback();
            self.private_update.store(true, Ordering::Release);
        }
    }

    fn on_rtn_trade(&mut self, row: Option<&CThostFtdcTradeField>) {
        if row.is_some() {
            self.events.release.mark_callback();
            self.private_update.store(true, Ordering::Release);
        }
    }
}

pub(crate) struct TraderSession {
    api: TraderApi,
    _callbacks: Box<dyn TraderSpi>,
    _flow: tempfile::TempDir,
    events: CallbackStream<Event>,
    queries: QueryPacing,
    private_update: Arc<AtomicBool>,
    session_valid: Arc<AtomicBool>,
    release: Arc<FrontRelease>,
}

impl Drop for TraderSession {
    fn drop(&mut self) {
        self.session_valid.store(false, Ordering::Release);
        self.release.wait_for_callbacks();
        // Keep the SPI registered and its storage alive through native Release.
        self.api.release();
    }
}

impl TraderSession {
    fn open(fronts: &CtpFronts) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-td-")
            .tempdir()?;
        let api = TraderApiBuilder::new()
            .with_dynlib(&fronts.trader_library)
            .flow_path(format!("{}/", flow.path().display()))
            .production_mode(fronts.production_mode)
            .build()
            .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP Trader API constructor returned null"
        );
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
        #[cfg(feature = "ctp-tts")]
        api.subscribe_private_topic(quick);
        #[cfg(feature = "ctp-simnow")]
        api.subscribe_private_topic(quick, 1);
        api.subscribe_public_topic(quick);
        api.init();
        Ok(Self {
            api,
            _callbacks: callbacks,
            _flow: flow,
            events,
            queries: QueryPacing::new(),
            private_update,
            session_valid,
            release,
        })
    }

    pub(crate) async fn connect(
        fronts: &CtpFronts,
        credentials: &CtpCredentials,
        timeout: Duration,
    ) -> Result<Self> {
        let mut session = Self::open(fronts)?;
        time::timeout(timeout, session.login(credentials))
            .await
            .context("CTP Trader login timed out")??;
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
            if let Event::Login(response, has_login) = self.next(LOGIN_ID).await?
                && response.request_id == LOGIN_ID
            {
                response.check("Trader login")?;
                if response.last {
                    ensure!(has_login, "CTP Trader login omitted its result");
                    break;
                }
            }
        }
        Ok(())
    }

    async fn lookup(&mut self, config: &CtpDataClientConfig) -> Result<InstrumentDefinition> {
        let mut request = CThostFtdcQryInstrumentField::default();
        let symbol = config.instrument_id.symbol.as_str();
        put(&mut request.InstrumentID, symbol, "InstrumentID")?;
        let exchange = config.instrument_id.venue.try_into()?;
        let api = &self.api;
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
        let api = &self.api;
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
            let positions = self.query_count(credentials, QueryKind::Position).await?;
            let orders = self.query_orders(credentials).await?;
            let trades = self.query_count(credentials, QueryKind::Trade).await?;
            Ok(ExecutionCoverage {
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

    async fn query_count(
        &mut self,
        credentials: &CtpCredentials,
        kind: QueryKind,
    ) -> Result<usize> {
        let api = &self.api;
        let id = match kind {
            QueryKind::Position => {
                let mut request = CThostFtdcQryInvestorPositionField::default();
                put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
                put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
                self.queries
                    .send(&mut self.events, "position query", |id| {
                        api.req_qry_investor_position(&mut request, id)
                    })
                    .await?
            }
            QueryKind::Trade => {
                let mut request = CThostFtdcQryTradeField::default();
                put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
                put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
                self.queries
                    .send(&mut self.events, "trade query", |id| {
                        api.req_qry_trade(&mut request, id)
                    })
                    .await?
            }
        };
        let mut count = 0;
        loop {
            if let Event::Record(source, response, present) = self.next(id).await?
                && source == kind
                && response.request_id == id
            {
                response.check("execution snapshot query")?;
                count += usize::from(present);
                if response.last {
                    return Ok(count);
                }
            }
        }
    }

    async fn query_orders(&mut self, credentials: &CtpCredentials) -> Result<Vec<OrderSnapshot>> {
        let mut request = CThostFtdcQryOrderField::default();
        put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &credentials.user_id, "InvestorID")?;
        let api = &self.api;
        let id = self
            .queries
            .send(&mut self.events, "order snapshot query", |id| {
                api.req_qry_order(&mut request, id)
            })
            .await?;
        let mut orders = Vec::new();
        loop {
            if let Event::Order(response, row) = self.next(id).await?
                && response.request_id == id
            {
                response.check("order snapshot query")?;
                orders.extend(row);
                if response.last {
                    return Ok(orders);
                }
            }
        }
    }

    pub(crate) async fn wait_for_disconnect(&mut self) -> Result<()> {
        loop {
            if let Event::Connected = self.next(0).await? {
                bail!("CTP Trader reconnected without an account bootstrap");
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

pub(crate) async fn query_instrument(config: &CtpDataClientConfig) -> Result<InstrumentDefinition> {
    time::timeout(config.connect_timeout, async {
        let mut session = TraderSession::open(&config.fronts)?;
        session.login(&config.credentials).await?;
        session.lookup(config).await
    })
    .await
    .context("CTP Trader instrument bootstrap timed out")?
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
        let (sink, mut events) = callback_queue(2);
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
        assert!(order.is_accepted_and_resting);
        assert!(order.is_speculative_limit_day_open);
        assert!(matches!(order.side, Some(OrderSide::Sell)));
        assert!(
            matches!(events.next().await.unwrap(), Event::Order(response, None) if response.last)
        );
    }
}
