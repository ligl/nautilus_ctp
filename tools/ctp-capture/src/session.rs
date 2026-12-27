//! Native SDK API/SPI ownership and transport lifecycle.

use super::*;

// SimNow 6.7.13 Release before Init is not safe on the measured host.
// Keep API + caller SPI together; only a returned Init permits Release.
// If setup fails before Init, retain the incomplete native generation
// until this one-shot process exits and fail the capture.

pub(super) struct MdConnection {
    pub(super) api: std::mem::ManuallyDrop<MdApi>,

    pub(super) _callbacks: std::mem::ManuallyDrop<Box<dyn MdSpi>>,

    library_path: PathBuf,

    initialized: std::cell::Cell<bool>,

    failed: Arc<AtomicBool>,
}
pub(super) struct TraderConnection {
    pub(super) api: std::mem::ManuallyDrop<TraderApi>,

    pub(super) _callbacks: std::mem::ManuallyDrop<Box<dyn TraderSpi>>,

    library_path: PathBuf,

    initialized: std::cell::Cell<bool>,

    failed: Arc<AtomicBool>,
}

impl MdConnection {
    pub(super) fn init(&self) {
        assert!(!self.initialized.get(), "MD Init cannot repeat");
        self.api.init();

        self.initialized.set(true);
    }
}

impl TraderConnection {
    pub(super) fn init(&self) {
        assert!(!self.initialized.get(), "Trader Init cannot repeat");
        self.api.init();

        self.initialized.set(true);
    }
}

// Match the production Adapter's original SDK lifetime contract: keep the
// native code mapped for the process lifetime, not just the API generation.

fn keep_simnow_sdk_loaded(path: &Path, library: Option<libloading::Library>) {
    use std::{
        collections::BTreeMap,
        sync::{Mutex, OnceLock},
    };
    static LIBRARIES: OnceLock<Mutex<BTreeMap<PathBuf, libloading::Library>>> = OnceLock::new();
    if let Some(library) = library {
        LIBRARIES
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(path.to_path_buf())
            .or_insert(library);
    }
}

impl Drop for MdConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!(
                "SimNow SDK MD: BLOCKED incomplete native generation; no Release before Init"
            );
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

impl Drop for TraderConnection {
    fn drop(&mut self) {
        keep_simnow_sdk_loaded(&self.library_path, self.api.dynlib.take());
        if !self.initialized.get() {
            self.failed.store(true, Ordering::Release);
            eprintln!(
                "SimNow SDK Trader: BLOCKED incomplete native generation; no Release before Init"
            );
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

pub(super) fn authenticate(
    api: &TraderApi,
    collector: &mut Collector,
    login: &Login,
    id: i32,
) -> Result<()> {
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

pub(super) fn make_md(
    profile: &TransportProfile,
    flow_dir: &Path,
    sink: Sink,
) -> Result<MdConnection> {
    let library_path = profile.sdk.md_library.canonicalize()?;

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

    eprintln!("SimNow SDK MD: Create returned, RegisterSpi begin");

    let failed = sink.failed.clone();
    let callbacks = Box::new(MdCallbacks(sink)) as Box<dyn MdSpi>;
    let mut connection = MdConnection {
        api: std::mem::ManuallyDrop::new(md_api),

        _callbacks: std::mem::ManuallyDrop::new(callbacks),

        library_path,

        initialized: std::cell::Cell::new(false),

        failed,
    };
    connection
        .api
        .register_spi(std::ptr::from_mut(connection._callbacks.as_mut()));

    eprintln!("SimNow SDK MD: RegisterSpi returned");
    Ok(connection)
}

pub(super) fn make_trader(
    profile: &TransportProfile,
    flow_dir: &Path,
    sink: Sink,
) -> Result<TraderConnection> {
    let library_path = profile.sdk.trader_library.canonicalize()?;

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

    eprintln!("SimNow SDK Trader: Create returned, RegisterSpi begin");

    let failed = sink.failed.clone();
    let callbacks = Box::new(TraderCallbacks(sink)) as Box<dyn TraderSpi>;
    let mut trader = TraderConnection {
        api: std::mem::ManuallyDrop::new(trader_api),

        _callbacks: std::mem::ManuallyDrop::new(callbacks),

        library_path,

        initialized: std::cell::Cell::new(false),

        failed,
    };
    trader
        .api
        .register_spi(std::ptr::from_mut(trader._callbacks.as_mut()));

    eprintln!("SimNow SDK Trader: RegisterSpi returned");
    Ok(trader)
}

pub(super) fn subscribe_quick(api: &TraderApi) {
    let quick = THOST_TE_RESUME_TYPE::THOST_TERT_QUICK;

    // 6.7.13 adds a sequence argument. QUICK ignores it.

    api.subscribe_private_topic(quick, 1);
    api.subscribe_public_topic(quick);
}
