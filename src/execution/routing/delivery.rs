//! Native private observation projection and enqueue, with replay and held delivery.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use nautilus_common::messages::ExecutionReport;
use nautilus_core::UnixNanos;
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, TradeId, VenueOrderId},
    instruments::Instrument,
    reports::{FillReport, OrderStatusReport},
    types::{Money, Quantity},
};

use crate::{
    common::exchange_rules::CommissionAllocation,
    ctp_api::{CommissionRateObservations, InvestorRow, Offset, OrderSnapshot, OrderState, TradeSnapshot, TraderPrivateEvent},
};
use super::{ExecutionRoutes, OrderRoute, ReceivedTrade, TradeCoverage};
use super::witnesses::{ActiveExecutionRoutes, TradeWitness, MAX_HELD_REPORT_TRADES, MAX_TRADE_WITNESSES};
use super::super::{commission, native_facts, reports};

/// Delivery is limited to the currently active native generation and login day,
/// and must enqueue through the owning Nautilus emitter.
#[derive(Clone, Copy)]
pub(in crate::execution) struct PrivateDelivery<'a> {
    pub generation: u64,
    pub day: &'a str,
    pub emitter: &'a ExecutionEventEmitter,
}

/// Proven terms, Core attribution and terminal cancellation cutoff of a
/// recovered local order. Retain its existing report delivery path.
pub(in crate::execution) struct RecoveredOrder<'a> {
    pub context: OrderContext,
    pub native: &'a OrderSnapshot,
    pub canceled_at: Option<UnixNanos>,
}

impl ExecutionRoutes {
    /// Retain the native fact before enqueue; only successful enqueue changes
    /// its delivery state. The Core query/fee consumer sees the same witness.
    /// Neither observation nor enqueue proves Core application.
    pub(in crate::execution) fn enqueue_local_fill(&self, generation: u64, emitter: &ExecutionEventEmitter,
        observation: &Arc<InvestorRow<TradeSnapshot>>, fill: OrderFilled) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation
            && routes.account == emitter.account_id() && routes.account == fill.account_id
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP local fill outside active isolated route")?;
        ensure!(routes.trades.get(&fill.trade_id).is_none_or(|prior|
            matches!(prior.coverage, TradeCoverage::HeldLocal { .. })),
            "CTP local fill already observed without pending association");
        ensure!(fill.commission.is_some(), "CTP local fill commission unavailable");
        let trade = fill.trade_id;
        let venue = fill.venue_order_id;
        let was_held = routes.trades.contains_key(&trade);
        if was_held {
            ensure!(routes.held.get(&venue).is_some_and(|ids| ids.contains(&trade)),
                "Missing CTP held local delivery index");
        }
        let witness = routes.retain_local_witness(trade, venue, observation,
            fill.commission, TradeCoverage::LocalObserved)?;
        emitter.try_send_order_event(OrderEventAny::Filled(fill))?;
        witness.coverage = TradeCoverage::LocalEnqueued;
        if was_held { routes.remove_pending(venue, trade); }
        Ok(())
    }

    /// Exact report-owned replay has no new physical effect. Preserve
    /// the original native witness, not merely a matching venue or TradeID.
    /// This does not acknowledge Core application or suppress held delivery.
    pub(in crate::execution) fn is_covered_replay(&self, generation: u64, event: &TraderPrivateEvent) -> Result<bool> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route unavailable for replay check")?;
        match event {
            TraderPrivateEvent::Order(_, observation) => {
                let row = observation.order();
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                let definition = routes.definition(exchange, &row.instrument)
                    .context("Missing definition for report replay")?;
                let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
                Ok(routes.native_orders.get(&venue).is_some_and(|prior|
                    prior.route == OrderRoute::Report && prior.native.order() == row
                        && prior.native.raw_system_id() == observation.raw_system_id()))
            }
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
                let definition = routes.definition(exchange, &row.instrument)
                    .context("Missing definition for report replay")?;
                let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
                let trade = native_facts::trade_id(definition.id(), &row.trading_day, &row.trade_id)?;
                Ok(routes.trades.get(&trade).is_some_and(|prior|
                    prior.coverage.report_covered() && prior.native.trade() == row && prior.venue == venue))
            }
            TraderPrivateEvent::Command(..) => Ok(false),
        }
    }

    #[cfg(test)]
    pub(super) fn project_order(&self, generation: u64, day: &str, account: AccountId,
        at: UnixNanos, observation: &InvestorRow<OrderSnapshot>) -> Result<OrderStatusReport> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation)
            .context("CTP private order outside active report route")?;
        routes.project_order(day, account, at, observation)
    }

    pub(in crate::execution) fn deliver_live(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent, rates: Option<&CommissionRateObservations>) -> Result<()> {
        self.deliver_with_fee(generation, day, emitter, event, |_, _| None, rates)
    }

    pub(in crate::execution) fn deliver_with_fee(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
        let (at, observation) = match event {
            TraderPrivateEvent::Order(at, observation) => (at, observation),
            TraderPrivateEvent::Trade(at, observation) => {
                return self.deliver_trade(PrivateDelivery { generation, day, emitter }, ReceivedTrade { received: at, native: &observation },
                    None, original_fee, live_rates);
            }
            TraderPrivateEvent::Command(..) => anyhow::bail!("Unexpected CTP private command reply on report route"),
        };
        // Establish the actual limit-order terms before allowing fill-only
        // ingress to Core. CTP exposes an order channel: do not accidentally
        // materialize a Market order from a trade that arrived first.
        let held = {
            let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
            let routes = active.as_mut().filter(|routes| routes.generation == generation)
                .context("CTP private order outside active report route")?;
            // Project, validate the witness, and enqueue under one route
            // revision. Core attribution cannot change between those steps.
            let report = routes.project_order(day, emitter.account_id(), at, &observation)?;
            let venue = report.venue_order_id;
            routes.check_pending_owner(venue, false)?;
            // Do not regress a confirmed terminal selector or cumulative
            // native quantity on a replay. New economic facts use reports.
            if let Some(prior) = routes.native_orders.get(&venue) {
                let prior = &prior.native;
                let terminal = matches!(prior.state, Some(OrderState::Filled | OrderState::Canceled));
                if terminal && !matches!(observation.state, Some(OrderState::Filled | OrderState::Canceled)) {
                    ensure!(observation.traded <= prior.traded, "CTP stale order contains new economic facts");
                    return Ok(());
                }
                if terminal {
                    ensure!(prior.state == observation.state && prior.traded == observation.traded
                        && prior.cancel_time == observation.cancel_time, "CTP conflicting terminal report status");
                } else if observation.traded < prior.traded {
                    ensure!(!matches!(observation.state, Some(OrderState::Filled | OrderState::Canceled)),
                        "CTP regressing terminal report quantity");
                    return Ok(());
                }
            }
            let canceled = (observation.state == Some(OrderState::Canceled))
                .then_some((observation.traded, report.ts_last));
            let mut held = Vec::new();
            for id in routes.held.get(&venue).into_iter().flatten() {
                let trade = routes.trades.get(id).context("Missing held report trade witness")?;
                let TradeCoverage::HeldReport { received } = trade.coverage else {
                    anyhow::bail!("CTP held report index conflicts with trade witness");
                };
                ensure!(trade.venue == venue, "CTP held report venue mismatch");
                if let Some((_, canceled_at)) = canceled {
                    let row = trade.native.trade();
                    ensure!(native_facts::event_time(&row.date, &row.time)? <= canceled_at,
                        "CTP cancellation timestamp precedes held fill");
                }
                held.push((received, Arc::clone(&trade.native)));
            }
            emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
            routes.retain_report_order(venue, observation, canceled);
            held
        };
        for (received, native) in held {
            self.deliver_trade(PrivateDelivery { generation, day, emitter }, ReceivedTrade { received, native: &native }, None,
                |_, _| None, None)?;
        }
        Ok(())
    }

    /// A newly observed private trade for a terminal/recovered order is
    /// not necessarily a historical trade. Reuse the report fee gate:
    /// original evidence first, otherwise a rate observed strictly before
    /// execution. Query history is still handled by reconciliation.
    pub(in crate::execution) fn deliver_recovered_trade(&self, delivery: PrivateDelivery<'_>,
        receipt: ReceivedTrade<'_>, recovered: RecoveredOrder<'_>,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
        self.deliver_trade(delivery, receipt, Some(recovered), original_fee, live_rates)
    }

    fn deliver_trade(&self, delivery: PrivateDelivery<'_>, receipt: ReceivedTrade<'_>,
        recovered: Option<RecoveredOrder<'_>>,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
        let PrivateDelivery { generation, day, emitter } = delivery;
        let ReceivedTrade { received: at, native: observation } = receipt;
        let row = observation.trade();
        ensure!(row.trading_day == day, "CTP private trade outside current login day");
        let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation)
            .context("CTP private trade outside active report route")?;
        ensure!(routes.fault.is_none() && routes.account == emitter.account_id(),
            "CTP private trade route has conflicting attribution or account");
        let definition = routes.definition(exchange, &row.instrument)
            .context("Missing definition for CTP private trade")?;
        let instrument = definition.id();
        let identity = native_facts::TradeIdentity::new(row, instrument)?;
        let venue = identity.venue;
        let trade = identity.id;
        let queried_fee = if let Some(witness) = routes.trades.get(&trade) {
            ensure!(witness.native.trade() == row && witness.venue == venue
                && !witness.coverage.is_local(), "CTP conflicting replayed private trade");
            if witness.coverage.report_covered() {
                // Covered startup history or a successfully enqueued private
                // report. Only this state suppresses a repeated callback.
                return Ok(());
            }
            ensure!(witness.coverage != TradeCoverage::ReportObserved,
                "CTP report trade already observed without successful enqueue");
            if witness.coverage == TradeCoverage::Query {
                Some(witness.commission.context("CTP query witness missing commission")?)
            } else { None }
        } else { None };
        let fact = identity.validate(definition, at)?;
        let offset = row.offset.context("Missing CTP private trade offset")?;
        ensure!(routes.trades.contains_key(&trade) || routes.trades.len() < MAX_TRADE_WITNESSES,
            "CTP report trade witness capacity exhausted");
        let side = native_facts::nautilus_side(row.side.context("Missing CTP trade side")?);
        let price = fact.price;
        let ts_event = fact.at;
        let report_order = routes.native_orders.get(&venue).filter(|row| row.route == OrderRoute::Report);
        let native_order = recovered.as_ref().map(|order| order.native)
            .or_else(|| report_order.map(|order| order.native.order()));
        ensure!(recovered.is_some() || routes.native_orders.get(&venue)
            .is_none_or(|row| row.route == OrderRoute::Report),
            "CTP local order trade requires typed or recovered delivery");
        if let Some(native_order) = native_order {
            fact.check_order(native_order, definition)?;
        }
        // The callback may arrive after the cancellation. Only the native
        // execution time is comparable with the retained venue cutoff.
        let canceled_at = recovered.as_ref().and_then(|order| order.canceled_at)
            .or_else(|| report_order.and_then(|order| order.canceled.map(|(_, at)| at)));
        ensure!(canceled_at.is_none_or(|canceled_at| ts_event <= canceled_at),
            "CTP private trade timestamp follows retained cancellation");
        let owner = recovered.as_ref().map(|order| &order.context).or_else(|| routes.core_attributions.get(&venue));
        ensure!(owner.is_some() || !routes.unresolved_instruments.contains(&instrument),
            "CTP unconfirmed local order prevents external identity classification");
        if let Some(context) = owner {
            ensure!(context.identity.instrument_id == instrument && context.identity.order_side == side
                && (if native_order.is_some() { !context.is_reduce_only || offset != Offset::Open }
                    else { context.is_reduce_only == (offset != Offset::Open) })
                && context.quantity.as_decimal() >= rust_decimal::Decimal::from(row.quantity)
                && context.price.is_none_or(|limit| match side {
                    OrderSide::Buy => price <= limit, OrderSide::Sell => price >= limit,
                }), "CTP private trade conflicts with registered order terms");
        }
        // Reuse the first fee, or calculate only from the observed offset.
        // No certified mixed-close allocation exists in the live session.
        let held = routes.trades.get(&trade).filter(|prior|
            matches!(prior.coverage, TradeCoverage::HeldReport { .. }));
        let was_held = held.is_some();
        let fee = if let Some(prior) = held {
            ensure!(routes.held.get(&venue).is_some_and(|ids| ids.contains(&trade)),
                "CTP missing held report index");
            prior.commission.context("CTP held report commission unknown")?
        } else if let Some(fee) = queried_fee {
            fee
        } else {
            let allocation = CommissionAllocation::from_observed_offset(offset, row.quantity as u32);
            commission::report_fee(original_fee(venue, trade), live_rates, definition,
                day, allocation, &fact).with_context(|| commission::UnpricedTrade { instrument, trade })?
        };
        // A worker has no current Core logical position view. Retain
        // external close facts for the standard Cache-backed fill query.
        let external_close = offset != Offset::Open && recovered.is_none()
            && !routes.submitted_locally.contains(&venue);
        if external_close && queried_fee.is_some() && native_order.is_some() {
            return Ok(()); // A standard query can safely re-report the original fact.
        }
        if native_order.is_none() || external_close {
            ensure!(was_held || routes.held_count < MAX_HELD_REPORT_TRADES,
                "CTP external trade-before-order holding capacity exhausted");
            if !was_held {
                routes.check_pending_owner(venue, false)?;
                let coverage = TradeCoverage::HeldReport { received: at };
                if let Some(witness) = routes.trades.get_mut(&trade) {
                    witness.coverage = coverage;
                } else {
                    routes.trades.insert(trade, TradeWitness {
                        native: Arc::clone(observation), venue, commission: Some(fee), coverage,
                    });
                }
                routes.held.entry(venue).or_default().push(trade);
                routes.held_count += 1;
            }
            return Ok(());
        }
        let report = FillReport::new(emitter.account_id(), instrument, venue, trade, side,
            Quantity::from(row.quantity as u64), price, fee, LiquiditySide::NoLiquiditySide,
            owner.map(|context| context.identity.client_order_id), None, ts_event, at, None);
        // Preserve first native facts even if the channel fails. Only a
        // successful enqueue advances delivery progress; this is not a Core ACK.
        let witness = routes.trades.entry(trade).or_insert_with(|| TradeWitness {
            native: Arc::clone(observation), venue, commission: Some(fee), coverage: TradeCoverage::ReportObserved,
        });
        emitter.try_send_execution_report(ExecutionReport::Fill(Box::new(report)))?;
        witness.coverage = TradeCoverage::ReportEnqueued;
        if let Some(order) = routes.native_orders.get_mut(&venue).filter(|order| order.route == OrderRoute::Report) {
            order.latest_fill_at = order.latest_fill_at.max(Some(ts_event));
        }
        if was_held {
            // Checked above before enqueue. Preserve the remaining FIFO suffix.
            routes.remove_pending(venue, trade);
            routes.held_count -= 1;
        }
        Ok(())
    }
}

impl ActiveExecutionRoutes {
    fn project_order(&self, day: &str, account: AccountId,
        at: UnixNanos, observation: &InvestorRow<OrderSnapshot>) -> Result<OrderStatusReport> {
        let row = observation.order();
        ensure!(row.trading_day == day, "CTP private order outside current login trading day");
        let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        ensure!(observation.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP private order has no proven venue identity");
        // The standard status report is a real native fact, even when its
        // cumulative quantity differs from Core. requires_authoritative_fills
        // makes Core defer fill-dependent transitions; it cannot create fees.
        ensure!(self.fault.is_none() && self.account == account,
            "CTP private report route has conflicting Core attribution or account");
        let definition = self.definition(exchange, &row.instrument)
            .context("Missing definition for CTP private order")?;
        let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
        self.check_order_witness(venue, observation)?;
        let prior = self.native_orders.get(&venue);
        let canceled = prior.and_then(|order| order.canceled);
        let mut report = reports::order_report_for_venue(row, account, at, definition, venue, canceled)?;
        ensure!(report.order_status != OrderStatus::Canceled
            || prior.and_then(|order| order.latest_fill_at).is_none_or(|fill_at| fill_at <= report.ts_last),
            "CTP cancellation timestamp precedes retained fill");
        if let Some(context) = self.core_attributions.get(&report.venue_order_id) {
            if prior.is_some() {
                reports::project_known_order_terms(context, &mut report)?;
            } else {
                reports::check_report_terms(context, &report)?;
            }
            report.client_order_id = Some(context.identity.client_order_id);
        } else {
            ensure!(!self.unresolved_instruments.contains(&definition.id()),
                "CTP unconfirmed local order prevents external identity classification");
        }
        Ok(report)
    }
}
