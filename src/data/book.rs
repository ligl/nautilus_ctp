//! Market-by-price book data from CTP snapshots.

use anyhow::{Result, ensure};
use nautilus_model::{
    data::{BookOrder, OrderBookDelta, OrderBookDeltas, OrderBookDepth, QuoteTick},
    enums::{BookAction, OrderSide, RecordFlag},
    instruments::FuturesContract,
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

use crate::market_data::CTP_BOOK_LEVELS;

use super::{BookLevel, TimedSnapshot};

#[derive(Default)]
pub(super) struct BookSnapshots {
    last: Option<OrderBookDepth>,
    needs_snapshot: bool,
}

impl BookSnapshots {
    pub(super) fn request_snapshot(&mut self) {
        self.needs_snapshot = true;
    }

    pub(super) fn accept(&mut self, snapshot: &OrderBookDepth) -> bool {
        self.replace(snapshot).is_some()
    }

    fn replace(&mut self, snapshot: &OrderBookDepth) -> Option<Option<OrderBookDepth>> {
        if self.last.as_ref().is_some_and(|last| {
            snapshot.ts_event < last.ts_event
                || (!self.needs_snapshot
                    && snapshot.ts_event == last.ts_event
                    && same_levels(&snapshot.bids, &last.bids)
                    && same_levels(&snapshot.asks, &last.asks))
        }) {
            return None;
        }
        let fresh = std::mem::take(&mut self.needs_snapshot);
        let previous = self.last.replace(snapshot.clone());
        Some(if fresh { None } else { previous })
    }

    pub(super) fn deltas(&mut self, snapshot: &OrderBookDepth) -> Option<OrderBookDeltas> {
        let previous = self.replace(snapshot)?;
        let mut deltas = Vec::new();
        let mut flags = RecordFlag::F_MBP as u8;
        if previous.is_none() {
            flags |= RecordFlag::F_SNAPSHOT as u8;
            deltas.push(OrderBookDelta::clear(
                snapshot.instrument_id,
                snapshot.sequence,
                snapshot.ts_event,
                snapshot.ts_init,
            ));
        }
        // Delete vanished prices on both sides before setting any new prices.
        let sides = [
            (
                previous
                    .as_ref()
                    .map_or(&[][..], |book| book.bids.as_slice()),
                snapshot.bids.as_slice(),
            ),
            (
                previous
                    .as_ref()
                    .map_or(&[][..], |book| book.asks.as_slice()),
                snapshot.asks.as_slice(),
            ),
        ];
        let make = |action, order| {
            OrderBookDelta::new(
                snapshot.instrument_id,
                action,
                order,
                flags,
                snapshot.sequence,
                snapshot.ts_event,
                snapshot.ts_init,
            )
        };
        for (old, new) in sides {
            for &level in old {
                if !new.iter().any(|candidate| candidate.price == level.price) {
                    deltas.push(make(BookAction::Delete, level));
                }
            }
        }
        for (old, new) in sides {
            for &level in new {
                match old.iter().find(|candidate| candidate.price == level.price) {
                    None => deltas.push(make(BookAction::Add, level)),
                    Some(prior) if prior.size != level.size => {
                        deltas.push(make(BookAction::Update, level))
                    }
                    Some(_) => {}
                }
            }
        }
        deltas.last_mut()?.flags |= RecordFlag::F_LAST as u8;
        Some(OrderBookDeltas::new(snapshot.instrument_id, deltas))
    }
}

fn same_levels(first: &[BookOrder], second: &[BookOrder]) -> bool {
    first.len() == second.len()
        && first
            .iter()
            .zip(second)
            .all(|(left, right)| left.price == right.price && left.size == right.size)
}

/// Validated, contiguous market-by-price levels from one native observation.
/// Empty sides are valid; invalid sides never produce a partial book.
pub(super) struct ValidatedBook {
    bids: [Option<BookOrder>; CTP_BOOK_LEVELS],
    asks: [Option<BookOrder>; CTP_BOOK_LEVELS],
}

impl ValidatedBook {
    pub(super) fn new(snapshot: &TimedSnapshot<'_>, instrument: &FuturesContract) -> Result<Self> {
        let bids = side(&snapshot.raw.bids, OrderSide::Buy, instrument)?;
        let asks = side(&snapshot.raw.asks, OrderSide::Sell, instrument)?;
        if let (Some(bid), Some(ask)) = (bids[0], asks[0]) {
            ensure!(bid.price <= ask.price, "Crossed CTP book snapshot");
        }
        Ok(Self { bids, asks })
    }

    /// No standard quote for a missing side: a zero price or a copied opposite
    /// price would create fictitious MID and stop-trigger inputs in the Core.
    pub(super) fn quote(
        &self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
    ) -> Result<Option<QuoteTick>> {
        let (Some(bid), Some(ask)) = (self.bids[0], self.asks[0]) else {
            return Ok(None);
        };
        Ok(Some(QuoteTick::new_checked(
            instrument.id, bid.price, ask.price, bid.size, ask.size,
            snapshot.timestamp, snapshot.raw.received,
        )?))
    }

    pub(super) fn depth(
        &self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        depth: usize,
    ) -> Result<OrderBookDepth> {
        ensure!((1..=CTP_BOOK_LEVELS).contains(&depth), "Unsupported CTP book depth {depth}");
        let bids = self.bids[..depth].iter().flatten();
        let asks = self.asks[..depth].iter().flatten();
        OrderBookDepth::new_checked(
            instrument.id,
            bids.clone().copied(),
            asks.clone().copied(),
            bids.map(|_| 0),
            asks.map(|_| 0),
            RecordFlag::F_MBP as u8 | RecordFlag::F_SNAPSHOT as u8 | RecordFlag::F_LAST as u8,
            0,
            snapshot.timestamp,
            snapshot.raw.received,
        )
    }
}

#[cfg(test)]
impl TimedSnapshot<'_> {
    pub(super) fn book_depth(
        &self,
        instrument: &FuturesContract,
        depth: usize,
    ) -> Result<OrderBookDepth> {
        ValidatedBook::new(self, instrument)?.depth(self, instrument, depth)
    }
}

fn side(
    levels: &[BookLevel; CTP_BOOK_LEVELS],
    side: OrderSide,
    instrument: &FuturesContract,
) -> Result<[Option<BookOrder>; CTP_BOOK_LEVELS]> {
    let tick = instrument.price_increment.as_decimal();
    ensure!(tick > Decimal::ZERO, "Invalid CTP price increment");
    let mut orders = [None; CTP_BOOK_LEVELS];
    let mut previous = None;
    let mut empty = false;
    for (order, level) in orders.iter_mut().zip(levels) {
        ensure!(level.volume >= 0, "Negative CTP book size");
        if level.volume == 0 {
            empty = true;
            continue;
        }
        ensure!(!empty, "Nonempty CTP book level after an empty level");
        let price = level.price.ok_or_else(|| anyhow::anyhow!("Missing price for positive CTP book size"))?;
        ensure!(price > Decimal::ZERO && price % tick == Decimal::ZERO, "Invalid CTP book price");
        ensure!(
            previous.is_none_or(|last| if side == OrderSide::Buy {
                last > price
            } else {
                last < price
            }),
            "Unordered CTP book levels"
        );
        *order = Some(BookOrder::new(
            side,
            Price::from_decimal_dp(price, instrument.price_precision)?,
            Quantity::from_decimal_dp(level.volume.into(), instrument.size_precision)?,
            0,
        ));
        previous = Some(price);
    }
    Ok(orders)
}
