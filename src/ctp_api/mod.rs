//! Private boundary for CTP SDK handles, requests and callbacks.

mod md;
mod trader;

pub(crate) use md::{BookLevel, CTP_BOOK_LEVELS, MdEvent, MdSession, QuoteSnapshot};
pub(crate) use trader::{
    AccountSnapshot, ExecutionCoverage, Offset, OrderSide as CtpOrderSide, OrderSnapshot,
    OrderState, PositionBucket, PositionSide as CtpPositionSide, TraderSession, query_instrument,
};
#[cfg(test)]
pub(crate) use trader::{PositionSnapshot, TradeSnapshot};

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[cfg(feature = "ctp-tts")]
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::{CThostFtdcReqUserLoginField, CThostFtdcRspInfoField};
use rust_decimal::Decimal;
use tokio::sync::mpsc;

use crate::common::credential::CtpCredentials;

#[derive(Default)]
struct FrontRelease {
    #[cfg(feature = "ctp-tts")]
    last_callback: Mutex<Option<Instant>>,
}

impl FrontRelease {
    fn mark_callback(&self) {
        #[cfg(feature = "ctp-tts")]
        if let Ok(mut timestamp) = self.last_callback.lock() {
            *timestamp = Some(Instant::now());
        }
    }

    fn wait_for_callbacks(&self) {
        // OpenCTP 6.7.11 runs more native work after returning from SPI callbacks.
        // Leave a quiet interval before Release can destroy its ASIO context.
        #[cfg(feature = "ctp-tts")]
        {
            const QUIET_PERIOD: Duration = Duration::from_millis(250);
            let deadline = Instant::now() + QUIET_PERIOD * 2;
            loop {
                let last = self.last_callback.lock().ok().and_then(|at| *at);
                let Some(last) = last else { break };
                let remaining = QUIET_PERIOD
                    .saturating_sub(last.elapsed())
                    .min(deadline.saturating_duration_since(Instant::now()));
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining);
            }
        }
    }
}

struct CallbackSink<T> {
    sender: mpsc::Sender<T>,
    overflow: Arc<AtomicBool>,
    release: Arc<FrontRelease>,
}

struct CallbackStream<T> {
    receiver: mpsc::Receiver<T>,
    overflow: Arc<AtomicBool>,
}

fn callback_queue<T>(capacity: usize) -> (CallbackSink<T>, CallbackStream<T>) {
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
    fn emit(&self, event: T) {
        self.release.mark_callback();
        if let Err(mpsc::error::TrySendError::Full(_)) = self.sender.try_send(event) {
            self.overflow.store(true, Ordering::Release);
        }
    }
}

impl<T> CallbackStream<T> {
    async fn next(&mut self) -> Result<T> {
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

#[derive(Debug, Clone, Copy)]
struct Response {
    request_id: i32,
    error_id: i32,
    last: bool,
}

impl Response {
    fn new(info: Option<&CThostFtdcRspInfoField>, request_id: i32, last: bool) -> Self {
        Self {
            request_id,
            error_id: info.map_or(0, |info| info.ErrorID),
            last,
        }
    }

    fn check(self, operation: &str) -> Result<()> {
        ensure!(
            self.error_id == 0,
            "CTP {operation} error {}",
            self.error_id
        );
        Ok(())
    }
}

fn check_send(code: i32, operation: &str) -> Result<()> {
    ensure!(code == 0, "CTP {operation} returned {code}");
    Ok(())
}

fn put(field: &mut [i8], value: &str, label: &str) -> Result<()> {
    ensure!(
        value.is_ascii() && !value.as_bytes().contains(&0) && value.len() < field.len(),
        "Invalid CTP {label} field"
    );
    field.fill(0);
    for (destination, byte) in field.iter_mut().zip(value.bytes()) {
        *destination = byte as i8;
    }
    Ok(())
}

fn text(field: &[i8]) -> String {
    let bytes = field
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).trim_end().to_owned()
}

fn sdk_decimal(value: f64) -> Option<Decimal> {
    // CTP exposes these fields as doubles and can return DBL_MAX for a missing price.
    if !value.is_finite() {
        return None;
    }
    value.to_string().parse().ok()
}

fn user_login(credentials: &CtpCredentials) -> Result<CThostFtdcReqUserLoginField> {
    let mut request = CThostFtdcReqUserLoginField::default();
    put(&mut request.BrokerID, &credentials.broker_id, "BrokerID")?;
    put(&mut request.UserID, &credentials.user_id, "UserID")?;
    put(
        &mut request.Password,
        credentials.password.expose_secret(),
        "Password",
    )?;
    Ok(request)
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

    #[rstest::rstest]
    fn sdk_price_sentinel_is_missing() {
        assert_eq!(sdk_decimal(f64::MAX), None);
        assert_eq!(sdk_decimal(f64::NAN), None);
        assert_eq!(sdk_decimal(0.2), Some(Decimal::new(2, 1)));
    }
}
