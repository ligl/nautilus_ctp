//! Nautilus execution client and Trader session lifecycle.

mod account;
#[cfg(unix)]
mod application;
// E3 preparation only: no native command is admitted until the remaining
// account reflection and recovery contracts are implemented.
#[allow(dead_code)]
mod intent;
#[cfg(unix)]
#[allow(dead_code)]
mod intent_store;
mod reconciliation;
mod session;
// Candidate verification helpers; not yet wired to production admission.
#[allow(dead_code)]
mod virtual_positions;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use nautilus_common::{
    cache::CacheView,
    clients::ExecutionClient,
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
use reconciliation::RecoveryBaseline;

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

#[cfg(unix)]
fn select_settled_history<'a>(
    stored: Option<&'a crate::config::CtpSettledExecutionHistory>,
    configured: Option<&'a crate::config::CtpSettledExecutionHistory>,
) -> Result<Option<&'a crate::config::CtpSettledExecutionHistory>> {
    if let (Some(stored), Some(configured)) = (stored, configured) {
        ensure!(stored.for_trading_day == configured.for_trading_day && stored.report == configured.report,
            "CTP configured and committed settled histories conflict");
    }
    Ok(stored.or(configured))
}

impl CtpExecutionClientConfig {
    /// Import an externally verified, complete day-final broker history
    /// against retained Core state before starting the next session.
    /// This is not a settlement query/confirmation or permission to trade.
    pub fn import_settled_execution_history(&self, trader_id: TraderId, client_id: ClientId,
        cache: &nautilus_common::cache::Cache, history: &crate::config::CtpSettledExecutionHistory,
    ) -> Result<()> {
        #[cfg(unix)]
        {
            let scope = intent_scope(self, trader_id, client_id)?;
            let directory = &self.intent_store.as_ref().context("CTP intent store is not configured")?.directory;
            IntentStore::open(directory, scope)?.import_settled_history(cache, history, &self.exchanges)
        }
        #[cfg(not(unix))]
        {
            let _ = (trader_id, client_id, cache, history);
            bail!("CTP settled history import is supported only on Unix")
        }
    }

    /// Import externally verified per-trade commission into the account's
    /// owner-private store while the live owner is stopped. The source is
    /// an operator supplied provenance reference; no fee is estimated here.
    pub fn import_settled_trade_fee(&self, trader_id: TraderId, client_id: ClientId,
        fee: &crate::config::CtpSettledTradeFee, source: &str,
    ) -> Result<()> {
        #[cfg(unix)]
        {
            let scope = intent_scope(self, trader_id, client_id)?;
            let directory = &self.intent_store.as_ref().context("CTP intent store is not configured")?.directory;
            IntentStore::open(directory, scope)?.import_settled_fee(fee, source, &self.settled_trade_fees)
        }
        #[cfg(not(unix))]
        {
            let _ = (trader_id, client_id, fee, source);
            bail!("CTP settled fee import is supported only on Unix")
        }
    }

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

#[cfg(unix)]
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrivateOrderOutcome {
    Applied,
    Unchanged,
    AwaitingIdentity,
    AwaitingTrades,
    AwaitingFees,
    AwaitingCommand,
}

pub(crate) struct CtpExecutionClient {
    client_id: ClientId,
    trader_id: TraderId,
    config: CtpExecutionClientConfig,
    cache: CacheView,
    emitter: ExecutionEventEmitter,
    generation: Arc<AtomicU64>,
    health: Arc<Mutex<Option<TraderHealth>>>,
    account_status: Arc<Mutex<Option<FrontStatus>>>,
    empty_recovery_allowed: Arc<AtomicBool>,
    recovery_baseline: Arc<Mutex<Option<RecoveryBaseline>>>,
    tasks: TaskGroup,
    native_slot: NativeFrontSlot,
    worker_requests: Option<mpsc::Sender<WorkerRequest>>,
    // Held across every TraderWorker generation, not owned by the SDK session.
    #[cfg(unix)]
    intent_owner: Option<IntentStore>,
    // Local to the Core thread. Never share Cache or apply proof with the SDK worker.
    #[cfg(unix)]
    pending_recovery: std::cell::RefCell<Option<(u64, reconciliation::virtual_recovery::VirtualRecovery)>>,
    // A queued event may apply even after a timeout or cancelled future.
    // Until recovery resolves it, do not generate another event for it.
    #[cfg(unix)]
    pending_order_application: Option<nautilus_core::UUID4>,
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
            empty_recovery_allowed: Arc::new(AtomicBool::new(false)),
            recovery_baseline: Arc::new(Mutex::new(None)),
            tasks: TaskGroup::new(),
            native_slot: NativeFrontSlot::default(),
            worker_requests: None,
            #[cfg(unix)]
            intent_owner: None,
            #[cfg(unix)]
            pending_recovery: std::cell::RefCell::new(None),
            #[cfg(unix)]
            pending_order_application: None,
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
                self.intent_owner = Some(owner);
            }
            self.intent_owner.as_ref().context("Missing CTP intent owner")?.ensure_healthy()?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn needs_identity_recovery(&self) -> bool {
        self.intent_owner.as_ref().is_some_and(|owner| !owner.is_empty_and_healthy())
    }

    /// Recheck Core and native evidence at a caller's actual observation boundary.
    /// No startup-complete hook exists on ExecutionClient. This is not durable
    /// acknowledgement, an SDK command permit or an atomic check-and-send.
    #[cfg(unix)]
    #[allow(dead_code)]
    fn verify_current_recovery(&self) -> Result<()> {
        let pending = self.pending_recovery.try_borrow().context("CTP recovery proof is busy")?;
        let (epoch, proof) = pending.as_ref().context("No CTP identity recovery proof")?;
        ensure!(self.generation.load(Ordering::Acquire) == *epoch && self.is_connected(),
            "CTP identity recovery generation changed");
        let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
        let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
        proof.verify_identities(&cache, owner, &self.config.exchanges)?;
        proof.verify_applied(&cache)?;
        ensure!(self.generation.load(Ordering::Acquire) == *epoch && self.is_connected(),
            "CTP identity recovery generation changed");
        Ok(())
    }

    /// Candidate synchronous host boundary. The caller must be on the Core
    /// thread, outside an engine/cache borrow, and dispatch synchronously via
    /// the normal execution report consumer. Do not enqueue in the callback.
    /// No runtime caller exists yet. A failed postcheck cannot roll back Core.
    #[cfg(unix)]
    #[allow(dead_code)]
    fn apply_current_recovery(
        &self, dispatch: impl FnOnce(ExecutionMassStatus),
    ) -> Result<()> {
        let (epoch, proof) = self.pending_recovery.try_borrow_mut()
            .context("CTP recovery proof is busy")?.take()
            .context("No CTP identity recovery proof")?;
        let current = || -> Result<()> {
            ensure!(epoch != 0 && self.generation.load(Ordering::Acquire) == epoch
                && self.is_connected(), "CTP identity recovery generation changed");
            Ok(())
        };
        current()?;
        {
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            proof.verify_before_apply(&cache, owner, &self.config.exchanges)?;
        }
        // Release all cache and pending proof borrows before Core callbacks.
        current()?;
        dispatch(proof.report()?.clone());
        current()?;
        {
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            proof.verify_identities(&cache, owner, &self.config.exchanges)?;
            proof.verify_applied(&cache)?;
        }
        current()?;
        let mut pending = self.pending_recovery.try_borrow_mut().context("CTP recovery proof is busy")?;
        ensure!(pending.is_none(), "CTP recovery proof changed during dispatch");
        *pending = Some((epoch, proof));
        Ok(())
    }

    /// Controlled host/worker close handoff. Does not implement the synchronous
    /// ExecutionClient::submit_order contract or authorize real trading.
    #[cfg(all(test, unix))]
    async fn fixture_submit_close(&mut self, command: &SubmitOrder,
        dispatch: impl FnOnce(nautilus_model::events::OrderEventAny),
    ) -> Result<i32> {
        use nautilus_model::events::{OrderEventAny, OrderSubmitted};
        let (epoch, proof) = self.pending_recovery.get_mut().take().context("Missing CTP close proof")?;
        let current = |client: &Self| -> Result<()> {
            ensure!(epoch != 0 && client.generation.load(Ordering::Acquire) == epoch && client.is_connected()
                && client.pending_order_application.is_none(), "CTP close handoff generation or application changed");
            Ok(())
        };
        let verify = |client: &Self| -> Result<intent::SubmitIntent> {
            current(client)?;
            let cache = client.cache.try_borrow().context("CTP Core cache unavailable")?;
            let owner = client.intent_owner.as_ref().context("Missing CTP intent owner")?;
            proof.verify_new_close(&cache, owner, command, client.trader_id, &client.config.exchanges)
        };
        let facts = verify(self)?;
        let requests = self.worker_requests.as_ref().context("CTP Trader is not connected")?.clone();
        let (response, receiver) = oneshot::channel();
        requests.try_send(WorkerRequest::FixturePrepareClose {
            generation: epoch, coverage: proof.fixture_coverage(), facts: facts.clone(), response,
        })?;
        let prepared = nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP close preparation timed out")?.context("CTP close preparation lost worker")??;
        // An asynchronous preparation is not an admission receipt. Re-read
        // Core and durable facts before committing the exact native identity.
        ensure!(verify(self)? == facts, "CTP close facts changed during preparation");
        let identity = intent_store::NativeOrderIdentity {
            trading_day: prepared.trading_day().to_owned(), local: prepared.local().clone(),
            client_order_id: facts.client_order_id,
        };
        self.intent_owner.as_mut().context("Missing CTP intent owner")?.prepare(identity.clone(), &facts)?;
        current(self)?;
        proof.report()?;
        let now = get_atomic_clock_realtime().get_time_ns();
        let event = OrderEventAny::Submitted(OrderSubmitted::new(facts.trader_id, facts.strategy_id,
            facts.instrument_id, facts.client_order_id, self.config.account_id, nautilus_core::UUID4::new(), now, now));
        let mut witness = application::OrderApplication::watch(&event);
        dispatch(event);
        witness.ensure_published()?;
        current(self)?;
        {
            let cache = self.cache.try_borrow().context("CTP Core cache unavailable")?;
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            proof.verify_prepared_close(&cache, owner, &identity, &facts, &self.config.exchanges)?;
        }
        proof.report()?;
        let (response, receiver) = oneshot::channel();
        // The old proof has already been removed. Any failure from here
        // preserves the durable identity; it is never a retry permission.
        requests.try_send(WorkerRequest::FixtureSendClose { generation: epoch, prepared, response })?;
        let code = nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP close send outcome uncertain")?.context("CTP close send lost worker")??;
        current(self)?;
        Ok(code)
    }

    #[cfg(all(test, unix))]
    async fn fixture_refresh_recovery(&mut self) -> Result<()> {
        self.pending_recovery.get_mut().take();
        let epoch = self.generation.load(Ordering::Acquire);
        ensure!(epoch != 0 && self.is_connected() && self.pending_order_application.is_none(),
            "CTP refresh requires current session and resolved Core application");
        let (response, receiver) = oneshot::channel();
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::FixtureRefresh(CoverageRequest { generation: epoch, response }))?;
        let coverage = nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP close refresh timed out")?.context("CTP close refresh lost worker")??;
        ensure!(self.generation.load(Ordering::Acquire) == epoch && self.is_connected(), "CTP refresh generation changed");
        let cache = self.cache.try_borrow().context("CTP Core cache unavailable")?;
        let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
        let stored = owner.load_settled_history(&coverage.login_trading_day)?;
        let history = select_settled_history(stored.as_ref(), self.config.settled_execution_history.as_ref())?;
        let fees = owner.settled_fees(&coverage.login_trading_day, &self.config.settled_trade_fees)?;
        let proof = reconciliation::virtual_recovery::build_with_history(coverage, &cache, self.client_id, self.config.account_id,
            &fees, owner, &self.config.exchanges, history)?;
        proof.verify_applied(&cache)?;
        *self.pending_recovery.get_mut() = Some((epoch, proof));
        Ok(())
    }

    /// Explicit host-thread observation request, not a polling task. The
    /// worker retains ownership of its observations even if the caller drops
    /// the response. An in-flight callback can make the snapshot unavailable.
    #[cfg(unix)]
    #[allow(dead_code)]
    async fn request_private_batch(&self) -> Result<(u64, crate::ctp_api::PrivateBatch)> {
        self.request_private_batch_mode(false, None).await
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    async fn request_private_batch_mode(&self, wait_for_activity: bool, after: Option<(u64, u64)>) -> Result<(u64, crate::ctp_api::PrivateBatch)> {
        let epoch = self.generation.load(Ordering::Acquire);
        ensure!(epoch != 0 && self.is_connected(), "CTP Trader is not queryable");
        ensure!(after.is_none_or(|(generation, _)| wait_for_activity && generation == epoch),
            "CTP private observation waiter belongs to an expired generation");
        let after_revision = after.map(|(_, revision)| revision);
        let (response, receiver) = oneshot::channel();
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::PrivateSnapshot { generation: epoch, wait_for_activity, after_revision, response })?;
        let batch = nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP private snapshot timed out")?
            .context("CTP Trader stopped during private snapshot")??;
        self.ensure_private_batch(epoch, &batch)?;
        Ok((epoch, batch))
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    fn ensure_private_batch(&self, epoch: u64, batch: &crate::ctp_api::PrivateBatch) -> Result<TraderHealth> {
        let health = self.ensure_retained_private_batch(epoch, batch)?;
        batch.ensure_current(&health)?;
        Ok(health)
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    fn ensure_retained_private_batch(&self, epoch: u64, batch: &crate::ctp_api::PrivateBatch) -> Result<TraderHealth> {
        ensure!(epoch != 0 && self.generation.load(Ordering::Acquire) == epoch,
            "CTP private snapshot generation changed");
        let health = self.health.lock().map_err(|_| anyhow::anyhow!("CTP Trader health unavailable"))?
            .clone().context("Missing CTP Trader health")?;
        batch.ensure_retained(&health)?;
        ensure!(self.generation.load(Ordering::Acquire) == epoch, "CTP private snapshot generation changed");
        Ok(health)
    }

    /// Inspect native facts while an unresolved complete group is retained.
    /// This never sets pending_recovery or creates any send permission.
    #[cfg(all(test, unix))]
    async fn fixture_observe(&self, epoch: u64, batch: &crate::ctp_api::PrivateBatch)
        -> Result<crate::ctp_api::ObservationCoverage> {
        self.ensure_private_batch(epoch, batch)?;
        let (response, receiver) = oneshot::channel();
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::FixtureObserve { generation: epoch, response })?;
        let observation = nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP observation timed out")?.context("CTP observation lost worker")??;
        self.ensure_private_batch(epoch, batch)?;
        observation.verify_group(batch)?;
        Ok(observation)
    }

    #[cfg(all(test, unix))]
    fn fixture_verify_observation(&self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
        observation: &crate::ctp_api::ObservationCoverage,
    ) -> Result<()> {
        self.ensure_private_batch(epoch, batch)?;
        ensure!(self.pending_order_application.is_none(), "CTP previous order application is uncertain");
        observation.inspect(batch, |coverage| {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            let stored = owner.load_settled_history(&coverage.login_trading_day)?;
            let history = select_settled_history(stored.as_ref(), self.config.settled_execution_history.as_ref())?;
            let fees = owner.settled_fees(&coverage.login_trading_day, &self.config.settled_trade_fees)?;
            reconciliation::virtual_recovery::verify_observation(coverage, &cache,
                self.client_id, self.config.account_id, &fees, owner, &self.config.exchanges, history)
        })?;
        self.ensure_private_batch(epoch, batch)?;
        Ok(())
    }

    /// Controlled input for a retained trade. Does not dispatch Core events.
    #[cfg(all(test, unix))]
    fn fixture_import_private_fee(&mut self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
        fee: &crate::config::CtpSettledTradeFee, source: &str,
    ) -> Result<()> {
        ensure!(self.pending_order_application.is_none(), "CTP previous order application is uncertain");
        let health = self.ensure_private_batch(epoch, batch)?;
        let (received, row) = batch.order_trade_progression()?;
        batch.commands_resolved(row)?;
        {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let owner = self.intent_owner.as_mut().context("Missing CTP intent owner")?;
            let proposal = owner.project_private_order(row, received, &health, &cache, &self.config.exchanges)?;
            let report = reconciliation::order_report(row.order(), self.config.account_id, received, &cache)?;
            let mut matched = false;
            for index in 0..batch.len() {
                let Some((at, observation)) = batch.trade_at(index) else { continue };
                let trade = observation.trade();
                if trade.trading_day == fee.trading_day && trade.trade_id == fee.trade_id {
                    let economics = reconciliation::trade_economics(trade, row.order(), &report, &cache, at)?;
                    economics.settled_commission(trade, fee)?;
                    matched = true;
                }
            }
            ensure!(matched, "CTP fee evidence has no retained matching trade");
            let mut fees = owner.settled_fees(&fee.trading_day, &self.config.settled_trade_fees)?;
            if let Some(previous) = fees.iter().find(|row| row.instrument_id == fee.instrument_id
                && row.trade_id == fee.trade_id)
            {
                ensure!(previous == fee, "CTP fee evidence conflicts with previous amount or economics");
            } else { fees.push(fee.clone()); }
            let _ = owner.project_private_trades(batch, row, received, &cache, &fees, proposal)?;
            owner.import_settled_fee(fee, source, &self.config.settled_trade_fees)?;
        }
        self.ensure_private_batch(epoch, batch)?;
        Ok(())
    }

    /// Shared pre-dispatch boundary for the synchronous and queued host
    /// paths. Never holds a Cache borrow across dispatch or await.
    #[cfg(unix)]
    #[allow(dead_code)]
    fn prepare_private_order_batch(
        &mut self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
    ) -> Result<intent_store::OrderProjection> {
        use intent_store::OrderProjection;
        use nautilus_model::events::OrderEventAny;
        ensure!(self.pending_order_application.is_none(), "CTP previous order application is uncertain");
        let health = self.ensure_private_batch(epoch, batch)?;
        if batch.awaiting_order() {
            // Trade-first is a normal callback order, not a transport
            // failure. Retain the facts until the order identity is proved.
            return Ok(OrderProjection::AwaitingIdentity);
        }
        let (received, row) = batch.order_trade_progression()?;
        // Protocol evidence and economic truth have distinct lifetimes.
        // An exact but still unresolved cancel reply cannot hide an
        // authoritative fill. Unattributed/conflicting replies still fail.
        let commands_resolved = batch.commands_resolved(row)?;
        let projection = {
            let owner = self.intent_owner.as_mut().context("Missing CTP intent owner")?;
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            // Check every distinct predecessor, not just the latest row.
            // Its immutable identity/scope was matched by order_progression;
            // validate native state, price, quantity and calendar timestamps.
            for index in 0..batch.len() {
                if let Some((at, previous)) = batch.order_at(index)
                    && previous != row
                {
                    reconciliation::order_report(previous.order(), self.config.account_id, at, &cache)?;
                }
            }
            let projection = owner.project_private_order(row, received, &health, &cache, &self.config.exchanges)?;
            let fees = owner.settled_fees(&row.order().trading_day, &self.config.settled_trade_fees)?;
            let projection = owner.project_private_trades(batch, row, received, &cache,
                &fees, projection)?;
            if matches!(&projection, OrderProjection::Event(OrderEventAny::Accepted(_) | OrderEventAny::Canceled(_)))
                || (matches!(&projection, OrderProjection::Unchanged) && !row.order().system_id.is_empty())
            {
                // Preserve the original durable identity even if event
                // dispatch fails or the generation becomes stale.
                owner.bind_private_order(row, received, &health, &cache, &self.config.exchanges)?;
            }
            projection
        };
        self.ensure_private_batch(epoch, batch)?;
        if !commands_resolved && matches!(&projection, OrderProjection::Unchanged) {
            return Ok(OrderProjection::AwaitingCommand);
        }
        Ok(projection)
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    fn verify_private_order_application(
        &self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
        event: &nautilus_model::events::OrderEventAny,
    ) -> Result<()> {
        use nautilus_model::{enums::OrderStatus, events::OrderEventAny, orders::Order};
        if let OrderEventAny::Filled(fill) = event {
            self.ensure_retained_private_batch(epoch, batch)?;
            {
                let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
                application::verify_fill_history(&cache, fill)?;
            }
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            ensure!(owner.bound_venue_id(fill.client_order_id)? == Some(fill.venue_order_id),
                "CTP fill durable binding differs from applied event");
            self.ensure_retained_private_batch(epoch, batch)?;
            return Ok(());
        }
        let (client, venue, id, status) = match event {
            OrderEventAny::Accepted(e) => (e.client_order_id, Some(e.venue_order_id), e.event_id, OrderStatus::Accepted),
            OrderEventAny::Canceled(e) => (e.client_order_id,
                Some(e.venue_order_id.context("CTP cancel proposal has no venue identity")?),
                e.event_id, OrderStatus::Canceled),
            OrderEventAny::Rejected(e) => (e.client_order_id, None, e.event_id, OrderStatus::Rejected),
            _ => bail!("Unexpected CTP private order proposal"),
        };
        self.ensure_retained_private_batch(epoch, batch)?;
        {
            let cache = self.cache.try_borrow().context("Nautilus execution cache is unavailable")?;
            let order = cache.order(&client).context("CTP private order was not applied")?;
            ensure!(order.status() == status && order.venue_order_id() == venue
                && cache.venue_order_id(&client).copied() == venue
                && venue.is_none_or(|id| cache.client_order_id(&id) == Some(&client))
                && order.events().iter().any(|event| match event {
                    OrderEventAny::Accepted(e) if status == OrderStatus::Accepted => e.event_id == id,
                    OrderEventAny::Canceled(e) if status == OrderStatus::Canceled => e.event_id == id,
                    OrderEventAny::Rejected(e) if status == OrderStatus::Rejected => e.event_id == id,
                    _ => false,
                }), "CTP private order proposal has no matching Core application receipt");
        }
        let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
        ensure!(owner.bound_venue_id(client)? == venue, "CTP durable binding differs from applied event");
        self.ensure_retained_private_batch(epoch, batch)?;
        Ok(())
    }

    /// Restricted synchronous host candidate: one isolated order fact, no
    /// trade or command reply to reconcile. No queue eviction or restoration
    /// of account freshness. Failed postcheck cannot roll back Core.
    #[cfg(unix)]
    #[allow(dead_code)]
    fn apply_private_order_batch(
        &mut self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
        dispatch: impl FnOnce(nautilus_model::events::OrderEventAny),
    ) -> Result<PrivateOrderOutcome> {
        use intent_store::OrderProjection;
        let event = match self.prepare_private_order_batch(epoch, batch)? {
            OrderProjection::AwaitingIdentity => return Ok(PrivateOrderOutcome::AwaitingIdentity),
            OrderProjection::AwaitingTrades => return Ok(PrivateOrderOutcome::AwaitingTrades),
            OrderProjection::AwaitingFees => return Ok(PrivateOrderOutcome::AwaitingFees),
            OrderProjection::AwaitingCommand => return Ok(PrivateOrderOutcome::AwaitingCommand),
            OrderProjection::Unchanged => return Ok(PrivateOrderOutcome::Unchanged),
            OrderProjection::Event(event) => event,
        };
        let mut witness = application::OrderApplication::watch(&event);
        dispatch(event.clone());
        witness.ensure_published()?;
        self.verify_private_order_application(epoch, batch, &event)?;
        self.ensure_private_batch(epoch, batch)?;
        Ok(PrivateOrderOutcome::Applied)
    }

    /// Queue an event through the standard Nautilus emitter and await its
    /// actual publication. This future must be driven on the same host
    /// thread while the runner processes events. Do not await it from inside
    /// an ExecutionEngine callback or another runner-blocking operation.
    /// A timeout/stale result is uncertain application, never a retry.
    #[cfg(unix)]
    #[allow(dead_code)]
    async fn enqueue_private_order_batch(
        &mut self, epoch: u64, batch: &crate::ctp_api::PrivateBatch,
    ) -> Result<PrivateOrderOutcome> {
        use intent_store::OrderProjection;
        let event = match self.prepare_private_order_batch(epoch, batch)? {
            OrderProjection::AwaitingIdentity => return Ok(PrivateOrderOutcome::AwaitingIdentity),
            OrderProjection::AwaitingTrades => return Ok(PrivateOrderOutcome::AwaitingTrades),
            OrderProjection::AwaitingFees => return Ok(PrivateOrderOutcome::AwaitingFees),
            OrderProjection::AwaitingCommand => return Ok(PrivateOrderOutcome::AwaitingCommand),
            OrderProjection::Unchanged => return Ok(PrivateOrderOutcome::Unchanged),
            OrderProjection::Event(event) => event,
        };
        let mut witness = application::OrderApplication::watch(&event);
        self.ensure_private_batch(epoch, batch)?;
        // Establish the uncertainty fence before attempting to enqueue.
        // Any early return or cancellation leaves it closed.
        self.pending_order_application = Some(match &event {
            nautilus_model::events::OrderEventAny::Accepted(e) => e.event_id,
            nautilus_model::events::OrderEventAny::Canceled(e) => e.event_id,
            nautilus_model::events::OrderEventAny::Rejected(e) => e.event_id,
            nautilus_model::events::OrderEventAny::Filled(e) => e.event_id,
            _ => bail!("Unexpected CTP order proposal"),
        });
        self.emitter.try_send_order_event(event.clone())?;
        nautilus_common::live::dst::time::timeout(self.config.connect_timeout, witness.wait())
            .await.context("CTP Core order application is uncertain after timeout")??;
        self.verify_private_order_application(epoch, batch, &event)?;
        self.pending_order_application = None;
        // A later callback makes the batch stale but does not undo the
        // just-proved Core application. Do not retire an incomplete batch.
        self.ensure_private_batch(epoch, batch)?;
        Ok(PrivateOrderOutcome::Applied)
    }

    /// Explicit host consumer for one isolated order. This request can be
    /// integrated into a host that drives the standard runner concurrently.
    /// No worker reads Core state. Later/mixed observations remain retained.
    #[cfg(unix)]
    #[allow(dead_code)]
    async fn consume_isolated_private_order(&mut self) -> Result<PrivateOrderOutcome> {
        let (epoch, batch) = self.request_private_batch_mode(true, None).await?;
        self.consume_private_batch(epoch, batch).await
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    async fn consume_private_batch(&mut self, epoch: u64, mut batch: crate::ctp_api::PrivateBatch) -> Result<PrivateOrderOutcome> {
        self.ensure_private_batch(epoch, &batch)?;
        let limit = batch.len();
        let mut applied = false;
        // A resolved group changes the retained count, so never use another
        // group from that old snapshot for application or acknowledgement.
        // Each refresh follows actual retirement, not timer-based polling.
        for _ in 0..limit {
            let mut retired = false;
            let mut waiting = None;
            for group in batch.order_groups()? {
                match self.consume_private_group(epoch, group).await? {
                    PrivateOrderOutcome::Applied => {
                        applied = true;
                        retired = true;
                        break;
                    }
                    PrivateOrderOutcome::Unchanged => {
                        retired = true;
                        break;
                    }
                    outcome => { waiting.get_or_insert(outcome); }
                }
            }
            if !retired {
                return Ok(if applied { PrivateOrderOutcome::Applied }
                    else { waiting.unwrap_or(PrivateOrderOutcome::AwaitingIdentity) });
            }
            let (current_epoch, current) = self.request_private_batch().await?;
            ensure!(current_epoch == epoch, "CTP private group consumer generation changed");
            if current.len() == 0 {
                return Ok(if applied { PrivateOrderOutcome::Applied } else { PrivateOrderOutcome::Unchanged });
            }
            batch = current;
        }
        // Bound work to the original snapshot; newer callbacks will be
        // considered by the next explicit host invocation.
        Ok(if applied { PrivateOrderOutcome::Applied } else { PrivateOrderOutcome::AwaitingIdentity })
    }

    #[cfg(unix)]
    #[allow(dead_code)]
    async fn consume_private_group(&mut self, epoch: u64, batch: crate::ctp_api::PrivateBatch) -> Result<PrivateOrderOutcome> {
        let mut applied = false;
        // Accepted can be only the first step in interpreting a terminal
        // order row. Re-read Core and project the SAME observation until
        // it is resolved. A fill-dependent observation must remain retained.
        // At most one event per trade, acceptance, terminal cancellation,
        // and a final Unchanged pass. Duplicate callbacks do not add fills.
        let mut resolved = false;
        for _ in 0..batch.len() + 3 {
            match self.enqueue_private_order_batch(epoch, &batch).await? {
                PrivateOrderOutcome::Applied => applied = true,
                PrivateOrderOutcome::Unchanged => {
                    resolved = true;
                    break;
                }
                waiting => return Ok(waiting),
            }
        }
        ensure!(resolved, "CTP private order did not reach a resolved projection");
        self.ensure_private_batch(epoch, &batch)?;
        let (response, receiver) = oneshot::channel();
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::RetirePrivateOrder { generation: epoch, batch, response })?;
        nautilus_common::live::dst::time::timeout(self.config.connect_timeout, receiver)
            .await.context("CTP private acknowledgement timed out")?
            .context("CTP Trader stopped during private acknowledgement")??;
        ensure!(self.generation.load(Ordering::Acquire) == epoch,
            "CTP private acknowledgement generation changed");
        Ok(if applied { PrivateOrderOutcome::Applied } else { PrivateOrderOutcome::Unchanged })
    }

    fn has_current_account_evidence(&self) -> bool {
        self.generation.load(Ordering::Acquire) != 0
            && self.health.lock().is_ok_and(|health| health.as_ref().is_some_and(TraderHealth::is_current))
    }

    fn begin_shutdown(&mut self) {
        self.generation.store(0, Ordering::Release);
        #[cfg(unix)]
        { self.pending_recovery.get_mut().take(); }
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
        // The current read-only client implements mass reconciliation, not
        // targeted native order queries. Do not advertise unsupported queries.
        false
    }

    fn provides_bulk_position_coverage(&self, _: nautilus_model::identifiers::InstrumentId) -> bool {
        // No strategy-level granular position snapshot is available. An
        // absent report must not be interpreted as a flat position.
        false
    }

    async fn generate_order_status_report(&self, _: &GenerateOrderStatusReport)
        -> Result<Option<OrderStatusReport>> {
        bail!("CTP targeted order status reports are not implemented")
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

            let may_recover_empty = self
                .cache
                .try_borrow()
                .is_ok_and(|cache| reconciliation::ensure_cache_flat(&cache, self.account_id(), self.client_id).is_ok());
            // A retained identity is not evidence of an empty account even
            // if Core is currently flat. Do not use the legacy auto-reopen path.
            #[cfg(unix)]
            let may_recover_empty = may_recover_empty && !self.needs_identity_recovery();
            self.empty_recovery_allowed
                .store(may_recover_empty, Ordering::Release);
            *self
                .recovery_baseline
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP recovery baseline unavailable"))? = None;
            let worker = TraderWorker {
                config: config.clone(),
                native_slot: self.native_slot.clone(),
                client_id: self.client_id,
                emitter: self.emitter.clone(),
                generation: Arc::clone(&self.generation),
                health: Arc::clone(&self.health),
                account_status: Arc::clone(&self.account_status),
                empty_recovery_allowed: Arc::clone(&self.empty_recovery_allowed),
                recovery_baseline: Arc::clone(&self.recovery_baseline),
                #[cfg(unix)]
                identity_recovery: self.needs_identity_recovery(),
                #[cfg(not(unix))]
                identity_recovery: false,
            };
            let status = FrontStatus::new(self.client_id, self.venue(), "ctp-trader");
            *self
                .account_status
                .lock()
                .map_err(|_| anyhow::anyhow!("CTP account status unavailable"))? =
                Some(status.child("ctp-trader-account".into()));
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
        { self.pending_recovery.try_borrow_mut().context("CTP recovery proof is busy")?.take(); }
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
        #[cfg(unix)]
        if self.needs_identity_recovery() {
            let owner = self.intent_owner.as_ref().context("Missing CTP intent owner")?;
            let stored = owner.load_settled_history(&coverage.login_trading_day)?;
            let history = select_settled_history(stored.as_ref(), self.config.settled_execution_history.as_ref())?;
            let fees = owner.settled_fees(&coverage.login_trading_day, &self.config.settled_trade_fees)?;
            let proof = reconciliation::virtual_recovery::build_with_history(
                coverage, &cache, self.client_id, self.account_id(),
                &fees, owner, &self.config.exchanges, history,
            )?;
            ensure!(self.generation.load(Ordering::Acquire) == generation && self.has_current_account_evidence(),
                "CTP Trader session or evidence changed before identity reconciliation");
            let report = proof.report()?.clone();
            *self.pending_recovery.try_borrow_mut().context("CTP recovery proof is busy")? =
                Some((generation, proof));
            // Do not publish a legacy RecoveryBaseline or mark account
            // reconciled just because a report was generated. The worker
            // cannot observe Core apply. All command methods remain read-only.
            return Ok(Some(report));
        }
        let report = reconciliation::build_mass_status(
            coverage,
            &cache,
            self.client_id,
            self.account_id(),
            self.venue(),
            &self.config.settled_trade_fees,
            self.config.settled_execution_history.as_ref(),
        )?;
        reconciliation::ensure_cache_covered(&cache, &report)?;
        ensure!(
            self.generation.load(Ordering::Acquire) == generation && self.has_current_account_evidence(),
            "CTP Trader session or evidence changed before reconciliation"
        );
        let baseline = RecoveryBaseline::new(&report, &cache)?;
        *self
            .recovery_baseline
            .lock()
            .map_err(|_| anyhow::anyhow!("CTP recovery baseline unavailable"))? = Some(baseline);
        if let Ok(mut status) = self.account_status.lock()
            && self.has_current_account_evidence()
            && let Some(status) = status.as_mut()
        {
            status.update(true);
        }
        Ok(Some(report))
    }

    fn submit_order(&self, _: SubmitOrder) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn submit_order_list(&self, _: SubmitOrderList) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn modify_order(&self, _: ModifyOrder) -> Result<()> {
        bail!("CTP execution is read-only")
    }

    fn cancel_order(&self, _: CancelOrder) -> Result<()> {
        bail!("CTP execution is read-only")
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
        ensure!(generation != 0 && self.has_current_account_evidence(),
            "CTP account refresh requires a current read-only session");
        self.worker_requests.as_ref().context("CTP Trader is not connected")?
            .try_send(WorkerRequest::QueryAccount {
                generation,
                command_id: command.command_id,
            })?;
        Ok(())
    }

    fn query_order(&self, _: QueryOrder) -> Result<()> {
        bail!("CTP order queries are not available in the read-only bootstrap")
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nautilus_common::cache::Cache;
    use nautilus_model::{
        enums::{OrderSide, OrderStatus},
        types::Quantity,
    };
    use rstest::rstest;
    use rust_decimal::Decimal;

    use super::*;
    use crate::{
        common::enums::CtpExchange,
        common::parse::{CtpInstrument, parse_future},
        config::{CtpCredentials, CtpFrontConfig, CtpTraderConfig},
        ctp_api::{CtpOrderSide, ExecutionCoverage, Offset, OrderSnapshot, OrderState},
    };

    #[cfg(unix)]
    #[tokio::test]
    async fn configured_intent_owner_requires_explicit_initialization_and_excludes_peer() {
        use crate::config::CtpIntentStoreConfig;
        let parent = tempfile::tempdir().unwrap();
        let directory = parent.path().join("account");
        let config = CtpExecutionClientConfig {
            trader: CtpTraderConfig {
                front: CtpFrontConfig {
                    library: "unused".into(), addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "0000".into(), user_id: "investor".into(), password: "test".into(),
                },
                authentication: None,
            },
            exchanges: vec![CtpExchange::Shfe],
            account_id: AccountId::from("CTP-TEST"),
            investor_id: "investor".into(), native_account_id: "funds".into(),
            connect_timeout: Duration::from_secs(1),
            rate_instruments: vec![], settled_trade_fees: vec![], settled_execution_history: None,
            intent_store: Some(CtpIntentStoreConfig { namespace: "fixture".into(), directory: directory.clone() }),
        };
        let trader = TraderId::from("TESTER-001");
        let client_id = ClientId::from("CTP");
        let build = || CtpExecutionClient::new(trader, client_id,
            CacheView::new(Rc::new(RefCell::new(Cache::default()))), config.clone()).unwrap();
        let mut first = build();
        let mut peer = build();
        assert!(first.acquire_intent_owner().is_err());
        assert!(!directory.exists());
        config.initialize_intent_store(trader, client_id).unwrap();
        assert!(config.initialize_intent_store(trader, client_id).is_err());
        first.acquire_intent_owner().unwrap();
        first.acquire_intent_owner().unwrap();
        assert!(peer.acquire_intent_owner().is_err());
        first.begin_shutdown();
        assert!(peer.acquire_intent_owner().is_err());
        first.disconnect().await.unwrap();
        peer.acquire_intent_owner().unwrap();
    }

    #[rstest]
    #[case::empty(0, 0, CtpExchange::Dce, false, true)]
    #[case::one_unfilled_order(1, 0, CtpExchange::Dce, false, true)]
    #[case::duplicate(2, 0, CtpExchange::Dce, false, false)]
    #[case::partial_fill(1, 1, CtpExchange::Dce, false, false)]
    #[case::missing_other_exchange_definition(1, 0, CtpExchange::Shfe, false, false)]
    #[case::two_markets_one_account(2, 0, CtpExchange::Dce, true, true)]
    #[tokio::test]
    async fn startup_report_requires_complete_consistent_queries(
        #[case] rows: usize,
        #[case] traded: i32,
        #[case] exchange: CtpExchange,
        #[case] with_peer: bool,
        #[case] succeeds: bool,
    ) {
        let account_id = AccountId::from("CTP-TEST");
        let mut cache = Cache::default();
        let instrument = parse_future(
            CtpInstrument {
                instrument_id: "m2701",
                exchange_id: "DCE",
                product_id: "m",
                product_class: "1",
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            UnixNanos::default(),
            UnixNanos::default(),
        )
        .unwrap();
        cache.add_instrument(instrument.into()).unwrap();
        if with_peer {
            let peer = parse_future(
                CtpInstrument {
                    instrument_id: "rb2701",
                    exchange_id: "SHFE",
                    product_id: "rb",
                    product_class: "1",
                    open_date: "20260102",
                    expire_date: "20270115",
                    volume_multiple: 10,
                    price_tick: Decimal::ONE,
                },
                UnixNanos::default(),
                UnixNanos::default(),
            ).unwrap();
            cache.add_instrument(peer.into()).unwrap();
        }
        let mut client = CtpExecutionClient::new(
            TraderId::from("TEST-001"),
            ClientId::from("CTP"),
            CacheView::new(Rc::new(RefCell::new(cache))),
            CtpExecutionClientConfig {
                trader: CtpTraderConfig {
                    front: CtpFrontConfig {
                        library: "unused".into(),
                        addresses: vec!["tcp://127.0.0.1:1".to_owned()],
                        production_mode: false,
                    },
                    credentials: CtpCredentials {
                        broker_id: "test".to_owned(),
                        user_id: "test".to_owned(),
                        password: "test".into(),
                    },
                    authentication: None,
                },
                exchanges: vec![CtpExchange::Dce],
                account_id,
                investor_id: "investor".into(),
                native_account_id: "funds".into(),
                connect_timeout: Duration::from_secs(1),
                rate_instruments: Vec::new(),
                settled_trade_fees: Vec::new(),
                settled_execution_history: None,
                intent_store: None,
            },
        )
        .unwrap();
        assert!(client.generate_mass_status(None).await.is_err());

        let (queries, mut requests) = mpsc::channel(1);
        client.worker_requests = Some(queries);
        client.generation.store(1, Ordering::Release);
        *client.health.lock().unwrap() = Some(TraderHealth::for_test());
        // Even a queryable session cannot provide independent granular
        // reports. Verify the public trait contract before using the native
        // request channel: unsupported is not a successful empty snapshot.
        let instrument = "m2701.DCE".parse().unwrap();
        let uuid = nautilus_core::UUID4::new();
        let ts = UnixNanos::default();
        assert!(!client.supports_order_status_query(instrument));
        assert!(!client.provides_bulk_position_coverage(instrument));
        assert!(client.generate_order_status_report(&GenerateOrderStatusReport::new(
            uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
        assert!(client.generate_order_status_reports(&GenerateOrderStatusReports::new(
            uuid, ts, true, Some(instrument), None, None, None, None)).await.is_err());
        assert!(client.generate_fill_reports(GenerateFillReports::new(
            uuid, ts, Some(instrument), None, None, None, None, None)).await.is_err());
        assert!(client.generate_position_status_reports(&GeneratePositionStatusReports::new(
            uuid, ts, Some(instrument), None, None, None, None)).await.is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        // QueryAccount is a standard asynchronous command, not a mass report.
        let query = QueryAccount::new(client.trader_id, Some(client.client_id),
            account_id, uuid, ts, None, None);
        let mut foreign = query.clone();
        foreign.account_id = AccountId::from("CTP-OTHER");
        assert!(client.query_account(foreign).is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        client.query_account(query.clone()).unwrap();
        // The bounded worker queue cannot silently accept a second command.
        assert!(client.query_account(query.clone()).is_err());
        match requests.try_recv().unwrap() {
            WorkerRequest::QueryAccount { generation, command_id } => {
                assert_eq!(generation, 1);
                assert_eq!(command_id, uuid);
            }
            _ => panic!("unexpected worker request"),
        }
        let (report, ()) = tokio::join!(client.generate_mass_status(None), async {
            let WorkerRequest::Coverage(reply) = requests.recv().await.unwrap()
                else { panic!("unexpected private snapshot request") };
            let orders = (0..rows)
                .map(|index| OrderSnapshot {
                    local: crate::ctp_api::LocalOrderIdentity::default(),
                    order_status: b'3' as i8,
                    order_submit_status: b'3' as i8,
                    exchange: Ok(if with_peer && index == 1 { CtpExchange::Shfe } else { exchange }),
                    instrument: if with_peer && index == 1 { "rb2701" } else { "m2701" }.into(),
                    system_id: "123".into(),
                    side: Some(CtpOrderSide::Sell),
                    state: Some(OrderState::Resting),
                    offset: Some(Offset::Open),
                    is_speculative_limit_day: true,
                    quantity: 2,
                    traded,
                    remaining: 2 - traded,
                    price: Some(Decimal::from(3238)),
                    insert_date: "20261113".into(),
                    insert_time: "21:00:00".into(),
                    cancel_time: String::new(),
                    trading_day: "20261116".into(),
                })
                .collect();
            assert!(
                reply
                    .response
                    .send(Ok(ExecutionCoverage::for_test(
                        "20261116".into(),
                        Vec::new(),
                        orders,
                        Vec::new(),
                        TraderHealth::for_test(),
                    )))
                    .is_ok()
            );
        });
        if !succeeds {
            assert!(report.is_err());
            return;
        }
        let report = report.unwrap().unwrap();
        assert_eq!(report.account_id, account_id);
        assert_eq!(report.client_id, ClientId::from("CTP"));
        assert_eq!(report.venue, Venue::from("CTP"));
        let orders = report.order_reports();
        assert_eq!(orders.len(), rows);
        if with_peer {
            // SHFE is not a configured command route. It still belongs to
            // the account and must appear in the complete recovery report.
            assert!(orders.values().any(|order| order.instrument_id.to_string() == "rb2701.SHFE"));
            assert!(orders.values().all(|order| order.account_id == account_id));
        }
        if let Some(order) = orders.values().find(|order| order.instrument_id.to_string() == "m2701.DCE") {
            assert_eq!(order.venue_order_id.as_str(), "m2701.DCE:20261116:123");
            assert_eq!(order.ts_accepted.as_u64(), 1_794_574_800_000_000_000);
            assert_eq!(order.order_status, OrderStatus::Accepted);
            assert_eq!(order.order_side, Some(OrderSide::Sell));
            assert_eq!(order.filled_qty, Quantity::from(0));
            assert!(order.client_order_id.is_none());
        }
        assert!(report.fill_reports().is_empty());
        assert!(report.position_reports().is_empty());
        let callback_health = client.health.lock().unwrap().clone().unwrap();
        assert!(client.is_connected());
        callback_health.mark_private_update_for_test();
        assert!(client.is_connected());
        assert!(!client.has_current_account_evidence());
        assert!(client.query_account(query).is_err());
        assert!(matches!(requests.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert!(client.get_account().is_none());
        assert!(client.generate_mass_status(None).await.is_err());
    }
}
