//! Native handle ownership, SDK lifetime and per-generation validity.

use std::{
    collections::BTreeMap,
    mem::{self, ManuallyDrop},
    ops::Deref,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

#[cfg(feature = "openctp")]
use std::{thread, time::Instant};

use anyhow::{Context, Result, ensure};
use ctp2rs::v1alpha1::get_api_version;

// Keep this prefix aligned with the SDK family and ABI selected in Cargo.toml.
// A version string is a compatibility guard, not proof of the full native ABI.
const SDK_VERSION_PREFIX: &str = if cfg!(feature = "openctp") {
    "openctp-tts v6.7.2"
} else {
    "v6.7.13"
};

fn sdk_version_matches(version: &str) -> bool {
    version
        .strip_prefix(SDK_VERSION_PREFIX)
        .is_some_and(|suffix| {
            suffix.is_empty() || suffix.starts_with('_') || suffix.starts_with(' ')
        })
}

pub(super) fn sdk_path(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Cannot resolve CTP SDK library {}", path.display()))?;
    ensure!(
        path.is_file() && path.to_str().is_some(),
        "Invalid CTP SDK library path"
    );
    // Inspect the trusted SDK distribution before creating a native API object
    // or acquiring a native front lease. This loads native code and does not
    // establish ABI safety for arbitrary or untrusted libraries.
    let version = get_api_version(&path)
        .with_context(|| format!("Cannot read CTP SDK version from {}", path.display()))?;
    ensure!(
        sdk_version_matches(&version),
        "Incompatible CTP SDK library {}: expected {}, got {:?}",
        path.display(),
        SDK_VERSION_PREFIX,
        version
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
pub(crate) struct NativeFrontSlot(Arc<NativeFrontState>);

#[derive(Default)]
struct NativeFrontState {
    occupied: AtomicBool,
    released: tokio::sync::Notify,
}

impl NativeFrontSlot {
    pub(crate) fn ensure_idle(&self) -> Result<()> {
        if self.0.occupied.load(Ordering::Acquire) {
            return Err(NativeReleaseError::Unconfirmed.into());
        }
        Ok(())
    }

    /// Wait for cleanup after a cancelled owner future. A task join does
    /// not establish completion of a native Release worker. The caller must
    /// have closed session admission before waiting for a shutdown proof.
    pub(crate) async fn wait_idle(&self, timeout: Duration) -> Result<()> {
        nautilus_common::live::dst::time::timeout(timeout, async {
            loop {
                let released = self.0.released.notified();
                tokio::pin!(released);
                // Register before checking the authoritative atomic state;
                // Release may complete between the check and the await.
                released.as_mut().enable();
                if self.ensure_idle().is_ok() {
                    return;
                }
                released.await;
            }
        })
        .await
        .map_err(|_| NativeReleaseError::Unconfirmed)?;
        Ok(())
    }

    pub(super) fn acquire(&self) -> Result<NativeFrontLease> {
        self.0.occupied
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| NativeReleaseError::Unconfirmed)?;
        Ok(NativeFrontLease(Arc::clone(&self.0)))
    }
}

// Deliberately not an RAII unlock: an unconfirmed constructor or release
// failure must leave the client blocked. Only completed native cleanup unlocks.
pub(super) struct NativeFrontLease(Arc<NativeFrontState>);

impl NativeFrontLease {
    fn complete(self) {
        self.0.occupied.store(false, Ordering::Release);
        self.0.released.notify_waiters();
    }
}

struct NativeResources<A, S: ?Sized> {
    api: A,
    spi: Box<S>,
    flow: tempfile::TempDir,
    quiet: OpenCtpCallbackQuiet,
    lease: NativeFrontLease,
}

pub(super) struct NativeFront<A: Send + 'static, S: Send + ?Sized + 'static> {
    resources: Option<NativeResources<A, S>>,
    release: fn(&A),
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> NativeFront<A, S> {
    pub(super) fn new(
        api: A,
        spi: Box<S>,
        flow: tempfile::TempDir,
        quiet: OpenCtpCallbackQuiet,
        release: fn(&A),
        lease: NativeFrontLease,
    ) -> Self {
        Self {
            resources: Some(NativeResources { api, spi, flow, quiet, lease }),
            release,
        }
    }

    /// Install the native callbacks only after the owner holds the API, SPI,
    /// flow directory and lease. A partial native setup cannot be assumed
    /// safe to release: retain the entire generation on an unwind.
    pub(super) fn initialize(
        &mut self,
        setup: impl FnOnce(&mut A, &mut S),
    ) -> Result<()> {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let resources = self.resources.as_mut().expect("CTP front is open");
            setup(&mut resources.api, resources.spi.as_mut());
        }));
        if result.is_err() {
            mem::forget(self.resources.take());
            log::error!("CTP native initialization panicked; retaining unconfirmed resources");
            return Err(NativeReleaseError::Unconfirmed.into());
        }
        Ok(())
    }

    pub(super) async fn close(&mut self) -> Result<()> {
        if let Some(close) = self.take_release() {
            let done = Self::release_in_background(close)?;
            nautilus_common::live::dst::time::timeout(Duration::from_secs(2), done)
                .await
                .map_err(|_| NativeReleaseError::Timeout)?
                .map_err(|_| NativeReleaseError::Failed)?;
        }
        Ok(())
    }

    fn take_release(&mut self) -> Option<impl FnOnce() + Send + 'static> {
        let resources = ManuallyDrop::new(self.resources.take()?);
        let release = self.release;
        // Retain resources even if Release unwinds or the release worker
        // cannot be started. Only a normal return permits destruction.
        Some(move || {
            resources.quiet.wait_before_release();
            release(&resources.api);
            let NativeResources { api, spi, flow, quiet, lease } =
                ManuallyDrop::into_inner(resources);
            drop((api, spi, flow, quiet));
            lease.complete();
        })
    }

    fn release_in_background(
        close: impl FnOnce() + Send + 'static,
    ) -> Result<tokio::sync::oneshot::Receiver<()>> {
        let (done, receiver) = tokio::sync::oneshot::channel();
        // Transfer ownership directly to the worker. If spawn fails, dropping
        // the closure retains the ManuallyDrop-protected native resources.
        // Never fall back to blocking the asynchronous caller.
        if let Err(error) = std::thread::Builder::new()
            .name("ctp-sdk-release".into())
            .spawn(move || {
                close();
                let _ = done.send(());
            })
        {
            log::error!("Could not spawn CTP SDK release thread: {error}");
            return Err(NativeReleaseError::Failed.into());
        }
        Ok(receiver)
    }
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> Deref for NativeFront<A, S> {
    type Target = A;

    fn deref(&self) -> &A {
        &self.resources.as_ref().expect("CTP front is open").api
    }
}

impl<A: Send + 'static, S: Send + ?Sized + 'static> Drop for NativeFront<A, S> {
    fn drop(&mut self) {
        if let Some(close) = self.take_release() {
            if let Err(error) = Self::release_in_background(close) {
                log::error!("CTP native Drop could not start Release: {error:#}");
            }
        }
    }
}

/// Compatibility heuristic motivated by OpenCTP 6.7.11 evidence, retained
/// for OpenCTP 6.7.2 pending native shutdown validation. In the official
/// SDK build this is a zero-sized value with no shared allocation.
#[derive(Clone, Default)]
pub(super) struct OpenCtpCallbackQuiet {
    #[cfg(feature = "openctp")]
    last_callback: Arc<Mutex<Option<Instant>>>,
}

impl OpenCtpCallbackQuiet {
    pub(super) fn mark_callback(&self) {
        #[cfg(feature = "openctp")]
        if let Ok(mut timestamp) = self.last_callback.lock() {
            *timestamp = Some(Instant::now());
        }
    }

    fn wait_before_release(&self) {
        // OpenCTP 6.7.11 ran more native work after returning from SPI callbacks.
        // Retain the quiet interval before Release pending evidence for 6.7.2.
        #[cfg(feature = "openctp")]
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
    // Written only by the disconnect callback, before publishing its terminal
    // state. Normal callback and session validity checks never read this field.
    disconnect_reason: OnceLock<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeSessionFailure {
    Invalid,
    Disconnected(i32),
    CallbackOverflow,
}

impl std::fmt::Display for NativeSessionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid => f.write_str("CTP native session is not valid"),
            Self::Disconnected(reason) => write!(f, "CTP native front disconnected ({reason})"),
            Self::CallbackOverflow => f.write_str("CTP callback queue overflowed"),
        }
    }
}

impl std::error::Error for NativeSessionFailure {}

impl NativeSessionValidity {
    const WAITING: u8 = 0;
    const CONNECTED: u8 = 1;
    const LOGGED_IN: u8 = 2;
    const INVALID: u8 = 3;
    const DISCONNECTED: u8 = 4;
    const OVERFLOW: u8 = 5;

    pub(super) fn new() -> Self {
        Self {
            state: AtomicU8::new(Self::WAITING),
            disconnect_reason: OnceLock::new(),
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

    pub(super) fn front_disconnected(&self, reason: i32) {
        // Do not replace an earlier terminal cause, and never allow the
        // disconnect callback to overwrite an observed queue overflow.
        let _ = self.disconnect_reason.set(reason);
        let _ = self.state.try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
            (state < Self::INVALID).then_some(Self::DISCONNECTED)
        });
    }

    pub(super) fn failure(&self) -> NativeSessionFailure {
        match self.state.load(Ordering::Acquire) {
            Self::OVERFLOW => NativeSessionFailure::CallbackOverflow,
            Self::DISCONNECTED => self.disconnect_reason.get().copied()
                .map_or(NativeSessionFailure::Invalid, NativeSessionFailure::Disconnected),
            _ => NativeSessionFailure::Invalid,
        }
    }

    pub(super) fn invalidate(&self) {
        // Preserve an existing specific terminal cause.
        self.state.fetch_max(Self::INVALID, Ordering::AcqRel);
    }

    pub(super) fn mark_overflow(&self) {
        self.state.store(Self::OVERFLOW, Ordering::Release);
    }

    pub(super) fn is_overflowed(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::OVERFLOW
    }

    pub(super) fn is_valid(&self) -> bool {
        self.state.load(Ordering::Acquire) == Self::LOGGED_IN
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    impl NativeSessionValidity {
        pub(in crate::ctp_api) fn valid_for_test() -> Self {
            let state = Self::new();
            state.front_connected();
            state.confirm_login().unwrap();
            state
        }
    }

    #[test]
    fn native_disconnect_reason_survives_generic_invalidation_and_reconnect_callback() {
        let state = NativeSessionValidity::valid_for_test();
        state.front_disconnected(0x1001);
        assert!(!state.is_valid());
        assert_eq!(state.failure(), NativeSessionFailure::Disconnected(0x1001));
        state.invalidate();
        state.front_connected();
        state.front_disconnected(0x2001);
        assert_eq!(state.failure(), NativeSessionFailure::Disconnected(0x1001));
        state.mark_overflow();
        state.invalidate();
        assert_eq!(state.failure(), NativeSessionFailure::CallbackOverflow);
    }

    #[test]
    fn native_disconnect_does_not_relabel_an_earlier_generic_failure() {
        let state = NativeSessionValidity::valid_for_test();
        state.invalidate();
        state.front_disconnected(0x1001);
        assert_eq!(state.failure(), NativeSessionFailure::Invalid);
    }

    #[test]
    fn sdk_version_requires_the_selected_family_and_exact_abi_version() {
        for version in [
            "v6.7.13",
            "v6.7.13_20260225 14:16:30.12079",
            "v6.7.13 vendor build",
        ] {
            assert_eq!(
                sdk_version_matches(version),
                cfg!(feature = "ctp"),
                "{version}"
            );
        }
        for version in [
            "openctp-tts v6.7.2",
            "openctp-tts v6.7.2_fixture",
            "openctp-tts v6.7.2 vendor build",
        ] {
            assert_eq!(
                sdk_version_matches(version),
                cfg!(feature = "openctp"),
                "{version}"
            );
        }
        for version in [
            "",
            "v6.7.11",
            "v6.7.2",
            "v6.7.2_20230913 10:48:10.4926",
            "v6.7.12",
            "v6.7.130",
            "v6.7.13.1",
            "v6.7.13unexpected",
            "openctp-tts v6.7.11",
            "openctp-tts v6.7.11_20261111",
            "openctp-tts v6.7.110",
            "openctp-tts v6.7.20",
            "openctp-tts v6.7.2.1",
            "openctp-tts v6.7.2unexpected",
            "openctp-tts v6.7.13",
            "unknown v6.7.13",
            "unknown openctp-tts v6.7.11",
            "unknown openctp-tts v6.7.2",
        ] {
            assert!(!sdk_version_matches(version), "{version}");
        }
    }

    #[test]
    fn sdk_path_rejects_missing_or_non_sdk_files() {
        let directory = tempfile::tempdir().unwrap();
        assert!(sdk_path(directory.path()).is_err());
        let path = directory.path().join("missing-sdk.so");
        assert!(sdk_path(&path).is_err());
        std::fs::write(&path, b"not a native SDK").unwrap();
        let error = sdk_path(&path).unwrap_err();
        assert!(error.to_string().contains("Cannot read CTP SDK version"));
    }

    #[tokio::test]
    async fn release_completion_failure_is_distinct_from_connection_failure() {
        let slot = NativeFrontSlot::default();
        let destroyed = Arc::new(AtomicBool::new(false));
        let flow = tempfile::tempdir().unwrap();
        let path = flow.path().to_owned();
        let mut front = NativeFront::new(
            (),
            Box::new(DropProbe(Arc::clone(&destroyed))),
            flow,
            OpenCtpCallbackQuiet::default(),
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
        assert!(!destroyed.load(Ordering::Acquire));
        assert!(path.exists());
        // The fixture deliberately retained the directory; remove the empty
        // test directory, not a real SDK flow directory.
        std::fs::remove_dir(path).unwrap();
    }

    struct DropProbe(Arc<AtomicBool>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn partial_initialization_retains_registered_spi_and_blocks_new_generation() {
        let slot = NativeFrontSlot::default();
        let destroyed = Arc::new(AtomicBool::new(false));
        let flow = tempfile::tempdir().unwrap();
        let path = flow.path().to_owned();
        let mut front = NativeFront::new(
            (),
            Box::new(DropProbe(Arc::clone(&destroyed))),
            flow,
            OpenCtpCallbackQuiet::default(),
            |_| panic!("partial initialization must not attempt native Release"),
            slot.acquire().unwrap(),
        );
        let error = front.initialize(|_, _| panic!("partial native setup")).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<NativeReleaseError>(),
            Some(NativeReleaseError::Unconfirmed)
        ));
        drop(front);
        assert!(!destroyed.load(Ordering::Acquire));
        assert!(slot.acquire().is_err());
        assert!(path.exists());
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn abandoned_release_closure_retains_native_resources() {
        let slot = NativeFrontSlot::default();
        let destroyed = Arc::new(AtomicBool::new(false));
        let flow = tempfile::tempdir().unwrap();
        let path = flow.path().to_owned();
        let mut front = NativeFront::new(
            (),
            Box::new(DropProbe(Arc::clone(&destroyed))),
            flow,
            OpenCtpCallbackQuiet::default(),
            |_| panic!("release worker was never started"),
            slot.acquire().unwrap(),
        );
        drop(front.take_release().unwrap());
        drop(front);
        assert!(!destroyed.load(Ordering::Acquire));
        assert!(slot.ensure_idle().is_err());
        assert!(path.exists());
        std::fs::remove_dir(path).unwrap();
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
            OpenCtpCallbackQuiet::default(),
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
    async fn shutdown_waits_for_cancelled_native_owner_and_resource_destruction() {
        struct ReleaseControl {
            started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
            finish: std::sync::mpsc::Receiver<()>,
        }
        let slot = NativeFrontSlot::default();
        let destroyed = Arc::new(AtomicBool::new(false));
        let flow = tempfile::tempdir().unwrap();
        let path = flow.path().to_owned();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let front = NativeFront::new(
            ReleaseControl {
                started: Mutex::new(Some(started_tx)),
                finish: finish_rx,
            },
            Box::new(DropProbe(Arc::clone(&destroyed))),
            flow,
            OpenCtpCallbackQuiet::default(),
            |control| {
                control.started.lock().unwrap().take().unwrap().send(()).unwrap();
                control.finish.recv().unwrap();
            },
            slot.acquire().unwrap(),
        );
        // Cancelling a bootstrap future drops its owner without joining Release.
        drop(front);
        started_rx.await.unwrap();
        assert!(slot.acquire().is_err());
        assert!(!destroyed.load(Ordering::Acquire));
        assert!(path.exists());
        let mut idle = Box::pin(slot.wait_idle(Duration::from_secs(2)));
        // Poll once while the worker is still blocked, then permit Release.
        assert!(std::future::poll_fn(|cx| {
            use std::{future::Future, task::Poll};
            Poll::Ready(idle.as_mut().poll(cx).is_pending())
        }).await);
        finish_tx.send(()).unwrap();
        idle.await.unwrap();
        assert!(destroyed.load(Ordering::Acquire));
        assert!(!path.exists());
        assert!(slot.acquire().is_ok());
    }

    #[tokio::test]
    async fn shutdown_idle_deadline_does_not_unlock_unconfirmed_slot() {
        let slot = NativeFrontSlot::default();
        let lease = slot.acquire().unwrap();
        let error = slot.wait_idle(Duration::from_millis(1)).await.unwrap_err();
        assert!(matches!(error.downcast_ref::<NativeReleaseError>(),
                         Some(NativeReleaseError::Unconfirmed)));
        assert!(slot.acquire().is_err());
        lease.complete();
        slot.wait_idle(Duration::from_secs(1)).await.unwrap();
    }

    #[tokio::test]
    async fn drop_releases_slot_only_after_cleanup() {
        let slot = NativeFrontSlot::default();
        let lease = slot.acquire().unwrap();
        let front = NativeFront::new(
            (),
            Box::new(()),
            tempfile::tempdir().unwrap(),
            OpenCtpCallbackQuiet::default(),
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
