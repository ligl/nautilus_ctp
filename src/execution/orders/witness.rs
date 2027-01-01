//! Active-order and terminal-receipt witnesses for native protocol facts.

use std::sync::Arc;
use anyhow::{Context, Result, ensure};
use nautilus_common::messages::ExecutionReport;
use nautilus_core::{UUID4, UnixNanos};
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter, failure::CommandFailure};
use nautilus_model::{
    enums::{LiquiditySide, OrderSide},
    events::{OrderCanceled, OrderEventAny, OrderFilled, OrderRejected},
    identifiers::{AccountId, Symbol, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    reports::OrderStatusReport,
    types::{Currency, Quantity},
};
use crate::{common::enums::split_future_id, ctp_api::{
    CtpOrderSide, InvestorRow, LocalOrderIdentity, Offset, OrderSnapshot,
    CommissionRateObservations, TradeSnapshot, TraderPrivateEvent,
}};
use super::{native_order_report, now};
use super::super::{commission::{self, CommissionObservation}, inventory::PhysicalAvailability,
    native_facts::{self, order_id}, reports, routing::{ExecutionRoutes, TradeCoverage}};

const MAX_TRADES_PER_ORDER: usize = 4096;

/// A single native trade callback or retained trade with its first fee observation.
pub(super) struct FillObservation<'a> {
    pub(super) received: UnixNanos,
    pub(super) native: &'a Arc<InvestorRow<TradeSnapshot>>,
    pub(super) trade_identity: native_facts::TradeIdentity<'a>,
    pub(super) observed_commission: Option<CommissionObservation>,
}

pub(super) struct Tracked {
    pub(super) context: OrderContext,
    pub(super) offset: Offset,
    pub(super) native_quantity: i32,
    pub(super) market_depth: Option<crate::common::exchange_rules::MarketDepth>,
    pub(super) instrument: InstrumentAny,
    // Native identity survives the request that originally created it.
    pub(super) local: LocalOrderIdentity,
    pub(super) insert: Option<i32>,
    pub(super) cancel: Option<i32>,
    pub(super) first_cancel_reserved: bool,
    pub(super) venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    // A query can prove a native selector without proving that Core has
    // consumed its report. Subsequent acceptance/cancel status uses the
    // idempotent report route, not a second typed lifecycle transition.
    pub(super) query_binding: bool,
    pub(super) acceptance_report_pending: bool,
    pub(super) cancel_report: Option<OrderStatusReport>,
    // Count only successfully enqueued typed fills for the per-order bound.
    pub(super) fill_count: usize,
    pub(super) filled: i64,
    pub(super) latest_fill_at: Option<UnixNanos>,
    pub(super) canceled: Option<(i32, UnixNanos)>,
    pub(super) cancel_emitted: bool,
    pub(super) rejected: bool,
}

/// Completed protocol witness, not a working order. No instrument clone,
/// no admission or physical inventory mutation. Native indexes still
/// attribute late callbacks until a safe replay-retirement contract exists.
pub(super) struct TerminalReceipt {
    pub(super) context: OrderContext,
    pub(super) raw_symbol: Symbol,
    pub(super) local: LocalOrderIdentity,
    pub(super) offset: Offset,
    pub(super) native_quantity: i32,
    pub(super) market_depth: Option<crate::common::exchange_rules::MarketDepth>,
    pub(super) venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    pub(super) filled: i64,
    pub(super) canceled: Option<(i32, UnixNanos)>,
    pub(super) rejected: bool,
}

impl From<Tracked> for TerminalReceipt {
    fn from(order: Tracked) -> Self {
        Self { context: order.context, raw_symbol: order.instrument.raw_symbol(),
            local: order.local, offset: order.offset,
            native_quantity: order.native_quantity, market_depth: order.market_depth, venue: order.venue,
            filled: order.filled, canceled: order.canceled, rejected: order.rejected }
    }
}

impl TerminalReceipt {
    pub(super) fn verify_order(&self, row: &OrderSnapshot, observed: UnixNanos) -> Result<()> {
        let i = self.context.identity;
        ensure!(row.local == self.local && row.offset == Some(self.offset)
            && row.instrument == self.raw_symbol.as_str() && row.exchange.as_ref().ok() == Some(&split_future_id(&i.instrument_id)?.1)
            && row.quantity == self.native_quantity && row.order_type == Some(i.order_type)
            && row.time_in_force == Some(self.context.time_in_force)
            && row.market_depth == self.market_depth
            && row.side.map(native_facts::nautilus_side) == Some(i.order_side)
            && row.price == self.context.price.map(|p| p.as_decimal()),
            "CTP late order conflicts with terminal native terms");
        if self.rejected {
            ensure!(row.is_unaccepted_rejection(),
                "CTP late order conflicts with rejected submit");
            return Ok(());
        }
        let (venue, prior) = self.venue.as_ref().context("CTP terminal receipt lacks venue identity")?;
        ensure!(row.exchange == prior.exchange && row.instrument == prior.instrument
            && row.trading_day == prior.trading_day && row.insert_date == prior.insert_date
            && row.insert_time == prior.insert_time
            && order_id(i.instrument_id, &row.trading_day, &row.system_id)? == *venue,
            "CTP late order conflicts with terminal native selector");
        ensure!(row.traded >= 0 && i64::from(row.traded) <= self.filled,
            "CTP late order has new execution quantity; reconciliation required");
        match row.report_state() {
            Some(crate::ctp_api::OrderState::Canceled) => {
                let (quantity, at) = self.canceled.context("Missing terminal cancellation witness")?;
                let inserted = native_facts::event_time(&row.insert_date, &row.insert_time)?;
                let leaves = self.native_quantity - row.traded;
                ensure!(quantity <= row.traded && leaves > 0
                    && (row.remaining == 0 || row.remaining == leaves) && at <= observed
                    && native_facts::order_cancellation_time(row, inserted, at)? == at,
                    "CTP contradictory terminal cancellation");
            }
            Some(crate::ctp_api::OrderState::Filled) => {
                ensure!(row.traded == self.native_quantity && row.remaining == 0,
                    "CTP contradictory terminal fill status");
            }
            Some(crate::ctp_api::OrderState::Resting) => ensure!(row.traded == 0 && row.remaining == row.quantity,
                "CTP invalid replayed resting status"),
            Some(crate::ctp_api::OrderState::Partial) => ensure!(row.traded > 0
                && row.traded < row.quantity && row.remaining == row.quantity - row.traded,
                "CTP invalid replayed partial status"),
            None => anyhow::bail!("CTP unknown late order status"),
        }
        Ok(())
    }

    pub(super) fn verify_duplicate(&self, event: &TraderPrivateEvent, routes: (&ExecutionRoutes, u64), account: AccountId) -> Result<()> {
        match event {
            TraderPrivateEvent::Order(at, observation) => {
                self.verify_order(observation.order(), *at)?;
                if let Some((_, prior)) = &self.venue {
                    ensure!(prior.raw_system_id() == observation.raw_system_id(), "CTP late order raw selector conflict");
                }
                Ok(())
            }
            TraderPrivateEvent::Trade(_, observation) => {
                let row = observation.trade();
                let id = native_facts::trade_id(self.context.identity.instrument_id, &row.trading_day, &row.trade_id)?;
                let venue = self.venue.as_ref().context("CTP terminal trade has no native venue")?.0;
                ensure!(routes.0.trade_coverage(routes.1, account, id, venue, row)?
                    == Some(TradeCoverage::LocalEnqueued),
                    "CTP new or conflicting terminal trade; standard fill reconciliation required");
                Ok(())
            }
            TraderPrivateEvent::Command(..) => unreachable!("command replies use the request table"),
        }
    }
}

impl Tracked {
    pub(super) fn is_terminal(&self) -> bool {
        self.rejected || self.cancel_emitted || self.filled == i64::from(self.native_quantity)
    }

    pub(super) fn native_side(&self) -> CtpOrderSide {
        match self.context.identity.order_side {
            OrderSide::Buy => CtpOrderSide::Buy, OrderSide::Sell => CtpOrderSide::Sell,
        }
    }

    pub(super) fn observe_cancel(&mut self, physical: &mut PhysicalAvailability, traded: i32, at: UnixNanos) -> Result<()> {
        let fact = (traded, at);
        ensure!(self.latest_fill_at.is_none_or(|fill_at| fill_at <= at),
            "CTP cancellation timestamp precedes retained fill");
        ensure!(!self.rejected && i64::from(traded) >= self.filled && traded <= self.native_quantity,
            "CTP terminal quantity conflicts with native fills");
        if let Some(prior) = self.canceled {
            ensure!(prior == fact, "Conflicting CTP cancel facts");
        } else {
            // Release Q-C only. C-F remains reserved until genuine fills arrive.
            physical.observe_release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity - traded));
            self.canceled = Some(fact);
        }
        Ok(())
    }

    pub(super) fn reject(&mut self, emitter: &ExecutionEventEmitter, physical: &mut PhysicalAvailability, at: UnixNanos, reason: &str) -> Result<()> {
        if !self.rejected {
            ensure!(self.filled == 0 && self.canceled.is_none(), "CTP rejection conflicts with native fills");
            physical.observe_release(self.instrument.id(), self.native_side(), self.offset,
                i64::from(self.native_quantity));
            self.rejected = true;
            let CommandFailure::VenueRejected(reason) = CommandFailure::venue_rejected(reason) else { unreachable!() };
            let i = self.context.identity;
            emitter.try_send_order_event(OrderEventAny::Rejected(OrderRejected::new(
                emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, emitter.account_id(),
                reason.as_str().into(), UUID4::new(), at, now(), false, false, None,
            )))?;
        }
        Ok(())
    }

    pub(super) fn ensure_query_acceptance(&mut self, emitter: &ExecutionEventEmitter, observed: UnixNanos) -> Result<()> {
        if self.acceptance_report_pending {
            let (_, observation) = self.venue.as_ref().context("Missing query-proven venue selector")?;
            let mut report = native_order_report(observation.order(), emitter.account_id(), observed, &self.instrument, self.canceled)?;
            reports::project_known_order_terms(&self.context, &mut report)?;
            report.client_order_id = Some(self.context.identity.client_order_id);
            emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
            self.acceptance_report_pending = false;
        }
        Ok(())
    }

    pub(super) fn published_qty(&self) -> i64 {
        self.filled
    }

    pub(super) fn publish_cancel(&mut self, emitter: &ExecutionEventEmitter) -> Result<()> {
        if let Some((traded, at)) = self.canceled {
            let published = self.published_qty();
            ensure!(published <= i64::from(traded), "CTP cancellation regresses delivered trades");
            if published == i64::from(traded) && !self.cancel_emitted {
                let i = self.context.identity;
                if self.query_binding {
                    let report = self.cancel_report.clone().context("Missing native query-bound cancel report")?;
                    emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
                } else {
                    emitter.try_send_order_event(OrderEventAny::Canceled(OrderCanceled::new(
                        emitter.trader_id(), i.strategy_id, i.instrument_id, i.client_order_id, UUID4::new(),
                        at, now(), false, self.venue.as_ref().map(|(id, _)| *id), Some(emitter.account_id()), None, None,
                    )))?;
                }
                self.cancel_emitted = true;
            }
        }
        Ok(())
    }

    pub(super) fn fill(&mut self, emitter: &ExecutionEventEmitter, physical: &mut PhysicalAvailability,
        unknown_fee: &mut bool,
        rate_facts: Option<&CommissionRateObservations>, observation: FillObservation<'_>,
        routes: (&ExecutionRoutes, u64)) -> Result<()> {
        let FillObservation { received, native, trade_identity, observed_commission } = observation;
        let i = self.context.identity;
        let (venue, observation) = self.venue.as_ref().context("Missing CTP venue association")?;
        let venue = *venue;
        let instrument = self.instrument.id();
        let row = native.trade();
        let trade = trade_identity.validate(&self.instrument, received)?;
        ensure!(std::ptr::eq(trade.row, row), "CTP validated trade row changed");
        trade.check_order(observation.order(), &self.instrument)?;
        let (trade_id, price, at) = (trade.id, trade.price, trade.at);
        ensure!(instrument == i.instrument_id && row.offset == Some(self.offset)
            && row.side.map(native_facts::nautilus_side) == Some(i.order_side)
            && row.order_ref == self.local.order_ref
            && trade.venue == venue,
            "CTP trade facts conflict with associated Core order");
        let coverage = routes.0.trade_coverage(routes.1, emitter.account_id(), trade_id, venue, row)?;
        ensure!(coverage.is_none_or(TradeCoverage::is_local),
            "CTP trade identity already owned by standard report route; reconciliation required");
        if coverage == Some(TradeCoverage::LocalEnqueued) {
            return Ok(());
        }
        ensure!(matches!((coverage, observed_commission),
            (None, None) | (Some(TradeCoverage::HeldLocal { .. }), Some(_))),
            "CTP local trade already observed without pending association");
        ensure!(self.canceled.is_none_or(|(_, canceled_at)| at <= canceled_at),
            "CTP local trade timestamp follows retained cancellation");
        let total = self.filled.checked_add(i64::from(row.quantity)).context("CTP native fill overflow")?;
        ensure!(!self.rejected && self.fill_count < MAX_TRADES_PER_ORDER && total <= i64::from(self.native_quantity)
            && self.canceled.is_none_or(|(traded, _)| total <= i64::from(traded)),
            "CTP trade capacity or quantity conflict");
        // Native inventory advances on the authoritative fact, before
        // commission resolution or Core delivery. A delivery failure stops
        // admission; it must not erase the already-observed execution.
        physical.observe_fill(instrument, self.native_side(), self.offset, i64::from(row.quantity));
        // A held trade already has its first-observation commission. Do not
        // reprice it when its native order arrives.
        let CommissionObservation { fee, source, rate_received } = observed_commission
            .unwrap_or_else(|| commission::observe_commission(rate_facts, &self.instrument, row, self.offset,
                trade_id, price, at));
        if fee.is_none() {
            *unknown_fee = true;
            anyhow::bail!("CTP local trade {trade_id} commission unavailable; reconciliation required");
        }
        self.ensure_query_acceptance(emitter, received)?;
        // Keep the existing Core info keys and values without an
        // intermediate Vec or owned copies of constant/native text.
        let offset = match self.offset {
            Offset::Open => "Open",
            Offset::Close => "Close",
            Offset::CloseToday => "CloseToday",
            Offset::CloseYesterday => "CloseYesterday",
        };
        let rate_received = rate_received.map(|observed| observed.to_string());
        let info = [
            ("ctp.commission_source", source),
            ("ctp.trading_day", row.trading_day.as_str()),
            ("ctp.offset", offset),
        ].into_iter()
            .chain(rate_received.as_deref().map(|observed| ("ctp.rate_received_at_ns", observed)))
            .map(|(key, value)| (key.into(), value.into())).collect();
        routes.0.enqueue_local_fill(routes.1, emitter, native, OrderFilled::new(
            emitter.trader_id(), i.strategy_id, instrument, i.client_order_id, venue, emitter.account_id(),
            trade_id, i.order_side, i.order_type, Quantity::from(row.quantity as u64), price,
            Currency::CNY(), LiquiditySide::NoLiquiditySide, UUID4::new(), at, now(), false,
            None, fee, Some(info), None,
        ))?;
        self.filled = total;
        self.fill_count += 1;
        self.latest_fill_at = self.latest_fill_at.max(Some(at));
        Ok(())
    }
}
