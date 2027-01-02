//! Serializable deployment settings. Resolution yields the existing native
//! client configs; no SDK library is loaded and no session is opened.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use nautilus_model::identifiers::{AccountId, InstrumentId};
use serde::{Deserialize, Serialize};

use super::{
    CtpAuthentication, CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig,
    CtpFrontConfig, CtpMarketDataMode, CtpTraderConfig,
};
use crate::{calendar::TradingCalendar, close::ClosePriority, common::enums::CtpExchange};

/// Environment references for the complete CTP login identity.
///
/// The settings can be serialized without exposing the referenced values.
/// Resolved credentials remain runtime-only.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CtpCredentialsSettings {
    pub broker_id_env: String,
    pub user_id_env: String,
    pub password_env: String,
}

impl Default for CtpCredentialsSettings {
    fn default() -> Self {
        Self {
            broker_id_env: "CTP_BROKER_ID".to_owned(),
            user_id_env: "CTP_USER_ID".to_owned(),
            password_env: "CTP_PASSWORD".to_owned(),
        }
    }
}

impl fmt::Debug for CtpCredentialsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpCredentialsSettings")
            .finish_non_exhaustive()
    }
}

impl CtpCredentialsSettings {
    fn resolve_with(self, lookup: &impl Fn(&str) -> Option<String>) -> Result<CtpCredentials> {
        Ok(CtpCredentials {
            broker_id: required_env(&self.broker_id_env, lookup)?,
            user_id: required_env(&self.user_id_env, lookup)?,
            password: required_env(&self.password_env, lookup)?.into(),
        })
    }
}

/// Environment references for optional Trader authentication.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CtpAuthenticationSettings {
    pub app_id_env: String,
    pub auth_code_env: String,
}

impl Default for CtpAuthenticationSettings {
    fn default() -> Self {
        Self {
            app_id_env: "CTP_APP_ID".to_owned(),
            auth_code_env: "CTP_AUTH_CODE".to_owned(),
        }
    }
}

impl fmt::Debug for CtpAuthenticationSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpAuthenticationSettings")
            .finish_non_exhaustive()
    }
}

impl CtpAuthenticationSettings {
    fn resolve_with(self, lookup: &impl Fn(&str) -> Option<String>) -> Result<CtpAuthentication> {
        Ok(CtpAuthentication {
            app_id: required_env(&self.app_id_env, lookup)?,
            auth_code: required_env(&self.auth_code_env, lookup)?.into(),
        })
    }
}

/// File-layer settings for a Trader connection, also used for instrument queries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CtpTraderSettings {
    pub front: CtpFrontConfig,
    #[serde(default)]
    pub credentials: CtpCredentialsSettings,
    pub authentication: Option<CtpAuthenticationSettings>,
}

impl CtpTraderSettings {
    /// Resolve environment references and library path without opening a session.
    /// Relative paths are anchored to the caller's deployment directory.
    pub fn resolve(self, base_dir: &Path) -> Result<CtpTraderConfig> {
        self.resolve_with(base_dir, &read_env)
    }

    fn resolve_with(
        self,
        base_dir: &Path,
        lookup: &impl Fn(&str) -> Option<String>,
    ) -> Result<CtpTraderConfig> {
        Ok(CtpTraderConfig {
            front: resolve_front(self.front, base_dir),
            credentials: self.credentials.resolve_with(lookup)?,
            authentication: self
                .authentication
                .map(|settings| settings.resolve_with(lookup))
                .transpose()?,
        })
    }
}

/// Serializable MD settings. Calendar is a file directory, not a serialized
/// compiled calendar. Timeouts retain the native Duration (secs, nanos) format.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CtpDataClientSettings {
    pub front: CtpFrontConfig,
    #[serde(default)]
    pub credentials: CtpCredentialsSettings,
    pub instrument_query: Option<CtpTraderSettings>,
    pub instrument_ids: Vec<InstrumentId>,
    pub connect_timeout: Duration,
    #[serde(default)]
    pub market_data_mode: CtpMarketDataMode,
    pub calendar: PathBuf,
}

impl CtpDataClientSettings {
    /// Resolve the settings to the native Config accepted by CtpDataClientFactory.
    /// Loads the existing file calendar contract from the deployment directory.
    /// This does not connect, load the SDK, or create a client.
    pub fn resolve(self, base_dir: &Path) -> Result<CtpDataClientConfig> {
        self.resolve_with(base_dir, &read_env)
    }

    fn resolve_with(
        self,
        base_dir: &Path,
        lookup: &impl Fn(&str) -> Option<String>,
    ) -> Result<CtpDataClientConfig> {
        Ok(CtpDataClientConfig {
            front: resolve_front(self.front, base_dir),
            credentials: self.credentials.resolve_with(lookup)?,
            instrument_query: self
                .instrument_query
                .map(|settings| settings.resolve_with(base_dir, lookup))
                .transpose()?,
            instrument_ids: self.instrument_ids,
            connect_timeout: self.connect_timeout,
            market_data_mode: self.market_data_mode,
            calendar: Arc::new(
                TradingCalendar::load(&base_dir.join(self.calendar))
                    .context("Load CTP trading calendar from deployment settings")?,
            ),
        })
    }
}

/// Serializable execution settings. Account bindings remain explicit;
/// omission is never interpreted as the login user's funding account.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CtpExecutionClientSettings {
    pub trader: CtpTraderSettings,
    pub exchanges: Vec<CtpExchange>,
    pub account_id: AccountId,
    pub investor_id: String,
    pub native_account_id: String,
    pub connect_timeout: Duration,
    /// Empty disables prefetch, as in the native config.
    #[serde(default)]
    pub rate_instruments: Vec<InstrumentId>,
    pub account_refresh_interval: Option<Duration>,
    pub close_priority: Option<ClosePriority>,
}

impl fmt::Debug for CtpExecutionClientSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpExecutionClientSettings")
            .field("exchanges", &self.exchanges)
            .field("rate_instruments", &self.rate_instruments)
            .field("connect_timeout", &self.connect_timeout)
            .field("account_refresh_interval", &self.account_refresh_interval)
            .field("close_priority", &self.close_priority)
            .finish_non_exhaustive()
    }
}

impl CtpExecutionClientSettings {
    /// Resolve to the native Config accepted by CtpExecutionClientFactory.
    /// This neither enables native sends nor opens an account session.
    pub fn resolve(self, base_dir: &Path) -> Result<CtpExecutionClientConfig> {
        self.resolve_with(base_dir, &read_env)
    }

    fn resolve_with(
        self,
        base_dir: &Path,
        lookup: &impl Fn(&str) -> Option<String>,
    ) -> Result<CtpExecutionClientConfig> {
        Ok(CtpExecutionClientConfig {
            trader: self.trader.resolve_with(base_dir, lookup)?,
            exchanges: self.exchanges,
            account_id: self.account_id,
            investor_id: self.investor_id,
            native_account_id: self.native_account_id,
            connect_timeout: self.connect_timeout,
            rate_instruments: self.rate_instruments,
            account_refresh_interval: self.account_refresh_interval,
            close_priority: self.close_priority,
        })
    }
}

fn resolve_front(mut front: CtpFrontConfig, base_dir: &Path) -> CtpFrontConfig {
    front.library = base_dir.join(front.library);
    front
}

fn read_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn required_env(name: &str, lookup: &impl Fn(&str) -> Option<String>) -> Result<String> {
    let mut chars = name.bytes();
    ensure!(
        chars
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && chars.all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "Invalid CTP credential environment variable name"
    );
    lookup(name)
        .filter(|value| !value.is_empty())
        .with_context(|| {
            format!("Missing, empty or non-Unicode CTP credential environment variable {name}")
        })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nautilus_common::{
        cache::{Cache, CacheView},
        clock::VirtualClock,
        factories::{DataClientFactory, ExecutionClientFactory},
    };
    use nautilus_model::identifiers::TraderId;

    use super::*;
    use crate::factories::{CtpDataClientFactory, CtpExecutionClientFactory};

    const DATA: &str = r#"
instrument_ids = ["rb2701-XSGE.CTP"]
connect_timeout = { secs = 5, nanos = 125000000 }
calendar = "config/calendar"

[front]
library = "sdk/md.so"
addresses = ["tcp://127.0.0.1:1", "tcp://127.0.0.1:2"]
production_mode = false

[credentials]
broker_id_env = "TEST_BROKER"
user_id_env = "TEST_USER"
password_env = "TEST_PASSWORD"

[instrument_query.front]
library = "sdk/trader.so"
addresses = ["tcp://127.0.0.1:3"]
production_mode = false

[instrument_query.credentials]
broker_id_env = "TEST_BROKER"
user_id_env = "TEST_USER"
password_env = "TEST_PASSWORD"

[instrument_query.authentication]
app_id_env = "TEST_APP"
auth_code_env = "TEST_AUTH"
"#;

    const EXECUTION: &str = r#"
exchanges = ["SHFE", "DCE"]
account_id = "CTP-001"
investor_id = "private-investor"
native_account_id = "private-funds"
connect_timeout = { secs = 10, nanos = 0 }
rate_instruments = ["rb2701-XSGE.CTP"]
account_refresh_interval = { secs = 30, nanos = 0 }
close_priority = "today_first"

[trader.front]
library = "/nonexistent-sdk/trader.so"
addresses = ["tcp://127.0.0.1:3"]
production_mode = false

[trader.credentials]
broker_id_env = "TEST_BROKER"
user_id_env = "TEST_USER"
password_env = "TEST_PASSWORD"

[trader.authentication]
app_id_env = "TEST_APP"
auth_code_env = "TEST_AUTH"
"#;

    fn fake_env(name: &str) -> Option<String> {
        match name {
            "TEST_BROKER" => Some("synthetic-broker"),
            "TEST_USER" => Some("synthetic-user"),
            "TEST_PASSWORD" => Some("synthetic-password"),
            "TEST_APP" => Some("synthetic-app"),
            "TEST_AUTH" => Some("synthetic-authcode"),
            _ => None,
        }
        .map(str::to_owned)
    }

    fn base_dir() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn data_toml_json_roundtrip_and_native_calendar_factory() {
        let settings: CtpDataClientSettings = toml::from_str(DATA).unwrap();
        assert_eq!(settings.market_data_mode, CtpMarketDataMode::Live);
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["credentials"]["password_env"], "TEST_PASSWORD");
        assert_eq!(json["calendar"], "config/calendar");
        let roundtrip: CtpDataClientSettings = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&roundtrip).unwrap(), json);
        let config = roundtrip.resolve_with(base_dir(), &fake_env).unwrap();
        assert_eq!(config.connect_timeout, Duration::new(5, 125_000_000));
        assert_eq!(config.front.library, base_dir().join("sdk/md.so"));
        assert_eq!(config.front.addresses.len(), 2);
        assert_eq!(
            config.credentials.password.expose_secret(),
            "synthetic-password"
        );
        assert!(
            config
                .calendar
                .exchange(CtpExchange::Shfe)
                .unwrap()
                .contains_product("RB")
        );
        let trader = config.instrument_query.as_ref().unwrap();
        assert_eq!(trader.front.library, base_dir().join("sdk/trader.so"));
        assert_eq!(
            trader
                .authentication
                .as_ref()
                .unwrap()
                .auth_code
                .expose_secret(),
            "synthetic-authcode"
        );
        let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        // The library does not exist. Factory creation is offline and must not load it.
        let client = CtpDataClientFactory
            .create("CTP", &config, cache, clock)
            .unwrap();
        assert!(!client.is_connected());
    }

    #[test]
    fn execution_toml_json_roundtrip_and_native_factory() {
        let settings: CtpExecutionClientSettings = toml::from_str(EXECUTION).unwrap();
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["exchanges"], serde_json::json!(["SHFE", "DCE"]));
        assert_eq!(json["close_priority"], "today_first");
        let roundtrip: CtpExecutionClientSettings = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&roundtrip).unwrap(), json);
        let config = roundtrip.resolve_with(base_dir(), &fake_env).unwrap();
        assert_eq!(
            config.trader.front.library,
            Path::new("/nonexistent-sdk/trader.so")
        );
        assert_eq!(config.account_id, AccountId::from("CTP-001"));
        assert_eq!(config.investor_id, "private-investor");
        assert_eq!(config.native_account_id, "private-funds");
        assert_eq!(config.exchanges, [CtpExchange::Shfe, CtpExchange::Dce]);
        assert_eq!(config.close_priority, Some(ClosePriority::TodayFirst));
        assert_eq!(
            config.account_refresh_interval,
            Some(Duration::from_secs(30))
        );
        let cache = CacheView::new(Rc::new(RefCell::new(Cache::default())));
        let clock = Rc::new(RefCell::new(VirtualClock::new()));
        let client = CtpExecutionClientFactory
            .create(TraderId::from("TEST-001"), "CTP", &config, cache, clock)
            .unwrap();
        assert!(!client.is_connected());
    }

    #[test]
    fn credential_values_never_in_settings_serialization_or_debug() {
        let settings: CtpExecutionClientSettings = toml::from_str(EXECUTION).unwrap();
        let json = serde_json::to_string(&settings).unwrap();
        let settings_debug = format!("{settings:?}");
        let config = settings.resolve_with(base_dir(), &fake_env).unwrap();
        let config_debug = format!("{config:?} {:?}", config.trader);
        for secret in [
            "synthetic-broker",
            "synthetic-user",
            "synthetic-password",
            "synthetic-app",
            "synthetic-authcode",
        ] {
            assert!(!json.contains(secret));
            assert!(!settings_debug.contains(secret));
            assert!(!config_debug.contains(secret));
        }
        assert!(!settings_debug.contains("private-investor"));
        assert!(!settings_debug.contains("private-funds"));
        assert!(!config_debug.contains("private-investor"));
        assert!(!config_debug.contains("private-funds"));
    }

    #[test]
    fn rejects_missing_empty_or_invalid_credential_references() {
        let settings: CtpExecutionClientSettings = toml::from_str(EXECUTION).unwrap();
        let missing_auth = |name: &str| {
            if name == "TEST_AUTH" {
                None
            } else {
                fake_env(name)
            }
        };
        let err = settings
            .clone()
            .resolve_with(base_dir(), &missing_auth)
            .unwrap_err();
        assert!(err.to_string().contains("TEST_AUTH"));
        assert!(!err.to_string().contains("synthetic-password"));

        let empty_password = |name: &str| {
            if name == "TEST_PASSWORD" {
                Some(String::new())
            } else {
                fake_env(name)
            }
        };
        assert!(
            settings
                .clone()
                .resolve_with(base_dir(), &empty_password)
                .unwrap_err()
                .to_string()
                .contains("TEST_PASSWORD")
        );

        let mut invalid = settings;
        invalid.trader.credentials.password_env = "not=a valid name".to_owned();
        let err = invalid.resolve_with(base_dir(), &fake_env).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Invalid CTP credential environment variable name"
        );
    }

    #[test]
    fn rejects_unknown_fields_invalid_enum_and_missing_calendar() {
        let raw_password = DATA.replace(
            "password_env = \"TEST_PASSWORD\"",
            "password = \"must-not-accept-plaintext\"",
        );
        assert!(toml::from_str::<CtpDataClientSettings>(&raw_password).is_err());
        let unknown_front = DATA.replace(
            "production_mode = false",
            "production_mode = false\nunknown = true",
        );
        assert!(toml::from_str::<CtpDataClientSettings>(&unknown_front).is_err());
        let invalid_exchange = EXECUTION.replace("\"SHFE\"", "\"INVALID\"");
        assert!(toml::from_str::<CtpExecutionClientSettings>(&invalid_exchange).is_err());
        let invalid_close = EXECUTION.replace("today_first", "unknown");
        assert!(toml::from_str::<CtpExecutionClientSettings>(&invalid_close).is_err());

        let mut settings: CtpDataClientSettings = toml::from_str(DATA).unwrap();
        let missing = tempfile::tempdir().unwrap();
        settings.calendar = missing.path().join("nonexistent");
        let err = settings.resolve_with(base_dir(), &fake_env).unwrap_err();
        assert!(err.to_string().contains("Load CTP trading calendar"));
    }

    #[test]
    fn optional_fields_and_enum_contract() {
        let default_credentials: CtpCredentialsSettings = toml::from_str("").unwrap();
        assert_eq!(default_credentials.broker_id_env, "CTP_BROKER_ID");
        assert_eq!(default_credentials.user_id_env, "CTP_USER_ID");
        assert_eq!(default_credentials.password_env, "CTP_PASSWORD");
        let override_credentials: CtpCredentialsSettings =
            toml::from_str("password_env = \"OTHER_PASSWORD\"").unwrap();
        assert_eq!(override_credentials.password_env, "OTHER_PASSWORD");
        assert_eq!(override_credentials.user_id_env, "CTP_USER_ID");
        let default_auth: CtpAuthenticationSettings = toml::from_str("").unwrap();
        assert_eq!(default_auth.app_id_env, "CTP_APP_ID");
        assert_eq!(default_auth.auth_code_env, "CTP_AUTH_CODE");
        let omitted_credentials = DATA.split("[credentials]").next().unwrap();
        let settings: CtpDataClientSettings = toml::from_str(omitted_credentials).unwrap();
        assert_eq!(settings.credentials.password_env, "CTP_PASSWORD");
        assert!(settings.instrument_query.is_none());

        let minimal_data = DATA.split("[instrument_query.front]").next().unwrap();
        let settings: CtpDataClientSettings = toml::from_str(minimal_data).unwrap();
        assert!(settings.instrument_query.is_none());
        let diagnostic = minimal_data.replace(
            "calendar = \"config/calendar\"",
            "calendar = \"config/calendar\"\nmarket_data_mode = \"historical_test\"",
        );
        let settings: CtpDataClientSettings = toml::from_str(&diagnostic).unwrap();
        assert_eq!(settings.market_data_mode, CtpMarketDataMode::HistoricalTest);
        for exchange in [
            CtpExchange::Shfe,
            CtpExchange::Ine,
            CtpExchange::Dce,
            CtpExchange::Czce,
            CtpExchange::Cffex,
            CtpExchange::Gfex,
        ] {
            let value = serde_json::to_value(exchange).unwrap();
            assert_eq!(value, exchange.as_str());
            assert_eq!(
                serde_json::from_value::<CtpExchange>(value).unwrap(),
                exchange
            );
        }
        let minimal_execution: String = EXECUTION
            .lines()
            .take_while(|line| *line != "[trader.authentication]")
            .filter(|line| {
                !line.starts_with("rate_instruments")
                    && !line.starts_with("account_refresh_interval")
                    && !line.starts_with("close_priority")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let settings: CtpExecutionClientSettings = toml::from_str(&minimal_execution).unwrap();
        assert!(settings.trader.authentication.is_none());
        assert!(settings.rate_instruments.is_empty());
        assert!(settings.account_refresh_interval.is_none());
        assert!(settings.close_priority.is_none());
        let default_auth_execution = format!(
            "{}[trader.authentication]\n",
            EXECUTION.split("[trader.authentication]").next().unwrap()
        );
        let settings: CtpExecutionClientSettings = toml::from_str(&default_auth_execution).unwrap();
        let authentication = settings.trader.authentication.unwrap();
        assert_eq!(authentication.app_id_env, "CTP_APP_ID");
        assert_eq!(authentication.auth_code_env, "CTP_AUTH_CODE");
    }
}
