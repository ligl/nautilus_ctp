//! Trader recovery with a separate SDK handle and callback queue per generation.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, ensure};
use nautilus_common::live::dst::time;
use nautilus_live::execution::emitter::ExecutionEventEmitter;
use tokio::sync::{mpsc, oneshot};

use super::account::{self, AccountProjection};
use crate::{
    common::reconnect::{FrontStatus, front_backoff},
    config::CtpExecutionClientConfig,
    ctp_api::{ExecutionCoverage, NativeFrontSlot, NativeReleaseError, TraderSession},
};

pub(super) struct CoverageRequest {
    pub generation: u64,
    pub response: oneshot::Sender<Result<ExecutionCoverage>>,
}

#[cfg(unix)]
use crate::ctp_api::PrivateBatch;

#[allow(dead_code)]
pub(super) enum WorkerRequest {
    Coverage(CoverageRequest),
    QueryAccount {
        generation: u64,
        command_id: nautilus_core::UUID4,
    },
    #[cfg(all(test, unix))]
    FixtureRefresh(CoverageRequest),
    #[cfg(all(test, unix))]
    FixtureObserve {
        generation: u64,
        response: oneshot::Sender<Result<crate::ctp_api::ObservationCoverage>>,
    },
    #[cfg(all(test, unix))]
    FixturePrepareClose {
        generation: u64,
        coverage: Arc<ExecutionCoverage>,
        facts: super::intent::SubmitIntent,
        response: oneshot::Sender<Result<crate::ctp_api::FixtureInsert>>,
    },
    #[cfg(all(test, unix))]
    FixtureSendClose {
        generation: u64,
        prepared: crate::ctp_api::FixtureInsert,
        response: oneshot::Sender<Result<i32>>,
    },
    #[cfg(unix)]
    PrivateSnapshot {
        generation: u64,
        wait_for_activity: bool,
        after_revision: Option<u64>,
        response: oneshot::Sender<Result<PrivateBatch>>,
    },
    #[cfg(unix)]
    RetirePrivateOrder {
        generation: u64,
        batch: PrivateBatch,
        response: oneshot::Sender<Result<()>>,
    },
}

pub(super) struct TraderWorker {
    pub config: CtpExecutionClientConfig,
    pub native_slot: NativeFrontSlot,
    pub emitter: ExecutionEventEmitter,
    pub generation: Arc<AtomicU64>,
    pub account_status: Arc<Mutex<Option<FrontStatus>>>,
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
    pub async fn run(
        &self,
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
        &self,
        session: &mut TraderSession,
        requests: &mut mpsc::Receiver<WorkerRequest>,
        epoch: u64,
        queryable: bool,
    ) -> Result<()> {
        // One explicit host waiter, not a polling task. It is fulfilled
        // after either idle or query processing retains private callbacks.
        #[cfg(unix)]
        let mut private_waiter: Option<(Option<u64>, oneshot::Sender<Result<PrivateBatch>>)> = None;
        loop {
            // Late protocol facts can be acknowledged from an existing
            // application receipt without creating another economic event.
            #[cfg(unix)]
            session.resolve_late_commands()?;
            #[cfg(unix)]
            if let Some((after, waiter)) = private_waiter.take() {
                if !waiter.is_closed() {
                    match session.private_batch() {
                        Ok(batch) if batch.len() > 0 && after.is_none_or(|revision| batch.revision() > revision) => {
                            let _ = waiter.send(Ok(batch));
                        }
                        // Wait for an actual newly retained observation.
                        // Never redeliver the same unresolved batch in a loop.
                        _ => private_waiter = Some((after, waiter)),
                    }
                }
            }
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
                        WorkerRequest::QueryAccount { generation, command_id } => {
                            // Keep the existing read-only economic gate until private
                            // fills have a standard live consumer. A balance refresh
                            // must never certify recovery or restore this gate.
                            let result: Result<()> = async {
                                ensure!(queryable && generation == epoch
                                    && self.generation.load(Ordering::Acquire) == epoch
                                    && session.health().is_current(),
                                    "CTP account refresh requires a current read-only session");
                                let snapshot = session.refresh_account(self.config.connect_timeout).await?;
                                let account = account::project(snapshot)?;
                                ensure!(self.generation.load(Ordering::Acquire) == epoch
                                    && session.health().is_current(),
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
                        #[cfg(all(test, unix))]
                        WorkerRequest::FixtureRefresh(request) => {
                            let result = if !queryable || request.generation != epoch {
                                Err(anyhow!("CTP refresh belongs to an expired session"))
                            } else {
                                session.refresh_fixture_coverage(self.config.connect_timeout).await
                            };
                            let _ = request.response.send(result);
                            if !session.health().is_transport_valid() {
                                return Err(anyhow!("CTP refresh query lost transport"));
                            }
                            continue;
                        }
                        #[cfg(all(test, unix))]
                        WorkerRequest::FixtureObserve { generation, response } => {
                            let result = if !queryable || generation != epoch
                                || self.generation.load(Ordering::Acquire) != epoch {
                                Err(anyhow!("CTP observation belongs to an expired session"))
                            } else {
                                session.observe_fixture_coverage(self.config.connect_timeout).await
                            };
                            let _ = response.send(result);
                            if !session.health().is_transport_valid() {
                                return Err(anyhow!("CTP observation query lost transport"));
                            }
                            continue;
                        }
                        #[cfg(all(test, unix))]
                        WorkerRequest::FixturePrepareClose { generation, coverage, facts, response } => {
                            use crate::ctp_api::{CtpOrderSide, Offset};
                            use nautilus_model::enums::OrderSide;
                            let result = (|| {
                                ensure!(queryable && generation == epoch && self.generation.load(Ordering::Acquire) == epoch,
                                    "CTP prepare belongs to an expired session");
                                ensure!(matches!(facts.offset, Offset::CloseToday | Offset::CloseYesterday),
                                    "Fixture worker only prepares explicit closes");
                                facts.validate()?;
                                let side = match facts.side {
                                    OrderSide::Buy => CtpOrderSide::Buy,
                                    OrderSide::Sell => CtpOrderSide::Sell,
                                };
                                session.prepare_fixture_insert(&coverage, facts.instrument_id, side, facts.offset,
                                    facts.quantity, facts.limit_price.as_decimal())
                            })();
                            let _ = response.send(result);
                            continue;
                        }
                        #[cfg(all(test, unix))]
                        WorkerRequest::FixtureSendClose { generation, prepared, response } => {
                            let result = if !queryable || generation != epoch || self.generation.load(Ordering::Acquire) != epoch {
                                Err(anyhow!("CTP send belongs to an expired session"))
                            } else if response.is_closed() {
                                // No live host awaits this attempt. The durable
                                // intent remains unresolved, never auto-retry.
                                Err(anyhow!("CTP fixture send receiver dropped"))
                            } else {
                                let result = session.send_fixture_insert(prepared).map(|receipt| receipt.code);
                                if !session.health().is_current() { self.mark_account(false); }
                                result
                            };
                            let _ = response.send(result);
                            continue;
                        }
                        #[cfg(unix)]
                        WorkerRequest::PrivateSnapshot { generation, wait_for_activity, after_revision, response } => {
                            if !queryable || generation != epoch {
                                let _ = response.send(Err(anyhow!("CTP private snapshot belongs to an unavailable or expired session")));
                            } else if wait_for_activity {
                                if private_waiter.as_ref().is_some_and(|(_, waiter)| !waiter.is_closed()) {
                                    let _ = response.send(Err(anyhow!("CTP private snapshot waiter already exists")));
                                } else {
                                    private_waiter = Some((after_revision, response));
                                }
                            } else {
                                // Snapshot failure alone does not retire transport.
                                let _ = response.send(session.private_batch());
                            }
                            continue;
                        }
                        #[cfg(unix)]
                        WorkerRequest::RetirePrivateOrder { generation, batch, response } => {
                            let result = if !queryable || generation != epoch {
                                Err(anyhow!("CTP private acknowledgement belongs to an expired session"))
                            } else {
                                session.retire_private_order(&batch)
                            };
                            let _ = response.send(result);
                            continue;
                        }
                    };
                    if !queryable || request.generation != epoch {
                        let _ = request.response.send(Err(anyhow!("CTP Trader query belongs to an unavailable or expired session")));
                        continue;
                    }
                    let result = session.execution_coverage(self.config.connect_timeout).await;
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
