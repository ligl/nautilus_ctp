//! Configuration for the CTP data and execution clients.

use std::{any::Any, path::PathBuf, time::Duration};

use nautilus_common::factories::ClientConfig;
use nautilus_model::{
    identifiers::{AccountId, InstrumentId},
    reports::ExecutionMassStatus,
};
use rust_decimal::Decimal;

pub use crate::common::credential::{CtpAuthentication, CtpCredentials};
use crate::common::enums::CtpExchange;

/// Front addresses and libraries for one CTP environment.
#[derive(Debug, Clone)]
pub struct CtpFronts {
    pub md_library: PathBuf,
    pub trader_library: PathBuf,
    pub md_address: String,
    pub trader_address: String,
    pub production_mode: bool,
}

/// Configuration of a single-contract CTP data client.
#[derive(Debug, Clone)]
pub struct CtpDataClientConfig {
    pub fronts: CtpFronts,
    pub credentials: CtpCredentials,
    pub instrument_id: InstrumentId,
    pub connect_timeout: Duration,
    /// Required for bar subscriptions. Quote subscriptions can run without a calendar.
    pub calendar: Option<CtpCalendarConfig>,
}

/// Selects a calendar independently of the CTP SDK's production-mode flag.
#[derive(Debug, Clone)]
pub struct CtpCalendarConfig {
    pub directory: PathBuf,
    pub environment: crate::calendar::Environment,
}

impl ClientConfig for CtpDataClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Configuration of the read-only CTP execution bootstrap.
#[derive(Debug, Clone)]
pub struct CtpExecutionClientConfig {
    pub fronts: CtpFronts,
    pub credentials: CtpCredentials,
    /// Nautilus execution route for this account binding.
    pub exchange: CtpExchange,
    pub account_id: AccountId,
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

impl ClientConfig for CtpExecutionClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
