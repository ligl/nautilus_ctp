//! Source-continuity evidence, intraday Bar attribution and sparse coverage.

use super::*;

#[test]
fn late_bar_frame_advances_counter_without_attributing_its_trades_to_next_window() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut snapshots = TestBarObservations::default();
    let mut bars = BarSeries::new(
        test_bar_type(instrument.id, "1-MINUTE"),
        BarPeriod::Intraday(bar_schedule::MINUTE),
    );
    let row =
        |clock, volume, price| trade_snapshot("20261008", "20261009", clock, volume, price);
    let mut baseline = row("20:58:59", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    let mut auction = row("20:59:00", 10, 100);
    auction.turnover = Some(Decimal::from(10_000));
    let mut late = row("21:00:59", 17, 102);
    late.received = row("21:01:02", 0, 0).received;
    for frame in [
        baseline,
        auction,
        row("21:00:00", 10, 100),
        row("21:00:40", 12, 101),
        late,
        row("21:01:03", 18, 103),
        row("21:01:55", 18, 103),
        row("21:01:59", 18, 103),
        row("21:02:00", 19, 104),
        row("21:02:59", 19, 104),
    ] {
        if frame.update_time.as_str() == "21:00:59" {
            let first = bars.close(frame.received, &instrument).unwrap().unwrap();
            assert_eq!(first.ts_event, row("21:01:00", 0, 0).received);
            assert_eq!(first.volume, Quantity::from(12));
        }
        if let Some(observation) = snapshots
            .ingest_with_calendar(
                &TimedSnapshot::new(&frame, &instrument).unwrap(),
                &instrument,
                exchange,
                "RB",
            )
            .unwrap()
        {
            if frame.update_time.as_str() == "21:00:59" {
                assert!(matches!(observation.activity, bar_observation::BarActivity::Trade { quantity: 5, .. }));
            }
            if frame.update_time.as_str() == "21:01:03" {
                assert!(matches!(observation.activity, bar_observation::BarActivity::Trade { quantity: 1, .. }));
            }
            bars.ingest_on_day(observation, snapshots.plan().unwrap());
        }
    }
    // The late five contracts cannot enter either the retired window
    // or the next Bar. The next observed delta is exactly one.
    let next = bars.close(row("21:02:02", 0, 0).received, &instrument).unwrap().unwrap();
    assert_eq!(next.ts_event, row("21:02:00", 0, 0).received);
    assert_eq!(next.volume, Quantity::from(1));
    assert_eq!(next.open, Price::from("103"));
    let close = row("21:03:02", 0, 0).received;
    let bar = bars.close(close, &instrument).unwrap().unwrap();
    assert_eq!(bar.ts_event, row("21:03:00", 0, 0).received);
    assert_eq!(bar.volume, Quantity::from(1));
    assert_eq!(bar.open, Price::from("104"));
    assert!(bars.close(close, &instrument).unwrap().is_none());
}

#[test]
fn delayed_minute_increment_remains_available_to_open_parent_window() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let mut series = [
        ("1", BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(bar_schedule::MINUTE))),
        ("5", BarSeries::new(test_bar_type(instrument.id, "5-MINUTE"), BarPeriod::Intraday(5 * bar_schedule::MINUTE))),
    ];
    let row = |clock, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame
    };
    for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    // The minute is retired before the delayed positive snapshot arrives.
    let minute_cutoff = row("09:01:02", 0).received;
    let minute = series[0].1.close(minute_cutoff, &instrument).unwrap().unwrap();
    assert_eq!(minute.ts_event, row("09:01:00", 0).received);
    assert_eq!(minute.volume, Quantity::from(1));
    let mut delayed = row("09:00:59", 2);
    delayed.received = row("09:01:03", 0).received;
    ingest_recorded_bar_frame(&mut source, &mut series, &delayed, &instrument, exchange, "RB").unwrap();
    assert!(series[0].1.deadline().is_none());
    ingest_recorded_bar_frame(&mut source, &mut series, &row("09:04:59", 2), &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("09:05:02", 0).received, &instrument).unwrap().unwrap();
    assert_eq!(parent.ts_event, row("09:05:00", 0).received);
    assert_eq!(parent.volume, Quantity::from(2));
}

#[test]
fn recess_increment_without_close_endpoint_is_not_allocated_to_the_reopen() {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let mut series = ["1-MINUTE", "30-MINUTE"].map(|period| {
        let kind = test_bar_type(instrument.id, period);
        BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
    });
    let row = |time, volume| trade_snapshot("20261008", "20261008", time, volume, 100);
    // Establish a genuinely open 30m window, not merely a window
    // already rejected for a mid-window subscription start.
    let baseline = row("09:59:59", 980);
    let snapshot = TimedSnapshot::new(&baseline, &instrument).unwrap();
    source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
    for minute in 0..14 {
        let time = format!("10:{minute:02}:00");
        let frame = trade_snapshot("20261008", "20261008", &time, 981 + minute, 100);
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
        for bar in &mut series {
            while bar.deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                bar.close(frame.received, &instrument).unwrap();
            }
            bar.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    assert!(series[1].deadline().is_some());
    let mut reopen = row("10:30:00", 1020);
    reopen.update_millis = 500;
    reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
    for frame in [
        row("10:13:59", 995),
        row("10:14:00", 998),
        row("10:14:05", 1000),
        reopen,
        row("10:30:30", 1023),
        row("10:30:59", 1023),
        row("10:31:00", 1024),
        row("10:31:59", 1025),
    ] {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB")
            .unwrap().unwrap();
        if frame.volume == 1000 {
            while series[0].deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                series[0].close(frame.received, &instrument).unwrap();
            }
            assert!(series[1].deadline().is_some());
        }
        if frame.volume == 1020 {
            assert!(matches!(observation.activity, BarActivity::Unallocated { quantity: 20, .. }));
        }
        if frame.update_time.as_str() == "10:30:30" {
            assert!(matches!(observation.activity, BarActivity::Trade { quantity: 3, .. }));
        }
        if frame.update_time.as_str() == "10:30:59" {
            assert!(matches!(observation.activity, BarActivity::NoTrade));
        }
        for bar in &mut series {
            bar.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    let now = row("10:32:02", 1025).received;
    let recovered = series[0].close(now, &instrument).unwrap().unwrap();
    assert_eq!(recovered.ts_event, row("10:32:00", 0).received);
    assert_eq!(recovered.volume, Quantity::from(2));
    assert!(series[0].deadline().is_none());
    assert!(series[1].deadline().is_none());
}

#[rstest]
#[case(0, true)]
#[case(30, true)]
#[case(58, true)]
#[case(59, true)]
fn ordinary_planned_bar_does_not_require_tail_evidence(
    #[case] last_second: u64,
    #[case] publish: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let first = BarObservation {
        open_interest: None,
        session,
        timestamp: session.start,
        received: (session.start).into(),
        activity: BarActivity::Trade { price: Price::from("100"), quantity: 2 },
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    bars.ingest_on_day(first, &plan);
    let tail = BarObservation {
        open_interest: None,
        timestamp: session.start + last_second * bar_schedule::SECOND,
        activity: BarActivity::NoTrade,
        ..first
    };
    if last_second != 0 {
        bars.ingest_on_day(tail, &plan);
    }
    let end = session.start + bar_schedule::MINUTE;
    assert!(bars.close(end.into(), &instrument).unwrap().is_none());
    let bar = bars.close((end + bars::CLOSE_DELAY).into(), &instrument).unwrap();
    assert_eq!(bar.map(|bar| bar.volume), publish.then_some(Quantity::from(2)));
    // Neither a published nor a retired incomplete window can reopen.
    bars.ingest_on_day(BarObservation { timestamp: end - bar_schedule::SECOND, ..first }, &plan);
    assert!(bars.deadline().is_none());
}

#[rstest]
#[case::exact_close(60, 0, true)]
#[case::last_second_is_not_close(59, 0, false)]
#[case::earlier(30, 0, false)]
#[case::half_second_after_open(60, 500, false)]
#[case::late_open(60, 1000, false)]
#[case::both_missing(30, 1000, false)]
fn bar_spanning_a_recess_requires_independent_phase_edges(
    #[case] tail_second: u64,
    #[case] reopen_millis: u64,
    #[case] publish: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let mut sessions = phases.iter().filter(|phase| phase.is_continuous())
        .map(|phase| plan.session_for_phase(phase).unwrap().0);
    let morning = sessions.next().unwrap();
    let reopen = sessions.next().unwrap();
    let kind = test_bar_type(instrument.id, "30-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let observe = |session, timestamp, activity| BarObservation {
        open_interest: None,
        session, timestamp, received: timestamp.into(), activity, continuity_evidence: None, opening_prefix_verified: false, opening_auction: None, day_extrema: None,
    };
    let trade = BarActivity::Trade { price: Price::from("100"), quantity: 1 };
    let minute = bar_schedule::MINUTE;
    let second = bar_schedule::SECOND;
    // 10:00..10:15 + 10:30..10:45: one 30-minute trading-time window.
    let start = morning.end - 15 * minute;
    for timestamp in (start..morning.end).step_by(minute as usize) {
        bars.ingest_on_day(observe(morning, timestamp, trade), &plan);
    }
    bars.ingest_on_day(observe(morning, morning.end - minute + tail_second * second, BarActivity::NoTrade), &plan);
    bars.ingest_on_day(observe(reopen, reopen.start + reopen_millis * 1_000_000, BarActivity::NoTrade), &plan);
    for timestamp in (reopen.start + minute..reopen.start + 15 * minute).step_by(minute as usize) {
        bars.ingest_on_day(observe(reopen, timestamp, trade), &plan);
    }
    let end = reopen.start + 15 * minute;
    bars.ingest_on_day(observe(reopen, end - second, BarActivity::NoTrade), &plan);
    let bar = bars.close((end + bars::CLOSE_DELAY).into(), &instrument).unwrap();
    assert_eq!(bar.map(|bar| bar.volume), publish.then_some(Quantity::from(29)));
    assert!(bars.deadline().is_none());
}

#[rstest]
#[case(0, true, 0, 0, true)]
#[case(0, true, 500, 0, true)]
#[case(1, true, 0, 0, true)]
#[case(0, false, 0, 0, true)]
#[case(0, true, 0, 2, true)]
fn ordinary_prior_window_is_unchanged_by_following_sampled_increment(
    #[case] increment: i32,
    #[case] known_turnover: bool,
    #[case] millis: i32,
    #[case] receive_delay: u64,
    #[case] publish_previous: bool,
) {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let mut source = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    let mut baseline = row("08:59:00", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    let mut first = row("09:00:00", 1, 100);
    first.turnover = Some(Decimal::from(1000));
    let mut middle = row("09:00:30", 1, 100);
    middle.turnover = first.turnover;
    let mut boundary = row(if millis == 500 { "09:00:59" } else { "09:01:00" }, 1 + increment, 101);
    boundary.update_millis = millis;
    boundary.received = snapshot_timestamp(snapshot_datetime(&boundary).unwrap()).unwrap();
    boundary.received = UnixNanos::new(boundary.received.as_u64() + receive_delay * bar_schedule::SECOND);
    boundary.turnover = known_turnover.then_some(Decimal::from(1000 + 1010 * increment));
    let mut tail = row("09:01:59", 1 + increment, 101);
    tail.turnover = boundary.turnover;
    for (index, frame) in [baseline, first, middle, boundary, tail].into_iter().enumerate() {
        let input = TimedSnapshot::new(&frame, &instrument).unwrap();
        if let Some(observation) = source.ingest_with_calendar(&input, &instrument, exchange, "RB").unwrap() {
            if index == 3 {
                assert_eq!(observation.continuity_evidence.is_some(), increment > 0 || known_turnover);
                assert_eq!(matches!(observation.activity, BarActivity::NoTrade), increment == 0);
            }
            bars.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    let first_end = row("09:01:00", 0, 0).received;
    let first_bar = bars.close(row("09:01:02", 0, 0).received, &instrument).unwrap();
    assert_eq!(first_bar.map(|bar| (bar.ts_event, bar.volume, bar.close)),
        publish_previous.then_some((first_end, Quantity::from(1), Price::from("100"))));
    // Sample the positive increment at the current coordinate. A
    // zero increment does not manufacture an empty Bar.
    let second = bars.close(row("09:02:02", 0, 0).received, &instrument).unwrap();
    assert_eq!(second.map(|bar| (bar.ts_event, bar.volume, bar.open)),
        (increment > 0).then_some((row("09:02:00", 0, 0).received,
            Quantity::from(increment as u64), Price::from("101"))));
    assert!(bars.deadline().is_none());
}

#[rstest]
#[case(58_500, 59_500, 254, 10, true, true)]
#[case(58_500, 59_500, 247, 1, true, true)]
#[case(58_000, 60_500, 1343, 2, true, true)]
#[case(58_000, 59_500, 1929, 1, true, true)]
#[case(57_500, 60_500, 250, 2, true, true)]
#[case(58_000, 61_000, 250, 2, true, true)]
#[case(58_000, 60_500, 1500, 2, true, true)]
fn recorded_boundary_trade_profile_preserves_ordinary_prior_window(
    #[case] previous_ms: u64,
    #[case] current_ms: u64,
    #[case] receipt_delay_ms: u64,
    #[case] quantity: i32,
    #[case] publish_prior: bool,
    #[case] publish_current: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock, volume, price| trade_snapshot("20261008", "20261008", clock, volume, price);
    let mut baseline = row("08:59:00", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    let mut first = row("09:00:00", 1, 100);
    first.turnover = Some(1000.into());
    let make_frame = |offset: u64, volume, price, delay: u64| {
        let seconds = offset / 1000;
        let clock = format!("09:{:02}:{:02}", seconds / 60, seconds % 60);
        let mut frame = trade_snapshot("20261008", "20261008", &clock, volume, price);
        frame.update_millis = (offset % 1000) as i32;
        frame.received = UnixNanos::new(snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap().as_u64()
            + delay * 1_000_000);
        frame.turnover = Some(Decimal::from(1000 + (volume - 1) * 1050));
        frame
    };
    let prior = make_frame(previous_ms, 1, 100, 0);
    let current = make_frame(current_ms, 1 + quantity, 105, receipt_delay_ms);
    let tail = make_frame(119_000, 1 + quantity, 105, 0);
    let mut previous = None;
    for frame in [baseline, first, prior, current] {
        // Match the deterministic replay's receipt deadline ordering.
        while series[0].1.deadline().is_some_and(|at| at <= frame.received.as_u64()) {
            assert!(previous.is_none());
            previous = series[0].1.close(frame.received, &instrument).unwrap();
        }
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let cutoff = row("09:01:02", 0, 0).received;
    if previous.is_none() {
        previous = series[0].1.close(cutoff, &instrument).unwrap();
    }
    assert_eq!(previous.map(|bar| (bar.volume, bar.close)),
        publish_prior.then_some((Quantity::from(1), Price::from("100"))));
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let current = series[0].1.close(row("09:02:02", 0, 0).received, &instrument).unwrap();
    assert_eq!(current.map(|bar| (bar.volume.as_decimal(), bar.open, bar.close)),
        publish_current.then_some((Decimal::from(quantity), Price::from("105"), Price::from("105"))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case("09:00:01")]
#[case("09:00:30")]
#[case("09:00:59")]
fn same_phase_positive_cross_window_increment_is_sampled_consistently(
    #[case] previous: &str,
) {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let mut series = ["1-MINUTE", "5-MINUTE"].map(|period| {
        let kind = test_bar_type(instrument.id, period);
        BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
    });
    let mut published: [Vec<nautilus_model::data::Bar>; 2] = Default::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    let mut baseline = row("08:59:00", 0, 100);
    baseline.turnover = Some(Decimal::ZERO);
    for frame in [
        baseline,
        row("09:00:00", 1, 100),
        row(previous, 1, 100),
        row("09:01:00", 4, 105),
        row("09:01:59", 4, 105),
        row("09:02:00", 5, 98),
        row("09:02:59", 5, 98),
        row("09:03:00", 6, 110),
        row("09:03:59", 6, 110),
        row("09:04:00", 7, 103),
        row("09:04:59", 7, 103),
    ] {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
            if frame.update_time.as_str() == "09:01:00" {
                // The same observed increment is sampled for every period.
                assert!(matches!(observation.activity, BarActivity::Trade { quantity: 3, .. }));
                assert_eq!(observation.continuity_evidence.unwrap().previous_timestamp,
                    row(previous, 0, 0).received.as_u64());
            }
            for bars in &mut series {
                bars.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        for (bars, output) in series.iter_mut().zip(&mut published) {
            while bars.deadline().is_some_and(|deadline| deadline <= frame.received.as_u64()) {
                if let Some(bar) = bars.close(frame.received, &instrument).unwrap() {
                    output.push(bar);
                }
            }
        }
    }
    let now = row("09:05:02", 0, 0).received;
    for (bars, output) in series.iter_mut().zip(&mut published) {
        while bars.deadline().is_some_and(|deadline| deadline <= now.as_u64()) {
            if let Some(bar) = bars.close(now, &instrument).unwrap() {
                output.push(bar);
            }
        }
    }
    let [minutes, five] = published;
    assert_eq!(five.len(), 1);
    let five = &five[0];
    assert_eq!(five.ts_event, row("09:05:00", 0, 0).received);
    assert_eq!(five.volume, Quantity::from(7));
    assert_eq!([five.open, five.high, five.low, five.close],
        [100, 110, 98, 103].map(|value| Price::from_decimal_dp(Decimal::from(value), 0).unwrap()));
    assert_eq!(minutes.len(), 5);
    assert_eq!(minutes[0].open, five.open);
    assert_eq!(minutes[0].volume, Quantity::from(1));
    assert_eq!(minutes[1].volume, Quantity::from(3));
    assert_eq!(minutes[1].open, Price::from("105"));
    assert_eq!(minutes.last().unwrap().close, five.close);
    assert_eq!(minutes.iter().map(|bar| bar.high).max().unwrap(), five.high);
    assert_eq!(minutes.iter().map(|bar| bar.low).min().unwrap(), five.low);
    assert_eq!(minutes.iter().map(|bar| bar.volume.as_decimal()).sum::<Decimal>(), five.volume.as_decimal());
}

#[rstest]
#[case(false)]
#[case(true)]
fn direct_bar_ohlc_excludes_carried_prices_when_the_window_has_trades(
    #[case] traded: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
    let mut series = ["1-MINUTE", "5-MINUTE"].map(|period| {
        let kind = test_bar_type(instrument.id, period);
        BarSeries::new(kind, bars::period(kind, instrument.id).unwrap())
    });
    let second = bar_schedule::SECOND;
    let observe = |offset: u64, activity| BarObservation {
        open_interest: None,
        session,
        timestamp: session.start + offset * second,
        received: (session.start + offset * second).into(),
        activity,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    let trade = |price| BarActivity::Trade { price, quantity: 2 };
    // Establish the preceding complete 5m at a different price.
    for offset in [0, 60, 120, 180, 240] {
        for bars in &mut series {
            bars.ingest_on_day(observe(offset, trade(Price::from("100"))), &plan);
            bars.ingest_on_day(observe(offset + 59, BarActivity::NoTrade), &plan);
        }
    }
    let cutoff = UnixNanos::new(session.start + 300 * second + bars::CLOSE_DELAY);
    for bars in &mut series {
        while bars.deadline().is_some_and(|at| at <= cutoff.as_u64()) {
            assert!(bars.close(cutoff, &instrument).unwrap().is_some());
        }
    }

    // Empty child windows are absent, not carried-price Bars.
    // Their time still belongs to the fixed five-minute parent.
    for offset in [300, 360, 420, 480, 540] {
        let activity = if traded && offset == 360 {
            trade(Price::from("110"))
        } else if traded && offset == 480 {
            trade(Price::from("112"))
        } else {
            BarActivity::NoTrade
        };
        for bars in &mut series {
            bars.ingest_on_day(observe(offset, activity), &plan);
            bars.ingest_on_day(observe(offset + 59, BarActivity::NoTrade), &plan);
        }
    }
    let now = UnixNanos::new(session.start + 600 * second + bars::CLOSE_DELAY);
    let [one, five] = &mut series;
    let mut children = Vec::new();
    while one.deadline().is_some() {
        children.push(one.close(now, &instrument).unwrap().unwrap());
    }
    let parent = five.close(now, &instrument).unwrap();
    if traded {
        let parent = parent.unwrap();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].ts_event.as_u64(), session.start + 420 * second);
        assert_eq!(children[1].ts_event.as_u64(), session.start + 540 * second);
        assert_eq!(parent.ts_event.as_u64(), session.start + 600 * second);
        assert_eq!(parent.volume, Quantity::from(4));
        assert_eq!(parent.volume.as_decimal(), children.iter().map(|bar| bar.volume.as_decimal()).sum::<Decimal>());
        assert_eq!([parent.open, parent.high, parent.low, parent.close],
            [Price::from("110"), Price::from("112"), Price::from("110"), Price::from("112")]);
        assert_eq!(parent.open, children[0].open);
        assert_eq!(parent.high, children.iter().map(|bar| bar.high).max().unwrap());
        assert_eq!(parent.low, children.iter().map(|bar| bar.low).min().unwrap());
        assert_eq!(parent.close, children.last().unwrap().close);
    } else {
        assert!(children.is_empty());
        assert!(parent.is_none());
    }
    assert!(five.deadline().is_none());
}

#[test]
fn five_minute_bar_uses_the_same_trade_deltas_without_filling_empty_minutes() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |time, volume, price, turnover| {
        let mut frame = trade_snapshot("20261008", "20261008", time, volume, price);
        frame.turnover = Some(Decimal::from(turnover));
        frame
    };
    let mut minutes = Vec::new();
    for frame in [
        row("08:59:00", 0, 90, 0),
        row("09:00:00", 5, 102, 5100),
        row("09:00:55", 6, 104, 6140),
        row("09:01:45", 6, 150, 6140),
        row("09:02:30", 8, 101, 8160),
        row("09:03:15", 10, 103, 10220),
        row("09:04:00", 12, 100, 12220),
        row("09:04:50", 12, 50, 12220),
    ] {
        while series[0].1.deadline().is_some_and(|at| at <= frame.received.as_u64()) {
            if let Some(bar) = series[0].1.close(frame.received, &instrument).unwrap() {
                minutes.push(bar);
            }
        }
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let now = row("09:05:02", 12, 100, 12220).received;
    while series[0].1.deadline().is_some_and(|at| at <= now.as_u64()) {
        if let Some(bar) = series[0].1.close(now, &instrument).unwrap() {
            minutes.push(bar);
        }
    }
    assert_eq!(minutes.len(), 4);
    assert_eq!(minutes.iter().map(|bar| bar.volume.as_decimal()).sum::<Decimal>(), Decimal::from(12));
    let bar = series[1].1.close(now, &instrument).unwrap().unwrap();
    assert_eq!(bar.bar_type, test_bar_type(instrument.id, "5-MINUTE"));
    assert_eq!(bar.ts_event, row("09:05:00", 0, 0, 0).received);
    assert_eq!([bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
        [102, 104, 100, 100].map(Decimal::from));
    assert_eq!(bar.volume.as_decimal(), Decimal::from(12));
    assert!(series.iter().all(|(_, bars)| bars.deadline().is_none()));
}

#[rstest]
#[case::missing_price(None)]
#[case::off_grid_price(Some("100.5"))]
fn rejected_price_rebase_accounts_for_known_direct_quantity(
    #[case] bad_price: Option<&str>,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |time, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", time, volume, 100);
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame
    };
    for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let mut bad = row("09:00:30", 6);
    bad.last_price = bad_price.map(|price| price.parse::<Decimal>().unwrap());
    ingest_recorded_bar_frame(&mut source, &mut series, &bad, &instrument, exchange, "RB").unwrap();
    for (_, bars) in &series {
        let d = bars.diagnostics();
        assert_eq!((d.invalidated_quantity, d.pending_quantity, d.published_quantity), (6, 0, 0));
        assert_eq!(d.unallocated_quantity, 0);
        assert!(bars.deadline().is_none());
    }
    // Neither a duplicate invalid-price observation nor subsequent
    // valid trades can recover the invalidated window's earlier quantity.
    ingest_recorded_bar_frame(&mut source, &mut series, &bad, &instrument, exchange, "RB").unwrap();
    for frame in [row("09:00:45", 7), row("09:01:00", 8), row("09:01:58", 8)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let minute = series[0].1.close(row("09:02:02", 8).received, &instrument).unwrap().unwrap();
    assert_eq!(minute.volume, Quantity::from(1));
    assert!(series[1].1.close(row("09:05:02", 8).received, &instrument).unwrap().is_none());
    for (_, bars) in &series {
        let d = bars.diagnostics();
        assert_eq!(d.published_quantity + d.pending_quantity + d.invalidated_quantity
            + d.unallocated_quantity + d.late_quantity, 8);
    }
}

#[rstest]
#[case::known_zero(Some(1000), 1, false, true)]
#[case::unknown_amount(None, 1, false, true)]
#[case::contradictory_amount(Some(1100), 1, false, true)]
#[case::multi_lot_gap(Some(3000), 3, false, true)]
#[case::single_lot_wrong_amount(Some(2001), 2, false, true)]
#[case::interrupted(Some(1000), 1, true, false)]
fn sparse_parent_keeps_same_phase_quantity_but_not_interrupted_intervals(
    #[case] amount: Option<i32>,
    #[case] volume: i32,
    #[case] interrupt: bool,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "5-MINUTE");
    let mut series = [("5", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume, price, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = amount.map(Decimal::from);
        frame
    };
    for frame in [row("08:59:00", 0, 100, Some(0)), row("09:00:00", 1, 100, Some(1000))] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    if interrupt {
        source.observation.interrupt(CounterIssue::ContinuityLost);
        source.projection.interrupt();
        series[0].1.interrupt();
    }
    for frame in [
        row("09:03:00", volume, 100, amount),
        row("09:03:30", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
        row("09:04:59", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let bar = series[0].1.close(row("09:05:02", 0, 0, None).received, &instrument).unwrap();
    assert_eq!(bar.map(|bar| (bar.volume, bar.open, bar.close)),
        publish.then_some((Quantity::from((volume + 1) as u64), Price::from("100"), Price::from("105"))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case::exact_amount(Some(2050), true)]
#[case::wrong_amount(Some(2051), true)]
#[case::unknown_amount(None, true)]
fn sparse_long_positive_interval_keeps_parent_independent_of_turnover(
    #[case] amount: Option<i32>,
    #[case] publish_parent: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume, price, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = amount.map(Decimal::from);
        frame
    };
    let mut minutes = Vec::new();
    for frame in [
        row("08:59:00", 0, 100, Some(0)),
        row("09:00:00", 1, 100, Some(1000)),
        row("09:03:15", 2, 105, amount),
        row("09:03:59", 2, 105, amount),
        row("09:04:59", 2, 105, amount),
    ] {
        for (label, bars) in &mut series {
            while bars.deadline().is_some_and(|at| at <= frame.received.as_u64()) {
                if let Some(bar) = bars.close(frame.received, &instrument).unwrap() {
                    assert_eq!(*label, "1");
                    minutes.push(bar);
                }
            }
        }
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    assert_eq!(minutes.len(), 2);
    assert_eq!(minutes[0].ts_event, row("09:01:00", 0, 0, None).received);
    assert_eq!(minutes[0].volume, Quantity::from(1));
    assert_eq!(minutes[1].ts_event, row("09:04:00", 0, 0, None).received);
    assert_eq!(minutes[1].volume, Quantity::from(1));
    assert_eq!(minutes[1].open, Price::from("105"));
    let cutoff = row("09:05:02", 0, 0, None).received;
    assert!(series[0].1.close(cutoff, &instrument).unwrap().is_none());
    let parent = series[1].1.close(cutoff, &instrument).unwrap();
    assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.high, bar.low, bar.close)),
        publish_parent.then_some((Quantity::from(2), Price::from("100"), Price::from("105"),
                                 Price::from("100"), Price::from("105"))));
    assert!(series.iter().all(|(_, bars)| bars.deadline().is_none()));
}

#[rstest]
#[case::known_zero(true, true)]
#[case::unknown_amount(false, true)]
fn sparse_same_phase_zero_preserves_later_window_without_reopening_old_windows(
    #[case] known: bool,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume, price, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = amount.map(Decimal::from);
        frame
    };
    for frame in [
        row("08:59:00", 0, 100, Some(0)),
        row("09:00:00", 1, 100, Some(1000)),
        row("09:00:59", 1, 100, Some(1000)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let old = series[0].1.close(row("09:01:02", 0, 0, None).received, &instrument).unwrap().unwrap();
    assert_eq!(old.volume, Quantity::from(1));
    for frame in [
        row("09:03:15", 1, 100, known.then_some(1000)),
        row("09:03:30", 2, 105, Some(2050)),
        row("09:03:59", 2, 105, Some(2050)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let bar = series[0].1.close(row("09:04:02", 0, 0, None).received, &instrument).unwrap();
    assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume, bar.open)),
        publish.then_some((row("09:04:00", 0, 0, None).received, Quantity::from(1), Price::from("105"))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case::known_zero(Some(1000), 1, true)]
#[case::unknown_amount(None, 1, true)]
#[case::contradicted_amount(Some(1100), 1, false)]
#[case::regressed_amount(Some(900), 1, false)]
#[case::positive_gap(Some(2000), 2, false)]
fn sparse_zero_interval_can_cover_recess_edges_inside_a_parent(
    #[case] amount: Option<i32>,
    #[case] volume: i32,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "30-MINUTE");
    let mut series = [("30", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume, price, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = amount.map(Decimal::from);
        frame
    };
    for frame in [
        row("09:59:59", 0, 100, Some(0)),
        row("10:00:00", 1, 100, Some(1000)),
        row("10:10:00", 1, 100, Some(1000)),
        row("10:35:00", volume, 100, amount),
        row("10:35:30", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
        row("10:44:59", volume + 1, 105, Some(amount.unwrap_or(1000) + 1050)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let cutoff = row("10:45:02", 0, 0, None).received;
    let parent = series[0].1.close(cutoff, &instrument).unwrap();
    assert_eq!(parent.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
        publish.then_some((row("10:45:00", 0, 0, None).received, Quantity::from(2),
                           Price::from("100"), Price::from("105"))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case::exact_close_timely("10:15:00", false)]
#[case::exact_close_late("10:15:00", true)]
#[case::missing_close_timely("10:14:59", false)]
#[case::missing_close_late("10:14:59", true)]
fn skipped_phase_positive_delta_invalidates_pending_windows_even_if_right_is_late(
    #[case] left: &str,
    #[case] late: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |time, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", time, volume, 100);
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame
    };
    // Simulate a reserved FIFO prefix: no timer retirement between
    // the affected left window and the later admitted callback.
    for frame in [row("09:59:59", 0), row("10:00:00", 1),
        row("10:14:00", 2), row(left, 2)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let mut right = row("13:30:00", 4);
    if late {
        right.received = row("14:00:00", 4).received;
    }
    // An entire continuous phase (10:30–11:30) was unobserved.
    // Even an exact 10:15 close cannot allocate its positive delta.
    ingest_recorded_bar_frame(&mut source, &mut series, &right, &instrument, exchange, "RB").unwrap();
    let cutoff = row("14:00:02", 4).received;
    let earlier = series[0].1.close(cutoff, &instrument).unwrap().unwrap();
    assert_eq!((earlier.ts_event, earlier.volume),
        (row("10:01:00", 0).received, Quantity::from(1)));
    assert!(series[0].1.deadline().is_none());
    assert!(series[1].1.deadline().is_none());
    for (label, bars) in &series {
        let d = bars.diagnostics();
        assert_eq!(d.unallocated_quantity, 2);
        assert_eq!(d.late_quantity, 0);
        assert_eq!(d.invalidated_quantity, if *label == "1" { 1 } else { 2 });
        assert_eq!(d.published_quantity + d.pending_quantity + d.invalidated_quantity
            + d.unallocated_quantity + d.late_quantity, 4);
    }
}

#[rstest]
#[case::first_minute("10:30:03", 0, true, false)]
#[case::half_second_boundary("10:30:59", 500, false, false)]
#[case::second_minute("10:31:03", 0, false, false)]
#[case::first_minute_after_unchanged_off_session("10:30:00", 500, true, true)]
#[case::half_second_after_unchanged_off_session("10:30:59", 500, false, true)]
#[case::second_minute_after_unchanged_off_session("10:31:03", 0, false, true)]
fn exact_close_positive_reopen_is_allocated_by_target_window(
    #[case] clock: &str,
    #[case] millis: i32,
    #[case] minute_publish: bool,
    #[case] off_session_zero: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume: i32, price: i32, amount: i32| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = Some(Decimal::from(amount));
        frame
    };
    for frame in [
        row("09:59:59", 0, 100, 0),
        row("10:00:00", 1, 100, 1000),
        row("10:15:00", 1, 100, 1000),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    if off_session_zero {
        let mut unchanged = row("10:15:00", 1, 100, 1000);
        unchanged.update_millis = 500;
        unchanged.received = snapshot_timestamp(snapshot_datetime(&unchanged).unwrap()).unwrap();
        ingest_recorded_bar_frame(&mut source, &mut series, &unchanged, &instrument, exchange, "RB").unwrap();
    }
    let before_reopen = row("10:15:02", 1, 100, 1000).received;
    assert_eq!(series[0].1.close(before_reopen, &instrument).unwrap().unwrap().volume, Quantity::from(1));
    assert!(series[0].1.deadline().is_none());
    assert!(series[1].1.deadline().is_some());
    if off_session_zero {
        let unchanged = row("10:16:00", 1, 100, 1000);
        ingest_recorded_bar_frame(&mut source, &mut series, &unchanged, &instrument, exchange, "RB").unwrap();
    }
    let mut reopen = row(clock, 3, 105, 3100);
    reopen.update_millis = millis;
    reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
    ingest_recorded_bar_frame(&mut source, &mut series, &reopen, &instrument, exchange, "RB").unwrap();
    let cutoff = row("10:32:02", 3, 105, 3100).received;
    let minute = series[0].1.close(cutoff, &instrument).unwrap();
    assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume)),
        minute_publish.then_some((row("10:31:00", 0, 100, 0).received, Quantity::from(2))));
    assert_eq!(series[0].1.diagnostics().unallocated_quantity, if minute_publish { 0 } else { 2 });
    let tail = row("10:44:59", 3, 105, 3100);
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("10:45:02", 3, 105, 3100).received, &instrument).unwrap().unwrap();
    assert_eq!((parent.ts_event, parent.volume, parent.open, parent.close),
        (row("10:45:00", 0, 100, 0).received, Quantity::from(3), Price::from("100"), Price::from("105")));
    assert_eq!(series[1].1.diagnostics().unallocated_quantity, 0);
}

#[rstest]
#[case::missing_at_open(None, 0, true, true)]
#[case::missing_after_open(None, 500, true, true)]
#[case::conflicting_at_open(Some(1100), 0, true, false)]
#[case::conflicting_after_open(Some(1100), 500, false, false)]
fn zero_quantity_at_reopen_distinguishes_missing_and_conflicting_amount(
    #[case] amount: Option<i32>,
    #[case] millis: i32,
    #[case] minute_publish: bool,
    #[case] parent_publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume, price, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.turnover = amount.map(Decimal::from);
        frame
    };
    for frame in [
        row("09:59:59", 0, 100, Some(0)),
        row("10:00:00", 1, 100, Some(1000)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let cutoff = row("10:01:02", 0, 0, None).received;
    assert_eq!(series[0].1.close(cutoff, &instrument).unwrap().unwrap().volume, Quantity::from(1));

    // Unchanged quantity directly bridges adjacent continuous phases
    // if amount is unavailable, but not if it contradicts the counters.
    // Without that bridge, a fresh 1m window needs its actual
    // opening coordinate, not a sample up to one second later.
    let mut reopen = row("10:30:00", 1, 100, amount);
    reopen.update_millis = millis;
    reopen.received = snapshot_timestamp(snapshot_datetime(&reopen).unwrap()).unwrap();
    for frame in [
        row("10:10:00", 1, 100, Some(1000)),
        reopen,
        row("10:30:30", 2, 105, Some(2050)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    assert_eq!(series[1].1.deadline().is_some(), parent_publish);
    let cutoff = row("10:31:02", 0, 0, None).received;
    let minute = series[0].1.close(cutoff, &instrument).unwrap();
    assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
        minute_publish.then_some((row("10:31:00", 0, 0, None).received,
            Quantity::from(1), Price::from("105"), Price::from("105"))));
    let tail = row("10:44:59", 2, 105, Some(2050));
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("10:45:02", 0, 0, None).received, &instrument).unwrap();
    assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.close)),
        parent_publish.then_some((Quantity::from(2), Price::from("100"), Price::from("105"))));
}

#[rstest]
#[case(false)]
#[case(true)]
fn off_session_positive_delta_invalidates_pending_close_and_spanning_parent(
    #[case] after_zero: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("15", "15-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |clock, millis, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.update_millis = millis;
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [row("09:59:59", 0, 0), row("10:00:00", 0, 1), row("10:14:59", 500, 2)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    assert!(series.iter().all(|(_, bars)| bars.deadline().is_some()));
    if after_zero {
        let frame = row("10:15:00", 500, 2);
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        // The timer can actually run between the two callbacks.
        // Zero progress must not retire the phase-ending Bar early.
        for (_, bars) in &mut series {
            assert!(bars.close(frame.received, &instrument).unwrap().is_none());
        }
    }
    // The positive callback arrives before the configured cutoff.
    let frame = row("10:15:01", 0, 3);
    ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    assert!(series.iter().all(|(_, bars)| bars.deadline().is_none()));
}

#[rstest]
#[case::direct(false, false, false)]
#[case::after_zero(true, false, true)]
#[case::retired(false, true, true)]
fn off_session_positive_interval_respects_pending_ordinary_window_coverage(
    #[case] after_zero: bool,
    #[case] retired: bool,
    #[case] minute_publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("15", "15-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |clock, millis, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.update_millis = millis;
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [
        row("09:59:59", 0, 0), row("10:00:00", 0, 1),
        row("10:13:00", 0, 2), row("10:13:30", 0, 3),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let cutoff = row("10:13:30", 0, 3).received;
    assert_eq!(series[0].1.close(cutoff, &instrument).unwrap().unwrap().volume, Quantity::from(1));
    let mut minute = None;
    if retired {
        minute = series[0].1.close(row("10:14:02", 0, 3).received, &instrument).unwrap();
    }
    // Without retirement, model the already reserved callback prefix.
    // A zero interval first proves no extra volume through the
    // ordinary window; a direct positive interval does not.
    if after_zero {
        ingest_recorded_bar_frame(&mut source, &mut series,
            &row("10:15:00", 500, 3), &instrument, exchange, "RB").unwrap();
    }
    ingest_recorded_bar_frame(&mut source, &mut series,
        &row("10:15:01", 0, 4), &instrument, exchange, "RB").unwrap();
    let cutoff = row("10:15:02", 0, 4).received;
    if minute.is_none() {
        minute = series[0].1.close(cutoff, &instrument).unwrap();
    }
    assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume)),
        minute_publish.then_some((row("10:14:00", 0, 0).received, Quantity::from(2))));
    assert!(series[1].1.close(cutoff, &instrument).unwrap().is_none());
    let d = series[0].1.diagnostics();
    assert_eq!(d.published_quantity, if minute_publish { 3 } else { 1 });
    assert_eq!(d.invalidated_quantity, if minute_publish { 0 } else { 2 });
    let d = series[1].1.diagnostics();
    assert_eq!(d.invalidated_quantity, 3);
    for (_, bars) in &series {
        let d = bars.diagnostics();
        assert_eq!(d.unallocated_quantity, 1);
        assert_eq!(d.published_quantity + d.invalidated_quantity + d.unallocated_quantity, 4);
        assert!(bars.deadline().is_none());
    }
}

#[rstest]
#[case::known_zero(Some(1000), 1, 0, true)]
#[case::unknown_amount(None, 1, 0, true)]
#[case::contradictory_amount(Some(1100), 1, 0, true)]
#[case::positive_increment(Some(2000), 2, 0, false)]
#[case::late_zero(Some(1000), 1, 2000, true)]
fn off_session_progress_and_phase_close_validity_are_independent(
    #[case] amount: Option<i32>,
    #[case] volume: i32,
    #[case] delay_ms: u64,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, millis: i32, volume: i32, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.update_millis = millis;
        frame.turnover = amount.map(Decimal::from);
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [
        row("10:13:59", 0, 0, Some(0)),
        row("10:14:00", 0, 0, Some(0)),
        row("10:14:15", 0, 1, Some(1000)),
        row("10:14:58", 500, 1, Some(1000)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let end = row("10:15:00", 0, 0, None).received;
    let cutoff = row("10:15:02", 0, 0, None).received;
    let mut boundary = row("10:15:00", 500, volume, amount);
    boundary.received = UnixNanos::new(boundary.received.as_u64() + delay_ms * 1_000_000);
    let mut bar = None;
    if boundary.received >= cutoff {
        bar = series[0].1.close(cutoff, &instrument).unwrap();
    }
    ingest_recorded_bar_frame(&mut source, &mut series, &boundary, &instrument, exchange, "RB").unwrap();
    if boundary.received < cutoff {
        let expected = if volume > 1 {
            None
        } else {
            Some(cutoff.as_u64())
        };
        assert_eq!(series[0].1.deadline(), expected);
    }
    if bar.is_none() {
        bar = series[0].1.close(cutoff, &instrument).unwrap();
    }
    assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
        publish.then_some((end, Quantity::from(1), Price::from("100"), Price::from("100"))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case::unchanged(Some(1000), 1, Some(1000), 1, false, true)]
#[case::unknown_amount(None, 1, Some(1000), 1, false, true)]
#[case::all_amounts_missing(None, 1, None, 1, false, true)]
#[case::conflict_after_missing(None, 1, Some(1100), 1, false, false)]
#[case::conflict_then_restored(Some(1100), 1, Some(1000), 1, false, false)]
#[case::changed_off_session(Some(2000), 2, Some(2000), 2, false, false)]
#[case::changed_reopen(Some(1000), 1, Some(2000), 2, false, true)]
#[case::changed_reopen_without_amount(None, 1, Some(2000), 2, false, false)]
#[case::interrupted(Some(1000), 1, Some(1000), 1, true, false)]
fn off_session_zero_chain_preserves_reopen_prefix(
    #[case] off_amount: Option<i32>,
    #[case] off_volume: i32,
    #[case] reopen_amount: Option<i32>,
    #[case] reopen_volume: i32,
    #[case] interrupt: bool,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, millis: i32, volume: i32, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.update_millis = millis;
        frame.turnover = amount.map(Decimal::from);
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [
        row("10:13:59", 0, 0, Some(0)),
        row("10:14:00", 0, 0, Some(0)),
        row("10:14:15", 0, 1, Some(1000)),
        row("10:14:58", 500, 1, Some(1000)),
        row("10:15:00", 500, off_volume, off_amount),
        row("10:16:00", 0, off_volume, off_amount),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
        // Retire the previous window at its actual cutoff, before
        // advancing through the recess.
        if frame.update_time.as_str() == "10:15:00" {
            let cutoff = row("10:15:02", 0, 0, None).received;
            let _ = series[0].1.close(cutoff, &instrument).unwrap();
        }
    }
    if interrupt {
        source.disconnected();
        series[0].1.interrupt();
    }
    for frame in [
        row("10:30:00", 500, reopen_volume, reopen_amount),
        row("10:30:02", 500, reopen_volume + 1, reopen_amount.map(|amount| amount + 1000)),
        row("10:30:59", 0, reopen_volume + 1, reopen_amount.map(|amount| amount + 1000)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let end = row("10:31:00", 0, 0, None).received;
    let cutoff = row("10:31:02", 0, 0, None).received;
    let bar = series[0].1.close(cutoff, &instrument).unwrap();
    assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
        publish.then_some((end, Quantity::from((reopen_volume - off_volume + 1) as u64))));
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case::initial_at_open(0, false)]
#[case::initial_after_open(500, false)]
#[case::reconnect_at_open(0, true)]
#[case::reconnect_after_open(500, true)]
fn recorded_bar_replay_does_not_claim_an_unobserved_subscription_prefix(
    #[case] millis: i32,
    #[case] reconnect: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    // Starting at a continuous open with a nonzero cumulative amount
    // is not equivalent to having witnessed its auction/prefix.
    if reconnect {
        ingest_recorded_bar_frame(&mut source, &mut series, &row("08:59:00", 0, 100), &instrument, exchange, "RB").unwrap();
        source.disconnected();
        series[0].1.interrupt();
    }
    let mut first = row("09:00:00", 100, 100);
    first.update_millis = millis;
    first.received = snapshot_timestamp(snapshot_datetime(&first).unwrap()).unwrap();
    for frame in [
        first,
        row("09:00:59", 101, 101),
        row("09:01:00", 102, 102),
        row("09:01:59", 103, 103),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let now = row("09:02:02", 103, 103).received;
    let bar = series[0].1.close(now, &instrument).unwrap().unwrap();
    assert_eq!(bar.ts_event, row("09:02:00", 0, 0).received);
    assert_eq!(bar.volume, Quantity::from(2));
    assert_eq!(bar.open, Price::from("102"));
    assert!(series[0].1.deadline().is_none());

    // An invalid cumulative observation retires any still-pending Bar.
    ingest_recorded_bar_frame(&mut source, &mut series, &row("09:02:00", 104, 104), &instrument, exchange, "RB").unwrap();
    assert!(series[0].1.deadline().is_some());
    ingest_recorded_bar_frame(&mut source, &mut series, &row("09:02:01", -1, 104), &instrument, exchange, "RB").unwrap();
    assert!(series[0].1.deadline().is_none());
}
