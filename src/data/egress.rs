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
use nautilus_core::UUID4;
use nautilus_model::data::Data;

const BATCH_SIZE: usize = 256;

/// A private dispatcher acknowledgement travels on the same FIFO as the data.
/// Waiting for it before issuing a second marker bounds two batches in flight.
/// A stalled dispatcher is treated as a feed gap so deltas and bars can rebase.
pub(super) struct Egress {
    sender: EventSender<DataEvent>,
    correlation: UUID4,
    awaiting_ack: Arc<AtomicBool>,
    batch_size: usize,
}

impl Egress {
    pub(super) fn new(sender: EventSender<DataEvent>) -> Result<Self> {
        let correlation = UUID4::new();
        let awaiting_ack = Arc::new(AtomicBool::new(false));
        arm_ack(correlation, Arc::downgrade(&awaiting_ack))?;
        Ok(Self {
            sender,
            correlation,
            awaiting_ack,
            batch_size: 0,
        })
    }

    pub(super) fn correlation(&self) -> UUID4 {
        self.correlation
    }

    pub(super) fn publish(&mut self, data: Data) -> Result<bool> {
        if self.batch_size == BATCH_SIZE {
            ensure!(
                !self.awaiting_ack.swap(true, Ordering::AcqRel),
                "Nautilus CTP data dispatcher is behind by more than {BATCH_SIZE} events",
            );
            let marker =
                DataEvent::ResponseEnvelope(DataResponseEnvelope::terminal(self.correlation, None));
            if self.sender.send(marker).is_err() {
                return Ok(false);
            }
            self.batch_size = 0;
        }
        if self.sender.send(DataEvent::Data(data)).is_err() {
            return Ok(false);
        }
        self.batch_size += 1;
        Ok(true)
    }

    pub(super) fn ready(&self) -> bool {
        self.batch_size < BATCH_SIZE || !self.awaiting_ack.load(Ordering::Acquire)
    }
}

fn arm_ack(correlation: UUID4, awaiting_ack: Weak<AtomicBool>) -> Result<()> {
    let handler = TypedHandler::from(move |_: &DataResponseEnvelope| {
        if let Some(ack) = awaiting_ack.upgrade() {
            // A terminal envelope removes its handler before invoking it.
            match arm_ack(correlation, awaiting_ack.clone()) {
                Ok(()) => ack.store(false, Ordering::Release),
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
    use nautilus_model::{
        data::QuoteTick,
        types::{Price, Quantity},
    };

    #[test]
    fn dispatcher_stall_limits_queued_events_and_ack_allows_progress() {
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut egress = Egress::new(sender.into()).unwrap();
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
            assert!(egress.publish(quote.into()).unwrap());
        }
        assert_eq!(events.len(), 2 * BATCH_SIZE + 1);
        assert!(!egress.ready());
        assert!(egress.publish(quote.into()).is_err());
        for _ in 0..BATCH_SIZE {
            assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(_)));
        }
        let DataEvent::ResponseEnvelope(ack) = events.try_recv().unwrap() else {
            panic!("expected dispatcher marker")
        };
        msgbus::send_response_envelope(&ack);
        assert!(egress.ready());
        assert!(egress.publish(quote.into()).unwrap());
    }
}
