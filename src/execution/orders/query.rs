//! Query evidence for retained local selectors and terminal receipts.

use std::{collections::HashMap, sync::Arc};
use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_live::execution::context::OrderContext;
use nautilus_model::{
    enums::OrderStatus,
    identifiers::{AccountId, ClientOrderId, VenueOrderId},
    instruments::Instrument,
    reports::OrderStatusReport,
};
use crate::ctp_api::{InvestorRow, Offset, OrderSnapshot};
use super::{LocalOrders, native_order_report};
use super::super::{native_facts, reports, routing::OrderRoute, worker::TraderWorker};

/// Native cancellation facts and the most recent successfully delivered fill.
pub(in crate::execution) type CancellationWitness = (Option<(i32, UnixNanos)>, Option<UnixNanos>);

impl LocalOrders {
    pub(in crate::execution) fn query_cancellation(&self, id: ClientOrderId, row: &OrderSnapshot, observed: UnixNanos)
        -> Result<CancellationWitness> {
        if let Some(order) = self.orders.get(&id) {
            return Ok((order.canceled, order.latest_fill_at));
        }
        let Some(receipt) = self.terminal.get(&id) else { return Ok((None, None)); };
        receipt.verify_order(row, observed)?;
        Ok((receipt.canceled.map(|(_, at)| (row.traded, at)), None))
    }

    /// Verify the order witnesses before the worker mutates physical state.
    pub(in crate::execution) fn verify_physical_refresh(&self, day: &str,
        rows: &[InvestorRow<OrderSnapshot>], observed: UnixNanos, account: AccountId) -> Result<()> {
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
            native_facts::check_native_order_terms(row, prior.order())?;
            let mut report = native_order_report(row, account, observed, &order.instrument, order.canceled)?;
            reports::project_known_order_terms(&order.context, &mut report)?;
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
        Ok(())
    }
}

impl TraderWorker {
    /// A client-only query is possible only while this native generation
    /// retains its exact submit selector. No matching on price/side/quantity,
    /// no invented OrderSysID, no claim that absence is terminal.
    pub(in crate::execution) fn project_pending_query(&mut self, context: &OrderContext,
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
        reports::project_known_order_terms(context, &mut report)?;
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

    pub(in crate::execution) fn mark_pending_report_enqueued(&mut self, report: &OrderStatusReport, epoch: u64) -> Result<()> {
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
    pub(in crate::execution) fn observe_query_rows<'a>(&mut self, rows: impl IntoIterator<Item = &'a OrderSnapshot>, observed: UnixNanos) -> Result<()> {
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
                    && row.order_type == Some(order.context.identity.order_type)
                    && row.time_in_force == Some(order.context.time_in_force)
                    && row.market_depth == order.market_depth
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
                        reports::project_known_order_terms(&order.context, &mut report)?;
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
    pub(in crate::execution) fn mark_query_cancel_enqueued(&mut self, venue: VenueOrderId, epoch: u64) -> Result<()> {
        let owner = self.execution_routes.order_route(epoch, venue)?.and_then(OrderRoute::local);
        if let Some(order) = owner.and_then(|id| self.local_orders.orders.get_mut(&id))
            && order.canceled.is_some_and(|(c, _)| i64::from(c) == order.filled)
        {
            order.cancel_emitted = true;
        }
        if let Some(id) = owner { self.retire(id)?; }
        Ok(())
    }

}
