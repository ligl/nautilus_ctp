//! Bounded transfer of owned SPI events into the asynchronous session.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use tokio::sync::{Notify, mpsc};

use super::native::{NativeSessionFailure, NativeSessionValidity, OpenCtpCallbackQuiet};

pub(super) struct CallbackSink<T> {
    sender: mpsc::Sender<T>,
    validity: Arc<NativeSessionValidity>,
    overflow_notify: Arc<Notify>,
    openctp_quiet: OpenCtpCallbackQuiet,
}

pub(super) struct CallbackStream<T> {
    receiver: mpsc::Receiver<T>,
    validity: Arc<NativeSessionValidity>,
    overflow_notify: Arc<Notify>,
}

pub(super) fn callback_queue<T>(capacity: usize) -> (CallbackSink<T>, CallbackStream<T>) {
    let (sender, receiver) = mpsc::channel(capacity);
    let validity = Arc::new(NativeSessionValidity::new());
    let overflow_notify = Arc::new(Notify::new());
    (
        CallbackSink {
            sender,
            validity: Arc::clone(&validity),
            overflow_notify: Arc::clone(&overflow_notify),
            openctp_quiet: OpenCtpCallbackQuiet::default(),
        },
        CallbackStream { receiver, validity, overflow_notify },
    )
}

impl<T> CallbackSink<T> {
    /// The queue and its SPI callbacks must share this exact generation.
    pub(super) fn validity(&self) -> Arc<NativeSessionValidity> {
        Arc::clone(&self.validity)
    }

    pub(super) fn front_connected(&self) {
        self.validity.front_connected();
    }

    pub(super) fn front_disconnected(&self, reason: i32) {
        self.validity.front_disconnected(reason);
    }

    pub(super) fn openctp_quiet(&self) -> OpenCtpCallbackQuiet {
        self.openctp_quiet.clone()
    }

    pub(super) fn mark_callback(&self) {
        self.openctp_quiet.mark_callback();
    }

    fn fail_overflow(&self) {
        self.validity.mark_overflow();
        // A receiver may drain the full queue before the producer publishes
        // the failure. Notify retains a permit even without a pending waiter.
        self.overflow_notify.notify_one();
    }

    pub(super) fn emit(&self, event: T) {
        self.emit_with(|| event);
    }

    /// Reserve before sampling the reception clock or copying SDK fields.
    /// The single SPI producer must finish this reservation before emitting
    /// another callback. A cutoff can therefore count in-flight copies too.
    pub(super) fn emit_with(&self, event: impl FnOnce() -> T) {
        self.mark_callback();
        if self.validity.is_overflowed() {
            return;
        }
        match self.sender.try_reserve() {
            Ok(permit) => permit.send(event()),
            Err(mpsc::error::TrySendError::Full(_)) => self.fail_overflow(),
            Err(mpsc::error::TrySendError::Closed(_)) => self.validity.invalidate(),
        }
    }
}

impl<T> Drop for CallbackSink<T> {
    fn drop(&mut self) {
        self.validity.invalidate();
    }
}

impl<T> CallbackStream<T> {
    pub(super) fn invalidate(&self) {
        self.validity.invalidate();
    }

    pub(super) fn ensure_session_valid(&self) -> Result<()> {
        ensure!(self.validity.is_valid(), "CTP native session is not valid");
        Ok(())
    }

    /// Includes reserved slots whose callback payload has not been sent yet.
    pub(super) fn outstanding(&self) -> usize {
        self.receiver.max_capacity() - self.receiver.capacity()
    }

    pub(super) async fn next(&mut self) -> Result<T> {
        if self.validity.is_overflowed() {
            return Err(NativeSessionFailure::CallbackOverflow.into());
        }
        let event = tokio::select! {
            biased;
            () = self.overflow_notify.notified() => None,
            event = self.receiver.recv() => event,
        };
        if self.validity.is_overflowed() {
            return Err(NativeSessionFailure::CallbackOverflow.into());
        }
        event.context("CTP callback queue closed")
    }
}

impl<T> Drop for CallbackStream<T> {
    fn drop(&mut self) {
        self.validity.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl<T> CallbackStream<T> {
        pub(in crate::ctp_api) fn queued(&self) -> usize {
            self.receiver.len()
        }
    }

    #[tokio::test]
    async fn front_callbacks_and_overflow_share_one_generation() {
        let (sink, mut stream) = callback_queue(1);
        let validity = sink.validity();
        sink.front_connected();
        validity.confirm_login().unwrap();
        assert!(stream.ensure_session_valid().is_ok());
        sink.emit(1);
        sink.emit(2);
        assert!(!validity.is_valid());
        sink.front_disconnected(0x1001);
        assert!(validity.is_overflowed());
        assert!(stream.next().await.is_err());
        sink.front_connected();
        assert!(validity.confirm_login().is_err());
    }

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

    #[test]
    fn rejected_callback_reservation_never_constructs_payload() {
        let (sink, stream) = callback_queue::<u32>(1);
        let validity = sink.validity();
        sink.emit(1);
        sink.emit_with(|| panic!("A full queue must not construct a second payload"));
        assert!(validity.is_overflowed());
        sink.emit_with(|| panic!("An overflowed generation must not construct payloads"));
        drop(stream);

        let (sink, stream) = callback_queue::<u32>(1);
        let validity = sink.validity();
        validity.front_connected();
        validity.confirm_login().unwrap();
        drop(stream);
        sink.emit_with(|| panic!("A closed queue must not construct payloads"));
        assert!(!validity.is_valid());
    }

    #[tokio::test]
    async fn overflow_wakes_a_receiver_after_the_queue_was_drained() {
        use std::{future::{Future, poll_fn}, task::Poll};

        let (sink, mut stream) = callback_queue(1);
        let validity = sink.validity();
        validity.front_connected();
        validity.confirm_login().unwrap();
        sink.emit(1);
        assert_eq!(stream.next().await.unwrap(), 1);

        // Model the interleaving where try_send already returned Full but the
        // producer has not yet published the overflow flag.
        let mut next = Box::pin(stream.next());
        poll_fn(|cx| {
            assert!(next.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        }).await;
        sink.fail_overflow();
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), next)
            .await.unwrap().unwrap_err();
        assert!(error.to_string().contains("overflowed"));
        assert!(!validity.is_valid());
        validity.invalidate();
        assert!(validity.is_overflowed());
        assert!(stream.next().await.is_err());
    }

    #[tokio::test]
    async fn dropping_either_endpoint_invalidates_its_generation() {
        let (sink, stream) = callback_queue::<()>(1);
        let validity = sink.validity();
        validity.front_connected();
        validity.confirm_login().unwrap();
        drop(stream);
        assert!(!validity.is_valid());
        drop(sink);

        let (sink, mut stream) = callback_queue::<()>(1);
        let validity = sink.validity();
        validity.front_connected();
        validity.confirm_login().unwrap();
        drop(sink);
        assert!(!validity.is_valid());
        assert!(stream.next().await.unwrap_err().to_string().contains("closed"));
    }

    #[tokio::test]
    async fn cutoff_counts_reserved_callbacks_before_payload_copy_finishes() {
        let (sink, mut stream) = callback_queue(4);
        sink.emit(1);
        let mut cutoff_count = 0;
        sink.emit_with(|| {
            assert_eq!(stream.queued(), 1);
            cutoff_count = stream.outstanding();
            assert_eq!(cutoff_count, 2);
            2
        });
        sink.emit(3);
        assert_eq!(stream.outstanding(), 3);
        for expected in 1..=cutoff_count {
            assert_eq!(stream.next().await.unwrap(), expected);
        }
        assert_eq!(stream.outstanding(), 1);
        assert_eq!(stream.next().await.unwrap(), 3);
        assert_eq!(stream.outstanding(), 0);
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
