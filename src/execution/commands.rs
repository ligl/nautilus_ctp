//! Standard command preparation, intent validation and definite-unsent denials.
//! Canonical CTP intent covers all six markets; preparation is not authorization.
//! Core owns order lifecycle and strategy positions; the native intent only
//! supplies transient native command attributes. Core owns persistence.

use std::collections::{HashMap, HashSet};
use anyhow::{Context, Result, bail, ensure};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_common::{cache::Cache, messages::execution::{BatchCancelOrders, CancelAllOrders, CancelOrder, SubmitOrder, SubmitOrderList}};
use nautilus_model::{
    enums::{OmsType, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::{OrderCancelDenied, OrderCancelRejected, OrderDenied, OrderEventAny, OrderFilled, OrderInitialized},
    orders::Order,
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, OrderListId, PositionId, StrategyId, TraderId, VenueOrderId},
    instruments::InstrumentAny,
    position::Position,
    types::{Currency, Price},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};

use crate::{common::{enums::{CtpExchange, split_future_id}, exchange_rules::{ExchangeRules, MarketDepth, supports_limit_time_in_force, supports_market_time_in_force, supports_protected_market_time_in_force}}, ctp_api::{CommandAttempt, NativeOrder, Offset, CtpOrderSide, ReplyEvidence, TraderPrivateEvent}};
use super::{native_facts::{self, order_id}, reports};
use crate::close::logical_close_available;

// A generation owns native requests, not another logical order lifecycle.
// Preserve each original echo until that native generation ends.
const MAX_LOCAL_ATTEMPTS: usize = 8192;
const MAX_REPORT_ATTEMPTS: usize = 8192;

/// Native cancellation needs only the validated command attribution and
/// optional venue selector. Core route and parameter checks happen before
/// admission; the command ID is retained for every definite-unsent outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CancelIntent {
    pub(super) client_order_id: ClientOrderId,
    pub(super) strategy_id: StrategyId,
    pub(super) instrument_id: InstrumentId,
    pub(super) venue_order_id: Option<VenueOrderId>,
    pub(super) command_id: UUID4,
}

impl From<&CancelOrder> for CancelIntent {
    fn from(command: &CancelOrder) -> Self {
        Self {
            client_order_id: command.client_order_id,
            strategy_id: command.strategy_id,
            instrument_id: command.instrument_id,
            venue_order_id: command.venue_order_id,
            command_id: command.command_id,
        }
    }
}

impl From<CancelOrder> for CancelIntent {
    fn from(command: CancelOrder) -> Self {
        Self::from(&command)
    }
}

#[derive(Clone, Copy)]
pub(super) struct CancelCorrelation {
    pub client_order_id: ClientOrderId,
    strategy_id: StrategyId,
    instrument_id: InstrumentId,
    pub venue: VenueOrderId,
    command_id: UUID4,
}

impl CancelCorrelation {
    pub(super) fn new(cmd: &CancelIntent, venue: VenueOrderId) -> Self {
        Self { client_order_id: cmd.client_order_id, strategy_id: cmd.strategy_id,
            instrument_id: cmd.instrument_id, venue, command_id: cmd.command_id }
    }

    pub(super) fn reject(self, emitter: &ExecutionEventEmitter, at: UnixNanos, code: i32) -> Result<()> {
        let event = OrderCancelRejected::new(emitter.trader_id(), self.strategy_id,
            self.instrument_id, self.client_order_id, format!("CTP action error {code}").as_str().into(),
            UUID4::new(), at, get_atomic_clock_realtime().get_time_ns(), false,
            Some(self.venue), Some(emitter.account_id()), Some(self.command_id));
        emitter.try_send_order_event(OrderEventAny::CancelRejected(event))
    }
}

#[derive(Clone, Copy)]
pub(super) enum CommandKind {
    Insert(ClientOrderId),
    LocalCancel(CancelCorrelation),
    ReportCancel(CancelCorrelation),
}

struct AttemptRecord {
    native: CommandAttempt,
    kind: CommandKind,
    rejected: Option<i32>,
}

#[derive(Default)]
pub(super) struct CommandAttempts {
    by_request: HashMap<i32, AttemptRecord>,
    local_count: usize,
    reserved_local_cancels: usize,
    report_count: usize,
}

impl CommandAttempts {
    pub(super) fn is_empty(&self) -> bool { self.by_request.is_empty() }
    // One slot for the insert and one for the first local cancel. A retry
    // must not consume a slot promised to a different admitted order.
    pub(super) fn local_submit_capacity(&self) -> bool {
        self.local_count + self.reserved_local_cancels + 2 <= MAX_LOCAL_ATTEMPTS
    }

    pub(super) fn local_cancel_capacity(&self, reserved: bool) -> bool {
        if reserved {
            self.reserved_local_cancels != 0
        } else {
            self.local_count + self.reserved_local_cancels < MAX_LOCAL_ATTEMPTS
        }
    }

    pub(super) fn release_local_cancel_reservation(&mut self) {
        assert!(self.reserved_local_cancels != 0);
        self.reserved_local_cancels -= 1;
    }
    pub(super) fn report_capacity(&self) -> bool { self.report_count < MAX_REPORT_ATTEMPTS }
    pub(super) fn contains(&self, request: i32) -> bool { self.by_request.contains_key(&request) }

    /// The native session allocates unique positive request IDs before
    /// invoking the synchronous before-send hook. This is never a retry.
    pub(super) fn register(&mut self, native: CommandAttempt, kind: CommandKind, reserved_cancel: bool) {
        let id = native.id();
        assert!(!self.contains(id), "CTP duplicate native request allocation");
        self.charge(kind, reserved_cancel);
        self.by_request.insert(id, AttemptRecord { native, kind, rejected: None });
    }

    fn charge(&mut self, kind: CommandKind, reserved_cancel: bool) {
        match kind {
            CommandKind::Insert(_) => {
                assert!(!reserved_cancel && self.local_submit_capacity());
                self.local_count += 1;
                self.reserved_local_cancels += 1;
            }
            CommandKind::LocalCancel(_) => {
                assert!(self.local_cancel_capacity(reserved_cancel));
                if reserved_cancel { self.release_local_cancel_reservation(); }
                self.local_count += 1;
            }
            CommandKind::ReportCancel(_) => {
                assert!(!reserved_cancel && self.report_capacity());
                self.report_count += 1;
            }
        }
    }

    pub(super) fn verify(&self, event: &TraderPrivateEvent)
        -> Result<(i32, CommandKind, ReplyEvidence, bool)> {
        let TraderPrivateEvent::Command(_, reply) = event else {
            bail!("Expected native command response");
        };
        let id = reply.payload_id().context("CTP command reply lacks identity")?;
        let record = self.by_request.get(&id).context("CTP command reply has no registered request")?;
        let evidence = record.native.verify(reply)?;
        if let Some(code) = record.rejected {
            ensure!(matches!(evidence, ReplyEvidence::Incomplete)
                || evidence == ReplyEvidence::ReportedError(code),
                "CTP contradictory reply to a rejected cancel attempt");
        }
        Ok((id, record.kind, evidence, record.rejected.is_some()))
    }

    pub(super) fn mark_rejected(&mut self, request: i32, code: i32) {
        self.by_request.get_mut(&request).expect("verified native command request").rejected = Some(code);
    }

    pub(super) fn pending_report_cancels(&self) -> impl Iterator<Item = VenueOrderId> + '_ {
        // Most local-only sessions have no report-owned cancel attempts.
        // Do not traverse the retained local insert/cancel witnesses then.
        (self.report_count != 0).then_some(&self.by_request)
            .into_iter().flat_map(|records| records.values())
            .filter_map(|record| match record.kind {
                CommandKind::ReportCancel(cancel) if record.rejected.is_none() => Some(cancel.venue),
                _ => None,
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SubmitIntent {
    pub trader_id: TraderId,
    pub strategy_id: StrategyId,
    pub client_order_id: ClientOrderId,
    pub instrument_id: InstrumentId,
    pub position_id: Option<PositionId>,
    pub side: OrderSide,
    /// None is a dated reduce-only intent, never a native SDK offset.
    pub offset: Option<Offset>,
    pub quantity: i32,
    pub order_type: OrderType,
    pub price: Option<Price>,
    /// Explicit original Market protection intent carried by the Core initialization tag.
    /// Never a limit price or a price synthesized from current quotes.
    pub protection_price: Option<Price>,
    pub market_depth: Option<MarketDepth>,
    pub time_in_force: TimeInForce,
}

pub(super) fn order_terms_from_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> Result<(Option<Offset>, Option<Decimal>, Option<MarketDepth>)> {
    let mut offset = None;
    let mut protection = None;
    let mut depth = None;
    for tag in tags {
        if let Some(value) = tag.strip_prefix("ctp.offset=") {
            ensure!(offset.is_none(), "Duplicate CTP offset tag");
            offset = Some(match value {
                "OPEN" => Offset::Open,
                "CLOSE" => Offset::Close,
                "CLOSE_TODAY" => Offset::CloseToday,
                "CLOSE_YESTERDAY" => Offset::CloseYesterday,
                _ => bail!("Unsupported CTP offset"),
            });
        } else if let Some(value) = tag.strip_prefix("ctp.protection_price=") {
            ensure!(protection.is_none(), "Duplicate CTP protection price tag");
            ensure!(!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.'),
                "Invalid CTP protection price tag");
            let decimal = Decimal::from_str_exact(value).context("Invalid CTP protection price decimal")?;
            ensure!(decimal > Decimal::ZERO, "CTP protection price must be positive");
            protection = Some(decimal);
        } else if let Some(value) = tag.strip_prefix("ctp.market_depth=") {
            ensure!(depth.is_none(), "Duplicate CTP market depth tag");
            depth = Some(match value {
                "1" => MarketDepth::One,
                "5" => MarketDepth::Five,
                _ => bail!("Unsupported CTP market depth"),
            });
        } else {
            ensure!(!tag.starts_with("ctp."), "Unsupported CTP order tag");
        }
    }
    Ok((offset, protection, depth))
}

/// Core strategy overrides take precedence over the client's Hedging setting.
fn command_oms(cache: &Cache, strategy: StrategyId) -> Result<OmsType> {
    let oms = cache.resolve_oms_type_with_fallback(strategy, || OmsType::Hedging);
    ensure!(matches!(oms, OmsType::Hedging | OmsType::Netting), "CTP command requires a known Core OMS");
    Ok(oms)
}

fn netting_position(cache: &Cache, init: &OrderInitialized, account: AccountId) -> Result<Option<PositionId>> {
    let positions = cache.positions_refs(None, Some(&init.instrument_id), Some(&init.strategy_id), None, None);
    ensure!(positions.len() <= 1, "CTP Core netting position is ambiguous");
    let Some(position) = positions.first() else { return Ok(None); };
    ensure!(position.account_id == account && position.trader_id == init.trader_id
        && cache.oms_type(&position.id) == Some(OmsType::Netting), "CTP Core netting position scope mismatch");
    Ok(Some(position.id))
}

fn outstanding(cache: &Cache, order: &impl Order) -> bool {
    !order.is_closed() && (order.is_open() || order.is_inflight()
        || cache.is_order_dispatched(&order.client_order_id()))
}

fn logical_intent(cache: &Cache, command: &SubmitOrder, account: AccountId) -> Result<(Option<PositionId>, bool)> {
    let init = &command.order_init;
    let oms = command_oms(cache, init.strategy_id)?;
    let mut target = command.position_id;
    if oms == OmsType::Netting {
        let existing = netting_position(cache, init, account)?;
        ensure!(target.is_none() || existing.is_none() || target == existing,
            "CTP supplied netting position conflicts with Core position");
        target = target.or(existing);
    } else if init.reduce_only && target.is_none() {
        target = cache.position_id(&init.client_order_id).copied();
        ensure!(target.is_some(), "CTP Hedging reduce-only requires an existing Core order-position association");
    }
    let position = target.and_then(|id| cache.position(&id));
    if let Some(position) = &position {
        ensure!(position.account_id == account && position.trader_id == init.trader_id
            && position.strategy_id == init.strategy_id && position.instrument_id == init.instrument_id
            && cache.oms_type(&position.id) == Some(oms) && !position.is_settled(),
            "CTP logical position scope or OMS mismatch");
        if position.is_open() {
            let closes = position.is_opposite_side(init.order_side);
            ensure!(!init.reduce_only || closes, "CTP reduce-only order cannot open or increase a position");
            return Ok((target, closes));
        }
    }
    ensure!(!init.reduce_only, "CTP reduce-only order requires an open logical position");
    // A closed or absent logical position cannot absorb outstanding opposing
    // executions safely. Core owns the pending orders, including dispatch.
    let pending = if oms == OmsType::Netting {
        cache.orders_refs(None, Some(&init.instrument_id), Some(&init.strategy_id), None, None)
    } else if let Some(id) = target {
        cache.orders_for_position(&id)
    } else {
        Vec::new()
    };
    for order in pending {
        if order.client_order_id() == init.client_order_id || !outstanding(cache, &*order) { continue; }
        ensure!(position.is_none() && order.order_side() == init.order_side && !order.is_reduce_only()
            && order.account_id().is_none_or(|id| id == account)
            && order.trader_id() == init.trader_id && order.strategy_id() == init.strategy_id
            && order.instrument_id() == init.instrument_id
            && cache.client_id(&order.client_order_id()) == cache.client_id(&init.client_order_id)
            && order_terms_from_tags(order.tags().into_iter().flatten().map(|tag| tag.as_str()))?.0
                .is_none_or(|offset| offset == Offset::Open),
            "CTP pending logical orders conflict with opening a flat position");
    }
    Ok((target, false))
}

/// Constraints from retained original Core terms, never today's position
/// direction or a synthetic offset stored against the order.
#[derive(Debug, Clone, Copy)]
pub(super) enum NativeOffsetConstraint {
    Exact(Offset),
    Close,
    Either,
}

impl NativeOffsetConstraint {
    pub(super) fn accepts(self, offset: Offset) -> bool {
        match self {
            Self::Exact(expected) => offset == expected,
            Self::Close => offset != Offset::Open,
            Self::Either => true,
        }
    }

    /// Standard status reports have no close date-bucket field. Exact
    /// bucket conflicts remain inputs to native admission and fill checks.
    pub(super) fn accepts_report(self, offset: Offset) -> bool {
        self.accepts(offset) || (offset != Offset::Open && !self.accepts(Offset::Open))
    }

    fn exact(self) -> Option<Offset> {
        match self { Self::Exact(offset) => Some(offset), _ => None }
    }
}

/// A transformed native order retains the original local initialization.
/// Only Core's subsequent initialization and release can establish native terms.
pub(super) fn native_initialization(order: &nautilus_model::orders::OrderAny) -> Result<(&OrderInitialized, bool)> {
    let events = order.events_ref();
    let Some(OrderEventAny::Initialized(original)) = events.first() else {
        bail!("Missing CTP Core initialization");
    };
    let mut initialized = events.iter().enumerate().skip(1).filter_map(|(index, event)| {
        match event {
            OrderEventAny::Initialized(init) => Some((index, init)),
            _ => None,
        }
    });
    let Some((index, native)) = initialized.next() else {
        ensure!(!events.iter().any(|event| matches!(event, OrderEventAny::Released(_))),
            "CTP release lacks a transformed initialization");
        return Ok((original, false));
    };
    ensure!(initialized.next().is_none()
        && original.emulation_trigger.is_some() && !original.reconciliation
        && original.order_list_id.is_none() && original.contingency_type.is_none()
        && original.linked_order_ids.is_none() && original.parent_order_id.is_none()
        && native.order_list_id.is_none() && native.emulation_trigger.is_none()
        && matches!(native.order_type, OrderType::Limit | OrderType::Market)
        && original.trader_id == native.trader_id && original.strategy_id == native.strategy_id
        && original.instrument_id == native.instrument_id && original.client_order_id == native.client_order_id
        && original.order_side == native.order_side && original.reduce_only == native.reduce_only
        && original.tags == native.tags
        && !events[..index].iter().any(|event| matches!(event,
            OrderEventAny::Released(_) | OrderEventAny::Submitted(_) | OrderEventAny::Accepted(_)
                | OrderEventAny::Filled(_) | OrderEventAny::Canceled(_) | OrderEventAny::Rejected(_)
                | OrderEventAny::Denied(_) | OrderEventAny::Expired(_))),
        "CTP invalid local order transformation");
    let Some(OrderEventAny::Released(release)) = events.get(index + 1) else {
        bail!("CTP transformed order has no Core release");
    };
    ensure!(release.trader_id == native.trader_id && release.strategy_id == native.strategy_id
        && release.instrument_id == native.instrument_id && release.client_order_id == native.client_order_id
        && !events[index + 2..].iter().any(|event| matches!(event, OrderEventAny::Released(_))),
        "CTP invalid Core order release identity");
    ensure!(match native.order_type {
        OrderType::Limit => native.trigger_instrument_id == Some(original.trigger_instrument_id.unwrap_or(original.instrument_id)),
        OrderType::Market => native.trigger_instrument_id.is_none(),
        _ => false,
    }, "CTP transformed trigger instrument mismatch");
    Ok((native, true))
}

pub(super) fn recovered_offset_constraint(cache: &Cache, order: &nautilus_model::orders::OrderAny) -> Result<NativeOffsetConstraint> {
    let events = order.events();
    let (init, _) = native_initialization(order)?;
    let (mut expected, _, _) = order_terms_from_tags(init.tags.iter().flatten().map(|tag| tag.as_str()))?;
    for event in events {
        if let OrderEventAny::Filled(fill) = event
            && let Some(value) = fill.info.as_ref().and_then(|info| info.iter()
                .find(|(key, _)| key.as_str() == "ctp.offset").map(|(_, value)| value.as_str()))
        {
            let actual = match value {
                "Open" => Offset::Open,
                "Close" => Offset::Close,
                "CloseToday" => Offset::CloseToday,
                "CloseYesterday" => Offset::CloseYesterday,
                _ => bail!("Invalid retained CTP fill offset"),
            };
            ensure!(expected.is_none_or(|offset| offset == actual), "CTP retained native offset conflict");
            expected = Some(actual);
        }
    }
    let constraint = if init.reduce_only {
        NativeOffsetConstraint::Close
    } else if init.reconciliation
        || (cache.position_id(&order.client_order_id()).is_none()
            && command_oms(cache, init.strategy_id)? != OmsType::Netting)
    {
        NativeOffsetConstraint::Exact(Offset::Open)
    } else {
        NativeOffsetConstraint::Either
    };
    if let Some(offset) = expected {
        ensure!(constraint.accepts(offset), "CTP original native offset contradicts Core order terms");
        Ok(NativeOffsetConstraint::Exact(offset))
    } else {
        Ok(constraint)
    }
}

impl SubmitIntent {
    pub(super) fn from_list_member(
        command: &SubmitOrder,
        trader: TraderId,
        client: ClientId,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
        list_id: Option<OrderListId>,
        placement: (Option<PositionId>, bool, bool),
    ) -> Result<Self> {
        let (position_id, closes, released) = placement;
        let init = &command.order_init;
        ensure!(init.order_list_id == list_id, "CTP order list membership mismatch");
        ensure!(
            command.trader_id == trader && init.trader_id == trader
                && command.strategy_id == init.strategy_id
                && command.instrument_id == init.instrument_id
                && command.client_order_id == init.client_order_id
                && command.client_id.is_none_or(|id| id == client),
            "CTP command identity or client route mismatch"
        );
        ensure!(command.exec_algorithm_id.is_none() && command.params.is_none(),
            "Unsupported CTP command attributes");
        Self::from_native_intent(init, position_id, exchanges, instrument, true, closes, released)
    }

    /// Recover original command attributes from a retained Core order.
    /// A previously confirmed order must retain its exact venue identity.
    /// This is not permission to send.
    /// Original command-only attributes were checked before identity preparation.
    pub(super) fn from_recovered_order(
        cache: &Cache,
        client_order_id: ClientOrderId,
        trader: TraderId,
        client: ClientId,
        account: AccountId,
        exchanges: &[CtpExchange],
        native_offset: Option<Offset>,
    ) -> Result<Self> {
        let order = cache.order(&client_order_id).context("Missing CTP Core order")?;
        ensure!(
            order.client_order_id() == client_order_id && order.trader_id() == trader
                && order.account_id() == Some(account) && cache.client_id(&client_order_id) == Some(&client)
                && !order.strategy_id().is_external(),
            "CTP recovered Core identity or route mismatch"
        );
        let oms = command_oms(cache, order.strategy_id())?;
        match order.status() {
            OrderStatus::Submitted =>
                ensure!(order.venue_order_id().is_none() && cache.venue_order_id(&client_order_id).is_none()
                    && order.filled_qty().as_decimal() == Decimal::ZERO,
                    "CTP unaccepted order has conflicting venue identity or fills"),
            OrderStatus::Accepted | OrderStatus::PartiallyFilled | OrderStatus::Filled | OrderStatus::Canceled => {
                let venue = order.venue_order_id().context("Missing confirmed Core venue identity")?;
                ensure!(cache.venue_order_id(&client_order_id) == Some(&venue)
                    && cache.client_order_id(&venue) == Some(&client_order_id),
                    "CTP confirmed Core venue index mismatch");
            }
            _ => bail!("Unsupported CTP recovered Core order state"),
        }
        let events = order.events();
        let (init, released) = native_initialization(&order)?;
        ensure!(init.client_order_id == client_order_id && init.trader_id == trader
            && init.strategy_id == order.strategy_id() && init.instrument_id == order.instrument_id()
            && init.order_side == order.order_side() && init.quantity == order.quantity()
            && init.order_type == order.order_type() && init.tags.as_deref() == order.tags()
            && init.time_in_force == order.time_in_force() && init.reduce_only == order.is_reduce_only(),
            "CTP recovered Core attributes differ from initialization");
        let indexed_position = cache.position_id(&client_order_id).copied();
        let order_position = order.position_id();
        ensure!(indexed_position.zip(order_position).is_none_or(|(indexed, actual)| indexed == actual)
            && (oms == OmsType::Netting || order_position.is_none_or(|id| Some(id) == indexed_position)),
            "CTP recovered Core position index mismatch");
        // The Core NETTING update path can retain PositionId on the order
        // without a separate order-to-position index entry.
        let position_id = indexed_position.or(order_position);
        // An opening order may acquire a Core position after its first fill.
        // That is not an original close target or a persisted command attribute.
        if !init.reduce_only && order.filled_qty().as_decimal() > Decimal::ZERO {
            ensure!(position_id.is_some(),
                "CTP recovered opening order position assignment mismatch");
        }
        let instrument = cache.instrument(&init.instrument_id).context("Missing CTP Core contract")?;
        let expected = recovered_offset_constraint(cache, &order)?;
        if let Some(offset) = native_offset {
            ensure!(expected.accepts(offset), "CTP recovered native offset conflicts with original Core facts");
        }
        let selected = native_offset.or(expected.exact());
        let closes = selected.map_or(init.reduce_only, |offset| offset != Offset::Open);
        let target = if closes || order.filled_qty().is_zero() {
            if position_id.is_none() && oms == OmsType::Netting {
                netting_position(cache, init, account)?
            } else { position_id }
        } else { None };
        let mut intent = Self::from_native_intent(init, target, exchanges, instrument, false, closes, released)?;
        if let Some(offset) = selected {
            ensure!(intent.matches_native_offset(offset), "CTP recovered native offset conflicts with intent");
            intent.offset = Some(offset);
        }
        if let Some(protection) = intent.protection_price {
            // MarketOrder.price() reflects the later OrderUpdated protection
            // field, not the original OrderInitialized.price. Do not derive
            // an original instruction from that later observation.
            ensure!(order.price().is_none_or(|price| price == protection),
                "CTP recovered Market protection conflicts with original tag");
            for event in events {
                if let OrderEventAny::Updated(update) = event {
                    ensure!(update.protection_price.is_none_or(|price| price == protection),
                        "CTP recovered Market protection update conflicts with original tag");
                }
            }
        } else {
            ensure!(init.price == order.price(), "CTP recovered Core price differs from initialization");
        }
        Ok(intent)
    }

    #[cfg(test)]
    fn from_initialization(
        init: &OrderInitialized,
        position_id: Option<PositionId>,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
        check_current_quantity_limits: bool,
    ) -> Result<Self> {
        Self::from_native_intent(init, position_id, exchanges, instrument, check_current_quantity_limits, init.reduce_only, false)
    }

    fn from_native_intent(
        init: &OrderInitialized,
        position_id: Option<PositionId>,
        exchanges: &[CtpExchange],
        instrument: &InstrumentAny,
        check_current_quantity_limits: bool,
        closes: bool,
        released: bool,
    ) -> Result<Self> {
        ensure!(!init.reduce_only || closes, "CTP reduce-only order cannot open");
        let InstrumentAny::FuturesContract(contract) = instrument else {
            bail!("CTP command requires a futures contract");
        };
        let exchange = split_future_id(&contract.id)?.1;
        ensure!(contract.id == init.instrument_id && exchanges.contains(&exchange),
            "CTP command is outside the configured exchange route");
        let (explicit_offset, protection, market_depth) = order_terms_from_tags(init.tags.iter().flatten().map(|tag| tag.as_str()))?;
        if init.order_type == OrderType::Market && supports_protected_market_time_in_force(exchange, init.time_in_force) {
            ensure!(protection.is_some(), "CTP protected market requires explicit ctp.protection_price tag");
        }
        ensure!(
            (match init.order_type {
                OrderType::Limit => protection.is_none() && market_depth.is_none() && supports_limit_time_in_force(init.time_in_force),
                OrderType::Market if protection.is_some() =>
                    market_depth.is_none() && supports_protected_market_time_in_force(exchange, init.time_in_force),
                OrderType::Market if market_depth.is_some() => MarketDepth::supports(exchange, init.time_in_force),
                OrderType::Market => supports_market_time_in_force(exchange, init.time_in_force),
                _ => false,
            })
                && !init.post_only && !init.quote_quantity && !init.reconciliation
                && init.activation_price.is_none() && init.trigger_price.is_none()
                && init.trigger_type.is_none() && init.limit_offset.is_none()
                && init.trailing_offset.is_none() && init.trailing_offset_type.is_none()
                && init.expire_time.is_none() && init.display_qty.is_none()
                && init.emulation_trigger.is_none() && (released || init.trigger_instrument_id.is_none())
                && init.contingency_type.is_none()
                && init.linked_order_ids.is_none() && init.parent_order_id.is_none()
                && init.exec_algorithm_id.is_none() && init.exec_algorithm_params.is_none()
                && init.exec_spawn_id.is_none(),
            "Unsupported CTP command attributes"
        );
        let offset = ExchangeRules::new(exchange).resolve_order_offset(
            closes,
            explicit_offset,
        )?;
        let quantity = init.quantity.as_decimal();
        let increment = contract.size_increment.as_decimal();
        ensure!(
            quantity > Decimal::ZERO && quantity.fract().is_zero()
                && increment > Decimal::ZERO && quantity % increment == Decimal::ZERO,
            "Invalid CTP order quantity"
        );
        let quantity = quantity.to_i32().context("CTP order quantity exceeds native range")?;
        // Current instrument bounds constrain a new command, not the
        // historical quantity of an already submitted/accepted order.
        if check_current_quantity_limits {
            ensure!(contract.min_quantity.is_none_or(|min| init.quantity >= min)
                && contract.max_quantity.is_none_or(|max| init.quantity <= max),
                "CTP order quantity outside instrument bounds");
            // Validate metadata shape, not its unspecified Offset scope.
            // The raw InstrumentField bounds remain observations. A
            // command-specific verified limit or the isolated fixture's
            // conservative gate belongs at native admission.
            let _ = crate::common::parse::CtpOrderQuantityLimits::from_contract(contract)?;
        }
        match init.order_type {
            OrderType::Limit => {
                let price = init.price.context("CTP limit price required")?;
                let decimal = price.as_decimal();
                let tick = contract.price_increment.as_decimal();
                ensure!(decimal > Decimal::ZERO && tick > Decimal::ZERO && decimal % tick == Decimal::ZERO
                    && contract.min_price.is_none_or(|min| price >= min)
                    && contract.max_price.is_none_or(|max| price <= max),
                    "CTP order price is outside the instrument grid or limits");
            }
            OrderType::Market => ensure!(init.price.is_none(), "CTP market initialization must not have a limit price"),
            _ => unreachable!("order type checked above"),
        }
        // The explicit tag is original intent, not verified daily venue
        // price bounds. Current daily bounds must be proven at native admission,
        // never substituted for the tag or used to reinterpret a recovered order.
        let protection_price = protection.map(|value| -> Result<Price> {
            let tick = contract.price_increment.as_decimal();
            ensure!(tick > Decimal::ZERO && value % tick == Decimal::ZERO,
                "CTP protection price is outside the instrument grid");
            let price = Price::from_decimal_dp(value, contract.price_increment.precision)?;
            ensure!(price.as_decimal() == value, "CTP protection price loses precision");
            Ok(price)
        }).transpose()?;
        let result = Self {
            trader_id: init.trader_id,
            strategy_id: init.strategy_id,
            client_order_id: init.client_order_id,
            instrument_id: init.instrument_id,
            position_id,
            side: init.order_side,
            offset,
            quantity,
            order_type: init.order_type, price: init.price, protection_price, market_depth, time_in_force: init.time_in_force,
        };
        result.validate()?;
        Ok(result)
    }

    pub(super) fn native_side(&self) -> CtpOrderSide {
        match self.side { OrderSide::Buy => CtpOrderSide::Buy, OrderSide::Sell => CtpOrderSide::Sell }
    }

    /// A confirmed native offset is evidence for a recovered automatic
    /// dated close, not a new selection from today's inventory.
    fn matches_native_offset(&self, offset: Offset) -> bool {
        match self.offset {
            Some(expected) => offset == expected,
            None => matches!(offset, Offset::CloseToday | Offset::CloseYesterday),
        }
    }

    pub(super) fn native_order(&self, offset: Offset) -> Result<NativeOrder> {
        self.validate()?;
        ensure!(self.protection_price.is_none(),
            "CTP protected market wire and report contract not validated");
        ensure!(self.matches_native_offset(offset), "CTP native offset conflicts with prepared intent");
        Ok(NativeOrder {
            instrument: self.instrument_id, side: self.native_side(), offset,
            quantity: self.quantity, price: self.price.map(|price| price.as_decimal()), market_depth: self.market_depth, time_in_force: self.time_in_force,
        })
    }

    // Structural facts alone do not authorize an SDK call.
    // Current strategy ownership, close availability and funds remain separate.
    pub(super) fn validate(&self) -> Result<()> {
        let exchange = split_future_id(&self.instrument_id)?.1;
        let rules = ExchangeRules::new(exchange);
        ensure!(
            self.offset.map_or_else(|| rules.dated(), |offset| rules.accepts_order_offset(offset))
                && self.quantity > 0
                && match self.order_type {
                    OrderType::Limit => self.protection_price.is_none() && self.market_depth.is_none()
                        && self.price.is_some_and(|p| p.as_decimal() > Decimal::ZERO)
                        && supports_limit_time_in_force(self.time_in_force),
                    OrderType::Market => self.price.is_none() && match self.protection_price {
                        Some(price) => self.market_depth.is_none() && price.as_decimal() > Decimal::ZERO
                            && supports_protected_market_time_in_force(exchange, self.time_in_force),
                        None if self.market_depth.is_some() => MarketDepth::supports(exchange, self.time_in_force),
                        None => supports_market_time_in_force(exchange, self.time_in_force),
                    },
                    _ => false,
                },
            "Invalid CTP order intent or market offset"
        );
        ensure!(
            match self.offset {
                Some(Offset::Open) => true,
                Some(Offset::Close | Offset::CloseToday | Offset::CloseYesterday) | None => self.position_id.is_some(),
            },
            "CTP position identity and offset disagree"
        );
        Ok(())
    }
}

pub(super) struct PreparedOrder {
    pub context: OrderContext,
    pub(super) intent: SubmitIntent,
    pub(super) instrument: InstrumentAny,
}

pub(super) fn prepare_submit(
    cache: &Cache, command: &SubmitOrder, trader: TraderId, client: ClientId,
    account: AccountId, exchanges: &[CtpExchange],
) -> Result<PreparedOrder> {
    prepare_member(cache, command, trader, client, account, exchanges, None)
}

fn prepare_member(
    cache: &Cache, command: &SubmitOrder, trader: TraderId, client: ClientId,
    account: AccountId, exchanges: &[CtpExchange], list_id: Option<OrderListId>,
) -> Result<PreparedOrder> {
    let instrument = native_facts::contract(cache, command.instrument_id)?;
    let order = cache.order(&command.client_order_id).context("Missing Core order")?;
    let (native, released) = native_initialization(&order)?;
    ensure!(released == (order.status() == OrderStatus::Released)
        && command.order_init.trigger_instrument_id == native.trigger_instrument_id,
        "CTP command does not match Core release");
    let (position_id, closes) = logical_intent(cache, command, account)?;
    let intent = SubmitIntent::from_list_member(command, trader, client, exchanges, instrument, list_id,
        (position_id, closes, released))?;
    ensure!(intent.protection_price.is_none(),
        "CTP protected market wire and report contract not validated");
    // Preserve the original conservative precheck of the isolated profile;
    // it is not proof of an offset-independent native rule. The general
    // intent and Core instrument metadata no longer assert that scope.
    if let InstrumentAny::FuturesContract(future) = instrument
        && let Some(limits) = crate::common::parse::CtpOrderQuantityLimits::from_contract(future)?
    {
        match intent.order_type {
            OrderType::Limit => limits.check_limit_quantity(intent.quantity)?,
            OrderType::Market => limits.check_market_quantity(intent.quantity)?,
            _ => unreachable!("validated CTP order type"),
        }
    }
    let context = OrderContext::from(&*order);
    let implicit_hedging_close = command.position_id.is_none() && context.is_reduce_only
        && command_oms(cache, intent.strategy_id)? == OmsType::Hedging;
    let indexed = cache.position_id(&command.client_order_id).copied();
    let association_matches = if implicit_hedging_close {
        indexed.is_some() && indexed == intent.position_id
            && order.position_id().is_none_or(|id| Some(id) == indexed)
    } else {
        indexed == command.position_id
            && order.position_id().is_none_or(|id| Some(id) == command.position_id)
    };
    ensure!(order.trader_id() == trader && order.account_id().is_none_or(|id| id == account)
        && cache.client_id(&command.client_order_id) == Some(&client)
        && !order.strategy_id().is_external()
        && order.venue_order_id().is_none()
        && cache.venue_order_id(&command.client_order_id).is_none()
        && !cache.is_order_dispatched(&command.client_order_id)
        && order.order_list_id() == list_id
        && order.filled_qty().as_decimal() == Decimal::ZERO
        && association_matches
        && matches!(order.status(), OrderStatus::Initialized | OrderStatus::Released)
        && context.identity.client_order_id == intent.client_order_id
        && context.identity.strategy_id == intent.strategy_id
        && context.identity.instrument_id == intent.instrument_id
        && context.identity.order_side == intent.side
        && context.identity.order_type == command.order_init.order_type
        && context.quantity == command.order_init.quantity
        && context.price == command.order_init.price
        && context.time_in_force == command.order_init.time_in_force
        && context.is_reduce_only == command.order_init.reduce_only
        && context.is_post_only == command.order_init.post_only
        && context.is_quote_quantity == command.order_init.quote_quantity
        && order.tags() == command.order_init.tags.as_deref(),
        "CTP command differs from Core order");
    // R2 logical-side admission uses Core's actual position and order
    // handoff index. Physical inventory and automatic allocation remain
    // independent gates; this is not general native close authorization.
    if closes {
        let id = intent.position_id.context("Missing logical close position identity")?;
        let position = cache.position(&id).context("Missing logical close position")?;
        validate_logical_position_scope(&position, &intent, account)?;
        ensure!(logical_close_available(cache, &position, Some(intent.client_order_id))?
            >= context.quantity.as_decimal(), "CTP insufficient logical close availability");
    }
    Ok(PreparedOrder { context, intent, instrument: instrument.clone() })
}

/// Prepare independent members of one standard Core OrderList.
pub(super) fn prepare_order_list(
    cache: &Cache, command: &SubmitOrderList, trader: TraderId, client: ClientId,
    account: AccountId, exchanges: &[CtpExchange],
) -> Result<Vec<PreparedOrder>> {
    command.order_list.validate()?;
    ensure!(command.trader_id == trader && command.client_id.is_none_or(|id| id == client)
        && command.exec_algorithm_id.is_none() && command.params.is_none()
        && command.order_list.strategy_id == command.strategy_id
        && command.order_list.instrument_id == command.instrument_id
        && command.order_inits.len() == command.order_list.client_order_ids.len()
        && command.order_inits.len() <= super::orders::MAX_LOCAL_ORDER_WITNESSES
        && command.order_inits.first().is_some_and(|init| init.instrument_id == command.instrument_id)
        && (command.position_id.is_none() || command.order_inits.iter().all(|init| init.instrument_id == command.instrument_id)),
        "Unsupported CTP order list");
    let mut total_close = HashMap::<PositionId, Decimal>::new();
    let mut opening_sides = HashMap::new();
    let oms = command_oms(cache, command.strategy_id)?;
    let mut prepared = Vec::with_capacity(command.order_inits.len());
    for (id, init) in command.order_list.client_order_ids.iter().zip(&command.order_inits) {
        ensure!(*id == init.client_order_id && init.instrument_id.venue == command.instrument_id.venue
            && init.strategy_id == command.strategy_id,
            "CTP order list member scope mismatch");
        let member = SubmitOrder::new(
            command.trader_id, command.client_id, command.strategy_id, init.instrument_id,
            *id, init.clone(), None, command.position_id, None,
            command.command_id, command.ts_init, command.correlation_id, command.causation_id,
        );
        let leg = prepare_member(cache, &member, trader, client, account, exchanges,
            Some(command.order_list.id))?;
        if leg.intent.offset != Some(Offset::Open) {
            let id = leg.intent.position_id.context("Missing CTP close list logical position")?;
            let total = total_close.entry(id).or_default();
            *total = total.checked_add(leg.context.quantity.as_decimal())
                .context("CTP close list quantity overflow")?;
        } else if oms == OmsType::Netting || leg.intent.position_id.is_some() {
            let key = (leg.intent.instrument_id, leg.intent.position_id);
            ensure!(opening_sides.insert(key, leg.intent.side).is_none_or(|side| side == leg.intent.side),
                "CTP opposing open orders in one logical position list require separate intent");
        }
        prepared.push(leg);
    }
    for (position_id, quantity) in total_close {
        let position = cache.position(&position_id).context("Missing logical position")?;
        let available = logical_close_available(cache, &position, None)?;
        ensure!(quantity <= available, "CTP close list exceeds logical close availability");
    }
    Ok(prepared)
}

fn validate_logical_position_scope(position: &Position, intent: &SubmitIntent, account: AccountId) -> Result<()> {
    let same_side = matches!((position.side, intent.side),
        (PositionSide::Long, OrderSide::Buy) | (PositionSide::Short, OrderSide::Sell));
    ensure!(!position.is_settled()
        && (if position.is_open() { same_side == (intent.offset == Some(Offset::Open)) } else { intent.offset == Some(Offset::Open) })
        && intent.position_id == Some(position.id)
        && position.account_id == account && position.trader_id == intent.trader_id
        && position.strategy_id == intent.strategy_id && position.instrument_id == intent.instrument_id,
        "CTP order conflicts with logical position direction or scope");
    Ok(())
}

pub(super) fn validate_cancel(cache: &Cache, cmd: &CancelOrder, trader: TraderId,
    client: ClientId, account: AccountId) -> Result<()> {
    let order = cache.order(&cmd.client_order_id).context("Missing Core cancellation order")?;
    ensure!(cmd.trader_id == trader && cmd.client_id.is_none_or(|id| id == client)
        && order.trader_id() == trader && order.account_id() == Some(account)
        && cache.client_id(&cmd.client_order_id) == Some(&client)
        && order.strategy_id() == cmd.strategy_id && order.instrument_id() == cmd.instrument_id
        && cmd.venue_order_id.is_none_or(|id| order.venue_order_id() == Some(id))
        && order.venue_order_id().is_none_or(|venue| cache.venue_order_id(&cmd.client_order_id) == Some(&venue)
            && cache.client_order_id(&venue) == Some(&cmd.client_order_id)),
        "CTP cancellation identity mismatch");
    Ok(())
}

// Only the Core's existing orders are candidates. A CancelAllOrders is
// deliberately not a native account-wide broadcast and not a strategy filter.
// Unbound submitted/local orders are not venue-cancel targets.
pub(super) fn prepare_cancel_all(cache: &Cache, cmd: &CancelAllOrders, trader: TraderId,
    client: ClientId, account: AccountId) -> Result<Vec<CancelOrder>> {
    let mut commands = Vec::new();
    for order in cache.orders_open_refs(None, Some(&cmd.instrument_id), None, Some(&account), cmd.order_side) {
        let id = order.client_order_id();
        if cache.client_id(&id) != Some(&client) || order.account_id() != Some(account) {
            continue;
        }
        // Avoid a second action while a previous cancellation is in flight.
        if order.status() == OrderStatus::PendingCancel { continue; }
        let Some(venue) = order.venue_order_id() else { continue; };
        let child = CancelOrder::new(trader, Some(client), order.strategy_id(),
            order.instrument_id(), id, Some(venue), UUID4::new(), cmd.ts_init, None,
            cmd.correlation_id.or(Some(cmd.command_id)), Some(cmd.command_id));
        validate_cancel(cache, &child, trader, client, account)?;
        commands.push(child);
    }
    commands.sort_unstable_by(|a, b| a.client_order_id.as_str().cmp(b.client_order_id.as_str()));
    Ok(commands)
}

pub(super) fn prepare_cancel_batch(cache: &Cache, cmd: BatchCancelOrders, trader: TraderId,
    client: ClientId, account: AccountId) -> (Vec<CancelOrder>, Option<anyhow::Error>) {
    let mut seen = HashSet::new();
    let mut commands = Vec::new();
    // Parameter support is distinct from identity: an attributable child
    // remains a denial target even when the parent or its own params fail.
    let mut invalid = cmd.params.as_ref().filter(|params| !params.is_empty())
        .map(|_| anyhow::anyhow!("Unsupported CTP batch cancellation parameters"));
    for mut child in cmd.cancels {
        // The child owns the original command causation. Do not substitute
        // the parent's command_id or infer identity from another member.
        let valid = (|| -> Result<()> {
            ensure!(child.instrument_id == cmd.instrument_id, "CTP batch cancellation instrument mismatch");
            validate_cancel(cache, &child, trader, client, account)?;
            ensure!(seen.insert(child.client_order_id), "CTP duplicate batch cancellation target");
            if child.venue_order_id.is_none() {
                child.venue_order_id = cache.order(&child.client_order_id).and_then(|order| order.venue_order_id());
            }
            Ok(())
        })();
        match valid {
            Ok(()) => {
                if child.params.as_ref().is_some_and(|params| !params.is_empty()) && invalid.is_none() {
                    invalid = Some(anyhow::anyhow!("Unsupported CTP cancellation parameters"));
                }
                commands.push(child);
            }
            Err(error) => { if invalid.is_none() { invalid = Some(error); } }
        }
    }
    (commands, invalid)
}

/// Every independently attributable, definitely unsent command gets a
/// delivery attempt. A failed event handoff must not hide later outcomes.
pub(super) fn attempt_all<T>(items: impl IntoIterator<Item = T>,
    mut attempt: impl FnMut(T) -> Result<()>) -> Result<()> {
    let mut first = None;
    for item in items {
        if let Err(error) = attempt(item) {
            log::warn!("CTP unsent command denial delivery failed: {error:#}");
            if first.is_none() { first = Some(error); }
        }
    }
    match first {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn now() -> UnixNanos { get_atomic_clock_realtime().get_time_ns() }

pub(super) fn deny_submit(emitter: &ExecutionEventEmitter, context: &OrderContext, reason: &str) -> Result<()> {
    let i = context.identity;
    let at = now();
    emitter.try_send_order_event(OrderEventAny::Denied(OrderDenied::new(
        emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
        reason.into(), UUID4::new(), at, at, None,
    )))
}

pub(super) fn deny_cancel(emitter: &ExecutionEventEmitter, cmd: &CancelOrder, reason: &str) -> Result<()> {
    deny_cancel_intent(emitter, &CancelIntent::from(cmd), reason)
}

pub(super) fn deny_cancel_intent(emitter: &ExecutionEventEmitter, cmd: &CancelIntent, reason: &str) -> Result<()> {
    let at = now();
    let event = OrderCancelDenied::new(emitter.trader_id(), cmd.strategy_id, cmd.instrument_id,
        cmd.client_order_id, reason.into(), UUID4::new(), at, at, cmd.venue_order_id, Some(emitter.account_id()), Some(cmd.command_id));
    emitter.try_send_order_event(OrderEventAny::CancelDenied(event))
}

fn retained_unknown_commission(cache: &Cache, account: AccountId) -> bool {
    let unknown = |fill: &OrderFilled| fill.commission.is_none_or(|fee|
        fee.currency != Currency::CNY() || fee.as_decimal() < Decimal::ZERO);
    cache.orders_refs(None, None, None, Some(&account), None).iter().any(|order|
        order.events().into_iter().any(|event|
            matches!(event, OrderEventAny::Filled(fill) if unknown(fill))))
        || cache.positions_refs(None, None, None, Some(&account), None).iter()
            .any(|position| position.events.iter().any(unknown))
}

/// Validate recovered command evidence per eligible instrument. A conflicting
/// working order blocks that instrument's native commands, not standard reports.
pub(super) fn validate_recovered_commands(
    coverage: &crate::ctp_api::ExecutionCoverage, context: reports::ReportContext<'_>,
    mass: &nautilus_model::reports::ExecutionMassStatus, trader: TraderId,
    exchanges: &[CtpExchange], scope: &reports::MassScope<'_>,
) -> Result<(bool, HashSet<InstrumentId>)> {
    let reports::ReportContext { cache, client, account } = context;
    coverage.ensure_current()?;
    ensure!(mass.account_id == account && mass.client_id == client,
        "CTP recovery account or route conflict");
    let active = mass.order_reports();
    let mut instruments: HashSet<_> = active.values()
        .filter(|row| matches!(row.order_status, OrderStatus::Accepted | OrderStatus::PartiallyFilled))
        .map(|row| row.instrument_id).collect();
    instruments.extend(cache.orders_refs(None, None, None, Some(&account), None).iter()
        .filter(|order| !order.is_closed() && (order.is_open() || order.is_inflight()
            || cache.is_order_dispatched(&order.client_order_id())))
        .map(|order| order.instrument_id()));
    let mut blocked = HashSet::new();
    for instrument in instruments {
        if !scope.includes(instrument)
            || !exchanges.contains(&split_future_id(&instrument)?.1) {
            continue;
        }
        let result = (|| -> Result<()> {
            let selected = reports::MassScope::new(cache, std::slice::from_ref(&instrument))?;
            reports::ensure_active_order_coverage(cache, mass, None, &selected)?;
            let mut checked_positions = HashSet::new();
            for observation in &coverage.orders {
                let row = observation.order();
                if !selected.includes_native(&row.exchange, &row.instrument) { continue; }
                let id = native_facts::resolve_instrument(cache, &row.instrument, &row.exchange)?;
                let venue = order_id(id, &row.trading_day, &row.system_id)?;
                let report = active.get(&venue).context("CTP recovery missing validated order report")?;
                if !matches!(report.order_status, OrderStatus::Accepted | OrderStatus::PartiallyFilled)
                    || reports::reconciliation_created_order(cache, report)? {
                    continue;
                }
                let owner = report.client_order_id.context("Missing local Core order identity")?;
                let offset = row.offset.context("Missing recovered CTP native offset")?;
                let intent = SubmitIntent::from_recovered_order(cache, owner, trader, client, account, exchanges, Some(offset))?;
                ensure!(intent.protection_price.is_none(), "CTP protected market native recovery not validated");
                ensure!(intent.instrument_id == id && intent.matches_native_offset(offset)
                    && cache.venue_order_id(&owner) == Some(&venue)
                    && row.side == Some(intent.native_side())
                    && row.quantity == intent.quantity && row.price == intent.price.map(|p| p.as_decimal())
                    && row.order_type == Some(intent.order_type)
                    && row.time_in_force == Some(intent.time_in_force)
                    && row.market_depth == intent.market_depth,
                    "CTP active recovery native terms conflict with Core intent");
                if let Some(position_id) = intent.position_id {
                    if let Some(position) = cache.position(&position_id) {
                        validate_logical_position_scope(&position, &intent, account)?;
                        if intent.offset != Some(Offset::Open) && checked_positions.insert(position_id) {
                            logical_close_available(cache, &position, None)?;
                        }
                    } else {
                        ensure!(intent.offset == Some(Offset::Open) && row.traded == 0,
                            "Missing recovered CTP logical position");
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            log::warn!("CTP native commands unavailable for {instrument}: {error:#}");
            blocked.insert(instrument);
        }
    }
    coverage.ensure_current()?;
    Ok((retained_unknown_commission(cache, account), blocked))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    impl SubmitIntent {
        fn from_command(
            command: &SubmitOrder,
            trader: TraderId,
            client: ClientId,
            exchanges: &[CtpExchange],
            instrument: &InstrumentAny,
        ) -> Result<Self> {
            Self::from_list_member(command, trader, client, exchanges, instrument, None,
                (command.position_id, command.order_init.reduce_only, false))
        }
    }

    use crate::common::parse::{CtpInstrument, parse_future};
    use nautilus_model::{instruments::Instrument, enums::LiquiditySide, events::{OrderAccepted, OrderCanceled, OrderSubmitted},
        identifiers::{TradeId, VenueOrderId}, orders::{LimitOrder, OrderAny}, types::{Money, Quantity}};
    use rstest::rstest;

    pub(in crate::execution) fn contract() -> InstrumentAny {
        parse_future(CtpInstrument {
            instrument_id: "rb2701", exchange_id: "SHFE", product_id: "rb",
            product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default()).unwrap().into()
    }

    pub(in crate::execution) fn command() -> SubmitOrder {
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let instrument = "rb2701-XSGE.CTP".parse().unwrap();
        let id = ClientOrderId::new_checked("CTP-ORDER-1").unwrap();
        let init = OrderInitialized {
            trader_id: trader, strategy_id: strategy, instrument_id: instrument, client_order_id: id,
            order_side: OrderSide::Buy, order_type: OrderType::Limit, quantity: Quantity::from(1),
            time_in_force: TimeInForce::Day, post_only: false, reduce_only: false,
            quote_quantity: false, reconciliation: false, event_id: UUID4::new(),
            ts_event: 0.into(), ts_init: 0.into(), price: Some(Price::from("3100")),
            activation_price: None, trigger_price: None, trigger_type: None,
            limit_offset: None, trailing_offset: None, trailing_offset_type: None,
            expire_time: None, display_qty: None, emulation_trigger: None,
            trigger_instrument_id: None, contingency_type: None, order_list_id: None,
            linked_order_ids: None, parent_order_id: None, exec_algorithm_id: None,
            exec_algorithm_params: None, exec_spawn_id: None,
            tags: Some(vec!["ctp.offset=OPEN".into()]), causation_id: None,
        };
        SubmitOrder::new(trader, Some(ClientId::from("CTP")), strategy, instrument, id,
            init, None, None, None, UUID4::new(), 0.into(), None, None)
    }

    pub(in crate::execution) fn prepare(command: &SubmitOrder) -> Result<SubmitIntent> {
        SubmitIntent::from_command(command, TraderId::from("TESTER-001"), ClientId::from("CTP"),
            &[CtpExchange::Shfe], &contract())
    }

    #[test]
    fn native_transformation_requires_core_release() -> Result<()> {
        use nautilus_model::{enums::TriggerType, events::OrderReleased};
        let mut cmd = command();
        let mut original = cmd.order_init.clone();
        original.order_type = OrderType::StopLimit;
        original.trigger_price = Some(Price::from("3100"));
        original.trigger_type = Some(TriggerType::Default);
        original.emulation_trigger = Some(TriggerType::BidAsk);
        cmd.order_init.event_id = UUID4::new();
        cmd.order_init.trigger_instrument_id = Some(cmd.instrument_id);
        let mut order = OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init.clone())])?;
        let OrderAny::Limit(limit) = &mut order else { panic!("Expected transformed limit"); };
        limit.prepend_events([OrderEventAny::Initialized(original.clone())]);
        assert!(native_initialization(&order).is_err());

        order.apply(OrderEventAny::Released(OrderReleased::new(
            cmd.trader_id, cmd.strategy_id, cmd.instrument_id, cmd.client_order_id,
            Price::from("3100"), UUID4::new(), 0.into(), 0.into(), Some(cmd.command_id),
        )))?;
        let (native, released) = native_initialization(&order)?;
        assert!(released);
        assert_eq!(native.order_type, OrderType::Limit);

        let mut cache = Cache::default();
        cache.add_instrument(contract())?;
        cache.add_order(order.clone(), None, cmd.client_id, false)?;
        let client = cmd.client_id.unwrap();
        let account = AccountId::from("CTP-TEST");
        assert!(prepare_submit(&cache, &cmd, cmd.trader_id, client, account, &[CtpExchange::Shfe]).is_ok());
        cmd.order_init.trigger_instrument_id = None;
        assert!(prepare_submit(&cache, &cmd, cmd.trader_id, client, account, &[CtpExchange::Shfe]).is_err());

        let OrderAny::Limit(limit) = &mut order else { unreachable!() };
        limit.prepend_events([OrderEventAny::Initialized(original)]);
        assert!(native_initialization(&order).is_err());
        Ok(())
    }

    #[test]
    fn netting_flat_pending_orders_cannot_cross_zero() -> Result<()> {
        let mut pending = command();
        pending.order_init.tags = None;
        let mut cache = Cache::default();
        cache.set_strategy_oms_type(pending.strategy_id, OmsType::Netting);
        cache.add_order(
            OrderAny::from_events(vec![OrderEventAny::Initialized(pending.order_init.clone())])?,
            None, pending.client_id, false,
        )?;
        cache.mark_orders_dispatched([pending.client_order_id]);
        let mut next = pending.clone();
        next.client_order_id = ClientOrderId::from("O-NEXT");
        next.order_init.client_order_id = next.client_order_id;
        let account = AccountId::from("CTP-TEST");
        cache.add_order(
            OrderAny::from_events(vec![OrderEventAny::Initialized(next.order_init.clone())])?,
            None, next.client_id, false,
        )?;
        assert_eq!(logical_intent(&cache, &next, account)?, (None, false));
        next.order_init.order_side = OrderSide::Sell;
        assert!(logical_intent(&cache, &next, account).is_err());
        Ok(())
    }

    #[test]
    fn independent_order_list_preserves_members_and_aggregate_close_capacity() -> Result<()> {
        use nautilus_model::{enums::ContingencyType, orders::OrderList};

        let template = command();
        let trader = template.trader_id;
        let strategy = template.strategy_id;
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let first = contract();
        let mut second = parse_future(CtpInstrument {
            instrument_id: "jd2701", exchange_id: "DCE", product_id: "jd",
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, 0.into(), 0.into())?;
        crate::common::parse::CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(2),
            min_market_order_volume: Some(1), max_market_order_volume: Some(1),
        }.apply_to(&mut second)?;
        let second: InstrumentAny = second.into();
        let list_id = OrderListId::from("L-1");
        let position_id = PositionId::from("P-1");
        let position = Position::new(&first, OrderFilled::new(
            trader, strategy, first.id(), ClientOrderId::from("O-EXISTING"),
            VenueOrderId::from("V-EXISTING"), account, TradeId::from("T-EXISTING"),
            OrderSide::Buy, OrderType::Limit, Quantity::from(2), Price::from("3100"),
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(),
            0.into(), 0.into(), false, Some(position_id), None, None, None,
        ));
        let make_init = |name: &str, id: InstrumentId, quantity: u64, reduce_only: bool| {
            let mut init = template.order_init.clone();
            init.client_order_id = ClientOrderId::from(name);
            init.event_id = UUID4::new();
            init.instrument_id = id;
            init.order_list_id = Some(list_id);
            init.quantity = Quantity::from(quantity);
            init.reduce_only = reduce_only;
            init.order_side = if reduce_only { OrderSide::Sell } else { OrderSide::Buy };
            init.tags = None;
            init
        };
        let make_list = |inits: Vec<OrderInitialized>, target: Option<PositionId>| -> Result<_> {
            let mut cache = Cache::default();
            cache.add_instrument(first.clone())?;
            cache.add_instrument(second.clone())?;
            cache.add_position_without_order(&position, OmsType::Hedging)?;
            for init in &inits {
                cache.add_order(OrderAny::from_events(vec![OrderEventAny::Initialized(init.clone())])?,
                    target, Some(client), false)?;
            }
            let list = OrderList::new(list_id, inits[0].instrument_id, strategy,
                inits.iter().map(|init| init.client_order_id).collect(), 0.into());
            let cmd = SubmitOrderList::new(trader, Some(client), strategy, list, inits,
                None, target, None, UUID4::new(), 0.into(), None, None);
            Ok((cache, cmd))
        };
        let markets = [CtpExchange::Shfe, CtpExchange::Dce];
        let prepare_list = |cache: &Cache, cmd: &SubmitOrderList| {
            prepare_order_list(cache, cmd, trader, client, account, &markets)
        };
        let mut market = make_init("O-MARKET", second.id(), 1, false);
        market.order_type = OrderType::Market;
        market.price = None;
        market.time_in_force = TimeInForce::Ioc;
        let (cache, mut mixed) = make_list(vec![make_init("O-LIMIT", first.id(), 1, false), market], None)?;
        let members = prepare_list(&cache, &mixed)?;
        assert_eq!(members[0].intent.instrument_id, first.id());
        assert_eq!(members[1].intent.instrument_id, second.id());
        assert_eq!(members[1].intent.order_type, OrderType::Market);
        assert_eq!(members[1].intent.client_order_id, ClientOrderId::from("O-MARKET"));
        mixed.position_id = Some(position_id);
        assert!(prepare_list(&cache, &mixed).is_err());

        let close = |quantity| make_list(vec![make_init("O-CLOSE-1", first.id(), 1, true),
            make_init("O-CLOSE-2", first.id(), quantity, true)], Some(position_id));
        let (cache, cmd) = close(1)?;
        assert_eq!(prepare_list(&cache, &cmd)?.len(), 2);
        let (cache, cmd) = close(2)?;
        let error = prepare_list(&cache, &cmd).err().context("Oversized close list was accepted")?;
        assert!(error.to_string().contains("exceeds logical close availability"));

        let mut linked = make_init("O-LINKED", first.id(), 1, false);
        linked.contingency_type = Some(ContingencyType::Oco);
        linked.linked_order_ids = Some(vec![ClientOrderId::from("O-OTHER")]);
        let mut other = make_init("O-OTHER", first.id(), 1, false);
        other.contingency_type = Some(ContingencyType::Oco);
        other.linked_order_ids = Some(vec![ClientOrderId::from("O-LINKED")]);
        let (cache, cmd) = make_list(vec![linked, other], None)?;
        assert!(prepare_list(&cache, &cmd).is_err());
        Ok(())
    }

    #[test]
    fn local_attempt_budget_protects_first_cancels_from_other_retries() {
        let mut attempts = CommandAttempts::default();
        let cmd = command();
        let owner = cmd.client_order_id;
        let cancel = CancelCorrelation {
            client_order_id: owner, strategy_id: cmd.strategy_id, instrument_id: cmd.instrument_id,
            venue: VenueOrderId::from("42"), command_id: UUID4::new(),
        };
        for _ in 0..MAX_LOCAL_ATTEMPTS / 2 {
            assert!(attempts.local_submit_capacity());
            attempts.charge(CommandKind::Insert(owner), false);
        }
        assert!(!attempts.local_submit_capacity());
        assert!(!attempts.local_cancel_capacity(false));
        attempts.charge(CommandKind::LocalCancel(cancel), true);
        assert!(!attempts.local_cancel_capacity(false));
        // A terminal order which never needed a cancel releases its slot.
        attempts.release_local_cancel_reservation();
        assert!(attempts.local_cancel_capacity(false));
        attempts.charge(CommandKind::LocalCancel(cancel), false);
        assert!(!attempts.local_cancel_capacity(false));
        // Remaining first cancels are still covered at the exact limit.
        for _ in 0..(MAX_LOCAL_ATTEMPTS / 2 - 2) {
            assert!(attempts.local_cancel_capacity(true));
            attempts.charge(CommandKind::LocalCancel(cancel), true);
        }
        assert_eq!(attempts.local_count, MAX_LOCAL_ATTEMPTS);
        assert_eq!(attempts.reserved_local_cancels, 0);
        assert!(!attempts.local_cancel_capacity(true));
        assert!(!attempts.local_cancel_capacity(false));
        assert!(attempts.report_capacity());
    }

    #[test]
    #[ignore = "opt-in Release M5 local path benchmark"]
    fn benchmark_m5_submit_prepare() -> Result<()> {
        use super::super::tests::{M5Samples, m5_measure, m5_samples};
        let cmd = command();
        let trader = cmd.trader_id;
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let instrument = contract();
        let id = instrument.id();
        let at = UnixNanos::default();
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        let order = OrderAny::Limit(LimitOrder::new(
            trader, cmd.strategy_id, id, cmd.client_order_id, OrderSide::Buy,
            Quantity::from(1), Price::from("3100"), TimeInForce::Day, None,
            false, false, false, None, None, None, None, None, None, None,
            None, None, None, cmd.order_init.tags.clone(), UUID4::new(), at,
        ));
        cache.add_order(order, None, Some(client), false)?;
        cache.build_index();
        let prepare = || prepare_submit(&cache, &cmd, trader, client, account, &[CtpExchange::Shfe]);
        for _ in 0..1024 { std::hint::black_box(prepare()?); }
        let mut timings = M5Samples::with_capacity(20_000);
        for _ in 0..20_000 {
            let prepared = m5_measure(&mut timings, prepare)?;
            assert_eq!(prepared.intent.quantity, 1);
        }
        m5_samples("submit_prepare_open", 1, &mut timings);
        Ok(())
    }

    #[test]
    fn configured_markets_share_the_same_intent_contract() {
        for (market, raw, product) in [
            (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
            (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
            (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let mut future = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: market.as_str(), product_id: product,
                product_class: "1", delivery_year: 2027, delivery_month: 1,
                open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, UnixNanos::default(), UnixNanos::default()).unwrap();
            // Synthetic identical type bounds do not prove either the
            // opening or closing minimum. This is structural preparation,
            // not evidence that a one-lot order is accepted by a market.
            crate::common::parse::CtpOrderQuantityLimits {
                min_limit_order_volume: Some(5), max_limit_order_volume: Some(100),
                min_market_order_volume: Some(5), max_market_order_volume: Some(100),
            }.apply_to(&mut future).unwrap();
            assert_eq!(future.min_quantity, Some(Quantity::from(1)));
            assert_eq!(future.max_quantity, None);
            let definition: InstrumentAny = future.into();
            let id = match &definition {
                InstrumentAny::FuturesContract(future) => future.id,
                _ => unreachable!(),
            };
            let dated = matches!(market, CtpExchange::Shfe | CtpExchange::Ine);
            for (tag, closing, expected) in [
                (Some("OPEN"), false, Some(Some(Offset::Open))),
                (Some("CLOSE"), true, (!dated).then_some(Some(Offset::Close))),
                (Some("CLOSE_TODAY"), true, dated.then_some(Some(Offset::CloseToday))),
                (Some("CLOSE_YESTERDAY"), true, dated.then_some(Some(Offset::CloseYesterday))),
                (None, false, Some(Some(Offset::Open))),
                (None, true, Some((!dated).then_some(Offset::Close))),
            ] {
                for side in [OrderSide::Buy, OrderSide::Sell] {
                    let mut cmd = command();
                    cmd.instrument_id = id;
                    cmd.order_init.instrument_id = id;
                    cmd.order_init.order_side = side;
                    cmd.order_init.tags = tag.map(|tag| vec![format!("ctp.offset={tag}").as_str().into()]);
                    cmd.order_init.reduce_only = closing;
                    cmd.position_id = closing.then(|| PositionId::new_checked("P-1").unwrap());
                    let actual = SubmitIntent::from_command(&cmd, cmd.trader_id,
                        ClientId::from("CTP"), &[market], &definition);
                    assert_eq!(actual.as_ref().ok().map(|intent| intent.offset), expected,
                        "{market:?}/{tag:?}/{side:?}: {actual:?}");
                    assert!(SubmitIntent::from_command(&cmd, cmd.trader_id,
                        ClientId::from("CTP"), &[], &definition).is_err());
                }
            }
        }
    }

    #[test]
    fn proven_generic_bounds_constrain_new_commands_not_retained_order_facts() {
        let mut definition = contract();
        let InstrumentAny::FuturesContract(future) = &mut definition else { unreachable!() };
        crate::common::parse::CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(5),
            min_market_order_volume: Some(1), max_market_order_volume: Some(100),
        }.apply_to(future).unwrap();
        // Explicit generic host constraints, unlike the SDK metadata,
        // are asserted to apply to both opening and closing.
        future.min_quantity = Some(Quantity::from(2));
        future.max_quantity = Some(Quantity::from(5));
        let mut cmd = command();
        let prepare = |cmd: &SubmitOrder| SubmitIntent::from_command(
            cmd, cmd.trader_id, ClientId::from("CTP"), &[CtpExchange::Shfe], &definition);
        assert!(prepare(&cmd).is_err());
        assert!(SubmitIntent::from_initialization(&cmd.order_init, None,
            &[CtpExchange::Shfe], &definition, false).is_ok());
        for (qty, valid) in [(2, true), (5, true), (6, false)] {
            cmd.order_init.quantity = Quantity::from(qty as u64);
            assert_eq!(prepare(&cmd).is_ok(), valid);
        }
        cmd.order_init.reduce_only = true;
        cmd.order_init.tags = Some(vec!["ctp.offset=CLOSE_TODAY".into()]);
        cmd.position_id = Some(PositionId::new_checked("P-1").unwrap());
        assert!(prepare(&cmd).is_err(), "Proven generic bound also applies to close orders");
    }

    #[rstest]
    #[case::open("OPEN", false, false, true)]
    #[case::close_today("CLOSE_TODAY", true, true, true)]
    #[case::close_yesterday("CLOSE_YESTERDAY", true, true, true)]
    #[case::ambiguous("CLOSE", true, true, false)]
    #[case::open_reduce("OPEN", true, false, false)]
    #[case::close_not_reduce("CLOSE_TODAY", false, true, false)]
    #[case::close_unassigned("CLOSE_TODAY", true, false, false)]
    #[case::open_position("OPEN", false, true, true)]
    fn explicit_offset_and_position_contract(
        #[case] offset: &str, #[case] reduce: bool, #[case] position: bool, #[case] valid: bool,
    ) {
        for side in [OrderSide::Buy, OrderSide::Sell] {
            let mut cmd = command();
            cmd.order_init.order_side = side;
            cmd.order_init.tags = Some(vec![format!("ctp.offset={offset}").as_str().into()]);
            cmd.order_init.reduce_only = reduce;
            cmd.position_id = position.then(|| PositionId::new_checked("P-1").unwrap());
            let result = prepare(&cmd);
            assert_eq!(result.is_ok(), valid, "{result:?}");
            if let Ok(intent) = result { assert_eq!(intent.side, side); }
        }
    }

    #[test]
    fn untagged_orders_preserve_standard_intent_and_oms_boundary() -> Result<()> {
        let mut cmd = command();
        cmd.order_init.tags = None;
        assert_eq!(prepare(&cmd)?.offset, Some(Offset::Open));
        cmd.order_init.tags = Some(vec!["strategy-signal".into()]);
        assert_eq!(prepare(&cmd)?.offset, Some(Offset::Open));
        cmd.position_id = Some(PositionId::from("P-1"));
        assert_eq!(prepare(&cmd)?.offset, Some(Offset::Open));
        cmd.order_init.reduce_only = true;
        let automatic = prepare(&cmd)?;
        assert_eq!(automatic.offset, None, "dated close is allocated only at native admission");
        assert!(automatic.native_order(Offset::CloseToday).is_ok());
        assert!(automatic.native_order(Offset::CloseYesterday).is_ok());
        assert!(automatic.native_order(Offset::Open).is_err());
        assert!(automatic.native_order(Offset::Close).is_err());
        cmd.position_id = None;
        assert!(prepare(&cmd).is_err(), "a reduce-only order cannot open");

        let mut cache = Cache::default();
        let strategy = cmd.strategy_id;
        assert_eq!(command_oms(&cache, strategy)?, OmsType::Hedging);
        cache.set_strategy_oms_type(strategy, OmsType::Netting);
        assert_eq!(command_oms(&cache, strategy)?, OmsType::Netting);
        cache.set_strategy_oms_type(strategy, OmsType::Hedging);
        assert_eq!(command_oms(&cache, strategy)?, OmsType::Hedging);
        Ok(())
    }

    #[rstest]
    #[case::day(TimeInForce::Day, 1)]
    #[case::ioc(TimeInForce::Ioc, 1)]
    #[case::fok(TimeInForce::Fok, 2)]
    fn recover_untagged_open_after_fill(#[case] tif: TimeInForce, #[case] filled: i32) -> Result<()> {
        let instrument = contract();
        let cmd = command();
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let venue = VenueOrderId::from("V-OPEN");
        let position_id = PositionId::from("P-OPEN");
        let at = UnixNanos::default();
        let mut order = OrderAny::Limit(LimitOrder::new(
            cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
            OrderSide::Buy, Quantity::from(2), Price::from("3100"), tif,
            None, false, false, false, None, None, None, None, None, None,
            None, None, None, None, None, UUID4::new(), at,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
            account, UUID4::new(), at, at, None,
        )))?;
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
            venue, account, UUID4::new(), at, at, false, None,
        )))?;
        let fill = OrderFilled::new(
            cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id, venue,
            account, TradeId::from("T-OPEN"), OrderSide::Buy, OrderType::Limit,
            Quantity::from(filled as u64), Price::from("3100"), Currency::CNY(),
            LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
            Some(position_id), Some(Money::from(if filled == 1 { "2 CNY" } else { "4 CNY" })), None, None,
        );
        order.apply(OrderEventAny::Filled(fill.clone()))?;
        let position = Position::new(&instrument, fill);
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        cache.add_order(order, Some(position_id), Some(client), false)?;
        cache.add_position(&position, OmsType::Hedging)?;
        cache.build_index();
        let recovered = SubmitIntent::from_recovered_order(
            &cache, cmd.client_order_id, cmd.trader_id, client, account, &[CtpExchange::Shfe], None,
        )?;
        assert_eq!(recovered.offset, Some(Offset::Open));
        assert_eq!(recovered.quantity, 2);
        assert_eq!(recovered.time_in_force, tif);
        assert_eq!(recovered.position_id, None);
        assert!(SubmitIntent::from_recovered_order(
            &cache, cmd.client_order_id, cmd.trader_id, client, AccountId::from("CTP-OTHER"),
            &[CtpExchange::Shfe], None,
        ).is_err());
        Ok(())
    }

    #[rstest]
    #[case::duplicate("duplicate")]
    #[case::unsupported_tag("tag")]
    #[case::wrong_client("client")]
    #[case::wrong_strategy("strategy")]
    #[case::wrong_route("route")]
    #[case::fraction("fraction")]
    #[case::overflow("overflow")]
    #[case::off_tick("price")]
    #[case::gtc("gtc")]
    #[case::post_only("post")]
    #[case::market("market")]
    fn unsupported_command_is_not_an_intent(#[case] mutation: &str) {
        let mut cmd = command();
        match mutation {
            "duplicate" => cmd.order_init.tags.as_mut().unwrap().push("ctp.offset=OPEN".into()),
            "tag" => cmd.order_init.tags.as_mut().unwrap().push("ctp.hedge=HEDGE".into()),
            "client" => cmd.client_id = Some(ClientId::from("OTHER")),
            "strategy" => cmd.strategy_id = StrategyId::from("OTHER-001"),
            "route" => return assert!(SubmitIntent::from_command(&cmd, cmd.trader_id, ClientId::from("CTP"),
                &[CtpExchange::Dce], &contract()).is_err()),
            "fraction" => cmd.order_init.quantity = Quantity::from("1.5"),
            "overflow" => cmd.order_init.quantity = Quantity::from(i32::MAX as u64 + 1),
            "price" => cmd.order_init.price = Some(Price::from("3100.5")),
            "gtc" => cmd.order_init.time_in_force = TimeInForce::Gtc,
            "post" => cmd.order_init.post_only = true,
            "market" => cmd.order_init.order_type = OrderType::Market,
            _ => unreachable!(),
        }
        assert!(prepare(&cmd).is_err());
    }

    pub(in crate::execution) fn market_contract(exchange: CtpExchange) -> InstrumentAny {
        let (raw, product) = match exchange {
            CtpExchange::Dce => ("m2701", "m"),
            CtpExchange::Czce => ("MA701", "MA"),
            CtpExchange::Shfe => ("rb2701", "rb"),
            CtpExchange::Ine => ("sc2701", "sc"),
            CtpExchange::Cffex => ("IF2701", "IF"),
            CtpExchange::Gfex => ("si2701", "si"),
        };
        parse_future(CtpInstrument {
            instrument_id: raw, exchange_id: exchange.as_str(), product_id: product,
            product_class: "1", delivery_year: 2027, delivery_month: 1, open_date: "20260102",
            expire_date: "20270115", volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default()).unwrap().into()
    }

    #[test]
    fn actual_core_market_initialization_survives_intent_and_recovery() -> Result<()> {
        use nautilus_model::orders::MarketOrder;
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let cmd = command();
        let at = UnixNanos::default();
        for (exchange, tif) in [(CtpExchange::Dce, TimeInForce::Ioc),
            (CtpExchange::Dce, TimeInForce::Fok), (CtpExchange::Czce, TimeInForce::Ioc),
            (CtpExchange::Gfex, TimeInForce::Ioc), (CtpExchange::Gfex, TimeInForce::Fok)] {
            let instrument = market_contract(exchange);
            let mut order = OrderAny::Market(MarketOrder::new(
                cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                OrderSide::Buy, Quantity::from(2), tif, UUID4::new(), at, false, false,
                None, None, None, None, None, None, None, None,
            ));
            let events = order.events();
            let Some(OrderEventAny::Initialized(init)) = events.first().copied() else { panic!("missing init"); };
            let intent = SubmitIntent::from_initialization(init, None, &[exchange], &instrument, true)?;
            assert_eq!(intent.order_type, OrderType::Market);
            assert_eq!(intent.time_in_force, tif);
            assert_eq!(intent.native_order(Offset::Open)?.price, None);
            let mut bad = init.clone();
            bad.price = Some(Price::from("3100"));
            assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
            bad.price = None;
            bad.time_in_force = TimeInForce::Day;
            assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
            bad.time_in_force = tif;
            bad.reduce_only = true;
            let position = PositionId::from("P-MARKET");
            let close = SubmitIntent::from_initialization(&bad, Some(position), &[exchange], &instrument, true)?;
            assert_eq!(close.native_order(Offset::Close)?.price, None);
            assert!(close.native_order(Offset::Open).is_err());
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                account, UUID4::new(), at, at, None,
            )))?;
            let mut cache = Cache::default();
            cache.add_instrument(instrument)?;
            cache.add_order(order, None, Some(client), false)?;
            cache.build_index();
            let recovered = SubmitIntent::from_recovered_order(
                &cache, cmd.client_order_id, cmd.trader_id, client, account, &[exchange], None,
            )?;
            assert_eq!(recovered, intent);
        }
        Ok(())
    }

    #[test]
    fn cffex_depth_market_retains_explicit_core_tag_during_replay() -> Result<()> {
        use nautilus_model::orders::MarketOrder;
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let cmd = command();
        let at = UnixNanos::default();
        let exchange = CtpExchange::Cffex;
        for (tag, depth) in [("ctp.market_depth=1", MarketDepth::One), ("ctp.market_depth=5", MarketDepth::Five)] {
            for side in [OrderSide::Buy, OrderSide::Sell] {
                let instrument = market_contract(exchange);
                let mut order = OrderAny::Market(MarketOrder::new(
                    cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                    side, Quantity::from(2), TimeInForce::Ioc, UUID4::new(), at, false, false,
                    None, None, None, None, None, None, None, Some(vec![tag.into()]),
                ));
                let events = order.events();
                let Some(OrderEventAny::Initialized(init)) = events.first().copied() else { panic!("missing init"); };
                let intent = SubmitIntent::from_initialization(init, None, &[exchange], &instrument, true)?;
                assert_eq!(intent.market_depth, Some(depth));
                let native = intent.native_order(Offset::Open)?;
                assert_eq!(native.market_depth, Some(depth));
                assert_eq!(native.price, None);
                assert_eq!(native.time_in_force, TimeInForce::Ioc);
                let mut bad = init.clone();
                for tags in [vec![], vec!["ctp.market_depth=0"], vec!["ctp.market_depth=2"],
                    vec!["ctp.market_depth=05"], vec![tag, tag], vec![tag, "ctp.protection_price=3100"]] {
                    bad.tags = Some(tags.into_iter().map(Into::into).collect());
                    assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                }
                bad = init.clone();
                for tif in [TimeInForce::Day, TimeInForce::Gtc, TimeInForce::Fok] {
                    bad.time_in_force = tif;
                    assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                }
                bad = init.clone();
                bad.price = Some(Price::from("3100"));
                assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                bad.order_type = OrderType::Limit;
                assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                bad = init.clone();
                bad.reduce_only = true;
                let close = SubmitIntent::from_initialization(&bad, Some(PositionId::from("P-DEPTH")), &[exchange], &instrument, true)?;
                assert_eq!(close.native_order(Offset::Close)?.market_depth, Some(depth));
                assert!(close.native_order(Offset::Open).is_err());
                for other in [CtpExchange::Shfe, CtpExchange::Ine, CtpExchange::Dce, CtpExchange::Czce, CtpExchange::Gfex] {
                    let other_instrument = market_contract(other);
                    bad = init.clone();
                    bad.instrument_id = other_instrument.id();
                    assert!(SubmitIntent::from_initialization(&bad, None, &[other], &other_instrument, true).is_err());
                }
                order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                    cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                    account, UUID4::new(), at, at, None,
                )))?;
                let venue = VenueOrderId::from("V-DEPTH");
                order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                    cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                    venue, account, UUID4::new(), at, at, false, None,
                )))?;
                let replayed = OrderAny::from_events(order.events().into_iter().cloned().collect())?;
                let mut cache = Cache::default();
                cache.add_instrument(instrument)?;
                cache.add_order(replayed, None, Some(client), false)?;
                cache.build_index();
                assert_eq!(SubmitIntent::from_recovered_order(
                    &cache, cmd.client_order_id, cmd.trader_id, client, account, &[exchange], None,
                )?, intent);
            }
        }
        Ok(())
    }

    #[test]
    fn protected_market_requires_explicit_persisted_price_and_no_native_fallback() -> Result<()> {
        use nautilus_model::{events::OrderUpdated, orders::MarketOrder};
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let cmd = command();
        let at = UnixNanos::default();
        let protection = Price::from("3100");
        for exchange in [CtpExchange::Shfe, CtpExchange::Ine] {
            for tif in [TimeInForce::Ioc, TimeInForce::Fok] {
                for side in [OrderSide::Buy, OrderSide::Sell] {
                    let instrument = market_contract(exchange);
                    let mut order = OrderAny::Market(MarketOrder::new(
                        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                        side, Quantity::from(2), tif, UUID4::new(), at, false, false,
                        None, None, None, None, None, None, None,
                        Some(vec!["ctp.protection_price=3100".into()]),
                    ));
                    let events = order.events();
                    let Some(OrderEventAny::Initialized(init)) = events.first().copied() else { panic!("missing init"); };
                    assert_eq!(init.price, None);
                    assert_eq!(order.price(), None);
                    let intent = SubmitIntent::from_initialization(init, None, &[exchange], &instrument, true)?;
                    assert_eq!(intent.protection_price, Some(protection));
                    assert_eq!(intent.price, None);
                    assert_eq!(intent.order_type, OrderType::Market);
                    assert!(intent.native_order(Offset::Open).is_err());
                    let mut close_init = init.clone();
                    close_init.reduce_only = true;
                    let close = SubmitIntent::from_initialization(
                        &close_init, Some(PositionId::from("P-PROTECTED")), &[exchange], &instrument, true,
                    )?;
                    assert_eq!(close.protection_price, Some(protection));
                    assert!(close.native_order(Offset::CloseToday).is_err());
                    assert!(close.native_order(Offset::CloseYesterday).is_err());
                    let mut bad = init.clone();
                    for tags in [
                        vec![],
                        vec!["ctp.protection_price=0"],
                        vec!["ctp.protection_price=-1"],
                        vec!["ctp.protection_price=3100.5"],
                        vec!["ctp.protection_price=1e3"],
                        vec!["ctp.protection_price=3100", "ctp.protection_price=3100"],
                        vec!["ctp.protection_price=3100", "ctp.unknown=1"],
                    ] {
                        bad.tags = Some(tags.into_iter().map(Into::into).collect());
                        assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                    }
                    bad.tags = init.tags.clone();
                    bad.time_in_force = TimeInForce::Day;
                    assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                    bad.time_in_force = tif;
                    bad.price = Some(protection);
                    assert!(SubmitIntent::from_initialization(&bad, None, &[exchange], &instrument, true).is_err());
                    // The standard model does not retain Market initialization.price as protection.
                    assert_eq!(MarketOrder::try_from(bad)?.price(), None);
                    order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                        account, UUID4::new(), at, at, None,
                    )))?;
                    let mut submitted = Cache::default();
                    submitted.add_instrument(instrument.clone())?;
                    submitted.add_order(order.clone(), None, Some(client), false)?;
                    submitted.build_index();
                    assert_eq!(SubmitIntent::from_recovered_order(
                        &submitted, cmd.client_order_id, cmd.trader_id, client, account, &[exchange], None,
                    )?, intent);
                    let venue = VenueOrderId::from("V-PROTECTED");
                    order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                        venue, account, UUID4::new(), at, at, false, None,
                    )))?;
                    let update = |price| OrderEventAny::Updated(OrderUpdated::new(
                        cmd.trader_id, cmd.strategy_id, instrument.id(), cmd.client_order_id,
                        Quantity::from(2), UUID4::new(), at, at, false, Some(venue), Some(account),
                        None, None, Some(price), false, None,
                    ));
                    order.apply(update(protection))?;
                    assert_eq!(order.price(), Some(protection));
                    let replayed = OrderAny::from_events(order.events().into_iter().cloned().collect())?;
                    let mut cache = Cache::default();
                    cache.add_instrument(instrument.clone())?;
                    cache.add_order(replayed, None, Some(client), false)?;
                    cache.build_index();
                    assert_eq!(SubmitIntent::from_recovered_order(
                        &cache, cmd.client_order_id, cmd.trader_id, client, account, &[exchange], None,
                    )?, intent);
                    // A later contradictory price cannot replace the original tag,
                    // even if another update changes it back afterwards.
                    order.apply(update(Price::from("3099")))?;
                    order.apply(update(protection))?;
                    let mut conflicting = Cache::default();
                    conflicting.add_instrument(instrument)?;
                    conflicting.add_order(order, None, Some(client), false)?;
                    conflicting.build_index();
                    assert!(SubmitIntent::from_recovered_order(
                        &conflicting, cmd.client_order_id, cmd.trader_id, client, account, &[exchange], None,
                    ).is_err());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn protection_tag_is_not_a_limit_price_or_other_market_extension() {
        let cmd = command();
        for exchange in [CtpExchange::Shfe, CtpExchange::Ine, CtpExchange::Dce,
            CtpExchange::Czce, CtpExchange::Cffex, CtpExchange::Gfex] {
            let instrument = market_contract(exchange);
            let mut init = cmd.order_init.clone();
            init.instrument_id = instrument.id();
            init.tags = Some(vec!["ctp.protection_price=3100".into()]);
            init.time_in_force = TimeInForce::Ioc;
            assert!(SubmitIntent::from_initialization(&init, None, &[exchange], &instrument, true).is_err());
            init.order_type = OrderType::Market;
            init.price = None;
            assert_eq!(SubmitIntent::from_initialization(&init, None, &[exchange], &instrument, true).is_ok(),
                matches!(exchange, CtpExchange::Shfe | CtpExchange::Ine));
        }
    }

    #[test]
    fn standard_limit_time_in_force_survives_intent_and_native_terms() {
        for tif in [TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok] {
            let mut cmd = command();
            cmd.order_init.time_in_force = tif;
            let intent = prepare(&cmd).unwrap();
            assert_eq!(intent.time_in_force, tif);
            assert_eq!(intent.native_order(Offset::Open).unwrap().time_in_force, tif);
            cmd.order_init.reduce_only = true;
            cmd.order_init.order_side = OrderSide::Sell;
            cmd.order_init.tags = None;
            cmd.position_id = Some(PositionId::from("P-CLOSE"));
            let intent = prepare(&cmd).unwrap();
            assert_eq!(intent.native_order(Offset::CloseToday).unwrap().time_in_force, tif);
        }
    }

    #[test]
    fn unsent_denial_attempts_all_members_after_delivery_error() {
        let mut attempted = Vec::new();
        let result = attempt_all([1, 2, 3], |id| {
            attempted.push(id);
            if id != 2 { anyhow::bail!("delivery {id} failed"); }
            Ok(())
        });
        assert_eq!(attempted, [1, 2, 3]);
        assert_eq!(result.unwrap_err().to_string(), "delivery 1 failed");
    }

    #[test]
    fn cancel_collection_preserves_core_scope_and_member_identity() -> Result<()> {
        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        let initiator = StrategyId::from("S-001");
        let at = native_facts::event_time("20261201", "09:00:00")?;
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        for (name, system, strategy, side, owner, route) in [
            ("O-A", "42", initiator, OrderSide::Buy, account, client),
            ("O-B", "43", StrategyId::from("S-002"), OrderSide::Buy, account, client),
            ("O-C", "44", initiator, OrderSide::Sell, account, client),
            ("O-D", "45", initiator, OrderSide::Buy, account, ClientId::from("OTHER")),
            ("O-E", "46", initiator, OrderSide::Buy, AccountId::from("CTP-OTHER"), client),
        ] {
            let order_id = ClientOrderId::from(name);
            let venue = native_facts::order_id(id, "20261201", system)?;
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, strategy, id, order_id, side, Quantity::from(1),
                Price::from("3100"), TimeInForce::Day, None, false, false, false,
                None, None, None, None, None, None, None, None, None, None,
                None, UUID4::new(), at,
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, id, order_id, owner, UUID4::new(), at, at, None,
            )))?;
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, id, order_id, venue, owner, UUID4::new(), at, at, false, None,
            )))?;
            cache.add_order(order, None, Some(route), false)?;
        }
        cache.build_index();
        let parent = CancelAllOrders::new(trader, Some(client), initiator, id,
            Some(OrderSide::Buy), UUID4::new(), at, None, None, None);
        let targets = prepare_cancel_all(&cache, &parent, trader, client, account)?;
        assert_eq!(targets.iter().map(|c| c.client_order_id.as_str()).collect::<Vec<_>>(),
            vec!["O-A", "O-B"]);
        assert_eq!(targets[1].strategy_id, StrategyId::from("S-002"));
        assert_ne!(targets[0].command_id, targets[1].command_id);
        for target in &targets {
            assert_eq!(target.correlation_id, Some(parent.command_id));
            assert_eq!(target.causation_id, Some(parent.command_id));
            assert!(target.venue_order_id.is_some());
        }
        let make_batch = |cancels| BatchCancelOrders::new(trader, Some(client), initiator, id,
            cancels, UUID4::new(), at, None, None, None);
        let mut missing_venue = targets[0].clone();
        missing_venue.venue_order_id = None;
        let (planned, invalid) = prepare_cancel_batch(&cache, make_batch(vec![
            missing_venue, targets[1].clone()]), trader, client, account);
        assert!(invalid.is_none());
        assert_eq!(planned[0], targets[0]);
        assert_eq!(planned[1], targets[1]);
        let (planned, invalid) = prepare_cancel_batch(&cache, make_batch(vec![
            targets[0].clone(), targets[0].clone(), targets[1].clone()]), trader, client, account);
        assert!(invalid.unwrap().to_string().contains("duplicate"));
        assert_eq!(planned, targets); // only unique, identity-proven denial targets
        let mut wrong = targets[1].clone();
        wrong.venue_order_id = targets[0].venue_order_id;
        let (planned, invalid) = prepare_cancel_batch(&cache, make_batch(vec![
            targets[0].clone(), wrong]), trader, client, account);
        assert!(invalid.is_some());
        assert_eq!(planned, vec![targets[0].clone()]);
        let params = nautilus_core::Params::new([("unsupported".to_owned(), serde_json::json!(true))].into());
        let mut parameterized = targets[0].clone();
        parameterized.params = Some(params.clone());
        let (planned, invalid) = prepare_cancel_batch(&cache, make_batch(vec![
            parameterized.clone(), targets[1].clone()]), trader, client, account);
        assert!(invalid.unwrap().to_string().contains("parameters"));
        assert_eq!(planned, vec![parameterized, targets[1].clone()]);
        let mut parent = make_batch(targets.clone());
        parent.params = Some(params);
        let (planned, invalid) = prepare_cancel_batch(&cache, parent, trader, client, account);
        assert!(invalid.unwrap().to_string().contains("parameters"));
        assert_eq!(planned, targets);
        Ok(())
    }

    #[test]
    fn prior_unknown_commission_survives_when_only_core_position_history_is_retained() {
        let instrument = contract();
        let account = AccountId::from("CTP-TEST");
        let other = AccountId::from("CTP-OTHER");
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone()).unwrap();
        let make_position = |account: AccountId, id: &str, commission| Position::new(&instrument, OrderFilled::new(
            TraderId::from("TESTER-001"), StrategyId::from("CTP-001"), instrument.id(),
            ClientOrderId::from(id), VenueOrderId::from(id), account, TradeId::from(id),
            OrderSide::Buy, OrderType::Limit, Quantity::from(1), Price::from("3100"),
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(), 0.into(), 0.into(),
            false, Some(PositionId::from(id)), commission, None, None,
        ));
        cache.add_position_without_order(&make_position(other, "P-OTHER", None), OmsType::Hedging).unwrap();
        cache.add_position_without_order(&make_position(account, "P-KNOWN", Some(Money::from("2 CNY"))), OmsType::Hedging).unwrap();
        assert!(!retained_unknown_commission(&cache, account));
        assert!(retained_unknown_commission(&cache, other));
        cache.add_position_without_order(&make_position(account, "P-UNKNOWN", None), OmsType::Hedging).unwrap();
        assert!(retained_unknown_commission(&cache, account));
    }

    #[test]
    fn hedging_reduce_only_requires_core_association_when_command_omits_position() -> Result<()> {
        let mut cmd = command();
        cmd.order_init.order_side = OrderSide::Sell;
        cmd.order_init.reduce_only = true;
        cmd.order_init.tags = None;
        let trader = cmd.trader_id;
        let strategy = cmd.strategy_id;
        let account = AccountId::from("CTP-TEST");
        let client = cmd.client_id.unwrap();
        let instrument = contract();
        let position_id = PositionId::from("P-IMPLICIT");
        let make_position = |id: PositionId, account: AccountId, side: OrderSide| Position::new(&instrument,
            OrderFilled::new(trader, strategy, instrument.id(), ClientOrderId::from(id.as_str()),
                VenueOrderId::from(id.as_str()), account, TradeId::from(id.as_str()), side, OrderType::Limit,
                Quantity::from(2), Price::from("3100"), Currency::CNY(), LiquiditySide::NoLiquiditySide,
                UUID4::new(), 0.into(), 0.into(), false, Some(id), Some(Money::from("2 CNY")), None, None));
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        cache.add_order(OrderAny::from_events(vec![OrderEventAny::Initialized(cmd.order_init.clone())])?,
            None, Some(client), false)?;
        assert!(prepare_submit(&cache, &cmd, trader, client, account, &[CtpExchange::Shfe]).is_err());
        let position = make_position(position_id, account, OrderSide::Buy);
        cache.add_position_without_order(&position, OmsType::Hedging)?;
        cache.add_position_without_order(&make_position(PositionId::from("P-OTHER"), AccountId::from("CTP-OTHER"), OrderSide::Buy), OmsType::Hedging)?;
        cache.add_position_without_order(&make_position(PositionId::from("P-SHORT"), account, OrderSide::Sell), OmsType::Hedging)?;
        let error = prepare_submit(&cache, &cmd, trader, client, account, &[CtpExchange::Shfe])
            .err().context("Unassociated Hedge ReduceOnly must be denied")?;
        assert!(error.to_string().contains("CTP Hedging reduce-only requires an existing Core order-position association"));
        assert!(cache.position_id(&cmd.client_order_id).is_none());
        // This association is owned by Core, just as on an explicit submission.
        cache.add_position_id(&position_id, &instrument.id().venue, &cmd.client_order_id, &strategy)?;
        cache.add_position_without_order(&make_position(PositionId::from("P-AMBIGUOUS"), account, OrderSide::Buy), OmsType::Hedging)?;
        let prepared = prepare_submit(&cache, &cmd, trader, client, account, &[CtpExchange::Shfe])?;
        assert_eq!(prepared.intent.position_id, Some(position_id));
        cache.mark_orders_dispatched([cmd.client_order_id]);
        assert_eq!(logical_close_available(&cache, &position, None)?, Decimal::ONE);
        let mut next = cmd.clone();
        next.client_order_id = ClientOrderId::from("O-IMPLICIT-NEXT");
        next.order_init.client_order_id = next.client_order_id;
        next.order_init.event_id = UUID4::new();
        cache.add_order(OrderAny::from_events(vec![OrderEventAny::Initialized(next.order_init.clone())])?,
            None, Some(client), false)?;
        let error = prepare_submit(&cache, &next, trader, client, account, &[CtpExchange::Shfe]).err().context("Ambiguous target must be denied")?;
        assert!(error.to_string().contains("CTP Hedging reduce-only requires an existing Core order-position association"));
        assert!(cache.position_id(&next.client_order_id).is_none());
        Ok(())
    }

    #[test]
    fn logical_close_uses_core_handoff_and_live_orders_without_shadow_reservations() {
        let instrument = contract();
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        let position_id = PositionId::from("P-1");
        let position = Position::new(&instrument, OrderFilled::new(
            trader, strategy, instrument.id(), ClientOrderId::from("O-OPEN"),
            VenueOrderId::from("V-OPEN"), account, TradeId::from("T-OPEN"),
            OrderSide::Buy, OrderType::Limit, Quantity::from(2), Price::from("3100"),
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(),
            0.into(), 0.into(), false, Some(position_id), None, None, None,
        ));
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone()).unwrap();
        cache.add_position_without_order(&position, OmsType::Hedging).unwrap();

        let mut close_cmd = command();
        close_cmd.order_init.order_side = OrderSide::Sell;
        close_cmd.order_init.reduce_only = true;
        close_cmd.order_init.tags = Some(vec!["ctp.offset=CLOSE_TODAY".into()]);
        close_cmd.position_id = Some(position_id);
        let mut intent = prepare(&close_cmd).unwrap();
        validate_logical_position_scope(&position, &intent, account).unwrap();
        assert!(validate_logical_position_scope(&position, &intent, AccountId::from("CTP-OTHER")).is_err());
        intent.strategy_id = StrategyId::from("OTHER-001");
        assert!(validate_logical_position_scope(&position, &intent, account).is_err());
        intent.strategy_id = strategy;
        intent.side = OrderSide::Buy;
        assert!(validate_logical_position_scope(&position, &intent, account).is_err());
        intent.offset = Some(Offset::Open);
        validate_logical_position_scope(&position, &intent, account).unwrap();
        intent.side = OrderSide::Sell;
        assert!(validate_logical_position_scope(&position, &intent, account).is_err());

        let make_order = |name: &str, quantity: u64| {
            OrderAny::Limit(LimitOrder::new(
                trader, strategy, instrument.id(), ClientOrderId::from(name),
                OrderSide::Sell, Quantity::from(quantity), Price::from("3100"),
                TimeInForce::Day, None, false, true, false,
                None, None, None, None, None, None, None, None, None, None, None,
                UUID4::new(), 0.into(),
            ))
        };
        let first = ClientOrderId::from("O-CLOSE-1");
        let second = ClientOrderId::from("O-CLOSE-2");
        cache.add_order(make_order(first.as_str(), 1), Some(position_id), Some(client), false).unwrap();
        cache.add_order(make_order(second.as_str(), 2), Some(position_id), Some(client), false).unwrap();
        // The read-only public planner uses the very same Core commitments.
        use crate::close::{CloseAvailability, CloseBucket, CloseInventory, ClosePosition,
            ClosePriority, plan_position_close};
        use nautilus_model::data::CustomData;
        let plan = |cache: &Cache, lots, priority| plan_position_close(
            cache, position_id, Quantity::from(lots), priority);
        assert!(plan(&cache, 2u64, Some(ClosePriority::TodayFirst)).is_err());
        let bucket = CloseBucket { quantity: Quantity::from(1), reserved: Quantity::from(0) };
        let view = CloseAvailability { account_id: account, instrument_id: instrument.id(),
            trading_day: "20261201".into(), inventory: Some(vec![CloseInventory {
                instrument_id: instrument.id(), side: PositionSide::Long,
                position: ClosePosition::Dated { today: bucket, yesterday: bucket },
            }]), ts_event: 0.into(), ts_init: 0.into() };
        let data_type = CloseAvailability::data_type(account, instrument.id());
        cache.add_custom_data(CustomData::new(std::sync::Arc::new(view.clone()), data_type.clone()));
        assert_eq!(plan(&cache, 2, Some(ClosePriority::TodayFirst)).unwrap(),
            vec![(Offset::CloseToday, Quantity::from(1)), (Offset::CloseYesterday, Quantity::from(1))]);
        assert_eq!(plan(&cache, 2, Some(ClosePriority::YesterdayFirst)).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(1)), (Offset::CloseToday, Quantity::from(1))]);
        assert!(plan(&cache, 2, None).is_err());
        assert!(plan(&cache, 1, None).is_err());
        assert!(plan(&cache, 2, Some(ClosePriority::TodayOnly)).is_err());

        // Merely initialized orders have not been handed to the adapter.
        assert_eq!(logical_close_available(&cache, &position, Some(second)).unwrap(), Decimal::from(2));
        cache.mark_orders_dispatched([first]);
        assert_eq!(logical_close_available(&cache, &position, Some(second)).unwrap(), Decimal::ONE);
        assert!(plan(&cache, 2, Some(ClosePriority::TodayFirst)).is_err());
        assert_eq!(plan(&cache, 1, Some(ClosePriority::YesterdayFirst)).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(1))]);
        // Exclude the request being examined, but include prior handoffs.
        assert_eq!(logical_close_available(&cache, &position, Some(first)).unwrap(), Decimal::from(2));
        cache.clear_order_dispatch(&first);
        let mut accepted = make_order(first.as_str(), 1);
        accepted.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, instrument.id(), first, account, UUID4::new(), 0.into(), 0.into(), None,
        ))).unwrap();
        accepted.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, instrument.id(), first, VenueOrderId::from("V-CLOSE"),
            account, UUID4::new(), 0.into(), 0.into(), false, None,
        ))).unwrap();
        cache.add_order(accepted.clone(), Some(position_id), Some(client), true).unwrap();
        assert_eq!(logical_close_available(&cache, &position, Some(second)).unwrap(), Decimal::ONE);
        accepted.apply(OrderEventAny::Canceled(OrderCanceled::new(
            trader, strategy, instrument.id(), first, UUID4::new(), 0.into(), 0.into(), false,
            Some(VenueOrderId::from("V-CLOSE")), Some(account), None, None,
        ))).unwrap();
        cache.add_order(accepted, Some(position_id), Some(client), true).unwrap();
        assert_eq!(logical_close_available(&cache, &position, Some(second)).unwrap(), Decimal::from(2));
        cache.mark_orders_dispatched([second]);
        assert_eq!(logical_close_available(&cache, &position, None).unwrap(), Decimal::ZERO);
        assert!(plan(&cache, 1, Some(ClosePriority::TodayFirst)).is_err());
        cache.clear_order_dispatch(&second);
        let mut unique = view.clone();
        unique.inventory.as_mut().unwrap()[0].position = ClosePosition::Dated {
            today: bucket, yesterday: CloseBucket { quantity: Quantity::from(1), reserved: Quantity::from(1) },
        };
        cache.add_custom_data(CustomData::new(std::sync::Arc::new(unique), data_type.clone()));
        assert_eq!(plan(&cache, 1, None).unwrap(), vec![(Offset::CloseToday, Quantity::from(1))]);
        // Even a correctly keyed observation cannot lie about its payload scope.
        let mut wrong = view.clone();
        wrong.account_id = AccountId::from("CTP-OTHER");
        cache.add_custom_data(CustomData::new(std::sync::Arc::new(wrong), data_type.clone()));
        assert!(plan(&cache, 1, Some(ClosePriority::TodayFirst)).is_err());
        let mut unknown = view;
        unknown.inventory = None;
        cache.add_custom_data(CustomData::new(std::sync::Arc::new(unknown), data_type));
        assert!(plan(&cache, 1, Some(ClosePriority::TodayFirst)).is_err());
        cache.mark_orders_dispatched([second]);
        let third = ClientOrderId::from("O-CLOSE-3");
        assert_eq!(logical_close_available(&cache, &position, Some(third)).unwrap(), Decimal::ZERO);
    }
}
