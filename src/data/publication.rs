//! Bounds CTP's outstanding events on the Nautilus data dispatcher.

use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, ensure};
use nautilus_common::{
    live::sender::EventSender,
    messages::{DataEvent, data::DataResponseEnvelope},
    msgbus::{self, TypedHandler},
};
use nautilus_core::{UUID4, time::get_atomic_clock_realtime};
use nautilus_model::data::Data;
use tokio::sync::Notify;
use super::recording::{RecordingEvent, RecordingSender};

const BATCH_SIZE: usize = 256;

#[derive(Default)]
struct DispatcherAck {
    awaiting_ack: AtomicBool,
    acknowledged: Notify,
}

/// A private dispatcher acknowledgement travels on the same FIFO as the data.
/// Waiting for it before issuing a second marker bounds two batches in flight.
/// A stalled dispatcher is treated as a feed gap so deltas and bars can rebase.
pub(super) struct DataPublisher {
    sender: EventSender<DataEvent>,
    correlation: UUID4,
    receipt: Arc<DispatcherAck>,
    batch_size: usize,
    pub(super) recording: Option<RecordingSender>,
}

impl DataPublisher {
    pub(super) fn new(sender: EventSender<DataEvent>) -> Result<Self> {
        let correlation = UUID4::new();
        let receipt = Arc::new(DispatcherAck::default());
        arm_ack(correlation, Arc::downgrade(&receipt))?;
        Ok(Self {
            sender,
            correlation,
            receipt,
            batch_size: 0,
            recording: None,
        })
    }

    pub(super) fn correlation(&self) -> UUID4 {
        self.correlation
    }

    pub(super) fn publish(&mut self, data: Data) -> Result<bool> {
        if self.batch_size == BATCH_SIZE && !self.send_marker()? {
            return Ok(false);
        }
        if let (Some(recording), Data::Bar(bar)) = (&self.recording, &data) {
            recording.offer(bar.ts_init, RecordingEvent::Bar(*bar));
        }
        if self.sender.send(DataEvent::Data(data)).is_err() {
            return Ok(false);
        }
        self.batch_size += 1;
        Ok(true)
    }

    pub(super) fn record_socket(&self, connected: bool) {
        if let Some(recording) = &self.recording {
            let at = get_atomic_clock_realtime().get_time_ns();
            recording.offer(at, RecordingEvent::Socket { at, connected });
        }
    }

    fn send_marker(&mut self) -> Result<bool> {
        ensure!(
            !self.receipt.awaiting_ack.swap(true, Ordering::AcqRel),
            "Nautilus CTP data dispatcher is behind by more than {BATCH_SIZE} events",
        );
        let marker = DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(self.correlation, None));
        if self.sender.send(marker).is_err() {
            return Ok(false);
        }
        self.batch_size = 0;
        Ok(true)
    }

    async fn wait_for_ack(&self) {
        // notify_one retains a permit if the acknowledgement arrives before
        // this future waits. Always recheck the actual predicate.
        while self.receipt.awaiting_ack.load(Ordering::Acquire) {
            self.receipt.acknowledged.notified().await;
        }
    }

    /// Stop producing events while draining both the outstanding marker and
    /// any unmarked tail. This is dispatcher progress, not application success.
    pub(super) async fn drain(&mut self) -> Result<()> {
        self.wait_for_ack().await;
        if self.batch_size != 0 {
            ensure!(self.send_marker()?, "Nautilus CTP data dispatcher closed");
            self.wait_for_ack().await;
        }
        Ok(())
    }

}

/// Host-owned registration cleanup. Retain the correlation until the host
/// bus can actually remove it; a borrowed bus is not successful cleanup.
pub(super) fn remove_handler(correlation: &mut Option<UUID4>) -> Result<()> {
    let Some(id) = *correlation else { return Ok(()) };
    let bus = msgbus::try_get_message_bus().context("Nautilus data dispatcher message bus is unavailable")?;
    bus.try_borrow_mut()
        .context("Nautilus data dispatcher message bus is borrowed during cleanup")?
        .take_response_handler(&id);
    *correlation = None;
    Ok(())
}

fn arm_ack(correlation: UUID4, receipt: Weak<DispatcherAck>) -> Result<()> {
    let handler = TypedHandler::from(move |_: &DataResponseEnvelope| {
        if let Some(ack) = receipt.upgrade() {
            // A terminal envelope removes its handler before invoking it.
            match arm_ack(correlation, receipt.clone()) {
                Ok(()) => {
                    ack.awaiting_ack.store(false, Ordering::Release);
                    ack.acknowledged.notify_one();
                }
                Err(error) => {
                    log::error!("Could not arm CTP data dispatcher acknowledgement: {error:#}")
                }
            }
        }
    });
    msgbus::get_message_bus()
        .try_borrow_mut()
        .context("Nautilus data dispatcher message bus is borrowed")?
        .register_response_handler(&correlation, handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    impl DataPublisher {
        fn ready(&self) -> bool {
            self.batch_size < BATCH_SIZE || !self.receipt.awaiting_ack.load(Ordering::Acquire)
        }
    }

    use nautilus_model::{
        data::QuoteTick,
        types::{Price, Quantity},
    };

    #[test]
    fn handler_cleanup_retains_correlation_on_borrow_conflict() {
        let (sender, _events) = tokio::sync::mpsc::unbounded_channel();
        let publisher = DataPublisher::new(sender.into()).unwrap();
        let id = publisher.correlation();
        let mut correlation = Some(id);
        let bus = msgbus::get_message_bus();
        let borrowed = bus.borrow_mut();
        assert!(remove_handler(&mut correlation).is_err());
        assert_eq!(correlation, Some(id));
        assert!(borrowed.get_response_handler(&id).is_some());
        drop(borrowed);
        remove_handler(&mut correlation).unwrap();
        assert!(correlation.is_none());
        assert!(bus.borrow().get_response_handler(&id).is_none());
        remove_handler(&mut correlation).unwrap();
    }

    #[tokio::test]
    async fn recovery_drains_unmarked_tail_after_the_outstanding_ack() {
        use std::{future::{Future, poll_fn}, task::Poll};
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut publisher = DataPublisher::new(sender.into()).unwrap();
        let quote = QuoteTick::new(
            "rb2701.SHFE".parse().unwrap(),
            Price::from("3100"), Price::from("3101"),
            Quantity::from(1), Quantity::from(1), 1.into(), 1.into(),
        );
        for _ in 0..BATCH_SIZE + 2 {
            assert!(publisher.publish(quote.into()).unwrap());
        }
        let mut drain = Box::pin(publisher.drain());
        poll_fn(|cx| {
            assert!(drain.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        }).await;
        for _ in 0..BATCH_SIZE {
            assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(_)));
        }
        let DataEvent::ResponseEnvelope(first) = events.try_recv().unwrap() else {
            panic!("expected first marker");
        };
        msgbus::send_response_envelope(&first);
        poll_fn(|cx| {
            assert!(drain.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        }).await;
        for _ in 0..2 {
            assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(_)));
        }
        let DataEvent::ResponseEnvelope(tail) = events.try_recv().unwrap() else {
            panic!("expected tail marker");
        };
        assert!(events.is_empty());
        msgbus::send_response_envelope(&tail);
        drain.await.unwrap();
        assert!(publisher.publish(quote.into()).unwrap());
    }

    #[test]
    fn dispatcher_stall_limits_queued_events_and_ack_allows_progress() {
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut publisher = DataPublisher::new(sender.into()).unwrap();
        let quote = QuoteTick::new(
            "rb2701.SHFE".parse().unwrap(),
            Price::from("3100"),
            Price::from("3101"),
            Quantity::from(1),
            Quantity::from(1),
            1.into(),
            1.into(),
        );
        for _ in 0..2 * BATCH_SIZE {
            assert!(publisher.publish(quote.into()).unwrap());
        }
        assert_eq!(events.len(), 2 * BATCH_SIZE + 1);
        assert!(!publisher.ready());
        assert!(publisher.publish(quote.into()).is_err());
        for _ in 0..BATCH_SIZE {
            assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(_)));
        }
        let DataEvent::ResponseEnvelope(ack) = events.try_recv().unwrap() else {
            panic!("expected dispatcher marker")
        };
        msgbus::send_response_envelope(&ack);
        assert!(publisher.ready());
        assert!(publisher.publish(quote.into()).unwrap());
    }
}
