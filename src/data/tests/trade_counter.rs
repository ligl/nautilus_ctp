//! Snapshot-derived trade ticks and shared cumulative counter facts.

use super::*;

#[test]
fn trade_ticks_publish_only_observed_forward_volume_with_snapshot_time() {
    use nautilus_model::enums::AggressorSide;

    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut stream = TestTradeTicks::default();
    let mut ingest = |clock, millis, volume, price, reconnect| {
        let mut row = trade_snapshot("20261008", "20261008", clock, volume, price);
        row.update_millis = millis;
        let ts_event = snapshot_timestamp(snapshot_datetime(&row).unwrap()).unwrap();
        row.received = UnixNanos::new(ts_event.as_u64() + 10_000_000);
        if reconnect {
            stream.request_rebase();
        }
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap()
    };

    assert!(ingest("09:00:58", 500, 100, 3079, false).is_none());
    let first = ingest("09:00:59", 500, 105, 3080, false).unwrap();
    assert_eq!(first.instrument_id, instrument.id);
    assert_eq!(first.price, Price::from("3080"));
    assert_eq!(first.size.as_decimal(), Decimal::from(5));
    assert_eq!(first.aggressor_side, AggressorSide::NoAggressor);
    assert_eq!(
        first.ts_event.as_u64(),
        snapshot_timestamp("2026-10-08T09:00:59.5".parse().unwrap())
            .unwrap()
            .as_u64()
    );
    assert_eq!(first.ts_init.as_u64(), first.ts_event.as_u64() + 10_000_000);
    assert!(ingest("09:00:59", 500, 105, 3080, false).is_none());
    let same_time = ingest("09:00:59", 500, 106, 3081, false).unwrap();
    assert_eq!(same_time.ts_event, first.ts_event);
    assert_ne!(same_time.trade_id, first.trade_id);
    assert!(ingest("09:01:01", 0, 120, 3081, true).is_none());
    assert!(ingest("09:01:02", 0, 118, 3081, false).is_none());
    assert!(ingest("09:01:03", 0, 121, 3081, false).is_none());
    let recovered = ingest("09:01:04", 0, 123, 3082, false).unwrap();
    assert_eq!(recovered.size.as_decimal(), Decimal::from(2));
    let sparse = ingest("09:02:05", 0, 140, 3083, false).unwrap();
    assert_eq!(sparse.size, Quantity::from(17));
    assert_eq!(sparse.price, Price::from("3083"));
    assert!(ingest("09:04:05", 0, 140, 3083, false).is_none());
    assert!(ingest("09:06:05", 0, 150, 3084, true).is_none());
    assert_eq!(ingest("09:08:05", 0, 151, 3085, false).unwrap().size, Quantity::from(1));
}

#[test]
fn trade_subscription_does_not_reset_the_market_counter() {
    use observation::{CounterChange, CounterDelta};

    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut state = MarketObservationState::default();
    let mut projection = TradeTicks::default();
    for (second, volume, subscribed) in [(1, 100, false), (2, 105, false), (3, 108, true), (4, 112, true)] {
        let row = trade_snapshot("20261008", "20261008", &format!("09:00:{second:02}"), volume, 3079);
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let observed = state.observe(&snapshot, &instrument, (exchange, "RB")).unwrap().unwrap();
        if second == 3 {
            assert!(matches!(observed.change, CounterChange::Delta(CounterDelta { quantity: 3, .. })));
        }
        if subscribed {
            let result = projection.consume(&snapshot, observed, None, &instrument).unwrap();
            assert_eq!(result.map(|tick| tick.size), (second == 4).then_some(Quantity::from(4)));
        }
    }
}

#[test]
fn trade_ticks_use_first_and_post_reconnect_rows_as_baselines_without_bar_deadlines() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut stream = TestTradeTicks::default();
    let mut ingest = |clock, volume, price_valid: bool, reconnect| {
        let mut row = trade_snapshot("20261008", "20261008", clock, volume, 3079);
        if !price_valid {
            row.last_price = None;
        }
        row.received = UnixNanos::new(row.received.as_u64() + 10 * bar_schedule::SECOND);
        if reconnect {
            stream.request_rebase();
        }
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap()
    };
    assert!(ingest("09:00:58", 100, false, false).is_none());
    assert_eq!(
        ingest("09:00:59", 101, true, false).unwrap().size,
        Quantity::from(1)
    );
    assert!(ingest("09:01:00", 102, false, false).is_none());
    assert_eq!(
        ingest("09:01:01", 104, true, false).unwrap().size,
        Quantity::from(2)
    );
    assert!(ingest("09:01:02", 130, true, true).is_none());
    assert_eq!(
        ingest("09:01:03", 133, true, false).unwrap().size,
        Quantity::from(3)
    );
    assert!(ingest("09:01:04", 150, false, true).is_none());
    assert_eq!(
        ingest("09:01:05", 154, true, false).unwrap().size,
        Quantity::from(4)
    );
}

#[rstest]
#[case::at_open("21:00:00", false, true, true)]
#[case::after_first_second("21:00:03", false, true, true)]
#[case::sparse_open("21:10:00", false, true, true)]
#[case::reconnect("21:00:03", true, true, false)]
#[case::invalid_price("21:00:03", false, false, false)]
fn trade_ticks_sample_adjacent_matching_and_continuous_delta_without_time_budget(
    #[case] clock: &str,
    #[case] reconnect: bool,
    #[case] price_valid: bool,
    #[case] publish: bool,
) {
    use nautilus_model::enums::AggressorSide;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let context = (exchange, "RB");
    let mut stream = TestTradeTicks::default();
    let matching = trade_snapshot("20261008", "20261009", "20:59:00", 20, 100);
    // A subscription starting at a matching observation establishes
    // its own baseline, without claiming the earlier auction volume.
    let input = TimedSnapshot::new(&matching, &instrument).unwrap();
    assert!(stream.ingest(&input, &instrument, context).unwrap().is_none());
    if reconnect {
        stream.request_rebase();
    }
    let mut opening = trade_snapshot("20261008", "20261009", clock, 25, 105);
    // Turnover is optional for sampled positive deltas; it is not a
    // reconstructed per-fill price or a proof of the phase split.
    opening.turnover = None;
    if !price_valid {
        opening.last_price = None;
    }
    opening.received = UnixNanos::new(opening.received.as_u64() + 10_000_000);
    let input = TimedSnapshot::new(&opening, &instrument).unwrap();
    let tick = stream.ingest(&input, &instrument, context).unwrap();
    assert_eq!(tick.map(|tick| (tick.price, tick.size, tick.aggressor_side, tick.ts_event, tick.ts_init)),
        publish.then_some((Price::from("105"), Quantity::from(5), AggressorSide::NoAggressor,
            input.timestamp, opening.received)));
    assert!(stream.ingest(&input, &instrument, context).unwrap().is_none());
    let recovery = trade_snapshot("20261008", "20261009", "21:11:00", 27, 106);
    let input = TimedSnapshot::new(&recovery, &instrument).unwrap();
    assert_eq!(stream.ingest(&input, &instrument, context).unwrap().unwrap().size, Quantity::from(2));
}

#[test]
fn trade_ticks_do_not_allocate_closed_interval_volume_to_the_open() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut stream = TestTradeTicks::default();
    for (time, volume, expected) in [
        ("10:29:59", 100, None),
        ("10:30:00", 105, None),
        ("10:30:01", 107, Some(2)),
    ] {
        let row = trade_snapshot("20261008", "20261008", time, volume, 3100);
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        let trade = stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap();
        assert_eq!(trade.map(|trade| trade.size), expected.map(|size: u32| Quantity::from(size)));
    }
}

#[test]
fn trade_ticks_do_not_treat_uncovered_dates_as_continuous() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    // The final listed business day (Oct 13) does not have complete
    // natural-date coverage: its following night assignment is unknown.
    // Oct 12 is fully covered and provides a valid initial observation.
    for day in ["20261013", "20261014"] {
        let mut stream = TestTradeTicks::default();
        let before = trade_snapshot("20261012", "20261012", "09:00:00", 100, 3100);
        assert!(exchange.session_at("RB", before.received).unwrap().unwrap().is_continuous());
        assert!(stream.ingest(&TimedSnapshot::new(&before, &instrument).unwrap(),
            &instrument, (exchange, "RB")).unwrap().is_none());

        let unknown = trade_snapshot(day, day, "09:00:00", 105, 3101);
        assert_eq!(exchange.session_at("RB", unknown.received),
            Err(crate::calendar::CalendarQueryError::OutOfCoverage));
        assert!(stream.ingest(&TimedSnapshot::new(&unknown, &instrument).unwrap(),
            &instrument, (exchange, "RB")).is_err());
    }
}

#[test]
fn snapshot_trade_identity_is_deterministic_and_turnover_is_not_per_price_evidence() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let make = |time, volume, turnover: i32| {
        let mut row = trade_snapshot("20261008", "20261008", time, volume, 3100);
        row.turnover = Some(turnover.into());
        row
    };
    let replay = || {
        let mut stream = TestTradeTicks::default();
        let mut trades = Vec::new();
        for row in [make("09:00:01", 100, 3_100_000), make("09:00:02", 105, 3_255_000), make("09:00:02", 108, 3_348_000)] {
            let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
            if let Some(trade) = stream.ingest(&snapshot, &instrument, (exchange, "RB")).unwrap() {
                trades.push(trade);
            }
        }
        trades
    };
    let first = replay();
    let second = replay();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].size, Quantity::from(5));
    assert_eq!(first[0].price, Price::from("3100"));
    assert_eq!(first[0].ts_event, first[1].ts_event);
    assert_ne!(first[0].trade_id, first[1].trade_id);
    assert_eq!(first[0].trade_id, second[0].trade_id);
    assert_eq!(first[1].trade_id, second[1].trade_id);
    assert!(first.iter().all(|trade| trade.trade_id.as_str().len() <= 36));
    // Same total quantity, turnover and final price; different price distribution.
    let individual = 3099 * 2 + 3101 * 2 + 3100;
    assert_eq!(individual, 3100 * 5);
}

#[test]
fn trade_ticks_publish_verified_simnow_auction_once_at_the_matching_time() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let calendar = (exchange, "RB");
    let mut stream = TestTradeTicks::default();
    // The first three reference rows from the 2026-12-01 SimNow night open.
    let make = |time, volume, price, turnover| {
        let mut row = trade_snapshot("20261130", "20261201", time, volume, price);
        row.turnover = Some(Decimal::from(turnover));
        row
    };
    let before = make("19:53:17", 0, 3073, 0);
    let auction = make("20:59:00", 7_207, 3071, 221_326_970);
    let continuous = make("21:00:00", 7_267, 3072, 223_169_670);
    let ingest = |stream: &mut TestTradeTicks, row: &MarketSnapshot, calendar| {
        stream
            .ingest(
                &TimedSnapshot::new(row, &instrument).unwrap(),
                &instrument,
                calendar,
            )
            .unwrap()
    };
    assert!(ingest(&mut stream, &before, calendar).is_none());
    let matched = ingest(&mut stream, &auction, calendar).unwrap();
    assert_eq!(
        (matched.price, matched.size, matched.ts_event),
        (Price::from("3071"), Quantity::from(7_207), auction.received)
    );
    assert!(ingest(&mut stream, &auction, calendar).is_none());
    assert_eq!(
        ingest(&mut stream, &continuous, calendar).unwrap().size,
        Quantity::from(60)
    );
    let mut reconnect = TestTradeTicks::default();
    assert!(ingest(&mut reconnect, &auction, calendar).is_none());
    assert_eq!(
        ingest(&mut reconnect, &continuous, calendar).unwrap().size,
        Quantity::from(60)
    );
}

#[rstest]
#[case::exact_close("23:00:00", 51_500, true)]
#[case::last_second_is_not_close("22:59:59", 51_500, false)]
#[case::earlier("22:59:58", 51_500, false)]
#[case::amount_conflict("23:00:00", 51_499, false)]
fn trade_ticks_bridge_a_later_auction_only_with_a_confirmed_prior_close(
    #[case] close: &str,
    #[case] auction_turnover: i32,
    #[case] publishes: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut stream = TestTradeTicks::default();
    let mut ingest = |action_day, clock, volume, price, turnover: i32| {
        let mut row = trade_snapshot(action_day, "20261009", clock, volume, price);
        row.turnover = Some(turnover.into());
        let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
        stream
            .ingest(&snapshot, &instrument, (exchange, "RB"))
            .unwrap()
    };
    assert!(ingest("20261008", close, 50, 100, 50_000).is_none());
    let matched = ingest("20261009", "08:59:00", 51, 150, auction_turnover);
    assert_eq!(
        matched.map(|tick| tick.size),
        publishes.then_some(Quantity::from(1))
    );
    assert_eq!(
        ingest("20261009", "09:00:00", 53, 151, auction_turnover + 3_020)
            .unwrap()
            .size,
        Quantity::from(2),
    );
}

#[rstest]
#[case("08:58:59", true)]
#[case("08:56:00", true)]
#[case("08:54:59", false)]
fn auction_interval_requires_phase_and_amount_not_elapsed_time(#[case] prior: &str, #[case] valid_phase: bool) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    for (amount, expected) in [(51_500, valid_phase), (51_499, false)] {
        let mut stream = TestTradeTicks::default();
        let mut left = trade_snapshot("20261009", "20261009", prior, 50, 100);
        left.turnover = Some(50_000.into());
        let mut right = trade_snapshot("20261009", "20261009", "08:59:00", 51, 150);
        right.turnover = Some(amount.into());
        assert!(stream.ingest(&TimedSnapshot::new(&left, &instrument).unwrap(), &instrument, (exchange, "RB")).unwrap().is_none());
        let tick = stream.ingest(&TimedSnapshot::new(&right, &instrument).unwrap(), &instrument, (exchange, "RB")).unwrap();
        assert_eq!(tick.map(|tick| tick.size), expected.then_some(Quantity::from(1)));
    }
}

#[test]
fn short_gap_to_matching_does_not_prove_the_auction_increment() {
    use super::observation::{CounterChange, CounterDelta, CounterObservation, CounterSample};
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let mut row = trade_snapshot("20261009", "20261009", "08:59:00", 51, 150);
    row.turnover = Some(51_500.into());
    let snapshot = TimedSnapshot::new(&row, &instrument).unwrap();
    let matching = *exchange.session_at("RB", snapshot.timestamp).unwrap().unwrap();
    let previous_time = trade_snapshot("20261009", "20261009", "08:58:59", 50, 100).received;
    let ordering = *exchange.session_at("RB", previous_time).unwrap().unwrap();
    let previous = CounterSample {
        trading_day: matching.trading_day,
        ts_event: previous_time,
        volume: 50,
        turnover: Some(50_000.into()),
        turnover_conflicted: false,
        phase: Some(ordering),
    };
    let current = CounterSample {
        trading_day: matching.trading_day,
        ts_event: snapshot.timestamp,
        volume: 51,
        turnover: Some(51_500.into()),
        turnover_conflicted: false,
        phase: Some(matching),
    };
    // Synthetic observations isolate the attribution contract: a short
    // wall-time gap with no known preceding phase is not an auction proof.
    let observed = |previous| CounterObservation {
        current: Some(current),
        change: CounterChange::Delta(CounterDelta {
            previous, quantity: 1, turnover: Some(1_500.into()),
        }),
        phase: Some(matching),
    };
    let context = (exchange, "RB");
    assert_eq!(auction_trade(&snapshot, observed(previous), &instrument, context).unwrap().quantity, 1);
    assert!(auction_trade(
        &snapshot, observed(CounterSample { phase: None, ..previous }), &instrument, context
    ).is_none());
}

#[test]
fn conflicting_auction_observations_cannot_publish_a_partial_opening_bar() {
    use bar_observation::BarActivity;
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    for (volume, price, turnover) in [(21, 111, 23_110), (20, 110, 22_001)] {
        let mut source = TestBarObservations::default();
        let bar_type = test_bar_type(instrument.id, "1-MINUTE");
        let mut bars = BarSeries::new(bar_type, bars::period(bar_type, instrument.id).unwrap());
        let row = |time, volume, price, turnover: i32| {
            let mut raw = trade_snapshot("20261008", "20261009", time, volume, price);
            raw.turnover = Some(turnover.into());
            raw
        };
        for frame in [
            row("20:58:59", 0, 110, 0),
            row("20:59:00", 20, 110, 22_000),
            row("20:59:01", volume, price, turnover),
            row("21:00:00", volume + 2, 101, turnover + 2_020),
            row("21:00:30", volume + 3, 103, turnover + 3_050),
            row("21:00:59", volume + 3, 103, turnover + 3_050),
            row("21:01:00", volume + 4, 104, turnover + 4_090),
            row("21:01:59", volume + 5, 105, turnover + 5_140),
        ] {
            let snapshot = TimedSnapshot::new(&frame, &instrument).unwrap();
            if let Some(observation) = source.ingest_with_calendar(&snapshot, &instrument, exchange, "RB").unwrap() {
                if frame.update_time.as_str() == "21:00:00" {
                    assert!(matches!(observation.activity, BarActivity::Rebase));
                    assert!(observation.opening_auction.is_none());
                }
                bars.ingest_on_day(observation, source.plan().unwrap());
            }
        }
        let now = row("21:02:02", volume + 5, 105, turnover + 5_140).received;
        let recovered = bars.close(now, &instrument).unwrap().unwrap();
        assert_eq!(recovered.ts_event, row("21:02:00", 0, 0, 0).received);
        assert_eq!(recovered.volume, Quantity::from(2));
        assert!(bars.deadline().is_none());
    }
}
