//! Compare after-close Tick evidence and publish a reconciled Tick file.

mod tick_repair;

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::BufReader,
    path::Path,
};

use crate::{
    calendar::{TradingCalendar, TradingSession},
    data::whole_contracts,
    exchange::split_future_id,
};
use anyhow::{Context, Result, ensure};
use jiff::{Timestamp, civil::Date, tz};
use nautilus_core::{UUID4, UnixNanos, time::get_atomic_clock_realtime};
use nautilus_model::identifiers::InstrumentId;
use serde::{Deserialize, Serialize};

use super::{
    RecordedTick, Store,
    tick_file::{Tick, TickFile},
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
    pub open_interest: Option<f64>,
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
    instrument: InstrumentId,
    start: UnixNanos,
    end: UnixNanos,
    source: String,
    evidence: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    differences: Vec<TickDifference>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unresolved: Vec<TickDifference>,
    output_rows: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recovered_ticks: Vec<tick_repair::Repair>,
}

impl Report {
    /// The requested Tick interval was verified and the output file was written.
    pub fn is_complete(&self) -> bool {
        matches!(self.status, Status::Matched | Status::Repaired)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Matched,
    Unverified,
    Repaired,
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
    calendar: &TradingCalendar,
    scope: Scope,
    reference: Reference,
    output: &Path,
) -> Result<Report> {
    ensure!(
        !output.try_exists()?,
        "Tick output already exists: {}",
        output.display()
    );
    let now = get_atomic_clock_realtime().get_time_ns();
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
    let future = store.future(reference.instrument)?;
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
    let delay_ns = scope
        .delay_after_close
        .checked_mul(1_000_000_000)
        .context("Close delay overflows")?;
    let available = UnixNanos::from(
        close
            .as_u64()
            .checked_add(delay_ns)
            .context("Close deadline overflows")?,
    );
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
    let mut report = Report {
        trading_day: day,
        instrument: future.id,
        start,
        end,
        source: reference.source.clone(),
        evidence: reference.evidence.clone(),
        status: Status::Unverified,
        reason: None,
        differences: Vec::new(),
        unresolved: Vec::new(),
        output_rows: 0,
        recovered_ticks: Vec::new(),
    };

    if !reference.complete || reference.start > start || reference.end < end {
        report.reason = Some("Reference coverage does not establish the requested interval".into());
        return archive_report(&store.state, now, report);
    }
    ensure!(
        reference
            .ticks
            .iter()
            .all(|tick| reference.start <= tick.timestamp
                && tick.timestamp <= reference.end
                && tick.volume >= 0
                && tick.open_interest.and_then(whole_contracts).is_some()
                && tick.last_price.is_none_or(f64::is_finite)
                && tick.turnover.is_none_or(f64::is_finite))
            && reference
                .ticks
                .windows(2)
                .all(|pair| pair[0].timestamp <= pair[1].timestamp),
        "Invalid or unordered normalized reference Tick rows"
    );

    let sealed = sealed_runs(&store.state)?;
    let day_label = day.to_string().replace('-', "");
    let ticks: Vec<_> = store
        .snapshots(future.id, first, now)?
        .into_iter()
        .filter(|row| {
            row.trading_day == day_label
                && row
                    .tick
                    .exchange_timestamp
                    .map_or(row.tick.ts_init <= end, |at| at <= end)
        })
        .collect();
    let target = |timestamp| contains(phases, timestamp, start, end);
    let native = ticks
        .iter()
        .filter_map(|row| {
            let timestamp = row.tick.exchange_timestamp.filter(|&time| target(time))?;
            Some(ReferenceTick {
                timestamp,
                volume: row.tick.volume,
                open_interest: row.tick.open_interest,
                last_price: row.tick.last_price,
                turnover: row.tick.turnover,
            })
        })
        .collect::<Vec<_>>();
    let reference_rows = reference
        .ticks
        .into_iter()
        .filter(|row| target(row.timestamp))
        .collect::<Vec<_>>();
    report.differences = compare(&native, &reference_rows);
    if native.is_empty() && reference_rows.is_empty() {
        report.reason = Some("Neither feed has comparable Tick observations".into());
        return archive_report(&store.state, now, report);
    }
    let horizon = ticks.last().map_or(end, |row| end.max(row.tick.ts_init));
    if ticks
        .first()
        .is_none_or(|row| !sealed.contains(&row.run_id))
        || !continuous_replay(&store.state, &ticks, horizon)?
    {
        report.reason =
            Some("Recorded Tick evidence is unsealed or continuity is unverified".into());
        return archive_report(&store.state, now, report);
    }

    report.recovered_ticks = tick_repair::recover(&ticks, &reference_rows, phases);
    let mut final_rows = Vec::with_capacity(ticks.len() + report.recovered_ticks.len());
    let mut selected = Vec::with_capacity(reference_rows.len());
    let mut pending = report.recovered_ticks.iter().peekable();
    for (index, row) in ticks.into_iter().enumerate() {
        if let Some(timestamp) = row.tick.exchange_timestamp.filter(|&at| target(at)) {
            selected.push(ReferenceTick {
                timestamp,
                volume: row.tick.volume,
                open_interest: row.tick.open_interest,
                last_price: row.tick.last_price,
                turnover: row.tick.turnover,
            });
        }
        final_rows.push(Tick::Recorded(Box::new(row.tick)));
        while let Some(repair) = pending.next_if(|repair| repair.after_index == index) {
            let tick = repair.tick;
            selected.push(ReferenceTick {
                timestamp: tick.ts_event,
                volume: tick.volume,
                open_interest: Some(tick.open_interest as f64),
                last_price: tick.last_price,
                turnover: tick.turnover,
            });
            final_rows.push(Tick::Recovered(tick));
        }
    }
    report.unresolved = compare(&selected, &reference_rows);
    if !report.unresolved.is_empty() || selected != reference_rows {
        report.reason = Some("Tick rows or their ordering remain unresolved".into());
        return archive_report(&store.state, now, report);
    }
    report.status = if report.recovered_ticks.is_empty() {
        Status::Matched
    } else {
        Status::Repaired
    };
    report.output_rows = final_rows.len();
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &TickFile {
            instrument: future,
            trading_day: day,
            start,
            end,
            ticks: final_rows,
        },
    )?;
    file.as_file().sync_all()?;
    let report = archive_report(&store.state, now, report)?;
    file.persist_noclobber(output)?;
    File::open(parent)?.sync_all()?;
    Ok(report)
}

fn archive_report(root: &Path, at: UnixNanos, report: Report) -> Result<Report> {
    let directory = root
        .join("reconciliation/tick-journal")
        .join(report.trading_day.to_string());
    fs::create_dir_all(&directory)?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(file.as_file_mut(), &report)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(directory.join(format!("{:020}-{}.json", at.as_u64(), UUID4::new())))?;
    for parent in directory.ancestors().take(4) {
        File::open(parent)?.sync_all()?;
    }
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

fn sealed_runs(root: &Path) -> Result<HashSet<UUID4>> {
    let runs = match std::fs::read_dir(root.join("runs")) {
        Ok(runs) => runs,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => return Err(error.into()),
    };
    let mut sealed = HashSet::new();
    for entry in runs {
        let entry = entry?;
        if let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
            && entry.path().join("closed").try_exists()?
        {
            sealed.insert(id);
        }
    }
    Ok(sealed)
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
