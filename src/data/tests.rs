use nautilus_core::UnixNanos;
use rstest::rstest;
use serde_json::Value;

use super::*;
use jiff::civil::{Date, DateTime};
use nautilus_model::{
    data::{Data, OrderBookDepth, QuoteTick},
    enums::BookType,
    types::{Price, quantity::QUANTITY_MAX},
};
use rust_decimal::Decimal;
use crate::{
    bar_plan::{bar_schedule, periods},
    common::enums::CtpExchange,
    ctp_api::MdRecoveryAction,
    market_data::{CTP_BOOK_LEVELS, CtpMarketDataLevel, RawMarketData, WireText},
};
use super::{
    bar_observation::BarObservationState,
    bars::{BarPeriod, BarSeries},
    book::{BookSnapshots, ValidatedBook},
    live_session::{try_md_fronts, update_bar_deadline},
    observation::{CounterIssue, MarketObservationState, auction_trade},
    projection::{
        BookLevel, InstrumentData, MarketCalendar, MarketSnapshot, TimedSnapshot, accept_quote,
        snapshot_datetime, snapshot_timestamp, validated_price, whole_contracts,
    },
    recording::{RecordingEvent, RecordingSnapshot},
    subscriptions::BarSubscription,
    trade_ticks::TradeTicks,
};

// Ordinary regressions are grouped by ownership and contract. Keep ignored
// performance/research entries and the historical fixture module names here
// because external regression drivers select those fully qualified paths. Also
// retain the two compile-time calendar fixture tests at their original depth.
mod client_lifecycle;
mod snapshot_book;
mod trade_counter;
mod auction_coverage;
mod calendar_windows;
mod bar_publication;
mod bar_coverage;
mod worker_replay;
mod bar_extension;

fn parse_quote(row: &MarketSnapshot, instrument: &FuturesContract) -> Result<QuoteTick> {
    let snapshot = TimedSnapshot::new(row, instrument)?;
    ValidatedBook::new(&snapshot, instrument)?
        .quote(&snapshot, instrument)?
        .context("CTP quote requires both valid sides")
}

impl TimedSnapshot<'_> {
    fn book_depth(
        &self,
        instrument: &FuturesContract,
        depth: usize,
    ) -> Result<OrderBookDepth> {
        ValidatedBook::new(self, instrument)?.depth(self, instrument, depth)
    }
}

fn scripted_recovery_action(error: &anyhow::Error) -> MdRecoveryAction {
    use std::io::ErrorKind;
    match error.downcast_ref::<std::io::Error>().unwrap().kind() {
        ErrorKind::ConnectionRefused => MdRecoveryAction::TryNextFront,
        ErrorKind::PermissionDenied => MdRecoveryAction::Stop,
        _ => MdRecoveryAction::RetryCurrent,
    }
}

use nautilus_model::types::Quantity;
use crate::{calendar::TradingCalendar, common::parse::{CtpInstrument, parse_future},
    common::parse::validate_definition};

fn test_calendar() -> TradingCalendar {
    TradingCalendar::load(std::path::Path::new("test_data/trading-calendar")).unwrap()
}

fn instrument() -> FuturesContract {
    shfe_test_instrument("rb2701")
}

fn shfe_test_instrument(symbol: &str) -> FuturesContract {
    parse_future(
        CtpInstrument {
            instrument_id: symbol,
            exchange_id: "SHFE",
            product_id: symbol.trim_end_matches(|c: char| c.is_ascii_digit()),
            product_class: "1",
            delivery_year: 2000 + symbol[symbol.len()-4..symbol.len()-2].parse::<i32>().unwrap(),
            delivery_month: symbol[symbol.len()-2..].parse().unwrap(),
            open_date: "20260116",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: Decimal::ONE,
        },
        0.into(),
        0.into(),
    )
    .unwrap()
}

fn raw_input() -> RawMarketData {
    raw_input_at(std::time::Instant::now())
}

fn raw_input_at<Receipt>(received_at: Receipt) -> RawMarketData<Receipt> {
    RawMarketData {
        sdk_instrument_id: "rb2701".into(),
        exchange_id: "SHFE".into(),
        exchange_instrument_id: Default::default(),
        trading_day: "20261130".into(),
        action_day: "20261130".into(),
        update_time: "09:00:00".into(),
        update_millis: 500,
        last_price: Some(3100.0),
        prev_settlement_price: None,
        prev_close_price: None,
        prev_open_interest: None,
        open_price: None,
        highest_price: None,
        lowest_price: None,
        volume: 42,
        turnover: Some(1_302_000.0),
        open_interest: None,
        close_price: None,
        settlement_price: None,
        upper_limit_price: None,
        lower_limit_price: None,
        prev_delta: None,
        curr_delta: None,
        bids: [CtpMarketDataLevel { price: Some(f64::MAX), volume: 5 }; CTP_BOOK_LEVELS],
        asks: [CtpMarketDataLevel { price: None, volume: 0 }; CTP_BOOK_LEVELS],
        average_price: None,
        banding_upper_price: None,
        banding_lower_price: None,
        ts_init: 100.into(),
        received_at,
    }
}

fn captured_quote() -> MarketSnapshot {
    let capture: Value =
        serde_json::from_str(include_str!("../../test_data/shfe_rb2701_quote.json")).unwrap();
    let data = &capture["data"];
    let text = |field: &str| data[field].as_str().unwrap().to_owned();
    let int = |field: &str| i32::try_from(data[field].as_i64().unwrap()).unwrap();
    let mut bids = [BookLevel::default(); CTP_BOOK_LEVELS];
    let mut asks = bids;
    bids[0] = BookLevel {
        price: text("BidPrice1").parse().ok(),
        volume: int("BidVolume1"),
    };
    asks[0] = BookLevel {
        price: text("AskPrice1").parse().ok(),
        volume: int("AskVolume1"),
    };
    MarketSnapshot {
        open_interest: None,
        instrument_id: format!("{}-{}.CTP", text("InstrumentID"), data["ExchangeID"]
            .as_str()
            .filter(|code| !code.is_empty())
            .map(str::parse::<CtpExchange>)
            .transpose()
            .unwrap()
            .unwrap_or(CtpExchange::Shfe)
            .mic()).parse().unwrap(),
        action_day: text("ActionDay").into(),
        trading_day: Default::default(),
        update_time: text("UpdateTime").into(),
        update_millis: int("UpdateMillisec"),
        bids,
        asks,
        last_price: None,
        day_high: None,
        day_low: None,
        volume: 0,
        turnover: None,
        received: UnixNanos::from(
            capture["received_ns"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap(),
        ),
    }
}

fn trade_snapshot(
    action_day: &str,
    trading_day: &str,
    time: &str,
    volume: i32,
    price: i32,
) -> MarketSnapshot {
    let mut row = captured_quote();
    row.action_day = action_day.into();
    row.trading_day = trading_day.into();
    row.update_time = time.into();
    row.update_millis = 0;
    row.volume = volume;
    row.last_price = Some(price.into());
    row.received = snapshot_timestamp(snapshot_datetime(&row).unwrap()).unwrap();
    row
}

fn test_bar_type(id: InstrumentId, period: &str) -> BarType {
    format!("{id}-{period}-LAST-EXTERNAL").parse().unwrap()
}

// Test harnesses drive the same public counter and projection as the worker.
#[derive(Default)]
struct TestBarObservations {
    observation: MarketObservationState,
    projection: BarObservationState,
}

impl TestBarObservations {
    fn plan(&self) -> Option<&bar_schedule::BarDayPlan> {
        self.projection.plan()
    }

    fn disconnected(&mut self) {
        self.observation.interrupt(CounterIssue::ContinuityLost);
        self.projection.interrupt();
    }

    fn ingest_with_calendar(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        calendar: &ExchangeCalendar,
        product: &str,
    ) -> Result<Option<bar_observation::BarObservation>> {
        let context = (calendar, product);
        let Some(observed) = self.observation.observe(snapshot, instrument, context)? else {
            return Ok(None);
        };
        let auction = auction_trade(snapshot, observed, instrument, context);
        self.projection.consume(snapshot, observed, auction, instrument, calendar, product)
    }

}

#[derive(Default)]
struct TestTradeTicks {
    observation: MarketObservationState,
    projection: TradeTicks,
}

impl TestTradeTicks {
    fn request_rebase(&mut self) {
        self.observation.interrupt(CounterIssue::ContinuityLost);
        self.projection.request_rebase();
    }

    fn ingest(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        calendar: (&ExchangeCalendar, &str),
    ) -> Result<Option<nautilus_model::data::TradeTick>> {
        match self.observation.observe(snapshot, instrument, calendar)? {
            Some(observed) => self.projection.consume(
                snapshot, observed, auction_trade(snapshot, observed, instrument, calendar),
                instrument,
            ),
            None => Ok(None),
        }
    }
}

#[test]
fn closing_tick_at_uncovered_midnight_uses_the_covered_phase_on_its_left() {
    let root = tempfile::tempdir().unwrap();
    let exchange_dir = root.path().join("SHFE");
    std::fs::create_dir(&exchange_dir).unwrap();
    let schedule = include_str!("../../test_data/trading-calendar/SHFE/schedule.toml")
        .replace("end = 23:00:00", "end = 00:00:00, end_day_offset = 1")
        .replace("valid_until = 2027-01-01", "valid_until = 2027-02-01");
    std::fs::write(exchange_dir.join("schedule.toml"), schedule).unwrap();
    std::fs::write(
        exchange_dir.join("2026.toml"),
        r#"
schema_version = 1
exchange = "SHFE"
coverage_start = 2026-10-08
coverage_end = 2026-10-08
days = [{date = 2026-10-08}]
"#,
    )
    .unwrap();
    std::fs::write(
        exchange_dir.join("2027.toml"),
        r#"
schema_version = 1
exchange = "SHFE"
coverage_start = 2027-01-04
coverage_end = 2027-01-04
days = [{date = 2027-01-04, night = 2026-10-08}]
"#,
    )
    .unwrap();
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut trades = TestBarObservations::default();
    let before = trade_snapshot("20261008", "20270104", "23:59:59", 20, 100);
    let close = trade_snapshot("20261009", "20270104", "00:00:00", 21, 101);
    let after = trade_snapshot("20261009", "20270104", "00:00:01", 22, 102);
    let ingest = |trades: &mut TestBarObservations, raw| {
        trades.ingest_with_calendar(
            &TimedSnapshot::new(raw, &instrument).unwrap(),
            &instrument,
            exchange,
            "RB",
        )
    };
    assert!(exchange.session_at("RB", close.received).is_err());
    // Exact closure is not permission to initialize or resume an
    // unobserved phase at an unknown calendar boundary.
    let mut unanchored = TestBarObservations::default();
    assert!(ingest(&mut unanchored, &close).is_err());
    let mut interrupted = TestBarObservations::default();
    assert!(ingest(&mut interrupted, &before).unwrap().is_some());
    interrupted.disconnected();
    assert!(ingest(&mut interrupted, &close).is_err());
    let mut conflicting = TestBarObservations::default();
    assert!(ingest(&mut conflicting, &before).unwrap().is_some());
    let wrong_day = trade_snapshot("20261009", "20270105", "00:00:00", 21, 101);
    assert!(ingest(&mut conflicting, &wrong_day).is_err());

    assert!(ingest(&mut trades, &before).unwrap().is_some());
    let close = ingest(&mut trades, &close).unwrap().unwrap();
    assert_eq!(close.timestamp, close.session.end);
    assert!(matches!(
        close.activity,
        bar_observation::BarActivity::Trade { quantity: 1, .. }
    ));
    assert!(ingest(&mut trades, &after).is_err());
}


fn ingest_calendar_days(
    bars: &mut BarSeries,
    instrument: &FuturesContract,
    exchange: &ExchangeCalendar,
    days: &[&str],
) -> (UnixNanos, u64) {
    use bar_observation::{BarActivity, BarObservation};
    use observation::AuctionTrade;

    let mut last_close = 0;
    let mut quantity = 0;
    for (index, day) in days.iter().enumerate() {
        let day = day.parse::<Date>().unwrap();
        let phases = exchange.sessions("RB", day).unwrap();
        let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
        let price = Price::from_decimal_dp(Decimal::from(100 + index as u64), 0).unwrap();
        let low = Price::from_decimal_dp(Decimal::from(90 + index as u64), 0).unwrap();
        let high = Price::from_decimal_dp(Decimal::from(120 - index as u64), 0).unwrap();
        for phase in phases.iter().filter(|phase| phase.is_continuous()) {
            let (session, _) = plan.session_for_phase(phase).unwrap();
            for timestamp in (session.start..session.end).step_by(bar_schedule::MINUTE as usize) {
                let auction = plan.is_first(session) && timestamp == session.start;
                bars.ingest_planned(
                    BarObservation {
                        open_interest: Some(200),
                        session,
                        timestamp,
                        received: (timestamp).into(),
                        activity: BarActivity::Trade { price, quantity: 1 },
                        continuity_evidence: None,
                        opening_prefix_verified: auction,
                        opening_auction: auction.then(|| AuctionTrade {
                            price: Price::from("101"),
                            quantity: 1,
                        }),
                        day_extrema: Some((low, high)),
                    },
                    &plan,
                    exchange,
                    "RB",
                    instrument,
                )
                .unwrap();
                quantity += 1 + u64::from(auction);
            }
            bars.ingest_planned(
                BarObservation {
                    open_interest: Some(555),
                    session,
                    timestamp: session.end,
                    received: (session.end).into(),
                    activity: BarActivity::NoTrade,
                    continuity_evidence: None,
                    opening_prefix_verified: false, opening_auction: None,
                    day_extrema: Some((low, high)),
                },
                &plan, exchange, "RB", instrument,
            ).unwrap();
            last_close = session.end;
        }
    }
    (UnixNanos::new(last_close), quantity)
}

// Exercise the production projection entry, not a test-only counter
// adapter. Source wall time is explicit; monotonic timestamps are
// controlled relative to adoption, without sleeping or a native SDK.
fn worker_test_frame<Receipt>(day: &str, time: &str, volume: i32, at: Receipt) -> RawMarketData<Receipt> {
    let mut raw = raw_input_at(at);
    raw.action_day = day.into();
    raw.trading_day = day.into();
    raw.update_time = time.into();
    raw.update_millis = 0;
    raw.volume = volume;
    raw.turnover = Some(f64::from(volume) * 31_000.0);
    raw.bids = [CtpMarketDataLevel { price: None, volume: 0 }; CTP_BOOK_LEVELS];
    raw.asks = raw.bids;
    raw.bids[0] = CtpMarketDataLevel { price: Some(3100.0), volume: 10 };
    raw.asks[0] = CtpMarketDataLevel { price: Some(3101.0), volume: 10 };
    raw.ts_init = trade_snapshot(day, day, time, volume, 3100).received;
    raw
}

#[test]
#[ignore = "fixed-input recording publication latency and allocation measurement"]
fn benchmark_strategy_recording_projection() {
    use std::{num::NonZeroUsize, time::Instant};
    use super::recording::recording_channel;
    const FRAMES: usize = 2048;

    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    for raw_subscription in [false, true] {
        #[cfg(feature = "hotpath-alloc")]
        let mut baseline = None;
        for enabled in [false, true] {
            let mut market = InstrumentData::new(instrument(), MarketCalendar::Borrowed(exchange));
            let mut desired = Subscriptions::default();
            desired.set_quotes(true).unwrap();
            desired.set_raw(raw_subscription).unwrap();
            let adopted = Instant::now();
            market.configure(desired, adopted);
            let (sender, receiver) = recording_channel(NonZeroUsize::new(8).unwrap());
            if enabled {
                market.recording = Some(sender);
            }
            let input = |index: usize| {
                let mut input = worker_test_frame(
                    "20261008", "09:00:01", index as i32,
                    adopted + Duration::from_nanos(index as u64 + 1),
                );
                input.bids[0].volume += (index % 2) as i32;
                input
            };
            let mut warm = |data| {
                std::hint::black_box(data);
                Ok(true)
            };
            market.process_frame_with_recording(input(0), Some(RecordingSnapshot::native), &mut warm).unwrap();
            if enabled {
                let _ = receiver.try_recv().unwrap();
            }
            let inputs = (1..=FRAMES).map(input).collect::<Vec<_>>();
            let mut outputs = [0, 0];
            let mut timings = Vec::with_capacity(FRAMES);
            #[cfg(feature = "hotpath-alloc")]
            let mut allocations = crate::hotpath_alloc::Counts::default();
            for input in inputs {
                let run = || market.process_frame_with_recording(input, Some(RecordingSnapshot::native), |data| {
                    match std::hint::black_box(data) {
                        Data::Quote(_) => outputs[0] += 1,
                        Data::Custom(_) => outputs[1] += 1,
                        _ => panic!("unexpected output"),
                    }
                    Ok(true)
                }).unwrap();
                let start = Instant::now();
                #[cfg(feature = "hotpath-alloc")]
                {
                    let (accepted, counts) = crate::hotpath_alloc::measure(run);
                    assert!(accepted);
                    allocations.add(counts);
                }
                #[cfg(not(feature = "hotpath-alloc"))]
                assert!(run());
                timings.push(start.elapsed().as_nanos());
                if enabled {
                    assert!(matches!(receiver.try_recv().unwrap(), RecordingEvent::Snapshot(_)));
                }
            }
            assert_eq!(outputs, [FRAMES, if raw_subscription { FRAMES } else { 0 }]);
            assert!(receiver.first_dropped_at().is_none());
            timings.sort_unstable();
            println!("RECORDING_PROJECTION raw={raw_subscription} enabled={enabled} samples={FRAMES} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
                timings[FRAMES / 2], timings[FRAMES * 95 / 100], timings[FRAMES * 99 / 100], timings[FRAMES - 1]);
            #[cfg(feature = "hotpath-alloc")]
            {
                println!("RECORDING_ALLOC raw={raw_subscription} enabled={enabled} counts={}", serde_json::to_string(&allocations).unwrap());
                if enabled {
                    let baseline: crate::hotpath_alloc::Counts = baseline.unwrap();
                    assert_eq!(allocations.alloc_calls, baseline.alloc_calls);
                    assert_eq!(allocations.alloc_bytes, baseline.alloc_bytes);
                    assert_eq!(allocations.realloc_calls, baseline.realloc_calls);
                } else {
                    baseline = Some(allocations);
                }
            }
        }
    }
}

// Exercise the production projection state across repeated subscription
// generation changes and the same disconnect boundary used by run_md.
// This is synthetic; it does not establish native SDK failover behavior.
#[test]
#[ignore = "release-mode subscription lifecycle soak"]
fn soak_data_subscription_lifecycle() {
    use nautilus_model::enums::BookAction;
    const CYCLES: usize = 240;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let one = test_bar_type(instrument.id, "1-MINUTE");
    let five = test_bar_type(instrument.id, "5-MINUTE");
    let p1 = bars::period(one, instrument.id).unwrap();
    let p5 = bars::period(five, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_quotes(true).unwrap();
    desired.set_bar(one, p1, true, false).unwrap();
    market.configure(desired.clone(), 0);

    let mut sequence = 0_u64;
    let mut volume = 100_i32;
    let mut last_bar = BTreeMap::new();
    let mut max_pending = 0;
    let mut switches = 0;
    let started = std::time::Instant::now();

    fn step(
        market: &mut InstrumentData<'_, u64>,
        sequence: &mut u64,
        volume: &mut i32,
        last_bar: &mut BTreeMap<BarType, UnixNanos>,
        max_pending: &mut usize,
    ) -> Vec<Data> {
        *sequence += 1;
        *volume += 1;
        let time = format!("09:{:02}:{:02}", *sequence / 60, *sequence % 60);
        let mut raw = worker_test_frame("20261008", &time, *volume, *sequence);
        raw.bids[0].volume = 10 + *sequence as i32;
        let now = raw.ts_init;
        let mut output = Vec::new();
        let mut sink = |event: Data| -> Result<bool> {
            if let Data::Bar(bar) = &event
                && let Some(previous) = last_bar.insert(bar.bar_type, bar.ts_event)
            {
                assert!(bar.ts_event > previous, "published Bar reopened or duplicated");
            }
            output.push(event);
            Ok(true)
        };
        while let Some(deadline) = market.next_deadline().filter(|d| *d < now.as_u64()) {
            let at = UnixNanos::new(deadline);
            assert!(market.close_due(at, at, &mut sink).unwrap());
        }
        assert!(market.process_frame(raw, &mut sink).unwrap());
        assert!(market.close_due(now, now, &mut sink).unwrap());
        for (_, series) in market.bars.values() {
            let (pending, _) = series.pending_storage();
            *max_pending = (*max_pending).max(pending);
            assert!(pending <= 2);
        }
        output
    }

    let trade_sizes = |output: &[Data]| output.iter().filter_map(|event| {
        if let Data::Trade(tick) = event { Some(tick.size) } else { None }
    }).collect::<Vec<_>>();
    let has_quote = |output: &[Data]| output.iter().any(|event| matches!(event, Data::Quote(_)));
    let has_clear = |output: &[Data]| output.iter().any(|event| match event {
        Data::BookDeltas(book) => book.deltas.iter().any(|delta| delta.action == BookAction::Clear),
        _ => false,
    });

    for cycle in 0..CYCLES {
        if cycle > 0 && cycle % 16 == 0 {
            // True session gap: never allocate its accumulated volume
            // to the first newly admitted observation.
            market.disconnected();
            assert!(market.admitted_after.is_empty());
            volume += 50;
            switches += 1;
            market.configure(desired.clone(), sequence);
        }
        let native = desired.native_instance;
        let quote = desired.quotes.unwrap();
        let stable_bar = desired.bars[&one].instance;
        let stable_admission = market.admitted_after[&stable_bar];

        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
        desired.set_bar(five, p5, true, false).unwrap();
        market.configure(desired.clone(), sequence);
        let trade = desired.trade_ticks.unwrap();
        let delta = desired.book_deltas.unwrap().instance;
        let churn_bar = desired.bars[&five].instance;
        assert_eq!(market.admitted_after.len(), 5);
        assert_eq!(desired.native_instance, native);
        assert_eq!(market.admitted_after[&stable_bar], stable_admission);

        let first = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
        assert!(has_quote(&first));
        assert!(trade_sizes(&first).is_empty());
        assert!(has_clear(&first));
        let second = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
        assert_eq!(trade_sizes(&second), vec![Quantity::from(1)]);
        assert!(!has_clear(&second));

        // Change only Quote generation; the Trade and 1m Bar consumer
        // retain their admission boundaries and their projection state.
        desired.set_quotes(false).unwrap();
        desired.set_quotes(true).unwrap();
        market.configure(desired.clone(), sequence);
        assert!(!market.admitted_after.contains_key(&quote));
        assert_eq!(desired.trade_ticks, Some(trade));
        assert_eq!(market.admitted_after[&stable_bar], stable_admission);
        assert_eq!(desired.native_instance, native);
        let third = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
        assert!(has_quote(&third));
        assert_eq!(trade_sizes(&third), vec![Quantity::from(1)]);
        assert!(!has_clear(&third));

        desired.set_trades(false).unwrap();
        desired.set_book(BookChannel::Deltas, None).unwrap();
        desired.set_bar(five, p5, false, false).unwrap();
        market.configure(desired.clone(), sequence);
        assert_eq!(market.admitted_after.len(), 2);
        assert_eq!(market.bars.len(), 1);
        for instance in [trade, delta, churn_bar] {
            assert!(!market.admitted_after.contains_key(&instance));
        }
        assert_eq!(market.admitted_after[&stable_bar], stable_admission);
        let fourth = step(&mut market, &mut sequence, &mut volume, &mut last_bar, &mut max_pending);
        assert!(has_quote(&fourth));
        assert!(trade_sizes(&fourth).is_empty());
        assert!(!fourth.iter().any(|event| matches!(event, Data::BookDeltas(_))));

        if (cycle + 1) % 24 == 0 {
            desired.set_quotes(false).unwrap();
            desired.set_bar(one, p1, false, false).unwrap();
            market.configure(desired.clone(), sequence);
            assert!(market.admitted_after.is_empty());
            assert!(market.bars.is_empty());
            assert!(market.next_deadline().is_none());
            assert!(desired.native_instance.is_none());
            desired.set_quotes(true).unwrap();
            desired.set_bar(one, p1, true, false).unwrap();
            market.configure(desired.clone(), sequence);
            assert_ne!(desired.native_instance, native);
            assert_eq!(market.admitted_after.len(), 2);
        }
    }
    assert_eq!(sequence, (CYCLES * 4) as u64);
    println!("DATA_SUBSCRIPTION_SOAK cycles={CYCLES} frames={sequence} session_interruptions={switches} max_pending_per_series={max_pending} elapsed_ns={}", started.elapsed().as_nanos());
}

// Exercise persistent market state without a preloaded historical
// stream, Core Cache, or retained output vector. Synthetic business
// days, not an exchange schedule or a real-time latency measurement.
#[test]
#[ignore = "release-mode streaming data soak"]
fn soak_data_projection_state() {
    run_projection_soak::<false>();
}

#[test]
#[ignore = "release-mode streaming CtpBar soak"]
fn soak_ctp_bar_projection_state() {
    run_projection_soak::<true>();
}

fn run_projection_soak<const EXTENDED: bool>() {
    use jiff::{Span, civil::{Date, Weekday}};
    use nautilus_common::{cache::{Cache, CacheConfig}, clock::VirtualClock};
    use nautilus_data::engine::DataEngine;
    use std::{fmt::Write, time::Instant};
    const CONTRACTS: usize = 12;
    const DAYS: usize = 20;
    const SECONDS: usize = 3600;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("SHFE");
    std::fs::create_dir(&directory).unwrap();
    let dates: Vec<_> = Date::new(2026, 10, 1).unwrap()
        .series(Span::new().days(1))
        .filter(|date| !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday))
        // Include one following business day to prove the final
        // measured civil day's night coverage. Closed civil dates
        // alone do not establish the next business day's night.
        .take(DAYS + 1).collect();
    let mut annual = String::from(
        "schema_version = 1\nexchange = \"SHFE\"\ncoverage_start = 2026-09-30\ncoverage_end = 2026-10-31\ndays = [\n"
    );
    for date in &dates {
        writeln!(annual, "{{ date = {date} }},").unwrap();
    }
    annual.push(']');
    std::fs::write(directory.join("2026.toml"), annual).unwrap();
    std::fs::write(directory.join("schedule.toml"), r#"
schema_version = 1
exchange = "SHFE"
timezone = "Asia/Shanghai"
[schedules.SOAK]
day = [
    { start = 08:59:00, end = 09:00:00, phase = "auction_matching" },
    { start = 09:00:00, end = 10:00:00, phase = "continuous" },
]
[[assignments]]
schedule = "SOAK"
products = ["RB"]
valid_from = 2026-01-01
valid_until = 2027-01-01
"#).unwrap();
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    for &date in dates.iter().take(DAYS) {
        exchange.validate_coverage("RB", date, date)
            .unwrap_or_else(|error| panic!("soak calendar coverage for {date}: {error}"));
    }
    let mut core = EXTENDED.then(|| {
        nautilus_common::msgbus::MessageBus::new(
            nautilus_model::identifiers::TraderId::from("TRADER-001"),
            nautilus_core::UUID4::new(),
            None,
            None,
        )
        .register_message_bus();
        let cache = Rc::new(RefCell::new(Cache::new(
            Some(CacheConfig { bar_capacity: 32, data_capacity: 32, ..Default::default() }),
            None,
        )));
        let engine = DataEngine::new(Rc::new(RefCell::new(VirtualClock::new())), cache.clone(), None);
        (engine, cache)
    });
    let mut markets: Vec<_> = (0..CONTRACTS).map(|i| {
        let instrument = shfe_test_instrument(&format!("rb27{:02}", i + 1));
        if let Some((engine, _)) = &mut core {
            engine.process_data(InstrumentAny::from(instrument.clone()).into());
        }
        let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_raw(true).unwrap();
        desired.set_quotes(true).unwrap();
        desired.set_trades(true).unwrap();
        desired.set_book(BookChannel::Depth, Some(CTP_BOOK_LEVELS)).unwrap();
        desired.set_book(BookChannel::Deltas, Some(CTP_BOOK_LEVELS)).unwrap();
        let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"]
            .map(|period| test_bar_type(market.instrument.id, period));
        for kind in kinds {
            let period = bars::period(kind, market.instrument.id).unwrap();
            desired.set_bar(kind, period, true, false).unwrap();
            if EXTENDED {
                desired.set_bar(kind, period, true, true).unwrap();
            }
        }
        market.configure(desired, 0);
        (market, kinds)
    }).collect();

    // Linux process-level RSS includes test harness, allocator retained
    // pages and calendar. Missing procfs is reported, not treated as 0.
    let memory = || {
        let status = std::fs::read_to_string("/proc/self/status").ok();
        let field = |key: &str| -> Option<u64> {
            status.as_deref()?.lines().find(|line| line.starts_with(key))?
                .split_whitespace().nth(1)?.parse().ok()
        };
        (field("VmRSS:"), field("VmHWM:"))
    };
    println!("DATA_SOAK initial contracts={CONTRACTS} days={DAYS} memory_kib={:?}", memory());
    let mut first_capacity = None;
    let mut sequence = 0_u64;
    for (day_index, date) in dates.into_iter().take(DAYS).enumerate() {
        let day = date.to_string().replace('-', "");
        let started = Instant::now();
        let mut counts = [[0_usize; 5]; CONTRACTS];
        let mut trade_volume = [0_u64; CONTRACTS];
        let mut published = [[[0_u64; 2]; 5]; CONTRACTS];
        let mut extensions = [[0_u64; 5]; CONTRACTS];
        let mut last_bar = [None; CONTRACTS];
        let mut max_pending = 0;
        let mut sink = |i: usize, kinds: &[BarType; 5], data: Data| -> Result<bool> {
            let price = 3100 + 10 * i as i32;
            if EXTENDED && let Data::Custom(custom) = &data
                && let Some(bar) = custom.data.as_any().downcast_ref::<CtpBar>()
            {
                let p = kinds.iter().position(|kind| *kind == bar.bar_type).unwrap();
                let width = [60, 300, 900, 1800, 3600][p];
                let final_frame = published[i][p][0] * width;
                assert_eq!(last_bar[i], Some(bar.bar()));
                assert_ne!(final_frame % 600, 0);
                assert_eq!(bar.open_interest, Quantity::from(100_000 + final_frame));
                extensions[i][p] += 1;
                core.as_mut().unwrap().0.process_data(data);
                return Ok(true);
            }
            match data {
                Data::Custom(_) => counts[i][0] += 1,
                Data::Quote(_) => counts[i][1] += 1,
                Data::Trade(tick) => {
                    counts[i][2] += 1;
                    assert_eq!(tick.price.as_decimal(), Decimal::from(price));
                    assert_eq!(tick.size, Quantity::from(1 + (i % 3) as u64));
                    trade_volume[i] += 1 + (i % 3) as u64;
                }
                Data::BookDepth(_) => counts[i][3] += 1,
                Data::BookDeltas(_) => counts[i][4] += 1,
                Data::Bar(bar) => {
                    let p = kinds.iter().position(|kind| *kind == bar.bar_type).unwrap();
                    let width = [60, 300, 900, 1800, 3600][p];
                    let volume = width * (1 + (i % 3) as u64);
                    assert!([bar.open, bar.high, bar.low, bar.close].iter()
                        .all(|p| p.as_decimal() == Decimal::from(price)));
                    assert_eq!(bar.volume, Quantity::from(volume));
                    published[i][p][0] += 1;
                    published[i][p][1] += volume;
                    if let Some((engine, _)) = &mut core {
                        last_bar[i] = Some(bar);
                        engine.process_data(bar.into());
                    }
                }
                _ => panic!("unexpected projection"),
            }
            Ok(true)
        };

        for index in 0..=SECONDS {
            let clock = if index == 0 { "08:59:00".to_owned() } else {
                format!("09:{:02}:{:02}", (index - 1) / 60, (index - 1) % 60)
            };
            for (i, (market, kinds)) in markets.iter_mut().enumerate() {
                sequence += 1;
                let price = 3100 + 10 * i as i32;
                let volume = (index * (1 + i % 3)) as i32;
                let mut raw = worker_test_frame(&day, &clock, volume, sequence);
                raw.sdk_instrument_id = market.instrument.raw_symbol.as_str().into();
                raw.last_price = Some(f64::from(price));
                raw.turnover = Some(f64::from(volume) * f64::from(price) * 10.0);
                if EXTENDED {
                    raw.open_interest = (index % 600 != 0).then_some(100_000.0 + index as f64);
                }
                for level in 0..CTP_BOOK_LEVELS {
                    raw.bids[level] = CtpMarketDataLevel {
                        price: Some(f64::from(price) - level as f64),
                        volume: if index == 0 { 9 } else { 10 + (index % 2) as i32 },
                    };
                    raw.asks[level] = CtpMarketDataLevel {
                        price: Some(f64::from(price) + 1.0 + level as f64), volume: 20,
                    };
                }
                let now = raw.ts_init;
                while let Some(deadline) = market.next_deadline().filter(|d| *d < now.as_u64()) {
                    let at = UnixNanos::new(deadline);
                    assert!(market.close_due(at, at, |data| sink(i, kinds, data)).unwrap());
                }
                assert!(market.process_frame(raw, |data| sink(i, kinds, data)).unwrap());
                for (_, series) in market.bars.values() {
                    let (pending, _) = series.pending_storage();
                    max_pending = max_pending.max(pending);
                    assert!(pending <= 2, "unbounded pending windows under timely stream");
                }
                assert!(market.close_due(now, now, |data| sink(i, kinds, data)).unwrap());
            }
        }
        let cutoff = trade_snapshot(&day, &day, "10:00:02", 0, 3100).received;
        for (i, (market, kinds)) in markets.iter_mut().enumerate() {
            assert!(market.close_due(cutoff, cutoff, |data| sink(i, kinds, data)).unwrap());
        }
        drop(sink);
        let mut capacity = 0;
        for (i, (market, kinds)) in markets.iter().enumerate() {
            let total = SECONDS as u64 * (1 + (i % 3) as u64);
            assert_eq!(counts[i], [SECONDS + 1, SECONDS + 1, SECONDS, SECONDS + 1, SECONDS + 1],
                "projection counts on {date} for {}", market.instrument.id);
            assert_eq!(trade_volume[i], total);
            assert_eq!(market.admitted_after.len(), 10);
            assert_eq!(market.bars.len(), 5);
            assert!(market.next_deadline().is_none());
            for (p, kind) in kinds.iter().enumerate() {
                assert_eq!(published[i][p], [[60,12,4,2,1][p], total]);
                let series = &market.bars.get(kind).unwrap().1;
                let (pending, reserved) = series.pending_storage();
                assert_eq!(pending, 0);
                capacity += reserved;
                let d = series.diagnostics();
                let gaps = [6, 6, 2, 2, 1][p];
                if let Some((_, cache)) = &core {
                    let expected = published[i][p][0] - gaps;
                    assert_eq!(extensions[i][p], expected);
                    assert_eq!(d.published_extensions, expected * (day_index + 1) as u64);
                    assert_eq!(d.missing_extensions, gaps * (day_index + 1) as u64);
                    let cache = cache.borrow();
                    assert_eq!(cache.bars(kind).unwrap().len(), (published[i][p][0] as usize * (day_index + 1)).min(32));
                    assert_eq!(cache.custom_data_count(&CtpBar::data_type(*kind)), (expected as usize * (day_index + 1)).min(32));
                }
                assert_eq!(d.published_quantity, u128::from(total) * (day_index + 1) as u128);
                assert_eq!(d.pending_quantity + d.late_quantity + d.unallocated_quantity + d.invalidated_quantity, 0);
            }
        }
        if let Some(first) = first_capacity {
            assert_eq!(capacity, first, "pending allocation capacity grew under repeated workload");
        } else {
            first_capacity = Some(capacity);
        }
        println!("DATA_SOAK day={} extended={EXTENDED} frames_total={sequence} extensions_today={} max_pending_per_series={max_pending} pending_capacity={capacity} elapsed_ns={} memory_kib={:?}",
            day_index + 1, extensions.iter().flatten().sum::<u64>(), started.elapsed().as_nanos(), memory());
    }
    assert_eq!(sequence, (CONTRACTS * DAYS * (SECONDS + 1)) as u64);
    println!("PASS data-soak contracts={CONTRACTS} days={DAYS} frames={sequence}");
}

// Benchmark the shared production market path, without SDK callback
// copying, queueing, DataPublisher or Core. Inputs are prebuilt; no real sleeps.
// This is a correctness-checked microbenchmark, not a live latency SLA.
#[test]
#[ignore = "release-mode data-path benchmark"]
fn benchmark_data_projection_profiles() {
    use std::hint::black_box;
    #[cfg(not(feature = "hotpath-alloc"))]
    use std::time::Instant;
    const FRAMES: usize = 3600;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"]
        .map(|period| test_bar_type(instrument.id, period));
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    for (profile, raw_on, book_on, trade_on, bars_on) in [
        ("raw", true, false, false, false),
        ("quote-book-trade", false, true, true, false),
        ("bars-5-periods", false, false, false, true),
        ("all-projections", true, true, true, true),
    ] {
        for round in 0..4 {
            let mut market = InstrumentData::<u64>::new(
                instrument.clone(), MarketCalendar::Borrowed(exchange),
            );
            let mut desired = Subscriptions::default();
            desired.set_raw(raw_on).unwrap();
            desired.set_quotes(book_on).unwrap();
            desired.set_trades(trade_on).unwrap();
            if book_on {
                desired.set_book(BookChannel::Depth, Some(CTP_BOOK_LEVELS)).unwrap();
                desired.set_book(BookChannel::Deltas, Some(CTP_BOOK_LEVELS)).unwrap();
            }
            if bars_on {
                for kind in kinds {
                    desired.set_bar(kind, bars::period(kind, instrument.id).unwrap(), true, false).unwrap();
                }
            }
            market.configure(desired, 0);
            let frame = |clock: &str, volume: i32, sequence: u64| {
                let mut raw = worker_test_frame("20261008", clock, volume, sequence);
                for index in 0..CTP_BOOK_LEVELS {
                    raw.bids[index] = CtpMarketDataLevel {
                        price: Some(3100.0 - index as f64),
                        volume: 10 + (volume % 2),
                    };
                    raw.asks[index] = CtpMarketDataLevel {
                        price: Some(3101.0 + index as f64), volume: 10,
                    };
                }
                raw
            };
            let inputs: Vec<_> = (0..FRAMES).map(|i| {
                let clock = format!("09:{:02}:{:02}", i / 60, i % 60);
                frame(&clock, (i + 1) as i32, i as u64 + 2)
            }).collect();
            // Start with a valid empty opening-auction baseline.
            assert!(market.process_frame(frame("08:59:00", 0, 1), |_| Ok(true)).unwrap());
            let mut counts = [0_usize; 5]; // raw, quote, trade, depth, deltas
            let mut volume_by_bar = BTreeMap::<BarType, (usize, Decimal)>::new();
            // In allocation mode exclude test sink's first map insertion
            // and constant Price construction; output destruction is included.
            #[cfg(feature = "hotpath-alloc")]
            if bars_on {
                for kind in kinds { volume_by_bar.insert(kind, (0, Decimal::ZERO)); }
            }
            #[cfg(feature = "hotpath-alloc")]
            let expected_price = Price::from("3100");
            let mut trade_volume = Decimal::ZERO;
            let mut sink = |data: Data| -> Result<bool> {
                match black_box(data) {
                    Data::Custom(_) => counts[0] += 1,
                    Data::Quote(_) => counts[1] += 1,
                    Data::Trade(tick) => {
                        counts[2] += 1;
                        trade_volume += tick.size.as_decimal();
                    }
                    Data::BookDepth(_) => counts[3] += 1,
                    Data::BookDeltas(_) => counts[4] += 1,
                    Data::Bar(bar) => {
                        let total = volume_by_bar.entry(bar.bar_type).or_default();
                        total.0 += 1;
                        total.1 += bar.volume.as_decimal();
                        #[cfg(feature = "hotpath-alloc")]
                        {
                            assert_eq!(bar.open, expected_price);
                            assert_eq!(bar.close, expected_price);
                        }
                        #[cfg(not(feature = "hotpath-alloc"))]
                        {
                            assert_eq!(bar.open, Price::from("3100"));
                            assert_eq!(bar.close, Price::from("3100"));
                        }
                    }
                    _ => panic!("unexpected market output"),
                }
                Ok(true)
            };
            #[cfg(not(feature = "hotpath-alloc"))]
            let mut samples = Vec::with_capacity(FRAMES);
            #[cfg(not(feature = "hotpath-alloc"))]
            let start = Instant::now();
            #[cfg(feature = "hotpath-alloc")]
            let mut allocations = crate::hotpath_alloc::Counts::default();
            for input in inputs {
                let receipt = input.ts_init;
                #[cfg(not(feature = "hotpath-alloc"))]
                let began = Instant::now();
                let process = || {
                // Strictly earlier deadline first; equal receipt
                // prefix is admitted before close, as in replay.
                while let Some(deadline) = market.next_deadline().filter(|d| *d < receipt.as_u64()) {
                    let deadline = UnixNanos::new(deadline);
                    assert!(market.close_due(deadline, deadline, &mut sink).unwrap());
                }
                assert!(market.process_frame(input, &mut sink).unwrap());
                assert!(market.close_due(receipt, receipt, &mut sink).unwrap());
                };
                #[cfg(feature = "hotpath-alloc")]
                {
                    let ((), counts) = crate::hotpath_alloc::measure(process);
                    allocations.add(counts);
                }
                #[cfg(not(feature = "hotpath-alloc"))]
                {
                    process();
                    samples.push(began.elapsed().as_nanos());
                }
            }
            let cutoff = at("10:00:02");
            while let Some(deadline) = market.next_deadline().filter(|d| *d <= cutoff.as_u64()) {
                let deadline = UnixNanos::new(deadline);
                assert!(market.close_due(deadline, deadline, &mut sink).unwrap());
            }
            #[cfg(not(feature = "hotpath-alloc"))]
            let elapsed = start.elapsed();
            drop(sink);
            assert!(market.next_deadline().is_none());
            assert_eq!(counts, [
                if raw_on { FRAMES } else { 0 },
                if book_on { FRAMES } else { 0 },
                if trade_on { FRAMES } else { 0 },
                if book_on { FRAMES } else { 0 },
                if book_on { FRAMES } else { 0 },
            ]);
            assert_eq!(trade_volume, Decimal::from(if trade_on { FRAMES as u64 } else { 0 }));
            assert_eq!(volume_by_bar.len(), if bars_on { kinds.len() } else { 0 });
            if bars_on {
                for (kind, count) in kinds.into_iter().zip([60, 12, 4, 2, 1]) {
                    assert_eq!(volume_by_bar.get(&kind), Some(&(count, Decimal::from(FRAMES as u64))));
                    let d = market.bars.get(&kind).unwrap().1.diagnostics();
                    assert_eq!(d.published_quantity, FRAMES as u128);
                    assert_eq!(d.pending_quantity + d.invalidated_quantity + d.late_quantity + d.unallocated_quantity, 0);
                }
            }
            #[cfg(feature = "hotpath-alloc")]
            crate::hotpath_alloc::report(&format!("data_projection_{profile}"), round, FRAMES, allocations);
            #[cfg(not(feature = "hotpath-alloc"))]
            {
            samples.sort_unstable();
            let percentile = |p: usize| samples[(samples.len() - 1) * p / 100];
            // Round zero is warm-up. No machine-specific speed gate.
            println!("DATA_BENCH profile={profile} round={round} frames={FRAMES} elapsed_ns={} frames_per_sec={:.0} p50_ns={} p95_ns={} p99_ns={} max_ns={} output_counts={counts:?}",
                elapsed.as_nanos(), FRAMES as f64 / elapsed.as_secs_f64(),
                percentile(50), percentile(95), percentile(99), samples[FRAMES - 1]);
            }
        }
    }
}

#[test]
fn shared_bar_plan_failure_replaces_stale_plan_without_interrupting_source_counter() {
    use observation::CounterChange;
    use bar_observation::BarActivity;
    let root = tempfile::tempdir().unwrap();
    let exchange_dir = root.path().join("SHFE");
    std::fs::create_dir(&exchange_dir).unwrap();
    // A valid calendar can describe a matching phase unsupported by
    // this Bar profile. Only the day without a night uses this template.
    let schedule = include_str!("../../test_data/trading-calendar/SHFE/schedule.toml")
        .replace("[[assignments]]", r#"
day_without_night = [
    { start = 09:00:00, end = 15:00:00, phase = "continuous" },
    { start = 15:00:00, end = 15:01:00, phase = "auction_matching" },
]
[[assignments]]"#);
    std::fs::write(exchange_dir.join("schedule.toml"), schedule).unwrap();
    // session_at requires full civil-date coverage, including the
    // possible evening session of the next business day. Extend the
    // fixture past the recovery date rather than treating its
    // unknown night as closed.
    let annual = include_str!("../../test_data/trading-calendar/SHFE/2026.toml")
        .replace("{ date = 2026-10-12, night = 2026-10-09 }", "{ date = 2026-10-12 }")
        .replace("coverage_end = 2026-10-13", "coverage_end = 2026-10-14")
        .replace("{ date = 2026-10-13, night = 2026-10-12 },",
            "{ date = 2026-10-13, night = 2026-10-12 },\n    { date = 2026-10-14, night = 2026-10-13 },");
    std::fs::write(exchange_dir.join("2026.toml"), annual).unwrap();
    let calendar = TradingCalendar::load(root.path()).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut state = MarketObservationState::default();
    let mut projection = BarObservationState::default();
    let context = (exchange, "RB");
    let row = |day, time, volume| {
        let mut frame = trade_snapshot(day, day, time, volume, 100);
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame
    };
    let mut failure = None;
    for (index, frame) in [
        row("20261009", "09:00:00", 10),
        row("20261009", "09:00:01", 11),
        row("20261012", "09:00:00", 20),
        row("20261012", "09:00:01", 22),
        row("20261013", "09:00:00", 30),
        row("20261013", "09:00:01", 33),
    ].into_iter().enumerate() {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, context)
            .unwrap_or_else(|error| panic!("source domain failed at fixture frame {index}: {error:#}"))
            .expect("fixture source frame must be admitted");
        let matched = auction_trade(&snapshot, observed, &instrument, context);
        let result = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB");
        match index {
            2 | 3 => {
                let message = result.err().expect("unsupported matching phase").to_string();
                assert!(message.contains("auction matching to end at its continuous open"));
                assert!(projection.plan().is_none(), "old successful plan is not a fallback");
                if let Some(previous) = &failure {
                    assert_eq!(&message, previous);
                }
                failure = Some(message);
                if index == 3 {
                    assert!(matches!(observed.change, CounterChange::Delta(delta) if delta.quantity == 2));
                }
            }
            _ => {
                let observation = result.unwrap().unwrap();
                assert!(projection.plan().is_some());
                match index {
                    0 | 4 => assert!(matches!(observation.activity, BarActivity::Rebase)),
                    1 => assert!(matches!(observation.activity, BarActivity::Trade { quantity: 1, .. })),
                    5 => assert!(matches!(observation.activity, BarActivity::Trade { quantity: 3, .. })),
                    _ => unreachable!(),
                }
            }
        }
    }
}

// Recorded-receipt replay of the production counter, projection and
// per-subscription admission. All requested series are adopted before
// the first captured frame; the recording contains no adoption events.
fn ingest_recorded_bar_frame(
    source: &mut TestBarObservations,
    series: &mut [(&str, BarSeries)],
    row: &MarketSnapshot,
    instrument: &FuturesContract,
    calendar: &ExchangeCalendar,
    product: &str,
) -> Result<()> {
    let snapshot = TimedSnapshot::new(row, instrument)?;
    let context = (calendar, product);
    let Some(observed) = source.observation.observe(&snapshot, instrument, context)? else {
        return Ok(());
    };
    if observed.current.is_none() {
        source.projection.interrupt();
        for (_, bars) in series.iter_mut() {
            bars.interrupt();
        }
    }
    let auction = auction_trade(&snapshot, observed, instrument, context);
    let observation = source.projection.consume(&snapshot, observed, auction, instrument, calendar, product)?;
    for (_, bars) in series {
        if let Some(accepted) = bars.admit_source(observed, observation)
            && let Some(plan) = source.plan()
        {
            bars.ingest_planned(accepted, plan, calendar, product, instrument)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a recorded quote capture and CSV output; RB2709 additionally requires a recorded contract definition"]
fn export_rb2701_wh6_replay() -> Result<()> {
    use std::{
        env, fs,
        io::{BufRead, BufReader, BufWriter, Write},
        path::Path,
    };

    let capture = env::var_os("CTP_WH6_CAPTURE").context("set CTP_WH6_CAPTURE")?;
    let output = env::var_os("CTP_WH6_CSV").context("set CTP_WH6_CSV")?;
    let day = env::var("CTP_WH6_TRADING_DAY").context("set CTP_WH6_TRADING_DAY")?;
    let trading_day = Date::strptime("%Y%m%d", &day)?;
    let calendar_bars = env::var("CTP_WH6_CALENDAR_BARS").as_deref() == Ok("1");
    let last_day = env::var("CTP_WH6_LAST_TRADING_DAY").unwrap_or_else(|_| day.clone());
    let end_day = Date::strptime("%Y%m%d", &last_day)?;
    ensure!(
        end_day >= trading_day,
        "reversed CTP replay trading-day range"
    );
    ensure!(
        calendar_bars || end_day == trading_day,
        "intraday export requires one trading day"
    );
    let calendar = TradingCalendar::load(Path::new("config/calendar"))?;
    let exchange = calendar
        .exchange(CtpExchange::Shfe)
        .context("missing SHFE calendar")?;
    // Keep the historical RB2701 fixture and command unchanged.
    // Never assign RB2701's activation/expiration dates to RB2709.
    let symbol = env::var("CTP_WH6_INSTRUMENT").unwrap_or_else(|_| "rb2701".to_owned());
    ensure!(matches!(symbol.as_str(), "rb2701" | "rb2709"), "unsupported recorded replay symbol");
    let instrument = if symbol == "rb2701" {
        instrument()
    } else {
        let metadata = env::var_os("CTP_WH6_INSTRUMENT_CAPTURE")
            .context("set CTP_WH6_INSTRUMENT_CAPTURE to a completed CTP read-only instrument query log")?;
        let mut definition = None;
        let mut query_id = None;
        let mut completed = false;
        for line in BufReader::new(fs::File::open(metadata)?).lines() {
            let event: Value = serde_json::from_str(&line?)?;
            if event["kind"] != "instrument" || event["domain"] != "Trader" {
                continue;
            }
            let raw = &event["data"];
            let id = event["request_id"].as_i64().context("missing instrument query request ID")?;
            if raw["InstrumentID"] == symbol.as_str() {
                ensure!(event["error_id"].as_i64().unwrap_or(0) == 0, "instrument query error");
                ensure!(definition.is_none(), "duplicate replay contract definitions");
                query_id = Some(id);
                definition = Some(raw.clone());
            }
            if query_id == Some(id) {
                ensure!(event["error_id"].as_i64().unwrap_or(0) == 0, "instrument query error");
                if event["is_last"] == true {
                    completed = true;
                }
            }
        }
        ensure!(completed, "no completed replay instrument query");
        let raw = definition.context("missing replay contract definition")?;
        let field = |name: &str| -> Result<&str> {
            raw[name].as_str().with_context(|| format!("missing instrument field {name}"))
        };
        ensure!(field("ExchangeID")? == "SHFE" && field("ProductID")?.eq_ignore_ascii_case("rb"),
            "unexpected replay instrument identity");
        parse_future(CtpInstrument {
            instrument_id: field("InstrumentID")?,
            exchange_id: field("ExchangeID")?,
            product_id: field("ProductID")?,
            product_class: field("ProductClass")?,
            // Historical fixture lacks delivery fields; explicit rb2701 fixture contract.
            delivery_year: 2027,
            delivery_month: 1,
            open_date: field("OpenDate")?,
            expire_date: field("ExpireDate")?,
            volume_multiple: raw["VolumeMultiple"].as_i64().context("missing VolumeMultiple")?.try_into()?,
            price_tick: field("PriceTick")?.parse()?,
        }, 0.into(), 0.into())?
    };
    exchange.sessions("RB", trading_day)?;
    let mut snapshots = TestBarObservations::default();
    let periods: &[(&str, &str)] = if calendar_bars {
        &[("1-DAY", "1-DAY"), ("1-WEEK", "1-WEEK")]
    } else {
        &[("1", "1-MINUTE"), ("5", "5-MINUTE"), ("15", "15-MINUTE"),
          ("30", "30-MINUTE"), ("60", "1-HOUR")]
    };
    let mut series = periods
        .iter()
        .map(|&(label, period)| {
            let bar_type = test_bar_type(instrument.id, period);
            (
                label,
                BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap()),
            )
        })
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    let drain = |series: &mut [(&'static str, BarSeries)],
                 now: UnixNanos,
                 rows: &mut Vec<_>|
     -> Result<()> {
        for (label, series) in series {
            while series
                .deadline()
                .is_some_and(|deadline| deadline <= now.as_u64())
            {
                if let Some(bar) = series.close(now, &instrument)? {
                    rows.push((*label, bar));
                }
            }
        }
        Ok(())
    };
    let mut previous = UnixNanos::default();
    let mut count = 0;
    for line in BufReader::new(fs::File::open(capture)?).lines() {
        let event: Value = serde_json::from_str(&line?)?;
        let raw = &event["data"];
        if event["kind"] != "quote_snapshot"
            || raw["InstrumentID"] != instrument.raw_symbol.as_str()
        {
            continue;
        }
        let source_day = raw["TradingDay"].as_str().context("missing TradingDay")?;
        if source_day < day.as_str() || source_day > last_day.as_str() {
            continue;
        }
        let mut row = trade_snapshot(
            raw["ActionDay"].as_str().context("missing ActionDay")?,
            source_day,
            raw["UpdateTime"].as_str().context("missing UpdateTime")?,
            raw["Volume"]
                .as_i64()
                .context("missing Volume")?
                .try_into()?,
            0,
        );
        row.instrument_id = instrument.id;
        // Preserve missing/non-representable prices as unavailable,
        // rather than aborting an otherwise useful zero-counter frame.
        row.last_price = raw["LastPrice"].as_str().and_then(|price| price.parse().ok());
        if let Some(exchange_id) = raw["ExchangeID"].as_str().filter(|value| !value.is_empty()) {
            ensure!(exchange_id == "SHFE", "unexpected replay quote exchange");
        }
        row.update_millis = raw["UpdateMillisec"]
            .as_i64()
            .context("missing UpdateMillisec")?
            .try_into()?;
        row.turnover = raw["Turnover"]
            .as_str()
            .and_then(|amount| amount.parse().ok());
        row.day_high = raw["HighestPrice"]
            .as_str()
            .and_then(|price| price.parse().ok());
        row.day_low = raw["LowestPrice"]
            .as_str()
            .and_then(|price| price.parse().ok());
        row.received = UnixNanos::new(
            event["received_ns"]
                .as_str()
                .context("missing receipt timestamp")?
                .parse()?,
        );
        ensure!(
            row.received >= previous,
            "quote receipt times are out of order"
        );
        previous = row.received;
        count += 1;
        drain(&mut series, row.received, &mut rows)?;
        ingest_recorded_bar_frame(
            &mut snapshots, &mut series, &row, &instrument, exchange, "RB",
        )?;
    }
    ensure!(count > 0, "no matching {symbol} snapshots for {trading_day}");
    // Let the publication grace period expire without extending market-data coverage.
    drain(
        &mut series,
        UnixNanos::new(previous.as_u64() + bars::CLOSE_DELAY),
        &mut rows,
    )?;
    rows.sort_unstable_by_key(|(period, bar)| (*period, bar.ts_event));
    let mut csv = BufWriter::new(fs::File::create_new(output)?);
    let column = if calendar_bars {
        "period"
    } else {
        "period_minutes"
    };
    writeln!(
        csv,
        "instrument,trading_day,{column},end,open,high,low,close,volume"
    )?;
    let timezone = get_timezone("Asia/Shanghai")?;
    for (period, bar) in rows {
        let timestamp = jiff::Timestamp::from_nanosecond(i128::from(bar.ts_event.as_u64()))?;
        let close_day = if calendar_bars {
            timezone.to_datetime(timestamp).date()
        } else {
            trading_day
        };
        writeln!(
            csv,
            "{},{close_day},{period},{timestamp},{},{},{},{},{}",
            instrument.id, bar.open, bar.high, bar.low, bar.close, bar.volume,
        )?;
    }
    csv.flush()?;
    Ok(())
}



#[cfg(feature = "md-store")]
#[path = "history_tests.rs"]
mod ctp_bar_core;

#[path = "bar_benchmark.rs"]
mod ctp_bar_bench;
