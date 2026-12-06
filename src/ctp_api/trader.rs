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
use jiff::civil::Date;
use nautilus_common::live::dst::time;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use super::{
    CallbackSink, CallbackStream, NativeFront, NativeFrontSlot, NativeSessionValidity, Response, callback_queue, check_send,
    keep_sdk_loaded, put, sdk_decimal, sdk_path, text, user_login,
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, UnknownCtpExchange},
    },
    config::{CtpFrontConfig, CtpTraderConfig},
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

struct AuthenticationReply {
    broker_id: String,
    user_id: String,
    app_id: String,
}

impl AuthenticationReply {
    fn validate(&self, config: &CtpTraderConfig) -> Result<()> {
        let auth = config
            .authentication
            .as_ref()
            .context("CTP authentication was not requested")?;
        ensure!(
            self.broker_id == config.credentials.broker_id
                && self.user_id == config.credentials.user_id
                && self.app_id == auth.app_id
                && !self.broker_id.is_empty()
                && !self.user_id.is_empty()
                && !self.app_id.is_empty(),
            "CTP Trader authentication identity mismatch"
        );
        Ok(())
    }
}

struct TraderLogin {
    broker_id: String,
    user_id: String,
    trading_day: String,
    // Retain the native session facts for the future execution/recovery path.
    #[allow(dead_code)]
    front_id: i32,
    #[allow(dead_code)]
    session_id: i32,
    #[allow(dead_code)]
    max_order_ref: String,
}

impl TraderLogin {
    fn validate(&self, credentials: &CtpCredentials) -> Result<()> {
        ensure!(
            self.broker_id == credentials.broker_id && self.user_id == credentials.user_id
                && !self.broker_id.is_empty() && !self.user_id.is_empty(),
            "CTP Trader login identity mismatch"
        );
        ensure!(
            self.trading_day.len() == 8
                && self.trading_day.bytes().all(|b| b.is_ascii_digit())
                && Date::strptime("%Y%m%d", &self.trading_day).is_ok(),
            "Invalid CTP Trader login TradingDay"
        );
        Ok(())
    }
}

/// Configured query subject and funds account, checked against the CNY reply.
struct AccountBinding {
    investor_id: String,
    account_id: String,
}

struct AccountReply {
    broker_id: String,
    account_id: String,
    trading_day: String,
    snapshot: AccountSnapshot,
}

impl AccountReply {
    fn validate(&self, login: &TraderLogin, account_id: &str) -> Result<()> {
        ensure!(
            self.broker_id == login.broker_id
                && self.account_id == account_id
                && !self.account_id.is_empty()
                && self.trading_day == login.trading_day
                && self.snapshot.currency_id == "CNY",
            "CTP funds account identity, currency or trading day mismatch"
        );
        Ok(())
    }
}

/// Identity is checked before projecting a native query row into business data.
struct InvestorRow<T> {
    broker_id: String,
    investor_id: String,
    invest_unit_id: String,
    // The native order response has these fields; positions and trades do not.
    account_id: Option<String>,
    currency_id: Option<String>,
    row: T,
}

impl<T> InvestorRow<T> {
    fn new(broker: &[i8], investor: &[i8], invest_unit: &[i8], row: T) -> Self {
        Self {
            broker_id: text(broker),
            investor_id: text(investor),
            invest_unit_id: text(invest_unit),
            account_id: None,
            currency_id: None,
            row,
        }
    }

    fn validate(&self, login: &TraderLogin, binding: &AccountBinding) -> Result<()> {
        ensure!(
            self.broker_id == login.broker_id
                && self.investor_id == binding.investor_id
                && !self.investor_id.is_empty(),
            "CTP query row belongs to a different investor"
        );
        ensure!(
            self.invest_unit_id.is_empty(),
            "CTP investment unit scope is not supported"
        );
        ensure!(
            self.account_id.as_ref().is_none_or(|id| id.is_empty() || id == &binding.account_id)
                && self.currency_id.as_ref().is_none_or(|id| id.is_empty() || id == "CNY"),
            "CTP query row belongs to a different funds account or currency"
        );
        Ok(())
    }
}

enum Event {
    Connected,
    Disconnected(i32),
    PrivateUpdate,
    Authentication(Response, Option<AuthenticationReply>),
    Login(Response, Option<TraderLogin>),
    Instrument(
        Response,
        Option<Result<InstrumentDefinition, UnknownCtpExchange>>,
    ),
    Account(Response, Option<AccountReply>),
    Order(Response, Option<InvestorRow<OrderSnapshot>>),
    Position(Response, Option<InvestorRow<PositionSnapshot>>),
    Trade(Response, Option<InvestorRow<TradeSnapshot>>),
    Error(Response),
}

struct Callbacks {
    events: CallbackSink<Event>,
    private_update: Arc<AtomicBool>,
    session_valid: Arc<NativeSessionValidity>,
}

impl TraderSpi for Callbacks {
    fn on_front_connected(&mut self) {
        self.session_valid.front_connected();
        self.events.emit(Event::Connected);
    }

    fn on_front_disconnected(&mut self, reason: i32) {
        self.session_valid.invalidate();
        self.events.emit(Event::Disconnected(reason));
    }

    fn on_rsp_authenticate(
        &mut self,
        row: Option<&CThostFtdcRspAuthenticateField>,
        info: Option<&CThostFtdcRspInfoField>,
        id: i32,
        last: bool,
    ) {
        self.events.emit(Event::Authentication(
            Response::new(info, id, last),
            row.map(|row| AuthenticationReply {
                broker_id: text(&row.BrokerID),
                user_id: text(&row.UserID),
                app_id: text(&row.AppID),
            }),
        ));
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
            login.map(|row| TraderLogin {
                broker_id: text(&row.BrokerID),
                user_id: text(&row.UserID),
                trading_day: text(&row.TradingDay),
                front_id: row.FrontID,
                session_id: row.SessionID,
                max_order_ref: text(&row.MaxOrderRef),
            }),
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
        let account = row.map(|row| AccountReply {
            broker_id: text(&row.BrokerID),
            account_id: text(&row.AccountID),
            trading_day: text(&row.TradingDay),
            snapshot: AccountSnapshot {
                currency_id: text(&row.CurrencyID),
                balance: sdk_decimal(row.Balance),
                available: sdk_decimal(row.Available),
                position_profit: sdk_decimal(row.PositionProfit),
            },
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
            row.map(|row| InvestorRow::new(
                &row.BrokerID,
                &row.InvestorID,
                &row.InvestUnitID,
                PositionSnapshot::from(row),
            )),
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
            row.map(|row| {
                let mut scoped = InvestorRow::new(
                    &row.BrokerID,
                    &row.InvestorID,
                    &row.InvestUnitID,
                    OrderSnapshot::from(row),
                );
                scoped.account_id = Some(text(&row.AccountID));
                scoped.currency_id = Some(text(&row.CurrencyID));
                scoped
            }),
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
            row.map(|row| InvestorRow::new(
                &row.BrokerID,
                &row.InvestorID,
                &row.InvestUnitID,
                TradeSnapshot::from(row),
            )),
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
    pub(crate) session_valid: Arc<NativeSessionValidity>,
}

impl TraderHealth {
    pub(crate) fn is_current(&self) -> bool {
        self.session_valid.is_valid() && !self.private_update.load(Ordering::Acquire)
    }
}

pub(crate) struct TraderSession {
    api: NativeFront<TraderApi, dyn TraderSpi>,
    events: CallbackStream<Event>,
    queries: QueryPacing,
    login: Option<TraderLogin>,
    account_binding: Option<AccountBinding>,
    private_update: Arc<AtomicBool>,
    session_valid: Arc<NativeSessionValidity>,
}

impl Drop for TraderSession {
    fn drop(&mut self) {
        self.session_valid.invalidate();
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
        self.session_valid.invalidate();
        self.api.close().await
    }

    fn open(front: &CtpFrontConfig, slot: &NativeFrontSlot) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-td-")
            .tempdir()?;
        let path = sdk_path(&front.library)?;
        let lease = slot.acquire()?;
        let mut api = std::panic::catch_unwind(|| {
            TraderApiBuilder::new()
                .with_dynlib(&path)
                .flow_path(format!("{}/", flow.path().display()))
                .production_mode(front.production_mode)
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
        let session_valid = Arc::new(NativeSessionValidity::new(Arc::clone(&sender.overflow)));
        let release = Arc::clone(&sender.release);
        let mut callbacks: Box<dyn TraderSpi> = Box::new(Callbacks {
            events: sender,
            private_update: Arc::clone(&private_update),
            session_valid: Arc::clone(&session_valid),
        });
        api.register_spi(std::ptr::from_mut(callbacks.as_mut()));
        api.register_front(&front.address);
        let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
        #[cfg(feature = "openctp-v6_7_11")]
        api.subscribe_private_topic(quick);
        #[cfg(feature = "ctp-v6_7_13")]
        api.subscribe_private_topic(quick, 1);
        api.subscribe_public_topic(quick);
        api.init();
        Ok(Self {
            api: NativeFront::new(api, callbacks, flow, release, TraderApi::release, lease),
            events,
            queries: QueryPacing::new(),
            login: None,
            account_binding: None,
            private_update,
            session_valid,
        })
    }

    pub(crate) async fn connect(
        config: &CtpTraderConfig,
        timeout: Duration,
        slot: &NativeFrontSlot,
    ) -> Result<Self> {
        let mut session = Self::open(&config.front, slot)?;
        let result = time::timeout(timeout, session.login(config))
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

    async fn login(&mut self, config: &CtpTraderConfig) -> Result<()> {
        let credentials = &config.credentials;
        while !matches!(self.next(0).await?, Event::Connected) {}
        ensure!(
            self.session_valid.is_connecting(),
            "CTP Trader front changed before login"
        );

        if let Some(auth) = &config.authentication {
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
                if let Event::Authentication(response, row) = self.next(AUTHENTICATE_ID).await?
                    && response.request_id == AUTHENTICATE_ID
                {
                    response.check("Trader authentication")?;
                    if let Some(row) = &row {
                        row.validate(config)?;
                    }
                    if response.last {
                        row.context("CTP Trader authentication omitted its result")?;
                        break;
                    }
                }
            }
        }

        ensure!(
            self.session_valid.is_connecting(),
            "CTP Trader front changed before login"
        );
        let mut login = user_login(credentials)?;
        let code = self.api.req_user_login(&mut login, LOGIN_ID);
        login.Password.fill(0);
        check_send(code, "Trader login")?;
        loop {
            if let Event::Login(response, row) = self.next(LOGIN_ID).await?
                && response.request_id == LOGIN_ID
            {
                response.check("Trader login")?;
                if let Some(row) = &row {
                    row.validate(credentials)?;
                }
                if response.last {
                    let login = row.context("CTP Trader login omitted its result")?;
                    self.session_valid.confirm_login()?;
                    self.login = Some(login);
                    break;
                }
            }
        }
        Ok(())
    }

    async fn lookup(&mut self, instrument_id: InstrumentId) -> Result<InstrumentDefinition> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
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
        let definition = collect_definition(self, id, symbol, exchange).await?;
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        Ok(definition)
    }

    pub(crate) async fn account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
        timeout: Duration,
    ) -> Result<AccountSnapshot> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        ensure!(self.account_binding.is_none(), "CTP Trader account is already bound");
        ensure!(!investor_id.is_empty() && !native_account_id.is_empty(), "Missing CTP account identity");
        let account = time::timeout(timeout, self.query_account(investor_id, native_account_id))
            .await
            .context("CTP account query timed out")??;
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        self.account_binding = Some(AccountBinding {
            investor_id: investor_id.to_owned(),
            account_id: native_account_id.to_owned(),
        });
        Ok(account)
    }

    async fn query_account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
    ) -> Result<AccountSnapshot> {
        let mut request = CThostFtdcQryTradingAccountField::default();
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, investor_id, "InvestorID")?;
        put(&mut request.AccountID, native_account_id, "AccountID")?;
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
                if let Some(row) = row {
                    let login = self.login.as_ref().context("CTP Trader is not logged in")?;
                    row.validate(login, native_account_id)?;
                    ensure!(account.is_none(), "CTP returned duplicate CNY account rows");
                    account = Some(row.snapshot);
                }
                if response.last {
                    return account.context("CTP did not return a CNY account");
                }
            }
        }
    }

    fn query_identity(&self) -> Result<(&TraderLogin, &AccountBinding)> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        Ok((
            self.login.as_ref().context("CTP Trader is not logged in")?,
            self.account_binding.as_ref().context("CTP Trader account is not bound")?,
        ))
    }

    pub(crate) async fn execution_coverage(
        &mut self,
        timeout: Duration,
    ) -> Result<ExecutionCoverage> {
        self.query_identity()?;
        time::timeout(timeout, async {
            let positions = self.query_positions().await?;
            let orders = self.query_orders().await?;
            let trades = self.query_trades().await?;
            ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
            Ok(ExecutionCoverage {
                login_trading_day: self.login.as_ref().map(|login| login.trading_day.clone()),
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

    async fn query_positions(&mut self) -> Result<Vec<PositionSnapshot>> {
        let mut request = CThostFtdcQryInvestorPositionField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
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

    async fn query_trades(&mut self) -> Result<Vec<TradeSnapshot>> {
        let mut request = CThostFtdcQryTradeField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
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

    async fn query_orders(&mut self) -> Result<Vec<OrderSnapshot>> {
        let mut request = CThostFtdcQryOrderField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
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
        extract: impl Fn(Event) -> Option<(Response, Option<InvestorRow<T>>)>,
    ) -> Result<Vec<T>> {
        let mut rows = Vec::new();
        loop {
            if let Some((response, row)) = extract(self.next(id).await?)
                && response.request_id == id
            {
                response.check(operation)?;
                if let Some(row) = row {
                    let (login, binding) = self.query_identity()?;
                    row.validate(login, binding)?;
                    rows.push(row.row);
                }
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
    config: &CtpTraderConfig,
    instrument_ids: &[InstrumentId],
    timeout: Duration,
    slot: &NativeFrontSlot,
) -> Result<Vec<InstrumentDefinition>> {
    let mut session = TraderSession::connect(config, timeout, slot).await?;
    let result = async {
        let mut definitions = Vec::with_capacity(instrument_ids.len());
        for &id in instrument_ids {
            definitions.push(
                time::timeout(timeout, session.lookup(id))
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
        let overflow = Arc::new(AtomicBool::new(false));
        let state = NativeSessionValidity::new(Arc::clone(&overflow));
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

        let state = NativeSessionValidity::new(Arc::clone(&overflow));
        state.front_connected();
        state.invalidate();
        assert!(state.confirm_login().is_err());
        assert!(!state.is_valid());

        let state = NativeSessionValidity::new(Arc::clone(&overflow));
        state.front_connected();
        state.front_connected();
        assert!(state.confirm_login().is_err());

        let state = NativeSessionValidity::new(Arc::clone(&overflow));
        state.front_connected();
        state.confirm_login().unwrap();
        overflow.store(true, Ordering::Release);
        assert!(!state.is_valid());
    }

    #[tokio::test]
    async fn trader_callbacks_preserve_authentication_and_login_facts() {
        use crate::config::CtpAuthentication;

        let (sink, mut events) = callback_queue(4);
        let validity = Arc::new(NativeSessionValidity::new(Arc::clone(&sink.overflow)));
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
}
