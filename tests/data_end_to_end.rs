//! End-to-end production data regression tests.
//! Historical input -> BacktestEngine -> ReplayDriver -> CTP production
//! market processing -> DataEngine -> Recorder and Cache.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::Arc,
};

#[path = "data_end_to_end/matching.rs"]
mod matching;
#[path = "data_end_to_end/multiple_instruments.rs"]
mod multiple_instruments;
#[path = "data_end_to_end/native_rb2701.rs"]
mod native_rb2701;
#[path = "data_end_to_end/projections.rs"]
mod projections;

use anyhow::{Context, Result, ensure};
use nautilus_backtest::{
    config::{BacktestEngineConfig, SimulatedVenueConfig},
    engine::BacktestEngine,
};
use nautilus_common::{
    actor::{DataActor, DataActorConfig, DataActorCore},
    logging::logger::LoggerConfig,
    nautilus_actor,
};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    exchange::{CtpExchange, split_future_id},
    instruments::{CtpInstrument, parse_future},
    market_data::{CTP_BOOK_LEVELS, CtpBar, CtpMarketDataLevel, CtpTick},
    replay::{CtpBarClosePolicy, CtpReplayDataClient, CtpReplayDriver, CtpReplayInput},
};
use nautilus_data::client::DataClientAdapter;
use nautilus_execution::models::fee::{FeeModelAny, MakerTakerFeeModel};
use nautilus_model::{
    data::{Bar, BarType, CustomData, Data},
    enums::{AccountType, BookType, OmsType},
    identifiers::{ActorId, ClientId, InstrumentId},
    instruments::FuturesContract,
    types::{Money, Price, Quantity},
};
use rust_decimal::Decimal;

#[derive(Debug)]
struct Recorder {
    core: DataActorCore,
    client: ClientId,
    kinds: Vec<BarType>,
    bars: Rc<RefCell<Vec<Bar>>>,
}
nautilus_actor!(Recorder);

impl DataActor for Recorder {
    fn on_start(&mut self) -> Result<()> {
        for kind in self.kinds.clone() {
            self.subscribe_bars(kind, Some(self.client), None);
        }
        Ok(())
    }

    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        self.bars.borrow_mut().push(*bar);
        Ok(())
    }

    fn on_stop(&mut self) -> Result<()> {
        Ok(())
    }
}

fn ts(time: &str) -> Result<UnixNanos> {
    let value: jiff::Timestamp = format!("2026-10-08T{time}+08:00").parse()?;
    Ok(UnixNanos::from(u64::try_from(value.as_nanosecond())?))
}

fn input(id: InstrumentId, time: &str, volume: i32) -> Result<CtpReplayInput> {
    let at = ts(time)?;
    // These synthetic definitions are ordinary SHFE contracts, whose
    // fixture RawSymbol is exactly the normalized contract component.
    let (raw_symbol, exchange) = split_future_id(&id)?;
    ensure!(
        exchange == CtpExchange::Shfe,
        "Synthetic replay requires SHFE"
    );
    let absent = CtpMarketDataLevel {
        price: None,
        volume: 0,
    };
    Ok(CtpReplayInput(CtpTick {
        instrument_id: id,
        sdk_instrument_id: raw_symbol.to_owned(),
        exchange_id: exchange.as_str().to_owned(),
        exchange_instrument_id: String::new(),
        trading_day: "20261008".into(),
        action_day: "20261008".into(),
        update_time: time.into(),
        update_millis: 0,
        last_price: Some(3100.0),
        prev_settlement_price: None,
        prev_close_price: None,
        prev_open_interest: None,
        open_price: None,
        highest_price: None,
        lowest_price: None,
        volume,
        turnover: Some(f64::from(volume) * 31_000.0),
        open_interest: None,
        close_price: None,
        settlement_price: None,
        upper_limit_price: None,
        lower_limit_price: None,
        prev_delta: None,
        curr_delta: None,
        bids: [absent; CTP_BOOK_LEVELS],
        asks: [absent; CTP_BOOK_LEVELS],
        average_price: None,
        banding_upper_price: None,
        banding_lower_price: None,
        exchange_timestamp: Some(at),
        ts_init: at,
    }))
}

fn synthetic() -> Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let calendar = Arc::new(TradingCalendar::load(
        &root.join("test_data/trading-calendar"),
    )?);
    // Synthetic fixture only. Real-file replay must load authoritative definitions.
    let instrument = parse_future(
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
            price_tick: Decimal::ONE,
        },
        0.into(),
        0.into(),
    )?;
    let id = instrument.id;
    let kind: BarType = format!("{id}-5-MINUTE-LAST-EXTERNAL").parse()?;
    let rows = [
        ("08:59:00", 0),
        ("09:00:00", 1),
        ("09:03:00", 1),
        ("09:03:30", 2),
        ("09:04:59", 2),
    ];
    let data = rows
        .into_iter()
        .map(|(time, volume)| Ok(input(id, time, volume)?.into_data()))
        .collect::<Result<Vec<_>>>()?;
    let observed = run(
        instrument,
        calendar,
        vec![kind],
        data,
        ts("08:59:00")?,
        ts("09:05:02")?,
        CtpBarClosePolicy::default(),
    )?;
    {
        let [bar] = observed.as_slice() else {
            anyhow::bail!("Expected one production bar, got {}", observed.len());
        };
        ensure!(
            bar.bar_type == kind
                && bar.ts_event == ts("09:05:00")?
                && bar.ts_init == ts("09:05:02")?,
            "Bar identity or timestamp mismatch"
        );
        ensure!(
            [bar.open, bar.high, bar.low, bar.close] == [Price::from("3100"); 4],
            "Production OHLC mismatch"
        );
        ensure!(
            bar.volume == Quantity::from(2),
            "Production volume mismatch"
        );
        println!("PASS production CTP replay: {bar:?}");
    }
    Ok(())
}

// BacktestEngine uses its explicit logging config, not NAUTILUS_LOG.
fn replay_logging() -> Result<LoggerConfig> {
    if std::env::var_os("NAUTILUS_LOG").is_some() {
        LoggerConfig::from_env()
    } else {
        LoggerConfig::from_spec("stdout=Warn;is_colored=false")
    }
}

fn run(
    instrument: FuturesContract,
    calendar: Arc<TradingCalendar>,
    kinds: Vec<BarType>,
    data: Vec<Data>,
    start: UnixNanos,
    end: UnixNanos,
    policy: CtpBarClosePolicy,
) -> Result<Vec<Bar>> {
    let id = instrument.id;
    let expected = u64::try_from(data.len())?;
    let client_id = ClientId::from("CTP-REPLAY");
    let mut engine = BacktestEngine::new(BacktestEngineConfig {
        logging: replay_logging()?,
        ..Default::default()
    })?;
    engine.add_venue(
        SimulatedVenueConfig::builder()
            .venue(id.venue)
            .oms_type(OmsType::Netting)
            .account_type(AccountType::Margin)
            .book_type(BookType::L1_MBP)
            .starting_balances(vec![Money::from("1000000 CNY")])
            .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
            .build()?,
    )?;
    engine.add_instrument(&instrument.clone().into())?;

    let (client, feed) = CtpReplayDataClient::with_close_policy(
        client_id,
        vec![instrument],
        calendar,
        engine.kernel().clock.clone(),
        policy,
    )?;
    engine.kernel().data_engine.borrow_mut().register_client(
        DataClientAdapter::new(client_id, None, false, false, Box::new(client)),
        None,
    );
    let (driver, status) = CtpReplayDriver::new(
        DataActorConfig {
            actor_id: Some(ActorId::from("CtpReplayDriver-001")),
            ..Default::default()
        },
        feed.clone(),
    )?;
    let bars = Rc::new(RefCell::new(Vec::new()));
    engine.add_actor(Recorder {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some(ActorId::from("BarRecorder-001")),
            ..Default::default()
        }),
        client: client_id,
        kinds: kinds.clone(),
        bars: bars.clone(),
    })?;
    engine.add_actor(driver)?;
    engine.add_data(data, Some(client_id), true, true)?;
    let began = std::time::Instant::now();
    let result = engine.run(Some(start), Some(end), None, false);
    let wall_ns = began.elapsed().as_nanos();
    result?;
    status.ensure_complete(expected)?;
    println!("REPLAY_RUN inputs={expected} wall_ns={wall_ns}");
    let observed = std::mem::take(&mut *bars.borrow_mut());
    {
        let cache = engine.kernel().cache.borrow();
        for kind in &kinds {
            let mut series = observed.iter().filter(|bar| bar.bar_type == *kind);
            if let Some(last) = series.next_back() {
                ensure!(
                    cache.bar(kind).map(|bar| bar.ts_event) == Some(last.ts_event),
                    "Wrong cache bar timestamp for {kind}"
                );
            }
        }
    }
    let diagnostics = feed.bar_diagnostics();
    for kind in &kinds {
        let totals = diagnostics
            .get(kind)
            .ok_or_else(|| anyhow::anyhow!("Missing Bar diagnostics for {kind}"))?;
        let delivered = observed
            .iter()
            .filter(|bar| bar.bar_type == *kind)
            .map(|bar| bar.volume.as_decimal())
            .sum::<Decimal>();
        ensure!(
            delivered == totals.published_quantity.to_string().parse::<Decimal>()?,
            "Published quantity differs from DataEngine actor output for {kind}"
        );
        ensure!(
            totals.published_extensions == 0,
            "Standard-only subscription published CtpBar for {kind}"
        );
        println!("BAR_DIAGNOSTICS {kind} {totals:?}");
    }
    engine.dispose();
    Ok(observed)
}

// BacktestEngine owns host process state. Each case runs in a fresh test
// process; the parent records the child's exit status rather than sharing
// a singleton logger, runtime, registry, or message bus between test cases.
fn child(name: &str, storage: Option<(&Path, bool)>) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "isolated_case", "--ignored", "--nocapture"])
        .env("CTP_DATA_E2E_CASE", name)
        .env_remove("CTP_DATA_E2E_STORAGE")
        .env_remove("CTP_DATA_E2E_READ");
    if let Some((path, read)) = storage {
        command
            .env("CTP_DATA_E2E_STORAGE", path)
            .env("CTP_DATA_E2E_READ", if read { "1" } else { "0" });
    }
    let status = command.status()?;
    ensure!(status.success(), "Isolated case {name} failed: {status}");
    Ok(())
}

fn storage_roundtrip(name: &str, file: &str) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = std::env::var_os("CTP_DATA_E2E_EVIDENCE_DIR")
        .map_or_else(|| temp.path().to_path_buf(), PathBuf::from);
    let path = root.join(file);
    child(name, Some((&path, false)))?;
    child(name, Some((&path, true)))?;
    Ok(())
}

#[test]
fn synthetic_bar() -> Result<()> {
    child("synthetic", None)
}

#[test]
fn all_projections() -> Result<()> {
    child("projections", None)
}

#[test]
fn multiple_instrument_subscriptions() -> Result<()> {
    child("multiple-instruments", None)
}

#[test]
fn all_projection_json_cross_process() -> Result<()> {
    storage_roundtrip("projection-json", "market-data.json")
}

#[test]
fn ctpbar_json_cross_process() -> Result<()> {
    storage_roundtrip("ctpbar-json", "ctp-bar.json")
}

#[test]
fn ctpbar_custom_only() -> Result<()> {
    child("custom-only", None)
}

#[test]
fn ctpbar_paired() -> Result<()> {
    child("paired", None)
}

#[test]
fn ctpbar_driver() -> Result<()> {
    child("driver", None)
}

#[test]
#[ignore = "requires the original RB2701 native capture and instrument query; invoked by accept-native-rb2701.py"]
fn fixed_native_rb2701_slice() -> Result<()> {
    native_rb2701::run()
}

#[test]
#[ignore = "internal child process, invoked by the end-to-end regression tests"]
fn isolated_case() -> Result<()> {
    let storage = || -> Result<(PathBuf, bool)> {
        let path = std::env::var_os("CTP_DATA_E2E_STORAGE").context("Missing test storage path")?;
        let read = match std::env::var("CTP_DATA_E2E_READ")?.as_str() {
            "0" => false,
            "1" => true,
            _ => anyhow::bail!("Invalid test storage direction"),
        };
        Ok((PathBuf::from(path), read))
    };
    match std::env::var("CTP_DATA_E2E_CASE")?.as_str() {
        "synthetic" => synthetic(),
        "projections" => projections::run(),
        "multiple-instruments" => multiple_instruments::run(12),
        "projection-json" => {
            let (path, read) = storage()?;
            projections::storage(&path, read)
        }
        "ctpbar-json" => {
            let (path, read) = storage()?;
            matching::storage(&path, !read)
        }
        "custom-only" => matching::run(false, false),
        "paired" => matching::run(true, false),
        "driver" => matching::run(false, true),
        _ => anyhow::bail!("Unknown isolated regression case"),
    }
}
