//! Native execution identity, timestamp, price and trade evidence.
//! Shared by command handling and standard reports; no Core reconciliation policy.

use anyhow::{Context, Result, ensure};
use jiff::civil::{Date, DateTime, Time};
use nautilus_common::cache::Cache;
use nautilus_core::{UnixNanos, datetime::{get_timezone, try_datetime_to_unix_nanos}};
use nautilus_model::{
    enums::OrderSide,
    identifiers::{InstrumentId, TradeId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    types::Price,
};
use rust_decimal::Decimal;

use crate::{
    common::enums::{CtpExchange, UnknownCtpExchange, ctp_venue, split_future_id},
    ctp_api::{CtpOrderSide, OrderSnapshot, TradeSnapshot},
};

pub(super) struct ValidatedTrade<'a> {
    pub(super) row: &'a TradeSnapshot,
    pub(super) instrument: InstrumentId,
    pub(super) venue: VenueOrderId,
    pub(super) id: TradeId,
    pub(super) price: Price,
    pub(super) at: UnixNanos,
}

pub(super) fn trade_id(instrument: InstrumentId, day: &str, id: &str) -> Result<TradeId> {
    trading_date(day)?;
    valid_native_id(id, "TradeID")?;
    Ok(TradeId::new_checked(format!("{instrument}:{day}:{id}"))?)
}

pub(super) fn validated_trade<'a>(
    row: &'a TradeSnapshot, instrument: &InstrumentAny, observed: UnixNanos,
) -> Result<ValidatedTrade<'a>> {
    let id = instrument.id();
    ensure!(matches_native(instrument, &row.instrument, &row.exchange)?,
        "CTP trade instrument mismatch");
    ensure!(row.speculative && row.quantity > 0 && row.side.is_some() && row.offset.is_some(),
        "CTP unsupported or invalid fill report");
    let venue = order_id(id, &row.trading_day, &row.system_id)?;
    let trade = trade_id(id, &row.trading_day, &row.trade_id)?;
    let price = checked_price(row.price, instrument)?;
    let at = event_time(&row.date, &row.time)?;
    ensure!(at <= observed, "CTP trade timestamp later than observation");
    Ok(ValidatedTrade { row, instrument: id, venue, id: trade, price, at })
}

pub(super) fn matches_native(
    instrument: &InstrumentAny,
    symbol: &str,
    exchange: &Result<CtpExchange, UnknownCtpExchange>,
) -> Result<bool> {
    let market = *exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
    let InstrumentAny::FuturesContract(future) = instrument else {
        return Ok(false);
    };
    if future.id.venue != ctp_venue() {
        return Ok(false);
    }
    Ok(future.raw_symbol.as_str() == symbol && split_future_id(&future.id)?.1 == market)
}

pub(super) fn resolve_instrument(
    cache: &Cache,
    symbol: &str,
    exchange: &Result<CtpExchange, UnknownCtpExchange>,
) -> Result<InstrumentId> {
    let mut found = None;
    for candidate in cache.instruments(&ctp_venue(), None) {
        if matches_native(candidate, symbol, exchange)? {
            ensure!(found.is_none(), "Ambiguous CTP native instrument {symbol}");
            found = Some(candidate.id());
        }
    }
    found.with_context(|| format!("Missing definition for CTP native instrument {symbol}"))
}

pub(super) fn contract(cache: &Cache, id: InstrumentId) -> Result<&InstrumentAny> {
    let instrument = cache
        .instrument(&id)
        .with_context(|| format!("Missing CTP execution instrument {id}"))?;
    let InstrumentAny::FuturesContract(future) = instrument else {
        anyhow::bail!("CTP reconciliation requires a futures contract");
    };
    crate::provider::validate_definition(id, future)?;
    Ok(instrument)
}

pub(super) fn valid_native_id(id: &str, label: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b':'),
        "Invalid CTP {label}"
    );
    Ok(())
}

pub(super) fn trading_date(value: &str) -> Result<Date> {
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

pub(super) fn event_time(date: &str, time: &str) -> Result<UnixNanos> {
    civil_event_time(trading_date(date)?, Time::strptime("%H:%M:%S", time)?)
}

fn civil_event_time(date: Date, time: Time) -> Result<UnixNanos> {
    let zoned = DateTime::from_parts(date, time).to_zoned(get_timezone("Asia/Shanghai")?)?;
    try_datetime_to_unix_nanos(zoned.timestamp())
}

/// A CTP DAY order's CancelTime has no civil date. For the supported
/// same-business-day lifecycle, consider *every* civil date between the
/// insert date and TradingDay, including non-trading dates. The latter
/// conservative superset avoids assuming that callbacks only occur in
/// scheduled trading phases. Never select the first plausible timestamp
/// when a second one is possible. No cross-business-day cancellation
/// coverage is claimed by this projection.
pub(super) fn cancellation_time(
    insert_date: &str,
    trading_day: &str,
    cancel_time: &str,
    inserted: UnixNanos,
    observed: UnixNanos,
) -> Result<UnixNanos> {
    let mut date = trading_date(insert_date)?;
    let day = trading_date(trading_day)?;
    let time = Time::strptime("%H:%M:%S", cancel_time)?;
    ensure!(date <= day && inserted <= observed, "CTP invalid cancellation date bounds");
    let mut candidate = civil_event_time(date, time)?;
    if candidate < inserted {
        date = date.checked_add(jiff::Span::new().days(1))?;
        ensure!(date <= day, "CTP cancellation has no date within the supported trading day");
        candidate = civil_event_time(date, time)?;
    }
    ensure!(
        candidate >= inserted && candidate <= observed,
        "CTP cancellation has no date within the observation bounds"
    );
    if date < day {
        let next = date.checked_add(jiff::Span::new().days(1))?;
        ensure!(
            civil_event_time(next, time)? > observed,
            "CTP cancellation civil date is ambiguous"
        );
    }
    Ok(candidate)
}

pub(super) fn checked_price(value: Option<Decimal>, instrument: &InstrumentAny) -> Result<Price> {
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

/// Shared interpretation of a real native trade, independent of fees,
/// strategy ownership or whether the observation came from query or SPI.
pub(super) fn trade_fact(
    row: &TradeSnapshot,
    order: &OrderSnapshot,
    instrument: &InstrumentAny,
    observed: UnixNanos,
) -> Result<(TradeId, Price, UnixNanos)> {
    let id = instrument.id();
    ensure!(matches_native(instrument, &row.instrument, &row.exchange)?
        && matches_native(instrument, &order.instrument, &order.exchange)?
        && row.speculative && order.is_speculative_limit_day
        && row.side.is_some() && row.side == order.side
        && row.offset.is_some()
        && row.offset == order.offset
        && row.quantity > 0 && row.quantity <= order.quantity
        && !row.order_ref.is_empty() && row.order_ref == order.local.order_ref
        && row.trading_day == order.trading_day
        && order_id(id, &row.trading_day, &row.system_id)?
            == order_id(id, &order.trading_day, &order.system_id)?,
        "CTP trade facts conflict with associated native order");
    let trade = validated_trade(row, instrument, observed)?;
    let price = trade.price;
    let limit = checked_price(order.price, instrument)?;
    match row.side.context("Missing CTP trade direction")? {
        CtpOrderSide::Buy => ensure!(price <= limit, "CTP buy exceeds limit"),
        CtpOrderSide::Sell => ensure!(price >= limit, "CTP sell below limit"),
    }
    let accepted = event_time(&order.insert_date, &order.insert_time)?;
    ensure!(accepted <= trade.at, "CTP trade timestamp outside native order/observation");
    Ok((trade.id, price, trade.at))
}
