use std::{fs, io::Write, path::Path, process::Command, sync::Arc};

use anyhow::Result;
use ctp_md_store::{Recording, Store};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::TradingCalendar,
    instruments::{CtpInstrument, parse_shfe_future},
    market_data::{CtpMarketDataLevel, CtpTick},
};
use nautilus_model::{
    data::{Bar, BarType},
    instruments::FuturesContract,
    types::{Price, Quantity},
};

const SECOND: u64 = 1_000_000_000;
// 2026-10-09 21:00:00 Asia/Shanghai, the night preceding the Oct 12 trading day.
const NIGHT: u64 = 1_791_550_800 * SECOND;

fn calendar() -> Arc<TradingCalendar> {
    Arc::new(
        TradingCalendar::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_data/trading-calendar"),
        )
        .unwrap(),
    )
}

fn instrument(product: &str, symbol: &str) -> FuturesContract {
    parse_shfe_future(
        CtpInstrument {
            instrument_id: symbol,
            exchange_id: "SHFE",
            product_id: product,
            product_class: "1",
            delivery_year: 2027,
            delivery_month: 1,
            open_date: "20260116",
            expire_date: "20270115",
            volume_multiple: 10,
            price_tick: "1".parse().unwrap(),
        },
        (NIGHT - SECOND * 120).into(),
        (NIGHT - SECOND * 120).into(),
    )
    .unwrap()
}

fn instruments() -> (FuturesContract, FuturesContract) {
    (instrument("rb", "rb2701"), instrument("hc", "hc2701"))
}

fn snapshot(instrument: &FuturesContract, at: u64, time: &str, volume: i32) -> CtpTick {
    let absent = CtpMarketDataLevel {
        price: None,
        volume: 0,
    };
    CtpTick {
        instrument_id: instrument.id,
        sdk_instrument_id: instrument.raw_symbol.to_string(),
        exchange_id: "SHFE".into(),
        exchange_instrument_id: instrument.raw_symbol.to_string(),
        trading_day: "20261012".into(),
        action_day: "20261009".into(),
        update_time: time.into(),
        update_millis: 0,
        last_price: Some(3100.0),
        prev_settlement_price: None,
        prev_close_price: None,
        prev_open_interest: None,
        open_price: None,
        highest_price: Some(f64::MAX),
        lowest_price: None,
        volume,
        turnover: Some(f64::from(volume) * 31_000.0),
        open_interest: Some(1000.0),
        close_price: None,
        settlement_price: None,
        upper_limit_price: None,
        lower_limit_price: None,
        prev_delta: None,
        curr_delta: None,
        bids: [absent; 5],
        asks: [absent; 5],
        average_price: None,
        banding_upper_price: None,
        banding_lower_price: None,
        exchange_timestamp: Some(at.into()),
        ts_init: at.into(),
    }
}

fn kind(instrument: &FuturesContract) -> BarType {
    format!("{}-1-MINUTE-LAST-EXTERNAL", instrument.id)
        .parse()
        .unwrap()
}

fn bar(instrument: &FuturesContract, end: u64, init: u64) -> Bar {
    let price = Price::from("3100");
    Bar::new(
        kind(instrument),
        price,
        price,
        price,
        price,
        Quantity::from(1),
        end.into(),
        init.into(),
    )
}

#[test]
fn stores_intraday_bars_and_recovers_snapshot_order_across_partitions() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (first, second) = instruments();
    let mut writer = Recording::start(root.path(), calendar())?;
    assert!(Recording::start(root.path(), calendar()).is_err());
    writer.instruments(vec![first.clone().into(), second.clone().into()])?;
    let a = snapshot(&first, NIGHT + SECOND, "21:00:01", 12);
    let b = snapshot(&second, NIGHT + SECOND, "21:00:01", 2);
    for tick in [a.clone(), b.clone(), a.clone()] {
        writer.snapshot(tick)?;
    }
    writer.flush()?;

    let pre = bar(&first, NIGHT + 60 * SECOND, NIGHT + 62 * SECOND);
    let post = bar(&first, NIGHT + 180 * SECOND, NIGHT + 242 * SECOND);
    writer.bar(pre)?;
    writer.socket((NIGHT + 65 * SECOND).into(), false)?;
    writer.socket((NIGHT + 123 * SECOND).into(), true)?;
    writer.bar(post)?;
    let mut reader = Store::open(root.path())?;
    assert!(
        reader
            .bars(kind(&first), pre.ts_event, pre.ts_event, pre.ts_event)?
            .is_empty()
    );
    assert_eq!(
        reader.bars(kind(&first), pre.ts_event, post.ts_event, post.ts_init)?,
        [pre, post]
    );
    let missing: UnixNanos = (NIGHT + 120 * SECOND).into();
    assert!(
        reader
            .bars(kind(&first), missing, missing, post.ts_init)?
            .is_empty()
    );
    assert!(
        reader
            .bars(kind(&second), pre.ts_event, post.ts_event, post.ts_init)?
            .is_empty()
    );
    writer.finish(true)?;

    let mut snapshots = reader.snapshots(first.id, a.ts_init, a.ts_init)?;
    snapshots.extend(reader.snapshots(second.id, b.ts_init, b.ts_init)?);
    snapshots.sort_unstable_by_key(|row| row.sequence);
    assert_eq!(
        snapshots.iter().map(|row| row.sequence).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(snapshots.iter().all(|row| row.trading_day == "20261012"
        && row.phase_start == Some(NIGHT.into())
        && row.run_id == snapshots[0].run_id));
    assert_eq!(
        snapshots
            .into_iter()
            .map(|row| row.tick)
            .collect::<Vec<_>>(),
        [a.clone(), b, a]
    );

    let run = fs::read_dir(root.path().join("runs"))?
        .next()
        .unwrap()?
        .path();
    assert!(run.join("closed").is_file());
    let journal = fs::read_to_string(run.join("events.jsonl"))?;
    assert!(journal.contains(r#""connected":false"#) && journal.contains(r#""connected":true"#));

    let mut writer = Recording::start(root.path(), calendar())?;
    writer.instruments(vec![first.clone().into()])?;
    writer.bar(post)?;
    let mut conflict = post;
    conflict.volume = Quantity::from(2);
    assert!(writer.bar(conflict).is_err());
    let same_time = bar(
        &first,
        post.ts_event.as_u64() + 60 * SECOND,
        post.ts_init.as_u64(),
    );
    writer.bar(same_time)?;
    assert_eq!(
        reader.bars(
            kind(&first),
            post.ts_event,
            same_time.ts_event,
            post.ts_init
        )?,
        [post]
    );
    let later = reader.bars(
        kind(&first),
        same_time.ts_event,
        same_time.ts_event,
        (post.ts_init.as_u64() + 1).into(),
    )?;
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].ts_event, same_time.ts_event);
    writer.finish(true)?;
    Ok(())
}

#[test]
#[ignore = "run as a subprocess by recovers_completed_batches_from_an_abandoned_run_once"]
fn crash_child() -> Result<()> {
    let Some(root) = std::env::var_os("CTP_MD_STORE_TEST_CRASH_ROOT") else {
        return Ok(());
    };
    let (first, _) = instruments();
    let mut writer = Recording::start(Path::new(&root), calendar())?;
    writer.instruments(vec![first.clone().into()])?;
    let tick = snapshot(&first, NIGHT + SECOND, "21:00:01", 1);
    writer.snapshot(tick.clone())?;
    writer.snapshot(tick)?;
    writer.flush()?;
    // Leave the Feather stream unsealed and skip Rust destructors.
    std::process::exit(86);
}

#[test]
fn recovers_completed_batches_from_an_abandoned_run_once() -> Result<()> {
    let root = tempfile::tempdir()?;
    let outcome = Command::new(std::env::current_exe()?)
        .args(["--exact", "crash_child", "--ignored", "--nocapture"])
        .env("CTP_MD_STORE_TEST_CRASH_ROOT", root.path())
        .output()?;
    assert_eq!(outcome.status.code(), Some(86), "{outcome:?}");
    let (first, _) = instruments();
    let mut reader = Store::open(root.path())?;
    let ts = (NIGHT + SECOND).into();
    assert!(reader.snapshots(first.id, ts, ts)?.is_empty());
    let old_run = fs::read_dir(root.path().join("runs"))?
        .next()
        .unwrap()?
        .path();
    assert!(!old_run.join("closed").exists());
    let journal = old_run.join("events.jsonl");
    fs::OpenOptions::new()
        .append(true)
        .open(&journal)?
        .write_all(b"{\"event\":")?;

    Recording::start(root.path(), calendar())?.finish(true)?;
    let recovered = reader.snapshots(first.id, ts, ts)?;
    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[0].tick, recovered[1].tick);
    assert_eq!((recovered[0].sequence, recovered[1].sequence), (1, 2));
    assert!(old_run.join("recovered").is_file());
    assert!(!old_run.join("closed").exists());
    let events = fs::read_to_string(journal)?;
    for line in events.lines() {
        let _: serde_json::Value = serde_json::from_str(line)?;
    }
    Recording::start(root.path(), calendar())?.finish(true)?;
    assert_eq!(reader.snapshots(first.id, ts, ts)?, recovered);
    Ok(())
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
#[test]
fn adapter_aggregation_keeps_only_complete_windows_across_disconnect() -> Result<()> {
    use nautilus_common::{
        clients::DataClient, clock::VirtualClock, messages::data::SubscribeBars,
    };
    use nautilus_ctp::replay::CtpReplayDataClient;
    use nautilus_model::{data::Data, identifiers::ClientId};
    use std::{cell::RefCell, rc::Rc};

    let root = tempfile::tempdir()?;
    let (contract, _) = instruments();
    let cal = calendar();
    let mut writer = Recording::start(root.path(), cal.clone())?;
    writer.instruments(vec![contract.clone().into()])?;
    let bar_type = kind(&contract);
    let client_id = ClientId::from("CTP");
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    clock
        .borrow_mut()
        .advance_time((NIGHT - 60 * SECOND).into(), true);
    let (mut client, feed) =
        CtpReplayDataClient::new(client_id, vec![contract.clone()], cal, clock.clone())?;
    client.start()?;
    client.subscribe_bars(SubscribeBars::new(
        vec![bar_type],
        Some(client_id),
        Some(contract.id.venue),
        Default::default(),
        (NIGHT - 60 * SECOND).into(),
        None,
        None,
    ))?;
    let ingest = |offset: i64, wall, count| -> Result<()> {
        let at = NIGHT.checked_add_signed(offset * SECOND as i64).unwrap();
        let tick = snapshot(&contract, at, wall, count);
        clock.borrow_mut().advance_time(tick.ts_init, true);
        assert!(feed.ingest(tick)?.is_empty());
        Ok(())
    };
    let close = |writer: &mut Recording| -> Result<()> {
        let at = feed
            .next_deadline()
            .expect("minutes with activity have a deadline");
        clock.borrow_mut().advance_time(at, true);
        for entry in feed.close_due()? {
            let Data::Bar(bar) = entry else {
                panic!("Expected Bar")
            };
            writer.bar(bar)?;
        }
        Ok(())
    };
    ingest(-1, "20:59:59", 0)?;
    ingest(1, "21:00:01", 1)?;
    close(&mut writer)?;
    ingest(65, "21:01:05", 2)?;
    client.stop()?;
    writer.socket((NIGHT + 67 * SECOND).into(), false)?;
    clock
        .borrow_mut()
        .advance_time((NIGHT + 90 * SECOND).into(), true);
    client.start()?;
    writer.socket((NIGHT + 90 * SECOND).into(), true)?;
    ingest(91, "21:01:31", 8)?;
    if feed.next_deadline().is_some() {
        close(&mut writer)?;
    }
    ingest(127, "21:02:07", 9)?;
    close(&mut writer)?;

    let mut reader = Store::open(root.path())?;
    let data = reader.bars(
        bar_type,
        NIGHT.into(),
        (NIGHT + 180 * SECOND).into(),
        (NIGHT + 190 * SECOND).into(),
    )?;
    assert_eq!(
        data.iter()
            .map(|bar| bar.ts_event.as_u64())
            .collect::<Vec<_>>(),
        [NIGHT + 60 * SECOND, NIGHT + 180 * SECOND]
    );
    assert_eq!(
        data.iter().map(|bar| bar.volume).collect::<Vec<_>>(),
        [Quantity::from(1), Quantity::from(1)]
    );
    writer.finish(true)?;
    Ok(())
}
