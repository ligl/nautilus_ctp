//! Native MD session, login and subscription requests.

mod callback;

use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use jiff::civil::Date;
use nautilus_common::live::dst::time;
use nautilus_core::UnixNanos;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use self::callback::Callbacks;
use super::{
    callback::{CallbackStream, callback_queue},
    native::{NativeFront, NativeFrontSlot, NativeSessionValidity, keep_sdk_loaded, sdk_path},
    protocol::{Response, check_send, sdk_decimal, user_login},
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, UnknownCtpExchange},
    },
    config::CtpFrontConfig,
    market_data::{CTP_BOOK_LEVELS, CtpTick},
};

#[derive(Clone, Copy, Default)]
pub(crate) struct BookLevel {
    pub price: Option<Decimal>,
    pub volume: i32,
}

impl BookLevel {
    fn from_sdk(price: f64, volume: i32) -> Self {
        Self {
            price: if volume == 0 || price == f64::MAX {
                None
            } else {
                sdk_decimal(price)
            },
            volume,
        }
    }
}

#[derive(Clone)]
pub(crate) struct QuoteSnapshot {
    pub instrument_id: String,
    pub exchange: Option<CtpExchange>,
    pub action_day: String,
    pub trading_day: String,
    pub update_time: String,
    pub update_millis: i32,
    pub bids: [BookLevel; CTP_BOOK_LEVELS],
    pub asks: [BookLevel; CTP_BOOK_LEVELS],
    pub last_price: Option<Decimal>,
    pub day_high: Option<Decimal>,
    pub day_low: Option<Decimal>,
    pub volume: i32,
    pub turnover: Option<Decimal>,
    pub received: UnixNanos,
    pub raw: Option<Box<CtpTick>>,
}

pub(crate) enum MdEvent {
    Connected,
    Disconnected(i32),
    LoggedIn,
    SubscriptionAck {
        subscribe: bool,
        error_id: i32,
        symbol: Option<String>,
    },
    UnknownQuoteExchange(UnknownCtpExchange),
    Quote(QuoteSnapshot),
}

enum Event {
    Md(MdEvent),
    Login(Response, Option<MdLogin>),
    Subscription(bool, Response, Option<String>),
    Error(Response),
}

type RawSubscriptions = BTreeMap<String, InstrumentId>;

struct MdLogin {
    broker_id: String,
    user_id: String,
    trading_day: String,
}

struct PendingLogin {
    request_id: i32,
    broker_id: String,
    user_id: String,
}

impl PendingLogin {
    fn matches(&self, response: Response) -> bool {
        response.request_id == self.request_id
            || (cfg!(feature = "ctp-v6_7_13") && response.request_id == 0)
    }

    fn validate(&self, login: &MdLogin) -> Result<()> {
        ensure!(
            !login.broker_id.is_empty()
                && !login.user_id.is_empty()
                && login.broker_id == self.broker_id
                && login.user_id == self.user_id,
            "CTP MD login identity mismatch"
        );
        // A missing MD login date is not a market event date. Quotes carry
        // their own exchange date fields.
        ensure!(
            login.trading_day.is_empty()
                || (login.trading_day.len() == 8
                    && login.trading_day.bytes().all(|b| b.is_ascii_digit())
                    && Date::strptime("%Y%m%d", &login.trading_day).is_ok()),
            "Invalid CTP MD login TradingDay"
        );
        Ok(())
    }

    fn complete(&self, response: Response, login: Option<MdLogin>) -> Result<Option<MdLogin>> {
        response.check("MD login")?;
        if let Some(row) = &login {
            self.validate(row)?;
        }
        if response.last {
            return Ok(Some(login.context("CTP MD login omitted its result")?));
        }
        Ok(None)
    }
}

pub(crate) struct MdSession {
    api: NativeFront<MdApi, dyn MdSpi>,
    events: CallbackStream<Event>,
    capture_raw: Arc<RwLock<RawSubscriptions>>,
    next_request_id: i32,
    login_pending: Option<PendingLogin>,
    login: Option<MdLogin>,
    validity: Arc<NativeSessionValidity>,
}

impl Drop for MdSession {
    fn drop(&mut self) {
        self.validity.invalidate();
    }
}

impl MdSession {
    pub(crate) async fn close(mut self) -> Result<()> {
        self.validity.invalidate();
        self.api.close().await
    }

    pub(crate) async fn connect(
        front: &CtpFrontConfig,
        credentials: &CtpCredentials,
        timeout: Duration,
        slot: &NativeFrontSlot,
    ) -> Result<Self> {
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-md-")
            .tempdir()?;
        let path = sdk_path(&front.library)?;
        let (sender, events) = callback_queue(1024);
        let release = sender.release.clone();
        let capture_raw = Arc::new(RwLock::new(BTreeMap::new()));
        let validity = Arc::new(NativeSessionValidity::new(Arc::clone(&sender.overflow)));
        let callbacks: Box<dyn MdSpi> = Box::new(Callbacks {
            events: sender,
            capture_raw: Arc::clone(&capture_raw),
            validity: Arc::clone(&validity),
        });
        let lease = slot.acquire()?;
        let api = std::panic::catch_unwind(|| {
            MdApiBuilder::new()
                .with_dynlib(&path)
                .flow_path(format!("{}/", flow.path().display()))
                .production_mode(front.production_mode)
                .build()
        })
        .map_err(|_| anyhow::anyhow!("Could not initialize CTP Md SDK from {}", path.display()))?
        .map_err(anyhow::Error::msg)?;
        ensure!(
            !api.api_ptr.is_null(),
            "CTP Md API constructor returned null"
        );
        let mut api = NativeFront::new(api, callbacks, flow, release, MdApi::release, lease);
        api.initialize(|api, spi| {
            keep_sdk_loaded(path, api.dynlib.take());
            api.register_spi(std::ptr::from_mut(spi));
            api.register_front(&front.address);
            api.init();
        })?;
        let mut session = Self {
            api,
            events,
            capture_raw,
            next_request_id: 1,
            login_pending: None,
            login: None,
            validity,
        };
        let result = time::timeout(timeout, async {
            loop {
                match session.next().await? {
                    MdEvent::Connected => session.login(credentials)?,
                    MdEvent::LoggedIn => return session.ensure_valid(),
                    MdEvent::Disconnected(reason) => {
                        bail!("CTP MD disconnected during login ({reason})")
                    }
                    MdEvent::Quote(_)
                    | MdEvent::SubscriptionAck { .. }
                    | MdEvent::UnknownQuoteExchange(_) => {}
                }
            }
        })
        .await
        .context("CTP MD bootstrap timed out")
        .and_then(|login| login);
        if let Err(error) = result {
            session
                .close()
                .await
                .with_context(|| format!("CTP MD bootstrap failed: {error:#}"))?;
            return Err(error);
        }
        Ok(session)
    }

    fn login(&mut self, credentials: &CtpCredentials) -> Result<()> {
        ensure!(
            self.validity.is_connecting(),
            "CTP MD front changed before login"
        );
        ensure!(self.login_pending.is_none(), "CTP MD login already pending");
        let request_id = self.next_request_id;
        self.next_request_id = request_id
            .checked_add(1)
            .context("CTP MD request IDs exhausted")?;
        let mut request = user_login(credentials)?;
        let code = self.api.req_user_login(&mut request, request_id);
        request.Password.fill(0);
        check_send(code, "MD login")?;
        self.login_pending = Some(PendingLogin {
            request_id,
            broker_id: credentials.broker_id.clone(),
            user_id: credentials.user_id.clone(),
        });
        Ok(())
    }

    pub(crate) fn set_capture_raw(&self, subscriptions: RawSubscriptions) -> Result<()> {
        *self
            .capture_raw
            .write()
            .map_err(|_| anyhow::anyhow!("CTP raw subscription state is unavailable"))? =
            subscriptions;
        Ok(())
    }

    pub(crate) fn queued_callbacks(&self) -> usize {
        self.events.queued()
    }

    pub(crate) fn subscribe(&self, symbol: &str) -> Result<()> {
        self.ensure_valid()?;
        check_send(self.api.subscribe_market_data(&[symbol]), "MD subscribe")
    }

    pub(crate) fn unsubscribe(&self, symbol: &str) -> Result<()> {
        self.ensure_valid()?;
        check_send(
            self.api.unsubscribe_market_data(&[symbol]),
            "MD unsubscribe",
        )
    }

    pub(crate) fn ensure_valid(&self) -> Result<()> {
        ensure!(
            self.login.is_some() && self.validity.is_valid(),
            "CTP MD session is not valid"
        );
        Ok(())
    }

    async fn next(&mut self) -> Result<MdEvent> {
        loop {
            if let Some(event) = self.next_callback().await? {
                return Ok(event);
            }
        }
    }

    /// Consume exactly one native callback, including replies that produce no
    /// client event. The caller uses this boundary for its queue watermark.
    pub(crate) async fn next_callback(&mut self) -> Result<Option<MdEvent>> {
        Ok(match self.events.next().await? {
            Event::Md(event @ (MdEvent::Connected | MdEvent::Disconnected(_))) => {
                self.login_pending = None;
                self.login = None;
                Some(event)
            }
            Event::Md(event) => {
                if self.login.is_some() {
                    self.ensure_valid()?;
                    Some(event)
                } else {
                    None
                }
            }
            Event::Login(response, login)
                if self
                    .login_pending
                    .as_ref()
                    .is_some_and(|pending| pending.matches(response)) =>
            {
                let pending = self.login_pending.as_ref().expect("pending CTP MD login");
                if let Some(login) = pending.complete(response, login)? {
                    self.validity.confirm_login()?;
                    self.login_pending = None;
                    self.login = Some(login);
                    Some(MdEvent::LoggedIn)
                } else {
                    None
                }
            }
            Event::Subscription(subscribe, response, symbol)
                if response.last || response.error_id != 0 =>
            {
                self.ensure_valid()?;
                Some(MdEvent::SubscriptionAck {
                    subscribe,
                    error_id: response.error_id,
                    symbol,
                })
            }
            Event::Error(response) => {
                response.check("MD")?;
                None
            }
            Event::Subscription(..) | Event::Login(..) => None,
        })
    }
}

#[cfg(test)]
mod tests;
