//! Trader recovery with a separate SDK handle and callback queue per generation.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, ensure};
use nautilus_common::{live::dst::time, messages::execution::ExecutionReport};
use nautilus_core::time::get_atomic_clock_realtime;
use nautilus_live::execution::emitter::ExecutionEventEmitter;
use nautilus_model::{identifiers::ClientId, reports::ExecutionMassStatus, types::AccountBalance};
use tokio::sync::{mpsc, oneshot};

use super::{parse_balance, reconciliation::ensure_order_only};
use crate::{
    common::reconnect::{FrontStatus, front_backoff},
    config::CtpExecutionClientConfig,
    ctp_api::{ExecutionCoverage, TraderSession},
};

pub(super) struct CoverageRequest {
    pub generation: u64,
    pub response: oneshot::Sender<Result<ExecutionCoverage>>,
}

pub(super) struct TraderWorker {
    pub config: CtpExecutionClientConfig,
    pub client_id: ClientId,
    pub emitter: ExecutionEventEmitter,
    pub generation: Arc<AtomicU64>,
    pub empty_recovery_allowed: Arc<AtomicBool>,
}

pub(super) async fn open_account(
    config: &CtpExecutionClientConfig,
) -> Result<(TraderSession, AccountBalance)> {
    let mut session =
        TraderSession::connect(&config.fronts, &config.credentials, config.connect_timeout).await?;
    let balance = parse_balance(
        session
            .account(&config.credentials, config.connect_timeout)
            .await?,
    )?;
    Ok((session, balance))
}

impl TraderWorker {
    pub async fn run(
        &self,
        mut session: TraderSession,
        mut requests: mpsc::Receiver<CoverageRequest>,
        status: &mut FrontStatus,
    ) -> Result<()> {
        let mut epoch = 1_u64;
        let mut backoff = front_backoff()?;
        status.update(true);
        loop {
            let result = self.serve(&mut session, &mut requests, epoch).await;
            self.generation.store(0, Ordering::Release);
            status.update(false);
            let Err(error) = result else { return Ok(()) };
            log::warn!("CTP Trader session lost: {error:#}");
            time::sleep(backoff.next_duration()).await;
            drop(session);

            loop {
                match self.reopen().await {
                    Ok((new_session, reconciled)) => {
                        session = new_session;
                        epoch = epoch
                            .checked_add(1)
                            .context("CTP Trader session generations exhausted")?;
                        if reconciled {
                            self.generation.store(epoch, Ordering::Release);
                            status.update(true);
                            backoff.reset();
                            log::info!("CTP Trader account reconciled after reconnect");
                        }
                        break;
                    }
                    Err(error) => {
                        log::warn!("CTP Trader reconnect failed: {error:#}");
                        time::sleep(backoff.next_duration()).await;
                    }
                }
            }
        }
    }

    async fn serve(
        &self,
        session: &mut TraderSession,
        requests: &mut mpsc::Receiver<CoverageRequest>,
        epoch: u64,
    ) -> Result<()> {
        loop {
            tokio::select! {
                biased;
                result = session.wait_for_disconnect() => return result,
                request = requests.recv() => {
                    let Some(request) = request else { return Ok(()) };
                    if request.generation != epoch {
                        let _ = request.response.send(Err(anyhow!("CTP Trader query belongs to an expired session")));
                        continue;
                    }
                    let result = session.execution_coverage(&self.config.credentials, self.config.connect_timeout).await;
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

    async fn reopen(&self) -> Result<(TraderSession, bool)> {
        let (mut session, balance) = open_account(&self.config).await?;
        let coverage = session
            .execution_coverage(&self.config.credentials, self.config.connect_timeout)
            .await?;
        if let Err(error) = ensure_empty_recovery(
            &coverage,
            self.empty_recovery_allowed.load(Ordering::Acquire),
        ) {
            log::warn!("CTP Trader reconnected but account remains unavailable: {error:#}");
            return Ok((session, false));
        }
        let now = get_atomic_clock_realtime().get_time_ns();
        self.emitter
            .try_emit_account_state(vec![balance], Vec::new(), true, now, None)?;
        self.emitter
            .try_send_execution_report(ExecutionReport::MassStatus(Box::new(
                ExecutionMassStatus::new(
                    self.client_id,
                    self.config.account_id,
                    self.config.exchange.into(),
                    now,
                    None,
                ),
            )))?;
        Ok((session, true))
    }
}

fn ensure_empty_recovery(coverage: &ExecutionCoverage, allowed: bool) -> Result<()> {
    ensure_order_only(coverage)?;
    ensure!(
        allowed && coverage.orders.is_empty(),
        "CTP Trader recovery requires an empty local and venue order state"
    );
    Ok(())
}
