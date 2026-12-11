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
    pub today: CloseBucket,
    pub yesterday: CloseBucket,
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
        let hex = |s: &str| s.as_bytes().iter()
            .map(|byte| format!("{byte:02x}")).collect::<String>();
        let identifier = format!("{}-{}", hex(account.as_str()), hex(&instrument.to_string()));
        DataType::new(Self::TYPE_NAME, None, Some(identifier))
    }

    pub fn available(&self, instrument: InstrumentId, side: PositionSide)
        -> Result<Option<(Quantity, Quantity)>> {
        if instrument != self.instrument_id { return Ok(None); }
        let Some(rows) = &self.inventory else { return Ok(None) };
        ensure!(rows.iter().all(|row| row.instrument_id == instrument),
            "CTP close inventory outside observation scope");
        let mut matched = rows.iter().filter(|row| row.instrument_id == instrument && row.side == side);
        let Some(row) = matched.next() else { return Ok(None) };
        ensure!(matched.next().is_none(), "Duplicate CTP close inventory scope");
        Ok(Some((row.today.available()?, row.yesterday.available()?)))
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
pub fn allocate_close(
    request: Quantity,
    logical_available: Quantity,
    native_available: Option<(Quantity, Quantity)>,
    priority: ClosePriority,
) -> Result<Vec<(Offset, Quantity)>> {
    let requested = request.as_decimal();
    let logical = logical_available.as_decimal();
    ensure!(requested > Decimal::ZERO && requested.fract().is_zero(),
        "CTP close quantity must be positive whole lots");
    ensure!(logical >= Decimal::ZERO && logical.fract().is_zero(),
        "Invalid CTP logical close availability");
    ensure!(requested <= logical, "CTP insufficient logical close availability");
    let (today, yesterday) = native_available
        .ok_or_else(|| anyhow::anyhow!("CTP physical inventory is not covered"))?;
    let today = today.as_decimal();
    let yesterday = yesterday.as_decimal();
    ensure!(today >= Decimal::ZERO && yesterday >= Decimal::ZERO
        && today.fract().is_zero() && yesterday.fract().is_zero(),
        "Invalid CTP physical close availability");
    let buckets = match priority {
        ClosePriority::TodayOnly => [(Offset::CloseToday, today), (Offset::CloseYesterday, Decimal::ZERO)],
        ClosePriority::YesterdayOnly => [(Offset::CloseYesterday, yesterday), (Offset::CloseToday, Decimal::ZERO)],
        ClosePriority::TodayFirst => [(Offset::CloseToday, today), (Offset::CloseYesterday, yesterday)],
        ClosePriority::YesterdayFirst => [(Offset::CloseYesterday, yesterday), (Offset::CloseToday, today)],
    };
    let mut remaining = requested;
    let mut legs = Vec::with_capacity(2);
    for (offset, available) in buckets {
        let quantity = remaining.min(available);
        if quantity > Decimal::ZERO {
            legs.push((offset, Quantity::from_decimal_dp(quantity, 0)?));
            remaining -= quantity;
        }
    }
    ensure!(remaining.is_zero(), "CTP insufficient physical close availability");
    Ok(legs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_scoped_observation_distinguishes_unknown_zero_and_reserved() {
        let account = AccountId::from("CTP-TEST");
        let instrument: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let row = CloseInventory {
            instrument_id: instrument, side: PositionSide::Long,
            today: CloseBucket { quantity: Quantity::from(3), reserved: Quantity::from(2) },
            yesterday: CloseBucket { quantity: Quantity::from(0), reserved: Quantity::from(0) },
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
        observation.inventory = None;
        assert_eq!(observation.available(instrument, PositionSide::Long).unwrap(), None);
        assert!(CloseBucket { quantity: Quantity::from(1), reserved: Quantity::from(2) }.available().is_err());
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
