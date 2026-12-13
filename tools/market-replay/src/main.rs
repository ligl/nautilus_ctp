//! End-to-end production replay acceptance probe.
//! Historical input -> BacktestEngine -> ReplayDriver -> CTP production
//! market processing -> DataEngine -> Recorder and Cache.

use std::{cell::RefCell, rc::Rc, sync::Arc};

mod recorded;
mod all_projections;
mod multi_load;

use anyhow::{Result, ensure};
use nautilus_backtest::{config::{BacktestEngineConfig, SimulatedVenueConfig}, engine::BacktestEngine};
use nautilus_common::{actor::{DataActor, DataActorConfig, DataActorCore},
    logging::logger::LoggerConfig, nautilus_actor};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    exchange::{CtpExchange, split_future_id},
    instruments::{CtpInstrument, parse_future},
    market_data::{CtpMarketDataLevel, CtpTick, CTP_BOOK_LEVELS},
    replay::{CtpBarClosePolicy, CtpReplayDataClient, CtpReplayDriver, CtpReplayInput},
};
use nautilus_data::client::DataClientAdapter;
use nautilus_execution::models::fee::{FeeModelAny, MakerTakerFeeModel};
use nautilus_model::{
    data::{Bar, BarType, Data},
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
    ensure!(exchange == CtpExchange::Shfe, "Synthetic replay requires SHFE");
    let absent = CtpMarketDataLevel { price: None, volume: 0 };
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
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let calendar = Arc::new(TradingCalendar::load(&root.join("test_data/trading-calendar"))?);
    // Synthetic fixture only. Real-file replay must load authoritative definitions.
    let instrument = parse_future(CtpInstrument {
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
    }, 0.into(), 0.into())?;
    let id = instrument.id;
    let kind: BarType = format!("{id}-5-MINUTE-LAST-EXTERNAL").parse()?;
    let rows = [
        ("08:59:00", 0), ("09:00:00", 1), ("09:03:00", 1),
        ("09:03:30", 2), ("09:04:59", 2),
    ];
    let data = rows.into_iter().map(|(time, volume)| Ok(input(id, time, volume)?.into_data()))
        .collect::<Result<Vec<_>>>()?;
    let observed = run(instrument, calendar, vec![kind], data, ts("08:59:00")?, ts("09:05:02")?, CtpBarClosePolicy::default())?;
    {
        let [bar] = observed.as_slice() else { anyhow::bail!("Expected one production bar, got {}", observed.len()); };
        ensure!(bar.bar_type == kind && bar.ts_event == ts("09:05:00")?
            && bar.ts_init == ts("09:05:02")?, "Bar identity or timestamp mismatch");
        ensure!([bar.open, bar.high, bar.low, bar.close] == [Price::from("3100"); 4],
            "Production OHLC mismatch");
        ensure!(bar.volume == Quantity::from(2), "Production volume mismatch");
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
    engine.add_venue(SimulatedVenueConfig::builder()
        .venue(id.venue)
        .oms_type(OmsType::Netting)
        .account_type(AccountType::Margin)
        .book_type(BookType::L1_MBP)
        .starting_balances(vec![Money::from("1000000 CNY")])
        .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
        .build()?)?;
    engine.add_instrument(&instrument.clone().into())?;

    let (client, feed) = CtpReplayDataClient::with_close_policy(
        client_id, vec![instrument], calendar, engine.kernel().clock.clone(), policy,
    )?;
    engine.kernel().data_engine.borrow_mut().register_client(
        DataClientAdapter::new(client_id, None, false, false, Box::new(client)),
        None,
    );
    let (driver, status) = CtpReplayDriver::new(DataActorConfig {
        actor_id: Some(ActorId::from("CtpReplayDriver-001")),
        ..Default::default()
    }, feed.clone())?;
    let bars = Rc::new(RefCell::new(Vec::new()));
    engine.add_actor(Recorder {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some(ActorId::from("BarRecorder-001")),
            ..Default::default()
        }),
        client: client_id, kinds: kinds.clone(), bars: bars.clone(),
    })?;
    engine.add_actor(driver)?;
    engine.add_data(data, Some(client_id), true, true)?;
    engine.run(Some(start), Some(end), None, false)?;
    status.ensure_complete(expected)?;
    let observed = std::mem::take(&mut *bars.borrow_mut());
    {
        let cache = engine.kernel().cache.borrow();
        for kind in &kinds {
            let mut series = observed.iter().filter(|bar| bar.bar_type == *kind);
            if let Some(last) = series.next_back() {
                ensure!(cache.bar(kind).map(|bar| bar.ts_event) == Some(last.ts_event),
                    "Wrong cache bar timestamp for {kind}");
            }
        }
    }
    let diagnostics = feed.bar_diagnostics();
    for kind in &kinds {
        let totals = diagnostics.get(kind)
            .ok_or_else(|| anyhow::anyhow!("Missing Bar diagnostics for {kind}"))?;
        let delivered = observed.iter().filter(|bar| bar.bar_type == *kind)
            .map(|bar| bar.volume.as_decimal()).sum::<Decimal>();
        ensure!(delivered == totals.published_quantity.to_string().parse::<Decimal>()?,
            "Published quantity differs from DataEngine actor output for {kind}");
        println!("BAR_DIAGNOSTICS {kind} {totals:?}");
    }
    engine.dispose();
    Ok(observed)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => synthetic(),
        [mode] if mode == "all-projections" => all_projections::run(),
        [mode, path] if mode == "storage-write" || mode == "storage-read" =>
            all_projections::storage(std::path::Path::new(path), mode == "storage-read"),
        [mode, count] if mode == "multi-load" => multi_load::run(count.parse()?),
        _ => recorded::run(&args),
    }
}
