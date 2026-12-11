//! Pure close allocation for markets with explicit today/yesterday close offsets.
//! A plan is not an order, reservation or authorization to send.

use anyhow::{Result, ensure};
use nautilus_model::types::Quantity;
use rust_decimal::Decimal;

pub use crate::common::enums::Offset;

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
