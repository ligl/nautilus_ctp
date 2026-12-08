//! Reconnect pacing shared by CTP MD and Trader.

use std::time::Duration;

use nautilus_common::{
    live::{runner::try_get_system_event_sender, sender::EventSender},
    messages::{
        SystemEvent,
        system::{SocketState, SocketStateChange},
    },
};
use nautilus_model::identifiers::{ClientId, Venue};
use nautilus_network::backoff::ExponentialBackoff;

pub(crate) fn front_backoff() -> anyhow::Result<ExponentialBackoff> {
    ExponentialBackoff::new(
        Duration::from_secs(1),
        Duration::from_secs(30),
        2.0,
        250,
        false,
    )
}

/// Clear accumulated MD reconnect pacing only after a stable logged-in session.
pub(crate) fn reset_md_backoff_after_session(backoff: &mut ExponentialBackoff, uptime: Duration) {
    if uptime >= Duration::from_secs(30) {
        backoff.reset();
    }
}

/// Cursor over the immutable, validated front list. Never reprioritizes a
/// healthy active front. A complete failed sweep returns to its start.
pub(crate) struct FrontSelection {
    index: usize,
    count: usize,
}

impl FrontSelection {
    pub(crate) fn new(count: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(count > 0, "CTP front addresses are empty");
        Ok(Self { index: 0, count })
    }

    pub(crate) fn index(&self) -> usize {
        self.index
    }

    pub(crate) fn count(&self) -> usize {
        self.count
    }

    pub(crate) fn advance(&mut self) {
        self.index = (self.index + 1) % self.count;
    }
}

/// Publishes native front availability through the Nautilus system event path.
pub(crate) struct FrontStatus {
    client: ClientId,
    venue: Option<Venue>,
    endpoint: String,
    sender: Option<EventSender<SystemEvent>>,
    connected: bool,
}

impl FrontStatus {
    pub(crate) fn new(
        client: ClientId,
        venue: impl Into<Option<Venue>>,
        endpoint: impl Into<String>,
    ) -> Self {
        Self {
            client,
            venue: venue.into(),
            endpoint: endpoint.into(),
            sender: try_get_system_event_sender(),
            connected: false,
        }
    }

    pub(crate) fn child(&self, endpoint: String) -> Self {
        Self {
            client: self.client,
            venue: self.venue,
            sender: self.sender.clone(),
            endpoint,
            connected: false,
        }
    }

    pub(crate) fn client_id(&self) -> ClientId {
        self.client
    }

    pub(crate) fn update(&mut self, connected: bool) {
        if self.connected == connected {
            return;
        }
        self.connected = connected;
        if let Some(sender) = &self.sender {
            let state = if connected {
                SocketState::Connected
            } else {
                SocketState::Disconnected
            };
            let change = SocketStateChange::new(
                self.client,
                self.venue,
                self.endpoint.as_str().into(),
                state,
            );
            let _ = sender.send(SystemEvent::SocketState(change));
        }
    }
}

impl Drop for FrontStatus {
    fn drop(&mut self) {
        self.update(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_backoff_reset_requires_full_stability_interval() {
        let mut backoff = front_backoff().unwrap();
        for base in [1, 2, 4, 8, 16] {
            assert_eq!(backoff.current_delay(), Duration::from_secs(base));
            let delay = backoff.next_duration();
            assert!((Duration::from_secs(base)..=Duration::from_millis(base * 1000 + 250)).contains(&delay));
        }
        assert_eq!(backoff.current_delay(), Duration::from_secs(30));
        reset_md_backoff_after_session(&mut backoff, Duration::from_secs(30) - Duration::from_nanos(1));
        assert_eq!(backoff.current_delay(), Duration::from_secs(30));
        assert!((Duration::from_millis(29_750)..=Duration::from_secs(30)).contains(&backoff.next_duration()));

        reset_md_backoff_after_session(&mut backoff, Duration::from_secs(30));
        assert_eq!(backoff.current_delay(), Duration::from_secs(1));
        assert!((Duration::from_secs(1)..=Duration::from_millis(1250)).contains(&backoff.next_duration()));
        assert_eq!(backoff.current_delay(), Duration::from_secs(2));

        reset_md_backoff_after_session(&mut backoff, Duration::ZERO);
        assert_eq!(backoff.current_delay(), Duration::from_secs(2));
        let _ = backoff.next_duration();
        assert_eq!(backoff.current_delay(), Duration::from_secs(4));
        reset_md_backoff_after_session(&mut backoff, Duration::from_secs(31));
        assert_eq!(backoff.current_delay(), Duration::from_secs(1));
    }
}
