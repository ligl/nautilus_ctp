//! Market-by-price book data from CTP snapshots.

use anyhow::{Result, ensure};
use nautilus_model::{
    data::{BookOrder, OrderBookDelta, OrderBookDeltas, OrderBookDepth},
    enums::{BookAction, OrderSide, RecordFlag},
    instruments::FuturesContract,
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

use crate::{ctp_api::BookLevel, market_data::CTP_BOOK_LEVELS};

use super::TimedSnapshot;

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

impl TimedSnapshot<'_> {
    pub(super) fn book_depth(
        &self,
        instrument: &FuturesContract,
        depth: usize,
    ) -> Result<OrderBookDepth> {
        let bids = side(&self.raw.bids[..depth], OrderSide::Buy, instrument)?;
        let asks = side(&self.raw.asks[..depth], OrderSide::Sell, instrument)?;
        if let (Some(bid), Some(ask)) = (bids.iter().flatten().next(), asks.iter().flatten().next())
        {
            ensure!(bid.price <= ask.price, "Crossed CTP book snapshot");
        }
        OrderBookDepth::new_checked(
            instrument.id,
            bids.into_iter().flatten(),
            asks.into_iter().flatten(),
            bids.iter().flatten().map(|_| 0),
            asks.iter().flatten().map(|_| 0),
            RecordFlag::F_MBP as u8 | RecordFlag::F_SNAPSHOT as u8 | RecordFlag::F_LAST as u8,
            0,
            self.timestamp,
            self.raw.received,
        )
    }
}

fn side(
    levels: &[BookLevel],
    side: OrderSide,
    instrument: &FuturesContract,
) -> Result<[Option<BookOrder>; CTP_BOOK_LEVELS]> {
    let tick = instrument.price_increment.as_decimal();
    let mut orders = [None; CTP_BOOK_LEVELS];
    let mut previous = None;
    for (order, level) in orders.iter_mut().zip(levels) {
        let Some(price) = level.price else { continue };
        if level.volume == 0 || price == Decimal::ZERO {
            continue;
        }
        ensure!(
            price > Decimal::ZERO && price % tick == Decimal::ZERO && level.volume > 0,
            "Invalid CTP book level"
        );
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
