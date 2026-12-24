//! Source normalization, price validation and market-by-price quote/book projection.

use super::*;

#[test]
fn raw_input_resolves_identity_before_projection() {
    let mut raw = raw_input();
    assert!(MarketSnapshot::from_raw(&mut raw, &instrument(), true, true, true, true).is_ok());
    raw.exchange_id = Default::default();
    assert!(MarketSnapshot::from_raw(&mut raw, &instrument(), true, true, true, true).is_ok());
    raw.exchange_id = "DCE".into();
    assert!(MarketSnapshot::from_raw(&mut raw, &instrument(), true, true, true, true).is_err());
    raw.exchange_id = "X".into();
    assert!(MarketSnapshot::from_raw(&mut raw, &instrument(), true, true, true, true).is_err());
    raw.exchange_id = "SHFE".into();
    raw.sdk_instrument_id = "cu2701".into();
    assert!(MarketSnapshot::from_raw(&mut raw, &instrument(), true, true, true, true).is_err());
}

#[test]
fn normalization_preserves_inline_labels_and_skips_unused_price_fields() {
    let mut raw = raw_input();
    assert!(matches!(&raw.trading_day, WireText::Inline { .. }));
    let normalized = MarketSnapshot::from_raw(&mut raw, &instrument(), false, false, false, false).unwrap();
    assert_eq!(normalized.trading_day.as_str(), "20261130");
    assert!(matches!(&normalized.trading_day, WireText::Inline { .. }));
    assert!(raw.trading_day.as_str().is_empty());
    assert_eq!(normalized.volume, 42);
    assert_eq!(normalized.turnover, Some(Decimal::from(1_302_000)));
    assert!(normalized.last_price.is_none());
    assert!(normalized.bids.iter().all(|level| level.volume == 0));

    let mut raw = raw_input();
    let normalized = MarketSnapshot::from_raw(&mut raw, &instrument(), true, false, true, false).unwrap();
    assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
    assert_eq!(raw.trading_day.as_str(), "20261130");
    assert_eq!(raw.bids[0].price, Some(f64::MAX));
    assert_eq!(raw.bids[0].volume, 5);
}

#[test]
fn inline_timestamp_matches_legacy_formatter() {
    let mut row = captured_quote();
    for day in ["20261214", "20260229", "20240229", "2026", "2026-12-14", "99991231"] {
        for clock in ["09:00:00", "21:00:59", "23:59:59", "24:00:00", "9:00:00", "00:00:60", ""] {
            for millis in [0, 1, 10, 99, 100, 500, 999] {
                row.action_day = day.into();
                row.update_time = clock.into();
                row.update_millis = millis;
                let expected = DateTime::strptime("%Y%m%d %H:%M:%S%.f",
                    format!("{day} {clock}.{millis:03}"));
                match (snapshot_datetime(&row), expected) {
                    (Ok(actual), Ok(expected)) => assert_eq!(actual, expected),
                    (Err(_), Err(_)) => {},
                    pair => panic!("CTP datetime mismatch for {day} {clock}.{millis:03}: {pair:?}"),
                }
            }
        }
    }
    for millis in [-1, 1000] {
        row.update_millis = millis;
        assert!(snapshot_datetime(&row).is_err());
    }
}

#[rstest]
#[case("1-MINUTE", true, false)]
#[case("30-MINUTE", true, false)]
#[case("1-HOUR", true, false)]
#[case("1-DAY", false, false)]
#[case("1-DAY", true, true)]
#[case("1-WEEK", true, true)]
fn only_admitted_calendar_bars_need_daily_extrema(
    #[case] period: &str,
    #[case] admit: bool,
    #[case] expected: bool,
) {
    let instrument = instrument();
    let id = instrument.id;
    let mut desired = Subscriptions::default();
    let intraday = test_bar_type(id, "5-MINUTE");
    desired.bars.insert(intraday, BarSubscription {
        period: bars::period(intraday, id).unwrap(), instance: 1, standard: true, custom: None });
    let kind = test_bar_type(id, period);
    desired.bars.insert(kind, BarSubscription {
        period: bars::period(kind, id).unwrap(), instance: 2, standard: true, custom: None });
    let needs_day_extrema = desired.needs_day_extrema(|instance| instance == 1 || admit);
    assert_eq!(needs_day_extrema, expected);
    let mut raw = raw_input();
    raw.highest_price = Some(3200.0);
    raw.lowest_price = Some(3000.0);
    let normalized = MarketSnapshot::from_raw(&mut raw, &instrument, true, false, true, needs_day_extrema).unwrap();
    assert_eq!(normalized.day_high, expected.then_some(Decimal::from(3200)));
    assert_eq!(normalized.day_low, expected.then_some(Decimal::from(3000)));
    // The raw subscriber and the instrument-wide counter retain their
    // independent facts, irrespective of which Bar periods are admitted.
    assert_eq!(raw.highest_price, Some(3200.0));
    assert_eq!(raw.lowest_price, Some(3000.0));
    assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
    assert_eq!(normalized.volume, 42);
    assert_eq!(normalized.turnover, Some(Decimal::from(1_302_000)));
}

#[test]
fn last_price_validation_is_lazy_and_local_to_each_timed_snapshot() {
    let instrument = instrument();
    let row = |time, volume, price| trade_snapshot("20261008", "20261008", time, volume, price);
    let first = row("09:00:00", 1, 100);
    let valid = TimedSnapshot::new(&first, &instrument).unwrap();
    assert!(valid.last_price.get().is_none());
    assert_eq!(valid.trade_price(), Some(Price::from("100")));
    assert_eq!(valid.last_price.get(), Some(&Some(Price::from("100"))));
    assert_eq!(valid.trade_price(), Some(Price::from("100")));

    let mut invalid_row = row("09:00:01", 2, 100);
    invalid_row.last_price = Some(Decimal::new(1005, 1));
    let invalid = TimedSnapshot::new(&invalid_row, &instrument).unwrap();
    assert!(invalid.last_price.get().is_none());
    assert_eq!(invalid.trade_price(), None);
    assert_eq!(invalid.last_price.get(), Some(&None));
    assert_eq!(invalid.trade_price(), None);
    assert_eq!(valid.trade_price(), Some(Price::from("100")));

    let next = row("09:00:02", 3, 102);
    let next = TimedSnapshot::new(&next, &instrument).unwrap();
    assert!(next.last_price.get().is_none());
    assert_eq!(next.trade_price(), Some(Price::from("102")));
}

#[test]
fn raw_input_preserves_public_fields_and_independent_time_validity() {
    let instrument = instrument();
    let id = instrument.id;
    let mut raw = raw_input();
    let normalized = MarketSnapshot::from_raw(&mut raw, &instrument, true, true, true, true).unwrap();
    assert_eq!(normalized.last_price, Some(Decimal::from(3100)));
    assert_eq!(normalized.volume, 42);
    assert_eq!(normalized.bids[0].price, None);
    assert_eq!(normalized.bids[0].volume, 5);
    let timestamp = TimedSnapshot::new(&normalized, &instrument).unwrap().timestamp;
    assert_eq!(raw.ts_init, UnixNanos::from(100));
    raw.update_millis = 1000;
    let invalid = MarketSnapshot::from_raw(&mut raw, &instrument, true, true, true, true).unwrap();
    assert!(TimedSnapshot::new(&invalid, &instrument).is_err());
    let tick = raw.into_tick(id, None);
    assert_eq!(tick.instrument_id, id);
    assert_eq!(tick.exchange_timestamp, None);
    assert_eq!(tick.bids[0].price, Some(f64::MAX));
    assert_eq!(tick.bids[0].volume, 5);
    assert_eq!(tick.update_millis, 1000);
    assert_eq!(tick.last_price, Some(3100.0));
    assert_ne!(timestamp, tick.ts_init);
}

#[test]
fn common_price_contract_rejects_missing_nonpositive_and_off_grid_prices() {
    let mut instrument = instrument();
    assert!(validated_price(None, &instrument).is_none());
    assert!(validated_price(Some(Decimal::ZERO), &instrument).is_none());
    assert!(validated_price(Some(Decimal::from(-1)), &instrument).is_none());
    assert!(validated_price(Some(Decimal::new(31005, 1)), &instrument).is_none());
    assert_eq!(
        validated_price(Some(Decimal::from(3100)), &instrument),
        Some(Price::from("3100"))
    );
    instrument.price_increment = Price::from("0");
    assert!(validated_price(Some(Decimal::from(3100)), &instrument).is_none());
}

#[rstest]
fn maps_captured_quote_using_the_loaded_definition() {
    let instrument = instrument();
    let quote = parse_quote(&captured_quote(), &instrument).unwrap();
    assert_eq!(quote.instrument_id, instrument.id);
    assert_eq!(quote.bid_price, Price::from("3073"));
    assert_eq!(quote.ask_price, Price::from("3074"));
    assert_eq!(quote.bid_size, Quantity::from(110));
    assert_eq!(quote.ask_size, Quantity::from(66));
    assert_eq!(quote.ts_init.as_u64(), 1_796_101_567_902_968_851);
    assert_eq!(quote.ts_event.as_u64(), 1_796_095_800_000_000_000);
}

#[rstest]
fn rejects_a_wrong_canonical_identity_and_a_one_sided_quote() {
    let instrument = instrument();
    let mut quote = captured_quote();
    quote.instrument_id = "rb2701-XDCE.CTP".parse().unwrap();
    assert!(parse_quote(&quote, &instrument).is_err());
    quote.instrument_id = instrument.id;
    quote.asks[0].price = None;
    assert!(parse_quote(&quote, &instrument).is_err());
}

#[test]
fn book_depth_keeps_contiguous_levels_and_can_clear_either_side() {
    use nautilus_model::orderbook::OrderBook;

    let instrument = instrument();
    let mut raw = captured_quote();
    raw.bids[1] = BookLevel {
        price: Some(3071.into()),
        volume: 8,
    };
    raw.asks[0].volume = 0;
    let read = |raw: &MarketSnapshot| {
        TimedSnapshot::new(raw, &instrument)
            .unwrap()
            .book_depth(&instrument, CTP_BOOK_LEVELS)
            .unwrap()
    };
    let depth = read(&raw);
    assert_eq!(
        depth
            .bids
            .iter()
            .map(|order| order.price)
            .collect::<Vec<_>>(),
        [Price::from("3073"), Price::from("3071")]
    );
    assert!(depth.asks.is_empty());
    assert_eq!(depth.bid_counts.as_slice(), &[0, 0]);
    let mut book = OrderBook::new(instrument.id, BookType::L2_MBP);
    book.apply_depth(&depth).unwrap();
    assert_eq!(book.best_bid_price(), Some(Price::from("3073")));
    raw.bids.fill(BookLevel::default());
    book.apply_depth(&read(&raw)).unwrap();
    assert!(book.best_bid_price().is_none());
    assert!(book.best_ask_price().is_none());
}

#[test]
fn all_book_views_reject_invalid_or_noncontiguous_source_levels() {
    let instrument = instrument();
    let valid = captured_quote();
    let bad = [
        BookLevel { price: None, volume: 5 },
        BookLevel { price: Some(Decimal::ZERO), volume: 5 },
        BookLevel { price: None, volume: -1 },
        BookLevel { price: Some(Decimal::new(30725, 1)), volume: 5 },
        BookLevel { price: Some(3073.into()), volume: 5 },
        BookLevel { price: Some(3074.into()), volume: 5 },
    ];
    for level in bad {
        let mut raw = valid.clone();
        raw.bids[1] = level;
        let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
        assert!(ValidatedBook::new(&snapshot, &instrument).is_err());
        assert!(parse_quote(&raw, &instrument).is_err());
        assert!(snapshot.book_depth(&instrument, 1).is_err());
    }
    let mut raw = valid;
    raw.bids[2] = BookLevel { price: Some(3071.into()), volume: 5 };
    let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
    assert!(ValidatedBook::new(&snapshot, &instrument).is_err());
    raw.bids[0] = BookLevel { price: None, volume: 5 };
    assert!(parse_quote(&raw, &instrument).is_err());
}

#[test]
fn quote_and_depth_use_the_same_validated_top_and_preserve_empty_sides() {
    let instrument = instrument();
    let mut raw = captured_quote();
    raw.bids[1] = BookLevel { price: Some(3071.into()), volume: 8 };
    let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
    let book = ValidatedBook::new(&snapshot, &instrument).unwrap();
    let quote = book.quote(&snapshot, &instrument).unwrap().unwrap();
    let full = book.depth(&snapshot, &instrument, 5).unwrap();
    let top = book.depth(&snapshot, &instrument, 1).unwrap();
    assert_eq!(quote.bid_price, full.bids[0].price);
    assert_eq!(quote.bid_size, full.bids[0].size);
    assert_eq!(quote.ask_price, top.asks[0].price);
    assert_eq!(quote.ask_size, top.asks[0].size);
    assert_eq!(top.bids.len(), 1);
    assert_eq!(full.bids.len(), 2);
    assert!(book.depth(&snapshot, &instrument, 6).is_err());
    assert!(book.depth(&snapshot, &instrument, 0).is_err());

    raw.asks.fill(BookLevel::default());
    let snapshot = TimedSnapshot::new(&raw, &instrument).unwrap();
    let book = ValidatedBook::new(&snapshot, &instrument).unwrap();
    assert!(book.quote(&snapshot, &instrument).unwrap().is_none());
    let depth = book.depth(&snapshot, &instrument, 5).unwrap();
    assert!(depth.asks.is_empty());
    assert_eq!(depth.bids.len(), 2);
}

#[test]
fn book_depth_detects_same_time_size_changes_and_resends_after_reconnect() {
    let instrument = instrument();
    let mut raw = captured_quote();
    let read = |raw: &MarketSnapshot| {
        TimedSnapshot::new(raw, &instrument)
            .unwrap()
            .book_depth(&instrument, CTP_BOOK_LEVELS)
    };
    let mut snapshots = BookSnapshots::default();
    let first = read(&raw).unwrap();
    assert!(snapshots.accept(&first));
    assert!(!snapshots.accept(&first));
    raw.bids[0].volume += 1;
    let changed = read(&raw).unwrap();
    assert!(snapshots.accept(&changed));
    snapshots.request_snapshot();
    let mut old = changed.clone();
    old.ts_event = UnixNanos::new(changed.ts_event.as_u64() - 1);
    assert!(!snapshots.accept(&old));
    assert!(snapshots.accept(&changed));
    assert!(!snapshots.accept(&changed));
    raw.asks[0].price = Some(3072.into());
    assert!(read(&raw).is_err());
}

#[test]
fn book_deltas_reconcile_new_prices_and_reset_on_reconnect() {
    use nautilus_model::{
        enums::{BookAction, RecordFlag},
        orderbook::OrderBook,
    };

    let instrument = instrument();
    let mut raw = captured_quote();
    let read = |raw: &MarketSnapshot| {
        TimedSnapshot::new(raw, &instrument)
            .unwrap()
            .book_depth(&instrument, CTP_BOOK_LEVELS)
            .unwrap()
    };
    let mut snapshots = BookSnapshots::default();
    let mut book = OrderBook::new(instrument.id, BookType::L2_MBP);
    let initial = read(&raw);
    let first = snapshots.deltas(&initial).unwrap();
    assert_eq!(first.deltas[0].action, BookAction::Clear);
    assert!(RecordFlag::F_SNAPSHOT.matches(first.flags));
    assert!(RecordFlag::F_LAST.matches(first.flags));
    book.apply_deltas(&first).unwrap();
    assert!(snapshots.deltas(&initial).is_none());

    raw.bids[0].volume += 5;
    raw.bids[1] = BookLevel {
        price: Some(3071.into()),
        volume: 8,
    };
    raw.asks[0].volume = 0;
    let newer = read(&raw);
    let update = snapshots.deltas(&newer).unwrap();
    assert_eq!(
        update
            .deltas
            .iter()
            .map(|delta| delta.action)
            .collect::<Vec<_>>(),
        [BookAction::Delete, BookAction::Update, BookAction::Add]
    );
    assert!(!RecordFlag::F_SNAPSHOT.matches(update.flags));
    book.apply_deltas(&update).unwrap();
    assert_eq!(book.best_bid_size(), Some(Quantity::from(115)));
    assert!(book.best_ask_price().is_none());

    snapshots.request_snapshot();
    let mut stale = newer.clone();
    stale.ts_event = UnixNanos::new(newer.ts_event.as_u64() - 1);
    assert!(snapshots.deltas(&stale).is_none());
    let repeated = snapshots.deltas(&newer).unwrap();
    assert_eq!(repeated.deltas[0].action, BookAction::Clear);
    book.apply_deltas(&repeated).unwrap();
    assert_eq!(book.best_bid_size(), Some(Quantity::from(115)));

    snapshots.request_snapshot();
    raw.bids.fill(BookLevel::default());
    let empty = snapshots.deltas(&read(&raw)).unwrap();
    assert_eq!(empty.deltas.len(), 1);
    assert!(RecordFlag::F_LAST.matches(empty.flags));
    book.apply_deltas(&empty).unwrap();
    assert!(book.best_bid_price().is_none());
}

#[test]
fn book_full_replacement_preserves_all_deletes_before_adds() {
    use nautilus_model::enums::{BookAction, RecordFlag};
    let instrument = instrument();
    let mut raw = captured_quote();
    let set_levels = |raw: &mut MarketSnapshot, base: i32| {
        for i in 0..CTP_BOOK_LEVELS {
            raw.bids[i] = BookLevel { price: Some(Decimal::from(base - i as i32)), volume: 10 };
            raw.asks[i] = BookLevel { price: Some(Decimal::from(base + 1 + i as i32)), volume: 10 };
        }
    };
    let depth = |raw: &MarketSnapshot| {
        TimedSnapshot::new(raw, &instrument).unwrap()
            .book_depth(&instrument, CTP_BOOK_LEVELS).unwrap()
    };
    let mut snapshots = BookSnapshots::default();
    set_levels(&mut raw, 3100);
    let first = snapshots.deltas(&depth(&raw)).unwrap();
    assert_eq!(first.deltas.len(), 1 + 2 * CTP_BOOK_LEVELS);
    assert_eq!(first.deltas[0].action, BookAction::Clear);
    set_levels(&mut raw, 3120);
    let next = depth(&raw);
    #[cfg(feature = "hotpath-alloc")]
    let update = {
        let (update, counts) = crate::hotpath_alloc::measure(|| snapshots.deltas(&next));
        assert_eq!(counts.alloc_calls, 1);
        assert_eq!(counts.zeroed_calls + counts.realloc_calls, 0);
        update.unwrap()
    };
    #[cfg(not(feature = "hotpath-alloc"))]
    let update = snapshots.deltas(&next).unwrap();
    assert_eq!(update.deltas.len(), 4 * CTP_BOOK_LEVELS);
    let (deletes, adds) = update.deltas.split_at(2 * CTP_BOOK_LEVELS);
    assert!(deletes.iter().all(|delta| delta.action == BookAction::Delete));
    assert!(adds.iter().all(|delta| delta.action == BookAction::Add));
    assert!(!RecordFlag::F_SNAPSHOT.matches(update.flags));
    assert!(RecordFlag::F_LAST.matches(update.flags));
    assert!(update.deltas[..update.deltas.len() - 1].iter()
        .all(|delta| !RecordFlag::F_LAST.matches(delta.flags)));
    assert!(snapshots.deltas(&next).is_none());
}

#[rstest]
fn reconnect_retains_the_quote_watermark_without_losing_same_time_book_changes() {
    let mut last_quote = None;
    let first = parse_quote(&captured_quote(), &instrument()).unwrap();
    assert!(accept_quote(&mut last_quote, &first));
    // A new native generation does not reset this publication watermark.

    let mut duplicate = first;
    duplicate.ts_init = (first.ts_init.as_u64() + 1).into();
    assert!(!accept_quote(&mut last_quote, &duplicate));

    let mut stale = first;
    stale.ts_event = (first.ts_event.as_u64() - 1).into();
    assert!(!accept_quote(&mut last_quote, &stale));

    let mut changed_book = first;
    changed_book.bid_size = Quantity::from(2);
    if first.bid_size == changed_book.bid_size {
        changed_book.bid_size = Quantity::from(3);
    }
    assert!(accept_quote(&mut last_quote, &changed_book));
}
