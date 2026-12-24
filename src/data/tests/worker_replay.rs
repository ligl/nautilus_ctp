//! Instrument projection admission, interruption, recording and deterministic replay.

use super::*;

#[test]
fn recording_queue_preserves_subscription_admission_and_projection() {
    use std::{num::NonZeroUsize, time::Instant};
    use super::recording::recording_channel;

    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let adopted = Instant::now();
    for raw_subscription in [false, true] {
        let mut market = InstrumentData::new(instrument(), MarketCalendar::Borrowed(exchange));
        let mut desired = Subscriptions::default();
        desired.set_quotes(true).unwrap();
        desired.set_raw(raw_subscription).unwrap();
        market.configure(desired, adopted);
        let (sender, receiver) = recording_channel(NonZeroUsize::new(2).unwrap());
        market.recording = Some(sender);

        let mut counts = [0, 0];
        let mut dropped = None;
        for index in 0..=5 {
            let at = adopted + Duration::from_nanos(index as u64);
            let mut input = worker_test_frame("20261008", "09:00:01", index, at);
            input.bids[0].volume += index;
            if index == 3 {
                dropped = Some(input.ts_init);
            }
            assert!(market.process_frame_with_recording(input, Some(RecordingSnapshot::native), |data| {
                match data {
                    Data::Quote(_) => counts[0] += 1,
                    Data::Custom(_) => counts[1] += 1,
                    _ => panic!("unexpected output"),
                }
                Ok(true)
            }).unwrap());
        }
        assert_eq!(counts, [5, if raw_subscription { 5 } else { 0 }]);
        assert_eq!(receiver.first_dropped_at(), dropped);
        for volume in [1, 2] {
            let RecordingEvent::Snapshot(snapshot) = receiver.try_recv().unwrap() else {
                panic!("expected an admitted snapshot");
            };
            let tick = snapshot.into_tick();
            assert_eq!(tick.volume, volume);
            assert_eq!(tick.action_day, "20261008");
            assert!(tick.exchange_timestamp.is_some());
        }
        assert!(receiver.try_recv().is_err());
    }
}

#[test]
fn worker_and_recorded_replay_agree_on_bar_admission_and_counter_interruption() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    let mut publisher = DataPublisher::new(sender.into()).unwrap();
    let now = std::time::Instant::now();
    let mut desired = Subscriptions::default();
    desired.bars.insert(kind, BarSubscription { period, instance: 1, standard: true, custom: None });
    market.configure(desired, now - Duration::from_millis(1));
    let mut source = TestBarObservations::default();
    let mut replay = [("1", BarSeries::new(kind, period))];
    for (clock, volume) in [
        ("09:00:00", 100),
        ("09:00:59", 101),
        ("09:01:00", 102),
        ("09:01:30", 103),
        ("09:01:59", -1),
        ("09:02:00", 104),
        ("09:02:59", 105),
        ("09:03:00", 106),
        ("09:03:59", 107),
    ] {
        let mut raw = worker_test_frame("20261008", clock, volume, now);
        let normalized = MarketSnapshot::from_raw(&mut raw, &instrument, true, false, true, false).unwrap();
        assert!(market.process(raw, &mut publisher).unwrap());
        ingest_recorded_bar_frame(&mut source, &mut replay, &normalized, &instrument, exchange, "RB").unwrap();
        assert_eq!(market.next_deadline(), replay[0].1.deadline());
        if matches!(clock, "09:00:59" | "09:01:59" | "09:02:59") {
            assert!(market.next_deadline().is_none());
        }
        if clock == "09:01:30" {
            assert!(market.next_deadline().is_some());
        }
    }
    let cutoff = trade_snapshot("20261008", "20261008", "09:04:02", 107, 3100).received;
    let worker = market.bars.get_mut(&kind).unwrap().1.close_bar_at(cutoff, cutoff, &instrument).unwrap().unwrap();
    let recorded = replay[0].1.close(cutoff, &instrument).unwrap().unwrap();
    assert_eq!(worker.ts_event, recorded.ts_event);
    assert_eq!(worker.ts_event, trade_snapshot("20261008", "20261008", "09:04:00", 0, 3100).received);
    assert_eq!([worker.open, worker.high, worker.low, worker.close], [recorded.open, recorded.high, recorded.low, recorded.close]);
    assert_eq!(worker.volume, recorded.volume);
    assert_eq!(worker.volume, Quantity::from(2));
    assert!(market.next_deadline().is_none());
    assert!(replay[0].1.deadline().is_none());
    assert!(events.is_empty());
    publication::remove_handler(&mut Some(publisher.correlation())).unwrap();
}

#[test]
fn replay_feed_rearms_close_at_progress_receipt_and_admits_equal_time_prefix() {
    use nautilus_common::clock::VirtualClock;
    let instrument = instrument();
    let id = instrument.id;
    let kind = test_bar_type(id, "1-MINUTE");
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let start = at("08:59:00");
    let mut clock = VirtualClock::new();
    clock.advance_time(start, true);
    let clock = Rc::new(RefCell::new(clock));
    let client_id = ClientId::from("CTP-REPLAY");
    let (mut client, feed) = replay::CtpReplayDataClient::new(
        client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
    ).unwrap();
    client.start().unwrap();
    client.subscribe_bars(SubscribeBars::new(
        vec![kind], Some(client_id), Some(id.venue), Default::default(), start, None, None,
    )).unwrap();
    for (time, volume) in [("08:59:00", 0), ("09:00:00", 1)] {
        let raw = worker_test_frame("20261008", time, volume, ());
        let ts = raw.ts_init;
        clock.borrow_mut().advance_time(ts, true);
        assert!(feed.ingest(raw.into_tick(id, Some(ts))).unwrap().is_empty());
    }
    assert_eq!(feed.next_deadline(), Some(at("09:01:02")));
    let receipt = at("09:01:01");
    clock.borrow_mut().advance_time(receipt, true);
    for (time, volume) in [("09:01:00", 2), ("09:01:00", 3)] {
        let mut raw = worker_test_frame("20261008", time, volume, ());
        let source = raw.ts_init;
        raw.ts_init = receipt;
        assert!(feed.ingest(raw.into_tick(id, Some(source))).unwrap().is_empty());
    }
    assert_eq!(feed.next_deadline(), Some(receipt));
    let output = feed.close_due().unwrap();
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one prior Bar"); };
    assert_eq!(bar.ts_event, at("09:01:00"));
    assert_eq!(bar.ts_init, receipt);
    assert_eq!(bar.volume, Quantity::from(1));
    let next = at("09:02:02");
    assert_eq!(feed.next_deadline(), Some(next));
    clock.borrow_mut().advance_time(next, true);
    let output = feed.close_due().unwrap();
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected next Bar"); };
    assert_eq!(bar.volume, Quantity::from(2));
    assert_eq!(bar.ts_init, next);
    assert!(feed.next_deadline().is_none());
    client.dispose().unwrap();
}

#[test]
fn replay_client_subscriptions_and_feed_drive_production_bar() {
    use nautilus_common::clock::VirtualClock;
    let instrument = instrument();
    let id = instrument.id;
    let kind = test_bar_type(id, "5-MINUTE");
    let mut clock = VirtualClock::new();
    let start = trade_snapshot("20261008", "20261008", "08:59:00", 0, 3100).received;
    clock.advance_time(start, true);
    let clock = Rc::new(RefCell::new(clock));
    let client_id = ClientId::from("CTP-REPLAY");
    let (mut client, feed) = replay::CtpReplayDataClient::new(
        client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
    ).unwrap();
    client.start().unwrap();
    client.subscribe_bars(SubscribeBars::new(
        vec![kind], Some(client_id), Some(id.venue), Default::default(), start, None, None,
    )).unwrap();

    for (time, volume) in [
        ("08:59:00", 0), ("09:00:00", 1), ("09:03:00", 1),
        ("09:03:30", 2), ("09:04:59", 2),
    ] {
        let raw = worker_test_frame("20261008", time, volume, ());
        let ts = raw.ts_init;
        clock.borrow_mut().advance_time(ts, true);
        let tick = raw.into_tick(id, Some(ts));
        assert!(feed.ingest(tick).unwrap().is_empty());
    }
    let close = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
    assert_eq!(feed.next_deadline(), Some(close));
    clock.borrow_mut().advance_time(close, true);
    let output = feed.close_due().unwrap();
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected replay bar"); };
    assert_eq!(bar.bar_type, kind);
    assert_eq!(bar.ts_event, trade_snapshot("20261008", "20261008", "09:05:00", 2, 3100).received);
    assert_eq!(bar.ts_init, close);
    assert_eq!(bar.volume, Quantity::from(2));
    assert!(feed.next_deadline().is_none());
    assert!(feed.close_due().unwrap().is_empty());
    client.dispose().unwrap();
    assert!(client.is_disconnected());
}

#[test]
fn replay_restart_readopts_retained_subscriptions_without_bridging_gap() {
    use nautilus_common::clock::VirtualClock;
    let instrument = instrument();
    let id = instrument.id;
    let kind = test_bar_type(id, "1-MINUTE");
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let mut clock = VirtualClock::new();
    clock.advance_time(at("08:59:00"), true);
    let clock = Rc::new(RefCell::new(clock));
    let client_id = ClientId::from("CTP-REPLAY");
    let (mut client, feed) = replay::CtpReplayDataClient::new(
        client_id, vec![instrument], Arc::new(test_calendar()), clock.clone(),
    ).unwrap();
    client.start().unwrap();
    client.subscribe_bars(SubscribeBars::new(
        vec![kind], Some(client_id), Some(id.venue), Default::default(), at("08:59:00"), None, None,
    )).unwrap();
    client.subscribe_trades(SubscribeTrades::new(
        id, Some(client_id), None, Default::default(), at("08:59:00"), None, None,
    )).unwrap();
    let input = |time, volume| {
        let mut raw = worker_test_frame("20261008", time, volume, ());
        raw.last_price = Some(3100.0);
        let ts = raw.ts_init;
        clock.borrow_mut().advance_time(ts, true);
        raw.into_tick(id, Some(ts))
    };
    let trade_sizes = |data: &[Data]| data.iter().filter_map(|data| match data {
        Data::Trade(tick) => Some(tick.size),
        _ => None,
    }).collect::<Vec<_>>();
    assert!(feed.ingest(input("08:59:00", 0)).unwrap().is_empty());
    feed.ingest(input("09:00:00", 100)).unwrap();
    assert_eq!(trade_sizes(&feed.ingest(input("09:00:10", 105)).unwrap()), vec![Quantity::from(5)]);
    assert!(feed.next_deadline().is_some());

    client.stop().unwrap();
    assert!(client.is_disconnected());
    assert!(feed.next_deadline().is_none());
    assert!(feed.ingest(input("09:00:20", 120)).is_err());
    client.start().unwrap();
    // No repeated subscription command. An idempotent start must not
    // replace the already admitted endpoints.
    assert!(feed.ingest(input("09:00:30", 130)).unwrap().is_empty());
    client.start().unwrap();
    assert_eq!(trade_sizes(&feed.ingest(input("09:00:50", 138)).unwrap()), vec![Quantity::from(8)]);
    assert_eq!(trade_sizes(&feed.ingest(input("09:01:03", 140)).unwrap()), vec![Quantity::from(2)]);
    clock.borrow_mut().advance_time(at("09:02:02"), true);
    let output = feed.close_due().unwrap();
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected recovered minute"); };
    assert_eq!(bar.bar_type, kind);
    assert_eq!(bar.ts_event, at("09:02:00"));
    assert_eq!(bar.volume, Quantity::from(2));
    assert!(feed.next_deadline().is_none());
    client.reset().unwrap();
    client.start().unwrap();
    assert!(feed.ingest(input("09:02:03", 142)).unwrap().is_empty());
}

#[test]
fn replay_receipt_order_uses_the_same_market_processing_and_close_as_live() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "5-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut live = InstrumentData::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    // Replay uses the same source observation and projection without a
    // native connection or a real monotonic clock.
    let mut replay = InstrumentData::<u64>::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let mut publisher = DataPublisher::new(sender.into()).unwrap();
    let now = std::time::Instant::now();
    let mut desired = Subscriptions::default();
    desired.bars.insert(kind, BarSubscription { period, instance: 1, standard: true, custom: None });
    live.configure(desired.clone(), now - Duration::from_millis(1));
    replay.configure(desired, 0);
    let mut output = Vec::new();
    for (i, (clock, volume)) in [
        ("08:59:00", 0), ("09:00:00", 1), ("09:03:00", 1),
        ("09:03:30", 2),
    ].into_iter().enumerate() {
        assert!(live.process(worker_test_frame("20261008", clock, volume, now), &mut publisher).unwrap());
        assert!(replay.process_frame(worker_test_frame("20261008", clock, volume, i as u64 + 1), |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        assert_eq!(live.next_deadline(), replay.next_deadline());
    }
    assert!(output.is_empty());
    assert!(events.is_empty());
    let cutoff = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
    assert!(live.close_due(cutoff, cutoff, |data| publisher.publish(data)).unwrap());
    assert!(replay.close_due(cutoff, cutoff, |data| {
        output.push(data);
        Ok(true)
    }).unwrap());
    let DataEvent::Data(Data::Bar(live_bar)) = events.try_recv().unwrap() else {
        panic!("expected live bar");
    };
    let [Data::Bar(replay_bar)] = output.as_slice() else {
        panic!("expected one replay bar");
    };
    assert_eq!(live_bar.bar_type, replay_bar.bar_type);
    assert_eq!(live_bar.ts_event, replay_bar.ts_event);
    assert_eq!(live_bar.ts_init, replay_bar.ts_init);
    assert_eq!([live_bar.open, live_bar.high, live_bar.low, live_bar.close],
               [replay_bar.open, replay_bar.high, replay_bar.low, replay_bar.close]);
    assert_eq!(live_bar.volume, replay_bar.volume);
    assert_eq!(live_bar.volume, Quantity::from(2));
    assert!(events.is_empty());
    assert!(live.next_deadline().is_none());
    assert!(replay.next_deadline().is_none());
    publication::remove_handler(&mut Some(publisher.correlation())).unwrap();
}

#[rstest]
#[case::silent(false, 0)]
#[case::interrupted(true, 0)]
#[case::queued_silent(false, 6)]
#[case::queued_interrupted(true, 6)]
fn worker_sparse_silence_is_not_a_counter_or_bar_interruption(
    #[case] interrupt: bool,
    #[case] queue_age_secs: u64,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "5-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    let mut publisher = DataPublisher::new(sender.into()).unwrap();
    // Model a callback already waiting in the FIFO without sleeping or
    // altering its captured wall-clock receipt or source time.
    let now = std::time::Instant::now() - Duration::from_secs(queue_age_secs);
    let mut desired = Subscriptions::default();
    desired.bars.insert(kind, BarSubscription { period, instance: 1, standard: true, custom: None });
    market.configure(desired, now - Duration::from_millis(1));

    for (clock, volume) in [("08:59:00", 0), ("09:00:00", 1)] {
        assert!(market.process(worker_test_frame("20261008", clock, volume, now), &mut publisher).unwrap());
    }
    let deadline = market.next_deadline().unwrap();
    // No observation is not an interruption. The next source timestamp
    // advances by three minutes without any synthetic state transition.
    if interrupt {
        market.interrupt_streams();
        assert!(market.next_deadline().is_none());
    } else {
        assert_eq!(market.next_deadline(), Some(deadline));
    }

    for (clock, volume) in [("09:03:00", 1), ("09:03:30", 2), ("09:04:59", 2)] {
        assert!(market.process(worker_test_frame("20261008", clock, volume, now), &mut publisher).unwrap());
    }
    let cutoff = trade_snapshot("20261008", "20261008", "09:05:02", 2, 3100).received;
    let bar = market.bars.get_mut(&kind).unwrap().1.close_bar_at(cutoff, cutoff, &instrument).unwrap();
    assert_eq!(bar.map(|bar| (bar.ts_event.as_u64(), bar.volume, bar.open, bar.close)),
        (!interrupt).then_some((deadline - bars::CLOSE_DELAY, Quantity::from(2),
                                Price::from("3100"), Price::from("3100"))));
    assert!(market.next_deadline().is_none());
    assert!(events.is_empty());
    publication::remove_handler(&mut Some(publisher.correlation())).unwrap();
}

#[rstest]
#[case::timely(0)]
#[case::queued(6)]
fn worker_preserves_counter_facts_across_subscriptions_invalid_prices_and_recovery(
    #[case] queue_age_secs: u64,
) {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut market = InstrumentData::new(instrument(), MarketCalendar::Borrowed(exchange));
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let mut publisher = DataPublisher::new(sender.into()).unwrap();
    // Preserve the exact relative subscription boundaries even when all
    // frames have waited longer than the former queue-age threshold.
    let now = std::time::Instant::now() - Duration::from_secs(queue_age_secs);
    let original = now - Duration::from_millis(20);
    let boundary = now - Duration::from_millis(10);
    let before = now - Duration::from_millis(15);
    let mut desired = Subscriptions::default();
    desired.set_raw(true).unwrap();
    desired.set_quotes(true).unwrap();
    desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
    market.configure(desired.clone(), original);

    let mut frame = |market: &mut InstrumentData<'_>, raw: RawMarketData| {
        assert!(market.process(raw, &mut publisher).unwrap());
        let mut data = Vec::new();
        while let Ok(event) = events.try_recv() {
            let DataEvent::Data(event) = event else { panic!("unexpected dispatcher marker") };
            data.push(event);
        }
        data
    };
    let raw = |time, volume, at| worker_test_frame("20261130", time, volume, at);
    let trades = |data: &[Data]| data.iter().filter_map(|event| {
        if let Data::Trade(tick) = event { Some(tick.size) } else { None }
    }).collect::<Vec<_>>();
    let first = frame(&mut market, raw("09:00:01", 100, before));
    assert!(matches!(first.as_slice(), [Data::Custom(_), Data::Quote(_), Data::BookDeltas(_)]));
    assert!(trades(&frame(&mut market, raw("09:00:02", 105, before))).is_empty());

    desired.set_trades(true).unwrap();
    market.configure(desired, boundary);
    let buffered = frame(&mut market, raw("09:00:03", 108, before));
    assert!(buffered.iter().any(|event| matches!(event, Data::Quote(_))));
    assert!(trades(&buffered).is_empty());
    assert!(trades(&frame(&mut market, raw("09:00:04", 110, now))).is_empty());
    assert_eq!(trades(&frame(&mut market, raw("09:00:05", 112, now))), vec![Quantity::from(2)]);

    let mut missing_price = raw("09:00:06", 115, now);
    missing_price.last_price = None;
    assert!(trades(&frame(&mut market, missing_price)).is_empty());
    assert_eq!(trades(&frame(&mut market, raw("09:00:07", 118, now))), vec![Quantity::from(3)]);

    let mut bad_book = raw("09:00:08", 120, now);
    bad_book.bids[0].price = Some(f64::MAX);
    let projected = frame(&mut market, bad_book);
    assert!(!projected.iter().any(|event| matches!(event, Data::Quote(_) | Data::BookDeltas(_))));
    assert_eq!(trades(&projected), vec![Quantity::from(2)]);

    market.interrupt_streams();
    let recovery = frame(&mut market, raw("09:00:09", 130, now));
    assert!(matches!(recovery.as_slice(), [Data::Custom(_), Data::Quote(_), Data::BookDeltas(_)]));
    assert_eq!(trades(&frame(&mut market, raw("09:00:10", 132, now))), vec![Quantity::from(2)]);
    publication::remove_handler(&mut Some(publisher.correlation())).unwrap();
}

#[test]
fn worker_rejects_out_of_lifetime_frames_before_advancing_standard_watermark() {
    let calendar = TradingCalendar::load(std::path::Path::new("config/calendar")).unwrap();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut market = InstrumentData::new(instrument(), MarketCalendar::Borrowed(exchange));
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let mut publisher = DataPublisher::new(sender.into()).unwrap();
    let now = std::time::Instant::now();
    let mut desired = Subscriptions::default();
    desired.set_raw(true).unwrap();
    desired.set_quotes(true).unwrap();
    desired.set_trades(true).unwrap();
    desired.set_book(BookChannel::Depth, Some(1)).unwrap();
    market.configure(desired, now - Duration::from_millis(1));
    let expired = worker_test_frame("20270116", "09:00:00", 500, now);
    assert!(expired.ts_init > market.instrument.expiration_ns);
    assert!(market.process(expired, &mut publisher).unwrap());
    assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Custom(_))));
    assert!(events.is_empty());
    let valid = worker_test_frame("20261130", "09:00:00", 100, now);
    assert!(market.process(valid, &mut publisher).unwrap());
    assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Custom(_))));
    assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::Quote(_))));
    assert!(matches!(events.try_recv().unwrap(), DataEvent::Data(Data::BookDepth(_))));
    assert!(events.is_empty());
    publication::remove_handler(&mut Some(publisher.correlation())).unwrap();
}

#[test]
fn monotonic_admission_boundary_applies_only_to_new_consumer_instances() {
    let instrument = instrument();
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut market = InstrumentData::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    let start = std::time::Instant::now();
    let second = start + Duration::from_secs(1);
    let third = second + Duration::from_secs(1);
    desired.set_quotes(true).unwrap();
    let quote = desired.quotes.unwrap();
    market.configure(desired.clone(), start);
    assert_eq!(market.admitted_after.get(&quote), Some(&start));

    desired.set_trades(true).unwrap();
    let trade = desired.trade_ticks.unwrap();
    market.configure(desired.clone(), second);
    assert_eq!(market.admitted_after.get(&trade), Some(&second));
    assert_eq!(market.admitted_after.get(&quote), Some(&start));
    market.configure(desired.clone(), third);
    assert_eq!(market.admitted_after.get(&trade), Some(&second));
    desired.set_trades(false).unwrap();
    desired.set_trades(true).unwrap();
    market.configure(desired.clone(), third);
    assert!(!market.admitted_after.contains_key(&trade));
    assert_eq!(market.admitted_after.get(&desired.trade_ticks.unwrap()), Some(&third));
}

// The same market object survives native generation replacement in run_md.
// Exercise actual disconnect/adoption and every standard projection together.
#[rstest]
#[case::exact_open(true)]
#[case::sparse_open(false)]
fn worker_recovery_isolates_gap_quantity_and_retires_interrupted_bars(
    #[case] exact_open: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_raw(true).unwrap();
    desired.set_quotes(true).unwrap();
    desired.set_trades(true).unwrap();
    desired.set_book(BookChannel::Depth, Some(1)).unwrap();
    desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
    desired.set_bar(kind, period, true, false).unwrap();
    market.configure(desired.clone(), 0);
    let frame = |market: &mut InstrumentData<'_, u64>, clock, volume, sequence| {
        let mut raw = worker_test_frame("20261008", clock, volume, sequence);
        raw.last_price = Some(3100.0);
        raw.bids[0].volume += volume;
        let mut output = Vec::new();
        assert!(market.process_frame(raw, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        output
    };
    let trades = |output: &[Data]| output.iter().filter_map(|event| match event {
        Data::Trade(tick) => Some(tick.size),
        _ => None,
    }).collect::<Vec<_>>();
    let has_clear = |output: &[Data]| output.iter().any(|event| match event {
        Data::BookDeltas(book) => book.deltas.iter().any(|delta|
            delta.action == nautilus_model::enums::BookAction::Clear),
        _ => false,
    });
    let at = |clock| trade_snapshot("20261008", "20261008", clock, 0, 3100).received;
    let close = |market: &mut InstrumentData<'_, u64>, clock| {
        let now = at(clock);
        let mut output = Vec::new();
        assert!(market.close_due(now, now, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        output
    };

    frame(&mut market, "08:59:00", 0, 1);
    frame(&mut market, "09:00:00", 100, 2);
    assert_eq!(trades(&frame(&mut market, "09:00:10", 105, 3)), vec![Quantity::from(5)]);
    assert_eq!(trades(&frame(&mut market, "09:00:20", 110, 4)), vec![Quantity::from(5)]);
    assert!(market.next_deadline().is_some());
    market.disconnected();
    assert!(market.admitted_after.is_empty());
    assert!(market.next_deadline().is_none());
    market.configure(desired, 5);
    // Old source time, even with a new receipt, is diagnostic raw only.
    assert!(matches!(frame(&mut market, "09:00:19", 108, 6).as_slice(), [Data::Custom(_)]));
    let resumed = frame(&mut market, "09:00:30", 130, 7);
    assert!(resumed.iter().any(|event| matches!(event, Data::Quote(_))));
    assert!(has_clear(&resumed));
    assert!(trades(&resumed).is_empty());
    assert_eq!(trades(&frame(&mut market, "09:00:40", 133, 8)), vec![Quantity::from(3)]);
    assert_eq!(trades(&frame(&mut market, "09:00:50", 138, 9)), vec![Quantity::from(5)]);
    assert!(close(&mut market, "09:00:59").is_empty());

    // The first entirely covered later window can publish; neither the
    // disconnected quantity nor the retired minute may reappear in it.
    // A direct same-phase delta can use a newly admitted endpoint
    // in the retired minute; no exact opening snapshot is required.
    if exact_open {
        assert!(trades(&frame(&mut market, "09:01:00", 138, 10)).is_empty());
    }
    assert!(close(&mut market, "09:01:02").is_empty());
    assert_eq!(trades(&frame(&mut market, "09:01:03", 140, 11)), vec![Quantity::from(2)]);
    let output = close(&mut market, "09:02:02");
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected one recovered Bar"); };
    assert_eq!(bar.ts_event, at("09:02:00"));
    assert_eq!(bar.volume, Quantity::from(2));
    assert!(close(&mut market, "09:03:02").is_empty());
}

// A recovered minute must not rehabilitate a longer interrupted window.
// The same observation and counter drive all subscribed periods.
#[test]
fn worker_recovery_keeps_period_retirement_independent() {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kinds = ["1-MINUTE", "5-MINUTE", "15-MINUTE", "1-DAY"]
        .map(|period| test_bar_type(instrument.id, period));
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_trades(true).unwrap();
    for kind in kinds {
        let period = bars::period(kind, market.instrument.id).unwrap();
        desired.set_bar(kind, period, true, false).unwrap();
    }
    market.configure(desired.clone(), 0);
    let frame = |market: &mut InstrumentData<'_, u64>, clock, volume, sequence| {
        let mut raw = worker_test_frame("20261008", clock, volume, sequence);
        raw.last_price = Some(3100.0);
        let mut output = Vec::new();
        assert!(market.process_frame(raw, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        output
    };
    let close = |market: &mut InstrumentData<'_, u64>, clock| {
        let at = trade_snapshot("20261008", "20261008", clock, 0, 3100).received;
        let mut output = Vec::new();
        assert!(market.close_due(at, at, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        output
    };
    frame(&mut market, "08:59:00", 0, 1);
    frame(&mut market, "09:00:00", 100, 2);
    frame(&mut market, "09:00:20", 110, 3);
    assert!(market.bars.values().all(|(_, series)| series.deadline().is_some()));
    market.disconnected();
    assert!(market.next_deadline().is_none());
    market.configure(desired, 4);
    assert!(frame(&mut market, "09:00:30", 130, 5).is_empty());
    frame(&mut market, "09:00:50", 138, 6);
    frame(&mut market, "09:01:03", 140, 7);
    let output = close(&mut market, "09:02:02");
    let [Data::Bar(bar)] = output.as_slice() else { panic!("expected only recovered minute"); };
    assert_eq!(bar.bar_type, kinds[0]);
    assert_eq!(bar.volume, Quantity::from(2));

    // 5m and 15m retain independent retirement boundaries.
    frame(&mut market, "09:04:50", 140, 8);
    assert!(close(&mut market, "09:05:02").is_empty());
    frame(&mut market, "09:05:03", 143, 9);
    let output = close(&mut market, "09:10:02");
    assert_eq!(output.len(), 2);
    for kind in &kinds[..2] {
        assert!(output.iter().any(|data| matches!(data, Data::Bar(bar)
            if bar.bar_type == *kind && bar.volume == Quantity::from(3))));
    }
    frame(&mut market, "09:14:50", 143, 10);
    assert!(close(&mut market, "09:15:02").is_empty());
    frame(&mut market, "09:15:03", 147, 11);
    let output = close(&mut market, "09:30:02");
    assert_eq!(output.len(), 3);
    for kind in &kinds[..3] {
        assert!(output.iter().any(|data| matches!(data, Data::Bar(bar)
            if bar.bar_type == *kind && bar.volume == Quantity::from(4))));
    }
    assert!(market.bars[&kinds[3]].1.deadline().is_none());
    assert!(close(&mut market, "15:00:02").is_empty());
}

// Crossing a scheduled recess or a business-day reset never turns an
// interrupted cumulative difference into a newly observed trade.
#[rstest]
#[case::recess("20261008", "10:14:00", "20261008", "10:30:03", "10:30:04", 130)]
#[case::new_day("20261008", "14:59:00", "20261009", "09:00:03", "09:00:04", 7)]
fn worker_recovery_rebases_across_market_boundaries(
    #[case] old_day: &str,
    #[case] old_clock: &str,
    #[case] new_day: &str,
    #[case] new_clock: &str,
    #[case] next_clock: &str,
    #[case] resumed_volume: i32,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument(), MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_trades(true).unwrap();
    market.configure(desired.clone(), 0);
    let frame = |market: &mut InstrumentData<'_, u64>, day, clock, volume, sequence| {
        let mut raw = worker_test_frame(day, clock, volume, sequence);
        raw.last_price = Some(3100.0);
        let mut output = Vec::new();
        assert!(market.process_frame(raw, |data| {
            output.push(data);
            Ok(true)
        }).unwrap());
        output
    };
    assert!(frame(&mut market, old_day, old_clock, 100, 1).is_empty());
    market.disconnected();
    market.configure(desired, 2);
    assert!(frame(&mut market, new_day, new_clock, resumed_volume, 3).is_empty());
    let output = frame(&mut market, new_day, next_clock, resumed_volume + 3, 4);
    let [Data::Trade(tick)] = output.as_slice() else { panic!("expected only post-baseline trade"); };
    assert_eq!(tick.size, Quantity::from(3));
}

#[rstest]
#[case::near_receipt("09:00:09")]
#[case::ahead_of_receipt("09:00:30")]
fn worker_rejects_untrusted_time_before_watermark_and_rebases_projections(
    #[case] bad_time: &str,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_raw(true).unwrap();
    desired.set_quotes(true).unwrap();
    desired.set_trades(true).unwrap();
    desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
    desired.bars.insert(kind, BarSubscription { period, instance: 100, standard: true, custom: None });
    market.configure(desired, 0);

    let frame = |time, volume, sequence| {
        let mut frame = worker_test_frame("20261008", time, volume, sequence);
        frame.bids[0].volume += volume;
        frame
    };
    let process = |market: &mut InstrumentData<'_, u64>, frame| {
        let mut output = Vec::new();
        assert!(market.process_frame(frame, |event| {
            output.push(event);
            Ok(true)
        }).unwrap());
        output
    };
    let trades = |output: &[Data]| output.iter().filter_map(|event| match event {
        Data::Trade(tick) => Some(tick.size),
        _ => None,
    }).collect::<Vec<_>>();
    let has_clear = |output: &[Data]| output.iter().any(|event| match event {
        Data::BookDeltas(book) => book.deltas.iter().any(|delta|
            delta.action == nautilus_model::enums::BookAction::Clear),
        _ => false,
    });

    process(&mut market, frame("08:59:00", 0, 1));
    process(&mut market, frame("09:00:00", 1, 2));
    assert_eq!(trades(&process(&mut market, frame("09:00:05", 2, 3))), vec![Quantity::from(1)]);
    assert!(market.next_deadline().is_some());

    // Both coordinates are ahead of the following valid observation.
    // The proven business-day conflict, not their distance from the
    // receipt clock, is what prevents them from advancing the watermark.
    let mut bad = frame(bad_time, 3, 4);
    bad.ts_init = frame("09:00:07", 3, 4).ts_init;
    bad.trading_day = "20261009".into();
    assert!(matches!(process(&mut market, bad).as_slice(), [Data::Custom(_)]));
    assert!(market.next_deadline().is_none());

    // The invalid coordinate never became the accepted watermark.
    // Recover without attributing the uncertain quantity to this price.
    let resumed = process(&mut market, frame("09:00:08", 4, 5));
    assert!(resumed.iter().any(|event| matches!(event, Data::Quote(_))));
    assert!(has_clear(&resumed));
    assert!(trades(&resumed).is_empty());
    assert_eq!(trades(&process(&mut market, frame("09:00:09", 5, 6))), vec![Quantity::from(1)]);

    // Ordinary old arrivals do not break the newly trusted interval.
    let mut stale = frame("09:00:07", 99, 7);
    stale.ts_init = frame("09:00:10", 6, 7).ts_init;
    assert!(matches!(process(&mut market, stale).as_slice(), [Data::Custom(_)]));
    let next = process(&mut market, frame("09:00:10", 6, 8));
    assert_eq!(trades(&next), vec![Quantity::from(1)]);
    assert!(!has_clear(&next));
}

#[rstest]
#[case::delayed(6_000_000_000, 0)]
#[case::source_ahead(-6_000_000_000, -6_000_000_000)]
fn ordered_native_snapshots_preserve_all_projections_across_clock_offsets(
    #[case] offset_ns: i64,
    #[case] tail_offset_ns: i64,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_quotes(true).unwrap();
    desired.set_trades(true).unwrap();
    desired.set_book(BookChannel::Deltas, Some(1)).unwrap();
    desired.bars.insert(kind, BarSubscription { period, instance: 100, standard: true, custom: None });
    market.configure(desired, 0);

    let mut output = Vec::new();
    for (index, (clock, volume, offset)) in [
        ("08:59:00", 0, offset_ns),
        ("09:00:00", 1, offset_ns),
        ("09:00:10", 2, offset_ns),
        ("09:00:59", 3, tail_offset_ns),
    ].into_iter().enumerate() {
        let mut frame = worker_test_frame("20261008", clock, volume, index as u64 + 1);
        let source = frame.ts_init;
        let received: UnixNanos = source.as_u64().checked_add_signed(offset).unwrap().into();
        frame.ts_init = received;
        // Each observation changes the bid size, so every admitted
        // book emits an update instead of a forced replacement.
        frame.bids[0].volume += volume;
        output.clear();
        assert!(market.process_frame(frame, |event| {
            output.push(event);
            Ok(true)
        }).unwrap());
        let quote = output.iter().find_map(|event| match event {
            Data::Quote(quote) => Some(quote),
            _ => None,
        }).expect("ordered observation produces a quote");
        assert_eq!(quote.ts_event, source);
        assert_eq!(quote.ts_init, received);
        let book = output.iter().find_map(|event| match event {
            Data::BookDeltas(book) => Some(book),
            _ => None,
        }).expect("ordered observation produces a book update");
        assert_eq!(book.deltas.iter().any(|delta| delta.action == nautilus_model::enums::BookAction::Clear), index == 0);
        assert_eq!(book.ts_event, source);
        assert_eq!(book.ts_init, received);
        let trades: Vec<_> = output.iter().filter_map(|event| match event {
            Data::Trade(trade) => Some(trade),
            _ => None,
        }).collect();
        if index >= 2 {
            assert_eq!(trades.len(), 1);
            assert_eq!(trades[0].size, Quantity::from(1));
            assert_eq!(trades[0].ts_event, source);
            assert_eq!(trades[0].ts_init, received);
        }
    }
    if offset_ns < 0 {
        // Source progress crosses the minute boundary while the runtime
        // receipt clock is still before that boundary. It may arm early
        // publication, but cannot publish before the planned window end.
        let mut next = worker_test_frame("20261008", "09:01:00", 3, 5_u64);
        let end = next.ts_init;
        let received: UnixNanos = end.as_u64().checked_add_signed(offset_ns).unwrap().into();
        next.ts_init = received;
        assert!(market.process_frame(next, |_| Ok(true)).unwrap());
        assert!(market.next_deadline().is_some_and(|deadline| deadline >= end.as_u64()));
        let mut early = Vec::new();
        assert!(market.close_due(received, received, |event| {
            early.push(event);
            Ok(true)
        }).unwrap());
        assert!(early.is_empty());
    }
    // A late arrival with an older source coordinate remains inadmissible;
    // it must not overwrite the quote or change the Bar counter.
    let mut old = worker_test_frame("20261008", "09:00:05", 100, 6_u64);
    old.ts_init = trade_snapshot("20261008", "20261008", "09:01:00", 3, 3100).received;
    output.clear();
    assert!(market.process_frame(old, |event| {
        output.push(event);
        Ok(true)
    }).unwrap());
    assert!(output.is_empty());
    let cutoff = trade_snapshot("20261008", "20261008", "09:01:02", 3, 3100).received;
    let bar = market.bars.get_mut(&kind).unwrap().1
        .close_bar_at(cutoff, cutoff, &instrument).unwrap().unwrap();
    assert_eq!(bar.ts_event, trade_snapshot("20261008", "20261008", "09:01:00", 3, 3100).received);
    assert_eq!(bar.volume, Quantity::from(3));
    assert!(market.next_deadline().is_none());
}
