//! Opening and later-auction attribution shared by trade and Bar projections.

use super::*;

#[test]
fn bar_and_trade_tick_share_auction_and_continuous_counter_facts() {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut state = MarketObservationState::default();
    let mut ticks = TradeTicks::default();
    let mut projection = BarObservationState::default();
    let mut early = BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(bar_schedule::MINUTE));
    let mut late = BarSeries::new(test_bar_type(instrument.id, "1-MINUTE"), BarPeriod::Intraday(bar_schedule::MINUTE));
    let context = (exchange, "RB");
    for (index, (time, volume, amount)) in [
        ("20:58:59", 0, 0),
        ("20:59:00", 20, 20_000),
        ("20:59:00", 20, 20_000),
        ("21:00:00", 22, 22_000),
        ("21:00:30", 23, 23_000),
        ("21:00:59", 23, 23_000),
    ].into_iter().enumerate() {
        let mut row = trade_snapshot("20261008", "20261009", time, volume, 100);
        row.turnover = Some(Decimal::from(amount));
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
        let matched = auction_trade(&snapshot, observed, &instrument, context);
        let trade = ticks.consume(&snapshot, observed, matched, &instrument).unwrap();
        let bar = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB").unwrap();
        let admitted = early.admit_source(observed, bar);
        let late_admitted = (index >= 2).then(|| late.admit_source(observed, bar)).flatten();
        if index == 1 {
            assert_eq!(trade.unwrap().size, Quantity::from(20));
        } else if index == 2 {
            assert!(trade.is_none());
        } else if index == 3 {
            let admitted = admitted.unwrap();
            assert_eq!(admitted.opening_auction.unwrap().quantity, 20);
            assert!(matches!(admitted.activity, BarActivity::Trade { quantity: 2, .. }));
            assert_eq!(trade.unwrap().size, Quantity::from(2));
            assert!(matches!(late_admitted.unwrap().activity, BarActivity::Rebase));
        }
        if let Some(admitted) = admitted {
            early.ingest_on_day(admitted, projection.plan().unwrap());
        }
        if let Some(admitted) = late_admitted {
            late.ingest_on_day(admitted, projection.plan().unwrap());
        }
    }
    let end = trade_snapshot("20261008", "20261009", "21:01:02", 23, 100).received;
    assert_eq!(early.close(end, &instrument).unwrap().unwrap().volume, Quantity::from(23));
    assert!(late.close(end, &instrument).unwrap().is_none());
}

#[rstest]
#[case::within_first_minute("21:00:03", 0, "21:00:30", true)]
#[case::mapped_next_minute("21:00:59", 500, "21:01:30", false)]
#[case::after_first_minute("21:01:03", 0, "21:01:30", false)]
fn verified_auction_zero_prefix_is_not_limited_to_first_second(
    #[case] first: &str,
    #[case] millis: i32,
    #[case] later: &str,
    #[case] first_minute: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |time: &str, volume: i32, price: i32, amount: i32| {
        let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
        frame.turnover = Some(Decimal::from(amount));
        frame
    };
    for frame in [
        row("20:58:59", 0, 100, 0),
        row("20:59:00", 20, 100, 20_000),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let mut opening = row(first, 20, 100, 20_000);
    opening.update_millis = millis;
    opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
    ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
    let later_frame = row(later, 22, 105, 22_100);
    ingest_recorded_bar_frame(&mut source, &mut series, &later_frame, &instrument, exchange, "RB").unwrap();
    let minute = series[0].1.close(row("21:02:02", 22, 105, 22_100).received, &instrument).unwrap().unwrap();
    let expected_end = if first_minute { "21:01:00" } else { "21:02:00" };
    assert_eq!((minute.ts_event, minute.volume, minute.open, minute.close),
        (row(expected_end, 0, 100, 0).received,
         Quantity::from(if first_minute { 22 } else { 2 }),
         Price::from(if first_minute { "100" } else { "105" }), Price::from("105")));
    assert!(series[0].1.deadline().is_none());
    assert_eq!(series[0].1.diagnostics().invalidated_quantity, if first_minute { 0 } else { 20 });
    let tail = row("21:04:59", 22, 105, 22_100);
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("21:05:02", 22, 105, 22_100).received, &instrument).unwrap().unwrap();
    assert_eq!((parent.volume, parent.open, parent.close),
        (Quantity::from(22), Price::from("100"), Price::from("105")));
    assert_eq!(series[1].1.diagnostics().invalidated_quantity, 0);
}

#[rstest]
#[case::within_first_minute("21:00:03", 0, true)]
#[case::mapped_next_minute("21:00:59", 500, false)]
#[case::after_first_minute("21:01:03", 0, false)]
fn verified_auction_positive_prefix_requires_a_containing_window(
    #[case] first: &str,
    #[case] millis: i32,
    #[case] first_minute: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let context = (exchange, "RB");
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let mut ticks = TestTradeTicks::default();
    let row = |time: &str, volume: i32, price: i32, amount: i32| {
        let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
        frame.turnover = Some(Decimal::from(amount));
        frame
    };
    for frame in [
        row("20:58:59", 0, 100, 0),
        row("20:59:00", 20, 100, 20_000),
    ] {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        let trade = ticks.ingest(&snapshot, &instrument, context).unwrap();
        assert_eq!(trade.map(|trade| trade.size), (frame.volume > 0).then_some(Quantity::from(20)));
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let mut opening = row(first, 22, 105, 22_100);
    opening.update_millis = millis;
    opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
    let snapshot = TimedSnapshot::new(&opening, &instrument).unwrap();
    // TradeTick samples the direct adjacent-phase increment at its
    // source coordinate, independently of any Bar's window coverage.
    let tick = ticks.ingest(&snapshot, &instrument, context).unwrap().unwrap();
    assert_eq!((tick.price, tick.size, tick.ts_event, tick.ts_init),
        (Price::from("105"), Quantity::from(2), snapshot.timestamp, opening.received));
    assert!(ticks.ingest(&snapshot, &instrument, context).unwrap().is_none());
    ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
    let minute = series[0].1.close(row("21:02:02", 22, 105, 22_100).received, &instrument).unwrap();
    assert_eq!(minute.map(|bar| (bar.ts_event, bar.volume, bar.open, bar.close)),
        first_minute.then_some((row("21:01:00", 0, 100, 0).received,
            Quantity::from(22), Price::from("100"), Price::from("105"))));
    assert_eq!(series[0].1.diagnostics().invalidated_quantity, if first_minute { 0 } else { 20 });
    assert_eq!(series[0].1.diagnostics().unallocated_quantity, if first_minute { 0 } else { 2 });
    let recovery = row("21:02:30", 23, 106, 23_160);
    let snapshot = TimedSnapshot::new(&recovery, &instrument).unwrap();
    assert_eq!(ticks.ingest(&snapshot, &instrument, context).unwrap().unwrap().size, Quantity::from(1));
    ingest_recorded_bar_frame(&mut source, &mut series, &recovery, &instrument, exchange, "RB").unwrap();
    let recovered = series[0].1.close(row("21:03:02", 23, 106, 23_160).received, &instrument).unwrap().unwrap();
    assert_eq!((recovered.ts_event, recovered.volume),
        (row("21:03:00", 0, 100, 0).received, Quantity::from(1)));
    let tail = row("21:04:59", 23, 106, 23_160);
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("21:05:02", 23, 106, 23_160).received, &instrument).unwrap().unwrap();
    assert_eq!((parent.volume, parent.open, parent.close),
        (Quantity::from(23), Price::from("100"), Price::from("106")));
    assert_eq!(series[1].1.diagnostics().invalidated_quantity, 0);
    assert_eq!(series[1].1.diagnostics().unallocated_quantity, 0);
}

#[rstest]
#[case::empty_baseline(0, 0, false, true)]
#[case::positive_baseline(20, 0, false, false)]
#[case::empty_baseline_after_interrupt(0, 0, true, true)]
#[case::positive_baseline_after_interrupt(20, 0, true, false)]
#[case::observed_matching_after_empty_baseline(0, 20, false, true)]
#[case::observed_matching_after_empty_reset(0, 20, true, true)]
#[case::partial_matching_after_positive_baseline(20, 5, false, false)]
#[case::partial_matching_after_positive_reset(20, 5, true, false)]
fn matching_subscription_baseline_excludes_only_historical_auction_quantity(
    #[case] matched_volume: i32,
    #[case] additional_matching: i32,
    #[case] interrupted: bool,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let context = (exchange, "RB");
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let mut state = MarketObservationState::default();
    let mut projection = BarObservationState::default();
    let row = |clock: &str, volume: i32, price: i32, amount: i32| {
        let mut frame = trade_snapshot("20261008", "20261009", clock, volume, price);
        frame.turnover = Some(Decimal::from(amount));
        frame
    };
    // Shared observations start before this Bar subscription. Reset
    // only the subscription in the interrupted case, not the shared
    // instrument stream (as when a Bar subscription is replaced).
    for (index, frame) in [
        row("20:58:59", 0, 100, 0),
        row("20:59:00", matched_volume, 100, matched_volume * 1000),
        row("20:59:01", matched_volume + additional_matching, 100,
            (matched_volume + additional_matching) * 1000),
        row("21:00:03", matched_volume + additional_matching + 2, 105,
            (matched_volume + additional_matching) * 1000 + 2100),
        row("21:00:59", matched_volume + additional_matching + 2, 105,
            (matched_volume + additional_matching) * 1000 + 2100),
    ].into_iter().enumerate() {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
        let matched = auction_trade(&snapshot, observed, &instrument, context);
        let observation = projection.consume(&snapshot, observed, matched, &instrument, exchange, "RB").unwrap();
        if index == 0 {
            if interrupted {
                assert!(bars.admit_source(observed, observation).is_none());
                bars.interrupt();
            }
            continue;
        }
        if let Some(admitted) = bars.admit_source(observed, observation) {
            if index == 3 {
                assert_eq!(admitted.opening_prefix_verified, publish);
                assert_eq!(matches!(admitted.activity, bar_observation::BarActivity::Rebase), !publish);
                assert_eq!(admitted.opening_auction.map(|trade| trade.quantity),
                    (publish && additional_matching > 0).then_some(additional_matching as u64));
            }
            bars.ingest_on_day(admitted, projection.plan().unwrap());
        }
    }
    let end = row("21:01:02", 0, 100, 0).received;
    assert_eq!(bars.close(end, &instrument).unwrap().map(|bar| (bar.volume, bar.open, bar.close)),
        publish.then_some((Quantity::from((additional_matching + 2) as u64),
            Price::from(if additional_matching > 0 { "100" } else { "105" }), Price::from("105"))));
    let diagnostics = bars.diagnostics();
    assert_eq!(diagnostics.published_quantity, if publish { (additional_matching + 2) as u128 } else { 0 });
    // The direct continuous increment after this subscription's
    // baseline is known even when historical auction carry-in is refused.
    assert_eq!(diagnostics.invalidated_quantity, if publish { 0 } else { 2 });
    assert_eq!(diagnostics.pending_quantity, 0);
    assert!(bars.deadline().is_none());
}

#[rstest]
#[case::positive_in_first_minute("21:00:03", 0, 2, true)]
#[case::positive_in_next_minute("21:00:59", 500, 2, false)]
#[case::positive_after_first_minute("21:01:03", 0, 2, false)]
#[case::zero_after_first_minute("21:01:03", 0, 0, true)]
fn empty_first_auction_provides_prefix_without_synthetic_trades(
    #[case] first: &str,
    #[case] millis: i32,
    #[case] volume: i32,
    #[case] minute_publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut series = [("1", "1-MINUTE"), ("5", "5-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let mut source = TestBarObservations::default();
    let row = |time: &str, volume: i32, price: i32| {
        let mut frame = trade_snapshot("20261008", "20261009", time, volume, price);
        frame.turnover = None;
        frame
    };
    for frame in [row("20:58:59", 0, 100), row("20:59:00", 0, 100)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let mut opening = row(first, volume, 105);
    opening.update_millis = millis;
    opening.received = snapshot_timestamp(snapshot_datetime(&opening).unwrap()).unwrap();
    ingest_recorded_bar_frame(&mut source, &mut series, &opening, &instrument, exchange, "RB").unwrap();
    let later = if first == "21:00:03" { "21:00:30" } else { "21:01:30" };
    let next = row(later, volume + 1, 106);
    ingest_recorded_bar_frame(&mut source, &mut series, &next, &instrument, exchange, "RB").unwrap();
    let minute = series[0].1.close(row("21:02:02", 0, 0).received, &instrument).unwrap();
    let minute_quantity: u64 = if volume == 0 { 1 } else { 3 };
    assert_eq!(minute.map(|bar| (bar.volume, bar.open, bar.close)),
        minute_publish.then_some((Quantity::from(minute_quantity),
            Price::from(if volume == 0 { "106" } else { "105" }), Price::from("106"))));
    assert_eq!(series[0].1.diagnostics().unallocated_quantity, if minute_publish { 0 } else { 2 });
    let tail = row("21:04:59", volume + 1, 106);
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("21:05:02", 0, 0).received, &instrument).unwrap().unwrap();
    assert_eq!((parent.volume, parent.open, parent.close),
        (Quantity::from((volume + 1) as u64),
            Price::from(if volume == 0 { "106" } else { "105" }), Price::from("106")));
}

#[rstest]
#[case(0)]
#[case(5)]
fn later_auction_zero_or_positive_quantity_with_verified_prior_close(
    #[case] quantity: i32,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let mut before = trade_snapshot("20261008", "20261009", "23:00:00", 100, 100);
    before.turnover = Some(100_000.into());
    let snapshot = TimedSnapshot::new(&before, &instrument).unwrap();
    source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
    let row = |time: &str, volume: i32, price: i32, amount: i32| {
        let mut row = trade_snapshot("20261009", "20261009", time, volume, price);
        row.turnover = Some(amount.into());
        row
    };
    for frame in [
        row("08:59:00", 100 + quantity, 100, 100_000 + quantity * 1000),
        row("09:00:00", 102 + quantity, 101, 102_020 + quantity * 1000),
        row("09:00:59", 103 + quantity, 102, 103_040 + quantity * 1000),
    ] {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
            bars.ingest_on_day(observation, source.plan().unwrap());
        }
    }
    let bar = bars.close(row("09:01:02", 103 + quantity, 102, 103_040 + quantity * 1000).received, &instrument).unwrap();
    assert_eq!(bar.map(|bar| bar.volume), Some(Quantity::from((3 + quantity) as u64)));
}

#[rstest]
#[case(0, true)]
#[case(5, false)]
fn missing_later_matching_snapshot_does_not_allocate_positive_volume_to_continuous_open(
    #[case] increment: i32,
    #[case] allocated: bool,
) {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let before = trade_snapshot("20261008", "20261009", "23:00:00", 100, 100);
    let snapshot = TimedSnapshot::new(&before, &instrument).unwrap();
    source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
    let after = trade_snapshot("20261009", "20261009", "09:00:00", 100 + increment, 101);
    let snapshot = TimedSnapshot::new(&after, &instrument).unwrap();
    let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
    if allocated {
        assert!(matches!(observation.activity, BarActivity::NoTrade));
    } else {
        assert!(matches!(observation.activity, BarActivity::Unallocated { quantity: 5, .. }));
    }
    let next = trade_snapshot("20261009", "20261009", "09:00:01", 101 + increment, 102);
    let snapshot = TimedSnapshot::new(&next, &instrument).unwrap();
    let observation = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap().unwrap();
    assert!(matches!(observation.activity, BarActivity::Trade { quantity: 1, .. }));
}

#[test]
fn first_auction_frame_alone_is_not_a_verified_trade() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let context = (exchange, "RB");
    let mut state = MarketObservationState::default();
    let mut bars = BarObservationState::default();
    let mut row = trade_snapshot("20261008", "20261009", "20:59:00", 20, 100);
    row.turnover = Some(20_000.into());
    let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
    let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
    let auction = auction_trade(&snapshot, observed, &instrument, context);
    assert!(auction.is_none());
    assert!(bars.consume(&snapshot, observed, auction, &instrument, exchange, "RB").unwrap().is_none());
    let row = trade_snapshot("20261008", "20261009", "21:00:00", 22, 100);
    let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
    let observed = state.observe(&snapshot, &instrument, context).unwrap().unwrap();
    let bar = bars.consume(&snapshot, observed, None, &instrument, exchange, "RB").unwrap().unwrap();
    assert!(bar.opening_auction.is_none());
    assert!(matches!(bar.activity, bar_observation::BarActivity::Rebase));
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    series.ingest_on_day(bar, bars.plan().unwrap());
    assert!(series.deadline().is_none());
}

#[test]
fn closed_frame_counter_is_not_ignored_by_bar_consumer() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut bars = TestBarObservations::default();
    for (time, volume, expected) in [
        ("10:14:59", 715, Some(false)),
        ("10:24:00", 1000, None),
        ("10:30:01", 900, Some(false)),
        ("10:31:01", 903, Some(false)),
        ("10:32:01", 1001, Some(false)),
        ("10:33:01", 1002, Some(true)),
    ] {
        let mut row = trade_snapshot("20261008", "20261008", time, volume, 100);
        row.turnover = None;
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let observed = bars.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap();
        assert_eq!(observed.map(|bar| matches!(bar.activity, bar_observation::BarActivity::Trade { quantity: 1, .. })), expected);
    }
}

#[rstest]
#[case(
    "20261008",
    "20:59:00",
    "21:00:00",
    "21:00:30",
    "21:01:02",
    Some(22_000),
    20
)]
#[case(
    "20261008",
    "20:59:00",
    "21:00:00",
    "21:00:30",
    "21:01:02",
    Some(21_999),
    0
)]
#[case("20261008", "20:59:00", "21:00:00", "21:00:30", "21:01:02", None, 0)]
#[case(
    "20261009",
    "08:59:00",
    "09:00:00",
    "09:00:30",
    "09:01:02",
    Some(22_000),
    20
)]
fn opening_bar_requires_verified_auction_and_supported_attribution(
    #[case] civil_day: &str,
    #[case] auction: &str,
    #[case] start: &str,
    #[case] later: &str,
    #[case] publish_at: &str,
    #[case] turnover: Option<i32>,
    #[case] expected_auction: u64,
) {
    let calendar = test_calendar();
    let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(bar_type, BarPeriod::Intraday(bar_schedule::MINUTE));
    let mut trades = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot(civil_day, "20261009", time, volume, price);
    let before_time = if auction == "20:59:00" { "20:58:59" } else { "08:58:59" };
    let mut before = row(before_time, 0, 110);
    before.turnover = Some(Decimal::ZERO);
    let mut matching = row(auction, 20, 110);
    matching.turnover = turnover.map(Decimal::from);
    for snapshot in [
        before,
        matching.clone(),
        matching,
        row(start, 22, 101),
        row(later, 23, 103),
        row(if start == "21:00:00" { "21:00:59" } else { "09:00:59" }, 23, 103),
    ] {
        let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = trades
            .ingest_with_calendar(&input, &instrument, calendar, "RB")
            .unwrap()
        {
            bars.ingest_on_day(observation, trades.plan().unwrap());
        }
    }
    let bar = bars
        .close(row(publish_at, 23, 103).received, &instrument)
        .unwrap();
    if expected_auction == 0 {
        assert!(bar.is_none(), "unknown or unsupported auction cannot publish a complete opening bar");
        assert!(bars.deadline().is_none());
        return;
    }
    let bar = bar.unwrap();
    assert_eq!(bar.volume.as_decimal(), Decimal::from(3 + expected_auction));
    let expected_open = if expected_auction > 0 { 110 } else { 101 };
    assert_eq!(
        [bar.open, bar.high, bar.low, bar.close].map(|price| price.as_decimal()),
        [expected_open, expected_open.max(103), 101, 103].map(Decimal::from)
    );
}

// No synthetic exact close: use the observed half-second pair on both
// sides of the phase boundary. Exercise the parent as well as the minute.
#[rstest]
#[case::known_zero(Some(1000), Some(1000), true)]
#[case::missing_left_amount(None, Some(1000), false)]
#[case::missing_right_amount(Some(1000), None, false)]
#[case::conflicting_right_amount(Some(1000), Some(1100), false)]
fn silent_close_positive_reopen_requires_proven_zero_tail(
    #[case] close_amount: Option<i32>,
    #[case] off_amount: Option<i32>,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let mut series = [("1", "1-MINUTE"), ("30", "30-MINUTE")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let row = |clock: &str, millis: i32, volume: i32, price: i32, amount: Option<i32>| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, price);
        frame.update_millis = millis;
        frame.turnover = amount.map(Decimal::from);
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [
        row("09:59:59", 0, 0, 100, Some(0)),
        row("10:00:00", 0, 1, 100, Some(1000)),
        row("10:14:59", 500, 1, 100, close_amount),
        row("10:15:00", 500, 1, 100, off_amount),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    assert_eq!(series[0].1.close(row("10:15:02", 0, 1, 100, None).received, &instrument)
        .unwrap().unwrap().volume, Quantity::from(1));
    assert!(series[1].1.deadline().is_some());
    for frame in [
        row("10:16:00", 0, 1, 100, off_amount),
        row("10:30:00", 500, 3, 105, Some(3100)),
        row("10:30:59", 0, 4, 106, Some(4160)),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let minute = series[0].1.close(row("10:31:02", 0, 4, 106, None).received, &instrument).unwrap();
    assert_eq!(minute.map(|bar| (bar.volume, bar.open, bar.close)),
        publish.then_some((Quantity::from(3), Price::from("105"), Price::from("106"))));
    let tail = row("10:44:59", 0, 4, 106, Some(4160));
    ingest_recorded_bar_frame(&mut source, &mut series, &tail, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("10:45:02", 0, 4, 106, None).received, &instrument).unwrap();
    assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.close)),
        publish.then_some((Quantity::from(4), Price::from("100"), Price::from("106"))));
}

// Full recorded per-subscription admission. A minute can own a verified
// auction without earlier continuous coverage; a spanning parent cannot.
#[rstest]
#[case::exact_close(0, false, false, 500, true, true)]
#[case::silent_close(500, true, false, 500, true, true)]
#[case::ordering_only(500, false, true, 500, true, false)]
#[case::ordering_only_exact_edges(0, false, true, 0, true, false)]
#[case::missing_left_close(500, false, false, 500, false, false)]
#[case::amount_conflict(0, false, false, 500, false, false)]
fn later_auction_prefix_preserves_only_proven_parent_coverage(
    #[case] left_millis: i32,
    #[case] zero_tail: bool,
    #[case] ordering: bool,
    #[case] open_millis: i32,
    #[case] minute_publish: bool,
    #[case] parent_publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let mut series = [("1", "1-MINUTE"), ("3h", "3-HOUR")].map(|(label, period)| {
        let kind = test_bar_type(instrument.id, period);
        (label, BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))
    });
    let row = |day: &str, clock: &str, millis: i32, volume: i32, price: i32, amount: i32| {
        let mut frame = trade_snapshot(day, "20261009", clock, volume, price);
        frame.update_millis = millis;
        frame.turnover = Some(Decimal::from(amount));
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    for frame in [
        row("20261008", "20:58:59", 0, 0, 100, 0),
        row("20261008", "20:59:00", 0, 1, 100, 1000),
        row("20261008", "21:00:00", 0, 2, 100, 2000),
        row("20261008", if left_millis == 0 { "23:00:00" } else { "22:59:59" },
            left_millis, 2, 100, 2000),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    if zero_tail {
        let frame = row("20261008", "23:00:00", 500, 2, 100, 2000);
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let night_cutoff = row("20261008", "23:00:02", 0, 0, 100, 0).received;
    while series[0].1.deadline().is_some_and(|deadline| deadline <= night_cutoff.as_u64()) {
        series[0].1.close(night_cutoff, &instrument).unwrap();
    }
    if ordering {
        // A positive unassigned interval before ordering breaks earlier
        // coverage, while the ordering baseline can prove a fresh auction.
        let frame = row("20261009", "08:58:59", 0, 3, 100, 3000);
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let base = if ordering { 3 } else { 2 };
    let amount = base * 1000 + 2200 - i32::from(left_millis == 0 && !minute_publish);
    for frame in [
        row("20261009", "08:59:00", 0, base + 2, 110, amount),
        row("20261009", "09:00:00", open_millis, base + 3, 105, amount + 1050),
        row("20261009", "09:00:59", 0, base + 4, 106, amount + 2110),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let minute = series[0].1.close(row("20261009", "09:01:02", 0, 0, 100, 0).received, &instrument).unwrap();
    assert_eq!(minute.map(|bar| (bar.volume, bar.open, bar.high, bar.low, bar.close)),
        minute_publish.then_some((Quantity::from(4), Price::from("110"), Price::from("110"),
            Price::from("105"), Price::from("106"))));
    let frame = row("20261009", "09:59:59", 0, base + 4, 106, amount + 2110);
    ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    let parent = series[1].1.close(row("20261009", "10:00:02", 0, 0, 100, 0).received, &instrument).unwrap();
    assert_eq!(parent.map(|bar| (bar.volume, bar.open, bar.close)),
        parent_publish.then_some((Quantity::from(6), Price::from("100"), Price::from("106"))));
}
