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
    SubscriptionAck {
        subscribe: bool,
        error_id: i32,
        symbol: String,
    },
    UnknownQuoteExchange(UnknownCtpExchange),
    Quote(QuoteSnapshot),
}

enum Event {
    Connected,
    Disconnected(i32),
    Md(MdEvent),
    Login(Response, Option<MdLogin>),
    Subscription(bool, Response, Option<String>),
    Error(Response),
}

type RawSubscriptions = BTreeMap<String, InstrumentId>;

const LOGIN_ID: i32 = 1;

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

    fn acknowledge(
        &mut self,
        subscribe: bool,
        response: Response,
        symbol: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.subscribe == subscribe && symbol.is_none_or(|value| value == self.symbol),
            "CTP MD subscription response does not match the in-flight request"
        );
        if response.error_id != 0 {
            ensure!(
                self.error_id == 0 || self.error_id == response.error_id,
                "Conflicting CTP MD subscription response errors"
            );
            self.error_id = response.error_id;
        }
        Ok(())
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
        let request = self.pending.as_mut()
            .context("CTP MD subscription response without an in-flight request")?;
        request.acknowledge(subscribe, response, symbol)?;
        if !response.last {
            return Ok(None);
        }
        let request = self.pending.take().expect("matched pending subscription");
        let PendingSubscription { symbol, subscribe, error_id, .. } = request;
        if error_id == 0 {
            if subscribe {
                self.active.insert(symbol.clone());
            } else {
                self.active.remove(&symbol);
            }
        } else if subscribe {
            if self.desired.contains(&symbol) {
                self.rejected.insert(symbol.clone());
            }
        } else {
            bail!("CTP MD subscription change rejected ({error_id})");
        }
        Ok(Some(MdEvent::SubscriptionAck { subscribe, error_id, symbol }))
    }
}

struct MdLogin {
    broker_id: String,
    user_id: String,
    trading_day: String,
}

/// Validate a reply to the single login request of this native generation.
fn validate_login_reply(
    response: Response,
    login: Option<&MdLogin>,
    broker_id: &str,
    user_id: &str,
) -> Result<bool> {
    if response.request_id != LOGIN_ID
        && !(cfg!(feature = "ctp-v6_7_13") && response.request_id == 0)
    {
        return Ok(false);
    }
    response.check("MD login")?;
    if let Some(login) = login {
        ensure!(
            !login.broker_id.is_empty()
                && !login.user_id.is_empty()
                && login.broker_id == broker_id
                && login.user_id == user_id,
            "CTP MD login identity mismatch"
        );
        // A missing MD login date is not a market event date.
        ensure!(
            login.trading_day.is_empty()
                || (login.trading_day.len() == 8
                    && login.trading_day.bytes().all(|b| b.is_ascii_digit())
                    && Date::strptime("%Y%m%d", &login.trading_day).is_ok()),
            "Invalid CTP MD login TradingDay"
        );
    }
    if response.last {
        login.context("CTP MD login omitted its result")?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) struct MdSession {
    api: NativeFront<MdApi, dyn MdSpi>,
    events: CallbackStream<Event>,
    capture_raw: Arc<RwLock<RawSubscriptions>>,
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
        let quiet = sender.openctp_quiet();
        let capture_raw = Arc::new(RwLock::new(BTreeMap::new()));
        let validity = sender.validity();
        let callbacks: Box<dyn MdSpi> = Box::new(Callbacks {
            events: sender,
            capture_raw: Arc::clone(&capture_raw),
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
        let mut api = NativeFront::new(api, callbacks, flow, quiet, MdApi::release, lease);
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
            subscriptions: MdSubscriptions::default(),
            subscription_timeout: timeout,
            validity,
        };
        let result = time::timeout(timeout, session.login(credentials))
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

    /// Bootstrap once; no login request state survives a successful connect.
    async fn login(&mut self, credentials: &CtpCredentials) -> Result<()> {
        loop {
            match self.events.next().await? {
                Event::Connected => break,
                Event::Disconnected(reason) => bail!("CTP MD disconnected during login ({reason})"),
                Event::Error(response) => response.check("MD")?,
                Event::Subscription(..) => bail!("Unexpected CTP MD subscription response during login"),
                Event::Login(..) | Event::Md(_) => {}
            }
        }
        ensure!(
            self.validity.is_connecting(),
            "CTP MD front changed before login"
        );
        let mut request = user_login(credentials)?;
        let code = self.api.req_user_login(&mut request, LOGIN_ID);
        request.Password.fill(0);
        check_send(code, "MD login")?;
        loop {
            match self.events.next().await? {
                Event::Connected => bail!("CTP MD front changed during login"),
                Event::Disconnected(reason) => bail!("CTP MD disconnected during login ({reason})"),
                Event::Login(response, login) => {
                    if validate_login_reply(
                        response, login.as_ref(), &credentials.broker_id, &credentials.user_id,
                    )? {
                        self.validity.confirm_login()?;
                        return self.ensure_valid();
                    }
                }
                Event::Error(response) => response.check("MD")?,
                Event::Subscription(..) => bail!("Unexpected CTP MD subscription response during login"),
                Event::Md(_) => {}
            }
        }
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
            self.validity.is_valid(),
            "CTP MD session is not valid"
        );
        Ok(())
    }

    /// One callback at most. The deadline belongs to the request, not the
    /// cancellable receive future.
    async fn receive_callback(
        events: &mut CallbackStream<Event>,
        pending: Option<&PendingSubscription>,
    ) -> Result<Event> {
        let Some(pending) = pending else {
            return events.next().await;
        };
        pending.ensure_not_expired()?;
        let result = tokio::select! {
            biased;
            () = time::sleep_until(pending.deadline) => {
                bail!("CTP MD subscription acknowledgement timed out")
            }
            event = events.next() => event,
        };
        pending.ensure_not_expired()?;
        result
    }

    /// Drive at most one new native subscription request, then consume exactly
    /// one callback, including replies that produce no client event.
    /// Cancellation of the receive does not discard an accepted request.
    pub(crate) async fn next_callback(&mut self) -> Result<Option<MdEvent>> {
        self.submit_next_subscription()?;
        let event = Self::receive_callback(
            &mut self.events, self.subscriptions.pending.as_ref(),
        ).await;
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
            Event::Connected => bail!("CTP MD front changed"),
            Event::Disconnected(reason) => bail!("CTP MD front disconnected ({reason})"),
            Event::Md(MdEvent::Quote(quote)) => {
                self.ensure_valid()?;
                self.subscriptions.accepts(&quote.instrument_id)
                    .then_some(MdEvent::Quote(quote))
            }
            Event::Md(event) => {
                self.ensure_valid()?;
                Some(event)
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
