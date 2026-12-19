//! Native execution delivery routes shared by the client and Trader worker.
//! Core remains the only logical order and position owner. Local and report
//! routes distinguish delivery paths, not ownership of logical orders.
//! The shared handoff retains definitions, proven Core attribution and native
//! witnesses, not a second order/position state or Core apply acknowledgement.

use std::{collections::{HashMap, hash_map::Entry}, sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}}};

use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, messages::{ExecutionReport, execution::CancelOrder}};
use nautilus_core::UnixNanos;
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, ClientOrderId, InstrumentId, TradeId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport},
    types::{Currency, Money, Quantity},
};
use tokio::sync::Notify;

use crate::{common::{enums::{CtpExchange, UnknownCtpExchange, ctp_venue, split_future_id},
    exchange_rules::CommissionAllocation},
    ctp_api::{InvestorRow, Offset, OrderSnapshot, OrderState, CommissionRateObservations, TradeSnapshot, TraderSessionEvidence, TraderPrivateEvent, TraderSession}};
use super::{commands::{CancelCorrelation, CommandAttempts, CommandKind}, commission, native_facts, reports};

const MAX_TRADE_WITNESSES: usize = 16_384;
const MAX_REPORT_ORDER_WITNESSES: usize = 4096;
const MAX_HELD_REPORT_TRADES: usize = 256;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TradeCoverage {
    Query,
    Startup,
    ReportObserved,
    ReportEnqueued,
    HeldReport { received: UnixNanos },
    LocalObserved,
    LocalEnqueued,
    HeldLocal { received: UnixNanos, source: &'static str, rate_received: Option<u64> },
}

impl TradeCoverage {
    pub(super) fn is_local(self) -> bool {
        matches!(self, Self::LocalObserved | Self::LocalEnqueued | Self::HeldLocal { .. })
    }

    fn report_covered(self) -> bool {
        matches!(self, Self::Startup | Self::ReportEnqueued)
    }
}

struct TradeWitness {
    native: Arc<InvestorRow<TradeSnapshot>>,
    venue: VenueOrderId,
    // None is a first observed unknown, only in the isolated typed path.
    commission: Option<Money>,
    coverage: TradeCoverage,
}

#[derive(Default)]
pub(super) struct ExecutionRoutes {
    active: Mutex<Option<ActiveExecutionRoutes>>,
    activation: Notify,
}

/// Native row plus a timestamp only for a proven terminal cancellation.
/// The existing bounded witness retains the date, not a second order state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OrderRoute {
    Local(ClientOrderId),
    Report,
}

impl OrderRoute {
    pub(super) fn local(self) -> Option<ClientOrderId> {
        match self { Self::Local(id) => Some(id), Self::Report => None }
    }
}

struct NativeOrderWitness {
    native: Arc<InvestorRow<OrderSnapshot>>,
    route: OrderRoute,
    // Report delivery maintains this witness; local delivery uses its own
    // cumulative-fill/cancellation progress (never a second timestamp).
    canceled: Option<(i32, UnixNanos)>,
    latest_fill_at: Option<UnixNanos>,
}

struct ActiveExecutionRoutes {
    generation: u64,
    account: AccountId,
    // The worker owns local typed delivery. Both routes retain
    // native fees here, but only public report routes retain query-first fees.
    public_report_scope: bool,
    definitions: HashMap<CtpExchange, HashMap<String, InstrumentAny>>,
    core_attributions: HashMap<VenueOrderId, OrderContext>,
    native_orders: HashMap<VenueOrderId, NativeOrderWitness>,
    report_order_count: usize,
    // One pending index for both delivery paths, in native arrival order.
    // Report-held entries have a separate burst bound but reserve a slot
    // in the shared trade witness budget before delivery.
    held: HashMap<VenueOrderId, Vec<TradeId>>,
    held_count: usize,
    trades: HashMap<TradeId, TradeWitness>,
    fault: Option<String>,
}

impl ExecutionRoutes {
    /// Called when a valid startup report has been composed, not after Core
    /// reconciliation. The worker may enqueue reports; Core applies them
    /// using its normal startup/runner ordering. No command gate opens here.
    pub(super) fn activate(&self, generation: u64, current: &AtomicU64, session_evidence: &TraderSessionEvidence,
        cache: &Cache, mass: &ExecutionMassStatus,
        native_orders: &[InvestorRow<OrderSnapshot>], native_trades: &[InvestorRow<TradeSnapshot>],
        public_report_scope: bool) -> Result<()> {
        let mut routes = ActiveExecutionRoutes { generation, account: mass.account_id, public_report_scope,
            definitions: HashMap::new(), core_attributions: HashMap::new(),
            native_orders: HashMap::new(), report_order_count: 0, held: HashMap::new(), held_count: 0, trades: HashMap::new(), fault: None };
        // Preallocate existing bounded witness budgets during activation,
        // outside private delivery. The isolated route also binds local orders.
        let local_capacity = if public_report_scope { 0 } else { super::orders::MAX_LOCAL_ORDER_WITNESSES };
        routes.native_orders.try_reserve(MAX_REPORT_ORDER_WITNESSES + local_capacity)?;
        routes.trades.try_reserve(MAX_TRADE_WITNESSES)?;
        for definition in cache.instruments(&ctp_venue(), None) {
            if matches!(definition, InstrumentAny::FuturesContract(_)) {
                routes.insert_definition(native_facts::contract(cache, definition.id())?.clone())?;
            }
        }
        for report in mass.order_reports().values() {
            // All restored identities are standard report-owned, including
            // previously submitted local orders. This is not send admission.
            if let Some(id) = report.client_order_id {
                let order = cache.order(&id).context("Missing confirmed Core order for private report route")?;
                let context = OrderContext::from(&*order);
                reports::check_report_terms(&context, report)?;
                routes.register(report.venue_order_id, context)?;
            }
        }
        let reports = mass.order_reports();
        for native in native_orders {
            let row = native.order();
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let definition = routes.definition(exchange, &row.instrument)
                .context("Missing definition for report-owned order")?;
            let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
            let report = reports.get(&venue).context("Missing report-owned native order")?;
            routes.check_order_witness(venue, native)?;
            routes.retain_report_order(venue, Arc::new(native.clone()),
                (row.state == Some(OrderState::Canceled)).then_some((row.traded, report.ts_last)));
        }
        let fills: HashMap<_, _> = mass.fill_reports().into_values().flatten().map(|report| (report.trade_id, report)).collect();
        // A startup trade is covered by the common report, not by a
        // synthetic typed submit lifecycle for a previous generation.
        for native in native_trades {
            let row = native.trade();
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let definition = routes.definition(exchange, &row.instrument)
                .context("Missing definition for covered private trade")?;
            let trade = native_facts::trade_id(definition.id(), &row.trading_day, &row.trade_id)?;
            let report = fills.get(&trade).context("Missing covered private fill report")?;
            ensure!(report.venue_order_id == native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?,
                "CTP covered trade identity conflict");
            let order = routes.native_orders.get_mut(&report.venue_order_id)
                .context("CTP covered report trade has no native order witness")?;
            order.latest_fill_at = order.latest_fill_at.max(Some(report.ts_event));
            ensure!(routes.trades.len() < MAX_TRADE_WITNESSES
                && routes.trades.insert(trade, TradeWitness { native: Arc::new(native.clone()), venue: report.venue_order_id,
                    commission: Some(report.commission), coverage: TradeCoverage::Startup }).is_none(),
                "CTP covered private trade witness capacity or identity conflict");
        }
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        // Serialize route installation with the worker's loss decision:
        // the worker clears the generation before checking is_active.
        // Either it observes our installed route and ends the worker, or
        // we observe the expired generation here and never install it.
        ensure!(generation != 0 && current.load(Ordering::Acquire) == generation && session_evidence.initial_evidence_unchanged(),
            "CTP report route activation belongs to expired or changed native evidence");
        ensure!(active.is_none(), "CTP private report route already activated");
        *active = Some(routes);
        drop(active);
        self.activation.notify_one();
        Ok(())
    }

    /// Read existing evidence under the route lock. Never carry a witness
    /// across generations or install a new route from a query response.
    pub(super) fn query_cancellations<'a>(&self, generation: u64,
        rows: impl IntoIterator<Item = &'a OrderSnapshot>, local_orders: Option<&super::orders::LocalOrders>,
        observed: UnixNanos,
    ) -> Result<reports::CancelTimes> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let mut times = reports::CancelTimes::new();
        let Some(routes) = active.as_ref() else { return Ok(times); };
        ensure!(routes.generation == generation && routes.fault.is_none(), "CTP order query route expired");
        for row in rows {
            if row.state != Some(OrderState::Canceled) || row.system_id.is_empty() { continue; }
            let Ok(exchange) = row.exchange.as_ref() else { continue; };
            let Some(definition) = routes.definition(*exchange, &row.instrument) else { continue; };
            let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
            let Some(prior) = routes.native_orders.get(&venue) else { continue; };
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
    pub(super) fn queried_fill_cancellation(&self, generation: u64, account: AccountId,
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
    pub(super) fn query_commission(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<Money>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref() else { return Ok(None); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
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
    pub(super) fn trade_coverage(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<TradeCoverage>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation
            && routes.account == account && routes.fault.is_none())
            .context("CTP trade verification outside active route")?;
        routes.trade_coverage(trade, venue, row)
    }

    /// Resolve identity, owner and first-observation coverage from a single
    /// route revision. The borrowed TradeIdentity stays bound to this row.
    pub(super) fn resolve_native_trade<'a>(&self, generation: u64, account: AccountId,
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
    pub(super) fn ensure_query_estimate_scope(&self, generation: u64, account: AccountId) -> Result<()> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref() else { return Ok(()); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        ensure!(routes.public_report_scope, "CTP isolated query fill has no first native or Core commission");
        Ok(())
    }

    /// Retain the first observation while its native order is unresolved.
    pub(super) fn retain_held_local(&self, generation: u64, account: AccountId,
        trade: TradeId, venue: VenueOrderId, observation_row: &Arc<InvestorRow<TradeSnapshot>>, received: UnixNanos,
        observation: commission::CommissionObservation) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation && routes.account == account
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP held local trade outside active isolated route")?;
        let coverage = TradeCoverage::HeldLocal { received, source: observation.source,
            rate_received: observation.rate_received };
        let new = !routes.trades.contains_key(&trade);
        ensure!(routes.trades.get(&trade).is_none_or(|prior| prior.coverage == coverage),
            "CTP conflicting held local trade state");
        routes.check_pending_owner(venue, true)?;
        routes.retain_local_witness(trade, venue, observation_row, observation.fee, coverage)?;
        if new {
            routes.held.entry(venue).or_default().push(trade);
        }
        Ok(())
    }

    /// Retain the native fact before enqueue; only successful enqueue changes
    /// its delivery state. The Core query/fee consumer sees the same witness.
    /// Neither observation nor enqueue proves Core application.
    pub(super) fn enqueue_local_fill(&self, generation: u64, emitter: &ExecutionEventEmitter,
        observation: &Arc<InvestorRow<TradeSnapshot>>, fill: OrderFilled) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation
            && routes.account == emitter.account_id() && routes.account == fill.account_id
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP local fill outside active isolated route")?;
        ensure!(routes.trades.get(&fill.trade_id).is_none_or(|prior|
            matches!(prior.coverage, TradeCoverage::HeldLocal { .. })),
            "CTP local fill already observed without pending association");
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

    /// The same pending index serves both delivery paths. A local order
    /// may release only the FIFO whose witnesses were retained as local.
    pub(super) fn local_pending(&self, generation: u64, venue: VenueOrderId) -> Result<Vec<TradeId>> {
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

    pub(super) fn held_local(&self, generation: u64, account: AccountId,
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

    /// Retain first fees after the entire selected fill projection validates.
    /// No Core apply ACK, native callback, or ownership change is implied.
    /// Recheck all existing witnesses under the same lock before committing
    /// any new row: a private callback may have won the race with projection.
    pub(super) fn retain_query_commissions<'a>(&self, generation: u64, account: AccountId,
        facts: impl IntoIterator<Item = (&'a InvestorRow<TradeSnapshot>, &'a FillReport)>) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_mut() else { return Ok(()); };
        ensure!(routes.generation == generation && routes.account == account && routes.fault.is_none(),
            "CTP fill query route expired or wrong account");
        let mut additions = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (row, report) in facts {
            let trade = report.trade_id;
            let venue = report.venue_order_id;
            ensure!(seen.insert(trade) && report.account_id == account
                && report.commission.currency == Currency::CNY()
                && report.commission.as_decimal() >= rust_decimal::Decimal::ZERO,
                "CTP invalid query commission witness");
            if let Some(prior) = routes.trades.get(&trade) {
                ensure!(prior.native.trade() == row.trade() && prior.venue == venue
                    && prior.commission == Some(report.commission),
                    "CTP queried commission conflicts with retained evidence");
            } else if routes.public_report_scope {
                let canceled_at = routes.native_orders.get(&venue).and_then(|order| order.canceled.map(|(_, at)| at));
                ensure!(canceled_at.is_none_or(|at| report.ts_event <= at),
                    "CTP queried trade timestamp follows retained cancellation");
                additions.push((row, report));
            }
        }
        ensure!(routes.trades.len().saturating_add(additions.len()) <= MAX_TRADE_WITNESSES,
            "CTP report trade witness capacity exhausted");
        for (row, report) in additions {
            routes.trades.insert(report.trade_id, TradeWitness {
                native: Arc::new(row.clone()), venue: report.venue_order_id, commission: Some(report.commission),
                coverage: TradeCoverage::Query,
            });
            if let Some(order) = routes.native_orders.get_mut(&report.venue_order_id) {
                order.latest_fill_at = order.latest_fill_at.max(Some(report.ts_event));
            }
        }
        Ok(())
    }

    /// Compare a repeat mass observation with all previously
    /// retained native facts, including fills not yet associated to orders.
    /// A query is not a private stream ACK or proof of economic continuity.
    pub(super) fn validate_repeat_snapshot(&self, generation: u64,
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

    pub(super) fn is_active(&self, generation: u64) -> bool {
        self.active.lock().is_ok_and(|active| active.as_ref().is_some_and(|routes| routes.generation == generation))
    }

    pub(super) async fn wait_change(&self) {
        self.activation.notified().await;
    }

    /// register_external_order has no Result return. An attribution conflict
    /// must still fail the live route instead of falling back to venue-only
    /// reports against a potentially conflicting Core identity.
    pub(super) fn record_fault(&self, generation: u64, reason: String) {
        if let Ok(mut active) = self.active.lock()
            && let Some(routes) = active.as_mut().filter(|routes| routes.generation == generation)
            && routes.fault.is_none()
        {
            routes.fault = Some(reason);
        }
        self.activation.notify_one();
    }

    pub(super) fn healthy_active(&self, generation: u64) -> Result<bool> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref().filter(|routes| routes.generation == generation) else {
            return Ok(false);
        };
        if let Some(reason) = &routes.fault {
            anyhow::bail!("CTP private report route invalidated: {reason}");
        }
        Ok(true)
    }

    pub(super) fn ensure_healthy(&self, generation: u64) -> Result<()> {
        self.healthy_active(generation).map(|_| ())
    }

    /// An explicit definition handoff from Core. If a definition is not
    /// known at activation or through later handoff, private projection
    /// fails explicitly rather than guessing the native symbol mapping.
    pub(super) fn on_instrument(&self, generation: u64, definition: InstrumentAny) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        if let Some(routes) = active.as_mut().filter(|routes| routes.generation == generation) {
            routes.insert_definition(definition)?;
        }
        Ok(())
    }

    pub(super) fn register(&self, generation: u64, venue: VenueOrderId,
        context: OrderContext, definition: InstrumentAny) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation)
            .context("CTP external order registration outside active report route")?;
        ensure!(definition.id() == context.identity.instrument_id, "CTP external order definition mismatch");
        routes.insert_definition(definition)?;
        routes.register(venue, context)
    }

    /// The original scoped native row is the only cancel selector. A Core
    /// venue ID is not a substitute for the raw padded OrderSysID.
    pub(super) fn cancel(&self, generation: u64, day: &str, session: &mut TraderSession,
        emitter: &ExecutionEventEmitter, cmd: CancelOrder, attempts: &mut CommandAttempts) -> Result<()> {
        let result = (|| -> Result<i32> {
            let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
            let routes = active.as_ref().filter(|routes| routes.generation == generation)
                .context("CTP report-owned cancel outside active route")?;
            ensure!(routes.fault.is_none(), "CTP report route invalidated");
            let venue = cmd.venue_order_id.context("Missing confirmed Core venue order identity")?;
            let native = routes.cancel_target(day, &cmd, attempts)?;
            ensure!(attempts.report_capacity(), "CTP report cancel correlation capacity exhausted");
            session.dispatch_cancel(native, cmd.instrument_id, &native.instrument, |attempt| {
                attempts.register(attempt, CommandKind::ReportCancel(CancelCorrelation::new(&cmd, venue)), false);
            })
        })();
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                log::warn!("CTP report-owned cancel {} unresolved: native result {code}", cmd.command_id);
                Ok(())
            }
            Err(error) => super::commands::deny_cancel(emitter, &cmd, &error.to_string()),
        }
    }

    pub(super) fn report_order_terminal(&self, generation: u64, venue: VenueOrderId) -> Result<bool> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route invalidated")?;
        Ok(routes.native_orders.get(&venue).is_some_and(|row|
            row.route == OrderRoute::Report && matches!(row.native.state, Some(OrderState::Filled | OrderState::Canceled))))
    }

    /// Rebase cannot certify availability while an external economic fact
    /// is still held, or while a report-owned native action has no outcome.
    pub(super) fn physical_refresh_safe(&self, generation: u64, attempts: &CommandAttempts) -> bool {
        self.active.lock().is_ok_and(|active| active.as_ref().is_some_and(|routes|
            routes.generation == generation && routes.fault.is_none() && routes.held.is_empty()
                && attempts.pending_report_cancels().all(|venue|
                    routes.native_orders.get(&venue).is_some_and(|order|
                        order.route == OrderRoute::Report
                            && matches!(order.native.state, Some(OrderState::Filled | OrderState::Canceled))))))
    }

    /// Exact report-owned replay has no new physical effect. Preserve
    /// the original native witness, not merely a matching venue or TradeID.
    /// This does not acknowledge Core application or suppress held delivery.
    pub(super) fn is_covered_replay(&self, generation: u64, event: &TraderPrivateEvent) -> Result<bool> {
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

    /// Resolve the native definition and report-side venue claim in the same
    /// short critical section. A report-owned venue outranks a coincident
    /// OrderRef on an unresolved submit; a trade has no FrontID/SessionID.
    pub(super) fn resolve_native_order(&self, generation: u64, raw: &str,
        exchange: &Result<CtpExchange, UnknownCtpExchange>, day: &str, system_id: &str)
        -> Result<(InstrumentId, VenueOrderId, Option<OrderRoute>)> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route unavailable for native ownership")?;
        let id = routes.resolve_native(raw, exchange)?;
        let venue = native_facts::order_id(id, day, system_id)?;
        Ok((id, venue, routes.native_orders.get(&venue).map(|witness| witness.route)))
    }

    pub(super) fn order_route(&self, generation: u64, venue: VenueOrderId)
        -> Result<Option<OrderRoute>> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP native order association outside active route")?;
        Ok(routes.native_orders.get(&venue).map(|witness| witness.route))
    }

    /// Commit the same immutable selector used by the typed delivery record.
    /// Neither Core application nor a successful SDK response is inferred.
    pub(super) fn bind_local_order(&self, generation: u64, venue: VenueOrderId,
        owner: ClientOrderId, native: Arc<InvestorRow<OrderSnapshot>>) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation
            && routes.fault.is_none() && !routes.public_report_scope)
            .context("CTP local association outside active isolated route")?;
        ensure!(!routes.native_orders.contains_key(&venue), "CTP venue already has a native owner");
        routes.check_pending_owner(venue, true)?;
        ensure!(routes.core_attributions.get(&venue).is_none_or(|context| context.identity.client_order_id == owner),
            "CTP local order conflicts with registered Core attribution");
        let row = native.order();
        ensure!(native.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP local order lacks original venue selector");
        let id = routes.resolve_native(&row.instrument, &row.exchange)?;
        ensure!(native_facts::order_id(id, &row.trading_day, &row.system_id)? == venue,
            "CTP local native venue selector mismatch");
        routes.native_orders.insert(venue, NativeOrderWitness {
            native, route: OrderRoute::Local(owner), canceled: None, latest_fill_at: None,
        });
        Ok(())
    }

    /// Reuse the native definition index; no Core cache access on worker.
    pub(super) fn resolve_native(&self, generation: u64, raw: &str,
        exchange: &Result<CtpExchange, UnknownCtpExchange>) -> Result<InstrumentId> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP native identity outside active definition scope")?;
        routes.resolve_native(raw, exchange)
    }

    /// The serialized private consumer checks report-side claims before
    /// entering the local typed/held path. Report identity cannot migrate
    /// into an active local lifecycle on the strength of a later selector.
    pub(super) fn ensure_unclaimed_trade(&self, generation: u64, trade: TradeId) -> Result<()> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation)
            .context("CTP trade identity check outside active route")?;
        ensure!(routes.trades.get(&trade).is_none_or(|witness| witness.coverage.is_local()),
            "CTP trade identity already owned by standard report route; reconciliation required");
        Ok(())
    }

    #[cfg(test)]
    fn project_order(&self, generation: u64, day: &str, account: AccountId,
        at: UnixNanos, observation: &InvestorRow<OrderSnapshot>) -> Result<OrderStatusReport> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation)
            .context("CTP private order outside active report route")?;
        routes.project_order(day, account, at, observation)
    }

    pub(super) fn deliver_live(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent, rates: Option<&CommissionRateObservations>) -> Result<()> {
        self.deliver_with_fee(generation, day, emitter, event, |_, _| None, rates)
    }

    pub(super) fn deliver_with_fee(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
        let (at, observation) = match event {
            TraderPrivateEvent::Order(at, observation) => (at, observation),
            TraderPrivateEvent::Trade(at, observation) => {
                return self.deliver_trade(generation, day, emitter, at, &observation, None, original_fee, live_rates);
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
            self.deliver_trade(generation, day, emitter, received, &native, None,
                |_, _| None, None)?;
        }
        Ok(())
    }

    /// A newly observed private trade for a terminal/recovered order is
    /// not necessarily a historical trade. Reuse the report fee gate:
    /// original evidence first, otherwise a rate observed strictly before
    /// execution. Query history is still handled by reconciliation.
    pub(super) fn deliver_recovered_trade(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, at: UnixNanos, observation: &Arc<InvestorRow<TradeSnapshot>>,
        context: OrderContext, native_order: &OrderSnapshot, canceled_at: Option<UnixNanos>,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
        self.deliver_trade(generation, day, emitter, at, observation,
            Some((context, native_order, canceled_at)), original_fee, live_rates)
    }

    fn deliver_trade(&self, generation: u64, day: &str, emitter: &ExecutionEventEmitter,
        at: UnixNanos, observation: &Arc<InvestorRow<TradeSnapshot>>,
        recovered: Option<(OrderContext, &OrderSnapshot, Option<UnixNanos>)>,
        original_fee: impl FnOnce(VenueOrderId, TradeId) -> Option<Money>,
        live_rates: Option<&CommissionRateObservations>) -> Result<()> {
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
        let native_order = recovered.as_ref().map(|(_, native, _)| *native)
            .or_else(|| report_order.map(|order| order.native.order()));
        ensure!(recovered.is_some() || routes.native_orders.get(&venue)
            .is_none_or(|row| row.route == OrderRoute::Report),
            "CTP local order trade requires typed or recovered delivery");
        if let Some(native_order) = native_order {
            fact.check_order(native_order, definition)?;
        }
        // The callback may arrive after the cancellation. Only the native
        // execution time is comparable with the retained venue cutoff.
        let canceled_at = recovered.as_ref().and_then(|(_, _, canceled_at)| *canceled_at)
            .or_else(|| report_order.and_then(|order| order.canceled.map(|(_, at)| at)));
        ensure!(canceled_at.is_none_or(|canceled_at| ts_event <= canceled_at),
            "CTP private trade timestamp follows retained cancellation");
        let owner = recovered.as_ref().map(|(context, _, _)| context).or_else(|| routes.core_attributions.get(&venue));
        if let Some(context) = owner {
            ensure!(context.identity.instrument_id == instrument && context.identity.order_side == side
                && context.is_reduce_only == (offset != Offset::Open) && context.quantity.as_decimal() >= rust_decimal::Decimal::from(row.quantity)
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
                day, allocation, price, ts_event, trade)?
        };
        if native_order.is_none() {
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
    fn trade_coverage(&self, trade: TradeId, venue: VenueOrderId, row: &TradeSnapshot) -> Result<Option<TradeCoverage>> {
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
            reports::check_report_terms(context, &report)?;
            report.client_order_id = Some(context.identity.client_order_id);
        }
        // Unbound public orders take the normal external report route.
        // This client has no local send path; initial mass composition
        // rejects ambiguous unresolved local identities before activation.
        Ok(report)
    }

    fn check_pending_owner(&self, venue: VenueOrderId, local: bool) -> Result<()> {
        if let Some(ids) = self.held.get(&venue) {
            let prior = self.trades.get(&ids[0]).context("Missing CTP pending trade witness")?;
            ensure!(if local { matches!(prior.coverage, TradeCoverage::HeldLocal { .. }) }
                else { matches!(prior.coverage, TradeCoverage::HeldReport { .. }) },
                "CTP conflicting pending order ownership");
        }
        Ok(())
    }

    fn remove_pending(&mut self, venue: VenueOrderId, trade: TradeId) {
        let ids = self.held.get_mut(&venue).expect("validated pending venue");
        let index = ids.iter().position(|id| *id == trade).expect("validated pending trade");
        ids.remove(index);
        if ids.is_empty() { self.held.remove(&venue); }
    }

    fn retain_local_witness(&mut self, trade: TradeId, venue: VenueOrderId,
        observation: &Arc<InvestorRow<TradeSnapshot>>, fee: Option<Money>, coverage: TradeCoverage) -> Result<&mut TradeWitness> {
        ensure!(fee.is_none_or(|fee| fee.currency == Currency::CNY()
            && fee.as_decimal() >= rust_decimal::Decimal::ZERO), "CTP invalid local commission");
        let has_capacity = self.trades.len() < MAX_TRADE_WITNESSES;
        match self.trades.entry(trade) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let prior = entry.into_mut();
                ensure!(prior.coverage.is_local() && prior.native.trade() == observation.trade() && prior.venue == venue
                    && prior.commission == fee, "CTP conflicting local commission witness");
                Ok(prior)
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                ensure!(has_capacity, "CTP report trade witness capacity exhausted");
                Ok(entry.insert(TradeWitness { native: Arc::clone(observation), venue, commission: fee, coverage }))
            }
        }
    }

    fn resolve_native(&self, raw: &str, exchange: &Result<CtpExchange, UnknownCtpExchange>)
        -> Result<InstrumentId> {
        let exchange = *exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(self.definition(exchange, raw)
            .context("Missing native instrument definition")?.id())
    }

    // The physical market partitions the native symbol namespace.
    // Borrow the symbol for lookup, never allocate a temporary key.
    fn definition(&self, exchange: CtpExchange, raw: &str) -> Option<&InstrumentAny> {
        self.definitions.get(&exchange)?.get(raw)
    }

    fn insert_definition(&mut self, definition: InstrumentAny) -> Result<()> {
        let InstrumentAny::FuturesContract(future) = &definition else { return Ok(()); };
        if future.id.venue != ctp_venue() { return Ok(()); }
        crate::common::parse::validate_definition(future.id, future)?;
        let exchange = split_future_id(&future.id)?.1;
        let raw = definition.raw_symbol();
        let definitions = self.definitions.entry(exchange).or_default();
        ensure!(definitions.get(raw.as_str()).is_none_or(|prior| prior.id() == definition.id()),
            "Ambiguous CTP private report native instrument");
        if let Some(prior) = definitions.get_mut(raw.as_str()) {
            *prior = definition;
        } else {
            definitions.insert(raw.to_string(), definition);
        }
        Ok(())
    }

    fn check_order_witness(&self, venue: VenueOrderId, observation: &InvestorRow<OrderSnapshot>) -> Result<()> {
        let row = observation.order();
        ensure!(observation.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP report-owned order lacks original venue selector");
        if let Some(prior) = self.native_orders.get(&venue) {
            ensure!(prior.route == OrderRoute::Report, "CTP venue has conflicting native owners");
            let prior = &prior.native;
            ensure!(prior.raw_system_id() == observation.raw_system_id(), "CTP conflicting raw venue selector");
            native_facts::check_native_order_terms(row, prior)?;
        } else {
            ensure!(self.report_order_count < MAX_REPORT_ORDER_WITNESSES,
                "CTP native report order witness capacity exhausted");
        }
        Ok(())
    }

    fn retain_report_order(&mut self, venue: VenueOrderId,
        native: Arc<InvestorRow<OrderSnapshot>>, canceled: Option<(i32, UnixNanos)>) {
        match self.native_orders.entry(venue) {
            Entry::Occupied(mut entry) => {
                let witness = entry.get_mut();
                witness.native = native;
                witness.canceled = canceled;
            }
            Entry::Vacant(entry) => {
                entry.insert(NativeOrderWitness {
                    native, route: OrderRoute::Report, canceled, latest_fill_at: None,
                });
                self.report_order_count += 1;
            }
        }
    }

    fn cancel_target(&self, day: &str, cmd: &CancelOrder, attempts: &CommandAttempts) -> Result<&InvestorRow<OrderSnapshot>> {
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

    fn register(&mut self, venue: VenueOrderId, context: OrderContext) -> Result<()> {
        if let Some(OrderRoute::Local(id)) = self.native_orders.get(&venue).map(|witness| witness.route) {
            ensure!(id == context.identity.client_order_id, "CTP external attribution conflicts with local order");
            return Ok(());
        }
        if let Some(prior) = self.core_attributions.get(&venue) {
            ensure!(*prior == context, "Conflicting CTP Core external order attribution");
            return Ok(());
        }
        ensure!(self.core_attributions.len() < MAX_REPORT_ORDER_WITNESSES,
            "CTP report attribution capacity exhausted");
        ensure!(self.core_attributions.values().all(|prior|
                prior.identity.client_order_id != context.identity.client_order_id),
            "Conflicting CTP Core external order attribution");
        self.core_attributions.insert(venue, context);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    impl ExecutionRoutes {
        fn deliver(&self, generation: u64, day: &str,
            emitter: &ExecutionEventEmitter, event: TraderPrivateEvent) -> Result<()> {
            self.deliver_live(generation, day, emitter, event, None)
        }
    }

    use nautilus_core::{UUID4, time::get_atomic_clock_realtime};
    use nautilus_model::orders::Order;
    use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
    use nautilus_common::{cache::{Cache, CacheView},
        clock::VirtualClock, messages::ExecutionEvent, msgbus::get_message_bus};
    use nautilus_execution::engine::ExecutionEngine;
    use nautilus_model::{enums::OrderStatus, identifiers::{ClientId, TraderId}};
    use rust_decimal::Decimal;
    use super::*;
    use crate::{
        config::{CtpCredentials, CtpExecutionClientConfig, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, LocalOrderIdentity},
        execution::{CtpExecutionClient, commands::tests::contract},
    };

    #[test]
    fn report_witness_capacity_reserved_before_private_delivery() -> Result<()> {
        let at = native_facts::event_time("20261201", "09:05:00")?;
        let account = AccountId::from("CTP-TEST");
        let cache = Cache::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
        for public in [true, false] {
            let routes = ExecutionRoutes::default();
            routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(),
                &cache, &mass, &[], &[], public)?;
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            let local = if public { 0 } else { super::super::orders::MAX_LOCAL_ORDER_WITNESSES };
            assert!(live.native_orders.is_empty() && live.trades.is_empty());
            assert!(live.native_orders.capacity() >= MAX_REPORT_ORDER_WITNESSES + local);
            assert!(live.trades.capacity() >= MAX_TRADE_WITNESSES);
        }
        Ok(())
    }

    #[test]
    #[ignore = "opt-in Release M5 local path benchmark"]
    fn benchmark_m5_report_delivery() -> Result<()> {
        use super::super::tests::{M5Samples, m5_measure, m5_samples};
        use nautilus_model::enums::AccountType;
        let day = "20261201";
        let at = native_facts::event_time(day, "09:05:00")?;
        let executed = native_facts::event_time(day, "09:01:00")?;
        let account = AccountId::from("CTP-TEST");
        for scale in [256_usize, 2048, MAX_REPORT_ORDER_WITNESSES] {
            let definition = contract();
            let id = definition.id();
            let mut cache = Cache::default();
            cache.add_instrument(definition)?;
            let routes = ExecutionRoutes::default();
            let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
            routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], true)?;
            let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
                TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
            emitter.set_sender(tx);
            let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
            let expected = Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?;
            let mut order_samples = M5Samples::with_capacity(scale);
            let mut fill_samples = M5Samples::with_capacity(scale);
            let mut replay_samples = M5Samples::with_capacity(scale);
            let mut terminal_samples = M5Samples::with_capacity(scale);
            for i in 1..=scale {
                let system = i.to_string();
                let row = TradeSnapshot {
                    order_ref: system.clone(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                    system_id: system.clone(), trade_id: system.clone(), side: Some(CtpOrderSide::Buy),
                    offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
                    date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
                };
                let native = OrderSnapshot {
                    local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: system.clone() },
                    order_status: b'3' as i8, order_submit_status: b'3' as i8,
                    exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: system.clone(),
                    side: row.side, offset: row.offset, state: Some(OrderState::Resting),
                    is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
                    price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
                    cancel_time: String::new(), trading_day: day.into(),
                };
                let terminal = OrderSnapshot { order_status: b'0' as i8, state: Some(OrderState::Filled),
                    traded: 1, remaining: 0, ..native.clone() };
                let order = TraderPrivateEvent::Order(at, Arc::new(
                    InvestorRow::order_for_test(native, "test", "investor", "funds", &system)));
                m5_measure(&mut order_samples, || routes.deliver_live(1, day, &emitter, order, Some(&rates)))?;
                assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
                let observation = Arc::new(InvestorRow::trade_for_test(row, "test", "investor"));
                let fill = TraderPrivateEvent::Trade(at, Arc::clone(&observation));
                m5_measure(&mut fill_samples, || routes.deliver_live(1, day, &emitter, fill, Some(&rates)))?;
                let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                    anyhow::bail!("Expected measured standard fill");
                };
                assert_eq!(fill.commission, expected);
                assert_eq!(fill.trade_id, native_facts::trade_id(id, day, &system)?);
                let end = TraderPrivateEvent::Order(at, Arc::new(
                    InvestorRow::order_for_test(terminal, "test", "investor", "funds", &system)));
                m5_measure(&mut terminal_samples, || routes.deliver_live(1, day, &emitter, end, Some(&rates)))?;
                assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
                let replay = TraderPrivateEvent::Trade(at, observation);
                m5_measure(&mut replay_samples, || routes.deliver_live(1, day, &emitter, replay, None))?;
                assert!(events.try_recv().is_err(), "duplicate fill must not be published");
            }
            {
                let active = routes.active.lock().unwrap();
                let live = active.as_ref().unwrap();
                assert_eq!(live.native_orders.len(), scale);
                assert_eq!(live.trades.len(), scale);
                assert!(live.held.is_empty());
            }
            for (name, values) in [("report_order", &mut order_samples), ("report_fill", &mut fill_samples),
                ("report_terminal", &mut terminal_samples), ("report_duplicate_fill", &mut replay_samples)] {
                m5_samples(name, scale, values);
            }
        }
        Ok(())
    }

    #[test]
    fn six_market_fee_matrix_projects_standard_fill_reports() -> Result<()> {
        use crate::common::parse::{CtpInstrument, parse_future};
        use nautilus_execution::reconciliation::reconcile_fill_report;
        let day = "20261201";
        let at = native_facts::event_time(day, "09:05:00")?;
        let executed = native_facts::event_time(day, "09:01:00")?;
        let account = AccountId::from("CTP-TEST");
        for (market, raw, product) in [
            (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
            (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
            (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let definition: InstrumentAny = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: market.as_str(), product_id: product,
                product_class: "1", delivery_year: 2027, delivery_month: 1,
                open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, UnixNanos::default(), UnixNanos::default())?.into();
            let id = definition.id();
            // Generic Close is only unambiguous here because the two
            // tiers agree. Explicit offsets test report projection only.
            for offset in [Offset::Open, Offset::Close, Offset::CloseToday, Offset::CloseYesterday] {
                for (money, volume, expected) in [
                    (0.0001, 0.0, "6.20"), (0.0, 1.25, "2.50"),
                    (0.0001, 1.25, "8.70"), (0.0, 0.0, "0"),
                ] {
                    let rates = CommissionRateObservations::matrix_fixture(
                        id, executed.as_u64() - 1, offset, money, volume);
                    for side in [CtpOrderSide::Buy, CtpOrderSide::Sell] {
                        use nautilus_model::{enums::TimeInForce, events::{OrderAccepted, OrderSubmitted},
                            identifiers::StrategyId, orders::{LimitOrder, OrderAny}, types::Price};
                        let trader = TraderId::from("TESTER-001");
                        let strategy = StrategyId::from("CTP-001");
                        let owner = ClientOrderId::from("MATRIX");
                        let venue = native_facts::order_id(id, day, "42")?;
                        let direction = if matches!(side, CtpOrderSide::Buy) { OrderSide::Buy } else { OrderSide::Sell };
                        let mut order = OrderAny::Limit(LimitOrder::new(
                            trader, strategy, id, owner, direction, Quantity::from(2),
                            Price::from("3100"), TimeInForce::Day, None, false, offset != Offset::Open, false,
                            None, None, None, None, None, None, None, None, None, None, None,
                            UUID4::new(), 0.into(),
                        ));
                        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                            trader, strategy, id, owner, account, UUID4::new(), 0.into(), 0.into(),
                        )))?;
                        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                            trader, strategy, id, owner, venue, account, UUID4::new(), 0.into(), 0.into(), false,
                        )))?;
                        let mut cache = Cache::default();
                        cache.add_instrument(definition.clone())?;
                        cache.add_order(order, None, Some(ClientId::from("CTP")), false)?;
                        cache.build_index();
                        let row = TradeSnapshot {
                            order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
                            system_id: "42".into(), trade_id: "75".into(), side: Some(side),
                            offset: Some(offset), speculative: true, quantity: 2,
                            price: Some(Decimal::from(3100)), date: day.into(),
                            time: "09:01:00".into(), trading_day: day.into(),
                        };
                        let rows = [InvestorRow::trade_for_test(row, "test", "investor")];
                        let query = |rates| reports::independent_fill_reports(
                            &rows, day, at, &cache, ClientId::from("CTP"), account, rates,
                            None, reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() });
                        assert!(query(None).is_err());
                        let fills = query(Some(&rates))?;
                        assert_eq!(fills.len(), 1);
                        assert_eq!(fills[0].instrument_id, id);
                        assert_eq!(fills[0].commission,
                            Money::from_decimal_exact(expected.parse()?, Currency::CNY())?);
                        let event = reconcile_fill_report(&cache.order(&owner).unwrap(), &fills[0],
                            &definition, at, false).context("Core did not reconcile new fill")?;
                        cache.update_order(&event)?;
                        // The reconciled event has no adapter info. Scoped native
                        // identities must recover the original fee without rates.
                        let restored = reports::independent_fill_reports(
                            &rows, day, at, &cache, ClientId::from("CTP"), account, None,
                            None, reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() })?;
                        assert_eq!(restored.len(), 1);
                        assert_eq!(restored[0].commission, fills[0].commission);
                        let order = cache.order(&owner).unwrap();
                        assert!(reconcile_fill_report(&order, &restored[0], &definition, at, false).is_none());
                        assert_eq!(order.filled_qty(), Quantity::from(2));
                        assert_eq!(order.trade_ids().len(), 1);
                        assert_eq!(order.commissions().get(&Currency::CNY()), Some(&fills[0].commission));
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn all_market_external_private_fee_shares_bound_rates_without_repricing() -> Result<()> {
        use crate::common::parse::{CtpInstrument, parse_future};
        use nautilus_model::enums::AccountType;
        use nautilus_common::messages::ExecutionEvent;
        let day = "20261201";
        let at = native_facts::event_time(day, "09:05:00")?;
        let executed = native_facts::event_time(day, "09:01:00")?;
        let account = AccountId::from("CTP-TEST");
        for (market, raw, product) in [
            (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
            (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
            (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let definition: InstrumentAny = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: market.as_str(), product_id: product,
                product_class: "1", delivery_year: 2027, delivery_month: 1,
                open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, UnixNanos::default(), UnixNanos::default())?.into();
            let id = definition.id();
            let mut cache = Cache::default();
            cache.add_instrument(definition)?;
            let routes = ExecutionRoutes::default();
            let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
            routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], true)?;
            let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
                TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
            emitter.set_sender(tx);
            let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
            let late = CommissionRateObservations::for_fee_test_contract(executed.as_u64(), id);
            let row = TradeSnapshot {
                order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
                system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
                offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
                date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
            };
            let event = |row: &TradeSnapshot| TraderPrivateEvent::Trade(at, Arc::new(
                InvestorRow::trade_for_test(row.clone(), "test", "investor")));
            // A rate observed too late is not a fee witness.
            assert!(routes.deliver_with_fee(1, day, &emitter, event(&row), |_, _| None, Some(&late)).is_err());
            assert!(events.try_recv().is_err());
            assert!(routes.active.lock().unwrap().as_ref().unwrap().held.is_empty());
            // This fresh isolated call supplies a verified earlier rate;
            // production worker would retire the failed generation instead.
            let observation = Arc::new(InvestorRow::trade_for_test(row.clone(), "test", "investor"));
            routes.deliver_with_fee(1, day, &emitter, TraderPrivateEvent::Trade(at, Arc::clone(&observation)),
                |_, _| None, Some(&rates))?;
            assert!(events.try_recv().is_err());
            let trade = native_facts::trade_id(id, day, "75")?;
            assert!(Arc::ptr_eq(&routes.active.lock().unwrap().as_ref().unwrap()
                .trades.get(&trade).unwrap().native, &observation));
            let expected = Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?;
            assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades.get(&trade).unwrap().commission, Some(expected));
            let venue = native_facts::order_id(id, day, "42")?;
            let queried = vec![InvestorRow::trade_for_test(row.clone(), "test", "investor")];
            let query = |rate: Option<&CommissionRateObservations>| reports::independent_fill_reports(
                &queried, day, at, &cache, ClientId::from("CTP"), account, rate,
                Some((&routes, 1)), reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() });
            // This fixture has independently validated native order terms
            // for the simulated mass report. The fee must survive missing
            // or later rate observations, before association and Core apply.
            assert_eq!(query(None)?[0].commission, expected);
            assert_eq!(query(Some(&late))?[0].commission, expected);
            let mut conflict = row.clone();
            conflict.quantity = 2;
            assert!(routes.query_commission(1, account, trade, venue, &conflict).is_err());
            assert!(routes.query_commission(2, account, trade, venue, &row).is_err());
            routes.deliver_with_fee(1, day, &emitter, event(&row),
                |_, _| panic!("Held fee must not be recalculated"), Some(&late))?;
            let native = OrderSnapshot {
                local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
                order_status: b'3' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(market), instrument: raw.into(), system_id: row.system_id.clone(),
                side: row.side, offset: row.offset, state: Some(OrderState::Resting),
                is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
                price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
                cancel_time: String::new(), trading_day: day.into(),
            };
            routes.deliver_live(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(native.clone(), "test", "investor", "funds", "42"))), Some(&late))?;
            let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
                anyhow::bail!("Expected order report");
            };
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected held fill");
            };
            assert_eq!(fill.commission, expected);
            assert_eq!(fill.instrument_id, id);
            assert_eq!(fill.trade_id, trade);
            assert_eq!(query(None)?[0].commission, expected);
            assert_eq!(query(Some(&late))?[0].commission, expected);
            routes.deliver_with_fee(1, day, &emitter, event(&row),
                |_, _| panic!("Delivered fee must not be recalculated"), Some(&late))?;
            assert!(events.try_recv().is_err());
            // An actual original witness is retained even if the rate is
            // unfit for a new calculation. The amount below is a fixture
            // oracle. Independent historical queries retain their fee gate.
            let other = TradeSnapshot { system_id: "43".into(), order_ref: "102".into(),
                trade_id: "76".into(), ..row };
            routes.deliver_with_fee(1, day, &emitter, event(&other), |_, _| Some(Money::from("2 CNY")), Some(&late))?;
            let other_id = native_facts::trade_id(id, day, "76")?;
            assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades.get(&other_id).unwrap().commission,
                Some(Money::from("2 CNY")));

            // Query-first, including before native order association. The
            // query's rate-derived fee must survive a later private callback
            // without rates. It must not suppress that private report.
            let first_query = TradeSnapshot { system_id: "44".into(), order_ref: "103".into(),
                trade_id: "77".into(), ..other.clone() };
            let first_id = native_facts::trade_id(id, day, "77")?;
            let first_venue = native_facts::order_id(id, day, "44")?;
            let rows = vec![InvestorRow::trade_for_test(first_query.clone(), "test", "investor")];
            let query_first = |rate: Option<&CommissionRateObservations>| reports::independent_fill_reports(
                &rows, day, at, &cache, ClientId::from("CTP"), account, rate,
                Some((&routes, 1)), reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() });
            // A failed multi-row projection never commits the first row.
            let mut duplicate = rows.clone();
            duplicate.extend(rows.clone());
            assert!(reports::independent_fill_reports(&duplicate, day, at, &cache,
                ClientId::from("CTP"), account, Some(&rates), Some((&routes, 1)),
                reports::FillScope::ValidatedMass { canceled_fill_deltas: &HashMap::new() }).is_err());
            assert_eq!(routes.query_commission(1, account, first_id, first_venue, &first_query)?, None);
            if market == CtpExchange::Dce {
                // Failed estimation must not retain an invented first fee.
                assert!(query_first(Some(&late)).is_err());
                let active = routes.active.lock().unwrap();
                let live = active.as_ref().unwrap();
                assert!(!live.trades.contains_key(&first_id));
            }
            assert_eq!(query_first(Some(&rates))?[0].commission, expected);
            assert_eq!(query_first(None)?[0].commission, expected);
            assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades[&first_id].coverage, TradeCoverage::Query);
            assert!(routes.query_commission(1, AccountId::from("CTP-OTHER"), first_id, first_venue, &first_query).is_err());
            routes.deliver_with_fee(1, day, &emitter, event(&first_query),
                |_, _| panic!("Query fee must not be recalculated"), None)?;
            assert!(events.try_recv().is_err());
            {
                let active = routes.active.lock().unwrap();
                let live = active.as_ref().unwrap();
                assert!(live.held[&first_venue].contains(&first_id));
                assert!(matches!(live.trades[&first_id].coverage, TradeCoverage::HeldReport { .. }));
                assert_eq!(live.trades[&first_id].commission, Some(expected));
            }
            let next_order = OrderSnapshot {
                local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: first_query.order_ref.clone() },
                system_id: first_query.system_id.clone(), ..native
            };
            routes.deliver_live(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(next_order, "test", "investor", "funds", "44"))), None)?;
            let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
                anyhow::bail!("Expected query-first order report");
            };
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected query-first private fill");
            };
            assert_eq!(fill.trade_id, first_id);
            assert_eq!(fill.commission, expected);
            assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().trades[&first_id].coverage, TradeCoverage::ReportEnqueued);
            routes.deliver_live(1, day, &emitter, event(&first_query), None)?;
            assert!(events.try_recv().is_err());
        }
        Ok(())
    }

    #[test]
    fn all_market_late_private_fill_uses_prior_rate_without_repricing() -> Result<()> {
        use crate::common::parse::{CtpInstrument, parse_future};
        use nautilus_model::{enums::{AccountType, TimeInForce},
            identifiers::{ClientOrderId, StrategyId}, orders::{LimitOrder, OrderAny}, types::Price};
        let day = "20261201";
        let at = native_facts::event_time(day, "09:05:00")?;
        let executed = native_facts::event_time(day, "09:01:00")?;
        let account = AccountId::from("CTP-TEST");
        let trader = TraderId::from("TESTER-001");
        for (market, raw, product) in [
            (CtpExchange::Shfe, "rb2701", "rb"), (CtpExchange::Ine, "sc2701", "sc"),
            (CtpExchange::Dce, "m2701", "m"), (CtpExchange::Czce, "MA701", "MA"),
            (CtpExchange::Cffex, "IF2701", "IF"), (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let definition: InstrumentAny = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: market.as_str(), product_id: product,
                product_class: "1", delivery_year: 2027, delivery_month: 1,
                open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, UnixNanos::default(), UnixNanos::default())?.into();
            let id = definition.id();
            let mut cache = Cache::default();
            cache.add_instrument(definition)?;
            let routes = ExecutionRoutes::default();
            let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
            routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], true)?;
            let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
                trader, account, AccountType::Margin, Some(Currency::CNY()));
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
            emitter.set_sender(tx);
            let owner = ClientOrderId::from("O-LATE");
            let context = OrderContext::from(&OrderAny::Limit(LimitOrder::new(
                trader, StrategyId::from("CTP-001"), id, owner, OrderSide::Buy, Quantity::from(1),
                Price::from("3100"), TimeInForce::Day, None, false, false, false,
                None, None, None, None, None, None, None, None, None, None, None, UUID4::new(), at,
            )));
            let native = OrderSnapshot {
                local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() },
                order_status: b'5' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(market), instrument: raw.into(), system_id: "42".into(),
                side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
                is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
                price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
                cancel_time: "09:02:00".into(), trading_day: day.into(),
            };
            let row = TradeSnapshot {
                order_ref: "101".into(), exchange: Ok(market), instrument: raw.into(),
                system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
                offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
                date: day.into(), time: "09:01:00".into(), trading_day: day.into(),
            };
            let rates = CommissionRateObservations::for_fee_test_contract(executed.as_u64() - 1, id);
            let late = CommissionRateObservations::for_fee_test_contract(executed.as_u64(), id);
            let observation = Arc::new(InvestorRow::trade_for_test(row, "test", "investor"));
            // Isolated direct calls deliberately vary rate evidence. The
            // real worker retires its generation on a delivery error.
            let canceled_at = Some(native_facts::event_time(day, "09:02:00")?);
            assert!(routes.deliver_recovered_trade(1, day, &emitter, at, &observation, context,
                &native, canceled_at, |_, _| None, Some(&late)).is_err());
            assert!(events.try_recv().is_err());
            routes.deliver_recovered_trade(1, day, &emitter, at, &observation, context,
                &native, canceled_at, |_, _| None, Some(&rates))?;
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected recovered standard FillReport");
            };
            assert_eq!(fill.client_order_id, Some(owner));
            assert_eq!(fill.instrument_id, id);
            assert_eq!(fill.commission, Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY())?);
            routes.deliver_recovered_trade(1, day, &emitter, at, &observation, context,
                &native, canceled_at, |_, _| panic!("Replayed fee must not be evaluated"), Some(&late))?;
            assert!(events.try_recv().is_err());
        }
        Ok(())
    }

    #[rstest::rstest]
    #[case::before_cancel("09:01:59", true, false)]
    #[case::at_cancel("09:02:00", true, false)]
    #[case::after_cancel("09:02:01", false, false)]
    #[case::fill_first_before_cancel("09:01:59", true, true)]
    #[case::fill_first_at_cancel("09:02:00", true, true)]
    #[case::fill_first_conflict("09:02:01", false, true)]
    fn private_report_fill_respects_native_cancel_time(
        #[case] executed: &str,
        #[case] allowed: bool,
        #[case] fill_first: bool,
    ) -> Result<()> {
        use nautilus_model::enums::AccountType;

        let definition = contract();
        let id = definition.id();
        let day = "20261201";
        let observed = native_facts::event_time(day, "09:03:00")?;
        let account = AccountId::from("CTP-TEST");
        let mut cache = Cache::default();
        cache.add_instrument(definition)?;
        let routes = ExecutionRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), observed, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], true)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let quantity = if fill_first { 3 } else { 2 };
        let native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: "101".into() },
            order_status: b'5' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity, traded: quantity - 1, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(), insert_time: "09:00:00".into(),
            cancel_time: "09:02:00".into(), trading_day: day.into(),
        };
        let order_event = |row| TraderPrivateEvent::Order(observed, Arc::new(
            InvestorRow::order_for_test(row, "test", "investor", "funds", "     42")));
        let row = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: day.into(), time: executed.into(), trading_day: day.into(),
        };
        let trade = native_facts::trade_id(id, day, &row.trade_id)?;
        let trade_event = |row| TraderPrivateEvent::Trade(observed, Arc::new(
            InvestorRow::trade_for_test(row, "test", "investor")));
        let event = trade_event(row.clone());
        let fee = Money::from("2 CNY");
        let canceled_at = native_facts::event_time(day, "09:02:00")?;
        if fill_first {
            let resting = OrderSnapshot {
                order_status: b'3' as i8, state: Some(OrderState::Resting),
                traded: 0, remaining: quantity, cancel_time: String::new(), ..native.clone()
            };
            routes.deliver(1, day, &emitter, order_event(resting))?;
            assert!(matches!(events.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
            routes.deliver_with_fee(1, day, &emitter, event.clone(), |_, _| Some(fee), None)?;
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected the fill before cancellation");
            };
            assert_eq!(fill.trade_id, trade);
            assert_eq!(fill.ts_event, native_facts::event_time(day, executed)?);
            // The last arrival is not the latest execution.
            let earlier = TradeSnapshot { trade_id: "76".into(), time: "09:01:58".into(), ..row };
            let earlier_id = native_facts::trade_id(id, day, &earlier.trade_id)?;
            routes.deliver_with_fee(1, day, &emitter, trade_event(earlier), |_, _| Some(fee), None)?;
            let ExecutionEvent::Report(ExecutionReport::Fill(earlier)) = events.try_recv()? else {
                anyhow::bail!("Expected the earlier execution to be delivered");
            };
            assert_eq!(earlier.trade_id, earlier_id);
            let partial = OrderSnapshot {
                order_status: b'1' as i8, state: Some(OrderState::Partial), cancel_time: String::new(), ..native.clone()
            };
            routes.deliver(1, day, &emitter, order_event(partial))?;
            let ExecutionEvent::Report(ExecutionReport::Order(partial)) = events.try_recv()? else {
                anyhow::bail!("Expected the native partial status");
            };
            assert_eq!(partial.order_status, OrderStatus::PartiallyFilled);
            let query = routes.query_cancellations(1, [&native], None, observed);
            if allowed {
                assert_eq!(query?[&fill.venue_order_id], (quantity - 1, canceled_at));
            } else {
                assert!(query.unwrap_err().to_string().contains("CTP cancellation timestamp precedes retained fill"));
            }
            let cancellation = order_event(native);
            let result = routes.deliver(1, day, &emitter, cancellation.clone());
            if allowed {
                result?;
                for replay in [false, true] {
                    if replay { routes.deliver(1, day, &emitter, cancellation.clone())?; }
                    let ExecutionEvent::Report(ExecutionReport::Order(report)) = events.try_recv()? else {
                        anyhow::bail!("Expected the native cancellation");
                    };
                    assert_eq!((report.order_status, report.ts_last), (OrderStatus::Canceled, canceled_at));
                }
            } else {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("CTP cancellation timestamp precedes retained fill"), "{error:#}");
                assert_eq!(routes.queried_fill_cancellation(1, account, fill.venue_order_id)?, None);
            }
            routes.deliver(1, day, &emitter, event)?;
            assert!(events.try_recv().is_err());
            return Ok(());
        }
        routes.deliver(1, day, &emitter, order_event(native))?;
        let ExecutionEvent::Report(ExecutionReport::Order(canceled)) = events.try_recv()? else {
            anyhow::bail!("Expected the native canceled order report");
        };
        assert_eq!(canceled.order_status, OrderStatus::Canceled);
        assert_eq!(canceled.ts_last, canceled_at);
        let result = routes.deliver_with_fee(1, day, &emitter, event.clone(), |_, _| Some(fee), None);
        if allowed {
            result?;
            let ExecutionEvent::Report(ExecutionReport::Fill(report)) = events.try_recv()? else {
                anyhow::bail!("Expected the late private fill");
            };
            assert_eq!((report.trade_id, report.venue_order_id, report.commission),
                (trade, canceled.venue_order_id, fee));
            assert_eq!(report.ts_event, native_facts::event_time(day, executed)?);
            routes.deliver(1, day, &emitter, event)?;
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("CTP private trade timestamp follows retained cancellation"), "{error:#}");
            routes.ensure_unclaimed_trade(1, trade)?;
        }
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn held_report_preserves_original_fee_and_never_infers_mixed_close_allocation() -> Result<()> {
        use crate::common::parse::{CtpInstrument, parse_future};
        use nautilus_model::enums::AccountType;
        use nautilus_common::messages::ExecutionEvent;
        let day = "20261201";
        let definition: InstrumentAny = parse_future(CtpInstrument {
            instrument_id: "m2701", exchange_id: "DCE", product_id: "m",
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, UnixNanos::default(), UnixNanos::default())?.into();
        let id = definition.id();
        let account = AccountId::from("CTP-TEST");
        let at = native_facts::event_time(day, "09:05:00")?;
        let mut cache = Cache::default();
        cache.add_instrument(definition)?;
        let routes = ExecutionRoutes::default();
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), at, None);
        routes.activate(1, &AtomicU64::new(1), &TraderSessionEvidence::for_test(), &cache, &mass, &[], &[], true)?;
        let mut emitter = ExecutionEventEmitter::new(get_atomic_clock_realtime(),
            TraderId::from("TESTER-001"), account, AccountType::Margin, Some(Currency::CNY()));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        emitter.set_sender(tx);
        let rates = CommissionRateObservations::for_fee_test_contract(1, id);
        let trade = |system: &str, reference: &str, tid: &str, side, offset, qty, time: &str| {
            TradeSnapshot {
                order_ref: reference.into(), exchange: Ok(CtpExchange::Dce),
                instrument: "m2701".into(), system_id: system.into(), trade_id: tid.into(),
                side: Some(side), offset: Some(offset), speculative: true, quantity: qty,
                price: Some(Decimal::from(3100)), date: day.into(), time: time.into(), trading_day: day.into(),
            }
        };
        let event = |row: &TradeSnapshot| TraderPrivateEvent::Trade(at, Arc::new(
            InvestorRow::trade_for_test(row.clone(), "test", "investor")));
        let opening = trade("42", "101", "75", CtpOrderSide::Buy, Offset::Open, 2, "09:01:00");
        let closing = trade("43", "102", "76", CtpOrderSide::Sell, Offset::Close, 3, "09:02:00");
        routes.deliver_live(1, day, &emitter, event(&opening), Some(&rates))?;
        routes.deliver_live(1, day, &emitter, event(&opening), Some(&rates))?;
        // An original fee is evidence, unlike a synthetic quota seed.
        routes.deliver_with_fee(1, day, &emitter, event(&closing),
            |_, _| Some(Money::from("13 CNY")), Some(&rates))?;
        routes.deliver_with_fee(1, day, &emitter, event(&closing),
            |_, _| panic!("Held original fee must not be recalculated"), None)?;
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert_eq!(live.held_count, 2);
            assert_eq!(live.trades.get(&native_facts::trade_id(id, day, "76")?).unwrap().commission,
                Some(Money::from("13 CNY")));
        }
        assert!(events.try_recv().is_err());
        let held_rows = [&opening, &closing].into_iter().map(|row|
            InvestorRow::trade_for_test(row.clone(), "test", "investor")).collect::<Vec<_>>();
        routes.validate_repeat_snapshot(1, &[], &held_rows, &reports::MassScope::default())?;
        assert_eq!(routes.active.lock().unwrap().as_ref().unwrap().held_count, 2);
        // Fill the remaining shared witness slots with isolated synthetic
        // occupancy, not delivered economic facts. Held trades already own
        // their slots and must be deliverable even at the exact limit.
        let filler_ids = {
            let mut active = routes.active.lock().unwrap();
            let live = active.as_mut().unwrap();
            let mut filler_ids = Vec::new();
            for i in 0..(MAX_TRADE_WITNESSES - live.trades.len()) {
                let raw_id = (1000 + i).to_string();
                let mut row = opening.clone();
                row.trade_id = raw_id.clone();
                let tid = native_facts::trade_id(id, day, &raw_id)?;
                assert!(live.trades.insert(tid, TradeWitness {
                    native: Arc::new(InvestorRow::trade_for_test(row, "test", "investor")), venue: native_facts::order_id(id, day, "42")?,
                    commission: Some(Money::from("2 CNY")), coverage: TradeCoverage::Query,
                }).is_none());
                filler_ids.push(tid);
            }
            assert_eq!(live.trades.len(), MAX_TRADE_WITNESSES);
            filler_ids
        };
        let overflow = trade("44", "103", "77", CtpOrderSide::Buy, Offset::Open, 1, "09:03:00");
        let error = routes.deliver_live(1, day, &emitter, event(&overflow), Some(&rates)).unwrap_err();
        assert!(error.to_string().contains("trade witness capacity exhausted"));
        assert!(events.try_recv().is_err());
        // Associate in reverse order: the first fee must remain unchanged.
        for row in [&closing, &opening] {
            let native = OrderSnapshot {
                local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
                order_status: b'3' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(CtpExchange::Dce), instrument: "m2701".into(), system_id: row.system_id.clone(),
                side: row.side, offset: row.offset, state: Some(OrderState::Resting),
                is_speculative_limit_day: true, quantity: row.quantity, traded: 0, remaining: row.quantity,
                price: row.price, insert_date: day.into(), insert_time: "09:00:00".into(),
                cancel_time: String::new(), trading_day: day.into(),
            };
            routes.deliver(1, day, &emitter, TraderPrivateEvent::Order(at, Arc::new(
                InvestorRow::order_for_test(native, "test", "investor", "funds", &row.system_id))))?;
            let ExecutionEvent::Report(ExecutionReport::Order(_)) = events.try_recv()? else {
                anyhow::bail!("Expected native order report");
            };
            let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = events.try_recv()? else {
                anyhow::bail!("Expected held fill");
            };
            if row.offset == Some(Offset::Close) {
                assert_eq!(fill.commission, Money::from("13 CNY"));
                assert_eq!(fill.last_qty, Quantity::from(3));
            }
            routes.deliver_live(1, day, &emitter, event(row), Some(&rates))?;
            assert!(events.try_recv().is_err());
        }
        {
            let mut active = routes.active.lock().unwrap();
            let live = active.as_mut().unwrap();
            assert!(live.held.is_empty());
            assert_eq!(live.held_count, 0);
            assert_eq!(live.trades.len(), MAX_TRADE_WITNESSES);
            for tid in filler_ids {
                assert!(live.trades.remove(&tid).is_some());
            }
            assert_eq!(live.trades.len(), 2);
        }
        // An account-wide repeat query must cover each previously witnessed
        // native order and trade. It must not re-apply existing fills.
        let (orders, trades) = {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            (live.native_orders.values().map(|row| row.native.as_ref().clone()).collect::<Vec<_>>(),
                [&opening, &closing].into_iter().map(|row|
                    InvestorRow::trade_for_test(row.clone(), "test", "investor")).collect::<Vec<_>>())
        };
        routes.validate_repeat_snapshot(1, &orders, &trades, &reports::MassScope::default())?;
        assert!(routes.validate_repeat_snapshot(1, &orders, &trades[..1], &reports::MassScope::default()).is_err());
        let other_instrument = crate::execution::commands::tests::contract();
        let selected = [other_instrument.id()];
        cache.add_instrument(other_instrument)?;
        let other_scope = reports::MassScope::new(&cache, &selected)?;
        routes.validate_repeat_snapshot(1, &[], &[], &other_scope)?;
        let selected = [id];
        let same_scope = reports::MassScope::new(&cache, &selected)?;
        assert!(routes.validate_repeat_snapshot(1, &orders, &trades[..1], &same_scope).is_err());
        // A repeat query may discover a new trade without claiming delivery.
        let discovered = trade("44", "103", "77", CtpOrderSide::Buy, Offset::Open, 1, "09:03:00");
        let mut extended = trades.clone();
        extended.push(InvestorRow::trade_for_test(discovered, "test", "investor"));
        routes.validate_repeat_snapshot(1, &orders, &extended, &reports::MassScope::default())?;
        assert!(routes.validate_repeat_snapshot(1, &orders[..1], &trades, &reports::MassScope::default()).is_err());
        // Even earlier opening trades do not certify an allocation for a
        // generic close. No fee, witness, or event may be invented.
        let failed = trade("45", "104", "78", CtpOrderSide::Sell, Offset::Close, 1, "09:04:00");
        let failure = routes.deliver_live(1, day, &emitter, event(&failed), Some(&rates)).unwrap_err();
        assert!(format!("{failure:#}").contains("generic close needs today's allocation"));
        let failed_id = native_facts::trade_id(id, day, "78")?;
        assert!(!routes.active.lock().unwrap().as_ref().unwrap().trades.contains_key(&failed_id));
        assert!(events.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn native_trade_validation_is_independent_of_fee_and_order_attribution() -> Result<()> {
        let definition = contract();
        let observed = native_facts::event_time("20261201", "09:02:00")?;
        let row = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: "20261201".into(), time: "09:01:00".into(), trading_day: "20261201".into(),
        };
        let fact = native_facts::validated_trade(&row, &definition, observed)?;
        assert_eq!(fact.id, native_facts::trade_id(definition.id(), "20261201", "75")?);
        assert_eq!(fact.venue, native_facts::order_id(definition.id(), "20261201", "42")?);
        assert_eq!(fact.price.as_decimal(), Decimal::from(3100));
        assert_eq!(fact.at, native_facts::event_time("20261201", "09:01:00")?);
        let order = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: 9, order_ref: row.order_ref.clone() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: row.exchange.clone(), instrument: row.instrument.clone(),
            system_id: row.system_id.clone(), side: row.side, offset: row.offset,
            state: Some(OrderState::Resting), is_speculative_limit_day: true,
            quantity: 2, traded: 0, remaining: 2, price: row.price,
            insert_date: row.date.clone(), insert_time: "09:00:00".into(),
            cancel_time: String::new(), trading_day: row.trading_day.clone(),
        };
        fact.check_order(&order, &definition)?;
        for invalid in [
            OrderSnapshot { system_id: "43".into(), ..order.clone() },
            OrderSnapshot { offset: Some(Offset::CloseToday), ..order.clone() },
            OrderSnapshot { quantity: 0, ..order.clone() },
            OrderSnapshot { price: Some(Decimal::from(3099)), ..order.clone() },
            OrderSnapshot { insert_time: "09:01:01".into(), ..order.clone() },
            OrderSnapshot { exchange: Ok(CtpExchange::Dce), ..order.clone() },
        ] {
            assert!(fact.check_order(&invalid, &definition).is_err());
        }
        for invalid in [
            TradeSnapshot { quantity: 0, ..row.clone() },
            TradeSnapshot { trade_id: "a:b".into(), ..row.clone() },
            TradeSnapshot { price: None, ..row.clone() },
            TradeSnapshot { offset: None, ..row.clone() },
            TradeSnapshot { time: "09:03:00".into(), ..row.clone() },
            TradeSnapshot { instrument: "other".into(), ..row.clone() },
        ] {
            assert!(native_facts::validated_trade(&invalid, &definition, observed).is_err());
        }
        Ok(())
    }

    #[test]
    fn runtime_external_order_uses_core_registration_before_acceptance() -> Result<()> {
        let instrument = contract();
        let id = instrument.id();
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        // Runtime external creation takes the trader identity from the bus.
        let trader: TraderId = get_message_bus().borrow().trader_id;
        let mut cache = Cache::default();
        cache.add_instrument(instrument)?;
        let cache = Rc::new(RefCell::new(cache));
        let adapter = CtpExecutionClient::new(trader, client, CacheView::new(cache.clone()),
            CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig { library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".into()], production_mode: false },
                    credentials: CtpCredentials { broker_id: "test".into(),
                        user_id: "test".into(), password: "test".into() },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Shfe], account_id: account,
                investor_id: "investor".into(), native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(1), rate_instruments: vec![],
                account_refresh_interval: None,
            })?;
        adapter.generation.store(1, Ordering::Release);
        let routes = Arc::clone(&adapter.execution_routes);
        let at = native_facts::event_time("20261201", "09:02:00")?;
        let mass = ExecutionMassStatus::new(client, account, ctp_venue(), at, None);
        let session_evidence = TraderSessionEvidence::for_test();
        assert!(routes.activate(2, &adapter.generation, &session_evidence, &cache.borrow(), &mass, &[], &[], true).is_err());
        assert!(!routes.is_active(2));
        routes.activate(1, &adapter.generation, &session_evidence, &cache.borrow(), &mass, &[], &[], true)?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecutionEvent>();
        let mut emitter = adapter.emitter.clone();
        emitter.set_sender(tx);
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let mut engine = ExecutionEngine::new(clock, cache.clone(), None);
        engine.register_client(Box::new(adapter))?;

        let mut native = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 7, session_id: -42, order_ref: "101".into() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
            insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let event = |row: &OrderSnapshot| TraderPrivateEvent::Order(at, Arc::new(
            InvestorRow::order_for_test(row.clone(), "test", "investor", "funds", "     42")));
        let venue = native_facts::order_id(id, "20261201", "42")?;

        routes.deliver(1, "20261201", &emitter, event(&native))?;
        let ExecutionEvent::Report(ExecutionReport::Order(first)) = rx.try_recv()? else {
            anyhow::bail!("Expected the adapter's standard external order report");
        };
        assert!(first.client_order_id.is_none());
        assert_eq!(first.venue_order_id, venue);
        engine.reconcile_execution_report(&ExecutionReport::Order(first));
        let owner = {
            let cache = cache.borrow();
            let owner = *cache.client_order_id(&venue).context("Core did not register the external order")?;
            assert_eq!(cache.order(&owner).unwrap().status(), OrderStatus::Accepted);
            owner
        };
        // The actual runtime consumer invoked the adapter's trait hook while
        // the external order was initialized, not yet accepted.
        routes.ensure_healthy(1)?;
        assert_eq!(routes.project_order(1, "20261201", account, at,
            &InvestorRow::order_for_test(native.clone(), "test", "investor", "funds", "     42"))?.client_order_id, Some(owner));

        let cmd = CancelOrder::new(trader, Some(client), cache.borrow().order(&owner).unwrap().strategy_id(),
            id, owner, Some(venue), UUID4::new(), at, None, None);
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert_eq!(live.cancel_target("20261201", &cmd, &CommandAttempts::default())?.raw_system_id(), Some("     42"));
            assert!(live.cancel_target("20261202", &cmd, &CommandAttempts::default()).is_err());
            let mut foreign = cmd.clone();
            foreign.client_order_id = "WRONG-ORDER".into();
            assert!(live.cancel_target("20261201", &foreign, &CommandAttempts::default()).is_err());
            foreign = cmd.clone();
            foreign.venue_order_id = None;
            assert!(live.cancel_target("20261201", &foreign, &CommandAttempts::default()).is_err());
        }
        native.state = Some(OrderState::Canceled);
        native.order_status = b'5' as i8;
        native.cancel_time = "09:01:00".into();
        routes.deliver(1, "20261201", &emitter, event(&native))?;
        let ExecutionEvent::Report(ExecutionReport::Order(canceled)) = rx.try_recv()? else {
            anyhow::bail!("Expected a registered external cancel report");
        };
        assert_eq!(canceled.client_order_id, Some(owner));
        engine.reconcile_execution_report(&ExecutionReport::Order(canceled));
        assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Canceled);
        assert_eq!(cache.borrow().order(&owner).unwrap().filled_qty(), Quantity::from(0));
        assert!(routes.active.lock().unwrap().as_ref().unwrap().cancel_target("20261201", &cmd, &CommandAttempts::default()).is_err());

        // Report-only attribution retains the actual Core identity for
        // late evidence; it does not retain a live command context.
        routes.deliver(1, "20261201", &emitter, event(&native))?;
        let ExecutionEvent::Report(ExecutionReport::Order(repeated)) = rx.try_recv()? else {
            anyhow::bail!("Expected repeat terminal report");
        };
        assert_eq!(repeated.client_order_id, Some(owner));
        engine.reconcile_execution_report(&ExecutionReport::Order(repeated));
        assert_eq!(cache.borrow().orders_refs(None, None, None, Some(&account), None).len(), 1);
        assert_eq!(cache.borrow().order(&owner).unwrap().status(), OrderStatus::Canceled);

        assert!(routes.deliver(2, "20261201", &emitter, event(&native)).is_err());
        assert!(routes.deliver(1, "20261202", &emitter, event(&native)).is_err());
        native.traded = 1; // Canceled with full quantity is not a valid native status.
        assert!(routes.deliver(1, "20261201", &emitter, event(&native)).is_err());
        let trade = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1, price: Some(Decimal::from(3100)),
            date: "20261201".into(), time: "09:01:00".into(), trading_day: "20261201".into(),
        };
        let observed_trade = Arc::new(InvestorRow::trade_for_test(trade.clone(), "test", "investor"));
        assert!(routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
            Arc::clone(&observed_trade))).is_err());
        assert!(rx.try_recv().is_err(), "No fabricated fill or invalid status may reach Core");

        // A late new trade with a real independent original-fee witness
        // takes the recovered report path; never construct a typed lifecycle
        // event using a terminal context. This is an isolated oracle only.
        native.traded = 0;
        let context = {
            let cache = cache.borrow();
            let order = cache.order(&owner).context("Missing external Core order")?;
            OrderContext::from(&*order)
        };
        let fee = Money::from("2 CNY");
        routes.deliver_recovered_trade(1, "20261201", &emitter, at, &observed_trade, context,
            &native, None, |actual_venue, _| (actual_venue == venue).then_some(fee), None)?;
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
            anyhow::bail!("Expected recovered standard FillReport");
        };
        assert_eq!(fill.client_order_id, Some(owner));
        assert_eq!(fill.venue_order_id, venue);
        assert_eq!(fill.commission, fee);
        assert_eq!(fill.last_qty, Quantity::from(1));
        assert!(routes.ensure_unclaimed_trade(1, fill.trade_id).is_err());
        // Proof dedup is shared by recovered and external report routes.
        routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Trade(at, observed_trade))?;
        assert!(rx.try_recv().is_err());
        assert!(cache.borrow().positions_open_refs(None, None, None, Some(&account), None).is_empty());
        // A known-fee external trade before its order remains held. Sending
        // it immediately would let Core create a fill-only Market order.
        let mut later_order = native.clone();
        later_order.local.order_ref = "104".into();
        later_order.system_id = "44".into();
        later_order.state = Some(OrderState::Resting);
        later_order.order_status = b'3' as i8;
        later_order.cancel_time.clear();
        later_order.quantity = 2;
        later_order.remaining = 2;
        let mut failed_order = later_order.clone();
        failed_order.system_id = "45".into();
        failed_order.local.order_ref = "105".into();
        failed_order.quantity = 1;
        failed_order.remaining = 1;
        let mut later_trade = trade.clone();
        later_trade.order_ref = "104".into();
        later_trade.system_id = "44".into();
        later_trade.trade_id = "76".into();
        let later_venue = native_facts::order_id(id, "20261201", "44")?;
        let first_pending = native_facts::trade_id(id, "20261201", "76")?;
        let mut second_trade = later_trade.clone();
        second_trade.trade_id = "74".into();
        let second_pending = native_facts::trade_id(id, "20261201", "74")?;
        let second_fee = Money::from("3 CNY");
        routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
            Arc::new(InvestorRow::trade_for_test(later_trade, "test", "investor"))), |_, _| Some(fee), None)?;
        routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
            Arc::new(InvestorRow::trade_for_test(second_trade, "test", "investor"))), |_, _| Some(second_fee), None)?;
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert_eq!(live.held_count, 2);
            assert_eq!(live.held[&later_venue], vec![first_pending, second_pending]);
        }
        assert!(rx.try_recv().is_err(), "trade without order must not materialize an invented Market order");
        routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Order(at,
            Arc::new(InvestorRow::order_for_test(later_order, "test", "investor", "funds", "     44"))))?;
        let ExecutionEvent::Report(ExecutionReport::Order(order)) = rx.try_recv()? else {
            anyhow::bail!("Expected order report before held trade");
        };
        assert_eq!(order.venue_order_id, later_venue);
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
            anyhow::bail!("Expected released held fill report");
        };
        assert_eq!(fill.venue_order_id, later_venue);
        assert_eq!(fill.trade_id, first_pending);
        assert_eq!(fill.commission, fee);
        let ExecutionEvent::Report(ExecutionReport::Fill(fill)) = rx.try_recv()? else {
            anyhow::bail!("Expected second held fill in native arrival order");
        };
        assert_eq!(fill.venue_order_id, later_venue);
        assert_eq!(fill.trade_id, second_pending);
        assert_eq!(fill.commission, second_fee);
        {
            let active = routes.active.lock().unwrap();
            let live = active.as_ref().unwrap();
            assert!(live.held.is_empty());
            assert_eq!(live.held_count, 0);
        }
        // Same identity with changed economics cannot be silently deduplicated.
        let mut conflict = trade.clone();
        conflict.quantity += 1;
        let error = routes.deliver_with_fee(1, "20261201", &emitter, TraderPrivateEvent::Trade(at,
            Arc::new(InvestorRow::trade_for_test(conflict, "test", "investor"))),
            |_, _| panic!("replay must not reprice the original commission"), None).unwrap_err();
        assert!(error.to_string().contains("conflicting replayed private trade"));
        assert!(rx.try_recv().is_err());
        // A new report observation survives a closed delivery channel,
        // without becoming an enqueue proof or allowing a second estimate.
        let failed_venue = native_facts::order_id(id, "20261201", "45")?;
        routes.deliver(1, "20261201", &emitter, TraderPrivateEvent::Order(at,
            Arc::new(InvestorRow::order_for_test(failed_order, "test", "investor", "funds", "     45"))))?;
        assert!(matches!(rx.try_recv()?, ExecutionEvent::Report(ExecutionReport::Order(_))));
        drop(rx);
        let mut failed_trade = trade.clone();
        failed_trade.system_id = "45".into();
        failed_trade.order_ref = "105".into();
        failed_trade.trade_id = "79".into();
        let failed_id = native_facts::trade_id(id, "20261201", "79")?;
        let event = || TraderPrivateEvent::Trade(at, Arc::new(
            InvestorRow::trade_for_test(failed_trade.clone(), "test", "investor")));
        assert!(routes.deliver_with_fee(1, "20261201", &emitter, event(), |_, _| Some(fee), None).is_err());
        assert_eq!(routes.trade_coverage(1, account, failed_id, failed_venue, &failed_trade)?,
            Some(TradeCoverage::ReportObserved));
        assert_eq!(routes.query_commission(1, account, failed_id, failed_venue, &failed_trade)?, Some(fee));
        assert!(routes.deliver_with_fee(1, "20261201", &emitter, event(),
            |_, _| panic!("Failed report must not be repriced or resent"), None).is_err());
        routes.record_fault(1, "conflicting attribution".into());
        assert!(routes.ensure_healthy(1).is_err());
        Ok(())
    }
}
