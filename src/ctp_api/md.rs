//! Native MD session, login and subscription requests.

mod callback;

use std::{
    collections::{BTreeMap, BTreeSet},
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
        symbol: String,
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

/// One native subscription request, retained until its terminal response.
/// The MD SDK does not expose a caller-assigned subscription request ID.
struct PendingSubscription {
    symbol: String,
    subscribe: bool,
    deadline: time::Instant,
    error_id: i32,
}

impl PendingSubscription {
    fn new(symbol: &str, subscribe: bool, timeout: Duration) -> Self {
        Self {
            symbol: symbol.to_owned(),
            subscribe,
            deadline: time::Instant::now() + timeout,
            error_id: 0,
        }
    }

    fn ensure_not_expired(&self) -> Result<()> {
        ensure!(
            time::Instant::now() < self.deadline,
            "CTP MD subscription acknowledgement timed out"
        );
        Ok(())
    }

    /// One callback at most. The absolute deadline belongs to the request,
    /// not to this cancellable receive future.
    async fn next_callback(&self, events: &mut CallbackStream<Event>) -> Result<Event> {
        self.ensure_not_expired()?;
        let result = tokio::select! {
            biased;
            () = time::sleep_until(self.deadline) => {
                bail!("CTP MD subscription acknowledgement timed out")
            }
            event = events.next() => event,
        };
        self.ensure_not_expired()?;
        result
    }

    fn acknowledge(
        pending: &mut Option<Self>,
        subscribe: bool,
        response: Response,
        symbol: Option<&str>,
    ) -> Result<Option<MdEvent>> {
        let Some(request) = pending.as_mut() else {
            bail!("CTP MD subscription response without an in-flight request");
        };
        ensure!(
            request.subscribe == subscribe && symbol.is_none_or(|value| value == request.symbol),
            "CTP MD subscription response does not match the in-flight request"
        );
        if response.error_id != 0 {
            ensure!(
                request.error_id == 0 || request.error_id == response.error_id,
                "Conflicting CTP MD subscription response errors"
            );
            request.error_id = response.error_id;
        }
        if !response.last {
            return Ok(None);
        }
        let request = pending.take().expect("matched pending subscription");
        Ok(Some(MdEvent::SubscriptionAck {
            subscribe: request.subscribe,
            error_id: request.error_id,
            symbol: request.symbol,
        }))
    }
}

/// Native subscription state for one MD generation. Desired changes are
/// coalesced; only the difference from confirmed subscriptions is submitted.
#[derive(Default)]
struct MdSubscriptions {
    desired: BTreeSet<String>,
    active: BTreeSet<String>,
    rejected: BTreeSet<String>,
    pending: Option<PendingSubscription>,
}

impl MdSubscriptions {
    fn set_desired(&mut self, symbol: &str, subscribe: bool) {
        if subscribe {
            self.desired.insert(symbol.to_owned());
        } else {
            self.desired.remove(symbol);
            self.rejected.remove(symbol);
        }
    }

    fn next_change(&self) -> Option<(&str, bool)> {
        if self.pending.is_some() {
            return None;
        }
        // Remove obsolete subscriptions before adding new ones.
        self.active.difference(&self.desired).next()
            .map(|symbol| (symbol.as_str(), false))
            .or_else(|| self.desired.difference(&self.active)
                .find(|symbol| !self.rejected.contains(*symbol))
                .map(|symbol| (symbol.as_str(), true)))
    }

    fn is_unsubscribed(&self) -> bool {
        self.desired.is_empty() && self.active.is_empty() && self.pending.is_none()
    }

    fn accepts(&self, symbol: &str) -> bool {
        self.desired.contains(symbol) && self.active.contains(symbol)
    }

    fn acknowledge(
        &mut self,
        subscribe: bool,
        response: Response,
        symbol: Option<&str>,
    ) -> Result<Option<MdEvent>> {
        let event = PendingSubscription::acknowledge(&mut self.pending, subscribe, response, symbol)?;
        if let Some(MdEvent::SubscriptionAck { subscribe, error_id, symbol }) = &event {
            if *error_id == 0 {
                if *subscribe {
                    self.active.insert(symbol.clone());
                } else {
                    self.active.remove(symbol);
                }
            } else if *subscribe {
                if self.desired.contains(symbol) {
                    self.rejected.insert(symbol.clone());
                }
            } else {
                bail!("CTP MD subscription change rejected ({error_id})");
            }
        }
        Ok(event)
    }
}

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
    subscriptions: MdSubscriptions,
    subscription_timeout: Duration,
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
        let release = sender.release_guard();
        let capture_raw = Arc::new(RwLock::new(BTreeMap::new()));
        let validity = sender.validity();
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
            subscriptions: MdSubscriptions::default(),
            subscription_timeout: timeout,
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

    /// Express a desired subscription; next_callback drives native changes.
    /// Repeated requests are idempotent. Confirmation is asynchronous.
    pub(crate) fn subscribe(&mut self, symbol: &str) -> Result<()> {
        self.set_subscription(symbol, true)
    }

    /// Withdraw a desired subscription; next_callback drives native changes.
    pub(crate) fn unsubscribe(&mut self, symbol: &str) -> Result<()> {
        self.set_subscription(symbol, false)
    }

    /// All subscription intent has been withdrawn and the venue has no
    /// confirmed or potentially outstanding subscriptions on this session.
    pub(crate) fn is_unsubscribed(&self) -> bool {
        self.subscriptions.is_unsubscribed()
    }

    fn set_subscription(&mut self, symbol: &str, subscribe: bool) -> Result<()> {
        self.ensure_valid()?;
        ensure!(
            !symbol.is_empty() && symbol.is_ascii() && !symbol.as_bytes().contains(&0),
            "Invalid CTP MD subscription symbol"
        );
        self.subscriptions.set_desired(symbol, subscribe);
        Ok(())
    }

    fn submit_next_subscription(&mut self) -> Result<()> {
        let Some((symbol, subscribe)) = self.subscriptions.next_change() else {
            return Ok(());
        };
        self.ensure_valid()?;
        let pending = PendingSubscription::new(symbol, subscribe, self.subscription_timeout);
        let (code, operation) = if subscribe {
            (self.api.subscribe_market_data(&[symbol]), "MD subscribe")
        } else {
            (self.api.unsubscribe_market_data(&[symbol]), "MD unsubscribe")
        };
        if let Err(error) = check_send(code, operation) {
            self.validity.invalidate();
            return Err(error);
        }
        self.subscriptions.pending = Some(pending);
        Ok(())
    }

    pub(crate) fn ensure_valid(&self) -> Result<()> {
        // The client may be servicing another select branch. Check expiry
        // before any further session work, including a bar cutoff.
        if let Some(pending) = &self.subscriptions.pending
            && let Err(error) = pending.ensure_not_expired()
        {
            self.validity.invalidate();
            return Err(error);
        }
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

    /// Drive at most one new native subscription request, then consume exactly
    /// one callback, including replies that produce no client event.
    /// Cancellation of the receive does not discard an accepted request.
    pub(crate) async fn next_callback(&mut self) -> Result<Option<MdEvent>> {
        self.submit_next_subscription()?;
        let event = match &self.subscriptions.pending {
            Some(pending) => pending.next_callback(&mut self.events).await,
            None => self.events.next().await,
        };
        let result = match event {
            Ok(event) => self.handle_callback(event),
            Err(error) => Err(error),
        };
        if result.is_err() {
            self.validity.invalidate();
        }
        result
    }

    fn handle_callback(&mut self, event: Event) -> Result<Option<MdEvent>> {
        Ok(match event {
            Event::Md(event @ (MdEvent::Connected | MdEvent::Disconnected(_))) => {
                self.login_pending = None;
                self.login = None;
                self.subscriptions = MdSubscriptions::default();
                Some(event)
            }
            Event::Md(MdEvent::Quote(quote)) => {
                if self.login.is_some() {
                    self.ensure_valid()?;
                    self.subscriptions.accepts(&quote.instrument_id)
                        .then_some(MdEvent::Quote(quote))
                } else {
                    None
                }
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
            Event::Subscription(subscribe, response, symbol) => {
                self.ensure_valid()?;
                self.subscriptions.acknowledge(subscribe, response, symbol.as_deref())?
            }
            Event::Error(response) => {
                response.check("MD")?;
                None
            }
            Event::Login(..) => None,
        })
    }
}

#[cfg(test)]
mod tests;
