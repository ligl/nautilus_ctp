//! SimNow-specific configuration and isolated original SDK entry point.
use super::*;

#[derive(Deserialize)]
struct SdkProfile {
    schema_version: u32,
    environment_id: String,
    binding: Binding,
    sdk: Sdk,
    state: State,
    execution: Execution,
}

#[derive(Deserialize)]
struct LocalProfile {
    connection: LocalConnection,
    #[serde(default)]
    credentials: LocalCredentials,
}

#[derive(Deserialize)]
struct LocalConnection {
    md_front: String,
    trader_front: String,
    production_mode: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LocalCredentials {
    broker_id: String,
    user_id: String,
    password: String,
    app_id: String,
    auth_code: String,
}

impl LocalCredentials {
    fn into_login(self) -> Result<Login> {
        ensure!(
            !self.broker_id.trim().is_empty(),
            "填入 credentials.broker_id"
        );
        ensure!(!self.user_id.trim().is_empty(), "填入 credentials.user_id");
        ensure!(!self.password.is_empty(), "填入 credentials.password");
        let app_id_present = !self.app_id.trim().is_empty();
        let auth_code_present = !self.auth_code.trim().is_empty();
        ensure!(
            app_id_present == auth_code_present,
            "credentials.app_id 和 credentials.auth_code 需同时填写或同时留空"
        );
        Ok(Login {
            broker: self.broker_id,
            user: self.user_id,
            password: self.password,
            authentication: app_id_present.then_some((self.app_id, self.auth_code)),
        })
    }
}

fn validate_front(address: &str, field: &str) -> Result<()> {
    let valid = address
        .strip_prefix("tcp://")
        .and_then(|endpoint| endpoint.rsplit_once(':'))
        .is_some_and(|(host, port)| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
                && port.parse::<u16>().is_ok_and(|p| p != 0)
        });
    ensure!(valid, "填入该环境的 connection.{field}（tcp://主机:端口）");
    Ok(())
}

impl LocalConnection {
    fn into_connection(self) -> Result<Connection> {
        validate_front(&self.md_front, "md_front")?;
        validate_front(&self.trader_front, "trader_front")?;
        let production_mode = self
            .production_mode
            .context("按前置要求填写 connection.production_mode（true 或 false）")?;
        Ok(Connection {
            md_front: self.md_front,
            trader_front: self.trader_front,
            production_mode,
        })
    }
}

fn read_profile<T: serde::de::DeserializeOwned>(path: &str, label: &str) -> Result<T> {
    let bytes = fs::read_to_string(path).with_context(|| format!("读取{label}失败"))?;
    toml::from_str(&bytes).map_err(|e: toml::de::Error| {
        // TOML diagnostics can otherwise include the original credential line.
        let offset = e.span().map_or(0, |span| span.start);
        anyhow::anyhow!("{label}格式错误（字节偏移 {offset}）")
    })
}

// A raw local TCP endpoint proves transport-worker startup, not a CTP
// handshake. Never reply to the SDK or supply login credentials.
fn smoke_front() -> Result<(String, Receiver<std::io::Result<std::net::TcpStream>>)> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let address = format!("tcp://{}", listener.local_addr()?);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new().name("sdk-smoke-loopback".into()).spawn(move || {
        let _ = tx.send(listener.accept().map(|(stream, _)| stream));
    })?;
    Ok((address, rx))
}

pub fn run(args: Vec<String>) -> Result<()> {
    let (sdk_path, local_path, mode) = match args.as_slice() {
        [sdk, mode] if mode == "--sdk-smoke" => (sdk, None, mode),
        [sdk, local, mode]
            if matches!(
                mode.as_str(),
                "--connect-only"
                    | "--read-only"
                    | "--market-data-only"
                    | "--order-memo-test"
                    | "--commission-test"
                    | "--m3-commission-test"
                    | "--m3-mixed-seed"
                    | "--m3-mixed-resume"
                    | "--m3-freeze-test"
                    | "--m3-sample"
                    | "--m3-path-seed"
                    | "--m3-path-resume"
                    | "--m3-path-finish"
                    | "--order-identity-test"
                    | "--strategy-bridge-test"
                    | "--partial-close-test"
                    | "--ownership-ordering-test"
                    | "--yesterday-offset-control"
                    | "--multi-rollover-open"
                    | "--multi-rollover-resume"
                    | "--multi-reserve-open"
            ) =>
        {
            (sdk, Some(local), mode)
        }
        _ => bail!(
            "Usage: nautilus-ctp-simnow-probe <sdk-profile.toml> --sdk-smoke | <sdk-profile.toml> <local.toml> <--connect-only|--read-only|--market-data-only|--order-memo-test|--commission-test|--m3-commission-test|--m3-mixed-seed|--m3-mixed-resume|--m3-freeze-test|--m3-sample|--m3-path-seed|--m3-path-resume|--m3-path-finish|--order-identity-test|--strategy-bridge-test|--partial-close-test|--ownership-ordering-test|--yesterday-offset-control|--multi-rollover-open|--multi-rollover-resume|--multi-reserve-open>"
        ),
    };
    if env::var_os("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").is_some() {
        ensure!(matches!(mode.as_str(), "--commission-test" | "--m3-commission-test" | "--m3-mixed-seed" | "--m3-mixed-resume" | "--m3-freeze-test"
            | "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish")
            && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref() == Ok("1"),
            "Settlement confirmation opt-in requires a commission experiment with value 1");
    }
    let sdk_profile: SdkProfile = read_profile(sdk_path, "SimNow SDK 配置")?;
    let expected = HashSet::from(["v1alpha1", "ctp_v6_7_13"]);
    ensure!(
        sdk_profile.schema_version == 1
            && sdk_profile.environment_id == "simnow"
            && sdk_profile.binding.revision == REVISION
            && !sdk_profile.binding.default_features
            && sdk_profile
                .binding
                .features
                .iter()
                .map(String::as_str)
                .collect::<HashSet<_>>()
                == expected
            && sdk_profile.sdk.version == "6.7.13"
            && sdk_profile.execution.orders_enabled == order_experiment(mode),
        "Expected read-only SimNow 6.7.13 SDK profile"
    );
    ensure!(
        !(matches!(mode.as_str(), "--read-only" | "--market-data-only") || order_experiment(mode))
            || sdk_profile.execution.login_enabled,
        "Read-only login is disabled in this profile"
    );
    let (connection, login) = if let Some(path) = local_path {
        let local: LocalProfile = read_profile(path, "本机 SimNow 配置")?;
        let connection = local.connection.into_connection()?;
        if order_experiment(mode) {
            if mode == "--commission-test" {
                ensure!(env::var("CTP_CAPTURE_COMMISSION_TEST").as_deref() == Ok("1"),
                    "Commission test requires explicit CTP_CAPTURE_COMMISSION_TEST=1");
            }
            if mode == "--m3-commission-test" {
                ensure!(env::var("CTP_CAPTURE_M3_TEST").as_deref() == Ok("1")
                    && native_diagnostics(), "M3 requires explicit opt-in and native diagnostics");
            }
            let freeze = mode == "--m3-freeze-test";
            if freeze {
                ensure!(env::var("CTP_CAPTURE_M3_FREEZE_TEST").as_deref() == Ok("1")
                    && native_diagnostics()
                    && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref() == Ok("1"),
                    "Freeze trial requires explicit isolated simulation and settlement opt-in");
            }
            let path_trial = matches!(mode.as_str(), "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish");
            if matches!(mode.as_str(), "--m3-path-seed" | "--m3-mixed-seed") {
                ensure!(env::var("CTP_SIMNOW_INSTRUMENT").as_deref() != Ok("m2701"),
                    "Reserved m2701 carry must not be seeded again");
            }
            if path_trial {
                ensure!(env::var("CTP_CAPTURE_M3_PATH_TEST").as_deref()==Ok("1")
                    && native_diagnostics()
                    && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref()==Ok("1"),
                    "Path trial requires explicit isolated SimNow carry and settlement opt-in");
                let source=env::var_os("CTP_CAPTURE_M3_PATH_SOURCE").is_some();
                let hash=env::var_os("CTP_CAPTURE_M3_PATH_SHA256").is_some();
                ensure!(if mode=="--m3-path-seed" {!source && !hash} else {source && hash},
                    "Path source gate");
            }
            let sample = mode == "--m3-sample";
            if sample {
                ensure!(native_diagnostics()
                    && env::var("CTP_CAPTURE_M3_SAMPLE_ACK").as_deref()==Ok("ISOLATED_FIRST_ONE_INSERT_CANCEL_REMAINDER")
                    && env::var_os("CTP_CAPTURE_M3_SAMPLE").is_some()
                    && env::var_os("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").is_none(),
                    "Sample requires explicit isolated first-account opt-in without settlement confirmation");
            }
            let mixed = matches!(mode.as_str(), "--m3-mixed-seed" | "--m3-mixed-resume");
            if mixed {
                ensure!(env::var("CTP_CAPTURE_M3_MIXED_TEST").as_deref() == Ok("1")
                    && native_diagnostics()
                    && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref() == Ok("1"),
                    "Mixed trial requires explicit isolated SimNow carry and settlement opt-in");
                let source = env::var_os("CTP_CAPTURE_M3_MIXED_SOURCE").is_some();
                let hash = env::var_os("CTP_CAPTURE_M3_MIXED_SHA256").is_some();
                ensure!(if mode == "--m3-mixed-resume" { source && hash } else { !source && !hash },
                    "Mixed seed/resume source gate");
            }
            let thin_night = mode == "--partial-close-test"
                && env::var("CTP_SIMNOW_INSTRUMENT").as_deref() == Ok("rb2709");
            let ownership = mode == "--ownership-ordering-test";
            let multi = matches!(
                mode.as_str(),
                "--multi-rollover-open" | "--multi-rollover-resume" | "--multi-reserve-open"
            );
            let (trader, md) = if sample || multi || thin_night || ownership || mixed || path_trial {
                ("tcp://182.254.243.31:30001", "tcp://182.254.243.31:30011")
            } else {
                ("tcp://182.254.243.31:40001", "tcp://182.254.243.31:40011")
            };
            let symbol = if sample {
                one_lot::sample_target(&sdk_profile.sdk)?
            } else if freeze {
                match env::var("CTP_SIMNOW_INSTRUMENT").as_deref() {
                    Ok("rb2709") => "rb2709",
                    Ok("sc2701") => "sc2701",
                    Ok("m2701") => "m2701",
                    Ok("MA701") => "MA701",
                    Ok("IF2701") => "IF2701",
                    Ok("ps2701") => "ps2701",
                    _ => bail!("Freeze trial requires an explicitly supported contract"),
                }
            } else if mixed || path_trial {
                match env::var("CTP_SIMNOW_INSTRUMENT").as_deref() {
                    Ok("m2701") => "m2701",
                    Ok("MA701") => "MA701",
                    Ok("IF2701") => "IF2701",
                    Ok("ps2701") => "ps2701",
                    Ok("m2705") if path_trial => "m2705",
                    Ok("MA705") if path_trial => "MA705",
                    Ok("IF2703") if path_trial => "IF2703",
                    Ok("ps2705") if path_trial => "ps2705",
                    _ => bail!("Mixed trial requires an ordinary-close discriminator"),
                }
            } else if mode == "--m3-commission-test" {
                match env::var("CTP_SIMNOW_INSTRUMENT").as_deref() {
                    Ok("sc2701") => "sc2701",
                    Ok("m2701") => "m2701",
                    Ok("MA701") => "MA701",
                    Ok("IF2701") => "IF2701",
                    Ok("ps2701") => "ps2701",
                    _ => bail!("M3 requires an explicitly supported discriminator contract"),
                }
            } else if ownership {
                "rb2705"
            } else if thin_night {
                "rb2709"
            } else if mode == "--partial-close-test" {
                "rb2704"
            } else {
                "rb2701"
            };
            ensure!(
                connection.trader_front == trader
                    && connection.md_front == md
                    && env::var("CTP_SIMNOW_INSTRUMENT").as_deref() == Ok(symbol),
                "Order test requires its designated SimNow simulation fronts and {symbol}"
            );
        }
        let login = (matches!(mode.as_str(), "--read-only" | "--market-data-only")
            || order_experiment(mode))
        .then(|| local.credentials.into_login())
        .transpose()?;
        (connection, login)
    } else {
        (
            Connection {
                md_front: String::new(),
                trader_front: String::new(),
                production_mode: false,
            },
            None,
        )
    };
    let transport = TransportProfile {
        environment_id: sdk_profile.environment_id,
        sdk: sdk_profile.sdk,
        connection,
        state: sdk_profile.state,
    };
    if mode == "--sdk-smoke" {
        eprintln!("SimNow SDK smoke: verify library hashes and prepare private flow directories");
        let dir = prepare_run(&transport)?;
        eprintln!("SimNow SDK smoke: hashes verified");
        let (md_front, md_peer) = smoke_front()?;
        let (trader_front, trader_peer) = smoke_front()?;
        let (tx, _rx) = mpsc::sync_channel(64);
        let failed = Arc::new(AtomicBool::new(false));
        let (md, trader) =
            make_connections(&transport, &dir, tx, failed.clone(), None, None)?;
        eprintln!("SimNow SDK smoke: GetApiVersion begin");
        let md_version = md.api.get_api_version();
        let trader_version = trader.api.get_api_version();
        ensure!(is_6713_version(&md_version) && is_6713_version(&trader_version),
            "SimNow smoke requires original 6.7.13 version strings");
        eprintln!("SimNow SDK smoke: MD={md_version}; Trader={trader_version}");
        md.api.register_front(&md_front);
        trader.api.register_front(&trader_front);
        eprintln!("SimNow SDK smoke: Init on isolated loopback fronts");
        md.init();
        trader.init();
        let md_stream = md_peer.recv_timeout(Duration::from_secs(15))
            .context("MD loopback transport not observed")??;
        let trader_stream = trader_peer.recv_timeout(Duration::from_secs(15))
            .context("Trader loopback transport not observed")??;
        eprintln!("SimNow SDK smoke: both local TCP connections accepted; no protocol replies");
        drop(md);
        eprintln!("SimNow SDK smoke: MD wrapper and caller SPI dropped");
        drop(trader);
        eprintln!("SimNow SDK smoke: Trader wrapper and caller SPI dropped");
        drop((md_stream, trader_stream));
        ensure!(!failed.load(Ordering::Acquire), "Native smoke capture incomplete");
        println!("PASS: SimNow 6.7.13 loopback Init and Release; no broker login or orders");
        println!("Flow directory: {}", dir.display());
        return Ok(());
    }
    let instrument = env::var("CTP_SIMNOW_INSTRUMENT").ok();
    if mode == "--market-data-only" {
        return capture_market_data(
            transport,
            login.context("Missing MD login")?,
            instrument.context("Specify CTP_SIMNOW_INSTRUMENT")?,
        );
    }
    let quote_count = match env::var("CTP_SIMNOW_QUOTE_COUNT") {
        Ok(count) if mode == "--read-only" => count
            .parse::<std::num::NonZeroUsize>()
            .context("CTP_SIMNOW_QUOTE_COUNT must be a positive integer")?
            .get(),
        _ => 1,
    };
    ensure!(
        quote_count == 1 || instrument.is_some(),
        "CTP_SIMNOW_QUOTE_COUNT requires CTP_SIMNOW_INSTRUMENT"
    );
    run_collector(transport, login, instrument, quote_count, mode)
}

fn md_capture_environment(connection: &Connection) -> &'static str {
    match (connection.trader_front.as_str(), connection.md_front.as_str()) {
        ("tcp://182.254.243.31:30001", "tcp://182.254.243.31:30011")
        | ("tcp://182.254.243.31:30002", "tcp://182.254.243.31:30012")
        | ("tcp://182.254.243.31:30003", "tcp://182.254.243.31:30013") => "simnow-simulation",
        ("tcp://182.254.243.31:40001", "tcp://182.254.243.31:40011") => "simnow-7x24",
        _ => "UNVERIFIED",
    }
}

fn capture_market_data(
    profile: TransportProfile,
    credentials: Login,
    instrument: String,
) -> Result<()> {
    // Only the MD-only probe accepts a comma-separated list. All other
    // modes retain their single-instrument contract.
    let instruments: Vec<String> = instrument.split(',').map(str::trim).map(str::to_owned).collect();
    let requested: std::collections::BTreeSet<String> = instruments.iter().cloned().collect();
    ensure!(
        !instruments.is_empty()
            && instruments.iter().all(|symbol| !symbol.is_empty() && symbol.bytes().all(|b| b.is_ascii_alphanumeric()))
            && requested.len() == instruments.len(),
        "Specify distinct, nonempty instrument IDs"
    );
    let seconds =
        env::var("CTP_CAPTURE_QUOTE_SECONDS").map_or(Ok(25), |value| value.parse::<u64>())?;
    ensure!(
        (1..=97200).contains(&seconds),
        "Quote capture duration must be 1–97200 seconds"
    );
    let dir = prepare_run(&profile)?;
    println!("Evidence directory: {}", dir.display());
    // Persist the actual configured environment before any native connection.
    // This identifies the experiment, not the remote server's business state.
    let request = json!({
        "mode": "--market-data-only",
        "environment": md_capture_environment(&profile.connection),
        "md_front": profile.connection.md_front,
        "configured_trader_front": profile.connection.trader_front,
        "production_mode": profile.connection.production_mode,
        "sdk_version": profile.sdk.version,
        "binding_revision": REVISION,
        "md_library_sha256": profile.sdk.md_sha256,
        "requested_instruments": instruments,
        "requested_observation_seconds": seconds,
        "started_ns": now_ns().to_string(),
        "credentials_recorded": false,
        "trader_connected": false,
        "orders_submitted": false
    });
    fs::write(dir.join("capture-request.json"), serde_json::to_vec_pretty(&request)?)?;
    let mut phase = "create_md";
    let mut md_api_version = None;
    let mut observation_started_ns = None;
    let mut observation_finished_ns = None;
    let mut confirmed = std::collections::BTreeSet::new();
    let mut quotes = 0;
    let mut counts: std::collections::BTreeMap<String, usize> =
        instruments.iter().cloned().map(|symbol| (symbol, 0)).collect();
    let result = (|| -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(4096);
        let failed = Arc::new(AtomicBool::new(false));
        let md = make_md(
            &profile,
            &dir.join("md-flow"),
            Sink {
                domain: "MD",
                connection: "primary",
                tx,
                failed: failed.clone(),
                execution_ingress: None,
                expected_identity: Some(Arc::new((credentials.broker.clone(), credentials.user.clone()))),
            },
        )?;
        phase = "open_event_log";
        let mut collector = Collector {
            rx,
            failed,
            log: BufWriter::new(
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dir.join("events.jsonl"))?,
            ),
            events: 0,
            execution_ingress: Arc::new(AtomicU64::new(0)),
            bridge: false,
            observed_rejection: None,
            read_only_restart: false,
        };
        md_api_version = Some(md.api.get_api_version());
        phase = "connect";
        md.api.register_front(&profile.connection.md_front);
        md.init();
        collector.wait("MD connect", |e| e["kind"] == "front_connected")?;
        phase = "login";
        let mut login = CThostFtdcReqUserLoginField::default();
        put(&mut login.BrokerID, &credentials.broker, "BrokerID")?;
        put(&mut login.UserID, &credentials.user, "UserID")?;
        put(&mut login.Password, &credentials.password, "Password")?;
        let rc = md.api.req_user_login(&mut login, 2);
        login.Password.fill(0);
        ensure!(rc == 0, "MD login request failed ({rc})");
        collector.wait("MD login", |e| login_completed(e, "MD", 2))?;
        phase = "subscribe";
        ensure!(
            md.api.subscribe_market_data(&instruments) == 0,
            "MD subscribe request failed"
        );
        let mut invalid_reply = false;
        collector.wait("MD subscribe", |e| {
            if e["kind"] != "subscribe" {
                return false;
            }
            if let Some(symbol) = e["data"]["InstrumentID"].as_str() {
                if !requested.contains(symbol) || !confirmed.insert(symbol.to_owned()) {
                    invalid_reply = true;
                }
            } else if !e["data"].is_null() || e["is_last"] != true {
                invalid_reply = true;
            }
            e["is_last"] == true
        })?;
        ensure!(!invalid_reply && confirmed == requested, "MD subscription replies do not cover the requested instruments");
        println!("MD subscriptions confirmed: {}", instruments.join(","));
        phase = "observe";
        let start = Instant::now();
        observation_started_ns = Some(now_ns().to_string());
        let duration = Duration::from_secs(seconds);
        while let Some(remaining) = duration.checked_sub(start.elapsed()) {
            ensure!(
                !collector.failed.load(Ordering::Acquire),
                "MD callback queue failed"
            );
            match collector
                .rx
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(row) => {
                    collector.record(&row)?;
                    ensure!(
                        row["kind"] != "front_disconnected",
                        "MD disconnected after {quotes} snapshots"
                    );
                    ensure!(
                        row["error_id"].as_i64().unwrap_or_default() == 0,
                        "MD returned a capture error"
                    );
                    if row["kind"] == "quote_snapshot" {
                        let symbol = row["data"]["InstrumentID"].as_str().context("Missing quote instrument")?;
                        let count = counts.get_mut(symbol).context("Unexpected quote instrument")?;
                        *count += 1;
                        quotes += 1;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        ensure!(
            !collector.failed.load(Ordering::Acquire),
            "MD callback queue failed"
        );
        observation_finished_ns = Some(now_ns().to_string());
        phase = "release";
        drop(md);
        ensure!(
            !collector.failed.load(Ordering::Acquire),
            "MD callback queue failed during release"
        );
        phase = "completed";
        println!("MD-only capture finished with {quotes} snapshots");
        for (symbol, count) in &counts {
            println!("  {symbol}: {count} snapshots after all subscriptions confirmed");
        }
        Ok(())
    })();
    // Missing summary after a crash or external timeout is not a PASS.
    // No raw error text is copied into this metadata.
    fs::write(
        dir.join("summary.json"),
        serde_json::to_vec_pretty(&json!({
            "request": request,
            "status": if result.is_ok() { "PASS" } else { "FAIL" },
            "phase": phase,
            "md_api_version": md_api_version,
            "subscription_symbols_observed": confirmed,
            "observation_started_ns": observation_started_ns,
            "observation_finished_ns": observation_finished_ns,
            "finished_ns": now_ns().to_string(),
            "quote_snapshots_after_all_subscriptions": quotes,
            "quote_counts_after_all_subscriptions": counts,
            "callback_tail_after_deadline": "NOT_DRAINED",
            "finality": "NOT_ESTABLISHED",
            "native_stream_coverage": "NOT_ESTABLISHED"
        }))?,
    )?;
    result
}

#[cfg(test)]
mod md_capture_tests {
    use super::*;

    #[test]
    fn environment_requires_a_matching_endpoint_pair() {
        for (trader, md, expected) in [
            (30001, 30011, "simnow-simulation"),
            (30002, 30012, "simnow-simulation"),
            (30003, 30013, "simnow-simulation"),
            (40001, 40011, "simnow-7x24"),
            (30001, 40011, "UNVERIFIED"),
            (30001, 30012, "UNVERIFIED"),
        ] {
            let connection = Connection {
                trader_front: format!("tcp://182.254.243.31:{trader}"),
                md_front: format!("tcp://182.254.243.31:{md}"),
                production_mode: true,
            };
            assert_eq!(md_capture_environment(&connection), expected);
        }
    }
}
