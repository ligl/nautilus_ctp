//! Standard report route for orders not owned by the native submission path.
//! The public client cannot submit; Core remains the only order state owner.
//! The shared handoff contains definitions and proven Core attribution, never
//! a copy of Order/Position state, a recovery baseline, or a Core apply ACK.

use std::{collections::HashMap, sync::Mutex};

use anyhow::{Context, Result, ensure};
use nautilus_common::{cache::Cache, messages::ExecutionReport};
use nautilus_core::UnixNanos;
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{
    enums::OrderStatus,
    identifiers::{AccountId, InstrumentId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::{ExecutionMassStatus, OrderStatusReport},
};
use tokio::sync::Notify;

use crate::{common::enums::{CtpExchange, ctp_venue, split_future_id},
    ctp_api::{InvestorRow, OrderSnapshot, TraderPrivateEvent}};
use super::reconciliation;

#[derive(Default)]
pub(super) struct ReportRoutes {
    active: Mutex<Option<ActiveRoutes>>,
    activation: Notify,
}

struct ActiveRoutes {
    generation: u64,
    definitions: HashMap<(CtpExchange, String), InstrumentAny>,
    owners: HashMap<VenueOrderId, OrderContext>,
}

impl ReportRoutes {
    /// Called when a valid startup report has been composed, not after Core
    /// reconciliation. The worker may enqueue reports; Core applies them
    /// using its normal startup/runner ordering. No command gate opens here.
    pub(super) fn activate(&self, generation: u64, cache: &Cache, mass: &ExecutionMassStatus) -> Result<()> {
        let mut routes = ActiveRoutes { generation, definitions: HashMap::new(), owners: HashMap::new() };
        for definition in cache.instruments(&ctp_venue(), None) {
            if matches!(definition, InstrumentAny::FuturesContract(_)) {
                routes.insert_definition(reconciliation::contract(cache, definition.id())?.clone())?;
            }
        }
        for report in mass.order_reports().values() {
            if !matches!(report.order_status, OrderStatus::Accepted | OrderStatus::PartiallyFilled) { continue; }
            if let Some(id) = report.client_order_id {
                let order = cache.order(&id).context("Missing confirmed Core order for private report route")?;
                let context = OrderContext::from(&*order);
                reconciliation::check_report_terms(&context, report)?;
                routes.register(report.venue_order_id, context)?;
            }
        }
        let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        ensure!(active.is_none(), "CTP private report route already activated");
        *active = Some(routes);
        drop(active);
        self.activation.notify_one();
        Ok(())
    }

    pub(super) fn is_active(&self, generation: u64) -> bool {
        self.active.lock().is_ok_and(|active| active.as_ref().is_some_and(|routes| routes.generation == generation))
    }

    pub(super) async fn wait_activation(&self) {
        self.activation.notified().await;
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

    fn project_order(&self, generation: u64, day: &str, account: AccountId,
        at: UnixNanos, observation: &InvestorRow<OrderSnapshot>) -> Result<OrderStatusReport> {
        let row = observation.order();
        ensure!(row.trading_day == day, "CTP private order outside current login trading day");
        let exchange = *row.exchange.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        ensure!(observation.raw_system_id().is_some_and(|raw| !row.system_id.is_empty() && raw.trim() == row.system_id),
            "CTP private order has no proven venue identity");
        // A status-only economic update cannot supply the original fee or
        // missing execution facts. The public path is intentionally limited
        // to non-economic order updates until the fill route is proven.
        ensure!(row.traded == 0, "CTP private order has executions requiring authoritative fill routing");
        let active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
        let routes = active.as_ref().filter(|routes| routes.generation == generation)
            .context("CTP private order outside active report route")?;
        let definition = routes.definitions.get(&(exchange, row.instrument.clone()))
            .context("Missing definition for CTP private order")?;
        let mut report = reconciliation::order_report(row, account, at, definition)?;
        if let Some(context) = routes.owners.get(&report.venue_order_id) {
            reconciliation::check_report_terms(context, &report)?;
            report.client_order_id = Some(context.identity.client_order_id);
        }
        // Unbound public orders take the normal external report route.
        // This client has no local send path; initial mass composition
        // rejects ambiguous unresolved local identities before activation.
        Ok(report)
    }

    pub(super) fn deliver(&self, generation: u64, day: &str,
        emitter: &ExecutionEventEmitter, event: TraderPrivateEvent) -> Result<()> {
        let (at, observation) = match event {
            TraderPrivateEvent::Order(at, observation) => (at, observation),
            TraderPrivateEvent::Trade(..) => anyhow::bail!("CTP private trade requires authoritative fee/ownership routing; reconciliation required"),
            TraderPrivateEvent::Command(..) => anyhow::bail!("Unexpected CTP private command reply on public read-only route"),
        };
        let report = self.project_order(generation, day, emitter.account_id(), at, &observation)?;
        let venue = report.venue_order_id;
        let terminal = report.order_status == OrderStatus::Canceled;
        emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
        // After the terminal observation there is no command obligation on
        // this read-only path. Core's venue index still owns later reports.
        // Publication is not a durable Core apply acknowledgment.
        if terminal {
            let mut active = self.active.lock().map_err(|_| anyhow::anyhow!("CTP report route handoff unavailable"))?;
            if let Some(routes) = active.as_mut().filter(|routes| routes.generation == generation) {
                routes.owners.remove(&venue);
            }
        }
        Ok(())
    }
}

impl ActiveRoutes {
    fn insert_definition(&mut self, definition: InstrumentAny) -> Result<()> {
        let InstrumentAny::FuturesContract(future) = &definition else { return Ok(()); };
        if future.id.venue != ctp_venue() { return Ok(()); }
        crate::provider::validate_definition(future.id, future)?;
        let key = (split_future_id(&future.id)?.1, definition.raw_symbol().to_string());
        ensure!(self.definitions.get(&key).is_none_or(|prior| prior.id() == definition.id()),
            "Ambiguous CTP private report native instrument");
        self.definitions.insert(key, definition);
        Ok(())
    }

    fn register(&mut self, venue: VenueOrderId, context: OrderContext) -> Result<()> {
        ensure!(self.owners.get(&venue).is_none_or(|prior| *prior == context)
            && self.owners.iter().all(|(id, prior)| *id == venue
                || prior.identity.client_order_id != context.identity.client_order_id),
            "Conflicting CTP Core external order attribution");
        self.owners.insert(venue, context);
        Ok(())
    }
}
