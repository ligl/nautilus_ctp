//! Bounded transfer of owned SPI events into the asynchronous session.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, ensure};
use tokio::sync::mpsc;

use super::native::FrontRelease;

pub(super) struct CallbackSink<T> {
    sender: mpsc::Sender<T>,
    pub(super) overflow: Arc<AtomicBool>,
    pub(super) release: Arc<FrontRelease>,
}

pub(super) struct CallbackStream<T> {
    receiver: mpsc::Receiver<T>,
    overflow: Arc<AtomicBool>,
}

pub(super) fn callback_queue<T>(capacity: usize) -> (CallbackSink<T>, CallbackStream<T>) {
    let (sender, receiver) = mpsc::channel(capacity);
    let overflow = Arc::new(AtomicBool::new(false));
    (
        CallbackSink {
            sender,
            overflow: Arc::clone(&overflow),
            release: Arc::new(FrontRelease::default()),
        },
        CallbackStream { receiver, overflow },
    )
}

impl<T> CallbackSink<T> {
    pub(super) fn emit(&self, event: T) {
        self.release.mark_callback();
        if let Err(mpsc::error::TrySendError::Full(_)) = self.sender.try_send(event) {
            self.overflow.store(true, Ordering::Release);
        }
    }
}

impl<T> CallbackStream<T> {
    pub(super) fn queued(&self) -> usize {
        self.receiver.len()
    }

    pub(super) async fn next(&mut self) -> Result<T> {
        ensure!(
            !self.overflow.load(Ordering::Acquire),
            "CTP callback queue overflowed"
        );
        let event = self
            .receiver
            .recv()
            .await
            .context("CTP callback queue closed")?;
        ensure!(
            !self.overflow.load(Ordering::Acquire),
            "CTP callback queue overflowed"
        );
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_overflow_invalidates_buffered_events() {
        let (sink, mut stream) = callback_queue(1);
        sink.emit(1);
        sink.emit(2);
        assert!(
            stream
                .next()
                .await
                .unwrap_err()
                .to_string()
                .contains("overflowed")
        );
    }

    #[tokio::test]
    async fn callback_queue_preserves_order() {
        let (sink, mut stream) = callback_queue(2);
        sink.emit(1);
        sink.emit(2);
        assert_eq!(stream.next().await.unwrap(), 1);
        assert_eq!(stream.next().await.unwrap(), 2);
    }
}
