#![cfg(any(feature = "ctp", feature = "openctp"))]

#[allow(dead_code)]
mod support;

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use ctp_md_store::{
    Recording, Store, StoreHistory,
    aggregate::aggregate,
    reconcile::{Reference, ReferenceTick, Scope, reconcile},
};
use jiff::{Timestamp, tz};
use nautilus_backtest::{
    config::{BacktestEngineConfig, SimulatedVenueConfig},
    engine::BacktestEngine,
};
use nautilus_common::{
    actor::{DataActor, DataActorConfig, DataActorCore},
    enums::Environment,
    logging::logger::LoggerConfig,
    messages::data::{DataResponse, DataResponseEnvelope},
    nautilus_actor,
};
use nautilus_core::{Params, UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_ctp::{
    calendar::TradingCalendar,
    config::{CtpCredentials, CtpDataClientConfig, CtpFrontConfig, CtpMarketDataMode},
    factories::CtpDataClientFactory,
    instruments::{CtpInstrument, parse_shfe_future},
    market_data::{CtpBar, CtpTick},
    replay::CtpReplayDataClient,
};
use nautilus_data::client::DataClientAdapter;
use nautilus_execution::models::fee::{FeeModelAny, MakerTakerFeeModel};
use nautilus_live::{
    config::LiveExecutionEngineConfig,
    node::{LiveNode, LiveNodeHandle, NodeRunMode},
};
use nautilus_model::{
    data::{Bar, BarType, CustomData},
    enums::{AccountType, BookType, OmsType},
    identifiers::ClientId,
    instruments::FuturesContract,
    types::{Money, Price, Quantity},
};

const SECOND: u64 = 1_000_000_000;
const DAY: u64 = 86_400 * SECOND;
const CLIENT: &str = "CTP";
const REPLAY_CLIENT: &str = "CTP-REPLAY";

struct Fixture {
    store: PathBuf,
    instruments: Vec<FuturesContract>,
    calendar: Arc<TradingCalendar>,
    source: Arc<StoreHistory>,
    open: u64,
}

impl Fixture {
    fn new(root: &Path, open: u64) -> Result<Self> {
        let zone = tz::db().get("Asia/Shanghai")?;
        let local = |offset: i64| -> Result<_> {
            let seconds = i64::try_from(open / SECOND)? + offset;
            Ok(Timestamp::from_second(seconds)?.to_zoned(zone.clone()))
        };
        let date = local(0)?.date();
        ensure!(
            [-360, -120, -2, 7]
                .into_iter()
                .all(|offset| local(offset).is_ok_and(|t| t.date() == date)),
            "Fixture requires its intervals to be on the same civil day"
        );
        let tomorrow = date.tomorrow()?;
        let yesterday = date.yesterday()?;
        let calendar_path = root.join("calendar");
        let exchange = calendar_path.join("SHFE");
        fs::create_dir_all(&exchange)?;
        for year in [yesterday.year(), date.year(), tomorrow.year()] {
            let dates: Vec<_> = [yesterday, date, tomorrow]
                .into_iter()
                .filter(|day| day.year() == year)
                .collect();
            let rows = dates
                .iter()
                .map(|day| format!("{{ date = {day} }}"))
                .collect::<Vec<_>>()
                .join(", ");
            fs::write(
                exchange.join(format!("{year}.toml")),
                format!(
                    "schema_version = 1\nexchange = \"SHFE\"\ncoverage_start = {}\ncoverage_end = {}\ndays = [{rows}]\n",
                    dates[0],
                    dates[dates.len() - 1],
                ),
            )?;
        }
        fs::write(
            exchange.join("schedule.toml"),
            format!(
                concat!(
                    "schema_version = 1\nexchange = \"SHFE\"\ntimezone = \"Asia/Shanghai\"\n",
                    "[schedules.HISTORY]\nday = [",
                    "{{ start = {}, end = {}, phase = \"continuous\" }}]\n",
                    "[[assignments]]\nschedule = \"HISTORY\"\nproducts = [\"RB\", \"HC\"]\n",
                    "valid_from = {}\nvalid_until = {}\n",
                    "[schedules.FIXTURE]\nday = [",
                    "{{ start = {}, end = {}, phase = \"auction_matching\" }}, ",
                    "{{ start = {}, end = {}, phase = \"continuous\" }}]\n",
                    "[[assignments]]\nschedule = \"FIXTURE\"\nproducts = [\"RB\", \"HC\"]\n",
                    "valid_from = {}\nvalid_until = {}\n",
                ),
                local(-360)?.time(),
                local(-120)?.time(),
                yesterday,
                date,
                local(-2)?.time(),
                local(0)?.time(),
                local(0)?.time(),
                local(7)?.time(),
                date,
                tomorrow,
            ),
        )?;
        fs::write(
            root.join("schedule"),
            format!("{} {}\n", date.to_string().replace('-', ""), open / SECOND),
        )?;
        fs::write(root.join("requests"), [])?;
        let calendar = Arc::new(TradingCalendar::load(&calendar_path)?);
        let instruments = [("rb", "rb2701"), ("hc", "hc2701")]
            .into_iter()
            .map(|(product, symbol)| {
                parse_shfe_future(
                    CtpInstrument {
                        instrument_id: symbol,
                        exchange_id: "SHFE",
                        product_id: product,
                        product_class: "1",
                        delivery_year: 2027,
                        delivery_month: 1,
                        open_date: "20260116",
                        expire_date: "20270115",
                        volume_multiple: 10,
                        price_tick: "1".parse().unwrap(),
                    },
                    0.into(),
                    0.into(),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        let store = root.join("store");
        let mut writer = Recording::start(&store, calendar.clone())?;
        writer.instruments(instruments.iter().cloned().map(Into::into).collect())?;
        let source = Arc::new(StoreHistory::new(store.clone(), calendar.clone()));
        let fixture = Self {
            store,
            instruments,
            calendar,
            source,
            open,
        };
        for (index, offsets) in [(0, [300, 240]), (1, [300, 180])] {
            for offset in offsets {
                let end = open - DAY - offset * SECOND;
                writer.bar(CtpBar::new(
                    bar(fixture.kind(index), end, end + 2 * SECOND),
                    Quantity::from(1000),
                )?)?;
            }
        }
        let close = open - DAY - 120 * SECOND;
        writer.bar(CtpBar::new(
            bar(daily(fixture.kind(0)), close, close + 2 * SECOND),
            Quantity::from(1000),
        )?)?;
        writer.finish(true)?;
        Ok(fixture)
    }

    fn kind(&self, index: usize) -> BarType {
        format!("{}-1-MINUTE-LAST-EXTERNAL", self.instruments[index].id)
            .parse()
            .unwrap()
    }

    fn record_next_bar(&self, bar: Bar) -> Result<()> {
        let mut writer = Recording::start(&self.store, self.calendar.clone())?;
        writer.instruments(self.instruments.iter().cloned().map(Into::into).collect())?;
        writer.bar(CtpBar::new(bar, Quantity::from(1000))?)?;
        writer.finish(true)
    }

    fn actor(&self, evidence: Rc<RefCell<Evidence>>, handle: Option<LiveNodeHandle>) -> Probe {
        let client = ClientId::from(if handle.is_some() {
            CLIENT
        } else {
            REPLAY_CLIENT
        });
        Probe {
            core: DataActorCore::new(DataActorConfig {
                actor_id: Some("STORE-HISTORY-001".into()),
                ..Default::default()
            }),
            kinds: [self.kind(0), self.kind(1)],
            client,
            open: self.open,
            evidence,
            handle,
            expected: HashMap::new(),
            historical: Vec::new(),
        }
    }

    fn backtest(&self, expected_warmup_volume: Quantity) -> Result<()> {
        let mut engine = BacktestEngine::new(BacktestEngineConfig {
            logging: LoggerConfig::from_spec("stdout=Warn;is_colored=false")?,
            ..Default::default()
        })?;
        let venue = self.instruments[0].id.venue;
        engine.add_venue(
            SimulatedVenueConfig::builder()
                .venue(venue)
                .oms_type(OmsType::Netting)
                .account_type(AccountType::Margin)
                .book_type(BookType::L1_MBP)
                .starting_balances(vec![Money::from("1000000 CNY")])
                .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
                .build()?,
        )?;
        for instrument in &self.instruments {
            engine.add_instrument(&instrument.clone().into())?;
        }
        let client = ClientId::from(REPLAY_CLIENT);
        let (replay, _) = CtpReplayDataClient::new(
            client,
            self.instruments.clone(),
            self.calendar.clone(),
            engine.kernel().clock.clone(),
        )?;
        engine.kernel().data_engine.borrow_mut().register_client(
            DataClientAdapter::new(
                client,
                None,
                false,
                false,
                Box::new(replay.with_history_source(self.source.clone())),
            ),
            None,
        );
        let evidence = Rc::new(RefCell::new(Evidence::default()));
        engine.add_actor(self.actor(evidence.clone(), None))?;
        let start = UnixNanos::from(self.open - 3 * SECOND);
        let end = UnixNanos::from(self.open + 25 * SECOND);
        let market_data = Store::open(&self.store)?.bars(self.kind(0), start, end, end)?;
        ensure!(
            market_data.len() == 1,
            "Expected one replay Bar from the store"
        );
        engine.add_data(
            market_data.into_iter().map(Into::into).collect(),
            Some(client),
            true,
            true,
        )?;
        engine.run(Some(start), Some(end), None, false)?;
        let result = evidence.borrow().check(self.open);
        assert_eq!(
            evidence.borrow().warmup_last_volume,
            Some(expected_warmup_volume)
        );
        engine.dispose();
        result
    }
}

fn bar(kind: BarType, end: u64, init: u64) -> Bar {
    let price = Price::from("3100");
    Bar::new(
        kind,
        price,
        price,
        price,
        price,
        Quantity::from(2),
        end.into(),
        init.into(),
    )
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
enum Request {
    Warmup,
    Gap,
    Shortfall,
    Daily,
    Extended,
}

fn daily(kind: BarType) -> BarType {
    format!("{}-1-DAY-LAST-EXTERNAL", kind.instrument_id())
        .parse()
        .unwrap()
}

#[derive(Debug, Default)]
struct Evidence {
    history: BTreeMap<Request, (Vec<UnixNanos>, Option<String>)>,
    live: Vec<Bar>,
    warmup_before_live: bool,
    live_snapshot_latency_ns: Vec<u64>,
    warmup_last_volume: Option<Quantity>,
    extended: Vec<CtpBar>,
}

impl Evidence {
    fn check(&self, open: u64) -> Result<()> {
        let ends =
            |offsets: [u64; 2]| offsets.map(|offset| UnixNanos::from(open - DAY - offset * SECOND));
        assert_eq!(self.history.len(), 5, "{self:?}");
        let (warmup, failure) = &self.history[&Request::Warmup];
        assert_eq!(warmup, &ends([300, 240]));
        assert_eq!(failure, &None);
        let (gap, failure) = &self.history[&Request::Gap];
        assert_eq!(gap, &ends([300, 180]));
        assert!(failure.as_ref().unwrap().contains("coverage is unverified"));
        let (shortfall, failure) = &self.history[&Request::Shortfall];
        assert_eq!(shortfall, &ends([300, 180]));
        assert!(failure.as_ref().unwrap().contains("2 of 3"));
        assert_eq!(
            self.history[&Request::Daily],
            (vec![UnixNanos::from(open - DAY - 120 * SECOND)], None)
        );
        assert_eq!(
            self.live.iter().map(|bar| bar.ts_event).collect::<Vec<_>>(),
            [UnixNanos::from(open + 7 * SECOND)]
        );
        assert_eq!(
            self.history[&Request::Extended],
            (ends([300, 240]).to_vec(), None)
        );
        assert!(
            self.extended
                .iter()
                .all(|bar| bar.open_interest == Quantity::from(1000))
        );
        assert!(self.warmup_before_live, "{self:?}");
        Ok(())
    }
}

#[derive(Debug)]
struct Probe {
    core: DataActorCore,
    kinds: [BarType; 2],
    client: ClientId,
    open: u64,
    handle: Option<LiveNodeHandle>,
    evidence: Rc<RefCell<Evidence>>,
    expected: HashMap<UUID4, Request>,
    historical: Vec<UnixNanos>,
}

nautilus_actor!(Probe);

impl Probe {
    fn finish_if_ready(&self) {
        let evidence = self.evidence.borrow();
        if evidence.history.len() == 5
            && evidence.live.len() == 1
            && let Some(handle) = &self.handle
        {
            handle.stop();
        }
    }
}

impl DataActor for Probe {
    fn on_start(&mut self) -> Result<()> {
        let client = Some(self.client);
        self.subscribe_bars(self.kinds[0], client, None);
        if self.handle.is_some() {
            // The existing local SDK fixture emits its two-instrument burst
            // only after both native subscriptions are registered.
            self.subscribe_data(
                CtpTick::data_type(self.kinds[1].instrument_id()),
                client,
                None,
            );
        }
        let historical_open = self.open - DAY;
        let at = |offset| Timestamp::from_nanosecond(i128::from(historical_open - offset * SECOND));
        let params = Params::new([("update_subscriptions".into(), true.into())].into());
        let warmup = self.request_bars(
            self.kinds[0],
            Some(at(300)?),
            Some(at(240)?),
            None,
            client,
            Some(params),
        )?;
        let gap = self.request_bars(
            self.kinds[1],
            Some(at(300)?),
            Some(at(180)?),
            None,
            client,
            None,
        )?;
        let shortfall = self.request_bars(
            self.kinds[1],
            None,
            Some(at(180)?),
            NonZeroUsize::new(3),
            client,
            None,
        )?;
        let daily = self.request_bars(
            daily(self.kinds[0]),
            Some(at(120)?),
            Some(at(120)?),
            None,
            client,
            None,
        )?;
        let extended = self.request_data(
            CtpBar::data_type(self.kinds[0]),
            self.client,
            Some(at(300)?),
            Some(at(240)?),
            None,
            None,
        )?;
        self.expected.extend([
            (warmup, Request::Warmup),
            (gap, Request::Gap),
            (shortfall, Request::Shortfall),
            (daily, Request::Daily),
            (extended, Request::Extended),
        ]);
        Ok(())
    }

    fn on_historical_bars(&mut self, bars: &[Bar]) -> Result<()> {
        self.historical.extend(bars.iter().map(|bar| bar.ts_event));
        Ok(())
    }

    fn on_historical_data(&mut self, data: &dyn std::any::Any) -> Result<()> {
        let rows = data
            .downcast_ref::<Vec<CustomData>>()
            .context("Expected historical CtpBar payload")?;
        let mut evidence = self.evidence.borrow_mut();
        for row in rows {
            let bar = row
                .data
                .as_any()
                .downcast_ref::<CtpBar>()
                .context("Expected CtpBar")?;
            assert_eq!(row.data_type, CtpBar::data_type(self.kinds[0]));
            evidence.extended.push(*bar);
        }
        Ok(())
    }

    fn on_stop(&mut self) -> Result<()> {
        let client = Some(self.client);
        self.unsubscribe_bars(self.kinds[0], client, None);
        if self.handle.is_some() {
            self.unsubscribe_data(
                CtpTick::data_type(self.kinds[1].instrument_id()),
                client,
                None,
            );
        }
        Ok(())
    }

    fn on_data_response(&mut self, response: &DataResponseEnvelope) -> Result<()> {
        ensure!(response.completed(), "Expected one terminal response");
        let request = self
            .expected
            .remove(response.correlation_id())
            .context("Unmatched history response")?;
        if request == Request::Extended {
            let Some(DataResponse::Data(payload)) = response.response() else {
                anyhow::bail!("Expected CtpBar payload: {:?}", response.failure_reason());
            };
            assert_eq!(payload.client_id, self.client);
            assert_eq!(payload.data_type, CtpBar::data_type(self.kinds[0]));
            let mut evidence = self.evidence.borrow_mut();
            assert_eq!(
                payload.end,
                evidence.extended.iter().map(|bar| bar.ts_init).max()
            );
            let events = evidence.extended.iter().map(|bar| bar.ts_event).collect();
            evidence.history.insert(
                request,
                (events, response.failure_reason().map(str::to_owned)),
            );
            drop(evidence);
            self.finish_if_ready();
            return Ok(());
        }
        let Some(DataResponse::Bars(payload)) = response.response() else {
            anyhow::bail!("Expected Bar payload: {:?}", response.failure_reason());
        };
        ensure!(
            payload.client_id == self.client,
            "Incorrect history ClientId"
        );
        assert_eq!(
            payload.end,
            payload.data.iter().map(|bar| bar.ts_init).max()
        );
        let historical = std::mem::take(&mut self.historical);
        assert!(
            payload
                .data
                .iter()
                .map(|bar| bar.ts_event)
                .eq(historical.iter().copied())
        );
        if request == Request::Warmup {
            self.evidence.borrow_mut().warmup_last_volume =
                payload.data.last().map(|bar| bar.volume);
        }
        self.evidence.borrow_mut().history.insert(
            request,
            (historical, response.failure_reason().map(str::to_owned)),
        );
        self.finish_if_ready();
        Ok(())
    }

    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        {
            let mut evidence = self.evidence.borrow_mut();
            evidence.warmup_before_live = evidence.history.contains_key(&Request::Warmup);
            evidence.live.push(*bar);
        }
        self.finish_if_ready();
        Ok(())
    }

    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        if let Some(tick) = data.data.as_any().downcast_ref::<CtpTick>() {
            let now = get_atomic_clock_realtime().get_time_ns();
            self.evidence
                .borrow_mut()
                .live_snapshot_latency_ns
                .push(now.as_u64().saturating_sub(tick.ts_init.as_u64()));
        }
        Ok(())
    }
}

#[test]
fn backtest_actor_reads_partial_and_complete_store_history() -> Result<()> {
    let root = tempfile::tempdir()?;
    // 2026-10-08T09:10:00+08:00.
    let open = "2026-10-08T01:10:00Z".parse::<Timestamp>()?;
    let open = u64::try_from(open.as_nanosecond())?;
    let fixture = Fixture::new(root.path(), open)?;
    // Revise the second historical minute by aggregating a completed Tick
    // file. The strategy still receives it through its standard request.
    let start = open - DAY - 360 * SECOND;
    let end = start + 120 * SECOND;
    let zone = tz::db().get("Asia/Shanghai")?;
    let at = |time| Timestamp::from_nanosecond(i128::from(time));
    let day = at(start)?.to_zoned(zone.clone()).date();
    let future = &fixture.instruments[0];
    let mut reference = Vec::new();
    let mut recording = Recording::start(&fixture.store, fixture.calendar.clone())?;
    recording.instruments(vec![future.clone().into()])?;
    for (offset, volume) in [(0, 0), (1, 1), (61, 3), (118, 4)] {
        let time = start + offset * SECOND;
        let local = at(time)?.to_zoned(zone.clone());
        let mut tick = support::snapshot(
            future,
            time,
            &local.time().strftime("%H:%M:%S").to_string(),
            volume,
        );
        tick.action_day = day.strftime("%Y%m%d").to_string();
        tick.trading_day = tick.action_day.clone();
        reference.push(ReferenceTick {
            open_interest: Some(1000.0),
            timestamp: time.into(),
            volume,
            last_price: tick.last_price,
            turnover: tick.turnover,
        });
        recording.snapshot(tick)?;
    }
    recording.finish(true)?;
    let output = root.path().join("reconciled-ticks.json");
    let report = reconcile(
        &fixture.store,
        &fixture.calendar,
        Scope {
            trading_day: Some(day),
            session: Some((at(start)?, at(end)?)),
            ..Default::default()
        },
        Reference {
            source: "offline native Tick fixture".into(),
            evidence: "matching continuous observations".into(),
            instrument: future.id,
            trading_day: day,
            start: start.into(),
            end: end.into(),
            complete: true,
            ticks: reference,
        },
        &output,
    )?;
    assert!(report.is_complete(), "{report:?}");
    let result = aggregate(
        &fixture.store,
        fixture.calendar.clone(),
        &output,
        &[fixture.kind(0)],
    )?;
    assert!(result[0].updated > 0);
    fixture.record_next_bar(bar(fixture.kind(0), open + 7 * SECOND, open + 9 * SECOND))?;
    fixture.backtest(Quantity::from(3))
}

fn recording_run(state: &Path, client: ClientId) -> Result<PathBuf> {
    for entry in fs::read_dir(state.join("runs"))? {
        let path = entry?.path();
        let journal = fs::read_to_string(path.join("events.jsonl"))?;
        let started: serde_json::Value =
            serde_json::from_str(journal.lines().next().context("Missing recording start")?)?;
        if started["client_id"] == client.as_str() {
            return Ok(path);
        }
    }
    anyhow::bail!("Recording for {client} not found");
}

#[test]
#[ignore = "requires the local CTP session SDK fixture, with no broker access"]
fn live_and_backtest_read_the_same_store() -> Result<()> {
    let dir = std::env::var("CTP_FIXTURE_MD_HISTORY_DIR")?;
    let path = Path::new(&dir);
    let library = path.join("fixture-trader.so");
    ensure!(
        library.is_absolute() && library.is_file(),
        "Local CTP MD fixture required"
    );
    let open = (get_atomic_clock_realtime().get_time_ns().as_u64() / SECOND + 9) * SECOND;
    let fixture = Fixture::new(path, open)?;
    let scenario = std::env::var("CTP_FIXTURE_RECORDING").unwrap_or_default();
    let mut factory = CtpDataClientFactory::with_history_source(fixture.source.clone());
    let recording_base = std::env::var_os("NAUTILUS_PATH").map(PathBuf::from);
    let recording_base = recording_base.as_deref().unwrap_or(path);
    let recording_state = recording_base.join("ctp-md-store");
    let client = ClientId::from(if scenario == "renamed" {
        "CTP-RENAMED"
    } else {
        CLIENT
    });
    if !scenario.is_empty() {
        ensure!(
            std::env::var_os("NAUTILUS_PATH").is_some() && path.starts_with(recording_base),
            "Set NAUTILUS_PATH to the isolated fixture directory"
        );
        match scenario.as_str() {
            "healthy" | "renamed" => {}
            "disk-error" => {
                std::fs::create_dir_all(recording_base.join("catalog/data/custom"))?;
                std::fs::write(
                    recording_base.join("catalog/data/custom/CtpBar"),
                    b"fixture blocks Bar directory",
                )?;
            }
            "startup-error" => {
                std::fs::create_dir_all(recording_base)?;
                std::fs::write(&recording_state, b"fixture blocks store directory")?;
            }
            _ => anyhow::bail!("Unexpected fixture scenario"),
        }
        factory = factory.enable_recording();
    }
    let observed = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let data = CtpDataClientConfig {
                front: CtpFrontConfig {
                    library,
                    addresses: vec!["tcp://127.0.0.1:1".into()],
                    production_mode: false,
                },
                credentials: CtpCredentials {
                    broker_id: "0000".into(),
                    user_id: "fixture".into(),
                    password: "fixture".into(),
                },
                instrument_query: None,
                instrument_ids: fixture
                    .instruments
                    .iter()
                    .map(|instrument| instrument.id)
                    .collect(),
                calendar: fixture.calendar.clone(),
                connect_timeout: Duration::from_secs(5),
                market_data_mode: CtpMarketDataMode::Live,
            };
            let routing = data.routing();
            let mut node = LiveNode::builder("CTP-TEST-001".into(), Environment::Sandbox)?
                .with_delay_post_stop_secs(0)
                .with_exec_engine_config(LiveExecutionEngineConfig {
                    reconciliation: false,
                    ..Default::default()
                })
                .add_data_client_with_routing(
                    Some(client.as_str().into()),
                    Box::new(factory),
                    Box::new(data),
                    routing,
                )?
                .build()?;
            for instrument in &fixture.instruments {
                node.kernel()
                    .cache()
                    .borrow_mut()
                    .add_instrument(instrument.clone().into())?;
            }
            let evidence = Rc::new(RefCell::new(Evidence::default()));
            let mut probe = fixture.actor(evidence.clone(), Some(node.handle()));
            probe.client = client;
            node.add_actor(probe)?;
            tokio::time::timeout(
                Duration::from_secs(25),
                node.run_with_mode(NodeRunMode::Hosted),
            )
            .await
            .with_context(|| format!("Live fixture timed out: {:?}", evidence.borrow()))??;
            let result = evidence
                .borrow()
                .check(open)
                .map(|()| {
                    let evidence = evidence.borrow();
                    assert_eq!(evidence.live_snapshot_latency_ns.len(), 3);
                    println!(
                        "CLIENT_RECORDING scenario={scenario:?} raw_delivery_ns={:?} live_bar_qty={} live_bar_close={}",
                        evidence.live_snapshot_latency_ns, evidence.live[0].volume, evidence.live[0].close
                    );
                    evidence.live[0]
                });
            if matches!(scenario.as_str(), "healthy" | "renamed") {
                let run = recording_run(&recording_state, client)?;
                assert!(run.join("closed").exists(), "LiveNode stop did not seal the recording");
            }
            node.dispose();
            result
        })?;
    match scenario.as_str() {
        "healthy" | "renamed" | "disk-error" => {
            let run = recording_run(&recording_state, client)?;
            let journal = fs::read_to_string(run.join("events.jsonl"))?;
            if scenario == "disk-error" {
                assert!(!run.join("closed").exists());
                assert!(journal.contains("\"event\":\"write_failed\""), "{journal}");
            } else {
                assert!(run.join("closed").exists());
                assert!(journal.contains("\"event\":\"socket\""));
                assert!(journal.contains("\"connected\":false"));
                let mut store = Store::open(recording_base)?;
                for instrument in &fixture.instruments {
                    let rows = store.snapshots(
                        instrument.id,
                        (open - 2 * SECOND).into(),
                        (open + 7 * SECOND).into(),
                    )?;
                    assert_eq!(rows.len(), 3, "{}", instrument.id);
                    assert!(rows.iter().all(|row| row.tick.exchange_timestamp.is_some()));
                }
                assert_eq!(
                    store.bars(
                        observed.bar_type,
                        observed.ts_event,
                        observed.ts_event,
                        observed.ts_init
                    )?,
                    [observed]
                );
                if scenario == "renamed" {
                    let ticks = store.snapshots(
                        observed.bar_type.instrument_id(),
                        UnixNanos::default(),
                        observed.ts_init,
                    )?;
                    assert_eq!(ticks.len(), 6);
                    assert_ne!(ticks[0].run_id, ticks[3].run_id);
                    let bars = store.bars(
                        observed.bar_type,
                        UnixNanos::default(),
                        observed.ts_event,
                        observed.ts_init,
                    )?;
                    assert_eq!(bars.len(), 2);
                    assert_eq!(bars[1], observed);
                }
            }
        }
        "startup-error" => assert!(recording_state.is_file()),
        _ => {}
    }
    fixture.record_next_bar(observed)?;
    std::thread::spawn(move || fixture.backtest(Quantity::from(2)))
        .join()
        .map_err(|_| anyhow::anyhow!("Backtest fixture panicked"))?
}
