//! Standalone read-only LiveNode host.

use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use nautilus_common::{
    actor::{DataActor, DataActorConfig, DataActorCore},
    cache::CacheConfig,
    enums::Environment,
    messages::system::{SocketState, SocketStateChanged},
    msgbus::{self, MessagingSwitchboard, ShareableMessageHandler},
    nautilus_actor,
};
use nautilus_core::{UnixNanos, string::secret::SecretString};
use nautilus_ctp::{
    calendar::TradingCalendar,
    config::{
        CtpAuthentication, CtpCredentials, CtpDataClientConfig, CtpFrontConfig, CtpMarketDataMode,
        CtpTraderConfig,
    },
    factories::CtpDataClientFactory,
    market_data::CtpTick,
};
use nautilus_live::{
    config::LiveExecutionEngineConfig,
    node::{LiveNode, LiveNodeHandle},
};
use nautilus_model::{
    data::{Bar, BarType, CustomData},
    identifiers::{ClientId, InstrumentId},
    instruments::InstrumentAny,
};
use serde::Deserialize;

use crate::{Recording, validate_bar_type};

const CLIENT: &str = "CTP";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    environment: Environment,
    production_mode: bool,
    md_library: PathBuf,
    md_fronts: Vec<String>,
    trader_library: PathBuf,
    trader_front: String,
    broker_id: String,
    user_id: String,
    password: SecretString,
    app_id: Option<String>,
    auth_code: Option<SecretString>,
    calendar: PathBuf,
    store: PathBuf,
    instruments: Vec<InstrumentId>,
    #[serde(default)]
    minute_bars: Vec<InstrumentId>,
    #[serde(default)]
    bars: Vec<BarType>,
    queue_capacity: Option<NonZeroUsize>,
}

/// Runs one independent MD session with a background Catalog writer.
pub async fn run(config_path: &Path) -> Result<()> {
    let config: Config = toml::from_str(&fs::read_to_string(config_path)?)
        // TOML diagnostics can include a line of private configuration.
        .map_err(|error| anyhow::anyhow!("Invalid recording configuration: {}", error.message()))?;
    let client_id = ClientId::from(CLIENT);
    let calendar = Arc::new(TradingCalendar::load(&config.calendar)?);
    let (data, bars) = data_config(&config, calendar.clone())?;
    let timeout = 60 + 5 * u64::try_from(data.front.addresses.len())?;
    let routing = data.routing();
    let mut node = LiveNode::builder("CTP-STORE-001".into(), config.environment)?
        .with_timeout_connection_secs(timeout)
        .with_delay_post_stop_secs(0)
        .with_cache_config(CacheConfig {
            bar_capacity: 1,
            data_capacity: 1,
            ..Default::default()
        })
        .with_exec_engine_config(LiveExecutionEngineConfig {
            reconciliation: false,
            ..Default::default()
        })
        .add_data_client_with_routing(
            Some(CLIENT.into()),
            Box::new(CtpDataClientFactory),
            Box::new(data),
            routing,
        )?
        .build()?;

    let (sender, receiver) =
        mpsc::sync_channel(config.queue_capacity.map_or(8192, NonZeroUsize::get));
    let ingress = Ingress {
        sender,
        handle: node.handle(),
        failure: Rc::new(RefCell::new(None)),
    };
    node.add_actor(RecorderActor {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some("CTP-MD-STORE".into()),
            ..Default::default()
        }),
        ingress: ingress.clone(),
        client_id,
        instruments: config.instruments,
        bars,
    })?;

    let (ready, started) = mpsc::sync_channel(0);
    let handle = node.handle();
    let worker = thread::Builder::new()
        .name("ctp-md-store-writer".into())
        .spawn(move || {
            let result = (|| {
                let recording = Recording::start(&config.store, calendar)?;
                ready
                    .send(())
                    .context("Recording host stopped during startup")?;
                write_events(recording, receiver)
            })();
            if result.is_err() {
                handle.stop();
            }
            result
        })?;
    if started.recv().is_err() {
        return join_worker(worker);
    }

    let pattern =
        MessagingSwitchboard::socket_state_changed_pattern(Some(client_id), Some("ctp-md"));
    let handler = ShareableMessageHandler::from_typed({
        let ingress = ingress.clone();
        move |event: &SocketStateChanged| {
            let _ = ingress.send(Input::Socket(
                event.ts_event,
                event.state == SocketState::Connected,
            ));
        }
    });
    msgbus::subscribe_any(pattern, handler.clone(), None);
    let node_result = node.run().await;
    msgbus::unsubscribe_any(pattern, &handler);
    let failure = ingress.failure.borrow_mut().take();
    let clean = node_result.is_ok() && failure.is_none();
    // The actor has stopped. Wait for the writer on shutdown only.
    let _ = ingress.sender.send(Input::Finish(clean));
    join_worker(worker)?;
    node_result?;
    failure.map_or(Ok(()), |error| Err(anyhow::anyhow!(error)))
}

fn join_worker(worker: thread::JoinHandle<Result<()>>) -> Result<()> {
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("CTP recording writer panicked"))?
}

fn data_config(
    config: &Config,
    calendar: Arc<TradingCalendar>,
) -> Result<(CtpDataClientConfig, Vec<BarType>)> {
    ensure!(
        !config.broker_id.is_empty()
            && !config.user_id.is_empty()
            && !config.password.expose_secret().is_empty(),
        "Set broker_id, user_id and password in the private recording configuration"
    );
    let front = |library: PathBuf, addresses: Vec<String>| CtpFrontConfig {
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
        broker_id: config.broker_id.clone(),
        user_id: config.user_id.clone(),
        password: config.password.clone(),
    };
    let authentication = match (&config.app_id, &config.auth_code) {
        (None, None) => None,
        (Some(app_id), Some(auth_code))
            if !app_id.is_empty() && !auth_code.expose_secret().is_empty() =>
        {
            Some(CtpAuthentication {
                app_id: app_id.clone(),
                auth_code: auth_code.clone(),
            })
        }
        _ => anyhow::bail!("Set app_id and auth_code together, or omit both"),
    };
    let data = CtpDataClientConfig {
        front: front(config.md_library.clone(), config.md_fronts.clone()),
        instrument_query: Some(CtpTraderConfig {
            front: front(
                config.trader_library.clone(),
                vec![config.trader_front.clone()],
            ),
            credentials: credentials.clone(),
            authentication,
        }),
        credentials,
        instrument_ids: config.instruments.clone(),
        bar_history: None,
        connect_timeout: Duration::from_secs(5),
        market_data_mode: CtpMarketDataMode::Live,
        calendar,
    };
    let mut bars = BTreeSet::new();
    let minute_bars = config
        .minute_bars
        .iter()
        .map(|instrument| format!("{instrument}-1-MINUTE-LAST-EXTERNAL").parse::<BarType>());
    for kind in minute_bars.chain(config.bars.iter().copied().map(Ok)) {
        let kind = kind?;
        validate_bar_type(kind)?;
        data.validate_live_bar(kind)?;
        ensure!(bars.insert(kind), "Duplicate Bar series {kind}");
    }
    Ok((data, bars.into_iter().collect()))
}

enum Input {
    Definitions(Vec<InstrumentAny>),
    Snapshot(CustomData),
    Bar(Bar),
    Socket(UnixNanos, bool),
    Finish(bool),
}

#[derive(Clone, Debug)]
struct Ingress {
    sender: SyncSender<Input>,
    handle: LiveNodeHandle,
    failure: Rc<RefCell<Option<String>>>,
}

impl Ingress {
    fn fail(&self, message: String) {
        self.failure.borrow_mut().get_or_insert(message);
        self.handle.stop();
    }

    fn send(&self, input: Input) -> Result<()> {
        if let Err(error) = self.sender.try_send(input) {
            let message = format!("CTP recording stopped: {error}");
            self.fail(message.clone());
            anyhow::bail!(message);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct RecorderActor {
    core: DataActorCore,
    ingress: Ingress,
    client_id: ClientId,
    instruments: Vec<InstrumentId>,
    bars: Vec<BarType>,
}

nautilus_actor!(RecorderActor);

impl DataActor for RecorderActor {
    fn on_start(&mut self) -> Result<()> {
        let definitions = self
            .instruments
            .iter()
            .map(|id| {
                self.cache()
                    .instrument(id)
                    .with_context(|| format!("Missing CTP definition {id}"))
            })
            .collect::<Result<Vec<_>>>();
        let definitions = definitions.inspect_err(|error| self.ingress.fail(error.to_string()))?;
        self.ingress.send(Input::Definitions(definitions))?;

        for id in self.instruments.clone() {
            self.subscribe_data(CtpTick::data_type(id), Some(self.client_id), None);
        }
        for bar in self.bars.clone() {
            self.subscribe_bars(bar, Some(self.client_id), None);
        }
        Ok(())
    }

    fn on_stop(&mut self) -> Result<()> {
        for bar in self.bars.clone() {
            self.unsubscribe_bars(bar, Some(self.client_id), None);
        }
        for id in self.instruments.clone() {
            self.unsubscribe_data(CtpTick::data_type(id), Some(self.client_id), None);
        }
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        self.ingress.send(Input::Snapshot(data.clone()))
    }

    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        self.ingress.send(Input::Bar(*bar))
    }
}

fn write_events(mut recording: Recording, receiver: Receiver<Input>) -> Result<()> {
    let flush_interval = Duration::from_secs(1);
    let mut deadline = Instant::now() + flush_interval;
    loop {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Input::Definitions(definitions)) => recording.instruments(definitions)?,
            Ok(Input::Snapshot(data)) => {
                let tick = data
                    .data
                    .as_any()
                    .downcast_ref::<CtpTick>()
                    .context("Recording actor received an unexpected custom payload")?;
                recording.snapshot(tick.clone())?;
            }
            Ok(Input::Bar(bar)) => recording.bar(bar)?,
            Ok(Input::Socket(at, connected)) => recording.socket(at, connected)?,
            Ok(Input::Finish(clean)) => return recording.finish(clean),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return recording.finish(false),
        }
        if Instant::now() >= deadline {
            recording.flush()?;
            deadline = Instant::now() + flush_interval;
        }
    }
}
