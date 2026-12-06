//! Serialized request IDs, flow-control pacing and callback routing.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use nautilus_common::live::dst::time;

use super::Event;
use super::super::{callback::CallbackStream, protocol::check_send};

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
            Event::Error(response)
                if response.request_id == request_id || response.request_id == 0 =>
            {
                response.check("Trader")?;
            }
            Event::Error(_) => {}
            event => return Ok(event),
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

    pub(super) async fn send(
        &mut self,
        events: &mut CallbackStream<Event>,
        operation: &str,
        mut submit: impl FnMut(i32) -> i32,
    ) -> Result<i32> {
        let mut retries = QUERY_FLOW_CONTROL_RETRIES;
        loop {
            let id = self.next_id;
            loop {
                tokio::select! {
                    biased;
                    event = next_event(events, id) => { event?; }
                    () = time::sleep_until(self.next_at) => break,
                }
            }
            self.next_id = id
                .checked_add(1)
                .context("CTP Trader request IDs exhausted")?;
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
