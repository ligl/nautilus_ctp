//! Native facts -> standard reports. R1.0 supports a read-only, flat
//! bootstrap with unfilled external opening orders. No strategy recovery.

use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use jiff::civil::{Date, DateTime, Time};
use nautilus_common::cache::Cache;
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
    time::get_atomic_clock_realtime,
};
use nautilus_model::{
    enums::{OrderSide, OrderStatus, OrderType, TimeInForce},
    identifiers::{AccountId, ClientId, InstrumentId, Symbol, Venue, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, OrderStatusReport},
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange},
    ctp_api::{CtpOrderSide, ExecutionCoverage, Offset, OrderSnapshot, OrderState},
};

pub(super) fn build_mass_status(
    coverage: ExecutionCoverage,
    cache: &Cache,
    client_id: ClientId,
    account: AccountId,
    venue: Venue,
) -> Result<ExecutionMassStatus> {
    ensure!(venue == Venue::from("CTP") && account.get_issuer() == venue,
        "CTP mass status must use the provider account identity");
    coverage.ensure_admission()?;
    ensure_single_trading_day(&coverage)?;
    ensure_order_only(&coverage)?;
    // Temporary capability boundary, not a second reconciliation engine.
    ensure_cache_flat(cache, account, client_id)?;
    let observed = get_atomic_clock_realtime().get_time_ns();
    let mut ids = HashSet::new();
    let mut local_ids = HashSet::new();
    let mut reports = Vec::with_capacity(coverage.orders.len());
    for row in &coverage.orders {
        ensure!(row.offset == Some(Offset::Open) && row.state == Some(OrderState::Resting)
            && row.traded == 0,
            "CTP R1 bootstrap supports only unfilled external opening orders");
        let report = order_report(row, account, observed, cache)?;
        ensure!(ids.insert(report.venue_order_id), "CTP returned a duplicate order identity");
        if row.local.is_complete() {
            valid_native_id(&row.local.order_ref, "OrderRef")?;
            ensure!(local_ids.insert(&row.local), "CTP local order identity maps to multiple venue orders");
        }
        // Do not import an old local order as an external order.
        ensure!(cache.client_order_id(&report.venue_order_id).is_none(),
            "CTP retained order identity requires standard recovery");
        reports.push(report);
    }
    coverage.ensure_current()?;
    let mut mass = ExecutionMassStatus::new(client_id, account, venue, observed, None);
    mass.add_order_reports(reports);
    Ok(mass)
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
        "CTP R1 bootstrap cannot restore cached open execution state"
    );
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
        "CTP R1 bootstrap requires an empty position and trade state: positions={positions}, orders={}, trades={}",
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
    report.reduce_only = offset != Offset::Open;
    Ok(report)
}

