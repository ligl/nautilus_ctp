//! Data-only synthetic oracle through the real production replay and Core.
use super::*;
use anyhow::Context;
use nautilus_data::engine::config::DataEngineConfig;
use nautilus_model::{
    data::{CustomData, OrderBookDeltas, OrderBookDepth, QuoteTick, TradeTick},
    enums::{AggressorSide, BookAction, PriceType, RecordFlag},
    orderbook::OrderBook,
};
use std::num::NonZeroUsize;

#[derive(Debug, Default)]
struct Observed {
    raw: Vec<CtpTick>,
    quotes: Vec<QuoteTick>,
    trades: Vec<TradeTick>,
    depth: Vec<OrderBookDepth>,
    deltas: Vec<OrderBookDeltas>,
    bars: Vec<Bar>,
    error: Option<String>,
}

#[derive(Debug)]
struct AllRecorder {
    core: DataActorCore,
    client: ClientId,
    id: InstrumentId,
    kind: BarType,
    output: Rc<RefCell<Observed>>,
}
nautilus_actor!(AllRecorder);

impl DataActor for AllRecorder {
    fn on_start(&mut self) -> Result<()> {
        let client = Some(self.client);
        let depth = NonZeroUsize::new(CTP_BOOK_LEVELS);
        self.subscribe_data(CtpTick::data_type(self.id), client, None);
        self.subscribe_quotes(self.id, client, None);
        self.subscribe_trades(self.id, client, None);
        // Only the delta subscription manages Cache book state. Depth
        // remains an independently observed full snapshot.
        self.subscribe_book_deltas(self.id, BookType::L2_MBP, depth, client, true, None);
        self.subscribe_book_depth(self.id, BookType::L2_MBP, depth, client, false, None);
        self.subscribe_bars(self.kind, client, None);
        Ok(())
    }
    fn on_data(&mut self, data: &CustomData) -> Result<()> {
        let mut out = self.output.borrow_mut();
        if let Some(tick) = data.data.as_any().downcast_ref::<CtpTick>() {
            out.raw.push(tick.clone());
        } else {
            // The host may log actor errors without returning them from run.
            out.error = Some("unexpected custom data type".into());
        }
        Ok(())
    }
    fn on_quote(&mut self, quote: &QuoteTick) -> Result<()> {
        self.output.borrow_mut().quotes.push(*quote);
        Ok(())
    }
    fn on_trade(&mut self, tick: &TradeTick) -> Result<()> {
        self.output.borrow_mut().trades.push(*tick);
        Ok(())
    }
    fn on_book_depth(&mut self, depth: &OrderBookDepth) -> Result<()> {
        self.output.borrow_mut().depth.push(depth.clone());
        Ok(())
    }
    fn on_book_deltas(&mut self, deltas: &OrderBookDeltas) -> Result<()> {
        self.output.borrow_mut().deltas.push(deltas.clone());
        Ok(())
    }
    fn on_bar(&mut self, bar: &Bar) -> Result<()> {
        self.output.borrow_mut().bars.push(*bar);
        Ok(())
    }
}

pub(super) fn run() -> Result<()> {
    run_with_storage(None, false)
}

// Both processes execute the existing independent projection oracle. The
// reader additionally takes its replay inputs from the persisted bytes.
pub(super) fn storage(path: &std::path::Path, read: bool) -> Result<()> {
    run_with_storage(Some(path), read)
}

fn run_with_storage(path: Option<&std::path::Path>, read: bool) -> Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let calendar = Arc::new(TradingCalendar::load(
        &root.join("test_data/trading-calendar"),
    )?);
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
        ("08:59:00", 0, 3100.0, 0.0, 10),
        ("09:00:00", 1, 3100.0, 31000.0, 11),
        ("09:00:01", 2, 3101.0, 62010.0, 11),
        ("09:00:02", 3, 3099.0, 93000.0, 11),
        ("09:00:03", 4, 3102.0, 124020.0, 12),
        ("09:04:59", 4, 3102.0, 124020.0, 12),
    ];
    let absent = CtpMarketDataLevel {
        price: None,
        volume: 0,
    };
    let mut expected = Vec::new();
    for (index, (time, volume, price, amount, size)) in rows.into_iter().enumerate() {
        let mut tick = input(id, time, volume)?.0;
        tick.last_price = Some(price);
        tick.turnover = Some(amount);
        tick.ts_init = UnixNanos::new(tick.ts_init.as_u64() + 100_000_000);
        tick.prev_close_price = Some(3098.0);
        tick.open_interest = Some(123456.5);
        for level in 0..CTP_BOOK_LEVELS {
            tick.bids[level] = CtpMarketDataLevel {
                price: Some(3100.0 - level as f64),
                volume: size,
            };
            tick.asks[level] = CtpMarketDataLevel {
                price: Some(3101.0 + level as f64),
                volume: 20,
            };
        }
        if index == 2 {
            tick.asks = [absent; CTP_BOOK_LEVELS];
        }
        if index == 3 {
            // Finite sentinel with positive size is invalid for the book
            // but must survive raw delivery and not suppress valid trades.
            tick.bids[0].price = Some(f64::MAX);
        }
        expected.push(tick);
    }

    let saved = if read {
        let path = path.context("Missing storage input path")?;
        let value: serde_json::Value =
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(path)?))?;
        ensure!(
            value["schema_version"] == 1,
            "Unsupported storage fixture schema"
        );
        let restored = decode_raw(&value["raw"], id)?;
        ensure!(
            restored == expected,
            "Persisted source differs from the independent fixture"
        );
        ensure!(
            serde_json::to_value(&restored)? == serde_json::to_value(&expected)?,
            "Persisted source field or precision mismatch"
        );
        expected = restored;
        Some(value)
    } else {
        None
    };

    let client_id = ClientId::from("CTP-REPLAY");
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
            .venue(id.venue)
            .oms_type(OmsType::Netting)
            .account_type(AccountType::Margin)
            .book_type(BookType::L1_MBP)
            .starting_balances(vec![Money::from("1000000 CNY")])
            .fee_model(FeeModelAny::MakerTaker(MakerTakerFeeModel::zero()).into())
            .build()?,
    )?;
    engine.add_instrument(&instrument.clone().into())?;
    let (client, feed) = CtpReplayDataClient::new(
        client_id,
        vec![instrument],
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
    let output = Rc::new(RefCell::new(Observed::default()));
    engine.add_actor(AllRecorder {
        core: DataActorCore::new(DataActorConfig {
            actor_id: Some(ActorId::from("AllRecorder-001")),
            ..Default::default()
        }),
        client: client_id,
        id,
        kind,
        output: output.clone(),
    })?;
    engine.add_actor(driver)?;
    engine.add_data(
        expected
            .iter()
            .cloned()
            .map(|tick| CtpReplayInput(tick).into_data())
            .collect(),
        Some(client_id),
        true,
        true,
    )?;
    engine.run(
        Some(expected[0].ts_init),
        Some(ts("09:05:02")?),
        None,
        false,
    )?;
    status.ensure_complete(expected.len() as u64)?;

    let out = output.borrow();
    ensure!(out.error.is_none(), "Recorder error: {:?}", out.error);
    ensure!(
        out.raw == expected,
        "Raw field/receipt mismatch: {} frames",
        out.raw.len()
    );

    // Independent fixed input indices, not a call back into adapter logic.
    let quote_indices = [0, 1, 4, 5];
    ensure!(
        out.quotes.len() == quote_indices.len(),
        "Quote count: {}",
        out.quotes.len()
    );
    for (quote, index) in out.quotes.iter().zip(quote_indices) {
        let source = &expected[index];
        ensure!(
            quote.instrument_id == id
                && quote.ts_event == source.exchange_timestamp.unwrap()
                && quote.ts_init == source.ts_init
                && quote.bid_price == Price::from("3100")
                && quote.ask_price == Price::from("3101")
                && quote.bid_size == Quantity::from(source.bids[0].volume as u64)
                && quote.ask_size == Quantity::from(20),
            "Quote mismatch at {index}: {quote:?}"
        );
    }

    ensure!(out.trades.len() == 4, "Trade count: {}", out.trades.len());
    for ((trade, index), price) in out
        .trades
        .iter()
        .zip(1..=4)
        .zip(["3100", "3101", "3099", "3102"])
    {
        let source = &expected[index];
        ensure!(
            trade.instrument_id == id
                && trade.ts_event == source.exchange_timestamp.unwrap()
                && trade.ts_init == source.ts_init
                && trade.price == Price::from(price)
                && trade.size == Quantity::from(1)
                && trade.aggressor_side == AggressorSide::NoAggressor,
            "Trade mismatch at {index}: {trade:?}"
        );
    }

    let depth_indices = [0, 1, 2, 4, 5];
    ensure!(
        out.depth.len() == depth_indices.len(),
        "Depth count: {}",
        out.depth.len()
    );
    for (depth, index) in out.depth.iter().zip(depth_indices) {
        let source = &expected[index];
        ensure!(
            depth.instrument_id == id
                && depth.ts_event == source.exchange_timestamp.unwrap()
                && depth.ts_init == source.ts_init
                && depth.bids.len() == CTP_BOOK_LEVELS
                && depth.asks.len() == if index == 2 { 0 } else { CTP_BOOK_LEVELS },
            "Depth shape/time mismatch at {index}"
        );
        for (orders, levels) in [
            (depth.bids.as_slice(), &source.bids),
            (depth.asks.as_slice(), &source.asks),
        ] {
            for (order, level) in orders.iter().zip(levels) {
                ensure!(
                    order.price.as_decimal() == Decimal::from(level.price.unwrap() as i64)
                        && order.size == Quantity::from(level.volume as u64),
                    "Depth level mismatch at {index}"
                );
            }
        }
        ensure!(
            depth
                .bid_counts
                .iter()
                .chain(depth.ask_counts.iter())
                .all(|count| *count == 0),
            "Unknown order counts must not be fabricated"
        );
    }

    let delta_indices = [0, 1, 2, 4];
    ensure!(
        out.deltas.len() == delta_indices.len(),
        "Delta batch count: {}",
        out.deltas.len()
    );
    let mut reconstructed = OrderBook::new(id, BookType::L2_MBP);
    for (batch, index) in out.deltas.iter().zip(delta_indices) {
        let source = &expected[index];
        ensure!(
            batch.instrument_id == id
                && batch.ts_event == source.exchange_timestamp.unwrap()
                && batch.ts_init == source.ts_init,
            "Delta time/identity mismatch"
        );
        ensure!(
            batch
                .deltas
                .last()
                .is_some_and(|d| RecordFlag::F_LAST.matches(d.flags)),
            "Missing batch terminator"
        );
        let fresh = index == 0 || index == 4;
        ensure!(
            batch
                .deltas
                .first()
                .is_some_and(|d| d.action == BookAction::Clear)
                == fresh,
            "Wrong snapshot recovery marker at {index}"
        );
        reconstructed.apply_deltas(batch)?;
        ensure!(
            reconstructed.best_bid_price() == Some(Price::from("3100"))
                && reconstructed.best_bid_size()
                    == Some(Quantity::from(source.bids[0].volume as u64))
                && reconstructed.best_ask_price() == (index != 2).then_some(Price::from("3101"))
                && reconstructed.best_ask_size() == (index != 2).then_some(Quantity::from(20)),
            "Delta reconstruction mismatch at {index}"
        );
    }
    let [bar] = out.bars.as_slice() else {
        anyhow::bail!("Bar count: {}", out.bars.len());
    };
    ensure!(
        bar.bar_type == kind
            && bar.ts_event == ts("09:05:00")?
            && bar.ts_init == ts("09:05:02")?
            && [bar.open, bar.high, bar.low, bar.close]
                == ["3100", "3102", "3099", "3102"].map(Price::from)
            && bar.volume == Quantity::from(4),
        "Bar mismatch: {bar:?}"
    );
    {
        let cache = engine.kernel().cache.borrow();
        ensure!(
            cache.quote(&id) == out.quotes.last()
                && cache.trade(&id) == out.trades.last()
                && cache.bar(&kind) == Some(bar)
                && cache.price(&id, PriceType::Last) == Some(Price::from("3102")),
            "Cache latest quote/trade/bar/LAST mismatch"
        );
        let book = cache
            .order_book(&id)
            .context("Missing managed Cache book")?;
        ensure!(
            book.best_bid_price() == reconstructed.best_bid_price()
                && book.best_ask_price() == reconstructed.best_ask_price()
                && book.best_bid_size() == reconstructed.best_bid_size()
                && book.best_ask_size() == reconstructed.best_ask_size(),
            "Managed Cache book mismatch"
        );
    }
    let diagnostics = feed.bar_diagnostics();
    let totals = diagnostics.get(&kind).context("Missing Bar diagnostics")?;
    ensure!(
        totals.published_quantity == 4
            && totals.pending_quantity == 0
            && totals.invalidated_quantity == 0
            && totals.unallocated_quantity == 0
            && totals.late_quantity == 0,
        "Unexpected Bar diagnostics: {totals:?}"
    );
    println!(
        "PASS all-projections raw={} quotes={} trades={} depth={} delta_batches={} bars={} volume={}",
        out.raw.len(),
        out.quotes.len(),
        out.trades.len(),
        out.depth.len(),
        out.deltas.len(),
        out.bars.len(),
        bar.volume
    );
    if let Some(path) = path {
        let snapshot = encode_storage(&out, id)?;
        if let Some(saved) = saved {
            validate_storage(&saved, &snapshot)?;
            let mut damaged = saved.clone();
            damaged["deltas"][0]["deltas"] = serde_json::json!([]);
            ensure!(
                validate_storage(&damaged, &snapshot).is_err(),
                "Corrupted delta batch was accepted"
            );
            let mut damaged = saved.clone();
            damaged["raw"][0]["payload"]["volume"] = serde_json::json!(999);
            ensure!(
                decode_raw(&damaged["raw"], id)? != expected,
                "Corrupted raw source was indistinguishable"
            );
            println!("PASS storage-read six projections, production replay and corruption checks");
        } else {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            serde_json::to_writer(&mut file, &snapshot)?;
            file.sync_all()?;
            println!("PASS storage-write six projections");
        }
    }
    drop(out);
    engine.dispose();
    Ok(())
}

// Persist the public custom-data envelope (including its subscription key)
// and official model codecs, not an adapter-private observation state.
fn encode_storage(out: &Observed, id: InstrumentId) -> Result<serde_json::Value> {
    use serde_json::{json, to_value};
    let raw = out
        .raw
        .iter()
        .map(|tick| {
            to_value(CustomData::new(
                Arc::new(tick.clone()),
                CtpTick::data_type(id),
            ))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // Extra raw-only edge record: unavailable event time and finite SDK
    // sentinel, adjacent binary64 values and signed zero. Never replay it
    // into the fixture's production stream.
    let mut edge = out.raw[0].clone();
    edge.exchange_timestamp = None;
    edge.last_price = Some(f64::MAX);
    edge.prev_delta = Some(-0.0);
    edge.curr_delta = Some(f64::from_bits(1.0_f64.to_bits() + 1));
    edge.bids[0].price = Some(f64::from_bits(3100.0_f64.to_bits() + 1));
    let edge = to_value(CustomData::new(Arc::new(edge), CtpTick::data_type(id)))?;
    Ok(json!({
        "schema_version": 1, "raw": raw, "raw_edge": edge,
        "quotes": to_value(&out.quotes)?, "trades": to_value(&out.trades)?,
        "depth": to_value(&out.depth)?, "deltas": to_value(&out.deltas)?,
        "bars": to_value(&out.bars)?,
    }))
}

fn decode_raw(value: &serde_json::Value, id: InstrumentId) -> Result<Vec<CtpTick>> {
    use nautilus_model::data::custom::ensure_custom_data_json_registered;
    ensure_custom_data_json_registered::<CtpTick>()?;
    value
        .as_array()
        .context("Missing raw envelope array")?
        .iter()
        .map(|row| {
            let custom = CustomData::from_json_bytes(&serde_json::to_vec(row)?)?;
            ensure!(
                custom.data_type == CtpTick::data_type(id),
                "Custom data subscription key changed"
            );
            let tick = custom
                .data
                .as_any()
                .downcast_ref::<CtpTick>()
                .context("Wrong restored custom-data type")?;
            ensure!(tick.instrument_id == id, "Restored raw identity changed");
            Ok(tick.clone())
        })
        .collect()
}

fn validate_storage(saved: &serde_json::Value, actual: &serde_json::Value) -> Result<()> {
    // Canonical serialized comparison also checks flags, timestamps and
    // nested levels; OrderBookDeltas::PartialEq only checks ID and sequence.
    macro_rules! check {
        ($key:literal, $ty:ty) => {{
            let typed: Vec<$ty> = serde_json::from_value(saved[$key].clone())?;
            ensure!(
                serde_json::to_value(&typed)? == actual[$key],
                "Stored {} differs from fresh projection",
                $key
            );
        }};
    }
    check!("quotes", QuoteTick);
    check!("trades", TradeTick);
    check!("depth", OrderBookDepth);
    check!("deltas", OrderBookDeltas);
    check!("bars", Bar);
    ensure!(
        saved == actual,
        "Persisted envelope differs from fresh projection"
    );
    let edge = CustomData::from_json_bytes(&serde_json::to_vec(&saved["raw_edge"])?)?;
    let tick = edge
        .data
        .as_any()
        .downcast_ref::<CtpTick>()
        .context("Missing edge payload")?;
    ensure!(
        edge.data_type == CtpTick::data_type(tick.instrument_id)
            && tick.exchange_timestamp.is_none()
            && edge.data.ts_event() == tick.ts_init
            && tick.last_price.map(f64::to_bits) == Some(f64::MAX.to_bits())
            && tick.prev_delta.map(f64::to_bits) == Some((-0.0_f64).to_bits())
            && tick.curr_delta.map(f64::to_bits) == Some(1.0_f64.to_bits() + 1)
            && tick.bids[0].price.map(f64::to_bits) == Some(3100.0_f64.to_bits() + 1),
        "Raw-only finite sentinel, optional timestamp or binary64 precision lost"
    );
    Ok(())
}
