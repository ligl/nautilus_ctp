//! One-shot probe mode validation and capture orchestration.

use super::*;

#[cfg(feature = "tts")]
pub fn run(args: Vec<String>) -> Result<()> {
    ensure!(
        args.len() == 2 && matches!(args[1].as_str(), "--connect-only" | "--read-only")
            || args.len() == 2 && order_experiment(&args[1]),
        "Usage: nautilus-ctp-tts-probe <profile.toml> <--connect-only|--read-only|--one-lot-test|--order-memo-test|--order-identity-test|--working-close-recovery|--working-close-query-retry|--working-close-fill-retry|--strategy-bridge-test|--strategy-bridge-restart|--partial-close-test|--ownership-ordering-test|--yesterday-offset-control|--rollover-open|--rollover-resume|--multi-rollover-open|--multi-rollover-resume>"
    );
    let order_test = order_experiment(&args[1]);
    let profile = load_profile_for(&args[0], order_test)?;
    if order_test {
        let connection = &profile.transport.connection;
        ensure!(
            !connection.production_mode
                && connection.md_front == "tcp://trading.openctp.cn:30011"
                && connection.trader_front == "tcp://trading.openctp.cn:30001",
            "One-lot test requires the OpenCTP TTS 7x24 simulation fronts"
        );
    }
    let read_only = args[1] == "--read-only";
    let credentials = if read_only || order_test {
        ensure!(
            profile.execution.login_enabled,
            "Login is disabled in this profile"
        );
        Some(Login {
            broker: profile.transport.connection.broker_id_published.clone(),
            user: secret(&profile.credentials.user_id_env)?,
            password: secret(&profile.credentials.password_env)?,
        })
    } else {
        None
    };
    let instrument = env::var("CTP_TTS_INSTRUMENT").ok();
    let test_symbol = if args[1] == "--ownership-ordering-test" {
        "rb2705"
    } else if args[1] == "--partial-close-test" {
        match instrument.as_deref() {
            Some("rb2704") => "rb2704",
            Some("rb2709") => "rb2709",
            _ => "rb2701",
        }
    } else {
        "rb2701"
    };
    ensure!(
        !order_test || instrument.as_deref() == Some(test_symbol),
        "Order test requires {test_symbol}"
    );
    let quote_count = match env::var("CTP_TTS_QUOTE_COUNT") {
        Ok(count) if read_only => count
            .parse::<std::num::NonZeroUsize>()
            .context("CTP_TTS_QUOTE_COUNT must be a positive integer")?
            .get(),
        _ => 1,
    };
    ensure!(
        quote_count == 1 || instrument.is_some(),
        "CTP_TTS_QUOTE_COUNT requires CTP_TTS_INSTRUMENT"
    );
    run_collector(
        profile.transport,
        credentials,
        instrument,
        quote_count,
        &args[1],
    )
}

#[cfg(not(feature = "localctp"))]
pub(super) fn order_experiment(mode: &str) -> bool {
    (cfg!(feature = "simnow") && matches!(mode, "--commission-test" | "--m3-commission-test"
        | "--m3-mixed-seed" | "--m3-mixed-resume" | "--m3-freeze-test"
        | "--m3-sample" | "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish")) || matches!(
        mode,
        "--strategy-bridge-test"
            | "--strategy-bridge-restart"
            | "--one-lot-test"
            | "--working-close-recovery"
            | "--order-memo-test"
            | "--order-identity-test"
            | "--working-close-query-retry"
            | "--working-close-fill-retry"
            | "--partial-close-test"
            | "--ownership-ordering-test"
            | "--yesterday-offset-control"
            | "--rollover-open"
            | "--rollover-resume"
            | "--multi-rollover-open"
            | "--multi-rollover-resume"
            | "--multi-reserve-open"
    )
}

#[cfg(not(feature = "localctp"))]
pub(super) fn run_collector(
    profile: TransportProfile,
    credentials: Option<Login>,
    instrument: Option<String>,
    quote_count: usize,
    mode: &str,
) -> Result<()> {
    let query_only = env::var("CTP_CAPTURE_QUERY_ONLY").as_deref() == Ok("1");
    ensure!(!query_only || mode == "--read-only", "Query-only capture requires --read-only");
    #[cfg(feature = "simnow")]
    let survey = env::var("CTP_CAPTURE_FEE_SURVEY").ok()
        .map(|input| fee_survey::Survey::parse(&input)).transpose()?;
    #[cfg(feature = "simnow")]
    ensure!(survey.is_none() || (query_only && credentials.is_some() && instrument.is_none()
        && native_diagnostics() && env::var_os("CTP_CAPTURE_SETTLEMENT_DAY").is_none()
        && env::var_os("CTP_CAPTURE_SETTLEMENT_STATUS").is_none()),
        "Survey requires dedicated SimNow read-only query-only mode");
    // Diagnostic only: the SimNow probe's identity profile uses the same
    // user for login, investor and funds selectors. Do not generalize it
    // to production accounts with independent investor/account IDs.
    let settlement_status = env::var("CTP_CAPTURE_SETTLEMENT_STATUS").as_deref() == Ok("1");
    ensure!(!settlement_status || (cfg!(feature = "simnow") && query_only
        && mode == "--read-only" && credentials.is_some()),
        "Settlement status evidence requires SimNow 6.7.13 read-only query-only capture");
    // Explicit opt-in to compare a contract query against a product query.
    // The product selector is supplied separately, never guessed from a
    // contract's digits. Raw instrument metadata also records ProductID.
    let fee_product = env::var("CTP_CAPTURE_FEE_PRODUCT").ok();
    if let Some(product) = fee_product.as_ref() {
        ensure!(cfg!(feature = "simnow") && query_only && mode == "--read-only"
            && credentials.is_some() && instrument.as_ref().is_some_and(|s| s != product)
            && !product.is_empty() && product.bytes().all(|b| b.is_ascii_alphanumeric())
            && env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1")
            && env::var("CTP_CAPTURE_FEE_EXCHANGE").is_ok_and(|s| !s.is_empty()),
            "Fee product comparison requires SimNow read-only query-only, a contract, distinct product, fee-rate and exchange selectors");
    }
    let order_fee = env::var("CTP_CAPTURE_ORDER_FEE_RATE").as_deref() == Ok("1");
    ensure!(!order_fee || (cfg!(feature = "simnow") && query_only && mode == "--read-only"
        && credentials.is_some()
        && instrument.as_ref().is_some_and(|s| !s.is_empty() && s.len() <= 30
            && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        && env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1")
        && env::var("CTP_CAPTURE_FEE_EXCHANGE").is_ok_and(|s|
            matches!(s.as_str(), "SHFE" | "INE" | "DCE" | "CZCE" | "CFFEX" | "GFEX"))),
        "Order fee evidence requires an exact contract and explicit exchange in read-only SimNow query");
    let fee_empty = env::var("CTP_CAPTURE_FEE_EMPTY").as_deref() == Ok("1");
    ensure!(!fee_empty || fee_product.is_some(),
        "Empty fee selector requires the explicit read-only product comparison");
    let quota_evidence = env::var("CTP_CAPTURE_QUOTA_EVIDENCE").as_deref() == Ok("1");
    #[cfg(feature = "simnow")]
    let quota_supported = query_only && native_diagnostics()
        && credentials.is_some() && mode == "--read-only";
    #[cfg(feature = "tts")]
    let quota_supported = false;
    ensure!(!quota_evidence || quota_supported,
        "Quota evidence requires SimNow 6.7.13 read-only query-only capture with native diagnostics");
    if mode == "--order-identity-test" {
        ensure!(env::var("CTP_CAPTURE_ORDER_IDENTITY").as_deref() == Ok("1"),
            "Order identity test requires explicit CTP_CAPTURE_ORDER_IDENTITY=1");
    }
    if mode == "--order-memo-test" {
        ensure!(cfg!(feature = "simnow"),
            "OrderMemo is only available in the SimNow CTP 6.7.13 fixture");
        ensure!(env::var("CTP_CAPTURE_ORDER_MEMO").as_deref() == Ok("1"),
            "OrderMemo test requires explicit CTP_CAPTURE_ORDER_MEMO=1");
    }
    let run_dir = prepare_run(&profile)?;
    #[cfg(feature = "simnow")]
    if survey.is_some() {
        println!("Survey directory: {}", run_dir.display());
    }
    let explicit_body = env::var_os("CTP_SETTLEMENT_BODY_PATH");
    let run_body = env::var("CTP_CAPTURE_SETTLEMENT_BODY").as_deref() == Ok("1");
    ensure!(
        !(explicit_body.is_some() && run_body),
        "Choose either CTP_SETTLEMENT_BODY_PATH or CTP_CAPTURE_SETTLEMENT_BODY"
    );
    let body_path = explicit_body.map(PathBuf::from).or_else(|| {
        run_body.then(|| run_dir.join("settlement.body"))
    });
    if let Some(path) = body_path {
        ensure!(
            mode == "--read-only" && env::var_os("CTP_CAPTURE_SETTLEMENT_DAY").is_some(),
            "Private settlement capture requires a read-only settlement query"
        );
        let mut output = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            output.mode(0o600);
        }
        let file = output.write(true).create_new(true).open(path)?;
        SETTLEMENT_BODY
            .set(std::sync::Mutex::new(file))
            .map_err(|_| anyhow::anyhow!("Private settlement capture already initialized"))?;
    }
    if mode == "--ownership-ordering-test" && env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1")
    {
        let directory =
            env::var_os("CTP_CARRY_DIR").context("Missing ownership checkpoint directory")?;
        fs::write(
            Path::new(&directory).join("native-dir"),
            run_dir.to_string_lossy().as_bytes(),
        )?;
    }
    let crash_dir = if cfg!(feature = "tts") && mode == "--strategy-bridge-test" {
        env::var_os("CTP_BRIDGE_CRASH_DIR").map(PathBuf::from)
    } else {
        None
    };
    if let Some(dir) = &crash_dir {
        fs::write(dir.join("native-dir"), run_dir.to_string_lossy().as_bytes())?;
    }
    if mode == "--strategy-bridge-restart" {
        let dir = env::var_os("CTP_BRIDGE_RESTART_DIR").context("Missing restart directory")?;
        fs::write(
            Path::new(&dir).join("fresh-native-dir"),
            run_dir.to_string_lossy().as_bytes(),
        )?;
    }
    let (tx, rx) = mpsc::sync_channel(4096);
    let failed = Arc::new(AtomicBool::new(false));
    let execution_ingress = Arc::new(AtomicU64::new(0));
    let expected_identity = credentials.as_ref().map(|c| Arc::new((c.broker.clone(), c.user.clone())));
    let recovery_sink = (crash_dir.is_some()
        || matches!(
            mode,
            "--working-close-recovery"
                | "--order-memo-test"
                | "--order-identity-test"
                | "--working-close-query-retry"
                | "--working-close-fill-retry"
                | "--partial-close-test"
                | "--ownership-ordering-test"
        ))
    .then(|| Sink {
        domain: "Trader",
        connection: "replacement",
        tx: tx.clone(),
        failed: failed.clone(),
        execution_ingress: Some(execution_ingress.clone()),
        expected_identity: expected_identity.clone(),
    });
    let (md, trader) = make_connections(
        &profile,
        &run_dir,
        tx,
        failed.clone(),
        Some(execution_ingress.clone()),
        expected_identity,
    )?;
    // Both configured library hashes were verified by prepare_run.
    // Record runtime-reported versions rather than copying profile labels.
    let md_api_version = md.api.get_api_version();
    let trader_api_version = trader.api.get_api_version();
    #[cfg(feature = "simnow")]
    ensure!(is_6713_version(&md_api_version) && is_6713_version(&trader_api_version),
        "SimNow probe requires original 6.7.13 version strings");
    let mut trader = Some(trader);
    let recovered = if let Some(sink) = recovery_sink {
        let flow = run_dir.join("trader-flow-recovery");
        fs::create_dir(&flow)?;
        let connection = make_trader(&profile, &flow, sink)?;
        connection
            .api
            .register_front(&profile.connection.trader_front);
        subscribe_quick(&connection.api);
        Some(connection)
    } else {
        None
    };
    let mut collector = Collector {
        rx,
        failed,
        log: BufWriter::new(
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(run_dir.join("events.jsonl"))?,
        ),
        events: 0,
        execution_ingress,
        bridge: matches!(mode, "--strategy-bridge-test" | "--strategy-bridge-restart")
            || (mode == "--ownership-ordering-test"
                && env::var("CTP_OWNERSHIP_BRIDGE").as_deref() == Ok("1")),
        observed_rejection: None,
        read_only_restart: cfg!(feature="simnow") && query_only && mode == "--read-only"
            && env::var("CTP_PRIVATE_REPLAY").as_deref() == Ok("1"),
    };
    let mut quotes_collected = 0;
    #[allow(unused_mut)]
    let mut orders_submitted = 0;
    let mut settlement_confirmed = false;
    let result = (|| -> Result<()> {
        let td = trader.as_ref().context("Missing original Trader API")?;
        md.api.register_front(&profile.connection.md_front);
        td.api.register_front(&profile.connection.trader_front);
        let restart_private = mode == "--read-only" && env::var("CTP_PRIVATE_REPLAY").as_deref() == Ok("1");
        collector.record(&json!({"kind":"test_private_flow_configuration",
            "received_ns":now_ns().to_string(),
            "data":{"connection":"primary","private_mode":if restart_private {"RESTART"}else{"QUICK"},
                "public_mode":"QUICK","flow_directory":"FRESH_PER_RUN",
                "private_sequence_argument":if cfg!(feature="simnow"){Some(1)}else{None::<i32>}}}))?;
        if restart_private {
            let replay = THOST_TE_RESUME_TYPE::THOST_TERT_RESTART;
            #[cfg(feature = "tts")]
            td.api.subscribe_private_topic(replay);
            #[cfg(feature = "simnow")]
            td.api.subscribe_private_topic(replay, 1);
            td.api
                .subscribe_public_topic(THOST_TE_RESUME_TYPE::THOST_TERT_QUICK);
        } else {
            subscribe_quick(&td.api);
        }
        md.init();
        td.init();
        let mut connected = HashSet::new();
        collector.wait("connect", |e| {
            if e["kind"] == "front_connected" {
                connected.insert(e["domain"].as_str().unwrap_or_default().to_owned());
            }
            connected.len() == 2
        })?;
        println!("Both {} fronts connected", profile.environment_id);
        if let Some(credentials) = credentials {
            #[cfg(feature = "simnow")]
            authenticate(&td.api, &mut collector, &credentials, 3)?;
            let mut login = CThostFtdcReqUserLoginField::default();
            put(&mut login.BrokerID, &credentials.broker, "BrokerID")?;
            put(&mut login.UserID, &credentials.user, "UserID")?;
            put(&mut login.Password, &credentials.password, "Password")?;
            ensure!(
                td.api.req_user_login(&mut login, 1) == 0,
                "Trader login request failed"
            );
            let mut trader_login = Value::Null;
            collector.wait("Trader login", |e| {
                let completed = login_completed(e, "Trader", 1);
                if completed && order_experiment(mode) {
                    trader_login = e["data"].clone();
                }
                completed
            })?;
            #[cfg(feature = "tts")]
            if let Some(expected_day) = env::var_os("CTP_TTS_ROLLOVER_EXPECT_DAY") {
                let expected_day = expected_day.to_str().context("Invalid expected TTS Trader day")?;
                ensure!(
                    matches!(mode, "--multi-rollover-open" | "--multi-rollover-resume")
                        && expected_day.len() == 8 && expected_day.bytes().all(|b| b.is_ascii_digit())
                        && trader_login["TradingDay"].as_str() == Some(expected_day),
                    "TTS rollover Trader day differs from authorized read-only preflight"
                );
            }
            #[cfg(feature = "simnow")]
            if mode == "--read-only" && native_diagnostics() {
                let mut front = CThostFtdcFrontInfoField::default();
                td.api.get_front_info(&mut front);
                collector.record(&json!({
                    "domain":"Trader","connection":"primary","kind":"front_info",
                    "received_ns":now_ns().to_string(),"request_id":null,"is_last":null,"error_id":null,
                    "data":{"FrontAddrPresent":!text(&front.FrontAddr).is_empty(),
                        "QryFreq":front.QryFreq,"FTDPkgFreq":front.FTDPkgFreq,
                        "boundary":"AFTER_LOGIN","units":"UNVERIFIED"}
                }))?;
            }
            ensure!(
                md.api.req_user_login(&mut login, 2) == 0,
                "MD login request failed"
            );
            login.Password.fill(0);
            collector.wait("MD login", |e| login_completed(e, "MD", 2))?;
            let commission_experiment = matches!(mode, "--commission-test" | "--m3-commission-test"
                | "--m3-mixed-seed" | "--m3-mixed-resume" | "--m3-freeze-test"
                | "--m3-sample" | "--m3-path-seed" | "--m3-path-resume" | "--m3-path-finish");
            let commission_confirm = commission_experiment
                && env::var("CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT").as_deref() == Ok("1");
            if cfg!(feature = "simnow") && order_experiment(mode)
                && (!commission_experiment || commission_confirm)
            {
                // This mode has already verified the fixed SimNow test endpoints.
                // Commission research requires a separate explicit operator opt-in.
                if commission_confirm {
                    collector.record(&json!({
                        "kind":"commission_settlement_confirmation_authorized","request_id":19,
                        "received_ns":now_ns().to_string(),
                        "data":{"environment":"simnow","mode":mode,
                            "authorization":"EXPLICIT_OPERATOR_OPT_IN"}
                    }))?;
                    println!("SimNow commission trial: explicitly authorized settlement confirmation");
                }
                let mut confirm = CThostFtdcSettlementInfoConfirmField::default();
                put(&mut confirm.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut confirm.InvestorID, &credentials.user, "InvestorID")?;
                ensure!(
                    td.api.req_settlement_info_confirm(&mut confirm, 19) == 0,
                    "SimNow settlement confirmation request failed"
                );
                collector.wait("SimNow settlement confirmation", |e| {
                    e["domain"] == "Trader"
                        && e["connection"] == "primary"
                        && e["kind"] == "settlement_confirmation"
                        && e["request_id"] == 19
                        && e["is_last"] == true
                        && e["data"].is_object()
                })?;
                settlement_confirmed = true;
                if commission_confirm {
                    println!("SimNow commission trial: settlement confirmation response accepted");
                }
            }
            if order_experiment(mode) {
                return one_lot::run(
                    &md.api,
                    trader.take().context("Missing Trader API for order test")?,
                    &mut collector,
                    &credentials,
                    trader_login,
                    &mut orders_submitted,
                    one_lot::Experiment {
                        replacement: recovered,
                        mode,
                        crash_dir: crash_dir.as_deref(),
                    },
                );
            }
            #[cfg(feature = "simnow")]
            if let Some(plan) = survey {
                return plan.collect(td, &credentials, &mut collector);
            }
            macro_rules! query {
                ($ty:ty, $method:ident, $kind:literal, $id:expr) => {{
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = <$ty>::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    collector.query($kind, $id, td.api.$method(&mut req, $id))?;
                    println!(
                        "{} query stream completed (global snapshot consistency unproven)",
                        $kind
                    );
                }};
            }
            query!(
                CThostFtdcQryTradingAccountField,
                req_qry_trading_account,
                "account",
                10
            );
            // Record local ingress at the two ends of each complete
            // account-wide query round, before any request pacing or send.
            // Neither marker is a remote snapshot or replay-complete ACK.
            let rounds = if quota_evidence { 2 } else { 1 };
            for round in 0..rounds {
                let base = 11 + round * 100;
                if quota_evidence {
                    collector.record(&json!({"kind":"quota_query_round_begin","domain":"Trader",
                        "connection":"primary","received_ns":now_ns().to_string(),
                        "data":{"round":round,"execution_ingress":collector.execution_epoch()}}))?;
                }
                query!(CThostFtdcQryInvestorPositionField, req_qry_investor_position, "position", base);
                query!(CThostFtdcQryOrderField, req_qry_order, "order", base + 1);
                query!(CThostFtdcQryTradeField, req_qry_trade, "trade", base + 2);
                if quota_evidence {
                    collector.record(&json!({"kind":"quota_query_round_end","domain":"Trader",
                        "connection":"primary","received_ns":now_ns().to_string(),
                        "data":{"round":round,"execution_ingress":collector.execution_epoch()}}))?;
                }
            }
            if env::var("CTP_CAPTURE_POSITION_DETAIL").as_deref() == Ok("1") {
                query!(
                    CThostFtdcQryInvestorPositionDetailField,
                    req_qry_investor_position_detail,
                    "position_detail",
                    15
                );
            }
            #[cfg(feature = "simnow")]
            if settlement_status {
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQrySettlementInfoConfirmField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(&mut req.AccountID, &credentials.user, "AccountID")?;
                put(&mut req.CurrencyID, "CNY", "CurrencyID")?;
                collector.record(&json!({
                    "kind":"settlement_confirmation_status_query","domain":"Trader",
                    "connection":"primary","request_id":27,"received_ns":now_ns().to_string(),
                    "data":{"scope":"SIMNOW_LOGIN_USER_AS_INVESTOR_AND_ACCOUNT","CurrencyID":"CNY"},
                }))?;
                collector.query("settlement_confirmation_status", 27,
                    td.api.req_qry_settlement_info_confirm(&mut req, 27))?;
            }
            if let Ok(day) = env::var("CTP_CAPTURE_SETTLEMENT_DAY") {
                let latest = day == "LATEST";
                ensure!(
                    latest || day.len() == 8 && day.bytes().all(|byte| byte.is_ascii_digit()),
                    "CTP_CAPTURE_SETTLEMENT_DAY must be YYYYMMDD or LATEST"
                );
                let account_cny = env::var("CTP_CAPTURE_SETTLEMENT_ACCOUNT_CNY").as_deref() == Ok("1");
                #[cfg(not(feature = "simnow"))]
                ensure!(!account_cny, "Explicit settlement account is SimNow-only");
                #[cfg(feature = "simnow")]
                ensure!(!account_cny || (query_only && !latest && native_diagnostics()),
                    "Explicit settlement account requires a dated SimNow query-only request");
                let currency = if account_cny || env::var("CTP_CAPTURE_SETTLEMENT_CNY").as_deref() == Ok("1") {
                    "CNY"
                } else {
                    ""
                };
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQrySettlementInfoField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(
                    &mut req.TradingDay,
                    if latest { "" } else { &day },
                    "TradingDay",
                )?;
                put(&mut req.CurrencyID, currency, "CurrencyID")?;
                if account_cny {
                    put(&mut req.AccountID, &credentials.user, "AccountID")?;
                }
                collector.record(&json!({
                    "kind":"settlement_query","request_id":17,"received_ns":now_ns().to_string(),
                    "data":{"TradingDay":if latest {""}else{day.as_str()},"CurrencyID":currency,
                        "account_selector":if account_cny {"LOGIN_USER"} else {"EMPTY"}},
                }))?;
                collector.query(
                    "settlement_statement",
                    17,
                    td.api.req_qry_settlement_info(&mut req, 17),
                )?;
            }
            if env::var("CTP_CAPTURE_TRADING_PARAMS").as_deref() == Ok("1") {
                std::thread::sleep(Duration::from_millis(1100));
                let mut req = CThostFtdcQryBrokerTradingParamsField::default();
                put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                put(&mut req.CurrencyID, "CNY", "CurrencyID")?;
                collector.query(
                    "broker_trading_params",
                    20,
                    td.api.req_qry_broker_trading_params(&mut req, 20),
                )?;
            }
            if let Some(instrument) = instrument {
                let mut req = CThostFtdcQryInstrumentField::default();
                put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                std::thread::sleep(Duration::from_millis(1100));
                collector.query("instrument", 14, td.api.req_qry_instrument(&mut req, 14))?;
                if env::var("CTP_CAPTURE_MARGIN_RATE").as_deref() == Ok("1") {
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = CThostFtdcQryInstrumentMarginRateField::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                    req.HedgeFlag = b'1' as i8;
                    collector.query(
                        "margin_rate",
                        18,
                        td.api.req_qry_instrument_margin_rate(&mut req, 18),
                    )?;
                }
                if env::var("CTP_CAPTURE_FEE_RATE").as_deref() == Ok("1") {
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut rate = CThostFtdcQryInstrumentCommissionRateField::default();
                    put(&mut rate.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut rate.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut rate.InstrumentID, &instrument, "InstrumentID")?;
                    let exchange = env::var("CTP_CAPTURE_FEE_EXCHANGE").unwrap_or_default();
                    put(&mut rate.ExchangeID, &exchange, "ExchangeID")?;
                    collector.record(&json!({
                        "kind":"commission_rate_filter","request_id":16,
                        "received_ns":now_ns().to_string(),
                        "data":{"InstrumentID":instrument,"ExchangeID":exchange},
                    }))?;
                    let code = td.api.req_qry_instrument_commission_rate(&mut rate, 16);
                    collector.record(&json!({"kind":"commission_rate_submission",
                        "request_id":16,"received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                    collector.query("commission_rate", 16, code)?;
                }
                if let Some(product) = fee_product.as_ref() {
                    let exchange = env::var("CTP_CAPTURE_FEE_EXCHANGE")?;
                    // IDs 16, 116, 216 distinguish the first contract
                    // observation, product response and repeat contract.
                    // No new command/settlement operation is introduced.
                    let mut selectors = vec![
                        (product.as_str(), exchange.as_str(), 116, "PRODUCT"),
                        (instrument.as_str(), exchange.as_str(), 216, "CONTRACT_REPEAT"),
                    ];
                    if fee_empty {
                        selectors.push(("", "", 316, "EMPTY"));
                    }
                    for (selector, exchange, request_id, scope) in selectors {
                        std::thread::sleep(Duration::from_millis(1100));
                        let mut req = CThostFtdcQryInstrumentCommissionRateField::default();
                        put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                        put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                        put(&mut req.InstrumentID, selector, "InstrumentID")?;
                        put(&mut req.ExchangeID, exchange, "ExchangeID")?;
                        collector.record(&json!({"kind":"commission_rate_filter",
                            "request_id":request_id,"received_ns":now_ns().to_string(),
                            "data":{"InstrumentID":selector,"ExchangeID":exchange,"scope":scope}}))?;
                        let code = td.api.req_qry_instrument_commission_rate(&mut req, request_id);
                        collector.record(&json!({"kind":"commission_rate_submission",
                            "request_id":request_id,"received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                        collector.query("commission_rate", request_id, code)?;
                    }
                }
                #[cfg(feature = "simnow")]
                if order_fee {
                    // The native request has no ExchangeID or HedgeFlag selector.
                    // Preserve all returned rows, including distinct hedge scopes.
                    std::thread::sleep(Duration::from_millis(1100));
                    let mut req = CThostFtdcQryInstrumentOrderCommRateField::default();
                    put(&mut req.BrokerID, &credentials.broker, "BrokerID")?;
                    put(&mut req.InvestorID, &credentials.user, "InvestorID")?;
                    put(&mut req.InstrumentID, &instrument, "InstrumentID")?;
                    collector.record(&json!({"kind":"order_commission_rate_filter","request_id":26,
                        "received_ns":now_ns().to_string(),"data":{"InstrumentID":instrument}}))?;
                    let code = td.api.req_qry_instrument_order_comm_rate(&mut req, 26);
                    collector.record(&json!({"kind":"order_commission_rate_submission","request_id":26,
                        "received_ns":now_ns().to_string(),"data":{"return_code":code}}))?;
                    collector.query("order_commission_rate", 26, code)?;
                }
                if query_only {
                    // Completed instrument/rate queries do not require a market tick.
                    // The normal read-only tail drain and summary still run.
                    return Ok(());
                }
                ensure!(
                    md.api
                        .subscribe_market_data(std::slice::from_ref(&instrument))
                        == 0,
                    "Market subscription request failed"
                );
                // Playback can be slower than the market timestamps suggest.
                let capture_seconds = match env::var("CTP_CAPTURE_QUOTE_SECONDS") {
                    Ok(raw) => raw
                        .parse::<u64>()
                        .context("Invalid CTP_CAPTURE_QUOTE_SECONDS")?,
                    Err(env::VarError::NotPresent) => {
                        if quote_count == 1 {
                            25
                        } else {
                            60
                        }
                    }
                    Err(error) => return Err(error.into()),
                };
                ensure!(
                    (1..=97_200).contains(&capture_seconds),
                    "Quote capture duration must be 1–97200 seconds"
                );
                let capture_timeout = Duration::from_secs(capture_seconds);
                collector.wait_for("quote capture", capture_timeout, |e| {
                    if e["domain"] == "MD"
                        && e["kind"] == "quote_snapshot"
                        && e["data"]["InstrumentID"] == instrument
                    {
                        quotes_collected += 1;
                    }
                    quotes_collected == quote_count
                })?;
            }
        }
        Ok(())
    })();
    drop(md);
    drop(trader);
    let result = result.and_then(|()| {
        if mode == "--read-only" {
            // The last query/quote predicate does not imply the callback queue
            // is empty. Preserve already queued tail evidence after API drop.
            // This is a local capture cutoff, not a broker replay-complete marker.
            let mut tail = 0usize;
            while let Ok(event) = collector.rx.try_recv() {
                collector.record(&event)?;
                tail += 1;
            }
            collector.record(&json!({"kind":"test_private_flow_capture_end",
                "received_ns":now_ns().to_string(),"data":{"tail_events":tail,
                    "boundary":"AFTER_API_DROP_QUEUE_DRAIN","server_replay_complete":false}}))?;
        }
        ensure!(
            !collector.failed.load(Ordering::Acquire),
            "Callback queue failed; run is incomplete"
        );
        Ok(())
    });
    fs::write(
        run_dir.join("summary.json"),
        serde_json::to_vec_pretty(&json!({
            "environment":profile.environment_id,"sdk_version":profile.sdk.version,"binding_revision":REVISION,
            "md_api_version":md_api_version,"trader_api_version":trader_api_version,
            "md_library_sha256":profile.sdk.md_sha256,"trader_library_sha256":profile.sdk.trader_sha256,
            "mode":mode,"status":if result.is_ok(){"PASS"}else{"FAIL"},"event_count":collector.events,
            "quote_snapshots_collected":quotes_collected,"query_only":query_only,"quota_evidence":quota_evidence,
            "nautilus_engine_involved":false,"ctp_business_compatibility":"UNVERIFIED",
            "settlement_status_query":settlement_status,
            "settlement_confirmed":settlement_confirmed,"orders_submitted":orders_submitted,"credentials_recorded":false
        }))?,
    )?;
    if crash_dir.is_none() {
        println!("Evidence directory: {}", run_dir.display());
    }
    result
}
