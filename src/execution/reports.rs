//! Standard Nautilus order, fill, position and mass reports from native facts.
//! Missing economic history and unsupported position identities fail closed.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, messages::execution::GenerateOrderStatusReport};
use nautilus_core::{
    UnixNanos,
    time::get_atomic_clock_realtime,
};
use nautilus_live::execution::context::OrderContext;
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    events::{OrderEventAny, OrderFilled},
    identifiers::{
        AccountId, ClientId, InstrumentId, Venue, VenueOrderId,
    },
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{Currency, Quantity},
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange, ctp_venue, split_future_id},
    ctp_api::{
        CtpPositionSide, ExecutionCoverage, InvestorRow, Offset, OrderSnapshot,
        OrderState, PositionBucket, PositionSnapshot, CommissionRateObservations, ReportBatch, ReportRows, TradeSnapshot,
    },
};

use super::native_facts::{
    ValidatedTrade, cancellation_time, checked_price, contract, event_time, matches_native,
    nautilus_side, order_id, resolve_instrument, trading_date, valid_native_id,
    validated_trade,
};

/// Distinguish restored Core submit intent from reconciliation-created
/// orders for the isolated working-order safety check, not report ownership.
pub(super) fn reconciliation_created_order(cache: &Cache, report: &OrderStatusReport) -> Result<bool> {
    let Some(id) = report.client_order_id else { return Ok(true); };
    let order = cache.order(&id).context("Missing Core order for route classification")?;
    for event in order.events() {
        if let OrderEventAny::Initialized(init) = event {
            return Ok(init.reconciliation);
        }
    }
    anyhow::bail!("Missing Core initialization for route classification")
}

/// LiveNode's reconciliation scope, resolved using the same cached
/// definitions as report projection. An empty ID list means account-wide.
#[derive(Default)]
pub(super) struct MassScope<'a> {
    instruments: &'a [InstrumentId],
    native: HashSet<(CtpExchange, &'a str)>,
}

impl<'a> MassScope<'a> {
    pub(super) fn new(cache: &'a Cache, instruments: &'a [InstrumentId]) -> Result<Self> {
        let mut native = HashSet::new();
        for id in instruments.iter().filter(|id| id.venue == ctp_venue()) {
            let InstrumentAny::FuturesContract(future) = contract(cache, *id)? else {
                unreachable!("contract returns a futures definition");
            };
            native.insert((split_future_id(id)?.1, future.raw_symbol.as_str()));
        }
        Ok(Self { instruments, native })
    }

    fn includes(&self, id: InstrumentId) -> bool {
        self.instruments.is_empty() || self.instruments.contains(&id)
    }

    pub(super) fn retain_rows(
        &self,
        orders: &mut Vec<InvestorRow<OrderSnapshot>>,
        trades: &mut Vec<InvestorRow<TradeSnapshot>>,
        positions: &mut Vec<PositionSnapshot>,
    ) {
        if self.instruments.is_empty() {
            return;
        }
        orders.retain(|row| self.includes_native(&row.exchange, &row.instrument));
        trades.retain(|row| self.includes_native(&row.exchange, &row.instrument));
        positions.retain(|row| self.includes_native(&row.exchange, &row.instrument));
    }

    pub(super) fn includes_native(
        &self, exchange: &Result<CtpExchange, UnknownCtpExchange>, symbol: &str,
    ) -> bool {
        if self.instruments.is_empty() {
            return true;
        }
        match exchange {
            Ok(exchange) => self.native.contains(&(*exchange, symbol)),
            Err(_) => self.native.iter().any(|&(_, raw)| raw == symbol),
        }
    }
}

/// Common initial standard report projection. Native command ownership
/// is validated separately; fee evidence is supplied by the caller.
pub(super) fn project_mass_status(
    coverage: &ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
    rates: Option<&CommissionRateObservations>,
    scope: &MassScope<'_>,
) -> Result<ExecutionMassStatus> {
    coverage.ensure_current()?;
    let report = compose_mass_rows(
        &coverage.login_trading_day, &coverage.orders, &coverage.trades, &coverage.positions,
        get_atomic_clock_realtime().get_time_ns(), cache, client_id, account, venue,
        coverage.collected_from, &CancelTimes::new(), rates, None, scope,
    )?;
    coverage.ensure_current()?;
    Ok(report)
}

/// Public read-only mass composition from three independent native queries.
/// No position detail, physical inventory, or dispatch baseline is used.
pub(super) fn compose_read_only_mass(
    order_batch: &ReportBatch, trade_batch: &ReportBatch, position_batch: &ReportBatch,
    cache: &Cache, client: ClientId, account: AccountId, venue: Venue, observed_from: UnixNanos, cancellations: &CancelTimes,
    routes: Option<(&super::routing::ExecutionRoutes, u64)>,
    scope: &MassScope<'_>,
) -> Result<ExecutionMassStatus> {
    let day = order_batch.trading_day.as_str();
    ensure!(trade_batch.trading_day == day && position_batch.trading_day == day,
        "CTP mass report sources span trading days");
    let observed = order_batch.observed.max(trade_batch.observed).max(position_batch.observed);
    let ReportRows::Orders(native_orders) = &order_batch.rows else { anyhow::bail!("CTP unexpected mass order response"); };
    let ReportRows::Trades(native_trades) = &trade_batch.rows else { anyhow::bail!("CTP unexpected mass trade response"); };
    let ReportRows::Positions(native_positions) = &position_batch.rows else { anyhow::bail!("CTP unexpected mass position response"); };
    compose_mass_rows(day, native_orders, native_trades, native_positions,
        observed, cache, client, account, venue, observed_from, cancellations, trade_batch.rates.as_deref(), routes, scope)
}

fn compose_mass_rows(
    day: &str, native_orders: &[InvestorRow<OrderSnapshot>],
    native_trades: &[InvestorRow<TradeSnapshot>], native_positions: &[PositionSnapshot],
    observed: UnixNanos, cache: &Cache, client: ClientId, account: AccountId,
    venue: Venue, observed_from: UnixNanos, cancellations: &CancelTimes, rates: Option<&CommissionRateObservations>,
    routes: Option<(&super::routing::ExecutionRoutes, u64)>,
    scope: &MassScope<'_>,
) -> Result<ExecutionMassStatus> {
    ensure!(venue == ctp_venue() && account.get_issuer() == venue,
        "CTP mass status must use the provider account identity");
    trading_date(day)?;
    ensure!(native_orders.iter().all(|r| r.trading_day == day)
        && native_trades.iter().all(|r| r.trading_day == day),
        "CTP mass rows outside login trading day");

    // At the composition boundary (not granular reports), validate the
    // actual cross-source identity and quantity evidence, and derive avg_px
    // and last-fill timestamps only from real native trades.
    let mut orders = validate_order_trade_rows(native_orders, native_trades, cache, account, observed, cancellations)?;
    let mut canceled_fill_deltas = HashMap::new();
    for report in &mut orders {
        correlate_cached_order(cache, client, report)?;
        if let Some(id) = report.client_order_id {
            let order = cache.order(&id).context("Missing confirmed CTP order")?;
            // Core can apply late fills while preserving an unfilled
            // cancellation. Admit only the increase proven by this snapshot.
            let recovers_canceled = order.status() == OrderStatus::Canceled
                && matches!(report.order_status, OrderStatus::Canceled | OrderStatus::Filled)
                && report.filled_qty > order.filled_qty();
            if recovers_canceled {
                let missing = report.filled_qty.as_decimal() - order.filled_qty().as_decimal();
                canceled_fill_deltas.insert(report.venue_order_id, missing);
            } else {
                ensure!(!order.is_closed() || order.status() == report.order_status,
                    "CTP conflicting terminal Core order requires separate evidence");
            }
        } else {
            // Unbound external openings require complete native order terms
            // and real fills. Never synthesize a close position association.
            ensure!(!report.reduce_only && (report.order_status == OrderStatus::Accepted
                || (rates.is_some() && !report.filled_qty.is_zero())),
                "CTP external economic order recovery is not covered");
        }
    }
    let fills = independent_fill_reports(native_trades, day, observed, cache, client, account, rates, routes,
        FillScope::ValidatedMass { canceled_fill_deltas: &canceled_fill_deltas })?;
    let positions = independent_position_reports(native_positions, day, observed, cache, account, PositionReportScope::Startup)?;
    // Startup evaluates unattributed hedged exposure differently from the
    // runtime gross comparison. The adapter has no native position IDs.
    ensure!(positions.windows(2).all(|pair| pair[0].instrument_id != pair[1].instrument_id),
        "CTP gross dual-sided position cannot be reconciled at startup without venue position identity");

    // Missing previously booked same-day fills also cannot certify complete
    // current-day evidence. This is not a status equality check.
    let reported_fills: HashSet<_> = fills.iter().map(|f| (f.venue_order_id, f.trade_id)).collect();
    for order in cache.orders_refs(Some(&venue), None, None, Some(&account), None) {
        if !scope.includes(order.instrument_id()) {
            continue;
        }
        for event in order.events() {
            if let OrderEventAny::Filled(fill) = event {
                let mut fields = fill.venue_order_id.as_str().split(':');
                let instrument = fields.next();
                let trading_day = fields.next();
                if instrument == Some(fill.instrument_id.to_string().as_str()) && trading_day == Some(day) {
                    ensure!(reported_fills.contains(&(fill.venue_order_id, fill.trade_id)),
                        "CTP current-day Core fill absent from native coverage");
                }
            }
        }
    }

    orders.sort_by_key(|r| (r.ts_accepted, r.venue_order_id));
    let mut mass = ExecutionMassStatus::new(client, account, venue, observed_from, None);
    mass.add_order_reports(orders);
    mass.add_fill_reports(fills);
    mass.add_position_reports(positions);
    ensure_cache_covered(cache, &mass, day, scope)?;
    Ok(mass)
}

/// Only the cancellation observations needed by one worker response.
pub(super) type CancelTimes = HashMap<VenueOrderId, (i32, UnixNanos)>;

/// Order reports do not depend on trades, positions, or physical availability.
/// A confirmed identity may have a different cumulative fill/status in Core.
pub(super) fn independent_order_reports(
    rows: &[InvestorRow<OrderSnapshot>], day: &str, observed: UnixNanos,
    cache: &Cache, client: ClientId, account: AccountId, scope: Option<InstrumentId>,
    open_only: bool, cancellations: &CancelTimes,
) -> Result<Vec<OrderStatusReport>> {
    trading_date(day)?;
    let mut reports = Vec::new();
    let mut identities = HashSet::new();
    let mut local_ids = HashSet::new();
    for row in rows {
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(row.trading_day == day && scope.is_none_or(|expected| id == expected),
            "CTP order report outside query scope");
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(local_ids.insert(&row.local), "CTP duplicate local order identity");
        }
        // A confirmed unaccepted rejection has no venue selector and no
        // working quantity. It cannot belong in an open-only report. Do
        // not silently discard it from a full history request or invent
        // a VenueOrderId to express it.
        if row.is_unaccepted_rejection() {
            ensure!(open_only, "CTP rejected submission has no reportable venue identity");
            continue;
        }
        let venue = order_id(id, &row.trading_day, &row.system_id)?;
        ensure!(identities.insert(venue), "CTP duplicate native order identity");
        if open_only && matches!(row.state, Some(OrderState::Filled | OrderState::Canceled)) {
            continue;
        }
        let mut report = order_report_for_venue(row, account, observed,
            contract(cache, id)?, venue, cancellations.get(&venue).copied())?;
        correlate_cached_order(cache, client, &mut report)?;
        reports.push(report);
    }
    reports.sort_by_key(|row| (row.ts_accepted, row.venue_order_id));
    Ok(reports)
}

pub(super) enum FillScope<'a> {
    /// Only after validate_order_trade_rows has verified native order terms.
    ValidatedMass { canceled_fill_deltas: &'a HashMap<VenueOrderId, Decimal> },
    Query {
        instrument: Option<InstrumentId>,
        venue: Option<VenueOrderId>,
        window: Option<std::ops::RangeInclusive<UnixNanos>>,
    },
}

/// Historical fill facts are independent of current order/position queries.
/// An existing fill always wins. Only a trade executed after the bound
/// observation can be newly estimated. Never infer an order from a trade.
pub(super) fn independent_fill_reports(
    rows: &[InvestorRow<TradeSnapshot>], day: &str, observed: UnixNanos,
    cache: &Cache, client: ClientId, account: AccountId, rates: Option<&CommissionRateObservations>,
    routes: Option<(&super::routing::ExecutionRoutes, u64)>, selection: FillScope<'_>,
) -> Result<Vec<FillReport>> {
    trading_date(day)?;
    let (scope, venue_scope, window, canceled_fill_deltas) = match &selection {
        FillScope::ValidatedMass { canceled_fill_deltas } => (None, None, None, Some(*canceled_fill_deltas)),
        FillScope::Query { instrument, venue, window } => (*instrument, *venue, window.as_ref(), None),
    };
    let independent_query = canceled_fill_deltas.is_none();
    let scope = if let Some(venue) = venue_scope {
        let (instrument, target_day) = venue_scope_identity(venue, scope)?;
        ensure!(target_day == day, "CTP fill query outside login trading day");
        Some(instrument)
    } else { scope };
    let mut reports = Vec::new();
    let mut native_facts = Vec::new();
    let mut seen = HashSet::new();
    let mut new_qty = HashMap::<VenueOrderId, Decimal>::new();
    for row in rows {
        if let Some(id) = scope
            && !matches_native(contract(cache, id)?, &row.instrument, &row.exchange)? {
            continue;
        }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(row.trading_day == day, "CTP fill report outside login trading day");
        let venue = order_id(id, &row.trading_day, &row.system_id)?;
        if venue_scope.is_some_and(|expected| expected != venue) { continue; }
        let at = event_time(&row.date, &row.time)?;
        ensure!(at <= observed, "CTP trade timestamp later than observation");
        if window.is_some_and(|range| !range.contains(&at)) { continue; }
        let trade = validated_trade(row, contract(cache, id)?, observed)?;
        let trade_id = trade.id;
        let price = trade.price;
        ensure!(seen.insert(trade_id), "CTP duplicate native trade identity");
        let client_order = cache.client_order_id(&venue).copied();
        let side = nautilus_side(row.side.context("Missing CTP fill side")?);
        let offset = row.offset.context("Missing CTP fill offset")?;
        let witnessed = routes.map(|(routes, generation)|
            routes.query_commission(generation, account, trade_id, venue, row)).transpose()?.flatten();
        if let Some(owner) = client_order {
            let order = cache.order(&owner).context("CTP historical fill order missing")?;
            ensure!(order.account_id() == Some(account) && order.instrument_id() == id
                && order.is_reduce_only() == (offset != Offset::Open) && order.order_side() == side
                && order.venue_order_id() == Some(venue) && cache.venue_order_id(&owner) == Some(&venue)
                && cache.client_id(&owner).is_none_or(|route| *route == client),
                "CTP historical fill identity or route mismatch");
            let mut prior = None;
            for event in order.events() {
                if let OrderEventAny::Filled(fill) = event && fill.trade_id == trade_id {
                    ensure!(prior.is_none(), "CTP cached trade has multiple historical versions");
                    prior = Some(fill);
                }
            }
            if let Some(prior) = prior {
                let report = covered_fill_report(&trade, prior, account, owner, observed)?;
                ensure!(witnessed.is_none_or(|fee| fee == report.commission),
                    "CTP historical commission conflicts with first native observation");
                native_facts.push(row);
                reports.push(report);
                continue;
            }
            let quantity = new_qty.entry(venue).or_default();
            *quantity = quantity.checked_add(Decimal::from(row.quantity)).context("CTP queried fill quantity overflow")?;
            let recovers_canceled = canceled_fill_deltas.is_some_and(|missing| missing.contains_key(&venue));
            let queries_canceled = independent_query && order.status() == OrderStatus::Canceled;
            ensure!((!order.is_closed() || recovers_canceled || queries_canceled)
                && *quantity <= order.leaves_qty().as_decimal()
                && !order.trade_ids().contains(&&trade_id)
                && order.price().is_some_and(|limit| match side {
                    OrderSide::Buy => price <= limit, OrderSide::Sell => price >= limit,
                }), "CTP new queried trade conflicts with Core order");
            // The native cutoff applies as soon as it is witnessed, even
            // while the cancellation report is waiting for Core to apply it.
            if independent_query && let Some((routes, generation)) = routes
                && let Some((traded, canceled_at)) = routes.queried_fill_cancellation(generation, account, venue)? {
                ensure!(at <= canceled_at, "CTP queried trade timestamp follows retained cancellation");
                ensure!(order.filled_qty().as_decimal() + *quantity <= Decimal::from(traded),
                    "CTP queried trades exceed retained cancellation quantity");
            }
        } else {
            ensure!(matches!(selection, FillScope::ValidatedMass { .. }) && offset == Offset::Open,
                "CTP fill report requires proven native order terms");
        }
        let commission = if let Some(fee) = witnessed {
            fee
        } else {
            if let Some((routes, generation)) = routes {
                routes.ensure_query_estimate_scope(generation, account)?;
            }
            super::commission::report_fee(None, rates, contract(cache, id)?, day,
                crate::common::exchange_rules::CommissionAllocation::from_observed_offset(offset, row.quantity as u32),
                price, at, trade_id)?
        };
        native_facts.push(row);
        reports.push(FillReport::new(account, id, venue, trade_id, side,
            Quantity::from(row.quantity as u64), price, commission, LiquiditySide::NoLiquiditySide,
            client_order, None, at, observed, None));
    }
    if let Some(missing) = canceled_fill_deltas {
        ensure!(missing.iter().all(|(venue, quantity)| new_qty.get(venue) == Some(quantity)),
            "CTP late fills do not cover the increase in cumulative quantity");
    }
    // An empty trade query does not establish that a targeted order was
    // within the native history scope. Do not treat that as proven no fills.
    ensure!(venue_scope.is_none() || !reports.is_empty(),
        "CTP targeted fill order has no observed trade; coverage unresolved");
    if let Some((routes, generation)) = routes {
        routes.retain_query_commissions(generation, account, native_facts.into_iter().zip(&reports))?;
    }
    reports.sort_by_key(|row| (row.ts_event, row.venue_order_id, row.trade_id));
    Ok(reports)
}

pub(super) enum PositionReportScope {
    Startup,
    Query(Option<InstrumentId>),
}

/// Gross position facts come directly from the native position query, not
/// opening lots, trade history, or current close commitments.
pub(super) fn independent_position_reports(
    rows: &[PositionSnapshot], day: &str, observed: UnixNanos,
    cache: &Cache, account: AccountId, selection: PositionReportScope,
) -> Result<Vec<PositionStatusReport>> {
    trading_date(day)?;
    let scope = match selection {
        PositionReportScope::Startup => None,
        PositionReportScope::Query(instrument) => instrument,
    };
    let mut quantities = HashMap::<InstrumentId, [Option<i64>; 2]>::new();
    let mut seen = HashSet::new();
    for row in rows {
        if let Some(id) = scope
            && !matches_native(contract(cache, id)?, &row.instrument, &row.exchange)? {
            continue;
        }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        contract(cache, id)?;
        // A valid explicit zero is not an assertion about an omitted instrument.
        ensure!(row.speculative
            && row.trading_day == day && row.quantity >= 0 && row.today >= 0,
            "CTP unsupported or invalid position report scope");
        let side = match row.side.context("Missing native position direction")? {
            CtpPositionSide::Long => 0,
            CtpPositionSide::Short => 1,
        };
        let date = row.bucket.context("Missing native position bucket")?;
        let bucket = match split_future_id(&id)?.1 {
            CtpExchange::Shfe | CtpExchange::Ine => {
                let today = date == PositionBucket::Today;
                ensure!(row.today == if today { row.quantity } else { 0 },
                    "CTP inconsistent PositionDate/TodayPosition");
                u8::from(today)
            }
            // A single directional total can include earlier lots. Do not
            // add TodayPosition or allow a second row to double-count it.
            CtpExchange::Dce | CtpExchange::Czce | CtpExchange::Cffex | CtpExchange::Gfex => {
                ensure!(row.today <= row.quantity, "CTP TodayPosition exceeds Position");
                0
            }
        };
        ensure!(seen.insert((id, side, bucket)), "CTP duplicate native position bucket");
        let total = quantities.entry(id).or_default()[side].get_or_insert(0);
        *total = total.checked_add(i64::from(row.quantity)).context("CTP position quantity overflow")?;
    }
    let mut reports = Vec::with_capacity(quantities.len());
    for (id, [long, short]) in quantities {
        // Runtime can compare observed directions even at zero quantity.
        // Startup keeps one flat report for an explicitly observed flat instrument.
        let (long, short, flat) = match selection {
            PositionReportScope::Startup => {
                let long = long.filter(|qty| *qty > 0);
                let short = short.filter(|qty| *qty > 0);
                (long, short, (long.is_none() && short.is_none()).then_some(0))
            }
            PositionReportScope::Query(_) => (long, short, None),
        };
        for (side, qty) in [(PositionSide::Long, long), (PositionSide::Short, short), (PositionSide::Flat, flat)] {
            let Some(qty) = qty else { continue; };
            reports.push(PositionStatusReport::new(account, id, side,
                Quantity::from_decimal_dp(Decimal::from(qty), 0)?, observed, observed, None, None, None));
        }
    }
    reports.sort_by_key(|row| row.instrument_id);
    Ok(reports)
}

/// Native execution facts shared by the typed, report and query paths.
/// This establishes neither order attribution nor history coverage, and
/// does not require commission or a matching Core economic state.
/// Existing Core fill is the evidence for its original historical fee.
/// A successful native query does not provide commission. Do not use
/// today's rates or substitute zero. Core position_id is NOT a venue ID.
fn covered_fill_report(
    trade: &ValidatedTrade<'_>, prior: &OrderFilled, account: AccountId,
    client_order_id: nautilus_model::identifiers::ClientOrderId, observed: UnixNanos,
) -> Result<FillReport> {
    let row = trade.row;
    let side = nautilus_side(row.side.context("Missing native fill side")?);
    let quantity = Quantity::from(row.quantity as u64);
    let expected_offset = format!("{:?}", row.offset.context("Missing native fill offset")?);
    ensure!(prior.account_id == account && prior.instrument_id == trade.instrument
        && prior.client_order_id == client_order_id && prior.venue_order_id == trade.venue
        && prior.trade_id == trade.id && prior.order_side == side
        && prior.last_qty == quantity && prior.last_px == trade.price && prior.ts_event == trade.at
        && prior.currency == Currency::CNY()
        // Core produces reconciled OrderFilled from FillReport without
        // adapter info. The scoped IDs already encode the trading day.
        && prior.info.as_ref().map_or(prior.reconciliation, |info|
            info.iter().any(|(k,v)| k.as_str() == "ctp.offset" && v.as_str() == expected_offset)
            && info.iter().any(|(k,v)| k.as_str() == "ctp.trading_day" && v.as_str() == row.trading_day)),
        "CTP cached historical fill conflicts with native trade evidence");
    let commission = prior.commission.context("CTP historical fill commission unknown")?;
    ensure!(commission.currency == Currency::CNY() && commission.as_decimal() >= Decimal::ZERO,
        "CTP invalid historical commission");
    Ok(FillReport::new(account, trade.instrument, trade.venue, trade.id, side,
        quantity, trade.price, commission, LiquiditySide::NoLiquiditySide,
        Some(client_order_id), None, trade.at, observed, None))
}

/// Restore an already established order association from the standard Core
/// cache. Never derive ownership from price, quantity or a native OrderRef.
fn correlate_cached_order(
    cache: &Cache,
    client: ClientId,
    report: &mut OrderStatusReport,
) -> Result<()> {
    let Some(&id) = cache.client_order_id(&report.venue_order_id) else {
        // Core owns external-order discovery. An unconfirmed local submit
        // on the same account/contract could be this very native order; do
        // not let a venue-only report misclassify it as external.
        for order in cache.orders_refs(None, Some(&report.instrument_id), None, None, None) {
            if order.venue_order_id().is_some()
                || !(order.is_inflight() || cache.is_order_dispatched(&order.client_order_id())) {
                continue;
            }
            let owner = cache.client_id(&order.client_order_id());
            let bound_account = order.account_id()
                .or_else(|| owner.and_then(|id| cache.account_id_for_client(id).copied()));
            ensure!(bound_account.is_some_and(|id| id != report.account_id),
                "CTP unconfirmed local order prevents external identity classification");
        }
        return Ok(());
    };
    let order = cache.order(&id).context("Missing CTP order for Core venue index")?;
    let context = OrderContext::from(&*order);
    ensure!(
        context.identity.client_order_id == id
            && order.venue_order_id() == Some(report.venue_order_id)
            && cache.venue_order_id(&id) == Some(&report.venue_order_id)
            && order.account_id() == Some(report.account_id)
            && context.identity.instrument_id == report.instrument_id
            && cache.client_id(&id).is_none_or(|owner| *owner == client),
        "CTP report conflicts with Core order identity or route"
    );
    check_report_terms(&context, report)?;
    report.client_order_id = Some(id);
    Ok(())
}

/// Consistency checks on a proven identity, never matching criteria.
pub(super) fn check_report_terms(context: &OrderContext, report: &OrderStatusReport) -> Result<()> {
    ensure!(
        report.order_side == Some(context.identity.order_side)
            && report.order_type == context.identity.order_type
            && report.time_in_force == context.time_in_force
            && report.quantity == context.quantity
            && report.price == context.price
            && report.reduce_only == context.is_reduce_only,
        "CTP report conflicts with Core order terms"
    );
    Ok(())
}

/// Resolve only a confirmed venue identity, never guess a native ID from terms.
pub(super) fn resolve_query_identity(
    cache: &Cache,
    client: ClientId,
    account: AccountId,
    cmd: &GenerateOrderStatusReport,
) -> Result<(InstrumentId, VenueOrderId, String)> {
    let venue = if let Some(id) = cmd.client_order_id {
        let order = cache.order(&id).context("CTP client order not found in Core cache")?;
        ensure!(order.account_id() == Some(account)
            && cache.client_id(&id).is_none_or(|owner| *owner == client),
            "CTP query account or client mismatch");
        let venue = order.venue_order_id().context("CTP client order has no confirmed venue identity")?;
        ensure!(cache.venue_order_id(&id) == Some(&venue)
            && cache.client_order_id(&venue) == Some(&id)
            && cmd.venue_order_id.is_none_or(|given| given == venue)
            && cmd.instrument_id.is_none_or(|given| given == order.instrument_id()),
            "CTP query identity mismatch");
        venue
    } else {
        cmd.venue_order_id.context("CTP order query requires an order identity")?
    };
    let (instrument, day) = venue_scope_identity(venue, cmd.instrument_id)?;
    contract(cache, instrument)?;
    if let Some(id) = cmd.client_order_id {
        let order = cache.order(&id).context("Missing CTP Core order")?;
        ensure!(order.instrument_id() == instrument, "CTP query instrument mismatch");
    }
    Ok((instrument, venue, day))
}

fn venue_scope_identity(venue: VenueOrderId, scope: Option<InstrumentId>) -> Result<(InstrumentId, String)> {
    let mut parts = venue.as_str().split(':');
    let instrument: InstrumentId = parts.next().context("Missing CTP venue instrument")?.parse()?;
    let day = parts.next().context("Missing CTP venue trading day")?;
    let system = parts.next().context("Missing CTP native system ID")?;
    ensure!(parts.next().is_none() && order_id(instrument, day, system)? == venue
        && scope.is_none_or(|given| given == instrument),
        "CTP query venue identity mismatch");
    split_future_id(&instrument)?;
    Ok((instrument, day.to_owned()))
}

pub(super) fn targeted_order_report(
    cache: &Cache,
    client: ClientId,
    account: AccountId,
    cmd: &GenerateOrderStatusReport,
    instrument: InstrumentId,
    venue: VenueOrderId,
    rows: &[OrderSnapshot], cancellations: &CancelTimes,
) -> Result<OrderStatusReport> {
    // Recheck the Core association after awaiting the native query.
    let (current_instrument, current_venue, day) = resolve_query_identity(cache, client, account, cmd)?;
    ensure!(current_instrument == instrument && current_venue == venue, "CTP query identity changed");
    let mut report = project_targeted_report(account, contract(cache, instrument)?, venue, &day, rows, cancellations,
        get_atomic_clock_realtime().get_time_ns())?;
    correlate_cached_order(cache, client, &mut report)?;
    ensure!(cmd.client_order_id.is_none_or(|id| report.client_order_id == Some(id)),
        "CTP targeted report client identity mismatch");
    Ok(report)
}

/// Project one exact native venue identity using an owned contract definition.
/// No Cache access or inference of client ownership in a worker.
pub(super) fn project_targeted_report(
    account: AccountId,
    definition: &InstrumentAny,
    venue: VenueOrderId,
    day: &str,
    rows: &[OrderSnapshot], cancellations: &CancelTimes, observed: UnixNanos,
) -> Result<OrderStatusReport> {
    let instrument = definition.id();
    let mut found = None;
    for row in rows {
        ensure!(matches_native(definition, &row.instrument, &row.exchange)?
            && row.trading_day == day, "CTP order query row outside scope");
        if row.system_id.is_empty() {
            continue;
        }
        if order_id(instrument, &row.trading_day, &row.system_id)? != venue {
            continue;
        }
        ensure!(found.is_none(), "CTP order query returned duplicate identity");
        let report = order_report_for_venue(row, account, observed,
            definition, venue, cancellations.get(&venue).copied())?;
        found = Some(report);
    }
    // No historical completeness proof for CTP. Absence is not evidence of
    // rejection, cancellation or non-submission.
    found.context("CTP order identity not observed; outcome remains unresolved")
}

/// Unassigned active orders cannot be silently excluded by an account index.
/// A known different client can own an unassigned order; otherwise a domestic
/// futures order without an account is ambiguous. A known CTP client with a
/// different account also requires explicit migration/reconciliation.
fn ensure_order_ownership(cache: &Cache, account: AccountId, client: ClientId, scope: &MassScope<'_>) -> Result<()> {
    for order in cache.orders_refs(None, None, None, None, None) {
        if !scope.includes(order.instrument_id()) || order.is_closed() || !(order.is_open() || order.is_inflight()
            || cache.is_order_dispatched(&order.client_order_id())) {
            continue;
        }
        let owner = cache.client_id(&order.client_order_id());
        let bound = order.account_id();
        ensure!(
            owner != Some(&client) || bound == Some(account),
            "Cached CTP order is not bound to the configured account"
        );
        let owner_account = owner.and_then(|id| cache.account_id_for_client(id));
        ensure!(
            bound.is_some()
                || owner_account.is_some_and(|id| *id != account)
                || order.instrument_id().venue != ctp_venue(),
            "Cached domestic futures order has ambiguous account ownership"
        );
    }
    Ok(())
}

fn ensure_cache_covered(cache: &Cache, report: &ExecutionMassStatus, day: &str, scope: &MassScope<'_>) -> Result<()> {
    ensure_order_ownership(cache, report.account_id, report.client_id, scope)?;
    ensure_no_unverified_position_correction(cache, report, scope)?;
    ensure_active_order_coverage(cache, report, Some(day), scope)
}

/// Current-day native queries do not establish terminal outcomes for older
/// orders. The report consumer may retain a confirmed prior-day order; the
/// isolated command recovery path still requires positive native coverage.
pub(super) fn ensure_active_order_coverage(
    cache: &Cache, report: &ExecutionMassStatus, report_day: Option<&str>, scope: &MassScope<'_>,
) -> Result<()> {
    let account = Some(&report.account_id);
    let reports = report.order_reports();
    for order in cache.orders_refs(None, None, None, account, None) {
        if !scope.includes(order.instrument_id()) || order.is_closed() || !(order.is_open() || order.is_inflight()
            || cache.is_order_dispatched(&order.client_order_id())) {
            continue;
        }
        let venue = order.venue_order_id().context("Cached CTP order has no verified venue identity")?;
        let Some(row) = reports.get(&venue) else {
            if let Some(day) = report_day
                && matches!(order.status(), OrderStatus::Accepted | OrderStatus::PartiallyFilled)
                && cache.client_id(&order.client_order_id()).is_none_or(|owner| *owner == report.client_id)
                && cache.venue_order_id(&order.client_order_id()) == Some(&venue)
                && cache.client_order_id(&venue) == Some(&order.client_order_id())
                && let Ok((_, prior_day)) = venue_scope_identity(venue, Some(order.instrument_id()))
                && prior_day.as_str() < day
            {
                log::warn!("CTP prior-day order {} remains unresolved outside current-day report coverage", order.client_order_id());
                continue;
            }
            anyhow::bail!("Cached active CTP order is absent from the query batch");
        };
        ensure!(row.instrument_id == order.instrument_id()
            && row.client_order_id == Some(order.client_order_id()),
            "Cached CTP order requires covered identity");
    }
    Ok(())
}

/// Temporary economic representability guard: the locked Core may create
/// synthetic position fills even when requires_authoritative_fills is true.
/// Do not treat this as a permanent report producer or position ledger rule.
fn ensure_no_unverified_position_correction(cache: &Cache, report: &ExecutionMassStatus, scope: &MassScope<'_>) -> Result<()> {
    let account = Some(&report.account_id);
    let mut gross = HashMap::<(InstrumentId, PositionSide), Decimal>::new();
    for position in cache.positions_open_refs(None, None, None, account, None) {
        if !scope.includes(position.instrument_id) {
            continue;
        }
        let value = gross.entry((position.instrument_id, position.side)).or_default();
        *value = value.checked_add(position.quantity.as_decimal()).context("CTP Core gross overflow")?;
    }
    // Compare the native gross with Core after only the actual missing
    // fills in this batch. No synthetic position correction or cache writes.
    let orders = report.order_reports();
    for fill in report.fill_reports().values().flatten() {
        let order = orders.get(&fill.venue_order_id).context("Missing native order for gross check")?;
        if let Some(owner) = order.client_order_id
            && cache.order(&owner).is_some_and(|order| order.trade_ids().contains(&&fill.trade_id)) {
            continue;
        }
        let long = (fill.order_side == OrderSide::Buy) != order.reduce_only;
        let side = if long { PositionSide::Long } else { PositionSide::Short };
        let delta = fill.last_qty.as_decimal();
        let value = gross.entry((fill.instrument_id, side)).or_default();
        *value = value.checked_add(if order.reduce_only { -delta } else { delta })
            .context("CTP fill gross overflow")?;
    }
    for row in report.position_reports().values().flatten() {
        if row.position_side == PositionSide::Flat {
            ensure!(row.quantity.is_zero(), "CTP nonzero flat report");
            continue;
        }
        let cached = gross.remove(&(row.instrument_id, row.position_side)).unwrap_or_default();
        ensure!(cached == row.quantity.as_decimal(), "CTP physical and Core gross positions differ");
    }
    ensure!(gross.values().all(Decimal::is_zero),
        "CTP cached gross positions absent from native coverage");
    Ok(())
}

/// Validate the coverage of reported cumulative executions by actual trades.
fn validate_order_trade_rows(
    native_orders: &[InvestorRow<OrderSnapshot>], native_trades: &[InvestorRow<TradeSnapshot>],
    cache: &Cache, account: AccountId, observed: UnixNanos, cancellations: &CancelTimes,
) -> Result<Vec<OrderStatusReport>> {
    let mut orders = HashMap::with_capacity(native_orders.len());
    let mut reports = Vec::with_capacity(native_orders.len());
    let mut local_ids = HashSet::new();
    for row in native_orders {
        let instrument = contract(cache, resolve_instrument(cache, &row.instrument, &row.exchange)?)?;
        let venue = order_id(instrument.id(), &row.trading_day, &row.system_id)?;
        let report = order_report_for_venue(row, account, observed, instrument,
            venue, cancellations.get(&venue).copied())?;
        ensure!(orders.insert(report.venue_order_id,
            (row, instrument, reports.len(), 0_i64, Decimal::ZERO, report.ts_accepted)).is_none(),
            "CTP duplicate native order identity");
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(local_ids.insert(&row.local), "CTP duplicate local order identity");
        }
        reports.push(report);
    }
    let mut trades = HashSet::with_capacity(native_trades.len());
    for row in native_trades {
        let instrument = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        let venue = order_id(instrument, &row.trading_day, &row.system_id)?;
        let (order, definition, index, total, notional, last_fill) = orders.get_mut(&venue)
            .context("CTP query trade has no native order")?;
        let trade = validated_trade(row, definition, observed)?;
        trade.check_order(order, definition)?;
        let (trade_id, price, at) = (trade.id, trade.price, trade.at);
        ensure!(trades.insert(trade_id), "CTP duplicate native trade identity");
        *total = total.checked_add(i64::from(row.quantity)).context("CTP trade coverage overflow")?;
        ensure!(*total <= i64::from(order.traded), "CTP trade quantity exceeds queried cumulative fill");
        let value = price.as_decimal().checked_mul(Decimal::from(row.quantity))
            .context("CTP execution notional overflow")?;
        *notional = notional.checked_add(value).context("CTP execution notional overflow")?;
        *last_fill = (*last_fill).max(at);
        let report = &reports[*index];
        ensure!(report.order_status != OrderStatus::Canceled || at <= report.ts_last,
            "CTP real trade timestamp follows terminal cancellation");
    }
    for (row, _, index, total, notional, last_fill) in orders.into_values() {
        ensure!(total == i64::from(row.traded),
            "CTP queried cumulative fill lacks authoritative trade coverage");
        if total > 0 {
            let report = &mut reports[index];
            report.avg_px = Some(notional.checked_div(Decimal::from(total))
                .context("CTP execution average price overflow")?);
            if report.order_status != OrderStatus::Canceled { report.ts_last = last_fill; }
        }
    }
    Ok(reports)
}

/// Repeated terminal evidence may be observed after another civil date has
/// become possible. Retain the already proven timestamp for this order only,
/// and verify the new raw clock and cumulative quantity against that witness.
pub(super) fn order_report_with_cancel_witness(
    row: &OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    instrument: &InstrumentAny,
    canceled: Option<(i32, UnixNanos)>,
) -> Result<OrderStatusReport> {
    let venue = order_id(instrument.id(), &row.trading_day, &row.system_id)?;
    order_report_for_venue(row, account, observed, instrument, venue, canceled)
}

/// Caller has already encoded the exact row selector with order_id.
/// On targeted queries it has also matched the requested venue ID.
pub(super) fn order_report_for_venue(
    row: &OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    instrument: &InstrumentAny,
    venue: VenueOrderId,
    canceled: Option<(i32, UnixNanos)>,
) -> Result<OrderStatusReport> {
    let instrument_id = instrument.id();
    ensure!(matches_native(instrument, &row.instrument, &row.exchange)?, "CTP report instrument mismatch");
    let offset = row.offset.context("Unsupported CTP order offset")?;
    let side = row.side.context("Unknown CTP order direction")?;
    ensure!(
        row.is_speculative_limit_day
            && row.quantity > 0
            && row.traded >= 0
            && row.traded <= row.quantity,
        "Unsupported CTP order conditions or quantities"
    );
    let leaves = row.quantity - row.traded;
    let status = match row.report_state() {
        Some(OrderState::Resting) if row.traded == 0 && row.remaining == leaves => {
            OrderStatus::Accepted
        }
        Some(OrderState::Partial) if row.traded > 0 && leaves > 0 && row.remaining == leaves => {
            OrderStatus::PartiallyFilled
        }
        Some(OrderState::Filled) if leaves == 0 && row.remaining == 0 => OrderStatus::Filled,
        Some(OrderState::Canceled)
            if leaves > 0 && (row.remaining == 0 || row.remaining == leaves) =>
        {
            OrderStatus::Canceled
        }
        _ => anyhow::bail!(
            "Unsupported or inconsistent CTP order status (native status={}, submit_status={})",
            row.order_status, row.order_submit_status
        ),
    };
    let accepted = event_time(&row.insert_date, &row.insert_time)?;
    let mut last = accepted;
    if status == OrderStatus::Canceled {
        let cutoff = if let Some((quantity, at)) = canceled {
            ensure!(quantity == row.traded && at <= observed, "CTP contradictory cancellation witness");
            at
        } else { observed };
        last = cancellation_time(
            &row.insert_date, &row.trading_day, &row.cancel_time, accepted, cutoff,
        )?;
        ensure!(canceled.is_none_or(|(_, at)| at == last), "CTP conflicting cancellation clock");
    }
    ensure!(
        last <= observed,
        "CTP order timestamp is later than observation"
    );
    let mut report = OrderStatusReport::new(
        account,
        instrument_id,
        None,
        venue,
        Some(nautilus_side(side)),
        OrderType::Limit,
        TimeInForce::Day,
        status,
        Quantity::from(row.quantity as u64),
        Quantity::from(row.traded as u64),
        accepted,
        last,
        observed,
        None,
    )
    .with_price(checked_price(row.price, instrument)?);
    report.reduce_only = offset != Offset::Open;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctp_api::CtpOrderSide;
    use nautilus_model::{identifiers::TradeId, types::Price};

    /// Test helper for the shared startup report projection.
    fn build_mass_status(
        coverage: ExecutionCoverage,
        cache: &Cache,
        client_id: ClientId,
        account: AccountId,
        venue: Venue,
    ) -> Result<ExecutionMassStatus> {
        project_mass_status(&coverage, cache, client_id, account, venue, None, &MassScope::default())
    }

    /// Query responses must cover every actual fill represented by the
    /// cumulative order quantities. This is a transient validation index, not
    /// an OMS or an assertion of remote atomicity or complete historical data.
    fn validate_order_trade_coverage(
        coverage: &ExecutionCoverage, cache: &Cache, account: AccountId, observed: UnixNanos,
    ) -> Result<Vec<OrderStatusReport>> {
        let result = validate_order_trade_rows(&coverage.orders, &coverage.trades, cache, account, observed, &CancelTimes::new())?;
        coverage.ensure_current()?;
        Ok(result)
    }

    fn order_report(
        row: &OrderSnapshot,
        account: AccountId,
        observed: UnixNanos,
        instrument: &InstrumentAny,
    ) -> Result<OrderStatusReport> {
        order_report_with_cancel_witness(row, account, observed, instrument, None)
    }

    #[test]
    fn cancellation_date_requires_a_unique_supported_candidate() {
        let at = |date, time| event_time(date, time).unwrap();
        let observed = at("20261212", "12:00:00");
        let resolve = |date, day, inserted, canceled, observed| {
            cancellation_time(date, day, canceled, at(date, inserted), observed)
        };
        assert_eq!(
            resolve("20261201", "20261201", "09:00:00", "09:01:00", observed).unwrap(),
            at("20261201", "09:01:00"),
        );
        assert_eq!(
            resolve("20261201", "20261202", "23:30:00", "00:30:00", observed).unwrap(),
            at("20261202", "00:30:00"),
        );
        assert_eq!(
            resolve("20261201", "20261202", "21:30:00", "09:30:00", observed).unwrap(),
            at("20261202", "09:30:00"),
        );
        // Receipt before the second possible occurrence excludes that date.
        assert_eq!(
            resolve("20261201", "20261202", "21:00:00", "21:30:00",
                at("20261201", "22:00:00")).unwrap(),
            at("20261201", "21:30:00"),
        );
        // A later observation does not resolve two possible civil dates.
        assert!(resolve("20261201", "20261202", "21:00:00", "21:30:00", observed).is_err());
        // Friday -> Monday: do not silently assign midnight to the weekend.
        assert!(resolve("20261204", "20261207", "23:30:00", "00:30:00", observed).is_err());
        assert!(resolve("20261201", "20261201", "09:00:00", "08:59:00", observed).is_err());
        assert!(resolve("20261201", "20261202", "21:30:00", "09:30:00",
            at("20261202", "09:29:59")).is_err());
        assert!(resolve("20261202", "20261201", "09:00:00", "09:01:00", observed).is_err());
        assert!(resolve("20261201", "20261201", "09:00:00", "", observed).is_err());
    }

    #[test]
    fn cancellation_replay_preserves_the_first_proven_civil_date() {
        let instrument = super::super::commands::tests::contract();
        let account = AccountId::from("CTP-TEST");
        let at = |date, clock| event_time(date, clock).unwrap();
        let mut row = OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
            order_status: b'5' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: "42".into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Canceled), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 2, traded: 0, remaining: 2,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(), insert_time: "21:00:00".into(),
            cancel_time: "21:30:00".into(), trading_day: "20261202".into(),
        };
        let first = order_report(&row, account, at("20261201", "22:00:00"), &instrument).unwrap();
        let later = at("20261203", "09:00:00");
        assert!(order_report(&row, account, later, &instrument).is_err());
        let witness = Some((0, first.ts_last));
        let replay = order_report_with_cancel_witness(&row, account, later, &instrument, witness).unwrap();
        assert_eq!(replay.ts_last, first.ts_last);
        let venue = first.venue_order_id;
        let client = ClientId::from("CTP");
        let mut cache = Cache::default();
        cache.add_instrument(instrument.clone()).unwrap();
        let mut mass = ExecutionMassStatus::new(client, account, ctp_venue(), later, None);
        mass.add_order_reports(vec![first.clone()]);
        let rows = [InvestorRow::order_for_test(row.clone(), "test", "investor", "funds", "     42")];
        let routes = super::super::routing::ExecutionRoutes::default();
        routes.activate(1, &std::sync::atomic::AtomicU64::new(1), &crate::ctp_api::TraderSessionEvidence::for_test(),
            &cache, &mass, &rows, &[], true).unwrap();
        let times = routes.query_cancellations(1, [&row], None, later).unwrap();
        let snapshot = routes.validate_repeat_snapshot(1, &rows, &[], &MassScope::default()).unwrap();
        assert_eq!(snapshot, times);
        let repeated = validate_order_trade_rows(&rows, &[], &cache, account, later, &snapshot).unwrap();
        assert_eq!(repeated[0].ts_last, first.ts_last);
        let mut stale = rows.clone();
        stale[0].state = Some(OrderState::Resting);
        assert!(routes.validate_repeat_snapshot(1, &stale, &[], &MassScope::default()).is_err());
        assert!(routes.validate_repeat_snapshot(2, &rows, &[], &MassScope::default()).is_err());
        assert!(routes.query_cancellations(2, [&row], None, later).is_err());
        let mut foreign = row.clone();
        foreign.local.order_ref = "102".into();
        assert!(routes.query_cancellations(1, [&foreign], None, later).is_err());
        let targeted = |row: &OrderSnapshot, times: &CancelTimes| project_targeted_report(
            account, &instrument, venue, "20261202", std::slice::from_ref(row), times, later);
        assert!(targeted(&row, &CancelTimes::new()).is_err());
        assert_eq!(targeted(&row, &times).unwrap().ts_last, first.ts_last);
        let bulk = independent_order_reports(&rows, "20261202", later, &cache,
            client, account, None, false, &times).unwrap();
        assert_eq!(bulk[0].ts_last, first.ts_last);
        row.cancel_time = "21:29:00".into();
        assert!(targeted(&row, &times).is_err());
        assert!(order_report_with_cancel_witness(&row, account, later, &instrument, witness).is_err());
        row.cancel_time = "21:30:00".into();
        row.traded = 1;
        row.remaining = 1;
        assert!(order_report_with_cancel_witness(&row, account, later, &instrument, witness).is_err());
    }

    #[test]
    fn account_cache_checks_include_other_markets_but_not_other_accounts() {
        use nautilus_core::UUID4;
        use nautilus_model::{
            events::{OrderAccepted, OrderEventAny, OrderSubmitted},
            identifiers::{ClientOrderId, StrategyId, TraderId},
            orders::{LimitOrder, OrderAny},
        };

        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let other = AccountId::from("CTP-OTHER");
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let id: InstrumentId = "m2701-XDCE.CTP".parse().unwrap();
        let make_order = |name: &str, account: AccountId| {
            let order_id = ClientOrderId::new_checked(name).unwrap();
            let mut order = OrderAny::Limit(LimitOrder::new(
                trader, strategy, id, order_id, OrderSide::Buy,
                Quantity::from(1), Price::from("3100"), TimeInForce::Gtc,
                None, false, false, false, None, None, None, None, None,
                None, None, None, None, None, None, UUID4::new(), 0.into(),
            ));
            order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
                trader, strategy, id, order_id, account, UUID4::new(), 0.into(), 0.into(),
            ))).unwrap();
            order.apply(OrderEventAny::Accepted(OrderAccepted::new(
                trader, strategy, id, order_id, VenueOrderId::new_checked(name).unwrap(),
                account, UUID4::new(), 0.into(), 0.into(), false,
            ))).unwrap();
            order
        };
        let mut cache = Cache::default();
        cache.add_order(make_order("OTHER", other), None, Some(ClientId::from("OTHER")), false).unwrap();
        cache.build_index();
        let empty = ExecutionMassStatus::new(client, account, Venue::from("CTP"), 0.into(), None);
        assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default()).is_ok());
        cache.add_order(make_order("OWN", account), None, Some(client), false).unwrap();
        cache.build_index();
        assert_eq!(cache.orders_open_refs(None, None, None, Some(&account), None).len(), 1);
        assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default()).is_err());
    }

    #[test]
    fn confirmed_prior_day_omission_is_not_command_coverage() {
        use nautilus_core::UUID4;
        use nautilus_model::{
            events::{OrderAccepted, OrderEventAny, OrderSubmitted},
            identifiers::{ClientOrderId, StrategyId, TraderId},
            orders::{LimitOrder, OrderAny},
        };
        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let id = ClientOrderId::from("PRIOR");
        let venue = order_id(instrument, "20261201", "42").unwrap();
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, instrument, id, OrderSide::Buy, Quantity::from(1),
            Price::from("3100"), TimeInForce::Day, None, false, false, false,
            None, None, None, None, None, None, None, None, None, None, None,
            UUID4::new(), 0.into(),
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, instrument, id, account, UUID4::new(), 0.into(), 0.into(),
        ))).unwrap();
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, instrument, id, venue, account, UUID4::new(),
            0.into(), 0.into(), false,
        ))).unwrap();
        let mut cache = Cache::default();
        cache.add_order(order, None, Some(client), false).unwrap();
        cache.build_index();
        let empty = ExecutionMassStatus::new(client, account, ctp_venue(), 0.into(), None);
        assert!(ensure_cache_covered(&cache, &empty, "20261202", &MassScope::default()).is_ok());
        assert!(ensure_cache_covered(&cache, &empty, "20261201", &MassScope::default()).is_err());
        assert!(ensure_cache_covered(&cache, &empty, "20261130", &MassScope::default()).is_err());
        assert!(ensure_active_order_coverage(&cache, &empty, None, &MassScope::default()).is_err());
        assert_eq!(cache.order(&id).unwrap().status(), OrderStatus::Accepted);
    }

    #[test]
    fn known_venue_identity_is_restored_from_core_and_never_from_order_terms() {
        use nautilus_core::UUID4;
        use nautilus_model::{
            events::{OrderAccepted, OrderEventAny, OrderSubmitted},
            identifiers::{ClientOrderId, StrategyId, TraderId},
            orders::{LimitOrder, OrderAny},
        };

        let client = ClientId::from("CTP");
        let account = AccountId::from("CTP-TEST");
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let id = ClientOrderId::from("CORE-1");
        let venue = order_id(instrument, "20261210", "123").unwrap();
        let price = Price::from("3100");
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, instrument, id, OrderSide::Buy,
            Quantity::from(1), price, TimeInForce::Day,
            None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, None, UUID4::new(), 0.into(),
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, instrument, id, account, UUID4::new(), 0.into(), 0.into(),
        ))).unwrap();
        let unconfirmed = order.clone();
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, instrument, id, venue,
            account, UUID4::new(), 0.into(), 0.into(), false,
        ))).unwrap();
        let mut cache = Cache::default();
        cache.add_order(order, None, Some(client), false).unwrap();
        cache.build_index();

        let report = || OrderStatusReport::new(
            account, instrument, None, venue, Some(OrderSide::Buy),
            OrderType::Limit, TimeInForce::Day, OrderStatus::Accepted,
            Quantity::from(1), Quantity::from(0), 0.into(), 0.into(), 0.into(), None,
        ).with_price(price);

        let mut known = report();
        correlate_cached_order(&cache, client, &mut known).unwrap();
        assert_eq!(known.client_order_id, Some(id));

        let mut external = report();
        external.venue_order_id = order_id(instrument, "20261210", "124").unwrap();
        correlate_cached_order(&cache, client, &mut external).unwrap();
        assert_eq!(external.client_order_id, None);

        let mut foreign = report();
        foreign.account_id = AccountId::from("CTP-OTHER");
        assert!(correlate_cached_order(&cache, client, &mut foreign).is_err());
        assert!(correlate_cached_order(&cache, ClientId::from("OTHER"), &mut report()).is_err());

        let mut mismatch = report();
        mismatch.quantity = Quantity::from(2);
        assert!(correlate_cached_order(&cache, client, &mut mismatch).is_err());
        assert_eq!(mismatch.client_order_id, None);

        let mut unresolved_cache = Cache::default();
        unresolved_cache.add_order(unconfirmed, None, Some(client), false).unwrap();
        unresolved_cache.build_index();
        // A new session/process has the persisted Core submission, but
        // neither a native local selector nor a confirmed venue index.
        // The same account, contract and economic terms do not prove identity.
        assert!(correlate_cached_order(&unresolved_cache, client, &mut report()).is_err());
        let empty = ExecutionMassStatus::new(client, account, ctp_venue(), 0.into(), None);
        assert!(ensure_cache_covered(&unresolved_cache, &empty, "20261211", &MassScope::default()).is_err());
        let cmd = GenerateOrderStatusReport::new(UUID4::new(), 0.into(), Some(instrument),
            Some(id), None, None, None);
        assert!(resolve_query_identity(&unresolved_cache, client, account, &cmd).is_err());
        let pending = unresolved_cache.order(&id).unwrap();
        assert_eq!(pending.status(), OrderStatus::Submitted);
        assert!(pending.venue_order_id().is_none());
        assert_eq!(pending.filled_qty(), Quantity::from(0));
        let mut unrelated_account = report();
        unrelated_account.account_id = AccountId::from("CTP-OTHER");
        correlate_cached_order(&unresolved_cache, client, &mut unrelated_account).unwrap();
        assert_eq!(unrelated_account.client_order_id, None);
    }

    #[test]
    fn native_query_trade_coverage_requires_exact_real_fills() {
        let mut cache = Cache::default();
        let definition = crate::execution::commands::tests::contract();
        cache.add_instrument(definition.clone()).unwrap();
        let account = AccountId::from("CTP-TEST");
        let observed = event_time("20261201", "10:00:00").unwrap();
        let order = OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
            order_status: b'0' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), side: Some(CtpOrderSide::Buy),
            state: Some(OrderState::Filled), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 2, traded: 2, remaining: 0,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
            insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let trade = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1,
            price: Some(Decimal::from(3099)), date: "20261201".into(),
            time: "09:01:00".into(), trading_day: "20261201".into(),
        };
        let mut other = trade.clone();
        other.trade_id = "76".into();
        let validate = |rows| {
            let coverage = ExecutionCoverage::for_test("20261201".into(), vec![], vec![order.clone()],
                rows, crate::ctp_api::TraderSessionEvidence::for_test());
            validate_order_trade_coverage(&coverage, &cache, account, observed)
        };
        let reports = validate(vec![trade.clone(), other.clone()]).unwrap();
        assert_eq!(reports[0].avg_px, Some(Decimal::from(3099)));
        assert_eq!(reports[0].ts_last, event_time("20261201", "09:01:00").unwrap());
        assert!(validate(vec![trade.clone()]).is_err());
        assert!(validate(vec![trade.clone(), trade.clone()]).is_err());
        other.offset = Some(Offset::CloseToday);
        assert!(validate(vec![trade.clone(), other.clone()]).is_err());
        other.offset = Some(Offset::Open);
        other.price = Some(Decimal::from(3101));
        assert!(validate(vec![trade.clone(), other.clone()]).is_err());
        other.price = trade.price;
        other.system_id = "43".into();
        assert!(validate(vec![trade.clone(), other.clone()]).is_err());
        other.system_id = trade.system_id.clone();
        other.quantity = 2;
        assert!(validate(vec![trade, other]).is_err());
    }

    #[test]
    fn position_report_does_not_net_or_invent_venue_identity() {
        let definition = crate::execution::commands::tests::contract();
        let account = AccountId::from("CTP-TEST");
        let mut cache = Cache::default();
        cache.add_instrument(definition).unwrap();
        let row = |side, quantity| PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(side), bucket: Some(PositionBucket::Today), speculative: true,
            quantity, today: quantity, long_frozen: 0, short_frozen: 0,
            trading_day: "20261201".into(),
        };
        let long = row(CtpPositionSide::Long, 3);
        let short = row(CtpPositionSide::Short, 2);
        let project = |rows: &[PositionSnapshot]| independent_position_reports(
            rows, "20261201", 1.into(), &cache, account, PositionReportScope::Query(None));
        let reports = project(std::slice::from_ref(&long)).unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].quantity, Quantity::from(3));
        assert_eq!(reports[0].position_side, PositionSide::Long);
        assert!(reports[0].venue_position_id.is_none() && reports[0].avg_px_open.is_none());
        let native_positions = [long.clone(), short];
        let both = project(&native_positions).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!((both[0].position_side, both[0].quantity), (PositionSide::Long, Quantity::from(3)));
        assert_eq!((both[1].position_side, both[1].quantity), (PositionSide::Short, Quantity::from(2)));
        assert!(both.iter().all(|report| report.venue_position_id.is_none() && report.avg_px_open.is_none()));
        let error = compose_mass_rows("20261201", &[], &[], &native_positions,
            1.into(), &cache, ClientId::from("CTP"), account, ctp_venue(), 1.into(),
            &CancelTimes::new(), None, None, &MassScope::default()).unwrap_err();
        assert!(error.to_string().contains("cannot be reconciled at startup without venue position identity"));
        assert!(project(&[long.clone(), long]).is_err());
        let mut mass = ExecutionMassStatus::new(ClientId::from("CTP"), account, ctp_venue(), 1.into(), None);
        mass.add_position_reports(reports);
        assert!(ensure_cache_covered(&Cache::default(), &mass, "20261202", &MassScope::default()).is_err());
    }

    #[test]
    fn independent_position_projection_does_not_require_history_or_freeze_consistency() {
        let definition = crate::execution::commands::tests::contract();
        let id = definition.id();
        let account = AccountId::from("CTP-TEST");
        let mut cache = Cache::default();
        cache.add_instrument(definition).unwrap();
        let row = |side, bucket, quantity| PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(side), bucket: Some(bucket), speculative: true,
            quantity, today: if bucket == PositionBucket::Today { quantity } else { 0 },
            long_frozen: 0, short_frozen: 1, trading_day: "20261201".into(),
        };
        let long = row(CtpPositionSide::Long, PositionBucket::Today, 2);
        let old = row(CtpPositionSide::Long, PositionBucket::Yesterday, 3);
        let project = |rows: &[PositionSnapshot]| independent_position_reports(
            rows, "20261201", 1.into(), &cache, account, PositionReportScope::Query(Some(id)));
        let reports = project(&[long.clone(), old.clone()]).unwrap();
        assert_eq!(reports[0].quantity, Quantity::from(5));
        assert_eq!(reports[0].position_side, PositionSide::Long);
        assert!(reports[0].venue_position_id.is_none());
        let zero = row(CtpPositionSide::Long, PositionBucket::Today, 0);
        let explicit_long = project(std::slice::from_ref(&zero)).unwrap();
        assert_eq!(explicit_long.len(), 1);
        assert_eq!((explicit_long[0].position_side, explicit_long[0].quantity),
            (PositionSide::Long, Quantity::from(0)));
        let zero_short = row(CtpPositionSide::Short, PositionBucket::Today, 0);
        let both_zero = [zero, zero_short.clone()];
        let flat = project(&both_zero).unwrap();
        assert_eq!(flat.iter().map(|row| (row.position_side, row.quantity)).collect::<Vec<_>>(),
            vec![(PositionSide::Long, Quantity::from(0)), (PositionSide::Short, Quantity::from(0))]);
        let startup = independent_position_reports(&both_zero, "20261201", 1.into(), &cache, account,
            PositionReportScope::Startup).unwrap();
        assert_eq!(startup.len(), 1);
        assert_eq!((startup[0].position_side, startup[0].quantity), (PositionSide::Flat, Quantity::from(0)));
        let one_sided = project(&[long.clone(), zero_short]).unwrap();
        assert_eq!(one_sided.iter().map(|row| (row.position_side, row.quantity)).collect::<Vec<_>>(),
            vec![(PositionSide::Long, Quantity::from(2)), (PositionSide::Short, Quantity::from(0))]);
        assert!(project(&[]).unwrap().is_empty());
        assert!(project(&[long.clone(), long.clone()]).is_err());
        let short = row(CtpPositionSide::Short, PositionBucket::Today, 1);
        let both = project(&[long, old, short]).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!((both[0].position_side, both[0].quantity), (PositionSide::Long, Quantity::from(5)));
        assert_eq!((both[1].position_side, both[1].quantity), (PositionSide::Short, Quantity::from(1)));
    }

    #[test]
    fn position_totals_are_never_added_to_their_today_component() {
        use crate::common::parse::{CtpInstrument, parse_future};
        for (exchange, raw, product) in [
            (CtpExchange::Ine, "sc2701", "sc"), (CtpExchange::Dce, "jd2701", "jd"),
            (CtpExchange::Czce, "SR701", "SR"), (CtpExchange::Cffex, "IF2701", "IF"),
            (CtpExchange::Gfex, "si2701", "si"),
        ] {
            let definition = parse_future(CtpInstrument {
                instrument_id: raw, exchange_id: exchange.as_str(), product_id: product, product_class: "1",
                delivery_year: 2027, delivery_month: 1, open_date: "20260102", expire_date: "20270115",
                volume_multiple: 10, price_tick: Decimal::ONE,
            }, 1.into(), 1.into()).unwrap();
            let id = definition.id;
            let mut cache = Cache::default();
            cache.add_instrument(definition.into()).unwrap();
            let project = |rows: &[PositionSnapshot]| independent_position_reports(
                rows, "20261201", 1.into(), &cache, AccountId::from("CTP-TEST"), PositionReportScope::Query(Some(id)));
            let mut row = PositionSnapshot {
                exchange: Ok(exchange), instrument: raw.into(), side: Some(CtpPositionSide::Long),
                bucket: Some(PositionBucket::Today), speculative: true, quantity: 5, today: 2,
                long_frozen: 0, short_frozen: 0, trading_day: "20261201".into(),
            };
            let old = PositionSnapshot { bucket: Some(PositionBucket::Yesterday), quantity: 3, today: 0, ..row.clone() };
            if exchange == CtpExchange::Ine {
                assert!(project(&[row.clone()]).is_err());
                row.quantity = 2;
                assert_eq!(project(&[row.clone(), old]).unwrap()[0].quantity, Quantity::from(5));
            } else {
                let report = project(&[row.clone()]).unwrap();
                assert_eq!(report[0].instrument_id, id);
                assert_eq!(report[0].quantity, Quantity::from(5));
                assert!(project(&[row.clone(), old]).is_err());
            }
            row.today = 6;
            assert!(project(&[row]).is_err());
        }
    }

    #[test]
    fn historical_fee_is_original_and_unknown_never_becomes_zero() {
        use nautilus_core::UUID4;
        use nautilus_model::{identifiers::{ClientOrderId, StrategyId, TraderId}, types::Money};
        let definition = crate::execution::commands::tests::contract();
        let instrument = definition.id();
        let account = AccountId::from("CTP-TEST");
        let client = ClientOrderId::from("O-OPEN");
        let venue = order_id(instrument, "20261201", "42").unwrap();
        let id = TradeId::new_checked(format!("{instrument}:20261201:75")).unwrap();
        let at = event_time("20261130", "21:01:00").unwrap();
        let row = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1,
            price: Some(Decimal::from(3100)), date: "20261130".into(),
            time: "21:01:00".into(), trading_day: "20261201".into(),
        };
        let trade = ValidatedTrade { row: &row, instrument, venue, id, price: Price::from("3100"), at };
        let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), "20261201".into())]
            .into_iter().collect();
        let mut prior = OrderFilled::new(TraderId::from("TESTER-001"), StrategyId::from("CTP-001"),
            instrument, client, venue, account, id, OrderSide::Buy, OrderType::Limit,
            Quantity::from(1), trade.price, Currency::CNY(), LiquiditySide::NoLiquiditySide,
            UUID4::new(), at, at, false, None, None, Some(info));
        assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
        prior.commission = Some(Money::from("2 CNY"));
        let report = covered_fill_report(&trade, &prior, account, client, at).unwrap();
        assert_eq!(report.commission, Money::from("2 CNY"));
        assert!(report.venue_position_id.is_none());
        prior.info = None;
        assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
        prior.reconciliation = true;
        assert_eq!(covered_fill_report(&trade, &prior, account, client, at).unwrap().commission, report.commission);
        prior.last_qty = Quantity::from(2);
        assert!(covered_fill_report(&trade, &prior, account, client, at).is_err());
    }

    #[test]
    fn complete_native_batch_projects_original_core_history_without_economic_reconstruction() {
        use nautilus_core::UUID4;
        use nautilus_model::{
            enums::OmsType,
            events::{OrderAccepted, OrderSubmitted},
            identifiers::{ClientOrderId, PositionId, StrategyId, TraderId},
            orders::{LimitOrder, OrderAny},
            position::Position,
            types::Money,
        };
        use crate::ctp_api::{CtpPositionSide, PositionBucket, PositionSnapshot, TraderSessionEvidence};
        let instrument = crate::execution::commands::tests::contract();
        let id = instrument.id();
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        let trader = TraderId::from("TESTER-001");
        let strategy = StrategyId::from("CTP-001");
        let client_order = ClientOrderId::from("O-OPEN");
        let venue = order_id(id, "20261201", "42").unwrap();
        let trade_id = TradeId::new_checked(format!("{id}:20261201:75")).unwrap();
        let at = event_time("20261201", "09:01:00").unwrap();
        let accepted = event_time("20261201", "09:00:00").unwrap();
        let px = Price::from("3100");
        let position_id = PositionId::from("P-1");
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, id, client_order, OrderSide::Buy,
            Quantity::from(1), px, TimeInForce::Day,
            None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, None, UUID4::new(), accepted,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, id, client_order, account, UUID4::new(), accepted, accepted,
        ))).unwrap();
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, id, client_order, venue, account, UUID4::new(),
            accepted, accepted, false,
        ))).unwrap();
        let info = [("ctp.offset".into(), "Open".into()), ("ctp.trading_day".into(), "20261201".into())]
            .into_iter().collect();
        let mut pending = Cache::default();
        pending.add_instrument(instrument.clone()).unwrap();
        pending.add_order(order.clone(), None, Some(client), false).unwrap();
        pending.build_index();
        let fill = OrderFilled::new(trader, strategy, id, client_order, venue,
            account, trade_id, OrderSide::Buy, OrderType::Limit, Quantity::from(1), px,
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(), at, at, false,
            Some(position_id), Some(Money::from("2 CNY")), Some(info));
        order.apply(OrderEventAny::Filled(fill.clone())).unwrap();
        let position = Position::new(&instrument, fill);
        let mut cache = Cache::default();
        cache.add_instrument(instrument).unwrap();
        cache.add_order(order, Some(position_id), Some(client), false).unwrap();
        cache.add_position_without_order(&position, OmsType::Hedging).unwrap();
        cache.build_index();
        let native_order = OrderSnapshot {
            local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "101".into() },
            order_status: b'0' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), side: Some(CtpOrderSide::Buy),
            state: Some(OrderState::Filled), offset: Some(Offset::Open),
            is_speculative_limit_day: true, quantity: 1, traded: 1, remaining: 0,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
            insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let trade = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 1,
            price: Some(Decimal::from(3100)), date: "20261201".into(),
            time: "09:01:00".into(), trading_day: "20261201".into(),
        };
        let mut coverage = ExecutionCoverage::for_test("20261201".into(), vec![PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), side: Some(CtpPositionSide::Long),
            bucket: Some(PositionBucket::Today), speculative: true, quantity: 1, today: 1,
            long_frozen: 0, short_frozen: 0, trading_day: "20261201".into(),
        }], vec![native_order], vec![trade], TraderSessionEvidence::for_test());
        // Missing freeze/order agreement cannot prevent a valid standard
        // position report, and lot history is not a required input.
        coverage.positions[0].short_frozen = 1;
        assert!(super::super::inventory::project_close_constraints(&coverage, &cache).is_err());
        assert!(project_mass_status(&coverage, &cache, client, account, ctp_venue(), None, &MassScope::default()).is_ok());
        coverage.positions[0].short_frozen = 0;
        assert!(super::super::inventory::project_close_constraints(&coverage, &cache).is_ok());
        let observed = get_atomic_clock_realtime().get_time_ns();
        let query = |instrument, venue| FillScope::Query { instrument, venue, window: None };
        let rate = CommissionRateObservations::for_fee_test(accepted.as_u64());
        let late = CommissionRateObservations::for_fee_test(at.as_u64() + 1);
        // Mixed startup: both previously booked and external history
        // use one report owner. Both fees retain their original evidence.
        {
            let mut external_order = coverage.orders[0].order().clone();
            external_order.local.order_ref = "102".into();
            external_order.system_id = "43".into();
            let mut external_trade = coverage.trades[0].trade().clone();
            external_trade.order_ref = "102".into();
            external_trade.system_id = "43".into();
            external_trade.trade_id = "76".into();
            let external_venue = order_id(id, "20261201", "43").unwrap();
            let external_id = super::super::native_facts::trade_id(id, "20261201", "76").unwrap();
            let mut positions = coverage.positions.clone();
            positions[0].quantity = 2;
            positions[0].today = 2;
            let session_evidence = TraderSessionEvidence::for_test();
            let mixed = ExecutionCoverage::for_test("20261201".into(), positions,
                vec![coverage.orders[0].order().clone(), external_order],
                vec![coverage.trades[0].trade().clone(), external_trade.clone()], session_evidence.clone());
            assert!(project_mass_status(&mixed, &cache, client, account, ctp_venue(), None, &MassScope::default()).is_err());
            assert!(project_mass_status(&mixed, &cache, client, account, ctp_venue(), Some(&late), &MassScope::default()).is_err());
            let mass = project_mass_status(&mixed, &cache, client, account, ctp_venue(), Some(&rate), &MassScope::default()).unwrap();
            assert!(!super::super::commands::validate_recovered_commands(&mixed, &cache, &mass,
                trader, client, account, &[CtpExchange::Shfe]).unwrap());
            let routes = super::super::routing::ExecutionRoutes::default();
            routes.activate(1, &std::sync::atomic::AtomicU64::new(1), &session_evidence, &cache, &mass,
                &mixed.orders, &mixed.trades, false).unwrap();
            assert_eq!(routes.query_commission(1, account, external_id, external_venue, &external_trade).unwrap(),
                Some(Money::from_decimal_exact(Decimal::new(31062, 4), Currency::CNY()).unwrap()));
            assert_eq!(routes.query_commission(1, account, trade_id, venue, mixed.trades[0].trade()).unwrap(),
                Some(Money::from("2 CNY")));
            assert_eq!(routes.resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe),
                "20261201", "42").unwrap(), (id, venue, Some(super::super::routing::OrderRoute::Report)));
            assert_eq!(routes.resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe),
                "20261201", "43").unwrap(), (id, external_venue, Some(super::super::routing::OrderRoute::Report)));
            assert_eq!(routes.resolve_native_order(1, "rb2701", &Ok(CtpExchange::Shfe),
                "20261201", "44").unwrap(), (id, order_id(id, "20261201", "44").unwrap(), None));
            assert!(routes.resolve_native_order(2, "rb2701", &Ok(CtpExchange::Shfe),
                "20261201", "42").is_err());
            assert!(routes.resolve_native_order(1, "unregistered", &Ok(CtpExchange::Shfe),
                "20261201", "42").is_err());
            let replay = crate::ctp_api::TraderPrivateEvent::Trade(at, std::sync::Arc::new(mixed.trades[0].clone()));
            assert!(routes.is_covered_replay(1, &replay).unwrap());
            let replay = crate::ctp_api::TraderPrivateEvent::Order(at, std::sync::Arc::new(mixed.orders[0].clone()));
            assert!(routes.is_covered_replay(1, &replay).unwrap());
            let mut changed = mixed.trades[0].trade().clone();
            changed.quantity = 2;
            let conflict = crate::ctp_api::TraderPrivateEvent::Trade(at, std::sync::Arc::new(
                InvestorRow::trade_for_test(changed, "test", "investor")));
            assert!(!routes.is_covered_replay(1, &conflict).unwrap());
            assert_eq!(cache.order(&client_order).unwrap().commissions().get(&Currency::CNY()), Some(&Money::from("2 CNY")));
            assert!(cache.client_order_id(&external_venue).is_none());
        }
        let scoped_fees = |orders: &Cache, rates: &CommissionRateObservations| independent_fill_reports(
            &coverage.trades, "20261201", observed, orders, client, account, Some(rates), None,
            query(Some(id), Some(venue)));
        assert_eq!(scoped_fees(&pending, &rate).unwrap()[0].commission.as_decimal(), Decimal::new(31062, 4));
        assert!(scoped_fees(&pending, &late).is_err());
        assert_eq!(scoped_fees(&cache, &rate).unwrap()[0].commission, Money::from("2 CNY"));
        assert_eq!(scoped_fees(&cache, &late).unwrap()[0].commission, Money::from("2 CNY"));
        let independent = independent_fill_reports(&coverage.trades, "20261201", observed,
            &cache, client, account, None, None, query(Some(id), Some(venue))).unwrap();
        let windowed = |start, end| independent_fill_reports(&coverage.trades, "20261201", observed,
            &cache, client, account, None, None, FillScope::Query {
                instrument: Some(id), venue: None, window: Some(start..=end),
            }).unwrap();
        assert_eq!(windowed(at, at)[0].commission, Money::from("2 CNY"));
        assert!(windowed(accepted, accepted).is_empty());
        assert_eq!(independent.len(), 1);
        assert_eq!(independent[0].commission, Money::from("2 CNY"));
        let mut mixed = coverage.trades.clone();
        let mut unrelated = mixed[0].trade().clone();
        unrelated.instrument = "rb2705".into();
        mixed.insert(0, InvestorRow::trade_for_test(unrelated, "test", "investor"));
        let scoped = independent_fill_reports(&mixed, "20261201", observed,
            &cache, client, account, None, None, query(None, Some(venue))).unwrap();
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].trade_id, trade_id);
        assert_eq!(scoped[0].commission, Money::from("2 CNY"));
        assert!(independent_fill_reports(&mixed, "20261201", observed,
            &cache, client, account, None, None, query(None, None)).is_err());
        assert!(independent_fill_reports(&mixed, "20261201", observed,
            &cache, client, account, None, None, query(Some("rb2705-XSGE.CTP".parse().unwrap()), Some(venue))).is_err());
        assert!(independent_fill_reports(&[], "20261201", observed,
            &cache, client, account, None, None, query(Some(id), Some(venue))).is_err());

        // Identity is proven, but the queried cumulative state differs from
        // Core's already filled order. This is a report, not a matching gate.
        let mut differing = coverage.orders.clone();
        differing[0].state = Some(OrderState::Resting);
        differing[0].order_status = b'3' as i8;
        differing[0].traded = 0;
        differing[0].remaining = 1;
        let reports = independent_order_reports(&differing, "20261201", observed,
            &cache, client, account, Some(id), false, &CancelTimes::new()).unwrap();
        assert_eq!(reports[0].client_order_id, Some(client_order));
        assert_eq!(reports[0].order_status, OrderStatus::Accepted);
        assert_eq!(reports[0].filled_qty, Quantity::from(0));
        for submit_status in *b"15" {
            differing[0].state = None;
            differing[0].order_submit_status = submit_status as i8;
            let reports = independent_order_reports(&differing, "20261201", observed,
                &cache, client, account, Some(id), true, &CancelTimes::new()).unwrap();
            assert_eq!(reports[0].order_status, OrderStatus::Accepted);
            assert_eq!(reports[0].client_order_id, Some(client_order));
            assert_eq!(differing[0].state, None, "report does not imply native command eligibility");
        }
        differing[0].order_status = b'5' as i8;
        differing[0].order_submit_status = b'4' as i8;
        differing[0].system_id.clear();
        // Construct an actual empty original selector as well as empty normalized ID.
        differing[0] = InvestorRow::order_for_test(differing[0].order().clone(),
            "test", "investor", "funds", "");
        assert!(independent_order_reports(&differing, "20261201", observed,
            &cache, client, account, Some(id), true, &CancelTimes::new()).unwrap().is_empty());
        assert!(independent_order_reports(&differing, "20261201", observed,
            &cache, client, account, Some(id), false, &CancelTimes::new()).is_err());
        differing[0].traded = 1;
        assert!(independent_order_reports(&differing, "20261201", observed,
            &cache, client, account, Some(id), true, &CancelTimes::new()).is_err());

        let batch = |rows| ReportBatch { rates: None, bound_at: UnixNanos::default(), trading_day: "20261201".into(), observed, rows };
        let mass = compose_read_only_mass(
            &batch(ReportRows::Orders(coverage.orders.clone())),
            &batch(ReportRows::Trades(coverage.trades.clone())),
            &batch(ReportRows::Positions(coverage.positions.clone())),
            &cache, client, account, ctp_venue(), observed, &CancelTimes::new(), None, &MassScope::default(),
        ).unwrap();
        // Retain raw sources for the later forward-status case, not a
        // second runtime state. The legacy fixture remains separately tested.
        let mut native_orders = coverage.orders.clone();
        let native_trades = coverage.trades.clone();
        let native_positions = coverage.positions.clone();
        assert!(build_mass_status(coverage, &cache, client, account, ctp_venue()).is_ok());
        assert_eq!(mass.order_reports()[&venue].client_order_id, Some(client_order));
        let fills = mass.fill_reports();
        assert_eq!(fills[&venue].len(), 1);
        assert_eq!(fills[&venue][0].commission, Money::from("2 CNY"));
        assert_eq!(fills[&venue][0].trade_id, trade_id);
        assert!(fills[&venue][0].venue_position_id.is_none());
        let positions = mass.position_reports();
        assert_eq!(positions[&id].len(), 1);
        assert_eq!(positions[&id][0].quantity, Quantity::from(1));
        assert!(positions[&id][0].venue_position_id.is_none());
        assert_eq!(cache.order(&client_order).unwrap().filled_qty(), Quantity::from(1));
        assert_eq!(cache.position(&position_id).unwrap().quantity, Quantity::from(1));
        let absent = ExecutionCoverage::for_test("20261201".into(), vec![], vec![], vec![], TraderSessionEvidence::for_test());
        assert!(build_mass_status(absent, &cache, client, account, ctp_venue()).is_err());

        // Feed the adapter's actual reports into the locked Core consumer.
        // The cache is the recovered starting state, not a second ledger.
        // No SDK session is required to consume a collected mass snapshot.
        use std::{cell::RefCell, rc::Rc};
        use nautilus_common::clock::VirtualClock;
        use nautilus_execution::engine::ExecutionEngine;
        use nautilus_live::execution::manager::{ExecutionManager, ExecutionManagerConfig};
        use crate::config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig};
        use super::super::{CtpExecutionClient, CtpExecutionClientConfig, CacheView};

        let cache = Rc::new(RefCell::new(cache));
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let adapter = CtpExecutionClient::new(
            trader, client, CacheView::new(cache.clone()),
            CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig {
                        library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".into()],
                        production_mode: false,
                    },
                    credentials: CtpCredentials {
                        broker_id: "test".into(), user_id: "test".into(), password: "test".into(),
                    },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Shfe],
                account_id: account,
                investor_id: "investor".into(),
                native_account_id: "funds".into(),
                connect_timeout: std::time::Duration::from_secs(1),
                rate_instruments: Vec::new(),
                account_refresh_interval: None,
            },
        ).unwrap();
        let engine = RefCell::new(ExecutionEngine::new(clock.clone(), cache.clone(), None));
        engine.borrow_mut().register_client(Box::new(adapter)).unwrap();
        let mut manager = ExecutionManager::new(clock, cache.clone(), ExecutionManagerConfig::default()).unwrap();
        let before = {
            let cache = cache.borrow();
            let order = cache.order(&client_order).unwrap();
            let position = cache.position(&position_id).unwrap();
            (order.events().len(), position.events.clone(), position.realized_pnl)
        };
        for _ in 0..2 {
            let result = manager.reconcile_execution_mass_status(&mass, &engine);
            assert!(result.events.is_empty(), "already covered history must not emit another order event");
            assert!(result.external_orders.is_empty(), "known history must not create external orders");
            assert!(result.unresolved_positions.is_empty(), "matching gross position must reconcile");
            let cache = cache.borrow();
            let order = cache.order(&client_order).unwrap();
            let position = cache.position(&position_id).unwrap();
            assert_eq!(order.status(), OrderStatus::Filled);
            assert_eq!(order.filled_qty(), Quantity::from(1));
            assert_eq!(order.trade_ids().len(), 1);
            assert_eq!(order.commissions().get(&Currency::CNY()), Some(&Money::from("2 CNY")));
            assert_eq!(order.events().len(), before.0);
            assert_eq!(position.quantity, Quantity::from(1));
            assert_eq!(position.events, before.1);
            assert_eq!(position.realized_pnl, before.2);
            assert_eq!(cache.orders_refs(None, None, None, Some(&account), None).len(), 1);
            assert_eq!(cache.positions_open_refs(None, None, None, Some(&account), None).len(), 1);
        }

        // A valid forward status difference is not a pre-matching error.
        // Preserve all existing economic facts and add an accepted order
        // whose actual native status is now canceled without executions.
        let cancel_id = ClientOrderId::from("O-CANCEL-REPORT");
        let cancel_venue = order_id(id, "20261201", "43").unwrap();
        let mut order = OrderAny::Limit(LimitOrder::new(
            trader, strategy, id, cancel_id, OrderSide::Buy,
            Quantity::from(1), px, TimeInForce::Day,
            None, false, false, false, None, None, None, None, None,
            None, None, None, None, None, None, UUID4::new(), accepted,
        ));
        order.apply(OrderEventAny::Submitted(OrderSubmitted::new(
            trader, strategy, id, cancel_id, account, UUID4::new(), accepted, accepted,
        ))).unwrap();
        order.apply(OrderEventAny::Accepted(OrderAccepted::new(
            trader, strategy, id, cancel_id, cancel_venue, account, UUID4::new(),
            accepted, accepted, false,
        ))).unwrap();
        {
            let mut cache = cache.borrow_mut();
            cache.add_order(order, None, Some(client), false).unwrap();
            cache.build_index();
        }
        let mut canceled = native_orders[0].clone();
        canceled.local.order_ref = "102".into();
        canceled.system_id = "43".into();
        canceled.state = Some(OrderState::Canceled);
        canceled.order_status = b'5' as i8;
        canceled.traded = 0;
        canceled.remaining = 1;
        canceled.cancel_time = "09:01:00".into();
        native_orders.push(canceled);
        let changed = {
            let cache = cache.borrow();
            let mut isolated = ExecutionCoverage::for_test("20261201".into(),
                vec![], vec![], vec![], TraderSessionEvidence::for_test());
            isolated.orders = native_orders.clone();
            isolated.trades = native_trades.clone();
            isolated.positions = native_positions.clone();
            let isolated_mass = project_mass_status(&isolated, &cache, client, account, ctp_venue(), None, &MassScope::default()).unwrap();
            let public_mass = compose_read_only_mass(
                &batch(ReportRows::Orders(native_orders)),
                &batch(ReportRows::Trades(native_trades)),
                &batch(ReportRows::Positions(native_positions)),
                &cache, client, account, ctp_venue(), observed, &CancelTimes::new(), None, &MassScope::default(),
            ).unwrap();
            // Different collection timestamps are expected; the native
            // economic facts and forward status must agree.
            let public = &public_mass.order_reports()[&cancel_venue];
            let candidate = &isolated_mass.order_reports()[&cancel_venue];
            assert_eq!(candidate.client_order_id, public.client_order_id);
            assert_eq!(candidate.order_status, public.order_status);
            assert_eq!(candidate.filled_qty, public.filled_qty);
            assert_eq!(candidate.ts_last, public.ts_last);
            public_mass
        };
        assert_eq!(changed.order_reports()[&cancel_venue].client_order_id, Some(cancel_id));
        assert_eq!(changed.order_reports()[&cancel_venue].order_status, OrderStatus::Canceled);
        let result = manager.reconcile_execution_mass_status(&changed, &engine);
        assert!(result.unresolved_positions.is_empty());
        let cache = cache.borrow();
        assert_eq!(cache.order(&cancel_id).unwrap().status(), OrderStatus::Canceled);
        assert_eq!(cache.order(&cancel_id).unwrap().filled_qty(), Quantity::from(0));
        assert_eq!(cache.position(&position_id).unwrap().quantity, Quantity::from(1));
    }

    #[test]
    fn stale_native_coverage_is_rejected() {
        use crate::ctp_api::TraderSessionEvidence;
        let cache = Cache::default();
        let account = AccountId::from("CTP-TEST");
        let client = ClientId::from("CTP");
        let session_evidence = TraderSessionEvidence::for_test();
        let coverage = ExecutionCoverage::for_test("20261201".into(), vec![], vec![], vec![], session_evidence.clone());
        session_evidence.invalidate_for_test();
        assert!(build_mass_status(coverage, &cache, client, account, Venue::from("CTP")).is_err());
    }
}
