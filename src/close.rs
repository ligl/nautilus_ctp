//! Account/contract-scoped native close observations and pure close allocation.
//! An observation or plan is not an order, reservation or authorization to send.

use std::{any::Any, sync::Arc};

use anyhow::{Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{DataType, HasTsInit, custom::CustomDataTrait},
    enums::PositionSide,
    identifiers::{AccountId, InstrumentId},
    types::Quantity,
};
#[cfg(any(test, feature = "ctp", feature = "openctp"))]
use nautilus_model::data::CustomData;
use serde::{Deserialize, Serialize};
use rust_decimal::Decimal;

pub use crate::common::enums::Offset;
use crate::common::{enums::split_future_id, exchange_rules::ExchangeRules};

/// One physical inventory bucket. Reserved is the effective native
/// commitment, not an extra deduction of the broker's frozen quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseBucket {
    pub quantity: Quantity,
    pub reserved: Quantity,
}

impl CloseBucket {
    pub fn available(&self) -> Result<Quantity> {
        let quantity = self.quantity.as_decimal();
        let reserved = self.reserved.as_decimal();
        ensure!(quantity.fract().is_zero() && reserved.fract().is_zero()
            && reserved >= Decimal::ZERO && quantity >= reserved,
            "CTP inconsistent physical close bucket");
        Ok(Quantity::from_decimal_dp(quantity - reserved, 0)?)
    }
}

/// Physical quantities belong to the account, not a strategy PositionId.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseInventory {
    pub instrument_id: InstrumentId,
    pub side: PositionSide,
    #[serde(flatten)]
    pub position: ClosePosition,
}

/// Both modes retain physical today/yesterday quantities. Only the dated
/// mode asserts an allocation of effective commitments to date buckets.
/// The old flat dated JSON fields are retained; total-only rows use
/// distinct quantity field names so an old reader cannot invent buckets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClosePosition {
    Dated { today: CloseBucket, yesterday: CloseBucket },
    Undated {
        #[serde(rename = "today_quantity")]
        today: Quantity,
        #[serde(rename = "yesterday_quantity")]
        yesterday: Quantity,
        reserved: Quantity,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseCapacity {
    Dated { today: Quantity, yesterday: Quantity },
    Undated { total: Quantity },
}

impl CloseInventory {
    pub fn capacity(&self) -> Result<CloseCapacity> {
        let rules = ExchangeRules::new(split_future_id(&self.instrument_id)?.1);
        ensure!(self.side != PositionSide::Flat, "CTP inventory direction must be long or short");
        match self.position {
            ClosePosition::Dated { today, yesterday } => {
                ensure!(rules.dated(), "CTP dated inventory outside market model");
                Ok(CloseCapacity::Dated { today: today.available()?, yesterday: yesterday.available()? })
            }
            ClosePosition::Undated { today, yesterday, reserved } => {
                ensure!(!rules.dated(), "CTP total inventory outside market model");
                let today = today.as_decimal();
                let yesterday = yesterday.as_decimal();
                let reserved = reserved.as_decimal();
                ensure!([today, yesterday, reserved].into_iter()
                    .all(|v| v >= Decimal::ZERO && v.fract().is_zero()),
                    "Invalid CTP total close inventory");
                let total = today.checked_add(yesterday)
                    .ok_or_else(|| anyhow::anyhow!("CTP physical quantity overflow"))?;
                ensure!(total >= reserved, "CTP total reservation exceeds position");
                Ok(CloseCapacity::Undated { total: Quantity::from_decimal_dp(total - reserved, 0)? })
            }
        }
    }

    /// Compatibility accessor for consumers requiring explicit date buckets.
    pub fn dated_buckets(&self) -> Result<(CloseBucket, CloseBucket)> {
        self.capacity()?;
        match self.position {
            ClosePosition::Dated { today, yesterday } => Ok((today, yesterday)),
            ClosePosition::Undated { .. } => anyhow::bail!("CTP inventory has total-only reservations"),
        }
    }
}

/// Latest account/contract-scoped native observation. None means invalid coverage;
/// a missing contract/direction row is not a positive permission to close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseAvailability {
    pub account_id: AccountId,
    pub instrument_id: InstrumentId,
    pub trading_day: String,
    pub inventory: Option<Vec<CloseInventory>>,
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
}

impl CloseAvailability {
    pub const TYPE_NAME: &'static str = "CtpCloseAvailability";

    /// Exact account/contract scope for native Cache and DataActor subscription.
    /// Hex-encode each identity, separated unambiguously; no wildcard.
    pub fn data_type(account: AccountId, instrument: InstrumentId) -> DataType {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let instrument = instrument.to_string();
        let mut identifier = String::with_capacity(2 * (account.as_str().len() + instrument.len()) + 1);
        let append_hex = |out: &mut String, value: &str| {
            for byte in value.bytes() {
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 15) as usize] as char);
            }
        };
        append_hex(&mut identifier, account.as_str());
        identifier.push('-');
        append_hex(&mut identifier, &instrument);
        DataType::new(Self::TYPE_NAME, None, Some(identifier))
    }

    /// None is unknown coverage or an absent direction, not zero.
    pub fn capacity(&self, instrument: InstrumentId, side: PositionSide)
        -> Result<Option<CloseCapacity>> {
        if instrument != self.instrument_id { return Ok(None); }
        let Some(rows) = &self.inventory else { return Ok(None) };
        ensure!(rows.iter().all(|row| row.instrument_id == instrument),
            "CTP close inventory outside observation scope");
        let mut matched = rows.iter().filter(|row| row.instrument_id == instrument && row.side == side);
        let Some(row) = matched.next() else { return Ok(None) };
        ensure!(matched.next().is_none(), "Duplicate CTP close inventory scope");
        Ok(Some(row.capacity()?))
    }

    /// Legacy dated-only accessor. Total-only observations cannot be
    /// represented as two available buckets; use capacity for all markets.
    pub fn available(&self, instrument: InstrumentId, side: PositionSide)
        -> Result<Option<(Quantity, Quantity)>> {
        Ok(match self.capacity(instrument, side)? {
            Some(CloseCapacity::Dated { today, yesterday }) => Some((today, yesterday)),
            _ => None,
        })
    }

    #[cfg(any(test, feature = "ctp", feature = "openctp"))]
    pub(crate) fn into_custom_data(self) -> CustomData {
        let data_type = Self::data_type(self.account_id, self.instrument_id);
        CustomData::new(Arc::new(self), data_type)
    }
}

impl HasTsInit for CloseAvailability {
    fn ts_init(&self) -> UnixNanos { self.ts_init }
}

impl CustomDataTrait for CloseAvailability {
    fn type_name(&self) -> &'static str { Self::TYPE_NAME }
    fn type_name_static() -> &'static str { Self::TYPE_NAME }
    fn as_any(&self) -> &dyn Any { self }
    fn ts_event(&self) -> UnixNanos { self.ts_event }
    fn to_json(&self) -> Result<String> { Ok(serde_json::to_string(self)?) }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> { Arc::new(self.clone()) }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
    fn from_json(value: serde_json::Value) -> Result<Arc<dyn CustomDataTrait>> {
        Ok(Arc::new(serde_json::from_value::<Self>(value)?))
    }
}

/// The caller must choose a policy explicitly; there is no default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosePriority {
    TodayOnly,
    YesterdayOnly,
    TodayFirst,
    YesterdayFirst,
}

/// Allocate one positive whole-lot close request into at most two native offsets.
///
/// `native_available` is (today, yesterday), for the same account, contract,
/// position direction and trading day. None denotes unknown coverage.
/// `logical_available` is the Core position quantity less other live/handed-off
/// closes. Neither snapshot authorizes submission; the adapter rechecks both
/// constraints when it takes over the actual standard orders.
///
/// Returns the legs in priority order, with no zero quantities.
/// This dated-bucket helper does not select a market's close rules. Prefer
/// allocate_close_for_market when constructing orders for a known instrument.
pub fn allocate_close(
    request: Quantity,
    logical_available: Quantity,
    native_available: Option<(Quantity, Quantity)>,
    priority: ClosePriority,
) -> Result<Vec<(Offset, Quantity)>> {
    crate::common::exchange_rules::allocate_dated_close(
        request, logical_available, native_available, priority,
    )
}

/// Market-aware pure close allocation. Explicit markets require a
/// caller-selected priority, ordinary markets require None. No send or
/// reservation is performed, and snapshots must still be rechecked.
pub fn allocate_close_for_market(
    instrument: InstrumentId,
    request: Quantity,
    logical_available: Quantity,
    native_available: Option<CloseCapacity>,
    priority: Option<ClosePriority>,
) -> Result<Vec<(Offset, Quantity)>> {
    ExchangeRules::new(split_future_id(&instrument)?.1)
        .allocate_close(request, logical_available, native_available, priority)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_data_type_preserves_original_hex_identity() {
        let account = AccountId::from("CTP-TEST");
        for instrument in ["rb2701-XSGE.CTP", "SR2701-XZCE.CTP", "IF2701-CCFX.CTP"] {
            let id: InstrumentId = instrument.parse().unwrap();
            let hex = |s: &str| s.as_bytes().iter()
                .map(|byte| format!("{byte:02x}")).collect::<String>();
            let expected = DataType::new(CloseAvailability::TYPE_NAME, None,
                Some(format!("{}-{}", hex(account.as_str()), hex(&id.to_string()))));
            assert_eq!(CloseAvailability::data_type(account, id), expected);
        }
    }


    #[test]
    fn account_scoped_observation_distinguishes_unknown_zero_and_reserved() {
        let account = AccountId::from("CTP-TEST");
        let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let row = CloseInventory {
            instrument_id: instrument, side: PositionSide::Long,
            position: ClosePosition::Dated {
                today: CloseBucket { quantity: Quantity::from(3), reserved: Quantity::from(2) },
                yesterday: CloseBucket { quantity: Quantity::from(0), reserved: Quantity::from(0) },
            },
        };
        let mut observation = CloseAvailability {
            account_id: account, instrument_id: instrument, trading_day: "20261201".into(),
            inventory: Some(vec![row]), ts_event: 1.into(), ts_init: 2.into(),
        };
        assert_eq!(observation.available(instrument, PositionSide::Long).unwrap(),
            Some((Quantity::from(1), Quantity::from(0))));
        assert_eq!(observation.available(instrument, PositionSide::Short).unwrap(), None);
        assert_ne!(CloseAvailability::data_type(account, instrument),
            CloseAvailability::data_type(AccountId::from("CTP-OTHER"), instrument));
        let other: InstrumentId = "rb2709-XSGE.CTP".parse().unwrap();
        assert_ne!(CloseAvailability::data_type(account, instrument),
            CloseAvailability::data_type(account, other));
        assert_eq!(observation.available(other, PositionSide::Long).unwrap(), None);
        nautilus_model::data::ensure_custom_data_json_registered::<CloseAvailability>().unwrap();
        let wrapped = observation.clone().into_custom_data();
        let data = nautilus_model::data::Data::Custom(wrapped.clone());
        let encoded = serde_json::to_vec(&data).unwrap();
        assert_eq!(CustomData::from_json_bytes(&encoded).unwrap(), wrapped);
        let legacy = serde_json::to_value(&observation).unwrap();
        let fields = &legacy["inventory"][0];
        assert!(fields.get("today").is_some() && fields.get("yesterday").is_some());
        assert!(fields.get("position").is_none() && fields.get("today_quantity").is_none());
        assert_eq!(serde_json::from_value::<CloseAvailability>(legacy).unwrap(), observation);
        observation.inventory = None;
        assert_eq!(observation.available(instrument, PositionSide::Long).unwrap(), None);
        assert!(CloseBucket { quantity: Quantity::from(1), reserved: Quantity::from(2) }.available().is_err());
    }

    #[test]
    fn all_market_observations_and_plans_distinguish_total_and_dated_capacity() -> Result<()> {
        let account = AccountId::from("CTP-TEST");
        for (symbol, dated) in [
            ("rb2701-XSGE.CTP", true), ("sc2701-XINE.CTP", true),
            ("m2701-XDCE.CTP", false), ("MA2701-XZCE.CTP", false),
            ("IF2701-CCFX.CTP", false), ("si2701-GFEX.CTP", false),
        ] {
            let instrument: InstrumentId = symbol.parse()?;
            let qty = |n: u64| Quantity::from(n);
            let position = if dated {
                ClosePosition::Dated {
                    today: CloseBucket { quantity: qty(3), reserved: qty(1) },
                    yesterday: CloseBucket { quantity: qty(4), reserved: qty(1) },
                }
            } else {
                ClosePosition::Undated { today: qty(3), yesterday: qty(4), reserved: qty(2) }
            };
            let row = CloseInventory { instrument_id: instrument, side: PositionSide::Long, position };
            let observation = CloseAvailability { account_id: account, instrument_id: instrument,
                trading_day: "20261201".into(), inventory: Some(vec![row.clone()]),
                ts_event: 1.into(), ts_init: 2.into() };
            let capacity = observation.capacity(instrument, PositionSide::Long)?;
            assert_eq!(observation.capacity(instrument, PositionSide::Short)?, None);
            let priority = dated.then_some(ClosePriority::TodayFirst);
            let legs = allocate_close_for_market(instrument, qty(4), qty(5), capacity, priority)?;
            let expected = if dated { vec![(Offset::CloseToday, qty(2)), (Offset::CloseYesterday, qty(2))] }
                else { vec![(Offset::Close, qty(4))] };
            assert_eq!(legs, expected);
            assert!(allocate_close_for_market(instrument, qty(6), qty(6), capacity, priority).is_err());
            assert!(allocate_close_for_market(instrument, qty(4), qty(3), capacity, priority).is_err());
            assert!(allocate_close_for_market(instrument, qty(1), qty(1), None, priority).is_err());
            assert_eq!(observation.available(instrument, PositionSide::Long)?.is_some(), dated);
            let json = serde_json::to_value(&observation)?;
            if !dated {
                assert!(json["inventory"][0].get("today").is_none());
                assert!(json["inventory"][0].get("today_quantity").is_some());
                assert!(row.dated_buckets().is_err());
                assert!(allocate_close_for_market(instrument, qty(1), qty(5), capacity,
                    Some(ClosePriority::TodayOnly)).is_err());
            }
            assert_eq!(serde_json::from_value::<CloseAvailability>(json)?, observation);
            nautilus_model::data::ensure_custom_data_json_registered::<CloseAvailability>()?;
            let wrapped = observation.into_custom_data();
            let data = nautilus_model::data::Data::Custom(wrapped.clone());
            assert_eq!(CustomData::from_json_bytes(&serde_json::to_vec(&data)?)?, wrapped);
        }
        Ok(())
    }

    fn plan(request: u64, logical: u64, today: u64, yesterday: u64,
        priority: ClosePriority) -> Result<Vec<(Offset, Quantity)>> {
        allocate_close(Quantity::from(request), Quantity::from(logical),
            Some((Quantity::from(today), Quantity::from(yesterday))), priority)
    }

    #[test]
    fn strict_priority_is_not_minimum_order_count() {
        use ClosePriority::*;
        assert_eq!(plan(3, 5, 1, 4, TodayFirst).unwrap(),
            vec![(Offset::CloseToday, Quantity::from(1)), (Offset::CloseYesterday, Quantity::from(2))]);
        assert_eq!(plan(3, 5, 4, 1, YesterdayFirst).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(1)), (Offset::CloseToday, Quantity::from(2))]);
        assert_eq!(plan(3, 5, 0, 5, TodayFirst).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(3))]);
        assert_eq!(plan(3, 5, 5, 0, YesterdayFirst).unwrap(),
            vec![(Offset::CloseToday, Quantity::from(3))]);
    }

    #[test]
    fn explicit_bucket_never_falls_back() {
        use ClosePriority::*;
        assert!(plan(3, 5, 2, 3, TodayOnly).is_err());
        assert!(plan(3, 5, 3, 2, YesterdayOnly).is_err());
        assert_eq!(plan(2, 5, 2, 3, TodayOnly).unwrap(),
            vec![(Offset::CloseToday, Quantity::from(2))]);
        assert_eq!(plan(2, 5, 3, 2, YesterdayOnly).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(2))]);
    }

    #[test]
    fn independent_bounds_unknown_and_whole_lot_contract() {
        use ClosePriority::*;
        assert!(plan(0, 5, 2, 3, TodayFirst).is_err());
        assert!(plan(4, 3, 2, 3, TodayFirst).is_err());
        assert!(plan(4, 5, 1, 2, TodayFirst).is_err());
        assert!(plan(1, 1, 0, 0, TodayFirst).is_err());
        assert!(allocate_close(Quantity::from(1), Quantity::from(1), None, TodayFirst).is_err());
        assert!(allocate_close(Quantity::from("1.5"), Quantity::from(2),
            Some((Quantity::from(2), Quantity::from(0))), TodayFirst).is_err());
        assert!(allocate_close(Quantity::from(1), Quantity::from("1.5"),
            Some((Quantity::from(2), Quantity::from(0))), TodayFirst).is_err());
        assert!(allocate_close(Quantity::from(1), Quantity::from(2),
            Some((Quantity::from("1.5"), Quantity::from(0))), TodayFirst).is_err());
    }
}
