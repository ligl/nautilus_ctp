//! Serialized request IDs, flow-control pacing and callback routing.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::live::dst::time;

use super::{Event, TraderPrivateEvent};
use super::super::{callback::CallbackStream, native::NativeSessionValidity, protocol::check_send};

// Bound unresolved observations until a downstream economic consumer exists.
// Do not silently evict, conflate, or synthesize execution facts.
pub(super) const MAX_PRIVATE_OBSERVATIONS: usize = 4096;

/// One consumer for the native queue, including during request pacing.
/// Private payloads are retained, not passed to response extractors.
pub(super) struct TraderEvents {
    stream: CallbackStream<Event>,
    private: Vec<TraderPrivateEvent>,
}

impl TraderEvents {
    pub(super) fn new(stream: CallbackStream<Event>) -> Self {
        Self { stream, private: Vec::new() }
    }

    fn ensure_session_valid(&self) -> Result<()> {
        self.stream.ensure_session_valid()
    }

    /// Retire only the prefix the downstream owner has accepted. A failed
    /// delivery may have partially applied side effects; retain that event
    /// and its untouched suffix, retire the generation, and require standard
    /// reconciliation rather than retrying in this session.
    pub(super) fn consume_private(
        &mut self, mut consumer: impl FnMut(TraderPrivateEvent) -> Result<()>,
    ) -> Result<()> {
        self.ensure_session_valid()?;
        let mut consumed = 0;
        let result = self.private.iter().try_for_each(|event| {
            consumer(event.clone())?;
            consumed += 1;
            Ok(())
        });
        self.private.drain(..consumed);
        if result.is_err() {
            self.stream.invalidate();
            log::warn!("CTP private delivery failed after {consumed} observations; {} retained for generation retirement",
                self.private.len());
        }
        result
    }


    /// Scope validation is part of delivery, not receipt. Keep the exact
    /// failed observation and suffix if any downstream validation fails.
    pub(super) fn consume_scoped_private(
        &mut self, broker: &str, investor: &str, account: &str,
        mut consumer: impl FnMut(TraderPrivateEvent) -> Result<()>,
    ) -> Result<()> {
        self.consume_private(|event| {
            event.ensure_scope(broker, investor, account)?;
            consumer(event)
        })
    }

    pub(super) async fn next(&mut self, request_id: i32) -> Result<Event> {
        match self.stream.next().await? {
            Event::Disconnected(reason) => bail!("CTP Trader disconnected ({reason})"),
            Event::Connected if request_id != 0 => {
                bail!("CTP Trader connection changed during a request");
            }
            Event::Private(event) => {
                let query_error = match &event {
                    TraderPrivateEvent::Command(_, observation)
                        if observation.source == super::commands::CommandSource::GeneralError
                            && (observation.api_request_id == Some(request_id) || observation.api_request_id == Some(0)) =>
                    {
                        Some(observation.error_id)
                    }
                    _ => None,
                };
                match &event {
                    TraderPrivateEvent::Order(received_at, row) => {
                        log::debug!("CTP private order observed at {received_at}: native status={}, submit_status={}",
                            row.row.order_status, row.row.order_submit_status);
                    }
                    TraderPrivateEvent::Trade(received_at, row) => {
                        log::debug!("CTP private trade observed at {received_at}: quantity={}", row.row.quantity);
                    }
                    TraderPrivateEvent::Command(..) => {}
                }
                if self.private.len() >= MAX_PRIVATE_OBSERVATIONS {
                    self.stream.invalidate();
                    bail!("CTP unresolved private observation capacity exceeded");
                }
                self.private.push(event);
                if let Some(TraderPrivateEvent::Command(received_at, observation)) = self.private.last() {
                    log::debug!("CTP private command retained at {received_at}: {:?}, error_id={:?}",
                        observation.source, observation.error_id);
                }
                if let Some(error) = query_error {
                    bail!("CTP Trader error {error:?}");
                }
                Ok(Event::PrivateActivity)
            }
            Event::PrivateGap => {
                self.stream.invalidate();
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
    }
}

pub(super) const FIRST_REQUEST_ID: i32 = 3;
pub(super) const QUERY_INTERVAL: Duration = Duration::from_millis(1100);
const QUERY_FLOW_CONTROL_RETRIES: usize = 1;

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

/// One native request ID sequence for the Trader session, plus minimum
/// spacing between SDK query attempts. Commands share IDs, not query pacing.
pub(super) struct TraderRequests {
    next_id: i32,
    next_query_at: time::Instant,
}

impl TraderRequests {
    pub(super) fn new() -> Self {
        Self {
            next_id: FIRST_REQUEST_ID,
            next_query_at: time::Instant::now(),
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

    pub(super) fn next_query_at(&self) -> time::Instant {
        self.next_query_at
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
                    () = time::sleep_until(self.next_query_at) => break,
                }
            }
            events.ensure_session_valid()?;
            let id = self.reserve_id()?;
            self.next_query_at = time::Instant::now() + QUERY_INTERVAL;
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

#[cfg(test)]
mod tests {
    use super::*;

    impl TraderEvents {
        pub(in crate::ctp_api::trader) fn outstanding(&self) -> usize {
            self.stream.outstanding()
        }
    
        pub(in crate::ctp_api::trader) fn private_observations(&self) -> &[TraderPrivateEvent] {
            &self.private
        }
    }
}
