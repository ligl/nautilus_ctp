//! Local order association and typed delivery on the native Trader worker.
//! Core owns Order/Position state. Only original native selectors and
//! delivery progress remain here; request/physical/rate ownership is separate.

mod private;
mod query;
mod witness;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use anyhow::{Context, Result, ensure};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::execution::failure::CommandFailure;
use nautilus_model::{
    events::{OrderEventAny, OrderSubmitted},
    identifiers::{AccountId, ClientOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::OrderStatusReport,
};
use rust_decimal::Decimal;
use crate::{common::{enums::split_future_id, exchange_rules::ExchangeRules},
    ctp_api::{LocalOrderIdentity, Offset, OrderSnapshot, TraderSession}};
use super::{
    commands::{CancelCorrelation, CancelIntent, CommandAttempts, CommandKind, PreparedOrder, deny_submit, deny_cancel_intent},
    reports,
    worker::TraderWorker,
};
use witness::{Tracked, TerminalReceipt};

/// Keep the isolated native command subset independent of broader report
/// representability. A readable order status is not a new send permission.
fn native_order_report(row: &OrderSnapshot, account: AccountId, observed: UnixNanos,
    instrument: &InstrumentAny, canceled: Option<(i32, UnixNanos)>) -> Result<OrderStatusReport> {
    ensure!(row.state.is_some(), "CTP native command status not verified");
    reports::order_report_with_cancel_witness(row, account, observed, instrument, canceled)
}

// Generation witness budget, not a measured production capacity.
// Each admitted order reserves its eventual terminal receipt in advance.
pub(super) const MAX_LOCAL_ORDER_WITNESSES: usize = 4096;

fn now() -> UnixNanos { get_atomic_clock_realtime().get_time_ns() }

#[derive(Default)]
pub(super) struct LocalOrders {
    orders: HashMap<ClientOrderId, Tracked>,
    terminal: HashMap<ClientOrderId, TerminalReceipt>,
    // Exact selector aliases survive terminal delivery for late callbacks.
    by_local: HashMap<LocalOrderIdentity, ClientOrderId>,
}

impl LocalOrders {
    fn can_admit(&self) -> bool {
        self.orders.len() + self.terminal.len() < MAX_LOCAL_ORDER_WITNESSES
    }

    pub(super) fn is_empty(&self) -> bool {
        self.orders.is_empty() && self.terminal.is_empty()
    }

    pub(super) fn can_rebase(&self) -> bool {
        self.orders.values().all(|order| order.venue.is_some()
            && order.canceled.is_none() && order.cancel.is_none()
            && !order.acceptance_report_pending)
    }

    fn insert(&mut self, id: ClientOrderId, order: Tracked) {
        self.by_local.insert(order.local.clone(), id);
        self.orders.insert(id, order);
    }

    fn retire(&mut self, id: ClientOrderId, attempts: &mut CommandAttempts) -> Result<()> {
        if self.orders.get(&id).is_some_and(Tracked::is_terminal) {
            ensure!(self.orders.len() + self.terminal.len() <= MAX_LOCAL_ORDER_WITNESSES,
                "CTP local order witness budget invariant violated");
            let order = self.orders.remove(&id).expect("selected terminal order");
            if order.first_cancel_reserved {
                attempts.release_local_cancel_reservation();
            }
            self.terminal.insert(id, TerminalReceipt::from(order));
        }
        Ok(())
    }
}

impl TraderWorker {
    /// Synchronous handoff: no await between the native association,
    /// Submitted event and SDK call. Never cancel or retry this operation
    /// based on a shutdown signal after it has started.
    pub(super) fn submit(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        // Admit using the current generation's already-observed facts.
        // Missing rates never cause a native query on the command path.
        self.submit_inner(session, prepared)?;
        self.publish_availability()
    }

    fn submit_inner(&mut self, session: &mut TraderSession, prepared: PreparedOrder) -> Result<()> {
        let PreparedOrder { context, intent, instrument } = prepared;
        let i = context.identity;
        // Core normally prevents duplicate dispatch. A duplicate here must
        // never emit a Denied event against the already-dispatched order.
        ensure!(!self.local_orders.orders.contains_key(&i.client_order_id) && !self.local_orders.terminal.contains_key(&i.client_order_id), "CTP duplicate dispatch of an existing order");
        if !self.ready() || self.baseline_day.as_deref() != Some(session.login_trading_day()?)
            || self.pending_local != 0 || !self.local_orders.can_admit()
            || !self.attempts.local_submit_capacity() {
            return deny_submit(&self.emitter, &context, "CTP native association unavailable");
        }
        // The Core handoff already checked the complete logical quantity.
        // Choose only from this worker's current, same-day native inventory.
        // No await, query, cached DataEngine snapshot or second order ID
        // occurs between selection and the existing native reservation.
        let selected = match intent.offset {
            Some(offset) => Ok(offset),
            None => (|| {
                let day = session.login_trading_day()?;
                let side = intent.native_side();
                let today = self.native_close_available(instrument.id(), day, side, Offset::CloseToday)?;
                let yesterday = self.native_close_available(instrument.id(), day, side, Offset::CloseYesterday)?;
                ExchangeRules::new(split_future_id(&instrument.id())?.1)
                    .select_dated_close(context.quantity, today, yesterday, self.config.close_priority)
            })(),
        };
        let native = match selected.and_then(|offset| intent.native_order(offset)) {
            Ok(native) => native,
            Err(error) => return deny_submit(&self.emitter, &context, &error.to_string()),
        };
        let offset = native.offset;
        if offset != Offset::Open {
            match self.native_close_available(instrument.id(), session.login_trading_day()?, native.side, offset) {
                Ok(available) if available.as_decimal() >= Decimal::from(native.quantity) => {}
                Ok(_) => return deny_submit(&self.emitter, &context, "CTP insufficient physical close availability"),
                Err(error) => return deny_submit(&self.emitter, &context, &error.to_string()),
            }
        }
        if offset == Offset::Open && self.unknown_fee {
            return deny_submit(&self.emitter, &context, "CTP prior commission unknown");
        }
        if offset == Offset::Open {
            let applicable = self.rates.as_deref().context("Missing CTP rate observations")
                .and_then(|rates| {
                    let day = session.login_trading_day()?;
                    let multiplier = instrument.multiplier().as_decimal();
                    match native.price {
                        Some(price) => rates.estimate_commission(native.instrument, day, offset,
                            price, multiplier, native.quantity as u32).map(|_| ()),
                        None => rates.validate_market_open_rate(native.instrument, day, multiplier),
                    }
                });
            if applicable.is_err() {
                return deny_submit(&self.emitter, &context, "CTP opening commission rate unavailable");
            }
        }
        let native_quantity = native.quantity;
        let market_depth = native.market_depth;
        let native_side = native.side;
        let raw_symbol = instrument.raw_symbol();
        // The Core-side submit handoff already registers this exact
        // instrument in the generation's shared native definition index.
        let physical = self.physical.as_mut().context("Missing CTP physical availability")?;
        let result = session.dispatch_insert(native, raw_symbol.as_str(), |insert| {
            ensure!(!self.attempts.contains(insert.id()) && !self.local_orders.by_local.contains_key(insert.local()),
                "Duplicate native submit identity");
            // Reserve before submission delivery. If the event cannot even
            // be enqueued, no native request is sent and the reservation is
            // rolled back. No fallible operation follows association commit.
            physical.reserve(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
            let at = now();
            if let Err(error) = self.emitter.try_send_order_event(OrderEventAny::Submitted(OrderSubmitted::new(
                self.emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id,
                self.emitter.account_id(), UUID4::new(), at, at, None,
            ))) {
                physical.rollback_reservation(i.instrument_id, native_side, offset, i64::from(native_quantity))?;
                return Err(error);
            }
            let request = insert.id();
            let local = insert.local().clone();
            self.attempts.register(insert, CommandKind::Insert(i.client_order_id), false);
            self.local_orders.insert(i.client_order_id, Tracked {
                context, offset, native_quantity, market_depth, instrument, local,
                insert: Some(request), cancel: None, first_cancel_reserved: true, venue: None,
                query_binding: false, acceptance_report_pending: false, cancel_report: None,
                fill_count: 0, filled: 0, latest_fill_at: None, canceled: None, cancel_emitted: false, rejected: false,
            });
            Ok(())
        });
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                let failure = CommandFailure::ambiguous(format!("CTP immediate insert result {code}"));
                log::warn!("CTP order {} unresolved: {failure:?}", i.client_order_id);
                Ok(())
            }
            Err(error) => {
                // Only preparation or pre-send publication can fail here.
                let CommandFailure::NotSent(reason) = CommandFailure::not_sent(error.to_string()) else { unreachable!() };
                deny_submit(&self.emitter, &context, &reason)
            }
        }
    }

    pub(super) fn cancel(&mut self, session: &mut TraderSession,
        epoch: u64, cmd: CancelIntent) -> Result<()> {
        if self.ready() && !self.local_orders.orders.contains_key(&cmd.client_order_id)
            && !self.local_orders.terminal.contains_key(&cmd.client_order_id)
        {
            let day = self.baseline_day.as_deref().context("CTP execution not ready")?;
            return self.execution_routes.cancel(epoch, day, session, &self.emitter, cmd, &mut self.attempts);
        }
        let result = (|| -> Result<i32> {
            ensure!(self.ready(), "CTP execution not ready");
            let order = self.local_orders.orders.get_mut(&cmd.client_order_id).context("Missing native order association")?;
            ensure!(self.attempts.local_cancel_capacity(order.first_cancel_reserved),
                "CTP native cancel correlation capacity exhausted");
            ensure!(order.context.identity.strategy_id == cmd.strategy_id
                && order.context.identity.instrument_id == cmd.instrument_id
                && !order.rejected && order.canceled.is_none()
                && order.published_qty() < i64::from(order.native_quantity)
                && order.cancel.is_none(),
                "CTP order cannot accept a cancellation");
            let (venue, observation) = order.venue.as_ref().context("Missing native venue identity")?;
            ensure!(cmd.venue_order_id.is_none_or(|id| id == *venue), "CTP cancellation venue mismatch");
            let raw_symbol = order.instrument.raw_symbol();
            session.dispatch_cancel(observation, cmd.instrument_id, raw_symbol.as_str(), |attempt| {
                // Request IDs are allocated monotonically by the native session.
                order.cancel = Some(attempt.id());
                self.attempts.register(attempt, CommandKind::LocalCancel(CancelCorrelation::new(&cmd, *venue)), order.first_cancel_reserved);
                order.first_cancel_reserved = false;
            })
        })();
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                log::warn!("CTP cancel {} unresolved: {:?}", cmd.command_id,
                    CommandFailure::ambiguous(format!("CTP immediate cancel result {code}")));
                Ok(())
            }
            Err(error) => deny_cancel_intent(&self.emitter, &cmd, &error.to_string()),
        }
    }

    fn retire(&mut self, id: ClientOrderId) -> Result<()> {
        self.local_orders.retire(id, &mut self.attempts)
    }
}

#[cfg(test)]
mod automatic_close_tests {
    use super::*;
    use crate::{
        close::{CloseBucket, CloseInventory, ClosePosition, ClosePriority},
        common::enums::CtpExchange,
        ctp_api::CtpOrderSide,
        execution::inventory::PhysicalInventory,
    };
    use nautilus_model::{enums::PositionSide, identifiers::InstrumentId, types::Quantity};

    #[test]
    fn unique_bucket_tracks_physical_reservations_fills_and_day_rebase() -> Result<()> {
        let id: InstrumentId = "rb2701-XSGE.CTP".parse()?;
        let rules = ExchangeRules::new(CtpExchange::Shfe);
        for (position_side, order_side) in [
            (PositionSide::Long, CtpOrderSide::Sell),
            (PositionSide::Short, CtpOrderSide::Buy),
        ] {
            let row = |today, today_reserved, yesterday, yesterday_reserved| CloseInventory {
                instrument_id: id, side: position_side,
                position: ClosePosition::Dated {
                    today: CloseBucket { quantity: Quantity::from(today), reserved: Quantity::from(today_reserved) },
                    yesterday: CloseBucket { quantity: Quantity::from(yesterday), reserved: Quantity::from(yesterday_reserved) },
                },
            };
            let mut book = PhysicalInventory::from_baseline(&[row(5_u64, 4_u64, 2_u64, 0_u64)])?;
            let select_with = |book: &PhysicalInventory, quantity: u64, priority| rules.select_dated_close(
                Quantity::from(quantity),
                book.available(id, position_side, Offset::CloseToday)?,
                book.available(id, position_side, Offset::CloseYesterday)?,
                priority,
            );
            let select = |book: &PhysicalInventory, quantity: u64| select_with(book, quantity, None);
            let offset = select(&book, 2)?;
            assert_eq!(offset, Offset::CloseYesterday);
            // A second queued close sees the reservation, not the original baseline.
            book.reserve(id, order_side, offset, 2)?;
            assert!(select(&book, 2).is_err());
            book.fill(id, order_side, offset, 1)?;
            book.release(id, order_side, offset, 1)?;
            assert!(select(&book, 1).unwrap_err().to_string().contains("two sufficient buckets"));
            assert_eq!(select_with(&book, 1, Some(ClosePriority::TodayFirst))?, Offset::CloseToday);
            assert_eq!(select_with(&book, 1, Some(ClosePriority::YesterdayOnly))?, Offset::CloseYesterday);
            assert!(select_with(&book, 2, Some(ClosePriority::TodayFirst)).is_err());
            assert!(select_with(&book, 2, Some(ClosePriority::YesterdayOnly)).is_err());
            assert!(select(&book, 2).unwrap_err().to_string().contains("multiple Core orders"));
            assert!(select(&book, 3).unwrap_err().to_string().contains("insufficient physical"));

            // A fresh, independently covered day has its own date buckets;
            // only NEW orders select from these facts.
            let rebased = PhysicalInventory::from_baseline(&[row(0, 0, 4, 0)])?;
            assert_eq!(select(&rebased, 2)?, Offset::CloseYesterday);
        }
        Ok(())
    }
}
