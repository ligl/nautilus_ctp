//! Nautilus execution client and Trader session lifecycle.

mod account;
mod commission;
mod orders;
// Transient native order preparation. Public factory remains read-only;
// the isolated SDK fixture exercises the standard command path.
mod commands;
mod inventory;
mod native_facts;
mod report_tasks;
mod reports;
mod routing;
mod worker;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    cache::CacheView,
    clients::{ExecutionClient, ExecutionReportTask},
    live::runner::{get_exec_event_sender, try_get_exec_event_sender, try_get_data_event_sender},
    messages::execution::{
        BatchCancelOrders, BatchModifyOrders, CancelAllOrders, CancelOrder, ModifyOrder, QueryAccount, QueryOrder,
        SubmitOrder, SubmitOrderList, GenerateOrderStatusReport, GenerateOrderStatusReports,
        GenerateFillReports, GeneratePositionStatusReports,
    },
};
use nautilus_core::{Params, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::{execution::emitter::ExecutionEventEmitter, task::TaskGroup};
#[cfg(test)]
use nautilus_model::instruments::Instrument;
use nautilus_model::{
    accounts::AccountAny,
    orders::Order,
    enums::{AccountType, OmsType},
    identifiers::{AccountId, ClientId, ClientOrderId, InstrumentId, StrategyId, TraderId, Venue, VenueOrderId},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance},
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    common::reconnect::FrontStatus,
    config::CtpExecutionClientConfig,
    ctp_api::{NativeFrontSlot, TraderSessionEvidence},
};

#[cfg(test)]
use crate::ctp_api::{ReportBatch, ReportQuery, ReportRows};

use worker::{CancelCommands, CoverageRequest, NativeCommandSeed, TraderWorker, WorkerRequest};

pub(crate) struct CtpExecutionClient {
    client_id: ClientId,
    trader_id: TraderId,
    config: CtpExecutionClientConfig,
    cache: CacheView,
    emitter: ExecutionEventEmitter,
    generation: Arc<AtomicU64>,
    // Never reuse an epoch when a new native handle replaces an old one.
    generation_sequence: Arc<AtomicU64>,
    session_evidence: Arc<Mutex<Option<TraderSessionEvidence>>>,
    execution_routes: Arc<routing::ExecutionRoutes>,
    tasks: TaskGroup,
    native_slot: NativeFrontSlot,
    worker_requests: Option<mpsc::Sender<WorkerRequest>>,
    worker_result: Option<oneshot::Receiver<Result<()>>>,
    // Only the isolated Core/SDK fixture can enable native sends.
    #[cfg(test)]
    native_send_enabled: bool,
    #[cfg(test)]
    fixture_rates: Option<crate::ctp_api::CommissionRateObservations>,

}

impl CtpExecutionClient {
    pub(crate) fn new(
        trader_id: TraderId,
        client_id: ClientId,
        cache: CacheView,
        config: CtpExecutionClientConfig,
    ) -> Result<Self> {
        config.trader.front.single_address()?;
        for identity in [&config.investor_id, &config.native_account_id] {
            ensure!(
                !identity.is_empty() && identity.bytes().all(|b| b.is_ascii_graphic()),
                "Invalid CTP account binding identity"
            );
        }
        ensure!(
            !config.connect_timeout.is_zero(),
            "CTP connect timeout must be positive"
        );
        if let Some(interval) = config.account_refresh_interval {
            ensure!(!interval.is_zero() && std::time::Instant::now().checked_add(interval).is_some(),
                "CTP account refresh interval must be positive and representable");
        }
        ensure!(
            config.account_id.get_issuer() == Venue::from("CTP"),
            "The Nautilus account issuer must be CTP"
        );
        ensure!(!config.exchanges.is_empty(), "CTP execution routes are empty");
        let mut routes = std::collections::HashSet::new();
        ensure!(
            config.exchanges.iter().all(|exchange| routes.insert(*exchange)),
            "Duplicate CTP execution route"
        );
        let mut symbols = std::collections::HashSet::new();
        for instrument in &config.rate_instruments {
            let exchange = crate::common::enums::split_future_id(instrument)?.1;
            ensure!(routes.contains(&exchange), "CTP rate instrument outside configured execution routes");
            ensure!(symbols.insert(*instrument), "Duplicate or ambiguous CTP rate instrument symbol");
        }
        let mut emitter = ExecutionEventEmitter::new(
            get_atomic_clock_realtime(),
            trader_id,
            config.account_id,
            AccountType::Margin,
            Some(Currency::CNY()),
        );
        if let Some(sender) = try_get_exec_event_sender() {
            emitter.set_sender(sender);
        }
        Ok(Self {
            client_id,
            trader_id,
            config,
            cache,
            emitter,
            generation: Arc::new(AtomicU64::new(0)),
            generation_sequence: Arc::new(AtomicU64::new(0)),
            session_evidence: Arc::new(Mutex::new(None)),
            execution_routes: Arc::new(routing::ExecutionRoutes::default()),
            tasks: TaskGroup::new(),
            native_slot: NativeFrontSlot::default(),
            worker_requests: None,
            worker_result: None,
            #[cfg(test)]
            native_send_enabled: false,
            #[cfg(test)]
            fixture_rates: None,
        })
    }

    // Native SDK production mode and account/report readiness never grant
    // permission to submit or cancel. Non-test builds have no mutable switch.
    fn native_send_enabled(&self) -> bool {
        #[cfg(test)]
        { self.native_send_enabled }
        #[cfg(not(test))]
        { false }
    }

    fn enqueue_cancels(&self, commands: CancelCommands) -> Result<()> {
        if commands.is_empty() { return Ok(()); }
        let generation = self.generation.load(Ordering::Acquire);
        let deny = |reason: &str| -> Result<()> {
            commands::attempt_all(commands.iter(), |command| commands::deny_cancel_intent(&self.emitter, &command, reason))
        };
        if !self.native_send_enabled() || generation == 0 || !self.is_connected()
            || !self.execution_routes.is_active(generation) {
            return deny("CTP execution is read-only or unavailable");
        }
        let Some(sender) = &self.worker_requests else {
            return deny("CTP Trader is not connected");
        };
        // Reserve a single bounded channel slot before moving any members.
        // A full/closed queue cannot partially enqueue the cancellation list.
        match sender.try_reserve() {
            Ok(permit) => permit.send(WorkerRequest::Cancel { generation, commands }),
            Err(error) => return deny(&error.to_string()),
        }
        Ok(())
    }

    fn has_initial_execution_evidence(&self) -> bool {
        self.generation.load(Ordering::Acquire) != 0
            && self.session_evidence.lock().is_ok_and(|session_evidence| session_evidence.as_ref().is_some_and(TraderSessionEvidence::initial_evidence_unchanged))
    }

    fn begin_shutdown(&mut self) {
        self.generation.store(0, Ordering::Release);
        self.worker_requests = None;
        self.tasks.begin_shutdown();
    }

    async fn drain(&mut self) -> Result<()> {
        let result: Result<()> = async {
            self.tasks
                .finish_shutdown(Duration::from_secs(3), Duration::from_secs(2))
                .await?;
            // Cancellation during reconnect can transfer native ownership
            // to the release thread. Joining the task is not a release proof.
            // Use the same bounded completion notification as the MD client.
            self.native_slot.wait_idle(Duration::from_secs(2)).await?;
            *self.session_evidence.lock().map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))? = None;
            // TaskGroup joins tasks returning (), not their application Result.
            // Preserve the Trader worker's actual terminal result, including
            // a private callback conflict, after native resource release.
            if let Some(mut outcome) = self.worker_result.take() {
                outcome.try_recv().context("CTP Trader worker did not report its terminal result")??;
            }
            Ok(())
        }.await;
        match &result {
            Ok(()) => log::info!("CTP Trader native shutdown confirmed for {}", self.client_id),
            Err(error) => log::error!("CTP Trader shutdown failed for {}: {error:#}", self.client_id),
        }
        result
    }
}

#[async_trait(?Send)]
impl ExecutionClient for CtpExecutionClient {
    fn is_connected(&self) -> bool {
        self.tasks.is_open()
            && self.worker_requests.as_ref().is_some_and(|requests| !requests.is_closed())
            && self.generation.load(Ordering::Acquire) != 0
            && self
                .session_evidence
                .lock()
                .is_ok_and(|session_evidence| session_evidence.as_ref().is_some_and(TraderSessionEvidence::is_transport_valid))
    }

    fn client_id(&self) -> ClientId {
        self.client_id
    }

    fn account_id(&self) -> AccountId {
        self.config.account_id
    }

    fn venue(&self) -> Venue {
        self.config.account_id.get_issuer()
    }

    fn handles_order_venue(&self, venue: Venue) -> bool {
        // The account issuer identifies the gateway, not a contract exchange.
        venue == crate::common::enums::ctp_venue()
    }

    fn register_external_order(&self, client_order_id: ClientOrderId, venue_order_id: VenueOrderId,
        instrument_id: InstrumentId, strategy_id: StrategyId, _ts_init: UnixNanos) {
        let generation = self.generation.load(Ordering::Acquire);
        if !self.execution_routes.is_active(generation) { return; }
        let result = (|| -> Result<()> {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let order = cache.order(&client_order_id).context("Missing Core external order")?;
            // Runtime Core registers the initialized order and venue index
            // BEFORE applying OrderAccepted. Account/venue fields on the
            // order can still be absent; the exact indexed origin is proof.
            ensure!(order.trader_id() == self.trader_id
                && order.instrument_id() == instrument_id && order.strategy_id() == strategy_id
                && cache.client_order_id(&venue_order_id) == Some(&client_order_id)
                && cache.venue_order_id(&client_order_id) == Some(&venue_order_id)
                && cache.client_id(&client_order_id) == Some(&self.client_id)
                && order.account_id().is_none_or(|id| id == self.account_id())
                && order.venue_order_id().is_none_or(|id| id == venue_order_id),
                "CTP external order registration conflicts with Core identity");
            if order.is_closed() { return Ok(()); }
            let definition = native_facts::contract(&cache, instrument_id)?.clone();
            self.execution_routes.register(generation, venue_order_id,
                nautilus_live::execution::context::OrderContext::from(&*order), definition)
        })();
        if let Err(error) = result {
            // This trait hook has no Result; do not guess ownership on failure.
            log::error!("CTP external order registration failed for {venue_order_id}: {error:#}");
            self.execution_routes.record_fault(generation, format!("{error:#}"));
        }
    }

    fn on_instrument(&mut self, instrument: nautilus_model::instruments::InstrumentAny) {
        let generation = self.generation.load(Ordering::Acquire);
        if let Err(error) = self.execution_routes.on_instrument(generation, instrument) {
            log::error!("CTP private report instrument handoff failed: {error:#}");
            self.execution_routes.record_fault(generation, format!("{error:#}"));
        }
    }

    fn supports_order_status_query(&self, _instrument_id: nautilus_model::identifiers::InstrumentId) -> bool {
        // Confirmed current-day identities can be queried directly, but the
        // engine-wide capability also requires unresolved client-only lookup.
        // Do not enable automatic missing-order resolution prematurely.
        false
    }

    fn provides_bulk_position_coverage(&self, _: nautilus_model::identifiers::InstrumentId) -> bool {
        // Native omission is not yet proven to mean flat for this account/scope.
        // Explicit zero rows are reported; absence is not a flat assertion.
        false
    }

    fn generate_order_status_report_task(&self, cmd: &GenerateOrderStatusReport)
        -> Option<ExecutionReportTask<Option<OrderStatusReport>>> {
        self.prepare_order_report_task(cmd).ok()
    }

    async fn generate_order_status_report(&self, cmd: &GenerateOrderStatusReport)
        -> Result<Option<OrderStatusReport>> {
        let task = self.prepare_order_report_task(cmd)?;
        task.collection.await;
        (task.finish)()
    }

    fn generate_order_status_reports_task(&self, cmd: &GenerateOrderStatusReports)
        -> Option<ExecutionReportTask<Vec<OrderStatusReport>>> {
        self.prepare_order_reports_task(cmd).ok()
    }

    async fn generate_order_status_reports(&self, cmd: &GenerateOrderStatusReports)
        -> Result<Vec<OrderStatusReport>> {
        let task = self.prepare_order_reports_task(cmd)?;
        task.collection.await;
        (task.finish)()
    }

    fn generate_fill_reports_task(&self, cmd: &GenerateFillReports)
        -> Option<ExecutionReportTask<Vec<FillReport>>> {
        self.prepare_fill_reports_task(cmd).ok()
    }

    async fn generate_fill_reports(&self, cmd: GenerateFillReports) -> Result<Vec<FillReport>> {
        let task = self.prepare_fill_reports_task(&cmd)?;
        task.collection.await;
        (task.finish)()
    }

    fn generate_position_status_reports_task(&self, cmd: &GeneratePositionStatusReports)
        -> Option<ExecutionReportTask<Vec<PositionStatusReport>>> {
        self.prepare_position_reports_task(cmd).ok()
    }

    async fn generate_position_status_reports(&self, cmd: &GeneratePositionStatusReports)
        -> Result<Vec<PositionStatusReport>> {
        let task = self.prepare_position_reports_task(cmd)?;
        task.collection.await;
        (task.finish)()
    }

    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }

    fn get_account(&self) -> Option<AccountAny> {
        // Core owns the account. Its existence is not a recovery or freshness
        // certificate; command admission and report coverage are separate.
        self.cache
            .try_borrow()
            .ok()?
            .account_owned(&self.config.account_id)
    }

    fn generate_account_state(
        &self,
        balances: Vec<AccountBalance>,
        margins: Vec<MarginBalance>,
        reported: bool,
        ts_event: UnixNanos,
        info: Option<Params>,
    ) -> Result<()> {
        self.emitter
            .try_emit_account_state(balances, margins, reported, ts_event, info)
    }

    fn requires_authoritative_fills(&self) -> bool {
        true
    }

    // Inferred fills have no native offset or trading day. Never allow a
    // generic maker/taker fallback to invent an economic CTP execution.
    fn calculate_commission(&self, _: &nautilus_model::instruments::InstrumentAny,
        _: nautilus_model::types::Quantity, _: nautilus_model::types::Price,
        _: nautilus_model::enums::LiquiditySide) -> Result<Option<nautilus_model::types::Money>> {
        bail!("CTP inferred fill lacks native offset and commission evidence")
    }

    fn retain_unresolved_submissions(&self) -> bool {
        true
    }

    fn start(&mut self) -> Result<()> {
        self.emitter.set_sender(get_exec_event_sender());
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    fn dispose(&mut self) -> Result<()> {
        self.begin_shutdown();
        Ok(())
    }

    async fn connect(&mut self) -> Result<()> {
        if self.is_connected() { return Ok(()); }
        // A retained sender is not proof of transport/account readiness.
        // The existing worker owns native retry or shutdown; don't create a
        // second handle and don't report a successful repeated connect.
        ensure!(!self.worker_requests.as_ref().is_some_and(|requests| !requests.is_closed()),
            "CTP Trader worker is recovering or shutting down; transport not connected");
        if !self.tasks.is_open() || !self.tasks.is_empty() || self.worker_result.is_some() {
            self.begin_shutdown();
            self.drain().await?;
            self.tasks.start_generation()?;
        }
        self.native_slot.ensure_idle()?;
        // Each native worker gets a new attribution handoff. No old native
        // generation may receive a new registration after shutdown.
        self.execution_routes = Arc::new(routing::ExecutionRoutes::default());
        let epoch = worker::allocate_generation(&self.generation_sequence)?;
        let config = &self.config;
        let (session, account, rates) = worker::open_account(config, &self.native_slot).await?;
        let bootstrap = (|| -> Result<(TraderWorker, FrontStatus)> {
            let session_evidence = session.session_evidence();
            ensure!(
                session_evidence.initial_evidence_unchanged(),
                "CTP Trader account changed during bootstrap"
            );
            *self
                .session_evidence
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))? = Some(session_evidence);
            self.generate_account_state(
                vec![account.balance], vec![account.margin], true, account.received_at, Some(account.info),
            )?;

            // One immutable, account/day-bound rate observation shared by
            // typed delivery, live reports and independent report queries.
            #[cfg(test)]
            let rates = {
                ensure!(rates.is_none() || self.fixture_rates.is_none(), "Conflicting fixture and SDK rate observations");
                self.fixture_rates.clone().map(Arc::new).or(rates)
            };
            let physical = if self.native_send_enabled() {
                let sender = try_get_data_event_sender().context("CTP close data requires the Nautilus data runner")?;
                nautilus_model::data::custom::ensure_custom_data_json_registered::<crate::close::CloseAvailability>()?;
                Some(inventory::PhysicalAvailability::new(self.emitter.account_id(), sender))
            } else {
                None
            };
            let worker = TraderWorker {
                config: config.clone(),
                native_slot: self.native_slot.clone(),
                emitter: self.emitter.clone(),
                generation: Arc::clone(&self.generation),
                generation_sequence: Arc::clone(&self.generation_sequence),
                session_evidence: Arc::clone(&self.session_evidence),
                execution_routes: Arc::clone(&self.execution_routes),
                rates,
                local_orders: orders::LocalOrders::default(),
                physical,
                attempts: commands::CommandAttempts::default(),
                baseline_day: None,
                command_scope: Vec::new(),
                blocked_commands: Default::default(),
                unknown_fee: false,
                pending_local: 0,
            };
            // One actual native Trader endpoint. Account reports and
            // reconciliation readiness are not socket transports.
            let status = FrontStatus::new(self.client_id, self.venue(), "ctp-trader-front");
            Ok((worker, status))
        })();
        let (worker, mut status) = match bootstrap {
            Ok(bootstrap) => bootstrap,
            Err(error) => {
                session.close().await
                    .with_context(|| format!("CTP Trader bootstrap failed: {error:#}"))?;
                return Err(error);
            }
        };
        let (worker_requests, requests) = mpsc::channel(1);
        let (outcome, worker_result) = oneshot::channel();
        let generation = Arc::clone(&self.generation);
        let cancellation = self.tasks.cancellation_token();
        self.generation.store(epoch, Ordering::Release);
        let result = self.tasks.spawn(async move {
            let result = worker
                .run(session, requests, &mut status, epoch, cancellation.cancelled())
                .await;
            generation.store(0, Ordering::Release);
            status.update(false);
            if let Err(error) = &result {
                log::warn!("CTP Trader worker ended: {error:#}");
            }
            let _ = outcome.send(result);
        });
        if result.is_err() {
            self.generation.store(0, Ordering::Release);
        }
        result?;
        self.worker_requests = Some(worker_requests);
        self.worker_result = Some(worker_result);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        self.begin_shutdown();
        self.drain().await?;
        Ok(())
    }

    async fn generate_mass_status(
        &self,
        lookback: Option<u64>,
    ) -> Result<Option<ExecutionMassStatus>> {
        self.generate_startup_mass_status(lookback, &[]).await
    }

    async fn generate_startup_mass_status(
        &self,
        lookback: Option<u64>,
        instruments: &[InstrumentId],
    ) -> Result<Option<ExecutionMassStatus>> {
        ensure!(
            lookback.is_none(),
            "CTP does not yet support bounded execution history"
        );
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(
            generation != 0 && self.is_connected(),
            "CTP Trader is disconnected or recovering"
        );
        let isolated = self.native_send_enabled();
        if self.execution_routes.is_active(generation) {
            return self.generate_repeat_mass(generation, instruments).await.map(Some);
        }
        ensure!(self.has_initial_execution_evidence(),
            "CTP private execution state changed before reconciliation");
        // Collect one initial account-scoped snapshot for standard
        // reconciliation. The isolated native seed is a separate consumer,
        // not a prerequisite for collecting or projecting a public report.
        let (sender, receiver) = oneshot::channel();
        self.worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .try_send(WorkerRequest::Coverage(CoverageRequest {
                generation,
                response: sender,
            }))?;
        let (coverage, rates) = receiver
            .await
            .context("CTP Trader stopped during execution queries")??;
        let session_evidence = self.session_evidence.lock().map_err(|_| anyhow::anyhow!("CTP Trader session evidence unavailable"))?
            .clone().context("CTP Trader session evidence unavailable")?;
        let (report, command_seed) = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            // Keep the complete native observation for OrderRef allocation.
            // Standard reports and their witnesses follow the requested scope.
            let scope = reports::MassScope::new(&cache, instruments)?;
            let scoped = (!instruments.is_empty()).then(|| {
                let mut scoped = coverage.clone();
                scope.retain_rows(&mut scoped.orders, &mut scoped.trades, &mut scoped.positions);
                scoped
            });
            let report_coverage = scoped.as_ref().unwrap_or(&coverage);
            // Standard reports use the same economic evidence irrespective
            // of command admission. A fixture fee oracle is never an input.
            let report = reports::project_mass_status(
                report_coverage, &cache, self.client_id, self.account_id(), self.venue(),
                rates.as_deref(), &scope,
            )?;
            let command_seed = if isolated {
                let (unknown_fee, blocked) = commands::validate_recovered_commands(report_coverage,
                    reports::ReportContext { cache: &cache, client: self.client_id, account: self.account_id() },
                    &report, self.trader_id, &self.config.exchanges, &scope)?;
                let covered_instruments = report.order_reports().values().map(|row| row.instrument_id)
                    .filter(|id| crate::ctp_api::ensure_isolated_send_scope(*id).is_ok()
                        && crate::common::enums::split_future_id(id).is_ok_and(|(_, exchange)| self.config.exchanges.contains(&exchange)))
                    .collect::<std::collections::HashSet<_>>().into_iter().collect::<Vec<_>>();
                // Known markets outside isolated command admission cannot
                // invalidate the eligible native physical observation.
                let mut physical_coverage = report_coverage.clone();
                let physical_market = |exchange: &Result<crate::common::enums::CtpExchange, crate::common::enums::UnknownCtpExchange>| {
                    exchange.as_ref().is_err() || exchange.as_ref().is_ok_and(|market|
                        *market == crate::common::enums::CtpExchange::Shfe && self.config.exchanges.contains(market))
                };
                physical_coverage.orders.retain(|row| physical_market(&row.exchange));
                physical_coverage.positions.retain(|row| physical_market(&row.exchange));
                let physical = match inventory::project_close_constraints(&physical_coverage, &cache)
                    .and_then(|rows| inventory::PhysicalInventory::from_baseline(&rows))
                {
                    Ok(projection) => Some(projection),
                    Err(error) => {
                        log::warn!("CTP close availability unavailable; reports remain valid: {error:#}");
                        None
                    }
                };
                Some(NativeCommandSeed { scope: instruments.to_vec(), blocked, unknown_fee,
                    instruments: covered_instruments, physical })
            } else { None };
            // All startup facts use the same report owner. Dispatch starts
            // with no restored typed orders or terminal receipts.
            coverage.ensure_current()?;
            self.execution_routes.activate(
                routing::RouteActivation { generation, current: &self.generation, evidence: &session_evidence },
                &cache, &report, &report_coverage.orders, &report_coverage.trades, !isolated,
            )?;
            (report, command_seed)
        };
        if let Some(seed) = command_seed {
            let (response, result) = oneshot::channel();
            self.worker_requests.as_ref().context("CTP Trader is not connected")?
                .try_send(WorkerRequest::InstallRoutes { generation, coverage: Box::new(coverage),
                    seed, response })?;
            result.await.context("CTP Trader stopped during isolated route installation")??;
            ensure!(
                self.generation.load(Ordering::Acquire) == generation && self.has_initial_execution_evidence(),
                "CTP Trader session or evidence changed before reconciliation"
            );
        } else {
            ensure!(self.generation.load(Ordering::Acquire) == generation && session_evidence.is_transport_valid(),
                "CTP Trader disconnected during report route activation");
        }
        Ok(Some(report))
    }

    fn submit_order(&self, command: SubmitOrder) -> Result<()> {
        ensure!(self.native_send_enabled(), "CTP execution is read-only");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && self.is_connected() && self.execution_routes.is_active(generation), "CTP execution session unavailable");
        let prepared = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            commands::prepare_submit(&cache, &command, self.trader_id, self.client_id,
                self.account_id(), &self.config.exchanges)?
        };
        self.execution_routes.on_instrument(generation, prepared.instrument.clone())?;
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::Submit { generation, prepared })?;
        Ok(())
    }

    fn submit_order_list(&self, command: SubmitOrderList) -> Result<()> {
        ensure!(self.native_send_enabled(), "CTP execution is read-only");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && self.is_connected() && self.execution_routes.is_active(generation), "CTP execution session unavailable");
        let prepared = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            commands::prepare_close_list(&cache, &command, self.trader_id, self.client_id,
                self.account_id(), &self.config.exchanges)?
        };
        for order in &prepared {
            self.execution_routes.on_instrument(generation, order.instrument.clone())?;
        }
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::SubmitList { generation, prepared })?;
        Ok(())
    }

    fn modify_order(&self, command: ModifyOrder) -> Result<()> {
        // The locked Core marks PendingUpdate before dispatch and only logs
        // a returned error. This command is definitively not sent. Publish
        // its local outcome only after establishing the exact Core identity.
        let venue = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let order = cache.order(&command.client_order_id).context("Missing Core modification order")?;
            ensure!(command.trader_id == self.trader_id
                && command.client_id.is_none_or(|id| id == self.client_id)
                && order.trader_id() == self.trader_id && order.account_id() == Some(self.account_id())
                && cache.client_id(&command.client_order_id) == Some(&self.client_id)
                && order.strategy_id() == command.strategy_id && order.instrument_id() == command.instrument_id
                && command.venue_order_id.is_none_or(|id| order.venue_order_id() == Some(id))
                && order.venue_order_id().is_none_or(|id| cache.venue_order_id(&command.client_order_id) == Some(&id)
                    && cache.client_order_id(&id) == Some(&command.client_order_id)),
                "CTP modification identity mismatch");
            order.venue_order_id()
        };
        use nautilus_model::events::{OrderEventAny, OrderModifyDenied};
        let at = get_atomic_clock_realtime().get_time_ns();
        let mut event = OrderModifyDenied::new(self.trader_id, command.strategy_id,
            command.instrument_id, command.client_order_id, "CTP order modification unsupported".into(),
            nautilus_core::UUID4::new(), at, at, venue, Some(self.account_id()));
        event.causation_id = Some(command.command_id);
        self.emitter.try_send_order_event(OrderEventAny::ModifyDenied(event))
    }

    fn batch_modify_orders(&self, command: BatchModifyOrders) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.client_id.is_none_or(|id| id == self.client_id),
            "CTP batch modification route mismatch");
        // No child can be transmitted. Do not let one unattributable child
        // strand the valid siblings in PendingUpdate.
        let mut failure = None;
        for child in command.modifies {
            let result = if child.instrument_id == command.instrument_id
                && child.strategy_id == command.strategy_id {
                self.modify_order(child)
            } else {
                Err(anyhow::anyhow!("CTP batch modification child identity mismatch"))
            };
            if let Err(error) = result {
                log::warn!("CTP batch modification denial unavailable: {error:#}");
                if failure.is_none() { failure = Some(error); }
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn cancel_order(&self, mut command: CancelOrder) -> Result<()> {
        {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            commands::validate_cancel(&cache, &command, self.trader_id, self.client_id, self.account_id())?;
            if command.venue_order_id.is_none() {
                command.venue_order_id = cache.order(&command.client_order_id).and_then(|order| order.venue_order_id());
            }
        }
        if command.params.as_ref().is_some_and(|params| !params.is_empty()) {
            return commands::deny_cancel(&self.emitter, &command, "Unsupported CTP cancellation parameters");
        }
        self.enqueue_cancels(CancelCommands::One(command.into()))
    }

    fn cancel_all_orders(&self, command: CancelAllOrders) -> Result<()> {
        // The pinned Core strategy_only=true path is expanded by Core.
        // CancelAllOrders itself is venue/client/account/instrument scoped,
        // including other strategies, with an optional side selector.
        ensure!(command.trader_id == self.trader_id
            && command.client_id.is_none_or(|id| id == self.client_id)
            && command.params.is_none(), "CTP cancel-all identity or parameters mismatch");
        let commands = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            commands::prepare_cancel_all(&cache, &command, self.trader_id,
                self.client_id, self.account_id())?
        };
        self.enqueue_cancels(CancelCommands::Batch(commands))
    }

    fn batch_cancel_orders(&self, command: BatchCancelOrders) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.client_id.is_none_or(|id| id == self.client_id), "CTP batch cancel route mismatch");
        // Core may already have marked orders PendingCancel. Validate each
        // exact member before sending any; report local denial for members
        // whose identity was established if another member invalidates the batch.
        let requested = command.cancels.len();
        let (commands, invalid) = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            commands::prepare_cancel_batch(&cache, command, self.trader_id,
                self.client_id, self.account_id())
        };
        if let Some(error) = invalid {
            commands::attempt_all(&commands, |command|
                commands::deny_cancel(&self.emitter, command, "CTP batch cancellation validation failed"))?;
            // All members were attributed and their local outcomes were
            // delivered to the event queue. This is a handled rejection,
            // not a failed adapter invocation or a successful cancellation.
            if requested != 0 && commands.len() == requested {
                return Ok(());
            }
            return Err(error);
        }
        self.enqueue_cancels(CancelCommands::Batch(commands))
    }

    fn query_account(&self, command: QueryAccount) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.account_id == self.config.account_id
            && command.client_id.is_none_or(|id| id == self.client_id),
            "CTP account query identity or route mismatch");
        ensure!(command.params.is_none(), "Unsupported CTP account query parameters");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && self.is_connected(),
            "CTP account refresh requires a connected execution session");
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryAccount {
                generation,
                command_id: command.command_id,
            })?;
        Ok(())
    }

    fn query_order(&self, command: QueryOrder) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.client_id.is_none_or(|id| id == self.client_id)
            && command.params.is_none(), "CTP order query identity or parameters mismatch");
        let query = GenerateOrderStatusReport::new(command.command_id, command.ts_init,
            Some(command.instrument_id), Some(command.client_order_id), command.venue_order_id,
            None, None);
        if let Some((context, definition)) = self.pending_query_context(&query)? {
            ensure!(context.identity.strategy_id == command.strategy_id, "CTP pending query strategy mismatch");
            let generation = self.generation.load(Ordering::Acquire);
            ensure!(generation != 0 && self.is_connected(), "CTP pending query requires connected session");
            self.worker_requests.as_ref().context("CTP Trader is not connected")?
                .try_send(WorkerRequest::QueryPending { generation, context, definition,
                    response: None, command_id: command.command_id })?;
            return Ok(());
        }
        let (definition, venue, trading_day, context, expected_depth) = {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let (instrument, venue, day) =
                reports::resolve_query_identity(&cache, self.client_id, self.account_id(), &query)?;
            let order = cache.order(&command.client_order_id).context("Missing CTP Core order")?;
            ensure!(order.trader_id() == command.trader_id && order.strategy_id() == command.strategy_id,
                "CTP order query strategy or trader mismatch");
            (native_facts::contract(&cache, instrument)?.clone(), venue, day,
                nautilus_live::execution::context::OrderContext::from(&*order),
                reports::expected_market_depth(&cache, venue)?)
        };
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && self.is_connected(), "CTP order query requires a connected session");
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryOrder {
                generation, definition, venue, trading_day, context, expected_depth, command_id: command.command_id,
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
