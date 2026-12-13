//! Serialized request IDs, flow-control pacing and callback routing.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use nautilus_common::live::dst::time;

use super::Event;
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
}

impl TraderEvents {
    pub(super) fn new(stream: CallbackStream<Event>, validity: Arc<NativeSessionValidity>) -> Self {
        Self {
            stream, validity, private: Vec::new(),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    impl TraderEvents {
        pub(in crate::ctp_api::trader) fn outstanding(&self) -> usize {
            self.stream.outstanding()
        }
    
        pub(in crate::ctp_api::trader) fn private_observations(&self) -> &[Event] {
            &self.private
        }
    }
}
