//! CTP host example using the public Nautilus DataActor and LiveNode APIs in read-only mode.

#[cfg(not(any(feature = "ctp", feature = "openctp")))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("Select one SDK family with --features ctp or --features openctp")
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    read_only::run().await
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
mod read_only {
    use std::{cell::RefCell, num::NonZeroUsize, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

    use anyhow::{Context, Result, bail, ensure};
    use clap::Parser;
    use jiff::Timestamp;
    use nautilus_common::{
        actor::{DataActor, DataActorConfig, DataActorCore},
        enums::Environment,
        messages::data::DataResponseEnvelope,
        nautilus_actor,
    };
    use nautilus_core::{Params, UUID4, UnixNanos, string::secret::SecretString};
    use nautilus_ctp::{
        calendar::TradingCalendar,
        common::enums::{ctp_venue, split_future_id},
        config::{
            CtpAuthentication, CtpCredentials, CtpDataClientConfig, CtpExecutionClientConfig,
            CtpFrontConfig, CtpMarketDataMode, CtpTraderConfig,
        },
        factories::{CtpDataClientFactory, CtpExecutionClientFactory},
    };
    use nautilus_live::{
        config::LiveExecutionEngineConfig,
        node::{LiveNode, LiveNodeHandle, NodeRunMode},
    };
    use nautilus_model::{
        accounts::Account,
        data::{Bar, BarType},
        identifiers::{AccountId, ClientId, InstrumentId},
        types::Currency,
    };
    use serde::Deserialize;

    const CLIENT: &str = "CTP";

    #[derive(Parser)]
    struct Args {
        /// Path to the private local CTP configuration.
        #[arg(
            long,
            default_value = "config/test-environments/ctp-production.local.toml"
        )]
        config: PathBuf,
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum MdFronts {
        Multiple(Vec<String>),
        Single(String),
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        environment: Environment,
        production_mode: bool,
        md_library: PathBuf,
        trader_library: PathBuf,
        #[serde(alias = "md_front")]
        md_fronts: MdFronts,
        trader_front: String,
        broker_id: String,
        user_id: String,
        password: SecretString,
        app_id: Option<String>,
        auth_code: Option<SecretString>,
        #[serde(default)]
        account_id: String,
        #[serde(default)]
        investor_id: String,
        #[serde(default)]
        native_account_id: String,
        calendar: PathBuf,
        instruments: Vec<InstrumentId>,
        bar_type: BarType,
        history_start_unix_secs: i64,
        history_end_unix_secs: i64,
        expected_history_bars: NonZeroUsize,
        observation_secs: NonZeroUsize,
    }

    #[derive(Debug)]
    struct Observer {
        core: DataActorCore,
        handle: LiveNodeHandle,
        outcome: Rc<RefCell<Option<Result<()>>>>,
        account_id: AccountId,
        subscriptions: Vec<BarType>,
        bar_type: BarType,
        start: Timestamp,
        end: Timestamp,
        expected_history_bars: usize,
        request: Option<UUID4>,
        history_count: usize,
        last_history: Option<UnixNanos>,
        ready: bool,
    }

    nautilus_actor!(Observer);

    impl Observer {
        fn finish(&self, result: Result<()>) {
            self.outcome.borrow_mut().replace(result);
            self.handle.stop();
        }
    }

    impl DataActor for Observer {
        fn on_start(&mut self) -> Result<()> {
            let account = self.cache().account(&self.account_id);
            let account = account.context("Core cache has no reconciled account")?;
            let balance = account
                .balance_total(Some(Currency::CNY()))
                .context("Core cache has no reported CNY balance")?;
            println!("Account {} ready, balance {balance}", self.account_id);

            let client = Some(ClientId::from(CLIENT));
            for bar_type in self.subscriptions.clone() {
                let id = bar_type.instrument_id();
                ensure!(
                    self.cache().instrument(&id).is_some(),
                    "Missing instrument {id}"
                );
                self.subscribe_bars(bar_type, client, None);
                println!("Instrument {id} loaded");
            }
            // Core holds live bars for the requested series until the
            // history completion hook runs.
            let params = Params::new([("update_subscriptions".into(), true.into())].into());
            self.request = Some(self.request_bars(
                self.bar_type,
                Some(self.start),
                Some(self.end),
                None,
                client,
                Some(params),
            )?);
            Ok(())
        }

        fn on_stop(&mut self) -> Result<()> {
            let client = Some(ClientId::from(CLIENT));
            for bar_type in self.subscriptions.clone() {
                self.unsubscribe_bars(bar_type, client, None);
            }
            Ok(())
        }

        fn on_historical_bars(&mut self, bars: &[Bar]) -> Result<()> {
            for bar in bars {
                ensure!(
                    bar.bar_type == self.bar_type,
                    "Unexpected historical bar type"
                );
                ensure!(
                    self.last_history.is_none_or(|last| bar.ts_event > last),
                    "Historical bars must be strictly ordered by window end"
                );
                self.history_count += 1;
                self.last_history = Some(bar.ts_event);
            }
            Ok(())
        }

        fn on_data_response(&mut self, response: &DataResponseEnvelope) -> Result<()> {
            if Some(*response.correlation_id()) == self.request && response.completed() {
                if let Some(reason) = response.failure_reason() {
                    self.finish(Err(anyhow::anyhow!("History request failed: {reason}")));
                } else if self.history_count != self.expected_history_bars {
                    self.finish(Err(anyhow::anyhow!(
                        "Expected {} historical bars, received {}",
                        self.expected_history_bars,
                        self.history_count
                    )));
                } else {
                    self.ready = true;
                    println!("Warmup complete, {} bars", self.history_count);
                }
            }
            Ok(())
        }

        fn on_bar(&mut self, bar: &Bar) -> Result<()> {
            if bar.bar_type == self.bar_type
                && self.ready
                && bar.ts_event > UnixNanos::from(self.end)
                && self.outcome.borrow().is_none()
            {
                println!(
                    "Live bar {} close={} volume={}",
                    bar.bar_type, bar.close, bar.volume
                );
                self.finish(Ok(()));
            }
            Ok(())
        }
    }

    pub(super) async fn run() -> Result<()> {
        let args = Args::parse();
        let config: Config = {
            let source = std::fs::read_to_string(&args.config).with_context(|| {
                format!(
                    "Cannot read local CTP configuration {}",
                    args.config.display()
                )
            })?;
            let source = SecretString::from(source);
            let source = source.expose_secret();
            // TOML's error display can include the source line and its credentials.
            toml::from_str(source).map_err(|error: toml::de::Error| {
                let offset = error.span().map_or(0, |span| span.start.min(source.len()));
                let line = 1 + source.as_bytes()[..offset]
                    .iter()
                    .filter(|&&byte| byte == b'\n')
                    .count();
                anyhow::anyhow!("Invalid read-only LiveNode TOML at line {line}")
            })?
        };
        ensure!(
            matches!(config.environment, Environment::Sandbox | Environment::Live),
            "Set environment to Sandbox or Live"
        );
        ensure!(
            config
                .instruments
                .contains(&config.bar_type.instrument_id()),
            "History instrument must be configured"
        );
        let subscriptions = config
            .instruments
            .iter()
            .map(|id| format!("{id}-1-MINUTE-LAST-EXTERNAL").parse::<BarType>())
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            subscriptions.contains(&config.bar_type),
            "Select a configured one-minute external LAST Bar"
        );

        let mut exchanges = config
            .instruments
            .iter()
            .map(|id| split_future_id(id).map(|(_, exchange)| exchange))
            .collect::<Result<Vec<_>>>()?;
        exchanges.sort_unstable_by_key(|exchange| exchange.as_str());
        exchanges.dedup();

        let front = |library, addresses: Vec<String>| CtpFrontConfig {
            library,
            addresses: addresses
                .into_iter()
                .map(|address| {
                    if address.contains("://") {
                        address
                    } else {
                        format!("tcp://{address}")
                    }
                })
                .collect(),
            production_mode: config.production_mode,
        };
        let credentials = CtpCredentials {
            broker_id: config.broker_id,
            user_id: config.user_id,
            password: config.password,
        };
        ensure!(
            !credentials.user_id.is_empty(),
            "Set user_id in the TOML file"
        );
        ensure!(
            !credentials.password.expose_secret().is_empty(),
            "Set password in the TOML file"
        );
        let authentication = match (config.app_id, config.auth_code) {
            (None, None) => None,
            (Some(app_id), Some(auth_code))
                if !app_id.is_empty() && !auth_code.expose_secret().is_empty() =>
            {
                Some(CtpAuthentication { app_id, auth_code })
            }
            _ => bail!("Set both app_id and auth_code in the TOML file, or omit both"),
        };
        let trader = CtpTraderConfig {
            front: front(config.trader_library, vec![config.trader_front]),
            credentials: credentials.clone(),
            authentication,
        };
        let account_id = if config.account_id.is_empty() {
            AccountId::new_checked(format!("{}-{}", ctp_venue(), credentials.user_id))?
        } else {
            AccountId::new_checked(config.account_id)?
        };
        let use_login_if_empty = |value: String| {
            if value.is_empty() {
                credentials.user_id.clone()
            } else {
                value
            }
        };
        let execution = CtpExecutionClientConfig {
            trader: trader.clone(),
            exchanges,
            account_id,
            investor_id: use_login_if_empty(config.investor_id),
            native_account_id: use_login_if_empty(config.native_account_id),
            connect_timeout: Duration::from_secs(10),
            rate_instruments: Vec::new(),
            account_refresh_interval: None,
        };
        let md_fronts = match config.md_fronts {
            MdFronts::Multiple(addresses) => addresses,
            MdFronts::Single(address) => vec![address],
        };
        let data = CtpDataClientConfig {
            front: front(config.md_library, md_fronts),
            credentials,
            instrument_query: Some(trader),
            instrument_ids: config.instruments.clone(),
            calendar: Arc::new(TradingCalendar::load(&config.calendar)?),
            connect_timeout: Duration::from_secs(5),
            market_data_mode: CtpMarketDataMode::Live,
        };
        let connection_timeout_secs = 60_u64.saturating_add(
            data.connect_timeout
                .as_secs()
                .saturating_mul(u64::try_from(data.front.addresses.len().saturating_sub(1))?),
        );
        let data_routing = data.routing();
        let execution_routing = execution.routing();
        let mut node = LiveNode::builder("CTPDEMO-001".into(), config.environment)?
            .with_delay_post_stop_secs(0)
            .with_timeout_connection_secs(connection_timeout_secs)
            .with_timeout_reconciliation_secs(10)
            .with_exec_engine_config(LiveExecutionEngineConfig {
                reconciliation: true,
                generate_missing_orders: false,
                reconciliation_lookback_mins: None,
                reconciliation_instrument_ids: Some(
                    config.instruments.iter().map(ToString::to_string).collect(),
                ),
                ..Default::default()
            })
            .add_data_client_with_routing(
                Some(CLIENT.into()),
                Box::new(CtpDataClientFactory),
                Box::new(data),
                data_routing,
            )?
            .add_exec_client_with_routing(
                Some(CLIENT.into()),
                Box::new(CtpExecutionClientFactory),
                Box::new(execution),
                execution_routing,
            )?
            .build()?;
        let handle = node.handle();
        let outcome = Rc::new(RefCell::new(None));
        node.add_actor(Observer {
            core: DataActorCore::new(DataActorConfig {
                actor_id: Some("CTP-READ-ONLY-001".into()),
                ..Default::default()
            }),
            handle: handle.clone(),
            outcome: outcome.clone(),
            account_id,
            subscriptions,
            bar_type: config.bar_type,
            start: Timestamp::from_second(config.history_start_unix_secs)?,
            end: Timestamp::from_second(config.history_end_unix_secs)?,
            expected_history_bars: config.expected_history_bars.get(),
            request: None,
            history_count: 0,
            last_history: None,
            ready: false,
        })?;
        let mut run = std::pin::pin!(node.run_with_mode(NodeRunMode::Hosted));
        let deadline = Duration::from_secs(config.observation_secs.get().try_into()?);
        tokio::select! {
            result = &mut run => result?,
            () = tokio::time::sleep(deadline) => {
                handle.stop();
                tokio::time::timeout(Duration::from_secs(15), &mut run).await
                    .context("Read-only node did not stop after the observation deadline")??;
            }
        }
        outcome.borrow_mut().take().context(
            "No live bar reached the observer after account reconciliation and history warmup",
        )??;
        println!("Read-only LiveNode finished");
        Ok(())
    }
}

#[cfg(all(test, any(feature = "ctp", feature = "openctp")))]
#[test]
#[ignore = "seeds the isolated read-only SDK fixture Catalog"]
fn seed_history_catalog() -> anyhow::Result<()> {
    use std::{path::PathBuf, sync::Arc};

    use nautilus_ctp::{
        calendar::TradingCalendar,
        instruments::{CtpInstrument, parse_shfe_future},
        market_data::CtpBar,
        md_store::Recording,
    };
    use nautilus_model::{
        data::Bar,
        types::{Price, Quantity},
    };

    let root = PathBuf::from(std::env::var_os("NAUTILUS_PATH").expect("fixture data directory"));
    let calendar = TradingCalendar::load(&root.join("calendar"))?;
    let mut writer = Recording::start(&root, Arc::new(calendar))?;
    let instrument = parse_shfe_future(
        CtpInstrument {
            instrument_id: "rb2701",
            exchange_id: "SHFE",
            product_id: "rb",
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260116",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: "1".parse()?,
        },
        0.into(),
        0.into(),
    )?;
    let kind = format!("{}-1-MINUTE-LAST-EXTERNAL", instrument.id).parse()?;
    writer.instruments(vec![instrument.into()])?;
    let price = Price::from("3000");
    for key in ["CTP_FIXTURE_HISTORY_START", "CTP_FIXTURE_HISTORY_END"] {
        let at = (std::env::var(key)?.parse::<u64>()? * 1_000_000_000).into();
        writer.bar(CtpBar::new(
            Bar::new(kind, price, price, price, price, Quantity::from(1), at, at),
            Quantity::from(1000),
        )?)?;
    }
    writer.finish(true)
}
