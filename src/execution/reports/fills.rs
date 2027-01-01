//! Native trade facts and standard fill-report projection.

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, InstrumentId, VenueOrderId},
    orders::Order,
    reports::FillReport,
    types::{Currency, Quantity},
};
use rust_decimal::Decimal;
use std::collections::{HashMap, HashSet};

use super::{ReportContext, orders::venue_scope_identity};
use crate::{
    ctp_api::{CommissionRateObservations, InvestorRow, Offset, TradeSnapshot},
    execution::{
        commission::report_fee,
        native_facts::{
            ValidatedTrade, contract, event_time, matches_native, nautilus_side, order_id,
            resolve_instrument, trading_date, validated_trade,
        },
        routing::ExecutionRoutes,
    },
};

pub(in crate::execution) enum FillScope<'a> {
    /// Only after validate_order_trade_rows has verified native order terms.
    ValidatedMass {
        canceled_fill_deltas: &'a HashMap<VenueOrderId, Decimal>,
    },
    Query {
        instrument: Option<InstrumentId>,
        venue: Option<VenueOrderId>,
        window: Option<std::ops::RangeInclusive<UnixNanos>>,
    },
}

/// Historical fill facts are independent of current order/position queries.
/// An existing fill always wins. Only a trade executed after the bound
/// observation can be newly estimated. Never infer an order from a trade.
pub(in crate::execution) fn independent_fill_reports(
    rows: &[InvestorRow<TradeSnapshot>],
    day: &str,
    observed: UnixNanos,
    ReportContext {
        cache,
        client,
        account,
    }: ReportContext<'_>,
    rates: Option<&CommissionRateObservations>,
    routes: Option<(&ExecutionRoutes, u64)>,
    selection: FillScope<'_>,
) -> Result<Vec<FillReport>> {
    trading_date(day)?;
    let (scope, venue_scope, window, canceled_fill_deltas) = match &selection {
        FillScope::ValidatedMass {
            canceled_fill_deltas,
        } => (None, None, None, Some(*canceled_fill_deltas)),
        FillScope::Query {
            instrument,
            venue,
            window,
        } => (*instrument, *venue, window.as_ref(), None),
    };
    let independent_query = canceled_fill_deltas.is_none();
    let scope = if let Some(venue) = venue_scope {
        let (instrument, target_day) = venue_scope_identity(venue, scope)?;
        ensure!(
            target_day == day,
            "CTP fill query outside login trading day"
        );
        Some(instrument)
    } else {
        scope
    };
    let mut reports = Vec::new();
    let mut native_facts = Vec::new();
    let mut seen = HashSet::new();
    let mut new_qty = HashMap::<VenueOrderId, Decimal>::new();
    for row in rows {
        if let Some(id) = scope
            && !matches_native(contract(cache, id)?, &row.instrument, &row.exchange)?
        {
            continue;
        }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(
            row.trading_day == day,
            "CTP fill report outside login trading day"
        );
        let venue = order_id(id, &row.trading_day, &row.system_id)?;
        if venue_scope.is_some_and(|expected| expected != venue) {
            continue;
        }
        let at = event_time(&row.date, &row.time)?;
        ensure!(at <= observed, "CTP trade timestamp later than observation");
        if window.is_some_and(|range| !range.contains(&at)) {
            continue;
        }
        let trade = validated_trade(row, contract(cache, id)?, observed)?;
        let trade_id = trade.id;
        let price = trade.price;
        ensure!(seen.insert(trade_id), "CTP duplicate native trade identity");
        let client_order = cache.client_order_id(&venue).copied();
        let side = nautilus_side(row.side.context("Missing CTP fill side")?);
        let offset = row.offset.context("Missing CTP fill offset")?;
        let witnessed = routes
            .map(|(routes, generation)| {
                routes.query_commission(generation, account, trade_id, venue, row)
            })
            .transpose()?
            .flatten();
        if let Some(owner) = client_order {
            let order = cache
                .order(&owner)
                .context("CTP historical fill order missing")?;
            ensure!(
                order.account_id() == Some(account)
                    && order.instrument_id() == id
                    && super::super::commands::recovered_offset_constraint(cache, &order)?.accepts(offset)
                    && order.order_side() == side
                    && order.venue_order_id() == Some(venue)
                    && cache.venue_order_id(&owner) == Some(&venue)
                    && cache.client_id(&owner).is_none_or(|route| *route == client),
                "CTP historical fill identity or route mismatch"
            );
            let mut prior = None;
            for event in order.events() {
                if let OrderEventAny::Filled(fill) = event
                    && fill.trade_id == trade_id
                {
                    ensure!(
                        prior.is_none(),
                        "CTP cached trade has multiple historical versions"
                    );
                    prior = Some(fill);
                }
            }
            if let Some(prior) = prior {
                let report = covered_fill_report(&trade, prior, account, owner, observed)?;
                ensure!(
                    witnessed.is_none_or(|fee| fee == report.commission),
                    "CTP historical commission conflicts with first native observation"
                );
                native_facts.push(row);
                reports.push(report);
                continue;
            }
            let quantity = new_qty.entry(venue).or_default();
            *quantity = quantity
                .checked_add(Decimal::from(row.quantity))
                .context("CTP queried fill quantity overflow")?;
            let recovers_canceled =
                canceled_fill_deltas.is_some_and(|missing| missing.contains_key(&venue));
            let queries_canceled = independent_query && order.status() == OrderStatus::Canceled;
            ensure!(
                (!order.is_closed() || recovers_canceled || queries_canceled)
                    && *quantity <= order.leaves_qty().as_decimal()
                    && !order.trade_ids().contains(&&trade_id)
                    && order.price().map_or_else(|| order.order_type() == OrderType::Market, |limit| match side {
                        OrderSide::Buy => price <= limit,
                        OrderSide::Sell => price >= limit,
                    }),
                "CTP new queried trade conflicts with Core order"
            );
            // The native cutoff applies as soon as it is witnessed, even
            // while the cancellation report is waiting for Core to apply it.
            if independent_query
                && let Some((routes, generation)) = routes
                && let Some((traded, canceled_at)) =
                    routes.queried_fill_cancellation(generation, account, venue)?
            {
                ensure!(
                    at <= canceled_at,
                    "CTP queried trade timestamp follows retained cancellation"
                );
                ensure!(
                    order.filled_qty().as_decimal() + *quantity <= Decimal::from(traded),
                    "CTP queried trades exceed retained cancellation quantity"
                );
            }
        } else {
            ensure!(
                matches!(selection, FillScope::ValidatedMass { .. }) && offset == Offset::Open,
                "CTP fill report requires proven native order terms"
            );
        }
        let commission = if let Some(fee) = witnessed {
            fee
        } else {
            if let Some((routes, generation)) = routes {
                routes.ensure_query_estimate_scope(generation, account)?;
            }
            report_fee(
                None,
                rates,
                contract(cache, id)?,
                day,
                crate::common::exchange_rules::CommissionAllocation::from_observed_offset(
                    offset,
                    row.quantity as u32,
                ),
                &trade,
            )?
        };
        native_facts.push(row);
        reports.push(FillReport::new(
            account,
            id,
            venue,
            trade_id,
            side,
            Quantity::from(row.quantity as u64),
            price,
            commission,
            LiquiditySide::NoLiquiditySide,
            client_order,
            None,
            at,
            observed,
            None,
        ));
    }
    if let Some(missing) = canceled_fill_deltas {
        ensure!(
            missing
                .iter()
                .all(|(venue, quantity)| new_qty.get(venue) == Some(quantity)),
            "CTP late fills do not cover the increase in cumulative quantity"
        );
    }
    // An empty trade query does not establish that a targeted order was
    // within the native history scope. Do not treat that as proven no fills.
    ensure!(
        venue_scope.is_none() || !reports.is_empty(),
        "CTP targeted fill order has no observed trade; coverage unresolved"
    );
    if let Some((routes, generation)) = routes {
        routes.retain_query_commissions(
            generation,
            account,
            native_facts.into_iter().zip(&reports),
        )?;
    }
    reports.sort_by_key(|row| (row.ts_event, row.venue_order_id, row.trade_id));
    Ok(reports)
}

/// Native execution facts shared by the typed, report and query paths.
/// This establishes neither order attribution nor history coverage, and
/// does not require commission or a matching Core economic state.
/// Existing Core fill is the evidence for its original historical fee.
/// A successful native query does not provide commission. Do not use
/// today's rates or substitute zero. Core position_id is NOT a venue ID.
pub(super) fn covered_fill_report(
    trade: &ValidatedTrade<'_>,
    prior: &OrderFilled,
    account: AccountId,
    client_order_id: nautilus_model::identifiers::ClientOrderId,
    observed: UnixNanos,
) -> Result<FillReport> {
    let row = trade.row;
    let side = nautilus_side(row.side.context("Missing native fill side")?);
    let quantity = Quantity::from(row.quantity as u64);
    let expected_offset = format!("{:?}", row.offset.context("Missing native fill offset")?);
    ensure!(
        prior.account_id == account && prior.instrument_id == trade.instrument
        && prior.client_order_id == client_order_id && prior.venue_order_id == trade.venue
        && prior.trade_id == trade.id && prior.order_side == side
        && prior.last_qty == quantity && prior.last_px == trade.price && prior.ts_event == trade.at
        && prior.currency == Currency::CNY()
        // Core produces reconciled OrderFilled from FillReport without
        // adapter info. The scoped IDs already encode the trading day.
        && prior.info.as_ref().map_or(prior.reconciliation, |info|
            info.iter().any(|(k,v)| k.as_str() == "ctp.offset" && v.as_str() == expected_offset)
            && info.iter().any(|(k,v)| k.as_str() == "ctp.trading_day" && v.as_str() == row.trading_day)),
        "CTP cached historical fill conflicts with native trade evidence"
    );
    let commission = prior
        .commission
        .context("CTP historical fill commission unknown")?;
    ensure!(
        commission.currency == Currency::CNY() && commission.as_decimal() >= Decimal::ZERO,
        "CTP invalid historical commission"
    );
    Ok(FillReport::new(
        account,
        trade.instrument,
        trade.venue,
        trade.id,
        side,
        quantity,
        trade.price,
        commission,
        LiquiditySide::NoLiquiditySide,
        Some(client_order_id),
        None,
        trade.at,
        observed,
        None,
    ))
}
