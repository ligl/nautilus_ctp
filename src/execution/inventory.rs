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

/// Only the four native physical buckets per instrument. No strategy
/// positions, order lifecycle, fees, or independent reservations by order.
/// The serialized owner supplies exactly-once validated native deltas.
#[derive(Default)]
pub(super) struct PhysicalInventory {
    contracts: HashMap<InstrumentId, [PhysicalBucket; 4]>,
    changed: HashSet<InstrumentId>,
}

#[derive(Clone, Copy, Default)]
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
            ensure!(seen.insert((row.instrument_id, row.side)), "CTP duplicate inventory baseline direction");
            inventory.ensure_contract(row.instrument_id);
            for (offset, bucket) in [(Offset::CloseToday, &row.today), (Offset::CloseYesterday, &row.yesterday)] {
                bucket.available()?;
                let quantity = bucket.quantity.as_decimal().to_i64().context("CTP baseline quantity overflow")?;
                let reserved = bucket.reserved.as_decimal().to_i64().context("CTP baseline reservation overflow")?;
                inventory.adjust(row.instrument_id, row.side, offset, quantity, reserved)?;
            }
        }
        Ok(inventory)
    }

    fn index(side: PositionSide, offset: Offset) -> Result<usize> {
        let direction = match side {
            PositionSide::Long => 0,
            PositionSide::Short => 2,
            PositionSide::Flat => anyhow::bail!("CTP physical inventory direction is flat"),
        };
        Ok(direction + match offset {
            Offset::CloseToday => 0,
            Offset::CloseYesterday => 1,
            _ => anyhow::bail!("CTP explicit close bucket required"),
        })
    }

    pub(super) fn bucket(&self, id: InstrumentId, side: PositionSide, offset: Offset) -> Result<CloseBucket> {
        let index = Self::index(side, offset)?;
        self.contracts.get(&id).map_or(PhysicalBucket::default(), |b| b[index]).observation()
    }

    pub(super) fn ensure_contract(&mut self, id: InstrumentId) {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.contracts.entry(id) {
            entry.insert([PhysicalBucket::default(); 4]);
            self.changed.insert(id);
        }
    }

    pub(super) fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.contracts.keys().copied()
    }

    pub(super) fn take_changes(&mut self) -> HashSet<InstrumentId> {
        std::mem::take(&mut self.changed)
    }

    /// Check both quantities before changing either. Rejection never clamps
    /// or partially updates a bucket.
    fn adjust(&mut self, id: InstrumentId, side: PositionSide, offset: Offset,
        quantity_delta: i64, reserved_delta: i64) -> Result<()> {
        let index = Self::index(side, offset)?;
        let prior = self.contracts.get(&id).map_or(PhysicalBucket::default(), |b| b[index]);
        let quantity = prior.quantity.checked_add(quantity_delta).context("CTP physical quantity overflow")?;
        let reserved = prior.reserved.checked_add(reserved_delta).context("CTP commitment overflow")?;
        ensure!(quantity >= reserved && reserved >= 0, "CTP physical inventory/commitment conflict");
        if quantity != prior.quantity || reserved != prior.reserved {
            self.contracts.entry(id).or_default()[index] = PhysicalBucket { quantity, reserved };
            self.changed.insert(id);
        }
        Ok(())
    }

    pub(super) fn reserve(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity > 0, "CTP invalid native reservation quantity");
        if offset == Offset::Open {
            self.ensure_contract(id);
            return Ok(());
        }
        self.adjust(id, closing_side(side), offset, 0, quantity)
    }

    pub(super) fn release(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity >= 0, "CTP negative native release quantity");
        if offset == Offset::Open { return Ok(()); }
        self.adjust(id, closing_side(side), offset, 0, -quantity)
    }

    pub(super) fn fill(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity > 0, "CTP invalid native fill quantity");
        if offset == Offset::Open {
            self.adjust(id, opening_side(side), Offset::CloseToday, quantity, 0)
        } else {
            self.adjust(id, closing_side(side), offset, -quantity, -quantity)
        }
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
