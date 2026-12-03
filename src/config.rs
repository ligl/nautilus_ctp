//! Configuration for the CTP data and execution clients.

use std::{any::Any, path::PathBuf, time::Duration};

use nautilus_common::factories::ClientConfig;
use nautilus_model::identifiers::{AccountId, InstrumentId};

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
}

impl ClientConfig for CtpExecutionClientConfig {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
