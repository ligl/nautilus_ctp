//! Native MD session, login and subscription requests.

mod callback;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use jiff::civil::Date;
use nautilus_common::live::dst::time;

use self::callback::Callbacks;
use super::{
    callback::{CallbackStream, callback_queue},
    native::{
        NativeFront, NativeFrontSlot, NativeReleaseError, NativeSessionFailure,
        NativeSessionValidity, keep_sdk_loaded, sdk_path,
    },
    protocol::{ProtocolError, Response, check_send, user_login},
};
use crate::{
    common::credential::CtpCredentials,
    config::CtpFrontConfig,
    market_data::RawMarketData,
};

// Ordinary native quotes own the copied SDK fields inline. Moving this
// payload through the bounded callback FIFO avoids a separate per-quote
// allocation; there is no fixed ABI size requirement.
#[expect(
    clippy::large_enum_variant,
    reason = "Inline owned quote payload avoids a per-quote heap allocation"
)]
pub(crate) enum MdEvent {
    SubscriptionAck {
        subscribe: bool,
        error_id: i32,
        symbol: String,
    },
    Quote(RawMarketData),
}

// Bootstrap, control and market observations share the same ordered queue.
// The nested market event owns only one raw frame, not another copy.
#[expect(
    clippy::large_enum_variant,
    reason = "One bounded ordered callback FIFO retains the inline quote payload"
)]
enum Event {
    Connected,
    Disconnected(i32),
    Md(MdEvent),
    Login(Response, Option<MdLogin>),
    Subscription(bool, Response, Option<String>),
    Error(Response),
}

const LOGIN_ID: i32 = 1;

/// Recovery policy consumes typed facts only. Unknown failures do not imply
/// that a different physical front would be healthier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MdRecoveryAction {
    RetryCurrent,
    TryNextFront,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdBootstrapFailure {
    LocalSetup,
    Credentials,
    LoginIdentity,
    ConnectTimeout,
    LoginTimeout,
    LoginResponse,
}

impl std::fmt::Display for MdBootstrapFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LocalSetup => "CTP MD local setup failed",
            Self::Credentials => "Invalid CTP MD credential fields",
            Self::LoginIdentity => "CTP MD login identity mismatch",
            Self::ConnectTimeout => "CTP MD front connection timed out",
            Self::LoginTimeout => "CTP MD login response timed out",
            Self::LoginResponse => "CTP MD login rejected",
        })
    }
}

impl std::error::Error for MdBootstrapFailure {}

impl MdRecoveryAction {
    pub(crate) fn for_error(error: &anyhow::Error) -> Self {
        if error.downcast_ref::<NativeReleaseError>().is_some() {
            return Self::Stop;
        }
        match error.downcast_ref::<MdBootstrapFailure>() {
            Some(MdBootstrapFailure::LocalSetup | MdBootstrapFailure::Credentials
                | MdBootstrapFailure::LoginIdentity) => return Self::Stop,
            // Either deadline means this endpoint did not complete bootstrap.
            // An absent response is not an explicit credential rejection.
            // The bounded sweep and inter-round backoff limit retries.
            Some(MdBootstrapFailure::ConnectTimeout | MdBootstrapFailure::LoginTimeout) => {
                return Self::TryNextFront;
            }
            Some(MdBootstrapFailure::LoginResponse) => {
                // CTP 6.7.11/6.7.13 error.xml: explicit invalid login,
                // inactive/missing identity, authentication/permission or
                // password requirements. Never retry these across fronts.
                if let Some(ProtocolError::Response { error_id, .. }) =
                    error.downcast_ref::<ProtocolError>()
                    && matches!(*error_id, 3 | 4 | 11 | 12 | 48 | 49 | 63 | 64 | 75 | 131 | 132 | 140 | 145 | 4042 | 4043 | 4060)
                {
                    return Self::Stop;
                }
                return Self::RetryCurrent;
            }
            None => {}
        }
        match error.downcast_ref::<NativeSessionFailure>() {
            Some(NativeSessionFailure::Disconnected(0x1001 | 0x1002 | 0x2001 | 0x2002)) => Self::TryNextFront,
            // OpenCTP TTS 6.7.11 reports reason 0 on a controlled TCP cut.
            // The callback still establishes a lost connection, even though
            // this SDK does not provide a specific reason in that case.
            #[cfg(feature = "openctp")]
            Some(NativeSessionFailure::Disconnected(0)) => Self::TryNextFront,
            _ => Self::RetryCurrent,
        }
    }
}

fn check_login_response(response: Response) -> Result<()> {
    response.check("MD login").context(MdBootstrapFailure::LoginResponse)
}

fn is_login_reply(response: Response) -> bool {
    response.request_id == LOGIN_ID || (cfg!(feature = "ctp") && response.request_id == 0)
}


/// One native subscription request, retained until its terminal response.
/// The MD SDK does not expose a caller-assigned subscription request ID.
struct PendingSubscription {
    symbol: String,
    subscribe: bool,
    instance: Option<u64>,
    deadline: time::Instant,
    error_id: i32,
}

impl PendingSubscription {
    fn new(symbol: &str, subscribe: bool, timeout: Duration) -> Self {
        Self {
            symbol: symbol.to_owned(),
            subscribe,
            instance: None,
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
    desired: BTreeMap<String, u64>,
    active: BTreeSet<String>,
    rejected: BTreeMap<String, u64>,
    pending: Option<PendingSubscription>,
    // Stable desired/active/rejected sets need no repeated diff scan.
    dirty: bool,
}

impl MdSubscriptions {
    fn set_desired(&mut self, symbol: &str, instance: Option<u64>) {
        if self.desired.get(symbol).copied() == instance {
            return;
        }
        self.dirty = true;
        if let Some(instance) = instance {
            if let Some(current) = self.desired.get_mut(symbol) {
                *current = instance;
            } else {
                self.desired.insert(symbol.to_owned(), instance);
            }
            if self.rejected.get(symbol).is_some_and(|rejected| *rejected != instance) {
                self.rejected.remove(symbol);
            }
        } else {
            self.desired.remove(symbol);
            self.rejected.remove(symbol);
        }
    }

    fn next_change(&self) -> Option<(&str, bool)> {
        if !self.dirty || self.pending.is_some() {
            return None;
        }
        // Remove obsolete subscriptions before adding new ones.
        self.active.iter().find(|symbol| !self.desired.contains_key(*symbol))
            .map(|symbol| (symbol.as_str(), false))
            .or_else(|| self.desired.iter()
                .find(|(symbol, instance)| !self.active.contains(*symbol)
                    && self.rejected.get(*symbol) != Some(*instance))
                .map(|(symbol, _)| (symbol.as_str(), true)))
    }

    fn is_unsubscribed(&self) -> bool {
        self.desired.is_empty() && self.active.is_empty() && self.pending.is_none()
    }

    fn accepts(&self, symbol: &str) -> bool {
        self.desired.contains_key(symbol) && self.active.contains(symbol)
            && !self.pending.as_ref().is_some_and(|pending| !pending.subscribe && pending.symbol == symbol)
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
        self.dirty = true;
        let PendingSubscription { symbol, subscribe, instance, error_id, .. } = request;
        if error_id == 0 {
            if subscribe {
                self.active.insert(symbol.clone());
            } else {
                self.active.remove(&symbol);
            }
        } else if subscribe {
            if let Some(instance) = instance
                && self.desired.get(&symbol) == Some(&instance)
            {
                self.rejected.insert(symbol.clone(), instance);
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
    if !is_login_reply(response) {
        return Ok(false);
    }
    check_login_response(response)?;
    if let Some(login) = login {
        // SimNow CTP 6.7.13 (2026-12-08) confirms MD login and delivers
        // quotes without identity echoes. Any supplied identity must match.
        if (!login.broker_id.is_empty() && login.broker_id != broker_id)
            || (!login.user_id.is_empty() && login.user_id != user_id)
        {
            return Err(MdBootstrapFailure::LoginIdentity.into());
        }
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

/// Local monotonic measurements of bootstrap progress, not network RTT.
pub(crate) struct MdBootstrapTiming {
    pub(crate) front_wait: Duration,
    pub(crate) login_wait: Duration,
}

pub(crate) struct MdSession {
    api: NativeFront<MdApi, dyn MdSpi>,
    events: CallbackStream<Event>,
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
        address: &str,
        credentials: &CtpCredentials,
        timeout: Duration,
        slot: &NativeFrontSlot,
    ) -> Result<(Self, MdBootstrapTiming)> {
        let mut session = (|| -> Result<Self> {
            let flow = tempfile::Builder::new()
                .prefix("nautilus-ctp-md-")
                .tempdir()?;
            let path = sdk_path(&front.library)?;
            let (sender, events) = callback_queue(1024);
            let quiet = sender.openctp_quiet();
            let validity = sender.validity();
            let callbacks: Box<dyn MdSpi> = Box::new(Callbacks {
                events: sender,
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
                api.register_front(address);
                api.init();
            })?;
            Ok(Self {
                api,
                events,
                subscriptions: MdSubscriptions::default(),
                subscription_timeout: timeout,
                validity,
            })
        })().context(MdBootstrapFailure::LocalSetup)?;
        let waiting_started = Instant::now();
        let mut connected_at = None;
        let result = match time::timeout(timeout, session.login(credentials, &mut connected_at)).await {
            Ok(result) => result,
            Err(_) => Err(match session.validity.failure() {
                failure @ (NativeSessionFailure::Disconnected(_) | NativeSessionFailure::CallbackOverflow) => failure.into(),
                NativeSessionFailure::Invalid if connected_at.is_none() && !session.validity.is_connecting() => MdBootstrapFailure::ConnectTimeout.into(),
                NativeSessionFailure::Invalid => MdBootstrapFailure::LoginTimeout.into(),
            }),
        };
        if let Err(error) = result {
            session
                .close()
                .await
                .with_context(|| format!("CTP MD bootstrap failed: {error:#}"))?;
            return Err(error);
        }
        let connected_at = connected_at.expect("successful login requires front confirmation");
        let timing = MdBootstrapTiming {
            front_wait: connected_at.duration_since(waiting_started),
            login_wait: connected_at.elapsed(),
        };
        Ok((session, timing))
    }

    /// Bootstrap once; no login request state survives a successful connect.
    async fn login(
        &mut self,
        credentials: &CtpCredentials,
        connected_at: &mut Option<Instant>,
    ) -> Result<()> {
        loop {
            match self.events.next().await? {
                Event::Connected => {
                    *connected_at = Some(Instant::now());
                    break;
                }
                Event::Disconnected(reason) => return Err(NativeSessionFailure::Disconnected(reason).into()),
                Event::Error(response) => response.check("MD")?,
                Event::Subscription(..) => bail!("Unexpected CTP MD subscription response during login"),
                Event::Login(..) | Event::Md(_) => {}
            }
        }
        if !self.validity.is_connecting() {
            return Err(self.validity.failure().into());
        }
        let mut request = user_login(credentials).context(MdBootstrapFailure::Credentials)?;
        let code = self.api.req_user_login(&mut request, LOGIN_ID);
        request.Password.fill(0);
        check_send(code, "MD login")?;
        loop {
            match self.events.next().await? {
                Event::Connected => bail!("CTP MD front changed during login"),
                Event::Disconnected(reason) => return Err(NativeSessionFailure::Disconnected(reason).into()),
                Event::Login(response, login) => {
                    if validate_login_reply(
                        response, login.as_ref(), &credentials.broker_id, &credentials.user_id,
                    )? {
                        self.validity.confirm_login().map_err(|_| self.validity.failure())?;
                        return self.ensure_valid();
                    }
                }
                Event::Error(response) => {
                    if is_login_reply(response) {
                        check_login_response(response)?;
                    } else {
                        response.check("MD")?;
                    }
                }
                Event::Subscription(..) => bail!("Unexpected CTP MD subscription response during login"),
                Event::Md(_) => {}
            }
        }
    }

    pub(crate) fn outstanding_callbacks(&self) -> usize {
        self.events.outstanding()
    }

    /// Express a desired subscription; next_callback drives native changes.
    /// Repeated requests are idempotent. Confirmation is asynchronous.
    pub(crate) fn subscribe(&mut self, symbol: &str, instance: u64) -> Result<()> {
        self.set_subscription(symbol, Some(instance))
    }

    /// Withdraw a desired subscription; next_callback drives native changes.
    pub(crate) fn unsubscribe(&mut self, symbol: &str) -> Result<()> {
        self.set_subscription(symbol, None)
    }

    /// All subscription intent has been withdrawn and the venue has no
    /// confirmed or potentially outstanding subscriptions on this session.
    pub(crate) fn is_unsubscribed(&self) -> bool {
        self.subscriptions.is_unsubscribed()
    }

    fn set_subscription(&mut self, symbol: &str, instance: Option<u64>) -> Result<()> {
        self.ensure_valid()?;
        ensure!(
            !symbol.is_empty() && symbol.is_ascii() && !symbol.as_bytes().contains(&0),
            "Invalid CTP MD subscription symbol"
        );
        self.subscriptions.set_desired(symbol, instance);
        Ok(())
    }

    fn submit_next_subscription(&mut self) -> Result<()> {
        if !self.subscriptions.dirty || self.subscriptions.pending.is_some() {
            return Ok(());
        }
        let Some((symbol, subscribe)) = self.subscriptions.next_change() else {
            self.subscriptions.dirty = false;
            return Ok(());
        };
        self.ensure_valid()?;
        let mut pending = PendingSubscription::new(symbol, subscribe, self.subscription_timeout);
        if subscribe {
            pending.instance = self.subscriptions.desired.get(symbol).copied();
        }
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
            return Err(match self.validity.failure() {
                NativeSessionFailure::Invalid => error,
                failure => failure.into(),
            });
        }
        if !self.validity.is_valid() {
            return Err(self.validity.failure().into());
        }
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
            Event::Disconnected(reason) => return Err(NativeSessionFailure::Disconnected(reason).into()),
            Event::Md(MdEvent::Quote(quote)) => {
                self.ensure_valid()?;
                self.subscriptions.accepts(quote.sdk_instrument_id.as_str())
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
