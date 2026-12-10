//! Serialized read-only Trader worker. Native ownership ends on transport loss.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, ensure};
use nautilus_live::execution::emitter::ExecutionEventEmitter;
use tokio::sync::{mpsc, oneshot};

use super::account::{self, AccountProjection};
use crate::{
    common::reconnect::FrontStatus,
    config::CtpExecutionClientConfig,
    ctp_api::{ExecutionCoverage, NativeFrontSlot, TraderSession},
};

pub(super) struct CoverageRequest {
    pub generation: u64,
    pub response: oneshot::Sender<Result<ExecutionCoverage>>,
}

pub(super) enum WorkerRequest {
    Coverage(CoverageRequest),
    QueryAccount {
        generation: u64,
        command_id: nautilus_core::UUID4,
    },
}

pub(super) struct TraderWorker {
    pub config: CtpExecutionClientConfig,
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
        let mut transport = status.child("ctp-trader-front".into());
        transport.update(true);
        status.update(true);
        // R1.0: no legacy auto-recovery or synthetic empty mass report.
        // Retire the SDK owner on loss; standard reconnect is a later slice.
        let result = tokio::select! {
            biased;
            _ = shutdown => Ok(()),
            result = self.serve(&mut session, &mut requests, 1) => result,
        };
        self.generation.store(0, Ordering::Release);
        self.mark_account(false);
        status.update(false);
        transport.update(false);
        session.close().await?;
        result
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
                        WorkerRequest::QueryAccount { generation, command_id } => {
                            // Keep the existing read-only economic gate until private
                            // fills have a standard live consumer. A balance refresh
                            // must never certify recovery or restore this gate.
                            let result: Result<()> = async {
                                ensure!(generation == epoch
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
                    };
                    if request.generation != epoch || self.generation.load(Ordering::Acquire) != epoch {
                        let _ = request.response.send(Err(anyhow!("CTP Trader query belongs to an expired session")));
                        continue;
                    }
                    let result = session.execution_coverage(self.config.connect_timeout).await;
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
}
