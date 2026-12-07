//! Configuration for the CTP data and execution clients.

use std::{any::Any, fmt, path::PathBuf, sync::Arc, time::Duration};

use nautilus_common::factories::ClientConfig;
use nautilus_live::config::RoutingConfig;
use nautilus_model::{
    identifiers::{AccountId, InstrumentId},
    reports::ExecutionMassStatus,
};
use rust_decimal::Decimal;

use crate::calendar::TradingCalendar;

pub use crate::common::credential::{CtpAuthentication, CtpCredentials};
use crate::common::enums::CtpExchange;

/// Connection parameters for one native CTP front.
#[derive(Debug, Clone)]
pub struct CtpFrontConfig {
    pub library: PathBuf,
    pub address: String,
    pub production_mode: bool,
}

impl CtpFrontConfig {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.address.starts_with("tcp://") && !self.address.as_bytes().contains(&0),
            "Invalid CTP front address"
        );
        Ok(())
    }
}

/// Connection and authentication parameters for a Trader session.
#[derive(Debug, Clone)]
pub struct CtpTraderConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    pub authentication: Option<CtpAuthentication>,
}

/// Source-time contract, independent of SDK family and native production mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CtpMarketDataMode {
    /// A live source must not publish historical snapshots as live data.
    #[default]
    Live,
    /// Explicit diagnostic compatibility mode for historical test fronts.
    /// Not a replay engine: retains source ordering and original timestamps,
    /// never claims live readiness, and does not support live bar deadlines.
    HistoricalTest,
}

/// Sampling convention used only to assign snapshots to intraday Bar windows.
/// Source timestamps, receipt timestamps and cumulative counters are unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CtpBarAttribution {
    /// Existing native SHFE snapshot profile, validated against RB2701 WH6 bars.
    #[default]
    ShfeHalfSecond,
    /// Ordinary half-open intraday allocation, validated for the RB2709
    /// JoinQuant sample. Exact continuous-phase close remains left-owned.
    Plain,
}

/// One CTP market-data client for instruments served by the same MD front.
#[derive(Debug, Clone)]
pub struct CtpDataClientConfig {
    pub front: CtpFrontConfig,
    pub credentials: CtpCredentials,
    /// Trader connection used to fetch instrument definitions when needed.
    /// Required only when configured instruments are missing from the host cache.
    pub instrument_query: Option<CtpTraderConfig>,
    pub instrument_ids: Vec<InstrumentId>,
    pub connect_timeout: Duration,
    pub market_data_mode: CtpMarketDataMode,
    /// Required for bars. Trade ticks use it for verified auction phases when available.
    pub calendar: Option<Arc<TradingCalendar>>,
}

impl ClientConfig for CtpDataClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl CtpDataClientConfig {
    /// Registers standard Nautilus subscriptions for each configured venue.
    #[must_use]
    pub fn routing(&self) -> RoutingConfig {
        let mut venues: Vec<_> = self
            .instrument_ids
            .iter()
            .map(|id| id.venue.to_string())
            .collect();
        venues.sort_unstable();
        venues.dedup();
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
    /// Settlement rows verified for this account. Each row must match a queried trade.
    pub settled_trade_fees: Vec<CtpSettledTradeFee>,
    pub settled_execution_history: Option<CtpSettledExecutionHistory>,
}

/// A verified archive complete up to the opening of the specified trading day.
#[derive(Debug, Clone)]
pub struct CtpSettledExecutionHistory {
    pub for_trading_day: String,
    pub report: ExecutionMassStatus,
}

/// Authoritative per-trade CNY commission from the account's settlement evidence.
#[derive(Debug, Clone)]
pub struct CtpSettledTradeFee {
    pub instrument_id: InstrumentId,
    pub trading_day: String,
    pub trade_id: String,
    pub order_system_id: String,
    pub quantity: u32,
    pub price: Decimal,
    pub commission_cny: Decimal,
}

impl fmt::Debug for CtpExecutionClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CtpExecutionClientConfig")
            .field("exchanges", &self.exchanges)
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

impl CtpExecutionClientConfig {
    /// Explicit Nautilus execution routes for this account.
    #[must_use]
    pub fn routing(&self) -> RoutingConfig {
        let mut venues: Vec<_> = self
            .exchanges
            .iter()
            .map(|exchange| exchange.as_str().to_owned())
            .collect();
        venues.sort_unstable();
        venues.dedup();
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
