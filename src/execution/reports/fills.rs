//! Native trade facts and standard fill-report projection.

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_core::UnixNanos;
use nautilus_model::{
    enums::{LiquiditySide, OmsType, OrderSide, OrderStatus, OrderType},
    events::{OrderEventAny, OrderFilled},
    identifiers::{AccountId, InstrumentId, PositionId, StrategyId, VenueOrderId},
    instruments::Instrument,
    orders::Order,
    reports::{FillReport, OrderStatusReport},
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
        orders: &'a [OrderStatusReport],
    },
    Query {
        instrument: Option<InstrumentId>,
        venue: Option<VenueOrderId>,
        window: Option<std::ops::RangeInclusive<UnixNanos>>,
    },
}

struct ClaimedClose {
    position_id: PositionId,
    oms: OmsType,
    capacity: Decimal,
}

/// Mirror Core's Netting position selection for an actual order. A unique
/// EXTERNAL fallback is only eligible when the claimed strategy has no open
/// canonical target and the order is ReduceOnly.
fn netting_close_target(cache: &Cache, account: AccountId, instrument: InstrumentId,
    strategy: StrategyId, side: OrderSide, indexed: Option<PositionId>, reduce_only: bool) -> Option<PositionId> {
    if let Some(indexed) = indexed {
        return Some(indexed);
    }
    if strategy.is_external() {
        return cache.external_netting_position_id(instrument, account);
    }
    let target = PositionId::new(format!("{instrument}-{strategy}"));
    if reduce_only && !cache.position_ref(&target).is_some_and(|position| position.is_open()) {
        let positions = cache.positions_open_refs(None, Some(&instrument), Some(&StrategyId::external()), Some(&account), None);
        let mut candidates = positions.iter().filter(|position| position.is_opposite_side(side)
            && cache.oms_type(&position.id) == Some(OmsType::Netting));
        if let Some(position) = candidates.next() && candidates.next().is_none() {
            return Some(position.id);
        }
    }
    Some(target)
}

/// Verify the existing target Core will select without a venue position ID.
fn claimed_close_capacity(cache: &Cache, account: AccountId, instrument: InstrumentId,
    strategy: StrategyId, side: OrderSide, executed: UnixNanos, indexed: Option<PositionId>) -> Result<ClaimedClose> {
    let oms = cache.resolve_oms_type_with_fallback(strategy, || OmsType::Hedging);
    ensure!(matches!(oms, OmsType::Hedging | OmsType::Netting), "CTP external close requires a known Core OMS");
    let position_id = if oms == OmsType::Netting {
        netting_close_target(cache, account, instrument, strategy, side, indexed, true)
            .context("CTP external Netting position identity is ambiguous")?
    } else {
        let positions = cache.positions_open_refs(None, Some(&instrument), Some(&strategy), Some(&account), None);
        let mut candidates = positions.iter().filter(|position| position.is_opposite_side(side)
            && indexed.is_none_or(|id| id == position.id));
        let position = candidates.next().context("CTP external close lacks a unique open Core position")?;
        ensure!(candidates.next().is_none(), "CTP external close lacks a unique open Core position");
        position.id
    };
    let position = cache.position_ref(&position_id).filter(|position| position.is_open())
        .context("CTP external close lacks a unique open Core position")?;
    ensure!(position.account_id == account && position.instrument_id == instrument
        && position.is_opposite_side(side) && cache.oms_type(&position.id) == Some(oms)
        && (position.strategy_id == strategy || (oms == OmsType::Netting && position.strategy_id.is_external()))
        && !position.is_settled() && executed >= position.ts_opened,
        "CTP external close conflicts with Core position");
    if oms == OmsType::Netting && !position.strategy_id.is_external() {
        ensure!(position.id.as_str() == format!("{instrument}-{strategy}")
            && cache.positions_open_refs(None, Some(&instrument), Some(&strategy), None, None).len() == 1,
            "CTP external close conflicts with Core position");
    }
    Ok(ClaimedClose { position_id: position.id, oms, capacity: position.quantity.as_decimal() })
}

fn earlier_unmaterialized_open(cache: &Cache, id: InstrumentId, before: UnixNanos,
    rows: &[InvestorRow<TradeSnapshot>]) -> Result<bool> {
    let definition = contract(cache, id)?;
    for row in rows {
        if row.offset == Some(Offset::Open)
            && matches_native(definition, &row.instrument, &row.exchange)?
            && event_time(&row.date, &row.time)? < before
            && cache.client_order_id(&order_id(id, &row.trading_day, &row.system_id)?).is_none()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Check only the native batch's chronological exposure coverage. Core owns
/// the positions, their IDs and the actual application of every fill.
fn validate_same_batch_closes(cache: &Cache, account: AccountId, strategy: StrategyId,
    id: InstrumentId, rows: &[InvestorRow<TradeSnapshot>], orders: &[OrderStatusReport],
    observed: UnixNanos) -> Result<()> {
    let oms = cache.resolve_oms_type_with_fallback(strategy, || OmsType::Hedging);
    ensure!(matches!(oms, OmsType::Hedging | OmsType::Netting), "CTP external close requires a known Core OMS");
    if oms == OmsType::Netting {
        let target = if strategy.is_external() {
            cache.external_netting_position_id(id, account).context("CTP external Netting position identity is ambiguous")?
        } else {
            PositionId::new(format!("{id}-{strategy}"))
        };
        ensure!(cache.position_ref(&target).is_none(), "CTP same-batch opening conflicts with existing Core position identity");
    }

    let economic_orders: HashMap<_, _> = orders.iter().filter(|order| {
        order.instrument_id == id && order.account_id == account && !order.filled_qty.is_zero()
            && order.client_order_id.is_none_or(|owner| cache.order(&owner).is_some_and(|order| order.strategy_id() == strategy))
    }).map(|order| (order.venue_order_id, order)).collect();
    ensure!(economic_orders.values().any(|order| !order.reduce_only),
        "CTP external close lacks a unique open Core position");
    ensure!(economic_orders.values().all(|order| order.client_order_id.is_none()),
        "CTP same-batch close requires unmaterialized economic orders");

    let definition = contract(cache, id)?;
    let market = crate::common::enums::split_future_id(&id)?.1;
    let today_offset = if crate::common::exchange_rules::ExchangeRules::new(market).dated() {
        Offset::CloseToday
    } else { Offset::Close };
    let mut trades = Vec::new();
    for row in rows {
        if !matches_native(definition, &row.instrument, &row.exchange)? {
            continue;
        }
        let venue = order_id(id, &row.trading_day, &row.system_id)?;
        if economic_orders.contains_key(&venue) {
            trades.push(validated_trade(row, definition, observed)?);
        }
    }
    if oms == OmsType::Hedging {
        let mut long = Vec::new();
        let mut short = Vec::new();
        for trade in trades {
            let side = nautilus_side(trade.row.side.context("Missing CTP same-batch trade side")?);
            let offset = trade.row.offset.context("Missing CTP same-batch trade offset")?;
            if (side == OrderSide::Buy) == (offset == Offset::Open) {
                long.push(trade);
            } else {
                short.push(trade);
            }
        }
        validate_batch_sequence(&mut long, oms, today_offset, &economic_orders)?;
        validate_batch_sequence(&mut short, oms, today_offset, &economic_orders)
    } else {
        validate_batch_sequence(&mut trades, oms, today_offset, &economic_orders)
    }
}

/// Hedging target selection concerns only the direction being reduced.
/// Later opening-only facts cannot change a previously applied close.
fn validate_batch_sequence(trades: &mut [ValidatedTrade<'_>], oms: OmsType, today_offset: Offset,
    economic_orders: &HashMap<VenueOrderId, &OrderStatusReport>) -> Result<()> {
    trades.sort_by_key(|trade| trade.at);
    let trades = if oms == OmsType::Hedging {
        let Some(last_close) = trades.iter().rposition(|trade| trade.row.offset != Some(Offset::Open)) else {
            return Ok(());
        };
        let end = trades.partition_point(|trade| trade.at <= trades[last_close].at);
        &trades[..end]
    } else { trades };
    let mut balance = Decimal::ZERO;
    let mut opening_side = None;
    let mut active_open = None;
    let mut opening_orders = HashSet::new();
    let mut closing_targets = HashMap::new();

    for group in trades.chunk_by(|a, b| a.at == b.at) {
        let first = &group[0];
        let offset = first.row.offset.context("Missing CTP same-batch trade offset")?;
        let side = nautilus_side(first.row.side.context("Missing CTP same-batch trade side")?);
        ensure!(group.iter().all(|trade| trade.row.offset == Some(offset) && trade.row.side == first.row.side),
            "CTP same-batch fills have ambiguous execution order");
        let mut quantities = HashMap::<VenueOrderId, Decimal>::new();
        let mut total = Decimal::ZERO;
        for trade in group {
            let quantity = Decimal::from(trade.row.quantity);
            total = total.checked_add(quantity).context("CTP same-batch quantity overflow")?;
            let value = quantities.entry(trade.venue).or_default();
            *value = value.checked_add(quantity).context("CTP same-batch quantity overflow")?;
        }

        if offset == Offset::Open {
            ensure!(opening_side.is_none_or(|opening| opening == side),
                "CTP same-batch opposing native open cannot use the same Core exposure");
            if oms == OmsType::Hedging {
                ensure!(quantities.len() == 1 && active_open.is_none_or(|venue| venue == first.venue),
                    "CTP same-batch Hedging close lacks a unique opening order");
                if active_open.is_none() {
                    ensure!(opening_orders.insert(first.venue),
                        "CTP same-batch Hedging opening reuses a closed order association");
                    active_open = Some(first.venue);
                }
            }
            opening_side = Some(side);
            balance = balance.checked_add(total).context("CTP same-batch quantity overflow")?;
        } else {
            ensure!(offset == today_offset, "CTP same-batch close does not reduce current-day exposure");
            ensure!(opening_side.is_some_and(|opening| opening != side) && total <= balance,
                "CTP same-batch close exceeds prior opening exposure");
            if oms == OmsType::Hedging {
                let target = active_open.context("CTP same-batch Hedging close lacks a unique opening order")?;
                for (venue, quantity) in quantities {
                    if let Some(previous) = closing_targets.insert(venue, target) {
                        ensure!(previous == target, "CTP same-batch Hedging close crosses position lifecycles");
                    } else {
                        // All other fills at the same timestamp may apply first.
                        let available = balance - (total - quantity);
                        ensure!(economic_orders[&venue].quantity.as_decimal() <= available,
                            "CTP same-batch Hedging close exceeds available full remaining quantity");
                    }
                }
            }
            balance -= total;
            if balance.is_zero() {
                opening_side = None;
                active_open = None;
            }
        }
    }
    Ok(())
}

struct PositionBatchTrade<'a> {
    trade: ValidatedTrade<'a>,
    fallback_leaves: Option<Decimal>,
}

/// Credit only actual additions to this already identified position, in the
/// same complete mass snapshot and after its latest retained economic event.
fn validate_existing_batch_additions(
    cache: &Cache, position_id: PositionId, side: OrderSide, capacity: Decimal,
    mut trades: Vec<PositionBatchTrade<'_>>,
) -> Result<()> {
    let position = cache.position_ref(&position_id).context("Missing claimed Core position")?;
    let latest = position.events.iter().map(|fill| fill.ts_event)
        .chain(position.adjustments.iter().map(|event| event.ts_event))
        .chain(position.fill_voids.iter().map(|void| void.event.ts_event))
        .fold(position.ts_last, std::cmp::max);
    let market = crate::common::enums::split_future_id(&position.instrument_id)?.1;
    let today_offset = if crate::common::exchange_rules::ExchangeRules::new(market).dated() {
        Offset::CloseToday
    } else { Offset::Close };
    trades.sort_by_key(|row| row.trade.at);
    let mut balance = capacity;
    let mut retained_capacity = capacity;
    let mut fallback_bound = HashSet::new();
    for group in trades.chunk_by(|a, b| a.trade.at == b.trade.at) {
        let first = &group[0].trade;
        ensure!(first.at > latest, "CTP same-batch addition is not after retained Core position history");
        let offset = first.row.offset.context("Missing CTP same-batch trade offset")?;
        ensure!(group.iter().all(|row| row.trade.row.offset == Some(offset)),
            "CTP same-batch addition and reduction have ambiguous execution order");
        ensure!(balance > Decimal::ZERO, "CTP same-batch addition crosses the retained position lifecycle");
        let mut quantities = HashMap::<VenueOrderId, (Decimal, Option<Decimal>)>::new();
        let mut total = Decimal::ZERO;
        for row in group {
            let quantity = Decimal::from(row.trade.row.quantity);
            total = total.checked_add(quantity).context("CTP same-batch quantity overflow")?;
            let entry = quantities.entry(row.trade.venue).or_insert((Decimal::ZERO, row.fallback_leaves));
            entry.0 = entry.0.checked_add(quantity).context("CTP same-batch quantity overflow")?;
            ensure!((nautilus_side(row.trade.row.side.context("Missing CTP same-batch trade side")?) != side)
                == (offset == Offset::Open), "CTP same-batch addition conflicts with position direction");
        }
        if offset == Offset::Open {
            balance = balance.checked_add(total).context("CTP same-batch quantity overflow")?;
        } else {
            ensure!(offset == today_offset || (offset == Offset::CloseYesterday && today_offset == Offset::CloseToday
                && total <= retained_capacity), "CTP same-batch addition cannot cover a non-current-day close");
            ensure!(total <= balance, "CTP same-batch close exceeds prior opening exposure");
            for (venue, (quantity, leaves)) in quantities {
                if let Some(leaves) = leaves && fallback_bound.insert(venue) {
                    ensure!(leaves <= balance - (total - quantity),
                        "CTP same-batch Hedging close exceeds available full remaining quantity");
                }
            }
            balance -= total;
            retained_capacity = (retained_capacity - total).max(Decimal::ZERO);
        }
    }
    Ok(())
}

/// The native trade query covers the current day before applying the
/// caller's order/time filter. Check all unapplied reductions of this claim
/// so separately requested reports cannot collectively exceed its position.
fn ensure_claimed_close_coverage(ReportContext { cache, client, account }: ReportContext<'_>,
    rows: &[InvestorRow<TradeSnapshot>], day: &str, observed: UnixNanos,
    orders: &[OrderStatusReport],
    claims: HashMap<(InstrumentId, StrategyId, OrderSide, PositionId), ClaimedClose>) -> Result<()> {
    let mut checked_external = HashSet::new();
    for ((id, strategy, side, position_id), ClaimedClose { oms, capacity, .. }) in claims {
        let shared_external = oms == OmsType::Netting && cache.position_ref(&position_id)
            .is_some_and(|position| position.strategy_id.is_external());
        if shared_external && !checked_external.insert(position_id) {
            continue;
        }
        let mut own_openings = HashMap::<StrategyId, UnixNanos>::new();
        let mut external_fallbacks = HashMap::<StrategyId, UnixNanos>::new();
        let definition = contract(cache, id)?;
        let mut total = Decimal::ZERO;
        let mut seen = HashSet::new();
        let mut fallback_orders = HashMap::<VenueOrderId, (Decimal, Decimal, UnixNanos)>::new();
        let mut batch_trades = Vec::new();
        let mut has_additions = false;
        let mut competing_open = None;
        for row in rows {
            if definition.raw_symbol().as_str() != row.instrument
                || !matches_native(definition, &row.instrument, &row.exchange)? {
                continue;
            }
            let venue = order_id(id, &row.trading_day, &row.system_id)?;
            let owner = cache.client_order_id(&venue)
                .map(|owner| cache.order(owner).context("Missing Core order for claimed close coverage"))
                .transpose()?;
            if let Some(order) = &owner {
                ensure!(order.account_id() == Some(account) && order.instrument_id() == id
                    && order.venue_order_id() == Some(venue)
                    && cache.venue_order_id(&order.client_order_id()) == Some(&venue)
                    && cache.client_id(&order.client_order_id()).is_none_or(|route| *route == client),
                    "CTP claimed close coverage identity or account mismatch");
            }
            let attributed = owner.as_ref().map(|order| order.strategy_id())
                .unwrap_or_else(|| cache.external_order_claim(&id).unwrap_or_else(StrategyId::external));
            if !shared_external && attributed != strategy {
                continue;
            }
            ensure!(row.trading_day == day, "CTP claimed close trade outside login day");
            let trade = validated_trade(row, definition, observed)?;
            let offset = row.offset.context("Missing CTP claimed trade offset")?;
            let trade_side = nautilus_side(row.side.context("Missing CTP claimed trade side")?);
            let addition = trade_side != side && offset == Offset::Open && !orders.is_empty();
            if trade_side != side && !addition && !(shared_external && offset == Offset::Open) {
                continue;
            }
            ensure!(seen.insert(trade.id), "CTP duplicate claimed trade identity");
            if let Some(order) = &owner
                && order.trade_ids().contains(&&trade.id)
            {
                ensure!(order.events_ref().iter().any(|event| matches!(event, OrderEventAny::Filled(fill)
                    if fill.trade_id == trade.id && fill.venue_order_id == venue && fill.account_id == account
                        && fill.instrument_id == id && fill.order_side == trade_side
                        && fill.last_qty.as_decimal() == Decimal::from(row.quantity))),
                    "CTP claimed close coverage conflicts with booked fill");
                continue;
            }
            if shared_external {
                let indexed = owner.as_ref().and_then(|order| cache.position_id(&order.client_order_id()).copied());
                if cache.resolve_oms_type_with_fallback(attributed, || OmsType::Hedging) != OmsType::Netting {
                    ensure!(indexed != Some(position_id), "CTP shared EXTERNAL position has conflicting Core OMS");
                    continue;
                }
                let reduce_only = offset != Offset::Open && owner.as_ref().is_none_or(|order| order.is_reduce_only());
                let target = netting_close_target(cache, account, id, attributed, trade_side, indexed, reduce_only);
                if target != Some(position_id) {
                    if offset == Offset::Open && !attributed.is_external()
                        && target == Some(PositionId::new(format!("{id}-{attributed}")))
                    {
                        own_openings.entry(attributed).and_modify(|at| *at = (*at).min(trade.at)).or_insert(trade.at);
                    }
                    continue;
                }
                ensure!(owner.as_ref().is_none_or(|order| order.position_id().is_none_or(|id| id == position_id)),
                    "CTP shared EXTERNAL close conflicts with Core position identity");
                if offset != Offset::Open && indexed.is_none() && !attributed.is_external() {
                    external_fallbacks.entry(attributed).and_modify(|at| *at = (*at).max(trade.at)).or_insert(trade.at);
                }
                if trade_side != side && !addition {
                    continue;
                }
            }
            if addition {
                let indexed = owner.as_ref().and_then(|order| cache.position_id(&order.client_order_id()).copied());
                let consistent = indexed.is_none_or(|target| target == position_id)
                    && owner.as_ref().is_none_or(|order| order.position_id().is_none_or(|target| target == position_id));
                if oms == OmsType::Hedging {
                    let no_flip = owner.as_ref().map(|order| cache.hedging_flip_position_ids(order.client_order_id()))
                        .transpose()?.flatten().is_none();
                    if indexed != Some(position_id) || !consistent || !no_flip {
                        competing_open = Some(competing_open.map_or(trade.at, |at: UnixNanos| at.min(trade.at)));
                        continue;
                    }
                } else if !consistent {
                    continue;
                }
                has_additions = true;
                batch_trades.push(PositionBatchTrade { trade, fallback_leaves: None });
                continue;
            }
            if oms == OmsType::Hedging {
                let indexed = owner.as_ref().and_then(|order| cache.position_id(&order.client_order_id()).copied());
                if let Some(order) = &owner {
                    ensure!(cache.hedging_flip_position_ids(order.client_order_id())?.is_none(),
                        "CTP external close has a prior Hedging flip");
                    ensure!(indexed.zip(order.position_id()).is_none_or(|(a, b)| a == b),
                        "CTP external close position identity conflicts with Core claim");
                }
                if indexed.is_some_and(|id| id != position_id)
                    || (offset == Offset::Open && indexed.is_none()) {
                    continue;
                }
                if indexed.is_none() {
                    let fallback = claimed_close_capacity(cache, account, id, strategy, side, trade.at, None)?;
                    ensure!(fallback.position_id == position_id
                        && owner.as_ref().is_none_or(|order| order.position_id().is_none_or(|id| id == position_id)),
                        "CTP external close position identity conflicts with Core claim");
                }
                ensure!(trade.at >= cache.position_ref(&position_id).context("Missing claimed Core position")?.ts_opened,
                    "CTP external close trade precedes claimed Core position");
                if indexed.is_none() {
                    ensure!(owner.as_ref().is_none_or(|order| order.is_reduce_only() && order.exec_spawn_id().is_none()),
                        "CTP Hedging close lacks standard reduce-only fallback");
                    // Core tests the whole remaining order before applying its first fill.
                    let leaves = owner.as_ref().map(|order| order.leaves_qty().as_decimal())
                        .or_else(|| orders.iter().find(|order| order.venue_order_id == venue)
                            .map(|order| order.quantity.as_decimal()))
                        .context("CTP Hedging close lacks full remaining order quantity")?;
                    let entry = fallback_orders.entry(venue).or_insert((leaves, Decimal::ZERO, trade.at));
                    entry.2 = entry.2.min(trade.at);
                    entry.1 = entry.1.checked_add(Decimal::from(row.quantity))
                        .context("CTP external close quantity overflow")?;
                    ensure!(entry.1 <= leaves, "CTP external close fills exceed remaining order quantity");
                    ensure!(offset != Offset::Open, "CTP claimed close conflicts with unapplied opposing native open");
                    batch_trades.push(PositionBatchTrade { trade, fallback_leaves: Some(leaves) });
                    continue;
                }
            }
            ensure!(offset != Offset::Open,
                "CTP claimed close conflicts with unapplied opposing native open");
            total = total.checked_add(Decimal::from(row.quantity))
                .context("CTP external close quantity overflow")?;
            batch_trades.push(PositionBatchTrade { trade, fallback_leaves: None });
        }
        ensure!(external_fallbacks.iter().all(|(strategy, last)| own_openings.get(strategy).is_none_or(|first| first > last)),
            "CTP shared EXTERNAL close has a competing strategy opening");
        ensure!(competing_open.is_none_or(|at| fallback_orders.values().all(|(_, _, first)| *first < at)),
            "CTP same-batch Hedging close has competing opening exposure");
        for (leaves, _, _) in fallback_orders.into_values() {
            total = total.checked_add(leaves).context("CTP external close quantity overflow")?;
        }
        if has_additions {
            validate_existing_batch_additions(cache, position_id, side, capacity, batch_trades)?;
        } else {
            ensure!(total <= capacity, "CTP external close fills exceed claimed Core {oms:?} position");
        }
    }
    Ok(())
}

/// Historical fill facts retain original evidence. Newly attributed external
/// closes require a safe current Core position association for application.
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
            canceled_fill_deltas, ..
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
    let mut claimed_capacity = HashMap::new();
    let mut same_batch_claims = HashSet::new();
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
        let strategy;
        let external_close;
        let mut linked_position = None;
        let mut indexed_position = None;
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
            strategy = order.strategy_id();
            external_close = order.init_event().reconciliation;
            if offset != Offset::Open && external_close {
                ensure!(order.is_reduce_only(), "CTP external close must retain native reduce-only terms");
                let indexed = cache.position_id(&owner).copied();
                let actual = order.position_id();
                ensure!(indexed.zip(actual).is_none_or(|(a, b)| a == b),
                    "CTP external close position identity conflicts with Core claim");
                linked_position = indexed.or(actual);
                indexed_position = indexed;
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
                matches!(selection, FillScope::ValidatedMass { .. }),
                "CTP fill report requires proven native order terms"
            );
            strategy = cache.external_order_claim(&id).unwrap_or_else(StrategyId::external);
            external_close = true;
        }
        if offset != Offset::Open && external_close {
            if client_order.is_none()
                && let FillScope::ValidatedMass { orders, .. } = &selection
                && cache.positions_refs(None, Some(&id), Some(&strategy), Some(&account), None).is_empty()
                && (cache.resolve_oms_type_with_fallback(strategy, || OmsType::Hedging) != OmsType::Netting
                    || strategy.is_external()
                    || !netting_close_target(cache, account, id, strategy, side, None, true)
                        .and_then(|id| cache.position_ref(&id)).is_some_and(|position| position.is_open())
                    || earlier_unmaterialized_open(cache, id, at, rows)?)
            {
                if same_batch_claims.insert((id, strategy)) {
                    validate_same_batch_closes(cache, account, strategy, id, rows, orders, observed)?;
                }
            } else {
                let capacity = claimed_close_capacity(cache, account, id, strategy, side, at, indexed_position)?;
                ensure!(linked_position.is_none_or(|position| position == capacity.position_id),
                    "CTP external close position identity conflicts with Core claim");
                claimed_capacity.insert((id, strategy, side, capacity.position_id), capacity);
            }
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
    ensure_claimed_close_coverage(ReportContext { cache, client, account }, rows, day, observed,
        match selection { FillScope::ValidatedMass { orders, .. } => orders, _ => &[] }, claimed_capacity)?;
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
            independent_query,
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
