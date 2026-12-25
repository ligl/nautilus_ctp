//! Binds a consumer-local gate to Nautilus's own actor delivery and cleanup.
use std::fmt::Debug;

use anyhow::{Context, Result, ensure};
use nautilus_common::{
    actor::{DataActor, DataActorNative},
    messages::data::DataResponseEnvelope,
};
use nautilus_core::UnixNanos;
use nautilus_model::{data::CustomData, instruments::InstrumentAny};

use super::{CtpBarSession, Phase};
use crate::{history_source::same_market_contract, market_data::CtpBar};

/// Bind this session at the consumer's four native hooks: start, custom data,
/// data response envelope, and stop. All market-data delivery still follows
/// Nautilus actor dispatch. Do not separately subscribe to the same custom
/// stream on this actor or apply the partial typed historical payload.
/// Another actor on the same topic is unaffected by this session.
pub trait CtpBarConsumer: DataActor + DataActorNative + Sized + Debug + 'static {
    fn ctp_session(&mut self) -> Option<&mut CtpBarSession>;
    fn on_ctp_bar(&mut self, bar: CtpBar) -> Result<()>;
    fn on_ctp_session_failed(&mut self, _reason: &str) {}

    fn start_ctp_session(&mut self) -> Result<()> {
        let result = start(self);
        checked(self, result)
    }

    fn handle_ctp_session_data(&mut self, event: &CustomData) -> Result<()> {
        let result = (|| {
            let Some(session) = self.ctp_session() else {
                return Ok(());
            };
            if let Some(bar) = session.accept_data(event)? {
                self.on_ctp_bar(bar)?;
            }
            Ok(())
        })();
        checked(self, result)
    }

    fn handle_ctp_session_response(&mut self, envelope: &DataResponseEnvelope) -> Result<()> {
        let result = (|| {
            let Some(session) = self.ctp_session() else {
                return Ok(());
            };
            if let Some(rows) = session.response(envelope)? {
                for bar in rows {
                    if !self.ctp_session().is_some_and(|s| s.is_live()) {
                        // The consumer may close in its preceding callback.
                        break;
                    }
                    self.on_ctp_bar(bar)?;
                }
            }
            Ok(())
        })();
        checked(self, result)
    }

    fn close_ctp_session(&mut self) {
        finish(self, Phase::Closed);
    }
}

fn start<A: CtpBarConsumer>(actor: &mut A) -> Result<()> {
    let cutoff = actor.core().timestamp_ns();
    let Some(session) = actor.ctp_session() else {
        return Ok(());
    };
    session.begin(cutoff)?;
    let client = session.client;
    let requests: Vec<_> = session
        .streams
        .values()
        .map(|s| (s.history.clone(), s.data_type.clone()))
        .collect();
    for (request, _) in &requests {
        let id = request.contract.id;
        let Some(InstrumentAny::FuturesContract(actual)) = actor.cache().instrument(&id) else {
            anyhow::bail!("CTP live instrument {id} is missing");
        };
        ensure!(
            actual.ts_init <= cutoff && same_market_contract(&request.contract, &actual),
            "CTP live and historical contract definitions differ or are not visible: {id}"
        );
    }
    // Subscribe every stream before issuing any historical request.
    for (_, kind) in &requests {
        actor.subscribe_data(kind.clone(), Some(client), None);
        actor
            .ctp_session()
            .context("Missing CTP session")?
            .subscriptions
            .push(kind.clone());
    }
    for (request, kind) in requests {
        let timestamp =
            |value: UnixNanos| jiff::Timestamp::from_nanosecond(i128::from(value.as_u64()));
        let id = actor.request_data(
            kind,
            client,
            Some(timestamp(request.start)?),
            Some(timestamp(request.end)?),
            None,
            None,
        )?;
        // CTP Live/Replay deliver asynchronously. A synchronous Core routing
        // rejection may have completed the request before request_data returns.
        // In that case there is no later envelope to wait for.
        ensure!(
            actor.core().is_pending_request(&id),
            "CTP history request already terminated during submission for {}",
            request.bar_type
        );
        actor
            .ctp_session()
            .context("Missing CTP session")?
            .pending
            .insert(id, request.bar_type);
    }
    Ok(())
}

fn finish<A: CtpBarConsumer>(actor: &mut A, phase: Phase) {
    let Some(session) = actor.ctp_session() else {
        return;
    };
    let client = session.client;
    session.release_history();
    if session.phase != Phase::Failed {
        session.phase = phase;
    }
    // Core owns subscription reference counts. Release only this actor's
    // acquired streams and leave all peer consumers running.
    for kind in std::mem::take(&mut session.subscriptions) {
        actor.unsubscribe_data(kind, Some(client), None);
    }
}

fn checked<A: CtpBarConsumer>(actor: &mut A, result: Result<()>) -> Result<()> {
    if let Err(error) = &result
        && actor
            .ctp_session()
            .is_some_and(|s| s.phase != Phase::Failed)
    {
        finish(actor, Phase::Failed);
        actor.on_ctp_session_failed(&format!("{error:#}"));
    }
    result
}
