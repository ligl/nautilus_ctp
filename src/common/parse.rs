//! Contract definitions from the CTP Trader instrument query.

use anyhow::{Result, bail, ensure};
use jiff::civil::Date;
use nautilus_core::{
    UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
};
use nautilus_model::{
    enums::AssetClass,
    identifiers::Symbol,
    instruments::FuturesContract,
    types::{Currency, Price, Quantity},
};
use rust_decimal::Decimal;

use super::enums::{CtpExchange, future_id};

#[cfg(any(feature = "openctp", feature = "ctp"))]
pub(crate) fn sdk_decimal(value: f64) -> Option<Decimal> {
    // CTP exposes these fields as doubles and can return DBL_MAX for a missing price.
    if !value.is_finite() || value == f64::MAX || value == -f64::MAX {
        return None;
    }
    value.to_string().parse().ok()
}

/// Instrument fields shared by the supported CTP SDK versions.
#[derive(Debug, Clone, Copy)]
pub struct CtpInstrument<'a> {
    pub instrument_id: &'a str,
    pub exchange_id: &'a str,
    pub product_id: &'a str,
    pub product_class: &'a str,
    pub delivery_year: i32,
    pub delivery_month: i32,
    pub open_date: &'a str,
    pub expire_date: &'a str,
    pub volume_multiple: i32,
    pub price_tick: Decimal,
}

/// Converts a CTP SHFE futures definition to a checked Nautilus instrument.
///
/// The exchange dates carry no time of day. The definition uses Shanghai
/// calendar bounds. The trading calendar governs session and order cutoffs.
pub fn parse_shfe_future(
    row: CtpInstrument<'_>,
    ts_event: UnixNanos,
    ts_init: UnixNanos,
) -> Result<FuturesContract> {
    ensure!(
        row.exchange_id == "SHFE" && row.product_class == "1",
        "Unsupported CTP instrument exchange or product class"
    );
    parse_future(row, ts_event, ts_init)
}

/// Converts a domestic CTP futures definition to a checked Nautilus instrument.
///
/// The exchange dates carry no time of day. The definition uses Shanghai
/// calendar bounds. The trading calendar governs session and order cutoffs.
pub fn parse_future(
    row: CtpInstrument<'_>,
    ts_event: UnixNanos,
    ts_init: UnixNanos,
) -> Result<FuturesContract> {
    let exchange: CtpExchange = row.exchange_id.parse()?;
    ensure!(
        row.product_class == "1",
        "Unsupported CTP instrument product class"
    );
    ensure!(
        !row.product_id.is_empty() && row.product_id.trim() == row.product_id,
        "Invalid CTP ProductID"
    );
    ensure!(
        !row.instrument_id.is_empty() && row.instrument_id.trim() == row.instrument_id,
        "Invalid CTP InstrumentID"
    );
    let symbol = Symbol::new_checked(row.instrument_id)?;
    let tick = row.price_tick.normalize();
    for date in [row.open_date, row.expire_date] {
        ensure!(
            date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()),
            "Invalid CTP contract date"
        );
    }
    let open = Date::strptime("%Y%m%d", row.open_date)?;
    let expire = Date::strptime("%Y%m%d", row.expire_date)?;
    ensure!(
        tick > Decimal::ZERO && row.volume_multiple > 0 && open <= expire,
        "Invalid contract metadata"
    );
    let timezone = get_timezone("Asia/Shanghai")?;
    let activation = open.at(0, 0, 0, 0).to_zoned(timezone.clone())?;
    let expiration = expire.at(23, 59, 59, 999_000_000).to_zoned(timezone)?;
    let precision = u8::try_from(tick.scale())?;

    Ok(FuturesContract::builder()
        .instrument_id(future_id(exchange, row.product_id, row.delivery_year, row.delivery_month)?)
        .raw_symbol(symbol)
        .asset_class(asset_class(exchange, row.product_id)?)
        .exchange(exchange.mic().into())
        .underlying(row.product_id.into())
        .activation_ns(try_datetime_to_unix_nanos(activation.timestamp())?)
        .expiration_ns(try_datetime_to_unix_nanos(expiration.timestamp())?)
        .currency(Currency::CNY())
        .price_precision(precision)
        .price_increment(Price::from_decimal_dp(tick, precision)?)
        .multiplier(Quantity::from_decimal_dp(row.volume_multiple.into(), 0)?)
        .lot_size(Quantity::from(1))
        .ts_event(ts_event)
        .ts_init(ts_init)
        .build()?)
}

fn asset_class(exchange: CtpExchange, product_id: &str) -> Result<AssetClass> {
    match exchange {
        CtpExchange::Cffex => match product_id.to_ascii_uppercase().as_str() {
            "IF" | "IH" | "IC" | "IM" => Ok(AssetClass::Index),
            "TS" | "TF" | "T" | "TL" => Ok(AssetClass::Debt),
            _ => bail!("Unsupported CFFEX futures product {product_id:?}"),
        },
        CtpExchange::Ine if product_id.eq_ignore_ascii_case("EC") => Ok(AssetClass::Index),
        CtpExchange::Shfe
        | CtpExchange::Ine
        | CtpExchange::Dce
        | CtpExchange::Czce
        | CtpExchange::Gfex => Ok(AssetClass::Commodity),
    }
}
