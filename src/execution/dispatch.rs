//! Standard command/event translation. Native-send admission is not public
//! configuration, and normal factories cannot enable it.
//! Core owns Order/Position state; retain native attribution and emitted facts only.

use std::{collections::{HashMap, HashSet}, sync::Arc};
use anyhow::{Context, Result, ensure};
use nautilus_common::{messages::{DataEvent, ExecutionReport, execution::CancelOrder}, live::sender::EventSender};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter, failure::CommandFailure};
use nautilus_model::{
    data::Data,
    enums::{LiquiditySide, OrderSide, OrderStatus},
    events::{OrderAccepted, OrderCancelRejected, OrderCanceled, OrderEventAny, OrderFilled, OrderRejected, OrderSubmitted},
    identifiers::{AccountId, ClientOrderId, InstrumentId, TradeId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::OrderStatusReport,
    types::{Currency, Quantity},
};
use rust_decimal::Decimal;
use crate::{close::CloseAvailability, common::enums::{CtpExchange, split_future_id}, ctp_api::{
    CommandAttempt, CtpOrderSide, InvestorRow, LocalOrderIdentity, Offset, OrderSnapshot,
    RateFacts, ReplyEvidence, TradeSnapshot, TraderPrivateEvent, TraderSession,
}};
use super::{commission::{CommissionObservation, CommissionPolicy}, commands::{PreparedOrder, deny_submit, deny_cancel},
    inventory::{PhysicalInventory, closing_side}, reconciliation::{self, order_id}, routing::ReportRoutes};

/// Keep the isolated native command subset independent of broader report
/// representability. A readable order status is not a new send permission.
fn native_order_report(row: &OrderSnapshot, account: AccountId, observed: UnixNanos,
    instrument: &InstrumentAny, canceled: Option<(i32, UnixNanos)>) -> Result<OrderStatusReport> {
    ensure!(row.state.is_some(), "CTP native command status not verified");
    reconciliation::order_report_with_cancel_witness(row, account, observed, instrument, canceled)
}

// R1 bounds, not production capacity or eviction policies.
const MAX_ORDERS: usize = 4096;
const MAX_TERMINAL_RECEIPTS: usize = 4096;
const MAX_HELD_TRADES: usize = 256;
const MAX_TRADES_PER_ORDER: usize = 4096;
// Temporary isolated-profile bound, not an eviction policy. Unresolved
// attempts and verified rejection witnesses are never evicted by time.
const MAX_COMMAND_ATTEMPTS: usize = MAX_ORDERS * 2;

struct HeldLocalTrade {
    received: UnixNanos,
    observation: Arc<InvestorRow<TradeSnapshot>>,
    commission: CommissionObservation,
}


fn now() -> UnixNanos { get_atomic_clock_realtime().get_time_ns() }

pub(super) struct Dispatch {
    emitter: ExecutionEventEmitter,
    profile: CommissionPolicy,
    baseline_day: Option<String>,
    inventory: PhysicalInventory,
    inventory_valid: bool,
    data_sender: EventSender<DataEvent>,
    // Publication watermark only. No duplicate economic snapshot.
    published_day: Option<String>,
    published_valid: bool,
    orders: HashMap<ClientOrderId, Tracked>,
    terminal: HashMap<ClientOrderId, TerminalReceipt>,
    // Native protocol identity indexes only; no copied Core order state.
    by_local: HashMap<LocalOrderIdentity, ClientOrderId>,
    by_request: HashMap<i32, ClientOrderId>,
    by_venue: HashMap<VenueOrderId, ClientOrderId>,
    by_wire: HashMap<(CtpExchange, String), InstrumentId>,
    // A historical unknown fee remains an exposure gate even after terminal.
    unknown_fee: bool,
    // A trade may arrive before its order. Wait for the exact venue identity,
    // not merely OrderRef (which has no session identity in a trade row).
    held: HashMap<VenueOrderId, Vec<HeldLocalTrade>>,
}

struct Tracked {
    context: OrderContext,
    offset: Offset,
    native_quantity: i32,
    instrument: InstrumentAny,
    // Native identity survives the request that originally created it.
    local: LocalOrderIdentity,
    insert: Option<CommandAttempt>,
    cancel: Option<(UUID4, CommandAttempt)>,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    // A query can prove a native selector without proving that Core has
    // consumed its report. Subsequent acceptance/cancel status uses the
    // idempotent report route, not a second typed lifecycle transition.
    query_binding: bool,
    acceptance_report_pending: bool,
    cancel_report: Option<OrderStatusReport>,
    // Successfully enqueued typed fills, not another native fact map.
    trades: HashSet<TradeId>,
    filled: i64,
    canceled: Option<(i32, UnixNanos)>,
    cancel_emitted: bool,
    rejected: bool,
    // Retain verified protocol evidence by request, not a sticky order flag.
    // A rejection of one action does not reject later cancellation actions.
    rejected_cancels: HashMap<i32, (CommandAttempt, i32)>,
}

impl Dispatch {
    pub(super) fn new(emitter: ExecutionEventEmitter, profile: CommissionPolicy,
        data_sender: EventSender<DataEvent>) -> Self {
        Self { emitter, profile, baseline_day: None, inventory: PhysicalInventory::default(), inventory_valid: false, data_sender, published_day: None, published_valid: false,
            orders: HashMap::new(), terminal: HashMap::new(), by_local: HashMap::new(), by_request: HashMap::new(),
            by_venue: HashMap::new(), by_wire: HashMap::new(),
            unknown_fee: false, held: HashMap::new() }
    }

    pub(super) fn ready(&self) -> bool { self.baseline_day.is_some() }

    /// Isolated send admission, independent of restored order ownership.
    /// Native coverage seeds the OrderRef allocator; Core owns history.
    pub(super) fn install_routes(&mut self, session: &mut TraderSession,
        coverage: &crate::ctp_api::ExecutionCoverage, unknown_fee: bool,
        instruments: Vec<InstrumentId>, physical: Option<PhysicalInventory>) -> Result<()> {
        ensure!(!self.ready() && self.orders.is_empty() && self.terminal.is_empty() && self.by_request.is_empty()
            && self.held.is_empty(), "CTP native routes already installed or contaminated");
        coverage.ensure_current()?;
        session.seed_order_refs(coverage)?;
        coverage.ensure_current()?;
        self.inventory_valid = physical.is_some();
        self.inventory = physical.unwrap_or_default();
        for id in instruments { self.inventory.ensure_contract(id); }
        self.unknown_fee = unknown_fee;
        self.baseline_day = Some(coverage.login_trading_day.clone());
        self.publish_availability()
    }

    pub(super) fn invalidate_availability(&mut self) -> Result<()> {
        self.baseline_day = None;
        self.inventory_valid = false;
        self.publish_availability()
    }

    fn suspend_inventory(&mut self) -> Result<()> {
        self.inventory_valid = false;
        self.publish_availability()
    }

    fn publish_availability(&mut self) -> Result<()> {
        let Some(day) = self.baseline_day.clone().or_else(|| self.published_day.clone()) else {
            return Ok(());
        };
        let valid = self.baseline_day.is_some() && self.inventory_valid && self.held.is_empty();
        let mut changed = self.inventory.take_changes();
        if valid != self.published_valid || self.published_day.as_deref() != Some(day.as_str()) {
            // Every published contract must be invalidated (or revalidated)
            // when account coverage changes. Ordinary deltas publish only
            // the affected contracts, not the account's entire inventory.
            changed.extend(self.inventory.instruments());
        }
        let mut instruments: Vec<_> = changed.into_iter().collect();
        instruments.sort_unstable();
        for instrument_id in instruments {
            let inventory = if valid && self.inventory.has_contract(instrument_id) {
                Some(self.inventory.observation(instrument_id)?)
            } else { None };
            let at = now();
            let observation = CloseAvailability {
                account_id: self.emitter.account_id(), instrument_id,
                trading_day: day.clone(), inventory, ts_event: at, ts_init: at,
            };
            if let Err(error) = self.data_sender.send(DataEvent::Data(Data::Custom(observation.into_custom_data()))) {
                self.baseline_day = None;
                return Err(error.into());
            }
        }
        self.published_day = Some(day);
        self.published_valid = valid;
        Ok(())
    }

    /// A snapshot cannot be rebased over an unresolved local submit,
    /// cancel attempt, delayed fill, or held trade. No query is an ACK.
    pub(super) fn needs_physical_refresh(&self) -> bool {
        self.ready() && !self.inventory_valid && self.held.is_empty()
            && self.orders.values().all(|order| order.venue.is_some()
                && order.canceled.is_none() && order.cancel.is_none()
                && !order.acceptance_report_pending)
    }

    /// Rebase only the covered physical directions. All tracked cumulative
    /// executions must already be delivered, and every active local
    /// commitment must occur in the same native order observation.
    /// Retain the old contract scope so previously published rows can be
    /// explicitly revalidated, including zero positions after a close.
    pub(super) fn refresh_physical(&mut self, day: &str,
        rows: &[InvestorRow<OrderSnapshot>], physical: &[crate::close::CloseInventory],
        observed: UnixNanos) -> Result<()> {
        ensure!(self.needs_physical_refresh() && self.baseline_day.as_deref() == Some(day),
            "CTP physical rebase has unresolved native activity or stale day");
        let mut by_local = HashMap::new();
        for observation in rows {
            let row = observation.order();
            if !self.by_local.contains_key(&row.local) { continue; }
            ensure!(by_local.insert(&row.local, observation).is_none(),
                "CTP duplicate local order in physical rebase");
        }
        for order in self.orders.values() {
            let observation = by_local.get(&order.local).context("CTP working local order absent from physical rebase")?;
            let row = observation.order();
            let (venue, prior) = order.venue.as_ref().context("CTP unbound local order during physical rebase")?;
            let report = native_order_report(row, self.emitter.account_id(), observed, &order.instrument, order.canceled)?;
            reconciliation::check_report_terms(&order.context, &report)?;
            ensure!(row.trading_day == day && row.offset == Some(order.offset)
                && report.venue_order_id == *venue && prior.raw_system_id() == observation.raw_system_id()
                && i64::from(row.traded) == order.filled
                && matches!(report.order_status, OrderStatus::Accepted | OrderStatus::PartiallyFilled),
                "CTP physical rebase crosses undelivered or conflicting local execution facts");
        }
        for receipt in self.terminal.values() {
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
        let mut projection = PhysicalInventory::from_baseline(physical)?;
        for id in self.inventory.instruments() { projection.retain_publication_scope(id); }
        self.inventory = projection;
        self.inventory_valid = true;
        self.publish_availability()
    }

    /// Physical admission reads the same incremental inventory as publication.
    /// No history scan. Unknown day or unassociated callback blocks sending.
    fn native_close_available(&self, instrument: InstrumentId, day: &str,
        side: CtpOrderSide, offset: Offset) -> Result<Quantity> {
        ensure!(self.baseline_day.as_deref() == Some(day)
            && self.inventory_valid && self.held.is_empty(), "CTP physical inventory is not covered");
        self.inventory.available(instrument, closing_side(side), offset)
    }

    /// Only read-only rate acquisition may suspend. A false result means
    /// the command already received its local denial; no native send follows.
    pub(super) async fn prepare_submission_rates(&mut self, session: &mut TraderSession, prepared: &PreparedOrder,
        routes: &ReportRoutes, epoch: u64, rates: &mut Option<Arc<RateFacts>>,
        timeout: std::time::Duration,
    ) -> Result<bool> {
        let day = session.login_trading_day()?.to_owned();
        // First acquire missing facts for a previously unconfigured
        // contract, before an opening order in the existing observed-rate
        // fixture profile. Do not delay a risk-reducing close, turn an
        // unavailable route into an available one, or refresh a known fee
        // retroactively. Ordinary public native send remains disabled.
        let id = prepared.instrument.id();
        if self.profile.requires_rate() && prepared.native.offset == Offset::Open
            && self.baseline_day.as_deref() == Some(day.as_str())
            && !self.unknown_fee && self.held.is_empty()
            && self.orders.len() < MAX_ORDERS && self.terminal.len() < MAX_TERMINAL_RECEIPTS
            && self.by_request.len() < MAX_COMMAND_ATTEMPTS
            && !self.orders.contains_key(&prepared.context.identity.client_order_id)
            && !self.terminal.contains_key(&prepared.context.identity.client_order_id)
            && !rates.as_deref().is_some_and(|rates| rates.has_contract(id, &day))
        {
            let prior = rates.clone();
            // The callback consumer sees only the prior observations
            // throughout pacing and both native queries. Never use a rate
            // newly received during this query to reprice a private fill.
            let result = {
                let mut consume = |event| self.observe_routed(routes, epoch, &day, event, prior.as_deref());
                session.query_missing_commission(prior.as_deref(), id, timeout, &mut consume).await
            };
            match result {
                Ok(Some(facts)) => {
                    if let Err(error) = routes.ensure_healthy(epoch) {
                        deny_submit(&self.emitter, &prepared.context, "CTP route changed during commission query")?;
                        return Err(error);
                    }
                    if !session.health().is_transport_valid() {
                        deny_submit(&self.emitter, &prepared.context, "CTP session changed during commission query")?;
                        anyhow::bail!("CTP session changed during commission query");
                    }
                    *rates = Some(Arc::new(facts));
                }
                Ok(None) => {
                    deny_submit(&self.emitter, &prepared.context, "CTP commission query completed without a rate")?;
                    log::warn!("CTP commission query completed without a rate for {id}");
                    routes.ensure_healthy(epoch)?;
                    ensure!(session.health().is_transport_valid() && self.ready(),
                        "CTP session changed during empty commission query");
                    return self.publish_availability().map(|()| false);
                }
                Err(error) => {
                    // No insert has been attempted for the current order.
                    deny_submit(&self.emitter, &prepared.context, "CTP independent commission query failed")?;
                    log::warn!("CTP commission acquisition failed for {id}: {error:#}");
                    if !session.health().is_transport_valid() || !self.ready()
                        || routes.ensure_healthy(epoch).is_err() {
                        return Err(error);
                    }
                    return self.publish_availability().map(|()| false);
                }
            }
        }
        Ok(true)
    }

    /// Synchronous handoff: no await between the native association,
    /// Submitted event and SDK call. Never cancel or retry this operation
    /// based on a shutdown signal after it has started.
    pub(super) fn submit(&mut self, session: &mut TraderSession, prepared: PreparedOrder, rate_facts: Option<&RateFacts>) -> Result<()> {
        // Re-evaluate the original admission conditions after queries and
        // private callbacks. This is not an admission bypass.
        self.submit_inner(session, prepared, rate_facts)?;
        self.publish_availability()
    }

    fn submit_inner(&mut self, session: &mut TraderSession, prepared: PreparedOrder, rate_facts: Option<&RateFacts>) -> Result<()> {
        let PreparedOrder { context, native, instrument } = prepared;
        let i = context.identity;
        // Core normally prevents duplicate dispatch. A duplicate here must
        // never emit a Denied event against the already-dispatched order.
        ensure!(!self.orders.contains_key(&i.client_order_id) && !self.terminal.contains_key(&i.client_order_id), "CTP duplicate dispatch of an existing order");
        if !self.ready() || self.baseline_day.as_deref() != Some(session.login_trading_day()?)
            || !self.held.is_empty() || self.orders.len() >= MAX_ORDERS
            || self.terminal.len() >= MAX_TERMINAL_RECEIPTS || self.by_request.len() >= MAX_COMMAND_ATTEMPTS {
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
        if self.profile.requires_rate() && offset == Offset::Open {
            let applicable = rate_facts.context("Missing CTP rate observations")
                .and_then(|rates| self.profile.estimate_commission(rates, native.instrument,
                    session.login_trading_day()?,
                    offset, native.price, instrument.multiplier().as_decimal(), native.quantity as u32));
            if applicable.is_err() {
                return deny_submit(&self.emitter, &context, "CTP opening commission rate unavailable");
            }
        }
        let native_quantity = native.quantity;
        let native_side = native.side;
        let raw_symbol = instrument.raw_symbol();
        let wire = (split_future_id(&i.instrument_id)?.1, raw_symbol.to_string());
        ensure!(self.by_wire.get(&wire).is_none_or(|id| *id == i.instrument_id),
            "Ambiguous CTP native contract");
        let result = session.dispatch_insert(native, raw_symbol.as_str(), |insert| {
            ensure!(!self.by_request.contains_key(&insert.id()) && !self.by_local.contains_key(insert.local()),
                "Duplicate native submit identity");
            // Reserve before submission delivery. If the event cannot even
            // be enqueued, no native request is sent and the reservation is
            // rolled back. No fallible operation follows association commit.
            self.inventory.reserve(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
            let at = now();
            if let Err(error) = self.emitter.try_send_order_event(OrderEventAny::Submitted(OrderSubmitted::new(
                self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                self.emitter.account_id(), UUID4::new(), at, at,
            ))) {
                self.inventory.release(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
                return Err(error);
            }
            self.by_request.insert(insert.id(), i.client_order_id);
            self.by_local.insert(insert.local().clone(), i.client_order_id);
            self.by_wire.insert(wire, i.instrument_id);
            self.orders.insert(i.client_order_id, Tracked {
                context, offset, native_quantity, instrument, local: insert.local().clone(),
                insert: Some(insert), cancel: None, venue: None,
                query_binding: false, acceptance_report_pending: false, cancel_report: None,
                trades: HashSet::new(), filled: 0, canceled: None, cancel_emitted: false, rejected: false,
                rejected_cancels: HashMap::new(),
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

    pub(super) fn cancel(&mut self, session: &mut TraderSession, routes: &super::routing::ReportRoutes,
        epoch: u64, cmd: CancelOrder) -> Result<()> {
        if self.ready() && !self.orders.contains_key(&cmd.client_order_id)
            && !self.terminal.contains_key(&cmd.client_order_id)
        {
            let day = self.baseline_day.as_deref().context("CTP execution not ready")?;
            return routes.cancel(epoch, day, session, &self.emitter, cmd);
        }
        let result = (|| -> Result<i32> {
            ensure!(self.ready(), "CTP execution not ready");
            ensure!(self.by_request.len() < MAX_COMMAND_ATTEMPTS,
                "CTP native command correlation capacity exhausted");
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
                // Request IDs are allocated monotonically by the native session.
                self.by_request.insert(attempt.id(), cmd.client_order_id);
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

    /// A client-only query is possible only while this native generation
    /// retains its exact submit selector. No matching on price/side/quantity,
    /// no invented OrderSysID, no claim that absence is terminal.
    pub(super) fn project_pending_query(&mut self, context: &OrderContext,
        rows: &[InvestorRow<OrderSnapshot>], day: &str, observed: UnixNanos) -> Result<OrderStatusReport> {
        let id = context.identity.client_order_id;
        ensure!(self.baseline_day.as_deref() == Some(day), "CTP pending query outside native generation");
        let order = self.orders.get_mut(&id).context("CTP pending order has no active native selector")?;
        ensure!(order.context == *context && order.insert.is_some() && !order.rejected,
            "CTP pending query context or native attempt mismatch");
        let mut matching = rows.iter().filter(|row| row.local == order.local);
        let row = matching.next().context("CTP pending order not observed; outcome remains unresolved")?;
        ensure!(matching.next().is_none() && row.trading_day == day && row.offset == Some(order.offset),
            "CTP pending query has conflicting local identity or day");
        ensure!(row.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP pending query has no reportable venue identity");
        let mut report = native_order_report(row.order(), self.emitter.account_id(), observed, &order.instrument, order.canceled)?;
        reconciliation::check_report_terms(context, &report)?;
        ensure!(i64::from(row.traded) >= order.filled && order.canceled.is_none_or(|(qty, at)|
            report.order_status == OrderStatus::Canceled && qty == row.traded && at == report.ts_last),
            "CTP pending query conflicts with delivered native facts");
        let venue = report.venue_order_id;
        ensure!(self.by_venue.get(&venue).is_none_or(|owner| *owner == id)
            && !self.held.contains_key(&venue), "CTP pending query overlaps unresolved native trade or other owner");
        if let Some((bound, prior)) = &order.venue {
            ensure!(*bound == venue && prior.raw_system_id() == row.raw_system_id(),
                "CTP pending query changes a proven venue selector");
        } else {
            order.venue = Some((venue, Arc::new(row.clone())));
            order.query_binding = true;
            order.acceptance_report_pending = true;
            self.by_venue.insert(venue, id);
        }
        report.client_order_id = Some(id);
        if report.order_status == OrderStatus::Canceled {
            order.observe_cancel(&mut self.inventory, &mut self.inventory_valid, row.traded, report.ts_last)?;
            if order.query_binding { order.cancel_report = Some(report.clone()); }
        }
        self.publish_availability()?;
        Ok(report)
    }

    pub(super) fn query_cancellation(&self, venue: VenueOrderId)
        -> Option<(&OrderSnapshot, (i32, UnixNanos))> {
        let id = self.by_venue.get(&venue)?;
        let (native, canceled) = if let Some(order) = self.orders.get(id) {
            (order.venue.as_ref()?, order.canceled?)
        } else {
            let receipt = self.terminal.get(id)?;
            (receipt.venue.as_ref()?, receipt.canceled?)
        };
        Some((native.1.order(), canceled))
    }

    pub(super) fn mark_pending_report_enqueued(&mut self, report: &OrderStatusReport) -> Result<()> {
        if let Some(id) = report.client_order_id
            && let Some(order) = self.orders.get_mut(&id)
        {
            order.acceptance_report_pending = false;
        }
        if report.order_status == OrderStatus::Canceled {
            self.mark_query_cancel_enqueued(report.venue_order_id)?;
        }
        Ok(())
    }

    /// The same authoritative terminal fact may be observed by a scoped
    /// query rather than SPI. Apply only the physical commitment delta here;
    /// Core receives the normal report through its existing reconciliation.
    pub(super) fn observe_query_rows<'a>(&mut self, rows: impl IntoIterator<Item = &'a OrderSnapshot>, observed: UnixNanos) -> Result<()> {
        let result = (|| -> Result<()> {
            for row in rows {
                let Some(&id) = self.by_local.get(&row.local) else {
                    // Native instrument query scope is wider than our
                    // command ownership. Do not guess an association.
                    if row.traded != 0 || row.offset != Some(Offset::Open) {
                        self.inventory_valid = false;
                    }
                    continue;
                };
                if let Some(receipt) = self.terminal.get(&id) {
                    receipt.verify_order(row, observed)?;
                    continue;
                }
                let order = self.orders.get_mut(&id).context("CTP native local index conflict")?;
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str())
                    && reconciliation::matches_native(&order.instrument, &row.instrument, &row.exchange)?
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
                ensure!(order.venue.as_ref().is_some_and(|(venue, _)| *venue == report.venue_order_id)
                    && !order.rejected && row.traded as i64 >= order.filled,
                    "CTP scoped query conflicts with retained execution facts");
                if report.order_status == OrderStatus::Canceled {
                    order.observe_cancel(&mut self.inventory, &mut self.inventory_valid, row.traded, report.ts_last)?;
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
    pub(super) fn mark_query_cancel_enqueued(&mut self, venue: VenueOrderId) -> Result<()> {
        if let Some(order) = self.by_venue.get(&venue).and_then(|id| self.orders.get_mut(id))
            && order.canceled.is_some_and(|(c, _)| i64::from(c) == order.filled)
        {
            order.cancel_emitted = true;
        }
        if let Some(id) = self.by_venue.get(&venue).copied() { self.retire(id)?; }
        Ok(())
    }

    fn retire(&mut self, id: ClientOrderId) -> Result<()> {
        if self.orders.get(&id).is_some_and(Tracked::is_terminal) {
            ensure!(self.terminal.len() < MAX_TERMINAL_RECEIPTS, "CTP terminal receipt capacity exhausted");
            let order = self.orders.remove(&id).expect("selected terminal order");
            self.terminal.insert(id, TerminalReceipt::from(order));
        }
        Ok(())
    }

    /// One routing decision for every callback. In particular, the
    /// absence of a tracked association is not evidence of external
    /// ownership when a pending submit or conflicting selector exists.
    fn owns_event(&self, routes: &ReportRoutes, epoch: u64, event: &TraderPrivateEvent) -> Result<bool> {
        match event {
            TraderPrivateEvent::Command(..) => Ok(true),
            TraderPrivateEvent::Order(_, observation) => {
                let row = observation.order();
                if self.by_local.contains_key(&row.local) { return Ok(true); }
                ensure!(!row.system_id.is_empty(), "CTP unbound private order lacks venue identity");
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                if let Some(id) = self.by_wire.get(&(exchange, row.instrument.clone())) {
                    let venue = order_id(*id, &row.trading_day, &row.system_id)?;
                    ensure!(!self.by_venue.contains_key(&venue),
                        "CTP private order local selector conflicts with known venue");
                    ensure!(row.local.is_complete() || !self.orders.values().any(|order|
                        order.instrument.id() == *id && order.venue.is_none()),
                        "CTP incomplete local selector overlaps an unresolved submit");
                }
                Ok(false)
            }
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                let Some(id) = self.by_wire.get(&(exchange, row.instrument.clone())) else { return Ok(false); };
                let venue = order_id(*id, &row.trading_day, &row.system_id)?;
                if routes.has_order_witness(epoch, venue)? {
                    ensure!(!self.by_venue.contains_key(&venue), "CTP venue has conflicting native owners");
                    return Ok(false);
                }
                if self.by_venue.contains_key(&venue) { return Ok(true); }
                Ok(self.orders.values().any(|order| order.instrument.id() == *id
                    && order.venue.is_none() && !order.rejected && order.local.order_ref == row.order_ref))
            }
        }
    }

    pub(super) fn observe_routed(&mut self, routes: &super::routing::ReportRoutes,
        epoch: u64, day: &str, event: TraderPrivateEvent, rate_facts: Option<&RateFacts>) -> Result<()> {
        let result = (|| -> Result<()> {
            ensure!(self.baseline_day.as_deref() == Some(day), "CTP private event before isolated startup or outside native day");
            match &event {
                TraderPrivateEvent::Order(_, observation) => ensure!(observation.trading_day == day,
                    "CTP private order outside native day"),
                TraderPrivateEvent::Trade(_, observation) => ensure!(observation.trading_day == day,
                    "CTP private trade outside native day"),
                TraderPrivateEvent::Command(..) => {},
            }
            let tracked = self.owns_event(routes, epoch, &event)?;
            if let TraderPrivateEvent::Trade(at, observation) = &event {
                let row = observation.trade();
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                if let Some(instrument) = self.by_wire.get(&(exchange, row.instrument.clone())) {
                    let venue = order_id(*instrument, &row.trading_day, &row.system_id)?;
                    let trade = reconciliation::trade_id(*instrument, &row.trading_day, &row.trade_id)?;
                    // Local trade-before-order witnesses are also claims,
                    // including before a late fill takes the terminal report path.
                    for (held_venue, held) in &self.held {
                        for prior in held {
                            let prior = prior.observation.trade();
                            if prior.exchange == row.exchange && prior.instrument == row.instrument
                                && prior.trading_day == row.trading_day && prior.trade_id == row.trade_id
                            {
                                ensure!(tracked && *held_venue == venue && prior == row,
                                    "CTP conflicting held local trade identity");
                                // The first observation already owns this
                                // pending trade. Association releases it,
                                // never a repeated native callback.
                                return Ok(());
                            }
                        }
                    }
                    if let Some(id) = self.by_venue.get(&venue)
                        && let Some(receipt) = self.terminal.get(id)
                        && !receipt.trades.contains(&trade)
                    {
                        ensure!(!routes.verify_local_trade(epoch, self.emitter.account_id(), trade, venue, row)?,
                            "CTP recovered trade conflicts with tracked trade identity");
                        let (_, native) = receipt.venue.as_ref().context("Missing recovered venue selector")?;
                        let result = routes.deliver_recovered_trade(epoch, day, &self.emitter, *at,
                            row, receipt.context, native.order(),
                            |venue, trade| self.profile.original_fee(venue, trade),
                            rate_facts);
                        let invalidated = self.suspend_inventory();
                        result?;
                        return invalidated;
                    }
                    if routes.verify_local_trade(epoch, self.emitter.account_id(), trade, venue, row)? {
                        ensure!(tracked, "CTP trade identity conflicts across routing paths");
                    }
                    if tracked { routes.ensure_unclaimed_trade(epoch, trade)?; }
                }
            }
            if let TraderPrivateEvent::Order(_, observation) = &event
                && !observation.system_id.is_empty()
                && let Ok(exchange) = observation.exchange.as_ref()
                && let Some(instrument) = self.by_wire.get(&(*exchange, observation.instrument.clone()))
            {
                let venue = order_id(*instrument, &observation.trading_day, &observation.system_id)?;
                if let Some(held) = self.held.get(&venue) {
                    // An unproven pending trade may not silently change
                    // routes when another order with the same ref appears.
                    ensure!(tracked, "CTP pending trade/order attribution requires reconciliation");
                    for prior in held {
                        let row = prior.observation.trade();
                        let trade = reconciliation::trade_id(*instrument, &row.trading_day, &row.trade_id)?;
                        routes.ensure_unclaimed_trade(epoch, trade)?;
                    }
                }
            }
            if routes.observe_cancel_reply(epoch, &self.emitter, &event)? { return Ok(()); }
            if tracked {
                return self.observe(event, (routes, epoch), rate_facts);
            }
            // A zero-fill opening status has no close inventory effect.
            // Uncovered economic changes invalidate the physical projection.
            let affects_inventory = match &event {
                TraderPrivateEvent::Order(_, observation) => observation.traded != 0 || observation.offset != Some(Offset::Open),
                TraderPrivateEvent::Trade(..) => true,
                TraderPrivateEvent::Command(..) => false,
            } && !routes.is_covered_replay(epoch, &event)?;
            // A new external private trade can use the same observed
            // contract rates as a local fill, subject to the report path's
            // stricter execution-time proof. The isolated settlement
            // arithmetic is never a fallback for external reports.
            let delivery = routes.deliver_with_fee(epoch, day, &self.emitter, event,
                |venue, trade| self.profile.original_fee(venue, trade),
                rate_facts);
            let invalidated = if affects_inventory { self.suspend_inventory() } else { Ok(()) };
            delivery?;
            invalidated
        })();
        if result.is_err() {
            let _ = self.invalidate_availability();
        }
        result
    }

    fn observe(&mut self, event: TraderPrivateEvent, routes: (&ReportRoutes, u64), rate_facts: Option<&RateFacts>) -> Result<()> {
        // A failed native fact must never leave an apparently valid inventory
        // even if a caller is in the middle of a query and catches the error.
        let owner = match &event {
            TraderPrivateEvent::Command(_, reply) => reply.payload_id().and_then(|id| self.by_request.get(&id)).copied(),
            TraderPrivateEvent::Order(_, observation) => self.by_local.get(&observation.local).copied(),
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                row.exchange.as_ref().ok().and_then(|exchange| self.by_wire.get(&(*exchange, row.instrument.clone())))
                    .and_then(|id| order_id(*id, &row.trading_day, &row.system_id).ok())
                    .and_then(|venue| self.by_venue.get(&venue).copied())
            }
        };
        let result = if let Some(receipt) = owner.and_then(|id| self.terminal.get(&id)) {
            receipt.verify_duplicate(&event, routes, self.emitter.account_id())
        } else {
            self.observe_inner(event, routes, rate_facts).and_then(|()| {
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

    fn observe_inner(&mut self, event: TraderPrivateEvent, routes: (&ReportRoutes, u64), rate_facts: Option<&RateFacts>) -> Result<()> {
        ensure!(self.ready(), "CTP private event before isolated startup");
        match event {
            TraderPrivateEvent::Command(at, reply) => {
                let request = reply.payload_id().context("CTP command reply lacks identity")?;
                let id = self.by_request.get(&request).context("CTP command reply has no registered request")?;
                let order = self.orders.get_mut(id).context("CTP native request index conflict")?;
                {
                    if let Some(attempt) = &order.insert
                        && attempt.id() == request
                    {
                        if let ReplyEvidence::ReportedError(code) = attempt.verify(&reply)? {
                            ensure!(order.venue.is_none() && self.held.is_empty(), "CTP rejection conflicts with venue evidence");
                            order.reject(&self.emitter, &mut self.inventory, &mut self.inventory_valid, at, &format!("CTP insert error {code}"))?;
                        }
                        return Ok(());
                    }
                    // Late replies to an already rejected action must not
                    // affect a newer action on the same logical order.
                    if let Some((attempt, code)) = order.rejected_cancels.get(&request) {
                        let evidence = attempt.verify(&reply)?;
                        ensure!(matches!(evidence, ReplyEvidence::Incomplete)
                            || evidence == ReplyEvidence::ReportedError(*code),
                            "CTP contradictory reply to a rejected cancel attempt");
                        return Ok(());
                    }
                    if let Some((command_id, attempt)) = &order.cancel
                        && attempt.id() == request
                    {
                        if let ReplyEvidence::ReportedError(code) = attempt.verify(&reply)? {
                            if order.canceled.is_none()
                                && order.published_qty() < i64::from(order.native_quantity)
                            {
                                let i = order.context.identity;
                                let mut event = OrderCancelRejected::new(self.emitter.trader_id(), i.strategy_id,
                                    i.instrument_id, i.client_order_id, format!("CTP action error {code}").as_str().into(),
                                    UUID4::new(), at, now(), false, order.venue.as_ref().map(|(id, _)| *id), Some(self.emitter.account_id()));
                                event.causation_id = Some(*command_id);
                                self.emitter.try_send_order_event(OrderEventAny::CancelRejected(event))?;
                            }
                            // Retire the active attempt only after its
                            // definitive rejection has been delivered (or
                            // the actual order is already terminal).
                            let (_, attempt) = order.cancel.take().expect("matched cancel attempt");
                            order.rejected_cancels.insert(request, (attempt, code));
                        }
                        return Ok(());
                    }
                }
                anyhow::bail!("CTP command reply has no registered request");
            }
            TraderPrivateEvent::Order(at, observation) => {
                let row = observation.order();
                let id = *self.by_local.get(&row.local).context("CTP private order has no registered native identity")?;
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str()),
                    "CTP private order outside current native day");
                let tracked = self.orders.get(&id).context("Missing associated order")?;
                ensure!(reconciliation::matches_native(&tracked.instrument, &row.instrument, &row.exchange)?,
                    "CTP private order native instrument mismatch");
                let instrument = tracked.instrument.id();
                let venue = if row.system_id.is_empty() { None } else { Some(order_id(instrument, &row.trading_day, &row.system_id)?) };
                if let Some(venue) = venue {
                    ensure!(self.by_venue.get(&venue).is_none_or(|other| *other == id),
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
                    if row.is_unaccepted_rejection() {
                        ensure!(order.venue.is_none() && self.held.is_empty(), "CTP rejection conflicts with venue evidence");
                        order.reject(&self.emitter, &mut self.inventory, &mut self.inventory_valid, at, "CTP native order rejected")?;
                    }
                    return Ok(());
                };
                ensure!(!order.rejected, "CTP order acceptance conflicts with rejection");
                let report = native_order_report(row, self.emitter.account_id(), at, &order.instrument, order.canceled)?;
                if let Some((bound, prior)) = &order.venue {
                    ensure!(*bound == venue && prior.raw_system_id() == observation.raw_system_id(),
                        "CTP order venue identity changed");
                } else {
                    self.emitter.try_send_order_event(OrderEventAny::Accepted(OrderAccepted::new(
                        self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                        venue, self.emitter.account_id(), UUID4::new(), report.ts_accepted, now(), false,
                    )))?;
                    order.venue = Some((venue, Arc::clone(&observation)));
                    self.by_venue.insert(venue, id);
                }
                order.ensure_query_acceptance(&self.emitter, at)?;
                if report.order_status == OrderStatus::Canceled {
                    order.observe_cancel(&mut self.inventory, &mut self.inventory_valid, row.traded, report.ts_last)?;
                    if order.query_binding {
                        let mut report = report;
                        report.client_order_id = Some(id);
                        order.cancel_report = Some(report);
                    }
                }
                if let Some(held) = self.held.get_mut(&venue) {
                    // As with the native queue, retire only successfully
                    // delivered facts. Do not lose the failed fill or later
                    // held trades when one fill fails after partial effects.
                    let mut consumed = 0;
                    let result = held.iter().try_for_each(|pending| {
                        order.fill(&self.emitter, &mut self.inventory, &mut self.inventory_valid,
                            &mut self.unknown_fee, &self.profile, rate_facts,
                            pending.received, Arc::clone(&pending.observation), Some(pending.commission), routes)?;
                        consumed += 1;
                        Ok::<(), anyhow::Error>(())
                    });
                    held.drain(..consumed);
                    result?;
                    self.held.remove(&venue);
                }
                order.publish_cancel(&self.emitter)?;
            }
            TraderPrivateEvent::Trade(at, observation) => {
                let row = observation.trade();
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                ensure!(self.baseline_day.as_deref() == Some(row.trading_day.as_str()),
                    "CTP private trade outside current native day");
                let instrument = *self.by_wire.get(&(exchange, row.instrument.clone()))
                    .context("CTP private trade has no known instrument definition")?;
                let venue = order_id(instrument, &row.trading_day, &row.system_id)?;
                if let Some(id) = self.by_venue.get(&venue) {
                    let order = self.orders.get_mut(id).context("CTP native venue index conflict")?;
                    order.fill(&self.emitter, &mut self.inventory, &mut self.inventory_valid,
                        &mut self.unknown_fee, &self.profile, rate_facts, at, observation, None, routes)?;
                    order.publish_cancel(&self.emitter)?;
                } else {
                    // This selects a known instrument definition, not an
                    // order owner. OrderRef alone has no session identity.
                    let definition = &self.orders.values().find(|order|
                        order.instrument.id() == instrument && order.venue.is_none()
                            && !order.rejected && order.local.order_ref == row.order_ref)
                        .context("CTP unassociated trade has no pending instrument definition")?.instrument;
                    let fact = reconciliation::validated_trade(row, definition, at)?;
                    // Keep direct test/isolated consumers idempotent too.
                    for (held_venue, held) in &self.held {
                        for prior in held {
                            let old = prior.observation.trade();
                            if old.exchange == row.exchange && old.instrument == row.instrument
                                && old.trading_day == row.trading_day && old.trade_id == row.trade_id {
                                ensure!(*held_venue == venue && prior.observation.as_ref() == observation.as_ref(),
                                    "CTP conflicting held local trade identity");
                                return Ok(());
                            }
                        }
                    }
                    ensure!(!routes.0.verify_local_trade(routes.1, self.emitter.account_id(),
                        fact.id, fact.venue, row)?, "CTP pending trade conflicts with delivered identity");
                    ensure!(self.held.values().map(Vec::len).sum::<usize>() < MAX_HELD_TRADES,
                        "CTP unassociated trade capacity exceeded");
                    let offset = row.offset.context("Missing CTP pending trade offset")?;
                    let commission = self.profile.observe_commission(rate_facts,
                        definition, row, offset, fact.venue, fact.id, fact.price, fact.at);
                    routes.0.retain_local_commission(routes.1, self.emitter.account_id(),
                        fact.id, fact.venue, row, commission.fee)?;
                    if commission.fee.is_none() { self.unknown_fee = true; }
                    self.held.entry(venue).or_default().push(HeldLocalTrade {
                        received: at, observation, commission,
                    });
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
    raw_symbol: String,
    local: LocalOrderIdentity,
    offset: Offset,
    native_quantity: i32,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    trades: HashSet<TradeId>,
    filled: i64,
    canceled: Option<(i32, UnixNanos)>,
    rejected: bool,
    insert: Option<CommandAttempt>,
    cancel: Option<(UUID4, CommandAttempt)>,
    rejected_cancels: HashMap<i32, (CommandAttempt, i32)>,
}

impl From<Tracked> for TerminalReceipt {
    fn from(order: Tracked) -> Self {
        Self { context: order.context, raw_symbol: order.instrument.raw_symbol().to_string(),
            local: order.local, offset: order.offset,
            native_quantity: order.native_quantity, venue: order.venue, trades: order.trades,
            filled: order.filled, canceled: order.canceled, rejected: order.rejected,
            insert: order.insert, cancel: order.cancel, rejected_cancels: order.rejected_cancels }
    }
}

impl TerminalReceipt {
    fn verify_order(&self, row: &OrderSnapshot, observed: UnixNanos) -> Result<()> {
        let i = self.context.identity;
        ensure!(row.local == self.local && row.offset == Some(self.offset)
            && row.instrument == self.raw_symbol && row.exchange.as_ref().ok() == Some(&split_future_id(&i.instrument_id)?.1)
            && row.quantity == self.native_quantity && row.is_speculative_limit_day
            && row.side.map(reconciliation::nautilus_side) == Some(i.order_side)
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
        match row.state {
            Some(crate::ctp_api::OrderState::Canceled) => {
                let (quantity, at) = self.canceled.context("Missing terminal cancellation witness")?;
                let inserted = reconciliation::event_time(&row.insert_date, &row.insert_time)?;
                ensure!(quantity == row.traded && at <= observed
                    && reconciliation::cancellation_time(&row.insert_date, &row.trading_day,
                        &row.cancel_time, inserted, at)? == at,
                    "CTP contradictory terminal cancellation");
            }
            Some(crate::ctp_api::OrderState::Filled) => {
                ensure!(self.canceled.is_none() && row.traded == self.native_quantity && row.remaining == 0,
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

    fn verify_duplicate(&self, event: &TraderPrivateEvent, routes: (&ReportRoutes, u64), account: AccountId) -> Result<()> {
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
                let id = reconciliation::trade_id(self.context.identity.instrument_id, &row.trading_day, &row.trade_id)?;
                let venue = self.venue.as_ref().context("CTP terminal trade has no native venue")?.0;
                ensure!(self.trades.contains(&id) && routes.0.verify_local_trade(
                    routes.1, account, id, venue, row)?,
                    "CTP new or conflicting terminal trade; standard fill reconciliation required");
                Ok(())
            }
            TraderPrivateEvent::Command(_, reply) => {
                let request = reply.payload_id().context("CTP late command lacks identity")?;
                if let Some((attempt, code)) = self.rejected_cancels.get(&request) {
                    let evidence = attempt.verify(reply)?;
                    ensure!(matches!(evidence, ReplyEvidence::Incomplete) || evidence == ReplyEvidence::ReportedError(*code),
                        "CTP contradictory late rejected action");
                    return Ok(());
                }
                if let Some(attempt) = &self.insert && attempt.id() == request {
                    let evidence = attempt.verify(reply)?;
                    ensure!(!matches!(evidence, ReplyEvidence::ReportedError(_)) || self.rejected,
                        "CTP late insert error conflicts with accepted order");
                    return Ok(());
                }
                if let Some((_, attempt)) = &self.cancel && attempt.id() == request {
                    attempt.verify(reply)?;
                    return Ok(());
                }
                anyhow::bail!("CTP late command has no terminal protocol witness")
            }
        }
    }
}

// Native fact validity and availability-projection validity are distinct.
// A projection failure restricts future admission but cannot erase a fill
// or turn a confirmed terminal order into an unresolved command.
fn apply_physical_delta(valid: &mut bool, delta: impl FnOnce() -> Result<()>) {
    if *valid && let Err(error) = delta() {
        *valid = false;
        log::warn!("CTP physical availability invalidated by native delta: {error:#}");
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

    fn observe_cancel(&mut self, inventory: &mut PhysicalInventory, inventory_valid: &mut bool, traded: i32, at: UnixNanos) -> Result<()> {
        let fact = (traded, at);
        ensure!(!self.rejected && i64::from(traded) >= self.filled && traded <= self.native_quantity,
            "CTP terminal quantity conflicts with native fills");
        if let Some(prior) = self.canceled {
            ensure!(prior == fact, "Conflicting CTP cancel facts");
        } else {
            // Release Q-C only. C-F remains reserved until genuine fills arrive.
            apply_physical_delta(inventory_valid, || inventory.release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity - traded)));
            self.canceled = Some(fact);
        }
        Ok(())
    }

    fn reject(&mut self, emitter: &ExecutionEventEmitter, inventory: &mut PhysicalInventory,
        inventory_valid: &mut bool, at: UnixNanos, reason: &str) -> Result<()> {
        if !self.rejected {
            ensure!(self.filled == 0 && self.canceled.is_none(), "CTP rejection conflicts with native fills");
            apply_physical_delta(inventory_valid, || inventory.release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity)));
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

    fn fill(&mut self, emitter: &ExecutionEventEmitter, inventory: &mut PhysicalInventory,
        inventory_valid: &mut bool, unknown_fee: &mut bool, profile: &CommissionPolicy,
        rate_facts: Option<&RateFacts>, received: UnixNanos, trade: Arc<InvestorRow<TradeSnapshot>>,
        observed_commission: Option<CommissionObservation>, routes: (&ReportRoutes, u64)) -> Result<()> {
        let row = trade.trade();
        let i = self.context.identity;
        let (venue, observation) = self.venue.as_ref().context("Missing CTP venue association")?;
        let venue = *venue;
        let instrument = self.instrument.id();
        let (trade_id, price, at) = reconciliation::trade_fact(
            row, observation.order(), &self.instrument, received)?;
        ensure!(instrument == i.instrument_id && row.offset == Some(self.offset)
            && row.side.map(reconciliation::nautilus_side) == Some(i.order_side)
            && row.order_ref == self.local.order_ref
            && order_id(instrument, &row.trading_day, &row.system_id)? == venue,
            "CTP trade facts conflict with associated Core order");
        routes.0.ensure_unclaimed_trade(routes.1, trade_id)?;
        let retained = routes.0.verify_local_trade(routes.1, emitter.account_id(), trade_id, venue, row)?;
        if self.trades.contains(&trade_id) {
            ensure!(retained, "Missing CTP delivered trade witness");
            return Ok(());
        }
        ensure!(!retained || observed_commission.is_some(),
            "CTP local trade already observed without pending association");
        let total = self.filled.checked_add(i64::from(row.quantity)).context("CTP native fill overflow")?;
        ensure!(!self.rejected && self.trades.len() < MAX_TRADES_PER_ORDER && total <= i64::from(self.native_quantity)
            && self.canceled.is_none_or(|(traded, _)| total <= i64::from(traded)),
            "CTP trade capacity or quantity conflict");
        // Native inventory advances on the authoritative fact, before
        // commission resolution or Core delivery. A delivery failure stops
        // admission; it must not erase the already-observed execution.
        self.ensure_query_acceptance(emitter, received)?;
        apply_physical_delta(inventory_valid, || inventory.fill(instrument, self.native_side(), self.offset, i64::from(row.quantity)));
        // A held trade already has its first-observation commission. Do not
        // reprice it when its native order arrives.
        let CommissionObservation { fee, source, rate_received } = observed_commission
            .unwrap_or_else(|| profile.observe_commission(rate_facts, &self.instrument, row, self.offset,
                venue, trade_id, price, at));
        routes.0.retain_local_commission(routes.1, emitter.account_id(), trade_id, venue, row, fee)?;
        if fee.is_none() {
            *unknown_fee = true;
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
        self.filled = total;
        self.trades.insert(trade_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use nautilus_common::cache::Cache;
    use nautilus_model::types::Money;
    use super::*;
    use super::super::commands::prepare_submit;
    use nautilus_model::{
        enums::{PositionSide, TimeInForce},
        identifiers::{ClientId, StrategyId, TraderId},
        orders::{LimitOrder, OrderAny},
        types::Price,
    };

    #[test]
    #[ignore = "opt-in Release M5 local path benchmark"]
    fn benchmark_m5_submit_and_inventory_publication() -> Result<()> {
        use super::super::tests::{m5_measure, m5_samples};
        use crate::execution::commands::tests::{command, contract};
        use nautilus_model::enums::AccountType;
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
        let mut timings = Vec::with_capacity(20_000);
        for _ in 0..20_000 {
            let prepared = m5_measure(&mut timings, prepare)?;
            assert_eq!(prepared.native.quantity, 1);
        }
        m5_samples("submit_prepare_open", 1, &mut timings);

        for scale in [1_usize, 32, 128] {
            let emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
                trader, account, AccountType::Margin, Some(Currency::CNY()));
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
            let profile = CommissionPolicy::offline(HashMap::new(), false);
            let mut dispatch = Dispatch::new(emitter, profile, tx.into());
            dispatch.baseline_day = Some("20261201".into());
            dispatch.inventory_valid = true;
            let ids: Vec<InstrumentId> = (0..scale).map(|i|
                format!("rb{:02}{:02}-XSGE.CTP", 27+i/12, 1+i%12).parse().unwrap()).collect();
            for &id in &ids { dispatch.inventory.ensure_contract(id); }
            dispatch.publish_availability()?;
            for _ in &ids { rx.try_recv()?; }
            assert!(rx.try_recv().is_err());
            let mut samples = Vec::with_capacity(20_000);
            for i in 0..21_024 {
                let id = ids[(i/2)%scale];
                if i%2==0 {
                    dispatch.inventory.fill(id, CtpOrderSide::Buy, Offset::Open, 1)?;
                } else {
                    dispatch.inventory.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1)?;
                    dispatch.inventory.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1)?;
                }
                if i<1024 { dispatch.publish_availability()?; }
                else { m5_measure(&mut samples, || dispatch.publish_availability())?; }
                assert!(matches!(rx.try_recv()?, DataEvent::Data(Data::Custom(_))));
                assert!(rx.try_recv().is_err(), "ordinary delta publishes just the changed instrument");
            }
            assert_eq!(dispatch.inventory.instruments().count(), scale);
            for id in ids {
                assert_eq!(dispatch.inventory.available(id, PositionSide::Long, Offset::CloseToday)?, Quantity::from(0));
            }
            m5_samples("inventory_delta_publish", scale, &mut samples);
        }
        Ok(())
    }

    #[test]
    fn recovered_trade_cannot_bypass_a_pending_trade_identity() -> Result<()> {
        use crate::ctp_api::{OrderState, TraderHealth};
        use crate::execution::{commands::tests::contract, routing::ReportRoutes};
        use nautilus_common::messages::ExecutionEvent;
        use nautilus_model::{enums::AccountType, reports::ExecutionMassStatus};
        use std::sync::atomic::AtomicU64;
        use tokio::sync::mpsc::unbounded_channel;

        let instrument = contract();
        let id = instrument.id();
        let trader = TraderId::from("TESTER-001");
        let account = AccountId::from("CTP-TEST");
        let owner = ClientOrderId::from("O-CANCELED");
        let day = "20261201";
        let at = reconciliation::event_time(day, "09:02:00")?;
        let venue = order_id(id, day, "42")?;
        let trade = TradeId::from("rb2701-XSGE.CTP:20261201:75");
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        let routes = ReportRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderHealth::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let profile = CommissionPolicy::offline(HashMap::from([((venue, trade), Money::from("2 CNY"))]), false);
        let mut dispatch = Dispatch::new(emitter, profile, data.into());
        dispatch.baseline_day = Some(day.into());
        dispatch.by_wire.insert((CtpExchange::Shfe, "rb2701".into()), id);
        dispatch.by_venue.insert(venue, owner);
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
        let native = InvestorRow::order_for_test(native, "test", "investor", "funds", "     42");
        dispatch.terminal.insert(owner, TerminalReceipt {
            context, raw_symbol: "rb2701".into(), local, offset: Offset::Open, native_quantity: 1,
            venue: Some((venue, Arc::new(native))), trades: HashSet::new(), filled: 0,
            canceled: Some((0, at)), rejected: false, insert: None, cancel: None,
            rejected_cancels: HashMap::new(),
        });
        let fill = |system: &str, reference: &str| Arc::new(InvestorRow::trade_for_test(TradeSnapshot {
            order_ref: reference.into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: system.into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
        }, "test", "investor"));
        // The same TradeID is already awaiting an order with a different OrderSysID.
        dispatch.held.insert(order_id(id, day, "43")?, vec![HeldLocalTrade {
            received: at, observation: fill("43", "102"),
            commission: CommissionObservation { fee: None, source: "unknown", rate_received: None },
        }]);
        let event = TraderPrivateEvent::Trade(at, fill("42", "101"));
        let error = dispatch.observe_routed(&routes, 1, day, event, None).unwrap_err();
        assert!(error.to_string().contains("conflicting held local trade identity"));
        assert!(events.try_recv().is_err());
        assert!(!dispatch.ready());
        routes.ensure_unclaimed_trade(1, trade)?;
        Ok(())
    }

    #[test]
    fn local_held_trade_keeps_first_fee_and_duplicate_does_not_reprice() -> Result<()> {
        use crate::ctp_api::{OrderState, TraderHealth};
        use nautilus_model::reports::ExecutionMassStatus;
        use std::sync::atomic::AtomicU64;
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
        let at = reconciliation::event_time(day, "09:02:00")?;
        let venue = order_id(id, day, "42")?;
        let trade_id = reconciliation::trade_id(id, day, "75")?;
        let fee = Money::from("2 CNY");
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone())?;
        let routes = ReportRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, id.venue, at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderHealth::for_test(), &cache, &mass, &[], &[], false)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(), trader,
            account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let (data, _rx) = unbounded_channel::<DataEvent>();
        let mut dispatch = Dispatch::new(emitter, CommissionPolicy::offline(
            HashMap::from([((venue, trade_id), fee)]), false), data.into());
        dispatch.baseline_day = Some(day.into());
        dispatch.by_wire.insert((CtpExchange::Shfe, "rb2701".into()), id);
        let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
            trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
        )));
        let local = LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() };
        dispatch.by_local.insert(local.clone(), owner);
        dispatch.orders.insert(owner, Tracked {
            context, offset: Offset::Open, native_quantity: 1, instrument,
            local: local.clone(), insert: None, cancel: None, venue: None,
            query_binding: false, acceptance_report_pending: false, cancel_report: None,
            trades: HashSet::new(), filled: 0, canceled: None, cancel_emitted: false,
            rejected: false, rejected_cancels: HashMap::new(),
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
        let query = || reconciliation::independent_fill_reports(
            &query_rows, day, at, &cache, ClientId::from("CTP"), account, None,
            Some((&routes, 1)), reconciliation::FillScope::ValidatedMass);
        assert!(query().is_err());
        dispatch.observe_routed(&routes, 1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)), None)?;
        assert_eq!(routes.query_commission(1, account, trade_id, venue, row.trade())?, Some(fee));
        assert_eq!(query()?[0].commission, fee);
        assert_eq!(dispatch.held.get(&venue).unwrap()[0].commission.fee, Some(fee));
        assert!(events.try_recv().is_err());
        // Deliberately change fixture evidence: neither the duplicate
        // observation nor later association may use the replacement.
        dispatch.profile.replace_fixture_fee(venue, trade_id, Money::from("9 CNY"));
        dispatch.observe_routed(&routes, 1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)), None)?;
        assert_eq!(dispatch.held.get(&venue).unwrap().len(), 1);
        assert_eq!(dispatch.held.get(&venue).unwrap()[0].commission.fee, Some(fee));
        let native = OrderSnapshot {
            local, order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: day.into(),
        };
        dispatch.observe_routed(&routes, 1, day, TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(native, "test", "investor", "funds", "     42"))), None)?;
        assert!(dispatch.held.is_empty());
        assert!(dispatch.terminal.contains_key(&owner));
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
        let unknown_id = reconciliation::trade_id(id, day, "76")?;
        routes.retain_local_commission(1, account, unknown_id, venue, &unknown, None)?;
        assert!(routes.query_commission(1, account, unknown_id, venue, &unknown).is_err());
        assert!(routes.retain_local_commission(1, account, unknown_id, venue, &unknown, Some(fee)).is_err());
        dispatch.observe_routed(&routes, 1, day, TraderPrivateEvent::Trade(at, Arc::clone(&row)), None)?;
        assert!(events.try_recv().is_err());
        assert!(routes.verify_local_trade(1, account, trade_id, venue, row.trade())?);
        let mut conflict = row.trade().clone();
        conflict.quantity = 2;
        assert!(routes.verify_local_trade(1, account, trade_id, venue, &conflict).is_err());
        assert!(routes.verify_local_trade(1, account, trade_id, order_id(id, day, "43")?, row.trade()).is_err());
        Ok(())
    }


}
