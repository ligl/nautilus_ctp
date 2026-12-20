//! Nautilus client registration for CTP.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use anyhow::{Context, Result};
use nautilus_common::{
    cache::CacheView,
    clients::{DataClient, ExecutionClient},
    clock::Clock,
    factories::{ClientConfig, DataClientFactory, ExecutionClientFactory},
};
use nautilus_model::identifiers::{ClientId, TraderId};

use crate::{
    config::{CtpDataClientConfig, CtpExecutionClientConfig},
    data::CtpDataClient,
    execution::CtpExecutionClient,
    history_source::BarHistorySource,
};

/// Constructs the configured read-only CTP data client.
#[derive(Debug, Default)]
pub struct CtpDataClientFactory;

impl CtpDataClientFactory {
    /// Attaches the host's standard Bar history source to the existing CTP route.
    pub fn with_history_source(source: Arc<dyn BarHistorySource>) -> impl DataClientFactory {
        HistoryFactory(source)
    }
}

impl DataClientFactory for CtpDataClientFactory {
    fn create(
        &self,
        name: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        Ok(Box::new(data_client(name, config, cache, clock)?))
    }

    fn name(&self) -> &str {
        "CTP"
    }

    fn config_type(&self) -> &str {
        "CtpDataClientConfig"
    }
}

struct HistoryFactory(Arc<dyn BarHistorySource>);

impl std::fmt::Debug for HistoryFactory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CtpDataClientFactory")
            .finish_non_exhaustive()
    }
}

impl DataClientFactory for HistoryFactory {
    fn create(
        &self,
        name: &str,
        config: &dyn ClientConfig,
        cache: CacheView,
        clock: Rc<RefCell<dyn Clock>>,
    ) -> Result<Box<dyn DataClient>> {
        let client = data_client(name, config, cache, clock)?.with_history_source(self.0.clone());
        Ok(Box::new(client))
    }

    fn name(&self) -> &str {
        CtpDataClientFactory.name()
    }

    fn config_type(&self) -> &str {
        CtpDataClientFactory.config_type()
    }
}

fn data_client(
    name: &str,
    config: &dyn ClientConfig,
    cache: CacheView,
    clock: Rc<RefCell<dyn Clock>>,
) -> Result<CtpDataClient> {
    let client_id = ClientId::new_checked(name)?;
    let config = config
        .as_any()
        .downcast_ref::<CtpDataClientConfig>()
        .context("expected CtpDataClientConfig")?;
    CtpDataClient::new(client_id, cache, config.clone(), clock)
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

    fn requires_order_retention_on_command_timeout(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_factory_requires_unresolved_order_retention() {
        assert!(CtpExecutionClientFactory.requires_order_retention_on_command_timeout());
    }
}
