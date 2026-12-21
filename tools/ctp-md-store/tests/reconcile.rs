#![cfg(any(feature = "ctp", feature = "openctp"))]

mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use ctp_md_store::{
    Recording, Store, StoreHistory,
    reconcile::{Reference, ReferenceTick, Scope, reconcile},
};
use jiff::Timestamp;
use nautilus_core::UnixNanos;
use nautilus_ctp::history_source::{BarHistoryQuery, BarHistorySource};
use nautilus_model::{
    data::{Bar, BarType},
    types::Quantity,
};
use serde_json::{Value, json};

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

fn journal(root: &Path, kind: BarType) -> PathBuf {
    root.join("reconciliation/journal").join(kind.to_string())
}

fn entries(root: &Path, kind: BarType) -> Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(journal(root, kind))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort_unstable();
    Ok(paths)
}

fn visible(store: &mut Store, kind: BarType, cutoff: UnixNanos) -> Result<Vec<Bar>> {
    store.bars(kind, NIGHT.into(), (NIGHT + 180 * SECOND).into(), cutoff)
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
            writer.bar(row)?;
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
fn compare_only_then_replay_and_recover_interrupted_publication() -> Result<()> {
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
            timestamp: ns.into(),
            volume,
            last_price: tick.last_price,
            turnover: tick.turnover,
        });
        writer.snapshot(tick)?;
    }
    let mut old = bar(&first, NIGHT + 60 * SECOND, NIGHT + 62 * SECOND);
    old.volume = Quantity::from(9);
    let unrelated = bar(&first, NIGHT + 180 * SECOND, NIGHT + 182 * SECOND);
    writer.bar(old)?;
    writer.bar(unrelated)?;
    writer.finish(true)?;

    let from = NIGHT - 2 * SECOND;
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
    let denied = reconcile(path, calendar.clone(), later, reference(false)).unwrap_err();
    assert!(denied.to_string().contains("is due at"));

    let previous_cutoff = now()?;
    let mut store = Store::open(path)?;
    let matching = serde_json::to_value(reconcile(
        path,
        calendar.clone(),
        scope.clone(),
        reference(false),
    )?)?;
    assert_eq!(matching["status"], "matched");
    assert_eq!(matching["inserted"], 0);
    assert_eq!(visible(&mut store, kind, now()?)?, [old, unrelated]);

    let changed = serde_json::to_value(reconcile(
        path,
        calendar.clone(),
        scope.clone(),
        reference(true),
    )?)?;
    assert_eq!(changed["status"], "rebuilt", "{changed:#}");
    assert_eq!(changed["inserted"], 1);
    assert_eq!(changed["modified"], 1);
    assert_eq!(changed["differences"].as_array().unwrap().len(), 1);
    let current = visible(&mut store, kind, now()?)?;
    assert_eq!(current.len(), 3);
    assert_eq!(current[0].volume, Quantity::from(1));
    assert_eq!(current[0].ts_init, old.ts_init);
    assert_eq!(current[1].ts_event, UnixNanos::from(until));
    assert_eq!(current[1].volume, Quantity::from(1));
    assert_eq!(current[2], unrelated);
    assert_eq!(
        visible(&mut store, kind, previous_cutoff)?,
        [old, unrelated]
    );

    let five_minute: BarType = format!("{}-5-MINUTE-LAST-EXTERNAL", first.id).parse()?;
    let rebuilt = serde_json::to_value(reconcile(
        path,
        calendar.clone(),
        Scope {
            bar_type: Some(five_minute),
            ..scope.clone()
        },
        reference(true),
    )?)?;
    assert_eq!(rebuilt["status"], "rebuilt", "{rebuilt:#}");
    assert_eq!(rebuilt["inserted"], 1);
    let five_end = (NIGHT + 300 * SECOND).into();
    let five = store.bars(five_minute, five_end, five_end, now()?)?;
    assert_eq!(five.len(), 1);
    assert_eq!(five[0].volume, Quantity::from(2));
    assert_eq!(visible(&mut store, kind, now()?)?, current);

    let hourly: BarType = format!("{}-1-HOUR-LAST-EXTERNAL", first.id).parse()?;
    let recess = NIGHT + 130 * 60 * SECOND;
    let hourly_reference = Reference {
        end: recess.into(),
        ..reference(true)
    };
    let hourly_report = serde_json::to_value(reconcile(
        path,
        calendar.clone(),
        Scope {
            bar_type: Some(hourly),
            session: Some((timestamp(from), timestamp(recess))),
            ..scope.clone()
        },
        hourly_reference,
    )?)?;
    assert_eq!(
        hourly_report["status"], "rebuild_incomplete",
        "{hourly_report:#}"
    );
    assert_eq!(hourly_report["inserted"], 1);
    assert_eq!(
        hourly_report["unresolved_windows"],
        json!([UnixNanos::from(NIGHT + 120 * 60 * SECOND)])
    );

    // Move the durable commit back to pending and leave only its first
    // change physically installed, as if the writer stopped between files.
    let archived = entries(path, kind)?.pop().unwrap();
    let pending = path.join("reconciliation/pending");
    fs::rename(&archived, &pending)?;
    let batch: Value = serde_json::from_reader(fs::File::open(pending.join("batch.json"))?)?;
    let files = batch["files"].as_array().context("Missing file actions")?;
    assert_eq!(files.len(), 2);
    let relative = Path::new(
        files[1]["relative"]
            .as_str()
            .context("Missing staged file path")?,
    );
    let on_disk = path.join("catalog").join(relative);
    let staged = pending.join("catalog").join(relative);
    fs::create_dir_all(staged.parent().unwrap())?;
    fs::rename(&on_disk, &staged)?;

    assert_eq!(visible(&mut store, kind, now()?)?, current);
    assert_eq!(
        visible(&mut store, kind, previous_cutoff)?,
        [old, unrelated]
    );
    let history = StoreHistory::new(path.to_owned(), calendar.clone());
    let latest = history.bars(BarHistoryQuery {
        bar_type: kind,
        start: None,
        end: until.into(),
        limit: std::num::NonZeroUsize::new(1),
        available_at: now()?,
    })?;
    assert_eq!(latest.bars, [current[1]]);

    Recording::start(path, calendar.clone())?.finish(true)?;
    assert!(!pending.exists());
    assert!(on_disk.is_file());
    assert!(archived.is_dir());
    let repeated = serde_json::to_value(reconcile(
        path,
        calendar.clone(),
        scope.clone(),
        reference(true),
    )?)?;
    assert_eq!(repeated["inserted"], 0);
    assert_eq!(repeated["modified"], 0);
    assert_eq!(visible(&mut store, kind, now()?)?, current);

    // Exercise recovery with an evidenced removal. A missing replay result
    // alone is not authorization to create this operation.
    let remove_at = now()?;
    let partition = path.join("catalog/data/bars").join(kind.to_string());
    let old_file = fs::read_dir(&partition)?
        .filter_map(Result::ok)
        .find(|entry| {
            let file = entry.file_name();
            file.to_string_lossy().contains("13-03-02") // 21:03:02 Shanghai.
        })
        .context("Missing unaffected Bar file")?;
    let relative = old_file
        .path()
        .strip_prefix(path.join("catalog"))?
        .to_owned();
    fs::create_dir(&pending)?;
    serde_json::to_writer(
        fs::File::create(pending.join("batch.json"))?,
        &json!({
            "at": remove_at,
            "kind": kind,
            "report": {"source": "known-bad removal fixture"},
            "changes": [{"remove": unrelated}],
            "files": [{"relative": relative, "replace": false}],
        }),
    )?;
    let after = visible(&mut store, kind, now()?)?;
    assert_eq!(after, current[..2]);
    assert_eq!(
        visible(&mut store, kind, previous_cutoff)?,
        [old, unrelated]
    );
    Recording::start(path, calendar)?.finish(true)?;
    ensure!(
        !old_file.path().exists(),
        "Removal did not reach the Catalog"
    );
    assert_eq!(visible(&mut store, kind, now()?)?, current[..2]);
    assert_eq!(
        visible(&mut store, kind, previous_cutoff)?,
        [old, unrelated]
    );
    Ok(())
}
