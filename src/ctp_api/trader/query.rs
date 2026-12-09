//! Serialized request IDs, flow-control pacing and callback routing.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::live::dst::time;

use super::{Event, PrivateBatch, TraderHealth};
use super::super::{callback::CallbackStream, native::NativeSessionValidity, protocol::check_send};

// Bound unresolved observations until a downstream economic consumer exists.
// Do not silently evict, conflate, or synthesize execution facts.
pub(super) const MAX_PRIVATE_OBSERVATIONS: usize = 4096;

/// One consumer for the native queue, including during request pacing.
/// Private payloads are retained, not passed to response extractors.
pub(super) struct TraderEvents {
    stream: CallbackStream<Event>,
    validity: Arc<NativeSessionValidity>,
    private: Vec<Event>,
    attempts: std::collections::HashMap<i32, Arc<super::commands::CommandAttempt>>,
}

impl TraderEvents {
    pub(super) fn new(stream: CallbackStream<Event>, validity: Arc<NativeSessionValidity>) -> Self {
        Self { stream, validity, private: Vec::new(), attempts: std::collections::HashMap::new() }
    }

    /// Register before the SDK call (including reentrant callbacks).
    /// Only fixture sends are currently admitted.
    #[cfg(test)]
    pub(super) fn register_attempt(&mut self, attempt: super::commands::CommandAttempt) -> Result<()> {
        ensure!(attempt.id > 0 && !self.attempts.contains_key(&attempt.id)
            && self.attempts.len() < MAX_PRIVATE_OBSERVATIONS,
            "CTP command attempt identity or capacity conflict");
        self.attempts.insert(attempt.id, Arc::new(attempt));
        Ok(())
    }

    fn ensure_session_valid(&self) -> Result<()> {
        self.stream.ensure_session_valid()
    }

    #[cfg(test)]
    pub(super) fn command_attempt_count(&self) -> usize { self.attempts.len() }

    #[cfg(test)]
    pub(super) fn outstanding(&self) -> usize {
        self.stream.outstanding()
    }

    #[cfg(test)]
    pub(super) fn private_observations(&self) -> &[Event] {
        &self.private
    }

    pub(super) fn private_batch(&self, health: TraderHealth) -> Result<PrivateBatch> {
        ensure!(Arc::ptr_eq(&self.validity, &health.session_valid),
            "CTP observation consumer belongs to another generation");
        self.ensure_session_valid()?;
        let resolved_revision = health.resolved_revision.load(std::sync::atomic::Ordering::Acquire);
        let revision = health.private_revision();
        ensure!(revision.checked_sub(resolved_revision) == Some(u64::try_from(self.private.len())?),
            "CTP private callbacks are not fully retained at this boundary");
        let events = self.private.iter().map(|event| match event {
            Event::PrivateOrder(received, row) => Event::PrivateOrder(*received, Arc::clone(row)),
            Event::PrivateTrade(received, row) => Event::PrivateTrade(*received, Arc::clone(row)),
            Event::PrivateCommand(received, row) => Event::PrivateCommand(*received, Arc::clone(row)),
            _ => unreachable!("TraderEvents retains only private facts"),
        }).collect();
        // Copy attempts referenced by replies or by exact native order
        // identity. OnRtnOrder can be the only successful command outcome.
        let mut attempts = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let order_keys: std::collections::HashSet<_> = self.private.iter().filter_map(|event| {
            match event {
                Event::PrivateOrder(_, row) => Some((row.order().trading_day.as_str(), &row.order().local)),
                _ => None,
            }
        }).collect();
        for event in &self.private {
            if let Event::PrivateCommand(_, row) = event
                && let Some(id) = row.payload_id()
                && seen.insert(id)
                && let Some(attempt) = self.attempts.get(&id)
            {
                attempts.push(Arc::clone(attempt));
            }
        }
        for attempt in self.attempts.values() {
            if order_keys.contains(&(attempt.trading_day.as_str(), &attempt.local))
                && seen.insert(attempt.id)
            {
                attempts.push(Arc::clone(attempt));
            }
        }
        let batch = PrivateBatch { health: health.clone(), resolved_revision, revision, events, attempts };
        batch.ensure_current(&health)?;
        Ok(batch)
    }

    pub(super) fn retire_private_order(&mut self, batch: &PrivateBatch, health: &TraderHealth) -> Result<()> {
        use std::sync::atomic::Ordering;
        ensure!(Arc::ptr_eq(&self.validity, &health.session_valid),
            "CTP private acknowledgement belongs to another consumer");
        batch.ensure_current(health)?;
        let (_, order) = batch.order_trade_progression()?;
        ensure!(batch.commands_resolved(order)?, "CTP command reply remains unresolved");
        ensure!(batch.attempts.iter().all(|attempt| self.attempts.get(&attempt.id)
            .is_some_and(|owned| Arc::ptr_eq(owned, attempt))),
            "CTP command attempt ownership changed");
        ensure!(self.private.len() == batch.events.len()
            && self.private.iter().zip(&batch.events).all(|(retained, observed)| {
                match (retained, observed) {
                    (Event::PrivateOrder(retained_at, retained), Event::PrivateOrder(observed_at, observed)) =>
                        retained_at == observed_at && Arc::ptr_eq(retained, observed),
                    (Event::PrivateTrade(retained_at, retained), Event::PrivateTrade(observed_at, observed)) =>
                        retained_at == observed_at && Arc::ptr_eq(retained, observed),
                    (Event::PrivateCommand(retained_at, retained), Event::PrivateCommand(observed_at, observed)) =>
                        retained_at == observed_at && Arc::ptr_eq(retained, observed),
                    _ => false,
                }
            }), "CTP private acknowledgement does not match retained observations");
        // Only this serialized consumer advances the retired frontier.
        // If a callback arrives concurrently after the precheck, its next
        // revision remains unresolved; no newer payload is removed.
        ensure!(health.resolved_revision.compare_exchange(
            batch.resolved_revision, batch.revision, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok(), "CTP private acknowledgement frontier changed");
        self.private.clear();
        for attempt in &batch.attempts {
            self.attempts.remove(&attempt.id);
        }
        Ok(())
    }

    pub(super) async fn next(&mut self, request_id: i32) -> Result<Event> {
        match next_event(&mut self.stream, request_id).await? {
            event @ (Event::PrivateOrder(..) | Event::PrivateTrade(..) | Event::PrivateCommand(..)) => {
                if self.private.len() >= MAX_PRIVATE_OBSERVATIONS {
                    self.validity.invalidate();
                    bail!("CTP unresolved private observation capacity exceeded");
                }
                self.private.push(event);
                if let Some(Event::PrivateCommand(received_at, observation)) = self.private.last() {
                    log::debug!("CTP private command retained at {received_at}: {:?}, error_id={:?}",
                        observation.source, observation.error_id);
                    if observation.source == super::commands::CommandSource::GeneralError
                        && (observation.api_request_id == Some(request_id) || observation.api_request_id == Some(0))
                    {
                        // A generic error is not a successful query response.
                        // Keep the observation before retiring the query.
                        bail!("CTP Trader error {:?}", observation.error_id);
                    }
                }
                Ok(Event::PrivateActivity)
            }
            Event::PrivateGap => {
                self.validity.invalidate();
                bail!("CTP private callback omitted its row");
            }
            event => Ok(event),
        }
    }
}

impl Drop for TraderEvents {
    fn drop(&mut self) {
        if !self.private.is_empty() {
            // This buffer is session-local, not a durable receipt. Releasing
            // the generation requires reconciliation before any future send.
            log::warn!("CTP Trader retired with {} unresolved private observations", self.private.len());
        }
        if !self.attempts.is_empty() {
            log::warn!("CTP Trader retired with {} unresolved command attempts", self.attempts.len());
        }
    }
}

pub(super) const FIRST_QUERY_ID: i32 = 3;
pub(super) const QUERY_INTERVAL: Duration = Duration::from_millis(1100);
const QUERY_FLOW_CONTROL_RETRIES: usize = 1;

pub(super) async fn next_event(
    events: &mut CallbackStream<Event>,
    request_id: i32,
) -> Result<Event> {
    loop {
        match events.next().await? {
            Event::Disconnected(reason) => bail!("CTP Trader disconnected ({reason})"),
            Event::Connected if request_id != 0 => {
                bail!("CTP Trader connection changed during a request");
            }
            // Observe sanitized diagnostics here; TraderEvents retains
            // the owned payload before a request consumer sees activity.
            event @ Event::PrivateOrder(..) => {
                if let Event::PrivateOrder(received_at, row) = &event {
                    log::debug!("CTP private order observed at {received_at}: native status={}, submit_status={}",
                        row.row.order_status, row.row.order_submit_status);
                }
                return Ok(event);
            }
            event @ Event::PrivateTrade(..) => {
                if let Event::PrivateTrade(received_at, row) = &event {
                    log::debug!("CTP private trade observed at {received_at}: quantity={}", row.row.quantity);
                }
                return Ok(event);
            }
            event => return Ok(event),
        }
    }
}

/// A logical query must either finish successfully or retire its generation.
/// Dropping the future does not cancel an SDK request already accepted.
pub(super) struct QueryGuard {
    validity: Arc<NativeSessionValidity>,
    completed: bool,
}

impl QueryGuard {
    pub(super) fn new(validity: &Arc<NativeSessionValidity>) -> Self {
        Self { validity: Arc::clone(validity), completed: false }
    }

    pub(super) fn complete(mut self) -> Result<()> {
        ensure!(self.validity.is_valid(), "CTP Trader session is not valid");
        self.completed = true;
        Ok(())
    }
}

impl Drop for QueryGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.validity.invalidate();
        }
    }
}

/// Minimum spacing between SDK query attempts on one serialized Trader session.
pub(super) struct QueryPacing {
    next_id: i32,
    next_at: time::Instant,
}

impl QueryPacing {
    pub(super) fn new() -> Self {
        Self {
            next_id: FIRST_QUERY_ID,
            next_at: time::Instant::now(),
        }
    }

    /// Single request ID namespace for query and command attempts.
    pub(super) fn reserve_id(&mut self) -> Result<i32> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).context("CTP Trader request IDs exhausted")?;
        Ok(id)
    }

    pub(super) async fn send(
        &mut self,
        events: &mut TraderEvents,
        operation: &str,
        mut submit: impl FnMut(i32) -> i32,
    ) -> Result<i32> {
        let mut retries = QUERY_FLOW_CONTROL_RETRIES;
        loop {
            events.ensure_session_valid()?;
            let id = self.next_id;
            loop {
                tokio::select! {
                    biased;
                    event = events.next(id) => { event?; }
                    () = time::sleep_until(self.next_at) => break,
                }
            }
            events.ensure_session_valid()?;
            let id = self.reserve_id()?;
            self.next_at = time::Instant::now() + QUERY_INTERVAL;
            let code = submit(id);
            log::debug!("CTP Trader {operation} request {id} returned {code}");
            // Only immediate flow-control responses indicate an attempt was not queued.
            if matches!(code, -2 | -3) && retries > 0 {
                retries -= 1;
                continue;
            }
            check_send(code, operation)?;
            return Ok(id);
        }
    }
}
