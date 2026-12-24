//! Native private facts and activity witnesses for the owned Trader generation.

use std::sync::{Arc, atomic::{AtomicU64, Ordering}};

use anyhow::{Context, Result, bail, ensure};
use nautilus_core::UnixNanos;

use super::{Event, InvestorRow, OrderSnapshot, TradeSnapshot, TraderSession, commands};
use super::super::native::NativeSessionValidity;

/// Native private facts for the execution owner; no Core order state.
#[derive(Clone)]
pub(crate) enum TraderPrivateEvent {
    Order(UnixNanos, Arc<InvestorRow<OrderSnapshot>>),
    Trade(UnixNanos, Arc<InvestorRow<TradeSnapshot>>),
    Command(UnixNanos, Arc<commands::CommandObservation>),
}

impl TraderPrivateEvent {
    pub(super) fn ensure_scope(&self, broker: &str, investor: &str, account: &str) -> Result<()> {
        match self {
            Self::Order(_, row) => row.ensure_scope(broker, investor, account),
            Self::Trade(_, row) => row.ensure_scope(broker, investor, account),
            // Command echoes have their own exact request/scope validation.
            Self::Command(..) => Ok(()),
        }
    }
}

#[derive(Clone)]
pub(crate) struct TraderSessionEvidence {
    // Separate from callback counts: an attempt can consume evidence before
    // the first native callback (including when no callback ever arrives).
    pub(super) command_revision: Arc<AtomicU64>,
    pub(super) private_revision: Arc<AtomicU64>,
    pub(super) session_valid: Arc<NativeSessionValidity>,
}

impl TraderSessionEvidence {
    /// The native session can remain valid after normal execution callbacks.
    pub(crate) fn is_transport_valid(&self) -> bool {
        self.session_valid.is_valid()
    }

    /// Local activity witness for a single serialized native query. An
    /// unchanged value is not evidence of an atomic remote account snapshot.
    pub(crate) fn activity_revision(&self) -> (u64, u64) {
        (self.command_revision.load(Ordering::Acquire),
         self.private_revision.load(Ordering::Acquire))
    }

    /// Restricted initial execution coverage latch, not account freshness
    /// or a transport state. Normal activity permanently consumes it.
    pub(crate) fn initial_evidence_unchanged(&self) -> bool {
        self.is_transport_valid() && self.activity_revision() == (0, 0)
    }


    pub(super) fn record_followup_command(&self) -> Result<()> {
        ensure!(self.is_transport_valid(), "CTP command session is invalid");
        self.command_revision.try_update(Ordering::AcqRel, Ordering::Acquire,
            |revision| revision.checked_add(1)).map_err(|_| anyhow::anyhow!("CTP command revision exhausted"))?;
        Ok(())
    }


    pub(super) fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.session_valid, &other.session_valid)
            && Arc::ptr_eq(&self.command_revision, &other.command_revision)
            && Arc::ptr_eq(&self.private_revision, &other.private_revision)
    }
}

impl TraderSession {
    pub(crate) fn session_evidence(&self) -> TraderSessionEvidence {
        TraderSessionEvidence {
            command_revision: Arc::clone(&self.command_revision),
            private_revision: Arc::clone(&self.private_revision),
            session_valid: Arc::clone(&self.session_valid),
        }
    }

    /// Deliver retained facts in ingress order, validating scope one at a
    /// time. Keep the failed event and suffix until generation retirement;
    /// this is not a durable receipt or a Core application acknowledgement.
    pub(crate) fn consume_private_events(
        &mut self, consumer: impl FnMut(TraderPrivateEvent) -> Result<()>,
    ) -> Result<()> {
        // Borrow the immutable scope and the separate event queue directly.
        // Keep the same validity and identity checks as query_identity().
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        let login = self.login.as_ref().context("CTP Trader is not logged in")?;
        let binding = self.account_binding.as_ref().context("CTP Trader account is not bound")?;
        self.events.consume_scoped_private(&login.broker_id, &binding.investor_id, &binding.account_id, consumer)
    }

    /// Return on newly retained private activity; transport failures are
    /// errors. A normal callback does not retire the session.
    pub(crate) async fn wait_for_private_activity(&mut self) -> Result<()> {
        ensure!(self.session_valid.is_valid(), "CTP Trader session is not valid");
        loop {
            match self.next(0).await? {
                Event::Connected => bail!("CTP Trader reconnected without an account bootstrap"),
                Event::PrivateActivity => return Ok(()),
                _ => {}
            }
        }
    }

}
