//! SDK-independent domestic futures rule arithmetic.
//!
//! Pure calculations do not authorize a native command or establish account,
//! trading-day, rate, or callback coverage. A known quota must come from
//! separately certified coverage; live route activation currently supplies none.

use anyhow::{Result, ensure};
use anyhow::Context;
use nautilus_model::{enums::TimeInForce, types::Quantity};
use rust_decimal::Decimal;
use serde::{Serialize, Serializer};

use crate::{close::{CloseCapacity, ClosePriority}, common::enums::{CtpExchange, Offset}};

/// Standard limit instructions expressible by the CTP wire protocol.
/// Venue/product/session acceptance is separate from structural translation.
pub(crate) fn supports_limit_time_in_force(value: TimeInForce) -> bool {
    matches!(value, TimeInForce::Day | TimeInForce::Ioc | TimeInForce::Fok)
}

/// Unprotected single-leg futures Market with an explicit immediate TIF.
/// Do not translate day/market-to-limit, protected or depth-limited orders.
/// CTP wire evidence is not venue admission evidence.
pub(crate) fn supports_market_time_in_force(exchange: CtpExchange, value: TimeInForce) -> bool {
    matches!((exchange, value),
        (CtpExchange::Dce | CtpExchange::Gfex, TimeInForce::Ioc | TimeInForce::Fok)
        | (CtpExchange::Czce, TimeInForce::Ioc))
}

/// Explicit CFFEX counterparty depth, never inferred from current quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarketDepth {
    One,
    Five,
}

impl MarketDepth {
    pub(crate) fn supports(exchange: CtpExchange, tif: TimeInForce) -> bool {
        exchange == CtpExchange::Cffex && tif == TimeInForce::Ioc
    }
}

/// Protected single-leg futures market intent. This is an exchange-domain
/// shape, not an assertion that current CTP wire or reporting is verified.
pub(crate) fn supports_protected_market_time_in_force(exchange: CtpExchange, value: TimeInForce) -> bool {
    matches!(exchange, CtpExchange::Shfe | CtpExchange::Ine)
        && matches!(value, TimeInForce::Ioc | TimeInForce::Fok)
}

fn serialize_amount<S: Serializer>(value: &Option<Decimal>, serializer: S) -> Result<S::Ok, S::Error> {
    value.map(|amount| amount.to_string()).serialize(serializer)
}

/// Both terms are required for an economic estimate; a known zero is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct RateTerms {
    #[serde(serialize_with = "serialize_amount")]
    pub by_money: Option<Decimal>,
    #[serde(serialize_with = "serialize_amount")]
    pub by_volume: Option<Decimal>,
}

impl RateTerms {
    /// An unrounded estimate, never a settlement amount. The caller must
    /// establish direction/offset, price basis, rate scope and effective time.
    pub(crate) fn estimate(self, price: Decimal, multiplier: i32, quantity: u32) -> Result<Decimal> {
        let money = self.by_money.context("Unknown by-money rate")?;
        let volume = self.by_volume.context("Unknown by-volume rate")?;
        ensure!(price > Decimal::ZERO && multiplier > 0 && quantity > 0, "Invalid rate estimate inputs");
        ensure!(money >= Decimal::ZERO && volume >= Decimal::ZERO, "Negative rate");
        price.checked_mul(Decimal::from(multiplier))
            .and_then(|notional| notional.checked_mul(money))
            .and_then(|amount| amount.checked_add(volume))
            .and_then(|amount| amount.checked_mul(Decimal::from(quantity)))
            .context("Rate estimate exceeds Decimal bounds")
    }
}

fn checked_close_request(request: Quantity, logical_available: Quantity) -> Result<Decimal> {
    let requested = request.as_decimal();
    let logical = logical_available.as_decimal();
    ensure!(requested > Decimal::ZERO && requested.fract().is_zero(),
        "CTP close quantity must be positive whole lots");
    ensure!(logical >= Decimal::ZERO && logical.fract().is_zero(),
        "Invalid CTP logical close availability");
    ensure!(requested <= logical, "CTP insufficient logical close availability");
    Ok(requested)
}

pub(crate) fn allocate_dated_close(
    request: Quantity,
    logical_available: Quantity,
    native_available: Option<(Quantity, Quantity)>,
    priority: ClosePriority,
) -> Result<Vec<(Offset, Quantity)>> {
    let legs = dated_close_plan(request, logical_available, native_available, priority)?;
    legs.into_iter().filter(|(_, quantity)| !quantity.is_zero())
        .map(|(offset, quantity)| Ok((offset, Quantity::from_decimal_dp(quantity, 0)?)))
        .collect()
}

/// Fixed two-slot allocation shared by the public planning helper and
/// single-order native admission. Empty legs have zero quantities; this
/// intermediate value performs no I/O, allocation, or reservation.
fn dated_close_plan(
    request: Quantity,
    logical_available: Quantity,
    native_available: Option<(Quantity, Quantity)>,
    priority: ClosePriority,
) -> Result<[(Offset, Decimal); 2]> {
    let requested = checked_close_request(request, logical_available)?;
    let (today, yesterday) = native_available
        .ok_or_else(|| anyhow::anyhow!("CTP physical inventory is not covered"))?;
    let today = today.as_decimal();
    let yesterday = yesterday.as_decimal();
    ensure!(today >= Decimal::ZERO && yesterday >= Decimal::ZERO
        && today.fract().is_zero() && yesterday.fract().is_zero(),
        "Invalid CTP physical close availability");
    let mut legs = match priority {
        ClosePriority::TodayOnly => [(Offset::CloseToday, today), (Offset::CloseYesterday, Decimal::ZERO)],
        ClosePriority::YesterdayOnly => [(Offset::CloseYesterday, yesterday), (Offset::CloseToday, Decimal::ZERO)],
        ClosePriority::TodayFirst => [(Offset::CloseToday, today), (Offset::CloseYesterday, yesterday)],
        ClosePriority::YesterdayFirst => [(Offset::CloseYesterday, yesterday), (Offset::CloseToday, today)],
    };
    let mut remaining = requested;
    for (_, available) in &mut legs {
        let quantity = remaining.min(*available);
        *available = quantity;
        remaining -= quantity;
    }
    ensure!(remaining.is_zero(), "CTP insufficient physical close availability");
    Ok(legs)
}

// This allocation is an internal value, not an order or fee ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommissionAllocation {
    Open(u32),
    Close { ordinary: u32, today: u32 },
    UnallocatedClose(u32),
}

impl CommissionAllocation {
    /// Translation of the existing observed-offset estimate. No new market
    /// rules or history/command admission are implied by this mapping.
    pub(crate) fn from_observed_offset(offset: Offset, qty: u32) -> Self {
        match offset {
            Offset::Open => Self::Open(qty),
            Offset::CloseToday => Self::Close { ordinary: 0, today: qty },
            Offset::CloseYesterday => Self::Close { ordinary: qty, today: 0 },
            Offset::Close => Self::UnallocatedClose(qty),
        }
    }

    pub(crate) fn estimate(
        self, price: Decimal, multiplier: i32,
        open: RateTerms, close: RateTerms, close_today: RateTerms,
    ) -> Result<Decimal> {
        match self {
            Self::Open(qty) => open.estimate(price, multiplier, qty),
            Self::Close { ordinary, today } => {
                ensure!(ordinary.checked_add(today).context("CTP fee quantity overflow")? > 0,
                    "Invalid rate estimate inputs");
                let ordinary_fee = if ordinary == 0 { Decimal::ZERO }
                    else { close.estimate(price, multiplier, ordinary)? };
                let today_fee = if today == 0 { Decimal::ZERO }
                    else { close_today.estimate(price, multiplier, today)? };
                ordinary_fee.checked_add(today_fee).context("Rate estimate exceeds Decimal bounds")
            }
            Self::UnallocatedClose(qty) => {
                ensure!(close.estimate(price, multiplier, 1)? == close_today.estimate(price, multiplier, 1)?,
                    "CTP generic close needs today's allocation to determine commission");
                close.estimate(price, multiplier, qty)
            }
        }
    }
}

// Internal rule selection, not an execution admission mechanism.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExchangeRules {
    exchange: CtpExchange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PositionConsumption {
    pub(crate) today: u32,
    pub(crate) yesterday: u32,
}

impl ExchangeRules {
    pub(crate) fn new(exchange: CtpExchange) -> Self { Self { exchange } }

    pub(crate) fn dated(self) -> bool {
        matches!(self.exchange, CtpExchange::Shfe | CtpExchange::Ine)
    }

    /// The adapter's intended canonical command offsets for ordinary
    /// speculative single-leg futures. This is structural translation,
    /// not broker admission, fee evidence or a physical inventory receipt.
    pub(crate) fn accepts_order_offset(self, offset: Offset) -> bool {
        match offset {
            Offset::Open => true,
            Offset::Close => !self.dated(),
            Offset::CloseToday | Offset::CloseYesterday => self.dated(),
        }
    }

    /// Resolve a fixed native offset, or leave a dated reduce-only order
    /// unresolved for the worker's current inventory. No native admission is
    /// implied. Core OMS, position direction and logical availability belong to the caller.
    pub(crate) fn resolve_order_offset(self, closes: bool, explicit: Option<Offset>) -> Result<Option<Offset>> {
        let offset = match explicit {
            Some(offset) => offset,
            None if !closes => Offset::Open,
            None if !self.dated() => Offset::Close,
            None => return Ok(None),
        };
        ensure!(closes == (offset != Offset::Open), "CTP offset conflicts with logical open/close intent");
        ensure!(self.accepts_order_offset(offset), "Invalid CTP order intent or market offset");
        Ok(Some(offset))
    }

    /// Choose a single dated bucket only when exactly one can satisfy the
    /// entire order. The caller supplies current, already-unfrozen native
    /// capacity for the same account/contract/direction/day. There is no
    /// implicit priority, splitting, partial submission, or reservation here.
    pub(crate) fn select_unique_dated_close(self, request: Quantity, today: Quantity,
        yesterday: Quantity) -> Result<Offset> {
        ensure!(self.dated(), "CTP automatic dated close requires a dated market");
        let requested = checked_close_request(request, request)?;
        let today = today.as_decimal();
        let yesterday = yesterday.as_decimal();
        ensure!(today >= Decimal::ZERO && yesterday >= Decimal::ZERO
            && today.fract().is_zero() && yesterday.fract().is_zero(),
            "Invalid CTP physical close availability");
        match (today >= requested, yesterday >= requested) {
            (true, false) => Ok(Offset::CloseToday),
            (false, true) => Ok(Offset::CloseYesterday),
            (true, true) => anyhow::bail!("CTP dated close has two sufficient buckets; explicit priority required"),
            (false, false) => {
                let total = today.checked_add(yesterday).context("CTP close capacity overflow")?;
                ensure!(total >= requested, "CTP insufficient physical close availability");
                anyhow::bail!("CTP dated close requires multiple Core orders")
            }
        }
    }

    /// Apply the explicit account/client preference to an untagged dated
    /// order. None preserves unique-bucket admission. A two-leg plan cannot
    /// be represented by one standard order and is rejected unchanged.
    /// The caller has already checked Core logical close availability.
    pub(crate) fn select_dated_close(self, request: Quantity, today: Quantity,
        yesterday: Quantity, priority: Option<ClosePriority>) -> Result<Offset> {
        let Some(priority) = priority else {
            return self.select_unique_dated_close(request, today, yesterday);
        };
        ensure!(self.dated(), "CTP automatic dated close requires a dated market");
        let [(first, first_qty), (second, second_qty)] =
            dated_close_plan(request, request, Some((today, yesterday)), priority)?;
        match (first_qty.is_zero(), second_qty.is_zero()) {
            (false, true) => Ok(first),
            (true, false) => Ok(second),
            (false, false) => anyhow::bail!("CTP dated close requires multiple Core orders"),
            (true, true) => anyhow::bail!("CTP dated close plan has no quantity"),
        }
    }

    pub(crate) fn allocate_close(
        self, request: Quantity, logical_available: Quantity,
        native_available: Option<CloseCapacity>, priority: Option<ClosePriority>,
    ) -> Result<Vec<(Offset, Quantity)>> {
        match (self.accepts_order_offset(Offset::CloseToday), native_available, priority) {
            (true, Some(CloseCapacity::Dated { today, yesterday }), Some(priority)) =>
                allocate_dated_close(request, logical_available, Some((today, yesterday)), priority),
            (false, Some(CloseCapacity::Undated { total }), None) => {
                let requested = checked_close_request(request, logical_available)?;
                let available = total.as_decimal();
                ensure!(available >= Decimal::ZERO && available.fract().is_zero(),
                    "Invalid CTP physical close availability");
                ensure!(requested <= available, "CTP insufficient physical close availability");
                Ok(vec![(Offset::Close, Quantity::from_decimal_dp(requested, 0)?)])
            }
            _ => anyhow::bail!("CTP close capacity or priority is not applicable"),
        }
    }

    pub(crate) fn consume_position(self, offset: Offset, qty: u32, today: u64, yesterday: u64)
        -> Result<PositionConsumption> {
        ensure!(qty > 0, "Invalid CTP close quantity");
        let y = match (self.dated(), offset) {
            (true, Offset::CloseToday) => 0,
            (true, Offset::CloseYesterday) => qty,
            // Physical consumption and commission quota are independent.
            // The ordinary-market FIFO candidate does not certify a fee
            // model or permission to send, including for GFEX.
            (false, Offset::Close) => yesterday.min(u64::from(qty)) as u32,
            _ => anyhow::bail!("CTP position consumption rule unavailable"),
        };
        let t = qty - y;
        ensure!(u64::from(t) <= today && u64::from(y) <= yesterday,
            "CTP insufficient physical position");
        Ok(PositionConsumption { today: t, yesterday: y })
    }


}

#[cfg(test)]
mod tests {
    use super::*;

    // Research candidates, not runtime exchange rules.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct CommissionPlan {
        allocation: CommissionAllocation,
        quota_after: Option<u64>,
    }

    impl ExchangeRules {
        // Only these candidate quota algorithms have external evidence sufficient
        // for ER2. GFEX remains unallocated; none of these are production gates.
        fn quota_model(self) -> bool {
            matches!(self.exchange, CtpExchange::Dce | CtpExchange::Czce | CtpExchange::Cffex)
        }

        fn allocate_commission(self, offset: Offset, qty: u32, quota_before: Option<u64>)
            -> Result<CommissionPlan> {
            ensure!(qty > 0, "Invalid CTP commission quantity");
            let (allocation, quota_after) = match offset {
                Offset::Open => {
                    let after = if self.quota_model() {
                        quota_before.map(|a| a.checked_add(u64::from(qty))
                            .context("CTP commission quota overflow")).transpose()?
                    } else { None };
                    (CommissionAllocation::Open(qty), after)
                }
                Offset::Close if self.quota_model() => {
                    if let Some(a) = quota_before {
                        let today = a.min(u64::from(qty)) as u32;
                        (CommissionAllocation::Close { ordinary: qty - today, today }, Some(a - u64::from(today)))
                    } else {
                        (CommissionAllocation::UnallocatedClose(qty), None)
                    }
                }
                Offset::Close => (CommissionAllocation::UnallocatedClose(qty), None),
                Offset::CloseToday | Offset::CloseYesterday if self.dated() =>
                    (CommissionAllocation::from_observed_offset(offset, qty), None),
                _ => anyhow::bail!("CTP commission allocation rule unavailable"),
            };
            Ok(CommissionPlan { allocation, quota_after })
        }

        /// Recover only the current quota, not fees of individual historical
        /// fills. The caller must prove a covered initial quota and complete
        /// chronological groups of unique trades for one account/day/contract/
        /// hedge/held side. A group is (opened, closed) with unknown internal
        /// order; a verified individual trade is a group with one zero count.
        /// No arbitrary TradeID or callback-order tie breaker is used.
        fn recover_quota(
            self, initial: Option<u64>, groups: impl IntoIterator<Item = (u64, u64)>,
        ) -> Result<Option<u64>> {
            ensure!(self.quota_model(), "CTP quota recovery rule unavailable");
            let Some(initial) = initial else { return Ok(None); };
            let (mut low, mut high) = (initial, initial);
            for (opened, closed) in groups {
                low = low.checked_add(opened).context("CTP quota replay overflow")?
                    .saturating_sub(closed);
                high = high.saturating_sub(closed).checked_add(opened)
                    .context("CTP quota replay overflow")?;
            }
            Ok((low == high).then_some(low))
        }
    
        /// Candidate interval propagation, not a certified runtime seed.
        /// An allocation can be unique even when the remaining quota is not.
        /// Reuse the exact allocation at both endpoints; monotonicity makes
        /// equal endpoint allocations sufficient. A fee failure cannot change
        /// the interval implied by the observed quantity.
        fn allocate_commission_bounds(self, offset: Offset, qty: u32, bounds: (u64, u64))
            -> Result<(CommissionAllocation, (u64, u64))> {
            ensure!(self.quota_model() && bounds.0 <= bounds.1
                && matches!(offset, Offset::Open | Offset::Close),
                "CTP commission quota interval unavailable");
            let low = self.allocate_commission(offset, qty, Some(bounds.0))?;
            let high = self.allocate_commission(offset, qty, Some(bounds.1))?;
            let allocation = if low.allocation == high.allocation { low.allocation }
                else { CommissionAllocation::UnallocatedClose(qty) };
            Ok((allocation, (low.quota_after.context("Missing lower quota")?,
                high.quota_after.context("Missing upper quota")?)))
        }
    }

    fn fixed(tenths: i64) -> RateTerms {
        RateTerms { by_money: Some(Decimal::ZERO), by_volume: Some(Decimal::new(tenths, 1)) }
    }
    fn unknown() -> RateTerms {
        RateTerms { by_money: None, by_volume: None }
    }
    fn fee(plan: CommissionPlan, rates: [RateTerms; 3]) -> Decimal {
        plan.allocation.estimate(Decimal::ONE, 1, rates[0], rates[1], rates[2]).unwrap()
    }

    #[test]
    fn canonical_command_offsets_cover_every_ctp_exchange() {
        for market in [CtpExchange::Shfe, CtpExchange::Ine, CtpExchange::Dce,
            CtpExchange::Czce, CtpExchange::Cffex, CtpExchange::Gfex] {
            let rules = ExchangeRules::new(market);
            let explicit = matches!(market, CtpExchange::Shfe | CtpExchange::Ine);
            assert!(rules.accepts_order_offset(Offset::Open));
            assert_eq!(rules.accepts_order_offset(Offset::Close), !explicit);
            assert_eq!(rules.accepts_order_offset(Offset::CloseToday), explicit);
            assert_eq!(rules.accepts_order_offset(Offset::CloseYesterday), explicit);
        }
    }

    #[test]
    fn unique_dated_close_never_invents_a_priority_or_splits() {
        for market in [CtpExchange::Shfe, CtpExchange::Ine] {
            let rules = ExchangeRules::new(market);
            for today in 0_u64..=4 {
                for yesterday in 0_u64..=4 {
                    for request in 1_u64..=9 {
                        let actual = rules.select_unique_dated_close(
                            Quantity::from(request), Quantity::from(today), Quantity::from(yesterday));
                        let expected = match (today >= request, yesterday >= request) {
                            (true, false) => Some(Offset::CloseToday),
                            (false, true) => Some(Offset::CloseYesterday),
                            _ => None,
                        };
                        assert_eq!(actual.ok(), expected, "{market:?}: {request}/{today}/{yesterday}");
                    }
                }
            }
            let q = Quantity::from(1);
            assert!(rules.select_unique_dated_close(Quantity::from(0), q, q).is_err());
            assert!(rules.select_unique_dated_close(Quantity::from("0.5"), q, q).is_err());
            assert!(rules.select_unique_dated_close(q, Quantity::from("1.5"), q).is_err());
        }
        assert!(ExchangeRules::new(CtpExchange::Dce).select_unique_dated_close(
            Quantity::from(1), Quantity::from(1), Quantity::from(0)).is_err());
    }

    #[test]
    fn dated_close_priority_preserves_strict_plan_and_single_order_boundary() {
        use ClosePriority::*;
        let rules = ExchangeRules::new(CtpExchange::Shfe);
        let q = |lots: u64| Quantity::from(lots);
        let select = |request: u64, today: u64, yesterday: u64, priority| {
            rules.select_dated_close(q(request), q(today), q(yesterday), priority)
        };
        assert_eq!(select(2, 3, 5, Some(TodayFirst)).unwrap(), Offset::CloseToday);
        assert_eq!(select(2, 3, 5, Some(YesterdayFirst)).unwrap(), Offset::CloseYesterday);
        assert_eq!(select(2, 3, 5, Some(TodayOnly)).unwrap(), Offset::CloseToday);
        assert_eq!(select(2, 3, 5, Some(YesterdayOnly)).unwrap(), Offset::CloseYesterday);
        assert!(select(2, 3, 5, None).is_err());
        assert!(select(4, 3, 5, Some(TodayFirst)).unwrap_err().to_string().contains("multiple Core orders"));
        assert_eq!(select(4, 3, 5, Some(YesterdayFirst)).unwrap(), Offset::CloseYesterday);
        assert!(select(4, 3, 5, Some(TodayOnly)).is_err());
        assert_eq!(select(4, 3, 5, Some(YesterdayOnly)).unwrap(), Offset::CloseYesterday);
        assert_eq!(select(4, 0, 5, Some(TodayFirst)).unwrap(), Offset::CloseYesterday);
        assert_eq!(select(4, 5, 0, Some(YesterdayFirst)).unwrap(), Offset::CloseToday);
        assert!(select(4, 0, 5, Some(TodayOnly)).is_err());
        assert!(select(4, 5, 0, Some(YesterdayOnly)).is_err());
        assert!(select(9, 3, 5, Some(TodayFirst)).is_err());
        assert!(select(0, 3, 5, Some(TodayFirst)).is_err());
        assert!(rules.select_dated_close(Quantity::from("0.5"), q(3), q(5), Some(TodayFirst)).is_err());
        assert!(ExchangeRules::new(CtpExchange::Dce).select_dated_close(
            q(1), q(1), q(1), Some(TodayFirst)).is_err());

        for market in [CtpExchange::Shfe, CtpExchange::Ine] {
            let rules = ExchangeRules::new(market);
            for today in 0_u64..=4 {
                for yesterday in 0_u64..=4 {
                    for request in 1_u64..=9 {
                        for priority in [TodayFirst, YesterdayFirst, TodayOnly, YesterdayOnly] {
                            let capacity = Some(CloseCapacity::Dated { today: q(today), yesterday: q(yesterday) });
                            let expected = rules.allocate_close(q(request), q(request), capacity, Some(priority))
                                .ok().and_then(|legs| match legs.as_slice() {
                                    [(offset, quantity)] if *quantity == q(request) => Some(*offset),
                                    _ => None,
                                });
                            let actual = rules.select_dated_close(q(request), q(today), q(yesterday), Some(priority));
                            assert_eq!(actual.ok(), expected, "{market:?}/{priority:?}: {request}/{today}/{yesterday}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dated_and_undated_close_plans_keep_intents_and_bounds() {
        let dated = ExchangeRules::new(CtpExchange::Shfe);
        let ordinary = ExchangeRules::new(CtpExchange::Dce);
        let (q, logical) = (Quantity::from(4), Quantity::from(5));
        let caps = Some(CloseCapacity::Dated { today: Quantity::from(2), yesterday: Quantity::from(3) });
        let total = Some(CloseCapacity::Undated { total: Quantity::from(5) });
        assert_eq!(dated.allocate_close(q, logical, caps, Some(ClosePriority::YesterdayFirst)).unwrap(),
            vec![(Offset::CloseYesterday, Quantity::from(3)), (Offset::CloseToday, Quantity::from(1))]);
        assert_eq!(ordinary.allocate_close(q, logical, total, None).unwrap(), vec![(Offset::Close, q)]);
        assert!(ordinary.allocate_close(q, logical, total, Some(ClosePriority::TodayFirst)).is_err());
        assert!(dated.allocate_close(q, logical, total, None).is_err());
        assert!(dated.allocate_close(q, logical, caps, None).is_err());
        assert!(ordinary.allocate_close(q, Quantity::from(3), total, None).is_err());
        assert!(ordinary.allocate_close(q, logical, None, None).is_err());
        assert!(ordinary.allocate_close(Quantity::from("1.5"), logical, total, None).is_err());
    }

    // Source: c1a9562 testdata/ctp/ctp-slices-20260921{,-2..-10}.json.
    // Reduced fixed-lot evidence, not a raw SDK replay or production assertion.
    #[test]
    fn external_dce_czce_three_closes_keep_physical_and_fee_allocation_separate() {
        for (exchange, rates, expected) in [
            (CtpExchange::Dce, [fixed(2), fixed(2), fixed(1)], [1, 1, 2]),
            (CtpExchange::Czce, [fixed(20), fixed(20), fixed(60)], [60, 60, 20]),
        ] {
            let rules = ExchangeRules::new(exchange);
            let open = rules.allocate_commission(Offset::Open, 2, Some(0)).unwrap();
            assert_eq!(fee(open, rates), rates[0].estimate(Decimal::ONE, 1, 2).unwrap());
            let (mut t, mut y, mut a) = (2_u64, 1_u64, open.quota_after);
            for (i, expected_fee) in expected.into_iter().enumerate() {
                let p = rules.consume_position(Offset::Close, 1, t, y).unwrap();
                let plan = rules.allocate_commission(Offset::Close, 1, a).unwrap();
                t -= u64::from(p.today); y -= u64::from(p.yesterday); a = plan.quota_after;
                assert_eq!((t,y), [(2,0),(1,0),(0,0)][i]);
                assert_eq!(fee(plan, rates), Decimal::new(expected_fee, 1));
                assert!(a.unwrap() <= t);
            }
            assert_eq!(a, Some(0));
        }
    }

    // 20260923-15..-20: m2703/MA703, one Close trade of volume 2.
    #[test]
    fn external_mixed_close_is_one_allocation_and_one_amount() {
        for (exchange, rates, expected) in [
            (CtpExchange::Dce, [fixed(2),fixed(2),fixed(1)], 3),
            (CtpExchange::Czce, [fixed(20),fixed(20),fixed(60)], 80),
        ] {
            let rules = ExchangeRules::new(exchange);
            let open = rules.allocate_commission(Offset::Open, 1, Some(0)).unwrap();
            let plan = rules.allocate_commission(Offset::Close, 2, open.quota_after).unwrap();
            assert_eq!(rules.consume_position(Offset::Close, 2, 1, 1).unwrap(),
                PositionConsumption { today: 1, yesterday: 1 });
            assert_eq!(plan.allocation, CommissionAllocation::Close { ordinary: 1, today: 1 });
            assert_eq!(plan.quota_after, Some(0));
            assert_eq!(fee(plan, rates), Decimal::new(expected, 1));
        }
    }

    // 20260923-7..-14: independently scoped long and short quotas.
    #[test]
    fn external_direction_scopes_do_not_share_quota() {
        for (exchange, rates, close_long, close_short) in [
            (CtpExchange::Dce, [fixed(2),fixed(2),fixed(1)], 2, 1),
            (CtpExchange::Czce, [fixed(20),fixed(20),fixed(60)], 20, 60),
        ] {
            let rules = ExchangeRules::new(exchange);
            let long_quota = Some(0);
            let short = rules.allocate_commission(Offset::Open, 1, Some(0)).unwrap();
            let long = rules.allocate_commission(Offset::Close, 1, long_quota).unwrap();
            assert_eq!(long.quota_after, Some(0));
            assert_eq!(fee(long, rates), Decimal::new(close_long, 1));
            assert_eq!(short.quota_after, Some(1));
            let short_close = rules.allocate_commission(Offset::Close, 1, short.quota_after).unwrap();
            assert_eq!(short_close.quota_after, Some(0));
            assert_eq!(fee(short_close, rates), Decimal::new(close_short, 1));
        }
    }

    #[test]
    fn known_zero_quota_and_unknown_allocation_are_distinct() {
        let rules = ExchangeRules::new(CtpExchange::Dce);
        let unknown_plan = rules.allocate_commission(Offset::Close, 2, None).unwrap();
        let zero = rules.allocate_commission(Offset::Close, 2, Some(0)).unwrap();
        assert_eq!(unknown_plan.allocation, CommissionAllocation::UnallocatedClose(2));
        assert_eq!(unknown_plan.quota_after, None);
        assert_eq!(fee(zero, [unknown(),fixed(2),unknown()]), Decimal::new(4,1));
        assert!(unknown_plan.allocation.estimate(Decimal::ONE,1,unknown(),fixed(2),fixed(1)).is_err());
        assert_eq!(fee(unknown_plan, [unknown(),fixed(2),fixed(2)]), Decimal::new(4,1));
        assert_eq!(rules.allocate_commission(Offset::Open,1,None).unwrap().quota_after,None);
        assert!(rules.allocate_commission(Offset::Open,1,Some(u64::MAX)).is_err());
        let equal = rules.allocate_commission(Offset::Close, 1, Some(2)).unwrap();
        assert_eq!(fee(equal,[unknown(),fixed(2),fixed(2)]),Decimal::new(2,1));
        assert_eq!(equal.quota_after,Some(1));
        let gfex = ExchangeRules::new(CtpExchange::Gfex);
        assert_eq!(gfex.allocate_commission(Offset::Close,1,Some(1)).unwrap().allocation,
            CommissionAllocation::UnallocatedClose(1));
    }

    #[test]
    fn fee_arithmetic_checks_missing_negative_zero_and_overflow() {
        let plan = CommissionAllocation::Close { ordinary: 1, today: 2 };
        let mixed = RateTerms { by_money: Some(Decimal::new(1,4)), by_volume: Some(Decimal::ONE) };
        let price = Decimal::from(3000);
        assert_eq!(plan.estimate(price,10,unknown(),mixed,fixed(5)).unwrap(),Decimal::from(5));
        assert!(plan.estimate(price,10,unknown(),mixed,unknown()).is_err());
        assert!(plan.estimate(price,10,unknown(),fixed(-1),fixed(1)).is_err());
        assert_eq!(plan.estimate(price,10,unknown(),fixed(0),fixed(0)).unwrap(),Decimal::ZERO);
        assert!(CommissionAllocation::Open(0).estimate(price,10,mixed,unknown(),unknown()).is_err());
        assert!(CommissionAllocation::Close { ordinary: u32::MAX, today: 1 }
            .estimate(price,10,unknown(),mixed,mixed).is_err());
        assert!(CommissionAllocation::Open(2).estimate(Decimal::MAX,10,mixed,unknown(),unknown()).is_err());
        let a = RateTerms { by_money: Some(Decimal::new(1,4)), by_volume: Some(Decimal::ZERO) };
        assert_eq!(CommissionAllocation::UnallocatedClose(2).estimate(price,10,unknown(),a,fixed(30)).unwrap(),Decimal::from(6));
        assert!(CommissionAllocation::UnallocatedClose(2).estimate(price+Decimal::ONE,10,unknown(),a,fixed(30)).is_err());
    }

    #[test]
    fn quota_recovery_uses_only_proven_initial_value_and_order() {
        let rules = ExchangeRules::new(CtpExchange::Dce);
        // Identical open/close totals, different execution order.
        assert_eq!(rules.recover_quota(Some(0), [(2, 0), (0, 2)]).unwrap(), Some(0));
        assert_eq!(rules.recover_quota(Some(0), [(0, 2), (2, 0)]).unwrap(), Some(2));
        assert_eq!(rules.recover_quota(Some(0), [(2, 2)]).unwrap(), None);
        // A later close exhausts either possible quota; a later opening
        // then creates a known quota even though earlier fees stay unknown.
        assert_eq!(rules.recover_quota(Some(0), [(2, 2), (0, 2), (1, 0)]).unwrap(), Some(1));
        assert_eq!(rules.recover_quota(Some(3), [(2, 1)]).unwrap(), Some(4));
        assert_eq!(rules.recover_quota(None, [(2, 0), (0, 2)]).unwrap(), None);
        assert!(rules.recover_quota(Some(u64::MAX), [(1, 0)]).is_err());
        assert!(ExchangeRules::new(CtpExchange::Gfex).recover_quota(Some(0), []).is_err());
        assert!(ExchangeRules::new(CtpExchange::Shfe).recover_quota(Some(0), []).is_err());
    }

    #[test]
    fn recovered_quota_drives_next_fill_and_is_independent_of_fee_availability() {
        let rules = ExchangeRules::new(CtpExchange::Czce);
        // A proven zero basis, followed by covered trades. No fee inputs.
        let recovered = rules.recover_quota(Some(0), [(2, 0), (0, 1)]).unwrap();
        let next = rules.allocate_commission(Offset::Close, 2, recovered).unwrap();
        assert_eq!(next.quota_after, Some(0));
        assert_eq!(next.allocation, CommissionAllocation::Close { ordinary: 1, today: 1 });
        assert!(next.allocation.estimate(Decimal::ONE, 1, unknown(), fixed(20), unknown()).is_err());
        // The next allocation sees the real quota change, not the fee result.
        let after = rules.allocate_commission(Offset::Close, 1, next.quota_after).unwrap();
        assert_eq!(after.allocation, CommissionAllocation::Close { ordinary: 1, today: 0 });
        assert_eq!(fee(after, [unknown(), fixed(20), unknown()]), Decimal::from(2));
    }

    #[test]
    fn quota_bounds_preserve_unique_allocations_and_converge_after_exhaustion() {
        for exchange in [CtpExchange::Dce, CtpExchange::Czce, CtpExchange::Cffex] {
            let rules = ExchangeRules::new(exchange);
            let (allocation, after) = rules.allocate_commission_bounds(Offset::Close, 1, (2, 5)).unwrap();
            assert_eq!(allocation, CommissionAllocation::Close { ordinary: 0, today: 1 });
            assert_eq!(after, (1, 4));
            let (allocation, after) = rules.allocate_commission_bounds(Offset::Close, 4, after).unwrap();
            assert_eq!(allocation, CommissionAllocation::UnallocatedClose(4));
            assert_eq!(after, (0, 0));
            let (allocation, after) = rules.allocate_commission_bounds(Offset::Open, 2, after).unwrap();
            assert_eq!(allocation, CommissionAllocation::Open(2));
            assert_eq!(after, (2, 2));
            for lo in 0..=8_u64 {
                for hi in lo..=8 {
                    for qty in 1..=9_u32 {
                        for offset in [Offset::Open, Offset::Close] {
                            let (allocation, after) = rules.allocate_commission_bounds(offset, qty, (lo, hi)).unwrap();
                            let plans: Vec<_> = (lo..=hi).map(|a|
                                rules.allocate_commission(offset, qty, Some(a)).unwrap()).collect();
                            assert_eq!(after, (plans.first().unwrap().quota_after.unwrap(),
                                plans.last().unwrap().quota_after.unwrap()));
                            if plans.iter().all(|p| p.allocation == plans[0].allocation) {
                                assert_eq!(allocation, plans[0].allocation);
                            } else {
                                assert_eq!(allocation, CommissionAllocation::UnallocatedClose(qty));
                            }
                        }
                    }
                }
            }
        }
        let rules = ExchangeRules::new(CtpExchange::Dce);
        assert!(rules.allocate_commission_bounds(Offset::Close, 1, (2, 1)).is_err());
        assert!(rules.allocate_commission_bounds(Offset::Open, 1, (0, u64::MAX)).is_err());
        assert!(rules.allocate_commission_bounds(Offset::Close, 0, (0, 1)).is_err());
        assert!(ExchangeRules::new(CtpExchange::Gfex)
            .allocate_commission_bounds(Offset::Close, 1, (0, 1)).is_err());
    }

    #[test]
    fn position_consumption_and_quota_bound_hold_over_small_exhaustive_states() {
        let rules = ExchangeRules::new(CtpExchange::Dce);
        for t in 0..=8_u64 {
            for y in 0..=8_u64 {
                for a in 0..=t {
                    for q in 1..=t+y {
                        let p = rules.consume_position(Offset::Close,q as u32,t,y).unwrap();
                        let plan = rules.allocate_commission(Offset::Close,q as u32,Some(a)).unwrap();
                        assert_eq!(u64::from(p.today+p.yesterday),q);
                        assert!(plan.quota_after.unwrap() <= t-u64::from(p.today));
                    }
                }
            }
        }
        let shfe = ExchangeRules::new(CtpExchange::Shfe);
        assert_eq!(shfe.consume_position(Offset::CloseToday,2,3,4).unwrap(),PositionConsumption {today:2,yesterday:0});
        assert_eq!(shfe.consume_position(Offset::CloseYesterday,2,3,4).unwrap(),PositionConsumption {today:0,yesterday:2});
        assert!(shfe.consume_position(Offset::CloseToday,4,3,4).is_err());
        assert!(shfe.consume_position(Offset::Close,1,3,4).is_err());
        assert!(rules.consume_position(Offset::Close,8,3,4).is_err());
        assert!(rules.consume_position(Offset::CloseToday,1,3,4).is_err());
    }
}
