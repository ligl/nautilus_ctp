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
        calendar::Environment as CalendarEnvironment,
        common::enums::CtpExchange,
        config::{
            CtpAuthentication, CtpCalendarConfig, CtpCredentials, CtpDataClientConfig,
            CtpExecutionClientConfig, CtpFronts, CtpSettledExecutionHistory, CtpSettledTradeFee,
        },
        factories::{CtpDataClientFactory, CtpExecutionClientFactory},
    };
    use nautilus_live::{
        builder::LiveNodeBuilder,
        config::LiveNodeConfig,
        node::{LiveNodeHandle, NodeRunMode},
    };
    use nautilus_model::{
        data::{Bar, BarType, QuoteTick},
        enums::BarAggregation,
        identifiers::{AccountId, ClientId, InstrumentId},
        reports::ExecutionMassStatus,
    };
    use nautilus_trading::{
        nautilus_strategy,
        strategy::{StrategyConfig, StrategyCore},
    };
    use rust_decimal::Decimal;
    use serde_json::Value;

    #[derive(Debug)]
    struct QuoteConsumer {
        core: StrategyCore,
        handle: LiveNodeHandle,
        routes: Vec<(InstrumentId, Option<ClientId>)>,
        account_id: Option<AccountId>,
        received: Rc<RefCell<HashSet<InstrumentId>>>,
        observe: bool,
        expected_recovered_position: Option<Decimal>,
        bar_subscriptions: Vec<(BarType, Option<ClientId>)>,
        bar_received: Rc<RefCell<HashSet<BarType>>>,
    }

    impl DataActor for QuoteConsumer {
        fn on_start(&mut self) -> Result<()> {
            if self.observe {
                self.subscribe_socket_state(None, None, None);
            }
            for (id, client_id) in self.routes.clone() {
                self.subscribe_quotes(id, client_id, None);
            }
            for (bar_type, client_id) in self.bar_subscriptions.clone() {
                self.subscribe_bars(bar_type, client_id, None);
            }
            Ok(())
        }

        fn on_socket_state(&mut self, event: &SocketStateChanged) -> Result<()> {
            println!("CTP socket {} {:?}", event.endpoint, event.state);
            Ok(())
        }

        fn on_stop(&mut self) -> Result<()> {
            for (bar_type, client_id) in self.bar_subscriptions.clone() {
                self.unsubscribe_bars(bar_type, client_id, None);
            }
            for (id, client_id) in self.routes.clone() {
                self.unsubscribe_quotes(id, client_id, None);
            }
            Ok(())
        }

        fn on_bar(&mut self, bar: &Bar) -> Result<()> {
            ensure!(
                self.bar_subscriptions
                    .iter()
                    .any(|(bar_type, _)| *bar_type == bar.bar_type),
                "Received an unexpected CTP bar"
            );
            println!(
                "CTP bar {} event_ns={} open={} high={} low={} close={} volume={}",
                bar.bar_type,
                bar.ts_event.as_u64(),
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.volume
            );
            let mut received = self.bar_received.borrow_mut();
            received.insert(bar.bar_type);
            if !self.observe
                && self.received.borrow().len() == self.routes.len()
                && received.len() == self.bar_subscriptions.len()
            {
                self.handle.stop();
            }
            Ok(())
        }

        fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
            let id = quote.instrument_id;
            ensure!(
                self.routes.iter().any(|(instrument, _)| *instrument == id),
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
            if let Some(expected) = self.expected_recovered_position {
                let cache = self.cache();
                let positions =
                    cache.positions_open(None, Some(&id), None, self.account_id.as_ref(), None);
                ensure!(positions.len() == 1, "Expected one recovered position");
                let position = &positions[0];
                ensure!(
                    position.signed_decimal_qty() == expected && position.trade_ids.len() == 1,
                    "Recovered positions or trades differ from the expected fixture"
                );
                let commission: Decimal = position
                    .commissions
                    .values()
                    .map(|value| value.as_decimal())
                    .sum();
                let orders = cache.orders(None, Some(&id), None, self.account_id.as_ref(), None);
                ensure!(orders.len() == 1, "Expected one recovered external order");
                println!(
                    "CTP restored {} lot(s), 1 trade, 1 external order, commission={commission}",
                    position.quantity
                );
            }
            println!(
                "{} bid={} ask={} event_ns={}",
                id, quote.bid_price, quote.ask_price, quote.ts_event
            );
            let mut received = self.received.borrow_mut();
            received.insert(id);
            if !self.observe
                && received.len() == self.routes.len()
                && self.bar_received.borrow().len() == self.bar_subscriptions.len()
            {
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

    fn read_settled_fees() -> Result<Vec<CtpSettledTradeFee>> {
        let Some(file) = env::var_os("CTP_TEST_SETTLED_FEES") else {
            return Ok(Vec::new());
        };
        let rows: Vec<Value> = serde_json::from_slice(&std::fs::read(file)?)?;
        rows.iter()
            .map(|row| {
                let get = |key| {
                    row.get(key)
                        .and_then(Value::as_str)
                        .with_context(|| format!("Missing settlement field {key}"))
                };
                Ok(CtpSettledTradeFee {
                    instrument_id: get("instrument_id")?.parse()?,
                    trading_day: get("trading_day")?.into(),
                    trade_id: get("trade_id")?.into(),
                    order_system_id: get("order_system_id")?.into(),
                    quantity: get("quantity")?.parse()?,
                    price: get("price")?.parse()?,
                    commission_cny: get("commission_cny")?.parse()?,
                })
            })
            .collect()
    }

    fn read_settled_history() -> Result<Option<CtpSettledExecutionHistory>> {
        env::var_os("CTP_TEST_SETTLED_HISTORY")
            .map(|file| {
                let evidence: Value = serde_json::from_slice(&std::fs::read(file)?)?;
                let day = evidence
                    .get("for_trading_day")
                    .and_then(Value::as_str)
                    .context("Missing CTP history trading day")?;
                let report: ExecutionMassStatus = serde_json::from_value(
                    evidence
                        .get("report")
                        .cloned()
                        .context("Missing settled CTP execution report")?,
                )?;
                Ok(CtpSettledExecutionHistory {
                    for_trading_day: day.into(),
                    report,
                })
            })
            .transpose()
    }

    pub(super) async fn run() -> Result<()> {
        let test_bar = env::var("CTP_TEST_BAR").unwrap_or_default();
        let expected_recovered_position = env::var("CTP_TEST_EXPECT_RECOVERED_POSITION")
            .ok()
            .map(|value| value.parse::<Decimal>())
            .transpose()?;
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
        let mut instruments = match env::var("CTP_PEER_INSTRUMENT") {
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
        let named_routes = match env::var("CTP_EXTRA_INSTRUMENTS") {
            Ok(value) => {
                for entry in value.split(',') {
                    let extra: InstrumentId = entry.trim().parse()?;
                    ensure!(
                        extra.venue == id.venue && !instruments.contains(&extra),
                        "Extra CTP instruments must be unique and use the primary exchange"
                    );
                    instruments.push(extra);
                }
                true
            }
            Err(env::VarError::NotPresent) => false,
            Err(error) => return Err(error).context("Read CTP_EXTRA_INSTRUMENTS"),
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
        let calendar = if let Some(directory) = env::var_os("CTP_CALENDAR_DIR") {
            let environment = match setting("CTP_CALENDAR_ENVIRONMENT")?.as_str() {
                "production" => CalendarEnvironment::Production,
                "simulation" => CalendarEnvironment::Simulation,
                _ => anyhow::bail!("CTP_CALENDAR_ENVIRONMENT must be production or simulation"),
            };
            Some(CtpCalendarConfig {
                directory: directory.into(),
                environment,
            })
        } else {
            None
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
            calendar,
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
        if expected_recovered_position.is_some() {
            config.exec_engine.generate_missing_orders = false;
        }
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
                    settled_trade_fees: read_settled_fees()?,
                    settled_execution_history: read_settled_history()?,
                }),
            )?;
        }
        let mut routes = Vec::with_capacity(instruments.len());
        for &instrument_id in &instruments {
            let (name, route) = if named_routes {
                let name = format!("CTP-{instrument_id}");
                let route = ClientId::new_checked(&name)?;
                (Some(name), Some(route))
            } else if instruments.len() > 1 {
                (Some(format!("CTP-{}", instrument_id.venue)), None)
            } else {
                (None, Some(ClientId::from("CTP")))
            };
            builder = builder.add_data_client(
                name,
                Box::new(CtpDataClientFactory),
                Box::new(CtpDataClientConfig {
                    instrument_id,
                    ..ctp.clone()
                }),
            )?;
            routes.push((instrument_id, route));
        }
        let mut node = builder.build()?;
        let mut bar_subscriptions: Vec<(BarType, Option<ClientId>)> = Vec::new();
        if test_bar == "all" || test_bar == "1" {
            let requested = env::var("CTP_TEST_BAR_PERIODS").unwrap_or_else(|_| "1-MINUTE".into());
            for (instrument_id, route) in &routes {
                if test_bar == "all" || *instrument_id == id {
                    for period in requested.split(',').map(str::trim) {
                        let bar_type: BarType =
                            format!("{instrument_id}-{period}-LAST-EXTERNAL").parse()?;
                        ensure!(
                            matches!(
                                bar_type.spec().aggregation,
                                BarAggregation::Minute | BarAggregation::Hour
                            ),
                            "CTP_TEST_BAR_PERIODS requires MINUTE or HOUR periods"
                        );
                        ensure!(
                            !bar_subscriptions
                                .iter()
                                .any(|(subscribed, _)| *subscribed == bar_type),
                            "Duplicate CTP bar subscription {bar_type}"
                        );
                        bar_subscriptions.push((bar_type, *route));
                    }
                }
            }
        }
        let expected_bars = bar_subscriptions.len();
        let default_observation = bar_subscriptions
            .iter()
            .map(|(bar, _)| bar.spec().timedelta().as_secs() as u64)
            .max()
            .map_or(45, |seconds| (2 * seconds + 10).max(180));
        let bar_received = Rc::new(RefCell::new(HashSet::new()));
        let received = Rc::new(RefCell::new(HashSet::new()));
        let handle = node.handle();
        node.add_strategy(QuoteConsumer {
            core: StrategyCore::new(StrategyConfig {
                strategy_id: Some("QuoteProbe-001".into()),
                ..Default::default()
            }),
            handle: handle.clone(),
            routes,
            account_id,
            received: Rc::clone(&received),
            observe: observe.is_some(),
            expected_recovered_position,
            bar_subscriptions,
            bar_received: Rc::clone(&bar_received),
        })?;
        let mut run = std::pin::pin!(node.run_with_mode(NodeRunMode::Hosted));
        tokio::select! {
            result = &mut run => result?,
            () = time::sleep(Duration::from_secs(observe.unwrap_or(default_observation))) => {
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
        ensure!(
            bar_received.borrow().len() == expected_bars,
            "Expected {expected_bars} CTP minute bar series, received {:?}",
            bar_received.borrow()
        );
        Ok(())
    }
}
