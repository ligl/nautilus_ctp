//! Bar retirement, timing, deadlines and bounded publication cutoffs.

use super::*;

#[test]
fn live_bar_deadline_cache_only_rescans_when_earliest_owner_is_retired_or_postponed() {
    let a: InstrumentId = "rb2701-XSGE.CTP".parse().unwrap();
    let b: InstrumentId = "cu2701-XSGE.CTP".parse().unwrap();
    let mut current = update_bar_deadline(None, a, Some(100), || panic!("empty minimum"));
    assert_eq!(current, Some((100, a)));
    current = update_bar_deadline(current, b, Some(110), || panic!("later non-owner"));
    assert_eq!(current, Some((100, a)));
    current = update_bar_deadline(current, b, Some(100), || panic!("equal non-owner"));
    assert_eq!(current, Some((100, a)));
    current = update_bar_deadline(current, b, Some(90), || panic!("earlier non-owner"));
    assert_eq!(current, Some((90, b)));
    current = update_bar_deadline(current, b, Some(80), || panic!("earlier owner"));
    assert_eq!(current, Some((80, b)));
    current = update_bar_deadline(current, b, Some(120), || Some((100, a)));
    assert_eq!(current, Some((100, a)));
    current = update_bar_deadline(current, b, None, || panic!("removed non-owner"));
    assert_eq!(current, Some((100, a)));
    current = update_bar_deadline(current, a, None, || None);
    assert_eq!(current, None);
}

#[test]
fn invalid_window_inputs_and_quantity_overflow_cannot_produce_a_bar() {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let phase = phases.iter().find(|phase| phase.is_continuous()).unwrap();
    let (session, _) = plan.session_for_phase(phase).unwrap();
    let width = bar_schedule::MINUTE;
    assert!(plan.window(session, session.start - 1, width).is_none());
    assert!(plan.window(session, session.end + 1, width).is_none());
    assert!(plan.window(session, session.start, 0).is_none());
    assert!(plan.window(session, session.end, width).is_some());

    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bar = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let observe = |offset: u64, quantity| BarObservation {
        open_interest: None,
        session, timestamp: session.start + offset,
        received: (session.start + offset).into(),
        activity: BarActivity::Trade { price: Price::from("100"), quantity },
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None, day_extrema: None,
    };
    // Synthetic internal range test, not a claim about native i32 Volume.
    bar.ingest_on_day(observe(0, u64::MAX), &plan);
    assert!(bar.deadline().is_some());
    bar.ingest_on_day(observe(bar_schedule::SECOND, 1), &plan);
    bar.ingest_on_day(observe(2 * bar_schedule::SECOND, 2), &plan);
    assert!(bar.deadline().is_none());
    assert!(bar.close((session.start + width + 2 * bar_schedule::SECOND).into(), &instrument).unwrap().is_none());
}

#[rstest]
#[case(false)]
#[case(true)]
fn incomplete_progress_is_sticky_until_a_new_window(
    #[case] interrupt: bool,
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
    let observe = |second: u64, activity| BarObservation {
        open_interest: None,
        session,
        timestamp: session.start + second * bar_schedule::SECOND,
        received: (session.start + second * bar_schedule::SECOND).into(),
        activity,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    let trade = BarActivity::Trade { price: Price::from("100"), quantity: 2 };
    // A complete earlier window can still await publication while
    // the current window has no eligible OHLCV.
    bars.ingest_on_day(observe(0, trade), &plan);
    bars.ingest_on_day(observe(59, BarActivity::NoTrade), &plan);
    bars.ingest_on_day(observe(60, BarActivity::Rebase), &plan);
    bars.ingest_on_day(observe(61, trade), &plan);
    let first_end = session.start + 60 * bar_schedule::SECOND;
    let first = bars.close((first_end + bars::CLOSE_DELAY).into(), &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event.as_u64(), first_end);
    assert_eq!(first.volume, Quantity::from(2));
    assert!(bars.deadline().is_none());
    if interrupt {
        bars.interrupt();
    }
    // Neither a valid new trade nor a tail observation can restore
    // the rejected window, with or without an intervening interruption.
    bars.ingest_on_day(observe(90, trade), &plan);
    bars.ingest_on_day(observe(119, BarActivity::NoTrade), &plan);
    assert!(bars.deadline().is_none());
    bars.ingest_on_day(observe(120, trade), &plan);
    bars.ingest_on_day(observe(179, BarActivity::NoTrade), &plan);
    let end = session.start + 180 * bar_schedule::SECOND;
    let recovered = bars.close((end + bars::CLOSE_DELAY).into(), &instrument).unwrap().unwrap();
    assert_eq!(recovered.ts_event.as_u64(), end);
    assert_eq!(recovered.volume, Quantity::from(2));
    assert!(bars.deadline().is_none());
}

#[test]
fn ordered_pending_windows_preserve_unaffected_prefix_and_recovery() {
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
    // Three pending windows, as can occur while a cutoff prefix is
    // being drained. No fixed two-window capacity is assumed.
    for offset in [0, 60, 120] {
        bars.ingest_on_day(observe(offset, trade(Price::from("100"))), &plan);
        bars.ingest_on_day(observe(offset + 59, BarActivity::NoTrade), &plan);
    }
    bars.ingest_on_day(observe(180, BarActivity::Unallocated {
        quantity: 5,
        previous_session: session,
        previous_timestamp: session.start + 179 * second,
    }), &plan);
    bars.ingest_on_day(observe(239, trade(Price::from("110"))), &plan);
    bars.ingest_on_day(observe(240, trade(Price::from("105"))), &plan);
    bars.ingest_on_day(observe(299, BarActivity::NoTrade), &plan);

    let now = UnixNanos::new(session.start + 300 * second + bars::CLOSE_DELAY);
    let first_cutoff = UnixNanos::new(session.start + 60 * second + bars::CLOSE_DELAY);
    let first = bars.close_bar_at(first_cutoff, now, &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event.as_u64(), session.start + 60 * second);
    assert_eq!(first.volume, Quantity::from(2));
    assert!(bars.close_bar_at(first_cutoff, now, &instrument).unwrap().is_none());
    let next = bars.close_bar_at(now, now, &instrument).unwrap().unwrap();
    assert_eq!(next.ts_event.as_u64(), session.start + 120 * second);
    assert_eq!(next.volume, Quantity::from(2));
    let recovered = bars.close_bar_at(now, now, &instrument).unwrap().unwrap();
    assert_eq!(recovered.ts_event.as_u64(), session.start + 300 * second);
    assert_eq!(recovered.volume, Quantity::from(2));
    assert_eq!(recovered.close, Price::from("105"));
    assert!(bars.deadline().is_none());
}

#[test]
fn draining_a_cutoff_cannot_close_a_window_that_became_due_later() {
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
    for second in [0, 59, 60, 119] {
        bars.ingest_on_day(BarObservation {
            open_interest: None,
            session,
            timestamp: session.start + second * bar_schedule::SECOND,
            received: (session.start + second * bar_schedule::SECOND).into(),
            activity: BarActivity::Trade { price: Price::from("100"), quantity: 1 },
            continuity_evidence: None,
            opening_prefix_verified: false, opening_auction: None,
            day_extrema: None,
        }, &plan);
    }
    let first_end = session.start + bar_schedule::MINUTE;
    let second_end = first_end + bar_schedule::MINUTE;
    let cutoff = UnixNanos::new(first_end + bars::CLOSE_DELAY);
    let now = UnixNanos::new(second_end + bars::CLOSE_DELAY);
    let first = bars.close_bar_at(cutoff, now, &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event.as_u64(), first_end);
    assert_eq!(first.ts_init, now);
    assert!(bars.close_bar_at(cutoff, now, &instrument).unwrap().is_none());
    assert_eq!(bars.deadline(), Some(now.as_u64()));
    let second = bars.close_bar_at(now, now, &instrument).unwrap().unwrap();
    assert_eq!(second.ts_event.as_u64(), second_end);
    assert!(bars.deadline().is_none());
}

#[test]
fn ordinary_later_window_does_not_require_near_start_snapshot() {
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
    let observe = |second: u64, activity| BarObservation {
        open_interest: None,
        session,
        timestamp: session.start + second * bar_schedule::SECOND,
        received: (session.start + second * bar_schedule::SECOND).into(),
        activity,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    let trade = BarActivity::Trade { price: Price::from("100"), quantity: 1 };
    // A zero prefix before any observed trade is valid coverage even
    // though it cannot seed OHLCV. The first actual trade sets the open.
    bars.ingest_on_day(observe(0, BarActivity::NoTrade), &plan);
    assert!(bars.deadline().is_none());
    bars.ingest_on_day(observe(30, trade), &plan);
    bars.ingest_on_day(observe(59, BarActivity::NoTrade), &plan);
    // The subscription already has an observed continuous phase.
    // Silence at the next window's start is not a new subscription gap.
    bars.ingest_on_day(observe(70, BarActivity::NoTrade), &plan);
    bars.ingest_on_day(observe(90, trade), &plan);
    bars.ingest_on_day(observe(119, BarActivity::NoTrade), &plan);
    bars.ingest_on_day(observe(120, trade), &plan);
    bars.ingest_on_day(observe(179, BarActivity::NoTrade), &plan);
    let now = (session.start + 182 * bar_schedule::SECOND).into();
    let first = bars.close(now, &instrument).unwrap().unwrap();
    let second = bars.close(now, &instrument).unwrap().unwrap();
    let recovered = bars.close(now, &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event.as_u64(), session.start + 60 * bar_schedule::SECOND);
    assert_eq!(second.ts_event.as_u64(), session.start + 120 * bar_schedule::SECOND);
    assert_eq!(recovered.ts_event.as_u64(), session.start + 180 * bar_schedule::SECOND);
    assert_eq!(first.volume, Quantity::from(1));
    assert_eq!(second.volume, Quantity::from(1));
    assert_eq!(recovered.volume, Quantity::from(1));
    assert!(bars.deadline().is_none());
}

#[test]
fn zero_volume_windows_do_not_publish_before_or_after_a_trade() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut source = TestBarObservations::default();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let row = |time: &str, volume: i32, price: i32| {
        trade_snapshot("20261008", "20261008", time, volume, price)
    };
    for frame in [
        row("08:59:00", 0, 80),
        row("09:00:00", 0, 80),
        row("09:00:59", 0, 80),
        row("09:01:00", 1, 100),
        row("09:01:59", 1, 150),
        row("09:02:00", 1, 150),
        row("09:02:59", 1, 150),
    ] {
        let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
        if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
            bars.ingest_on_day(observation, source.plan().unwrap());
        }
        if frame.update_time.as_str() == "09:00:59" {
            assert!(bars.deadline().is_none());
        }
    }
    let now = row("09:03:02", 1, 150).received;
    let traded = bars.close(now, &instrument).unwrap().unwrap();
    assert_eq!(traded.ts_event, row("09:02:00", 0, 0).received);
    assert_eq!(traded.volume, Quantity::from(1));
    assert_eq!([traded.open, traded.high, traded.low, traded.close], [Price::from("100"); 4]);
    assert!(bars.close(now, &instrument).unwrap().is_none());
    assert!(bars.deadline().is_none());
}

#[test]
fn planned_sparse_bars_sample_positive_quantity_without_filling_empty_windows() {
    let calendar = test_calendar();
    let calendar = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let bar_type = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
    let mut trades = TestBarObservations::default();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    for (time, volume, price) in [
        ("08:59:00", 0, 80),
        ("09:00:00", 1, 100),
        ("09:00:30", 1, 100),
        ("09:00:59", 1, 100),
        ("09:01:00", 1, 100),
        ("09:01:30", 1, 100),
        ("09:01:59", 1, 100),
        ("09:03:10", 5, 120),
        ("09:03:50", 5, 120),
        ("09:04:00", 5, 120),
        ("09:04:50", 5, 120),
        ("09:04:59", 5, 120),
        ("09:05:00", 6, 99),
        ("09:05:50", 7, 98),
        ("09:05:59", 7, 98),
    ] {
        let snapshot = row(time, volume, price);
        let input = TimedSnapshot::new(&snapshot, &instrument).unwrap();
        if let Some(observation) = trades
            .ingest_with_calendar(&input, &instrument, calendar, "RB")
            .unwrap()
        {
            series.ingest_on_day(observation, trades.plan().unwrap());
        }
    }
    let now = row("09:06:02", 7, 98).received;
    let first = series.close(now, &instrument).unwrap().unwrap();
    let sparse = series.close(now, &instrument).unwrap().unwrap();
    let recovered = series.close(now, &instrument).unwrap().unwrap();
    assert_eq!(first.ts_event, row("09:01:00", 0, 0).received);
    assert_eq!(first.volume.as_decimal(), Decimal::ONE);
    // No invented intermediate Bars; the observed quantity is sampled
    // in the later window, not retrospectively distributed.
    assert_eq!(sparse.ts_event, row("09:04:00", 0, 0).received);
    assert_eq!(sparse.volume, Quantity::from(4));
    assert_eq!(sparse.open, Price::from("120"));
    assert_eq!(recovered.ts_event, row("09:06:00", 0, 0).received);
    assert_eq!(recovered.volume.as_decimal(), Decimal::from(2));
    assert!(series.close(now, &instrument).unwrap().is_none());
}

#[test]
fn a_gap_retires_pending_intraday_windows_without_reopening_closed_bars() {
    use bar_observation::{BarActivity, BarObservation};
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let phases = exchange.sessions("RB", "2026-10-08".parse().unwrap()).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(phases.iter().find(|phase| phase.is_continuous()).unwrap()).unwrap();
    let start = session.start;
    let trade = |timestamp| BarObservation {
        open_interest: None,
        session,
        timestamp,
        received: (timestamp).into(),
        activity: BarActivity::Trade { price: Price::from("100"), quantity: 1 },
        day_extrema: None,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
    };
    let first_end = start + bar_schedule::MINUTE;
    let second_end = first_end + bar_schedule::MINUTE;
    series.ingest_on_day(trade(start), &plan);
    series.ingest_on_day(trade(first_end - bar_schedule::SECOND), &plan);
    assert!(series.close((first_end + 2 * bar_schedule::SECOND).into(), &instrument).unwrap().is_some());
    series.ingest_on_day(trade(first_end + 3 * bar_schedule::SECOND), &plan);
    assert!(series.deadline().is_some());
    series.interrupt();
    assert!(series.deadline().is_none());
    series.ingest_on_day(trade(start), &plan);
    series.ingest_on_day(trade(first_end + 5 * bar_schedule::SECOND), &plan);
    assert!(series.deadline().is_none());
    series.ingest_on_day(trade(second_end), &plan);
    series.ingest_on_day(trade(second_end + 59 * bar_schedule::SECOND), &plan);
    assert!(series.close((second_end + bar_schedule::MINUTE + 2 * bar_schedule::SECOND).into(), &instrument).unwrap().is_some());
}

#[rstest]
#[case(0, 0)]
#[case(400, 1000)]
#[case(2000, 2000)]
fn planned_window_deadlines_use_actual_calendar_end_class(
    #[case] ordinary: u64,
    #[case] phase_end: u64,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let phases = exchange.sessions("RB", "2026-10-08".parse().unwrap()).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(
        phases.iter().find(|phase| phase.is_continuous()).unwrap(),
    ).unwrap();
    let policy = bars::CtpBarClosePolicy::from_millis(ordinary, phase_end).unwrap();
    for (period, width, start, end, budget) in [
        ("1-MINUTE", 1, 0, 1, ordinary),
        ("15-MINUTE", 15, 60, 75, phase_end),
        // Ends in the next phase, at 10:45, not a phase boundary.
        ("30-MINUTE", 30, 60, 105, ordinary),
    ] {
        let kind = test_bar_type(instrument.id, period);
        let mut bars = BarSeries::new(kind, BarPeriod::Intraday(width * bar_schedule::MINUTE))
            .with_close_policy(policy);
        let at = session.start + start * bar_schedule::MINUTE;
        bars.ingest_on_day(BarObservation {
            open_interest: None,
            session, timestamp: at, received: at.into(),
            activity: BarActivity::Trade { price: Price::from("100"), quantity: 1 },
            continuity_evidence: None, opening_prefix_verified: false, opening_auction: None, day_extrema: None,
        }, &plan);
        assert_eq!(bars.deadline(), Some(session.start + end * bar_schedule::MINUTE + budget * 1_000_000));
    }
}

#[rstest]
#[case(59_500, 0, 60_000, true)]
#[case(59_500, 750, 60_250, true)]
#[case(60_000, 300, 60_300, false)]
#[case(60_000, 2500, 62_000, false)]
fn ordinary_bar_hybrid_deadline_uses_valid_progress_or_clock(
    #[case] source_ms: u64,
    #[case] receipt_delay_ms: u64,
    #[case] expected_ms: u64,
    #[case] positive: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(
        phases.iter().find(|phase| phase.is_continuous()).unwrap(),
    ).unwrap();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let first = BarObservation {
        open_interest: None,
        session,
        timestamp: session.start,
        received: session.start.into(),
        activity: BarActivity::Trade { price: Price::from("100"), quantity: 2 },
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    bars.ingest_on_day(first, &plan);
    let end = session.start + bar_schedule::MINUTE;
    assert_eq!(bars.deadline(), Some(end + bars::CLOSE_DELAY));
    let receipt = session.start + (source_ms + receipt_delay_ms) * 1_000_000;
    bars.ingest_on_day(BarObservation {
        open_interest: None,
        timestamp: session.start + source_ms * 1_000_000,
        received: receipt.into(),
        activity: if positive {
            BarActivity::Trade { price: Price::from("105"), quantity: 3 }
        } else { BarActivity::NoTrade },
        ..first
    }, &plan);
    let expected = session.start + expected_ms * 1_000_000;
    assert_eq!(bars.deadline(), Some(expected));
    assert!(bars.close_bar_at((expected - 1).into(), receipt.max(expected).into(), &instrument).unwrap().is_none());
    let bar = bars.close_bar_at(expected.into(), receipt.max(expected).into(), &instrument).unwrap().unwrap();
    assert_eq!(bar.ts_event.as_u64(), end);
    assert_eq!(bar.ts_init.as_u64(), receipt.max(expected));
    assert_eq!(bar.volume, Quantity::from(2));
    assert_eq!(bar.close, Price::from("100"));
    let next = bars.close((end + bar_schedule::MINUTE + bars::CLOSE_DELAY).into(), &instrument).unwrap();
    assert_eq!(next.map(|bar| (bar.volume, bar.open)),
        positive.then_some((Quantity::from(3), Price::from("105"))));
    assert!(bars.deadline().is_none());
}

#[test]
fn pending_bar_admits_reserved_prefix_until_retired() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(
        instrument, MarketCalendar::Borrowed(exchange),
    );
    let mut desired = Subscriptions::default();
    desired.bars.insert(kind, BarSubscription { period, instance: 1, standard: true, custom: None });
    market.configure(desired, 0);
    for (i, (clock, volume)) in [
        ("08:59:00", 0), ("09:00:00", 1),
    ].into_iter().enumerate() {
        assert!(market.process_frame(
            worker_test_frame("20261008", clock, volume, i as u64 + 1),
            |_| panic!("unexpected output before Bar close"),
        ).unwrap());
    }
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let cutoff = at("09:01:02");
    let now = at("09:01:03");
    // Simulate a callback reserved in the frozen FIFO prefix whose
    // recorded receipt is after the nominal deadline.
    let mut reserved = worker_test_frame("20261008", "09:00:59", 2, 3);
    reserved.ts_init = now;
    assert!(market.process_frame(reserved, |_| panic!("unexpected output")).unwrap());
    let mut output = Vec::new();
    assert!(market.close_due(cutoff, now, |data| {
        output.push(data);
        Ok(true)
    }).unwrap());
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one Bar"); };
    assert_eq!(bar.ts_event, at("09:01:00"));
    assert_eq!(bar.ts_init, now);
    assert_eq!(bar.volume, Quantity::from(2));

    // The next callback was not part of the drained prefix. Even with
    // the same source timestamp, its increment cannot reopen the Bar.
    let mut late = worker_test_frame("20261008", "09:00:59", 3, 4);
    late.ts_init = now;
    assert!(market.process_frame(late, |_| panic!("unexpected output")).unwrap());
    assert!(market.next_deadline().is_none());
    let mut next = worker_test_frame("20261008", "09:01:04", 4, 5);
    next.ts_init = at("09:01:04");
    assert!(market.process_frame(next, |_| panic!("unexpected output")).unwrap());
    output.clear();
    let next_cutoff = at("09:02:02");
    assert!(market.close_due(next_cutoff, next_cutoff, |data| {
        output.push(data);
        Ok(true)
    }).unwrap());
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected next Bar"); };
    assert_eq!(bar.ts_event, at("09:02:00"));
    assert_eq!(bar.volume, Quantity::from(1));
    assert!(market.next_deadline().is_none());
}

#[rstest]
#[case(0, true)]
#[case(1, false)]
fn empty_window_uses_receipt_deadline_even_without_timer(
    #[case] beyond_cutoff_ns: u64,
    #[case] publish: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(
        phases.iter().find(|phase| phase.is_continuous()).unwrap(),
    ).unwrap();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    let end = session.start + bar_schedule::MINUTE;
    let cutoff = end + bars::CLOSE_DELAY;
    let first = BarObservation {
        open_interest: None,
        session,
        timestamp: session.start,
        received: session.start.into(),
        activity: BarActivity::NoTrade,
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    };
    series.ingest_on_day(first, &plan);
    assert!(series.deadline().is_none());
    series.ingest_on_day(BarObservation {
        open_interest: None,
        timestamp: end - bar_schedule::SECOND,
        received: (cutoff + beyond_cutoff_ns).into(),
        activity: BarActivity::Trade { price: Price::from("100"), quantity: 1 },
        ..first
    }, &plan);
    let now = UnixNanos::new(cutoff + beyond_cutoff_ns);
    let result = series.close(now, &instrument).unwrap();
    assert_eq!(result.map(|bar| (bar.ts_event.as_u64(), bar.volume)),
        publish.then_some((end, Quantity::from(1))));
    assert!(series.deadline().is_none());
}

#[test]
fn market_drains_all_due_windows_under_one_frozen_cutoff() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(
        instrument, MarketCalendar::Borrowed(exchange),
    );
    let mut desired = Subscriptions::default();
    desired.bars.insert(kind, BarSubscription { period, instance: 1, standard: true, custom: None });
    market.configure(desired, 0);
    for (i, (clock, volume)) in [
        ("08:59:00", 0), ("09:00:00", 1),
        ("09:01:00", 2), ("09:02:00", 3),
    ].into_iter().enumerate() {
        assert!(market.process_frame(
            worker_test_frame("20261008", clock, volume, i as u64 + 1),
            |_| panic!("unexpected output before Bar close"),
        ).unwrap());
    }
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let cutoff = at("09:02:02");
    let now = at("09:03:02");
    let mut output = Vec::new();
    assert!(market.close_due(cutoff, now, |data| {
        output.push(data);
        Ok(true)
    }).unwrap());
    let [Data::Bar(first), Data::Bar(second)] = output.as_slice() else {
        panic!("expected exactly two eligible windows");
    };
    assert_eq!(first.ts_event, at("09:01:00"));
    assert_eq!(second.ts_event, at("09:02:00"));
    assert_eq!(first.ts_init, now);
    assert_eq!(second.ts_init, now);
    assert_eq!(first.volume, Quantity::from(1));
    assert_eq!(second.volume, Quantity::from(1));
    assert_eq!(market.next_deadline(), Some(now.as_u64()));
    output.clear();
    assert!(market.close_due(now, now, |data| {
        output.push(data);
        Ok(true)
    }).unwrap());
    let [Data::Bar(third)] = output.as_slice() else {
        panic!("expected only the newly eligible window");
    };
    assert_eq!(third.ts_event, at("09:03:00"));
    assert_eq!(third.volume, Quantity::from(1));
    assert!(market.next_deadline().is_none());
}

#[rstest]
#[case::timely(0, 0, true)]
#[case::timely_after_positive_boundary_budget(1500, 0, true)]
#[case::cutoff(0, 2000, true)]
#[case::event_at_cutoff(2000, 0, true)]
#[case::late(1500, 1000, true)]
fn sparse_ordinary_parent_closes_without_a_timely_following_snapshot(
    #[case] event_offset_ms: u64,
    #[case] delay_ms: u64,
    #[case] publish: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "5-MINUTE");
    let mut series = [("5", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, volume| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame
    };
    for frame in [row("08:59:00", 0), row("09:00:00", 1)] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    let cutoff = row("09:05:02", 1).received;
    let boundary_time = if event_offset_ms >= 2000 {
        "09:05:02"
    } else if event_offset_ms >= 1000 {
        "09:05:01"
    } else {
        "09:05:00"
    };
    let mut boundary = row(boundary_time, 1);
    boundary.update_millis = (event_offset_ms % 1000) as i32;
    boundary.received = UnixNanos::new(
        snapshot_timestamp(snapshot_datetime(&boundary).unwrap()).unwrap().as_u64()
            + delay_ms * 1_000_000,
    );
    let mut bar = None;
    if boundary.received >= cutoff {
        bar = series[0].1.close(cutoff, &instrument).unwrap();
    }
    ingest_recorded_bar_frame(&mut source, &mut series, &boundary, &instrument, exchange, "RB").unwrap();
    if bar.is_none() {
        bar = series[0].1.close(cutoff, &instrument).unwrap();
    }
    assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
        publish.then_some((row("09:05:00", 1).received, Quantity::from(1))));
    assert!(series[0].1.deadline().is_none());
}

#[test]
fn exact_phase_end_is_left_owned_and_zero_progress_does_not_shorten_deadline() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut series = [("1", BarSeries::new(kind, bars::period(kind, instrument.id).unwrap()))];
    let mut source = TestBarObservations::default();
    let row = |clock: &str, millis: i32, volume: i32| {
        let mut frame = trade_snapshot("20261008", "20261008", clock, volume, 100);
        frame.update_millis = millis;
        frame.turnover = Some(Decimal::from(volume * 1000));
        frame.received = snapshot_timestamp(snapshot_datetime(&frame).unwrap()).unwrap();
        frame
    };
    let end = row("10:15:00", 0, 0).received;
    let fallback = row("10:15:02", 0, 0).received;
    for frame in [
        row("10:13:59", 0, 0),
        row("10:14:00", 0, 1),
        row("10:14:59", 500, 2),
        row("10:15:00", 0, 3),
        row("10:15:00", 0, 4),
    ] {
        ingest_recorded_bar_frame(&mut source, &mut series, &frame, &instrument, exchange, "RB").unwrap();
    }
    assert_eq!(series[0].1.deadline(), Some(fallback.as_u64()));
    assert!(series[0].1.close(end, &instrument).unwrap().is_none());
    let progress = row("10:15:00", 500, 4);
    ingest_recorded_bar_frame(&mut source, &mut series, &progress, &instrument, exchange, "RB").unwrap();
    assert_eq!(series[0].1.deadline(), Some(fallback.as_u64()));
    assert!(series[0].1.close(progress.received, &instrument).unwrap().is_none());
    let bar = series[0].1.close(fallback, &instrument).unwrap().unwrap();
    assert_eq!(bar.ts_event, end);
    assert_eq!(bar.ts_init, fallback);
    assert_eq!(bar.volume, Quantity::from(4));
    assert!(series[0].1.deadline().is_none());

    // Later abnormal quantity cannot mutate a retired standard Bar.
    let later = row("10:15:03", 0, 5);
    ingest_recorded_bar_frame(&mut source, &mut series, &later, &instrument, exchange, "RB").unwrap();
    let diagnostics = series[0].1.diagnostics();
    assert_eq!(diagnostics.published_quantity, 4);
    assert_eq!(diagnostics.unallocated_quantity, 1);
    assert_eq!(diagnostics.invalidated_quantity, 0);
    assert!(series[0].1.deadline().is_none());
}

#[rstest]
#[case("1-MINUTE", "10:14:00", "10:15:00", true)]
#[case("15-MINUTE", "10:00:00", "10:15:00", true)]
#[case("30-MINUTE", "10:00:00", "10:45:00", false)]
fn clock_close_distinguishes_final_phase_silence_from_unobserved_phase(
    #[case] period: &str,
    #[case] start: &str,
    #[case] end: &str,
    #[case] publish: bool,
) {
    use bar_observation::{BarActivity, BarObservation};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let day = "2026-10-08".parse().unwrap();
    let phases = exchange.sessions("RB", day).unwrap();
    let plan = bar_schedule::BarDayPlan::new(phases).unwrap();
    let (session, _) = plan.session_for_phase(
        phases.iter().find(|phase| phase.is_continuous()).unwrap(),
    ).unwrap();
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 100).received;
    let kind = test_bar_type(instrument.id, period);
    let mut bars = BarSeries::new(kind, bars::period(kind, instrument.id).unwrap());
    bars.ingest_on_day(BarObservation {
        open_interest: None,
        session,
        timestamp: at(start).as_u64(),
        received: at(start),
        activity: BarActivity::Trade { price: Price::from("100"), quantity: 2 },
        continuity_evidence: None,
        opening_prefix_verified: false, opening_auction: None,
        day_extrema: None,
    }, &plan);
    let cutoff = UnixNanos::new(at(end).as_u64() + bars::CLOSE_DELAY);
    assert_eq!(bars.deadline(), Some(cutoff.as_u64()));
    let bar = bars.close(cutoff, &instrument).unwrap();
    assert_eq!(bar.map(|bar| (bar.ts_event, bar.volume)),
        publish.then_some((at(end), Quantity::from(2))));
    assert!(bars.deadline().is_none());
}
