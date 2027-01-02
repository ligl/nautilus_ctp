//! Native execution delivery routes shared by the client and Trader worker.
//! Core remains the only logical order and position owner. Local and report
//! routes distinguish delivery paths, not ownership of logical orders.
//! The shared handoff retains definitions, proven Core attribution and native
//! witnesses, not a second order/position state or Core apply acknowledgement.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}},
};

use anyhow::{Context, Result, ensure};
use nautilus_common::cache::Cache;
use nautilus_core::UnixNanos;
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{
    identifiers::VenueOrderId,
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::ExecutionMassStatus,
};
use tokio::sync::Notify;

use crate::{
    common::enums::ctp_venue,
    ctp_api::{InvestorRow, OrderSnapshot, OrderState, TradeSnapshot, TraderSessionEvidence, TraderSession},
};
use super::{commands::{CancelCorrelation, CancelIntent, CommandAttempts, CommandKind}, native_facts, reports};

mod delivery;
mod query;
mod witnesses;
#[cfg(test)]
mod tests;

pub(super) use delivery::{PrivateDelivery, RecoveredOrder};
pub(super) use witnesses::{OrderRoute, TradeCoverage};
use witnesses::{
    ActiveExecutionRoutes, TradeWitness, MAX_REPORT_ORDER_WITNESSES, MAX_TRADE_WITNESSES,
};

#[derive(Default)]
pub(super) struct ExecutionRoutes {
    active: Mutex<Option<ActiveExecutionRoutes>>,
    activation: Notify,
}

/// Generation and native evidence that must remain current at route installation.
pub(super) struct RouteActivation<'a> {
    pub generation: u64,
    pub current: &'a AtomicU64,
    pub evidence: &'a TraderSessionEvidence,
}

/// Timestamp and native row arrive together in a private trade callback.
/// Borrow both without allocating or cloning the native observation.
#[derive(Clone, Copy)]
pub(super) struct ReceivedTrade<'a> {
    pub received: UnixNanos,
    pub native: &'a Arc<InvestorRow<TradeSnapshot>>,
}

impl ExecutionRoutes {
    /// Called when a valid startup report has been composed, not after Core
    /// reconciliation. The worker may enqueue reports; Core applies them
    /// using its normal startup/runner ordering. No command gate opens here.
    pub(super) fn activate(&self, activation: RouteActivation<'_>,
        cache: &Cache, mass: &ExecutionMassStatus,
        native_orders: &[InvestorRow<OrderSnapshot>], native_trades: &[InvestorRow<TradeSnapshot>],
        public_report_scope: bool) -> Result<()> {
        let RouteActivation { generation, current, evidence: session_evidence } = activation;
        // A restarted submission has no worker-local selector. Keep the
        // query identity restriction for the account-wide private stream too.
        let unresolved_instruments = cache.orders_refs(None, None, None, None, None).iter()
            .filter(|order| reports::blocks_external_order(cache, order, mass.account_id))
            .map(|order| order.instrument_id()).collect();
        let mut routes = ActiveExecutionRoutes { generation, account: mass.account_id, public_report_scope,
            unresolved_instruments, definitions: HashMap::new(), core_attributions: HashMap::new(), submitted_locally: HashSet::new(),
            native_orders: HashMap::new(), report_order_count: 0, held: HashMap::new(), held_count: 0, trades: HashMap::new(), fault: None };
        // Preallocate existing bounded witness budgets during activation,
        // outside private delivery. The isolated route also binds local orders.
        let local_capacity = if public_report_scope { 0 } else { super::orders::MAX_LOCAL_ORDER_WITNESSES };
        routes.native_orders.try_reserve(MAX_REPORT_ORDER_WITNESSES + local_capacity)?;
        routes.trades.try_reserve(MAX_TRADE_WITNESSES)?;
        for definition in cache.instruments(&ctp_venue(), None) {
            if matches!(definition, InstrumentAny::FuturesContract(_)) {
                routes.insert_definition(native_facts::contract(cache, definition.id())?.clone())?;
            }
        }
        for report in mass.order_reports().values() {
            // All restored identities are standard report-owned, including
            // previously submitted local orders. This is not send admission.
            if let Some(id) = report.client_order_id {
                let order = cache.order(&id).context("Missing confirmed Core order for private report route")?;
                let context = OrderContext::from(&*order);
                reports::check_report_terms(&context, report)?;
                routes.register(report.venue_order_id, context)?;
                if !order.init_event().reconciliation {
                    routes.submitted_locally.insert(report.venue_order_id);
                }
            }
        }
        let reports = mass.order_reports();
        for native in native_orders {
            let row = native.order();
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let definition = routes.definition(exchange, &row.instrument)
                .context("Missing definition for report-owned order")?;
            let venue = native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?;
            let report = reports.get(&venue).context("Missing report-owned native order")?;
            routes.check_order_witness(venue, native)?;
            routes.retain_report_order(venue, Arc::new(native.clone()),
                (row.state == Some(OrderState::Canceled)).then_some((row.traded, report.ts_last)));
        }
        let fills: HashMap<_, _> = mass.fill_reports().into_values().flatten().map(|report| (report.trade_id, report)).collect();
        // A startup trade is covered by the common report, not by a
        // synthetic typed submit lifecycle for a previous generation.
        for native in native_trades {
            let row = native.trade();
            let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
            let definition = routes.definition(exchange, &row.instrument)
                .context("Missing definition for covered private trade")?;
            let trade = native_facts::trade_id(definition.id(), &row.trading_day, &row.trade_id)?;
            let report = fills.get(&trade).context("Missing covered private fill report")?;
            ensure!(report.venue_order_id == native_facts::order_id(definition.id(), &row.trading_day, &row.system_id)?,
                "CTP covered trade identity conflict");
            let order = routes.native_orders.get_mut(&report.venue_order_id)
                .context("CTP covered report trade has no native order witness")?;
            order.latest_fill_at = order.latest_fill_at.max(Some(report.ts_event));
            ensure!(routes.trades.len() < MAX_TRADE_WITNESSES
                && routes.trades.insert(trade, TradeWitness { native: Arc::new(native.clone()), venue: report.venue_order_id,
                    commission: Some(report.commission), coverage: TradeCoverage::Startup }).is_none(),
                "CTP covered private trade witness capacity or identity conflict");
        }
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        // Serialize route installation with the worker's loss decision:
        // the worker clears the generation before checking is_active.
        // Either it observes our installed route and ends the worker, or
        // we observe the expired generation here and never install it.
        ensure!(generation != 0 && current.load(Ordering::Acquire) == generation && session_evidence.initial_evidence_unchanged(),
            "CTP report route activation belongs to expired or changed native evidence");
        ensure!(active.is_none(), "CTP private report route already activated");
        *active = Some(routes);
        drop(active);
        self.activation.notify_one();
        Ok(())
    }

    /// Native allocation may fail before any command was admitted. Preserve
    /// the standard private route without enabling typed delivery.
    pub(super) fn disable_native_dispatch(&self, generation: u64) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation && routes.fault.is_none())
            .context("CTP report route unavailable for native admission")?;
        routes.public_report_scope = true;
        Ok(())
    }

    pub(super) fn is_active(&self, generation: u64) -> bool {
        self.active.lock().is_ok_and(|active| active.as_ref().is_some_and(|routes| routes.generation == generation))
    }

    pub(super) async fn wait_change(&self) {
        self.activation.notified().await;
    }

    /// register_external_order has no Result return. An attribution conflict
    /// must still fail the live route instead of falling back to venue-only
    /// reports against a potentially conflicting Core identity.
    pub(super) fn record_fault(&self, generation: u64, reason: String) {
        if let Ok(mut active) = self.active.lock()
            && let Some(routes) = active.as_mut().filter(|routes| routes.generation == generation)
            && routes.fault.is_none()
        {
            routes.fault = Some(reason);
        }
        self.activation.notify_one();
    }

    pub(super) fn healthy_active(&self, generation: u64) -> Result<bool> {
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let Some(routes) = active.as_ref().filter(|routes| routes.generation == generation) else {
            return Ok(false);
        };
        if let Some(reason) = &routes.fault {
            anyhow::bail!("CTP private report route invalidated: {reason}");
        }
        Ok(true)
    }

    pub(super) fn ensure_healthy(&self, generation: u64) -> Result<()> {
        self.healthy_active(generation).map(|_| ())
    }

    /// An explicit definition handoff from Core. If a definition is not
    /// known at activation or through later handoff, private projection
    /// fails explicitly rather than guessing the native symbol mapping.
    pub(super) fn on_instrument(&self, generation: u64, definition: InstrumentAny) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        if let Some(routes) = active.as_mut().filter(|routes| routes.generation == generation) {
            routes.insert_definition(definition)?;
        }
        Ok(())
    }

    pub(super) fn register(&self, generation: u64, venue: VenueOrderId,
        context: OrderContext, definition: InstrumentAny) -> Result<()> {
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_mut().filter(|routes| routes.generation == generation)
            .context("CTP external order registration outside active report route")?;
        ensure!(definition.id() == context.identity.instrument_id, "CTP external order definition mismatch");
        routes.insert_definition(definition)?;
        routes.register(venue, context)
    }

    /// The original scoped native row is the only cancel selector. A Core
    /// venue ID is not a substitute for the raw padded OrderSysID.
    pub(super) fn cancel(&self, generation: u64, day: &str, session: &mut TraderSession,
        emitter: &ExecutionEventEmitter, cmd: CancelIntent, attempts: &mut CommandAttempts) -> Result<()> {
        let result = (|| -> Result<i32> {
            let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
            let routes = active.as_ref().filter(|routes| routes.generation == generation)
                .context("CTP report-owned cancel outside active route")?;
            ensure!(routes.fault.is_none(), "CTP report route invalidated");
            let venue = cmd.venue_order_id.context("Missing confirmed Core venue order identity")?;
            let native = routes.cancel_target(day, &cmd, attempts)?;
            ensure!(attempts.report_capacity(), "CTP report cancel correlation capacity exhausted");
            session.dispatch_cancel(native, cmd.instrument_id, &native.instrument, |attempt| {
                attempts.register(attempt, CommandKind::ReportCancel(CancelCorrelation::new(&cmd, venue)), false);
            })
        })();
        match result {
            Ok(0) => Ok(()),
            Ok(code) => {
                log::warn!("CTP report-owned cancel {} unresolved: native result {code}", cmd.command_id);
                Ok(())
            }
            Err(error) => super::commands::deny_cancel_intent(emitter, &cmd, &error.to_string()),
        }
    }
}
