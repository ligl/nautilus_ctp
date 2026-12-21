//! Bounded, best-effort transport from the MD worker to a host-owned recorder.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{SyncSender, TrySendError},
};

#[cfg(any(feature = "md-store", test))]
use std::{
    num::NonZeroUsize,
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    time::Duration,
};

use nautilus_core::UnixNanos;
use nautilus_model::{data::Bar, identifiers::InstrumentId, instruments::FuturesContract};

use crate::market_data::{CtpTick, RawMarketData};

/// Creates a bounded recording queue for one live CTP client.
#[cfg(any(feature = "md-store", test))]
pub fn recording_channel(capacity: NonZeroUsize) -> (RecordingSender, RecordingReceiver) {
    let (sender, receiver) = mpsc::sync_channel(capacity.get());
    let state = Arc::new(RecordingState::default());
    (
        RecordingSender {
            sender,
            state: state.clone(),
        },
        RecordingReceiver { receiver, state },
    )
}

#[derive(Debug, Default)]
struct RecordingState {
    stopped: AtomicBool,
    first_dropped_at: AtomicU64,
}

/// The host attaches this endpoint to a single CTP DataClient factory.
#[derive(Clone, Debug)]
pub struct RecordingSender {
    sender: SyncSender<RecordingEvent>,
    state: Arc<RecordingState>,
}

impl RecordingSender {
    /// Stops accepting input. Call after the live node has stopped to seal
    /// a recording whose queue did not overflow.
    pub fn stop(&self) {
        self.state.stopped.store(true, Ordering::Release);
    }

    pub(super) fn is_active(&self) -> bool {
        !self.state.stopped.load(Ordering::Acquire)
    }

    pub(super) fn offer(&self, at: UnixNanos, event: RecordingEvent) {
        if !self.is_active() {
            return;
        }
        match self.sender.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                let _ = self.state.first_dropped_at.compare_exchange(
                    0,
                    at.as_u64().max(1),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
                self.stop();
            }
            Err(TrySendError::Disconnected(_)) => self.stop(),
        }
    }
}

#[cfg(any(feature = "md-store", test))]
pub struct RecordingReceiver {
    receiver: Receiver<RecordingEvent>,
    state: Arc<RecordingState>,
}

#[cfg(any(feature = "md-store", test))]
impl RecordingReceiver {
    pub fn recv_timeout(&self, timeout: Duration) -> Result<RecordingEvent, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<RecordingEvent, TryRecvError> {
        self.receiver.try_recv()
    }

    pub fn is_stopped(&self) -> bool {
        self.state.stopped.load(Ordering::Acquire)
    }

    pub fn first_dropped_at(&self) -> Option<UnixNanos> {
        match self.state.first_dropped_at.load(Ordering::Acquire) {
            0 => None,
            at => Some(at.into()),
        }
    }
}

#[cfg(any(feature = "md-store", test))]
impl Drop for RecordingReceiver {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::Release);
    }
}

/// Inputs from the existing native session and Bar producer.
#[expect(clippy::large_enum_variant)]
pub enum RecordingEvent {
    Definitions(Vec<FuturesContract>),
    Snapshot(RecordingSnapshot),
    Bar(Bar),
    Socket { at: UnixNanos, connected: bool },
}

/// Converts native fields to the persisted snapshot on the writer thread.
pub struct RecordingSnapshot(Snapshot);

#[expect(clippy::large_enum_variant)]
enum Snapshot {
    Native(RawMarketData, InstrumentId, Option<UnixNanos>),
    Shared(Arc<CtpTick>),
}

impl RecordingSnapshot {
    pub(super) fn native(
        raw: RawMarketData,
        instrument: InstrumentId,
        timestamp: Option<UnixNanos>,
    ) -> Self {
        Self(Snapshot::Native(raw, instrument, timestamp))
    }

    pub(super) fn shared(tick: Arc<CtpTick>) -> Self {
        Self(Snapshot::Shared(tick))
    }

    pub fn into_tick(self) -> CtpTick {
        match self.0 {
            Snapshot::Native(raw, instrument, timestamp) => raw.into_tick(instrument, timestamp),
            Snapshot::Shared(tick) => Arc::unwrap_or_clone(tick),
        }
    }
}
