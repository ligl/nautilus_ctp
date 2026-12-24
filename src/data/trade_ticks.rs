//! Snapshot-derived TradeTick projection; the shared source owns the counter.

use anyhow::Result;
use nautilus_model::{
    data::TradeTick,
    enums::AggressorSide,
    identifiers::TradeId,
    instruments::FuturesContract,
    types::Quantity,
};

use crate::calendar::TradingPhase;
use super::{projection::TimedSnapshot, observation::{AuctionTrade, CounterChange, CounterObservation}};

#[derive(Default)]
pub(super) struct TradeTicks {
    primed: bool,
}

impl TradeTicks {
    pub(super) fn request_rebase(&mut self) {
        self.primed = false;
    }

    pub(super) fn consume(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observed: CounterObservation,
        auction: Option<AuctionTrade>,
        instrument: &FuturesContract,
    ) -> Result<Option<TradeTick>> {
        let Some(current) = observed.current else {
            return Ok(None);
        };
        if !std::mem::replace(&mut self.primed, true) {
            return Ok(None);
        }
        let ordinary = || {
            let CounterChange::Delta(delta) = observed.change else { return None };
            if delta.quantity == 0 {
                return None;
            }
            let current_phase = current.phase?;
            let previous_phase = delta.previous.phase?;
            // Same-phase cumulative observations remain valid through normal
            // silence; actual interruptions never produce CounterChange::Delta.
            let same_continuous_phase = previous_phase == current_phase
                && current_phase.is_continuous();
            // Adjacent matching and continuous phases contain no intervening
            // non-trading interval. A trusted delta can be sampled at the
            // current coordinate regardless of silence duration. This does
            // not identify the matching/continuous split or actual fills.
            let auction_to_open = previous_phase.phase == TradingPhase::AuctionMatching
                && current_phase.is_continuous()
                && previous_phase.trading_day == current_phase.trading_day
                && previous_phase.end == current_phase.start;
            if !same_continuous_phase && !auction_to_open {
                return None;
            }
            Some((snapshot.trade_price()?, delta.quantity))
        };
        let trade = match observed.phase.map(|phase| phase.phase) {
            Some(TradingPhase::AuctionMatching) => auction.map(|trade| (trade.price, trade.quantity)),
            Some(TradingPhase::Continuous) => ordinary(),
            _ => None,
        };
        let Some((price, quantity)) = trade else { return Ok(None) };
        let size = Quantity::from_decimal_dp(quantity.into(), instrument.size_precision)?;
        let id = synthetic_trade_id(current.ts_event.as_u64(), current.volume)?;
        Ok(Some(TradeTick::new_checked(
            instrument.id, price, size, AggressorSide::NoAggressor,
            id, current.ts_event, snapshot.raw.received,
        )?))
    }
}


// The pinned Core TradeId uses a 36-byte inline StackStr. Native volume
// originates from nonnegative i32, so 4 + 16 + 1 + 8 bytes always fit.
// Preserve the existing textual ID; do not create an intermediate String.
fn synthetic_trade_id(timestamp: u64, volume: u64) -> Result<TradeId> {
    use std::io::Write;
    let mut bytes = [0_u8; 36];
    let used = {
        let mut remaining = bytes.as_mut_slice();
        write!(&mut remaining, "CTP-{timestamp:x}-{volume:x}")?;
        36 - remaining.len()
    };
    Ok(TradeId::from_bytes(&bytes[..used])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_trade_identity_preserves_existing_encoding() -> Result<()> {
        for timestamp in [0, 1, 0x1234, u64::MAX] {
            for volume in [0, 1, 42, i32::MAX as u64] {
                assert_eq!(synthetic_trade_id(timestamp, volume)?,
                    TradeId::new_checked(format!("CTP-{timestamp:x}-{volume:x}"))?);
            }
        }
        assert!(synthetic_trade_id(u64::MAX, u64::MAX).is_err());
        Ok(())
    }
}
