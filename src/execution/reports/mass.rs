//! Composition and cross-source coverage of a standard mass report.

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::{
    enums::{OmsType, OrderSide, OrderStatus, PositionSide},
    events::OrderEventAny,
    identifiers::{AccountId, ClientId, InstrumentId, Venue, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, OrderStatusReport},
};
use rust_decimal::Decimal;
use std::collections::{HashMap, HashSet};

use super::{
    CancelTimes, ReportContext,
    fills::{FillScope, independent_fill_reports},
    orders::{check_cached_market_depth, correlate_cached_order, order_report_for_venue, venue_scope_identity},
    positions::{PositionReportScope, independent_position_reports},
};
use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange, ctp_venue, split_future_id},
    ctp_api::{
        CommissionRateObservations, ExecutionCoverage, InvestorRow, Offset, OrderSnapshot,
        PositionSnapshot, ReportBatch, ReportRows, TradeSnapshot,
    },
    execution::{
        native_facts::{
            contract, order_id, resolve_instrument, trading_date, valid_native_id, validated_trade,
        },
        routing::ExecutionRoutes,
    },
};

/// LiveNode's reconciliation scope, resolved using the same cached
/// definitions as report projection. An empty ID list means account-wide.
#[derive(Default)]
pub(in crate::execution) struct MassScope<'a> {
    instruments: &'a [InstrumentId],
    native: HashSet<(CtpExchange, &'a str)>,
}

impl<'a> MassScope<'a> {
    pub(in crate::execution) fn new(
        cache: &'a Cache,
        instruments: &'a [InstrumentId],
    ) -> Result<Self> {
        let mut native = HashSet::new();
        for id in instruments.iter().filter(|id| id.venue == ctp_venue()) {
            let InstrumentAny::FuturesContract(future) = contract(cache, *id)? else {
                unreachable!("contract returns a futures definition");
            };
            native.insert((split_future_id(id)?.1, future.raw_symbol.as_str()));
        }
        Ok(Self {
            instruments,
            native,
        })
    }

    pub(in crate::execution) fn includes(&self, id: InstrumentId) -> bool {
        self.instruments.is_empty() || self.instruments.contains(&id)
    }

    pub(in crate::execution) fn retain_rows(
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

    pub(in crate::execution) fn includes_native(
        &self,
        exchange: &Result<CtpExchange, UnknownCtpExchange>,
        symbol: &str,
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
pub(in crate::execution) fn project_mass_status(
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
        MassEvidence {
            day: &coverage.login_trading_day,
            native_orders: &coverage.orders,
            native_trades: &coverage.trades,
            native_positions: &coverage.positions,
            observed: get_atomic_clock_realtime().get_time_ns(),
            rates,
        },
        ReportContext {
            cache,
            client: client_id,
            account,
        },
        venue,
        coverage.collected_from,
        &CancelTimes::new(),
        None,
        scope,
    )?;
    coverage.ensure_current()?;
    Ok(report)
}

/// The three native query responses forming one read-only mass snapshot.
pub(in crate::execution) struct MassBatches<'a> {
    pub(in crate::execution) orders: &'a ReportBatch,
    pub(in crate::execution) trades: &'a ReportBatch,
    pub(in crate::execution) positions: &'a ReportBatch,
}

/// Public read-only mass composition from three independent native queries.
/// No position detail, physical inventory, or dispatch baseline is used.
pub(in crate::execution) fn compose_read_only_mass(
    MassBatches {
        orders: order_batch,
        trades: trade_batch,
        positions: position_batch,
    }: MassBatches<'_>,
    context: ReportContext<'_>,
    venue: Venue,
    observed_from: UnixNanos,
    cancellations: &CancelTimes,
    routes: Option<(&ExecutionRoutes, u64)>,
    scope: &MassScope<'_>,
) -> Result<ExecutionMassStatus> {
    let day = order_batch.trading_day.as_str();
    ensure!(
        trade_batch.trading_day == day && position_batch.trading_day == day,
        "CTP mass report sources span trading days"
    );
    let observed = order_batch
        .observed
        .max(trade_batch.observed)
        .max(position_batch.observed);
    let ReportRows::Orders(native_orders) = &order_batch.rows else {
        anyhow::bail!("CTP unexpected mass order response");
    };
    let ReportRows::Trades(native_trades) = &trade_batch.rows else {
        anyhow::bail!("CTP unexpected mass trade response");
    };
    let ReportRows::Positions(native_positions) = &position_batch.rows else {
        anyhow::bail!("CTP unexpected mass position response");
    };
    compose_mass_rows(
        MassEvidence {
            day,
            native_orders,
            native_trades,
            native_positions,
            observed,
            rates: trade_batch.rates.as_deref(),
        },
        context,
        venue,
        observed_from,
        cancellations,
        routes,
        scope,
    )
}

/// Native evidence for one mass projection. Fee observations come from the
/// coverage used by the caller, never from today's unrelated query.
pub(super) struct MassEvidence<'a> {
    pub(super) day: &'a str,
    pub(super) native_orders: &'a [InvestorRow<OrderSnapshot>],
    pub(super) native_trades: &'a [InvestorRow<TradeSnapshot>],
    pub(super) native_positions: &'a [PositionSnapshot],
    pub(super) observed: UnixNanos,
    pub(super) rates: Option<&'a CommissionRateObservations>,
}

pub(super) fn compose_mass_rows(
    MassEvidence {
        day,
        native_orders,
        native_trades,
        native_positions,
        observed,
        rates,
    }: MassEvidence<'_>,
    ReportContext {
        cache,
        client,
        account,
    }: ReportContext<'_>,
    venue: Venue,
    observed_from: UnixNanos,
    cancellations: &CancelTimes,
    routes: Option<(&ExecutionRoutes, u64)>,
    scope: &MassScope<'_>,
) -> Result<ExecutionMassStatus> {
    ensure!(
        venue == ctp_venue() && account.get_issuer() == venue,
        "CTP mass status must use the provider account identity"
    );
    trading_date(day)?;
    ensure!(
        native_orders.iter().all(|r| r.trading_day == day)
            && native_trades.iter().all(|r| r.trading_day == day),
        "CTP mass rows outside login trading day"
    );

    // At the composition boundary (not granular reports), validate the
    // actual cross-source identity and quantity evidence, and derive avg_px
    // and last-fill timestamps only from real native trades.
    let mut orders = validate_order_trade_rows(
        native_orders,
        native_trades,
        cache,
        account,
        observed,
        cancellations,
    )?;
    let mut canceled_fill_deltas = HashMap::new();
    let mut native_offsets = HashMap::with_capacity(orders.len());
    for (report, row) in orders.iter_mut().zip(native_orders) {
        let offset = row.offset.context("Missing mass order native offset")?;
        native_offsets.insert(report.venue_order_id, offset);
        correlate_cached_order(cache, client, report, offset)?;
        if let Some(id) = report.client_order_id {
            let order = cache.order(&id).context("Missing confirmed CTP order")?;
            // Core can apply late fills while preserving an unfilled
            // cancellation. Admit only the increase proven by this snapshot.
            let recovers_canceled = order.status() == OrderStatus::Canceled
                && matches!(
                    report.order_status,
                    OrderStatus::Canceled | OrderStatus::Filled
                )
                && report.filled_qty > order.filled_qty();
            if recovers_canceled {
                let missing = report.filled_qty.as_decimal() - order.filled_qty().as_decimal();
                canceled_fill_deltas.insert(report.venue_order_id, missing);
            } else {
                ensure!(
                    !order.is_closed() || order.status() == report.order_status,
                    "CTP conflicting terminal Core order requires separate evidence"
                );
            }
        } else {
            // Status-only external orders have no economic position effect.
            // The fill consumer separately proves any new close attribution.
            ensure!(
                (report.filled_qty.is_zero()
                    && matches!(report.order_status, OrderStatus::Accepted | OrderStatus::Canceled))
                    || (rates.is_some() && !report.filled_qty.is_zero()),
                "CTP external economic order recovery is not covered"
            );
        }
    }
    let fills = independent_fill_reports(
        native_trades,
        day,
        observed,
        ReportContext {
            cache,
            client,
            account,
        },
        rates,
        routes,
        FillScope::ValidatedMass {
            canceled_fill_deltas: &canceled_fill_deltas,
            orders: &orders,
        },
    )?;
    // Missing previously booked same-day fills also cannot certify complete
    // current-day evidence. This is not a status equality check.
    let reported_fills: HashSet<_> = fills
        .iter()
        .map(|f| (f.venue_order_id, f.trade_id))
        .collect();
    for order in cache.orders_refs(Some(&venue), None, None, Some(&account), None) {
        if !scope.includes(order.instrument_id()) {
            continue;
        }
        for event in order.events() {
            if let OrderEventAny::Filled(fill) = event {
                let mut fields = fill.venue_order_id.as_str().split(':');
                let instrument = fields.next();
                let trading_day = fields.next();
                if instrument == Some(fill.instrument_id.to_string().as_str())
                    && trading_day == Some(day)
                {
                    ensure!(
                        reported_fills.contains(&(fill.venue_order_id, fill.trade_id)),
                        "CTP current-day Core fill absent from native coverage"
                    );
                }
            }
        }
    }

    orders.sort_by_key(|r| (r.ts_accepted, r.venue_order_id));
    let mut mass = ExecutionMassStatus::new(client, account, venue, observed_from, None);
    mass.add_order_reports(orders);
    mass.add_fill_reports(fills);
    let netting = netting_report_instruments(cache, &mass, scope);
    let positions = independent_position_reports(
        native_positions, day, observed, cache, account, PositionReportScope::Startup(&netting),
    )?;
    mass.add_position_reports(positions);
    ensure_cache_covered(cache, &mass, day, scope, &native_offsets)?;
    Ok(mass)
}

/// Unassigned active orders cannot be silently excluded by an account index.
/// A known different client can own an unassigned order; otherwise a domestic
/// futures order without an account is ambiguous. A known CTP client with a
/// different account also requires explicit migration/reconciliation.
fn ensure_order_ownership(
    cache: &Cache,
    account: AccountId,
    client: ClientId,
    scope: &MassScope<'_>,
) -> Result<()> {
    for order in cache.orders_refs(None, None, None, None, None) {
        if !scope.includes(order.instrument_id())
            || order.is_closed()
            || !(order.is_open()
                || order.is_inflight()
                || cache.is_order_dispatched(&order.client_order_id()))
        {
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

pub(super) fn ensure_cache_covered(
    cache: &Cache,
    report: &ExecutionMassStatus,
    day: &str,
    scope: &MassScope<'_>,
    native_offsets: &HashMap<VenueOrderId, Offset>,
) -> Result<()> {
    ensure_order_ownership(cache, report.account_id, report.client_id, scope)?;
    ensure_position_report_coverage(cache, report, scope, native_offsets)?;
    ensure_active_order_coverage(cache, report, Some(day), scope)
}

/// Current-day native queries do not establish terminal outcomes for older
/// orders. The report consumer may retain a confirmed prior-day order; the
/// isolated command recovery path still requires positive native coverage.
pub(in crate::execution) fn ensure_active_order_coverage(
    cache: &Cache,
    report: &ExecutionMassStatus,
    report_day: Option<&str>,
    scope: &MassScope<'_>,
) -> Result<()> {
    let account = Some(&report.account_id);
    let reports = report.order_reports();
    for order in cache.orders_refs(None, None, None, account, None) {
        if !scope.includes(order.instrument_id())
            || order.is_closed()
            || !(order.is_open()
                || order.is_inflight()
                || cache.is_order_dispatched(&order.client_order_id()))
        {
            continue;
        }
        let Some(venue) = order.venue_order_id() else {
            // A completed query cannot establish a missing submission outcome.
            // Startup leaves the submitted Core order unresolved; native command
            // admission still requires positive identity coverage.
            if report_day.is_some()
                && order.status() == OrderStatus::Submitted
                && cache.client_id(&order.client_order_id()) == Some(&report.client_id)
                && cache.venue_order_id(&order.client_order_id()).is_none()
            {
                log::warn!("CTP submitted order {} remains unresolved without native identity",
                    order.client_order_id());
                continue;
            }
            anyhow::bail!("Cached CTP order has no verified venue identity");
        };
        let Some(row) = reports.get(&venue) else {
            if let Some(day) = report_day
                && matches!(
                    order.status(),
                    OrderStatus::Accepted | OrderStatus::PartiallyFilled
                )
                && cache
                    .client_id(&order.client_order_id())
                    .is_none_or(|owner| *owner == report.client_id)
                && cache.venue_order_id(&order.client_order_id()) == Some(&venue)
                && cache.client_order_id(&venue) == Some(&order.client_order_id())
                && let Ok((_, prior_day)) = venue_scope_identity(venue, Some(order.instrument_id()))
                && prior_day.as_str() < day
            {
                log::warn!(
                    "CTP prior-day order {} remains unresolved outside current-day report coverage",
                    order.client_order_id()
                );
                continue;
            }
            anyhow::bail!("Cached active CTP order is absent from the query batch");
        };
        ensure!(
            row.instrument_id == order.instrument_id()
                && row.client_order_id == Some(order.client_order_id()),
            "Cached CTP order requires covered identity"
        );
    }
    Ok(())
}

/// Core's startup side comparison is available only when the positions
/// and unapplied, attributed fills establish Netting for the instrument.
fn netting_report_instruments(cache: &Cache, report: &ExecutionMassStatus, scope: &MassScope<'_>) -> HashSet<InstrumentId> {
    let mut netting = HashMap::<InstrumentId, bool>::new();
    for position in cache.positions_open_refs(None, None, None, Some(&report.account_id), None) {
        if scope.includes(position.instrument_id) {
            *netting.entry(position.instrument_id).or_insert(true) &=
                cache.oms_type(&position.id) == Some(OmsType::Netting);
        }
    }
    let orders = report.order_reports();
    for fill in report.fill_reports().values().flatten() {
        let owner = orders.get(&fill.venue_order_id).and_then(|order| order.client_order_id);
        let order = owner.and_then(|id| cache.order(&id));
        if order.as_ref().is_some_and(|order| order.trade_ids().contains(&&fill.trade_id)) {
            continue;
        }
        let known_netting = order.as_ref().is_some_and(|order| {
            let indexed = cache.position_id(&order.client_order_id()).copied();
            let actual = order.position_id();
            !order.strategy_id().is_external()
                && cache.resolve_oms_type_with_fallback(order.strategy_id(), || OmsType::Hedging) == OmsType::Netting
                && indexed.zip(actual).is_none_or(|(indexed, actual)| indexed == actual)
                && indexed.or(actual).is_none_or(|id| {
                    cache.position_ref(&id).is_none() || cache.oms_type(&id) == Some(OmsType::Netting)
                })
        }) || (owner.is_none()
            && orders.get(&fill.venue_order_id).is_some_and(|row| row.reduce_only)
            && cache.external_order_claim(&fill.instrument_id)
                .is_some_and(|strategy| cache.resolve_oms_type_with_fallback(strategy, || OmsType::Hedging) == OmsType::Netting));
        *netting.entry(fill.instrument_id).or_insert(true) &= known_netting;
    }
    netting.into_iter().filter_map(|(id, known)| known.then_some(id)).collect()
}

/// Preserve missing-position coverage and reject gross states which the
/// locked startup consumer cannot compare by direction without position IDs.
/// Explicit single-direction differences belong to Core reconciliation;
/// the CTP host must disable synthetic position correction.
fn ensure_position_report_coverage(
    cache: &Cache,
    report: &ExecutionMassStatus,
    scope: &MassScope<'_>,
    native_offsets: &HashMap<VenueOrderId, Offset>,
) -> Result<()> {
    let account = Some(&report.account_id);
    let mut gross = HashMap::<(InstrumentId, PositionSide), Decimal>::new();
    for position in cache.positions_open_refs(None, None, None, account, None) {
        if !scope.includes(position.instrument_id) {
            continue;
        }
        let value = gross
            .entry((position.instrument_id, position.side))
            .or_default();
        *value = value
            .checked_add(position.quantity.as_decimal())
            .context("CTP Core gross overflow")?;
    }
    // Account for the actual missing fills only when checking omitted or
    // unrepresentable exposure. Core applies the reports and compares quantity.
    let orders = report.order_reports();
    for fill in report.fill_reports().values().flatten() {
        let order = orders
            .get(&fill.venue_order_id)
            .context("Missing native order for gross check")?;
        if let Some(owner) = order.client_order_id
            && cache
                .order(&owner)
                .is_some_and(|order| order.trade_ids().contains(&&fill.trade_id))
        {
            continue;
        }
        let closes = *native_offsets.get(&fill.venue_order_id).context("Missing native offset for gross check")? != Offset::Open;
        let long = (fill.order_side == OrderSide::Buy) != closes;
        let side = if long {
            PositionSide::Long
        } else {
            PositionSide::Short
        };
        let delta = fill.last_qty.as_decimal();
        let value = gross.entry((fill.instrument_id, side)).or_default();
        *value = value
            .checked_add(if closes { -delta } else { delta })
            .context("CTP fill gross overflow")?;
    }
    let netting = netting_report_instruments(cache, report, scope);
    for (instrument, rows) in report.position_reports() {
        ensure!(rows.iter().all(|row| row.position_side != PositionSide::Flat || row.quantity.is_zero()),
            "CTP nonzero flat report");
        let both_sides = rows.iter().any(|row| row.position_side == PositionSide::Long)
            && rows.iter().any(|row| row.position_side == PositionSide::Short);
        let comparable = rows.len() == 2 && both_sides && netting.contains(&instrument);
        ensure!(rows.len() == 1 || comparable,
            "CTP gross dual-sided position cannot be reconciled at startup without venue position identity");
        let long = gross.remove(&(instrument, PositionSide::Long)).unwrap_or_default();
        let short = gross.remove(&(instrument, PositionSide::Short)).unwrap_or_default();
        ensure!(long >= Decimal::ZERO && short >= Decimal::ZERO,
            "CTP close fills lack covered opening exposure");
        ensure!(comparable || long.is_zero() || short.is_zero(),
            "CTP projected Core gross position cannot be reconciled without venue position identity");
    }
    ensure!(
        gross.values().all(Decimal::is_zero),
        "CTP cached gross positions absent from native coverage"
    );
    Ok(())
}

/// Validate the coverage of reported cumulative executions by actual trades.
pub(super) fn validate_order_trade_rows(
    native_orders: &[InvestorRow<OrderSnapshot>],
    native_trades: &[InvestorRow<TradeSnapshot>],
    cache: &Cache,
    account: AccountId,
    observed: UnixNanos,
    cancellations: &CancelTimes,
) -> Result<Vec<OrderStatusReport>> {
    let mut orders = HashMap::with_capacity(native_orders.len());
    let mut reports = Vec::with_capacity(native_orders.len());
    let mut local_ids = HashSet::new();
    for row in native_orders {
        let instrument = contract(
            cache,
            resolve_instrument(cache, &row.instrument, &row.exchange)?,
        )?;
        let venue = order_id(instrument.id(), &row.trading_day, &row.system_id)?;
        let report = order_report_for_venue(
            row,
            account,
            observed,
            instrument,
            venue,
            cancellations.get(&venue).copied(),
        )?;
        check_cached_market_depth(cache, venue, row)?;
        ensure!(
            orders
                .insert(
                    report.venue_order_id,
                    (
                        row,
                        instrument,
                        reports.len(),
                        0_i64,
                        Decimal::ZERO,
                        report.ts_accepted
                    )
                )
                .is_none(),
            "CTP duplicate native order identity"
        );
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(
                local_ids.insert(&row.local),
                "CTP duplicate local order identity"
            );
        }
        reports.push(report);
    }
    let mut trades = HashSet::with_capacity(native_trades.len());
    for row in native_trades {
        let instrument = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        let venue = order_id(instrument, &row.trading_day, &row.system_id)?;
        let (order, definition, index, total, notional, last_fill) = orders
            .get_mut(&venue)
            .context("CTP query trade has no native order")?;
        let trade = validated_trade(row, definition, observed)?;
        trade.check_order(order, definition)?;
        let (trade_id, price, at) = (trade.id, trade.price, trade.at);
        ensure!(
            trades.insert(trade_id),
            "CTP duplicate native trade identity"
        );
        *total = total
            .checked_add(i64::from(row.quantity))
            .context("CTP trade coverage overflow")?;
        ensure!(
            *total <= i64::from(order.traded),
            "CTP trade quantity exceeds queried cumulative fill"
        );
        let value = price
            .as_decimal()
            .checked_mul(Decimal::from(row.quantity))
            .context("CTP execution notional overflow")?;
        *notional = notional
            .checked_add(value)
            .context("CTP execution notional overflow")?;
        *last_fill = (*last_fill).max(at);
        let report = &reports[*index];
        ensure!(
            report.order_status != OrderStatus::Canceled || at <= report.ts_last,
            "CTP real trade timestamp follows terminal cancellation"
        );
    }
    for (row, _, index, total, notional, last_fill) in orders.into_values() {
        ensure!(
            total == i64::from(row.traded),
            "CTP queried cumulative fill lacks authoritative trade coverage"
        );
        if total > 0 {
            let report = &mut reports[index];
            report.avg_px = Some(
                notional
                    .checked_div(Decimal::from(total))
                    .context("CTP execution average price overflow")?,
            );
            if report.order_status != OrderStatus::Canceled {
                report.ts_last = last_fill;
            }
        }
    }
    Ok(reports)
}
