//! Nautilus execution client and Trader session lifecycle.

mod account;
#[allow(dead_code)]
mod intent;
#[cfg(unix)]
#[allow(dead_code)]
mod intent_store;
#[cfg(unix)]
mod live_orders;
mod reconciliation;
mod order_query;
mod session;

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
    live::runner::{get_exec_event_sender, try_get_exec_event_sender},
    messages::execution::{
        BatchCancelOrders, CancelAllOrders, CancelOrder, ModifyOrder, QueryAccount, QueryOrder,
        SubmitOrder, SubmitOrderList, GenerateOrderStatusReport, GenerateOrderStatusReports,
        GenerateFillReports, GeneratePositionStatusReports,
    },
};
use nautilus_core::{Params, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_live::{execution::emitter::ExecutionEventEmitter, task::TaskGroup};
use nautilus_model::{
    accounts::AccountAny,
    enums::{AccountType, OmsType},
    identifiers::{AccountId, ClientId, TraderId, Venue},
    reports::{ExecutionMassStatus, FillReport, OrderStatusReport, PositionStatusReport},
    types::{AccountBalance, Currency, MarginBalance},
};
use tokio::sync::{mpsc, oneshot};

use crate::{
    common::reconnect::FrontStatus,
    config::CtpExecutionClientConfig,
    ctp_api::{NativeFrontSlot, TraderHealth},
};

#[cfg(unix)]
use intent_store::{AccountScope, IntentStore};

#[cfg(unix)]
fn intent_scope(config: &CtpExecutionClientConfig, trader_id: TraderId, client_id: ClientId) -> Result<AccountScope> {
    let store = config.intent_store.as_ref().context("CTP intent store is not configured")?;
    ensure!(store.directory.is_absolute(), "CTP intent store requires an absolute directory");
    Ok(AccountScope {
        namespace: store.namespace.clone(),
        broker_id: config.trader.credentials.broker_id.clone(),
        investor_id: config.investor_id.clone(),
        funds_account_id: config.native_account_id.clone(),
        account_id: config.account_id,
        client_id,
        trader_id,
    })
}

impl CtpExecutionClientConfig {
    /// Explicit offline initialization, never invoked implicitly by connect.
    /// The operator must establish deployment/account identity before calling.
    pub fn initialize_intent_store(&self, trader_id: TraderId, client_id: ClientId) -> Result<()> {
        #[cfg(unix)]
        {
            let scope = intent_scope(self, trader_id, client_id)?;
            let directory = &self.intent_store.as_ref().context("CTP intent store is not configured")?.directory;
            drop(IntentStore::initialize(directory, scope)?);
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (trader_id, client_id);
            bail!("CTP intent store is supported only on Unix")
        }
    }
}
use session::{CoverageRequest, TraderWorker, WorkerRequest};

pub(crate) struct CtpExecutionClient {
    client_id: ClientId,
    trader_id: TraderId,
    config: CtpExecutionClientConfig,
    cache: CacheView,
    emitter: ExecutionEventEmitter,
    generation: Arc<AtomicU64>,
    health: Arc<Mutex<Option<TraderHealth>>>,
    account_status: Arc<Mutex<Option<FrontStatus>>>,
    tasks: TaskGroup,
    native_slot: NativeFrontSlot,
    worker_requests: Option<mpsc::Sender<WorkerRequest>>,
    // Held across every TraderWorker generation, not owned by the SDK session.
    #[cfg(unix)]
    intent_owner: Option<Arc<Mutex<IntentStore>>>,
    #[cfg(unix)]
    fixture_execution: Option<live_orders::ExecutionFixture>,
    #[cfg(unix)]
    fixture_generation: Arc<AtomicU64>,
}

impl CtpExecutionClient {
    pub(crate) fn new(
        trader_id: TraderId,
        client_id: ClientId,
        cache: CacheView,
        config: CtpExecutionClientConfig,
    ) -> Result<Self> {
        config.trader.front.single_address()?;
        if config.intent_store.is_some() {
            #[cfg(not(unix))]
            bail!("CTP intent store is supported only on Unix");
            #[cfg(unix)]
            {
                let scope = intent_scope(&config, trader_id, client_id)?;
                scope.validate()?;
            }
        }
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
            let exchange = crate::common::enums::CtpExchange::try_from(instrument.venue)?;
            ensure!(routes.contains(&exchange), "CTP rate instrument outside configured execution routes");
            ensure!(symbols.insert(instrument.symbol), "Duplicate or ambiguous CTP rate instrument symbol");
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
            health: Arc::new(Mutex::new(None)),
            account_status: Arc::new(Mutex::new(None)),
            tasks: TaskGroup::new(),
            native_slot: NativeFrontSlot::default(),
            worker_requests: None,
            #[cfg(unix)]
            intent_owner: None,
            #[cfg(unix)]
            fixture_execution: None,
            #[cfg(unix)]
            fixture_generation: Arc::new(AtomicU64::new(0)),
        })
    }

    #[cfg(unix)]
    fn acquire_intent_owner(&mut self) -> Result<()> {
        if let Some(config) = self.config.intent_store.as_ref() {
            if self.intent_owner.is_none() {
                let scope = intent_scope(&self.config, self.trader_id, self.client_id)?;
                let owner = IntentStore::open(&config.directory, scope)?;
                // Valid retained identities require query/reconciliation,
                // not rejection at the transport boundary. No send permission.
                self.intent_owner = Some(Arc::new(Mutex::new(owner)));
            }
            self.intent_owner.as_ref().context("Missing CTP intent owner")?
                .lock().map_err(|_| anyhow::anyhow!("CTP identity store unavailable"))?.ensure_healthy()?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn needs_identity_recovery(&self) -> bool {
        self.intent_owner.as_ref().is_some_and(|owner| {
            owner.lock().map_or(true, |owner| !owner.is_empty_and_healthy())
        })
    }

    fn has_current_account_evidence(&self) -> bool {
        self.generation.load(Ordering::Acquire) != 0
            && self.health.lock().is_ok_and(|health| health.as_ref().is_some_and(TraderHealth::is_current))
    }

    fn fixture_execution_active(&self, generation: u64) -> bool {
        #[cfg(unix)]
        {
            generation != 0 && self.fixture_generation.load(Ordering::Acquire) == generation
        }
        #[cfg(not(unix))]
        {
            let _ = generation;
            false
        }
    }

    fn begin_shutdown(&mut self) {
        self.generation.store(0, Ordering::Release);
        #[cfg(unix)]
        self.fixture_generation.store(0, Ordering::Release);
        if let Ok(mut status) = self.account_status.lock() {
            status.take();
        }
        self.worker_requests = None;
        self.tasks.begin_shutdown();
    }

    async fn drain(&self) -> Result<()> {
        let result: Result<()> = async {
            self.tasks
                .finish_shutdown(Duration::from_secs(3), Duration::from_secs(2))
                .await?;
            // Cancellation during reconnect can transfer native ownership
            // to the release thread. Joining the task is not a release proof.
            // Use the same bounded completion notification as the MD client.
            self.native_slot.wait_idle(Duration::from_secs(2)).await?;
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
        self.generation.load(Ordering::Acquire) != 0
            && self
                .health
                .lock()
                .is_ok_and(|health| health.as_ref().is_some_and(TraderHealth::is_transport_valid))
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
        crate::common::enums::CtpExchange::try_from(venue)
            .is_ok_and(|exchange| self.config.exchanges.contains(&exchange))
    }

    fn supports_order_status_query(&self, _instrument_id: nautilus_model::identifiers::InstrumentId) -> bool {
        // The engine also uses this hook for missing and in-flight orders.
        // The current selector requires a confirmed venue identity.
        false
    }

    fn provides_bulk_position_coverage(&self, _: nautilus_model::identifiers::InstrumentId) -> bool {
        // No strategy-level granular position snapshot is available. An
        // absent report must not be interpreted as a flat position.
        false
    }

    async fn generate_order_status_report(&self, command: &GenerateOrderStatusReport)
        -> Result<Option<OrderStatusReport>> {
        self.order_query(command)?.collect().await
    }

    fn generate_order_status_report_task(
        &self,
        command: &GenerateOrderStatusReport,
    ) -> Option<ExecutionReportTask<Option<OrderStatusReport>>> {
        let query = self.order_query(command);
        Some(ExecutionReportTask::new(async move { query?.collect().await }, Ok))
    }

    async fn generate_order_status_reports(&self, _: &GenerateOrderStatusReports)
        -> Result<Vec<OrderStatusReport>> {
        bail!("CTP bulk order status reports are not implemented; full reconciliation required")
    }

    async fn generate_fill_reports(&self, _: GenerateFillReports) -> Result<Vec<FillReport>> {
        bail!("CTP granular fill reports are not implemented; full reconciliation required")
    }

    async fn generate_position_status_reports(&self, _: &GeneratePositionStatusReports)
        -> Result<Vec<PositionStatusReport>> {
        bail!("CTP granular position reports are not implemented; full reconciliation required")
    }

    fn oms_type(&self) -> OmsType {
        OmsType::Hedging
    }

    fn get_account(&self) -> Option<AccountAny> {
        if !self.has_current_account_evidence() {
            return None;
        }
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
        if self
            .worker_requests
            .as_ref()
            .is_some_and(|requests| !requests.is_closed())
        {
            return Ok(());
        }
        if !self.tasks.is_open() || !self.tasks.is_empty() {
            self.begin_shutdown();
            self.drain().await?;
            self.tasks.start_generation()?;
        }
        self.native_slot.ensure_idle()?;
        #[cfg(unix)]
        self.acquire_intent_owner()?;
        let config = &self.config;
        let (session, account) = session::open_account(config, &self.native_slot).await?;
        let bootstrap = (|| -> Result<(TraderWorker, FrontStatus)> {
            let health = session.health();
            ensure!(
                health.is_current(),
                "CTP Trader account changed during bootstrap"
            );
            *self
                .health
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP Trader health unavailable"))? = Some(health);
            self.generate_account_state(
                vec![account.balance], Vec::new(), true, account.received_at, Some(account.info),
            )?;

            let worker = TraderWorker {
                config: config.clone(),
                native_slot: self.native_slot.clone(),
                emitter: self.emitter.clone(),
                generation: Arc::clone(&self.generation),
                account_status: Arc::clone(&self.account_status),
                #[cfg(unix)]
                live_orders: self.fixture_execution.as_ref().map(|profile| {
                    let store = self.intent_owner.as_ref().context("Fixture trading requires a durable identity store")?;
                    Ok::<_, anyhow::Error>(Arc::new(Mutex::new(live_orders::LiveOrders::new(
                        self.emitter.clone(), store.clone(), profile.clone(),
                    ))))
                }).transpose()?,
            };
            let status = FrontStatus::new(self.client_id, self.venue(), "ctp-trader");
            *self
                .account_status
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP account status unavailable"))? =
                Some(status.child("ctp-trader-account".into()));
            Ok((worker, status))
        })();
        let (mut worker, mut status) = match bootstrap {
            Ok(bootstrap) => bootstrap,
            Err(error) => {
                session.close().await
                    .with_context(|| format!("CTP Trader bootstrap failed: {error:#}"))?;
                return Err(error);
            }
        };
        let (worker_requests, requests) = mpsc::channel(1);
        let generation = Arc::clone(&self.generation);
        let cancellation = self.tasks.cancellation_token();
        self.generation.store(1, Ordering::Release);
        let result = self.tasks.spawn(async move {
            let result = worker
                .run(session, requests, &mut status, cancellation.cancelled())
                .await;
            generation.store(0, Ordering::Release);
            status.update(false);
            if let Err(error) = result {
                log::warn!("CTP Trader worker ended: {error:#}");
            }
        });
        if result.is_err() {
            self.generation.store(0, Ordering::Release);
        }
        result?;
        self.worker_requests = Some(worker_requests);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        self.begin_shutdown();
        self.drain().await?;
        // Never release the owner on an unconfirmed explicit shutdown.
        #[cfg(unix)]
        { self.intent_owner.take(); }
        Ok(())
    }

    async fn generate_mass_status(
        &self,
        lookback: Option<u64>,
    ) -> Result<Option<ExecutionMassStatus>> {
        ensure!(
            lookback.is_none(),
            "CTP does not yet support bounded execution history"
        );
        #[cfg(unix)]
        ensure!(!self.needs_identity_recovery(),
            "Retained CTP native identities require standard reconciliation");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(
            generation != 0 && self.is_connected(),
            "CTP Trader is disconnected or recovering"
        );
        ensure!(self.has_current_account_evidence(),
            "CTP private execution state changed before reconciliation");
        let (sender, receiver) = oneshot::channel();
        self.worker_requests
            .as_ref()
            .context("CTP Trader is not connected")?
            .try_send(WorkerRequest::Coverage(CoverageRequest {
                generation,
                response: sender,
            }))?;
        let coverage = receiver
            .await
            .context("CTP Trader stopped during execution queries")??;
        let cache = self
            .cache
            .try_borrow()
            .context("Nautilus execution cache is unavailable")?;
        let report = reconciliation::build_mass_status(
            coverage,
            &cache,
            self.client_id,
            self.account_id(),
            self.venue(),
        )?;
        reconciliation::ensure_cache_covered(&cache, &report)?;
        ensure!(
            self.generation.load(Ordering::Acquire) == generation && self.has_current_account_evidence(),
            "CTP Trader session or evidence changed before reconciliation"
        );
        if let Ok(mut status) = self.account_status.lock()
            && self.has_current_account_evidence()
            && let Some(status) = status.as_mut()
        {
            status.update(true);
        }
        #[cfg(unix)]
        if self.fixture_execution.is_some() {
            self.fixture_generation.store(generation, Ordering::Release);
        }
        Ok(Some(report))
    }

    fn submit_order(&self, command: SubmitOrder) -> Result<()> {
        #[cfg(unix)]
        if self.fixture_execution.is_some() {
            use nautilus_model::orders::Order;
            let generation = self.generation.load(Ordering::Acquire);
            ensure!(self.fixture_execution_active(generation)
                && self.is_connected(), "CTP fixture execution requires startup reconciliation");
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let instrument = reconciliation::contract(&cache, command.instrument_id)?;
            let order = cache.order(&command.client_order_id).context("Missing CTP Core order")?;
            let initialized = order.events().first().copied()
                .and_then(|event| match event {
                    nautilus_model::events::OrderEventAny::Initialized(initialized) => Some(initialized),
                    _ => None,
                }).context("Missing CTP Core initialization")?;
            ensure!(initialized == &command.order_init
                && order.account_id().is_none_or(|id| id == self.config.account_id)
                && cache.client_id(&command.client_order_id) == Some(&self.client_id)
                && matches!(order.status(), nautilus_model::enums::OrderStatus::Initialized
                    | nautilus_model::enums::OrderStatus::Released)
                && order.venue_order_id().is_none()
                && cache.position_id(&command.client_order_id).copied() == command.position_id,
                "CTP submit command conflicts with the cached order");
            let intent = intent::SubmitIntent::from_command(&command, self.trader_id, self.client_id,
                &self.config.exchanges, instrument)?;
            ensure!(cache.resolve_oms_type(intent.strategy_id, Some(self.client_id)) == OmsType::Hedging,
                "CTP fixture execution requires compatible Hedging OMS");
            if let Some(position_id) = intent.position_id {
                let position = cache.position(&position_id).context("CTP close requires an existing Core position")?;
                ensure!(position.is_open() && position.account_id == self.config.account_id
                    && position.strategy_id == intent.strategy_id && position.instrument_id == intent.instrument_id
                    && order.would_reduce_only(position.side, position.quantity)
                    && order.quantity() <= position.quantity,
                    "CTP close target does not cover the submitted order");
            }
            self.worker_requests.as_ref().context("CTP Trader is not connected")?.try_send(
                WorkerRequest::Submit(Box::new(session::SubmitRequest {
                    generation, intent, order: order.clone(), instrument: instrument.clone(),
                })),
            )?;
            return Ok(());
        }
        let _ = command;
        bail!("CTP execution is read-only")
    }

    fn submit_order_list(&self, _: SubmitOrderList) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn modify_order(&self, command: ModifyOrder) -> Result<()> {
        ensure!(
            command.trader_id == self.trader_id
                && command.client_id.is_none_or(|id| id == self.client_id)
                && self.handles_order_venue(command.instrument_id.venue),
            "CTP modify command identity or route mismatch"
        );
        self.emitter.emit_order_modify_denied_event(
            command.strategy_id,
            command.instrument_id,
            command.client_order_id,
            command.venue_order_id,
            "CTP order modification is unsupported",
            get_atomic_clock_realtime().get_time_ns(),
            Some(command.command_id),
        );
        Ok(())
    }

    fn cancel_order(&self, command: CancelOrder) -> Result<()> {
        ensure!(
            command.trader_id == self.trader_id
                && command.client_id.is_none_or(|id| id == self.client_id)
                && self.handles_order_venue(command.instrument_id.venue),
            "CTP cancel command identity or route mismatch"
        );
        #[cfg(unix)]
        if self.fixture_execution.is_some() {
            let generation = self.generation.load(Ordering::Acquire);
            if self.fixture_execution_active(generation)
                && self.is_connected() && command.params.is_none()
                && self.worker_requests.as_ref().is_some_and(|requests| requests.try_send(
                    WorkerRequest::Cancel { generation, command: command.clone() },
                ).is_ok())
            {
                return Ok(());
            }
        }
        self.emitter.emit_order_cancel_denied_event(
            command.strategy_id,
            command.instrument_id,
            command.client_order_id,
            command.venue_order_id,
            "CTP native order cancellation is disabled",
            get_atomic_clock_realtime().get_time_ns(),
            Some(command.command_id),
        );
        Ok(())
    }

    fn cancel_all_orders(&self, _: CancelAllOrders) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn batch_cancel_orders(&self, _: BatchCancelOrders) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn query_account(&self, command: QueryAccount) -> Result<()> {
        ensure!(command.trader_id == self.trader_id
            && command.account_id == self.config.account_id
            && command.client_id.is_none_or(|id| id == self.client_id),
            "CTP account query identity or route mismatch");
        ensure!(command.params.is_none(), "Unsupported CTP account query parameters");
        let generation = self.generation.load(Ordering::Acquire);
        ensure!(generation != 0 && (self.has_current_account_evidence()
            || (self.fixture_execution_active(generation) && self.is_connected())),
            "CTP account refresh requires a current session");
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryAccount {
                generation,
                command_id: command.command_id,
            })?;
        Ok(())
    }

    fn query_order(&self, command: QueryOrder) -> Result<()> {
        self.request_order_status(command)
    }
}

#[cfg(test)]
mod tests;
