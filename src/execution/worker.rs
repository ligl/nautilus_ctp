//! Trader recovery with a separate SDK handle and callback queue per generation.

mod availability;

use std::collections::HashSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, ensure};
use nautilus_common::live::dst::time;
use nautilus_live::execution::{context::OrderContext, emitter::ExecutionEventEmitter};
use nautilus_model::{identifiers::{InstrumentId, VenueOrderId}, instruments::{Instrument, InstrumentAny}};
use nautilus_common::messages::ExecutionReport;
use tokio::sync::{mpsc, oneshot};

use super::{account::{self, AccountProjection}, commands::{self, CancelIntent, CommandAttempts, PreparedOrder}, orders::LocalOrders, inventory::PhysicalAvailability, reports};
use nautilus_common::messages::execution::CancelOrder;
use crate::{
    common::{exchange_rules::MarketDepth, reconnect::{FrontStatus, front_backoff}},
    config::CtpExecutionClientConfig,
    ctp_api::{ExecutionCoverage, NativeFrontSlot, NativeReleaseError, OrderSnapshot, ReportBatch, ReportQuery, ReportRows, TraderSessionEvidence, TraderSession},
};

pub(super) struct CoverageRequest {
    pub generation: u64,
    pub response: oneshot::Sender<Result<(ExecutionCoverage, Option<Arc<crate::ctp_api::CommissionRateObservations>>)>>,
}

pub(super) struct Observation<T> {
    pub value: T,
    pub cancellations: reports::CancelTimes,
}

impl<T> From<T> for Observation<T> {
    fn from(value: T) -> Self {
        Self { value, cancellations: Default::default() }
    }
}

/// Keep one validated cancellation inline. A real batch retains its
/// original owned Vec and a single bounded worker queue reservation; map
/// each member to the admitted native intent lazily, without another allocation.
pub(super) enum CancelCommands {
    One(CancelIntent),
    Batch(Vec<CancelOrder>),
}

impl CancelCommands {
    pub(super) fn is_empty(&self) -> bool {
        matches!(self, Self::Batch(commands) if commands.is_empty())
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = CancelIntent> + '_ {
        let (one, batch) = match self {
            Self::One(command) => (Some(*command), &[][..]),
            Self::Batch(commands) => (None, commands.as_slice()),
        };
        one.into_iter().chain(batch.iter().map(CancelIntent::from))
    }

    fn into_iter(self) -> impl Iterator<Item = CancelIntent> {
        let (one, batch) = match self {
            Self::One(command) => (Some(command), Vec::new()),
            Self::Batch(commands) => (None, commands),
        };
        one.into_iter().chain(batch.into_iter().map(CancelIntent::from))
    }
}

pub(super) struct NativeCommandSeed {
    pub scope: Vec<InstrumentId>,
    pub blocked: HashSet<InstrumentId>,
    pub unknown_fee: bool,
    pub instruments: Vec<InstrumentId>,
    pub physical: Option<super::inventory::PhysicalInventory>,
}

pub(super) enum WorkerRequest {
    Coverage(CoverageRequest),
    Report { generation: u64, query: ReportQuery, include_cancellations: bool,
        response: oneshot::Sender<Result<Observation<ReportBatch>>> },
    InstallRoutes { generation: u64, coverage: Box<ExecutionCoverage>, seed: NativeCommandSeed,
        response: oneshot::Sender<Result<()>> },
    Submit { generation: u64, prepared: PreparedOrder },
    SubmitList { generation: u64, prepared: Vec<PreparedOrder> },
    Cancel { generation: u64, commands: CancelCommands },
    QueryOrders {
        generation: u64,
        instrument: InstrumentId,
        raw_symbol: String,
        venue: VenueOrderId,
        trading_day: String,
        response: oneshot::Sender<Result<Observation<Vec<OrderSnapshot>>>>,
    },
    QueryPending {
        generation: u64,
        context: OrderContext,
        definition: InstrumentAny,
        response: Option<oneshot::Sender<Result<nautilus_model::reports::OrderStatusReport>>>,
        command_id: nautilus_core::UUID4,
    },
    QueryOrder {
        generation: u64,
        definition: InstrumentAny,
        venue: VenueOrderId,
        trading_day: String,
        context: OrderContext,
        expected_depth: Option<MarketDepth>,
        expected_offset: commands::NativeOffsetConstraint,
        command_id: nautilus_core::UUID4,
    },
    QueryAccount {
        generation: u64,
        command_id: nautilus_core::UUID4,
    },
}

// Only read-only/pre-send futures are passed here. None means the future
// was dropped before its result was used, never that a native send failed.
async fn before_shutdown<T>(
    shutdown: &mut (impl Future<Output = ()> + Unpin),
    operation: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = &mut *shutdown => None,
        result = operation => Some(result),
    }
}

// Close rejects new reservations, but an outstanding synchronous permit
// may still enqueue. recv() reaches None only after those permits and all
// buffered requests are gone. The outer TaskGroup retains its shutdown bound.
async fn drain_closed_requests<T>(requests: &mut mpsc::Receiver<T>,
    mut deny: impl FnMut(T) -> Result<()>) -> Result<()> {
    requests.close();
    let mut first = None;
    while let Some(request) = requests.recv().await {
        if let Err(error) = deny(request) {
            log::warn!("CTP queued command denial failed: {error:#}");
            if first.is_none() { first = Some(error); }
        }
    }
    match first {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

// Finite per-worker service recovery budget, not a broker schedule.
const READ_ONLY_RECONNECT_ATTEMPTS: usize = 3;

/// One deadline on the existing worker; never enqueue a backlog of missed polls.
fn next_account_poll(now: time::Instant, interval: Option<std::time::Duration>) -> Option<time::Instant> {
    interval.and_then(|interval| now.checked_add(interval))
}

fn account_refresh_deadline(
    active: bool, changed: bool, poll: Option<time::Instant>, next_query: time::Instant,
) -> Option<time::Instant> {
    if !active { return None; }
    // A configured interval coalesces activity into the periodic refresh.
    // Without an interval retain activity-driven reported-account updates.
    poll.map(|due| due.max(next_query))
        .or_else(|| changed.then_some(next_query))
}

/// Direct order queries have no Core-thread task finalizer. Validate the
/// local observation cut before projection and again before returning or
/// enqueueing its result. This is not an atomic remote snapshot or Core ACK.
fn ensure_order_query_cut(
    current: &AtomicU64,
    epoch: u64,
    evidence: &TraderSessionEvidence,
    revision: (u64, u64),
    routes: &super::routing::ExecutionRoutes,
) -> Result<()> {
    routes.ensure_healthy(epoch)?;
    ensure!(epoch != 0 && current.load(Ordering::Acquire) == epoch
        && evidence.is_transport_valid() && evidence.activity_revision() == revision,
        "CTP order query evidence changed");
    Ok(())
}

/// Nonzero native generations are monotonically allocated for this client;
/// zero is reserved for disconnected admission. Exhaustion cannot wrap.
pub(super) fn allocate_generation(sequence: &AtomicU64) -> Result<u64> {
    sequence.try_update(Ordering::AcqRel, Ordering::Acquire, |old| old.checked_add(1))
        .map(|old| old + 1).map_err(|_| anyhow!("CTP Trader native generation exhausted"))
}

pub(super) struct TraderWorker {
    pub config: CtpExecutionClientConfig,
    pub native_slot: NativeFrontSlot,
    pub emitter: ExecutionEventEmitter,
    pub generation: Arc<AtomicU64>,
    pub generation_sequence: Arc<AtomicU64>,
    pub session_evidence: Arc<Mutex<Option<TraderSessionEvidence>>>,
    pub execution_routes: Arc<super::routing::ExecutionRoutes>,
    pub rates: Option<Arc<crate::ctp_api::CommissionRateObservations>>,
    pub local_orders: LocalOrders,
    pub physical: Option<PhysicalAvailability>,
    pub attempts: CommandAttempts,
    pub baseline_day: Option<String>,
    pub command_scope: Vec<InstrumentId>,
    pub blocked_commands: HashSet<InstrumentId>,
    pub unknown_fee: bool,
    pub pending_local: usize,
}

/// Successful bootstrap returns the reported account and separate immutable
/// rate observations for the worker which owns this generation.
pub(super) async fn open_account(
    config: &CtpExecutionClientConfig,
    native_slot: &NativeFrontSlot,
) -> Result<(TraderSession, AccountProjection, Option<Arc<crate::ctp_api::CommissionRateObservations>>)> {
    let mut session =
        TraderSession::connect(&config.trader, config.connect_timeout, native_slot).await?;
    let result: Result<_> = async {
        let snapshot = session.bind_account(
            &config.investor_id, &config.native_account_id, config.connect_timeout,
        ).await?;
        let mut account = account::project(snapshot)?;
        let rates = if config.rate_instruments.is_empty() {
            None
        } else {
            let facts = session.query_commission_facts(&config.rate_instruments, config.connect_timeout).await?;
            account.attach_rate_diagnostics(&facts)?;
            Some(Arc::new(facts))
        };
        Ok((account, rates))
    }.await;
    match result {
        Ok((account, rates)) => Ok((session, account, rates)),
        Err(error) => {
            // The host ExecutionEngine aggregates connection failures without
            // their causes. Preserve the adapter's rejection before releasing
            // the session; no native account rows or credentials are logged.
            log::error!("CTP account bootstrap failed: {error:#}");
            session
                .close()
                .await
                .with_context(|| format!("CTP account bootstrap failed: {error:#}"))?;
            Err(error)
        }
    }
}

impl TraderWorker {
    pub async fn run(
        mut self,
        mut session: TraderSession,
        mut requests: mpsc::Receiver<WorkerRequest>,
        status: &mut FrontStatus,
        mut epoch: u64,
        shutdown: impl Future<Output = ()>,
    ) -> Result<()> {
        let mut reconnect_attempts = 0;
        let mut backoff = front_backoff()?;
        status.update(true);
        tokio::pin!(shutdown);
        loop {
            // serve owns command completion. Do not drop its entire future
            // while it owns a dequeued native command.
            let result = self.serve(&mut session, &mut requests, epoch, &mut shutdown).await;
            self.generation.store(0, Ordering::Release);
            if let Err(error) = self.invalidate_availability() {
                log::warn!("CTP close availability invalidation could not be delivered: {error:#}");
            }
            status.update(false);
            // A normal stop and an unrecoverable execution fault both end
            // command ownership. Queued commands have not reached the SDK;
            // return their standard failure events rather than silently drop
            // orders that the Core already marked dispatched.
            // Once private reports are delivered, a lost session requires
            // standard reconciliation before a new private route is opened.
            // Do not silently resume after dropping unresolved economic facts.
            if result.is_ok() || self.physical.is_some() || self.execution_routes.is_active(epoch)
                || self.execution_routes.ensure_healthy(epoch).is_err() {
                let pending = self.deny_unsent_requests(&mut requests).await;
                let release = session.close().await;
                if let Err(error) = result {
                    if let Err(drain_error) = pending {
                        log::error!("CTP unsent command denial failed: {drain_error:#}");
                    }
                    release.with_context(|| format!("CTP Trader failed before release: {error:#}"))?;
                    return Err(error);
                }
                release?;
                return pending;
            }
            let error = result.expect_err("nonterminal Trader exit requires a transport error");
            log::warn!("CTP Trader session lost: {error:#}");
            session.close().await?;
            // Read-only transport recovery is not execution recovery.
            // Never wait indefinitely for another broker service window.
            loop {
                ensure!(reconnect_attempts < READ_ONLY_RECONNECT_ATTEMPTS,
                    "CTP Trader read-only reconnect budget exhausted; restart the LiveNode");
                reconnect_attempts += 1;
                tokio::select! {
                    biased;
                    _ = &mut shutdown => return Ok(()),
                    _ = time::sleep(backoff.next_duration()) => {}
                }
                let attempt = tokio::select! {
                    biased;
                    _ = &mut shutdown => return Ok(()),
                    result = self.reopen() => result,
                };
                match attempt {
                    Ok((new_session, account, rates)) => {
                        // No report route was active. Reopen only transport
                        // and reported account; Core startup mass remains
                        // the sole owner of execution reconciliation.
                        let new_epoch = allocate_generation(&self.generation_sequence);
                        let bootstrap = (|| -> Result<u64> {
                            let epoch = new_epoch?;
                            let session_evidence = new_session.session_evidence();
                            ensure!(session_evidence.initial_evidence_unchanged(), "CTP reconnected account evidence changed during bootstrap");
                            self.emitter.try_emit_account_state(
                                vec![account.balance], vec![account.margin], true,
                                account.received_at, Some(account.info),
                            )?;
                            *self.session_evidence.lock().map_err(|_| anyhow!("CTP Trader session evidence unavailable"))? = Some(session_evidence);
                            Ok(epoch)
                        })();
                        match bootstrap {
                            Ok(new_epoch) => {
                                self.rates = rates;
                                session = new_session;
                                epoch = new_epoch;
                                self.generation.store(epoch, Ordering::Release);
                                status.update(true);
                                log::warn!("CTP Trader transport/account reconnected; execution unavailable pending standard reconciliation");
                                break;
                            }
                            Err(error) => {
                                new_session.close().await.with_context(|| format!("CTP Trader reconnect bootstrap failed: {error:#}"))?;
                                return Err(error);
                            }
                        }
                    }
                    Err(error) => {
                        if error.downcast_ref::<NativeReleaseError>().is_some() {
                            return Err(error);
                        }
                        log::warn!("CTP Trader reconnect failed: {error:#}");
                    }
                }
            }
        }
    }

    /// The caller has already closed admission. Only queued, unconsumed
    /// commands can be denied here; previously dispatched native attempts
    /// remain unresolved until authoritative evidence determines the result.
    async fn deny_unsent_requests(&self, requests: &mut mpsc::Receiver<WorkerRequest>) -> Result<()> {
        let reason = "CTP worker ended before native send";
        drain_closed_requests(requests, |request| match request {
            WorkerRequest::Submit { prepared, .. } =>
                commands::deny_submit(&self.emitter, &prepared.context, reason),
            WorkerRequest::SubmitList { prepared, .. } =>
                commands::attempt_all(prepared, |leg| commands::deny_submit(&self.emitter, &leg.context, reason)),
            WorkerRequest::Cancel { commands, .. } =>
                commands::attempt_all(commands.into_iter(), |command| commands::deny_cancel_intent(&self.emitter, &command, reason)),
            _ => Ok(()), // Dropping response channels fails unconsumed queries.
        }).await
    }

    /// Publish the standard reported account, never an execution recovery
    /// certificate. The existing native owner also delivers private facts
    /// during pacing and collection.
    async fn refresh_report(&mut self, session: &mut TraderSession, epoch: u64) -> Result<()> {
        let session_evidence = session.session_evidence();
        ensure!(self.generation.load(Ordering::Acquire) == epoch
            && session_evidence.is_transport_valid(), "CTP account refresh requires a current session");
        let revision = session_evidence.activity_revision();
        let timeout = self.config.connect_timeout;
        let snapshot = if self.consumes_private(epoch) {
            let day = session.login_trading_day()?.to_owned();
            let mut consume = |event| self.observe_private(epoch, &day, event);
            session.refresh_account(timeout, Some(&mut consume)).await?
        } else {
            session.refresh_account(timeout, None).await?
        };
        let account = account::project(snapshot)?;
        ensure!(self.generation.load(Ordering::Acquire) == epoch
            && session_evidence.is_transport_valid() && session_evidence.activity_revision() == revision,
            "CTP account evidence changed during refresh");
        self.emitter.try_emit_account_state(
            vec![account.balance], vec![account.margin], true,
            account.received_at, Some(account.info),
        )
    }

    fn scoped_orders(&self, epoch: u64, venue: VenueOrderId, rows: Vec<OrderSnapshot>)
        -> Result<Observation<Vec<OrderSnapshot>>> {
        // Native query already checked the instrument and login trading day.
        let system = venue.as_str().rsplit(':').next().unwrap_or_default();
        let cancellations = self.execution_routes.query_cancellations(epoch,
            rows.iter().filter(|row| row.system_id == system), Some(&self.local_orders),
            nautilus_core::time::get_atomic_clock_realtime().get_time_ns())?;
        Ok(Observation { value: rows, cancellations })
    }

    async fn collect_order_rows(&mut self, session: &mut TraderSession,
        instrument: InstrumentId, raw_symbol: &str, day: &str) -> Result<Vec<OrderSnapshot>> {
        let epoch = self.generation.load(Ordering::Acquire);
        let timeout = self.config.connect_timeout;
        let local = self.ready();
        let rows = if self.consumes_private(epoch) {
            let mut consume = |event| self.observe_private(epoch, day, event);
            session.query_instrument_orders(instrument, raw_symbol, day, timeout, Some(&mut consume)).await?
        } else {
            session.query_instrument_orders(instrument, raw_symbol, day, timeout, None).await?
        };
        if local {
            self.observe_query_rows(&rows, nautilus_core::time::get_atomic_clock_realtime().get_time_ns())?;
        }
        Ok(rows)
    }

    /// Independent position/order query. No execution history query and
    /// no Core cache access in the native worker. Both collections must
    /// remain in one unchanged local observation window.
    async fn refresh_physical(&mut self, session: &mut TraderSession, epoch: u64) -> Result<()> {
        let day = session.login_trading_day()?.to_owned();
        let session_evidence = session.session_evidence();
        let revision = session_evidence.activity_revision();
        let timeout = self.config.connect_timeout;
        ensure!(self.needs_physical_refresh() && self.report_refresh_safe(epoch),
            "CTP physical refresh has unresolved native activity");
        let (positions, orders) = {
            let mut consume = |event| self.observe_private(epoch, &day, event);
            let positions = session.collect_report(ReportQuery::Positions, timeout, Some(&mut consume)).await?;
            let orders = session.collect_report(ReportQuery::Orders(None), timeout, Some(&mut consume)).await?;
            (positions, orders)
        };
        ensure!(positions.trading_day == day && orders.trading_day == day
            && self.generation.load(Ordering::Acquire) == epoch && session_evidence.is_transport_valid()
            && session_evidence.activity_revision() == revision,
            "CTP physical refresh crossed native activity or session scope");
        let ReportRows::Positions(mut positions) = positions.rows else { return Err(anyhow!("CTP unexpected physical position response")); };
        let observed = orders.observed;
        let ReportRows::Orders(mut orders) = orders.rows else { return Err(anyhow!("CTP unexpected physical order response")); };
        // Rebase the same native command scope as startup. Unknown identity
        // remains an error candidate rather than silently proving absence.
        positions.retain(|row| self.physical_row_in_scope(epoch, &row.instrument, &row.exchange));
        orders.retain(|row| self.physical_row_in_scope(epoch, &row.instrument, &row.exchange));
        let physical_rows = super::inventory::project_close_rows(&day, &positions, &orders,
            |raw, exchange| self.execution_routes.resolve_native(epoch, raw, exchange))?;
        ensure!(self.generation.load(Ordering::Acquire) == epoch
            && session_evidence.is_transport_valid() && session_evidence.activity_revision() == revision
            && self.report_refresh_safe(epoch),
            "CTP physical evidence changed before rebase");
        self.install_physical_refresh(&day, &orders, &physical_rows, observed)
    }

    /// A dequeued submit is either denied locally or synchronously handed
    /// off to the SDK. There is no query or async preparation on this path.
    fn submit_one(&mut self, session: &mut TraderSession, epoch: u64,
        generation: u64, prepared: PreparedOrder) -> Result<()> {
        // begin_shutdown closes generation admission before signalling the
        // worker. Check every member of a batch, not only its first member.
        if self.physical.is_none() || generation != epoch
            || self.generation.load(Ordering::Acquire) != epoch
            || !session.session_evidence().is_transport_valid()
            || self.execution_routes.ensure_healthy(epoch).is_err()
        {
            return commands::deny_submit(&self.emitter, &prepared.context, "CTP execution unavailable before send");
        }
        if !self.command_allowed(prepared.instrument.id()) {
            return commands::deny_submit(&self.emitter, &prepared.context, "CTP native command scope unavailable");
        }
        self.submit(session, prepared)
    }

    async fn serve(
        &mut self,
        session: &mut TraderSession,
        requests: &mut mpsc::Receiver<WorkerRequest>,
        epoch: u64,
        shutdown: &mut (impl Future<Output = ()> + Unpin),
    ) -> Result<()> {
        // Preserve cancellation of read-only queries/refreshes without
        // cancelling the enclosing command owner. Dropping their response
        // sender signals failure, as before; no order outcome is invented.
        macro_rules! read_until_stop {
            ($operation:expr) => {
                match before_shutdown(shutdown, $operation).await {
                    Some(result) => result,
                    None => return Ok(()),
                }
            };
        }
        // One worker-local attempt cursor, not a balance cache. When an
        // interval is configured, activity does not accelerate that cadence.
        // Otherwise it coalesces into one paced refresh. Never retry the same rejected
        // observation in a tight loop or refresh an inactive generation.
        // These handles and the login day belong to this native session;
        // serve exits before any replacement session is installed.
        let session_evidence = session.session_evidence();
        let login_day = session.login_trading_day()?.to_owned();
        let mut last_attempt = session_evidence.activity_revision();
        let mut next_poll = next_account_poll(time::Instant::now(), self.config.account_refresh_interval);
        let mut last_physical_attempt = None;
        let timeout = self.config.connect_timeout;
        loop {
            let report_active = self.execution_routes.healthy_active(epoch)?;
            if report_active {
                // Before installation, isolated private facts remain
                // retained; no early external or tracked classification.
                // Once ready, drain retained facts before sleeping.
                if self.ready() || self.physical.is_none() {
                    session.consume_private_events(|event| self.observe_private(epoch, &login_day, event))?;
                }
            }
            let account_active = self.generation.load(Ordering::Acquire) == epoch
                && self.consumes_private(epoch);
            let auto_physical = self.generation.load(Ordering::Acquire) == epoch
                && self.needs_physical_refresh() && self.report_refresh_safe(epoch)
                && last_physical_attempt != Some(session_evidence.activity_revision());
            let next_query = session.next_query_at();
            let account_deadline = account_refresh_deadline(account_active,
                session_evidence.activity_revision() != last_attempt, next_poll, next_query);
            let refresh_deadline = if auto_physical { next_query }
                else { account_deadline.unwrap_or(next_query) };
            tokio::select! {
                biased;
                _ = &mut *shutdown => return Ok(()),
                result = session.wait_for_private_activity() => {
                    result?;
                    // Drain only after report/native ownership is
                    // installed, at the top of the loop. Before that the
                    // native callback queue retains unclassified facts.
                },
                () = self.execution_routes.wait_change() => {},
                request = requests.recv() => {
                    let Some(request) = request else { return Ok(()) };
                    let request = match request {
                        WorkerRequest::Coverage(request) => request,
                        WorkerRequest::Report { generation, query, include_cancellations, response } => {
                            let had_native_coverage = self.ready();
                            let result = if generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch
                                && session_evidence.is_transport_valid()
                            {
                                if self.consumes_private(epoch) {
                                    let day = session.login_trading_day()?.to_owned();
                                    let mut consume = |event| self.observe_private(epoch, &day, event);
                                    read_until_stop!(session.collect_report(query, timeout, Some(&mut consume)))
                                } else {
                                    read_until_stop!(session.collect_report(query, timeout, None))
                                }
                            } else {
                                Err(anyhow!("CTP report query belongs to an unavailable or expired session"))
                            };
                            let result = result.and_then(|batch| {
                                let mut observation = Observation::from(batch);
                                if matches!(observation.value.rows, ReportRows::Trades(_)) {
                                    observation.value.rates.clone_from(&self.rates);
                                }
                                if include_cancellations && let ReportRows::Orders(rows) = &observation.value.rows {
                                    observation.cancellations = self.execution_routes.query_cancellations(epoch,
                                        rows.iter().map(|row| row.order()), Some(&self.local_orders), observation.value.observed)?;
                                }
                                Ok(observation)
                            });
                            let _ = response.send(result);
                            // Read-only reports do not need native command readiness.
                            // A newly invalidated active native coverage still ends the
                            // isolated trading worker, as on other query paths.
                            ensure!(session_evidence.is_transport_valid()
                                && (!had_native_coverage || self.ready()),
                                "CTP report query lost transport or active native coverage");
                            continue;
                        },
                        WorkerRequest::InstallRoutes { generation, coverage, seed, response } => {
                            let result = (|| -> Result<()> {
                                ensure!(generation == epoch && self.generation.load(Ordering::Acquire) == epoch
                                    && session.session_evidence().initial_evidence_unchanged(), "CTP startup baseline session or activity changed");
                                self.install_routes(session, &coverage, seed)
                            })();
                            let failure = result.as_ref().err().map(|error| format!("{error:#}"));
                            let _ = response.send(result);
                            if let Some(failure) = failure {
                                self.generation.store(0, Ordering::Release);
                                return Err(anyhow!(failure));
                            }
                            continue;
                        },
                        WorkerRequest::Submit { generation, prepared } => {
                            self.submit_one(session, epoch, generation, prepared)?;
                            continue;
                        },
                        WorkerRequest::SubmitList { generation, prepared } => {
                            // One bounded worker request; each original Core order
                            // receives its own result. No atomic SDK list guarantee.
                            let mut legs = prepared.into_iter();
                            while let Some(leg) = legs.next() {
                                match self.submit_one(session, epoch, generation, leg) {
                                    Ok(()) => {}
                                    Err(error) => {
                                        // The current member may already be handed off.
                                        // Only the remaining suffix is definitely unsent.
                                        if let Err(denied) = commands::attempt_all(legs, |unsent|
                                            commands::deny_submit(&self.emitter, &unsent.context, "CTP list interrupted before native send")) {
                                            log::warn!("CTP interrupted list denial failed: {denied:#}");
                                        }
                                        return Err(error);
                                    }
                                }
                            }
                            continue;
                        },
                        WorkerRequest::Cancel { generation, commands } => {
                            let mut commands = commands.into_iter();
                            while let Some(command) = commands.next() {
                                let result = if self.physical.is_some()
                                    && generation == epoch
                                    && self.generation.load(Ordering::Acquire) == epoch
                                    && session_evidence.is_transport_valid()
                                    && self.execution_routes.ensure_healthy(epoch).is_ok()
                                    && self.command_allowed(command.instrument_id)
                                {
                                    self.cancel(session, epoch, command)
                                } else {
                                    commands::deny_cancel_intent(&self.emitter, &command, "CTP execution unavailable before send")
                                };
                                if let Err(error) = result {
                                    // A send/hand-off failure is not a terminal
                                    // result for that member. Never retry it.
                                    // Remaining members have not reached SDK.
                                    if let Err(denied) = commands::attempt_all(commands, |pending|
                                        commands::deny_cancel_intent(&self.emitter, &pending, "CTP cancellation batch interrupted before send")) {
                                        log::warn!("CTP interrupted cancellation denial failed: {denied:#}");
                                    }
                                    return Err(error);
                                }
                            }
                            continue;
                        },
                        WorkerRequest::QueryOrders { generation, instrument, raw_symbol, trading_day, venue, response } => {
                            let had_native_coverage = self.ready();
                            let result = if generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch
                                && session_evidence.is_transport_valid()
                            {
                                read_until_stop!(self.collect_order_rows(session, instrument, &raw_symbol, &trading_day))
                                    .and_then(|rows| self.scoped_orders(epoch, venue, rows))
                            } else {
                                Err(anyhow!("CTP order query belongs to an unavailable or expired session"))
                            };
                            let _ = response.send(result);
                            ensure!(session_evidence.is_transport_valid()
                                && (!had_native_coverage || self.ready()),
                                "CTP order query lost transport or active native coverage");
                            continue;
                        },
                        WorkerRequest::QueryPending { generation, context, definition, response, command_id } => {
                            let had_native_coverage = self.ready();
                            let result = read_until_stop!(async {
                                ensure!(generation == epoch && self.generation.load(Ordering::Acquire) == epoch
                                    && session_evidence.is_transport_valid(), "CTP pending query belongs to expired session");
                                let day = session.login_trading_day()?.to_owned();
                                ensure!(self.ready(), "CTP pending query has no local native submit owner");
                                let revision = session_evidence.activity_revision();
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                let mut consume = |event| self.observe_private(epoch, &day, event);
                                let batch = session.collect_report(
                                    ReportQuery::Orders(Some((definition.id(), definition.raw_symbol().to_string()))),
                                    timeout, Some(&mut consume)).await?;
                                let ReportRows::Orders(rows) = batch.rows else {
                                    return Err(anyhow!("CTP unexpected pending order response"));
                                };
                                ensure!(batch.trading_day == day, "CTP pending order query scope changed");
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                let report = self.project_pending_query(&context, &rows, &day, batch.observed, epoch)?;
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                Ok(report)
                            });
                            if let Some(response) = response {
                                let _ = response.send(result);
                            } else {
                                match result {
                                    Ok(report) => {
                                        self.emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report.clone())))?;
                                        self.mark_pending_report_enqueued(&report, epoch)?;
                                    }
                                    Err(error) => log::warn!("CTP pending order query {command_id} unresolved: {error:#}"),
                                }
                            }
                            ensure!(session_evidence.is_transport_valid()
                                && (!had_native_coverage || self.ready()), "CTP pending query lost native session");
                            continue;
                        },
                        WorkerRequest::QueryOrder { generation, definition, venue, trading_day, context, expected_depth, expected_offset, command_id } => {
                            let had_native_coverage = self.ready();
                            let result: Result<nautilus_model::reports::OrderStatusReport> = read_until_stop!(async {
                                ensure!(generation == epoch
                                    && self.generation.load(Ordering::Acquire) == epoch
                                    && session_evidence.is_transport_valid(),
                                    "CTP order query belongs to an unavailable or expired session");
                                let revision = session_evidence.activity_revision();
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                let rows = self.collect_order_rows(session, definition.id(),
                                    definition.raw_symbol().as_str(), &trading_day).await?;
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                let observation = self.scoped_orders(epoch, venue, rows)?;
                                let (mut report, row) = reports::project_targeted_report(
                                    self.emitter.account_id(), &definition, venue, &trading_day, &observation.value,
                                    &observation.cancellations, nautilus_core::time::get_atomic_clock_realtime().get_time_ns())?;
                                ensure!(expected_offset.accepts_report(row.offset.context("Missing native query offset")?),
                                    "CTP query offset conflicts with retained Core terms");
                                reports::project_known_order_terms(&context, &mut report)?;
                                ensure!(expected_depth.is_none_or(|depth| row.market_depth == Some(depth)),
                                    "CTP report depth conflicts with original Core intent");
                                report.client_order_id = Some(context.identity.client_order_id);
                                ensure_order_query_cut(&self.generation, epoch, &session_evidence, revision, &self.execution_routes)?;
                                Ok(report)
                            });
                            match result {
                                Ok(report) => {
                                    // Native query failure is recoverable, but losing the
                                    // Core delivery channel ends this report owner.
                                    let canceled = report.order_status == nautilus_model::enums::OrderStatus::Canceled;
                                    self.emitter.try_send_execution_report(ExecutionReport::Order(Box::new(report)))?;
                                    if canceled && self.physical.is_some() {
                                        self.mark_query_cancel_enqueued(venue, epoch)?;
                                    }
                                }
                                Err(error) => log::warn!("CTP order query {command_id} failed: {error:#}"),
                            }
                            ensure!(session_evidence.is_transport_valid()
                                && (!had_native_coverage || self.ready()),
                                "CTP order query lost transport or active native coverage");
                            continue;
                        },
                        WorkerRequest::QueryAccount { generation, command_id } => {
                            let had_native_coverage = self.ready();
                            let result = if generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch {
                                last_attempt = session_evidence.activity_revision();
                                let result = read_until_stop!(self.refresh_report(session, epoch));
                                next_poll = next_account_poll(time::Instant::now(), self.config.account_refresh_interval);
                                result
                            } else {
                                Err(anyhow!("CTP account query belongs to an unavailable or expired session"))
                            };
                            if let Err(error) = result {
                                log::warn!("CTP account query {command_id} failed: {error:#}");
                            }
                            ensure!(session_evidence.is_transport_valid()
                                && (!had_native_coverage || self.ready()),
                                "CTP account refresh lost transport or active native coverage");
                            continue;
                        },
                    };
                    if request.generation != epoch || self.generation.load(Ordering::Acquire) != epoch {
                        let _ = request.response.send(Err(anyhow!("CTP Trader query belongs to an unavailable or expired session")));
                        continue;
                    }
                    // Initial standard reconciliation is common to public
                    // reports and isolated commands. Runtime reports and
                    // physical refresh remain independent queries.
                    let result = read_until_stop!(async {
                        ensure!(!self.execution_routes.is_active(epoch),
                            "CTP initial execution coverage requires inactive report routes");
                        let coverage = session.execution_coverage(self.config.connect_timeout).await?;
                        coverage.ensure_account(&self.config.trader.credentials.broker_id,
                            &self.config.investor_id, &self.config.native_account_id)?;
                        Ok::<_, anyhow::Error>((coverage, self.rates.clone()))
                    });
                    let failure = result.as_ref().err().map(|error| format!("{error:#}"));
                    if failure.is_some() {
                        self.generation.store(0, Ordering::Release);
                    }
                    let _ = request.response.send(result);
                    if let Some(failure) = failure {
                        return Err(anyhow!(failure));
                    }
                }
                // Commands and private events outrank a background refresh
                // while waiting for the native query interval. No extra task.
                () = time::sleep_until(refresh_deadline), if account_deadline.is_some() || auto_physical => {
                    if account_deadline.is_some_and(|due| due <= time::Instant::now()) {
                        last_attempt = session_evidence.activity_revision();
                        if let Err(error) = read_until_stop!(self.refresh_report(session, epoch)) {
                            log::warn!("CTP account refresh failed: {error:#}");
                        }
                        // A failed attempt also consumes the interval; no tight polling loop.
                        next_poll = next_account_poll(time::Instant::now(), self.config.account_refresh_interval);
                    } else {
                        last_physical_attempt = Some(session_evidence.activity_revision());
                        if let Err(error) = read_until_stop!(self.refresh_physical(session, epoch)) {
                            log::warn!("CTP physical availability refresh failed: {error:#}");
                        }
                    }
                    ensure!(session_evidence.is_transport_valid()
                        && (self.physical.is_none() || self.ready()),
                        "CTP account/physical refresh lost transport or native coverage");
                }
            }
        }
    }

    async fn reopen(&self) -> Result<(TraderSession, AccountProjection, Option<Arc<crate::ctp_api::CommissionRateObservations>>)> {
        open_account(&self.config, &self.native_slot).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_cancel_and_batch_preserve_command_order() {
        use nautilus_core::{UUID4, UnixNanos};
        let make = |id: &str| CancelOrder::new(
            "TESTER-001".into(), Some("CTP".into()), "S-001".into(),
            "rb2701-XSGE.CTP".parse().unwrap(), id.into(),
            None, UUID4::new(), UnixNanos::default(), None, None, None,
        );
        let mut first = make("O-1");
        first.venue_order_id = Some("VENUE-1".into());
        let second = make("O-2");
        let expected = |command: &CancelOrder| CancelIntent {
            client_order_id: command.client_order_id,
            strategy_id: command.strategy_id,
            instrument_id: command.instrument_id,
            venue_order_id: command.venue_order_id,
            command_id: command.command_id,
        };
        assert!(std::mem::size_of::<CancelIntent>() < std::mem::size_of::<CancelOrder>());
        let one = CancelCommands::One(first.clone().into());
        assert!(!one.is_empty());
        assert!(one.iter().eq(std::iter::once(expected(&first))));
        assert!(one.into_iter().eq(std::iter::once(expected(&first))));
        let batch = CancelCommands::Batch(vec![first.clone(), second.clone()]);
        let CancelCommands::Batch(commands) = &batch else { unreachable!() };
        assert_eq!(commands.as_slice(), &[first.clone(), second.clone()]);
        assert!(batch.iter().eq([expected(&first), expected(&second)]));
        assert!(batch.into_iter().eq([expected(&first), expected(&second)]));
        let empty = CancelCommands::Batch(Vec::new());
        assert!(empty.is_empty());
        assert!(empty.into_iter().next().is_none());
    }

    #[tokio::test]
    async fn shutdown_drops_preparation_before_handoff() {
        use std::sync::atomic::AtomicBool;
        struct Witness<'a>(&'a AtomicBool);
        impl Drop for Witness<'_> {
            fn drop(&mut self) { self.0.store(true, Ordering::Release); }
        }
        let dropped = AtomicBool::new(false);
        let (started, start) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let shutdown = async { let _ = stopped.await; };
        tokio::pin!(shutdown);
        let (result, ()) = tokio::join!(
            before_shutdown(&mut shutdown, async {
                let _witness = Witness(&dropped);
                started.send(()).unwrap();
                std::future::pending::<()>().await;
            }),
            async {
                start.await.unwrap();
                stop.send(()).unwrap();
            }
        );
        assert!(result.is_none());
        assert!(dropped.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn pre_send_completion_and_ready_shutdown_have_distinct_results() {
        let mut shutdown = std::future::pending::<()>();
        assert_eq!(before_shutdown(&mut shutdown, std::future::ready(7)).await, Some(7));
        let mut shutdown = std::future::ready(());
        assert_eq!(before_shutdown(&mut shutdown, std::future::ready(7)).await, None);
    }

    #[tokio::test]
    async fn closed_queue_drains_outstanding_permit_after_delivery_failure() {
        let (sender, mut receiver) = mpsc::channel(2);
        sender.try_send(1).unwrap();
        let permit = sender.try_reserve().unwrap();
        let mut attempted = Vec::new();
        let (result, ()) = tokio::join!(
            drain_closed_requests(&mut receiver, |id| {
                attempted.push(id);
                if id == 1 { anyhow::bail!("first handoff failed"); }
                Ok(())
            }),
            async {
                sender.closed().await;
                assert!(sender.try_send(3).is_err());
                permit.send(2);
            }
        );
        assert_eq!(attempted, [1, 2]);
        assert_eq!(result.unwrap_err().to_string(), "first handoff failed");
    }

    #[test]
    fn automatic_account_refresh_is_paced_and_activity_is_coalesced_when_configured() {
        use std::time::Duration;
        let now = time::Instant::now();
        let interval = Duration::from_secs(5);
        let poll = next_account_poll(now, Some(interval));
        assert_eq!(next_account_poll(now, None), None);
        assert_eq!(account_refresh_deadline(true, false, None, now), None);
        assert_eq!(account_refresh_deadline(false, true, poll, now), None);
        assert_eq!(account_refresh_deadline(true, false, poll, now), poll);
        let paced = now + Duration::from_secs(7);
        assert_eq!(account_refresh_deadline(true, false, poll, paced), Some(paced));
        assert_eq!(account_refresh_deadline(true, true, poll, now), poll);
        assert_eq!(account_refresh_deadline(true, true, poll, paced), Some(paced));
        assert_eq!(account_refresh_deadline(true, true, None, now), Some(now));
        assert_eq!(account_refresh_deadline(false, true, None, now), None);
        assert_eq!(next_account_poll(paced, Some(interval)), Some(paced + interval));
    }

    #[test]
    fn direct_order_query_cut_rejects_stale_or_faulted_evidence() -> Result<()> {
        use nautilus_common::cache::Cache;
        use nautilus_model::{identifiers::{AccountId, ClientId, Venue}, reports::ExecutionMassStatus};
        let generation = AtomicU64::new(1);
        let routes = super::super::routing::ExecutionRoutes::default();
        let evidence = TraderSessionEvidence::for_test();
        let revision = evidence.activity_revision();
        let check = || ensure_order_query_cut(&generation, 1, &evidence, revision, &routes);
        check()?; // An inactive read-only report route is legal.
        let mass = ExecutionMassStatus::new(ClientId::from("CTP"), AccountId::from("CTP-TEST"),
            Venue::from("CTP"), nautilus_core::UnixNanos::default(), None);
        routes.activate(crate::execution::routing::RouteActivation { generation: 1, current: &generation, evidence: &evidence }, &Cache::default(), &mass, &[], &[], true)?;
        check()?;
        generation.store(2, Ordering::Release);
        assert!(check().is_err());
        generation.store(1, Ordering::Release);
        evidence.mark_private_update_for_test();
        assert!(check().is_err());
        let updated = evidence.activity_revision();
        ensure_order_query_cut(&generation, 1, &evidence, updated, &routes)?;
        routes.record_fault(1, "conflicting attribution".into());
        assert!(evidence.is_transport_valid());
        assert_eq!(evidence.activity_revision(), updated);
        assert!(ensure_order_query_cut(&generation, 1, &evidence, updated, &routes)
            .unwrap_err().to_string().contains("route invalidated"));
        let inactive = super::super::routing::ExecutionRoutes::default();
        evidence.invalidate_for_test();
        assert!(ensure_order_query_cut(&generation, 1, &evidence, updated, &inactive).is_err());
        Ok(())
    }

    #[test]
    fn native_generation_never_reuses_disconnected_or_previous_identity() {
        let sequence = AtomicU64::new(0);
        assert_eq!(allocate_generation(&sequence).unwrap(), 1);
        assert_eq!(allocate_generation(&sequence).unwrap(), 2);
        sequence.store(u64::MAX, Ordering::Release);
        assert!(allocate_generation(&sequence).is_err());
        assert_eq!(sequence.load(Ordering::Acquire), u64::MAX);
    }
}
