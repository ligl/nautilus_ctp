//! Local order association and typed delivery on the native Trader worker.
//! Core owns Order/Position state. Only original native selectors and
//! delivery progress remain here; request/physical/rate ownership is separate.

use std::{collections::HashMap, sync::Arc};
use anyhow::{Context, Result, ensure};
use nautilus_common::messages::{ExecutionReport, execution::CancelOrder};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter, failure::CommandFailure};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus},
    events::{OrderAccepted, OrderCanceled, OrderEventAny, OrderFilled, OrderRejected, OrderSubmitted},
    identifiers::{AccountId, ClientOrderId, InstrumentId, Symbol, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::OrderStatusReport,
    types::{Currency, Quantity},
};
use rust_decimal::Decimal;
use crate::{common::enums::split_future_id, ctp_api::{
    CtpOrderSide, InvestorRow, LocalOrderIdentity, Offset, OrderSnapshot,
    CommissionRateObservations, ReplyEvidence, TradeSnapshot, TraderPrivateEvent, TraderSession,
}};
use super::{commission::{self, CommissionObservation}, commands::{CancelCorrelation, CommandKind, PreparedOrder, deny_submit, deny_cancel},
    inventory::{PhysicalAvailability, PhysicalInventory, closing_side}, native_facts::{self, order_id}, reports, routing::{OrderRoute, ExecutionRoutes, TradeCoverage}, worker::TraderWorker};

/// Keep the isolated native command subset independent of broader report
/// representability. A readable order status is not a new send permission.
fn native_order_report(row: &OrderSnapshot, account: AccountId, observed: UnixNanos,
    instrument: &InstrumentAny, canceled: Option<(i32, UnixNanos)>) -> Result<OrderStatusReport> {
    ensure!(row.state.is_some(), "CTP native command status not verified");
    reports::order_report_with_cancel_witness(row, account, observed, instrument, canceled)
}

// Generation witness budget, not a measured production capacity.
// Each admitted order reserves its eventual terminal receipt in advance.
pub(super) const MAX_LOCAL_ORDER_WITNESSES: usize = 4096;
const MAX_HELD_TRADES: usize = 256;
const MAX_TRADES_PER_ORDER: usize = 4096;

fn now() -> UnixNanos { get_atomic_clock_realtime().get_time_ns() }

#[derive(Default)]
pub(super) struct LocalOrders {
    orders: HashMap<ClientOrderId, Tracked>,
    terminal: HashMap<ClientOrderId, TerminalReceipt>,
    // Exact selector aliases survive terminal delivery for late callbacks.
    by_local: HashMap<LocalOrderIdentity, ClientOrderId>,
}

impl LocalOrders {
    fn can_admit(&self) -> bool {
        self.orders.len() + self.terminal.len() < MAX_LOCAL_ORDER_WITNESSES
    }

    pub(super) fn query_cancellation(&self, id: ClientOrderId, row: &OrderSnapshot, observed: UnixNanos)
        -> Result<(Option<(i32, UnixNanos)>, Option<UnixNanos>)> {
        if let Some(order) = self.orders.get(&id) {
            return Ok((order.canceled, order.latest_fill_at));
        }
        let Some(receipt) = self.terminal.get(&id) else { return Ok((None, None)); };
        receipt.verify_order(row, observed)?;
        Ok((receipt.canceled.map(|(_, at)| (row.traded, at)), None))
    }
}

struct Tracked {
    context: OrderContext,
    offset: Offset,
    native_quantity: i32,
    instrument: InstrumentAny,
    // Native identity survives the request that originally created it.
    local: LocalOrderIdentity,
    insert: Option<i32>,
    cancel: Option<i32>,
    first_cancel_reserved: bool,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    // A query can prove a native selector without proving that Core has
    // consumed its report. Subsequent acceptance/cancel status uses the
    // idempotent report route, not a second typed lifecycle transition.
    query_binding: bool,
    acceptance_report_pending: bool,
    cancel_report: Option<OrderStatusReport>,
    // Count only successfully enqueued typed fills for the per-order bound.
    fill_count: usize,
    filled: i64,
    latest_fill_at: Option<UnixNanos>,
    canceled: Option<(i32, UnixNanos)>,
    cancel_emitted: bool,
    rejected: bool,
}

impl TraderWorker {
    pub(super) fn ready(&self) -> bool { self.baseline_day.is_some() }

    pub(super) fn consumes_private(&self, epoch: u64) -> bool {
        self.ready() || (self.physical.is_none() && self.execution_routes.is_active(epoch))
    }

    /// Isolated send admission, independent of restored order ownership.
    /// Native coverage seeds the OrderRef allocator; Core owns history.
    pub(super) fn install_routes(&mut self, session: &mut TraderSession,
        coverage: &crate::ctp_api::ExecutionCoverage, unknown_fee: bool,
        instruments: Vec<InstrumentId>, inventory: Option<PhysicalInventory>) -> Result<()> {
        ensure!(!self.ready() && self.local_orders.orders.is_empty() && self.local_orders.terminal.is_empty() && self.attempts.is_empty()
            && self.pending_local == 0, "CTP native routes already installed or contaminated");
        coverage.ensure_current()?;
        session.seed_order_refs(coverage)?;
        coverage.ensure_current()?;
        self.physical.as_mut().context("CTP execution is read-only")?.install(inventory, instruments);
        self.unknown_fee = unknown_fee;
        self.baseline_day = Some(coverage.login_trading_day.clone());
        self.publish_availability()
    }

    pub(super) fn invalidate_availability(&mut self) -> Result<()> {
        self.baseline_day = None;
        if let Some(physical) = &mut self.physical {
            physical.invalidate();
        }
        self.publish_availability()
    }

    fn suspend_inventory(&mut self) -> Result<()> {
        self.physical.as_mut().context("Missing CTP physical availability")?.invalidate();
        self.publish_availability()
    }

    fn publish_availability(&mut self) -> Result<()> {
        let Some(physical) = &mut self.physical else { return Ok(()); };
        let result = physical.publish(self.baseline_day.as_deref(), self.pending_local == 0);
        if result.is_err() {
            self.baseline_day = None;
        }
        result
    }

    /// A snapshot cannot be rebased over an unresolved local submit,
    /// cancel attempt, delayed fill, or held trade. No query is an ACK.
    pub(super) fn needs_physical_refresh(&self) -> bool {
        self.ready() && self.physical.as_ref().is_some_and(|physical| !physical.is_valid()) && self.pending_local == 0
            && self.local_orders.orders.values().all(|order| order.venue.is_some()
                && order.canceled.is_none() && order.cancel.is_none()
                && !order.acceptance_report_pending)
    }

    /// Rebase only the covered physical directions. All tracked cumulative
    /// executions must already be delivered, and every active local
    /// commitment must occur in the same native order observation.
    /// Retain the old contract scope so previously published rows can be
    /// explicitly revalidated, including zero positions after a close.
    pub(super) fn install_physical_refresh(&mut self, day: &str,
        rows: &[InvestorRow<OrderSnapshot>], rows_physical: &[crate::close::CloseInventory],
        observed: UnixNanos) -> Result<()> {
        ensure!(self.needs_physical_refresh() && self.baseline_day.as_deref() == Some(day),
            "CTP physical rebase has unresolved native activity or stale day");
        let mut by_local = HashMap::new();
        for observation in rows {
            let row = observation.order();
            if !self.local_orders.by_local.contains_key(&row.local) { continue; }
            ensure!(by_local.insert(&row.local, observation).is_none(),
                "CTP duplicate local order in physical rebase");
        }
        for order in self.local_orders.orders.values() {
            let observation = by_local.get(&order.local).context("CTP working local order absent from physical rebase")?;
            let row = observation.order();
            let (venue, prior) = order.venue.as_ref().context("CTP unbound local order during physical rebase")?;
            native_facts::check_native_order_terms(row, prior.order())?;
            let report = native_order_report(row, self.emitter.account_id(), observed, &order.instrument, order.canceled)?;
            reports::check_report_terms(&order.context, &report)?;
            ensure!(row.trading_day == day && row.offset == Some(order.offset)
                && report.venue_order_id == *venue && prior.raw_system_id() == observation.raw_system_id()
                && i64::from(row.traded) == order.filled
                && matches!(report.order_status, OrderStatus::Accepted | OrderStatus::PartiallyFilled),
                "CTP physical rebase crosses undelivered or conflicting local execution facts");
        }
        for receipt in self.local_orders.terminal.values() {
            // A rejected unbound insert has no physical effects. All
            // venue-bound terminal fills must be covered by the snapshot's
            // cumulative state before future local deltas can be applied.
            if receipt.rejected { continue; }
            let observation = by_local.get(&receipt.local).context("CTP terminal local order absent from physical rebase")?;
            receipt.verify_order(observation.order(), observed)?;
            ensure!(receipt.venue.as_ref().is_some_and(|(_, prior)| prior.raw_system_id() == observation.raw_system_id())
                && i64::from(observation.traded) == receipt.filled
                && matches!(observation.state, Some(crate::ctp_api::OrderState::Filled | crate::ctp_api::OrderState::Canceled)),
                "CTP terminal execution coverage changed before physical rebase");
        }
        self.physical.as_mut().context("Missing CTP physical availability")?.rebase(rows_physical)?;
        self.publish_availability()
    }

    /// Physical admission reads the same incremental inventory as publication.
    /// No history scan. Unknown day or unassociated callback blocks sending.
    fn native_close_available(&self, instrument: InstrumentId, day: &str,
        side: CtpOrderSide, offset: Offset) -> Result<Quantity> {
        ensure!(self.baseline_day.as_deref() == Some(day)
            && self.pending_local == 0, "CTP physical inventory is not covered");
        self.physical.as_ref().context("Missing CTP physical availability")?.available(instrument, closing_side(side), offset)
    }

    /// Synchronous handoff: no await between the native association,
    /// Submitted event and SDK call. Never cancel or retry this operation
    /// based on a shutdown signal after it has started.
    pub(super) fn submit(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        // Admit using the current generation's already-observed facts.
        // Missing rates never cause a native query on the command path.
        self.submit_inner(session, prepared)?;
        self.publish_availability()
    }

    fn submit_inner(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        let PreparedOrder { context, native, instrument } = prepared;
        let i = context.identity;
        // Core normally prevents duplicate dispatch. A duplicate here must
        // never emit a Denied event against the already-dispatched order.
        ensure!(!self.local_orders.orders.contains_key(&i.client_order_id) && !self.local_orders.terminal.contains_key(&i.client_order_id), "CTP duplicate dispatch of an existing order");
        if !self.ready() || self.baseline_day.as_deref() != Some(session.login_trading_day()?)
            || self.pending_local != 0 || !self.local_orders.can_admit()
            || !self.attempts.local_submit_capacity() {
            return deny_submit(&self.emitter, &context, "CTP native association unavailable");
        }
        let offset = native.offset;
        if offset != Offset::Open {
            match self.native_close_available(instrument.id(), session.login_trading_day()?, native.side, offset) {
                Ok(available) if available.as_decimal() >= Decimal::from(native.quantity) => {}
                Ok(_) => return deny_submit(&self.emitter, &context, "CTP insufficient physical close availability"),
                Err(error) => return deny_submit(&self.emitter, &context, &error.to_string()),
            }
        }
        if offset == Offset::Open && self.unknown_fee {
            return deny_submit(&self.emitter, &context, "CTP prior commission unknown");
        }
        if offset == Offset::Open {
            let applicable = self.rates.as_deref().context("Missing CTP rate observations")
                .and_then(|rates| rates.estimate_commission(native.instrument,
                    session.login_trading_day()?,
                    offset, native.price, instrument.multiplier().as_decimal(), native.quantity as u32));
            if applicable.is_err() {
                return deny_submit(&self.emitter, &context, "CTP opening commission rate unavailable");
            }
        }
        let native_quantity = native.quantity;
        let native_side = native.side;
        let raw_symbol = instrument.raw_symbol();
        // The Core-side submit handoff already registers this exact
        // instrument in the generation's shared native definition index.
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let result = session.dispatch_insert(native, raw_symbol.as_str(), |insert| {
            ensure!(!self.attempts.contains(insert.id()) && !self.local_orders.by_local.contains_key(insert.local()),
                "Duplicate native submit identity");
            // Reserve before submission delivery. If the event cannot even
            // be enqueued, no native request is sent and the reservation is
            // rolled back. No fallible operation follows association commit.
            physical.reserve(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
            let at = now();
            if let Err(error) = self.emitter.try_send_order_event(OrderEventAny::Submitted(OrderSubmitted::new(
                self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                self.emitter.account_id(), UUID4::new(), at, at,
            ))) {
                physical.rollback_reservation(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
                return Err(error);
            }
            let request = insert.id();
            let local = insert.local().clone();
            self.attempts.register(insert, CommandKind::Insert(i.client_order_id), false);
            self.local_orders.by_local.insert(local.clone(), i.client_order_id);
            self.local_orders.orders.insert(i.client_order_id, Tracked {
                context, offset, native_quantity, instrument, local,
                insert: Some(request), cancel: None, first_cancel_reserved: true, venue: None,
                query_binding: false, acceptance_report_pending: false, cancel_report: None,
                fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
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

    pub(super) fn cancel(&mut self, session: &mut TraderSession,
        epoch: u64, cmd: CancelOrder) -> Result<()> {
        if self.ready() && !self.local_orders.orders.contains_key(&cmd.client_order_id)
            && !self.local_orders.terminal.contains_key(&cmd.client_order_id)
        {
            let day = self.baseline_day.as_deref().context("CTP execution not ready")?;
            return self.execution_routes.cancel(epoch, day, session, &self.emitter, cmd, &mut self.attempts);
        }
        let result = (|| -> Result<i32> {
            ensure!(self.ready(), "CTP execution not ready");
            let order = self.local_orders.orders.get_mut(&cmd.client_order_id).context("Missing native order association")?;
            ensure!(self.attempts.local_cancel_capacity(order.first_cancel_reserved),
                "CTP native cancel correlation capacity exhausted");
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
                // Request IDs are allocated monotonically by the native session.
                order.cancel = Some(attempt.id());
                self.attempts.register(attempt, CommandKind::LocalCancel(CancelCorrelation::new(&cmd, *venue)), order.first_cancel_reserved);
                order.first_cancel_reserved = false;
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

    /// A client-only query is possible only while this native generation
    /// retains its exact submit selector. No matching on price/side/quantity,
    /// no invented OrderSysID, no claim that absence is terminal.
    pub(super) fn project_pending_query(&mut self, context: &OrderContext,
        rows: &[InvestorRow<OrderSnapshot>], day: &str, observed: UnixNanos,
        epoch: u64) -> Result<OrderStatusReport> {
        let routes = &*self.execution_routes;
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let id = context.identity.client_order_id;
        ensure!(self.baseline_day.as_deref() == Some(day), "CTP pending query outside native generation");
        let order = self.local_orders.orders.get_mut(&id).context("CTP pending order has no active native selector")?;
        ensure!(order.context == *context && order.insert.is_some() && !order.rejected,
            "CTP pending query context or native attempt mismatch");
        let mut matching = rows.iter().filter(|row| row.local == order.local);
        let row = matching.next().context("CTP pending order not observed; outcome remains unresolved")?;
        ensure!(matching.next().is_none() && row.trading_day == day && row.offset == Some(order.offset),
            "CTP pending query has conflicting local identity or day");
        ensure!(row.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP pending query has no reportable venue identity");
        let mut report = native_order_report(row.order(), self.emitter.account_id(), observed, &order.instrument, order.canceled)?;
        reports::check_report_terms(context, &report)?;
        ensure!(i64::from(row.traded) >= order.filled && order.canceled.is_none_or(|(qty, at)|
            report.order_status == OrderStatus::Canceled && qty == row.traded && at == report.ts_last),
            "CTP pending query conflicts with delivered native facts");
        let venue = report.venue_order_id;
        let (instrument, resolved, owner) = routes.resolve_native_order(epoch,
            &row.instrument, &row.exchange, &row.trading_day, &row.system_id)?;
        ensure!(instrument == order.instrument.id() && resolved == venue
            && owner.is_none_or(|owner| owner == OrderRoute::Local(id)),
            "CTP pending query conflicts with report-owned venue or definition");
        ensure!(routes.local_pending(epoch, venue)?.is_empty(), "CTP pending query overlaps unresolved native trade or other owner");
        if let Some((bound, prior)) = &order.venue {
            ensure!(*bound == venue && prior.raw_system_id() == row.raw_system_id(),
                "CTP pending query changes a proven venue selector");
            native_facts::check_native_order_terms(row.order(), prior.order())?;
        } else {
            let native = Arc::new(row.clone());
            routes.bind_local_order(epoch, venue, id, Arc::clone(&native))?;
            order.venue = Some((venue, native));
            order.query_binding = true;
            order.acceptance_report_pending = true;
        }
        report.client_order_id = Some(id);
        if report.order_status == OrderStatus::Canceled {
            order.observe_cancel(physical, row.traded, report.ts_last)?;
            if order.query_binding { order.cancel_report = Some(report.clone()); }
        }
        self.publish_availability()?;
        Ok(report)
    }

    pub(super) fn mark_pending_report_enqueued(&mut self, report: &OrderStatusReport, epoch: u64) -> Result<()> {
        if let Some(id) = report.client_order_id
            && let Some(order) = self.local_orders.orders.get_mut(&id)
        {
            order.acceptance_report_pending = false;
        }
        if report.order_status == OrderStatus::Canceled {
            self.mark_query_cancel_enqueued(report.venue_order_id, epoch)?;
        }
        Ok(())
    }

    /// The same authoritative terminal fact may be observed by a scoped
    /// query rather than SPI. Apply only the physical commitment delta here;
    /// Core receives the normal report through its existing reconciliation.
    pub(super) fn observe_query_rows<'a>(&mut self, rows: impl IntoIterator<Item = &'a OrderSnapshot>, observed: UnixNanos) -> Result<()> {
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let result = (|| -> Result<()> {
            for row in rows {
                let Some(&id) = self.local_orders.by_local.get(&row.local) else {
                    // Native instrument query scope is wider than our
                    // command ownership. Do not guess an association.
                    if row.traded != 0 || row.offset != Some(Offset::Open) {
                        physical.invalidate();
                    }
                    continue;
                };
                if let Some(receipt) = self.local_orders.terminal.get(&id) {
                    receipt.verify_order(row, observed)?;
                    continue;
                }
                let order = self.local_orders.orders.get_mut(&id).context("CTP native local index conflict")?;
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str())
                    && native_facts::matches_native(&order.instrument, &row.instrument, &row.exchange)?
                    && row.offset == Some(order.offset) && row.side == Some(order.native_side())
                    && row.quantity == order.native_quantity
                    && row.price == order.context.price.map(|p| p.as_decimal()),
                    "CTP scoped query conflicts with native order association");
                if row.system_id.is_empty() {
                    ensure!(order.rejected && row.traded == 0,
                        "CTP query order has no proven venue identity");
                    continue;
                }
                let report = native_order_report(row, self.emitter.account_id(), observed, &order.instrument, order.canceled)?;
                let (venue, prior) = order.venue.as_ref().context("CTP scoped query has no bound native order")?;
                ensure!(*venue == report.venue_order_id
                    && !order.rejected && row.traded as i64 >= order.filled,
                    "CTP scoped query conflicts with retained execution facts");
                native_facts::check_native_order_terms(row, prior.order())?;
                if report.order_status == OrderStatus::Canceled {
                    order.observe_cancel(physical, row.traded, report.ts_last)?;
                    if order.query_binding {
                        let mut report = report;
                        report.client_order_id = Some(id);
                        order.cancel_report = Some(report);
                    }
                } else {
                    ensure!(order.canceled.is_none(), "CTP query regresses terminal native order");
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = self.invalidate_availability();
            return Err(error);
        }
        self.publish_availability()
    }

    /// Suppress duplicate private cancel delivery only after the direct
    /// standard QueryOrder report has actually been enqueued and every
    /// cumulative fill is already covered by real native trades.
    pub(super) fn mark_query_cancel_enqueued(&mut self, venue: VenueOrderId, epoch: u64) -> Result<()> {
        let owner = self.execution_routes.order_route(epoch, venue)?.and_then(OrderRoute::local);
        if let Some(order) = owner.and_then(|id| self.local_orders.orders.get_mut(&id))
            && order.canceled.is_some_and(|(c, _)| i64::from(c) == order.filled)
        {
            order.cancel_emitted = true;
        }
        if let Some(id) = owner { self.retire(id)?; }
        Ok(())
    }

    fn retire(&mut self, id: ClientOrderId) -> Result<()> {
        if self.local_orders.orders.get(&id).is_some_and(Tracked::is_terminal) {
            ensure!(self.local_orders.orders.len() + self.local_orders.terminal.len() <= MAX_LOCAL_ORDER_WITNESSES,
                "CTP local order witness budget invariant violated");
            let order = self.local_orders.orders.remove(&id).expect("selected terminal order");
            if order.first_cancel_reserved {
                self.attempts.release_local_cancel_reservation();
            }
            self.local_orders.terminal.insert(id, TerminalReceipt::from(order));
        }
        Ok(())
    }

    /// One routing decision for every callback. In particular, the
    /// absence of a tracked association is not evidence of external
    /// ownership when a pending submit or conflicting selector exists.
    fn owns_event(&self, event: &TraderPrivateEvent,
        identity: Option<(InstrumentId, VenueOrderId, Option<OrderRoute>)>) -> Result<bool> {
        match event {
            TraderPrivateEvent::Command(..) => Ok(true),
            TraderPrivateEvent::Order(_, observation) => {
                let row = observation.order();
                if let Some(&id) = self.local_orders.by_local.get(&row.local) {
                    ensure!(identity.is_none_or(|(_, _, owner)|
                        owner.is_none_or(|owner| owner == OrderRoute::Local(id))),
                        "CTP venue has conflicting native owners");
                    return Ok(true);
                }
                let (id, _, owner) = identity.context("CTP unbound private order lacks venue identity")?;
                ensure!(!owner.is_some_and(|owner| owner.local().is_some()),
                    "CTP private order local selector conflicts with known venue");
                ensure!(row.local.is_complete() || !self.local_orders.orders.values().any(|order|
                    order.instrument.id() == id && order.venue.is_none()),
                    "CTP incomplete local selector overlaps an unresolved submit");
                Ok(false)
            }
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                let (id, _, owner) = identity.context("CTP private trade lacks venue identity")?;
                if let Some(owner) = owner { return Ok(owner.local().is_some()); }
                Ok(self.local_orders.orders.values().any(|order| order.instrument.id() == id
                    && order.venue.is_none() && !order.rejected && order.local.order_ref == row.order_ref))
            }
        }
    }

    /// The same worker consumes private facts in public and isolated mode.
    pub(super) fn observe_private(&mut self, epoch: u64, day: &str, event: TraderPrivateEvent) -> Result<()> {
        if self.physical.is_none() {
            return self.execution_routes.deliver_live(epoch, day, &self.emitter, event, self.rates.as_deref());
        }
        let result = (|| -> Result<()> {
            let routes = &*self.execution_routes;
            ensure!(self.baseline_day.as_deref() == Some(day), "CTP private event before isolated startup or outside native day");
            match &event {
                TraderPrivateEvent::Order(_, observation) => ensure!(observation.trading_day == day,
                    "CTP private order outside native day"),
                TraderPrivateEvent::Trade(_, observation) => ensure!(observation.trading_day == day,
                    "CTP private trade outside native day"),
                TraderPrivateEvent::Command(..) => {},
            }
            // Resolve a native venue once for this serialized callback.
            // Local selectors without OrderSysID remain unbound; no invented
            // venue identity or second instrument definition index.
            let (identity, trade_identity, coverage) = match &event {
                TraderPrivateEvent::Order(_, row) if !row.system_id.is_empty() =>
                    (Some(routes.resolve_native_order(epoch, &row.instrument, &row.exchange,
                        &row.trading_day, &row.system_id)?), None, None),
                TraderPrivateEvent::Trade(_, row) => {
                    let (trade, owner, coverage) = routes.resolve_native_trade(
                        epoch, self.emitter.account_id(), row.trade())?;
                    (Some((trade.instrument, trade.venue, owner)), Some(trade), coverage)
                }
                _ => (None, None, None),
            };
            let tracked = self.owns_event(&event, identity)?;
            if let TraderPrivateEvent::Trade(at, observation) = &event {
                let (_, _, owner) = identity.context("CTP private trade lacks venue identity")?;
                // Local trade-before-order witnesses are also claims,
                // including before a late fill takes the terminal report path.
                if matches!(coverage, Some(TradeCoverage::HeldLocal { .. })) {
                    ensure!(tracked, "CTP conflicting held local trade identity");
                    return Ok(());
                }
                if let Some(id) = owner.and_then(OrderRoute::local)
                    && let Some(receipt) = self.local_orders.terminal.get_mut(&id)
                    && coverage != Some(TradeCoverage::LocalEnqueued)
                {
                    ensure!(!coverage.is_some_and(TradeCoverage::is_local),
                        "CTP recovered trade conflicts with tracked trade identity");
                    // resolve_native_trade already checked the replay against
                    // the retained native trade. Its report has been queued.
                    if coverage == Some(TradeCoverage::ReportEnqueued) {
                        return Ok(());
                    }
                    let (_, native) = receipt.venue.as_ref().context("Missing recovered venue selector")?;
                    let filled = receipt.filled.checked_add(i64::from(observation.quantity))
                        .context("CTP recovered terminal fill quantity overflow")?;
                    ensure!(filled <= i64::from(receipt.native_quantity),
                        "CTP recovered terminal fills exceed order quantity");
                    routes.deliver_recovered_trade(epoch, day, &self.emitter, *at,
                        observation, receipt.context, native.order(),
                        receipt.canceled.map(|(_, at)| at),
                        |_, _| None,
                        self.rates.as_deref())?;
                    receipt.filled = filled;
                    return self.suspend_inventory();
                }
                if coverage.is_some_and(TradeCoverage::is_local) {
                    ensure!(tracked, "CTP trade identity conflicts across routing paths");
                }
                // trade_coverage already verified exact native facts under
                // the route lock. A report-owned claim cannot enter typed
                // processing; later enqueue still rechecks the witness.
                ensure!(!tracked || coverage.is_none_or(TradeCoverage::is_local),
                    "CTP trade identity already owned by standard report route; reconciliation required");
            }
            if self.pending_local != 0 && matches!(&event, TraderPrivateEvent::Order(..))
                && let Some((_, venue, _)) = identity
            {
                let held = routes.local_pending(epoch, venue)?;
                // An unproven pending trade may not silently change routes.
                ensure!(held.is_empty() || tracked, "CTP pending trade/order attribution requires reconciliation");
                for trade in held {
                    routes.ensure_unclaimed_trade(epoch, trade)?;
                }
            }
            if matches!(&event, TraderPrivateEvent::Command(..)) {
                return self.observe_command(epoch, &event);
            }
            if tracked {
                return self.observe(&event, identity, trade_identity, epoch);
            }
            // A zero-fill opening status has no close inventory effect.
            // Uncovered economic changes invalidate the physical projection.
            let affects_inventory = match &event {
                TraderPrivateEvent::Order(_, observation) => observation.traded != 0 || observation.offset != Some(Offset::Open),
                TraderPrivateEvent::Trade(..) => true,
                TraderPrivateEvent::Command(..) => false,
            } && !routes.is_covered_replay(epoch, &event)?;
            // External and local fills require the same strict prior
            // rate evidence. Reports additionally require a known fee.
            let delivery = routes.deliver_with_fee(epoch, day, &self.emitter, event,
                |_, _| None,
                self.rates.as_deref());
            let invalidated = if affects_inventory { self.suspend_inventory() } else { Ok(()) };
            delivery?;
            invalidated
        })();
        if result.is_err() {
            let _ = self.invalidate_availability();
        }
        result
    }

    // One native reply verification and causation path, independent of
    // whether the resulting order is delivered by typed event or report.
    fn observe_command(&mut self, epoch: u64, event: &TraderPrivateEvent) -> Result<()> {
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let TraderPrivateEvent::Command(at, _) = event else { unreachable!() };
        let (request, kind, evidence, repeated) = self.attempts.verify(event)?;
        if repeated { return Ok(()); }
        match kind {
            CommandKind::ReportCancel(cancel) => {
                if let ReplyEvidence::ReportedError(code) = evidence {
                    if !self.execution_routes.report_order_terminal(epoch, cancel.venue)? {
                        cancel.reject(&self.emitter, *at, code)?;
                    }
                    self.attempts.mark_rejected(request, code);
                }
                return Ok(());
            }
            CommandKind::Insert(id) => {
                if let Some(receipt) = self.local_orders.terminal.get(&id) {
                    ensure!(!matches!(evidence, ReplyEvidence::ReportedError(_)) || receipt.rejected,
                        "CTP late insert error conflicts with accepted order");
                } else {
                    let order = self.local_orders.orders.get_mut(&id).context("CTP native insert index conflict")?;
                    ensure!(order.insert == Some(request), "CTP native insert request mismatch");
                    if let ReplyEvidence::ReportedError(code) = evidence {
                        ensure!(order.venue.is_none() && self.pending_local == 0, "CTP rejection conflicts with venue evidence");
                        order.reject(&self.emitter, physical, *at, &format!("CTP insert error {code}"))?;
                    }
                    self.retire(id)?;
                }
            }
            CommandKind::LocalCancel(cancel) => {
                let id = cancel.client_order_id;
                if !self.local_orders.terminal.contains_key(&id) {
                    let order = self.local_orders.orders.get_mut(&id).context("CTP native action index conflict")?;
                    ensure!(order.cancel == Some(request), "CTP native cancel request mismatch");
                    if let ReplyEvidence::ReportedError(code) = evidence {
                        if order.canceled.is_none() && order.published_qty() < i64::from(order.native_quantity) {
                            cancel.reject(&self.emitter, *at, code)?;
                        }
                        order.cancel = None;
                        self.attempts.mark_rejected(request, code);
                    }
                    self.retire(id)?;
                }
            }
        }
        self.publish_availability()
    }

    pub(super) fn report_refresh_safe(&self, epoch: u64) -> bool {
        self.execution_routes.physical_refresh_safe(epoch, &self.attempts)
    }

    fn observe(&mut self, event: &TraderPrivateEvent, identity: Option<(InstrumentId, VenueOrderId, Option<OrderRoute>)>,
        trade_identity: Option<native_facts::TradeIdentity<'_>>, epoch: u64) -> Result<()> {
        // A failed native fact must never leave an apparently valid inventory
        // even if a caller is in the middle of a query and catches the error.
        let owner = match &event {
            TraderPrivateEvent::Command(..) => unreachable!("command replies use the request table"),
            TraderPrivateEvent::Order(_, observation) => self.local_orders.by_local.get(&observation.local).copied(),
            TraderPrivateEvent::Trade(..) => identity
                .and_then(|(_, _, owner)| owner.and_then(OrderRoute::local)),
        };
        let result = if let Some(receipt) = owner.and_then(|id| self.local_orders.terminal.get(&id)) {
            receipt.verify_duplicate(event, (&self.execution_routes, epoch), self.emitter.account_id())
        } else {
            self.observe_inner(event, identity, trade_identity, epoch).and_then(|()| {
                if let Some(id) = owner { self.retire(id)?; }
                Ok(())
            })
        };
        if let Err(error) = result {
            let _ = self.invalidate_availability();
            return Err(error);
        }
        self.publish_availability()
    }

    fn observe_inner(&mut self, event: &TraderPrivateEvent, identity: Option<(InstrumentId, VenueOrderId, Option<OrderRoute>)>,
        trade_identity: Option<native_facts::TradeIdentity<'_>>, epoch: u64) -> Result<()> {
        ensure!(self.ready(), "CTP private event before isolated startup");
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let routes = (&*self.execution_routes, epoch);
        let rate_facts = self.rates.as_deref();
        match event {
            TraderPrivateEvent::Command(..) => unreachable!("command replies use the request table"),
            TraderPrivateEvent::Order(at, observation) => {
                let row = observation.order();
                let id = *self.local_orders.by_local.get(&row.local).context("CTP private order has no registered native identity")?;
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str()),
                    "CTP private order outside current native day");
                let tracked = self.local_orders.orders.get(&id).context("Missing associated order")?;
                ensure!(native_facts::matches_native(&tracked.instrument, &row.instrument, &row.exchange)?,
                    "CTP private order native instrument mismatch");
                let instrument = tracked.instrument.id();
                ensure!(identity.is_none_or(|(instrument_id, _, owner)| instrument_id == instrument
                    && owner.is_none_or(|owner| owner == OrderRoute::Local(id))),
                    "CTP resolved native instrument or venue conflicts with local order");
                let venue = identity.map(|(_, venue, _)| venue);
                let order = self.local_orders.orders.get_mut(&id).expect("registered order");
                let i = order.context.identity;
                ensure!(instrument == i.instrument_id && row.is_speculative_limit_day
                    && row.side.map(native_facts::nautilus_side) == Some(i.order_side)
                    && row.offset == Some(order.offset) && row.quantity == order.native_quantity
                    && row.price == order.context.price.map(|p| p.as_decimal()),
                    "CTP order facts conflict with associated Core context");
                let Some(venue) = venue else {
                    if row.is_unaccepted_rejection() {
                        ensure!(order.venue.is_none() && self.pending_local == 0, "CTP rejection conflicts with venue evidence");
                        order.reject(&self.emitter, physical, *at, "CTP native order rejected")?;
                    }
                    return Ok(());
                };
                ensure!(!order.rejected, "CTP order acceptance conflicts with rejection");
                let report = native_order_report(row, self.emitter.account_id(), *at, &order.instrument, order.canceled)?;
                if let Some((bound, prior)) = &order.venue {
                    ensure!(*bound == venue && prior.raw_system_id() == observation.raw_system_id(),
                        "CTP order venue identity changed");
                    native_facts::check_native_order_terms(row, prior.order())?;
                } else {
                    routes.0.bind_local_order(routes.1, venue, id, Arc::clone(observation))?;
                    order.venue = Some((venue, Arc::clone(observation)));
                    self.emitter.try_send_order_event(OrderEventAny::Accepted(OrderAccepted::new(
                        self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                        venue, self.emitter.account_id(), UUID4::new(), report.ts_accepted, now(), false,
                    )))?;
                }
                order.ensure_query_acceptance(&self.emitter, *at)?;
                if report.order_status == OrderStatus::Canceled {
                    order.observe_cancel(physical, row.traded, report.ts_last)?;
                    if order.query_binding {
                        let mut report = report;
                        report.client_order_id = Some(id);
                        order.cancel_report = Some(report);
                    }
                }
                if self.pending_local != 0 {
                    // The shared index retires each trade only after enqueue.
                    // A failure leaves the undelivered suffix intact.
                    for trade in routes.0.local_pending(routes.1, venue)? {
                        let (row, received, commission) = routes.0.held_local(routes.1,
                            self.emitter.account_id(), trade, venue)?;
                        order.fill(&self.emitter, physical,
                            &mut self.unknown_fee, rate_facts,
                            received, &row, native_facts::TradeIdentity::new(row.trade(), instrument)?, Some(commission), routes)?;
                        self.pending_local -= 1;
                    }
                }
                order.publish_cancel(&self.emitter)?;
            }
            TraderPrivateEvent::Trade(at, observation) => {
                let row = observation.trade();
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str()),
                    "CTP private trade outside current native day");
                let (instrument, _, owner) = identity.context("CTP private trade lacks venue identity")?;
                let trade_identity = trade_identity.context("CTP missing resolved trade identity")?;
                if let Some(id) = owner.and_then(OrderRoute::local) {
                    let order = self.local_orders.orders.get_mut(&id).context("CTP native venue index conflict")?;
                    order.fill(&self.emitter, physical,
                        &mut self.unknown_fee, rate_facts, *at, observation, trade_identity, None, routes)?;
                    order.publish_cancel(&self.emitter)?;
                } else {
                    // This selects a known instrument definition, not an
                    // order owner. OrderRef alone has no session identity.
                    let definition = &self.local_orders.orders.values().find(|order|
                        order.instrument.id() == instrument && order.venue.is_none()
                            && !order.rejected && order.local.order_ref == row.order_ref)
                        .context("CTP unassociated trade has no pending instrument definition")?.instrument;
                    let fact = trade_identity.validate(definition, *at)?;
                    ensure!(routes.0.trade_coverage(routes.1, self.emitter.account_id(),
                        fact.id, fact.venue, row)?.is_none(), "CTP pending trade conflicts with delivered identity");
                    ensure!(self.pending_local < MAX_HELD_TRADES,
                        "CTP unassociated trade capacity exceeded");
                    let offset = row.offset.context("Missing CTP pending trade offset")?;
                    let commission = commission::observe_commission(rate_facts,
                        definition, row, offset, fact.id, fact.price, fact.at);
                    routes.0.retain_held_local(routes.1, self.emitter.account_id(),
                        fact.id, fact.venue, observation, *at, commission)?;
                    if commission.fee.is_none() { self.unknown_fee = true; }
                    self.pending_local += 1;
                }
            }
        }
        Ok(())
    }
}

/// Completed protocol witness, not a working order. No instrument clone,
/// no admission or physical inventory mutation. Native indexes still
/// attribute late callbacks until a safe replay-retirement contract exists.
struct TerminalReceipt {
    context: OrderContext,
    raw_symbol: Symbol,
    local: LocalOrderIdentity,
    offset: Offset,
    native_quantity: i32,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    filled: i64,
    canceled: Option<(i32, UnixNanos)>,
    rejected: bool,
}

impl From<Tracked> for TerminalReceipt {
    fn from(order: Tracked) -> Self {
        Self { context: order.context, raw_symbol: order.instrument.raw_symbol(),
            local: order.local, offset: order.offset,
            native_quantity: order.native_quantity, venue: order.venue,
            filled: order.filled, canceled: order.canceled, rejected: order.rejected }
    }
}

impl TerminalReceipt {
    fn verify_order(&self, row: &OrderSnapshot, observed: UnixNanos) -> Result<()> {
        let i = self.context.identity;
        ensure!(row.local == self.local && row.offset == Some(self.offset)
            && row.instrument == self.raw_symbol.as_str() && row.exchange.as_ref().ok() == Some(&split_future_id(&i.instrument_id)?.1)
            && row.quantity == self.native_quantity && row.is_speculative_limit_day
            && row.side.map(native_facts::nautilus_side) == Some(i.order_side)
            && row.price == self.context.price.map(|p| p.as_decimal()),
            "CTP late order conflicts with terminal native terms");
        if self.rejected {
            ensure!(row.is_unaccepted_rejection(),
                "CTP late order conflicts with rejected submit");
            return Ok(());
        }
        let (venue, prior) = self.venue.as_ref().context("CTP terminal receipt lacks venue identity")?;
        ensure!(row.exchange == prior.exchange && row.instrument == prior.instrument
            && row.trading_day == prior.trading_day && row.insert_date == prior.insert_date
            && row.insert_time == prior.insert_time
            && order_id(i.instrument_id, &row.trading_day, &row.system_id)? == *venue,
            "CTP late order conflicts with terminal native selector");
        ensure!(row.traded >= 0 && i64::from(row.traded) <= self.filled,
            "CTP late order has new execution quantity; reconciliation required");
        match row.report_state() {
            Some(crate::ctp_api::OrderState::Canceled) => {
                let (quantity, at) = self.canceled.context("Missing terminal cancellation witness")?;
                let inserted = native_facts::event_time(&row.insert_date, &row.insert_time)?;
                let leaves = self.native_quantity - row.traded;
                ensure!(quantity <= row.traded && leaves > 0
                    && (row.remaining == 0 || row.remaining == leaves) && at <= observed
                    && native_facts::cancellation_time(&row.insert_date, &row.trading_day,
                        &row.cancel_time, inserted, at)? == at,
                    "CTP contradictory terminal cancellation");
            }
            Some(crate::ctp_api::OrderState::Filled) => {
                ensure!(row.traded == self.native_quantity && row.remaining == 0,
                    "CTP contradictory terminal fill status");
            }
            Some(crate::ctp_api::OrderState::Resting) => ensure!(row.traded == 0 && row.remaining == row.quantity,
                "CTP invalid replayed resting status"),
            Some(crate::ctp_api::OrderState::Partial) => ensure!(row.traded > 0
                && row.traded < row.quantity && row.remaining == row.quantity - row.traded,
                "CTP invalid replayed partial status"),
            None => anyhow::bail!("CTP unknown late order status"),
        }
        Ok(())
    }

    fn verify_duplicate(&self, event: &TraderPrivateEvent, routes: (&ExecutionRoutes, u64), account: AccountId) -> Result<()> {
        match event {
            TraderPrivateEvent::Order(at, observation) => {
                self.verify_order(observation.order(), *at)?;
                if let Some((_, prior)) = &self.venue {
                    ensure!(prior.raw_system_id() == observation.raw_system_id(), "CTP late order raw selector conflict");
                }
                Ok(())
            }
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                let id = native_facts::trade_id(self.context.identity.instrument_id, &row.trading_day, &row.trade_id)?;
                let venue = self.venue.as_ref().context("CTP terminal trade has no native venue")?.0;
                ensure!(routes.0.trade_coverage(routes.1, account, id, venue, row)?
                    == Some(TradeCoverage::LocalEnqueued),
                    "CTP new or conflicting terminal trade; standard fill reconciliation required");
                Ok(())
            }
            TraderPrivateEvent::Command(..) => unreachable!("command replies use the request table"),
        }
    }
}

impl Tracked {
    fn is_terminal(&self) -> bool {
        self.rejected || self.cancel_emitted || self.filled == i64::from(self.native_quantity)
    }

    fn native_side(&self) -> CtpOrderSide {
        match self.context.identity.order_side {
            OrderSide::Buy => CtpOrderSide::Buy, OrderSide::Sell => CtpOrderSide::Sell,
        }
    }

    fn observe_cancel(&mut self, physical: &mut PhysicalAvailability, traded: i32, at: UnixNanos) -> Result<()> {
        let fact = (traded, at);
        ensure!(self.latest_fill_at.is_none_or(|fill_at| fill_at <= at),
            "CTP cancellation timestamp precedes retained fill");
        ensure!(!self.rejected && i64::from(traded) >= self.filled && traded <= self.native_quantity,
            "CTP terminal quantity conflicts with native fills");
        if let Some(prior) = self.canceled {
            ensure!(prior == fact, "Conflicting CTP cancel facts");
        } else {
            // Release Q-C only. C-F remains reserved until genuine fills arrive.
            physical.observe_release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity - traded));
            self.canceled = Some(fact);
        }
        Ok(())
    }

    fn reject(&mut self, emitter: &ExecutionEventEmitter, physical: &mut PhysicalAvailability, at: UnixNanos, reason: &str) -> Result<()> {
        if !self.rejected {
            ensure!(self.filled == 0 && self.canceled.is_none(), "CTP rejection conflicts with native fills");
            physical.observe_release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity));
            self.rejected = true;
            let CommandFailure::VenueRejected(reason) = CommandFailure::venue_rejected(reason) else { unreachable!() };
            let i = self.context.identity;
            emitter.try_send_order_event(OrderEventAny::Rejected(OrderRejected::new(
                emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, emitter.account_id(),
                reason.as_str().into(), UUID4::new(), at, now(), false, false,
            )))?;
        }
        Ok(())
    }

    fn ensure_query_acceptance(&mut self, emitter: &ExecutionEventEmitter, observed: UnixNanos) -> Result<()> {
        if self.acceptance_report_pending {
            let (_, observation) = self.venue.as_ref().context("Missing query-proven venue selector")?;
            let mut report = native_order_report(observation.order(), emitter.account_id(), observed, &self.instrument, self.canceled)?;
            report.client_order_id = Some(self.context.identity.client_order_id);
            emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
            self.acceptance_report_pending = false;
        }
        Ok(())
    }

    fn published_qty(&self) -> i64 {
        self.filled
    }

    fn publish_cancel(&mut self, emitter: &ExecutionEventEmitter) -> Result<()> {
        if let Some((traded, at)) = self.canceled {
            let published = self.published_qty();
            ensure!(published <= i64::from(traded), "CTP cancellation regresses delivered trades");
            if published == i64::from(traded) && !self.cancel_emitted {
                let i = self.context.identity;
                if self.query_binding {
                    let report = self.cancel_report.clone().context("Missing native query-bound cancel report")?;
                    emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
                } else {
                    emitter.try_send_order_event(OrderEventAny::Canceled(OrderCanceled::new(
                        emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, UUID4::new(),
                        at, now(), false, self.venue.as_ref().map(|(id, _)| *id), Some(emitter.account_id()), None,
                    )))?;
                }
                self.cancel_emitted = true;
            }
        }
        Ok(())
    }

    fn fill(&mut self, emitter: &ExecutionEventEmitter, physical: &mut PhysicalAvailability,
        unknown_fee: &mut bool,
        rate_facts: Option<&CommissionRateObservations>, received: UnixNanos, native: &Arc<InvestorRow<TradeSnapshot>>,
        trade_identity: native_facts::TradeIdentity<'_>,
        observed_commission: Option<CommissionObservation>, routes: (&ExecutionRoutes, u64)) -> Result<()> {
        let i = self.context.identity;
        let (venue, observation) = self.venue.as_ref().context("Missing CTP venue association")?;
        let venue = *venue;
        let instrument = self.instrument.id();
        let row = native.trade();
        let trade = trade_identity.validate(&self.instrument, received)?;
        ensure!(std::ptr::eq(trade.row, row), "CTP validated trade row changed");
        trade.check_order(observation.order(), &self.instrument)?;
        let (trade_id, price, at) = (trade.id, trade.price, trade.at);
        ensure!(instrument == i.instrument_id && row.offset == Some(self.offset)
            && row.side.map(native_facts::nautilus_side) == Some(i.order_side)
            && row.order_ref == self.local.order_ref
            && trade.venue == venue,
            "CTP trade facts conflict with associated Core order");
        let coverage = routes.0.trade_coverage(routes.1, emitter.account_id(), trade_id, venue, row)?;
        ensure!(coverage.is_none_or(TradeCoverage::is_local),
            "CTP trade identity already owned by standard report route; reconciliation required");
        if coverage == Some(TradeCoverage::LocalEnqueued) {
            return Ok(());
        }
        ensure!(matches!((coverage, observed_commission),
            (None, None) | (Some(TradeCoverage::HeldLocal { .. }), Some(_))),
            "CTP local trade already observed without pending association");
        ensure!(self.canceled.is_none_or(|(_, canceled_at)| at <= canceled_at),
            "CTP local trade timestamp follows retained cancellation");
        let total = self.filled.checked_add(i64::from(row.quantity)).context("CTP native fill overflow")?;
        ensure!(!self.rejected && self.fill_count < MAX_TRADES_PER_ORDER && total <= i64::from(self.native_quantity)
            && self.canceled.is_none_or(|(traded, _)| total <= i64::from(traded)),
            "CTP trade capacity or quantity conflict");
        // Native inventory advances on the authoritative fact, before
        // commission resolution or Core delivery. A delivery failure stops
        // admission; it must not erase the already-observed execution.
        self.ensure_query_acceptance(emitter, received)?;
        physical.observe_fill(instrument, self.native_side(), self.offset, i64::from(row.quantity));
        // A held trade already has its first-observation commission. Do not
        // reprice it when its native order arrives.
        let CommissionObservation { fee, source, rate_received } = observed_commission
            .unwrap_or_else(|| commission::observe_commission(rate_facts, &self.instrument, row, self.offset,
                trade_id, price, at));
        if fee.is_none() {
            *unknown_fee = true;
            log::warn!("CTP trade {trade_id} has unknown commission; new exposure restricted");
        }
        // Keep the existing Core info keys and values without an
        // intermediate Vec or owned copies of constant/native text.
        let offset = match self.offset {
            Offset::Open => "Open",
            Offset::Close => "Close",
            Offset::CloseToday => "CloseToday",
            Offset::CloseYesterday => "CloseYesterday",
        };
        let rate_received = rate_received.map(|observed| observed.to_string());
        let info = [
            ("ctp.commission_source", source),
            ("ctp.trading_day", row.trading_day.as_str()),
            ("ctp.offset", offset),
        ].into_iter()
            .chain(rate_received.as_deref().map(|observed| ("ctp.rate_received_at_ns", observed)))
            .map(|(key, value)| (key.into(), value.into())).collect();
        routes.0.enqueue_local_fill(routes.1, emitter, native, OrderFilled::new(
            emitter.trader_id(), i.strategy_id, instrument, i.client_order_id, venue, emitter.account_id(),
            trade_id, i.order_side, i.order_type, Quantity::from(row.quantity as u64), price,
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(), at, now(), false,
            None, fee, Some(info),
        ))?;
        self.filled = total;
        self.fill_count += 1;
        self.latest_fill_at = self.latest_fill_at.max(Some(at));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{common::enums::CtpExchange, config::{CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig}};
    use super::super::commands::CommandAttempts;
    use std::{sync::{Mutex, atomic::AtomicU64}, time::Duration};
    use nautilus_common::{cache::Cache, messages::DataEvent};
    use nautilus_model::types::Money;
    use super::*;
    use nautilus_model::{
        enums::TimeInForce,
        identifiers::{ClientId, StrategyId, TradeId, TraderId},
        orders::{LimitOrder, OrderAny},
        types::Price,
    };

    fn test_worker(emitter: ExecutionEventEmitter, rates: Option<CommissionRateObservations>,
        routes: Arc<ExecutionRoutes>, physical: PhysicalAvailability) -> TraderWorker {
        TraderWorker {
            config: CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig { library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                    credentials: CtpCredentials { broker_id: "test".into(),
                        user_id: "test".into(), password: "test".into() }, authentication: None,
                },
                exchanges: vec![CtpExchange::Shfe], account_id: emitter.account_id(),
                investor_id: "investor".into(), native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
                account_refresh_interval: None,
            },
            native_slot: Default::default(), emitter, generation: Arc::new(AtomicU64::new(1)),
            generation_sequence: Arc::new(AtomicU64::new(1)), session_evidence: Arc::new(Mutex::new(None)),
            execution_routes: routes, rates: rates.map(Arc::new), local_orders: LocalOrders::default(),
            physical: Some(physical), attempts: CommandAttempts::default(),
            baseline_day: None, unknown_fee: false, pending_local: 0,
        }
    }

    #[test]
    fn admitted_order_reserves_its_terminal_receipt() -> Result<()> {
        use crate::execution::commands::tests::contract;
        use nautilus_model::enums::AccountType;
        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (data, _rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
        let physical = PhysicalAvailability::new(account, data.into());
        let mut worker = test_worker(emitter, None, Arc::new(ExecutionRoutes::default()), physical);
        for i in 0..MAX_LOCAL_ORDER_WITNESSES {
            assert!(worker.local_orders.can_admit());
            let owner = ClientOrderId::from(format!("O-{i}").as_str());
            let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
                trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
                Price::from("3100"), TimeInForce::Day, None, false, false, false,
                None, None, None, None, None, None, None, None, None, None, None,
                UUID4::new(), UnixNanos::default(),
            )));
            let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: i.to_string() };
            worker.local_orders.orders.insert(owner, Tracked {
                context, offset: Offset::Open, native_quantity: 1, instrument: instrument.clone(),
                local, insert: None, cancel: None, first_cancel_reserved: false, venue: None,
                query_binding: false, acceptance_report_pending: false, cancel_report: None,
                fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: true,
            });
            // Leave half the admitted orders awaiting retirement.
            if i % 2 == 0 { worker.retire(owner)?; }
        }
        assert!(!worker.local_orders.can_admit());
        assert_eq!(worker.local_orders.orders.len(), MAX_LOCAL_ORDER_WITNESSES / 2);
        let remaining: Vec<_> = worker.local_orders.orders.keys().copied().collect();
        for owner in remaining {
            worker.retire(owner)?;
            assert!(!worker.local_orders.can_admit());
        }
        assert!(worker.local_orders.orders.is_empty());
        assert_eq!(worker.local_orders.terminal.len(), MAX_LOCAL_ORDER_WITNESSES);
        Ok(())
    }

    #[test]
    fn bound_local_order_rejects_changed_insert_time_from_spi_and_query() -> Result<()> {
        use crate::{ctp_api::{OrderState, TraderSessionEvidence}, execution::commands::tests::contract};
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
        use tokio::sync::mpsc::unbounded_channel;
        for from_query in [false, true] {
            let instrument = contract();
            let id = instrument.id();
            let trader = TraderId::from("TESTER-001");
            let account = AccountId::from("CTP-TEST");
            let owner = ClientOrderId::from("O-BOUND");
            let day = "20261201";
            let at = native_facts::event_time(day, "09:02:00")?;
            let mut cache = Cache::default();
            cache.add_instrument(instrument.clone())?;
            let routes = Arc::new(ExecutionRoutes::default());
            let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
            routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], false)?;
            let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
                account, AccountType::Margin, Some(Currency::CNY()));
            let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
            emitter.set_sender(tx);
            let (data, _rx) = unbounded_channel::<DataEvent>();
            let physical = PhysicalAvailability::new(account, data.into());
            let mut worker = test_worker(emitter, None, routes, physical);
            worker.baseline_day = Some(day.into());
            let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
                trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
                Price::from("3100"), TimeInForce::Day, None, false, false, false,
                None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
            )));
            let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
            worker.local_orders.by_local.insert(local.clone(), owner);
            worker.local_orders.orders.insert(owner, Tracked {
                context, offset: Offset::Open, native_quantity: 1, instrument,
                local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
                query_binding: false, acceptance_report_pending: false, cancel_report: None,
                fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
            });
            let native = OrderSnapshot {
                local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
                side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
                is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
                price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
                cancel_time: String::new(), trading_day: day.into(),
            };
            let event = |row| TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
            worker.observe_private(1, day, event(native.clone()))?;
            assert!(matches!(events.try_recv()?, ExecutionEvent::Order(OrderEventAny::Accepted(_))));
            let mut observe = |row: &OrderSnapshot| {
                if from_query {
                    worker.observe_query_rows(std::iter::once(row), at)
                } else {
                    worker.observe_private(1, day, event(row.clone()))
                }
            };
            observe(&native)?;
            assert!(events.try_recv().is_err());
            let mut changed = native.clone();
            changed.insert_time = "09:00:01".into();
            let error = observe(&changed).unwrap_err();
            assert!(error.to_string().contains("conflicting native order terms"));
            assert!(events.try_recv().is_err());
            assert!(!worker.ready());
            assert!(worker.local_orders.terminal.is_empty());
            let order = &worker.local_orders.orders[&owner];
            assert_eq!(order.venue.as_ref().unwrap().1.insert_time, "09:00:00");
        }
        Ok(())
    }

    #[test]
    fn report_owned_venue_cannot_be_bound_by_local_selector() -> Result<()> {
        use crate::ctp_api::{OrderState, TraderSessionEvidence};
        use crate::execution::commands::tests::contract;
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
            use tokio::sync::mpsc::unbounded_channel;

        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-LOCAL");
        let day = "20261201";
        let at = native_facts::event_time(day, "09:02:00")?;
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        let routes = Arc::new(ExecutionRoutes::default());
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let physical = PhysicalAvailability::new(account, data.into());
        let mut worker = test_worker(emitter, None, Arc::clone(&routes), physical);
        worker.baseline_day = Some(day.into());
        let native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 2, session_id: 3, order_ref: "99".into() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        let event = |row| TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
        // The same serialized callback path first sees an external order.
        worker.observe_private(1, day, event(native.clone()))?;
        let venue = order_id(id, day, "42")?;
        let ExecutionEvent::Report(ExecutionReport::Order(report)) = events.try_recv()? else {
            anyhow::bail!("Expected external order report");
        };
        assert_eq!(report.venue_order_id, venue);
        assert_eq!(routes.order_route(1, venue)?, Some(OrderRoute::Report));

        // A different local selector cannot subsequently claim that venue.
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        worker.local_orders.by_local.insert(local.clone(), owner);
        worker.local_orders.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: 1, instrument,
            local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false,
            rejected: false,
        });
        let conflicting = OrderSnapshot { local, ..native };
        let error = worker.observe_private(1, day, event(conflicting)).unwrap_err();
        assert!(error.to_string().contains("conflicting native owners"));
        assert!(!worker.ready());
        assert_eq!(routes.order_route(1, venue)?, Some(OrderRoute::Report));
        assert!(worker.local_orders.orders[&owner].venue.is_none());
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[rstest::rstest]
    #[case::pending_identity(None, false)]
    #[case::delivered_replay(Some("09:01:00"), true)]
    #[case::at_cancel(Some("09:02:00"), true)]
    #[case::after_cancel(Some("09:02:01"), false)]
    fn recovered_trade_cannot_bypass_a_pending_trade_identity(
        #[case] fill_time: Option<&str>,
        #[case] allowed: bool,
    ) -> Result<()> {
        use crate::ctp_api::{OrderState, TraderSessionEvidence};
        use crate::execution::{commands::tests::contract, routing::ExecutionRoutes};
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
        use tokio::sync::mpsc::unbounded_channel;

        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-CANCELED");
        let day = "20261201";
        let cancel_at = native_facts::event_time(day, "09:02:00")?;
        let at = native_facts::event_time(day, "09:03:00")?;
        let venue = order_id(id, day, "42")?;
        let trade = TradeId::from("rb2701-XSGE.CTP:20261201:75");
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        let routes = Arc::new(ExecutionRoutes::default());
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let rates = CommissionRateObservations::fixture_by_volume(day, id, native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3));
        let physical = PhysicalAvailability::new(account, data.into());
        let mut worker = test_worker(emitter, Some(rates), Arc::clone(&routes), physical);
        worker.baseline_day = Some(day.into());
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        let native = OrderSnapshot {
            local: local.clone(), order_status: b'5' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: "09:02:00".into(), trading_day: day.into(),
        };
        // The immutable native selector was bound before cancellation.
        // Only the terminal receipt carries the confirmed cancel time.
        let binding = OrderSnapshot {
            order_status: b'3' as i8, state: Some(OrderState::Resting), cancel_time: String::new(),
            ..native.clone()
        };
        let binding = Arc::new(InvestorRow::order_for_test(binding, "test", "investor", "funds", "     42"));
        routes.bind_local_order(1, venue, owner, Arc::clone(&binding))?;
        worker.local_orders.by_local.insert(local.clone(), owner);
        worker.local_orders.terminal.insert(owner, TerminalReceipt {
            context, raw_symbol: "rb2701".into(), local, offset: Offset::Open, native_quantity: 1,
            venue: Some((venue, binding)), filled: 0,
            canceled: Some((0, cancel_at)), rejected: false,
        });
        let fill = |system: &str, reference: &str| Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
            order_ref: reference.into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: system.into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: fill_time.unwrap_or("09:01:00").into(), trading_day: day.into(),
        }, "test", "investor"));
        // A terminal replay must obey the same cancellation quantity
        // contract as an ordinary native report. Both documented remaining
        // representations are accepted; impossible values are not duplicates.
        let receipt = &worker.local_orders.terminal[&owner];
        let mut replay = native;
        for remaining in [0, 1] {
            replay.remaining = remaining;
            receipt.verify_order(&replay, at)?;
        }
        for remaining in [-1, 2] {
            replay.remaining = remaining;
            assert!(receipt.verify_order(&replay, at).is_err());
        }
        if let Some(executed) = fill_time {
            use crate::close::{CloseBucket, CloseInventory, ClosePosition};
            use nautilus_model::enums::PositionSide;

            worker.physical.as_mut().unwrap().rebase(&[])?;
            let closing = |worker: &TraderWorker| {
                worker.native_close_available(id, day, CtpOrderSide::Sell, Offset::CloseToday)
            };
            assert_eq!(closing(&worker)?, Quantity::from(0));
            let original = fill("42", "101");
            let result = worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&original)));
            if !allowed {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("CTP private trade timestamp follows retained cancellation"), "{error:#}");
                assert!(events.try_recv().is_err());
                assert!(closing(&worker).is_err());
                routes.ensure_unclaimed_trade(1, trade)?;
                return Ok(());
            }
            result?;
            let ExecutionEvent::Report(ExecutionReport::Fill(report)) = events.try_recv()? else {
                anyhow::bail!("Expected the first late fill to become a standard report");
            };
            assert_eq!(report.trade_id, trade);
            assert_eq!(report.client_order_id, Some(owner));
            assert_eq!(report.commission, Money::from("2 CNY"));
            assert_eq!(report.ts_event, native_facts::event_time(day, executed)?);
            assert!(closing(&worker).is_err());

            let zero = CloseBucket { quantity: Quantity::from(0), reserved: Quantity::from(0) };
            let physical = [CloseInventory {
                instrument_id: id,
                side: PositionSide::Long,
                position: ClosePosition::Dated {
                    today: CloseBucket { quantity: Quantity::from(1), ..zero },
                    yesterday: zero,
                },
            }];
            replay.remaining = 1;
            let observed = |row| InvestorRow::order_for_test(row, "test", "investor", "funds", "     42");
            assert!(worker.install_physical_refresh(day, &[observed(replay.clone())], &physical, at).is_err());
            assert!(closing(&worker).is_err());
            let corrected = OrderSnapshot {
                order_status: b'0' as i8, state: Some(OrderState::Filled), traded: 1, remaining: 0,
                cancel_time: String::new(), ..replay
            };
            worker.install_physical_refresh(day, &[observed(corrected)], &physical, at)?;
            worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&original)))?;
            assert_eq!(closing(&worker)?, Quantity::from(1));
            assert!(events.try_recv().is_err());

            let mut conflict = original.trade().clone();
            conflict.price = Some(Decimal::from(3099));
            let conflict = Arc::new(InvestorRow::trade_for_test(conflict, "test", "investor"));
            let error = worker.observe_private(1, day, TraderPrivateEvent::Trade(at, conflict)).unwrap_err();
            assert!(error.to_string().contains("conflicting native trade identity"));
            assert!(closing(&worker).is_err());
            assert!(events.try_recv().is_err());
            return Ok(());
        }
        // The same TradeID is already awaiting an order with a different OrderSysID.
        let held_venue = order_id(id, day, "43")?;
        let pending = fill("43", "102");
        routes.retain_held_local(1, account, trade, held_venue, &pending, at,
            CommissionObservation::unknown())?;
        worker.pending_local = 1;
        let event = TraderPrivateEvent::Trade(at, fill("42", "101"));
        let error = worker.observe_private(1, day, event).unwrap_err();
        assert!(error.to_string().contains("conflicting held local trade identity"));
        assert!(events.try_recv().is_err());
        assert!(!worker.ready());
        routes.ensure_unclaimed_trade(1, trade)?;
        Ok(())
    }

    #[rstest::rstest]
    #[case::before_cancel("09:01:59", true, false)]
    #[case::at_cancel("09:02:00", true, false)]
    #[case::after_cancel("09:02:01", false, false)]
    #[case::fill_first_before_cancel("09:01:59", true, true)]
    #[case::fill_first_at_cancel("09:02:00", true, true)]
    #[case::fill_first_conflict("09:02:01", false, true)]
    fn pending_local_fill_respects_native_cancel_time(
        #[case] executed: &str,
        #[case] allowed: bool,
        #[case] fill_first: bool,
    ) -> Result<()> {
        use crate::{ctp_api::{OrderState, TraderSessionEvidence}, execution::commands::tests::contract};
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
        use tokio::sync::mpsc::unbounded_channel;

        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-CANCEL-PENDING-FILL");
        let day = "20261201";
        let observed = native_facts::event_time(day, "09:03:00")?;
        let canceled_at = native_facts::event_time(day, "09:02:00")?;
        let venue = order_id(id, day, "42")?;
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        let routes = Arc::new(ExecutionRoutes::default());
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, observed, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let mut physical = PhysicalAvailability::new(account, data.into());
        physical.rebase(&[])?;
        let rates = CommissionRateObservations::fixture_by_volume(day, id,
            native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3));
        let mut worker = test_worker(emitter, Some(rates), Arc::clone(&routes), physical);
        worker.baseline_day = Some(day.into());
        let quantity = if fill_first { 3 } else { 2 };
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(quantity),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), observed,
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        worker.local_orders.by_local.insert(local.clone(), owner);
        worker.local_orders.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: quantity, instrument,
            local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
        });
        let mut native = OrderSnapshot {
            local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity, traded: 0, remaining: quantity,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        let order_event = |row| TraderPrivateEvent::Order(observed, Arc::new(
            InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
        worker.observe_private(1, day, order_event(native.clone()))?;
        assert!(matches!(events.try_recv()?, ExecutionEvent::Order(OrderEventAny::Accepted(_))));
        native.state = Some(OrderState::Canceled);
        native.order_status = b'5' as i8;
        native.traded = quantity - 1;
        native.remaining = 1;
        native.cancel_time = "09:02:00".into();
        let cancel_event = order_event(native);
        let available = |worker: &TraderWorker| worker.native_close_available(id, day, CtpOrderSide::Sell, Offset::CloseToday);
        assert_eq!(available(&worker)?, Quantity::from(0));
        let row = Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: executed.into(), trading_day: day.into(),
        }, "test", "investor"));
        let trade_id = native_facts::trade_id(id, day, &row.trade_id)?;
        let event = TraderPrivateEvent::Trade(observed, Arc::clone(&row));
        if fill_first {
            worker.observe_private(1, day, event.clone())?;
            let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected the local fill before cancellation");
            };
            assert_eq!(fill.trade_id, trade_id);
            assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
            let earlier = TradeSnapshot { trade_id: "76".into(), time: "09:01:58".into(), ..row.trade().clone() };
            let earlier_id = native_facts::trade_id(id, day, &earlier.trade_id)?;
            worker.observe_private(1, day, TraderPrivateEvent::Trade(observed,
                Arc::new(InvestorRow::trade_for_test(earlier, "test", "investor"))))?;
            let ExecutionEvent::Order(OrderEventAny::Filled(earlier)) = events.try_recv()? else {
                anyhow::bail!("Expected the earlier execution to be delivered");
            };
            assert_eq!(earlier.trade_id, earlier_id);
            assert_eq!(available(&worker)?, Quantity::from(2));
            let result = worker.observe_private(1, day, cancel_event.clone());
            if allowed {
                result?;
                let ExecutionEvent::Order(OrderEventAny::Canceled(canceled)) = events.try_recv()? else {
                    anyhow::bail!("Expected cancellation after the fill");
                };
                assert_eq!((canceled.client_order_id, canceled.ts_event), (owner, canceled_at));
                assert_eq!(worker.local_orders.terminal[&owner].filled, 2);
                worker.observe_private(1, day, cancel_event)?;
                worker.observe_private(1, day, event)?;
                assert_eq!(available(&worker)?, Quantity::from(2));
            } else {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("CTP cancellation timestamp precedes retained fill"), "{error:#}");
                let order = &worker.local_orders.orders[&owner];
                assert_eq!((order.filled, order.canceled, order.cancel_emitted), (2, None, false));
                assert!(!worker.local_orders.terminal.contains_key(&owner));
                assert!(available(&worker).is_err());
            }
            assert!(events.try_recv().is_err());
            return Ok(());
        }
        worker.observe_private(1, day, cancel_event)?;
        assert_eq!(worker.local_orders.orders[&owner].canceled, Some((1, canceled_at)));
        assert_eq!(worker.local_orders.orders[&owner].filled, 0);
        assert!(events.try_recv().is_err());
        if allowed {
            worker.observe_private(1, day, event.clone())?;
            let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected fill before the cancellation");
            };
            assert_eq!((fill.client_order_id, fill.venue_order_id, fill.trade_id, fill.last_qty),
                (owner, venue, trade_id, Quantity::from(1)));
            assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
            assert_eq!(fill.commission, Some(Money::from("2 CNY")));
            let ExecutionEvent::Order(OrderEventAny::Canceled(canceled)) = events.try_recv()? else {
                anyhow::bail!("Expected cancellation after the fill");
            };
            assert_eq!((canceled.client_order_id, canceled.ts_event), (owner, canceled_at));
            assert_eq!(worker.local_orders.terminal[&owner].filled, 1);
            worker.observe_private(1, day, event)?;
            assert_eq!(available(&worker)?, Quantity::from(1));
        } else {
            // Verify the quantity before observe_private's existing error
            // handling deliberately invalidates the inventory projection.
            let order = worker.local_orders.orders.get_mut(&owner).unwrap();
            let identity = native_facts::TradeIdentity::new(row.trade(), id)?;
            let result = order.fill(&worker.emitter, worker.physical.as_mut().unwrap(),
                &mut worker.unknown_fee, worker.rates.as_deref(), observed, &row, identity, None, (&routes, 1));
            let error = result.unwrap_err();
            assert!(error.to_string().contains("CTP local trade timestamp follows retained cancellation"), "{error:#}");
            assert_eq!(available(&worker)?, Quantity::from(0));
            let error = worker.observe_private(1, day, event).unwrap_err();
            assert!(error.to_string().contains("CTP local trade timestamp follows retained cancellation"), "{error:#}");
            let order = &worker.local_orders.orders[&owner];
            assert_eq!((order.filled, order.fill_count, order.cancel_emitted), (0, 0, false));
            assert!(!worker.local_orders.terminal.contains_key(&owner));
            assert!(available(&worker).is_err());
            routes.ensure_unclaimed_trade(1, trade_id)?;
        }
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn local_held_trade_keeps_first_fee_and_duplicate_does_not_reprice() -> Result<()> {
        use crate::ctp_api::{OrderState, TraderSessionEvidence};
        use nautilus_model::reports::ExecutionMassStatus;
            use crate::execution::commands::tests::contract;
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::enums::AccountType;
        use tokio::sync::mpsc::unbounded_channel;

        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-HELD");
        let day = "20261201";
        let at = native_facts::event_time(day, "09:02:00")?;
        let venue = order_id(id, day, "42")?;
        let trade_id = native_facts::trade_id(id, day, "75")?;
        let fee = Money::from("2 CNY");
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        let routes = Arc::new(ExecutionRoutes::default());
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let physical = PhysicalAvailability::new(account, data.into());
        let mut worker = test_worker(emitter, Some(CommissionRateObservations::fixture_by_volume(day, id,
            native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(2), Decimal::from(3))), Arc::clone(&routes), physical);
        worker.baseline_day = Some(day.into());
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        worker.local_orders.by_local.insert(local.clone(), owner);
        worker.local_orders.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: 1, instrument,
            local: local.clone(), insert: None, cancel: None, first_cancel_reserved: false, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false,
            rejected: false,
        });
        let row = Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
        }, "test", "investor"));
        assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, None);
        assert!(routes.ensure_query_estimate_scope(1, account).is_err());
        let query_rows = vec![row.as_ref().clone()];
        let query = || reports::independent_fill_reports(
            &query_rows, day, at, &cache, ClientId::from("CTP"), account, None,
            Some((&routes, 1)), reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() });
        assert!(query().is_err());
        worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
        assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, Some(fee));
        assert_eq!(query()?[0].commission, fee);
        let (retained, _, commission) = routes.held_local(1, account, trade_id, venue)?;
        assert!(Arc::ptr_eq(&retained, &row));
        assert_eq!(commission.fee, Some(fee));
        assert!(events.try_recv().is_err());
        // Deliberately change fixture evidence: neither the duplicate
        // observation nor later association may use the replacement.
        worker.rates = Some(Arc::new(CommissionRateObservations::fixture_by_volume(day, id,
            native_facts::event_time(day, "08:59:59")?.as_u64(), Decimal::from(9), Decimal::from(3))));
        worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
        assert_eq!(worker.pending_local, 1);
        assert_eq!(routes.local_pending(1, venue)?, vec![trade_id]);
        let (retained, _, commission) = routes.held_local(1, account, trade_id, venue)?;
        assert!(Arc::ptr_eq(&retained, &row));
        assert_eq!(commission.fee, Some(fee));
        let native = OrderSnapshot {
            local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        worker.observe_private(1, day, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(native, "test", "investor", "funds", "     42"))))?;
        assert_eq!(worker.pending_local, 0);
        assert!(routes.local_pending(1, venue)?.is_empty());
        assert!(routes.held_local(1, account, trade_id, venue).is_err());
        assert!(worker.local_orders.terminal.contains_key(&owner));
        let mut fills = 0;
        while let Ok(event) = events.try_recv() {
            if let ExecutionEvent::Order(OrderEventAny::Filled(fill)) = event {
                assert_eq!(fill.commission, Some(fee));
                fills += 1;
            }
        }
        assert_eq!(fills, 1);
        assert_eq!(query()?[0].commission, fee);
        assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, Some(fee));
        let mut unknown = row.trade().clone();
        unknown.trade_id = "76".into();
        let unknown_id = native_facts::trade_id(id, day, "76")?;
        let unknown_native = Arc::new(InvestorRow::trade_for_test(unknown.clone(), "test", "investor"));
        routes.retain_held_local(1, account, unknown_id, venue, &unknown_native, at, CommissionObservation::unknown())?;
        assert!(routes.query_commission(1, account, unknown_id, venue, &unknown).is_err());
        assert!(routes.retain_held_local(1, account, unknown_id, venue, &unknown_native, at,
            CommissionObservation { fee: Some(fee), ..CommissionObservation::unknown() }).is_err());
        worker.observe_private(1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)))?;
        assert!(events.try_recv().is_err());
        assert_eq!(routes.trade_coverage(1, account, trade_id, venue, row.trade())?, Some(TradeCoverage::LocalEnqueued));
        let mut conflict = row.trade().clone();
        conflict.quantity = 2;
        assert!(routes.trade_coverage(1, account, trade_id, venue, &conflict).is_err());
        assert!(routes.trade_coverage(1, account, trade_id, order_id(id, day, "43")?, row.trade()).is_err());

        // A first native fee survives failure to enqueue. It is not a
        // delivered fill and a second attempt cannot overwrite or resend it.
        drop(events);
        let mut failed = row.trade().clone();
        failed.trade_id = "77".into();
        let failed_id = native_facts::trade_id(id, day, "77")?;
        let failed_native = Arc::new(InvestorRow::trade_for_test(failed.clone(), "test", "investor"));
        let fill = |commission| OrderFilled::new(
            trader, StrategyId::from("CTP-001"), id, owner, venue, account,
            failed_id, OrderSide::Buy, nautilus_model::enums::OrderType::Limit,
            Quantity::from(1), Price::from("3100"), Currency::CNY(),
            LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
            None, commission, None,
        );
        assert!(routes.enqueue_local_fill(1, &worker.emitter, &failed_native, fill(Some(fee))).is_err());
        assert_eq!(routes.trade_coverage(1, account, failed_id, venue, &failed)?,
            Some(TradeCoverage::LocalObserved));
        assert_eq!(routes.query_commission(1, account, failed_id, venue, &failed)?, Some(fee));
        assert!(routes.enqueue_local_fill(1, &worker.emitter, &failed_native,
            fill(Some(Money::from("9 CNY")))).is_err());
        assert_eq!(routes.query_commission(1, account, failed_id, venue, &failed)?, Some(fee));
        Ok(())
    }


}
