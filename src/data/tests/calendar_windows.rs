//! Calendar geometry, Bar period admission and contract/window boundaries.

use super::*;

#[test]
fn calendar_resolves_the_night_session_before_accepting_the_ctp_trading_day() {
    let calendar = test_calendar();
    let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let wrong = trade_snapshot("20261008", "20261008", "21:30:00", 20, 100);
    let right = trade_snapshot("20261008", "20261009", "21:30:00", 20, 100);
    let closed = trade_snapshot("20261010", "20261010", "09:30:00", 20, 100);
    let malformed = trade_snapshot("20261008", "2026100X", "21:30:00", 20, 100);
    let mut trades = TestBarObservations::default();
    let error = trades
        .ingest_with_calendar(
            &TimedSnapshot::new(&wrong, &instrument).unwrap(),
            &instrument,
            calendar,
            "RB",
        )
        .err()
        .expect("wrong trading day must surface as an error");
    assert!(
        error
            .to_string()
            .contains("conflicts with calendar business day 2026-10-09")
    );
    assert!(
        trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&malformed, &instrument).unwrap(),
                &instrument,
                calendar,
                "RB",
            )
            .is_err()
    );
    let observation = trades
        .ingest_with_calendar(
            &TimedSnapshot::new(&right, &instrument).unwrap(),
            &instrument,
            calendar,
            "RB",
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        observation.session.trading_day,
        "2026-10-09".parse::<Date>().unwrap()
    );
    assert!(
        trades
            .ingest_with_calendar(
                &TimedSnapshot::new(&closed, &instrument).unwrap(),
                &instrument,
                calendar,
                "RB",
            )
            .unwrap()
            .is_none()
    );
}

#[rstest]
#[case("test_data/trading-calendar")]
#[case("config/calendar")]
fn calendar_bars_keep_volume_across_recesses_and_on_the_closing_tail(#[case] root: &str) {
    let calendar = TradingCalendar::load(std::path::Path::new(root)).unwrap();
    let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series =
        ["1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR"].map(|period| {
            let bar_type = test_bar_type(instrument.id, period);
            BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap())
        });
    let mut published: [Vec<nautilus_model::data::Bar>; 5] = Default::default();
    let mut normalized = TestBarObservations::default();
    let row =
        |time: &str, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    let mut baseline = row("08:59:00", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    let date = |time: &str| row(time, 0, 0).received;
    normalized
        .ingest_with_calendar(
            &TimedSnapshot::new(&baseline, &instrument).unwrap(),
            &instrument,
            calendar,
            "RB",
        )
        .unwrap();
    let mut volume = 0;
    for (start, end) in [(540, 615), (630, 690), (810, 900)] {
        // Include each exact segment-close snapshot once as well as the opening snapshot.
        for minute in start..=end {
            volume += 1;
            let time = format!("{:02}:{:02}:00", minute / 60, minute % 60);
            let price = match minute {
                615 => 130,
                630 => 90,
                690 => 140,
                900 => 150,
                600..615 => 110,
                _ => 100,
            };
            let snapshot = row(&time, volume, price);
            let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
            let observation = normalized
                .ingest_with_calendar(&input, &instrument, calendar, "RB")
                .unwrap()
                .unwrap();
            for (series, published) in series.iter_mut().zip(&mut published) {
                if let Some(bar) = series.close(snapshot.received, &instrument).unwrap() {
                    published.push(bar);
                }
                series.ingest_on_day(observation, normalized.plan().unwrap());
            }
            if minute < end {
                let tail_time = format!("{:02}:{:02}:59", minute / 60, minute % 60);
                let tail = row(&tail_time, volume, price);
                let input = TimedSnapshot::new(&tail, &instrument).unwrap();
                let observation = normalized
                    .ingest_with_calendar(&input, &instrument, calendar, "RB")
                    .unwrap().unwrap();
                assert!(matches!(observation.activity, bar_observation::BarActivity::NoTrade));
                for series in &mut series {
                    series.ingest_on_day(observation, normalized.plan().unwrap());
                }
            }
        }
    }
    for (series, published) in series.iter_mut().zip(&mut published) {
        while let Some(bar) = series.close(date("15:00:02"), &instrument).unwrap() {
            published.push(bar);
        }
        assert_eq!(
            published
                .iter()
                .map(|bar| bar.volume.as_decimal())
                .sum::<Decimal>(),
            Decimal::from(228)
        );
    }
    let [one, five, fifteen, thirty, hour] = published;
    assert_eq!([one.len(), five.len(), fifteen.len()], [225, 45, 15]);
    let check_ends = |bars: &[nautilus_model::data::Bar], expected: &[&str]| {
        assert_eq!(
            bars.iter().map(|bar| bar.ts_event).collect::<Vec<_>>(),
            expected.iter().map(|time| date(time)).collect::<Vec<_>>()
        );
    };
    check_ends(
        &thirty,
        &[
            "09:30:00", "10:00:00", "10:45:00", "11:15:00", "13:45:00", "14:15:00", "14:45:00",
            "15:00:00",
        ],
    );
    check_ends(&hour, &["10:00:00", "11:15:00", "14:15:00", "15:00:00"]);
    assert_eq!(thirty[2].high, Price::from("130"));
    assert_eq!(hour[1].high, Price::from("130"));
    assert_eq!(thirty.last().unwrap().close, Price::from("150"));
    assert_eq!(hour.last().unwrap().close, Price::from("150"));
    assert_eq!(thirty[2].volume.as_decimal(), Decimal::from(31));
    assert_eq!(hour[1].volume.as_decimal(), Decimal::from(61));
    assert_eq!(
        thirty.last().unwrap().volume.as_decimal(),
        Decimal::from(16)
    );
    assert_eq!(hour.last().unwrap().volume.as_decimal(), Decimal::from(46));
}

#[rstest]
#[case("09:00:59", 0, 1, "09:00:00", "09:01:00")]
#[case("09:00:59", 500, 1, "09:01:00", "09:02:00")]
#[case("10:14:59", 500, 1, "10:14:00", "10:15:00")]
#[case("10:15:00", 0, 1, "10:14:00", "10:15:00")]
#[case("10:14:59", 0, 30, "10:00:00", "10:45:00")]
#[case("10:30:00", 0, 30, "10:00:00", "10:45:00")]
#[case("10:30:00", 0, 15, "10:30:00", "10:45:00")]
fn located_segment_window_keeps_exact_recess_and_half_second_boundaries(
    #[case] clock: &str,
    #[case] millis: i32,
    #[case] minutes: u64,
    #[case] start: &str,
    #[case] end: &str,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let row = |time: &str| trade_snapshot("20261008", "20261008", time, 0, 100);
    let mut frame = row(clock);
    frame.update_millis = millis;
    let timestamp = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap().as_u64();
    let phase = phases.iter().find(|phase| phase.is_continuous()
        && (phase.start.as_u64()..=phase.end.as_u64()).contains(&timestamp)).unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let window = plan.window(session, timestamp, minutes * bar_schedule::MINUTE).unwrap();
    assert_eq!(window.start, row(start).received.as_u64());
    assert_eq!(window.end, row(end).received.as_u64());
}

#[rstest]
#[case(1)]
#[case(5)]
#[case(15)]
#[case(30)]
#[case(60)]
fn native_half_second_windows_are_monotone_on_observed_coordinate_domain(
    #[case] minutes: u64,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let day = "2026-10-09".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let step = bar_schedule::SECOND / 2;
    let width = minutes * bar_schedule::MINUTE;
    let mut previous = None;
    for phase in phases.iter().filter(|phase| phase.is_continuous()) {
        let (session, _) = plan.session_for_phase(phase).unwrap();
        for timestamp in (session.start..=session.end).step_by(step as usize) {
            let window = plan.window(session, timestamp, width).unwrap();
            assert!(window.start < window.end);
            assert!(window.start <= timestamp || window.start - timestamp == step);
            assert!(timestamp <= window.end);
            if let Some((start, end, elapsed)) = previous {
                assert!(window.start >= start && window.end >= end && window.elapsed >= elapsed,
                    "mapped window regressed at {timestamp} for {minutes}m");
            }
            previous = Some((window.start, window.end, window.elapsed));
        }
    }
}

#[test]
fn shfe_bar_attribution_moves_the_last_half_second_at_an_interior_minute() {
    let calendar = test_calendar();
    let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let mut trades = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    for (time, millis, volume, price) in [
        ("08:59:00", 0, 0, 99),
        ("09:00:00", 0, 1, 100),
        ("09:00:59", 0, 3, 101),
        ("09:00:59", 500, 8, 102),
        ("09:01:00", 0, 11, 103),
        ("09:01:59", 0, 13, 104),
    ] {
        let mut snapshot = row(time, volume, price);
        snapshot.update_millis = millis;
        snapshot.received = snapshot_timestamp(snapshot_datetime(&snapshot).unwrap()).unwrap();
        let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = trades
            .ingest_with_calendar(&input, &instrument, calendar, "RB")
            .unwrap()
        {
            bars.ingest_on_day(observation, trades.plan().unwrap());
        }
    }
    let publish_at = row("09:02:02", 0, 1).received;
    let first = bars.close(publish_at, &instrument).unwrap().unwrap();
    let second = bars.close(publish_at, &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event, row("09:01:00", 0, 1).received);
    assert_eq!(
        (first.close, first.volume.as_decimal()),
        (Price::from("101"), Decimal::from(3))
    );
    assert_eq!(second.ts_event, row("09:02:00", 0, 1).received);
    assert_eq!(
        (second.open, second.volume.as_decimal()),
        (Price::from("102"), Decimal::from(10))
    );

    let plan = trades.plan().unwrap();
    let mut before_recess = row("10:14:59", 0, 1);
    before_recess.update_millis = 500;
    let timestamp = snapshot_timestamp(snapshot_datetime(&before_recess).unwrap()).unwrap();
    let phase = calendar.session_at("RB", timestamp).unwrap().unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let closing = plan
        .window(session, timestamp.as_u64(), bar_schedule::MINUTE)
        .unwrap();
    assert_eq!(closing.end, row("10:15:00", 0, 1).received.as_u64());
}

#[rstest]
#[case("1-DAY", &["2026-10-09"], 346)]
#[case("2-DAY", &["2026-10-08", "2026-10-09"], 572)]
#[case("1-WEEK", &["2026-10-08", "2026-10-09"], 572)]
#[case("2-WEEK", &["2026-09-28", "2026-09-29", "2026-09-30", "2026-10-08", "2026-10-09"], 1490)]
fn calendar_bars_close_at_the_last_trading_session(
    #[case] period: &str,
    #[case] days: &[&str],
    #[case] expected_volume: u64,
) {
    let root = std::path::Path::new("config/calendar");
    let calendar = TradingCalendar::load(root).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, period);
    let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let (close, quantity) = ingest_calendar_days(&mut bars, &instrument, exchange, days);
    assert_eq!(quantity, expected_volume);
    assert_eq!(
        bars.deadline(),
        Some(close.as_u64() + bars::CLOSE_DELAY)
    );
    assert!(bars.close(close, &instrument).unwrap().is_none());
    let at = UnixNanos::new(bars.deadline().unwrap());
    let (bar, open_interest) = bars.close_at(at, at, &instrument).unwrap().unwrap();
    assert_eq!(open_interest, Some(555));
    assert_eq!(bar.ts_event, close);
    assert_eq!(bar.volume.as_decimal(), Decimal::from(expected_volume));
    let last_price = Decimal::from(99 + days.len() as u64);
    assert_eq!(
        [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
        [
            Decimal::from(101),
            Decimal::from(120),
            Decimal::from(90),
            last_price
        ],
    );
    assert!(bars.deadline().is_none());
}

#[rstest]
#[case::rebar("rb2701", "20261202", "20261203", ["22:13:25", "22:13:26"], [67915, 3079, 3068, 3082])]
#[case::bitumen("bu2701", "20261203", "20261204", ["22:38:25", "22:38:26"], [91711, 4382, 4344, 4407])]
#[case::hot_rolled_coil("hc2701", "20261203", "20261204", ["22:38:24", "22:38:25"], [84063, 3213, 3192, 3217])]
fn calendar_bar_uses_captured_day_extrema_without_repricing_the_minute(
    #[case] symbol: &str,
    #[case] action_day: &str,
    #[case] trading_day: &str,
    #[case] update_times: [&str; 2],
    #[case] values: [i32; 4],
) {
    use bar_observation::{BarActivity, BarObservation};

    let [first_time, second_time] = update_times;
    let [volume, last, low, high] = values;
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = shfe_test_instrument(symbol);
    let product = symbol
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_ascii_uppercase();
    let mut series = ["1-DAY", "1-MINUTE"].map(|period| {
        let bar_type = test_bar_type(instrument.id, period);
        BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap())
    });
    let price = |value: i32| Price::from_decimal_dp(value.into(), 0).unwrap();
    let trade_price = price(last);
    let mut trades = TestBarObservations::default();
    let mut ingest = |row: &MarketSnapshot| {
        let snapshot = TimedSnapshot::new(row, &instrument).unwrap();
        trades
            .ingest_with_calendar(&snapshot, &instrument, exchange, &product)
            .unwrap()
            .unwrap()
    };
    // SimNow snapshots with unchanged cumulative volume. The
    // captured range is replayed inside a controlled full-day sequence.
    let mut quote = trade_snapshot(action_day, trading_day, first_time, volume, last);
    quote.instrument_id = instrument.id;
    quote.day_high = Some(high.into());
    quote.day_low = Some(low.into());
    assert!(matches!(ingest(&quote).activity, BarActivity::Rebase));
    quote.update_time = second_time.into();
    quote.received = snapshot_timestamp(snapshot_datetime(&quote).unwrap()).unwrap();
    let captured = ingest(&quote);
    assert!(matches!(captured.activity, BarActivity::NoTrade));
    assert_eq!(captured.day_extrema, Some((price(low), price(high))));
    quote.day_low = Some((last + 1).into());
    assert_eq!(ingest(&quote).day_extrema, None);

    let phases = exchange
        .sessions(&product, captured.session.trading_day)
        .unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let mut quantity = 0_u64;
    let captured_minute = captured.timestamp / bar_schedule::MINUTE * bar_schedule::MINUTE;
    series[1].ingest_on_day(
        BarObservation {
            open_interest: None,
            timestamp: captured_minute,
            activity: BarActivity::Trade {
                price: trade_price,
                quantity: 1,
            },
            ..captured
        },
        &plan,
    );
    series[1].ingest_on_day(captured, &plan);
    series[1].ingest_on_day(
        BarObservation { timestamp: captured_minute + 59 * bar_schedule::SECOND, ..captured },
        &plan,
    );
    for phase in phases.iter().filter(|phase| phase.is_continuous()) {
        let (session, _) = plan.session_for_phase(phase).unwrap();
        for timestamp in (session.start..session.end).step_by(bar_schedule::MINUTE as usize) {
            series[0]
                .ingest_planned(
                    BarObservation {
                        open_interest: None,
                        session,
                        timestamp,
                        received: (timestamp).into(),
                        activity: BarActivity::Trade {
                            price: trade_price,
                            quantity: 1,
                        },
                        continuity_evidence: None,
                        opening_prefix_verified: false, opening_auction: None,
                        day_extrema: (timestamp == captured_minute)
                            .then(|| (price(low - 3), price(high + 3))),
                    },
                    &plan,
                    exchange,
                    &product,
                    &instrument,
                )
                .unwrap();
            quantity += 1;
            if timestamp == captured_minute {
                series[0]
                    .ingest_planned(captured, &plan, exchange, &product, &instrument)
                    .unwrap();
                // A synthetically changed LastPrice with unchanged volume
                // cannot replace a verified range around the actual trade.
                series[0]
                    .ingest_planned(
                        BarObservation {
                            open_interest: None,
                            day_extrema: Some((price(high + 1), price(high + 5))),
                            ..captured
                        },
                        &plan, exchange, &product, &instrument,
                    )
                    .unwrap();
            }
        }
        series[0].ingest_planned(
            BarObservation {
                open_interest: None,
                session,
                timestamp: session.end,
                received: (session.end).into(),
                activity: BarActivity::NoTrade,
                continuity_evidence: None,
                opening_prefix_verified: false, opening_auction: None,
                day_extrema: None,
            },
            &plan, exchange, &product, &instrument,
        ).unwrap();
    }
    let [daily, minute] = series.map(|mut bars| {
        let deadline = bars.deadline().unwrap();
        bars.close(deadline.into(), &instrument).unwrap().unwrap()
    });
    assert_eq!((daily.open, daily.close), (trade_price, trade_price));
    assert_eq!((daily.low, daily.high), (price(low), price(high)));
    assert_eq!(daily.volume.as_decimal(), Decimal::from(quantity));
    assert_eq!(
        (minute.open, minute.high, minute.low, minute.close),
        (trade_price, trade_price, trade_price, trade_price)
    );
    assert_eq!(minute.volume.as_decimal(), Decimal::ONE);
}

#[test]
fn calendar_bars_reject_missing_market_days_and_unverified_calendar_ranges() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, "2-DAY");
    let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let (close, _) = ingest_calendar_days(&mut bars, &instrument, exchange, &["2026-10-09"]);
    assert!(
        bars.close(
            UnixNanos::new(close.as_u64() + bars::CLOSE_DELAY),
            &instrument
        )
        .unwrap()
        .is_none()
    );

    let partial = test_calendar();
    let exchange = partial.exchange(CtpExchange::Shfe).unwrap();
    let day = "2026-10-12".parse().unwrap();
    let error = periods::CalendarWindow::new(
        periods::CalendarPeriod::Weeks(1),
        day,
        exchange,
        "RB",
        &instrument,
    )
    .err()
    .unwrap();
    assert!(
        error
            .to_string()
            .contains("outside known calendar coverage")
    );
}

#[test]
fn calendar_week_starts_with_the_friday_night_of_the_following_business_week() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let friday = "2026-10-09".parse().unwrap();
    let monday = "2026-10-12".parse().unwrap();
    let night_start = snapshot_timestamp("2026-10-09T21:00:00".parse().unwrap()).unwrap();
    let phase = exchange.session_at("RB", night_start).unwrap().unwrap();
    assert_eq!(phase.trading_day, monday);
    let plan = bar_schedule::BarDayPlan::new(exchange.sessions("RB", monday).unwrap()).unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let calendar_window = periods::CalendarWindow::new(
        periods::CalendarPeriod::Weeks(1),
        monday,
        exchange,
        "RB",
        &instrument,
    )
    .unwrap();
    assert!(!calendar_window.contains(friday));
    let window = calendar_window
        .window(session, night_start.as_u64())
        .unwrap();
    assert_eq!(window.start, night_start.as_u64());
    assert_eq!(window.elapsed, 0);
    let friday_close = snapshot_timestamp("2026-10-16T15:00:00".parse().unwrap()).unwrap();
    assert_eq!(window.end, friday_close.as_u64());
}

#[test]
fn a_front_gap_during_continuous_trading_discards_the_open_calendar_bar() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, "1-DAY");
    let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let mut trades = TestBarObservations::default();
    let row = |time, volume| trade_snapshot("20261008", "20261008", time, volume, 100);
    for snapshot in [row("08:59:00", 0), row("09:00:00", 1)] {
        let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = trades
            .ingest_with_calendar(&input, &instrument, exchange, "RB")
            .unwrap()
        {
            bars.ingest_planned(
                observation,
                trades.plan().unwrap(),
                exchange,
                "RB",
                &instrument,
            )
            .unwrap();
        }
    }
    assert!(bars.deadline().is_some());
    trades.disconnected();
    bars.interrupt();
    let raw = row("09:00:02", 4);
    let observation = trades
        .ingest_with_calendar(
            &TimedSnapshot::new(&raw, &instrument).unwrap(),
            &instrument,
            exchange,
            "RB",
        )
        .unwrap()
        .unwrap();
    assert!(matches!(
        observation.activity,
        bar_observation::BarActivity::Rebase
    ));
    bars.ingest_planned(
        observation,
        trades.plan().unwrap(),
        exchange,
        "RB",
        &instrument,
    )
    .unwrap();
    assert!(bars.deadline().is_none());
}

#[test]
fn calendar_day_groups_end_at_the_last_session_before_contract_expiry() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut instrument = instrument();
    instrument.expiration_ns =
        snapshot_timestamp("2026-10-08T23:59:59".parse().unwrap()).unwrap();
    let bar_type = test_bar_type(instrument.id, "2-DAY");
    let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let (close, _) = ingest_calendar_days(&mut bars, &instrument, exchange, &["2026-10-08"]);
    let bar = bars
        .close(
            UnixNanos::new(close.as_u64() + bars::CLOSE_DELAY),
            &instrument,
        )
        .unwrap()
        .unwrap();
    assert_eq!(bar.ts_event, close);
    assert_eq!(bar.volume.as_decimal(), Decimal::from(226));
}

// Historical non-calendar ReplayBars tests are archived; current consumers
// exercise sparse windows, rebase, auction admission and breaks.
#[rstest]
#[case("rb2701-XSGE.CTP", true)]
#[case("hc2701-XSGE.CTP", true)]
#[case("bu2701-XSGE.CTP", true)]
#[case("au2702-XSGE.CTP", false)]
#[case("rb2701-XDCE.CTP", false)]
fn minute_bar_accepts_only_the_supported_product_profiles(
    #[case] instrument: &str,
    #[case] supported: bool,
) {
    assert_eq!(
        bars::supports_instrument(instrument.parse().unwrap()),
        supported
    );
}

#[rstest]
#[case("hc2701", "HC")]
#[case("bu2701", "BU")]
fn minute_bar_uses_each_contracts_own_snapshots(#[case] symbol: &str, #[case] product: &str) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = shfe_test_instrument(symbol);
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let mut baseline = trade_snapshot("20261008", "20261008", "08:59:00", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    assert!(ingest_recorded_bar_frame(&mut source, &mut series, &baseline, &instrument, exchange, product).is_err());
    baseline.instrument_id = instrument.id;
    ingest_recorded_bar_frame(&mut source, &mut series, &baseline, &instrument, exchange, product).unwrap();
    let mut first = trade_snapshot("20261008", "20261008", "09:00:00", 5, 100);
    first.instrument_id = instrument.id;
    first.turnover = Some(Decimal::from(5000));
    ingest_recorded_bar_frame(&mut source, &mut series, &first, &instrument, exchange, product).unwrap();
    let cutoff = trade_snapshot("20261008", "20261008", "09:01:02", 5, 100).received;
    let bar = series[0].1.close(cutoff, &instrument).unwrap().unwrap();
    assert_eq!(bar.bar_type, kind);
    assert_eq!(bar.volume, Quantity::from(5));
}

#[rstest]
#[case("3-MINUTE", Some(180))]
#[case("12-MINUTE", Some(720))]
#[case("1-HOUR", Some(3600))]
#[case("2-HOUR", Some(7200))]
#[case("3-HOUR", Some(10800))]
#[case("1-SECOND", None)]
fn validates_bar_durations_from_the_nautilus_spec(
    #[case] period: &str,
    #[case] expected_seconds: Option<u64>,
) {
    let id = instrument().id;
    assert_eq!(
        bars::period(test_bar_type(id, period), id).ok(),
        expected_seconds.map(|seconds| BarPeriod::Intraday(seconds * bar_schedule::SECOND))
    );
}

#[test]
fn bar_day_plan_rejects_unmatched_auction_without_rewriting_calendar_semantics() {
    use crate::calendar::{TradingPhase, TradingSession};
    let day = "2026-10-08".parse().unwrap();
    let phase = |start: u64, end: u64, phase| TradingSession {
        trading_day: day, start: start.into(), end: end.into(), phase,
    };
    let matching = phase(10, 20, TradingPhase::AuctionMatching);
    let continuous = phase(30, 40, TradingPhase::Continuous);
    assert!(bar_schedule::BarDayPlan::new(&[matching, continuous]).is_err());
    let continuous = phase(20, 40, TradingPhase::Continuous);
    assert!(bar_schedule::BarDayPlan::new(&[matching, continuous]).is_ok());
    assert!(bar_schedule::BarDayPlan::new(&[]).is_err());
}

#[test]
fn failed_calendar_plan_remains_a_failure_on_the_same_day() {
    use bar_observation::{BarActivity, BarObservation};
    let instrument = instrument();
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let phase = phases.iter().find(|phase| phase.is_continuous()).unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let bar_type = test_bar_type(instrument.id, "1-DAY");
    let mut series = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let observation = BarObservation {
        open_interest: None,
        session, timestamp: session.start, received: session.start.into(), activity: BarActivity::NoTrade,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None, day_extrema: None,
    };
    for _ in 0..2 {
        assert!(series.ingest_planned(observation, &plan, exchange, "UNKNOWN", &instrument).is_err());
        assert!(!series.has_planned_window(day));
    }
}

#[rstest]
#[case(12, "10:12:00", "10:39:00")]
#[case(60, "10:00:00", "11:15:00")]
fn planned_periods_follow_compressed_business_day_not_session_reset(
    #[case] minutes: u64, #[case] expected_start: &str, #[case] expected_end: &str,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let timestamp = |time| trade_snapshot("20261008", "20261008", time, 0, 100).received;
    let reopen = timestamp("10:30:00");
    let phase = exchange.session_at("RB", reopen).unwrap().unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let window = plan.window(session, reopen.as_u64(), minutes * bar_schedule::MINUTE).unwrap();
    assert_eq!(window.start, timestamp(expected_start).as_u64());
    assert_eq!(window.end, timestamp(expected_end).as_u64());
}

// DCE Y is a diagnostic boundary candidate, not a public Bar profile.
#[rstest]
#[case(
    "rb2701-XSGE.CTP",
    Some(bar_schedule::BarBoundaryPolicy::ShfeHalfSecond),
    true
)]
#[case(
    "hc2701-XSGE.CTP",
    Some(bar_schedule::BarBoundaryPolicy::ShfeHalfSecond),
    true
)]
#[case(
    "bu2701-XSGE.CTP",
    Some(bar_schedule::BarBoundaryPolicy::ShfeHalfSecond),
    true
)]
#[case(
    "y2709-XDCE.CTP",
    Some(bar_schedule::BarBoundaryPolicy::OrdinaryMinute),
    false
)]
#[case(
    "Y2709-XDCE.CTP",
    Some(bar_schedule::BarBoundaryPolicy::OrdinaryMinute),
    false
)]
#[case("y2709-XSGE.CTP", None, false)]
#[case("rb2701-XDCE.CTP", None, false)]
#[case("m2709-XDCE.CTP", None, false)]
#[case("ma2709-XZCE.CTP", None, false)]
#[case("au2701-XSGE.CTP", None, false)]
#[case("y2713-XDCE.CTP", None, false)]
fn boundary_policy_and_production_admission_are_independent(
    #[case] id: &str,
    #[case] boundary: Option<bar_schedule::BarBoundaryPolicy>,
    #[case] admitted: bool,
) {
    use crate::bar_plan::bar_period::boundary_policy;
    let id: InstrumentId = id.parse().unwrap();
    assert_eq!(boundary_policy(id).ok(), boundary);
    assert_eq!(bars::supports_instrument(id), admitted);
    for period in ["1-MINUTE", "5-MINUTE", "1-HOUR", "1-DAY", "1-WEEK"] {
        assert_eq!(
            bars::period(test_bar_type(id, period), id).is_ok(),
            admitted
        );
    }
}

fn diagnostic_y_instrument() -> FuturesContract {
    // Synthetic contract metadata for the test, not an as-of definition.
    parse_future(
        CtpInstrument {
            instrument_id: "y2709",
            exchange_id: "DCE",
            product_id: "y",
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 9,
            open_date: "20260410",
            expire_date: "20270915",
            volume_multiple: 10,
            price_tick: Decimal::ONE,
        },
        0.into(),
        0.into(),
    )
    .unwrap()
}

#[rstest]
#[case(
    "2026-12-15T21:00:59.500",
    1,
    "2026-12-15T21:00:00",
    "2026-12-15T21:01:00"
)]
#[case(
    "2026-12-15T21:04:59.500",
    5,
    "2026-12-15T21:00:00",
    "2026-12-15T21:05:00"
)]
#[case(
    "2026-12-15T21:59:59.500",
    60,
    "2026-12-15T21:00:00",
    "2026-12-15T22:00:00"
)]
#[case(
    "2026-12-15T23:00:00",
    60,
    "2026-12-15T22:00:00",
    "2026-12-15T23:00:00"
)]
#[case(
    "2026-12-16T10:14:59.500",
    1,
    "2026-12-16T10:14:00",
    "2026-12-16T10:15:00"
)]
#[case("2026-12-16T10:15:00", 1, "2026-12-16T10:14:00", "2026-12-16T10:15:00")]
#[case(
    "2026-12-16T10:30:00",
    60,
    "2026-12-16T10:00:00",
    "2026-12-16T11:15:00"
)]
#[case(
    "2026-12-16T11:30:00",
    60,
    "2026-12-16T11:15:00",
    "2026-12-16T14:15:00"
)]
#[case(
    "2026-12-16T13:30:00",
    60,
    "2026-12-16T11:15:00",
    "2026-12-16T14:15:00"
)]
#[case(
    "2026-12-16T13:36:59.500",
    1,
    "2026-12-16T13:36:00",
    "2026-12-16T13:37:00"
)]
#[case(
    "2026-12-16T14:14:59.500",
    60,
    "2026-12-16T11:15:00",
    "2026-12-16T14:15:00"
)]
#[case(
    "2026-12-16T14:15:00",
    60,
    "2026-12-16T14:15:00",
    "2026-12-16T15:00:00"
)]
#[case(
    "2026-12-16T14:59:59.500",
    1,
    "2026-12-16T14:59:00",
    "2026-12-16T15:00:00"
)]
#[case(
    "2026-12-16T15:00:00",
    60,
    "2026-12-16T14:15:00",
    "2026-12-16T15:00:00"
)]
fn y_candidate_uses_ordinary_minutes_and_real_phase_closes(
    #[case] clock: &str,
    #[case] minutes: u64,
    #[case] start: &str,
    #[case] end: &str,
) {
    use crate::bar_plan::bar_period::boundary_policy;
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Dce).unwrap();
    let day = "2026-12-16".parse().unwrap();
    let phases = exchange.sessions("Y", day).unwrap();
    let id = diagnostic_y_instrument().id;
    let plan = bar_schedule::BarDayPlan::with_boundary_policy(phases, boundary_policy(id).unwrap())
        .unwrap();
    let at = |value: &str| snapshot_timestamp(value.parse().unwrap()).unwrap().as_u64();
    let timestamp = at(clock);
    let phase = phases
        .iter()
        .find(|phase| {
            phase.is_continuous()
                && (phase.start.as_u64()..=phase.end.as_u64()).contains(&timestamp)
        })
        .unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let window = plan
        .window(session, timestamp, minutes * bar_schedule::MINUTE)
        .unwrap();
    assert_eq!((window.start, window.end), (at(start), at(end)));
    assert!(window.start <= timestamp && timestamp <= window.end);
}

#[rstest]
#[case("2026-10-08", 225, 45, 4, 1)]
#[case("2026-12-16", 345, 69, 6, 2)]
fn y_calendar_geometry_and_auction_prefixes_are_policy_independent(
    #[case] day: &str,
    #[case] one: usize,
    #[case] five: usize,
    #[case] hour: usize,
    #[case] auctions: usize,
) {
    use bar_schedule::BarBoundaryPolicy::{OrdinaryMinute, ShfeHalfSecond};
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Dce).unwrap();
    let phases = exchange.sessions("Y", day.parse().unwrap()).unwrap();
    let ordinary = bar_schedule::BarDayPlan::with_boundary_policy(phases, OrdinaryMinute).unwrap();
    let half = bar_schedule::BarDayPlan::with_boundary_policy(phases, ShfeHalfSecond).unwrap();
    for (minutes, count) in [(1, one), (5, five), (60, hour)] {
        let width = minutes * bar_schedule::MINUTE;
        let windows: Vec<_> = ordinary.window_bounds(width).collect();
        assert_eq!(windows.len(), count);
        assert_eq!(windows, half.window_bounds(width).collect::<Vec<_>>());
        let mut prior_end = None;
        for phase in phases.iter().filter(|phase| phase.is_continuous()) {
            let (session, _) = ordinary.session_for_phase(phase).unwrap();
            let step = bar_schedule::SECOND / 2;
            for timestamp in (session.start..=session.end).step_by(step as usize) {
                let window = ordinary.window(session, timestamp, width).unwrap();
                assert!(window.start <= timestamp && timestamp <= window.end);
                assert!(prior_end.is_none_or(|end| end <= window.end));
                prior_end = Some(window.end);
            }
            assert!(ordinary.window(session, session.end + 1, width).is_none());
        }
    }
    let matching: Vec<_> = phases
        .iter()
        .filter(|phase| phase.phase == crate::calendar::TradingPhase::AuctionMatching)
        .collect();
    assert_eq!(matching.len(), auctions);
    for phase in matching {
        let (session, is_auction) = ordinary.session_for_phase(phase).unwrap();
        assert!(is_auction && ordinary.has_opening_auction(session));
        assert_eq!(session.start, phase.end.as_u64());
    }
}

#[test]
fn y_candidate_counters_use_the_ordinary_boundary_without_public_admission() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Dce).unwrap();
    let instrument = diagnostic_y_instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    // Deliberately bypass period() only here, to exercise the same projection
    // and BarSeries used by admitted producers without opening the public gate.
    assert!(bars::period(kind, instrument.id).is_err());
    let mut series = BarSeries::new(kind, BarPeriod::Intraday(bar_schedule::MINUTE));
    let mut source = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    for (time, millis, volume, price, oi) in [
        ("08:59:00", 0, 0, 99, 1000),
        ("09:00:00", 0, 1, 100, 1001),
        ("09:00:59", 0, 3, 101, 1003),
        ("09:00:59", 500, 8, 102, 1008),
        ("09:01:00", 0, 11, 103, 1011),
        ("09:01:59", 0, 13, 104, 1013),
    ] {
        let mut snapshot = row(time, volume, price);
        snapshot.instrument_id = instrument.id;
        snapshot.update_millis = millis;
        snapshot.received = snapshot_timestamp(snapshot_datetime(&snapshot).unwrap()).unwrap();
        snapshot.open_interest = Some(oi);
        if volume == 0 {
            snapshot.turnover = Some(Decimal::ZERO);
        }
        let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = source
            .ingest_with_calendar(&input, &instrument, exchange, "Y")
            .unwrap()
        {
            series.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    let cutoff = row("09:02:02", 0, 1).received;
    let (first, first_oi) = series
        .close_at(cutoff, cutoff, &instrument)
        .unwrap()
        .unwrap();
    let (second, second_oi) = series
        .close_at(cutoff, cutoff, &instrument)
        .unwrap()
        .unwrap();
    assert_eq!(first.ts_event, row("09:01:00", 0, 1).received);
    assert_eq!(
        (
            first.open,
            first.high,
            first.low,
            first.close,
            first.volume,
            first_oi
        ),
        (
            Price::from("100"),
            Price::from("102"),
            Price::from("100"),
            Price::from("102"),
            Quantity::from(8),
            Some(1008)
        )
    );
    assert_eq!(second.ts_event, row("09:02:00", 0, 1).received);
    assert_eq!(
        (
            second.open,
            second.high,
            second.low,
            second.close,
            second.volume,
            second_oi
        ),
        (
            Price::from("103"),
            Price::from("104"),
            Price::from("103"),
            Price::from("104"),
            Quantity::from(5),
            Some(1013)
        )
    );
}

#[test]
fn history_attribution_keeps_shfe_semantics_and_rejects_y_candidate() {
    use crate::history_source::{bar_window_ends, bar_windows_for_day, intraday_bar_end_at};
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let day = "2026-12-16".parse().unwrap();
    let at = |time: &str| snapshot_timestamp(time.parse().unwrap()).unwrap();
    let timestamp = at("2026-12-16T13:36:59.500");
    let rb = instrument();
    let shfe = calendar.exchange(CtpExchange::Shfe).unwrap();
    let bar_type = test_bar_type(rb.id, "1-MINUTE");
    assert_eq!(
        intraday_bar_end_at(bar_type, shfe.sessions("RB", day).unwrap(), timestamp).unwrap(),
        Some(at("2026-12-16T13:38:00")),
    );

    let y = diagnostic_y_instrument();
    let dce = calendar.exchange(CtpExchange::Dce).unwrap();
    let bar_type = test_bar_type(y.id, "1-MINUTE");
    let phases = dce.sessions("Y", day).unwrap();
    assert!(intraday_bar_end_at(bar_type, phases, timestamp).is_err());
    assert!(bar_windows_for_day(dce, &y, bar_type, day).is_err());
    assert!(
        bar_window_ends(
            dce,
            &y,
            bar_type,
            at("2026-12-15T21:00:00"),
            at("2026-12-16T15:00:00")
        )
        .is_err()
    );
}

#[test]
fn y_candidate_does_not_reopen_day_close_for_late_cumulative_volume() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Dce).unwrap();
    let instrument = diagnostic_y_instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = BarSeries::new(kind, BarPeriod::Intraday(bar_schedule::MINUTE));
    let mut source = TestBarObservations::default();
    let row = |time, volume, price, oi, millis| {
        let mut snapshot = trade_snapshot("20261216", "20261216", time, volume, price);
        snapshot.instrument_id = instrument.id;
        snapshot.update_millis = millis;
        snapshot.received = snapshot_timestamp(snapshot_datetime(&snapshot).unwrap()).unwrap();
        snapshot.open_interest = Some(oi);
        snapshot
    };
    // Synthetic positive increments over the final minute, including the
    // ordinary 59.500 coordinate. The later +15 is outside continuous time.
    for snapshot in [
        row("14:58:59", 100, 8084, 1000, 500),
        row("14:59:00", 105, 8084, 1005, 0),
        row("14:59:12", 130, 8082, 1030, 0),
        row("14:59:59", 141, 8086, 1041, 500),
    ] {
        let timed = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = source
            .ingest_with_calendar(&timed, &instrument, exchange, "Y")
            .unwrap()
        {
            series.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    let cutoff = row("15:00:02", 141, 8086, 1041, 0).received;
    let (bar, oi) = series
        .close_at(cutoff, cutoff, &instrument)
        .unwrap()
        .unwrap();
    assert_eq!(bar.ts_event, row("15:00:00", 141, 8086, 1041, 0).received);
    assert_eq!(
        (bar.open, bar.high, bar.low, bar.close, bar.volume, oi),
        (
            Price::from("8084"),
            Price::from("8086"),
            Price::from("8082"),
            Price::from("8086"),
            Quantity::from(41),
            Some(1041)
        )
    );
    for snapshot in [
        row("15:02:54", 141, 8086, 1041, 500),
        row("15:31:11", 156, 8086, 1026, 0),
    ] {
        let timed = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        assert!(
            source
                .ingest_with_calendar(&timed, &instrument, exchange, "Y")
                .unwrap()
                .is_none()
        );
        assert!(
            series
                .close_at(snapshot.received, snapshot.received, &instrument)
                .unwrap()
                .is_none()
        );
    }
}
