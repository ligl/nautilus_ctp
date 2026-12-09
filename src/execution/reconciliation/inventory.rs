//! Conservative inventory proofs for read-only reconciliation.
//!
//! Native position quantities are not Core strategy ownership. No order
//! authorization, mutable shadow ledger or funds reflection is inferred here.

use std::{collections::{BTreeMap, HashMap}, hash::Hash};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;

use super::{Inventory, PositionKey, instrument_id, position_side};
use crate::ctp_api::{CtpPositionSide, ExecutionCoverage, Offset, OrderState, PositionBucket};

/// CTP fill times have second precision. A trade ID does not prove the
/// order of same-second executions. All closes in one timestamp group
/// must be fundable by inventory entering the group: this proves every
/// possible within-group ordering has nonnegative inventory.
pub(super) struct InventoryJournal<K> {
    opening: HashMap<K, i64>,
    changes: BTreeMap<UnixNanos, HashMap<K, (i64, i64)>>,
}

impl<K: Copy + Eq + Hash> InventoryJournal<K> {
    pub(super) fn new(opening: HashMap<K, i64>) -> Self {
        Self { opening, changes: BTreeMap::new() }
    }

    pub(super) fn record(&mut self, timestamp: UnixNanos, key: K, delta: i64) -> Result<()> {
        ensure!(delta != 0, "Zero CTP inventory change");
        let (opens, closes) = self.changes.entry(timestamp).or_default().entry(key).or_default();
        if delta > 0 {
            *opens = opens.checked_add(delta).context("CTP opening quantity overflow")?;
        } else {
            *closes = closes.checked_sub(delta).context("CTP closing quantity overflow")?;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<HashMap<K, i64>> {
        let mut inventory = self.opening;
        ensure!(inventory.values().all(|qty| *qty >= 0), "Negative carried CTP inventory");
        for group in self.changes.into_values() {
            for (key, (opens, closes)) in group {
                let qty = inventory.entry(key).or_default();
                ensure!(*qty >= closes, "CTP close inventory unavailable or same-second ordering unproven");
                *qty = (*qty - closes).checked_add(opens).context("CTP inventory quantity overflow")?;
            }
        }
        Ok(inventory)
    }
}

/// Cross-check activity, not a tradable availability snapshot. Native
/// LongFrozen/ShortFrozen also occur for opening orders. Do not map
/// them blindly to close reservations or infer which date bucket holds
/// the raw freeze. Require enough aggregate directional freeze across
/// the observed side's rows, and enough inventory in each explicit bucket.
pub(super) fn verify_close_reservations(coverage: &ExecutionCoverage, inventory: &Inventory) -> Result<()> {
    close_reservations(coverage, inventory).map(|_| ())
}

struct CloseReservations {
    closing: Inventory,
    frozen: HashMap<PositionKey, i64>,
    totals: HashMap<PositionKey, i64>,
}

fn close_reservations(coverage: &ExecutionCoverage, inventory: &Inventory) -> Result<CloseReservations> {
    let mut closing = Inventory::new();
    let mut frozen = HashMap::<PositionKey, i64>::new();
    for row in coverage.positions.iter().filter(|row| row.has_exposure()) {
        let id = instrument_id(&row.instrument, &row.exchange)?;
        let side = row.side.context("Missing CTP position direction")?;
        ensure!(row.long_frozen >= 0 && row.short_frozen >= 0, "Negative CTP native freeze");
        let close_direction_freeze = match side {
            CtpPositionSide::Long => row.short_frozen,
            CtpPositionSide::Short => row.long_frozen,
        };
        let total = frozen.entry((id, side)).or_default();
        *total = total.checked_add(i64::from(close_direction_freeze)).context("CTP freeze overflow")?;
    }
    for row in &coverage.orders {
        if !matches!(row.state, Some(OrderState::Resting | OrderState::Partial)) {
            continue;
        }
        let bucket = match row.offset.context("Missing CTP order offset")? {
            Offset::Open => continue,
            Offset::CloseToday => PositionBucket::Today,
            Offset::CloseYesterday => PositionBucket::Yesterday,
            Offset::Close => anyhow::bail!("CTP active close has no explicit date bucket"),
        };
        let id = instrument_id(&row.instrument, &row.exchange)?;
        let direction = row.side.context("Missing CTP order direction")?;
        let offset = row.offset.context("Missing CTP order offset")?;
        let position = (id, position_side(direction, offset));
        ensure!(row.remaining > 0, "CTP active close has no remaining quantity");
        let qty = closing.entry((position, bucket)).or_default();
        *qty = qty.checked_add(i64::from(row.remaining)).context("CTP close reservation overflow")?;
    }
    let mut totals = HashMap::<PositionKey, i64>::new();
    for (&(position, bucket), &qty) in &closing {
        ensure!(qty <= inventory.get(&(position, bucket)).copied().unwrap_or_default(),
            "CTP active close exceeds its date bucket inventory");
        let total = totals.entry(position).or_default();
        *total = total.checked_add(qty).context("CTP close reservation overflow")?;
    }
    for (&position, &qty) in &totals {
        ensure!(qty <= frozen.get(&position).copied().unwrap_or_default(),
            "CTP active close exceeds reported directional freeze");
    }
    Ok(CloseReservations { closing, frozen, totals })
}

/// Query-cut candidate, NOT a send authorization. Call only after the
/// complete native history, position rows and details were independently
/// matched by build_mass_status_inner. The snapshot must remain current.
/// Even matching freezes cannot prove absence of undelivered remote
/// activity or local unreflected commands. Those belong to admission.
pub(super) fn observed_close_capacity(
    coverage: &ExecutionCoverage, inventory: &Inventory, position: PositionKey, bucket: PositionBucket,
) -> Result<i64> {
    coverage.ensure_admission()?;
    let reservations = close_reservations(coverage, inventory)?;
    // Opening orders can contribute to native freeze fields. Do not infer
    // their attribution (even with an apparently matching aggregate).
    for row in &coverage.orders {
        if matches!(row.state, Some(OrderState::Resting | OrderState::Partial))
            && row.offset == Some(Offset::Open)
            && instrument_id(&row.instrument, &row.exchange)? == position.0
        {
            anyhow::bail!("CTP close capacity has ambiguous opening freezes");
        }
    }
    // A greater directional freeze is permitted in read-only recovery,
    // but cannot be silently assigned to the other bucket for admission.
    let frozen = reservations.frozen.get(&position).copied().unwrap_or_default();
    let known = reservations.totals.get(&position).copied().unwrap_or_default();
    ensure!(frozen == known, "CTP close capacity has unattributed directional freeze");
    // The conservative read-only proof deliberately accepts an aggregate
    // freeze lower bound. A capacity candidate is stricter: a freeze in the
    // wrong reported bucket is not evidence for either bucket's availability.
    let mut bucket_freezes = Inventory::new();
    for row in coverage.positions.iter().filter(|row| row.has_exposure()) {
        let id = instrument_id(&row.instrument, &row.exchange)?;
        let side = row.side.context("Missing CTP position direction")?;
        if (id, side) != position {
            continue;
        }
        let date = row.bucket.context("Missing CTP close capacity date bucket")?;
        let freeze = match side {
            CtpPositionSide::Long => row.short_frozen,
            CtpPositionSide::Short => row.long_frozen,
        };
        ensure!(bucket_freezes.insert((position, date), i64::from(freeze)).is_none(),
            "Duplicate CTP close capacity freeze bucket");
    }
    for date in [PositionBucket::Today, PositionBucket::Yesterday] {
        let key = (position, date);
        ensure!(bucket_freezes.get(&key).copied().unwrap_or_default()
            == reservations.closing.get(&key).copied().unwrap_or_default(),
            "CTP close capacity has inconsistent date-bucket freeze");
    }
    let quantity = inventory.get(&(position, bucket)).copied().unwrap_or_default();
    let closing = reservations.closing.get(&(position, bucket)).copied().unwrap_or_default();
    let remaining = quantity.checked_sub(closing).context("CTP close capacity overflow")?;
    ensure!(remaining >= 0, "CTP close capacity has negative remaining quantity");
    coverage.ensure_current()?;
    Ok(remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctp_api::{CtpOrderSide, LocalOrderIdentity, OrderSnapshot, PositionSnapshot, TraderHealth};
    use crate::common::enums::CtpExchange;
    use rstest::rstest;

    #[test]
    fn history_rejects_close_before_open_and_ambiguous_same_second() {
        for close_at in [1, 2] {
            let mut journal = InventoryJournal::new(HashMap::new());
            journal.record(2.into(), "today", 1).unwrap();
            journal.record(close_at.into(), "today", -1).unwrap();
            assert!(journal.finish().is_err());
        }
        let mut journal = InventoryJournal::new(HashMap::new());
        journal.record(1.into(), "today", 1).unwrap();
        journal.record(2.into(), "today", -1).unwrap();
        assert_eq!(journal.finish().unwrap()["today"], 0);
        let mut journal = InventoryJournal::new(HashMap::from([("today", 1)]));
        journal.record(2.into(), "today", -1).unwrap();
        journal.record(2.into(), "today", 2).unwrap();
        assert_eq!(journal.finish().unwrap()["today"], 2);
    }

    #[rstest]
    #[case::both_buckets(1, 1, false, false, Some((2, 1)))]
    #[case::unattributed_freeze(2, 1, false, false, None)]
    #[case::insufficient_freeze(0, 1, false, false, None)]
    #[case::misplaced_freeze(2, 0, false, false, None)]
    #[case::opening_ambiguity(1, 1, true, false, None)]
    #[case::canceled_leaves(0, 0, false, true, Some((3, 2)))]
    fn capacity_requires_attributed_freeze(
        #[case] today_freeze: i32, #[case] yesterday_freeze: i32,
        #[case] opening: bool, #[case] canceled: bool, #[case] expected: Option<(i64, i64)>,
    ) {
        let id = "rb2701.SHFE".parse().unwrap();
        let position = (id, CtpPositionSide::Long);
        let inventory = HashMap::from([
            ((position, PositionBucket::Today), 3),
            ((position, PositionBucket::Yesterday), 2),
        ]);
        let positions = [(PositionBucket::Today, 3, today_freeze), (PositionBucket::Yesterday, 2, yesterday_freeze)]
            .into_iter().map(|(bucket, quantity, short_frozen)| PositionSnapshot {
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                side: Some(CtpPositionSide::Long), bucket: Some(bucket), speculative: true,
                quantity, today: if bucket == PositionBucket::Today { quantity } else { 0 },
                long_frozen: 0, short_frozen, trading_day: "20261201".into(),
            }).collect();
        let order = |offset, state, system: &str| OrderSnapshot {
            local: LocalOrderIdentity::default(), order_status: 0, order_submit_status: 0,
            exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(), system_id: system.into(),
            side: Some(if offset == Offset::Open { CtpOrderSide::Buy } else { CtpOrderSide::Sell }),
            state: Some(state), offset: Some(offset), is_speculative_limit_day: true,
            quantity: 1, traded: 0, remaining: 1, price: None, insert_date: String::new(),
            insert_time: String::new(), cancel_time: String::new(), trading_day: "20261201".into(),
        };
        let state = if canceled { OrderState::Canceled } else { OrderState::Resting };
        let mut orders = vec![order(Offset::CloseToday, state, "1"), order(Offset::CloseYesterday, state, "2")];
        if opening { orders.push(order(Offset::Open, OrderState::Resting, "3")); }
        let health = TraderHealth::for_test();
        let coverage = ExecutionCoverage::for_test("20261201".into(), positions, orders, vec![], health.clone());
        let check = || observed_close_capacity(&coverage, &inventory, position, PositionBucket::Today)
            .and_then(|today| observed_close_capacity(&coverage, &inventory, position, PositionBucket::Yesterday)
                .map(|yesterday| (today, yesterday)));
        assert_eq!(check().ok(), expected);
        health.mark_private_update_for_test();
        assert!(check().is_err());
    }

    #[rstest]
    #[case::correct(Offset::CloseToday, OrderState::Resting, 1, 1, 0, true)]
    #[case::wrong_bucket(Offset::CloseYesterday, OrderState::Resting, 1, 1, 0, false)]
    #[case::wrong_direction_freeze(Offset::CloseToday, OrderState::Resting, 1, 0, 1, false)]
    #[case::over_close(Offset::CloseToday, OrderState::Resting, 2, 2, 0, false)]
    #[case::canceled_leaves(Offset::CloseToday, OrderState::Canceled, 1, 0, 0, true)]
    #[case::opening_freeze(Offset::Open, OrderState::Resting, 1, 0, 1, true)]
    fn active_close_reservations_require_bucket_and_directional_evidence(
        #[case] offset: Offset, #[case] state: OrderState, #[case] remaining: i32,
        #[case] short_frozen: i32, #[case] long_frozen: i32, #[case] accepted: bool,
    ) {
        let id = "rb2701.SHFE".parse().unwrap();
        let position = (id, CtpPositionSide::Long);
        let inventory = HashMap::from([((position, PositionBucket::Today), 1)]);
        let coverage = ExecutionCoverage::for_test(
            "20261201".into(),
            vec![PositionSnapshot {
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                side: Some(CtpPositionSide::Long), bucket: Some(PositionBucket::Today),
                speculative: true, quantity: 1, today: 1, long_frozen, short_frozen,
                trading_day: "20261201".into(),
            }],
            vec![OrderSnapshot {
                local: LocalOrderIdentity::default(), order_status: 0, order_submit_status: 0,
                exchange: Ok(CtpExchange::Shfe), instrument: "rb2701".into(),
                system_id: "1".into(),
                side: Some(if offset == Offset::Open { CtpOrderSide::Buy } else { CtpOrderSide::Sell }),
                state: Some(state),
                offset: Some(offset), is_speculative_limit_day: true, quantity: remaining,
                traded: 0, remaining, price: None, insert_date: String::new(),
                insert_time: String::new(), cancel_time: String::new(), trading_day: "20261201".into(),
            }],
            vec![], TraderHealth::for_test(),
        );
        assert_eq!(verify_close_reservations(&coverage, &inventory).is_ok(), accepted);
    }
}
