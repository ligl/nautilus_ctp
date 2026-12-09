//! Projects complete CTP query batches into Nautilus execution reports.

mod history;
mod inventory;
mod position_detail;
#[cfg(unix)]
#[allow(dead_code)]
pub(super) mod virtual_recovery;

use std::collections::{HashMap, HashSet};

use inventory::InventoryJournal;

use anyhow::{Context, Result, ensure};
use jiff::civil::{Date, DateTime, Time};
use nautilus_common::cache::Cache;
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
    time::get_atomic_clock_realtime,
};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus, OrderType, PositionSide, TimeInForce},
    identifiers::{
        AccountId, ClientId, ClientOrderId, InstrumentId, PositionId, Symbol, TradeId, Venue, VenueOrderId,
    },
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{Currency, Money, Price, Quantity},
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange},
    config::{CtpSettledExecutionHistory, CtpSettledTradeFee},
    ctp_api::{
        CtpOrderSide, CtpPositionSide, ExecutionCoverage, Offset, OrderSnapshot, OrderState,
        PositionBucket, TradeSnapshot,
    },
};

type PositionKey = (InstrumentId, CtpPositionSide);
type Inventory = HashMap<(PositionKey, PositionBucket), i64>;

pub(super) fn build_mass_status(
    coverage: ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
    settled_fees: &[CtpSettledTradeFee],
    settled_history: Option<&CtpSettledExecutionHistory>,
) -> Result<ExecutionMassStatus> {
    coverage.ensure_admission()?;
    build_mass_status_inner(&coverage, cache, client_id, account, venue, settled_fees,
        settled_history, &HashMap::new())
}

/// Only the store can derive associations from the same current coverage and
/// original Core orders. Do not expose a caller-supplied association map.
#[cfg(unix)]
#[allow(dead_code)]
pub(super) fn build_recovered_mass_status(
    coverage: ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
    settled_fees: &[CtpSettledTradeFee],
    settled_history: Option<&CtpSettledExecutionHistory>,
    store: &super::intent_store::IntentStore,
    exchanges: &[CtpExchange],
) -> Result<ExecutionMassStatus> {
    coverage.ensure_admission()?;
    let associations = store.verified_orders_with_history(&coverage, cache, client_id, account, exchanges,
        settled_history.map(|history| &history.report), None)?;
    let report = build_mass_status_inner(&coverage, cache, client_id, account, venue,
        settled_fees, settled_history, &associations)?;
    ensure_cache_covered_inner(cache, &report, &associations)?;
    coverage.ensure_current()?;
    Ok(report)
}

fn build_mass_status_inner(
    coverage: &ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
    settled_fees: &[CtpSettledTradeFee],
    settled_history: Option<&CtpSettledExecutionHistory>,
    associations: &HashMap<VenueOrderId, ClientOrderId>,
) -> Result<ExecutionMassStatus> {
    ensure!(
        venue == Venue::from("CTP") && account.get_issuer() == venue,
        "CTP mass status must use the provider account identity"
    );
    coverage.ensure_current()?;
    let day = ensure_single_trading_day(coverage)?;
    let observed = get_atomic_clock_realtime().get_time_ns();
    let mut archive = settled_history
        .map(|history| {
            ensure!(history.report.client_id == client_id, "CTP settled history belongs to another client");
            history::read(history, cache, account, venue, day, observed)
        })
        .transpose()?
        .unwrap_or_default();
    if !associations.is_empty() {
        for order in &mut archive.orders {
            let id = associations.get(&order.venue_order_id).copied()
                .context("Unattributed prior-day CTP order")?;
            ensure!(order.client_order_id.is_none_or(|owner| owner == id), "Historical CTP order owner conflict");
            order.client_order_id = Some(id);
        }
        for fill in &mut archive.fills {
            let id = associations.get(&fill.venue_order_id).copied()
                .context("Unattributed prior-day CTP fill")?;
            ensure!(fill.client_order_id.is_none_or(|owner| owner == id), "Historical CTP fill owner conflict");
            fill.client_order_id = Some(id);
        }
    }
    let mut orders = HashMap::new();
    let mut local_ids = HashSet::new();
    let mut order_reports = Vec::with_capacity(coverage.orders.len());
    for row in &coverage.orders {
        let mut report = order_report(row, account, observed, cache)?;
        report.client_order_id = associations.get(&report.venue_order_id).copied();
        // Scoped to the already bound account and current trading day.
        // A missing local identity is permissible only for this read-only
        // venue-ID recovery path; it cannot authorize future commands.
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(local_ids.insert(&row.local), "CTP local order identity maps to multiple venue orders");
        }
        ensure!(
            orders
                .insert(report.venue_order_id, (row, order_reports.len()))
                .is_none(),
            "CTP returned a duplicate order identity"
        );
        order_reports.push(report);
    }
    let mut fees = HashMap::new();
    for fee in settled_fees {
        ensure!(
            fees.insert(
                (
                    fee.instrument_id,
                    fee.trading_day.as_str(),
                    fee.trade_id.as_str()
                ),
                fee
            )
            .is_none(),
            "Duplicate CTP settlement trade fee"
        );
    }

    let mut filled: HashMap<VenueOrderId, i64> = HashMap::new();
    let mut seen = HashSet::new();
    let mut journal = InventoryJournal::new(archive.carried);
    let mut fill_reports = Vec::with_capacity(coverage.trades.len());
    for row in &coverage.trades {
        ensure!(
            row.speculative && row.quantity > 0,
            "Invalid CTP trade volume or hedge flag"
        );
        let instrument = instrument_id(&row.instrument, &row.exchange)?;
        ensure!(
            instrument.venue == Venue::from(CtpExchange::Shfe),
            "CTP filled-order recovery is currently validated for SHFE"
        );
        let order_id = order_id(instrument, &row.trading_day, &row.system_id)?;
        let (order, index) = orders
            .get(&order_id)
            .context("CTP trade has no matched order in the query batch")?;
        let report = &mut order_reports[*index];
        let fee = fees.get(&(instrument, row.trading_day.as_str(), row.trade_id.as_str()))
            .with_context(|| format!("Missing settled per-trade CTP commission for {instrument} on {} trade {}",
                row.trading_day, row.trade_id))?;
        let offset = if order.offset == Some(Offset::Close) {
            ensure!(settled_history.is_some() && associations.contains_key(&order_id),
                "Ambiguous CTP close requires attributed settled history");
            resolve_terminal_close_yesterday(coverage, order)?
        } else {
            order.offset.context("Unsupported CTP fill offset")?
        };
        let fill = if order.offset == Some(Offset::Close) {
            trade_report_with_offset(row, order, report, fee, cache, observed, offset)?
        } else {
            trade_report(row, order, report, fee, cache, observed)?
        };
        ensure!(seen.insert(fill.trade_id), "CTP returned a duplicate trade identity");
        if report.order_status != OrderStatus::Canceled {
            report.ts_last = report.ts_last.max(fill.ts_event);
        }
        let bucket = match offset {
            Offset::Open | Offset::CloseToday => PositionBucket::Today,
            Offset::CloseYesterday => PositionBucket::Yesterday,
            Offset::Close => anyhow::bail!("SHFE close requires an explicit position date bucket"),
        };
        let side = row.side.context("Unknown CTP fill direction")?;
        let position = (instrument, position_side(side, offset));
        *filled.entry(order_id).or_default() += i64::from(row.quantity);
        let delta = if offset == Offset::Open { row.quantity } else { -row.quantity };
        journal.record(fill.ts_event, (position, bucket), i64::from(delta))?;
        fill_reports.push(fill);
    }
    for (order_id, (row, _)) in orders {
        ensure!(
            filled.get(&order_id).copied().unwrap_or_default() == i64::from(row.traded),
            "CTP cumulative order quantity disagrees with matched trade rows"
        );
    }

    let changes = journal.finish()?;
    inventory::verify_close_reservations(coverage, &changes)?;
    let position_reports = position_reports(coverage, &changes, cache, account, observed)?;
    position_detail::verify(coverage, &changes, &order_reports, &fill_reports, &archive.orders, &archive.fills)?;
    coverage.ensure_current()?;
    order_reports.extend(archive.orders);
    fill_reports.extend(archive.fills);
    order_reports.sort_by_key(|order| (order.ts_accepted, order.venue_order_id));
    fill_reports.sort_by_key(|fill| (fill.ts_event, fill.trade_id));
    let mut mass = ExecutionMassStatus::new(client_id, account, venue, observed, None);
    mass.add_order_reports(order_reports);
    mass.add_fill_reports(fill_reports);
    mass.add_position_reports(position_reports);
    Ok(mass)
}

pub(super) struct RecoveryBaseline {
    report: ExecutionMassStatus,
    instruments: Vec<InstrumentAny>,
}

impl RecoveryBaseline {
    pub fn new(report: &ExecutionMassStatus, cache: &Cache) -> Result<Self> {
        let ids: HashSet<_> = report
            .order_reports()
            .values()
            .map(|row| row.instrument_id)
            .collect();
        let instruments = ids
            .into_iter()
            .map(|id| contract(cache, id).cloned())
            .collect::<Result<_>>()?;
        Ok(Self {
            report: report.clone(),
            instruments,
        })
    }

    pub fn verify(
        &self,
        coverage: ExecutionCoverage,
        settled_fees: &[CtpSettledTradeFee],
        settled_history: Option<&CtpSettledExecutionHistory>,
    ) -> Result<ExecutionMassStatus> {
        let mut cache = Cache::default();
        for instrument in &self.instruments {
            cache.add_instrument(instrument.clone())?;
        }
        let old = &self.report;
        let fresh = build_mass_status(
            coverage,
            &cache,
            old.client_id,
            old.account_id,
            old.venue,
            settled_fees,
            settled_history,
        )?;
        ensure!(
            reports_match(old, &fresh),
            "CTP execution changed during disconnection and requires full reconciliation"
        );
        Ok(fresh)
    }
}

fn reports_match(old: &ExecutionMassStatus, new: &ExecutionMassStatus) -> bool {
    let mut old_orders = old.order_reports();
    let mut new_orders = new.order_reports();
    if old_orders.len() != new_orders.len() {
        return false;
    }
    for (id, left) in &mut old_orders {
        let Some(right) = new_orders.get_mut(id) else {
            return false;
        };
        left.report_id = right.report_id;
        left.ts_init = right.ts_init;
        if left != right {
            return false;
        }
    }

    let mut old_fills = old.fill_reports();
    let mut new_fills = new.fill_reports();
    if old_fills.len() != new_fills.len() {
        return false;
    }
    for (id, left) in &mut old_fills {
        let Some(right) = new_fills.get_mut(id) else {
            return false;
        };
        if left.len() != right.len() {
            return false;
        }
        left.sort_by_key(|fill| fill.trade_id);
        right.sort_by_key(|fill| fill.trade_id);
        for (left, right) in left.iter_mut().zip(right) {
            left.report_id = right.report_id;
            left.ts_init = right.ts_init;
            if left != right {
                return false;
            }
        }
    }

    let mut old_positions = old.position_reports();
    let mut new_positions = new.position_reports();
    if old_positions.len() != new_positions.len() {
        return false;
    }
    for (id, left) in &mut old_positions {
        let Some(right) = new_positions.get_mut(id) else {
            return false;
        };
        if left.len() != right.len() {
            return false;
        }
        left.sort_by_key(|position| position.venue_position_id);
        right.sort_by_key(|position| position.venue_position_id);
        for (left, right) in left.iter_mut().zip(right) {
            left.report_id = right.report_id;
            left.ts_init = right.ts_init;
            left.ts_last = right.ts_last;
            if left != right {
                return false;
            }
        }
    }
    true
}

/// Unassigned active orders cannot be silently excluded by an account index.
/// A known different client can own an unassigned order; otherwise a domestic
/// futures order without an account is ambiguous. A known CTP client with a
/// different account also requires explicit migration/reconciliation.
fn ensure_order_ownership(cache: &Cache, account: AccountId, client: ClientId) -> Result<()> {
    for order in cache
        .orders_open_refs(None, None, None, None, None)
        .into_iter()
        .chain(cache.orders_inflight_refs(None, None, None, None, None))
    {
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
                || CtpExchange::try_from(order.instrument_id().venue).is_err(),
            "Cached domestic futures order has ambiguous account ownership"
        );
    }
    Ok(())
}

pub(super) fn ensure_cache_flat(cache: &Cache, account: AccountId, client: ClientId) -> Result<()> {
    ensure_order_ownership(cache, account, client)?;
    ensure!(
        cache.orders_open_refs(None, None, None, Some(&account), None).is_empty()
            && cache.orders_inflight_refs(None, None, None, Some(&account), None).is_empty()
            && cache.positions_open_refs(None, None, None, Some(&account), None).is_empty(),
        "CTP recovery cannot restore cached open execution state without matching persisted history"
    );
    Ok(())
}

pub(super) fn ensure_cache_covered(cache: &Cache, report: &ExecutionMassStatus) -> Result<()> {
    ensure_cache_covered_inner(cache, report, &HashMap::new())
}

fn ensure_cache_covered_inner(cache: &Cache, report: &ExecutionMassStatus,
    associations: &HashMap<VenueOrderId, ClientOrderId>) -> Result<()> {
    ensure_order_ownership(cache, report.account_id, report.client_id)?;
    let account = Some(&report.account_id);
    let orders = report.order_reports();
    let fills = report.fill_reports();
    let positions = report.position_reports();
    let recovered: HashMap<_, _> = associations.iter().map(|(venue, client)| (*client, *venue)).collect();
    ensure!(recovered.len() == associations.len(), "Duplicate recovered CTP client order identity");
    for (venue, client) in associations {
        let row = orders.get(venue).context("Verified CTP order absent from mass status")?;
        ensure!(row.client_order_id == Some(*client)
            && fills.get(venue).is_none_or(|rows| rows.iter().all(|fill| fill.client_order_id == Some(*client))),
            "CTP recovered report identity mismatch");
    }

    for order in cache
        .orders_open_refs(None, None, None, account, None)
        .into_iter()
        .chain(cache.orders_inflight_refs(None, None, None, account, None))
    {
        let venue_id = match order.venue_order_id() {
            Some(id) => id,
            None => {
                ensure!(order.status() == OrderStatus::Submitted
                    && cache.client_id(&order.client_order_id()) == Some(&report.client_id),
                    "Cached CTP order has no verified venue identity");
                recovered.get(&order.client_order_id()).copied()
                    .context("Cached CTP order has no verified venue identity")?
            }
        };
        let row = orders
            .get(&venue_id)
            .context("Cached active CTP order is absent from the query batch")?;
        ensure!(
            row.instrument_id == order.instrument_id() && row.filled_qty >= order.filled_qty(),
            "CTP query disagrees with the cached active order"
        );
        let order_fills = fills.get(&venue_id);
        ensure!(
            order
                .trade_ids()
                .iter()
                .all(|id| order_fills
                    .is_some_and(|rows| rows.iter().any(|fill| &fill.trade_id == *id))),
            "CTP query does not cover cached order fills"
        );
    }

    for position in cache.positions_open_refs(None, None, None, account, None) {
        let row = positions
            .get(&position.instrument_id)
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.venue_position_id == Some(position.id))
            })
            .context("Cached CTP position has no matching verified opening history")?;
        ensure!(
            row.signed_decimal_qty == position.signed_decimal_qty(),
            "Cached CTP position changed and requires full history reconciliation"
        );
        ensure!(
            position.trade_ids.iter().all(|id| fills
                .values()
                .flatten()
                .any(|fill| fill.venue_position_id == Some(position.id) && fill.trade_id == *id)),
            "CTP query does not cover cached position fills"
        );
    }
    Ok(())
}

fn ensure_single_trading_day(coverage: &ExecutionCoverage) -> Result<&str> {
    let day = coverage.login_trading_day.as_str();
    trading_date(day)?;
    let rows = coverage
        .orders.iter().map(|row| row.trading_day.as_str())
        .chain(coverage.trades.iter().map(|row| row.trading_day.as_str()))
        .chain(
            coverage
                .positions
                .iter()
                .filter(|row| row.has_exposure())
                .map(|row| row.trading_day.as_str()),
        );
    ensure!(
        rows.into_iter().all(|row_day| row_day == day),
        "CTP reconciliation batch spans trading days"
    );
    Ok(day)
}

pub(super) fn ensure_order_only(coverage: &ExecutionCoverage) -> Result<()> {
    coverage.ensure_admission()?;
    ensure!(coverage.position_details.iter().all(|row| row.remaining == 0 && row.closed >= 0), "CTP empty recovery contains active or invalid position details");
    let positions = coverage
        .positions
        .iter()
        .filter(|row| row.has_exposure())
        .count();
    ensure!(
        positions == 0 && coverage.trades.is_empty(),
        "CTP execution recovery requires an empty position and trade state: positions={positions}, orders={}, trades={}",
        coverage.orders.len(),
        coverage.trades.len()
    );
    Ok(())
}

pub(super) fn instrument_id(
    symbol: &str,
    exchange: &Result<CtpExchange, UnknownCtpExchange>,
) -> Result<InstrumentId> {
    let venue = Venue::from(
        *exchange
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    );
    ensure!(
        !symbol.is_empty() && symbol.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "Invalid CTP futures instrument code"
    );
    Ok(InstrumentId::new(Symbol::new_checked(symbol)?, venue))
}

fn contract(cache: &Cache, id: InstrumentId) -> Result<&InstrumentAny> {
    let instrument = cache
        .instrument(&id)
        .with_context(|| format!("Missing CTP execution instrument {id}"))?;
    ensure!(
        matches!(instrument, InstrumentAny::FuturesContract(_)),
        "CTP reconciliation requires a futures contract"
    );
    Ok(instrument)
}

fn valid_native_id(id: &str, label: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b':'),
        "Invalid CTP {label}"
    );
    Ok(())
}

fn trading_date(value: &str) -> Result<Date> {
    ensure!(
        value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()),
        "Invalid CTP date"
    );
    Ok(Date::strptime("%Y%m%d", value)?)
}

pub(super) fn order_id(instrument: InstrumentId, day: &str, id: &str) -> Result<VenueOrderId> {
    trading_date(day)?;
    valid_native_id(id, "OrderSysID")?;
    Ok(VenueOrderId::new_checked(format!(
        "{instrument}:{day}:{id}"
    ))?)
}

fn event_time(date: &str, time: &str) -> Result<UnixNanos> {
    let time = Time::strptime("%H:%M:%S", time)?;
    let zoned =
        DateTime::from_parts(trading_date(date)?, time).to_zoned(get_timezone("Asia/Shanghai")?)?;
    Ok(try_datetime_to_unix_nanos(zoned.timestamp())?)
}

fn checked_price(value: Option<Decimal>, instrument: &InstrumentAny) -> Result<Price> {
    let value = value.context("Invalid CTP price")?;
    let tick = instrument.price_increment().as_decimal();
    ensure!(
        value > Decimal::ZERO && value % tick == Decimal::ZERO,
        "CTP price does not match the instrument tick"
    );
    Ok(Price::from_decimal_dp(value, instrument.price_precision())?)
}

pub(super) fn nautilus_side(side: CtpOrderSide) -> OrderSide {
    match side {
        CtpOrderSide::Buy => OrderSide::Buy,
        CtpOrderSide::Sell => OrderSide::Sell,
    }
}

fn position_side(side: CtpOrderSide, offset: Offset) -> CtpPositionSide {
    match (side, offset) {
        (CtpOrderSide::Buy, Offset::Open)
        | (CtpOrderSide::Sell, Offset::Close | Offset::CloseToday | Offset::CloseYesterday) => {
            CtpPositionSide::Long
        }
        _ => CtpPositionSide::Short,
    }
}

fn position_id(account: AccountId, (id, side): PositionKey) -> Result<PositionId> {
    let side = match side {
        CtpPositionSide::Long => "LONG",
        CtpPositionSide::Short => "SHORT",
    };
    Ok(PositionId::new_checked(format!("{account}:{id}:{side}"))?)
}

pub(super) fn order_report(
    row: &OrderSnapshot,
    account: AccountId,
    observed: UnixNanos,
    cache: &Cache,
) -> Result<OrderStatusReport> {
    let instrument_id = instrument_id(&row.instrument, &row.exchange)?;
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
    let status = match row.state {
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
    let shfe = instrument_id.venue == Venue::from(CtpExchange::Shfe);
    ensure!(
        shfe || (offset == Offset::Open && status == OrderStatus::Accepted),
        "CTP terminal order and close recovery is currently validated for SHFE"
    );
    let accepted = event_time(&row.insert_date, &row.insert_time)?;
    let mut last = accepted;
    if status == OrderStatus::Canceled {
        last = event_time(&row.insert_date, &row.cancel_time)?;
        ensure!(
            last >= accepted,
            "CTP cancellation requires its calendar date"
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
        order_id(instrument_id, &row.trading_day, &row.system_id)?,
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
    .with_price(checked_price(row.price, contract(cache, instrument_id)?)?);
    if shfe {
        report.venue_position_id = Some(position_id(
            account,
            (instrument_id, position_side(side, offset)),
        )?);
        report.reduce_only = offset != Offset::Open;
    }
    Ok(report)
}

/// Resolve only a terminal ambiguous Close when conservation excludes
/// ANY ambiguous close quantity from today's inventory on its consumed side:
/// observed_today = explicit_opens - explicit_close_today - ambiguous_today.
/// All lots are positive, so equality to the explicit net implies every
/// ambiguous close on this side consumed Yesterday. The caller must still
/// prove original CloseYesterday intents, complete matched trades, archived
/// opening balance, nonnegative chronological inventory and opening details.
pub(super) fn resolve_terminal_close_yesterday(coverage: &ExecutionCoverage, row: &OrderSnapshot) -> Result<Offset> {
    coverage.ensure_current()?;
    ensure!(row.offset == Some(Offset::Close) && row.traded > 0
        && matches!(row.state, Some(OrderState::Filled | OrderState::Canceled)),
        "Ambiguous CTP close lacks a terminal executed offset proof");
    let instrument = instrument_id(&row.instrument, &row.exchange)?;
    ensure!(instrument.venue == Venue::from(CtpExchange::Shfe), "Ambiguous CTP close is outside SHFE");
    let side = row.side.context("Missing ambiguous CTP close direction")?;
    let position = position_side(side, Offset::CloseYesterday);
    let mut explicit_today = 0_i64;
    for trade in &coverage.trades {
        if instrument_id(&trade.instrument, &trade.exchange)? != instrument { continue; }
        let direction = trade.side.context("Missing direction in CTP close bucket proof")?;
        let offset = trade.offset.context("Missing offset in CTP close bucket proof")?;
        if position_side(direction, offset) != position { continue; }
        ensure!(trade.speculative && trade.quantity > 0 && trade.trading_day == coverage.login_trading_day,
            "Invalid CTP trade in close bucket proof");
        let delta = match offset {
            Offset::Open => i64::from(trade.quantity),
            Offset::CloseToday => -i64::from(trade.quantity),
            Offset::CloseYesterday | Offset::Close => 0,
        };
        explicit_today = explicit_today.checked_add(delta).context("CTP today bucket overflow")?;
    }
    let mut actual_today = None;
    for holding in &coverage.positions {
        if !holding.has_exposure() || instrument_id(&holding.instrument, &holding.exchange)? != instrument
            || holding.side != Some(position) { continue; }
        ensure!(holding.speculative && holding.quantity >= 0
            && holding.trading_day == coverage.login_trading_day, "Invalid CTP holding in close bucket proof");
        match holding.bucket {
            Some(PositionBucket::Today) => {
                ensure!(holding.today == holding.quantity && actual_today.replace(i64::from(holding.quantity)).is_none(),
                    "Duplicate or inconsistent CTP today bucket");
            }
            Some(PositionBucket::Yesterday) => ensure!(holding.today == 0, "Inconsistent CTP carried bucket"),
            None => anyhow::bail!("Missing CTP close position date bucket"),
        }
    }
    ensure!(explicit_today >= 0 && explicit_today == actual_today.unwrap_or_default(),
        "Ambiguous CTP close cannot exclude consumption of today's inventory");
    coverage.ensure_current()?;
    Ok(Offset::CloseYesterday)
}

/// Shared economic mapping for recovery and private execution. The caller
/// supplies an independently established original order and settled fee row;
/// a rate, cumulative VolumeTraded or an estimated commission is not a fill.
pub(super) fn trade_report(
    row: &TradeSnapshot, order: &OrderSnapshot, report: &OrderStatusReport,
    fee: &CtpSettledTradeFee, cache: &Cache, observed: UnixNanos,
) -> Result<FillReport> {
    let offset = row.offset.context("Unsupported CTP fill offset")?;
    trade_report_with_offset(row, order, report, fee, cache, observed, offset)
}

fn trade_report_with_offset(
    row: &TradeSnapshot, order: &OrderSnapshot, report: &OrderStatusReport,
    fee: &CtpSettledTradeFee, cache: &Cache, observed: UnixNanos, offset: Offset,
) -> Result<FillReport> {
    let trade = trade_economics_with_offset(row, order, report, cache, observed, offset)?;
    let commission = trade.settled_commission(row, fee)?;
    Ok(FillReport::new(trade.account_id, trade.instrument_id, trade.venue_order_id, trade.trade_id,
        trade.order_side, trade.last_qty, trade.last_px, commission,
        LiquiditySide::NoLiquiditySide, report.client_order_id, Some(trade.physical_position_id),
        trade.ts_event, trade.ts_init, None))
}

/// Transient validated economic facts, independent of fee availability.
/// FillReport requires a Money; do not construct one with a fake zero.
pub(super) struct TradeEconomics {
    pub account_id: AccountId,
    pub instrument_id: InstrumentId,
    pub venue_order_id: VenueOrderId,
    pub trade_id: TradeId,
    pub order_side: OrderSide,
    pub last_qty: Quantity,
    pub last_px: Price,
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
    physical_position_id: PositionId,
}

impl TradeEconomics {
    pub(super) fn settled_commission(&self, row: &TradeSnapshot, fee: &CtpSettledTradeFee) -> Result<Money> {
        ensure!(fee.instrument_id == self.instrument_id && fee.trading_day == row.trading_day
            && fee.trade_id == row.trade_id && fee.order_system_id == row.system_id
            && fee.quantity == row.quantity as u32 && fee.price == self.last_px.as_decimal()
            && fee.commission_cny >= Decimal::ZERO, "CTP settlement row disagrees with the trade");
        Ok(Money::from_decimal_exact(fee.commission_cny, Currency::CNY())?)
    }

    #[cfg(unix)]
    pub(super) fn matches_applied(&self, event: &nautilus_model::events::OrderFilled, client: ClientOrderId) -> bool {
        event.client_order_id == client && event.account_id == self.account_id
            && event.instrument_id == self.instrument_id && event.venue_order_id == self.venue_order_id
            && event.trade_id == self.trade_id && event.order_side == self.order_side
            && event.last_qty == self.last_qty && event.last_px == self.last_px
            && event.ts_event == self.ts_event
    }
}

#[cfg(unix)]
pub(super) fn trade_economics(
    row: &TradeSnapshot, order: &OrderSnapshot, report: &OrderStatusReport,
    cache: &Cache, observed: UnixNanos,
) -> Result<TradeEconomics> {
    let offset = row.offset.context("Unsupported CTP fill offset")?;
    trade_economics_with_offset(row, order, report, cache, observed, offset)
}

fn trade_economics_with_offset(
    row: &TradeSnapshot, order: &OrderSnapshot, report: &OrderStatusReport,
    cache: &Cache, observed: UnixNanos, offset: Offset,
) -> Result<TradeEconomics> {
    ensure!(row.speculative && row.quantity > 0, "Invalid CTP trade volume or hedge flag");
    let instrument = instrument_id(&row.instrument, &row.exchange)?;
    let venue_order_id = order_id(instrument, &row.trading_day, &row.system_id)?;
    ensure!(instrument.venue == Venue::from(CtpExchange::Shfe)
        && instrument == report.instrument_id && venue_order_id == report.venue_order_id
        && order.side == row.side && order.offset == row.offset,
        "CTP order and trade identity, direction or offset disagree");
    if !row.order_ref.is_empty() && !order.local.order_ref.is_empty() {
        ensure!(row.order_ref == order.local.order_ref, "CTP order and trade OrderRef disagree");
    }
    ensure!(offset != Offset::Close
        && (row.offset == Some(offset)
            || (row.offset == Some(Offset::Close) && offset == Offset::CloseYesterday)),
        "SHFE close requires an explicit or independently resolved position date bucket");
    let side = row.side.context("Unknown CTP fill direction")?;
    let price = checked_price(row.price, contract(cache, instrument)?)?;
    let limit = report.price.context("Missing CTP order limit price")?;
    ensure!(matches!(side, CtpOrderSide::Buy) && price <= limit
        || matches!(side, CtpOrderSide::Sell) && price >= limit, "CTP fill violates the order limit");
    valid_native_id(&row.trade_id, "TradeID")?;
    let trade_id = TradeId::new_checked(format!("{instrument}:{}:{}", row.trading_day, row.trade_id))?;
    let event = event_time(&row.date, &row.time)?;
    ensure!(event >= report.ts_accepted && event <= observed, "CTP trade time is outside the order lifetime");
    if report.order_status == OrderStatus::Canceled {
        ensure!(event <= report.ts_last, "CTP fill time is after cancellation");
    }
    Ok(TradeEconomics {
        account_id: report.account_id, instrument_id: instrument, venue_order_id, trade_id,
        order_side: nautilus_side(side), last_qty: Quantity::from(row.quantity as u64), last_px: price,
        ts_event: event, ts_init: observed,
        physical_position_id: position_id(report.account_id, (instrument, position_side(side, offset)))?,
    })
}

fn position_reports(
    coverage: &ExecutionCoverage,
    changes: &Inventory,
    cache: &Cache,
    account: AccountId,
    observed: UnixNanos,
) -> Result<Vec<PositionStatusReport>> {
    let mut quantities = HashMap::new();
    let mut buckets = Inventory::new();
    for row in coverage.positions.iter().filter(|row| row.has_exposure()) {
        let id = instrument_id(&row.instrument, &row.exchange)?;
        ensure!(
            id.venue == Venue::from(CtpExchange::Shfe) && row.speculative,
            "Unsupported CTP position route or hedge flag"
        );
        contract(cache, id)?;
        let side = row.side.context("Unknown CTP position direction")?;
        let bucket = row.bucket.context("Missing SHFE position date bucket")?;
        trading_date(&row.trading_day)?;
        ensure!(
            row.quantity >= 0
                && row.long_frozen >= 0
                && row.short_frozen >= 0
                && row.today
                    == if bucket == PositionBucket::Today {
                        row.quantity
                    } else {
                        0
                    },
            "Inconsistent SHFE position date bucket"
        );
        ensure!(
            buckets
                .insert(((id, side), bucket), i64::from(row.quantity))
                .is_none(),
            "Duplicate SHFE position bucket in the query"
        );
        *quantities.entry((id, side)).or_insert(0_i64) += i64::from(row.quantity);
    }
    for (key, change) in changes {
        ensure!(
            *change >= 0 && buckets.get(key).copied().unwrap_or_default() == *change,
            "CTP position bucket is inconsistent with complete matched fill history"
        );
    }
    for (key, quantity) in &buckets {
        ensure!(
            changes.get(key).copied().unwrap_or_default() == *quantity,
            "CTP position has no verified opening history"
        );
    }
    quantities
        .into_iter()
        .filter(|(_, quantity)| *quantity > 0)
        .map(|(key, quantity)| {
            let side = match key.1 {
                CtpPositionSide::Long => PositionSide::Long,
                CtpPositionSide::Short => PositionSide::Short,
            };
            Ok(PositionStatusReport::new(
                account,
                key.0,
                side,
                Quantity::from(quantity as u64),
                observed,
                observed,
                None,
                Some(position_id(account, key)?),
                None,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::{
        common::parse::{CtpInstrument, parse_future},
        ctp_api::{PositionDetailSnapshot, PositionSnapshot, TradeSnapshot, TraderHealth},
    };

    fn snapshot(
        day: &str,
        date: &str,
        row: &str,
        side: CtpOrderSide,
        offset: Offset,
    ) -> ExecutionCoverage {
        let price = Decimal::from(3179);
        ExecutionCoverage::for_test(
            day.into(),
            vec![],
            vec![OrderSnapshot {
                local: crate::ctp_api::LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: row.into() },
                order_status: b'0' as i8,
                order_submit_status: b'3' as i8,
                exchange: Ok(CtpExchange::Shfe),
                instrument: "hc2701".into(),
                system_id: row.into(),
                side: Some(side),
                state: Some(OrderState::Filled),
                offset: Some(offset),
                is_speculative_limit_day: true,
                quantity: 1,
                traded: 1,
                remaining: 0,
                price: Some(price),
                insert_date: date.into(),
                insert_time: "21:00:47".into(),
                cancel_time: String::new(),
                trading_day: day.into(),
            }],
            vec![TradeSnapshot {
                exchange: Ok(CtpExchange::Shfe),
                instrument: "hc2701".into(),
                system_id: row.into(),
                trade_id: "73".into(),
                order_ref: row.into(),
                side: Some(side),
                offset: Some(offset),
                speculative: true,
                quantity: 1,
                price: Some(price),
                date: date.into(),
                time: "21:00:48".into(),
                trading_day: day.into(),
            }],
            TraderHealth::for_test(),
        )
    }

    fn fixture() -> (Cache, InstrumentId, AccountId, Vec<CtpSettledTradeFee>) {
        let contract = parse_future(
            CtpInstrument {
                instrument_id: "hc2701",
                exchange_id: "SHFE",
                product_id: "hc",
                product_class: "1",
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            UnixNanos::default(),
            UnixNanos::default(),
        )
        .unwrap();
        let id = contract.id;
        let mut cache = Cache::default();
        cache.add_instrument(contract.into()).unwrap();
        let fees = [("20261130", "41"), ("20261201", "42")]
            .into_iter()
            .map(|(day, order)| CtpSettledTradeFee {
                instrument_id: id,
                trading_day: day.into(),
                trade_id: "73".into(),
                order_system_id: order.into(),
                quantity: 1,
                price: Decimal::from(3179),
                commission_cny: Decimal::new(318, 2),
            })
            .collect();
        (cache, id, AccountId::from("CTP-TEST"), fees)
    }

    fn carried_open() -> ExecutionCoverage {
        let mut coverage = snapshot(
            "20261130",
            "20261127",
            "41",
            CtpOrderSide::Sell,
            Offset::Open,
        );
        coverage.positions.push(PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe),
            instrument: "hc2701".into(),
            side: Some(CtpPositionSide::Short),
            bucket: Some(PositionBucket::Today),
            speculative: true,
            quantity: 1,
            today: 1,
            long_frozen: 0,
            short_frozen: 0,
            trading_day: "20261130".into(),
        });
        coverage.position_details.push(PositionDetailSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "hc2701".into(),
            side: Some(CtpOrderSide::Sell), speculative: true, trade_type: b'0' as i8,
            spec_posi_type: b'#' as i8, combination: String::new(), trade_id: "73".into(),
            open_date: "20261130".into(), trading_day: "20261130".into(),
            remaining: 1, closed: 0, open_price: Some(Decimal::from(3179)),
        });
        coverage
    }

    #[rstest]
    #[case::carried_only_close(false, false, true)]
    #[case::same_net_wrong_bucket(true, false, false)]
    #[case::missing_opening_detail(false, true, false)]
    fn normalized_terminal_close_with_mixed_date_inventory(
        #[case] wrong_bucket: bool, #[case] missing_detail: bool, #[case] valid: bool,
    ) {
        let (cache, instrument, account, mut fees) = fixture();
        let client = ClientId::from("CTP");
        let venue = Venue::from("CTP");
        let day = "20261201";
        let history = CtpSettledExecutionHistory {
            for_trading_day: day.into(),
            report: build_mass_status(carried_open(), &cache, client, account, venue, &fees, None).unwrap(),
        };
        let mut batch = snapshot(day, "20261130", "42", CtpOrderSide::Buy, Offset::Close);
        let mut opening = snapshot(day, "20261130", "43", CtpOrderSide::Sell, Offset::Open);
        opening.trades[0].trade_id = "74".into();
        opening.orders[0].insert_time = "21:00:45".into();
        opening.trades[0].time = "21:00:46".into();
        batch.orders.extend(opening.orders);
        batch.trades.extend(opening.trades);
        let mut opening_fee = fees[1].clone();
        opening_fee.trade_id = "74".into();
        opening_fee.order_system_id = "43".into();
        fees.push(opening_fee);

        // Both old and new short inventory existed before the close. With
        // equal final aggregate quantity, only the date bucket and lot detail
        // can distinguish consuming the new opening from the carried lot.
        let mut retained = carried_open();
        retained.positions[0].trading_day = day.into();
        if wrong_bucket {
            retained.positions[0].bucket = Some(PositionBucket::Yesterday);
            retained.positions[0].today = 0;
        } else {
            retained.position_details[0].open_date = day.into();
            retained.position_details[0].trade_id = "74".into();
        }
        retained.position_details[0].trading_day = day.into();
        batch.positions.extend(retained.positions);
        if !missing_detail { batch.position_details.extend(retained.position_details); }
        // Direct physical-builder test: the real IntentStore association
        // boundary is exercised by the two-strategy rollover tests.
        let associations = HashMap::from([
            (order_id(instrument, "20261130", "41").unwrap(), ClientOrderId::from("OLD-OPEN")),
            (order_id(instrument, day, "42").unwrap(), ClientOrderId::from("CLOSE-YESTERDAY")),
            (order_id(instrument, day, "43").unwrap(), ClientOrderId::from("NEW-OPEN")),
        ]);
        let result = build_mass_status_inner(&batch, &cache, client, account, venue, &fees, Some(&history), &associations);
        assert_eq!(result.is_ok(), valid, "{result:?}");
        if let Ok(report) = result {
            assert_eq!(report.fill_reports().values().flatten().count(), 3);
            assert_eq!(report.position_reports()[&instrument][0].signed_decimal_qty, -Decimal::ONE);
            assert_eq!(batch.orders[0].offset, Some(Offset::Close));
            assert_eq!(batch.trades[0].offset, Some(Offset::Close));
        }
    }

    #[rstest]
    fn archived_open_is_required_to_reconcile_close_yesterday() {
        let (cache, instrument, account, fees) = fixture();
        let client = ClientId::from("CTP");
        let day = "20261201";
        let archived = build_mass_status(
            carried_open(),
            &cache,
            client,
            account,
            Venue::from("CTP"),
            &fees,
            None,
        )
        .unwrap();
        let current = || {
            snapshot(
                day,
                "20261130",
                "42",
                CtpOrderSide::Buy,
                Offset::CloseYesterday,
            )
        };
        assert!(
            build_mass_status(
                current(),
                &cache,
                client,
                account,
                Venue::from("CTP"),
                &fees,
                None
            )
            .is_err()
        );
        // A matching terminal position and trade total are not enough:
        // historical orders/fills must satisfy the same economic constraints
        // as current native rows before they can supply carried inventory.
        for fault in ["terminal_quantity", "fill_price", "fill_time"] {
            let mut orders: Vec<_> = archived.order_reports().into_values().collect();
            let mut fills: Vec<_> = archived.fill_reports().into_values().flatten().collect();
            match fault {
                "terminal_quantity" => orders[0].quantity = Quantity::from(2_u64),
                "fill_price" => fills[0].last_px = Price::from("3178"),
                "fill_time" => orders[0].ts_last = orders[0].ts_accepted,
                _ => unreachable!(),
            }
            let mut invalid = ExecutionMassStatus::new(client, account, Venue::from("CTP"),
                archived.ts_init, None);
            invalid.add_order_reports(orders);
            invalid.add_fill_reports(fills);
            invalid.add_position_reports(archived.position_reports().into_values().flatten().collect());
            let invalid = CtpSettledExecutionHistory { for_trading_day: day.into(), report: invalid };
            let err = build_mass_status(current(), &cache, client, account, Venue::from("CTP"),
                &fees, Some(&invalid)).unwrap_err();
            assert!(err.to_string().contains(match fault {
                "terminal_quantity" => "terminal order quantity",
                "fill_price" => "violates its order limit",
                "fill_time" => "Historical CTP trade does not match",
                _ => unreachable!(),
            }), "{fault}: {err}");
        }
        let mut archive = CtpSettledExecutionHistory {
            for_trading_day: day.into(),
            report: archived,
        };
        let mut carried = carried_open();
        carried.login_trading_day = day.into();
        carried.orders.clear();
        carried.trades.clear();
        carried.positions[0].trading_day = day.into();
        carried.position_details[0].trading_day = day.into();
        carried.positions[0].bucket = Some(PositionBucket::Yesterday);
        carried.positions[0].today = 0;
        let carried_report = build_mass_status(
            carried,
            &cache,
            client,
            account,
            Venue::from("CTP"),
            &[],
            Some(&archive),
        )
        .unwrap();
        assert_eq!(carried_report.fill_reports().values().flatten().count(), 1);
        assert_eq!(
            carried_report.position_reports()[&instrument][0].signed_decimal_qty,
            -Decimal::ONE
        );
        let report = build_mass_status(
            current(),
            &cache,
            client,
            account,
            Venue::from("CTP"),
            &fees,
            Some(&archive),
        )
        .unwrap();
        assert_eq!(report.order_reports().len(), 2);
        assert_eq!(report.fill_reports().values().flatten().count(), 2);
        assert!(report.position_reports().is_empty());
        assert!(
            RecoveryBaseline::new(&report, &cache)
                .unwrap()
                .verify(current(), &fees, Some(&archive))
                .is_ok()
        );
        let empty_day = || ExecutionCoverage::for_test(
            "20261202".into(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            TraderHealth::for_test(),
        );
        let mut flat_archive = CtpSettledExecutionHistory {
            for_trading_day: "20261202".into(),
            report,
        };
        let restored = build_mass_status(
            empty_day(),
            &cache,
            client,
            account,
            Venue::from("CTP"),
            &[],
            Some(&flat_archive),
        )
        .unwrap();
        assert_eq!(restored.order_reports().len(), 2);
        assert_eq!(restored.fill_reports().values().flatten().count(), 2);
        assert!(restored.position_reports().is_empty());
        flat_archive.report.set_report_window(None, false);
        let error = build_mass_status(
            empty_day(),
            &cache,
            client,
            account,
            Venue::from("CTP"),
            &[],
            Some(&flat_archive),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("CTP settled history is incomplete")
        );

        archive.for_trading_day = "20261202".into();
        assert!(
            build_mass_status(
                current(),
                &cache,
                client,
                account,
                Venue::from("CTP"),
                &fees,
                Some(&archive)
            )
            .is_err()
        );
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
        let id: InstrumentId = "m2701.DCE".parse().unwrap();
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
        assert!(ensure_cache_flat(&cache, account, client).is_ok());
        let empty = ExecutionMassStatus::new(client, account, Venue::from("CTP"), 0.into(), None);
        assert!(ensure_cache_covered(&cache, &empty).is_ok());
        cache.add_order(make_order("OWN", account), None, Some(client), false).unwrap();
        cache.build_index();
        assert_eq!(cache.orders_open_refs(None, None, None, Some(&account), None).len(), 1);
        assert!(ensure_cache_flat(&cache, account, client).is_err());
        assert!(ensure_cache_covered(&cache, &empty).is_err());
    }

    #[rstest]
    #[case::correct("correct", true)]
    #[case::blank_spec_confirmed("blank_spec", true)]
    #[case::zero_historical_row("zero", true)]
    #[case::missing("missing", false)]
    #[case::wrong_trade("trade", false)]
    #[case::wrong_price("price", false)]
    #[case::wrong_day("day", false)]
    #[case::wrong_bucket("open_date", false)]
    #[case::wrong_direction("side", false)]
    #[case::duplicate("duplicate", false)]
    #[case::over_volume("volume", false)]
    #[case::special("special", false)]
    fn position_details_are_matched_to_opening_fills(
        #[case] mutation: &str, #[case] accepted: bool,
    ) {
        let (cache, _, account, fees) = fixture();
        let mut coverage = carried_open();
        match mutation {
            "correct" => {},
            "blank_spec" => coverage.position_details[0].spec_posi_type = 0,
            "zero" => {
                let mut row = carried_open().position_details.remove(0);
                row.remaining = 0;
                row.closed = 1;
                row.trade_id = "old".into();
                coverage.position_details.push(row);
            },
            "missing" => coverage.position_details.clear(),
            "trade" => coverage.position_details[0].trade_id = "unknown".into(),
            "price" => coverage.position_details[0].open_price = Some(Decimal::from(3178)),
            "day" => coverage.position_details[0].trading_day = "20261201".into(),
            "open_date" => coverage.position_details[0].open_date = "20261129".into(),
            "side" => coverage.position_details[0].side = Some(CtpOrderSide::Buy),
            "duplicate" => coverage.position_details.push(carried_open().position_details.remove(0)),
            "volume" => coverage.position_details[0].remaining = 2,
            "special" => coverage.position_details[0].spec_posi_type = b'1' as i8,
            _ => unreachable!(),
        }
        let result = build_mass_status(
            coverage, &cache, ClientId::from("CTP"), account, Venue::from("CTP"), &fees, None,
        );
        assert_eq!(result.is_ok(), accepted, "{result:?}");
    }

    #[rstest]
    #[case::verified(1, Offset::CloseToday, OrderState::Resting, true)]
    #[case::missing_freeze(0, Offset::CloseToday, OrderState::Resting, false)]
    #[case::wrong_bucket(1, Offset::CloseYesterday, OrderState::Resting, false)]
    #[case::canceled(0, Offset::CloseToday, OrderState::Canceled, true)]
    fn active_close_checks_apply_to_the_whole_mass_status(
        #[case] frozen: i32,
        #[case] offset: Offset,
        #[case] state: OrderState,
        #[case] accepted: bool,
    ) {
        let (cache, _, account, fees) = fixture();
        let mut coverage = carried_open();
        // Current short inventory is one lot, opened by a verified fill.
        coverage.positions[0].long_frozen = frozen;
        let mut close = carried_open().orders.remove(0);
        close.system_id = "99".into();
        close.local.order_ref = "99".into();
        close.side = Some(CtpOrderSide::Buy);
        close.offset = Some(offset);
        close.state = Some(state);
        close.traded = 0;
        close.remaining = 1;
        close.insert_time = "21:00:49".into();
        if state == OrderState::Canceled {
            close.cancel_time = "21:00:50".into();
        }
        coverage.orders.push(close);
        let result = build_mass_status(
            coverage, &cache, ClientId::from("CTP"), account, Venue::from("CTP"), &fees, None,
        );
        assert_eq!(result.is_ok(), accepted, "{result:?}");
    }

    #[test]
    fn trade_with_conflicting_local_reference_rejects_reconciliation() {
        let (cache, _, account, fees) = fixture();
        let mut coverage = carried_open();
        coverage.trades[0].order_ref = "other".into();
        let error = build_mass_status(
            coverage, &cache, ClientId::from("CTP"), account, Venue::from("CTP"), &fees, None,
        ).unwrap_err();
        assert!(error.to_string().contains("OrderRef disagree"));
    }

    #[test]
    fn one_native_local_key_cannot_identify_two_venue_orders() {
        let (cache, _, account, fees) = fixture();
        let mut coverage = carried_open();
        let mut second = carried_open().orders.remove(0);
        second.system_id = "99".into();
        coverage.orders.push(second);
        let error = build_mass_status(
            coverage, &cache, ClientId::from("CTP"), account, Venue::from("CTP"), &fees, None,
        ).unwrap_err();
        assert!(error.to_string().contains("local order identity"));
    }

    #[test]
    fn empty_query_batch_retains_the_login_trading_day() {
        let mut coverage = ExecutionCoverage::for_test(
            "20261201".into(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            TraderHealth::for_test(),
        );
        assert_eq!(ensure_single_trading_day(&coverage).unwrap(), "20261201");
        coverage.login_trading_day = "20260230".into();
        assert!(ensure_single_trading_day(&coverage).is_err());
    }

    #[test]
    fn older_query_rows_cannot_be_applied_to_a_new_trading_day_session() {
        let mut coverage = carried_open();
        coverage.login_trading_day = "20261201".into();
        let error = ensure_single_trading_day(&coverage).unwrap_err();
        assert!(error.to_string().contains("batch spans trading days"));
    }

    #[rstest]
    #[case::missing(0, 3179, 1, "Missing settled per-trade CTP commission")]
    #[case::wrong_price(1, 3178, 1, "CTP settlement row disagrees")]
    #[case::wrong_position(1, 3179, 2, "CTP position bucket is inconsistent")]
    fn incomplete_broker_or_settlement_evidence_rejects_the_whole_report(
        #[case] fee_count: usize,
        #[case] fee_price: i64,
        #[case] held: i32,
        #[case] failure: &str,
    ) {
        let (cache, _, account, mut fees) = fixture();
        fees.truncate(fee_count);
        for fee in &mut fees {
            fee.price = fee_price.into();
        }
        let mut coverage = carried_open();
        coverage.positions[0].quantity = held;
        coverage.positions[0].today = held;
        let error = build_mass_status(
            coverage,
            &cache,
            ClientId::from("CTP"),
            account,
            Venue::from("CTP"),
            &fees,
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains(failure), "{error:#}");
    }

    #[rstest]
    fn a_completed_query_cannot_be_applied_after_its_session_is_invalidated() {
        let health = TraderHealth::for_test();
        let coverage = ExecutionCoverage::for_test(
            "20261201".into(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            health.clone(),
        );
        assert!(ensure_order_only(&coverage).is_ok());
        health.invalidate_for_test();
        assert!(ensure_order_only(&coverage).is_err());
    }
}
