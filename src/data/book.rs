//! Market-by-price book data from CTP snapshots.

use anyhow::{Result, ensure};
use nautilus_model::{
    data::{BookOrder, OrderBookDelta, OrderBookDeltas, OrderBookDepth, QuoteTick},
    enums::{BookAction, OrderSide, RecordFlag},
    instruments::FuturesContract,
    types::Quantity,
};

use crate::market_data::CTP_BOOK_LEVELS;

use super::projection::{BookLevel, TimedSnapshot, validated_price};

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
        let fresh = previous.is_none();
        let mut flags = RecordFlag::F_MBP as u8;
        if fresh {
            flags |= RecordFlag::F_SNAPSHOT as u8;
        }
        // A validated CTP depth has at most five levels per side.
        // Stage actions inline and allocate the owned Core Vec at exact size.
        let mut changes = [None; 4 * CTP_BOOK_LEVELS];
        let mut count = 0;
        let mut record = |action, order| {
            changes[count] = Some((action, order));
            count += 1;
        };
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
                    record(BookAction::Delete, level);
                }
            }
        }
        for (old, new) in sides {
            for &level in new {
                match old.iter().find(|candidate| candidate.price == level.price) {
                    None => record(BookAction::Add, level),
                    Some(prior) if prior.size != level.size => {
                        record(BookAction::Update, level)
                    }
                    Some(_) => {}
                }
            }
        }
        if count == 0 && !fresh {
            return None;
        }
        let mut deltas = Vec::with_capacity(count + if fresh { 1 } else { 0 });
        if fresh {
            deltas.push(OrderBookDelta::clear(
                snapshot.instrument_id, snapshot.sequence, snapshot.ts_event, snapshot.ts_init,
            ));
        }
        deltas.extend(changes.into_iter().take(count).map(|change| {
            let (action, order) = change.expect("recorded CTP book action");
            make(action, order)
        }));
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

fn side(
    levels: &[BookLevel; CTP_BOOK_LEVELS],
    side: OrderSide,
    instrument: &FuturesContract,
) -> Result<[Option<BookOrder>; CTP_BOOK_LEVELS]> {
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
        let price = validated_price(level.price, instrument)
            .ok_or_else(|| anyhow::anyhow!("Invalid CTP book price for positive size"))?;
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
            price,
            Quantity::from_decimal_dp(level.volume.into(), instrument.size_precision)?,
            0,
        ));
        previous = Some(price);
    }
    Ok(orders)
}
