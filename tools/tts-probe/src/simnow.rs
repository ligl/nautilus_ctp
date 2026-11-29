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

pub fn run(args: Vec<String>) -> Result<()> {
    let (sdk_path, local_path, mode) = match args.as_slice() {
        [sdk, mode] if mode == "--sdk-smoke" => (sdk, None, mode),
        [sdk, local, mode]
            if matches!(
                mode.as_str(),
                "--connect-only"
                    | "--read-only"
                    | "--strategy-bridge-test"
                    | "--yesterday-offset-control"
            ) =>
        {
            (sdk, Some(local), mode)
        }
        _ => bail!(
            "Usage: nautilus-ctp-simnow-probe <sdk-profile.toml> --sdk-smoke | <sdk-profile.toml> <local.toml> <--connect-only|--read-only|--strategy-bridge-test|--yesterday-offset-control>"
        ),
    };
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
        !(mode == "--read-only" || order_experiment(mode)) || sdk_profile.execution.login_enabled,
        "Read-only login is disabled in this profile"
    );
    let (connection, login) = if let Some(path) = local_path {
        let local: LocalProfile = read_profile(path, "本机 SimNow 配置")?;
        let connection = local.connection.into_connection()?;
        if order_experiment(mode) {
            ensure!(
                connection.trader_front == "tcp://182.254.243.31:40001"
                    && connection.md_front == "tcp://182.254.243.31:40011"
                    && env::var("CTP_SIMNOW_INSTRUMENT").as_deref() == Ok("rb2701"),
                "Strategy test is limited to the verified SimNow second environment and rb2701"
            );
        }
        let login = (mode == "--read-only" || order_experiment(mode))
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
        let dir = prepare_run(&transport)?;
        let (tx, _rx) = mpsc::sync_channel(8);
        let (md, trader) =
            make_connections(&transport, &dir, tx, Arc::new(AtomicBool::new(false)), None)?;
        drop(md);
        drop(trader);
        println!("SimNow 6.7.13 MD and Trader API instances created and released without Init");
        println!("Flow directory: {}", dir.display());
        return Ok(());
    }
    run_collector(
        transport,
        login,
        env::var("CTP_SIMNOW_INSTRUMENT").ok(),
        1,
        mode,
    )
}
