#![cfg(any(feature = "ctp", feature = "openctp"))]

mod support;

use std::{collections::BTreeMap, fs, time::SystemTime};

use anyhow::{Context, Result};
use ctp_md_store::{
    Recording, Store, StoreHistory,
    aggregate::aggregate,
    reconcile::{Reference, ReferenceTick, Scope, reconcile},
};
use jiff::Timestamp;
use nautilus_core::UnixNanos;
use nautilus_ctp::history_source::{BarHistoryQuery, BarHistorySource};
use nautilus_ctp::market_data::CtpBar;
use nautilus_model::{
    data::{Bar, BarType},
    types::Quantity,
};
use serde_json::json;

use support::{NIGHT, SECOND, bar, calendar, instruments, kind, snapshot};

fn now() -> Result<UnixNanos> {
    Ok(u64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos(),
    )?
    .into())
}

fn timestamp(ns: u64) -> Timestamp {
    Timestamp::from_nanosecond(i128::from(ns)).unwrap()
}

fn visible(store: &mut Store, kind: BarType, cutoff: UnixNanos) -> Result<Vec<Bar>> {
    store.bars(kind, NIGHT.into(), (NIGHT + 180 * SECOND).into(), cutoff)
}

#[test]
fn reconciles_tick_file_once_and_aggregates_multiple_series() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    let calendar = calendar();
    let (future, _) = instruments();
    let kind = kind(&future);
    let mut writer = Recording::start(path, calendar.clone())?;
    writer.instruments(vec![future.clone().into()])?;

    let mut reference_rows = Vec::new();
    for (event, time, volume, delay) in [
        (NIGHT - SECOND, "20:59:59", 0, 0),
        (NIGHT + SECOND, "21:00:01", 1, 2_000_000),
        (NIGHT + 41 * SECOND, "21:00:41", 4, 10_000_000),
        (NIGHT + 65 * SECOND, "21:01:05", 5, 0),
    ] {
        let mut row = snapshot(&future, event, time, volume);
        row.ts_init = (event + delay).into();
        reference_rows.push(ReferenceTick {
            open_interest: Some(1000.0),
            timestamp: event.into(),
            volume,
            last_price: row.last_price,
            turnover: row.turnover,
        });
        writer.snapshot(row)?;
    }
    writer.finish(true)?;
    let mut store = Store::open(path)?;
    assert!(visible(&mut store, kind, now()?)?.is_empty());

    let event = UnixNanos::from(NIGHT + 21 * SECOND);
    let inferred = UnixNanos::from(event.as_u64() + 6_000_000);
    reference_rows.splice(
        2..2,
        [
            ReferenceTick {
                open_interest: Some(1002.0),
                timestamp: event,
                volume: 2,
                last_price: Some(3120.0),
                turnover: Some(62_200.0),
            },
            ReferenceTick {
                open_interest: Some(999.0),
                timestamp: event,
                volume: 3,
                last_price: Some(3130.0),
                turnover: Some(93_500.0),
            },
        ],
    );
    let day = "2026-10-12".parse()?;
    let from = NIGHT - 60 * SECOND;
    let until = NIGHT + 300 * SECOND;
    let before_job = now()?;
    let output = path.join("ticks.json");
    let report = serde_json::to_value(reconcile(
        path,
        &calendar,
        Scope {
            trading_day: Some(day),
            session: Some((timestamp(from), timestamp(until))),
            ..Default::default()
        },
        Reference {
            source: "verified normalized Tick fixture".into(),
            evidence: "matching snapshots on either side of a missing group".into(),
            instrument: future.id,
            trading_day: day,
            start: from.into(),
            end: until.into(),
            complete: true,
            ticks: reference_rows,
        },
        &output,
    )?)?;
    assert_eq!(report["status"], "repaired");
    assert!(report.get("bar_type").is_none());
    assert!(visible(&mut store, kind, now()?)?.is_empty());
    let audited = path.join("ctp-md-store/reconciliation/tick-journal/2026-10-12");
    assert_eq!(fs::read_dir(&audited)?.count(), 1);
    let data: serde_json::Value = serde_json::from_reader(fs::File::open(&output)?)?;
    let rows = data["ticks"].as_array().context("No finalized Tick rows")?;
    assert_eq!(rows.len(), 6);
    for (row, volume) in rows[2..4].iter().zip([2, 3]) {
        assert_eq!(row["recovered"]["ts_event"], json!(event));
        assert_eq!(row["recovered"]["ts_init"], json!(inferred));
        assert_eq!(row["recovered"]["volume"], volume);
        assert_eq!(
            row["recovered"]["open_interest"],
            if volume == 2 { 1002 } else { 999 }
        );
    }
    let repairs = report["recovered_ticks"]
        .as_array()
        .context("Missing recovered Tick audit rows")?;
    assert_eq!(repairs.len(), 2, "{report:#}");
    for (row, volume) in repairs.iter().zip([2, 3]) {
        assert_eq!(row["ts_event"], json!(event));
        assert_eq!(row["ts_init"], json!(inferred));
        assert_eq!(row["volume"], volume);
    }
    assert_eq!(
        store
            .snapshots(future.id, NIGHT.into(), until.into())?
            .len(),
        3
    );

    // The destination has no recording or Tick audit, only the completed file is passed in.
    let destination = path.join("aggregated");
    let five: BarType = format!("{}-5-MINUTE-LAST-EXTERNAL", future.id).parse()?;
    let results = aggregate(&destination, calendar.clone(), &output, &[kind, five])?;
    assert_eq!(
        results
            .iter()
            .map(|result| result.inserted)
            .collect::<Vec<_>>(),
        [2, 1]
    );
    assert_eq!(fs::read_dir(&audited)?.count(), 1);
    assert!(
        !destination
            .join("ctp-md-store/reconciliation/tick-journal")
            .exists()
    );
    assert!(
        !destination
            .join("ctp-md-store/reconciliation/journal")
            .exists()
    );
    let history = StoreHistory::new(destination.clone(), calendar.clone());
    for (kind, end, volume) in [(kind, NIGHT + 60 * SECOND, 4), (five, until, 5)] {
        let end = UnixNanos::from(end);
        let result = history.bars(BarHistoryQuery {
            bar_type: kind,
            start: Some(end),
            end,
            limit: None,
            available_at: before_job,
        })?;
        assert_eq!(result.incomplete, None);
        assert_eq!(result.bars.len(), 1);
        assert_eq!(
            result.bars[0].high,
            nautilus_model::types::Price::from("3130")
        );
        assert_eq!(result.bars[0].volume, Quantity::from(volume));
        assert!(result.bars[0].ts_init < before_job);
    }
    assert!(!destination.join("catalog/data/bars").exists());
    let mut stored = Store::open(&destination)?;
    let projected = stored.bars(kind, from.into(), until.into(), before_job)?;
    let extended = stored.ctp_bars(kind, from.into(), until.into(), before_job)?;
    assert_eq!(
        extended.iter().map(CtpBar::bar).collect::<Vec<_>>(),
        projected
    );
    assert!(
        extended
            .iter()
            .all(|bar| bar.open_interest == Quantity::from(1000))
    );
    let repeated = aggregate(&destination, calendar, &output, &[five])?;
    assert_eq!(repeated[0].inserted, 0);
    assert_eq!(repeated[0].updated, 0);
    assert_eq!(fs::read_dir(&audited)?.count(), 1);
    Ok(())
}

#[test]
fn aggregation_accepts_new_instrument_version_and_rejects_exact_conflicts() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path();
    let calendar = calendar();
    let (future, _) = instruments();
    let kind = kind(&future);
    let mut writer = Recording::start(source, calendar.clone())?;
    writer.instruments(vec![future.clone().into()])?;
    let mut reference_ticks = Vec::new();
    for (ns, time, volume) in [
        (NIGHT - SECOND, "20:59:59", 0),
        (NIGHT + SECOND, "21:00:01", 1),
        (NIGHT + 65 * SECOND, "21:01:05", 2),
    ] {
        let row = snapshot(&future, ns, time, volume);
        reference_ticks.push(ReferenceTick {
            open_interest: Some(1000.0),
            timestamp: ns.into(),
            volume,
            last_price: row.last_price,
            turnover: row.turnover,
        });
        writer.snapshot(row)?;
    }
    writer.finish(true)?;
    let from = NIGHT - 60 * SECOND;
    let until = NIGHT + 300 * SECOND;
    let day = "2026-10-12".parse()?;
    let output = source.join("ticks.json");
    let report = serde_json::to_value(reconcile(
        source,
        &calendar,
        Scope {
            trading_day: Some(day),
            session: Some((timestamp(from), timestamp(until))),
            ..Default::default()
        },
        Reference {
            source: "offline Tick fixture".into(),
            evidence: "matching snapshots in completed interval".into(),
            instrument: future.id,
            trading_day: day,
            start: from.into(),
            end: until.into(),
            complete: true,
            ticks: reference_ticks,
        },
        &output,
    )?)?;
    assert_eq!(report["status"], "matched", "{report:#}");

    let destination = source.join("aggregated");
    let mut prior = future.clone();
    prior.ts_init = (future.ts_init.as_u64() - SECOND).into();
    prior.ts_event = prior.ts_init;
    let mut writer = Recording::start(&destination, calendar.clone())?;
    writer.instruments(vec![prior.clone().into()])?;
    writer.finish(true)?;

    let definitions = destination
        .join("catalog/data/futures_contract")
        .join(future.id.to_string());
    let catalog_versions = || -> Result<BTreeMap<std::ffi::OsString, Vec<u8>>> {
        fs::read_dir(&definitions)?
            .map(|entry| {
                let entry = entry?;
                Ok((entry.file_name(), fs::read(entry.path())?))
            })
            .collect()
    };
    let prior_files = catalog_versions()?;
    assert_eq!(prior_files.len(), 1);
    let results = aggregate(&destination, calendar.clone(), &output, &[kind])?;
    assert_eq!(results[0].inserted, 2);
    let version_files = catalog_versions()?;
    assert_eq!(version_files.len(), 2);
    for (name, contents) in &prior_files {
        assert_eq!(version_files.get(name), Some(contents));
    }
    let mut store = Store::open(&destination)?;
    let cutoff = now()?;
    let bars = store.ctp_bars(kind, from.into(), until.into(), cutoff)?;
    assert_eq!(bars.len(), 2);
    let repeated = aggregate(&destination, calendar.clone(), &output, &[kind])?;
    assert_eq!(repeated[0].inserted, 0);
    assert_eq!(repeated[0].updated, 0);
    assert_eq!(catalog_versions()?, version_files);

    // Both distinct definitions must have survived. The Recorder must reject
    // conflicting content at either exact version, not just at the latest.
    let mut writer = Recording::start(&destination, calendar.clone())?;
    for mut definition in [prior, future.clone()] {
        definition.ts_event = (definition.ts_event.as_u64() - 1).into();
        let error = writer.instruments(vec![definition.into()]).unwrap_err();
        assert!(error.to_string().contains("Conflicting definitions"));
    }
    writer.finish(true)?;

    let mut conflict: serde_json::Value = serde_json::from_reader(fs::File::open(&output)?)?;
    conflict["instrument"]["ts_event"] = json!(future.ts_event.as_u64() - 1);
    let conflicting_input = source.join("conflicting-ticks.json");
    serde_json::to_writer(fs::File::create(&conflicting_input)?, &conflict)?;
    let five: BarType = format!("{}-5-MINUTE-LAST-EXTERNAL", future.id).parse()?;
    let error = aggregate(
        &destination,
        calendar.clone(),
        &conflicting_input,
        &[kind, five],
    )
    .unwrap_err();
    assert!(error.to_string().contains("Conflicting definitions"));
    assert_eq!(
        store.ctp_bars(kind, from.into(), until.into(), now()?)?,
        bars
    );
    assert!(
        store
            .ctp_bars(five, from.into(), until.into(), now()?)?
            .is_empty()
    );
    assert_eq!(catalog_versions()?, version_files);

    // Competing writes of one new version must serialize the check and
    // insertion. The winner is immaterial; only one conflicting payload
    // can be accepted. No sleeps or timing-dependent winner assertions.
    let mut next = future.clone();
    next.ts_init = (future.ts_init.as_u64() + SECOND).into();
    next.ts_event = next.ts_init;
    conflict["instrument"] = serde_json::to_value(&next)?;
    let next_input = source.join("next-ticks.json");
    serde_json::to_writer(fs::File::create(&next_input)?, &conflict)?;
    next.ts_event = (next.ts_event.as_u64() - 1).into();
    let mut writer = Recording::start(&destination, calendar.clone())?;
    let barrier = std::sync::Barrier::new(2);
    let (recorded, aggregated) = std::thread::scope(|scope| {
        let job = scope.spawn(|| {
            barrier.wait();
            aggregate(&destination, calendar, &next_input, &[kind])
        });
        barrier.wait();
        let recorded = writer.instruments(vec![next.into()]);
        (recorded, job.join().expect("aggregation thread"))
    });
    let rejected = match (recorded, aggregated) {
        (Ok(()), Err(error)) | (Err(error), Ok(_)) => error,
        other => panic!("Expected one successful write and one conflict: {other:?}"),
    };
    assert!(rejected.to_string().contains("Conflicting definitions"));
    writer.finish(true)?;
    let final_versions = catalog_versions()?;
    assert_eq!(final_versions.len(), 3);
    for (name, contents) in &version_files {
        assert_eq!(final_versions.get(name), Some(contents));
    }
    assert_eq!(
        store.ctp_bars(kind, from.into(), until.into(), now()?)?,
        bars
    );
    Ok(())
}

#[test]
fn history_coverage_follows_each_period_across_the_recess() -> Result<()> {
    let root = tempfile::tempdir()?;
    let calendar = calendar();
    let (first, _) = instruments();
    let mut writer = Recording::start(root.path(), calendar.clone())?;
    writer.instruments(vec![first.clone().into()])?;
    let minute = |local: &str| -> Result<UnixNanos> {
        Ok(u64::try_from(local.parse::<Timestamp>()?.as_nanosecond())?.into())
    };
    let source = StoreHistory::new(root.path().to_owned(), calendar);
    for (period, prior, missing, next) in [
        ("1-MINUTE", "10:15", "10:31", "10:32"),
        ("5-MINUTE", "10:15", "10:35", "10:40"),
        ("15-MINUTE", "10:15", "10:45", "11:00"),
        ("30-MINUTE", "10:00", "10:45", "11:15"),
        ("1-HOUR", "10:00", "11:15", "14:15"),
    ] {
        let at = |time| minute(&format!("2026-10-12T{time}:00+08:00"));
        let (prior, missing, next) = (at(prior)?, at(missing)?, at(next)?);
        let kind: BarType = format!("{}-{period}-LAST-EXTERNAL", first.id).parse()?;
        for end in [prior, next] {
            let mut row = bar(&first, end.as_u64(), end.as_u64() + 2 * SECOND);
            row.bar_type = kind;
            writer.bar(CtpBar::new(row, Quantity::from(1000))?)?;
        }
        let result = source.bars(BarHistoryQuery {
            bar_type: kind,
            start: Some(prior),
            end: next,
            limit: None,
            available_at: now()?,
        })?;
        assert_eq!(
            result
                .bars
                .iter()
                .map(|bar| bar.ts_event)
                .collect::<Vec<_>>(),
            [prior, next],
            "{period}"
        );
        assert_eq!(
            result.incomplete,
            Some(format!("CTP history coverage is unverified at {missing}")),
            "{period}"
        );
    }
    writer.finish(true)?;
    Ok(())
}

#[test]
fn matched_ticks_and_aggregation_recover_interrupted_publication() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    let calendar = calendar();
    let (first, _) = instruments();
    let kind = kind(&first);
    let mut writer = Recording::start(path, calendar.clone())?;
    writer.instruments(vec![first.clone().into()])?;

    let mut reference_ticks = Vec::new();
    for (ns, time, volume) in [
        (NIGHT - SECOND, "20:59:59", 0),
        (NIGHT + SECOND, "21:00:01", 1),
        (NIGHT + 65 * SECOND, "21:01:05", 2),
    ] {
        let tick = snapshot(&first, ns, time, volume);
        reference_ticks.push(ReferenceTick {
            open_interest: Some(1000.0),
            timestamp: ns.into(),
            volume,
            last_price: tick.last_price,
            turnover: tick.turnover,
        });
        writer.snapshot(tick)?;
    }
    let mut old = bar(&first, NIGHT + 60 * SECOND, NIGHT + 75 * SECOND);
    old.volume = Quantity::from(9);
    let unrelated = bar(&first, NIGHT + 180 * SECOND, NIGHT + 182 * SECOND);
    writer.bar(CtpBar::new(old, Quantity::from(1000))?)?;
    writer.bar(CtpBar::new(unrelated, Quantity::from(1000))?)?;
    writer.finish(true)?;

    let from = NIGHT - 60 * SECOND;
    let until = NIGHT + 120 * SECOND;
    let scope = Scope {
        trading_day: Some("2026-10-12".parse()?),
        session: Some((timestamp(from), timestamp(until))),
        ..Default::default()
    };
    let reference = |different: bool| {
        let mut ticks = reference_ticks.clone();
        if different {
            ticks[1].volume = 2;
            ticks[1].turnover = Some(62_000.0);
        }
        Reference {
            source: "offline Tick fixture".into(),
            evidence: "fixture covers the selected exchange-time interval".into(),
            instrument: first.id,
            trading_day: scope.trading_day.unwrap(),
            start: from.into(),
            end: until.into(),
            complete: true,
            ticks,
        }
    };
    let later = Scope {
        not_before: Some(timestamp(now()?.as_u64() + 60 * SECOND)),
        ..scope.clone()
    };
    let output = path.join("ticks.json");
    let denied = reconcile(path, &calendar, later, reference(false), &output).unwrap_err();
    assert!(denied.to_string().contains("is due at"));

    let previous_cutoff = now()?;
    let partition = path
        .join("catalog/data/custom/CtpBar")
        .join(kind.to_string());
    let backup = tempfile::tempdir_in(path)?;
    for entry in fs::read_dir(&partition)? {
        let entry = entry?;
        fs::hard_link(entry.path(), backup.path().join(entry.file_name()))?;
    }
    let mut store = Store::open(path)?;
    let matching = serde_json::to_value(reconcile(
        path,
        &calendar,
        scope.clone(),
        reference(false),
        &output,
    )?)?;
    assert_eq!(matching["status"], "matched");
    assert_eq!(visible(&mut store, kind, now()?)?, [old, unrelated]);

    let unresolved = path.join("unresolved.json");
    let changed = serde_json::to_value(reconcile(
        path,
        &calendar,
        scope.clone(),
        reference(true),
        &unresolved,
    )?)?;
    assert_eq!(changed["status"], "unverified", "{changed:#}");
    assert_eq!(changed["differences"].as_array().unwrap().len(), 1);
    assert!(!unresolved.exists());
    assert_eq!(visible(&mut store, kind, now()?)?, [old, unrelated]);
    let five: BarType = format!("{}-5-MINUTE-LAST-EXTERNAL", first.id).parse()?;
    let result = aggregate(path, calendar.clone(), &output, &[kind, five])?;
    assert_eq!(result[0].inserted, 1);
    assert_eq!(result[0].updated, 1);
    assert_eq!(result[1].generated, 0, "comparison covers only two minutes");
    let current = visible(&mut store, kind, now()?)?;
    assert_eq!(current.len(), 3);
    assert_eq!(current[0].volume, Quantity::from(1));
    assert_eq!(current[0].ts_init, UnixNanos::from(NIGHT + 62 * SECOND));
    assert_eq!(current[1].ts_event, UnixNanos::from(until));
    assert_eq!(current[1].volume, Quantity::from(1));
    assert_eq!(current[2], unrelated);
    assert_eq!(visible(&mut store, kind, previous_cutoff)?, current);

    let revision = fs::read_dir(&partition)?
        .filter_map(Result::ok)
        .find_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix(".ctp-revision-")
                .map(str::to_owned)
        })
        .context("Missing installed partition revision")?;
    let pending = path.join("ctp-md-store/bar-publication/pending");
    let manifest = json!({"kind": kind, "revision": revision});
    // Before the atomic exchange the published partition is unchanged.
    let prepared = pending
        .join("catalog/data/custom/CtpBar")
        .join(kind.to_string());
    fs::create_dir_all(prepared.parent().unwrap())?;
    fs::rename(&partition, &prepared)?;
    fs::rename(backup.path(), &partition)?;
    serde_json::to_writer(fs::File::create(pending.join("batch.json"))?, &manifest)?;
    assert_eq!(visible(&mut store, kind, now()?)?, [old, unrelated]);

    Recording::start(path, calendar.clone())?.finish(true)?;
    assert!(!pending.exists());
    assert_eq!(visible(&mut store, kind, previous_cutoff)?, current);

    // After the exchange the marker identifies the published partition.
    fs::create_dir(&pending)?;
    serde_json::to_writer(fs::File::create(pending.join("batch.json"))?, &manifest)?;
    assert_eq!(visible(&mut store, kind, now()?)?, current);
    let history = StoreHistory::new(path.to_owned(), calendar.clone());
    let latest = history.bars(BarHistoryQuery {
        bar_type: kind,
        start: None,
        end: until.into(),
        limit: std::num::NonZeroUsize::new(1),
        available_at: previous_cutoff,
    })?;
    assert_eq!(latest.bars, [current[1]]);
    Recording::start(path, calendar.clone())?.finish(true)?;
    assert!(!pending.exists());
    let repeated = aggregate(path, calendar.clone(), &output, &[kind])?;
    assert_eq!(repeated[0].inserted, 0);
    assert_eq!(repeated[0].updated, 0);
    assert_eq!(visible(&mut store, kind, now()?)?, current);

    Ok(())
}
