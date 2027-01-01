//! Contract definitions from the CTP Trader instrument query.

use anyhow::{Result, bail, ensure};
use jiff::civil::Date;
use nautilus_core::{
    Params, UnixNanos,
    datetime::{get_timezone, try_datetime_to_unix_nanos},
};
use nautilus_model::{
    enums::AssetClass,
    identifiers::Symbol,
    instruments::FuturesContract,
    types::{Currency, Price, Quantity},
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::enums::{CtpExchange, future_id};

use {super::enums::{native_future_symbol, split_future_id}, nautilus_model::{identifiers::InstrumentId, instruments::InstrumentAny}};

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

/// Order-size observations from InstrumentField. Missing fields in old
/// recordings and nonpositive SDK values are not asserted to be limits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct CtpOrderQuantityLimits {
    pub min_limit_order_volume: Option<i32>,
    pub max_limit_order_volume: Option<i32>,
    pub min_market_order_volume: Option<i32>,
    pub max_market_order_volume: Option<i32>,
}

impl CtpOrderQuantityLimits {
    const INFO_KEY: &'static str = "ctp_order_quantity_limits";

    /// Read captured native fields, preserving missing vs observed zero.
    pub fn from_capture(row: &serde_json::Value) -> Result<Self> {
        ensure!(row.is_object(), "Invalid CTP instrument capture");
        Ok(serde_json::from_value(row.clone())?)
    }

    /// Read only the adapter-owned metadata, not unrelated host fields.
    pub fn from_contract(contract: &FuturesContract) -> Result<Option<Self>> {
        contract.info.as_ref().and_then(|info| info.get(Self::INFO_KEY))
            .map(|value| serde_json::from_value(value.clone()).map_err(Into::into))
            .transpose()
    }

    fn common_positive(a: Option<i32>, b: Option<i32>) -> Option<Quantity> {
        a.filter(|v| *v > 0 && Some(*v) == b)
            .map(|v| Quantity::from(v as u64))
    }

    /// InstrumentField has a limit/market dimension, but no open/close
    /// dimension. Even identical positive values for both order types
    /// do not establish an offset-independent Core bound. Preserve raw
    /// observations only; independently supplied generic bounds remain
    /// untouched. Nonpositive values imply neither unlimited nor disabled.
    pub fn apply_to(self, contract: &mut FuturesContract) -> Result<()> {
        if self == Self::default() {
            return Ok(());
        }
        let min = Self::common_positive(self.min_limit_order_volume, self.min_market_order_volume);
        let max = Self::common_positive(self.max_limit_order_volume, self.max_market_order_volume);
        ensure!(!matches!((min, max), (Some(lo), Some(hi)) if lo > hi),
            "Inconsistent common CTP quantity limit observations");
        ensure!(!matches!((contract.min_quantity, contract.max_quantity),
            (Some(lo), Some(hi)) if lo > hi), "Inconsistent host quantity bounds");
        let mut info = contract.info.as_ref().map(|info| (**info).clone()).unwrap_or_default();
        info.insert(Self::INFO_KEY.to_owned(), serde_json::to_value(self)?);
        contract.info = Some(Params::new(info));
        Ok(())
    }

    /// Compare a quantity with the raw observed limit-order bounds.
    /// This is not an offset-aware rule or an exchange admission receipt.
    /// The existing isolated native-command fixture uses it as its
    /// conservative precheck; general intents must not infer scope from it.
    pub fn check_limit_quantity(self, quantity: i32) -> Result<()> {
        ensure!(quantity > 0
            && self.min_limit_order_volume.filter(|v| *v > 0).is_none_or(|v| quantity >= v)
            && self.max_limit_order_volume.filter(|v| *v > 0).is_none_or(|v| quantity <= v),
            "CTP limit order quantity outside native instrument bounds");
        Ok(())
    }

    /// Compare only the observed market-order bounds.
    pub fn check_market_quantity(self, quantity: i32) -> Result<()> {
        ensure!(quantity > 0
            && self.min_market_order_volume.filter(|v| *v > 0).is_none_or(|v| quantity >= v)
            && self.max_market_order_volume.filter(|v| *v > 0).is_none_or(|v| quantity <= v),
            "CTP market order quantity outside native instrument bounds");
        Ok(())
    }
}

/// Converts a CTP SHFE futures definition to a checked Nautilus instrument.
///
/// The exchange dates carry no time of day. The definition uses Shanghai
/// calendar bounds. The trading calendar governs session and order cutoffs.
/// Legacy SHFE-specific validation entry. Use parse_future for all markets.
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

pub(crate) fn validate_definition(id: InstrumentId, instrument: &FuturesContract) -> Result<()> {
    ensure!(
        instrument.id == id,
        "CTP instrument identity mismatch for {id}"
    );
    let (_, market) = split_future_id(&id)?;
    let expected = native_future_symbol(&id)?;
    ensure!(instrument.raw_symbol.as_str() == expected.as_ref(), "CTP raw symbol mismatch for {id}");
    ensure!(
        instrument.exchange.as_ref().is_some_and(|exchange| exchange.as_str() == market.mic())
            && instrument.currency == Currency::CNY(),
        "Invalid CTP instrument exchange or currency for {id}"
    );
    ensure!(
        instrument.price_increment.as_decimal() > Decimal::ZERO
            && instrument.price_precision == instrument.price_increment.precision
            && instrument.size_precision == 0
            && instrument.size_increment == Quantity::from(1)
            && instrument.lot_size == Quantity::from(1)
            && instrument.multiplier.as_decimal() > Decimal::ZERO
            && instrument.multiplier.as_decimal().fract().is_zero()
            && instrument.tick_scheme.is_none()
            && instrument.activation_ns <= instrument.expiration_ns,
        "Invalid CTP futures metadata for {id}"
    );
    for quantity in [instrument.min_quantity, instrument.max_quantity].into_iter().flatten() {
        ensure!(quantity.as_decimal() > Decimal::ZERO && quantity.as_decimal().fract().is_zero(),
            "Invalid CTP instrument quantity bounds for {id}");
    }
    ensure!(!matches!((instrument.min_quantity, instrument.max_quantity),
        (Some(min), Some(max)) if min > max), "Inconsistent CTP instrument quantity bounds for {id}");
    // A host may supply other metadata or stricter bounds. Validate only
    // the shape of CTP's own evidence; absent observations stay absent.
    let _ = CtpOrderQuantityLimits::from_contract(instrument)?;
    Ok(())
}

pub(crate) fn cached_future(id: InstrumentId, instrument: &InstrumentAny) -> Result<FuturesContract> {
    let InstrumentAny::FuturesContract(future) = instrument else {
        anyhow::bail!("CTP cached instrument is not a futures contract: {id}");
    };
    validate_definition(id, future)?;
    Ok(future.clone())
}

/// FuturesContract equality is identity-based; compare the market facts instead.
pub(crate) fn same_market_definition(a: &FuturesContract, b: &FuturesContract) -> bool {
    a.id == b.id
        && a.raw_symbol == b.raw_symbol
        && a.exchange == b.exchange
        && a.asset_class == b.asset_class
        && a.underlying == b.underlying
        && a.currency == b.currency
        && a.price_precision == b.price_precision
        && a.price_increment == b.price_increment
        && a.size_precision == b.size_precision
        && a.size_increment == b.size_increment
        && a.lot_size == b.lot_size
        && a.min_quantity == b.min_quantity
        && a.max_quantity == b.max_quantity
        && matches!((CtpOrderQuantityLimits::from_contract(a), CtpOrderQuantityLimits::from_contract(b)),
            (Ok(left), Ok(right)) if left == right)
        && a.multiplier == b.multiplier
        && a.tick_scheme == b.tick_scheme
        && a.activation_ns == b.activation_ns
        && a.expiration_ns == b.expiration_ns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> FuturesContract {
        parse_future(CtpInstrument {
            instrument_id: "rb2701", exchange_id: "SHFE", product_id: "rb",
            product_class: "1", delivery_year: 2027, delivery_month: 1,
            open_date: "20260102", expire_date: "20270115",
            volume_multiple: 10, price_tick: Decimal::ONE,
        }, 0.into(), 0.into()).unwrap()
    }

    #[test]
    fn native_order_quantity_limits_distinguish_common_and_type_specific() {
        let mut instrument = contract();
        let common = CtpOrderQuantityLimits {
            min_limit_order_volume: Some(2), max_limit_order_volume: Some(100),
            min_market_order_volume: Some(2), max_market_order_volume: Some(100),
        };
        common.apply_to(&mut instrument).unwrap();
        assert_eq!(instrument.min_quantity, Some(Quantity::from(1)));
        assert_eq!(instrument.max_quantity, None);
        assert_eq!(CtpOrderQuantityLimits::from_contract(&instrument).unwrap(), Some(common));
        assert!(common.check_limit_quantity(2).is_ok());
        assert!(common.check_limit_quantity(100).is_ok());
        assert!(common.check_limit_quantity(1).is_err());
        assert!(common.check_limit_quantity(101).is_err());

        let mut instrument = contract();
        let distinct = CtpOrderQuantityLimits {
            min_market_order_volume: Some(1), max_market_order_volume: Some(0), ..common
        };
        distinct.apply_to(&mut instrument).unwrap();
        assert_eq!(instrument.min_quantity, Some(Quantity::from(1)));
        assert_eq!(instrument.max_quantity, None);
        assert!(distinct.check_limit_quantity(101).is_err());
        assert!(distinct.check_market_quantity(1).is_ok());
        assert!(distinct.check_market_quantity(101).is_ok());
        assert!(distinct.check_market_quantity(0).is_err());
        assert!(common.check_market_quantity(1).is_err());
        assert!(common.check_market_quantity(101).is_err());
        assert!(common.check_market_quantity(100).is_ok());
        assert_eq!(CtpOrderQuantityLimits::from_contract(&instrument).unwrap(), Some(distinct));

        // Explicit host bounds are independent of raw SDK observations.
        let mut instrument = contract();
        instrument.min_quantity = Some(Quantity::from(3));
        instrument.max_quantity = Some(Quantity::from(90));
        common.apply_to(&mut instrument).unwrap();
        assert_eq!(instrument.min_quantity, Some(Quantity::from(3)));
        assert_eq!(instrument.max_quantity, Some(Quantity::from(90)));
    }

    #[test]
    fn native_order_quantity_limits_preserve_unknown_capture_fields() {
        let mut instrument = contract();
        CtpOrderQuantityLimits::from_capture(&serde_json::json!({"InstrumentID":"rb2701"}))
            .unwrap().apply_to(&mut instrument).unwrap();
        assert!(CtpOrderQuantityLimits::from_contract(&instrument).unwrap().is_none());
        let limits = CtpOrderQuantityLimits::from_capture(&serde_json::json!({
            "MinLimitOrderVolume":0, "MaxLimitOrderVolume":100
        })).unwrap();
        limits.apply_to(&mut instrument).unwrap();
        assert_eq!(limits.min_limit_order_volume, Some(0));
        assert_eq!(limits.min_market_order_volume, None);
        assert_eq!(instrument.max_quantity, None);
        assert!(limits.check_limit_quantity(101).is_err());
        assert!(CtpOrderQuantityLimits::from_capture(&serde_json::json!({"MaxLimitOrderVolume":"bad"})).is_err());
        let invalid = CtpOrderQuantityLimits {
            min_limit_order_volume: Some(100), max_limit_order_volume: Some(2),
            min_market_order_volume: Some(100), max_market_order_volume: Some(2),
        };
        assert!(invalid.apply_to(&mut contract()).is_err());
    }
}
