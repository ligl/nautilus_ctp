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

    pub(crate) fn child_for_venue(&self, venue: Venue, endpoint: String) -> Self {
        let mut status = self.child(endpoint);
        status.venue = Some(venue);
        status
    }

    pub(crate) fn client_id(&self) -> ClientId {
        self.client
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.connected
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
