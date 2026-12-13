//! Physical SHFE close constraints from current native position/freeze
//! facts and scoped working close orders. No lot or trade-history rebuild.

use std::collections::{HashMap, HashSet};
use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_model::{
    enums::PositionSide, identifiers::InstrumentId, types::Quantity,
};
use rust_decimal::Decimal;

use crate::{
    close::{CloseBucket, CloseInventory},
    common::enums::{CtpExchange, UnknownCtpExchange, split_future_id},
    ctp_api::{CtpOrderSide, CtpPositionSide, ExecutionCoverage, InvestorRow, Offset, OrderSnapshot, OrderState, PositionBucket, PositionSnapshot},
};
use super::reconciliation::{resolve_instrument, trading_date};

/// One physical position per held direction. Quantity and commitment
/// share the same covered baseline; no independent order or lot ledger.
#[derive(Default)]
pub(super) struct PhysicalInventory {
    contracts: HashMap<InstrumentId, [PhysicalPosition; 2]>,
    changed: HashSet<InstrumentId>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PhysicalBucket {
    quantity: i64,
    reserved: i64,
}

impl PhysicalBucket {
    fn observation(self) -> Result<CloseBucket> {
        Ok(CloseBucket {
            quantity: Quantity::from_decimal_dp(Decimal::from(self.quantity), 0)?,
            reserved: Quantity::from_decimal_dp(Decimal::from(self.reserved), 0)?,
        })
    }

    fn adjust(self, quantity_delta: i64, reserved_delta: i64) -> Result<Self> {
        let quantity = self.quantity.checked_add(quantity_delta).context("CTP physical quantity overflow")?;
        let reserved = self.reserved.checked_add(reserved_delta).context("CTP commitment overflow")?;
        ensure!(quantity >= reserved && reserved >= 0, "CTP physical inventory/commitment conflict");
        Ok(Self { quantity, reserved })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhysicalPosition {
    Dated([PhysicalBucket; 2]),
    // Candidate total-freeze model. No live native projection can certify
    // this baseline yet; never expose it as dated CloseInventory.
    #[cfg(test)]
    Undated { today: i64, yesterday: i64, reserved: i64 },
}

impl Default for PhysicalPosition {
    fn default() -> Self {
        Self::Dated([PhysicalBucket::default(); 2])
    }
}

impl PhysicalPosition {
    fn bucket(self, offset: Offset) -> Result<PhysicalBucket> {
        match self {
            Self::Dated(buckets) => Ok(buckets[bucket_index(offset)?]),
            #[cfg(test)]
            Self::Undated { .. } => anyhow::bail!("CTP total close reservation has no dated allocation"),
        }
    }

    fn adjust_dated(&mut self, offset: Offset, quantity: i64, reserved: i64) -> Result<()> {
        match self {
            Self::Dated(buckets) => {
                let index = bucket_index(offset)?;
                buckets[index] = buckets[index].adjust(quantity, reserved)?;
                Ok(())
            }
            #[cfg(test)]
            Self::Undated { .. } => anyhow::bail!("CTP explicit close bucket unavailable"),
        }
    }

    #[cfg(test)]
    fn undated(today: i64, yesterday: i64, frozen: i64, covered_leaves: i64) -> Result<Self> {
        ensure!(today >= 0 && yesterday >= 0 && frozen >= 0 && frozen == covered_leaves,
            "CTP total freeze/working close coverage mismatch");
        let total = today.checked_add(yesterday).context("CTP physical quantity overflow")?;
        ensure!(frozen <= total, "CTP total freeze exceeds position");
        Ok(Self::Undated { today, yesterday, reserved: frozen })
    }

    #[cfg(test)]
    fn total_available(self) -> Result<i64> {
        match self {
            Self::Undated { today, yesterday, reserved } => today.checked_add(yesterday)
                .and_then(|total| total.checked_sub(reserved))
                .context("CTP total close availability overflow"),
            Self::Dated(_) => anyhow::bail!("CTP total-only availability not applicable"),
        }
    }

    fn reserve(&mut self, offset: Offset, quantity: i64) -> Result<()> {
        self.change_reservation(offset, quantity)
    }

    fn release(&mut self, offset: Offset, quantity: i64) -> Result<()> {
        self.change_reservation(offset, -quantity)
    }

    fn change_reservation(&mut self, offset: Offset, delta: i64) -> Result<()> {
        match self {
            Self::Dated(_) => self.adjust_dated(offset, 0, delta),
            #[cfg(test)]
            Self::Undated { today, yesterday, reserved } => {
                ensure!(offset == Offset::Close, "CTP ordinary close required");
                let next = reserved.checked_add(delta).context("CTP commitment overflow")?;
                *self = Self::undated(*today, *yesterday, next, next)?;
                Ok(())
            }
        }
    }

    fn fill(&mut self, _id: InstrumentId, offset: Offset, quantity: i64) -> Result<()> {
        match self {
            Self::Dated(_) => {
                if offset == Offset::Open {
                    self.adjust_dated(Offset::CloseToday, quantity, 0)
                } else {
                    self.adjust_dated(offset, -quantity, -quantity)
                }
            }
            #[cfg(test)]
            Self::Undated { today, yesterday, reserved } => {
                let (t, y, r) = if offset == Offset::Open {
                    (today.checked_add(quantity).context("CTP physical quantity overflow")?, *yesterday, *reserved)
                } else {
                    let rule = crate::common::exchange_rules::ExchangeRules::new(split_future_id(&_id)?.1);
                    let consumed = rule.consume_position(offset, u32::try_from(quantity)?,
                        u64::try_from(*today)?, u64::try_from(*yesterday)?)?;
                    (*today - i64::from(consumed.today), *yesterday - i64::from(consumed.yesterday),
                        reserved.checked_sub(quantity).context("CTP commitment overflow")?)
                };
                *self = Self::undated(t, y, r, r)?;
                Ok(())
            }
        }
    }
}

impl PhysicalInventory {
    /// Construct a fresh projection from cross-checked native observations.
    /// This does not establish callback attribution or authorize execution.
    /// Never overwrite a running projection with a query snapshot.
    pub(super) fn from_baseline(rows: &[CloseInventory]) -> Result<Self> {
        use rust_decimal::prelude::ToPrimitive;
        let mut inventory = Self::default();
        let mut seen = HashSet::new();
        for row in rows {
            ensure!(split_future_id(&row.instrument_id)?.1 == CtpExchange::Shfe,
                "CTP dated physical baseline outside supported scope");
            ensure!(seen.insert((row.instrument_id, row.side)), "CTP duplicate inventory baseline direction");
            inventory.ensure_contract(row.instrument_id);
            for (offset, bucket) in [(Offset::CloseToday, &row.today), (Offset::CloseYesterday, &row.yesterday)] {
                bucket.available()?;
                let quantity = bucket.quantity.as_decimal().to_i64().context("CTP baseline quantity overflow")?;
                let reserved = bucket.reserved.as_decimal().to_i64().context("CTP baseline reservation overflow")?;
                inventory.mutate(row.instrument_id, row.side, |position|
                    position.adjust_dated(offset, quantity, reserved))?;
            }
        }
        Ok(inventory)
    }

    fn direction(side: PositionSide) -> Result<usize> {
        match side {
            PositionSide::Long => Ok(0),
            PositionSide::Short => Ok(1),
            PositionSide::Flat => anyhow::bail!("CTP physical inventory direction is flat"),
        }
    }

    fn position(&self, id: InstrumentId, side: PositionSide) -> Result<PhysicalPosition> {
        let index = Self::direction(side)?;
        if let Some(positions) = self.contracts.get(&id) {
            return Ok(positions[index]);
        }
        // The covered SHFE projection can represent absent rows as zero.
        // A route/order definition for another market is not zero evidence.
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe,
            "CTP physical inventory outside covered market");
        Ok(PhysicalPosition::default())
    }

    pub(super) fn bucket(&self, id: InstrumentId, side: PositionSide, offset: Offset) -> Result<CloseBucket> {
        self.position(id, side)?.bucket(offset)?.observation()
    }

    pub(super) fn ensure_contract(&mut self, id: InstrumentId) {
        // Called for recovered order definitions as well as inventory rows.
        // Preserve only the current SHFE zero-publication scope.
        if !split_future_id(&id).is_ok_and(|(_, exchange)| exchange == CtpExchange::Shfe) {
            return;
        }
        if let std::collections::hash_map::Entry::Vacant(entry) = self.contracts.entry(id) {
            entry.insert([PhysicalPosition::default(); 2]);
            self.changed.insert(id);
        }
    }

    pub(super) fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.contracts.keys().copied()
    }

    pub(super) fn take_changes(&mut self) -> HashSet<InstrumentId> {
        std::mem::take(&mut self.changed)
    }

    /// Apply one fully checked direction change. Reject without partially
    /// changing quantity or reservation, even on a mixed-bucket close.
    fn mutate(&mut self, id: InstrumentId, side: PositionSide,
        change: impl FnOnce(&mut PhysicalPosition) -> Result<()>) -> Result<()> {
        let index = Self::direction(side)?;
        let prior = self.position(id, side)?;
        let mut next = prior;
        change(&mut next)?;
        if next != prior {
            self.contracts.entry(id).or_default()[index] = next;
            self.changed.insert(id);
        }
        Ok(())
    }

    pub(super) fn reserve(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity > 0, "CTP invalid native reservation quantity");
        if offset == Offset::Open {
            self.position(id, opening_side(side))?;
            self.ensure_contract(id);
            return Ok(());
        }
        self.mutate(id, closing_side(side), |position| position.reserve(offset, quantity))
    }

    pub(super) fn release(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity >= 0, "CTP negative native release quantity");
        if offset == Offset::Open { return Ok(()); }
        self.mutate(id, closing_side(side), |position| position.release(offset, quantity))
    }

    pub(super) fn fill(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity > 0, "CTP invalid native fill quantity");
        let held = if offset == Offset::Open { opening_side(side) } else { closing_side(side) };
        self.mutate(id, held, |position| position.fill(id, offset, quantity))
    }

    pub(super) fn observation(&self, id: InstrumentId) -> Result<Vec<CloseInventory>> {
        [PositionSide::Long, PositionSide::Short].into_iter().map(|side| {
            Ok(CloseInventory { instrument_id: id, side,
                today: self.bucket(id, side, Offset::CloseToday)?,
                yesterday: self.bucket(id, side, Offset::CloseYesterday)? })
        }).collect()
    }
}

pub(super) fn closing_side(side: CtpOrderSide) -> PositionSide {
    match side { CtpOrderSide::Sell => PositionSide::Long, CtpOrderSide::Buy => PositionSide::Short }
}

#[derive(Default)]
struct Totals {
    gross: [i64; 2],
    frozen: [i64; 2],
    position_seen: [bool; 2],
    active: [i64; 2],
    opening_frozen: i64,
    active_opening: i64,
}

fn opening_side(side: CtpOrderSide) -> PositionSide {
    match side { CtpOrderSide::Buy => PositionSide::Long, CtpOrderSide::Sell => PositionSide::Short }
}

fn bucket_index(offset: Offset) -> Result<usize> {
    match offset {
        Offset::CloseToday => Ok(0),
        Offset::CloseYesterday => Ok(1),
        _ => anyhow::bail!("CTP explicit close bucket required"),
    }
}

/// The broker supplies Q (physical lots) and F (already frozen lots).
/// A freshly installed incremental projection may consume/release F only
/// when the corresponding working order commitments are covered. A mismatch
/// means unknown *incremental* availability, not an invalid position report.
/// Neither past opening trades nor PositionDetail lots are needed.
pub(super) fn project_close_constraints(coverage: &ExecutionCoverage, cache: &Cache)
    -> Result<Vec<CloseInventory>> {
    coverage.ensure_current()?;
    let rows = project_close_rows(&coverage.login_trading_day, &coverage.positions, &coverage.orders,
        |symbol, exchange| resolve_instrument(cache, symbol, exchange))?;
    coverage.ensure_current()?;
    Ok(rows)
}

pub(super) fn project_close_rows(
    day: &str, positions: &[PositionSnapshot], orders: &[InvestorRow<OrderSnapshot>],
    resolve: impl Fn(&str, &Result<CtpExchange, UnknownCtpExchange>) -> Result<InstrumentId>,
) -> Result<Vec<CloseInventory>> {
    trading_date(day)?;
    let mut totals: HashMap<(InstrumentId, PositionSide), Totals> = HashMap::new();
    // Temporary baseline evidence only; no opening order ledger or new reservation.
    let mut opening_targets: HashMap<&str, (InstrumentId, PositionSide)> = HashMap::new();
    for row in positions {
        // Non-SHFE flat rows do not constrain SHFE close admission.
        if row.exchange.as_ref().ok() != Some(&CtpExchange::Shfe) && !row.has_exposure() { continue; }
        let id = resolve(&row.instrument, &row.exchange)?;
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.speculative
            && row.trading_day == day && row.quantity >= 0 && row.today >= 0
            && row.long_frozen >= 0 && row.short_frozen >= 0,
            "CTP unsupported or invalid physical position scope");
        let side = match row.side.context("Missing native position direction")? {
            CtpPositionSide::Long => PositionSide::Long,
            CtpPositionSide::Short => PositionSide::Short,
        };
        let bucket = match row.bucket.context("Missing native position bucket")? {
            PositionBucket::Today => 0, PositionBucket::Yesterday => 1,
        };
        ensure!(row.today == if bucket == 0 { row.quantity } else { 0 },
            "CTP inconsistent PositionDate/TodayPosition");
        let (frozen, same_side_frozen) = match side {
            PositionSide::Long => (row.short_frozen, row.long_frozen),
            PositionSide::Short => (row.long_frozen, row.short_frozen),
            PositionSide::Flat => unreachable!("Native position direction is non-flat"),
        };
        // SimNow 6.7.13 (048): rb2701 today-long with a working buy-open
        // has LongFrozen=1, ShortFrozen=0. Only exempt a same-side freeze
        // on the observed single-sided today scope, with full matching
        // working opening quantity. Do not infer a general freeze formula.
        if same_side_frozen != 0 {
            ensure!(bucket == 0 && row.quantity > 0
                && opening_targets.insert(row.instrument.as_str(), (id, side)).is_none(),
                "CTP unsupported physical opening freeze scope");
        }
        ensure!(frozen <= row.quantity, "CTP frozen quantity exceeds physical position");
        let t = totals.entry((id, side)).or_default();
        ensure!(!t.position_seen[bucket], "CTP duplicate physical position bucket");
        t.position_seen[bucket] = true;
        t.gross[bucket] = i64::from(row.quantity);
        t.frozen[bucket] = i64::from(frozen);
        if bucket == 0 { t.opening_frozen = i64::from(same_side_frozen); }
    }
    let mut seen_orders = HashSet::new();
    for observation in orders {
        let row = observation.order();
        // A completed order cannot reserve physical lots. Its historical
        // trade/lot representation is an independent report concern.
        if !matches!(row.state, Some(OrderState::Resting | OrderState::Partial)) {
            ensure!(matches!(row.state, Some(OrderState::Filled | OrderState::Canceled))
                || row.is_unaccepted_rejection(),
                "CTP unknown native working-order state");
            continue;
        }
        let offset = row.offset.context("Missing CTP order offset")?;
        if offset == Offset::Open {
            let Some(&(id, target_side)) = opening_targets.get(row.instrument.as_str()) else {
                continue;
            };
            // An unrelated, known market cannot explain this SHFE freeze.
            if row.exchange.as_ref().is_ok_and(|market| *market != CtpExchange::Shfe) { continue; }
            ensure!(resolve(&row.instrument, &row.exchange)? == id
                && row.trading_day == day && row.is_speculative_limit_day
                && row.quantity > 0 && row.traded >= 0 && row.remaining > 0
                && row.quantity.checked_sub(row.traded) == Some(row.remaining),
                "CTP unsupported opening freeze evidence");
            let side = opening_side(row.side.context("Missing CTP opening order direction")?);
            ensure!(side == target_side, "CTP ambiguous opening freeze direction");
            ensure!(seen_orders.insert(super::reconciliation::order_id(id, day, &row.system_id)?),
                "CTP duplicate native freeze commitment");
            let active = &mut totals.get_mut(&(id, side)).context("Missing CTP opening freeze target")?.active_opening;
            *active = active.checked_add(i64::from(row.remaining)).context("CTP opening freeze overflow")?;
            continue;
        }
        let id = resolve(&row.instrument, &row.exchange)?;
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.trading_day == day
            && row.is_speculative_limit_day && row.quantity > 0 && row.traded >= 0
            && row.remaining > 0 && row.quantity.checked_sub(row.traded) == Some(row.remaining),
            "CTP unsupported close order inventory scope");
        ensure!(seen_orders.insert(super::reconciliation::order_id(id, day, &row.system_id)?),
            "CTP duplicate native close commitment");
        let bucket = bucket_index(offset)?;
        let side = closing_side(row.side.context("Missing CTP close order direction")?);
        let active = &mut totals.entry((id, side)).or_default().active[bucket];
        *active = active.checked_add(i64::from(row.remaining)).context("CTP close commitment overflow")?;
    }
    for ((id, side), t) in &totals {
        if t.opening_frozen == 0 { continue; }
        let opposite = match side {
            PositionSide::Long => PositionSide::Short,
            PositionSide::Short => PositionSide::Long,
            PositionSide::Flat => unreachable!("Native position direction is non-flat"),
        };
        ensure!(totals.get(&(*id, opposite)).is_none_or(|other| other.gross == [0, 0] && other.frozen == [0, 0]),
            "CTP ambiguous gross opening freeze scope");
        ensure!(t.opening_frozen == t.active_opening, "CTP physical opening freeze coverage mismatch");
    }
    let mut result = Vec::with_capacity(totals.len());
    for ((instrument_id, side), t) in totals {
        ensure!(t.frozen == t.active, "CTP physical freeze/working close coverage mismatch");
        let bucket = |i: usize| -> Result<CloseBucket> {
            Ok(CloseBucket {
                quantity: Quantity::from_decimal_dp(Decimal::from(t.gross[i]), 0)?,
                reserved: Quantity::from_decimal_dp(Decimal::from(t.frozen[i]), 0)?,
            })
        };
        result.push(CloseInventory { instrument_id, side, today: bucket(0)?, yesterday: bucket(1)? });
    }
    result.sort_unstable_by_key(|row| (row.instrument_id, row.side as u8));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctp_api::{LocalOrderIdentity, TraderHealth};

    #[test]
    fn incremental_bucket_keeps_reservations_and_real_fills_conserved() {
        let id = "rb2701-XSGE.CTP".parse().unwrap();
        let mut book = PhysicalInventory::default();
        book.fill(id, CtpOrderSide::Buy, Offset::Open, 5).unwrap();
        book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 4).unwrap();
        let bucket = |book: &PhysicalInventory| book.bucket(id, PositionSide::Long, Offset::CloseToday).unwrap();
        assert_eq!(bucket(&book).available().unwrap(), Quantity::from(1));
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 2).is_err());
        assert_eq!(bucket(&book).reserved, Quantity::from(4));
        book.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1).unwrap();
        assert_eq!(bucket(&book).quantity, Quantity::from(4));
        assert_eq!(bucket(&book).reserved, Quantity::from(3));
        // Terminal cumulative C=2, F=1: release Q-C=2; retain C-F=1.
        book.release(id, CtpOrderSide::Sell, Offset::CloseToday, 2).unwrap();
        assert_eq!(bucket(&book).available().unwrap(), Quantity::from(3));
        book.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1).unwrap();
        assert_eq!(bucket(&book).quantity, Quantity::from(3));
        assert_eq!(bucket(&book).reserved, Quantity::from(0));
        assert!(book.release(id, CtpOrderSide::Sell, Offset::CloseToday, 1).is_err());
        assert!(book.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1).is_err());
        assert_eq!(bucket(&book).quantity, Quantity::from(3));
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::CloseYesterday, 1).is_err());
        book.fill(id, CtpOrderSide::Sell, Offset::Open, 2).unwrap();
        assert_eq!(book.bucket(id, PositionSide::Short, Offset::CloseToday).unwrap().quantity, Quantity::from(2));
    }

    #[test]
    fn ordinary_close_reservations_are_total_and_mixed_fill_is_atomic() -> Result<()> {
        let id: InstrumentId = "m2701-XDCE.CTP".parse()?;
        let mut book = PhysicalInventory::default();
        // Synthetic covered facts; not an assertion about native freeze
        // fields or production admission in DCE.
        let long = PhysicalPosition::undated(3, 4, 2, 2)?;
        let short = PhysicalPosition::undated(0, 0, 0, 0)?;
        book.contracts.insert(id, [long, short]);
        let state = |book: &PhysicalInventory| book.position(id, PositionSide::Long).unwrap();
        assert_eq!(state(&book).total_available()?, 5);
        assert!(book.observation(id).is_err(), "Do not fabricate dated reservation");
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1).is_err());
        book.reserve(id, CtpOrderSide::Sell, Offset::Close, 3)?;
        assert_eq!(state(&book).total_available()?, 2);
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::Close, 3).is_err());
        // First complete the covered two-lot order. Then complete the
        // separate three-lot order, crossing the remaining date boundary.
        // Each fill consumes only its own previously covered commitment.
        book.fill(id, CtpOrderSide::Sell, Offset::Close, 2)?;
        assert_eq!(state(&book), PhysicalPosition::undated(3, 2, 3, 3)?);
        assert_eq!(state(&book).total_available()?, 2);
        book.fill(id, CtpOrderSide::Sell, Offset::Close, 3)?;
        assert_eq!(state(&book), PhysicalPosition::undated(2, 0, 0, 0)?);
        assert_eq!(state(&book).total_available()?, 2);
        let prior = state(&book);
        assert!(book.fill(id, CtpOrderSide::Sell, Offset::Close, 1).is_err());
        assert_eq!(state(&book), prior);
        book.reserve(id, CtpOrderSide::Sell, Offset::Close, 2)?;
        book.fill(id, CtpOrderSide::Sell, Offset::Close, 1)?;
        book.release(id, CtpOrderSide::Sell, Offset::Close, 1)?;
        assert_eq!(state(&book), PhysicalPosition::undated(1, 0, 0, 0)?);
        book.fill(id, CtpOrderSide::Sell, Offset::Open, 2)?;
        assert_eq!(book.position(id, PositionSide::Short)?, PhysicalPosition::undated(2, 0, 0, 0)?);
        assert_eq!(state(&book).total_available()?, 1);
        assert_eq!(book.take_changes(), HashSet::from([id]));
        assert!(PhysicalPosition::undated(3, 4, 2, 3).is_err());
        assert!(PhysicalPosition::undated(3, 4, 8, 8).is_err());
        assert!(PhysicalPosition::undated(i64::MAX, 1, 0, 0).is_err());
        Ok(())
    }

    #[test]
    fn uncovered_market_definition_never_publishes_dated_zero() -> Result<()> {
        let id: InstrumentId = "m2701-XDCE.CTP".parse()?;
        let mut book = PhysicalInventory::default();
        book.ensure_contract(id);
        assert_eq!(book.instruments().count(), 0);
        assert!(book.take_changes().is_empty());
        assert!(book.observation(id).is_err());
        assert!(book.reserve(id, CtpOrderSide::Buy, Offset::Open, 1).is_err());
        assert!(book.fill(id, CtpOrderSide::Buy, Offset::Open, 1).is_err());
        Ok(())
    }

    /// Reduced synthetic fixture reconstructed from hash-matched 048 rows
    /// (original lines 84/85, 97/98; independent query lines 7/8, 10/11).
    /// Original private identities are not persisted in the repository.
    #[test]
    fn shfe_same_side_opening_freeze_does_not_consume_close_quantity() {
        let day = "20261130";
        let rb: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
        let hc: InstrumentId = "hc2701-XSGE.CTP".parse().unwrap();
        let position = |symbol: &str, side| PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: symbol.into(),
            side: Some(side), bucket: Some(PositionBucket::Today), speculative: true,
            quantity: 1, today: 1, long_frozen: 1, short_frozen: 0, trading_day: day.into(),
        };
        let positions = vec![position("rb2701", CtpPositionSide::Long), position("hc2701", CtpPositionSide::Short)];
        let order = |symbol: &str, offset, native: &str| InvestorRow::order_for_test(OrderSnapshot {
            local: LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: native.into() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: symbol.into(), system_id: native.into(),
            side: Some(CtpOrderSide::Buy), state: Some(OrderState::Resting), offset: Some(offset),
            is_speculative_limit_day: true, quantity: 1, traded: 0, remaining: 1,
            price: Some(Decimal::from(3100)), insert_date: day.into(),
            insert_time: "13:30:22".into(), cancel_time: String::new(), trading_day: day.into(),
        }, "test", "investor", "funds", native);
        let open = order("rb2701", Offset::Open, "101");
        let close = order("hc2701", Offset::CloseToday, "102");
        let project = |positions: &[PositionSnapshot], orders: &[InvestorRow<OrderSnapshot>]| {
            project_close_rows(day, positions, orders, |symbol, exchange| {
                ensure!(exchange.as_ref().ok() == Some(&CtpExchange::Shfe), "Wrong exchange");
                match symbol { "rb2701" => Ok(rb), "hc2701" => Ok(hc), _ => anyhow::bail!("Unknown instrument") }
            })
        };
        let observations = project(&positions, &[open.clone(), close.clone()]).unwrap();
        let long = observations.iter().find(|r| r.instrument_id == rb).unwrap();
        let short = observations.iter().find(|r| r.instrument_id == hc).unwrap();
        assert_eq!(long.today.available().unwrap(), Quantity::from(1));
        assert_eq!(long.today.reserved, Quantity::from(0));
        assert_eq!(short.today.available().unwrap(), Quantity::from(0));
        assert_eq!(short.today.reserved, Quantity::from(1));
        assert!(project(&positions, &[close.clone()]).is_err());
        assert!(project(&positions, &[open.clone(), open.clone(), close.clone()]).is_err());
        let mut wrong = open.clone();
        wrong.quantity = 2;
        wrong.remaining = 2;
        assert!(project(&positions, &[wrong, close.clone()]).is_err());
        let mut wrong = open.clone();
        wrong.trading_day = "20261127".into();
        assert!(project(&positions, &[wrong, close.clone()]).is_err());
        let mut wrong = open.clone();
        wrong.side = Some(CtpOrderSide::Sell);
        assert!(project(&positions, &[wrong, close.clone()]).is_err());
        let mut wrong = open.clone();
        wrong.is_speculative_limit_day = false;
        assert!(project(&positions, &[wrong, close.clone()]).is_err());
        let mut wrong_bucket = positions.clone();
        wrong_bucket[0].bucket = Some(PositionBucket::Yesterday);
        wrong_bucket[0].today = 0;
        assert!(project(&wrong_bucket, &[open.clone(), close.clone()]).is_err());
        let mut gross = positions.clone();
        let mut opposite = position("rb2701", CtpPositionSide::Short);
        opposite.long_frozen = 0;
        gross.push(opposite);
        assert!(project(&gross, &[open, close]).is_err());
    }

    #[test]
    fn native_freeze_projection_needs_no_trade_or_opening_lot_history() {
        let mut cache = Cache::default();
        let instrument = crate::execution::intent::tests::contract();
        cache.add_instrument(instrument).unwrap();
        let day = "20261201";
        let position = |bucket, quantity, today, frozen| PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(CtpPositionSide::Long), bucket: Some(bucket), speculative: true,
            quantity, today, long_frozen: 0, short_frozen: frozen, trading_day: day.into(),
        };
        let order = OrderSnapshot {
            local: LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "102".into() },
            order_status: b'3' as i8, order_submit_status: b'3' as i8,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "43".into(), side: Some(CtpOrderSide::Sell),
            state: Some(OrderState::Resting), offset: Some(Offset::CloseToday),
            is_speculative_limit_day: true, quantity: 2, traded: 0, remaining: 2,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
            insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: day.into(),
        };
        let mut coverage = ExecutionCoverage::for_test(day.into(),
            vec![position(PositionBucket::Today, 3, 3, 2),
                position(PositionBucket::Yesterday, 2, 0, 0)],
            vec![order], vec![], TraderHealth::for_test());
        let rows = project_close_constraints(&coverage, &cache).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].today.available().unwrap(), Quantity::from(1));
        assert_eq!(rows[0].yesterday.available().unwrap(), Quantity::from(2));
        // Install the exact validated observations into the same projection
        // used by live admission. Existing frozen lots are already reserved.
        let id = rows[0].instrument_id;
        let mut inventory = PhysicalInventory::from_baseline(&rows).unwrap();
        assert_eq!(inventory.observation(id).unwrap()[0], rows[0]);
        assert_eq!(inventory.take_changes(), HashSet::from([id]));
        assert!(inventory.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 2).is_err());
        inventory.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1).unwrap();
        let today = inventory.bucket(id, PositionSide::Long, Offset::CloseToday).unwrap();
        assert_eq!(today.quantity, Quantity::from(2));
        assert_eq!(today.reserved, Quantity::from(1));
        assert_eq!(today.available().unwrap(), Quantity::from(1));
        inventory.release(id, CtpOrderSide::Sell, Offset::CloseToday, 1).unwrap();
        assert_eq!(inventory.bucket(id, PositionSide::Long, Offset::CloseToday).unwrap().available().unwrap(), Quantity::from(2));
        assert_eq!(inventory.bucket(id, PositionSide::Long, Offset::CloseYesterday).unwrap(), rows[0].yesterday);
        assert!(PhysicalInventory::from_baseline(&[rows[0].clone(), rows[0].clone()]).is_err());
        let mut invalid = rows[0].clone();
        invalid.today.reserved = Quantity::from(4);
        assert!(PhysicalInventory::from_baseline(&[invalid]).is_err());
        coverage.positions[0].short_frozen = 1;
        assert!(project_close_constraints(&coverage, &cache).is_err());
        coverage.positions[0].short_frozen = 4;
        assert!(project_close_constraints(&coverage, &cache).is_err());
        coverage.positions[0].short_frozen = 2;
        assert!(project_close_constraints(&coverage, &cache).is_ok());
        // No working order covers the frozen lots; do not subtract them
        // again as a local pending commitment or certify an incremental seed.
        coverage.orders.clear();
        assert!(project_close_constraints(&coverage, &cache).is_err());
        coverage.positions[0].short_frozen = 0;
        assert!(project_close_constraints(&coverage, &cache).is_ok());

    }
}
