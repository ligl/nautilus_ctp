//! Multi-instrument, multi-consumer production replay. No native login.
//! Count and validate bounded output state; input is prebuilt by design.
use super::*;
use anyhow::Context;
use nautilus_common::timer::TimeEvent;
use nautilus_data::engine::config::DataEngineConfig;
use nautilus_model::{
    data::{CustomData, OrderBookDeltas, OrderBookDepth, QuoteTick, TradeTick},
    enums::AggressorSide,
};
use std::{collections::BTreeMap, num::NonZeroUsize, time::Instant};

const SECONDS: usize = 3600;
const PERIODS: [(&str, usize); 5] = [
    ("1-MINUTE", 60),
    ("5-MINUTE", 300),
    ("15-MINUTE", 900),
    ("30-MINUTE", 1800),
    ("1-HOUR", 3600),
];

#[derive(Debug)]
struct Contract {
    price: i64,
    increment: u64,
    kinds: [BarType; 5],
    raw: usize,
    quote: usize,
    trade: usize,
    depth: usize,
    deltas: usize,
    bars: [usize; 5],
    trade_volume: u64,
    bar_volume: [u64; 5],
}
#[derive(Debug, Default)]
struct Observed {
    contracts: BTreeMap<InstrumentId, Contract>,
    error: Option<String>,
}
impl Observed {
    // Actor callback errors may only be logged by the host; retain the
    // first failure independently of Engine::run's result.
    fn check(&mut self, id: InstrumentId, check: impl FnOnce(&mut Contract) -> Result<()>) {
        if self.error.is_some() {
            return;
        }
        let result = self
            .contracts
            .get_mut(&id)
            .context("unexpected instrument")
            .and_then(check);
        if let Err(error) = result {
            self.error = Some(format!("{id}: {error:#}"));
        }
    }
}
fn source(index: usize) -> Result<UnixNanos> {
    if index == 0 {
        return ts("08:59:00");
    }
    Ok(UnixNanos::new(
        ts("09:00:00")?.as_u64() + (index as u64 - 1) * 1_000_000_000,
    ))
}
fn receipt(index: usize) -> Result<UnixNanos> {
    Ok(UnixNanos::new(source(index)?.as_u64() + 100_000_000))
}
fn check_time(index: usize, event: UnixNanos, init: UnixNanos) -> Result<()> {
    ensure!(
        event == source(index)? && init == receipt(index)?,
        "wrong source/receipt at {index}"
    );
    Ok(())
}

#[derive(Debug)]
struct LoadRecorder {
    core: DataActorCore,
    client: ClientId,
    output: Rc<RefCell<Observed>>,
}
nautilus_actor!(LoadRecorder);
impl DataActor for LoadRecorder {
    fn on_start(&mut self) -> Result<()> {
        let ids: Vec<_> = self.output.borrow().contracts.keys().copied().collect();
        let kinds: Vec<_> = self
            .output
            .borrow()
            .contracts
            .values()
            .flat_map(|c| c.kinds)
            .collect();
        for &id in &ids {
            self.subscribe_data(CtpTick::data_type(id), Some(self.client), None);
        }
        let client = Some(self.client);
        let depth = NonZeroUsize::new(CTP_BOOK_LEVELS);
        self.subscribe_quotes(ids.clone(), client, None);
        self.subscribe_trades(ids.clone(), client, None);
        self.subscribe_book_deltas(ids.clone(), BookType::L2_MBP, depth, client, true, None);
        self.subscribe_book_depth(ids, BookType::L2_MBP, depth, client, false, None);
        self.subscribe_bars(kinds, client, None);
        Ok(())
    }
    fn on_stop(&mut self) -> Result<()> {
        Ok(())
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let mut out = self.output.borrow_mut();
        let Some(tick) = data.data.as_any().downcast_ref::<CtpTick>() else {
            out.error = Some("unexpected raw payload".into());
            return Ok(());
        };
        out.check(tick.instrument_id, |c| {
            check_time(
                c.raw,
                tick.exchange_timestamp.context("missing source time")?,
                tick.ts_init,
            )?;
            ensure!(
                tick.volume as u64 == c.raw as u64 * c.increment
                    && tick.last_price == Some(c.price as f64)
                    && tick.turnover == Some((tick.volume as i64 * c.price * 10) as f64),
                "raw facts differ at {}",
                c.raw
            );
            c.raw += 1;
            Ok(())
        });
        Ok(())
    }
    fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
        self.output.borrow_mut().check(quote.instrument_id, |c| {
            check_time(c.quote, quote.ts_event, quote.ts_init)?;
            ensure!(
                quote.bid_price.as_decimal() == Decimal::from(c.price)
                    && quote.ask_price.as_decimal() == Decimal::from(c.price + 1)
                    && quote.bid_size == Quantity::from(10 + (c.quote % 2) as u64)
                    && quote.ask_size == Quantity::from(20),
                "quote mismatch"
            );
            c.quote += 1;
            Ok(())
        });
        Ok(())
    }
    fn on_trade(&mut self, trade: &TradeTick) -> Result<()> {
        self.output.borrow_mut().check(trade.instrument_id, |c| {
            check_time(c.trade + 1, trade.ts_event, trade.ts_init)?;
            ensure!(
                trade.price.as_decimal() == Decimal::from(c.price)
                    && trade.size == Quantity::from(c.increment)
                    && trade.aggressor_side == AggressorSide::NoAggressor,
                "trade mismatch"
            );
            c.trade += 1;
            c.trade_volume += c.increment;
            Ok(())
        });
        Ok(())
    }
    fn on_book_depth(&mut self, book: &OrderBookDepth) -> Result<()> {
        self.output.borrow_mut().check(book.instrument_id, |c| {
            check_time(c.depth, book.ts_event, book.ts_init)?;
            ensure!(
                book.bids.len() == CTP_BOOK_LEVELS && book.asks.len() == CTP_BOOK_LEVELS,
                "depth mismatch"
            );
            for i in 0..CTP_BOOK_LEVELS {
                ensure!(
                    book.bids[i].price.as_decimal() == Decimal::from(c.price - i as i64)
                        && book.asks[i].price.as_decimal() == Decimal::from(c.price + 1 + i as i64)
                        && book.bids[i].size == Quantity::from(10 + (c.depth % 2) as u64)
                        && book.asks[i].size == Quantity::from(20),
                    "depth level mismatch"
                );
            }
            c.depth += 1;
            Ok(())
        });
        Ok(())
    }
    fn on_book_deltas(&mut self, batch: &OrderBookDeltas) -> Result<()> {
        self.output.borrow_mut().check(batch.instrument_id, |c| {
            check_time(c.deltas, batch.ts_event, batch.ts_init)?;
            ensure!(!batch.deltas.is_empty(), "empty delta batch");
            c.deltas += 1;
            Ok(())
        });
        Ok(())
    }
    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        self.output
            .borrow_mut()
            .check(bar.bar_type.instrument_id(), |c| {
                let p = c
                    .kinds
                    .iter()
                    .position(|k| *k == bar.bar_type)
                    .context("unexpected BarType")?;
                let width = PERIODS[p].1;
                let end = UnixNanos::new(
                    ts("09:00:00")?.as_u64() + ((c.bars[p] + 1) * width) as u64 * 1_000_000_000,
                );
                ensure!(
                    bar.ts_event == end
                        && bar.ts_init >= end
                        && bar.ts_init.as_u64() <= end.as_u64() + 2_000_000_000,
                    "bar timestamp/deadline mismatch"
                );
                ensure!(
                    [bar.open, bar.high, bar.low, bar.close]
                        .iter()
                        .all(|price| price.as_decimal() == Decimal::from(c.price))
                        && bar.volume == Quantity::from(width as u64 * c.increment),
                    "bar OHLCV mismatch"
                );
                c.bars[p] += 1;
                c.bar_volume[p] += width as u64 * c.increment;
                Ok(())
            });
        Ok(())
    }
}

#[derive(Debug, Default)]
struct SharedObserved {
    trades: usize,
    bars: usize,
    retired: bool,
    after_retirement: usize,
}
#[derive(Debug)]
struct SharedRecorder {
    core: DataActorCore,
    client: ClientId,
    id: InstrumentId,
    kind: BarType,
    output: Rc<RefCell<SharedObserved>>,
}
nautilus_actor!(SharedRecorder);
impl DataActor for SharedRecorder {
    fn on_start(&mut self) -> Result<()> {
        self.subscribe_trades(self.id, Some(self.client), None);
        self.subscribe_bars(self.kind, Some(self.client), None);
        // Distinct from input receipt and Bar deadline: the first half-hour
        // Bar is already closed; the next source frame has not arrived.
        self.clock().set_time_alert_ns(
            "shared-retire",
            UnixNanos::new(ts("09:30:00")?.as_u64() + 250_000_000),
            None,
            Some(false),
        )?;
        Ok(())
    }
    fn on_time_event(&mut self, _: &TimeEvent) -> Result<()> {
        self.unsubscribe_trades(self.id, Some(self.client), None);
        self.unsubscribe_bars(self.kind, Some(self.client), None);
        self.output.borrow_mut().retired = true;
        Ok(())
    }
    fn on_trade(&mut self, _: &TradeTick) -> Result<()> {
        let mut out = self.output.borrow_mut();
        out.trades += 1;
        if out.retired {
            out.after_retirement += 1;
        }
        Ok(())
    }
    fn on_bar(&mut self, _: &Bar) -> Result<()> {
        let mut out = self.output.borrow_mut();
        out.bars += 1;
        if out.retired {
            out.after_retirement += 1;
        }
        Ok(())
    }
    fn on_stop(&mut self) -> Result<()> {
        Ok(())
    }
}

pub(super) fn run(count: usize) -> Result<()> {
    // 24 distinct synthetic RB delivery-month identities. No claim that
    // these contracts are simultaneously listed by a real exchange.
    ensure!(
        (1..=24).contains(&count),
        "multi-load supports 1–24 synthetic instruments"
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let calendar = Arc::new(TradingCalendar::load(
        &root.join("test_data/trading-calendar"),
    )?);
    let mut instruments = Vec::new();
    let mut observed = Observed::default();
    for i in 0..count {
        let symbol = format!("rb{:02}{:02}", 27 + i / 12, 1 + i % 12);
        let instrument = parse_future(
            CtpInstrument {
                instrument_id: &symbol,
                exchange_id: "SHFE",
                product_id: "rb",
                product_class: "1",
                delivery_year: i32::try_from(2027 + i / 12)?,
                delivery_month: i32::try_from(1 + i % 12)?,
                open_date: "20260116",
                expire_date: "20281231",
                volume_multiple: 10,
                price_tick: Decimal::ONE,
            },
            0.into(),
            0.into(),
        )?;
        let id = instrument.id;
        let kinds = PERIODS.map(|(period, _)| {
            format!("{id}-{period}-LAST-EXTERNAL")
                .parse::<BarType>()
                .unwrap()
        });
        observed.contracts.insert(
            id,
            Contract {
                price: 3100 + i as i64 * 10,
                increment: 1 + (i % 3) as u64,
                kinds,
                raw: 0,
                quote: 0,
                trade: 0,
                depth: 0,
                deltas: 0,
                bars: [0; 5],
                trade_volume: 0,
                bar_volume: [0; 5],
            },
        );
        instruments.push(instrument);
    }
    let mut data = Vec::with_capacity(count * (SECONDS + 1));
    for index in 0..=SECONDS {
        let clock = if index == 0 {
            "08:59:00".to_owned()
        } else {
            format!("09:{:02}:{:02}", (index - 1) / 60, (index - 1) % 60)
        };
        // Deliberately give all contracts identical receipt timestamps.
        for (&id, c) in &observed.contracts {
            let volume = (index as u64 * c.increment) as i32;
            let mut tick = input(id, &clock, volume)?.0;
            tick.ts_init = receipt(index)?;
            tick.last_price = Some(c.price as f64);
            tick.turnover = Some((volume as i64 * c.price * 10) as f64);
            for i in 0..CTP_BOOK_LEVELS {
                tick.bids[i] = CtpMarketDataLevel {
                    price: Some((c.price - i as i64) as f64),
                    volume: 10 + (index % 2) as i32,
                };
                tick.asks[i] = CtpMarketDataLevel {
                    price: Some((c.price + 1 + i as i64) as f64),
                    volume: 20,
                };
            }
            data.push(CtpReplayInput(tick).into_data());
        }
    }
    let frames = data.len();
    let client_id = ClientId::from("CTP-REPLAY");
    let shared_id = instruments[0].id;
    let shared_kind = observed.contracts[&shared_id].kinds[0];
    let output = Rc::new(RefCell::new(observed));
    let shared = Rc::new(RefCell::new(SharedObserved::default()));
    let mut engine = BacktestEngine::new(BacktestEngineConfig {
        logging: replay_logging()?,
        data_engine: Some(DataEngineConfig {
            validate_data_sequence: true,
            emit_quotes_from_book: false,
            emit_quotes_from_book_depths: false,
            ..Default::default()
        }),
        ..Default::default()
    })?;
    engine.add_venue(
        SimulatedVenueConfig::builder()
            .venue(shared_id.venue)
            .oms_type(OmsType::Netting)
            .account_type(AccountType::Margin)
            .book_type(BookType::L1_MBP)
            .starting_balances(vec![Money::from("1000000 CNY")])
            .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
            .build()?,
    )?;
    for instrument in &instruments {
        engine.add_instrument(&instrument.clone().into())?;
    }
    let (client, feed) = CtpReplayDataClient::new(
        client_id,
        instruments,
        calendar,
        engine.kernel().clock.clone(),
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
    engine.add_actor(LoadRecorder {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some(ActorId::from("LoadRecorder-001")),
            ..Default::default()
        }),
        client: client_id,
        output: output.clone(),
    })?;
    engine.add_actor(SharedRecorder {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some(ActorId::from("SharedRecorder-001")),
            ..Default::default()
        }),
        client: client_id,
        id: shared_id,
        kind: shared_kind,
        output: shared.clone(),
    })?;
    engine.add_actor(driver)?;
    engine.add_data(data, Some(client_id), true, true)?;
    let start = Instant::now();
    engine.run(Some(receipt(0)?), Some(ts("10:00:02")?), None, false)?;
    let elapsed = start.elapsed();
    status.ensure_complete(frames as u64)?;
    let output = output.borrow();
    ensure!(output.error.is_none(), "output failure: {:?}", output.error);
    let totals = feed.bar_diagnostics();
    let cache = engine.kernel().cache.borrow();
    for (&id, c) in &output.contracts {
        ensure!(
            [c.raw, c.quote, c.depth, c.deltas] == [SECONDS + 1; 4]
                && c.trade == SECONDS
                && c.trade_volume == SECONDS as u64 * c.increment,
            "output count/quantity mismatch for {id}: {c:?}"
        );
        for (p, kind) in c.kinds.iter().enumerate() {
            let d = totals.get(kind).context("missing diagnostics")?;
            ensure!(
                c.bars[p] == SECONDS / PERIODS[p].1
                    && c.bar_volume[p] == SECONDS as u64 * c.increment
                    && d.published_quantity == u128::from(c.bar_volume[p])
                    && d.pending_quantity
                        + d.invalidated_quantity
                        + d.unallocated_quantity
                        + d.late_quantity
                        == 0,
                "bar quantity/count mismatch for {kind}: {d:?}"
            );
            ensure!(
                cache
                    .bar(kind)
                    .is_some_and(|bar| bar.ts_event == ts("10:00:00").unwrap()
                        && bar.close.as_decimal() == Decimal::from(c.price)),
                "Cache Bar mismatch for {kind}"
            );
        }
        ensure!(
            cache
                .quote(&id)
                .is_some_and(|q| q.ts_init == receipt(SECONDS).unwrap()
                    && q.bid_price.as_decimal() == Decimal::from(c.price))
                && cache
                    .trade(&id)
                    .is_some_and(|t| t.ts_init == receipt(SECONDS).unwrap()
                        && t.price.as_decimal() == Decimal::from(c.price)),
            "Cache quote/trade mismatch for {id}"
        );
        let book = cache.order_book(&id).context("missing managed book")?;
        ensure!(
            book.best_bid_price()
                .is_some_and(|p| p.as_decimal() == Decimal::from(c.price))
                && book
                    .best_ask_price()
                    .is_some_and(|p| p.as_decimal() == Decimal::from(c.price + 1))
                && book.best_bid_size() == Some(Quantity::from(10))
                && book.best_ask_size() == Some(Quantity::from(20)),
            "Cache book mismatch for {id}"
        );
    }
    let second = shared.borrow();
    ensure!(
        second.retired
            && second.trades == 1801
            && second.bars == 30
            && second.after_retirement == 0,
        "shared consumer unsubscribe mismatch: {second:?}"
    );
    println!(
        "PASS multi-load instruments={count} frames={frames} bars={} shared_trades={} shared_bars={} elapsed_ns={} frames_per_sec={:.0}",
        count
            * PERIODS
                .iter()
                .map(|(_, width)| SECONDS / width)
                .sum::<usize>(),
        second.trades,
        second.bars,
        elapsed.as_nanos(),
        frames as f64 / elapsed.as_secs_f64()
    );
    drop(cache);
    drop(output);
    drop(second);
    engine.dispose();
    Ok(())
}
