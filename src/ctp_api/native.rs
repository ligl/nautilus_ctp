//! Native handle ownership, SDK lifetime and per-generation validity.

use std::{
    collections::BTreeMap,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

#[cfg(feature = "openctp-v6_7_11")]
use std::{thread, time::Instant};

use anyhow::{Context, Result, ensure};

pub(super) fn sdk_path(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Cannot resolve CTP SDK library {}", path.display()))?;
    ensure!(
        path.is_file() && path.to_str().is_some(),
        "Invalid CTP SDK library path"
    );
    Ok(path)
}

pub(super) fn keep_sdk_loaded(path: PathBuf, library: Option<libloading::Library>) {
    static LIBRARIES: OnceLock<Mutex<BTreeMap<PathBuf, libloading::Library>>> = OnceLock::new();
    if let Some(library) = library {
        // Keep native code mapped across handle generations, including when SDK
        // worker cleanup outlives Release.
        LIBRARIES
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(path)
            .or_insert(library);
    }
}

#[derive(Debug)]
pub(crate) enum NativeReleaseError {
    Timeout,
    Failed,
    Unconfirmed,
}

impl std::fmt::Display for NativeReleaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Timeout => "CTP native Release timed out",
            Self::Failed => "CTP native Release completion was not confirmed",
            Self::Unconfirmed => "Previous CTP native resources are not confirmed released",
        })
    }
}

impl std::error::Error for NativeReleaseError {}

/// One native resource slot per logical client, independent of its task generation.
/// A cancelled future must not make a native handle appear released.
#[derive(Clone, Default)]
pub(crate) struct NativeFrontSlot(Arc<AtomicBool>);

impl NativeFrontSlot {
    pub(crate) fn ensure_idle(&self) -> Result<()> {
        if self.0.load(Ordering::Acquire) {
            return Err(NativeReleaseError::Unconfirmed.into());
        }
        Ok(())
    }

    pub(super) fn acquire(&self) -> Result<NativeFrontLease> {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| NativeReleaseError::Unconfirmed)?;
        Ok(NativeFrontLease(Arc::clone(&self.0)))
    }
}

// Deliberately not an RAII unlock: an unconfirmed constructor or release
// failure must leave the client blocked. Only completed native cleanup unlocks.
pub(super) struct NativeFrontLease(Arc<AtomicBool>);

impl NativeFrontLease {
    fn complete(self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) struct NativeFront<A: Send + 'static, S: Send + ?Sized + 'static> {
    resources: Option<(A, Box<S>, tempfile::TempDir, Arc<FrontRelease>, NativeFrontLease)>,
    release: fn(&A),
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> NativeFront<A, S> {
    pub(super) fn new(
        api: A,
        spi: Box<S>,
        flow: tempfile::TempDir,
        quiet: Arc<FrontRelease>,
        release: fn(&A),
        lease: NativeFrontLease,
    ) -> Self {
        Self {
            resources: Some((api, spi, flow, quiet, lease)),
            release,
        }
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        if let Some(close) = self.take_release() {
            let done = Self::release_in_background(close);
            nautilus_common::live::dst::time::timeout(Duration::from_secs(2), done)
                .await
                .map_err(|_| NativeReleaseError::Timeout)?
                .map_err(|_| NativeReleaseError::Failed)?;
        }
        Ok(())
    }

    fn take_release(&mut self) -> Option<impl FnOnce() + Send + 'static> {
        let (api, spi, flow, quiet, lease) = self.resources.take()?;
        let release = self.release;
        Some(move || {
            quiet.wait_for_callbacks();
            release(&api);
            // The SDK can still use the SPI and flow directory during Release.
            drop((api, spi, flow));
            lease.complete();
        })
    }

    fn release_in_background(
        close: impl FnOnce() + Send + 'static,
    ) -> tokio::sync::oneshot::Receiver<()> {
        let (done, receiver) = tokio::sync::oneshot::channel();
        let release = move || {
            close();
            let _ = done.send(());
        };
        // A stuck native Release must not keep the Tokio runtime alive on shutdown.
        let release = Arc::new(std::sync::Mutex::new(Some(release)));
        let background = Arc::clone(&release);
        if let Err(error) = std::thread::Builder::new()
            .name("ctp-sdk-release".into())
            .spawn(move || {
                if let Some(release) = background
                    .lock()
                    .ok()
                    .and_then(|mut release| release.take())
                {
                    release();
                }
            })
        {
            log::error!("Could not spawn CTP SDK release thread: {error}");
            // Preserve the SDK/SPI lifetime if thread creation fails.
            if let Some(release) = release.lock().ok().and_then(|mut release| release.take()) {
                release();
            }
        }
        receiver
    }
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> Deref for NativeFront<A, S> {
    type Target = A;

    fn deref(&self) -> &A {
        &self.resources.as_ref().expect("CTP front is open").0
    }
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> Drop for NativeFront<A, S> {
    fn drop(&mut self) {
        if let Some(close) = self.take_release() {
            drop(Self::release_in_background(close));
        }
    }
}

#[derive(Default)]
pub(super) struct FrontRelease {
    #[cfg(feature = "openctp-v6_7_11")]
    last_callback: Mutex<Option<Instant>>,
}

impl FrontRelease {
    pub(super) fn mark_callback(&self) {
        #[cfg(feature = "openctp-v6_7_11")]
        if let Ok(mut timestamp) = self.last_callback.lock() {
            *timestamp = Some(Instant::now());
        }
    }

    fn wait_for_callbacks(&self) {
        // OpenCTP 6.7.11 runs more native work after returning from SPI callbacks.
        // Leave a quiet interval before Release can destroy its ASIO context.
        #[cfg(feature = "openctp-v6_7_11")]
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

/// The validity of this one native CTP handle. Once invalidated it cannot
/// become valid again; reconnect uses a new handle and callback queue.
pub(super) struct NativeSessionValidity {
    state: AtomicU8,
    overflow: Arc<AtomicBool>,
}

impl NativeSessionValidity {
    const WAITING: u8 = 0;
    const CONNECTED: u8 = 1;
    const LOGGED_IN: u8 = 2;
    const INVALID: u8 = 3;

    pub(super) fn new(overflow: Arc<AtomicBool>) -> Self {
        Self {
            state: AtomicU8::new(Self::WAITING),
            overflow,
        }
    }

    pub(super) fn front_connected(&self) {
        if self
            .state
            .compare_exchange(
                Self::WAITING,
                Self::CONNECTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.invalidate();
        }
    }

    pub(super) fn is_connecting(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::CONNECTED
            && !self.overflow.load(Ordering::Acquire)
    }

    pub(super) fn confirm_login(&self) -> Result<()> {
        ensure!(
            self.state
                .compare_exchange(
                    Self::CONNECTED,
                    Self::LOGGED_IN,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
                && self.is_valid(),
            "CTP native session invalidated during login"
        );
        Ok(())
    }

    pub(super) fn invalidate(&self) {
        self.state.store(Self::INVALID, Ordering::Release);
    }

    pub(super) fn is_valid(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::LOGGED_IN
            && !self.overflow.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn valid_for_test() -> Self {
        let state = Self::new(Arc::new(AtomicBool::new(false)));
        state.front_connected();
        state.confirm_login().unwrap();
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn release_completion_failure_is_distinct_from_connection_failure() {
        let slot = NativeFrontSlot::default();
        let mut front = NativeFront::new(
            (),
            Box::new(()),
            tempfile::tempdir().unwrap(),
            Arc::new(FrontRelease::default()),
            |_| panic!("test release failure"),
            slot.acquire().unwrap(),
        );
        let error = front.close().await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<NativeReleaseError>(),
            Some(NativeReleaseError::Failed)
        ));
        assert!(slot.ensure_idle().is_err());
        assert!(slot.acquire().is_err());
    }

    #[tokio::test]
    async fn cancelled_close_keeps_slot_until_native_release_finishes() {
        struct ReleaseControl {
            started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
            finish: std::sync::mpsc::Receiver<()>,
        }
        let slot = NativeFrontSlot::default();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let mut front = NativeFront::new(
            ReleaseControl {
                started: Mutex::new(Some(started_tx)),
                finish: finish_rx,
            },
            Box::new(()),
            tempfile::tempdir().unwrap(),
            Arc::new(FrontRelease::default()),
            |control| {
                control.started.lock().unwrap().take().unwrap().send(()).unwrap();
                control.finish.recv().unwrap();
            },
            slot.acquire().unwrap(),
        );
        assert!(slot.acquire().is_err());
        let mut close = Box::pin(front.close());
        tokio::select! {
            result = &mut close => panic!("Release finished early: {result:?}"),
            started = started_rx => started.unwrap(),
        }
        drop(close);
        drop(front);
        assert!(slot.acquire().is_err());
        finish_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while slot.ensure_idle().is_err() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(slot.acquire().is_ok());
    }

    #[tokio::test]
    async fn drop_releases_slot_only_after_cleanup() {
        let slot = NativeFrontSlot::default();
        let lease = slot.acquire().unwrap();
        let front = NativeFront::new(
            (),
            Box::new(()),
            tempfile::tempdir().unwrap(),
            Arc::new(FrontRelease::default()),
            |_| {},
            lease,
        );
        drop(front);
        tokio::time::timeout(Duration::from_secs(2), async {
            while slot.ensure_idle().is_err() {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert!(slot.acquire().is_ok());
    }
}
