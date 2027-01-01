//! Physical CTP close constraints from current native position/freeze
//! facts and scoped working close orders. No lot or trade-history rebuild.

use std::{collections::{HashMap, HashSet}, sync::Arc};
use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, live::sender::EventSender, messages::DataEvent};
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_model::{
    data::{CustomData, Data, DataType}, enums::PositionSide, identifiers::{AccountId, InstrumentId}, types::Quantity,
};
use rust_decimal::Decimal;

use crate::{
    close::{CloseAvailability, CloseBucket, CloseInventory, ClosePosition},
    common::exchange_rules::ExchangeRules,
    common::enums::{CtpExchange, UnknownCtpExchange, split_future_id},
    ctp_api::{CtpOrderSide, CtpPositionSide, ExecutionCoverage, InvestorRow, Offset, OrderSnapshot, OrderState, PositionBucket, PositionSnapshot},
};
use super::native_facts::{resolve_instrument, trading_date};

/// One physical position per held direction. Quantity and commitment
/// share the same covered baseline; no independent order or lot ledger.
#[derive(Default)]
pub(super) struct PhysicalInventory {
    contracts: HashMap<InstrumentId, [Option<PhysicalPosition>; 2]>,
    changed: HashSet<InstrumentId>,
}

/// Worker-owned current physical availability and its publication progress.
/// This is neither native order ownership nor permission to submit orders.
pub(super) struct PhysicalAvailability {
    account_id: AccountId,
    inventory: PhysicalInventory,
    valid: bool,
    sender: EventSender<DataEvent>,
    published_day: Option<String>,
    published_valid: bool,
    publication_scope: Vec<InstrumentId>,
    // Stable account/contract routing metadata, not another position cache.
    publication_types: HashMap<InstrumentId, DataType>,
}

impl PhysicalAvailability {
    pub(super) fn new(account_id: AccountId, sender: EventSender<DataEvent>) -> Self {
        Self { account_id, inventory: PhysicalInventory::default(), valid: false, sender,
            published_day: None, published_valid: false, publication_scope: Vec::new(),
            publication_types: HashMap::new() }
    }

    pub(super) fn install(&mut self, inventory: Option<PhysicalInventory>,
        instruments: impl IntoIterator<Item = InstrumentId>) {
        self.valid = inventory.is_some();
        self.inventory = inventory.unwrap_or_default();
        for id in instruments { self.inventory.ensure_contract(id); }
        self.publication_types.clear();
    }

    pub(super) fn is_valid(&self) -> bool { self.valid }

    pub(super) fn invalidate(&mut self) { self.valid = false; }

    /// The caller has already verified the native cut and order attribution.
    pub(super) fn rebase(&mut self, rows: &[CloseInventory]) -> Result<()> {
        let mut projection = PhysicalInventory::from_baseline(rows)?;
        for id in self.inventory.instruments() { projection.retain_publication_scope(id); }
        self.publication_types.retain(|id, _| projection.has_contract(*id));
        self.inventory = projection;
        self.valid = true;
        Ok(())
    }

    pub(super) fn available(&self, id: InstrumentId, side: PositionSide,
        offset: Offset) -> Result<Quantity> {
        ensure!(self.valid, "CTP physical inventory is not covered");
        self.inventory.available(id, side, offset)
    }

    /// Definite pre-send reservation and rollback are fallible admission work.
    /// Preserve the original isolated open path even when coverage is invalid.
    pub(super) fn reserve(&mut self, id: InstrumentId, side: CtpOrderSide,
        offset: Offset, quantity: i64) -> Result<()> {
        self.inventory.reserve(id, side, offset, quantity)
    }

    pub(super) fn rollback_reservation(&mut self, id: InstrumentId, side: CtpOrderSide,
        offset: Offset, quantity: i64) -> Result<()> {
        self.inventory.release(id, side, offset, quantity)
    }

    /// Native fact validity and projection validity are distinct. A failed
    /// increment restricts future admission, but cannot erase a real fill.
    fn observe_delta(&mut self, delta: impl FnOnce(&mut PhysicalInventory) -> Result<()>) {
        if self.valid && let Err(error) = delta(&mut self.inventory) {
            self.invalidate();
            log::warn!("CTP physical availability invalidated by native delta: {error:#}");
        }
    }

    pub(super) fn observe_release(&mut self, id: InstrumentId, side: CtpOrderSide,
        offset: Offset, quantity: i64) {
        self.observe_delta(|inventory| inventory.release(id, side, offset, quantity));
    }

    pub(super) fn observe_fill(&mut self, id: InstrumentId, side: CtpOrderSide,
        offset: Offset, quantity: i64) {
        self.observe_delta(|inventory| inventory.fill(id, side, offset, quantity));
    }

    /// A missing command generation or unresolved local trade invalidates
    /// published availability without inventing a different inventory.
    /// Publish only changed contracts unless the day/validity changes.
    pub(super) fn publish(&mut self, day: Option<&str>, no_pending_trades: bool) -> Result<()> {
        let valid = day.is_some() && self.valid && no_pending_trades;
        let Some(day) = day.or(self.published_day.as_deref()) else {
            return Ok(());
        };
        let day_changed = self.published_day.as_deref() != Some(day);
        let full = day_changed || valid != self.published_valid;
        if !full && self.inventory.changed.is_empty() {
            return Ok(());
        }

        // Preserve capacity across ordinary deltas. Changes remain pending
        // until the complete publication succeeds; a failure is still a
        // generation failure, not permission to retry a partial delivery.
        self.publication_scope.clear();
        self.publication_scope.extend(self.inventory.changed.iter().copied());
        if full {
            self.publication_scope.extend(self.inventory.instruments());
        }
        self.publication_scope.sort_unstable();
        if full {
            self.publication_scope.dedup();
        }
        for &instrument_id in &self.publication_scope {
            let covered = self.inventory.has_contract(instrument_id);
            let inventory = if valid && covered {
                Some(self.inventory.observation(instrument_id)?)
            } else { None };
            let at = get_atomic_clock_realtime().get_time_ns();
            let observation = CloseAvailability {
                account_id: self.account_id, instrument_id,
                trading_day: day.to_owned(), inventory, ts_event: at, ts_init: at,
            };
            // DataType owns strings; the event still needs its own clone.
            // Lost scopes receive a one-shot unknown event, not a cache entry.
            let account = self.account_id;
            let data_type = if covered {
                self.publication_types.entry(instrument_id)
                    .or_insert_with(|| CloseAvailability::data_type(account, instrument_id)).clone()
            } else {
                CloseAvailability::data_type(account, instrument_id)
            };
            self.sender.send(DataEvent::Data(Data::Custom(CustomData::new(Arc::new(observation), data_type))))?;
        }
        self.inventory.changed.clear();
        self.publication_scope.clear();
        if day_changed {
            self.published_day = Some(day.to_owned());
        }
        self.published_valid = valid;
        Ok(())
    }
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
    // A covered total reservation is not a dated allocation.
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
            Self::Undated { .. } => anyhow::bail!("CTP explicit close bucket unavailable"),
        }
    }

    fn undated(today: i64, yesterday: i64, reserved: i64) -> Result<Self> {
        ensure!(today >= 0 && yesterday >= 0 && reserved >= 0,
            "Invalid CTP total inventory");
        let total = today.checked_add(yesterday).context("CTP physical quantity overflow")?;
        ensure!(reserved <= total, "CTP total reservation exceeds position");
        Ok(Self::Undated { today, yesterday, reserved })
    }

    fn total_available(self) -> Result<i64> {
        match self {
            Self::Undated { today, yesterday, reserved } => today.checked_add(yesterday)
                .and_then(|total| total.checked_sub(reserved))
                .context("CTP total close availability overflow"),
            Self::Dated(_) => anyhow::bail!("CTP total-only availability not applicable"),
        }
    }

    fn observation(self) -> Result<ClosePosition> {
        let quantity = |value: i64| -> Result<Quantity> {
            Ok(Quantity::from_decimal_dp(Decimal::from(value), 0)?)
        };
        Ok(match self {
            Self::Dated([today, yesterday]) => ClosePosition::Dated {
                today: today.observation()?, yesterday: yesterday.observation()?,
            },
            Self::Undated { today, yesterday, reserved } => ClosePosition::Undated {
                today: quantity(today)?, yesterday: quantity(yesterday)?, reserved: quantity(reserved)?,
            },
        })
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
            Self::Undated { today, yesterday, reserved } => {
                ensure!(offset == Offset::Close, "CTP ordinary close required");
                let next = reserved.checked_add(delta).context("CTP commitment overflow")?;
                *self = Self::undated(*today, *yesterday, next)?;
                Ok(())
            }
        }
    }

    fn fill(&mut self, id: InstrumentId, offset: Offset, quantity: i64) -> Result<()> {
        match self {
            Self::Dated(_) => {
                if offset == Offset::Open {
                    self.adjust_dated(Offset::CloseToday, quantity, 0)
                } else {
                    self.adjust_dated(offset, -quantity, -quantity)
                }
            }
            Self::Undated { today, yesterday, reserved } => {
                let (t, y, r) = if offset == Offset::Open {
                    (today.checked_add(quantity).context("CTP physical quantity overflow")?, *yesterday, *reserved)
                } else {
                    // Ordinary Close proves total consumption; mixed-date partial fills need a fresh native split.
                    ensure!(*today == 0 || *yesterday == 0 || today.checked_add(*yesterday) == Some(quantity),
                        "CTP mixed ordinary close requires native inventory refresh");
                    let rule = ExchangeRules::new(split_future_id(&id)?.1);
                    let consumed = rule.consume_position(offset, u32::try_from(quantity)?,
                        u64::try_from(*today)?, u64::try_from(*yesterday)?)?;
                    (*today - i64::from(consumed.today), *yesterday - i64::from(consumed.yesterday),
                        reserved.checked_sub(quantity).context("CTP commitment overflow")?)
                };
                *self = Self::undated(t, y, r)?;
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
            row.capacity()?;
            ensure!(seen.insert((row.instrument_id, row.side)), "CTP duplicate inventory baseline direction");
            let lots = |value: Quantity| value.as_decimal().to_i64().context("CTP baseline quantity overflow");
            let position = match row.position {
                ClosePosition::Dated { today, yesterday } => {
                    let bucket = |value: CloseBucket| -> Result<PhysicalBucket> {
                        PhysicalBucket::default().adjust(lots(value.quantity)?, lots(value.reserved)?)
                    };
                    PhysicalPosition::Dated([bucket(today)?, bucket(yesterday)?])
                }
                ClosePosition::Undated { today, yesterday, reserved } =>
                    PhysicalPosition::undated(lots(today)?, lots(yesterday)?, lots(reserved)?)?,
            };
            let index = Self::direction(row.side)?;
            let empty = Self::empty_directions(row.instrument_id)?;
            inventory.contracts.entry(row.instrument_id).or_insert(empty)[index] = Some(position);
            inventory.changed.insert(row.instrument_id);
        }
        Ok(inventory)
    }

    fn empty_directions(id: InstrumentId) -> Result<[Option<PhysicalPosition>; 2]> {
        // Preserve the original complete SHFE zero-scope contract.
        // Elsewhere a missing row is not a certified direction.
        Ok(if split_future_id(&id)?.1 == CtpExchange::Shfe {
            [Some(PhysicalPosition::default()); 2]
        } else { [None; 2] })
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
            return positions[index].context("CTP physical direction is not covered");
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
            entry.insert([Some(PhysicalPosition::default()); 2]);
            self.changed.insert(id);
        }
    }

    pub(super) fn has_contract(&self, id: InstrumentId) -> bool {
        self.contracts.contains_key(&id)
    }

    /// Preserve publication scope across a rebase without inventing absent
    /// non-SHFE positions. The publisher emits None for a lost scope.
    pub(super) fn retain_publication_scope(&mut self, id: InstrumentId) {
        self.ensure_contract(id);
        self.changed.insert(id);
    }

    pub(super) fn available(&self, id: InstrumentId, side: PositionSide, offset: Offset) -> Result<Quantity> {
        if offset == Offset::Close {
            let total = self.position(id, side)?.total_available()?;
            Ok(Quantity::from_decimal_dp(Decimal::from(total), 0)?)
        } else {
            self.bucket(id, side, offset)?.available()
        }
    }

    pub(super) fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.contracts.keys().copied()
    }

    #[cfg(test)]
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
            let empty = Self::empty_directions(id)?;
            self.contracts.entry(id).or_insert(empty)[index] = Some(next);
            self.changed.insert(id);
        }
        Ok(())
    }

    pub(super) fn reserve(&mut self, id: InstrumentId, side: CtpOrderSide, offset: Offset,
        quantity: i64) -> Result<()> {
        ensure!(quantity > 0, "CTP invalid native reservation quantity");
        if offset == Offset::Open {
            split_future_id(&id)?;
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
        let directions = self.contracts.get(&id).copied().context("CTP physical contract is not covered")?;
        let mut rows = Vec::with_capacity(directions.iter().flatten().count());
        for (side, position) in [PositionSide::Long, PositionSide::Short].into_iter().zip(directions) {
            if let Some(position) = position {
                rows.push(CloseInventory { instrument_id: id, side, position: position.observation()? });
            }
        }
        Ok(rows)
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
    total_frozen: i64,
    total_active: i64,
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
    let mut opening_targets: HashMap<(CtpExchange, &str), (InstrumentId, PositionSide)> = HashMap::new();
    for row in positions {
        // An unmapped zero row cannot create a covered contract.
        let id = match resolve(&row.instrument, &row.exchange) {
            Ok(id) => id,
            Err(_) if !row.has_exposure() => continue,
            Err(error) => return Err(error),
        };
        let market = split_future_id(&id)?.1;
        let dated = ExchangeRules::new(market).dated();
        ensure!(row.exchange.as_ref().ok() == Some(&market) && row.speculative
            && row.trading_day == day && row.quantity >= 0 && row.today >= 0
            && row.long_frozen >= 0 && row.short_frozen >= 0,
            "CTP unsupported or invalid physical position scope");
        let side = match row.side.context("Missing native position direction")? {
            CtpPositionSide::Long => PositionSide::Long,
            CtpPositionSide::Short => PositionSide::Short,
        };
        let date = row.bucket.context("Missing native position bucket")?;
        let bucket = if dated {
            let bucket = match date { PositionBucket::Today => 0, PositionBucket::Yesterday => 1 };
            ensure!(row.today == if bucket == 0 { row.quantity } else { 0 },
                "CTP inconsistent PositionDate/TodayPosition");
            bucket
        } else {
            ensure!(row.today <= row.quantity, "CTP TodayPosition exceeds Position");
            0
        };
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
            ensure!(market == CtpExchange::Shfe && bucket == 0 && row.quantity > 0
                && opening_targets.insert((market, row.instrument.as_str()), (id, side)).is_none(),
                "CTP unsupported physical opening freeze scope");
        }
        ensure!(frozen <= row.quantity, "CTP frozen quantity exceeds physical position");
        let t = totals.entry((id, side)).or_default();
        ensure!(!t.position_seen[bucket], "CTP duplicate physical position bucket");
        t.position_seen[bucket] = true;
        if dated {
            t.gross[bucket] = i64::from(row.quantity);
            t.frozen[bucket] = i64::from(frozen);
            if bucket == 0 { t.opening_frozen = i64::from(same_side_frozen); }
        } else {
            t.gross = [i64::from(row.today), i64::from(row.quantity - row.today)];
            t.total_frozen = i64::from(frozen);
        }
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
            let market = match row.exchange.as_ref() {
                Ok(market) => *market,
                Err(_) => {
                    ensure!(!opening_targets.keys().any(|(_, raw)| *raw == row.instrument.as_str()),
                        "CTP ambiguous opening freeze exchange");
                    continue;
                }
            };
            let Some(&(id, target_side)) = opening_targets.get(&(market, row.instrument.as_str())) else {
                continue;
            };
            ensure!(resolve(&row.instrument, &row.exchange)? == id
                && row.trading_day == day && row.order_type == Some(nautilus_model::enums::OrderType::Limit) && row.time_in_force.is_some()
                && row.quantity > 0 && row.traded >= 0 && row.remaining > 0
                && row.quantity.checked_sub(row.traded) == Some(row.remaining),
                "CTP unsupported opening freeze evidence");
            let side = opening_side(row.side.context("Missing CTP opening order direction")?);
            ensure!(side == target_side, "CTP ambiguous opening freeze direction");
            ensure!(seen_orders.insert(super::native_facts::order_id(id, day, &row.system_id)?),
                "CTP duplicate native freeze commitment");
            let active = &mut totals.get_mut(&(id, side)).context("Missing CTP opening freeze target")?.active_opening;
            *active = active.checked_add(i64::from(row.remaining)).context("CTP opening freeze overflow")?;
            continue;
        }
        let id = resolve(&row.instrument, &row.exchange)?;
        let market = split_future_id(&id)?.1;
        let rules = ExchangeRules::new(market);
        ensure!(row.exchange.as_ref().ok() == Some(&market) && rules.accepts_order_offset(offset)
            && row.trading_day == day && row.order_type == Some(nautilus_model::enums::OrderType::Limit) && row.time_in_force.is_some() && row.quantity > 0 && row.traded >= 0
            && row.remaining > 0 && row.quantity.checked_sub(row.traded) == Some(row.remaining),
            "CTP unsupported close order inventory scope");
        ensure!(seen_orders.insert(super::native_facts::order_id(id, day, &row.system_id)?),
            "CTP duplicate native close commitment");
        let side = closing_side(row.side.context("Missing CTP close order direction")?);
        let t = totals.entry((id, side)).or_default();
        let active = if rules.dated() {
            &mut t.active[bucket_index(offset)?]
        } else { &mut t.total_active };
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
        let rules = ExchangeRules::new(split_future_id(&instrument_id)?.1);
        let position = if rules.dated() {
            ensure!(t.frozen == t.active, "CTP physical freeze/working close coverage mismatch");
            PhysicalPosition::Dated([
                PhysicalBucket::default().adjust(t.gross[0], t.frozen[0])?,
                PhysicalBucket::default().adjust(t.gross[1], t.frozen[1])?,
            ])
        } else {
            ensure!(t.total_frozen == t.total_active, "CTP total freeze/working close coverage mismatch");
            // Cross-check a complete set of ordinary close leaves rather
            // than inferring any date split from the raw frozen fields.
            PhysicalPosition::undated(t.gross[0], t.gross[1], t.total_active)?
        };
        result.push(CloseInventory { instrument_id, side, position: position.observation()? });
    }
    result.sort_unstable_by_key(|row| (row.instrument_id, row.side as u8));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctp_api::{LocalOrderIdentity, TraderSessionEvidence};

    #[test]
    #[ignore = "opt-in Release M5 local path benchmark"]
    fn benchmark_m5_inventory_publication() -> Result<()> {
        use super::super::tests::{M5Samples, m5_measure, m5_samples};
        let account = AccountId::from("CTP-TEST");
        for scale in [1_usize, 32, 128] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
            let mut physical = PhysicalAvailability::new(account, tx.into());
            let ids: Vec<InstrumentId> = (0..scale).map(|i|
                format!("rb{:02}{:02}-XSGE.CTP", 27+i/12, 1+i%12).parse().unwrap()).collect();
            physical.install(Some(PhysicalInventory::default()), ids.iter().copied());
            physical.publish(Some("20261201"), true)?;
            for _ in &ids { rx.try_recv()?; }
            assert!(rx.try_recv().is_err());
            let mut samples = M5Samples::with_capacity(20_000);
            for i in 0..21_024 {
                let id = ids[(i/2)%scale];
                if i%2==0 {
                    physical.observe_fill(id, CtpOrderSide::Buy, Offset::Open, 1);
                } else {
                    physical.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1)?;
                    physical.observe_fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1);
                }
                assert!(physical.is_valid());
                if i<1024 { physical.publish(Some("20261201"), true)?; }
                else { m5_measure(&mut samples, || physical.publish(Some("20261201"), true))?; }
                assert!(matches!(rx.try_recv()?, DataEvent::Data(Data::Custom(_))));
                assert!(rx.try_recv().is_err(), "ordinary delta publishes just the changed instrument");
            }
            assert_eq!(physical.inventory.instruments().count(), scale);
            for id in ids {
                assert_eq!(physical.available(id, PositionSide::Long, Offset::CloseToday)?, Quantity::from(0));
            }
            m5_samples("inventory_delta_publish", scale, &mut samples);
        }
        Ok(())
    }

    #[cfg(feature = "hotpath-alloc")]
    #[test]
    #[ignore = "opt-in Release allocation benchmark"]
    fn benchmark_hotpath_alloc_inventory_no_change() -> Result<()> {
        let account = AccountId::from("CTP-TEST");
        let id: InstrumentId = "rb2701-XSGE.CTP".parse()?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
        let mut physical = PhysicalAvailability::new(account, tx.into());
        physical.install(Some(PhysicalInventory::default()), [id]);
        physical.publish(Some("20261201"), true)?;
        assert!(matches!(rx.try_recv()?, DataEvent::Data(Data::Custom(_))));
        let mut total = crate::hotpath_alloc::Counts::default();
        for _ in 0..20_000 {
            let (result, counts) = crate::hotpath_alloc::measure(|| physical.publish(Some("20261201"), true));
            result?;
            total.add(counts);
        }
        assert!(rx.try_recv().is_err());
        crate::hotpath_alloc::report("inventory_no_change", 1, 20_000, total);
        assert_eq!(total.alloc_calls + total.zeroed_calls + total.realloc_calls, 0);
        Ok(())
    }

    #[test]
    fn availability_publication_distinguishes_coverage_pending_and_changed_contracts() -> Result<()> {
        let account = AccountId::from("CTP-TEST");
        let a: InstrumentId = "rb2701-XSGE.CTP".parse()?;
        let b: InstrumentId = "rb2702-XSGE.CTP".parse()?;
        let day = Some("20261201");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
        let mut physical = PhysicalAvailability::new(account, tx.into());
        let drain = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<DataEvent>| -> Result<Vec<CloseAvailability>> {
            let mut views = Vec::new();
            while let Ok(event) = rx.try_recv() {
                let DataEvent::Data(Data::Custom(data)) = event else {
                    anyhow::bail!("Expected close availability publication");
                };
                let view = data.data.as_any().downcast_ref::<CloseAvailability>()
                    .context("Unexpected custom data")?;
                assert_eq!(view.account_id, account);
                let expected_type = CloseAvailability::data_type(account, view.instrument_id);
                assert_eq!(data.data_type, expected_type);
                assert_eq!(serde_json::to_value(&data.data_type)?, serde_json::to_value(&expected_type)?);
                assert_eq!(view.trading_day, "20261201");
                assert_eq!(view.ts_event, view.ts_init);
                views.push(view.clone());
            }
            Ok(views)
        };
        let both = |views: &[CloseAvailability], known: bool| {
            assert_eq!(views.len(), 2);
            assert_eq!(views.iter().map(|view| view.instrument_id).collect::<HashSet<_>>(),
                HashSet::from([a,b]));
            assert!(views.iter().all(|view| view.inventory.is_some() == known));
        };
        let one = |views: &[CloseAvailability], available: u64| -> Result<()> {
            assert_eq!(views.len(), 1);
            assert_eq!(views[0].instrument_id, a);
            assert_eq!(views[0].available(a, PositionSide::Long)?,
                Some((Quantity::from(available), Quantity::from(0))));
            Ok(())
        };

        // Unknown is not zero, even when the contract scope is known.
        physical.publish(None, true)?;
        assert!(drain(&mut rx)?.is_empty());
        physical.install(None, [a,b]);
        physical.publish(day, true)?;
        both(&drain(&mut rx)?, false);
        assert_eq!(physical.publication_types.len(), 2);
        assert!(physical.available(a, PositionSide::Long, Offset::CloseToday).is_err());

        // The caller supplies an independently verified empty SHFE baseline.
        physical.rebase(&[])?;
        physical.publish(day, true)?;
        both(&drain(&mut rx)?, true);
        physical.observe_fill(a, CtpOrderSide::Buy, Offset::Open, 3);
        physical.publish(day, true)?;
        one(&drain(&mut rx)?, 3)?;
        let changed_capacity = physical.inventory.changed.capacity();
        let scope_capacity = physical.publication_scope.capacity();
        let day_ptr = physical.published_day.as_ref().unwrap().as_ptr();
        physical.publish(day, true)?;
        assert!(drain(&mut rx)?.is_empty());
        assert_eq!(physical.published_day.as_ref().unwrap().as_ptr(), day_ptr);
        physical.reserve(a, CtpOrderSide::Sell, Offset::CloseToday, 2)?;
        physical.publish(day, true)?;
        one(&drain(&mut rx)?, 1)?;
        assert_eq!(physical.inventory.changed.capacity(), changed_capacity);
        assert_eq!(physical.publication_scope.capacity(), scope_capacity);
        assert_eq!(physical.published_day.as_ref().unwrap().as_ptr(), day_ptr);
        physical.rollback_reservation(a, CtpOrderSide::Sell, Offset::CloseToday, 2)?;
        physical.publish(day, true)?;
        one(&drain(&mut rx)?, 3)?;

        // An unresolved trade suspends publication without changing the
        // underlying physical projection. Repeated suspension is silent.
        physical.publish(day, false)?;
        both(&drain(&mut rx)?, false);
        assert!(physical.is_valid());
        physical.publish(day, false)?;
        assert!(drain(&mut rx)?.is_empty());
        physical.publish(day, true)?;
        both(&drain(&mut rx)?, true);

        // Impossible native delta invalidates coverage, does not fabricate
        // a quantity or apply later deltas against the invalid baseline.
        physical.observe_release(a, CtpOrderSide::Sell, Offset::CloseToday, 1);
        assert!(!physical.is_valid());
        physical.observe_fill(a, CtpOrderSide::Buy, Offset::Open, 5);
        assert_eq!(physical.inventory.available(a, PositionSide::Long, Offset::CloseToday)?, Quantity::from(3));
        physical.publish(day, true)?;
        both(&drain(&mut rx)?, false);
        assert!(physical.available(a, PositionSide::Long, Offset::CloseToday).is_err());

        let mut fresh = PhysicalInventory::default();
        fresh.fill(a, CtpOrderSide::Buy, Offset::Open, 1)?;
        physical.rebase(&fresh.observation(a)?)?;
        physical.publish(day, true)?;
        let views = drain(&mut rx)?;
        both(&views, true);
        assert_eq!(physical.available(a, PositionSide::Long, Offset::CloseToday)?, Quantity::from(1));
        assert_eq!(physical.available(b, PositionSide::Long, Offset::CloseToday)?, Quantity::from(0));

        // Generation loss invalidates the last published trading day.
        physical.invalidate();
        physical.publish(None, true)?;
        both(&drain(&mut rx)?, false);
        physical.publish(None, true)?;
        assert!(drain(&mut rx)?.is_empty());
        Ok(())
    }

    #[test]
    fn publication_metadata_drops_lost_scope_without_losing_unknown_event() -> Result<()> {
        let account = AccountId::from("CTP-TEST");
        let id: InstrumentId = "m2701-XDCE.CTP".parse()?;
        let row = CloseInventory {
            instrument_id: id, side: PositionSide::Long,
            position: ClosePosition::Undated {
                today: Quantity::from(1), yesterday: Quantity::from(0), reserved: Quantity::from(0),
            },
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
        let mut physical = PhysicalAvailability::new(account, tx.into());
        physical.install(Some(PhysicalInventory::from_baseline(&[row])?), [id]);
        let day = Some("20261201");
        let expected = CloseAvailability::data_type(account, id);
        let check = |event: DataEvent, known: bool| -> Result<()> {
            let DataEvent::Data(Data::Custom(data)) = event else {
                anyhow::bail!("Expected close availability");
            };
            let view = data.data.as_any().downcast_ref::<CloseAvailability>()
                .context("Unexpected close availability type")?;
            assert_eq!(view.account_id, account);
            assert_eq!(view.instrument_id, id);
            assert_eq!(view.inventory.is_some(), known);
            assert_eq!(data.data_type, expected);
            Ok(())
        };
        physical.publish(day, true)?;
        check(rx.try_recv()?, true)?;
        assert!(physical.publication_types.contains_key(&id));
        physical.rebase(&[])?;
        assert!(!physical.publication_types.contains_key(&id));
        physical.publish(day, true)?;
        check(rx.try_recv()?, false)?;
        assert!(physical.publication_types.is_empty());
        physical.publish(day, true)?;
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn failed_publication_is_not_a_published_watermark() -> Result<()> {
        let account = AccountId::from("CTP-TEST");
        let id: InstrumentId = "rb2701-XSGE.CTP".parse()?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<DataEvent>();
        let mut physical = PhysicalAvailability::new(account, tx.into());
        physical.install(Some(PhysicalInventory::default()), [id]);
        drop(rx);
        assert!(physical.publish(Some("20261201"), true).is_err());
        // The native observation is valid, but its publication failed.
        // The command caller ends the generation; publication is not an ACK.
        assert!(physical.is_valid());
        assert!(physical.published_day.is_none());
        assert!(!physical.published_valid);
        assert!(physical.inventory.changed.contains(&id));
        Ok(())
    }

    #[test]
    #[ignore = "opt-in Release M5 local path benchmark"]
    fn benchmark_m5_inventory_deltas() -> Result<()> {
        use super::super::tests::{M5Samples, m5_measure, m5_samples};
        for scale in [1_usize, 32, 128] {
            let ids: Vec<InstrumentId> = (0..scale).map(|i|
                format!("rb{:02}{:02}-XSGE.CTP", 27+i/12, 1+i%12).parse().unwrap()).collect();
            let mut book = PhysicalInventory::default();
            for &id in &ids { book.ensure_contract(id); }
            book.take_changes();
            let mut open = M5Samples::with_capacity(20_000);
            let mut reserve = M5Samples::with_capacity(20_000);
            let mut release = M5Samples::with_capacity(20_000);
            let mut close = M5Samples::with_capacity(20_000);
            for i in 0..20_000 {
                let id = ids[i%scale];
                m5_measure(&mut open, || book.fill(id, CtpOrderSide::Buy, Offset::Open, 1))?;
                m5_measure(&mut reserve, || book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1))?;
                m5_measure(&mut release, || book.release(id, CtpOrderSide::Sell, Offset::CloseToday, 1))?;
                book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1)?;
                m5_measure(&mut close, || book.fill(id, CtpOrderSide::Sell, Offset::CloseToday, 1))?;
            }
            for id in ids {
                assert_eq!(book.available(id, PositionSide::Long, Offset::CloseToday)?, Quantity::from(0));
            }
            for (name, values) in [("inventory_open", &mut open), ("inventory_reserve", &mut reserve),
                ("inventory_release", &mut release), ("inventory_close", &mut close)] {
                m5_samples(name, scale, values);
            }
        }
        Ok(())
    }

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
        let long = PhysicalPosition::undated(3, 4, 2)?;
        let short = PhysicalPosition::undated(0, 0, 0)?;
        book.contracts.insert(id, [Some(long), Some(short)]);
        let state = |book: &PhysicalInventory| book.position(id, PositionSide::Long).unwrap();
        assert_eq!(state(&book).total_available()?, 5);
        assert!(book.observation(id)?[0].dated_buckets().is_err(), "Do not fabricate dated reservation");
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::CloseToday, 1).is_err());
        book.reserve(id, CtpOrderSide::Sell, Offset::Close, 3)?;
        assert_eq!(state(&book).total_available()?, 2);
        assert!(book.reserve(id, CtpOrderSide::Sell, Offset::Close, 3).is_err());
        // First complete the covered two-lot order. Then complete the
        // separate three-lot order, crossing the remaining date boundary.
        // Each fill consumes only its own previously covered commitment.
        assert!(book.fill(id, CtpOrderSide::Sell, Offset::Close, 2).is_err());
        assert_eq!(state(&book), PhysicalPosition::undated(3, 4, 5)?);
        // A subsequent authoritative query explicitly observes the remaining split.
        book.contracts.insert(id, [Some(PhysicalPosition::undated(3, 2, 3)?), Some(short)]);
        assert_eq!(state(&book), PhysicalPosition::undated(3, 2, 3)?);
        assert_eq!(state(&book).total_available()?, 2);
        assert!(book.fill(id, CtpOrderSide::Sell, Offset::Close, 3).is_err());
        assert_eq!(state(&book), PhysicalPosition::undated(3, 2, 3)?);
        book.contracts.insert(id, [Some(PhysicalPosition::undated(2, 0, 0)?), Some(short)]);
        assert_eq!(state(&book), PhysicalPosition::undated(2, 0, 0)?);
        assert_eq!(state(&book).total_available()?, 2);
        let prior = state(&book);
        assert!(book.fill(id, CtpOrderSide::Sell, Offset::Close, 1).is_err());
        assert_eq!(state(&book), prior);
        book.reserve(id, CtpOrderSide::Sell, Offset::Close, 2)?;
        book.fill(id, CtpOrderSide::Sell, Offset::Close, 1)?;
        book.release(id, CtpOrderSide::Sell, Offset::Close, 1)?;
        assert_eq!(state(&book), PhysicalPosition::undated(1, 0, 0)?);
        book.fill(id, CtpOrderSide::Sell, Offset::Open, 2)?;
        assert_eq!(book.position(id, PositionSide::Short)?, PhysicalPosition::undated(2, 0, 0)?);
        assert_eq!(state(&book).total_available()?, 1);
        assert_eq!(book.take_changes(), HashSet::from([id]));
        assert!(PhysicalPosition::undated(3, 4, -1).is_err());
        assert!(PhysicalPosition::undated(3, 4, 8).is_err());
        assert!(PhysicalPosition::undated(i64::MAX, 1, 0).is_err());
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
        book.reserve(id, CtpOrderSide::Buy, Offset::Open, 1)?;
        assert!(book.observation(id).is_err());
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
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 1, traded: 0, remaining: 1,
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
        assert_eq!(long.dated_buckets().unwrap().0.available().unwrap(), Quantity::from(1));
        assert_eq!(long.dated_buckets().unwrap().0.reserved, Quantity::from(0));
        assert_eq!(short.dated_buckets().unwrap().0.available().unwrap(), Quantity::from(0));
        assert_eq!(short.dated_buckets().unwrap().0.reserved, Quantity::from(1));
        assert!(project(&positions, std::slice::from_ref(&close)).is_err());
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
        wrong.time_in_force = None;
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
    fn six_market_native_projection_cross_checks_working_leaves() -> Result<()> {
        use crate::close::CloseCapacity;
        let day = "20261201";
        let mut combined_positions = Vec::new();
        let mut combined_orders = Vec::new();
        let mut definitions = HashMap::new();
        for (market, symbol, canonical) in [
            (CtpExchange::Shfe, "rb2701", "rb2701-XSGE.CTP"),
            (CtpExchange::Ine, "sc2701", "sc2701-XINE.CTP"),
            (CtpExchange::Dce, "m2701", "m2701-XDCE.CTP"),
            (CtpExchange::Czce, "MA701", "MA2701-XZCE.CTP"),
            (CtpExchange::Cffex, "IF2701", "IF2701-CCFX.CTP"),
            (CtpExchange::Gfex, "si2701", "si2701-GFEX.CTP"),
        ] {
            let id: InstrumentId = canonical.parse()?;
            let dated = ExchangeRules::new(market).dated();
            let position = |bucket, quantity, today, frozen| PositionSnapshot {
                exchange: Ok(market), instrument: symbol.into(), side: Some(CtpPositionSide::Long),
                bucket: Some(bucket), speculative: true, quantity, today,
                long_frozen: 0, short_frozen: frozen, trading_day: day.into(),
            };
            let mut positions = if dated {
                vec![position(PositionBucket::Today, 3, 3, 2),
                    position(PositionBucket::Yesterday, 4, 0, 0)]
            } else { vec![position(PositionBucket::Today, 7, 3, 2)] };
            let order = InvestorRow::order_for_test(OrderSnapshot {
                local: LocalOrderIdentity { front_id: 1, session_id: 2, order_ref: "102".into() },
                order_status: b'1' as i8, order_submit_status: b'3' as i8,
                exchange: Ok(market), instrument: symbol.into(), system_id: "43".into(),
                side: Some(CtpOrderSide::Sell), state: Some(OrderState::Partial),
                offset: Some(if dated { Offset::CloseToday } else { Offset::Close }),
                order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 3, traded: 1, remaining: 2,
                price: Some(Decimal::from(3100)), insert_date: day.into(),
                insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: day.into(),
            }, "test", "investor", "funds", "43");
            let project = |positions: &[PositionSnapshot], orders: &[InvestorRow<OrderSnapshot>]| {
                project_close_rows(day, positions, orders, |raw, exchange| {
                    ensure!(raw == symbol && exchange.as_ref().ok() == Some(&market), "Wrong contract");
                    Ok(id)
                })
            };
            // Mirror the mixed long case with two distinct buy-to-close
            // orders on short inventory. The first is partially filled.
            let mut shorts = positions.clone();
            for p in &mut shorts {
                p.side = Some(CtpPositionSide::Short);
                p.short_frozen = 0;
            }
            shorts[0].long_frozen = 2;
            let second_bucket = usize::from(dated);
            shorts[second_bucket].long_frozen += 1;
            let mut first = order.order().clone();
            first.side = Some(CtpOrderSide::Buy);
            let mut second = first.clone();
            second.local.order_ref = "103".into();
            second.system_id = "44".into();
            second.quantity = 1;
            second.traded = 0;
            second.remaining = 1;
            second.order_status = b'3' as i8;
            second.state = Some(OrderState::Resting);
            if dated { second.offset = Some(Offset::CloseYesterday); }
            let first_offset = first.offset.unwrap();
            let second_offset = second.offset.unwrap();
            let rows_for = |a: OrderSnapshot, b: OrderSnapshot| [
                InvestorRow::order_for_test(a, "test", "investor", "funds", "43"),
                InvestorRow::order_for_test(b, "test", "investor", "funds", "44"),
            ];
            let working = rows_for(first.clone(), second.clone());
            let mut short_book = PhysicalInventory::from_baseline(&project(&shorts, &working)?)?;
            let free = if dated { 1 } else { 4 };
            assert_eq!(short_book.available(id, PositionSide::Short, first_offset)?, Quantity::from(free));
            assert!(short_book.reserve(id, CtpOrderSide::Buy, first_offset, free + 1).is_err());
            assert_eq!(short_book.available(id, PositionSide::Short, first_offset)?, Quantity::from(free));
            if dated {
                assert_eq!(short_book.available(id, PositionSide::Short, second_offset)?, Quantity::from(3));
            }
            first.order_status = b'5' as i8;
            first.state = Some(OrderState::Canceled);
            let after_cancel = rows_for(first, second);
            assert!(project(&shorts, &after_cancel).is_err());
            shorts[0].long_frozen -= 2;
            let released_short = PhysicalInventory::from_baseline(&project(&shorts, &after_cancel)?)?;
            assert_eq!(released_short.available(id, PositionSide::Short, first_offset)?, Quantity::from(free + 2));
            if dated {
                assert_eq!(released_short.available(id, PositionSide::Short, second_offset)?, Quantity::from(3));
            }
            combined_positions.extend(positions.iter().cloned());
            combined_orders.push(order.clone());
            definitions.insert((market, symbol), id);
            // SimNow 6.7.13 native six-market one-lot close/cancel observation:
            // VolumeTotal remains 1 on a canceled order; it is not active leaves.
            let mut single = vec![position(PositionBucket::Today, 1, 1, 0)];
            let mut native = order.order().clone();
            native.order_status = b'3' as i8;
            native.state = Some(OrderState::Resting);
            native.quantity = 1;
            native.traded = 0;
            native.remaining = 1;
            let working = InvestorRow::order_for_test(native.clone(), "test", "investor", "funds", "43");
            let offset = native.offset.unwrap();
            let before = project(&single, &[])?;
            assert_eq!(PhysicalInventory::from_baseline(&before)?.available(id, PositionSide::Long, offset)?, Quantity::from(1));
            single[0].short_frozen = 1;
            let held = project(&single, &[working])?;
            assert_eq!(PhysicalInventory::from_baseline(&held)?.available(id, PositionSide::Long, offset)?, Quantity::from(0));
            native.order_status = b'5' as i8;
            native.state = Some(OrderState::Canceled);
            let canceled = InvestorRow::order_for_test(native, "test", "investor", "funds", "43");
            // A terminal row must not be counted as a working reservation,
            // including while a stale freeze is still visible.
            assert!(project(&single, std::slice::from_ref(&canceled)).is_err());
            single[0].short_frozen = 0;
            let released = project(&single, &[canceled])?;
            assert_eq!(PhysicalInventory::from_baseline(&released)?.available(id, PositionSide::Long, offset)?, Quantity::from(1));

            let rows = project(&positions, std::slice::from_ref(&order))?;
            let capacity = rows[0].capacity()?;
            assert_eq!(capacity, if dated {
                CloseCapacity::Dated { today: Quantity::from(1), yesterday: Quantity::from(4) }
            } else { CloseCapacity::Undated { total: Quantity::from(5) } });
            let mut book = PhysicalInventory::from_baseline(&rows)?;
            assert_eq!(book.observation(id)?[0], rows[0]);
            let offset = if dated { Offset::CloseToday } else { Offset::Close };
            let available = if dated { 1 } else { 5 };
            assert_eq!(book.available(id, PositionSide::Long, offset)?, Quantity::from(available));
            if dated {
                book.fill(id, CtpOrderSide::Sell, offset, 1)?;
            } else {
                assert!(book.fill(id, CtpOrderSide::Sell, offset, 1).is_err());
                assert_eq!(book.observation(id)?[0], rows[0]);
                // Observed post-fill quantity and freeze after an independent refresh.
                book.contracts.insert(id, [Some(PhysicalPosition::undated(3, 3, 1)?), None]);
            }
            assert_eq!(book.available(id, PositionSide::Long, offset)?, Quantity::from(available));
            book.release(id, CtpOrderSide::Sell, offset, 1)?;
            assert_eq!(book.available(id, PositionSide::Long, offset)?, Quantity::from(available + 1));
            assert!(project(&positions, &[]).is_err());
            assert!(project(&positions, &[order.clone(), order.clone()]).is_err());
            positions[0].short_frozen = 1;
            assert!(project(&positions, std::slice::from_ref(&order)).is_err());
            positions[0].short_frozen = 2;
            if !dated {
                positions[0].today = 8;
                assert!(project(&positions, &[order]).is_err());
            }
        }
        // The same raw OrderSysID on several markets must not collapse
        // commitments. All six contracts share the one account projection.
        let rows = project_close_rows(day, &combined_positions, &combined_orders, |raw, exchange| {
            let market = *exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            definitions.get(&(market, raw)).copied().context("Unknown contract")
        })?;
        assert_eq!(rows.len(), 6);
        let mut book = PhysicalInventory::from_baseline(&rows)?;
        assert_eq!(book.instruments().count(), 6);
        for row in &rows {
            assert_eq!(book.observation(row.instrument_id)?[0], *row);
            if split_future_id(&row.instrument_id)?.1 != CtpExchange::Shfe {
                assert!(book.position(row.instrument_id, PositionSide::Short).is_err());
                assert_eq!(book.observation(row.instrument_id)?.len(), 1);
            }
        }
        book.take_changes();
        let mut rebased = PhysicalInventory::from_baseline(&[])?;
        for id in book.instruments() {
            rebased.retain_publication_scope(id);
        }
        assert_eq!(rebased.take_changes().len(), 6);
        for id in book.instruments() {
            assert_eq!(rebased.has_contract(id), split_future_id(&id)?.1 == CtpExchange::Shfe);
        }
        Ok(())
    }

    #[test]
    fn native_freeze_projection_needs_no_trade_or_opening_lot_history() {
        let mut cache = Cache::default();
        let instrument = crate::execution::commands::tests::contract();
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
            order_type: Some(nautilus_model::enums::OrderType::Limit), market_depth: None, time_in_force: Some(nautilus_model::enums::TimeInForce::Day), quantity: 2, traded: 0, remaining: 2,
            price: Some(Decimal::from(3100)), insert_date: "20261201".into(),
            insert_time: "09:00:00".into(), cancel_time: String::new(), trading_day: day.into(),
        };
        let mut coverage = ExecutionCoverage::for_test(day.into(),
            vec![position(PositionBucket::Today, 3, 3, 2),
                position(PositionBucket::Yesterday, 2, 0, 0)],
            vec![order], vec![], TraderSessionEvidence::for_test());
        let rows = project_close_constraints(&coverage, &cache).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].dated_buckets().unwrap().0.available().unwrap(), Quantity::from(1));
        assert_eq!(rows[0].dated_buckets().unwrap().1.available().unwrap(), Quantity::from(2));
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
        assert_eq!(inventory.bucket(id, PositionSide::Long, Offset::CloseYesterday).unwrap(), rows[0].dated_buckets().unwrap().1);
        assert!(PhysicalInventory::from_baseline(&[rows[0].clone(), rows[0].clone()]).is_err());
        let mut invalid = rows[0].clone();
        let ClosePosition::Dated { today, .. } = &mut invalid.position else { unreachable!() };
        today.reserved = Quantity::from(4);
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
