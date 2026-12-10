//! Targeted queries for orders with a confirmed venue identity.

use anyhow::{Context, Result, ensure};
use nautilus_common::{
    clients::ExecutionClient,
    messages::{
        ExecutionReport,
        execution::{GenerateOrderStatusReport, QueryOrder},
    },
};
use nautilus_model::{
    identifiers::{AccountId, ClientOrderId, VenueOrderId},
    instruments::{Instrument, InstrumentAny},
    orders::Order,
    reports::OrderStatusReport,
};

use super::{
    CtpExecutionClient, Ordering, WorkerRequest, get_atomic_clock_realtime, oneshot, reconciliation,
};
use crate::ctp_api::OrderSnapshot;

pub(super) struct OrderQuery {
    rows: oneshot::Receiver<Result<Vec<OrderSnapshot>>>,
    instrument: InstrumentAny,
    client_order_id: Option<ClientOrderId>,
    venue_order_id: VenueOrderId,
    account_id: AccountId,
    generation: u64,
    current_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    health: crate::ctp_api::TraderHealth,
    fixture_active: bool,
}

impl OrderQuery {
    pub(super) async fn collect(self) -> Result<Option<OrderStatusReport>> {
        let rows = self
            .rows
            .await
            .context("CTP Trader stopped during order query")??;
        ensure!(
            self.current_generation.load(Ordering::Acquire) == self.generation
                && (self.health.is_current()
                    || (self.fixture_active && self.health.is_transport_valid())),
            "CTP order query evidence changed during collection"
        );
        let mut report = None;
        let instrument_id = self.instrument.id();
        let observed = get_atomic_clock_realtime().get_time_ns();
        for row in rows {
            if row.system_id.is_empty()
                || reconciliation::order_id(instrument_id, &row.trading_day, &row.system_id)?
                    != self.venue_order_id
            {
                continue;
            }
            ensure!(
                report.is_none(),
                "CTP query returned duplicate order identity"
            );
            let mut matched =
                reconciliation::order_report(&row, self.account_id, observed, &self.instrument)?;
            matched.client_order_id = self.client_order_id;
            report = Some(matched);
        }
        Ok(report)
    }
}

impl CtpExecutionClient {
    pub(super) fn order_query(&self, command: &GenerateOrderStatusReport) -> Result<OrderQuery> {
        ensure!(
            command.params.is_none(),
            "Unsupported CTP order query parameters"
        );
        let instrument_id = command
            .instrument_id
            .context("CTP order query requires an instrument")?;
        ensure!(
            self.handles_order_venue(instrument_id.venue),
            "CTP order query route mismatch"
        );
        let cache = self
            .cache
            .try_borrow()
            .context("Nautilus execution cache is unavailable")?;
        let instrument = reconciliation::contract(&cache, instrument_id)?.clone();
        let venue_order_id = if let Some(client_order_id) = command.client_order_id {
            let order = cache
                .order(&client_order_id)
                .context("CTP order query requires a known Core order")?;
            ensure!(
                order.instrument_id() == instrument_id
                    && order.account_id() == Some(self.config.account_id)
                    && cache.client_id(&client_order_id) == Some(&self.client_id),
                "CTP order query identity does not match Core ownership"
            );
            let venue = order
                .venue_order_id()
                .context("CTP order query requires a confirmed venue order ID")?;
            ensure!(
                command.venue_order_id.is_none_or(|id| id == venue)
                    && cache.client_order_id(&venue) == Some(&client_order_id),
                "CTP order query venue identity mismatch"
            );
            venue
        } else {
            command
                .venue_order_id
                .context("CTP order query requires a venue order ID")?
        };
        let selector = venue_order_id.as_str();
        let (key, system_id) = selector
            .rsplit_once(':')
            .context("Invalid CTP venue order ID")?;
        let (contract, day) = key.rsplit_once(':').context("Invalid CTP venue order ID")?;
        ensure!(
            contract == instrument_id.to_string()
                && reconciliation::order_id(instrument_id, day, system_id)? == venue_order_id,
            "CTP order query venue identity has the wrong instrument or format"
        );
        let generation = self.generation.load(Ordering::Acquire);
        let fixture_active = self.fixture_execution_active(generation);
        let health = self
            .health
            .lock()
            .ok()
            .and_then(|health| health.clone())
            .filter(|health| {
                generation != 0
                    && (health.is_current() || (fixture_active && health.is_transport_valid()))
            })
            .context("CTP order query requires a current session")?;
        let (response, rows) = oneshot::channel();
        self.worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryOrders {
                generation,
                instrument: instrument_id,
                trading_day: day.to_owned(),
                response,
            })?;
        Ok(OrderQuery {
            rows,
            instrument,
            client_order_id: command.client_order_id,
            venue_order_id,
            account_id: self.config.account_id,
            generation,
            current_generation: self.generation.clone(),
            health,
            fixture_active,
        })
    }

    pub(super) fn request_order_status(&self, command: QueryOrder) -> Result<()> {
        ensure!(
            command.trader_id == self.trader_id
                && command.client_id.is_none_or(|id| id == self.client_id),
            "CTP order query trader or client mismatch"
        );
        {
            let cache = self
                .cache
                .try_borrow()
                .context("Nautilus execution cache is unavailable")?;
            let order = cache
                .order(&command.client_order_id)
                .context("CTP order query requires a known Core order")?;
            ensure!(
                order.strategy_id() == command.strategy_id,
                "CTP order query strategy mismatch"
            );
        }
        let query = self.order_query(&GenerateOrderStatusReport::new(
            command.command_id,
            command.ts_init,
            Some(command.instrument_id),
            Some(command.client_order_id),
            command.venue_order_id,
            command.params,
            command.correlation_id,
        ))?;
        let emitter = self.emitter.clone();
        self.tasks.spawn(async move {
            let result = async {
                let report = query
                    .collect()
                    .await?
                    .context("CTP query did not find the order")?;
                emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))
            }
            .await;
            if let Err(error) = result {
                log::warn!("CTP order query {} failed: {error:#}", command.command_id);
            }
        })?;
        Ok(())
    }
}
