//! Standard command/event translation. The offline admission profile is not
//! public configuration, and normal factories cannot enable it.
//! Core owns Order/Position state; retain native attribution and emitted facts only.

use std::{collections::HashMap, sync::Arc};
use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, messages::{DataEvent, execution::{CancelOrder, SubmitOrder, SubmitOrderList}}, sender::EventSender};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter, failure::CommandFailure};
use nautilus_model::{
    data::Data,
    enums::{LiquiditySide, OrderSide, OrderStatus, PositionSide},
    events::{OrderAccepted, OrderCancelDenied, OrderCancelRejected, OrderCanceled, OrderDenied,
        OrderEventAny, OrderFilled, OrderRejected, OrderSubmitted},
    identifiers::{AccountId, ClientId, ClientOrderId, OrderListId, TradeId, TraderId, VenueOrderId},
    instruments::{Instrument, InstrumentAny}, orders::Order,
    position::Position,
    types::{Currency, Money, Quantity},
};
use rust_decimal::Decimal;
use crate::{close::{CloseAvailability, CloseBucket, CloseInventory}, common::enums::CtpExchange, ctp_api::{
    CommandAttempt, CtpOrderSide, InvestorRow, NativeLimitOrder, Offset, OrderSnapshot,
    RateFacts, ReplyEvidence, TradeSnapshot, TraderPrivateEvent, TraderSession,
}};
use super::{intent::SubmitIntent, reconciliation::{self, checked_price, event_time, order_id, order_report}};

// R1 bounds, not production capacity or eviction policies.
const MAX_ORDERS: usize = 4096;
const MAX_HELD_TRADES: usize = 256;
const MAX_TRADES_PER_ORDER: usize = 4096;

#[derive(Clone)]
pub(super) struct DispatchProfile {
    // Independent fixture oracle; no estimates or default zero.
    fees: HashMap<(VenueOrderId, TradeId), Money>,
    // Only the isolated local SDK fixture attests constant effective rates.
    use_observed_rates: bool,
}

impl DispatchProfile {
    #[cfg(all(test, unix))]
    pub(super) fn offline(fees: HashMap<(VenueOrderId, TradeId), Money>, use_observed_rates: bool) -> Self {
        Self { fees, use_observed_rates }
    }
}

pub(super) struct PreparedOrder {
    pub context: OrderContext,
    native: NativeLimitOrder,
    instrument: InstrumentAny,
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
    let instrument = reconciliation::contract(cache, command.instrument_id)?;
    let intent = SubmitIntent::from_list_member(command, trader, client, exchanges, instrument, list_id)?;
    let order = cache.order(&command.client_order_id).context("Missing Core order")?;
    let context = OrderContext::from(&*order);
    ensure!(order.trader_id() == trader && order.account_id().is_none_or(|id| id == account)
        && cache.client_id(&command.client_order_id) == Some(&client)
        && !order.strategy_id().is_external()
        && order.venue_order_id().is_none()
        && cache.venue_order_id(&command.client_order_id).is_none()
        && !cache.is_order_dispatched(&command.client_order_id)
        && order.order_list_id() == list_id
        && order.filled_qty().as_decimal() == Decimal::ZERO
        && order.position_id().is_none_or(|id| Some(id) == command.position_id)
        && cache.position_id(&command.client_order_id).copied() == command.position_id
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
    if let Some(id) = intent.position_id {
        let position = cache.position(&id).context("Missing logical close position")?;
        ensure!(matches!(intent.offset, Offset::CloseToday | Offset::CloseYesterday)
            && position.account_id == account && position.trader_id == trader
            && position.strategy_id == intent.strategy_id
            && position.instrument_id == intent.instrument_id
            && matches!((position.side, intent.side),
                (PositionSide::Long, OrderSide::Sell) | (PositionSide::Short, OrderSide::Buy)),
            "CTP isolated close conflicts with logical position");
        ensure!(logical_close_available(cache, &position, intent.client_order_id)?
            >= context.quantity.as_decimal(), "CTP insufficient logical close availability");
    }
    Ok(PreparedOrder {
        context,
        native: NativeLimitOrder {
            instrument: intent.instrument_id,
            side: match intent.side { OrderSide::Buy => CtpOrderSide::Buy, OrderSide::Sell => CtpOrderSide::Sell },
            offset: intent.offset, quantity: intent.quantity, price: intent.limit_price.as_decimal(),
        },
        instrument: instrument.clone(),
    })
}

/// Prepare only independent close legs of one standard Core OrderList.
pub(super) fn prepare_close_list(
    cache: &Cache, command: &SubmitOrderList, trader: TraderId, client: ClientId,
    account: AccountId, exchanges: &[CtpExchange],
) -> Result<Vec<PreparedOrder>> {
    command.order_list.validate()?;
    let position_id = command.position_id.context("CTP close list requires a logical position")?;
    ensure!(command.trader_id == trader && command.client_id.is_none_or(|id| id == client)
        && command.exec_algorithm_id.is_none() && command.params.is_none()
        && command.order_list.strategy_id == command.strategy_id
        && command.order_list.instrument_id == command.instrument_id
        && command.order_inits.len() == command.order_list.client_order_ids.len()
        && command.order_inits.len() <= 2,
        "Unsupported CTP close order list");
    let position = cache.position(&position_id).context("Missing logical close position")?;
    let mut total = Decimal::ZERO;
    let mut prepared = Vec::with_capacity(command.order_inits.len());
    for (id, init) in command.order_list.client_order_ids.iter().zip(&command.order_inits) {
        ensure!(*id == init.client_order_id && init.instrument_id == command.instrument_id
            && init.strategy_id == command.strategy_id && init.reduce_only,
            "CTP close list member scope mismatch");
        // Reuse the actual Core initialization and identity, not a new order.
        let member = SubmitOrder::new(
            command.trader_id, command.client_id, command.strategy_id, command.instrument_id,
            *id, init.clone(), None, Some(position_id), None,
            command.command_id, command.ts_init, command.correlation_id,
        );
        let leg = prepare_member(cache, &member, trader, client, account, exchanges,
            Some(command.order_list.id))?;
        ensure!(matches!(leg.native.offset, Offset::CloseToday | Offset::CloseYesterday)
            && prepared.iter().all(|other: &PreparedOrder| other.native.offset != leg.native.offset),
            "CTP close list requires distinct explicit close buckets");
        total = total.checked_add(leg.context.quantity.as_decimal())
            .context("CTP close list quantity overflow")?;
        prepared.push(leg);
    }
    // All legs share one logical position. Check their aggregate before
    // handing any member to the worker; per-leg checks alone are insufficient.
    let available = logical_close_available(cache, &position, prepared[0].context.identity.client_order_id)?;
    ensure!(total <= available, "CTP close list exceeds logical close availability");
    Ok(prepared)
}

/// Logical position quantity is owned by Core. Deduct only other orders
/// already handed to execution or with a live/inflight Core status. The
/// engine marks its dispatch index after a successful synchronous handoff,
/// closing the gap before the first Submitted event without another ledger.
fn logical_close_available(cache: &Cache, position: &Position,
    excluding: ClientOrderId) -> Result<Decimal> {
    ensure!(position.is_open(), "CTP close requires an open logical position");
    let mut available = position.quantity.as_decimal();
    for order in cache.orders_for_position(&position.id) {
        let id = order.client_order_id();
        if id == excluding || order.is_closed()
            || !(cache.is_order_dispatched(&id) || order.is_open() || order.is_inflight()) {
            continue;
        }
        ensure!(order.instrument_id() == position.instrument_id
            && order.trader_id() == position.trader_id
            && order.strategy_id() == position.strategy_id
            && order.account_id().is_none_or(|account| account == position.account_id)
            && order.position_id().is_none_or(|id| id == position.id),
            "CTP logical close order scope mismatch");
        let reduces = matches!((position.side, order.order_side()),
            (PositionSide::Long, OrderSide::Sell) | (PositionSide::Short, OrderSide::Buy));
        if !reduces {
            ensure!(!order.is_reduce_only(), "CTP linked reduce-only order has incompatible direction");
            continue;
        }
        ensure!(order.is_reduce_only(), "CTP linked opposing order is not reduce-only");
        available = available.checked_sub(order.leaves_qty().as_decimal())
            .context("CTP logical close quantity overflow")?;
    }
    ensure!(available >= Decimal::ZERO, "CTP logical close commitments exceed position quantity");
    Ok(available)
}

pub(super) fn validate_cancel(cache: &Cache, cmd: &CancelOrder, trader: TraderId,
    client: ClientId, account: AccountId) -> Result<()> {
    let order = cache.order(&cmd.client_order_id).context("Missing Core cancellation order")?;
    ensure!(cmd.trader_id == trader && cmd.client_id.is_none_or(|id| id == client)
        && order.trader_id() == trader && order.account_id() == Some(account)
        && cache.client_id(&cmd.client_order_id) == Some(&client)
        && order.strategy_id() == cmd.strategy_id && order.instrument_id() == cmd.instrument_id
        && cmd.venue_order_id.is_none_or(|id| order.venue_order_id() == Some(id)),
        "CTP cancellation identity mismatch");
    Ok(())
}

fn now() -> UnixNanos { get_atomic_clock_realtime().get_time_ns() }

pub(super) fn deny_submit(emitter: &ExecutionEventEmitter, context: &OrderContext, reason: &str) -> Result<()> {
    let i = context.identity;
    let at = now();
    emitter.try_send_order_event(OrderEventAny::Denied(OrderDenied::new(
        emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
        reason.into(), UUID4::new(), at, at,
    )))
}

pub(super) fn deny_cancel(emitter: &ExecutionEventEmitter, cmd: &CancelOrder, reason: &str) -> Result<()> {
    let at = now();
    let mut event = OrderCancelDenied::new(emitter.trader_id(), cmd.strategy_id, cmd.instrument_id,
        cmd.client_order_id, reason.into(), UUID4::new(), at, at, cmd.venue_order_id, Some(emitter.account_id()));
    event.causation_id = Some(cmd.command_id);
    emitter.try_send_order_event(OrderEventAny::CancelDenied(event))
}

pub(super) struct Dispatch {
    emitter: ExecutionEventEmitter,
    profile: DispatchProfile,
    rate_facts: Option<RateFacts>,
    baseline_day: Option<String>,
    data_sender: EventSender<DataEvent>,
    // Last delivered projection only, for change suppression. Never consulted
    // for admission or used as a second inventory source.
    last_availability: Option<CloseAvailability>,
    orders: HashMap<ClientOrderId, Tracked>,
    // A trade may arrive before its order. Wait for the exact venue identity,
    // not merely OrderRef (which has no session identity in a trade row).
    held: HashMap<VenueOrderId, Vec<(UnixNanos, Arc<InvestorRow<TradeSnapshot>>)>>,
}

struct Tracked {
    context: OrderContext,
    offset: Offset,
    native_quantity: i32,
    instrument: InstrumentAny,
    insert: CommandAttempt,
    cancel: Option<(UUID4, CommandAttempt)>,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    trades: HashMap<TradeId, Arc<InvestorRow<TradeSnapshot>>>,
    canceled: Option<(i32, UnixNanos)>,
    cancel_emitted: bool,
    rejected: bool,
    cancel_rejected: bool,
    fee_unknown: bool,
}

impl Dispatch {
    pub(super) fn new(emitter: ExecutionEventEmitter, profile: DispatchProfile, rate_facts: Option<RateFacts>,
        data_sender: EventSender<DataEvent>) -> Self {
        Self { emitter, profile, rate_facts, baseline_day: None, data_sender, last_availability: None,
            orders: HashMap::new(), held: HashMap::new() }
    }

    pub(super) fn ready(&self) -> bool { self.baseline_day.is_some() }

    pub(super) fn mark_ready(&mut self, day: &str) -> Result<()> {
        self.baseline_day = Some(day.to_owned());
        self.publish_availability()
    }

    pub(super) fn invalidate_availability(&mut self) -> Result<()> {
        self.baseline_day = None;
        self.publish_availability()
    }

    fn publish_availability(&mut self) -> Result<()> {
        let (day, inventory) = if let Some(day) = self.baseline_day.as_deref() {
            // A trade awaiting its authoritative association invalidates the
            // projection until it is covered. Do not publish guessed buckets.
            let inventory = if self.held.is_empty() {
                let mut instruments: Vec<_> = self.orders.values().map(|order| order.instrument.id()).collect();
                instruments.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
                instruments.dedup();
                let projected = (|| -> Result<Vec<CloseInventory>> {
                    let mut rows = Vec::with_capacity(instruments.len() * 2);
                    for instrument_id in instruments {
                        for (side, close_side) in [(PositionSide::Long, CtpOrderSide::Sell),
                            (PositionSide::Short, CtpOrderSide::Buy)] {
                            rows.push(CloseInventory {
                                instrument_id, side,
                                today: self.native_close_bucket(instrument_id, day, close_side, Offset::CloseToday)?,
                                yesterday: self.native_close_bucket(instrument_id, day, close_side, Offset::CloseYesterday)?,
                            });
                        }
                    }
                    Ok(rows)
                })();
                match projected {
                    Ok(rows) => Some(rows),
                    Err(error) => {
                        log::warn!("CTP close availability unknown: {error:#}");
                        None
                    }
                }
            } else { None };
            (day.to_owned(), inventory)
        } else if let Some(prior) = &self.last_availability {
            (prior.trading_day.clone(), None)
        } else {
            return Ok(());
        };
        if self.last_availability.as_ref().is_some_and(|prior|
            prior.trading_day == day && prior.inventory == inventory) {
            return Ok(());
        }
        let at = now();
        let observation = CloseAvailability {
            account_id: self.emitter.account_id(), trading_day: day, inventory,
            ts_event: at, ts_init: at,
        };
        // DataEngine caches the account-scoped CustomData before publication;
        // no direct cache writes, MD subscription, or independent channel.
        self.data_sender.send(DataEvent::Data(Data::Custom(observation.clone().into_custom_data())))?;
        self.last_availability = Some(observation);
        Ok(())
    }

    /// Isolated R2 scope: the startup gate proves empty inventory and the
    /// session has not crossed a trading day. Reuse retained native trades
    /// and native command/terminal facts; do not construct a second OMS.
    /// Nonempty startup, external orders and rollover remain unsupported.
    fn native_close_bucket(&self, instrument: nautilus_model::identifiers::InstrumentId, day: &str,
        side: CtpOrderSide, offset: Offset) -> Result<CloseBucket> {
        ensure!(matches!(offset, Offset::CloseToday | Offset::CloseYesterday)
            && self.baseline_day.as_deref() == Some(day)
            && self.held.is_empty(), "CTP physical inventory is not covered");
        let mut held_qty = 0_i64;
        let mut reserved = 0_i64;
        for order in self.orders.values().filter(|order| order.instrument.id() == instrument) {
            ensure!(order.insert.trading_day() == day, "CTP physical inventory requires a new trading-day baseline");
            // Open buys create long-today; open sells create short-today.
            // A closing sell consumes long; a closing buy consumes short.
            for trade in order.trades.values() {
                let row = trade.trade();
                ensure!(row.trading_day == day && row.quantity > 0,
                    "CTP physical inventory trade outside baseline");
                let delta = match (row.side, row.offset) {
                    (Some(open_side), Some(Offset::Open))
                        if open_side != side && offset == Offset::CloseToday => i64::from(row.quantity),
                    (Some(close_side), Some(close_offset))
                        if close_side == side && close_offset == offset => -i64::from(row.quantity),
                    _ => 0,
                };
                held_qty = held_qty.checked_add(delta).context("CTP physical quantity overflow")?;
            }
            let close_side = match order.context.identity.order_side {
                OrderSide::Buy => CtpOrderSide::Buy,
                OrderSide::Sell => CtpOrderSide::Sell,
            };
            if order.offset != offset || close_side != side || order.rejected {
                continue;
            }
            // Q-F for active/unknown, C-F for a native canceled order.
            // F is actual retained native trade quantity, not Core filled_qty.
            let covered = order.published_qty();
            let commitment = order.canceled.map_or(i64::from(order.native_quantity), |(traded, _)| i64::from(traded));
            let remaining = commitment.checked_sub(covered).context("CTP physical commitment overflow")?;
            ensure!(remaining >= 0, "CTP physical commitment conflicts with native fills");
            reserved = reserved.checked_add(remaining).context("CTP physical reservation overflow")?;
        }
        let available = held_qty.checked_sub(reserved).context("CTP physical availability overflow")?;
        ensure!(held_qty >= 0 && available >= 0, "CTP physical close commitments exceed inventory");
        Ok(CloseBucket {
            quantity: Quantity::from_decimal_dp(Decimal::from(held_qty), 0)?,
            reserved: Quantity::from_decimal_dp(Decimal::from(reserved), 0)?,
        })
    }

    pub(super) fn submit(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        self.submit_inner(session, prepared)?;
        self.publish_availability()
    }

    fn submit_inner(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        let PreparedOrder { context, native, instrument } = prepared;
        let i = context.identity;
        // Core normally prevents duplicate dispatch. A duplicate here must
        // never emit a Denied event against the already-dispatched order.
        ensure!(!self.orders.contains_key(&i.client_order_id), "CTP duplicate dispatch of an existing order");
        if !self.ready() || self.baseline_day.as_deref() != Some(session.login_trading_day()?)
            || !self.held.is_empty() || self.orders.len() >= MAX_ORDERS {
            return deny_submit(&self.emitter, &context, "CTP native association unavailable");
        }
        let offset = native.offset;
        if offset != Offset::Open {
            match self.native_close_bucket(instrument.id(), session.login_trading_day()?, native.side, offset)
                .and_then(|bucket| bucket.available()) {
                Ok(available) if available.as_decimal() >= Decimal::from(native.quantity) => {}
                Ok(_) => return deny_submit(&self.emitter, &context, "CTP insufficient physical close availability"),
                Err(error) => return deny_submit(&self.emitter, &context, &error.to_string()),
            }
        }
        if offset == Offset::Open && self.orders.values().any(|order| order.fee_unknown) {
            return deny_submit(&self.emitter, &context, "CTP prior commission unknown");
        }
        if self.profile.use_observed_rates && offset == Offset::Open {
            let applicable = self.rate_facts.as_ref().context("Missing CTP rate observations")
                .and_then(|rates| rates.estimate_commission(native.instrument,
                    session.login_trading_day()?,
                    offset, native.price, instrument.multiplier().as_decimal(), native.quantity as u32));
            if applicable.is_err() {
                return deny_submit(&self.emitter, &context, "CTP opening commission rate unavailable");
            }
        }
        let native_quantity = native.quantity;
        let raw_symbol = instrument.raw_symbol();
        let result = session.dispatch_insert(native, raw_symbol.as_str(), |insert| {
            let at = now();
            self.emitter.try_send_order_event(OrderEventAny::Submitted(OrderSubmitted::new(
                self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                self.emitter.account_id(), UUID4::new(), at, at,
            )))?;
            self.orders.insert(i.client_order_id, Tracked {
                context, offset, native_quantity, instrument, insert, cancel: None, venue: None,
                trades: HashMap::new(), canceled: None, cancel_emitted: false, rejected: false,
                cancel_rejected: false, fee_unknown: false,
            });
            Ok(())
        });
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                let failure = CommandFailure::ambiguous(format!("CTP immediate insert result {code}"));
                log::warn!("CTP order {} unresolved: {failure:?}", i.client_order_id);
                Ok(())
            }
            Err(error) => {
                // Only preparation or pre-send publication can fail here.
                let CommandFailure::NotSent(reason) = CommandFailure::not_sent(error.to_string()) else { unreachable!() };
                deny_submit(&self.emitter, &context, &reason)
            }
        }
    }

    pub(super) fn cancel(&mut self, session: &mut TraderSession, cmd: CancelOrder) -> Result<()> {
        let result = (|| -> Result<i32> {
            ensure!(self.ready(), "CTP execution not ready");
            let order = self.orders.get_mut(&cmd.client_order_id).context("Missing native order association")?;
            ensure!(order.context.identity.strategy_id == cmd.strategy_id
                && order.context.identity.instrument_id == cmd.instrument_id
                && !order.rejected && order.canceled.is_none()
                && order.published_qty() < i64::from(order.native_quantity)
                && order.cancel.is_none(),
                "CTP order cannot accept a cancellation");
            let (venue, observation) = order.venue.as_ref().context("Missing native venue identity")?;
            ensure!(cmd.venue_order_id.is_none_or(|id| id == *venue), "CTP cancellation venue mismatch");
            let raw_symbol = order.instrument.raw_symbol();
            session.dispatch_cancel(observation, cmd.instrument_id, raw_symbol.as_str(), |attempt| {
                order.cancel = Some((cmd.command_id, attempt));
            })
        })();
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                log::warn!("CTP cancel {} unresolved: {:?}", cmd.command_id,
                    CommandFailure::ambiguous(format!("CTP immediate cancel result {code}")));
                Ok(())
            }
            Err(error) => deny_cancel(&self.emitter, &cmd, &error.to_string()),
        }
    }

    pub(super) fn observe(&mut self, event: TraderPrivateEvent) -> Result<()> {
        self.observe_inner(event)?;
        self.publish_availability()
    }

    fn observe_inner(&mut self, event: TraderPrivateEvent) -> Result<()> {
        ensure!(self.ready(), "CTP private event before isolated startup");
        match event {
            TraderPrivateEvent::Command(at, reply) => {
                let request = reply.payload_id().context("CTP command reply lacks identity")?;
                for order in self.orders.values_mut() {
                    if order.insert.id() == request {
                        if let ReplyEvidence::ReportedError(code) = order.insert.verify(&reply)? {
                            ensure!(order.venue.is_none() && self.held.is_empty(), "CTP rejection conflicts with venue evidence");
                            order.reject(&self.emitter, at, &format!("CTP insert error {code}"))?;
                        }
                        return Ok(());
                    }
                    if let Some((command_id, attempt)) = &order.cancel
                        && attempt.id() == request
                    {
                        if let ReplyEvidence::ReportedError(code) = attempt.verify(&reply)?
                            && order.canceled.is_none()
                            && order.published_qty() < i64::from(order.native_quantity)
                            && !order.cancel_rejected
                        {
                            let i = order.context.identity;
                            let mut event = OrderCancelRejected::new(self.emitter.trader_id(), i.strategy_id,
                                i.instrument_id, i.client_order_id, format!("CTP action error {code}").as_str().into(),
                                UUID4::new(), at, now(), false, order.venue.as_ref().map(|(id, _)| *id), Some(self.emitter.account_id()));
                            event.causation_id = Some(*command_id);
                            self.emitter.try_send_order_event(OrderEventAny::CancelRejected(event))?;
                            order.cancel_rejected = true;
                        }
                        return Ok(());
                    }
                }
                anyhow::bail!("CTP command reply has no registered request");
            }
            TraderPrivateEvent::Order(at, observation) => {
                let row = observation.order();
                let id = self.orders.iter().find_map(|(id, order)| {
                    (order.insert.local() == &row.local && order.insert.trading_day() == row.trading_day).then_some(*id)
                }).context("CTP private order has no registered native identity")?;
                let tracked = self.orders.get(&id).context("Missing associated order")?;
                ensure!(reconciliation::matches_native(&tracked.instrument, &row.instrument, &row.exchange)?,
                    "CTP private order native instrument mismatch");
                let instrument = tracked.instrument.id();
                let venue = if row.system_id.is_empty() { None } else { Some(order_id(instrument, &row.trading_day, &row.system_id)?) };
                if let Some(venue) = venue {
                    ensure!(!self.orders.iter().any(|(other, order)| *other != id
                        && order.venue.as_ref().is_some_and(|(v, _)| *v == venue)),
                        "CTP venue identity is already bound to another order");
                }
                let order = self.orders.get_mut(&id).expect("registered order");
                let i = order.context.identity;
                ensure!(instrument == i.instrument_id && row.is_speculative_limit_day
                    && row.side.map(reconciliation::nautilus_side) == Some(i.order_side)
                    && row.offset == Some(order.offset) && row.quantity == order.native_quantity
                    && row.price == order.context.price.map(|p| p.as_decimal()),
                    "CTP order facts conflict with associated Core context");
                let Some(venue) = venue else {
                    if row.order_status == b'5' as i8 && row.order_submit_status == b'4' as i8 && row.traded == 0 {
                        ensure!(order.venue.is_none() && self.held.is_empty(), "CTP rejection conflicts with venue evidence");
                        order.reject(&self.emitter, at, "CTP native order rejected")?;
                    }
                    return Ok(());
                };
                ensure!(!order.rejected, "CTP order acceptance conflicts with rejection");
                let report = order_report(row, self.emitter.account_id(), at, &order.instrument)?;
                if let Some((bound, _)) = &order.venue {
                    ensure!(*bound == venue, "CTP order venue identity changed");
                } else {
                    self.emitter.try_send_order_event(OrderEventAny::Accepted(OrderAccepted::new(
                        self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                        venue, self.emitter.account_id(), UUID4::new(), report.ts_accepted, now(), false,
                    )))?;
                    order.venue = Some((venue, Arc::clone(&observation)));
                }
                if report.order_status == OrderStatus::Canceled {
                    let fact = (row.traded, report.ts_last);
                    ensure!(order.canceled.is_none_or(|prior| prior == fact), "Conflicting CTP cancel facts");
                    order.canceled = Some(fact);
                }
                if let Some(held) = self.held.remove(&venue) {
                    for (received, trade) in held {
                        order.fill(&self.emitter, &self.profile, self.rate_facts.as_ref(), received, trade)?;
                    }
                }
                order.publish_cancel(&self.emitter)?;
            }
            TraderPrivateEvent::Trade(at, observation) => {
                let row = observation.trade();
                let mut matched = None;
                for order in self.orders.values() {
                    if reconciliation::matches_native(&order.instrument, &row.instrument, &row.exchange)? {
                        let candidate = order.instrument.id();
                        ensure!(matched.is_none_or(|prior| prior == candidate),
                            "Ambiguous native CTP trade instrument");
                        matched = Some(candidate);
                    }
                }
                let instrument = matched.context("CTP private trade has no known instrument definition")?;
                let venue = order_id(instrument, &row.trading_day, &row.system_id)?;
                if let Some(order) = self.orders.values_mut().find(|order|
                    order.venue.as_ref().is_some_and(|(id, _)| *id == venue)) {
                    order.fill(&self.emitter, &self.profile, self.rate_facts.as_ref(), at, observation)?;
                    order.publish_cancel(&self.emitter)?;
                } else {
                    ensure!(self.held.values().map(Vec::len).sum::<usize>() < MAX_HELD_TRADES,
                        "CTP unassociated trade capacity exceeded");
                    self.held.entry(venue).or_default().push((at, observation));
                }
            }
        }
        Ok(())
    }
}

impl Tracked {
    fn reject(&mut self, emitter: &ExecutionEventEmitter, at: UnixNanos, reason: &str) -> Result<()> {
        if !self.rejected {
            let CommandFailure::VenueRejected(reason) = CommandFailure::venue_rejected(reason) else { unreachable!() };
            let i = self.context.identity;
            emitter.try_send_order_event(OrderEventAny::Rejected(OrderRejected::new(
                emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, emitter.account_id(),
                reason.as_str().into(), UUID4::new(), at, now(), false, false,
            )))?;
            self.rejected = true;
        }
        Ok(())
    }

    fn published_qty(&self) -> i64 {
        self.trades.values().map(|trade| i64::from(trade.trade().quantity)).sum()
    }

    fn publish_cancel(&mut self, emitter: &ExecutionEventEmitter) -> Result<()> {
        if let Some((traded, at)) = self.canceled {
            let published = self.published_qty();
            ensure!(published <= i64::from(traded), "CTP cancellation regresses delivered trades");
            if published == i64::from(traded) && !self.cancel_emitted {
                let i = self.context.identity;
                emitter.try_send_order_event(OrderEventAny::Canceled(OrderCanceled::new(
                    emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, UUID4::new(),
                    at, now(), false, self.venue.as_ref().map(|(id, _)| *id), Some(emitter.account_id()), None,
                )))?;
                self.cancel_emitted = true;
            }
        }
        Ok(())
    }

    fn fill(&mut self, emitter: &ExecutionEventEmitter, profile: &DispatchProfile,
        rate_facts: Option<&RateFacts>, received: UnixNanos, trade: Arc<InvestorRow<TradeSnapshot>>) -> Result<()> {
        let row = trade.trade();
        let i = self.context.identity;
        let venue = self.venue.as_ref().context("Missing CTP venue association")?.0;
        let instrument = self.instrument.id();
        ensure!(reconciliation::matches_native(&self.instrument, &row.instrument, &row.exchange)?
            && instrument == i.instrument_id && row.speculative && row.offset == Some(self.offset)
            && row.side.map(reconciliation::nautilus_side) == Some(i.order_side) && row.quantity > 0
            && row.order_ref == self.insert.local().order_ref
            && order_id(instrument, &row.trading_day, &row.system_id)? == venue,
            "CTP trade facts conflict with associated order");
        ensure!(!row.trade_id.is_empty() && row.trade_id.bytes().all(|b| b.is_ascii_graphic() && b != b':'),
            "Invalid CTP TradeID");
        let trade_id = TradeId::new_checked(format!("{instrument}:{}:{}", row.trading_day, row.trade_id))?;
        if let Some(prior) = self.trades.get(&trade_id) {
            ensure!(prior.as_ref() == trade.as_ref(), "Conflicting CTP trade duplicate");
            return Ok(());
        }
        let total = self.published_qty() + i64::from(row.quantity);
        ensure!(self.trades.len() < MAX_TRADES_PER_ORDER && total <= i64::from(self.native_quantity)
            && self.canceled.is_none_or(|(traded, _)| total <= i64::from(traded)),
            "CTP trade capacity or quantity conflict");
        let price = checked_price(row.price, &self.instrument)?;
        let limit = self.context.price.context("Missing limit price")?;
        match i.order_side {
            OrderSide::Buy => ensure!(price <= limit, "CTP buy exceeds limit"),
            OrderSide::Sell => ensure!(price >= limit, "CTP sell below limit"),
        }
        let at = event_time(&row.date, &row.time)?;
        ensure!(at <= received, "CTP trade timestamp exceeds observation");
        // Fee failure is not trade failure. The fixture's independent oracle
        // and its explicitly stable rate observations exercise separate paths.
        let (fee, source, rate_received) = if let Some(fee) = profile.fees.get(&(venue, trade_id))
            .filter(|fee| fee.currency == Currency::CNY() && fee.as_decimal() >= Decimal::ZERO) {
            (Some(*fee), "fixture_oracle", None)
        } else if profile.use_observed_rates {
            match rate_facts.context("Missing CTP rate observations").and_then(|rates| {
                let (amount, observed) = rates.estimate_commission(instrument, &row.trading_day,
                    self.offset, price.as_decimal(), self.instrument.multiplier().as_decimal(),
                    row.quantity as u32)?;
                Ok((Money::from_decimal_exact(amount, Currency::CNY())?, observed))
            }) {
                Ok((fee, observed)) => (Some(fee), "calculated_from_rate", Some(observed)),
                Err(error) => {
                    log::warn!("CTP commission unavailable for {trade_id}: {error:#}");
                    (None, "unknown", None)
                }
            }
        } else {
            (None, "unknown", None)
        };
        if fee.is_none() {
            self.fee_unknown = true;
            log::warn!("CTP trade {trade_id} has unknown commission; new exposure restricted");
        }
        let mut info = vec![
            ("ctp.commission_source", source.to_owned()),
            ("ctp.trading_day", row.trading_day.clone()),
            ("ctp.offset", format!("{:?}", self.offset)),
        ];
        if let Some(observed) = rate_received {
            info.push(("ctp.rate_received_at_ns", observed.to_string()));
        }
        let info = info.into_iter().map(|(key, value)| (key.into(), value.as_str().into())).collect();
        emitter.try_send_order_event(OrderEventAny::Filled(OrderFilled::new(
            emitter.trader_id(), i.strategy_id, instrument, i.client_order_id, venue, emitter.account_id(),
            trade_id, i.order_side, i.order_type, Quantity::from(row.quantity as u64), price,
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(), at, now(), false,
            None, fee, Some(info),
        )))?;
        self.trades.insert(trade_id, trade);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nautilus_model::{
        enums::{OmsType, OrderType, TimeInForce},
        identifiers::{PositionId, StrategyId},
        orders::{LimitOrder, OrderAny},
        types::Price,
    };

    #[test]
    fn logical_close_uses_core_handoff_and_live_orders_without_shadow_reservations() {
        let instrument = crate::execution::intent::tests::contract();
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
            0.into(), 0.into(), false, Some(position_id), None, None,
        ));
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone()).unwrap();
        cache.add_position_without_order(&position, OmsType::Hedging).unwrap();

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
        // Merely initialized orders have not been handed to the adapter.
        assert_eq!(logical_close_available(&cache, &position, second).unwrap(), Decimal::from(2));
        cache.mark_orders_dispatched([first]);
        assert_eq!(logical_close_available(&cache, &position, second).unwrap(), Decimal::ONE);
        // Exclude the request being examined, but include prior handoffs.
        assert_eq!(logical_close_available(&cache, &position, first).unwrap(), Decimal::from(2));
        cache.clear_order_dispatch(&first);
        let mut accepted = make_order(first.as_str(), 1);
        accepted.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, instrument.id(), first, account, UUID4::new(), 0.into(), 0.into(),
        ))).unwrap();
        accepted.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, instrument.id(), first, VenueOrderId::from("V-CLOSE"),
            account, UUID4::new(), 0.into(), 0.into(), false,
        ))).unwrap();
        cache.add_order(accepted.clone(), Some(position_id), Some(client), true).unwrap();
        assert_eq!(logical_close_available(&cache, &position, second).unwrap(), Decimal::ONE);
        accepted.apply(OrderEventAny::Canceled(OrderCanceled::new(
            trader, strategy, instrument.id(), first, UUID4::new(), 0.into(), 0.into(), false,
            Some(VenueOrderId::from("V-CLOSE")), Some(account), None,
        ))).unwrap();
        cache.add_order(accepted, Some(position_id), Some(client), true).unwrap();
        assert_eq!(logical_close_available(&cache, &position, second).unwrap(), Decimal::from(2));
        cache.mark_orders_dispatched([second]);
        let third = ClientOrderId::from("O-CLOSE-3");
        assert_eq!(logical_close_available(&cache, &position, third).unwrap(), Decimal::ZERO);
    }
}
