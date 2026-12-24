//! Open-interest validation, same-window standard/extended Bar publication.

use super::*;

#[test]
fn ctp_open_interest_accepts_only_exact_contract_counts() {
    for value in [0.0, 1.0, 100.0, QUANTITY_MAX] {
        let contracts = whole_contracts(value).unwrap();
        let quantity = Quantity::from_mantissa_exponent_checked(contracts, 0, 0).unwrap();
        // These whole-contract SDK inputs are exactly representable; do not round
        // the scaled Nautilus raw value back through f64 to test that fact.
        assert_eq!(
            quantity.as_decimal(),
            Decimal::from_f64_retain(value).unwrap()
        );
    }
    for value in [-1.0, -f64::MIN_POSITIVE, 1.25, f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        f64::MAX, QUANTITY_MAX + 1.0, u64::MAX as f64] {
        assert_eq!(whole_contracts(value), None);
    }
}

#[rstest]
#[case(true, false, false)]
#[case(false, true, false)]
#[case(true, true, false)]
#[case(true, false, true)]
#[case(false, true, true)]
#[case(true, true, true)]
fn ctp_bar_outputs_share_windows_and_keep_last_admitted_oi(
    #[case] standard: bool, #[case] custom: bool, #[case] missing: bool,
) {
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let instrument = instrument();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let period = bars::period(kind, instrument.id).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_bar(kind, period, true, !standard).unwrap();
    let instance = desired.bars[&kind].instance;
    let native = desired.native_instance;
    market.configure(desired.clone(), 0);
    for (sequence, (time, volume, oi)) in [
        ("08:59:00", 0, Some(100.0)),
        ("09:00:00", 1, Some(90.0)),
        ("09:00:15", 2, None),
        ("09:00:30", 2, if missing { Some(f64::MAX) } else { Some(0.0) }),
        ("09:01:00", 2, Some(999.0)),
    ].into_iter().enumerate() {
        if custom && standard && sequence == 3 {
            desired.set_bar(kind, period, true, true).unwrap();
            market.configure(desired.clone(), sequence as u64);
            assert_eq!(market.bars[&kind].0, instance);
            assert_eq!(desired.native_instance, native);
        }
        let mut raw = worker_test_frame("20261008", time, volume, sequence as u64 + 1);
        raw.open_interest = oi;
        assert!(market.process_frame(raw, |_| panic!("unexpected raw tick")).unwrap());
    }
    let cutoff = trade_snapshot("20261008", "20261008", "09:02:02", 0, 3100).received;
    let mut published = Vec::new();
    market.close_due(cutoff, cutoff, |data| { published.push(data); Ok(true) }).unwrap();
    let Data::Bar(bar) = &published[0] else { panic!("standard bar must come first"); };
    assert_eq!(bar.volume, Quantity::from(2));
    if custom && !missing {
        let [_, Data::Custom(extension)] = published.as_slice() else { panic!("expected one extension"); };
        let extension = extension.data.as_any().downcast_ref::<CtpBar>().unwrap();
        assert_eq!(extension.bar(), *bar);
        assert_eq!(extension.open_interest, Quantity::from(0));
    } else {
        assert_eq!(published.len(), 1);
    }
    let diagnostics = market.bars[&kind].1.diagnostics();
    assert_eq!(diagnostics.published_quantity, 2);
    assert_eq!(diagnostics.published_extensions, u64::from(custom && !missing));
    assert_eq!(diagnostics.missing_extensions, u64::from(custom && missing));
    if custom && standard {
        desired.set_bar(kind, period, false, false).unwrap();
        market.configure(desired.clone(), 20);
        assert_eq!(market.bars[&kind].0, instance);
    }
    desired.set_bar(kind, period, false, custom).unwrap();
    market.configure(desired, 21);
    assert!(market.bars.is_empty());
    assert!(market.desired.native_instance.is_none());
}

#[test]
fn ctp_bar_worker_and_replay_share_last_oi_and_output_order() {
    use nautilus_common::clock::VirtualClock;

    let instrument = instrument();
    let id = instrument.id;
    let kind = test_bar_type(id, "1-MINUTE");
    let data_type = CtpBar::data_type(kind);
    let calendar = Arc::new(test_calendar());
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument.clone(), MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    desired.set_bar(kind, bars::period(kind, id).unwrap(), true, true).unwrap();
    market.configure(desired, 0);
    let at = |time| trade_snapshot("20261008", "20261008", time, 0, 3100).received;
    let start = at("08:59:00");
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    clock.borrow_mut().advance_time(start, true);
    let client_id = ClientId::from("CTP-REPLAY");
    let (mut client, feed) = replay::CtpReplayDataClient::new(
        client_id, vec![instrument], calendar.clone(), clock.clone(),
    ).unwrap();
    client.start().unwrap();
    client.subscribe(SubscribeCustomData::new(
        Some(client_id), None, data_type, Default::default(), start, None, None,
    )).unwrap();
    let mut live = Vec::new();
    let mut replayed = Vec::new();
    for (index, (time, volume, oi)) in [
        ("08:59:00", 0, Some(500.0)),
        ("09:00:00", 1, Some(300.0)),
        ("09:00:59", 1, Some(0.0)),
        ("09:01:00", 2, Some(300.0)),
        ("09:01:59", 2, None),
        ("09:02:00", 2, Some(700.0)),
    ].into_iter().enumerate() {
        let mut raw = worker_test_frame("20261008", time, volume, index as u64 + 1);
        raw.open_interest = oi;
        let ts = raw.ts_init;
        let mut input = worker_test_frame("20261008", time, volume, ());
        input.open_interest = oi;
        clock.borrow_mut().advance_time(ts, true);
        replayed.extend(feed.ingest(input.into_tick(id, Some(ts))).unwrap());
        replayed.extend(feed.close_due().unwrap());
        let mut sink = |data| { live.push(data); Ok(true) };
        market.process_frame(raw, &mut sink).unwrap();
        market.close_due(ts, ts, &mut sink).unwrap();
    }
    assert_eq!(live, replayed);
    assert!(matches!(replayed.as_slice(), [Data::Bar(_), Data::Custom(_), Data::Bar(_)]));
    assert_eq!(market.bars[&kind].1.diagnostics(), feed.bar_diagnostics()[&kind]);
}

#[rstest]
#[case(Some(80.0))]
#[case(None)]
fn direct_parent_oi_can_observe_sparse_child_windows(#[case] final_oi: Option<f64>) {
    let instrument = instrument();
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let kinds = ["1-MINUTE", "5-MINUTE"].map(|period| test_bar_type(instrument.id, period));
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    let mut desired = Subscriptions::default();
    for kind in kinds {
        let period = bars::period(kind, kind.instrument_id()).unwrap();
        desired.set_bar(kind, period, true, true).unwrap();
    }
    market.configure(desired, 0);
    let mut results = Vec::new();
    for (index, (time, volume, oi)) in [
        ("08:59:00", 0, Some(100.0)),
        ("09:00:00", 1, Some(55.0)),
        ("09:00:30", 1, Some(50.0)),
        ("09:01:00", 1, Some(60.0)),
        ("09:04:59", 1, final_oi),
        ("09:05:00", 1, Some(999.0)),
    ].into_iter().enumerate() {
        let mut raw = worker_test_frame("20261008", time, volume, index as u64 + 1);
        raw.open_interest = oi;
        let at = raw.ts_init;
        market.process_frame(raw, |_| panic!("unexpected data")).unwrap();
        market.close_due(at, at, |data| { results.push(data); Ok(true) }).unwrap();
    }
    let observed = results.iter().filter_map(|data| match data {
        Data::Custom(item) => item.data.as_any().downcast_ref::<CtpBar>(),
        _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(observed[0].bar_type, kinds[0]);
    assert_eq!(observed[0].open_interest, Quantity::from(50));
    if final_oi.is_some() {
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[1].bar_type, kinds[1]);
        assert_eq!(observed[1].open_interest, Quantity::from(80));
    } else {
        assert_eq!(observed.len(), 1);
    }
    assert_eq!(results.iter().filter(|data| matches!(data, Data::Bar(_))).count(), 2);
}

#[test]
fn closed_bar_receiver_prevents_following_extension_delivery() {
    let instrument = instrument();
    let calendar = test_calendar();
    let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
    let kind = test_bar_type(instrument.id, "1-MINUTE");
    let mut desired = Subscriptions::default();
    desired.set_bar(kind, bars::period(kind, instrument.id).unwrap(), true,
        true).unwrap();
    let mut market = InstrumentData::<u64>::new(instrument, MarketCalendar::Borrowed(exchange));
    market.configure(desired, 0);
    let mut sink = |_| panic!("expected no events before deadline");
    let auction = worker_test_frame("20261008", "08:59:00", 0, 1);
    let mut trade = worker_test_frame("20261008", "09:00:00", 1, 2);
    trade.open_interest = Some(50.0);
    market.process_frame(auction, &mut sink).unwrap();
    market.process_frame(trade, &mut sink).unwrap();
    let cutoff = trade_snapshot("20261008", "20261008", "09:01:02", 0, 3100).received;
    let mut calls = 0;
    let accepted = market.close_due(cutoff, cutoff, |event| {
        calls += 1;
        assert!(matches!(event, Data::Bar(_)));
        Ok(false)
    }).unwrap();
    assert!(!accepted);
    assert_eq!(calls, 1);
    assert_eq!(market.bars[&kind].1.diagnostics().published_extensions, 0);
    assert!(market.next_deadline().is_none());
}
