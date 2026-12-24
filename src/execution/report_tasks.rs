//! Host preparation and finalization of native report queries.
//! The Core cache is borrowed only at preparation and completion, never
//! across asynchronous collection on the serialized native worker.

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::{
    clients::{ExecutionClient, ExecutionReportTask},
    messages::execution::{
        GenerateFillReports, GenerateOrderStatusReport, GenerateOrderStatusReports,
        GeneratePositionStatusReports,
    },
};
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_model::{
    identifiers::InstrumentId,
    instruments::Instrument,
    orders::Order,
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
};
use std::sync::{Arc, atomic::Ordering};
use tokio::sync::oneshot;

use super::{CtpExecutionClient, native_facts, reports, worker::WorkerRequest};
use crate::ctp_api::{ReportBatch, ReportQuery, ReportRows};

impl CtpExecutionClient {
    /// Core provides the logical identity; only the serialized native owner
    /// can supply a pending local selector. No persistent identity sidecar.
    pub(super) fn pending_query_context(
        &self,
        cmd: &GenerateOrderStatusReport,
    ) -> Result<
        Option<(
            nautilus_live::execution::context::OrderContext,
            nautilus_model::instruments::InstrumentAny,
        )>,
    > {
        let Some(id) = cmd.client_order_id else {
            return Ok(None);
        };
        let cache = self
            .cache
            .try_borrow()
            .context("Nautilus execution cache is unavailable")?;
        let order = cache.order(&id).context("Missing CTP Core order")?;
        if order.venue_order_id().is_some() || cmd.venue_order_id.is_some() {
            return Ok(None);
        }
        ensure!(
            cache.client_id(&id) == Some(&self.client_id)
                && order.trader_id() == self.trader_id
                && order.account_id().is_none_or(|id| id == self.account_id())
                && cmd
                    .instrument_id
                    .is_none_or(|id| id == order.instrument_id())
                && cache.venue_order_id(&id).is_none(),
            "CTP pending query identity or route mismatch"
        );
        ensure!(
            self.native_send_enabled(),
            "CTP pending identity unavailable without a native submit owner"
        );
        Ok(Some((
            nautilus_live::execution::context::OrderContext::from(&*order),
            native_facts::contract(&cache, order.instrument_id())?.clone(),
        )))
    }

    fn prepare_pending_query_task(
        &self,
        context: nautilus_live::execution::context::OrderContext,
        definition: nautilus_model::instruments::InstrumentAny,
        command_id: nautilus_core::UUID4,
    ) -> Result<ExecutionReportTask<Option<OrderStatusReport>>> {
        let epoch = self.generation.load(Ordering::Acquire);
        let session_evidence = self
            .session_evidence
            .lock()
            .map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))?
            .clone()
            .context("CTP Trader is not connected")?;
        ensure!(
            epoch != 0
                && self.generation.load(Ordering::Acquire) == epoch
                && session_evidence.is_transport_valid(),
            "CTP pending query requires current session"
        );
        self.execution_routes.ensure_healthy(epoch)?;
        let revision = session_evidence.activity_revision();
        let requests = self
            .worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .clone();
        let generation = Arc::clone(&self.generation);
        let routes = Arc::clone(&self.execution_routes);
        let cache = self.cache.clone();
        let client = self.client_id;
        let account = self.account_id();
        Ok(ExecutionReportTask::new(
            async move {
                let (response, receiver) = oneshot::channel();
                requests.try_send(WorkerRequest::QueryPending {
                    generation: epoch,
                    context,
                    definition,
                    response: Some(response),
                    command_id,
                })?;
                receiver
                    .await
                    .context("CTP Trader stopped during pending query")?
            },
            move |report| {
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP pending query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                let cache = cache
                    .try_borrow()
                    .context("Nautilus execution cache is unavailable")?;
                let id = context.identity.client_order_id;
                let order = cache.order(&id).context("Missing CTP pending Core order")?;
                ensure!(
                    nautilus_live::execution::context::OrderContext::from(&*order) == context
                        && cache.client_id(&id) == Some(&client)
                        && order.account_id().is_none_or(|id| id == account)
                        && cache
                            .venue_order_id(&id)
                            .is_none_or(|venue| *venue == report.venue_order_id)
                        && cache
                            .client_order_id(&report.venue_order_id)
                            .is_none_or(|owner| *owner == id)
                        && report.client_order_id == Some(id),
                    "CTP pending report Core identity changed"
                );
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP pending query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                Ok(Some(report))
            },
        ))
    }

    // Standard task: capture routing on Core, collect on the existing worker,
    // then revalidate the current Core association on the Core thread.
    pub(super) fn prepare_order_report_task(
        &self,
        cmd: &GenerateOrderStatusReport,
    ) -> Result<ExecutionReportTask<Option<OrderStatusReport>>> {
        ensure!(
            cmd.params.is_none(),
            "Unsupported CTP order query parameters"
        );
        if let Some((context, definition)) = self.pending_query_context(cmd)? {
            return self.prepare_pending_query_task(context, definition, cmd.command_id);
        }
        let (instrument, venue, day, raw_symbol) = {
            let cache = self
                .cache
                .try_borrow()
                .context("Nautilus execution cache is unavailable")?;
            let (instrument, venue, day) =
                reports::resolve_query_identity(&cache, self.client_id, self.account_id(), cmd)?;
            let raw = native_facts::contract(&cache, instrument)?
                .raw_symbol()
                .to_string();
            (instrument, venue, day, raw)
        };
        let epoch = self.generation.load(Ordering::Acquire);
        let session_evidence = self
            .session_evidence
            .lock()
            .map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))?
            .clone()
            .context("CTP Trader is not connected")?;
        ensure!(
            epoch != 0
                && self.generation.load(Ordering::Acquire) == epoch
                && session_evidence.is_transport_valid(),
            "CTP order query requires a current session"
        );
        self.execution_routes.ensure_healthy(epoch)?;
        let revision = session_evidence.activity_revision();
        let requests = self
            .worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .clone();
        let generation = Arc::clone(&self.generation);
        let routes = Arc::clone(&self.execution_routes);
        let cache = self.cache.clone();
        let client = self.client_id;
        let account = self.account_id();
        let cmd = cmd.clone();
        Ok(ExecutionReportTask::new(
            async move {
                let (sender, receiver) = oneshot::channel();
                requests.try_send(WorkerRequest::QueryOrders {
                    generation: epoch,
                    instrument,
                    raw_symbol,
                    trading_day: day,
                    venue,
                    response: sender,
                })?;
                receiver
                    .await
                    .context("CTP Trader stopped during order query")?
            },
            move |rows| {
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP order query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                let cache = cache
                    .try_borrow()
                    .context("Nautilus execution cache is unavailable")?;
                let report = reports::targeted_order_report(
                    reports::ReportContext {
                        cache: &cache,
                        client,
                        account,
                    },
                    &cmd,
                    instrument,
                    venue,
                    &rows.value,
                    &rows.cancellations,
                )?;
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP order query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                Ok(Some(report))
            },
        ))
    }

    /// Independent scoped reports use the standard worker/continuation boundary.
    pub(super) fn prepare_report_task<T: 'static>(
        &self,
        query: ReportQuery,
        project: impl FnOnce(
            ReportBatch,
            &nautilus_common::cache::Cache,
            &reports::CancelTimes,
        ) -> Result<T>
        + 'static,
    ) -> Result<ExecutionReportTask<T>> {
        self.prepare_report_task_for_generation(
            self.generation.load(Ordering::Acquire),
            query,
            false,
            project,
        )
    }

    fn prepare_report_task_for_generation<T: 'static>(
        &self,
        epoch: u64,
        query: ReportQuery,
        include_cancellations: bool,
        project: impl FnOnce(
            ReportBatch,
            &nautilus_common::cache::Cache,
            &reports::CancelTimes,
        ) -> Result<T>
        + 'static,
    ) -> Result<ExecutionReportTask<T>> {
        ensure!(
            epoch != 0 && self.generation.load(Ordering::Acquire) == epoch,
            "CTP report query belongs to an expired session"
        );
        let session_evidence = self
            .session_evidence
            .lock()
            .map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))?
            .clone()
            .context("CTP Trader is not connected")?;
        ensure!(
            self.generation.load(Ordering::Acquire) == epoch
                && session_evidence.is_transport_valid(),
            "CTP report query requires a current session"
        );
        self.execution_routes.ensure_healthy(epoch)?;
        let revision = session_evidence.activity_revision();
        let requests = self
            .worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .clone();
        let generation = Arc::clone(&self.generation);
        let routes = Arc::clone(&self.execution_routes);
        let cache = self.cache.clone();
        Ok(ExecutionReportTask::new(
            async move {
                let (response, receiver) = oneshot::channel();
                requests.try_send(WorkerRequest::Report {
                    generation: epoch,
                    query,
                    include_cancellations,
                    response,
                })?;
                receiver
                    .await
                    .context("CTP Trader stopped during independent report query")?
            },
            move |batch| {
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP independent report query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                let cache = cache
                    .try_borrow()
                    .context("Nautilus execution cache is unavailable")?;
                let result = project(batch.value, &cache, &batch.cancellations)?;
                ensure!(
                    generation.load(Ordering::Acquire) == epoch
                        && session_evidence.is_transport_valid()
                        && session_evidence.activity_revision() == revision,
                    "CTP independent report query evidence changed"
                );
                routes.ensure_healthy(epoch)?;
                Ok(result)
            },
        ))
    }

    pub(super) fn prepare_order_reports_task(
        &self,
        cmd: &GenerateOrderStatusReports,
    ) -> Result<ExecutionReportTask<Vec<OrderStatusReport>>> {
        ensure!(
            cmd.start.is_none() && cmd.end.is_none() && cmd.params.is_none(),
            "CTP bulk historical order windows are not covered"
        );
        let scope = if let Some(id) = cmd.instrument_id {
            let cache = self
                .cache
                .try_borrow()
                .context("Nautilus execution cache is unavailable")?;
            Some((
                id,
                native_facts::contract(&cache, id)?.raw_symbol().to_string(),
            ))
        } else {
            None
        };
        let instrument = cmd.instrument_id;
        let open_only = cmd.open_only;
        let account = self.account_id();
        let client = self.client_id;
        let generation = self.generation.load(Ordering::Acquire);
        self.prepare_report_task_for_generation(
            generation,
            ReportQuery::Orders(scope),
            !open_only,
            move |batch, cache, cancellations| {
                let ReportRows::Orders(rows) = batch.rows else {
                    bail!("CTP unexpected order report response");
                };
                reports::independent_order_reports(
                    &rows,
                    &batch.trading_day,
                    batch.observed,
                    reports::ReportContext {
                        cache,
                        client,
                        account,
                    },
                    instrument,
                    open_only,
                    cancellations,
                )
            },
        )
    }

    pub(super) fn prepare_fill_reports_task(
        &self,
        cmd: &GenerateFillReports,
    ) -> Result<ExecutionReportTask<Vec<FillReport>>> {
        ensure!(
            cmd.params.is_none(),
            "Unsupported CTP fill query parameters"
        );
        let window = match (cmd.start, cmd.end) {
            (None, None) => None,
            (Some(start), Some(end)) if start <= end => Some(start..=end),
            _ => bail!("CTP fill query requires an ordered pair of time bounds"),
        };
        let instrument = cmd.instrument_id;
        let venue = cmd.venue_order_id;
        if let Some(id) = instrument {
            let cache = self
                .cache
                .try_borrow()
                .context("Nautilus execution cache is unavailable")?;
            native_facts::contract(&cache, id)?;
        }
        let account = self.account_id();
        let client = self.client_id;
        let routes = Arc::clone(&self.execution_routes);
        let generation = self.generation.load(Ordering::Acquire);
        self.prepare_report_task_for_generation(
            generation,
            ReportQuery::Trades,
            false,
            move |batch, cache, _| {
                let ReportRows::Trades(rows) = batch.rows else {
                    bail!("CTP unexpected fill report response");
                };
                if let Some(range) = &window {
                    // A login day can span several civil dates. Use positive
                    // session evidence instead of assuming a midnight boundary.
                    ensure!(
                        *range.start() >= batch.bound_at && *range.end() <= batch.observed,
                        "CTP fill window outside observed session coverage"
                    );
                }
                reports::independent_fill_reports(
                    &rows,
                    &batch.trading_day,
                    batch.observed,
                    reports::ReportContext {
                        cache,
                        client,
                        account,
                    },
                    batch.rates.as_deref(),
                    Some((&routes, generation)),
                    reports::FillScope::Query {
                        instrument,
                        venue,
                        window,
                    },
                )
            },
        )
    }

    pub(super) fn prepare_position_reports_task(
        &self,
        cmd: &GeneratePositionStatusReports,
    ) -> Result<ExecutionReportTask<Vec<PositionStatusReport>>> {
        ensure!(
            cmd.start.is_none() && cmd.end.is_none() && cmd.params.is_none(),
            "CTP historical position windows are not covered"
        );
        let instrument = cmd.instrument_id;
        if let Some(id) = instrument {
            let cache = self
                .cache
                .try_borrow()
                .context("Nautilus execution cache is unavailable")?;
            native_facts::contract(&cache, id)?;
        }
        let account = self.account_id();
        self.prepare_report_task(ReportQuery::Positions, move |batch, cache, _| {
            let ReportRows::Positions(rows) = batch.rows else {
                bail!("CTP unexpected position report response");
            };
            reports::independent_position_reports(
                &rows,
                &batch.trading_day,
                batch.observed,
                cache,
                account,
                reports::PositionReportScope::Query(instrument),
            )
        })
    }

    pub(super) async fn collect_mass_report_batch(
        &self,
        generation: u64,
        query: ReportQuery,
    ) -> Result<ReportBatch> {
        let task =
            self.prepare_report_task_for_generation(generation, query, false, |batch, _, _| {
                Ok(batch)
            })?;
        task.collection.await;
        (task.finish)()
    }

    /// The host may request another snapshot without reinstalling private
    /// routes. A single activity revision must cover all three native queries.
    pub(super) async fn generate_repeat_mass(
        &self,
        generation: u64,
        instruments: &[InstrumentId],
    ) -> Result<ExecutionMassStatus> {
        let observed_from = get_atomic_clock_realtime().get_time_ns();
        let session_evidence = self
            .session_evidence
            .lock()
            .map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))?
            .clone()
            .context("CTP Trader session evidence unavailable")?;
        ensure!(
            self.execution_routes.is_active(generation),
            "CTP repeat mass requires active report routes"
        );
        let revision = session_evidence.activity_revision();
        let check_snapshot = || -> Result<()> {
            ensure!(
                self.generation.load(Ordering::Acquire) == generation
                    && session_evidence.is_transport_valid()
                    && session_evidence.activity_revision() == revision,
                "CTP Trader session or evidence changed during mass collection"
            );
            self.execution_routes.ensure_healthy(generation)
        };
        check_snapshot()?;
        let mut orders = self
            .collect_mass_report_batch(generation, ReportQuery::Orders(None))
            .await?;
        let mut trades = self
            .collect_mass_report_batch(generation, ReportQuery::Trades)
            .await?;
        let mut positions = self
            .collect_mass_report_batch(generation, ReportQuery::Positions)
            .await?;
        check_snapshot()?;
        let cache = self
            .cache
            .try_borrow()
            .context("Nautilus execution cache is unavailable")?;
        let scope = reports::MassScope::new(&cache, instruments)?;
        let ReportRows::Orders(native_orders) = &mut orders.rows else {
            bail!("CTP unexpected order batch");
        };
        let ReportRows::Trades(native_trades) = &mut trades.rows else {
            bail!("CTP unexpected trade batch");
        };
        let ReportRows::Positions(native_positions) = &mut positions.rows else {
            bail!("CTP unexpected position batch");
        };
        scope.retain_rows(native_orders, native_trades, native_positions);
        let cancellations = self.execution_routes.validate_repeat_snapshot(
            generation,
            native_orders,
            native_trades,
            &scope,
        )?;
        let report = reports::compose_read_only_mass(
            reports::MassBatches {
                orders: &orders,
                trades: &trades,
                positions: &positions,
            },
            reports::ReportContext {
                cache: &cache,
                client: self.client_id,
                account: self.account_id(),
            },
            self.venue(),
            observed_from,
            &cancellations,
            Some((&self.execution_routes, generation)),
            &scope,
        )?;
        check_snapshot()?;
        Ok(report)
    }
}
