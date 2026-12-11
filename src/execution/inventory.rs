//! Physical SHFE close inventory from a locally current, cross-checked
//! query batch. This is not Core position reconstruction or send admission.

use std::collections::{HashMap, HashSet};
use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_model::{
    enums::PositionSide, identifiers::InstrumentId, types::Quantity,
};
use rust_decimal::Decimal;

use crate::{
    close::{CloseBucket, CloseInventory},
    common::enums::{CtpExchange, split_future_id},
    ctp_api::{CtpOrderSide, CtpPositionSide, ExecutionCoverage, Offset, OrderState, PositionBucket},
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
    #[cfg(test)]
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
    detail: i64,
    today_delta: i64,
}

fn opening_side(side: CtpOrderSide) -> PositionSide {
    match side { CtpOrderSide::Buy => PositionSide::Long, CtpOrderSide::Sell => PositionSide::Short }
}

fn add(total: &mut i64, value: i64) -> Result<()> {
    *total = total.checked_add(value).context("CTP inventory quantity overflow")?;
    Ok(())
}

/// Caller must first validate all order/trade identities, cumulative fills,
/// prices and day scope on the SAME batch. Query terminators alone cannot
/// prove a remote atomic snapshot. Do not infer history from this result.
pub(super) fn validate_baseline(coverage: &ExecutionCoverage, cache: &Cache)
    -> Result<Vec<CloseInventory>> {
    coverage.ensure_current()?;
    let day = &coverage.login_trading_day;
    let date = trading_date(day)?;
    let mut totals: HashMap<(InstrumentId, PositionSide), Totals> = HashMap::new();
    let mut lots = HashSet::new();
    for row in &coverage.positions {
        if !row.has_exposure() { continue; }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.speculative
            && row.trading_day == *day && row.quantity >= 0 && row.today >= 0
            && row.long_frozen >= 0 && row.short_frozen >= 0,
            "CTP unsupported or invalid physical position scope");
        let side = match row.side.context("Missing native position direction")? {
            CtpPositionSide::Long => PositionSide::Long,
            CtpPositionSide::Short => PositionSide::Short,
        };
        let bucket = match row.bucket.context("Missing native position bucket")? {
            PositionBucket::Today => 0,
            PositionBucket::Yesterday => 1,
        };
        ensure!(row.today == if bucket == 0 { row.quantity } else { 0 },
            "CTP inconsistent PositionDate/TodayPosition");
        let frozen = match side {
            PositionSide::Long if row.long_frozen == 0 => row.short_frozen,
            PositionSide::Short if row.short_frozen == 0 => row.long_frozen,
            _ => anyhow::bail!("CTP unsupported physical freeze scope"),
        };
        let t = totals.entry((id, side)).or_default();
        ensure!(!t.position_seen[bucket], "CTP duplicate physical position bucket");
        t.position_seen[bucket] = true;
        t.gross[bucket] = i64::from(row.quantity);
        t.frozen[bucket] = i64::from(frozen);
    }
    // Today's opening trades identify the only lots that may use the
    // previously observed TTS blank ordinary-position flag exception.
    let mut openings = HashMap::new();
    for row in &coverage.trades {
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.speculative
            && row.trading_day == *day && row.quantity > 0, "CTP unsupported inventory trade");
        let side = row.side.context("Missing CTP trade direction")?;
        match row.offset.context("Missing CTP trade offset")? {
            Offset::Open => {
                let direction = opening_side(side);
                ensure!(openings.insert((id, direction, row.trade_id.as_str()), row).is_none(),
                    "CTP duplicate native opening trade");
                add(&mut totals.entry((id, direction)).or_default().today_delta, i64::from(row.quantity))?;
            }
            Offset::CloseToday => add(&mut totals.entry((id, closing_side(side))).or_default().today_delta,
                -i64::from(row.quantity))?,
            Offset::CloseYesterday => { totals.entry((id, closing_side(side))).or_default(); }
            Offset::Close => anyhow::bail!("CTP ordinary Close inventory semantics not verified"),
        }
    }
    for row in &coverage.position_details {
        ensure!(row.remaining >= 0 && row.closed >= 0, "Invalid CTP position detail quantity");
        if row.remaining == 0 && row.closed == 0 { continue; }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        let side = opening_side(row.side.context("Missing CTP opening direction")?);
        let open_date = trading_date(&row.open_date)?;
        let matching_open = openings.get(&(id, side, row.trade_id.as_str())).is_some_and(|trade|
            trade.price.is_some() && trade.price == row.open_price
            && i64::from(trade.quantity) == i64::from(row.remaining) + i64::from(row.closed)
            && (row.open_date == trade.date || row.open_date == trade.trading_day));
        let ordinary = row.spec_posi_type == b'#' as i8
            || (row.spec_posi_type == 0 && matching_open);
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.speculative
            && row.trading_day == *day && row.trade_type == b'0' as i8 && ordinary
            && row.combination.is_empty() && !row.trade_id.is_empty()
            && open_date <= date && row.open_price.is_some_and(|p| p > Decimal::ZERO),
            "CTP unsupported or invalid native position detail");
        ensure!(lots.insert((id, side, row.open_date.as_str(), row.trade_id.as_str())),
            "CTP duplicate native opening lot");
        // OpenDate is a calendar date or native observation; it is NOT used
        // to classify today/yesterday. Check remaining gross by direction.
        add(&mut totals.entry((id, side)).or_default().detail, i64::from(row.remaining))?;
    }
    for row in &coverage.orders {
        let offset = row.offset.context("Missing CTP order offset")?;
        if offset == Offset::Open { continue; }
        let id = resolve_instrument(cache, &row.instrument, &row.exchange)?;
        ensure!(split_future_id(&id)?.1 == CtpExchange::Shfe && row.trading_day == *day,
            "CTP unsupported close order inventory scope");
        let bucket = match offset {
            Offset::CloseToday => 0,
            Offset::CloseYesterday => 1,
            _ => anyhow::bail!("CTP ordinary Close inventory semantics not verified"),
        };
        if matches!(row.state, Some(OrderState::Resting | OrderState::Partial)) {
            let side = closing_side(row.side.context("Missing CTP close order direction")?);
            let t = totals.entry((id, side)).or_default();
            add(&mut t.active[bucket], i64::from(row.remaining))?;
        }
    }
    let mut result = Vec::with_capacity(totals.len());
    for ((instrument_id, side), t) in totals {
        ensure!(t.gross[0].checked_add(t.gross[1]) == Some(t.detail),
            "CTP position/detail gross mismatch");
        ensure!(t.gross[0] == t.today_delta, "CTP position/current-day trade quantity mismatch");
        ensure!(t.frozen == t.active, "CTP position frozen/active close mismatch");
        let bucket = |i: usize| -> Result<CloseBucket> {
            ensure!(t.gross[i] >= t.active[i] && t.active[i] >= 0,
                "CTP native close commitment exceeds physical quantity");
            Ok(CloseBucket {
                quantity: Quantity::from_decimal_dp(Decimal::from(t.gross[i]), 0)?,
                reserved: Quantity::from_decimal_dp(Decimal::from(t.active[i]), 0)?,
            })
        };
        result.push(CloseInventory { instrument_id, side, today: bucket(0)?, yesterday: bucket(1)? });
    }
    result.sort_unstable_by_key(|row| (row.instrument_id, row.side as u8));
    coverage.ensure_current()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctp_api::{PositionSnapshot, PositionDetailSnapshot, TradeSnapshot, OrderSnapshot,
        LocalOrderIdentity, TraderHealth};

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
    fn baseline_checks_gross_today_and_frozen_without_calendar_date_bucket_guess() {
        let mut cache = Cache::default();
        let instrument = crate::execution::intent::tests::contract();
        cache.add_instrument(instrument).unwrap();
        let day = "20261201";
        let position = |bucket, quantity, today, frozen| PositionSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(CtpPositionSide::Long), bucket: Some(bucket), speculative: true,
            quantity, today, long_frozen: 0, short_frozen: frozen, trading_day: day.into(),
        };
        let detail = |id: &str, date: &str, quantity, flag| PositionDetailSnapshot {
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            side: Some(CtpOrderSide::Buy), speculative: true, trade_type: b'0' as i8,
            spec_posi_type: flag, combination: String::new(), trade_id: id.into(),
            open_date: date.into(), trading_day: day.into(), remaining: quantity, closed: 0,
            open_price: Some(Decimal::from(3100)),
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
        let trade = TradeSnapshot {
            order_ref: "101".into(), exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
            system_id: "42".into(), trade_id: "75".into(), side: Some(CtpOrderSide::Buy),
            offset: Some(Offset::Open), speculative: true, quantity: 3,
            price: Some(Decimal::from(3100)), date: "20261130".into(),
            time: "21:01:00".into(), trading_day: day.into(),
        };
        // Opening execution is part of the assumed validated batch.
        let mut open = order.clone();
        open.local.order_ref = "101".into();
        open.system_id = "42".into();
        open.side = Some(CtpOrderSide::Buy);
        open.offset = Some(Offset::Open);
        open.state = Some(OrderState::Filled);
        open.quantity = 3; open.traded = 3; open.remaining = 0;
        let mut coverage = ExecutionCoverage::for_test(day.into(),
            vec![position(PositionBucket::Today, 3, 3, 2),
                position(PositionBucket::Yesterday, 2, 0, 0)],
            vec![open, order], vec![trade], TraderHealth::for_test());
        coverage.position_details = vec![detail("75", "20261130", 3, 0),
            detail("old", "20261127", 2, b'#' as i8)];
        let rows = validate_baseline(&coverage, &cache).unwrap();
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
        assert!(validate_baseline(&coverage, &cache).is_err());
        coverage.positions[0].short_frozen = 2;
        coverage.position_details[1].remaining = 1;
        assert!(validate_baseline(&coverage, &cache).is_err());
        coverage.position_details[1].remaining = 2;
        coverage.trades[0].quantity = 2;
        assert!(validate_baseline(&coverage, &cache).is_err());
        coverage.trades[0].quantity = 3;
        coverage.position_details[0].trade_id = "unknown".into();
        assert!(validate_baseline(&coverage, &cache).is_err());
    }
}
