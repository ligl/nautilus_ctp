//! Native private observations, attribution and delivery on the serial worker.

use std::sync::Arc;
use anyhow::{Context, Result, ensure};
use nautilus_core::UUID4;
use nautilus_model::{
    enums::OrderStatus,
    events::{OrderAccepted, OrderEventAny},
    identifiers::{InstrumentId, VenueOrderId},
    instruments::Instrument,
};
use crate::ctp_api::{Offset, ReplyEvidence, TraderPrivateEvent};
use super::{native_order_report, now, witness::FillObservation};
use super::super::{commission, commands::CommandKind, native_facts, reports,
    routing::{OrderRoute, TradeCoverage, PrivateDelivery, ReceivedTrade, RecoveredOrder}, worker::TraderWorker};

const MAX_HELD_TRADES: usize = 256;

impl TraderWorker {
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
    pub(in crate::execution) fn observe_private(&mut self, epoch: u64, day: &str, event: TraderPrivateEvent) -> Result<()> {
        if self.physical.is_none() {
            let result = self.execution_routes.deliver_live(epoch, day, &self.emitter, event, self.rates.as_deref());
            if let Err(error) = &result
                && error.downcast_ref::<commission::UnpricedTrade>().is_some() {
                log::warn!("{error:#}; awaiting authoritative fill reconciliation");
                return Ok(());
            }
            return result;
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
                    routes.deliver_recovered_trade(
                        PrivateDelivery { generation: epoch, day, emitter: &self.emitter },
                        ReceivedTrade { received: *at, native: observation },
                        RecoveredOrder { context: receipt.context, native: native.order(),
                            canceled_at: receipt.canceled.map(|(_, at)| at) },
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
            } && identity.is_none_or(|(id, _, _)| self.physical_in_scope(id))
                && !routes.is_covered_replay(epoch, &event)?;
            // External and local fills require the same strict prior
            // rate evidence. Reports additionally require a known fee.
            let delivery = routes.deliver_with_fee(epoch, day, &self.emitter, event,
                |_, _| None,
                self.rates.as_deref());
            if affects_inventory { self.suspend_inventory()?; }
            delivery
        })();
        if let Err(error) = &result {
            if let Some(commission::UnpricedTrade { instrument, .. }) = error.downcast_ref() {
                log::warn!("{error:#}; awaiting authoritative fill reconciliation");
                self.unknown_fee = true;
                self.blocked_commands.insert(*instrument);
                if self.physical_in_scope(*instrument) { self.suspend_inventory()?; }
                return Ok(());
            }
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
                ensure!(instrument == i.instrument_id && row.order_type == Some(order.context.identity.order_type)
                    && row.time_in_force == Some(order.context.time_in_force)
                    && row.market_depth == order.market_depth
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
                        venue, self.emitter.account_id(), UUID4::new(), report.ts_accepted, now(), false, None,
                    )))?;
                }
                order.ensure_query_acceptance(&self.emitter, *at)?;
                if report.order_status == OrderStatus::Canceled {
                    order.observe_cancel(physical, row.traded, report.ts_last)?;
                    if order.query_binding {
                        let mut report = report;
                        reports::project_known_order_terms(&order.context, &mut report)?;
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
                            FillObservation {
                                received, native: &row,
                                trade_identity: native_facts::TradeIdentity::new(row.trade(), instrument)?,
                                observed_commission: Some(commission),
                            }, routes)?;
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
                        &mut self.unknown_fee, rate_facts, FillObservation {
                            received: *at, native: observation, trade_identity,
                            observed_commission: None,
                        }, routes)?;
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
                        fact.id, fact.venue, ReceivedTrade { received: *at, native: observation }, commission)?;
                    self.pending_local += 1;
                    if commission.fee.is_none() {
                        self.unknown_fee = true;
                        anyhow::bail!("CTP pending local trade {} commission unavailable; reconciliation required", fact.id);
                    }
                }
            }
        }
        Ok(())
    }
}
