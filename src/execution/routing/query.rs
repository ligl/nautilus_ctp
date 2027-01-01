//! Read and validate previously retained native facts under one route revision.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    identifiers::{AccountId, InstrumentId, TradeId, VenueOrderId},
    instruments::Instrument,
    types::Money,
};

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange},
    ctp_api::{InvestorRow, OrderSnapshot, OrderState, TradeSnapshot},
};
use super::{ExecutionRoutes, OrderRoute, TradeCoverage};
use super::witnesses::ActiveExecutionRoutes;
use super::super::{commands::{CancelIntent, CommandAttempts}, commission, native_facts, orders::LocalOrders, reports};

impl ExecutionRoutes {
    /// Read existing evidence under the route lock. Never carry a witness
    /// across generations or install a new route from a query response.
    pub(in crate::execution) fn query_cancellations<'a>(&self, generation: u64,
        rows: impl IntoIterator<Item = &'a OrderSnapshot>, local_orders: Option<&LocalOrders>,
        observed: UnixNanos,
    ) -> Result<reports::CancelTimes> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let mut times = reports::CancelTimes::new();
        let Some(routes) = active.as_ref() else { return Ok(times); };
        ensure!(routes.generation == generation && routes.fault.is_none(), "CTP order query route expired");
        for row in rows {
            if row.system_id.is_empty() { continue; }
            let Ok(exchange) = row.exchange.as_ref() else { continue; };
            let Some(definition) = routes.definition(*exchange, &row.instrument) else { continue; };
            let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
            let Some(prior) = routes.native_orders.get(&venue) else { continue; };
            ensure!(row.market_depth == prior.native.market_depth, "CTP conflicting native market depth");
            ensure!(row.offset == prior.native.offset, "CTP conflicting native order offset");
            if row.state != Some(OrderState::Canceled) { continue; }
            let (canceled, latest_fill_at) = match prior.route {
                OrderRoute::Local(id) => {
                    let Some(local_orders) = local_orders else { continue; };
                    local_orders.query_cancellation(id, row, observed)?
                }
                OrderRoute::Report => (prior.canceled, prior.latest_fill_at),
            };
            native_facts::check_native_order_terms(row, prior.native.order())?;
            if let Some(fill_at) = latest_fill_at {
                let report = reports::order_report_for_venue(row, routes.account, observed, definition, venue, canceled)?;
                ensure!(fill_at <= report.ts_last, "CTP cancellation timestamp precedes retained fill");
                times.insert(venue, (row.traded, report.ts_last));
            } else if let Some(canceled) = canceled {
                times.insert(venue, canceled);
            }
        }
        Ok(times)
    }

    /// Read a terminal cancellation already witnessed on the report route.
    pub(in crate::execution) fn queried_fill_cancellation(&self, generation: u64, account: AccountId,
        venue: VenueOrderId) -> Result<Option<(i32, UnixNanos)>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref() else { return Ok(None); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        Ok(routes.native_orders.get(&venue).and_then(|order| order.canceled))
    }

    /// Reuse the first fee observation for a queried native trade, even
    /// before Core has applied its private FillReport. This is not a Core
    /// apply acknowledgement or permission to associate an unknown order.
    /// The caller independently validates query scope and order ownership.
    pub(in crate::execution) fn query_commission(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<Money>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref() else { return Ok(None); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        ensure!(routes.native_orders.get(&venue).is_none_or(|order| order.native.offset == row.offset),
            "CTP queried trade offset conflicts with retained native order");
        let retained = routes.trades.get(&trade).map(|prior|
            (prior.native.trade() == row && prior.venue == venue, prior.commission));
        match retained {
            Some((true, Some(fee))) => Ok(Some(fee)),
            Some((true, None)) => anyhow::bail!("CTP first local commission is unknown"),
            Some((false, _)) => anyhow::bail!("CTP queried trade conflicts with retained evidence"),
            None => Ok(None),
        }
    }

    /// Shared native trade identity/fee witness. Investor scope is validated
    /// at the TraderSession boundary before either consumer sees the row.
    /// A native witness is not a Core apply acknowledgement.
    pub(in crate::execution) fn trade_coverage(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<TradeCoverage>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation
            && routes.account == account && routes.fault.is_none())
            .context("CTP trade verification outside active route")?;
        routes.trade_coverage(trade, venue, row)
    }

    /// Resolve identity, owner and first-observation coverage from a single
    /// route revision. The borrowed TradeIdentity stays bound to this row.
    pub(in crate::execution) fn resolve_native_trade<'a>(&self, generation: u64, account: AccountId,
        row: &'a TradeSnapshot) -> Result<(native_facts::TradeIdentity<'a>, Option<OrderRoute>, Option<TradeCoverage>)> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation
            && routes.account == account && routes.fault.is_none())
            .context("CTP trade verification outside active route")?;
        let instrument = routes.resolve_native(&row.instrument, &row.exchange)?;
        let identity = native_facts::TradeIdentity::new(row, instrument)?;
        let owner = routes.native_orders.get(&identity.venue).map(|witness| witness.route);
        let coverage = routes.trade_coverage(identity.id, identity.venue, row)?;
        if matches!(coverage, Some(TradeCoverage::HeldLocal { .. })) {
            // Verify the actual held membership under the same lock. Do
            // not clone the pending FIFO to check one repeated callback.
            routes.check_pending_owner(identity.venue, true)?;
            ensure!(routes.held.get(&identity.venue).is_some_and(|ids| ids.contains(&identity.id)),
                "CTP conflicting held local trade identity");
        }
        Ok((identity, owner, coverage))
    }

    /// Isolated typed delivery owns its order lifecycle. Before a native
    /// observation or Core history exists, a query must not independently
    /// price a possible local fill. Public report routes use query-first
    /// witnesses and the standard reconciliation path instead.
    pub(in crate::execution) fn ensure_query_estimate_scope(&self, generation: u64, account: AccountId) -> Result<()> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref() else { return Ok(()); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        ensure!(routes.public_report_scope, "CTP isolated query fill has no first native or Core commission");
        Ok(())
    }

    /// The same pending index serves both delivery paths. A local order
    /// may release only the FIFO whose witnesses were retained as local.
    pub(in crate::execution) fn local_pending(&self, generation: u64, venue: VenueOrderId) -> Result<Vec<TradeId>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation
            && routes.fault.is_none()).context("CTP pending order outside active route")?;
        let Some(ids) = routes.held.get(&venue) else { return Ok(Vec::new()); };
        let first = routes.trades.get(&ids[0]).context("Missing CTP pending trade witness")?;
        if !matches!(first.coverage, TradeCoverage::HeldLocal { .. }) {
            return Ok(Vec::new());
        }
        Ok(ids.clone())
    }

    pub(in crate::execution) fn held_local(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId)
        -> Result<(Arc<InvestorRow<TradeSnapshot>>, UnixNanos, commission::CommissionObservation)> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation
            && routes.account == account && routes.fault.is_none())
            .context("CTP held local trade outside active route")?;
        let witness = routes.trades.get(&trade).context("Missing held local trade witness")?;
        ensure!(witness.venue == venue, "CTP held local venue mismatch");
        let TradeCoverage::HeldLocal { received, source, rate_received } = witness.coverage else {
            anyhow::bail!("CTP local trade is not pending association");
        };
        Ok((Arc::clone(&witness.native), received, commission::CommissionObservation {
            fee: witness.commission, source, rate_received,
        }))
    }

    /// Compare a repeat mass observation with all previously
    /// retained native facts, including fills not yet associated to orders.
    /// A query is not a private stream ACK or proof of economic continuity.
    pub(in crate::execution) fn validate_repeat_snapshot(&self, generation: u64,
        orders: &[InvestorRow<OrderSnapshot>], trades: &[InvestorRow<TradeSnapshot>],
        scope: &reports::MassScope<'_>,
    ) -> Result<reports::CancelTimes> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|r| r.generation == generation && r.fault.is_none())
            .context("CTP mass report route expired")?;
        let mut times = reports::CancelTimes::new();
        let mut order_ids = std::collections::HashSet::new();
        for row in orders {
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let instrument = routes.definition(exchange, &row.instrument)
                .context("Missing CTP mass order definition")?;
            let venue = native_facts::order_id(instrument.id(), &row.trading_day, &row.system_id)?;
            ensure!(order_ids.insert(venue), "CTP duplicate mass order identity");
            if let Some(prior) = routes.native_orders.get(&venue)
                .filter(|prior| prior.route == OrderRoute::Report) {
                routes.check_order_witness(venue, row)?;
                ensure!(row.traded >= prior.native.traded, "CTP mass order regresses known fills");
                if matches!(prior.native.state, Some(OrderState::Canceled | OrderState::Filled)) {
                    ensure!(row.state == prior.native.state && row.traded == prior.native.traded,
                        "CTP mass order contradicts terminal observation");
                }
                if let Some(canceled) = prior.canceled { times.insert(venue, canceled); }
            }
        }
        ensure!(routes.native_orders.iter().all(|(id, row)|
            row.route != OrderRoute::Report
                || !scope.includes_native(&row.native.exchange, &row.native.instrument)
                || order_ids.contains(id)),
            "CTP repeat mass omits a retained native order");

        let mut trade_ids = std::collections::HashSet::new();
        for row in trades {
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let instrument = routes.definition(exchange, &row.instrument)
                .context("Missing CTP mass trade definition")?;
            let trade = native_facts::trade_id(instrument.id(), &row.trading_day, &row.trade_id)?;
            ensure!(trade_ids.insert(trade), "CTP duplicate mass trade identity");
            if let Some(prior) = routes.trades.get(&trade) {
                ensure!(prior.native.trade() == row.trade(), "CTP mass trade contradicts delivered evidence");
            }
        }
        ensure!(routes.trades.iter().all(|(id, row)|
            !scope.includes_native(&row.native.exchange, &row.native.instrument) || trade_ids.contains(id)),
            "CTP repeat mass omits a retained native trade");
        Ok(times)
    }

    pub(in crate::execution) fn report_order_terminal(&self, generation: u64, venue: VenueOrderId) -> Result<bool> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route invalidated")?;
        Ok(routes.native_orders.get(&venue).is_some_and(|row|
            row.route == OrderRoute::Report && matches!(row.native.state, Some(OrderState::Filled | OrderState::Canceled))))
    }

    /// Rebase cannot certify availability while an external economic fact
    /// is still held, or while a report-owned native action has no outcome.
    pub(in crate::execution) fn physical_refresh_safe(&self, generation: u64, attempts: &CommandAttempts) -> bool {
        self.active.lock().is_ok_and(|active| active.as_ref().is_some_and(|routes|
            routes.generation == generation && routes.fault.is_none() && routes.held.is_empty()
                && attempts.pending_report_cancels().all(|venue|
                    routes.native_orders.get(&venue).is_some_and(|order|
                        order.route == OrderRoute::Report
                            && matches!(order.native.state, Some(OrderState::Filled | OrderState::Canceled))))))
    }

    /// Resolve the native definition and report-side venue claim in the same
    /// short critical section. A report-owned venue outranks a coincident
    /// OrderRef on an unresolved submit; a trade has no FrontID/SessionID.
    pub(in crate::execution) fn resolve_native_order(&self, generation: u64, raw: &str,
        exchange: &Result<CtpExchange, UnknownCtpExchange>, day: &str, system_id: &str)
        -> Result<(InstrumentId, VenueOrderId, Option<OrderRoute>)> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route unavailable for native ownership")?;
        let id = routes.resolve_native(raw, exchange)?;
        let venue = native_facts::order_id(id, day, system_id)?;
        Ok((id, venue, routes.native_orders.get(&venue).map(|witness| witness.route)))
    }

    pub(in crate::execution) fn order_route(&self, generation: u64, venue: VenueOrderId)
        -> Result<Option<OrderRoute>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP native order association outside active route")?;
        Ok(routes.native_orders.get(&venue).map(|witness| witness.route))
    }

    /// Reuse the native definition index; no Core cache access on worker.
    pub(in crate::execution) fn resolve_native(&self, generation: u64, raw: &str,
        exchange: &Result<CtpExchange, UnknownCtpExchange>) -> Result<InstrumentId> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP native identity outside active definition scope")?;
        routes.resolve_native(raw, exchange)
    }

    /// The serialized private consumer checks report-side claims before
    /// entering the local typed/held path. Report identity cannot migrate
    /// into an active local lifecycle on the strength of a later selector.
    pub(in crate::execution) fn ensure_unclaimed_trade(&self, generation: u64, trade: TradeId) -> Result<()> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation)
            .context("CTP trade identity check outside active route")?;
        ensure!(routes.trades.get(&trade).is_none_or(|witness| witness.coverage.is_local()),
            "CTP trade identity already owned by standard report route; reconciliation required");
        Ok(())
    }
}

impl ActiveExecutionRoutes {
    pub(super) fn trade_coverage(&self, trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<TradeCoverage>> {
        if let Some(prior) = self.trades.get(&trade) {
            if prior.native.trade() != row || prior.venue != venue {
                if matches!(prior.coverage, TradeCoverage::HeldLocal { .. }) {
                    anyhow::bail!("CTP conflicting held local trade identity");
                }
                anyhow::bail!("CTP conflicting native trade identity");
            }
            return Ok(Some(prior.coverage));
        }
        Ok(None)
    }

    pub(super) fn cancel_target(&self, day: &str, cmd: &CancelIntent, attempts: &CommandAttempts) -> Result<&InvestorRow<OrderSnapshot>> {
        let venue = cmd.venue_order_id.context("Missing confirmed Core venue order identity")?;
        let owner = self.core_attributions.get(&venue).context("Missing registered Core report order attribution")?;
        ensure!(owner.identity.client_order_id == cmd.client_order_id
            && owner.identity.strategy_id == cmd.strategy_id && owner.identity.instrument_id == cmd.instrument_id,
            "CTP report-owned cancel identity mismatch");
        let row = &self.native_orders.get(&venue).filter(|witness| witness.route == OrderRoute::Report)
            .context("Missing native report order selector")?.native;
        ensure!(row.trading_day == day && row.local.is_complete()
            && matches!(row.state, Some(OrderState::Resting | OrderState::Partial))
            && !attempts.pending_report_cancels().any(|pending| pending == venue),
            "CTP report-owned order has no current cancelable selector or an unresolved cancel");
        Ok(row)
    }
}
