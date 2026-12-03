//! Verifies quotes through the standard Rust LiveNode, without order access.

#[cfg(not(any(feature = "ctp-tts", feature = "ctp-simnow")))]
fn main() {
    eprintln!("Run with either --features ctp-tts or --features ctp-simnow");
}

#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    native::run().await
}

#[cfg(any(feature = "ctp-tts", feature = "ctp-simnow"))]
mod native {
    use std::{cell::RefCell, collections::HashSet, env, rc::Rc, time::Duration};

    use anyhow::{Context, Result, ensure};
    use nautilus_common::{
        actor::DataActor, enums::Environment, live::dst::time, messages::system::SocketStateChanged,
    };
    use nautilus_ctp::{
        common::enums::CtpExchange,
        config::{
            CtpAuthentication, CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig,
            CtpFronts,
        },
        factories::{CtpDataClientFactory, CtpExecutionClientFactory},
    };
    use nautilus_live::{
        builder::LiveNodeBuilder,
        config::LiveNodeConfig,
        node::{LiveNodeHandle, NodeRunMode},
    };
    use nautilus_model::{
        data::QuoteTick,
        identifiers::{AccountId, ClientId, InstrumentId},
    };
    use nautilus_trading::{
        nautilus_strategy,
        strategy::{StrategyConfig, StrategyCore},
    };

    #[derive(Debug)]
    struct QuoteConsumer {
        core: StrategyCore,
        handle: LiveNodeHandle,
        instruments: Vec<InstrumentId>,
        client_id: Option<ClientId>,
        account_id: Option<AccountId>,
        received: Rc<RefCell<HashSet<InstrumentId>>>,
        observe: bool,
    }

    impl DataActor for QuoteConsumer {
        fn on_start(&mut self) -> Result<()> {
            if self.observe {
                self.subscribe_socket_state(None, None, None);
            }
            for id in self.instruments.clone() {
                self.subscribe_quotes(id, self.client_id, None);
            }
            Ok(())
        }

        fn on_socket_state(&mut self, event: &SocketStateChanged) -> Result<()> {
            println!("CTP socket {} {:?}", event.endpoint, event.state);
            Ok(())
        }

        fn on_stop(&mut self) -> Result<()> {
            for id in self.instruments.clone() {
                self.unsubscribe_quotes(id, self.client_id, None);
            }
            Ok(())
        }

        fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
            let id = quote.instrument_id;
            ensure!(
                self.instruments.contains(&id),
                "Unexpected quote instrument {id}"
            );
            if !self.observe && self.received.borrow().contains(&id) {
                return Ok(());
            }
            ensure!(
                self.cache().instrument(&id).is_some(),
                "Quote for {id} arrived before definition"
            );
            if let Some(account_id) = &self.account_id {
                ensure!(
                    self.cache().account(account_id).is_some(),
                    "Read-only CTP account bootstrap was not visible in Nautilus"
                );
                println!("CTP account bootstrap visible in Nautilus");
            }
            println!(
                "{} bid={} ask={} event_ns={}",
                id, quote.bid_price, quote.ask_price, quote.ts_event
            );
            let mut received = self.received.borrow_mut();
            received.insert(id);
            if !self.observe && received.len() == self.instruments.len() {
                self.handle.stop();
            }
            Ok(())
        }
    }
    nautilus_strategy!(QuoteConsumer, {});

    fn setting(key: &str) -> Result<String> {
        let value = env::var(key).with_context(|| format!("set {key}"))?;
        ensure!(!value.is_empty(), "{key} must be nonempty");
        Ok(value)
    }

    pub(super) async fn run() -> Result<()> {
        let observe = env::var("CTP_TEST_OBSERVE_SECS")
            .ok()
            .map(|value| {
                value
                    .parse::<u64>()
                    .context("Invalid CTP_TEST_OBSERVE_SECS")
            })
            .transpose()?;
        ensure!(observe != Some(0), "CTP_TEST_OBSERVE_SECS must be positive");
        let id: InstrumentId = setting("CTP_INSTRUMENT")?.parse()?;
        let instruments = match env::var("CTP_PEER_INSTRUMENT") {
            Ok(value) => {
                let peer: InstrumentId = value.parse()?;
                ensure!(
                    id.venue != peer.venue,
                    "CTP peer must use a distinct exchange"
                );
                vec![id, peer]
            }
            Err(env::VarError::NotPresent) => vec![id],
            Err(error) => return Err(error).context("Read CTP_PEER_INSTRUMENT"),
        };
        let authentication = match (
            env::var("CTP_APP_ID").ok().filter(|s| !s.is_empty()),
            env::var("CTP_AUTH_CODE").ok().filter(|s| !s.is_empty()),
        ) {
            (Some(app_id), Some(auth_code)) => Some(CtpAuthentication {
                app_id,
                auth_code: auth_code.into(),
            }),
            (None, None) => None,
            _ => anyhow::bail!("Set both CTP_APP_ID and CTP_AUTH_CODE"),
        };
        let ctp = CtpDataClientConfig {
            fronts: CtpFronts {
                md_library: setting("CTP_MD_LIBRARY")?.into(),
                trader_library: setting("CTP_TRADER_LIBRARY")?.into(),
                md_address: setting("CTP_MD_FRONT")?,
                trader_address: setting("CTP_TRADER_FRONT")?,
                production_mode: setting("CTP_PRODUCTION_MODE")?.parse()?,
            },
            credentials: CtpCredentials {
                broker_id: setting("CTP_BROKER_ID")?,
                user_id: setting("CTP_USER_ID")?,
                password: setting("CTP_PASSWORD")?.into(),
                authentication,
            },
            instrument_id: id,
            connect_timeout: Duration::from_secs(12),
        };
        let mut config = LiveNodeConfig {
            trader_id: "CTP-001".into(),
            environment: Environment::Sandbox,
            delay_post_stop: Duration::ZERO,
            timeout_connection: Duration::from_secs(28),
            ..Default::default()
        };
        config.exec_engine.reconciliation = env::var("CTP_TEST_RECONCILE").as_deref() == Ok("1");
        let account_id = env::var("CTP_TEST_ACCOUNT_ID")
            .ok()
            .map(AccountId::new_checked)
            .transpose()?;
        let mut builder = LiveNodeBuilder::from_config(config)?;
        if let Some(account_id) = account_id {
            builder = builder.add_exec_client(
                None,
                Box::new(CtpExecutionClientFactory),
                Box::new(CtpExecutionClientConfig {
                    fronts: ctp.fronts.clone(),
                    credentials: ctp.credentials.clone(),
                    exchange: CtpExchange::try_from(id.venue)?,
                    account_id,
                    connect_timeout: ctp.connect_timeout,
                }),
            )?;
        }
        let multi_venue = instruments.len() > 1;
        for &instrument_id in &instruments {
            let name = multi_venue.then(|| format!("CTP-{}", instrument_id.venue));
            builder = builder.add_data_client(
                name,
                Box::new(CtpDataClientFactory),
                Box::new(CtpDataClientConfig {
                    instrument_id,
                    ..ctp.clone()
                }),
            )?;
        }
        let mut node = builder.build()?;
        let received = Rc::new(RefCell::new(HashSet::new()));
        let handle = node.handle();
        node.add_strategy(QuoteConsumer {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("QuoteProbe-001".into()),
                ..Default::default()
            }),
            handle: handle.clone(),
            instruments: instruments.clone(),
            client_id: (!multi_venue).then(|| ClientId::from("CTP")),
            account_id,
            received: Rc::clone(&received),
            observe: observe.is_some(),
        })?;
        let mut run = std::pin::pin!(node.run_with_mode(NodeRunMode::Hosted));
        tokio::select! {
            result = &mut run => result?,
            () = time::sleep(Duration::from_secs(observe.unwrap_or(45))) => {
                handle.stop();
                time::timeout(Duration::from_secs(8), &mut run).await.context("CTP node shutdown timed out")??;
            }
        }
        let received = received.borrow();
        for id in instruments {
            ensure!(
                received.contains(&id),
                "No valid quote for {id} reached the strategy"
            );
        }
        Ok(())
    }
}
