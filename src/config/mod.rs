//! Configuration for the CTP data and execution clients.

mod settings;

pub use settings::{
    CtpAuthenticationSettings, CtpCredentialsSettings, CtpDataClientSettings,
    CtpExecutionClientSettings, CtpTraderSettings,
};

use std::{any::Any, fmt, path::PathBuf, sync::Arc, time::Duration};

use nautilus_common::factories::ClientConfig;
use nautilus_live::config::RoutingConfig;
use nautilus_model::{
    data::BarType,
    identifiers::{AccountId, InstrumentId},
};
use serde::{Deserialize, Serialize};

use crate::{calendar::TradingCalendar, close::ClosePriority};

pub use crate::common::credential::{CtpAuthentication, CtpCredentials};
use crate::common::enums::CtpExchange;

/// Ordered endpoints of one logical CTP service. MD supports failover; TD currently requires one endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CtpFrontConfig {
    pub library: PathBuf,
    pub addresses: Vec<String>,
    /// Passed to the native SDK constructor; not a trading permission or an environment identity.
    /// Public execution remains read-only regardless of this value.
    pub production_mode: bool,
}

impl CtpFrontConfig {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.addresses.is_empty(), "CTP front addresses are empty");
        let mut unique = std::collections::HashSet::new();
        for address in &self.addresses {
            let valid = address.strip_prefix("tcp://")
                .and_then(|endpoint| endpoint.rsplit_once(':'))
                .is_some_and(|(host, port)| {
                    let host_valid = if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                        ip.parse::<std::net::Ipv6Addr>().is_ok()
                    } else {
                        !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                    };
                    host_valid && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                        && port.parse::<u16>().is_ok_and(|p| p != 0)
                });
            anyhow::ensure!(valid, "Invalid CTP front address");
            anyhow::ensure!(unique.insert(address), "Duplicate CTP front address");
        }
        Ok(())
    }

    pub(crate) fn single_address(&self) -> anyhow::Result<&str> {
        self.validate()?;
        anyhow::ensure!(self.addresses.len() == 1, "CTP Trader requires exactly one front address");
        Ok(&self.addresses[0])
    }
}

/// Connection and authentication parameters for a Trader session.
#[derive(Debug, Clone)]
pub struct CtpTraderConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    pub authentication: Option<CtpAuthentication>,
}

/// Native source clock contract, independent of the SDK production mode.
/// Both modes use the same ordered snapshot projections and original timestamps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CtpMarketDataMode {
    /// Native source intended for realtime use; permits live Bar subscriptions.
    #[default]
    Live,
    /// Explicit diagnostic mode for historical test fronts. Does not support
    /// wall-clock-driven live Bar deadlines and is not a historical replay engine.
    HistoricalTest,
}

/// One CTP market-data client for instruments served by the same logical MD service.
#[derive(Debug, Clone)]
pub struct CtpDataClientConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    /// Optional query configuration for CtpInstrumentProvider.
    /// Required only when configured instruments are missing from the host cache.
    pub instrument_query: Option<CtpTraderConfig>,
    pub instrument_ids: Vec<InstrumentId>,
    /// Per-candidate bootstrap timeout; an initial sweep can take longer.
    pub connect_timeout: Duration,
    pub market_data_mode: CtpMarketDataMode,
    /// Mandatory exchange/product trading rules for the configured market data.
    pub calendar: Arc<TradingCalendar>,
}

impl ClientConfig for CtpDataClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CtpDataClientConfig {
    /// Validates the series selection before a host submits Live subscriptions.
    pub fn validate_live_bar(&self, bar_type: BarType) -> anyhow::Result<()> {
        let instrument = bar_type.instrument_id();
        anyhow::ensure!(
            self.instrument_ids.contains(&instrument),
            "CTP instrument {instrument} is not configured"
        );
        anyhow::ensure!(
            self.market_data_mode == CtpMarketDataMode::Live,
            "CTP Bar subscriptions require live market data"
        );
        crate::data::validate_bar_type(bar_type)
    }

    /// Registers standard Nautilus subscriptions for the CTP gateway venue.
    #[must_use]
    pub fn routing(&self) -> RoutingConfig {
        let venues = vec!["CTP".to_owned()];
        RoutingConfig {
            venues: Some(venues),
            ..Default::default()
        }
    }
}

/// Configuration of the read-only CTP execution bootstrap.
#[derive(Clone)]
pub struct CtpExecutionClientConfig {
    pub trader: CtpTraderConfig,
    /// Explicit command routes; never a filter for native account reconciliation.
    pub exchanges: Vec<CtpExchange>,
    pub account_id: AccountId,
    /// Native investor identity used for order, trade and position queries.
    pub investor_id: String,
    /// Native CNY funds account identity, distinct from the login UserID.
    pub native_account_id: String,
    pub connect_timeout: Duration,
    /// Prefetch exact commission rates for these contracts at bootstrap.
    /// Broker parameters and margin-rate diagnostics use the standalone capture tool.
    /// For new speculative futures fills
    /// executed after observation in this session, report the raw estimated
    /// commission for Open, CloseToday or CloseYesterday. Generic Close
    /// requires the same unrounded fee per lot at the fill price under both
    /// close tiers. Never reprice booked fills.
    /// Empty disables prefetch; a completed empty response leaves the rate unknown.
    /// Missing or inapplicable opening rates deny submission locally, never
    /// trigger a native query during order admission.
    /// These observations are not a declaration of trading readiness.
    pub rate_instruments: Vec<InstrumentId>,
    /// Optional automatic account refresh interval. Some coalesces activity
    /// into periodic refreshes; None retains activity-driven refresh only.
    /// Explicit QueryAccount remains independent. Runs on the existing native
    /// query owner, subject to pacing and command priority; not a freshness guarantee.
    pub account_refresh_interval: Option<Duration>,
    /// Account/client policy for untagged dated reduce-only orders (SHFE/INE).
    /// None keeps unique-bucket-only admission; an explicit native offset
    /// always takes precedence. A plan requiring multiple Core orders is
    /// denied, not silently reduced, reprioritized or split by the adapter.
    pub close_priority: Option<ClosePriority>,
}

impl fmt::Debug for CtpExecutionClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpExecutionClientConfig")
            .field("exchanges", &self.exchanges)
            .field("rate_instruments", &self.rate_instruments)
            .field("connect_timeout", &self.connect_timeout)
            .field("account_refresh_interval", &self.account_refresh_interval)
            .field("close_priority", &self.close_priority)
            .finish_non_exhaustive()
    }
}

impl CtpExecutionClientConfig {
    /// Explicit Nautilus execution routes for this account.
    #[must_use]
    pub fn routing(&self) -> RoutingConfig {
        let venues = vec!["CTP".to_owned()];
        RoutingConfig {
            venues: Some(venues),
            ..Default::default()
        }
    }
}

impl ClientConfig for CtpExecutionClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_addresses_are_ordered_nonempty_valid_and_unique() {
        let mut front = CtpFrontConfig {
            library: "unused".into(),
            addresses: vec!["tcp://127.0.0.1:1".into(), "tcp://md.example.com:65535".into()],
            production_mode: false,
        };
        assert!(front.validate().is_ok());
        assert!(front.single_address().is_err());
        front.addresses.pop();
        assert_eq!(front.single_address().unwrap(), "tcp://127.0.0.1:1");
        front.addresses.push(front.addresses[0].clone());
        assert!(front.validate().is_err());
        for invalid in ["", "tcp://", "tcp://:1", "tcp://host:0", "tcp://host:65536",
            "tcp://host:1/path", "tcp://host:1\0", " tcp://host:1", "udp://host:1"] {
            front.addresses = vec![invalid.into()];
            assert!(front.validate().is_err(), "{invalid:?}");
        }
        front.addresses.clear();
        assert!(front.validate().is_err());
    }
}
