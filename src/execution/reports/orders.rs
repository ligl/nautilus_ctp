//! Projection and Core correlation of order-status reports.

use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, messages::execution::GenerateOrderStatusReport};
use nautilus_core::{UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::context::OrderContext;
use nautilus_model::{
    enums::{OrderStatus, OrderType},
    events::OrderEventAny,
    identifiers::{AccountId, ClientId, InstrumentId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::{Order, OrderAny},
    reports::OrderStatusReport,
    types::Quantity,
};
use std::collections::HashSet;

use super::{CancelTimes, ReportContext};
use crate::{
    common::{enums::{CtpExchange, split_future_id}, exchange_rules::MarketDepth},
    ctp_api::{InvestorRow, Offset, OrderSnapshot, OrderState},
    execution::native_facts::{
        order_cancellation_time, checked_price, contract, event_time, matches_native, nautilus_side,
        order_id, resolve_instrument, trading_date, valid_native_id,
    },
};

/// Distinguish restored Core submit intent from reconciliation-created
/// orders for the isolated working-order safety check, not report ownership.
pub(in crate::execution) fn reconciliation_created_order(
    cache: &Cache,
    report: &OrderStatusReport,
) -> Result<bool> {
    let Some(id) = report.client_order_id else {
        return Ok(true);
    };
    let order = cache
        .order(&id)
        .context("Missing Core order for route classification")?;
    for event in order.events() {
        if let OrderEventAny::Initialized(init) = event {
            return Ok(init.reconciliation);
        }
    }
    anyhow::bail!("Missing Core initialization for route classification")
}

/// Order reports do not depend on trades, positions, or physical availability.
/// A confirmed identity may have a different cumulative fill/status in Core.
pub(in crate::execution) fn independent_order_reports(
    rows: &[InvestorRow<OrderSnapshot>],
    day: &str,
    observed: UnixNanos,
    ReportContext {
        cache,
        client,
        account,
    }: ReportContext<'_>,
    scope: Option<InstrumentId>,
    open_only: bool,
    cancellations: &CancelTimes,
) -> Result<Vec<OrderStatusReport>> {
    trading_date(day)?;
    let mut reports = Vec::new();
    let mut identities = HashSet::new();
    let mut local_ids = HashSet::new();
    for row in rows {
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(
            row.trading_day == day && scope.is_none_or(|expected| id == expected),
            "CTP order report outside query scope"
        );
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(
                local_ids.insert(&row.local),
                "CTP duplicate local order identity"
            );
        }
        // A confirmed unaccepted rejection has no venue selector and no
        // working quantity. It cannot belong in an open-only report. Do
        // not silently discard it from a full history request or invent
        // a VenueOrderId to express it.
        if row.is_unaccepted_rejection() {
            ensure!(
                open_only,
                "CTP rejected submission has no reportable venue identity"
            );
            continue;
        }
        let venue = order_id(id, &row.trading_day, &row.system_id)?;
        ensure!(
            identities.insert(venue),
            "CTP duplicate native order identity"
        );
        if open_only && matches!(row.state, Some(OrderState::Filled | OrderState::Canceled)) {
            continue;
        }
        let mut report = order_report_for_venue(
            row,
            account,
            observed,
            contract(cache, id)?,
            venue,
            cancellations.get(&venue).copied(),
        )?;
        correlate_cached_order(cache, client, &mut report, row.offset.context("Missing native order offset")?)?;
        check_cached_market_depth(cache, venue, row)?;
        reports.push(report);
    }
    reports.sort_by_key(|row| (row.ts_accepted, row.venue_order_id));
    Ok(reports)
}

/// An unresolved local submission may own an unbound native order. The
/// account must be proven different before treating it as unrelated.
pub(in crate::execution) fn blocks_external_order(cache: &Cache, order: &OrderAny, account: AccountId) -> bool {
    if order.venue_order_id().is_some()
        || !(order.is_inflight() || cache.is_order_dispatched(&order.client_order_id()))
    {
        return false;
    }
    let owner = cache.client_id(&order.client_order_id());
    let bound_account = order.account_id()
        .or_else(|| owner.and_then(|id| cache.account_id_for_client(id).copied()));
    bound_account.is_none_or(|id| id == account)
}

/// Restore an already established order association from the standard Core
/// cache. Never derive ownership from price, quantity or a native OrderRef.
pub(super) fn correlate_cached_order(
    cache: &Cache,
    client: ClientId,
    report: &mut OrderStatusReport,
    offset: Offset,
) -> Result<()> {
    let Some(&id) = cache.client_order_id(&report.venue_order_id) else {
        // Core owns external-order discovery. An unconfirmed local submit
        // on the same account/contract could be this very native order; do
        // not let a venue-only report misclassify it as external.
        ensure!(!cache.orders_refs(None, Some(&report.instrument_id), None, None, None)
            .iter().any(|order| blocks_external_order(cache, order, report.account_id)),
            "CTP unconfirmed local order prevents external identity classification");
        return Ok(());
    };
    let order = cache
        .order(&id)
        .context("Missing CTP order for Core venue index")?;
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
    let constraint = super::super::commands::recovered_offset_constraint(cache, &order)?;
    ensure!(constraint.accepts_report(offset),
        "CTP native order offset conflicts with retained Core terms");
    project_known_order_terms(&context, report)?;
    report.client_order_id = Some(id);
    Ok(())
}

/// Compare the one native term omitted by the standard report, using only
/// a proven venue index and the original local initialization. An external
/// order materialized by reconciliation has no original depth tag to compare.
pub(in crate::execution) fn expected_market_depth(cache: &Cache, venue: VenueOrderId) -> Result<Option<MarketDepth>> {
    let Some(id) = cache.client_order_id(&venue) else { return Ok(None); };
    let order = cache.order(id).context("Missing CTP order for depth comparison")?;
    if order.order_type() != OrderType::Market || split_future_id(&order.instrument_id())?.1 != CtpExchange::Cffex {
        return Ok(None);
    }
    let events = order.events();
    let Some(OrderEventAny::Initialized(init)) = events.first().copied() else {
        anyhow::bail!("Missing CTP Core initialization for depth comparison");
    };
    if !init.reconciliation {
        let (_, _, expected) = super::super::commands::order_terms_from_tags(
            init.tags.iter().flatten().map(|tag| tag.as_str()),
        )?;
        return Ok(Some(expected.context("CTP recovered CFFEX Market lacks original depth")?));
    }
    Ok(None)
}

pub(super) fn check_cached_market_depth(cache: &Cache, venue: VenueOrderId, row: &OrderSnapshot) -> Result<()> {
    if let Some(depth) = expected_market_depth(cache, venue)? {
        ensure!(row.market_depth == Some(depth), "CTP report depth conflicts with original Core intent");
    }
    Ok(())
}

/// Consistency checks on a proven identity, never matching criteria.
pub(in crate::execution) fn check_report_terms(
    context: &OrderContext,
    report: &OrderStatusReport,
) -> Result<()> {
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

/// A proven native close can execute an ordinary Core order. Preserve the
/// original Core ReduceOnly attribute after validating native offset evidence.
pub(in crate::execution) fn project_known_order_terms(
    context: &OrderContext, report: &mut OrderStatusReport,
) -> Result<()> {
    ensure!(!context.is_reduce_only || report.reduce_only, "CTP reduce-only order reported native Open");
    report.reduce_only = context.is_reduce_only;
    check_report_terms(context, report)
}

/// Resolve only a confirmed venue identity, never guess a native ID from terms.
pub(in crate::execution) fn resolve_query_identity(
    cache: &Cache,
    client: ClientId,
    account: AccountId,
    cmd: &GenerateOrderStatusReport,
) -> Result<(InstrumentId, VenueOrderId, String)> {
    let venue = if let Some(id) = cmd.client_order_id {
        let order = cache
            .order(&id)
            .context("CTP client order not found in Core cache")?;
        ensure!(
            order.account_id() == Some(account)
                && cache.client_id(&id).is_none_or(|owner| *owner == client),
            "CTP query account or client mismatch"
        );
        let venue = order
            .venue_order_id()
            .context("CTP client order has no confirmed venue identity")?;
        ensure!(
            cache.venue_order_id(&id) == Some(&venue)
                && cache.client_order_id(&venue) == Some(&id)
                && cmd.venue_order_id.is_none_or(|given| given == venue)
                && cmd
                    .instrument_id
                    .is_none_or(|given| given == order.instrument_id()),
            "CTP query identity mismatch"
        );
        venue
    } else {
        cmd.venue_order_id
            .context("CTP order query requires an order identity")?
    };
    let (instrument, day) = venue_scope_identity(venue, cmd.instrument_id)?;
    contract(cache, instrument)?;
    if let Some(id) = cmd.client_order_id {
        let order = cache.order(&id).context("Missing CTP Core order")?;
        ensure!(
            order.instrument_id() == instrument,
            "CTP query instrument mismatch"
        );
    }
    Ok((instrument, venue, day))
}

pub(super) fn venue_scope_identity(
    venue: VenueOrderId,
    scope: Option<InstrumentId>,
) -> Result<(InstrumentId, String)> {
    let mut parts = venue.as_str().split(':');
    let instrument: InstrumentId = parts
        .next()
        .context("Missing CTP venue instrument")?
        .parse()?;
    let day = parts.next().context("Missing CTP venue trading day")?;
    let system = parts.next().context("Missing CTP native system ID")?;
    ensure!(
        parts.next().is_none()
            && order_id(instrument, day, system)? == venue
            && scope.is_none_or(|given| given == instrument),
        "CTP query venue identity mismatch"
    );
    split_future_id(&instrument)?;
    Ok((instrument, day.to_owned()))
}

pub(in crate::execution) fn targeted_order_report(
    ReportContext {
        cache,
        client,
        account,
    }: ReportContext<'_>,
    cmd: &GenerateOrderStatusReport,
    instrument: InstrumentId,
    venue: VenueOrderId,
    rows: &[OrderSnapshot],
    cancellations: &CancelTimes,
) -> Result<OrderStatusReport> {
    // Recheck the Core association after awaiting the native query.
    let (current_instrument, current_venue, day) =
        resolve_query_identity(cache, client, account, cmd)?;
    ensure!(
        current_instrument == instrument && current_venue == venue,
        "CTP query identity changed"
    );
    let (mut report, row) = project_targeted_report(
        account,
        contract(cache, instrument)?,
        venue,
        &day,
        rows,
        cancellations,
        get_atomic_clock_realtime().get_time_ns(),
    )?;
    correlate_cached_order(cache, client, &mut report, row.offset.context("Missing native order offset")?)?;
    check_cached_market_depth(cache, venue, row)?;
    ensure!(
        cmd.client_order_id
            .is_none_or(|id| report.client_order_id == Some(id)),
        "CTP targeted report client identity mismatch"
    );
    Ok(report)
}

/// Project one exact native venue identity using an owned contract definition.
/// No Cache access or inference of client ownership in a worker.
pub(in crate::execution) fn project_targeted_report<'a>(
    account: AccountId,
    definition: &InstrumentAny,
    venue: VenueOrderId,
    day: &str,
    rows: &'a [OrderSnapshot],
    cancellations: &CancelTimes,
    observed: UnixNanos,
) -> Result<(OrderStatusReport, &'a OrderSnapshot)> {
    let instrument = definition.id();
    let mut found = None;
    for row in rows {
        ensure!(
            matches_native(definition, &row.instrument, &row.exchange)? && row.trading_day == day,
            "CTP order query row outside scope"
        );
        if row.system_id.is_empty() {
            continue;
        }
        if order_id(instrument, &row.trading_day, &row.system_id)? != venue {
            continue;
        }
        ensure!(
            found.is_none(),
            "CTP order query returned duplicate identity"
        );
        let report = order_report_for_venue(
            row,
            account,
            observed,
            definition,
            venue,
            cancellations.get(&venue).copied(),
        )?;
        found = Some((report, row));
    }
    // No historical completeness proof for CTP. Absence is not evidence of
    // rejection, cancellation or non-submission.
    found.context("CTP order identity not observed; outcome remains unresolved")
}

/// Repeated terminal evidence may be observed after another civil date has
/// become possible. Retain the already proven timestamp for this order only,
/// and verify the new raw clock and cumulative quantity against that witness.
pub(in crate::execution) fn order_report_with_cancel_witness(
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
pub(in crate::execution) fn order_report_for_venue(
    row: &OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    instrument: &InstrumentAny,
    venue: VenueOrderId,
    canceled: Option<(i32, UnixNanos)>,
) -> Result<OrderStatusReport> {
    let instrument_id = instrument.id();
    ensure!(
        matches_native(instrument, &row.instrument, &row.exchange)?,
        "CTP report instrument mismatch"
    );
    let offset = row.offset.context("Unsupported CTP order offset")?;
    let side = row.side.context("Unknown CTP order direction")?;
    let order_type = row.order_type.context("Unsupported CTP order type")?;
    let time_in_force = row.time_in_force.context("Unsupported CTP order conditions")?;
    ensure!(
        row.quantity > 0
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
            row.order_status,
            row.order_submit_status
        ),
    };
    let accepted = event_time(&row.insert_date, &row.insert_time)?;
    let mut last = accepted;
    if status == OrderStatus::Canceled {
        let cutoff = if let Some((quantity, at)) = canceled {
            ensure!(
                quantity == row.traded && at <= observed,
                "CTP contradictory cancellation witness"
            );
            at
        } else {
            observed
        };
        last = order_cancellation_time(row, accepted, cutoff)?;
        ensure!(
            canceled.is_none_or(|(_, at)| at == last),
            "CTP conflicting cancellation clock"
        );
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
        order_type,
        time_in_force,
        status,
        Quantity::from(row.quantity as u64),
        Quantity::from(row.traded as u64),
        accepted,
        last,
        observed,
        None,
    );
    match order_type {
        OrderType::Limit => report = report.with_price(checked_price(row.price, instrument)?),
        OrderType::Market => ensure!(row.price.is_none(), "CTP unprotected market has unexpected limit price"),
        _ => anyhow::bail!("Unsupported CTP order type"),
    }
    report.reduce_only = offset != Offset::Open;
    Ok(report)
}
