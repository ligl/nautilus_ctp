//! Serialized request IDs, flow-control pacing and callback routing.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::live::dst::time;

use super::Event;
#[cfg(test)]
use super::{PrivateBatch, TraderHealth, commands::{CommandAttempt, CommandOutcome, ReplyEvidence}};
use super::super::{callback::CallbackStream, native::NativeSessionValidity, protocol::check_send};

// Bound unresolved observations until a downstream economic consumer exists.
// Do not silently evict, conflate, or synthesize execution facts.
pub(super) const MAX_PRIVATE_OBSERVATIONS: usize = 4096;
#[cfg(test)]
const MAX_RESOLVED_ATTEMPTS: usize = 4096;

#[cfg(test)]
struct ResolvedAttempt {
    attempt: Arc<CommandAttempt>,
    outcome: CommandOutcome,
    evidence: Option<ReplyEvidence>,
}

/// One consumer for the native queue, including during request pacing.
/// Private payloads are retained, not passed to response extractors.
pub(super) struct TraderEvents {
    stream: CallbackStream<Event>,
    validity: Arc<NativeSessionValidity>,
    private: Vec<Event>,
    #[cfg(test)]
    attempts: std::collections::HashMap<i32, Arc<CommandAttempt>>,
    #[cfg(test)]
    resolved_attempts: std::collections::HashMap<i32, ResolvedAttempt>,
    #[cfg(test)]
    resolved_order: std::collections::VecDeque<i32>,
}

impl TraderEvents {
    pub(super) fn new(stream: CallbackStream<Event>, validity: Arc<NativeSessionValidity>) -> Self {
        Self {
            stream, validity, private: Vec::new(),
            #[cfg(test)]
            attempts: std::collections::HashMap::new(),
            #[cfg(test)]
            resolved_attempts: std::collections::HashMap::new(),
            #[cfg(test)]
            resolved_order: std::collections::VecDeque::new(),
        }
    }

    /// Register before the SDK call (including reentrant callbacks).
    /// Only fixture sends are currently admitted.
    #[cfg(test)]
    pub(super) fn register_attempt(&mut self, attempt: super::commands::CommandAttempt) -> Result<()> {
        ensure!(attempt.id > 0 && !self.attempts.contains_key(&attempt.id)
            && !self.resolved_attempts.contains_key(&attempt.id)
            && self.attempts.len() < MAX_PRIVATE_OBSERVATIONS,
            "CTP command attempt identity or capacity conflict");
        self.attempts.insert(attempt.id, Arc::new(attempt));
        Ok(())
    }

    fn ensure_session_valid(&self) -> Result<()> {
        self.stream.ensure_session_valid()
    }

    /// Retire only the prefix the downstream owner has accepted. A failed
    /// delivery may have partially applied side effects; retain that event
    /// and its untouched suffix, retire the generation, and require standard
    /// reconciliation rather than retrying in this session.
    pub(super) fn consume_private(
        &mut self, mut consumer: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        self.ensure_session_valid()?;
        let mut consumed = 0;
        let result = self.private.iter().try_for_each(|event| {
            consumer(event.clone_private())?;
            consumed += 1;
            Ok(())
        });
        self.private.drain(..consumed);
        if result.is_err() {
            self.validity.invalidate();
            log::warn!("CTP private delivery failed after {consumed} observations; {} retained for generation retirement",
                self.private.len());
        }
        result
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

    #[cfg(test)]
    pub(super) fn private_batch(&self, health: TraderHealth) -> Result<PrivateBatch> {
        ensure!(Arc::ptr_eq(&self.validity, &health.session_valid),
            "CTP observation consumer belongs to another generation");
        self.ensure_session_valid()?;
        let resolved_revision = health.resolved_revision.load(std::sync::atomic::Ordering::Acquire);
        let revision = health.private_revision();
        ensure!(revision.checked_sub(resolved_revision) == Some(u64::try_from(self.private.len())?),
            "CTP private callbacks are not fully retained at this boundary");
        let events = self.private.iter().map(Event::clone_private).collect();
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
            if let Event::PrivateCommand(_, row) = event {
                for id in [row.payload_id(), row.api_request_id].into_iter().flatten() {
                    if seen.insert(id)
                        && let Some(attempt) = self.attempts.get(&id)
                    {
                        attempts.push(Arc::clone(attempt));
                    }
                }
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

    #[cfg(test)]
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
        // Rebuild the complete grouping from the live buffer. A caller
        // cannot acknowledge a convenient subset of a conflicting group.
        let current = self.private_batch(health.clone())?;
        ensure!(current.order_groups()?.iter().any(|group| group.same_events(batch)),
            "CTP private acknowledgement does not cover one complete current order group");
        let replies = batch.command_evidence()?;
        let outcome = if batch.attempts.is_empty() { None } else {
            Some(CommandOutcome::from_order(order.order()).context("Missing resolved command outcome")?)
        };
        let mut next = batch.events.iter().peekable();
        let mut retained = Vec::with_capacity(self.private.len() - batch.events.len());
        for event in &self.private {
            if next.peek().is_some_and(|observed| event.same_private(observed)) {
                next.next();
            } else {
                retained.push(event.clone_private());
            }
        }
        ensure!(next.peek().is_none(), "CTP private acknowledgement payload mismatch");
        // resolved_revision is a count of resolved observations, not an
        // ingress sequence frontier. It increases exactly by the retired
        // group size; other groups and callbacks racing this ack survive.
        let resolved = batch.resolved_revision.checked_add(u64::try_from(batch.events.len())?)
            .context("CTP private resolved count overflow")?;
        ensure!(health.resolved_revision.compare_exchange(
            batch.resolved_revision, resolved, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok(), "CTP private acknowledgement count changed");
        self.private = retained;
        for attempt in &batch.attempts {
            self.attempts.remove(&attempt.id);
            // All facts were resolved before this point. Retain only the
            // bounded protocol witness; eviction never discards an unresolved
            // observation, and a later unknown reply remains retained.
            if self.resolved_order.len() == MAX_RESOLVED_ATTEMPTS
                && let Some(oldest) = self.resolved_order.pop_front()
            {
                self.resolved_attempts.remove(&oldest);
            }
            self.resolved_order.push_back(attempt.id);
            self.resolved_attempts.insert(attempt.id, ResolvedAttempt {
                attempt: Arc::clone(attempt), outcome: outcome.expect("validated above"),
                evidence: replies.get(&attempt.id).copied(),
            });
        }
        Ok(())
    }

    /// Resolve only late replies covered by an already acknowledged command.
    /// No Core state is read, no new Core event generated, no freshness reset.
    /// Unmatched, ambiguous, incomplete or contradictory replies stay owned.
    #[cfg(test)]
    pub(super) fn resolve_late_commands(&mut self, health: &TraderHealth) -> Result<usize> {
        use std::sync::atomic::Ordering;
        ensure!(Arc::ptr_eq(&self.validity, &health.session_valid), "Foreign CTP command receipt generation");
        self.ensure_session_valid()?;
        if self.resolved_attempts.is_empty() || self.private.is_empty() {
            return Ok(0);
        }
        let mut verified = std::collections::HashMap::<i32, Option<ReplyEvidence>>::new();
        for event in &self.private {
            let Event::PrivateCommand(_, reply) = event else { continue };
            let Some(id) = reply.payload_id() else { continue };
            let Some(receipt) = self.resolved_attempts.get(&id) else { continue };
            let candidate = receipt.attempt.verify(reply).ok().filter(|evidence|
                receipt.attempt.accepts_outcome(receipt.outcome, Some(*evidence))
                    && receipt.evidence.is_none_or(|previous| previous == *evidence));
            let entry = verified.entry(id).or_insert(candidate);
            if *entry != candidate { *entry = None; }
        }
        if !verified.values().any(Option::is_some) { return Ok(0); }
        let resolved = |event: &Event| matches!(event, Event::PrivateCommand(_, reply)
            if reply.payload_id().is_some_and(|id| verified.get(&id).is_some_and(Option::is_some)));
        let removed = self.private.iter().filter(|event| resolved(event)).count();
        let previous = health.resolved_revision.load(Ordering::Acquire);
        let count = previous.checked_add(u64::try_from(removed)?).context("CTP late reply resolved count overflow")?;
        ensure!(count <= health.private_revision() && health.resolved_revision.compare_exchange(
            previous, count, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok(), "CTP late reply acknowledgement count changed");
        self.private.retain(|event| !resolved(event));
        for (id, evidence) in verified {
            if let Some(evidence) = evidence {
                self.resolved_attempts.get_mut(&id).expect("verified receipt").evidence = Some(evidence);
            }
        }
        Ok(removed)
    }

    pub(super) async fn next(&mut self, request_id: i32) -> Result<Event> {
        match next_event(&mut self.stream, request_id).await? {
            event @ (Event::PrivateOrder(..) | Event::PrivateTrade(..) | Event::PrivateCommand(..)) => {
                let query_error = match &event {
                    Event::PrivateCommand(_, observation)
                        if observation.source == super::commands::CommandSource::GeneralError
                            && (observation.api_request_id == Some(request_id) || observation.api_request_id == Some(0)) =>
                    {
                        Some(observation.error_id)
                    }
                    _ => None,
                };
                if self.private.len() >= MAX_PRIVATE_OBSERVATIONS {
                    self.validity.invalidate();
                    bail!("CTP unresolved private observation capacity exceeded");
                }
                self.private.push(event);
                if let Some(Event::PrivateCommand(received_at, observation)) = self.private.last() {
                    log::debug!("CTP private command retained at {received_at}: {:?}, error_id={:?}",
                        observation.source, observation.error_id);
                }
                if let Some(error) = query_error {
                    bail!("CTP Trader error {error:?}");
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
        #[cfg(test)]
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
        submit: impl FnMut(i32) -> i32,
    ) -> Result<i32> {
        self.send_with(events, operation, submit, &mut |_| Ok(())).await
    }

    pub(super) fn next_at(&self) -> time::Instant {
        self.next_at
    }

    /// The same pacing and request namespace, with an optional downstream
    /// consumer for private facts already retained by the native queue.
    pub(super) async fn send_with(
        &mut self,
        events: &mut TraderEvents,
        operation: &str,
        mut submit: impl FnMut(i32) -> i32,
        on_event: &mut (impl FnMut(&mut TraderEvents) -> Result<()> + Send),
    ) -> Result<i32> {
        let mut retries = QUERY_FLOW_CONTROL_RETRIES;
        loop {
            events.ensure_session_valid()?;
            let id = self.next_id;
            loop {
                tokio::select! {
                    biased;
                    event = events.next(id) => {
                        on_event(events)?;
                        event?;
                    }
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
