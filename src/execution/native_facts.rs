//! Native execution identity, timestamp, price and trade evidence.
//! Shared by command handling and standard reports; no Core reconciliation policy.

use std::io::Write;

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
    encode_trade_id(instrument, day, id)
}

/// Preserve the persisted canonical identity exactly. Both runtime and
/// recovery use the same encoding and the pinned Core capacity contract.
/// The native identifier may be valid but not representable in Core.
fn encode_trade_id(instrument: InstrumentId, day: &str, id: &str) -> Result<TradeId> {
    let len = native_identity_len(instrument, day, id);
    let mut encoded = [0_u8; 36];
    ensure!(len <= encoded.len(),
        "CTP TradeID cannot be represented by Nautilus TradeId: instrument={instrument}, trading_day={day}, encoded_bytes={len}");
    write!(&mut encoded[..len], "{instrument}:{day}:{id}")?;
    Ok(TradeId::new_checked(std::str::from_utf8(&encoded[..len])?)?)
}

// InstrumentId's pinned Display is symbol.venue; retain that exact encoding.
fn native_identity_len(instrument: InstrumentId, day: &str, id: &str) -> usize {
    instrument.symbol.as_str().len() + instrument.venue.as_str().len() + day.len() + id.len() + 3
}

fn encode_order_id(instrument: InstrumentId, day: &str, id: &str) -> Result<VenueOrderId> {
    let len = native_identity_len(instrument, day, id);
    let mut encoded = [0_u8; 128];
    if len <= encoded.len() {
        write!(&mut encoded[..len], "{instrument}:{day}:{id}")?;
        return Ok(VenueOrderId::new_checked(std::str::from_utf8(&encoded[..len])?)?);
    }
    // VenueOrderId is interned, not a fixed-capacity TradeId. Preserve
    // compatibility for long inputs rather than inventing a new limit.
    Ok(VenueOrderId::new_checked(format!("{instrument}:{day}:{id}"))?)
}

/// Identity is validated once before duplicate suppression. It owns no
/// additional native facts and binds the canonical IDs to this exact row.
pub(super) struct TradeIdentity<'a> {
    row: &'a TradeSnapshot,
    pub(super) instrument: InstrumentId,
    pub(super) venue: VenueOrderId,
    pub(super) id: TradeId,
}

impl<'a> TradeIdentity<'a> {
    pub(super) fn new(row: &'a TradeSnapshot, instrument: InstrumentId) -> Result<Self> {
        trading_date(&row.trading_day)?;
        valid_native_id(&row.system_id, "OrderSysID")?;
        valid_native_id(&row.trade_id, "TradeID")?;
        let venue = encode_order_id(instrument, &row.trading_day, &row.system_id)?;
        let id = encode_trade_id(instrument, &row.trading_day, &row.trade_id)?;
        Ok(Self { row, instrument, venue, id })
    }

    pub(super) fn validate(self, instrument: &InstrumentAny, observed: UnixNanos) -> Result<ValidatedTrade<'a>> {
        let row = self.row;
        ensure!(instrument.id() == self.instrument
            && matches_native(instrument, &row.instrument, &row.exchange)?,
            "CTP trade instrument mismatch");
        ensure!(row.speculative && row.quantity > 0 && row.side.is_some() && row.offset.is_some(),
            "CTP unsupported or invalid fill report");
        let price = checked_price(row.price, instrument)?;
        let at = event_time(&row.date, &row.time)?;
        ensure!(at <= observed, "CTP trade timestamp later than observation");
        Ok(ValidatedTrade { row, instrument: self.instrument, venue: self.venue, id: self.id, price, at })
    }
}

pub(super) fn validated_trade<'a>(
    row: &'a TradeSnapshot, instrument: &InstrumentAny, observed: UnixNanos,
) -> Result<ValidatedTrade<'a>> {
    TradeIdentity::new(row, instrument.id())?.validate(instrument, observed)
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

/// Native rows contain no authoritative delivery year. Resolve against the
/// known instrument definitions instead of guessing a decade from TradingDay.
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
        anyhow::bail!("CTP execution requires a futures contract");
    };
    crate::common::parse::validate_definition(id, future)?;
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
    encode_order_id(instrument, day, id)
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

/// For terminal immediate orders only, a missing CancelTime means the
/// terminal observation provides an upper bound, not an exchange timestamp.
/// Existing witnesses pass their first observation as the cutoff on replay.
/// DAY orders keep the strict native cancellation clock contract.
pub(super) fn order_cancellation_time(
    row: &OrderSnapshot, inserted: UnixNanos, cutoff: UnixNanos,
) -> Result<UnixNanos> {
    if matches!(row.time_in_force, Some(nautilus_model::enums::TimeInForce::Ioc
        | nautilus_model::enums::TimeInForce::Fok)) && row.cancel_time.is_empty() {
        ensure!(row.report_state() == Some(crate::ctp_api::OrderState::Canceled)
            && trading_date(&row.insert_date)? <= trading_date(&row.trading_day)?
            && inserted <= cutoff, "CTP invalid immediate terminal observation");
        return Ok(cutoff);
    }
    cancellation_time(&row.insert_date, &row.trading_day, &row.cancel_time, inserted, cutoff)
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

impl ValidatedTrade<'_> {
    /// Check association with a real native order without reinterpreting
    /// an already validated trade. Fees and Core ownership are independent.
    pub(super) fn check_order(&self, order: &OrderSnapshot, instrument: &InstrumentAny) -> Result<()> {
        let row = self.row;
        ensure!(instrument.id() == self.instrument
            && matches_native(instrument, &order.instrument, &order.exchange)?
            && order.time_in_force.is_some() && order.order_type.is_some()
            && row.side == order.side && row.offset == order.offset
            && row.quantity <= order.quantity
            && !row.order_ref.is_empty() && row.order_ref == order.local.order_ref
            && row.trading_day == order.trading_day
            // The validated trade already binds the exact instrument/day/system ID.
            // Equal native components imply equal canonical venue IDs.
            && row.system_id == order.system_id,
            "CTP trade facts conflict with associated native order");
        match order.order_type {
            Some(nautilus_model::enums::OrderType::Limit) => {
                let limit = checked_price(order.price, instrument)?;
                match row.side.context("Missing CTP trade direction")? {
                    CtpOrderSide::Buy => ensure!(self.price <= limit, "CTP buy exceeds limit"),
                    CtpOrderSide::Sell => ensure!(self.price >= limit, "CTP sell below limit"),
                }
            }
            Some(nautilus_model::enums::OrderType::Market) => ensure!(order.price.is_none(),
                "CTP unprotected market has unexpected limit price"),
            _ => anyhow::bail!("Unsupported CTP order type"),
        }
        let accepted = event_time(&order.insert_date, &order.insert_time)?;
        ensure!(accepted <= self.at, "CTP trade timestamp outside native order/observation");
        Ok(())
    }
}

/// Compare stable native order identity and terms; cumulative execution
/// and report delivery state are checked by their respective consumers.
pub(super) fn check_native_order_terms(row: &OrderSnapshot, prior: &OrderSnapshot) -> Result<()> {
    ensure!(row.local == prior.local && row.exchange == prior.exchange
        && row.instrument == prior.instrument && row.trading_day == prior.trading_day
        && row.system_id == prior.system_id && row.side == prior.side && row.offset == prior.offset
        && row.quantity == prior.quantity && row.price == prior.price && row.insert_date == prior.insert_date
        && row.order_type == prior.order_type && row.time_in_force == prior.time_in_force
        && row.market_depth == prior.market_depth
        && row.insert_time == prior.insert_time, "CTP conflicting native order terms");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::enums::future_id;

    #[test]
    fn canonical_trade_id_preserves_identity_and_core_capacity_across_markets() -> Result<()> {
        for market in [
            CtpExchange::Shfe, CtpExchange::Ine, CtpExchange::Dce,
            CtpExchange::Czce, CtpExchange::Cffex, CtpExchange::Gfex,
        ] {
            for product in ["A", "rb", "ABC"] {
                let instrument = future_id(market, product, 2027, 1)?;
                let day = "20261214";
                let prefix = format!("{instrument}:{day}:");
                for len in [1, 20, 128 - prefix.len(), 129 - prefix.len()] {
                    let native = "1".repeat(len);
                    let expected = format!("{prefix}{native}");
                    assert_eq!(order_id(instrument, day, &native)?.as_str(), expected);
                    assert_eq!(encode_order_id(instrument, day, &native)?.as_str(), expected);
                }
                let limit = 36 - prefix.len();
                for len in [1, limit] {
                    let native = "1".repeat(len);
                    let expected = format!("{prefix}{native}");
                    assert_eq!(trade_id(instrument, day, &native)?.as_str(), expected);
                    assert_eq!(encode_trade_id(instrument, day, &native)?.as_str(), expected);
                }
                let overflow = "1".repeat(limit + 1);
                let error = trade_id(instrument, day, &overflow).unwrap_err();
                assert!(error.to_string().contains("encoded_bytes=37"));
                // No truncation, hashing, or substitution of a native fact.
                assert!(encode_trade_id(instrument, day, &overflow).is_err());
                for invalid in ["", "a:b", "a b", "非"] {
                    assert!(trade_id(instrument, day, invalid).is_err());
                }
                assert!(trade_id(instrument, "20260230", "1").is_err());
            }
        }
        Ok(())
    }
}
