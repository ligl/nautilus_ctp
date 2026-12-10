//! Trader recovery with a separate SDK handle and callback queue per generation.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, ensure};
use nautilus_common::live::dst::time;
use nautilus_live::execution::emitter::ExecutionEventEmitter;
use nautilus_model::identifiers::InstrumentId;
use tokio::sync::{mpsc, oneshot};

use super::account::{self, AccountProjection};
use crate::{
    common::reconnect::{FrontStatus, front_backoff},
    config::CtpExecutionClientConfig,
    ctp_api::{ExecutionCoverage, NativeFrontSlot, NativeReleaseError, OrderSnapshot, TraderSession},
};

pub(super) struct CoverageRequest {
    pub generation: u64,
    pub response: oneshot::Sender<Result<ExecutionCoverage>>,
}

#[cfg(unix)]
pub(super) struct SubmitRequest {
    pub generation: u64,
    pub intent: super::intent::SubmitIntent,
    pub order: nautilus_model::orders::OrderAny,
    pub instrument: nautilus_model::instruments::InstrumentAny,
}

pub(super) enum WorkerRequest {
    Coverage(CoverageRequest),
    QueryOrders {
        generation: u64,
        instrument: InstrumentId,
        trading_day: String,
        response: oneshot::Sender<Result<Vec<OrderSnapshot>>>,
    },
    QueryAccount {
        generation: u64,
        command_id: nautilus_core::UUID4,
    },
    #[cfg(unix)]
    Submit(Box<SubmitRequest>),
    #[cfg(unix)]
    Cancel {
        generation: u64,
        command: super::CancelOrder,
    },
}

pub(super) struct TraderWorker {
    pub config: CtpExecutionClientConfig,
    pub native_slot: NativeFrontSlot,
    pub emitter: ExecutionEventEmitter,
    pub generation: Arc<AtomicU64>,
    pub account_status: Arc<Mutex<Option<FrontStatus>>>,
    #[cfg(unix)]
    pub live_orders: Option<Arc<Mutex<super::live_orders::LiveOrders>>>,
}

pub(super) async fn open_account(
    config: &CtpExecutionClientConfig,
    native_slot: &NativeFrontSlot,
) -> Result<(TraderSession, AccountProjection)> {
    let mut session =
        TraderSession::connect(&config.trader, config.connect_timeout, native_slot).await?;
    let result: Result<AccountProjection> = async {
        let snapshot = session.bind_account(
            &config.investor_id, &config.native_account_id, config.connect_timeout,
        ).await?;
        let mut account = account::project(snapshot)?;
        if !config.rate_instruments.is_empty() {
            let facts = session.query_rate_facts(&config.rate_instruments, config.connect_timeout).await?;
            account.attach_rate_facts(facts)?;
        }
        Ok(account)
    }.await;
    match result {
        Ok(account) => Ok((session, account)),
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
    fn can_query(&self, session: &TraderSession) -> bool {
        #[cfg(unix)]
        if self.live_orders.is_some() {
            return session.health().is_transport_valid();
        }
        session.health().is_current()
    }

    pub async fn run(
        &mut self,
        mut session: TraderSession,
        mut requests: mpsc::Receiver<WorkerRequest>,
        status: &mut FrontStatus,
        shutdown: impl Future<Output = ()>,
    ) -> Result<()> {
        let mut epoch = 1_u64;
        let mut queryable = true;
        let mut backoff = front_backoff()?;
        let mut transport = status.child("ctp-trader-front".into());
        transport.update(true);
        status.update(true);
        tokio::pin!(shutdown);
        loop {
            let result = tokio::select! {
                biased;
                _ = &mut shutdown => Ok(()),
                result = self.serve(&mut session, &mut requests, epoch, queryable) => result,
            };
            self.generation.store(0, Ordering::Release);
            self.mark_account(false);
            status.update(false);
            transport.update(false);
            let Err(error) = result else {
                return session.close().await;
            };
            #[cfg(unix)]
            { self.live_orders = None; }
            log::warn!("CTP Trader session lost: {error:#}");
            session.close().await?;
            loop {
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
                    Ok(new_session) => {
                        session = new_session;
                        // Transport recovery is not execution reconciliation.
                        // Until the standard Core recovery path is implemented,
                        // keep this generation unavailable for all host commands.
                        queryable = false;
                        epoch = epoch
                            .checked_add(1)
                            .context("CTP Trader session generations exhausted")?;
                        transport.update(true);
                        backoff.reset();
                        log::warn!("CTP Trader transport reconnected; execution unavailable pending standard reconciliation");
                        break;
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

    fn mark_account(&self, current: bool) {
        if let Ok(mut status) = self.account_status.lock()
            && let Some(status) = status.as_mut()
        {
            status.update(current);
        }
    }

    async fn serve(
        &mut self,
        session: &mut TraderSession,
        requests: &mut mpsc::Receiver<WorkerRequest>,
        epoch: u64,
        queryable: bool,
    ) -> Result<()> {
        loop {
            tokio::select! {
                biased;
                result = session.wait_for_private_activity() => {
                    result?;
                    self.mark_account(false);
                },
                request = requests.recv() => {
                    let Some(request) = request else { return Ok(()) };
                    let request = match request {
                        WorkerRequest::Coverage(request) => request,
                        #[cfg(unix)]
                        WorkerRequest::Submit(request) => {
                            let SubmitRequest { generation, intent, order, instrument } = *request;
                            if queryable && generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch
                                && let Some(orders) = self.live_orders.as_ref()
                            {
                                orders.lock().map_err(|_| anyhow!("CTP command owner unavailable"))?
                                    .submit(session, intent, order, instrument);
                            } else {
                                self.emitter.emit_order_denied(&order, "CTP fixture session is unavailable");
                            }
                            self.mark_account(false);
                            continue;
                        },
                        #[cfg(unix)]
                        WorkerRequest::Cancel { generation, command } => {
                            if queryable && generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch
                                && let Some(orders) = self.live_orders.as_ref()
                            {
                                orders.lock().map_err(|_| anyhow!("CTP command owner unavailable"))?
                                    .cancel(session, command);
                            } else {
                                self.emitter.emit_order_cancel_denied_event(
                                    command.strategy_id, command.instrument_id, command.client_order_id,
                                    command.venue_order_id, "CTP fixture session is unavailable",
                                    super::get_atomic_clock_realtime().get_time_ns(), Some(command.command_id),
                                );
                            }
                            continue;
                        },
                        WorkerRequest::QueryOrders { generation, instrument, trading_day, response } => {
                            let result = if queryable && generation == epoch
                                && self.generation.load(Ordering::Acquire) == epoch
                                && self.can_query(session)
                            {
                                session.query_instrument_orders(instrument, &trading_day, self.config.connect_timeout).await
                            } else {
                                Err(anyhow!("CTP order query belongs to an unavailable or expired session"))
                            };
                            if !session.health().is_current() {
                                self.mark_account(false);
                            }
                            let _ = response.send(result);
                            ensure!(session.health().is_transport_valid(), "CTP order query lost transport");
                            continue;
                        },
                        WorkerRequest::QueryAccount { generation, command_id } => {
                            // Keep the existing read-only economic gate until private
                            // fills have a standard live consumer. A balance refresh
                            // must never certify recovery or restore this gate.
                            let result: Result<()> = async {
                                ensure!(queryable && generation == epoch
                                    && self.generation.load(Ordering::Acquire) == epoch
                                    && self.can_query(session),
                                    "CTP account refresh requires a current session");
                                let snapshot = session.refresh_account(self.config.connect_timeout).await?;
                                let account = account::project(snapshot)?;
                                ensure!(self.generation.load(Ordering::Acquire) == epoch
                                    && self.can_query(session),
                                    "CTP account evidence changed during refresh");
                                // Only the account row is refreshed. Rate observations
                                // have their own scope and timestamps, and are not
                                // copied into this publication as fresh rate evidence.
                                self.emitter.try_emit_account_state(
                                    vec![account.balance], Vec::new(), true,
                                    account.received_at, Some(account.info),
                                )
                            }.await;
                            if !session.health().is_current() {
                                self.mark_account(false);
                            }
                            if let Err(error) = result {
                                log::warn!("CTP account query {command_id} failed: {error:#}");
                            }
                            if !session.health().is_transport_valid() {
                                return Err(anyhow!("CTP account refresh lost transport"));
                            }
                            continue;
                        },
                    };
                    if !queryable || request.generation != epoch {
                        let _ = request.response.send(Err(anyhow!("CTP Trader query belongs to an unavailable or expired session")));
                        continue;
                    }
                    let result = session.execution_coverage(self.config.connect_timeout).await;
                    #[cfg(unix)]
                    let result = if let Some(orders) = self.live_orders.as_ref() {
                        let orders = orders.clone();
                        result.and_then(|coverage| {
                            session.seed_order_refs(&coverage)?;
                            session.set_private_consumer(move |event| {
                                orders.lock().map_err(|_| anyhow!("CTP command owner unavailable"))?.observe(event)
                            })?;
                            Ok(coverage)
                        })
                    } else {
                        result
                    };
                    // Pacing and response collection use the same private
                    // observation consumer as the idle worker.
                    if !session.health().is_current() {
                        self.mark_account(false);
                    }
                    let failure = result.as_ref().err().map(|error| format!("{error:#}"));
                    if failure.is_some() {
                        self.generation.store(0, Ordering::Release);
                    }
                    let _ = request.response.send(result);
                    if let Some(failure) = failure {
                        return Err(anyhow!(failure));
                    }
                }
            }
        }
    }

    async fn reopen(&self) -> Result<TraderSession> {
        // Keep native authentication, account binding, scope checks and
        // release guarantees. Do not publish account facts or reports from a
        // newly connected transport before standard execution recovery.
        let (session, _) = open_account(&self.config, &self.native_slot).await?;
        Ok(session)
    }
}
