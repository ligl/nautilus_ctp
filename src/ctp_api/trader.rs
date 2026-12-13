//! Native Trader session, account binding, queries and isolated command dispatch.

mod callback;
#[allow(dead_code)]
mod commands;
#[allow(dead_code)]
mod order_ref;
mod query;
mod rates;
mod snapshot;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ctp2rs::v1alpha1::*;
use jiff::civil::Date;
use nautilus_common::live::dst::time;
use nautilus_core::UnixNanos;
use nautilus_model::identifiers::InstrumentId;
use rust_decimal::Decimal;

use self::{
    callback::Callbacks,
    query::{QueryGuard, QueryPacing, TraderEvents},
};
use super::{
    callback::callback_queue,
    native::{NativeFront, NativeFrontSlot, NativeSessionValidity, keep_sdk_loaded, sdk_path},
    protocol::{Response, check_send, put, text, user_login},
};
use crate::{
    common::{
        credential::CtpCredentials,
        enums::{CtpExchange, split_future_id, future_id, native_future_symbol},
    },
    config::{CtpFrontConfig, CtpTraderConfig},
};

pub(crate) use commands::{CommandAttempt, NativeLimitOrder, ReplyEvidence};
pub(crate) use rates::RateFacts;
use rates::{BrokerParamsRow, CommissionRate, ContractRateRow, MarginRate};

pub(crate) use snapshot::{
    ExecutionCoverage, LocalOrderIdentity, Offset, OrderSide, OrderSnapshot, OrderState,
    PositionBucket, PositionDetailSnapshot, PositionSide, PositionSnapshot, TradeSnapshot,
};

/// An independent standard-report query. No position-detail or other unrelated
/// native query is a prerequisite.
pub(crate) enum ReportQuery {
    Orders(Option<(InstrumentId, String)>),
    Trades,
    Positions,
}

pub(crate) enum ReportRows {
    Orders(Vec<InvestorRow<OrderSnapshot>>),
    Trades(Vec<InvestorRow<TradeSnapshot>>),
    Positions(Vec<PositionSnapshot>),
}

pub(crate) struct ReportBatch {
    // Only trade queries may carry the same-generation bootstrap observation.
    pub rates: Option<Arc<RateFacts>>,
    pub bound_at: UnixNanos,
    pub trading_day: String,
    pub observed: UnixNanos,
    pub rows: ReportRows,
}

const AUTHENTICATE_ID: i32 = 1;
const LOGIN_ID: i32 = 2;
const DISCOVERY_QUEUE_CAPACITY: usize = 4096;
const MAX_DISCOVERED_FUTURES: usize = 16_384;
/// Owned native account amounts, before interpreting any Core cash or margin semantics.
/// None represents a value that cannot be represented by sdk_decimal, not zero.
#[cfg_attr(test, derive(Default))]
pub(crate) struct AccountSnapshot {
    pub currency_id: String,
    pub trading_day: String,
    pub received_at: UnixNanos,
    pub balance: Option<Decimal>,
    pub available: Option<Decimal>,
    pub position_profit: Option<Decimal>,
    pub pre_balance: Option<Decimal>,
    pub pre_margin: Option<Decimal>,
    pub deposit: Option<Decimal>,
    pub withdraw: Option<Decimal>,
    pub close_profit: Option<Decimal>,
    pub cash_in: Option<Decimal>,
    pub commission: Option<Decimal>,
    pub current_margin: Option<Decimal>,
    pub frozen_margin: Option<Decimal>,
    pub frozen_cash: Option<Decimal>,
    pub frozen_commission: Option<Decimal>,
}

pub(crate) struct InstrumentDefinition {
    pub instrument_id: String,
    pub exchange: CtpExchange,
    pub product_id: String,
    pub product_class: i8,
    pub delivery_year: i32,
    pub delivery_month: i32,
    pub open_date: String,
    pub expire_date: String,
    pub volume_multiple: i32,
    pub price_tick: Option<Decimal>,
    pub quantity_limits: crate::common::parse::CtpOrderQuantityLimits,
}

/// Retain the original identity when exchange decoding fails. Discovery
/// must distinguish unsupported product classes from malformed futures.
#[derive(Debug)]
struct UnknownInstrumentExchange {
    exchange_id: String,
    instrument_id: String,
    product_id: String,
    product_class: i8,
}

impl std::fmt::Display for UnknownInstrumentExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unknown CTP futures exchange {:?} for instrument {:?}, product {:?}, class {:?}",
            self.exchange_id, self.instrument_id, self.product_id,
            char::from(self.product_class as u8))
    }
}

impl std::error::Error for UnknownInstrumentExchange {}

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
    snapshot: AccountSnapshot,
}

impl AccountReply {
    fn validate(&self, login: &TraderLogin, account_id: &str) -> Result<()> {
        ensure!(
            self.broker_id == login.broker_id
                && self.account_id == account_id
                && !self.account_id.is_empty()
                && self.snapshot.trading_day == login.trading_day
                && self.snapshot.currency_id == "CNY",
            "CTP funds account identity, currency or trading day mismatch"
        );
        Ok(())
    }
}

/// Identity is checked before projecting a native query row into business data.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InvestorRow<T> {
    broker_id: String,
    investor_id: String,
    invest_unit_id: String,
    // The native order response has these fields; positions and trades do not.
    account_id: Option<String>,
    currency_id: Option<String>,
    raw_system_id: Option<String>,
    row: T,
}

impl<T> std::ops::Deref for InvestorRow<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.row
    }
}

#[cfg(test)]
impl<T> std::ops::DerefMut for InvestorRow<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.row
    }
}

impl<T> InvestorRow<T> {
    pub(super) fn into_row(self) -> T {
        self.row
    }

    fn new(broker: &[i8], investor: &[i8], invest_unit: &[i8], row: T) -> Self {
        Self {
            broker_id: text(broker),
            investor_id: text(investor),
            invest_unit_id: text(invest_unit),
            account_id: None,
            currency_id: None,
            raw_system_id: None,
            row,
        }
    }

    fn validate(&self, login: &TraderLogin, binding: &AccountBinding) -> Result<()> {
        self.ensure_scope(&login.broker_id, &binding.investor_id, &binding.account_id)
    }

    pub(crate) fn ensure_scope(&self, broker: &str, investor: &str, account: &str) -> Result<()> {
        ensure!(
            self.broker_id == broker
                && self.investor_id == investor
                && !self.investor_id.is_empty(),
            "CTP query row belongs to a different investor"
        );
        ensure!(
            self.invest_unit_id.is_empty(),
            "CTP investment unit scope is not supported"
        );
        ensure!(
            self.account_id.as_ref().is_none_or(|id| id.is_empty() || id == account)
                && self.currency_id.as_ref().is_none_or(|id| id.is_empty() || id == "CNY"),
            "CTP query row belongs to a different funds account or currency"
        );
        Ok(())
    }
}

#[allow(dead_code)]
impl InvestorRow<TradeSnapshot> {
    pub(crate) fn trade(&self) -> &TradeSnapshot { &self.row }

    #[cfg(test)]
    pub(crate) fn trade_for_test(row: TradeSnapshot, broker: &str, investor: &str) -> Self {
        Self { broker_id: broker.into(), investor_id: investor.into(), invest_unit_id: String::new(),
            account_id: None, currency_id: None, raw_system_id: None, row }
    }
}

#[allow(dead_code)]
impl InvestorRow<OrderSnapshot> {
    pub(crate) fn order(&self) -> &OrderSnapshot {
        &self.row
    }

    pub(crate) fn raw_system_id(&self) -> Option<&str> {
        self.raw_system_id.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn order_for_test(row: OrderSnapshot, broker: &str, investor: &str,
        account: &str, raw_system_id: &str) -> Self {
        Self {
            broker_id: broker.into(), investor_id: investor.into(), invest_unit_id: String::new(),
            account_id: Some(account.into()), currency_id: Some("CNY".into()),
            raw_system_id: Some(raw_system_id.into()), row,
        }
    }
}

/// Native private facts for the execution owner; no Core order state.
pub(crate) enum TraderPrivateEvent {
    Order(UnixNanos, Arc<InvestorRow<OrderSnapshot>>),
    Trade(UnixNanos, Arc<InvestorRow<TradeSnapshot>>),
    Command(UnixNanos, Arc<commands::CommandObservation>),
}

enum Event {
    Connected,
    Disconnected(i32),
    #[allow(dead_code)] // retained native facts awaiting standard execution
    PrivateOrder(UnixNanos, Arc<InvestorRow<OrderSnapshot>>),
    #[allow(dead_code)] // retained native facts awaiting standard execution
    PrivateTrade(UnixNanos, Arc<InvestorRow<TradeSnapshot>>),
    PrivateCommand(UnixNanos, Arc<commands::CommandObservation>),
    PrivateGap,
    PrivateActivity,
    Authentication(Response, Option<AuthenticationReply>),
    Login(Response, Option<TraderLogin>),
    Instrument(
        Response,
        Option<Result<InstrumentDefinition, UnknownInstrumentExchange>>,
    ),
    Account(Response, Option<AccountReply>),
    BrokerParams(Response, Option<BrokerParamsRow>),
    MarginRate(Response, Option<ContractRateRow<MarginRate>>),
    CommissionRate(Response, Option<ContractRateRow<CommissionRate>>),
    Order(Response, Option<InvestorRow<OrderSnapshot>>),
    Position(Response, Option<InvestorRow<PositionSnapshot>>),
    PositionDetail(Response, Option<InvestorRow<PositionDetailSnapshot>>),
    Trade(Response, Option<InvestorRow<TradeSnapshot>>),
}

impl Event {
    fn clone_private(&self) -> Self {
        match self {
            Self::PrivateOrder(at, row) => Self::PrivateOrder(*at, Arc::clone(row)),
            Self::PrivateTrade(at, row) => Self::PrivateTrade(*at, Arc::clone(row)),
            Self::PrivateCommand(at, row) => Self::PrivateCommand(*at, Arc::clone(row)),
            _ => unreachable!("Only private facts are retained"),
        }
    }

    #[cfg(test)]
    fn same_private(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::PrivateOrder(a, x), Self::PrivateOrder(b, y)) => a == b && Arc::ptr_eq(x,y),
            (Self::PrivateTrade(a, x), Self::PrivateTrade(b, y)) => a == b && Arc::ptr_eq(x,y),
            (Self::PrivateCommand(a, x), Self::PrivateCommand(b, y)) => a == b && Arc::ptr_eq(x,y),
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct TraderHealth {
    // Separate from callback counts: an attempt can consume evidence before
    // the first native callback (including when no callback ever arrives).
    command_revision: Arc<AtomicU64>,
    private_revision: Arc<AtomicU64>,
    #[cfg(test)]
    resolved_revision: Arc<AtomicU64>,
    session_valid: Arc<NativeSessionValidity>,
}

impl TraderHealth {
    /// The native session can remain valid after normal execution callbacks.
    pub(crate) fn is_transport_valid(&self) -> bool {
        self.session_valid.is_valid()
    }

    /// Local activity witness for a single serialized native query. An
    /// unchanged value is not evidence of an atomic remote account snapshot.
    pub(crate) fn activity_revision(&self) -> (u64, u64) {
        (self.command_revision.load(Ordering::Acquire),
         self.private_revision.load(Ordering::Acquire))
    }

    /// Restricted initial execution coverage latch, not account freshness
    /// or a transport state. Normal activity permanently consumes it.
    pub(crate) fn is_current(&self) -> bool {
        self.is_transport_valid() && self.activity_revision() == (0, 0)
    }

    /// Consume the conservative initial query evidence before an SDK attempt.
    /// No reset or inference from the immediate return code. This is a local
    /// witness, not proof that remote activity cannot race the actual call.
    #[cfg(test)]
    fn claim_initial_command(&self) -> Result<()> {
        ensure!(self.is_current(), "CTP command evidence is no longer current");
        ensure!(self.command_revision.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok(),
            "CTP command evidence already consumed");
        ensure!(self.is_transport_valid() && self.private_revision() == 0,
            "CTP native evidence changed while claiming command");
        Ok(())
    }

    fn record_followup_command(&self) -> Result<()> {
        ensure!(self.is_transport_valid(), "CTP command session is invalid");
        self.command_revision.try_update(Ordering::AcqRel, Ordering::Acquire,
            |revision| revision.checked_add(1)).map_err(|_| anyhow::anyhow!("CTP command revision exhausted"))?;
        Ok(())
    }

    #[cfg(test)]
    fn private_revision(&self) -> u64 {
        self.private_revision.load(Ordering::Acquire)
    }

    fn same_generation(&self, other: &Self) -> bool {
        let same = Arc::ptr_eq(&self.session_valid, &other.session_valid)
            && Arc::ptr_eq(&self.command_revision, &other.command_revision)
            && Arc::ptr_eq(&self.private_revision, &other.private_revision);
        #[cfg(test)]
        let same = same && Arc::ptr_eq(&self.resolved_revision, &other.resolved_revision);
        same
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            command_revision: Arc::new(AtomicU64::new(0)),
            private_revision: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            resolved_revision: Arc::new(AtomicU64::new(0)),
            session_valid: Arc::new(NativeSessionValidity::valid_for_test()),
        }
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_test(&self) {
        self.session_valid.invalidate();
    }

    #[cfg(test)]
    pub(crate) fn mark_private_update_for_test(&self) {
        self.private_revision.fetch_add(1, Ordering::AcqRel);
    }
}

/// Bounded snapshot of unresolved private callbacks from one native session.
/// Payload ownership is shared; no Core state or SDK handle crosses threads.
/// This is local ingress coverage only, never a proof of remote completeness.
#[cfg(test)]
pub(crate) struct PrivateBatch {
    health: TraderHealth,
    resolved_revision: u64,
    revision: u64,
    events: Vec<Event>,
    attempts: Vec<Arc<commands::CommandAttempt>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl PrivateBatch {
    /// Appending a new observation invalidates completeness, not the
    /// identity of an already retained observation or its application receipt.
    pub(crate) fn ensure_retained(&self, health: &TraderHealth) -> Result<()> {
        ensure!(self.health.same_generation(health)
            && self.health.is_transport_valid()
            && self.health.private_revision() >= self.revision
            && self.health.resolved_revision.load(Ordering::Acquire) == self.resolved_revision,
            "CTP private observation no longer belongs to the retained generation");
        Ok(())
    }

    pub(crate) fn ensure_current(&self, health: &TraderHealth) -> Result<()> {
        self.ensure_retained(health)?;
        ensure!(self.health.private_revision() == self.revision,
            "CTP private observation snapshot is stale");
        Ok(())
    }

    pub(crate) fn revision(&self) -> u64 { self.revision }

    /// Partition one current snapshot into independent, complete order
    /// groups. Unattributed trades/commands stay in the original buffer.
    /// The grouping is a transient index, never a second order store.
    pub(crate) fn order_groups(&self) -> Result<Vec<Self>> {
        use std::collections::HashMap;
        // Numeric OrderRef aliases must land in the same group and fail
        // exact spelling validation, rather than become separate orders.
        type LocalKey<'a> = (&'a str, i32, i32, u64);
        type VenueKey<'a> = (CtpExchange, &'a str, &'a str, &'a str);
        fn local_key<'a>(day: &'a str, local: &LocalOrderIdentity) -> Result<LocalKey<'a>> {
            Ok((day, local.front_id, local.session_id,
                local.order_ref.parse::<u64>().context("Invalid CTP private OrderRef")?))
        }
        let mut locals = HashMap::new();
        let mut venues: HashMap<VenueKey<'_>, usize> = HashMap::new();
        let mut group_indices: Vec<Vec<usize>> = Vec::new();
        let mut assigned = vec![None; self.len()];
        for index in 0..self.len() {
            let Some((_, fact)) = self.order_at(index) else { continue };
            let row = fact.order();
            let key = local_key(row.trading_day.as_str(), &row.local)?;
            let group = *locals.entry(key).or_insert_with(|| {
                group_indices.push(Vec::new());
                group_indices.len() - 1
            });
            assigned[index] = Some(group);
            if !row.system_id.is_empty() {
                let exchange = *row.exchange.as_ref().map_err(|_| anyhow::anyhow!("Unknown CTP private exchange"))?;
                let key = (exchange, row.instrument.as_str(), row.trading_day.as_str(), row.system_id.as_str());
                if let Some(previous) = venues.insert(key, group) {
                    ensure!(previous == group, "CTP venue identity attributed to multiple private orders");
                }
            }
        }
        // Detect conflicting trade facts across the WHOLE snapshot before
        // processing a group, even if another trade has no order row yet.
        let mut trades = HashMap::new();
        let attempt_by_id: HashMap<_, _> = self.attempts.iter().map(|a| (a.id, a)).collect();
        let mut group_attempts = vec![Vec::new(); group_indices.len()];
        for attempt in &self.attempts {
            let key = local_key(attempt.trading_day.as_str(), &attempt.local)?;
            if let Some(&group) = locals.get(&key) {
                group_attempts[group].push(Arc::clone(attempt));
            }
        }
        for index in 0..self.len() {
            if let Some((_, fact)) = self.trade_at(index) {
                let row = fact.trade();
                let exchange = *row.exchange.as_ref().map_err(|_| anyhow::anyhow!("Unknown CTP private trade exchange"))?;
                let trade_key = (exchange, row.instrument.as_str(), row.trading_day.as_str(), row.trade_id.as_str());
                if let Some(previous) = trades.insert(trade_key, fact) {
                    ensure!(previous == fact, "CTP private trade identity conflicts across groups");
                }
                assigned[index] = venues.get(&(exchange, row.instrument.as_str(),
                    row.trading_day.as_str(), row.system_id.as_str())).copied();
            } else if let Some(reply) = self.command_at(index) {
                // Correlate both independent IDs before deciding ownership.
                // Unknown replies remain retained, not accepted as evidence.
                let payload = reply.payload_id().and_then(|id| attempt_by_id.get(&id).copied());
                let api = reply.api_request_id.and_then(|id| attempt_by_id.get(&id).copied());
                if let (Some(a), Some(b)) = (payload, api) {
                    ensure!(a.id == b.id, "CTP reply identifies multiple original command attempts");
                }
                if let Some(attempt) = payload.or(api) {
                    assigned[index] = locals.get(&local_key(attempt.trading_day.as_str(), &attempt.local)?).copied();
                }
            }
        }
        for (index, group) in assigned.into_iter().enumerate() {
            if let Some(group) = group {
                group_indices[group].push(index);
            }
        }
        Ok(group_indices.into_iter().zip(group_attempts).map(|(indices, attempts)| Self {
            health: self.health.clone(), resolved_revision: self.resolved_revision, revision: self.revision,
            events: indices.into_iter().map(|index| self.events[index].clone_private()).collect(),
            attempts,
        }).collect())
    }

    /// Exact raw observation equality, not just economic equality.
    fn same_events(&self, other: &Self) -> bool {
        self.events.len() == other.events.len()
            && self.events.iter().zip(&other.events).all(|(a,b)| a.same_private(b))
            && self.attempts.len() == other.attempts.len()
            && self.attempts.iter().all(|a| other.attempts.iter().any(|b| Arc::ptr_eq(a,b)))
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }

    #[cfg(test)]
    pub(crate) fn for_order_test(health: TraderHealth, received: UnixNanos,
        row: InvestorRow<OrderSnapshot>) -> Self {
        health.mark_private_update_for_test();
        Self { revision: health.private_revision(),
            resolved_revision: health.resolved_revision.load(Ordering::Acquire), health,
            events: vec![Event::PrivateOrder(received, Arc::new(row))], attempts: vec![] }
    }

    /// One order fact, possibly repeated with different receipt times.
    /// Compare all retained projected fields, including scope and raw ID.
    /// Distinct rows require joint resolution, never silent coalescence.
    pub(crate) fn repeated_order(&self) -> Result<(UnixNanos, &InvestorRow<OrderSnapshot>)> {
        let (received, first) = self.order_at(0).context("CTP private batch does not start with an order")?;
        ensure!((1..self.events.len()).all(|index| self.order_at(index)
            .is_some_and(|(_, row)| row == first)),
            "CTP private batch contains distinct or mixed facts requiring joint resolution");
        Ok((received, first))
    }

    /// Resolve only a monotone sequence of one already exchange-identified
    /// order. Receipt order is not an exchange sequence guarantee: regressions,
    /// changing immutable fields, and conflicting terminal rows remain unresolved.
    pub(crate) fn order_progression(&self) -> Result<(UnixNanos, &InvestorRow<OrderSnapshot>)> {
        self.progression(false)
    }

    /// One attributed order and its trades, plus command observations
    /// whose independent original-attempt proof is checked by
    /// commands_resolved. Unrelated facts and ambiguous scope fail.
    pub(crate) fn order_trade_progression(&self) -> Result<(UnixNanos, &InvestorRow<OrderSnapshot>)> {
        if (0..self.len()).all(|index| self.trade_at(index).is_none() && self.command_at(index).is_none()) {
            return self.order_progression();
        }
        let latest = self.progression(true)?;
        let has_trades = (0..self.len()).any(|index| self.trade_at(index).is_some());
        if !has_trades {
            return Ok(latest);
        }
        let order = latest.1;
        let row = order.order();
        ensure!(!row.system_id.is_empty(), "CTP trade has no exchange-identified order");
        for index in 0..self.len() {
            if let Some((_, observation)) = self.trade_at(index) {
                let trade = observation.trade();
                ensure!(observation.broker_id == order.broker_id
                    && observation.investor_id == order.investor_id
                    && observation.invest_unit_id == order.invest_unit_id
                    && trade.exchange == row.exchange && trade.instrument == row.instrument
                    && trade.trading_day == row.trading_day && trade.system_id == row.system_id
                    && !trade.order_ref.is_empty() && trade.order_ref == row.local.order_ref
                    && trade.side == row.side && trade.offset == row.offset
                    && trade.speculative && trade.quantity > 0,
                    "CTP mixed trade identity or scope conflicts with order");
            }
        }
        Ok(latest)
    }

    fn progression(&self, allow_trades: bool) -> Result<(UnixNanos, &InvestorRow<OrderSnapshot>)> {
        if let Ok(repeated) = self.repeated_order() {
            return Ok(repeated);
        }
        let mut orders = (0..self.len()).filter_map(|index| self.order_at(index));
        let mut latest = orders.next().context("CTP private batch has no order observation")?;
        ensure!((0..self.len()).all(|index| self.order_at(index).is_some()
            || (allow_trades && (self.trade_at(index).is_some() || self.command_at(index).is_some()))),
            "CTP mixed private batch requires joint resolution");
        for next in orders {
            let previous = latest.1;
            let current = next.1;
            if previous == current {
                continue;
            }
            let a = previous.order();
            let b = current.order();
            ensure!(previous.broker_id == current.broker_id
                && previous.investor_id == current.investor_id
                && previous.invest_unit_id == current.invest_unit_id
                && previous.account_id == current.account_id
                && previous.currency_id == current.currency_id
                && previous.raw_system_id == current.raw_system_id
                && !a.system_id.is_empty() && a.system_id == b.system_id
                && a.local == b.local && a.exchange == b.exchange
                && a.instrument == b.instrument && a.trading_day == b.trading_day
                && a.side == b.side && a.offset == b.offset
                && a.is_speculative_limit_day && b.is_speculative_limit_day
                && a.quantity == b.quantity && a.price == b.price
                && a.insert_date == b.insert_date && a.insert_time == b.insert_time
                && a.order_submit_status == b'3' as i8
                && (b.order_submit_status == b'3' as i8
                    // SimNow has actually returned AllTraded with InsertSubmitted.
                    // The economic consumer still requires all matched fills.
                    || (b.order_submit_status == b'0' as i8
                        && b.state == Some(OrderState::Filled)
                        && b.exchange.as_ref().ok() == Some(&CtpExchange::Shfe))),
                "CTP private progression has conflicting immutable order facts");
            ensure!(a.traded <= b.traded
                && match (a.state, b.state) {
                    (Some(OrderState::Resting), Some(OrderState::Partial | OrderState::Filled | OrderState::Canceled)) => true,
                    (Some(OrderState::Partial), Some(OrderState::Filled | OrderState::Canceled)) => true,
                    (Some(OrderState::Partial), Some(OrderState::Partial)) => a.traded < b.traded,
                    _ => false,
                }, "CTP private order progression regresses or conflicts");
            latest = next;
        }
        Ok(latest)
    }

    #[cfg(test)]
    pub(crate) fn for_orders_test(health: TraderHealth, rows: Vec<(UnixNanos, InvestorRow<OrderSnapshot>)>) -> Self {
        let events = rows.into_iter().map(|(received, row)| {
            health.mark_private_update_for_test();
            Event::PrivateOrder(received, Arc::new(row))
        }).collect();
        Self { revision: health.private_revision(),
            resolved_revision: health.resolved_revision.load(Ordering::Acquire), health, events, attempts: vec![] }
    }

    #[cfg(test)]
    pub(crate) fn for_order_trades_test(health: TraderHealth,
        orders: Vec<(UnixNanos, InvestorRow<OrderSnapshot>)>,
        trades: Vec<(UnixNanos, InvestorRow<TradeSnapshot>)>,
    ) -> Self {
        let mut batch = Self::for_orders_test(health.clone(), orders);
        for (received, row) in trades {
            health.mark_private_update_for_test();
            batch.events.push(Event::PrivateTrade(received, Arc::new(row)));
        }
        batch.revision = health.private_revision();
        batch
    }

    fn command_at(&self, index: usize) -> Option<&commands::CommandObservation> {
        match self.events.get(index)? {
            Event::PrivateCommand(_, row) => Some(row.as_ref()),
            _ => None,
        }
    }

    fn command_evidence(&self) -> Result<std::collections::HashMap<i32, commands::ReplyEvidence>> {
        let mut replies = std::collections::HashMap::new();
        for index in 0..self.len() {
            let Some(reply) = self.command_at(index) else { continue };
            let id = reply.payload_id().context("CTP command reply lacks original request identity")?;
            let attempt = self.attempts.iter().find(|attempt| attempt.id == id)
                .context("CTP command reply has no original session attempt")?;
            let evidence = attempt.verify(reply)?;
            if let Some(previous) = replies.insert(id, evidence) {
                ensure!(previous == evidence, "CTP conflicting command reply evidence");
            }
        }
        Ok(replies)
    }

    pub(crate) fn commands_resolved(&self, order: &InvestorRow<OrderSnapshot>) -> Result<bool> {
        let replies = self.command_evidence()?;
        let mut resolved = true;
        // CTP success may have no ordinary response. Resolve a registered
        // attempt against the authoritative order, never against SDK code.
        // If an actual reply exists it must be accounted for as well.
        for attempt in &self.attempts {
            resolved &= attempt.resolved_by(order, replies.get(&attempt.id).copied())?;
        }
        Ok(resolved)
    }

    pub(crate) fn awaiting_order(&self) -> bool {
        self.len() > 0 && (0..self.len()).all(|index| self.trade_at(index).is_some() || self.command_at(index).is_some())
    }

    pub(crate) fn trade_only(&self) -> bool {
        self.len() > 0 && (0..self.len()).all(|index| self.trade_at(index).is_some())
    }

    pub(crate) fn trade_at(&self, index: usize) -> Option<(UnixNanos, &InvestorRow<TradeSnapshot>)> {
        match self.events.get(index)? {
            Event::PrivateTrade(received, row) => Some((*received, row.as_ref())),
            _ => None,
        }
    }

    pub(crate) fn order_at(&self, index: usize) -> Option<(UnixNanos, &InvestorRow<OrderSnapshot>)> {
        match self.events.get(index)? {
            Event::PrivateOrder(received, row) => Some((*received, row.as_ref())),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TraderSessionPurpose {
    InstrumentQuery,
    InstrumentDiscovery,
    Execution,
    #[cfg(test)]
    InstrumentDiscoveryProbe,
}

pub(crate) struct TraderSession {
    api: NativeFront<TraderApi, dyn TraderSpi>,
    events: TraderEvents,
    queries: QueryPacing,
    login: Option<TraderLogin>,
    account_binding: Option<AccountBinding>,
    bound_at: UnixNanos,
    command_revision: Arc<AtomicU64>,
    order_refs: Option<order_ref::OrderRefAllocator>,
    #[cfg(test)]
    fixture_order_refs: Option<order_ref::OrderRefAllocator>,
    private_revision: Arc<AtomicU64>,
    #[cfg(test)]
    resolved_revision: Arc<AtomicU64>,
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
            command_revision: Arc::clone(&self.command_revision),
            private_revision: Arc::clone(&self.private_revision),
            #[cfg(test)]
            resolved_revision: Arc::clone(&self.resolved_revision),
            session_valid: Arc::clone(&self.session_valid),
        }
    }

    pub(crate) async fn close(mut self) -> Result<()> {
        self.session_valid.invalidate();
        self.api.close().await
    }

    fn open(front: &CtpFrontConfig, slot: &NativeFrontSlot,
            purpose: TraderSessionPurpose) -> Result<Self> {
        let address = front.single_address()?;
        let flow = tempfile::Builder::new()
            .prefix("nautilus-ctp-td-")
            .tempdir()?;
        let path = sdk_path(&front.library)?;
        let capacity = match purpose {
            TraderSessionPurpose::InstrumentDiscovery => DISCOVERY_QUEUE_CAPACITY,
            #[cfg(test)]
            TraderSessionPurpose::InstrumentDiscoveryProbe => 65_536,
            _ => 128,
        };
        let (sender, events) = callback_queue(capacity);
        let private_revision = Arc::new(AtomicU64::new(0));
        let session_valid = sender.validity();
        let quiet = sender.openctp_quiet();
        let callbacks: Box<dyn TraderSpi> = Box::new(Callbacks {
            events: sender,
            private_revision: Arc::clone(&private_revision),
            discovery: purpose == TraderSessionPurpose::InstrumentDiscovery,
        });
        let lease = slot.acquire()?;
        let api = std::panic::catch_unwind(|| {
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
        let mut api = NativeFront::new(api, callbacks, flow, quiet, TraderApi::release, lease);
        api.initialize(|api, spi| {
            keep_sdk_loaded(path, api.dynlib.take());
            api.register_spi(std::ptr::from_mut(spi));
            api.register_front(address);
            // Both pinned SDK headers document that omitting these calls
            // disables the corresponding unsolicited stream. Instrument
            // discovery uses request/response only, not execution streams.
            if purpose == TraderSessionPurpose::Execution {
                let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
                #[cfg(feature = "openctp")]
                api.subscribe_private_topic(quick);
                #[cfg(feature = "ctp")]
                api.subscribe_private_topic(quick, 1);
                api.subscribe_public_topic(quick);
            }
            api.init();
        })?;
        Ok(Self {
            api,
            events: TraderEvents::new(events, Arc::clone(&session_valid)),
            queries: QueryPacing::new(),
            login: None,
            account_binding: None,
            bound_at: UnixNanos::default(),
            command_revision: Arc::new(AtomicU64::new(0)),
            order_refs: None,
            #[cfg(test)]
            fixture_order_refs: None,
            private_revision,
            #[cfg(test)]
            resolved_revision: Arc::new(AtomicU64::new(0)),
            session_valid,
        })
    }

    pub(crate) async fn connect(
        config: &CtpTraderConfig,
        timeout: Duration,
        slot: &NativeFrontSlot,
    ) -> Result<Self> {
        Self::connect_for(config, timeout, slot, TraderSessionPurpose::Execution).await
    }

    async fn connect_for(
        config: &CtpTraderConfig,
        timeout: Duration,
        slot: &NativeFrontSlot,
        purpose: TraderSessionPurpose,
    ) -> Result<Self> {
        let mut session = Self::open(&config.front, slot, purpose)?;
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
        self.events.next(request_id).await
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
        self.lookup_with(instrument_id, None).await
    }

    async fn lookup_with(&mut self, instrument_id: InstrumentId,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<InstrumentDefinition> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        // The instrument provider can be unbound; only the execution
        // consumer requires a verified investor and funds account.
        let scope = if on_private.is_some() {
            let (login, binding) = self.query_identity()?;
            Some((login.broker_id.clone(), binding.investor_id.clone(), binding.account_id.clone()))
        } else { None };
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                let (broker, investor, account) = scope.as_ref().context("Missing CTP private query scope")?;
                events.consume_private(|event| consumer(Self::scope_private_event(event, broker, investor, account)?))?;
            }
            Ok(())
        };
        let mut request = CThostFtdcQryInstrumentField::default();
        let (_, exchange) = split_future_id(&instrument_id)?;
        let native = native_future_symbol(&instrument_id)?;
        put(&mut request.InstrumentID, &native, "InstrumentID")?;
        put(&mut request.ExchangeID, exchange.as_str(), "ExchangeID")?;
        let guard = QueryGuard::new(&self.session_valid);
        let api: &TraderApi = &self.api;
        let id = self
            .queries
            .send_with(&mut self.events, "instrument query", |id| {
                api.req_qry_instrument(&mut request, id)
            }, &mut deliver_private)
            .await?;
        let definition = collect_definition(self, id, &native, exchange, &mut deliver_private).await?;
        ensure!(future_id(definition.exchange, &definition.product_id, definition.delivery_year, definition.delivery_month)? == instrument_id,
            "CTP returned a different delivery contract");
        guard.complete()?;
        Ok(definition)
    }

    /// Query the funds account and bind subsequent investor-scoped requests.
    pub(crate) async fn bind_account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
        timeout: Duration,
    ) -> Result<AccountSnapshot> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        ensure!(self.account_binding.is_none(), "CTP Trader account is already bound");
        ensure!(!investor_id.is_empty() && !native_account_id.is_empty(), "Missing CTP account identity");
        let guard = QueryGuard::new(&self.session_valid);
        let account = time::timeout(timeout, self.query_account(investor_id, native_account_id, None))
            .await
            .context("CTP account query timed out")??;
        guard.complete()?;
        self.bound_at = account.received_at;
        self.account_binding = Some(AccountBinding {
            investor_id: investor_id.to_owned(),
            account_id: native_account_id.to_owned(),
        });
        Ok(account)
    }

    /// Query the already-bound funds account without changing session identity.
    /// This observes balances only; it does not certify order/position recovery.
    pub(crate) async fn refresh_account(
        &mut self,
        timeout: Duration,
        on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<AccountSnapshot> {
        let (_, binding) = self.query_identity()?;
        let investor_id = binding.investor_id.clone();
        let account_id = binding.account_id.clone();
        let guard = QueryGuard::new(&self.session_valid);
        let account = time::timeout(timeout, self.query_account(&investor_id, &account_id, on_private))
            .await
            .context("CTP account refresh timed out")??;
        guard.complete()?;
        Ok(account)
    }

    pub(crate) fn next_query_at(&self) -> time::Instant {
        self.queries.next_at()
    }

    async fn query_account(
        &mut self,
        investor_id: &str,
        native_account_id: &str,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<AccountSnapshot> {
        let mut request = CThostFtdcQryTradingAccountField::default();
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, investor_id, "InvestorID")?;
        put(&mut request.AccountID, native_account_id, "AccountID")?;
        put(&mut request.CurrencyID, "CNY", "CurrencyID")?;
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                events.consume_private(|event| consumer(Self::scope_private_event(
                    event, &login.broker_id, investor_id, native_account_id)?))?;
            }
            Ok(())
        };
        let api: &TraderApi = &self.api;
        let request_id = self
            .queries
            .send_with(&mut self.events, "account query", |id| {
                api.req_qry_trading_account(&mut request, id)
            }, &mut deliver_private)
            .await?;
        let mut account = None;
        loop {
            let event = self.events.next(request_id).await;
            deliver_private(&mut self.events)?;
            if let Event::Account(response, row) = event?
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

    pub(crate) fn login_trading_day(&self) -> Result<&str> {
        Ok(self.query_identity()?.0.trading_day.as_str())
    }

    fn query_identity(&self) -> Result<(&TraderLogin, &AccountBinding)> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        Ok((
            self.login.as_ref().context("CTP Trader is not logged in")?,
            self.account_binding.as_ref().context("CTP Trader account is not bound")?,
        ))
    }

    /// Isolated startup collection: no private route is installed yet.
    /// Independent runtime reports and physical refresh use collect_report.
    /// The zero-activity witness does not certify atomic remote data.
    pub(crate) async fn execution_coverage(
        &mut self,
        timeout: Duration,
    ) -> Result<ExecutionCoverage> {
        let revision = (0, 0);
        let collected_from = nautilus_core::time::get_atomic_clock_realtime().get_time_ns();
        let mut on_private = None;
        let (login, binding) = self.query_identity()?;
        let login_trading_day = login.trading_day.clone();
        let account = snapshot::CoverageAccount {
            broker_id: login.broker_id.clone(),
            investor_id: binding.investor_id.clone(),
            funds_account_id: binding.account_id.clone(),
        };
        let guard = QueryGuard::new(&self.session_valid);
        let coverage = time::timeout(timeout, async {
            let positions = self.query_positions(&mut on_private).await?;
            let orders = self.query_orders(None, &mut on_private).await?;
            let trades = self.query_trades(&mut on_private).await?;
            // The execution report and close constraints need no opening-lot
            // detail. The legacy diagnostic field is intentionally empty.
            ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
            Ok::<_, anyhow::Error>(ExecutionCoverage {
                account: Some(account),
                login_trading_day,
                positions,
                #[cfg(test)]
                position_details: Vec::new(),
                orders,
                trades,
                health: self.health(),
                revision,
                collected_from,
            })
        })
        .await
        .context("CTP execution queries timed out")??;
        guard.complete()?;
        Ok(coverage)
    }

    /// One successful account-scoped query, not a four-stream recovery batch.
    pub(crate) async fn collect_report(
        &mut self,
        query: ReportQuery,
        timeout: Duration,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<ReportBatch> {
        let trading_day = self.query_identity()?.0.trading_day.clone();
        let health = self.health();
        let revision = health.activity_revision();
        let guard = QueryGuard::new(&self.session_valid);
        let rows = time::timeout(timeout, async {
            match query {
                ReportQuery::Orders(scope) => {
                    let rows = self.query_orders(
                        scope.as_ref().map(|(id, raw)| (*id, raw.as_str())), &mut on_private,
                    ).await?;
                    if let Some((id, raw)) = scope {
                        let exchange = split_future_id(&id)?.1;
                        ensure!(rows.iter().all(|row| row.instrument == raw
                            && row.exchange.as_ref().ok() == Some(&exchange)),
                            "CTP order report query returned a row outside its instrument");
                    }
                    Ok::<_, anyhow::Error>(ReportRows::Orders(rows))
                }
                ReportQuery::Trades => Ok(ReportRows::Trades(self.query_trades(&mut on_private).await?)),
                ReportQuery::Positions => Ok(ReportRows::Positions(self.query_positions(&mut on_private).await?)),
            }
        }).await.context("CTP independent report query timed out")??;
        guard.complete()?;
        // Conservative observation barrier until private-event routing is
        // replaced. It is not a statement of atomic remote snapshots.
        ensure!(health.activity_revision() == revision, "CTP private evidence changed during report query");
        Ok(ReportBatch {
            rates: None, bound_at: self.bound_at, trading_day,
            observed: nautilus_core::time::get_atomic_clock_realtime().get_time_ns(),
            rows,
        })
    }

    async fn query_positions(
        &mut self, on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<PositionSnapshot>> {
        let mut request = CThostFtdcQryInvestorPositionField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        self.collect_investor_query("position query", |api, id| api.req_qry_investor_position(&mut request, id),
            |event| match event { Event::Position(response, row) => Some((response, row)), _ => None },
            on_private).await.map(|rows| rows.into_iter().map(InvestorRow::into_row).collect())
    }

    #[allow(dead_code)] // native diagnostic; not an execution bootstrap dependency
    async fn query_position_details(
        &mut self, on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<PositionDetailSnapshot>> {
        let mut request = CThostFtdcQryInvestorPositionDetailField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        self.collect_investor_query("position detail query", |api, id| api.req_qry_investor_position_detail(&mut request, id),
            |event| match event { Event::PositionDetail(response, row) => Some((response, row)), _ => None },
            on_private).await.map(|rows| rows.into_iter().map(InvestorRow::into_row).collect())
    }

    async fn query_trades(
        &mut self, on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<InvestorRow<TradeSnapshot>>> {
        let mut request = CThostFtdcQryTradeField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        self.collect_investor_query("trade query", |api, id| api.req_qry_trade(&mut request, id),
            |event| match event { Event::Trade(response, row) => Some((response, row)), _ => None },
            on_private).await
    }

    pub(crate) async fn query_instrument_orders(
        &mut self,
        instrument: InstrumentId,
        raw_symbol: &str,
        trading_day: &str,
        timeout: Duration,
        mut on_private: Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<OrderSnapshot>> {
        let (login, _) = self.query_identity()?;
        ensure!(login.trading_day == trading_day, "CTP order query only covers the login trading day");
        let health = self.health();
        let revision = health.activity_revision();
        let guard = QueryGuard::new(&self.session_valid);
        let rows = time::timeout(timeout, self.query_orders(Some((instrument, raw_symbol)), &mut on_private))
            .await.context("CTP scoped order query timed out")??;
        let exchange = split_future_id(&instrument)?.1;
        ensure!(rows.iter().all(|row| row.instrument == raw_symbol
            && row.exchange.as_ref().ok() == Some(&exchange)
            && row.trading_day == trading_day),
            "CTP scoped order query returned a row outside its instrument or trading day");
        guard.complete()?;
        ensure!(health.activity_revision() == revision, "CTP private evidence changed during order query");
        Ok(rows.into_iter().map(InvestorRow::into_row).collect())
    }

    async fn query_orders(&mut self, instrument: Option<(InstrumentId, &str)>,
        on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>)
        -> Result<Vec<InvestorRow<OrderSnapshot>>> {
        let mut request = CThostFtdcQryOrderField::default();
        let (login, binding) = self.query_identity()?;
        put(&mut request.BrokerID, &login.broker_id, "BrokerID")?;
        put(&mut request.InvestorID, &binding.investor_id, "InvestorID")?;
        if let Some((instrument, raw_symbol)) = instrument {
            let exchange = split_future_id(&instrument)?.1;
            put(&mut request.ExchangeID, exchange.as_str(), "ExchangeID")?;
            put(&mut request.InstrumentID, raw_symbol, "InstrumentID")?;
        }
        self.collect_investor_query("order snapshot query", |api, id| api.req_qry_order(&mut request, id),
            |event| match event { Event::Order(response, row) => Some((response, row)), _ => None },
            on_private).await
    }

    /// One account-scoped query consumer for all four native facts.
    async fn collect_investor_query<T: Send>(
        &mut self, operation: &str,
        mut submit: impl FnMut(&TraderApi, i32) -> i32 + Send,
        extract: impl Fn(Event) -> Option<(Response, Option<InvestorRow<T>>)> + Send,
        on_private: &mut Option<&mut (dyn FnMut(TraderPrivateEvent) -> Result<()> + Send)>,
    ) -> Result<Vec<InvestorRow<T>>> {
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        let binding = self.account_binding.as_ref().context("CTP Trader account is not bound")?;
        let mut deliver_private = |events: &mut TraderEvents| -> Result<()> {
            if let Some(consumer) = on_private.as_deref_mut() {
                events.consume_private(|event| consumer(Self::scope_private_event(
                    event, &login.broker_id, &binding.investor_id, &binding.account_id)?))?;
            }
            Ok(())
        };
        let api: &TraderApi = &self.api;
        let id = self.queries.send_with(&mut self.events, operation, |id| submit(api, id),
            &mut deliver_private).await?;
        let mut rows = Vec::new();
        loop {
            let event = self.events.next(id).await;
            deliver_private(&mut self.events)?;
            if let Some((response, row)) = extract(event?) && response.request_id == id {
                response.check(operation)?;
                if let Some(row) = row {
                    row.validate(login, binding)?;
                    rows.push(row);
                }
                if response.last { return Ok(rows); }
            }
        }
    }

    /// Capture the retained facts only after every callback observed at this
    /// boundary has reached the session consumer. No destructive drain.
    #[cfg(test)]
    pub(crate) fn private_batch(&self) -> Result<PrivateBatch> {
        self.events.private_batch(self.health())
    }

    #[cfg(test)]
    pub(crate) fn fixture_command_attempt_count(&self) -> usize {
        self.events.command_attempt_count()
    }

    /// Called only after an explicit Core application resolution. This
    /// discards an exact observation batch, not the account freshness
    /// barrier or a later callback.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn retire_private_order(&mut self, batch: &PrivateBatch) -> Result<()> {
        let health = self.health();
        self.events.retire_private_order(batch, &health)
    }

    /// Deliver retained facts in ingress order, validating scope one at a
    /// time. Keep the failed event and suffix until generation retirement;
    /// this is not a durable receipt or a Core application acknowledgement.
    pub(crate) fn consume_private_events(
        &mut self, mut consumer: impl FnMut(TraderPrivateEvent) -> Result<()>,
    ) -> Result<()> {
        let (login, binding) = self.query_identity()?;
        let broker = login.broker_id.clone();
        let investor = binding.investor_id.clone();
        let account = binding.account_id.clone();
        self.events.consume_private(|event| consumer(Self::scope_private_event(
            event, &broker, &investor, &account)?))
    }

    fn scope_private_event(event: Event, broker: &str, investor: &str, account: &str)
        -> Result<TraderPrivateEvent> {
        match event {
            Event::PrivateOrder(at, row) => {
                row.ensure_scope(broker, investor, account)?;
                Ok(TraderPrivateEvent::Order(at, row))
            }
            Event::PrivateTrade(at, row) => {
                row.ensure_scope(broker, investor, account)?;
                Ok(TraderPrivateEvent::Trade(at, row))
            }
            Event::PrivateCommand(at, row) => Ok(TraderPrivateEvent::Command(at, row)),
            _ => unreachable!("only private facts are retained"),
        }
    }

    /// Return on newly retained private activity; transport failures are
    /// errors. A normal callback does not retire the session.
    pub(crate) async fn wait_for_private_activity(&mut self) -> Result<()> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        loop {
            match self.next(0).await? {
                Event::Connected => bail!("CTP Trader reconnected without an account bootstrap"),
                Event::PrivateActivity => return Ok(()),
                _ => {}
            }
        }
    }

}

async fn collect_definition(
    session: &mut TraderSession,
    request_id: i32,
    symbol: &str,
    exchange: CtpExchange,
    deliver_private: &mut (impl FnMut(&mut TraderEvents) -> Result<()> + Send),
) -> Result<InstrumentDefinition> {
    let mut definition = None;
    loop {
        let event = session.next(request_id).await;
        deliver_private(&mut session.events)?;
        if let Event::Instrument(response, row) = event?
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
    let mut session = TraderSession::connect_for(
        config, timeout, slot, TraderSessionPurpose::InstrumentQuery,
    ).await?;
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

/// Load the domestic futures universe in one read-only native request.
pub(crate) async fn discover_instruments(
    config: &CtpTraderConfig,
    timeout: Duration,
    slot: &NativeFrontSlot,
) -> Result<Vec<InstrumentDefinition>> {
    let mut session = TraderSession::connect_for(
        config, timeout, slot, TraderSessionPurpose::InstrumentDiscovery,
    ).await?;
    let result = time::timeout(timeout, async {
        let mut request = CThostFtdcQryInstrumentField::default();
        let guard = QueryGuard::new(&session.session_valid);
        let api: &TraderApi = &session.api;
        let id = session.queries.send(&mut session.events, "instrument discovery",
            |id| api.req_qry_instrument(&mut request, id)).await?;
        let mut rows = Vec::new();
        loop {
            if let Event::Instrument(response, row) = session.next(id).await?
                && response.request_id == id
            {
                response.check("instrument discovery")?;
                if let Some(row) = row.transpose()? {
                    ensure!(rows.len() < MAX_DISCOVERED_FUTURES,
                        "CTP instrument discovery exceeds supported capacity");
                    rows.push(row);
                } else {
                    ensure!(response.last, "CTP instrument discovery returned a nonterminal null row");
                }
                if response.last {
                    break;
                }
            }
        }
        guard.complete()?;
        ensure!(!rows.is_empty(), "CTP instrument discovery returned no supported futures");
        Ok(rows)
    }).await.context("CTP instrument discovery timed out").and_then(|result| result);
    session.close().await?;
    result
}

#[cfg(test)]
mod tests;
