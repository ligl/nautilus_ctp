//! Reference observations admitted to Bar replay with bounded receipt times.

use std::collections::BTreeMap;

use anyhow::Result;
use jiff::{Timestamp, tz};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_ctp::{
    calendar::TradingSession,
    market_data::{CtpMarketDataLevel, CtpTick},
};
use nautilus_model::instruments::FuturesContract;
use serde::Serialize;

use crate::RecordedTick;

use super::ReferenceTick;

#[derive(Clone, Debug, Serialize)]
pub(super) struct RecoveredTick {
    #[serde(skip)]
    pub(super) after_index: usize,
    ts_event: UnixNanos,
    ts_init: UnixNanos,
    volume: i32,
    last_price: Option<f64>,
    turnover: Option<f64>,
    run_id: UUID4,
    preceding_sequence: u64,
    following_sequence: u64,
}

impl RecoveredTick {
    /// Supplies only the reference facts read by the Bar producer.
    pub(super) fn bar_input(&self, future: &FuturesContract, day: &str) -> Result<CtpTick> {
        let timestamp = Timestamp::from_nanosecond(i128::from(self.ts_event.as_u64()))?;
        let local = timestamp.to_zoned(tz::db().get("Asia/Shanghai")?);
        let absent = CtpMarketDataLevel {
            price: None,
            volume: 0,
        };
        Ok(CtpTick {
            instrument_id: future.id,
            sdk_instrument_id: future.raw_symbol.to_string(),
            exchange_id: String::new(),
            exchange_instrument_id: String::new(),
            trading_day: day.to_owned(),
            action_day: local.date().strftime("%Y%m%d").to_string(),
            update_time: local.time().strftime("%H:%M:%S").to_string(),
            update_millis: timestamp.subsec_nanosecond() / 1_000_000,
            last_price: self.last_price,
            prev_settlement_price: None,
            prev_close_price: None,
            prev_open_interest: None,
            open_price: None,
            highest_price: None,
            lowest_price: None,
            volume: self.volume,
            turnover: self.turnover,
            open_interest: None,
            close_price: None,
            settlement_price: None,
            upper_limit_price: None,
            lower_limit_price: None,
            prev_delta: None,
            curr_delta: None,
            bids: [absent; 5],
            asks: [absent; 5],
            average_price: None,
            banding_upper_price: None,
            banding_lower_price: None,
            exchange_timestamp: Some(self.ts_event),
            ts_init: self.ts_init,
        })
    }
}

#[derive(Clone, Copy)]
enum Observation {
    Recorded(usize),
    Missing(ReferenceTick),
    Unresolved,
}

pub(super) fn recover(
    native: &[RecordedTick],
    reference: &[ReferenceTick],
    phases: &[TradingSession],
) -> Vec<RecoveredTick> {
    let mut observed = BTreeMap::<_, Vec<_>>::new();
    for (index, row) in native.iter().enumerate() {
        if let Some(timestamp) = row.tick.exchange_timestamp {
            observed.entry(timestamp).or_default().push(index);
        }
    }

    let mut observations = Vec::with_capacity(reference.len());
    for group in reference.chunk_by(|a, b| a.timestamp == b.timestamp) {
        let indexes = observed
            .get(&group[0].timestamp)
            .map_or(&[][..], Vec::as_slice);
        let Some(positions) = unique_positions(native, indexes, group) else {
            observations.push(Observation::Unresolved);
            continue;
        };
        let mut matched = positions.into_iter().zip(indexes).peekable();
        for (position, &row) in group.iter().enumerate() {
            if let Some((_, &index)) = matched.next_if(|(at, _)| *at == position) {
                observations.push(Observation::Recorded(index));
            } else {
                observations.push(Observation::Missing(row));
            }
        }
    }

    let mut recovered = Vec::new();
    let mut first = 0;
    for (last, observation) in observations.iter().enumerate() {
        if matches!(observation, Observation::Missing(_)) {
            continue;
        }
        if last > first + 1
            && let (Observation::Recorded(left), Observation::Recorded(right)) =
                (observations[first], *observation)
            && left + 1 == right
        {
            recover_between(
                &mut recovered,
                native,
                left,
                &observations[first + 1..last],
                phases,
            );
        }
        first = last;
    }
    recovered
}

fn unique_positions(
    native: &[RecordedTick],
    indexes: &[usize],
    reference: &[ReferenceTick],
) -> Option<Vec<usize>> {
    let matches = |index: usize, row: &ReferenceTick| {
        let tick = &native[index].tick;
        tick.volume == row.volume
            && tick.last_price == row.last_price
            && tick.turnover == row.turnover
    };
    let mut forward = reference.iter().enumerate();
    let positions = indexes
        .iter()
        .map(|&index| {
            forward
                .find(|(_, row)| matches(index, row))
                .map(|(at, _)| at)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut backward = reference.iter().enumerate().rev();
    for (&index, &position) in indexes.iter().zip(&positions).rev() {
        if backward
            .find(|(_, row)| matches(index, row))
            .map(|(at, _)| at)
            != Some(position)
        {
            return None;
        }
    }
    Some(positions)
}

fn recover_between(
    output: &mut Vec<RecoveredTick>,
    native: &[RecordedTick],
    left: usize,
    missing: &[Observation],
    phases: &[TradingSession],
) {
    let (before, after) = (&native[left], &native[left + 1]);
    let Some((start, end)) = before
        .tick
        .exchange_timestamp
        .zip(after.tick.exchange_timestamp)
    else {
        return;
    };
    if start > end
        || !phases
            .iter()
            .any(|phase| phase.is_continuous() && phase.contains(start) && phase.contains(end))
    {
        return;
    }
    let (first, last) = (before.tick.ts_init.as_u64(), after.tick.ts_init.as_u64());
    let Some(receipt_span) = last.checked_sub(first) else {
        return;
    };
    let source_span = end.as_u64() - start.as_u64();
    let mut volume = before.tick.volume;
    let mut turnover = before.tick.turnover;
    let mut group = Vec::with_capacity(missing.len());
    for (index, observation) in missing.iter().enumerate() {
        let Observation::Missing(row) = observation else {
            return;
        };
        if !(start..=end).contains(&row.timestamp)
            || row.volume < volume
            || row.volume > after.tick.volume
            || turnover.zip(row.turnover).is_some_and(|(a, b)| b < a)
            || row
                .turnover
                .zip(after.tick.turnover)
                .is_some_and(|(a, b)| b < a)
            || row.timestamp.as_u64() % 1_000_000 != 0
        {
            return;
        }
        volume = row.volume;
        turnover = row.turnover;
        let (offset, width) = if source_span == 0 {
            ((index + 1) as u128, (missing.len() + 1) as u128)
        } else {
            (
                u128::from(row.timestamp.as_u64() - start.as_u64()),
                u128::from(source_span),
            )
        };
        let elapsed = (u128::from(receipt_span) * offset / width) as u64;
        let receipt = (first + elapsed).max(row.timestamp.as_u64());
        if receipt > last {
            return;
        }
        group.push(RecoveredTick {
            after_index: left,
            ts_event: row.timestamp,
            ts_init: receipt.into(),
            volume: row.volume,
            last_price: row.last_price,
            turnover: row.turnover,
            run_id: before.run_id,
            preceding_sequence: before.sequence,
            following_sequence: after.sequence,
        });
    }
    output.extend(group);
}
