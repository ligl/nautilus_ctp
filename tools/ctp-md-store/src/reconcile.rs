//! After-close comparison of Tick evidence and conditional Adapter replay.

use std::{
    cell::RefCell, collections::BTreeMap, fs::File, io::BufReader, path::Path, rc::Rc, sync::Arc,
};

use anyhow::{Context, Result, ensure};
use jiff::{Timestamp, civil::Date, tz};
use nautilus_common::{clients::DataClient, clock::VirtualClock, messages::data::SubscribeBars};
use nautilus_core::UnixNanos;
use nautilus_ctp::{
    calendar::{TradingCalendar, TradingSession},
    exchange::split_future_id,
    history_source::first_missing_minute,
    replay::{CtpBarClosePolicy, CtpReplayDataClient},
};
use nautilus_model::{
    data::{Bar, BarType, Data},
    identifiers::{ClientId, InstrumentId},
    instruments::{FuturesContract, InstrumentAny},
};
use serde::{Deserialize, Serialize};

use crate::{
    RecordedTick, Store,
    publish::{self, Change},
};

/// Offline comparison coordinates. Third-party time and field normalization
/// is specific to the source, market and trading phase cited by `evidence`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub source: String,
    pub evidence: String,
    pub instrument: InstrumentId,
    pub trading_day: Date,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub complete: bool,
    pub ticks: Vec<ReferenceTick>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceTick {
    pub timestamp: UnixNanos,
    pub volume: i32,
    pub last_price: Option<f64>,
    pub turnover: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub trading_day: Option<Date>,
    pub session: Option<(Timestamp, Timestamp)>,
    pub not_before: Option<Timestamp>,
    pub delay_after_close: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    trading_day: Date,
    bar_type: BarType,
    start: UnixNanos,
    end: UnixNanos,
    source: String,
    evidence: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    differences: Vec<TickDifference>,
    inserted: usize,
    modified: usize,
    unresolved_windows: Vec<UnixNanos>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Matched,
    Unverified,
    Rebuilt,
    RebuildIncomplete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct TickDifference {
    timestamp: UnixNanos,
    native_rows: usize,
    reference_rows: usize,
}

/// Reads a verified, normalized Tick input file. The format does not carry
/// third-party Bars or fields for constructing native receipts.
pub fn read_reference(path: &Path) -> Result<Reference> {
    Ok(serde_json::from_reader(BufReader::new(File::open(path)?))?)
}

pub fn reconcile(
    root: &Path,
    calendar: Arc<TradingCalendar>,
    scope: Scope,
    reference: Reference,
) -> Result<Report> {
    let now = publish::now()?;
    run(root, calendar, scope, reference, now)
}

fn run(
    root: &Path,
    calendar: Arc<TradingCalendar>,
    scope: Scope,
    reference: Reference,
    now: UnixNanos,
) -> Result<Report> {
    {
        let _writer = publish::write_lock(root)?;
        publish::recover(root)?;
        publish::clean_staging(root)?;
    }
    let mut store = Store::open(root)?;
    let day = scope.trading_day.unwrap_or(
        Timestamp::from_nanosecond(i128::from(now.as_u64()))?
            .to_zoned(tz::db().get("Asia/Shanghai")?)
            .date(),
    );
    ensure!(
        day == reference.trading_day,
        "Tick reference is for {}, requested {day}",
        reference.trading_day
    );
    ensure!(
        !reference.source.trim().is_empty() && !reference.evidence.trim().is_empty(),
        "Tick reference requires the source and normalization evidence"
    );
    let future = store
        .catalog
        .query_instruments(Some(&[reference.instrument.to_string()]))?
        .into_iter()
        .filter_map(|definition| match definition {
            InstrumentAny::FuturesContract(future) if future.id == reference.instrument => {
                Some(future)
            }
            _ => None,
        })
        .max_by_key(|future| future.ts_init)
        .context("Missing recorded CTP futures definition")?;
    let exchange = split_future_id(&future.id)?.1;
    let timeline = calendar
        .exchange(exchange)
        .context("Missing CTP exchange calendar")?;
    let product = future.underlying.to_ascii_uppercase();
    let phases = timeline.sessions(&product, day)?;
    let first = phases
        .first()
        .context("The selected trading day has no planned phases")?
        .start;
    let close = phases
        .iter()
        .filter(|phase| phase.is_continuous())
        .map(|phase| phase.end)
        .max()
        .context("The selected trading day has no continuous close")?;
    let policy = CtpBarClosePolicy::default();
    let deadline = close.as_u64().saturating_add(policy.max_delay_ns());
    let delay_ns = scope
        .delay_after_close
        .checked_mul(1_000_000_000)
        .context("Close delay overflows")?;
    let available = UnixNanos::from(deadline.max(close.as_u64().saturating_add(delay_ns)));
    let due = scope
        .not_before
        .map(to_unix)
        .transpose()?
        .map_or(available, |not_before| available.max(not_before));
    ensure!(
        now >= due,
        "CTP reconciliation is due at {due}, after the trading day closes"
    );
    let (start, end) = match scope.session {
        Some((start, end)) => (to_unix(start)?, to_unix(end)?),
        None => (first, close),
    };
    ensure!(
        first <= start
            && start < end
            && end <= close
            && phases
                .iter()
                .any(|phase| phase.start < end && start < phase.end),
        "Invalid CTP reconciliation session for {day}"
    );
    let kind: BarType = format!("{}-1-MINUTE-LAST-EXTERNAL", future.id).parse()?;
    let mut report = Report {
        trading_day: day,
        bar_type: kind,
        start,
        end,
        source: reference.source.clone(),
        evidence: reference.evidence.clone(),
        status: Status::Unverified,
        reason: None,
        differences: Vec::new(),
        inserted: 0,
        modified: 0,
        unresolved_windows: Vec::new(),
    };

    if !reference.complete || reference.start > start || reference.end < end {
        report.reason = Some("Reference coverage does not establish the requested interval".into());
        return record_report(&mut store, report);
    }
    ensure!(
        reference
            .ticks
            .iter()
            .all(|tick| reference.start <= tick.timestamp
                && tick.timestamp <= reference.end
                && tick.volume >= 0
                && tick.last_price.is_none_or(f64::is_finite)
                && tick.turnover.is_none_or(f64::is_finite))
            && reference
                .ticks
                .windows(2)
                .all(|pair| pair[0].timestamp <= pair[1].timestamp),
        "Invalid or unordered normalized reference Tick rows"
    );

    let day_label = day.to_string().replace('-', "");
    let ticks: Vec<_> = store
        .snapshots(future.id, first, deadline.into())?
        .into_iter()
        .filter(|row| row.trading_day == day_label)
        .collect();
    let target = |timestamp| contains(phases, timestamp, start, end);
    let mut native = Vec::new();
    for row in &ticks {
        if let Some(timestamp) = row.tick.exchange_timestamp
            && target(timestamp)
        {
            native.push(ReferenceTick {
                timestamp,
                volume: row.tick.volume,
                last_price: row.tick.last_price,
                turnover: row.tick.turnover,
            });
        }
    }
    let reference_rows: Vec<_> = reference
        .ticks
        .into_iter()
        .filter(|row| target(row.timestamp))
        .collect();
    report.differences = compare(&native, &reference_rows);
    if native.is_empty() && reference_rows.is_empty() {
        report.reason = Some("Neither feed has comparable Tick observations".into());
        return record_report(&mut store, report);
    }
    if report.differences.is_empty() {
        if ticks.iter().any(|row| {
            row.tick.exchange_timestamp.is_none()
                && start <= row.tick.ts_init
                && row.tick.ts_init <= end
        }) {
            report.reason = Some("Some recorded snapshots have no source timestamp".into());
        } else if ticks
            .iter()
            .filter(|row| row.tick.exchange_timestamp.is_some_and(target))
            .map(|row| row.run_id.to_string())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .any(|run| !root.join("runs").join(run).join("closed").is_file())
        {
            report.reason = Some("The compared recording has not been sealed".into());
        } else {
            report.status = Status::Matched;
        }
        return record_report(&mut store, report);
    }

    // Recovery markers record what the host observed, not the exact native
    // admission boundary. Do not use a replay over an ambiguous disconnect
    // as authority to replace Bars from the live producer.
    let replay_until = UnixNanos::from(end.as_u64().saturating_add(policy.max_delay_ns()));
    let ticks = ticks
        .into_iter()
        .take_while(|row| row.tick.ts_init <= replay_until)
        .collect::<Vec<_>>();
    if ticks.is_empty() || !continuous_replay(root, &ticks, replay_until)? {
        report.status = Status::RebuildIncomplete;
        report.reason = Some(
            "Recorded Tick evidence is unsealed or its replay continuity is unverified".into(),
        );
        return record_report(&mut store, report);
    }
    let rebuilt = match replay(future, calendar.clone(), kind, first, ticks, replay_until) {
        Ok(bars) => bars,
        Err(error) => {
            report.status = Status::RebuildIncomplete;
            report.reason = Some(format!(
                "Adapter replay could not establish the range: {error:#}"
            ));
            return record_report(&mut store, report);
        }
    };
    let lower = start.max(report.differences[0].timestamp);
    let from_window = UnixNanos::from(start.as_u64().saturating_add(1)).max(lower);
    let missing = first_missing_minute(timeline, &product, from_window, end, &rebuilt)?;
    let _writer = publish::write_lock(root)?;
    publish::recover(root)?;
    let previous = store.bars(kind, lower, end, publish::now()?)?;
    let by_end: BTreeMap<_, _> = previous.iter().map(|bar| (bar.ts_event, *bar)).collect();
    let mut changes = Vec::new();
    let mut rebuilt_ends = std::collections::BTreeSet::new();
    for bar in rebuilt
        .into_iter()
        .filter(|bar| lower <= bar.ts_event && start < bar.ts_event && bar.ts_event <= end)
    {
        ensure!(
            rebuilt_ends.insert(bar.ts_event),
            "Adapter replay produced duplicate Bar windows"
        );
        match by_end.get(&bar.ts_event) {
            Some(before) => {
                if let Some(change) = Change::between(*before, bar) {
                    report.modified += 1;
                    changes.push(change);
                }
            }
            None => {
                report.inserted += 1;
                changes.push(Change::Insert(bar));
            }
        }
    }
    report.unresolved_windows = previous
        .iter()
        .filter(|bar| start < bar.ts_event && !rebuilt_ends.contains(&bar.ts_event))
        .map(|bar| bar.ts_event)
        .collect();
    if let Some(missing) = missing
        && !report.unresolved_windows.contains(&missing)
    {
        report.unresolved_windows.push(missing);
        report.unresolved_windows.sort_unstable();
    }
    report.status = if rebuilt_ends.is_empty() || !report.unresolved_windows.is_empty() {
        report.reason = Some("The Adapter replay did not establish every affected window".into());
        Status::RebuildIncomplete
    } else {
        Status::Rebuilt
    };
    publish::publish(
        &mut store,
        kind,
        &previous,
        changes,
        serde_json::to_value(&report)?,
    )?;
    Ok(report)
}

fn record_report(store: &mut Store, report: Report) -> Result<Report> {
    let _writer = publish::write_lock(&store.root)?;
    publish::recover(&store.root)?;
    publish::publish(
        store,
        report.bar_type,
        &[],
        Vec::new(),
        serde_json::to_value(&report)?,
    )?;
    Ok(report)
}

fn to_unix(time: Timestamp) -> Result<UnixNanos> {
    Ok(u64::try_from(time.as_nanosecond())?.into())
}

fn contains(phases: &[TradingSession], time: UnixNanos, start: UnixNanos, end: UnixNanos) -> bool {
    start <= time
        && time <= end
        && phases
            .iter()
            .any(|phase| phase.start <= time && time <= phase.end)
}

fn groups(rows: &[ReferenceTick]) -> BTreeMap<UnixNanos, Vec<ReferenceTick>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for &row in rows {
        groups.entry(row.timestamp).or_default().push(row);
    }
    groups
}

fn compare(native: &[ReferenceTick], reference: &[ReferenceTick]) -> Vec<TickDifference> {
    let native = groups(native);
    let reference = groups(reference);
    let mut timestamps = std::collections::BTreeSet::new();
    timestamps.extend(native.keys().chain(reference.keys()).copied());
    timestamps
        .into_iter()
        .filter_map(|timestamp| {
            let local = native
                .get(&timestamp)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let remote = reference
                .get(&timestamp)
                .map(Vec::as_slice)
                .unwrap_or_default();
            (local != remote).then_some(TickDifference {
                timestamp,
                native_rows: local.len(),
                reference_rows: remote.len(),
            })
        })
        .collect()
}

fn continuous_replay(root: &Path, rows: &[RecordedTick], horizon: UnixNanos) -> Result<bool> {
    let first = &rows[0];
    if rows
        .iter()
        .any(|row| row.run_id != first.run_id || row.tick.exchange_timestamp.is_none())
    {
        return Ok(false);
    }
    let run = root.join("runs").join(first.run_id.to_string());
    if !run.join("closed").is_file() {
        return Ok(false);
    }
    let journal = match std::fs::read_to_string(run.join("events.jsonl")) {
        Ok(journal) => journal,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut connected = None;
    for line in journal.lines() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            return Ok(false);
        };
        if event["event"] == "socket" {
            let at: UnixNanos = serde_json::from_value(event["at"].clone())?;
            let state = event["connected"]
                .as_bool()
                .context("Invalid recording socket state")?;
            if at <= first.tick.ts_init {
                connected = Some(state);
            } else if at <= horizon && !state {
                return Ok(false);
            }
        } else if event["event"] == "recovered" {
            return Ok(false);
        }
    }
    // Raw rows establish receipt even when an offline host did not journal a
    // socket event. A known disconnected state takes precedence.
    Ok(connected != Some(false))
}

fn replay(
    future: FuturesContract,
    calendar: Arc<TradingCalendar>,
    kind: BarType,
    first: UnixNanos,
    ticks: Vec<RecordedTick>,
    horizon: UnixNanos,
) -> Result<Vec<Bar>> {
    let clock = Rc::new(RefCell::new(VirtualClock::new()));
    clock.borrow_mut().advance_time(first, true);
    let client_id = ClientId::from("CTP-RECONCILE");
    let (mut client, feed) =
        CtpReplayDataClient::new(client_id, vec![future], calendar, clock.clone())?;
    client.start()?;
    client.subscribe_bars(SubscribeBars::new(
        vec![kind],
        Some(client_id),
        Some(kind.instrument_id().venue),
        Default::default(),
        first,
        None,
        None,
    ))?;
    let mut bars = Vec::new();
    let mut collect = |batch: Vec<Data>| -> Result<()> {
        for item in batch {
            let Data::Bar(bar) = item else {
                anyhow::bail!("Unexpected Adapter replay data");
            };
            bars.push(bar);
        }
        Ok(())
    };
    for row in ticks {
        let at = row.tick.ts_init;
        while let Some(deadline) = feed.next_deadline().filter(|deadline| *deadline < at) {
            clock.borrow_mut().advance_time(deadline, true);
            collect(feed.close_due()?)?;
        }
        clock.borrow_mut().advance_time(at, true);
        collect(feed.ingest(row.tick)?)?;
    }
    while let Some(deadline) = feed.next_deadline().filter(|deadline| *deadline <= horizon) {
        clock.borrow_mut().advance_time(deadline, true);
        collect(feed.close_due()?)?;
    }
    client.stop()?;
    Ok(bars)
}
