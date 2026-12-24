//! Native SDK API/SPI ownership and transport lifecycle.

use super::*;

// SimNow 6.7.13 Release before Init is not safe on the measured host.
// Keep API + caller SPI together; only a returned Init permits Release.
// If setup fails before Init, retain the incomplete native generation
// until this one-shot process exits and fail the capture.
#[cfg(not(feature = "localctp"))]
pub(super) struct MdConnection {
    #[cfg(not(feature = "simnow"))]
    pub(super) api: MdApi,
    #[cfg(feature = "simnow")]
    pub(super) api: std::mem::ManuallyDrop<MdApi>,
    #[cfg(not(feature = "simnow"))]
    pub(super) _callbacks: Box<dyn MdSpi>,
    #[cfg(feature = "simnow")]
    pub(super) _callbacks: std::mem::ManuallyDrop<Box<dyn MdSpi>>,
    #[cfg(feature = "simnow")]
    library_path: PathBuf,
    #[cfg(feature = "simnow")]
    initialized: std::cell::Cell<bool>,
    #[cfg(feature = "simnow")]
    failed: Arc<AtomicBool>,
}
pub(super) struct TraderConnection {
    #[cfg(not(feature = "simnow"))]
    pub(super) api: TraderApi,
    #[cfg(feature = "simnow")]
    pub(super) api: std::mem::ManuallyDrop<TraderApi>,
    #[cfg(not(feature = "simnow"))]
    pub(super) _callbacks: Box<dyn TraderSpi>,
    #[cfg(feature = "simnow")]
    pub(super) _callbacks: std::mem::ManuallyDrop<Box<dyn TraderSpi>>,
    #[cfg(feature = "simnow")]
    library_path: PathBuf,
    #[cfg(feature = "simnow")]
    initialized: std::cell::Cell<bool>,
    #[cfg(feature = "simnow")]
    failed: Arc<AtomicBool>,
}

#[cfg(not(feature = "localctp"))]
impl MdConnection {
    pub(super) fn init(&self) {
        #[cfg(feature = "simnow")]
        assert!(!self.initialized.get(), "MD Init cannot repeat");
        self.api.init();
        #[cfg(feature = "simnow")]
        self.initialized.set(true);
    }
}

impl TraderConnection {
    #[cfg(not(feature = "localctp"))]
    pub(super) fn init(&self) {
        #[cfg(feature = "simnow")]
        assert!(!self.initialized.get(), "Trader Init cannot repeat");
        self.api.init();
        #[cfg(feature = "simnow")]
        self.initialized.set(true);
    }
}

// Match the production Adapter's original SDK lifetime contract: keep the
// native code mapped for the process lifetime, not just the API generation.
#[cfg(feature = "simnow")]
fn keep_simnow_sdk_loaded(path: &Path, library: Option<libloading::Library>) {
    use std::{collections::BTreeMap, sync::{Mutex, OnceLock}};
    static LIBRARIES: OnceLock<Mutex<BTreeMap<PathBuf, libloading::Library>>> = OnceLock::new();
    if let Some(library) = library {
        LIBRARIES.get_or_init(Mutex::default)
            .lock().unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(path.to_path_buf()).or_insert(library);
    }
}

#[cfg(feature = "simnow")]
impl Drop for MdConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!("SimNow SDK MD: BLOCKED incomplete native generation; no Release before Init");
            return;
        }
        eprintln!("SimNow SDK MD: Release begin");
        self.api.release();
        eprintln!("SimNow SDK MD: Release returned");
        // SAFETY: Init and native Release both returned; the pinned binding's
        // Drop only destroys its SPI wrapper now. The caller's trait object
        // remains alive until after that wrapper is destroyed.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.api);
            std::mem::ManuallyDrop::drop(&mut self._callbacks);
        }
    }
}

#[cfg(feature = "simnow")]
impl Drop for TraderConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!("SimNow SDK Trader: BLOCKED incomplete native generation; no Release before Init");
            return;
        }
        eprintln!("SimNow SDK Trader: Release begin");
        self.api.release();
        eprintln!("SimNow SDK Trader: Release returned");
        // SAFETY: Init and native Release both returned; the pinned binding's
        // Drop only destroys its SPI wrapper now. The caller's trait object
        // remains alive until after that wrapper is destroyed.
        unsafe {
            std::mem::ManuallyDrop::drop(&mut self.api);
            std::mem::ManuallyDrop::drop(&mut self._callbacks);
        }
    }
}

#[cfg(feature = "simnow")]
pub(super) fn authenticate(api: &TraderApi, collector: &mut Collector, login: &Login, id: i32) -> Result<()> {
    let Some((app_id, auth_code)) = &login.authentication else {
        return Ok(());
    };
    let mut request = CThostFtdcReqAuthenticateField::default();
    put(&mut request.BrokerID, &login.broker, "BrokerID")?;
    put(&mut request.UserID, &login.user, "UserID")?;
    put(&mut request.AppID, app_id, "AppID")?;
    put(&mut request.AuthCode, auth_code, "AuthCode")?;
    let status = api.req_authenticate(&mut request, id);
    request.AuthCode.fill(0);
    ensure!(
        status == 0,
        "Trader authentication request returned {status}"
    );
    collector.wait("Trader authentication", |e| {
        e["domain"] == "Trader"
            && e["kind"] == "authenticate"
            && e["request_id"] == id
            && e["is_last"] == true
            && (e["error_id"] == 0 || !e["data"].is_null())
    })
}

#[cfg(not(feature = "localctp"))]
pub(super) fn make_connections(
    profile: &TransportProfile,
    run_dir: &Path,
    tx: SyncSender<Value>,
    failed: Arc<AtomicBool>,
    execution_ingress: Option<Arc<AtomicU64>>,
    expected_identity: Option<Arc<(String, String)>>,
) -> Result<(MdConnection, TraderConnection)> {
    let sink = |domain| Sink {
        domain,
        connection: "primary",
        tx: tx.clone(),
        failed: failed.clone(),
        execution_ingress: execution_ingress.clone(),
        expected_identity: expected_identity.clone(),
    };
    let md = make_md(profile, &run_dir.join("md-flow"), sink("MD"))?;
    let trader = make_trader(profile, &run_dir.join("trader-flow"), sink("Trader"))?;
    Ok((md, trader))
}

#[cfg(not(feature = "localctp"))]
pub(super) fn make_md(profile: &TransportProfile, flow_dir: &Path, sink: Sink) -> Result<MdConnection> {
    #[cfg(feature = "simnow")]
    let library_path = profile.sdk.md_library.canonicalize()?;
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: Create begin");
    let md_api = MdApiBuilder::new()
        .with_dynlib(&profile.sdk.md_library)
        .flow_path(format!("{}/", flow_dir.display()))
        .production_mode(profile.connection.production_mode)
        .build()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        !md_api.api_ptr.is_null(),
        "MD API constructor returned null"
    );
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: Create returned, RegisterSpi begin");
    #[cfg(feature = "simnow")]
    let failed = sink.failed.clone();
    let callbacks = Box::new(MdCallbacks(sink)) as Box<dyn MdSpi>;
    let mut connection = MdConnection {
        #[cfg(not(feature = "simnow"))]
        api: md_api,
        #[cfg(feature = "simnow")]
        api: std::mem::ManuallyDrop::new(md_api),
        #[cfg(not(feature = "simnow"))]
        _callbacks: callbacks,
        #[cfg(feature = "simnow")]
        _callbacks: std::mem::ManuallyDrop::new(callbacks),
        #[cfg(feature = "simnow")]
        library_path,
        #[cfg(feature = "simnow")]
        initialized: std::cell::Cell::new(false),
        #[cfg(feature = "simnow")]
        failed,
    };
    connection.api.register_spi(std::ptr::from_mut(connection._callbacks.as_mut()));
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK MD: RegisterSpi returned");
    Ok(connection)
}

#[cfg(not(feature = "localctp"))]
pub(super) fn make_trader(
    profile: &TransportProfile,
    flow_dir: &Path,
    sink: Sink,
) -> Result<TraderConnection> {
    #[cfg(feature = "simnow")]
    let library_path = profile.sdk.trader_library.canonicalize()?;
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: Create begin");
    let trader_api = TraderApiBuilder::new()
        .with_dynlib(&profile.sdk.trader_library)
        .flow_path(format!("{}/", flow_dir.display()))
        .production_mode(profile.connection.production_mode)
        .build()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        !trader_api.api_ptr.is_null(),
        "Trader API constructor returned null"
    );
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: Create returned, RegisterSpi begin");
    #[cfg(feature = "simnow")]
    let failed = sink.failed.clone();
    let callbacks = Box::new(TraderCallbacks(sink)) as Box<dyn TraderSpi>;
    let mut trader = TraderConnection {
        #[cfg(not(feature = "simnow"))]
        api: trader_api,
        #[cfg(feature = "simnow")]
        api: std::mem::ManuallyDrop::new(trader_api),
        #[cfg(not(feature = "simnow"))]
        _callbacks: callbacks,
        #[cfg(feature = "simnow")]
        _callbacks: std::mem::ManuallyDrop::new(callbacks),
        #[cfg(feature = "simnow")]
        library_path,
        #[cfg(feature = "simnow")]
        initialized: std::cell::Cell::new(false),
        #[cfg(feature = "simnow")]
        failed,
    };
    trader.api.register_spi(std::ptr::from_mut(trader._callbacks.as_mut()));
    #[cfg(feature = "simnow")]
    eprintln!("SimNow SDK Trader: RegisterSpi returned");
    Ok(trader)
}

pub(super) fn subscribe_quick(api: &TraderApi) {
    let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;
    #[cfg(not(feature = "simnow"))]
    api.subscribe_private_topic(quick);
    // 6.7.13 adds a sequence argument. QUICK ignores it.
    #[cfg(feature = "simnow")]
    api.subscribe_private_topic(quick, 1);
    api.subscribe_public_topic(quick);
}

/// Reusable native transport. It does not authenticate or declare business readiness.
/// Keep this object on the Core thread; callbacks only copy owned records into the queue.
#[cfg(feature = "tts")]
pub struct FrontSession {
    md: Option<MdConnection>,
    trader: Option<TraderConnection>,
    rx: Receiver<Value>,
    failed: Arc<AtomicBool>,
    profile: TransportProfile,
    pub run_dir: PathBuf,
    md_initialized: bool,
    trader_initialized: bool,
}
#[cfg(feature = "tts")]
impl FrontSession {
    pub fn open(path: &str) -> Result<Self> {
        let profile = load_profile(path)?.transport;
        verify_file(&profile.sdk.md_library, &profile.sdk.md_sha256)?;
        verify_file(&profile.sdk.trader_library, &profile.sdk.trader_sha256)?;
        let run_dir = profile
            .state
            .root
            .join(format!("node-{}-{}", now_ns(), std::process::id()));
        fs::create_dir_all(run_dir.join("md-flow"))?;
        fs::create_dir_all(run_dir.join("trader-flow"))?;
        let (tx, rx) = mpsc::sync_channel(4096);
        let failed = Arc::new(AtomicBool::new(false));
        let (md, trader) = make_connections(&profile, &run_dir, tx, failed.clone(), None, None)?;
        Ok(Self {
            md: Some(md),
            trader: Some(trader),
            rx,
            failed,
            profile,
            run_dir,
            md_initialized: false,
            trader_initialized: false,
        })
    }
    pub fn init_md(&mut self) -> Result<()> {
        ensure!(!self.md_initialized, "MD initialization cannot repeat");
        let md = self.md.as_ref().context("MD API already released")?;
        md.api.register_front(&self.profile.connection.md_front);
        self.md_initialized = true;
        md.init();
        Ok(())
    }
    pub fn init_trader(&mut self) -> Result<()> {
        ensure!(
            !self.trader_initialized,
            "Trader initialization cannot repeat"
        );
        let td = self
            .trader
            .as_ref()
            .context("Trader API already released")?;
        td.api.register_front(&self.profile.connection.trader_front);
        subscribe_quick(&td.api);
        self.trader_initialized = true;
        td.init();
        Ok(())
    }
    pub fn poll(&self) -> Result<Option<Value>> {
        ensure!(
            !self.failed.load(Ordering::Acquire),
            "Native callback queue failed; recovery required"
        );
        match self.rx.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => Ok(None),
        }
    }
    pub fn close_md(&mut self) -> bool {
        let api = self.md.take();
        let released = api.is_some();
        drop(api);
        released
    }
    pub fn close_trader(&mut self) -> bool {
        let api = self.trader.take();
        let released = api.is_some();
        drop(api);
        released
    }
}
