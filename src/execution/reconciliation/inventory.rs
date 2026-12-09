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
    for ((position, bucket), qty) in closing {
        ensure!(qty <= inventory.get(&(position, bucket)).copied().unwrap_or_default(),
            "CTP active close exceeds its date bucket inventory");
        let total = totals.entry(position).or_default();
        *total = total.checked_add(qty).context("CTP close reservation overflow")?;
    }
    for (position, qty) in totals {
        ensure!(qty <= frozen.get(&position).copied().unwrap_or_default(),
            "CTP active close exceeds reported directional freeze");
    }
    Ok(())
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
