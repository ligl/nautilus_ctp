//! Translation of native commands and private observations for the isolated R1 profile.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_live::execution::emitter::ExecutionEventEmitter;
use nautilus_model::{
    enums::{LiquiditySide, OrderSide, OrderStatus},
    identifiers::{ClientOrderId, TradeId, VenueOrderId},
    instruments::InstrumentAny,
    orders::OrderAny,
    types::{Currency, Money, Quantity},
};
use rust_decimal::Decimal;

use crate::ctp_api::{
    CommandAttempt, CtpOrderSide, InvestorRow, NativeLimitOrder, OrderSnapshot, ReplyEvidence,
    TradeSnapshot, TraderPrivateEvent, TraderSession,
};

use super::{
    CancelOrder, get_atomic_clock_realtime,
    intent::SubmitIntent,
    intent_store::{IntentStore, NativeOrderIdentity, ensure_order_facts},
    reconciliation::{checked_price, event_time, order_id, order_report},
};

/// One private transport profile. Fee facts are supplied by the fixture
/// oracle, keyed by the actual wire identities, never calculated from rates.
#[derive(Clone)]
pub(super) struct ExecutionFixture {
    pub fees: HashMap<(VenueOrderId, TradeId), Money>,
}

pub(super) struct LiveOrders {
    emitter: ExecutionEventEmitter,
    store: Arc<Mutex<IntentStore>>,
    profile: ExecutionFixture,
    orders: HashMap<ClientOrderId, NativeOrder>,
}

// Correlation and publication facts owned by this native generation. Core
// applies events to its Order and Position and owns their state transitions.
struct NativeOrder {
    intent: SubmitIntent,
    order: OrderAny,
    instrument: InstrumentAny,
    insert: CommandAttempt,
    cancel: Option<(CancelOrder, CommandAttempt)>,
    venue: Option<(VenueOrderId, Arc<InvestorRow<OrderSnapshot>>)>,
    trades: HashMap<TradeId, Arc<InvestorRow<TradeSnapshot>>>,
    held: Vec<(UnixNanos, Arc<InvestorRow<TradeSnapshot>>)>,
    canceled: Option<(i32, UnixNanos)>,
    cancel_published: bool,
    insert_rejected: bool,
}

impl LiveOrders {
    pub(super) fn new(
        emitter: ExecutionEventEmitter,
        store: Arc<Mutex<IntentStore>>,
        profile: ExecutionFixture,
    ) -> Self {
        Self {
            emitter,
            store,
            profile,
            orders: HashMap::new(),
        }
    }

    pub(super) fn submit(
        &mut self,
        session: &mut TraderSession,
        intent: SubmitIntent,
        order: OrderAny,
        instrument: InstrumentAny,
    ) {
        let id = intent.client_order_id;
        let emitter = &self.emitter;
        let result = session.dispatch_insert(
            NativeLimitOrder {
                instrument: intent.instrument_id,
                side: match intent.side {
                    OrderSide::Buy => CtpOrderSide::Buy,
                    OrderSide::Sell => CtpOrderSide::Sell,
                },
                offset: intent.offset,
                quantity: intent.quantity,
                price: intent.limit_price.as_decimal(),
            },
            |insert| {
                ensure!(
                    self.orders.len() < 4096 && !self.orders.contains_key(&id),
                    "CTP fixture order correlation capacity or identity conflict"
                );
                self.store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("CTP native identity store unavailable"))?
                    .prepare(
                        NativeOrderIdentity {
                            trading_day: insert.trading_day().to_owned(),
                            local: insert.local().clone(),
                            client_order_id: id,
                        },
                        &intent,
                    )?;
                emitter.try_emit_order_submitted(&order)?;
                self.orders.insert(
                    id,
                    NativeOrder {
                        intent,
                        order: order.clone(),
                        instrument,
                        insert,
                        cancel: None,
                        venue: None,
                        trades: HashMap::new(),
                        held: Vec::new(),
                        canceled: None,
                        cancel_published: false,
                        insert_rejected: false,
                    },
                );
                Ok(())
            },
        );
        match result {
            Ok(0) => {}
            Ok(code) => log::warn!("CTP order {id} has unresolved native dispatch result {code}"),
            Err(error) => emitter.emit_order_denied(&order, &error.to_string()),
        }
    }

    pub(super) fn cancel(&mut self, session: &mut TraderSession, command: CancelOrder) {
        let result = (|| {
            let local = self
                .orders
                .get_mut(&command.client_order_id)
                .context("Unknown CTP local order")?;
            ensure!(
                local.intent.strategy_id == command.strategy_id
                    && local.intent.instrument_id == command.instrument_id
                    && local.cancel.is_none()
                    && !local.insert_rejected
                    && local.canceled.is_none(),
                "CTP cancellation identity or command conflict"
            );
            let (venue, observation) = local
                .venue
                .as_ref()
                .context("Missing CTP venue order identity")?;
            ensure!(
                command.venue_order_id.is_none_or(|id| id == *venue),
                "CTP cancellation venue identity mismatch"
            );
            session.dispatch_cancel(observation, command.instrument_id, |attempt| {
                local.cancel = Some((command.clone(), attempt));
            })
        })();
        match result {
            Ok(0) => {}
            Ok(code) => log::warn!(
                "CTP cancel {} has unresolved native dispatch result {code}",
                command.command_id
            ),
            Err(error) => self.emitter.emit_order_cancel_denied_event(
                command.strategy_id,
                command.instrument_id,
                command.client_order_id,
                command.venue_order_id,
                &error.to_string(),
                get_atomic_clock_realtime().get_time_ns(),
                Some(command.command_id),
            ),
        }
    }

    pub(super) fn observe(&mut self, event: TraderPrivateEvent) -> Result<()> {
        match event {
            TraderPrivateEvent::Command(at, observation) => {
                let Some(request_id) = observation.payload_id() else {
                    return Ok(());
                };
                for order in self.orders.values_mut() {
                    if order.insert.id() == request_id {
                        if let ReplyEvidence::ReportedError(error) =
                            order.insert.verify(&observation)?
                            && order.venue.is_none()
                            && order.held.is_empty()
                        {
                            order.reject(&self.emitter, &format!("CTP insert error {error}"), at);
                        }
                        break;
                    }
                    if let Some((cmd, attempt)) = order.cancel.as_ref()
                        && attempt.id() == request_id
                    {
                        if let ReplyEvidence::ReportedError(error) = attempt.verify(&observation)? {
                            let command_id = cmd.command_id;
                            order.cancel = None;
                            if order.canceled.is_none()
                                && order.published_quantity() < i64::from(order.intent.quantity)
                            {
                                self.emitter.emit_order_cancel_rejected(
                                    &order.order,
                                    order.venue.as_ref().map(|(id, _)| *id),
                                    &format!("CTP action error {error}"),
                                    at,
                                    Some(command_id),
                                );
                            }
                        }
                        break;
                    }
                }
            }
            TraderPrivateEvent::Order(at, observation) => {
                let row = observation.order();
                let local = self
                    .orders
                    .values_mut()
                    .find(|order| {
                        order.insert.local() == &row.local
                            && order.insert.trading_day() == row.trading_day
                    })
                    .context("Unattributed CTP order")?;
                ensure_order_facts(row, &local.intent)?;
                if row.system_id.is_empty() {
                    if row.order_status == b'5' as i8
                        && row.order_submit_status == b'4' as i8
                        && row.traded == 0
                    {
                        ensure!(
                            local.venue.is_none() && local.held.is_empty(),
                            "CTP insert rejection conflicts with venue evidence"
                        );
                        local.reject(&self.emitter, "CTP native order rejected", at);
                    }
                    return Ok(());
                }
                ensure!(
                    !local.insert_rejected,
                    "CTP accepted order conflicts with previous rejection"
                );
                let report = order_report(row, self.emitter.account_id(), at, &local.instrument)?;
                let venue = report.venue_order_id;
                if let Some((bound, _)) = &local.venue {
                    ensure!(*bound == venue, "CTP venue order identity changed");
                } else {
                    let bound = self
                        .store
                        .lock()
                        .map_err(|_| anyhow::anyhow!("CTP native identity store unavailable"))?
                        .bind_observed_order(&local.intent, row)?;
                    ensure!(
                        bound == venue,
                        "CTP venue identity conflicts with the durable binding"
                    );
                    self.emitter
                        .emit_order_accepted(&local.order, venue, report.ts_accepted);
                    local.venue = Some((venue, Arc::clone(&observation)));
                }
                if report.order_status == OrderStatus::Canceled {
                    let canceled = (row.traded, report.ts_last);
                    ensure!(
                        local.canceled.is_none_or(|previous| previous == canceled),
                        "Conflicting CTP cancellation observations"
                    );
                    local.canceled = Some(canceled);
                }
                for (received, trade) in std::mem::take(&mut local.held) {
                    local.fill(&self.emitter, &self.profile, received, trade)?;
                }
                local.publish_cancel(&self.emitter)?;
            }
            TraderPrivateEvent::Trade(at, trade) => {
                let row = trade.trade();
                let local = self
                    .orders
                    .values_mut()
                    .find(|order| {
                        order.insert.trading_day() == row.trading_day
                            && order.insert.local().order_ref == row.order_ref
                    })
                    .context("Unattributed CTP trade")?;
                ensure!(
                    !local.insert_rejected,
                    "CTP trade conflicts with previous rejection"
                );
                if local.venue.is_some() {
                    local.fill(&self.emitter, &self.profile, at, trade)?;
                    local.publish_cancel(&self.emitter)?;
                } else {
                    ensure!(
                        local.held.len() < 256,
                        "CTP pending trade capacity exceeded"
                    );
                    local.held.push((at, trade));
                }
            }
        }
        Ok(())
    }
}

impl NativeOrder {
    fn reject(&mut self, emitter: &ExecutionEventEmitter, reason: &str, at: UnixNanos) {
        if !self.insert_rejected {
            self.insert_rejected = true;
            emitter.emit_order_rejected(&self.order, reason, at, false);
        }
    }

    fn published_quantity(&self) -> i64 {
        self.trades
            .values()
            .map(|trade| i64::from(trade.trade().quantity))
            .sum()
    }

    fn publish_cancel(&mut self, emitter: &ExecutionEventEmitter) -> Result<()> {
        if let Some((traded, at)) = self.canceled {
            let published = self.published_quantity();
            ensure!(
                published <= i64::from(traded),
                "CTP cancel cumulative quantity regresses delivered trades"
            );
            if published == i64::from(traded) && !self.cancel_published {
                self.cancel_published = true;
                emitter.emit_order_canceled(
                    &self.order,
                    self.venue.as_ref().map(|(id, _)| *id),
                    at,
                );
            }
        }
        Ok(())
    }

    fn fill(
        &mut self,
        emitter: &ExecutionEventEmitter,
        profile: &ExecutionFixture,
        received: UnixNanos,
        trade: Arc<InvestorRow<TradeSnapshot>>,
    ) -> Result<()> {
        let row = trade.trade();
        let (venue, _) = self.venue.as_ref().context("Missing CTP venue identity")?;
        let instrument = super::reconciliation::instrument_id(&row.instrument, &row.exchange)?;
        ensure!(
            instrument == self.intent.instrument_id
                && row.speculative
                && row.offset == Some(self.intent.offset)
                && row.side.map(super::reconciliation::nautilus_side) == Some(self.intent.side)
                && row.quantity > 0
                && order_id(instrument, &row.trading_day, &row.system_id)? == *venue,
            "CTP trade facts conflict with the associated order"
        );
        ensure!(
            !row.trade_id.is_empty()
                && row
                    .trade_id
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && byte != b':'),
            "Invalid CTP TradeID"
        );
        let trade_id =
            TradeId::new_checked(format!("{instrument}:{}:{}", row.trading_day, row.trade_id))?;
        if let Some(prior) = self.trades.get(&trade_id) {
            ensure!(
                prior.as_ref() == trade.as_ref(),
                "Conflicting CTP trade duplicate"
            );
            return Ok(());
        }
        let total = self.published_quantity() + i64::from(row.quantity);
        ensure!(
            total <= i64::from(self.intent.quantity)
                && self
                    .canceled
                    .is_none_or(|(traded, _)| total <= i64::from(traded)),
            "CTP trade exceeds confirmed order quantity"
        );
        let price = checked_price(row.price, &self.instrument)?;
        match self.intent.side {
            OrderSide::Buy => ensure!(price <= self.intent.limit_price, "CTP buy exceeds limit"),
            OrderSide::Sell => ensure!(price >= self.intent.limit_price, "CTP sell below limit"),
        }
        let at = event_time(&row.date, &row.time)?;
        ensure!(
            at <= received,
            "CTP trade timestamp exceeds observation time"
        );
        let fee = *profile
            .fees
            .get(&(*venue, trade_id))
            .context("CTP trade commission is unknown")?;
        ensure!(
            fee.currency == Currency::CNY() && fee.as_decimal() >= Decimal::ZERO,
            "Invalid fixture commission fact"
        );
        emitter.emit_order_filled(
            &self.order,
            *venue,
            None,
            trade_id,
            Quantity::from(row.quantity as u64),
            price,
            Currency::CNY(),
            Some(fee),
            LiquiditySide::NoLiquiditySide,
            at,
        );
        self.trades.insert(trade_id, trade);
        Ok(())
    }
}
