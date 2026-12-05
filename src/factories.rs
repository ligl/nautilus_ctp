//! Nautilus client registration for CTP.

use std::{cell::RefCell, rc::Rc};

use anyhow::{Context, Result};
use nautilus_common::{
    cache::CacheView,
    clients::{DataClient, ExecutionClient},
    clock::Clock,
    factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
};
use nautilus_model::identifiers::{ClientId, TraderId};

use crate::{
    config::{CtpDataClientConfig, CtpExecutionClientConfig, CtpMultiDataClientConfig},
    data::CtpDataClient,
    execution::CtpExecutionClient,
};

/// Constructs the configured read-only CTP data client.
#[derive(Debug, Default)]
pub struct CtpDataClientFactory;

impl DataClientFactory for CtpDataClientFactory {
    fn create(
        &self,
        name: &str,
        config: &dyn ClientConfig,
        _: CacheView,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        let client_id = ClientId::new_checked(name)?;
        if let Some(config) = config.as_any().downcast_ref::<CtpDataClientConfig>() {
            return Ok(Box::new(CtpDataClient::new(
                client_id,
                config.clone(),
                clock,
            )?));
        }
        let config = config
            .as_any()
            .downcast_ref::<CtpMultiDataClientConfig>()
            .context("expected CtpDataClientConfig or CtpMultiDataClientConfig")?;
        Ok(Box::new(CtpDataClient::new_multi(
            client_id,
            config.clone(),
            clock,
        )?))
    }

    fn name(&self) -> &str {
        "CTP"
    }

    fn config_type(&self) -> &str {
        "CtpDataClientConfig"
    }
}

/// Constructs the read-only CTP execution bootstrap.
#[derive(Debug, Default)]
pub struct CtpExecutionClientFactory;

impl ExecutionClientFactory for CtpExecutionClientFactory {
    fn create(
        &self,
        trader_id: TraderId,
        name: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        _: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn ExecutionClient>> {
        let config = config
            .as_any()
            .downcast_ref::<CtpExecutionClientConfig>()
            .context("expected CtpExecutionClientConfig")?;
        Ok(Box::new(CtpExecutionClient::new(
            trader_id,
            ClientId::new_checked(name)?,
            cache,
            config.clone(),
        )?))
    }

    fn name(&self) -> &str {
        "CTP"
    }

    fn config_type(&self) -> &str {
        "CtpExecutionClientConfig"
    }
}
