use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
};

use crate::{
    calendar::TradingCalendar,
    common::enums::{CtpExchange, split_future_id},
    market_data::{CtpBar, CtpTick},
};
use anyhow::{Context, Result, ensure};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_model::{
    data::BarType,
    identifiers::{ClientId, InstrumentId},
    instruments::{Instrument, InstrumentAny},
};
use nautilus_persistence::{
    backend::{
        default_writer_factories,
        parquet::{catalog::ParquetDataCatalog, paths::parse_filename_timestamps},
    },
    catalog::factory::CatalogConnectConfig,
    writer::{
        factory::{WriterBackendType, WriterConnectConfig, create_writer},
        feather::WriterClock,
        traits::StreamingDataSink,
    },
};
use serde::Serialize;

use super::{
    RecordedTick, Store, bar_files,
    publish::{self, now},
    snapshot, validate_bar_type,
};

/// Single-writer recording run. A host should drive this on its writer thread.
pub struct Recording {
    store: Store,
    raw: StreamingDataSink,
    calendar: Arc<TradingCalendar>,
    products: BTreeMap<InstrumentId, (CtpExchange, String)>,
    last_bar: BTreeMap<BarType, (CtpBar, UnixNanos)>,
    bar_epoch: Option<String>,
    run_id: UUID4,
    run_dir: PathBuf,
    events: File,
    sequence: u64,
    // Release the store lock after the staging writer has dropped.
    _lock: File,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum RunEvent<'a> {
    Started {
        at: UnixNanos,
        #[serde(skip_serializing_if = "Option::is_none")]
        client_id: Option<ClientId>,
    },
    Instruments {
        ids: Vec<InstrumentId>,
    },
    Socket {
        at: UnixNanos,
        connected: bool,
    },
    Stopped {
        at: UnixNanos,
        clean: bool,
    },
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    RecordingGap {
        at: UnixNanos,
    },
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    WriteFailed {
        at: UnixNanos,
        reason: &'a str,
    },
    Recovered {
        at: UnixNanos,
        run: &'a str,
    },
}

impl Recording {
    pub fn start(root: &Path, calendar: Arc<TradingCalendar>) -> Result<Self> {
        Self::start_with_client(root, calendar, None)
    }

    pub(crate) fn start_with_client(
        root: &Path,
        calendar: Arc<TradingCalendar>,
        client_id: Option<ClientId>,
    ) -> Result<Self> {
        fs::create_dir_all(root.join("catalog"))?;
        let store = Store::open(root)?;
        fs::create_dir_all(&store.state)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(store.state.join("record.lock"))?;
        lock.try_lock()
            .context("Cannot acquire the store's recording lock")?;

        let staging = store.state.join("staging/live");
        let runs = store.state.join("runs");
        fs::create_dir_all(&staging)?;
        fs::create_dir_all(&runs)?;
        File::open(&store.root)?.sync_all()?;
        {
            let _writer = publish::write_lock(&store.state)?;
            publish::recover(&store)?;
            publish::clean_staging(&store.state)?;
        }
        drop(publish::read_lock(&store.state)?);
        snapshot::register();
        for entry in fs::read_dir(&runs)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(run) = name.to_str() else { continue };
            if !entry.file_type()?.is_dir() || UUID4::from_str(run).is_err() {
                continue;
            }
            let path = entry.path();
            if path.join("closed").exists() || path.join("recovered").exists() {
                continue;
            }
            // Reopen the same run so Nautilus can recover complete Feather
            // batches and use its existing promotion retry identity.
            let previous = staging.join(run);
            if previous.is_dir() {
                raw_writer(root, &previous, None)?.close()?;
            }
            let mut events = open_events(&path)?;
            event(&mut events, RunEvent::Recovered { at: now()?, run })?;
            marker(&path, "recovered")?;
        }

        let run_id = UUID4::new();
        let run_dir = runs.join(run_id.to_string());
        fs::create_dir(&run_dir)?;
        let mut events = open_events(&run_dir)?;
        event(
            &mut events,
            RunEvent::Started {
                at: now()?,
                client_id,
            },
        )?;
        let raw = raw_writer(root, &staging.join(run_id.to_string()), Some(60_000))?;
        Ok(Self {
            _lock: lock,
            store,
            raw,
            calendar,
            products: BTreeMap::new(),
            last_bar: BTreeMap::new(),
            bar_epoch: None,
            run_id,
            run_dir,
            events,
            sequence: 0,
        })
    }

    pub fn instruments(&mut self, definitions: Vec<InstrumentAny>) -> Result<()> {
        let mut ids = Vec::with_capacity(definitions.len());
        let mut updates = BTreeMap::new();
        let mut products = BTreeMap::new();
        for definition in definitions {
            let id = definition.id();
            let InstrumentAny::FuturesContract(futures) = &definition else {
                anyhow::bail!("CTP store requires a futures definition for {id}");
            };
            let exchange = split_future_id(&id)?.1;
            let product = futures.underlying.to_ascii_uppercase();
            ensure!(
                self.calendar
                    .exchange(exchange)
                    .is_some_and(|c| c.contains_product(&product)),
                "No calendar product for {id}"
            );
            ids.push(id);
            products.insert(id, (exchange, product));
            let at = definition.ts_init();
            let key = (id, at);
            let existing = self.store.catalog.query_instruments_filtered(
                Some(&[id.to_string()]),
                Some(at),
                Some(at),
            )?;
            // Nautilus may return the latest preceding definition when no
            // version exists at the requested time. Only an exact identity
            // and initialization timestamp can establish a duplicate.
            let mut recorded = false;
            for same_time in existing
                .iter()
                .filter(|item| item.id() == id && item.ts_init() == at)
                .chain(updates.get(&key))
            {
                ensure!(
                    serde_json::to_value(same_time)? == serde_json::to_value(&definition)?,
                    "Conflicting definitions for {id} at {at}",
                );
                recorded = true;
            }
            if !recorded {
                updates.insert(key, definition);
            }
        }
        self.store
            .catalog
            .write_instruments(updates.into_values().collect())?;
        self.products.extend(products);
        event(&mut self.events, RunEvent::Instruments { ids })
    }

    pub fn snapshot(&mut self, tick: CtpTick) -> Result<()> {
        let (exchange, product) = self
            .products
            .get(&tick.instrument_id)
            .context("Missing recorded instrument definition")?;
        let phase = tick.exchange_timestamp.and_then(|timestamp| {
            self.calendar
                .exchange(*exchange)?
                .session_at(product, timestamp)
                .ok()
                .flatten()
        });
        let trading_day = phase.map_or_else(
            || tick.trading_day.clone(),
            |phase| phase.trading_day.to_string().replace('-', ""),
        );
        let sequence = self
            .sequence
            .checked_add(1)
            .context("Snapshot sequence overflow")?;
        self.raw.write_data(
            RecordedTick {
                run_id: self.run_id,
                sequence,
                trading_day,
                phase_start: phase.map(|phase| phase.start),
                tick,
            }
            .into_data(),
        )?;
        self.sequence = sequence;
        Ok(())
    }

    /// Writes a CTP Bar closed by the existing CTP producer.
    pub fn bar(&mut self, bar: CtpBar) -> Result<()> {
        let kind = bar.bar_type;
        validate_bar_type(kind)?;
        ensure!(
            self.products.contains_key(&kind.instrument_id()) && bar.ts_event <= bar.ts_init,
            "Invalid recorded Bar {kind} at {}",
            bar.ts_event
        );
        let _writer = publish::write_lock(&self.store.state)?;
        publish::recover(&self.store)?;
        let epoch = publish::epoch(&self.store.state)?;
        if self.bar_epoch != epoch {
            self.last_bar.clear();
            self.bar_epoch = epoch;
        }
        if !self.last_bar.contains_key(&kind)
            && let Some(latest) = last_bar(&mut self.store, kind)?
        {
            self.last_bar.insert(kind, latest);
        }
        let previous_init = if let Some((last, last_init)) = self.last_bar.get(&kind) {
            if last.ts_event == bar.ts_event {
                ensure!(
                    CtpBar {
                        ts_init: bar.ts_init,
                        ..*last
                    } == bar,
                    "Conflicting Bar {kind} at {}",
                    bar.ts_event
                );
                return Ok(());
            }
            ensure!(
                last.ts_event < bar.ts_event,
                "Out-of-order Bar {kind} at {}",
                bar.ts_event
            );
            *last_init
        } else {
            UnixNanos::default()
        };
        if bar.ts_init <= previous_init && append_to_receipt_file(&mut self.store, bar)? {
            self.last_bar.insert(kind, (bar, previous_init));
        } else {
            bar_files::write(&self.store.catalog, &[bar], None, None)?;
            self.last_bar
                .insert(kind, (bar, bar.ts_init.max(previous_init)));
        }
        Ok(())
    }

    /// Records when the host observed the native front's socket transition.
    pub fn socket(&mut self, at: UnixNanos, connected: bool) -> Result<()> {
        event(&mut self.events, RunEvent::Socket { at, connected })
    }

    pub fn flush(&mut self) -> Result<()> {
        self.raw.flush()
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn recording_gap(&mut self, at: UnixNanos) -> Result<()> {
        event(&mut self.events, RunEvent::RecordingGap { at })
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn write_failed(&mut self, reason: &str) -> Result<()> {
        event(
            &mut self.events,
            RunEvent::WriteFailed { at: now()?, reason },
        )
    }

    /// Finishes pending writes; unclean runs retain their coverage state.
    pub fn finish(mut self, clean: bool) -> Result<()> {
        if let Err(error) = self.raw.close() {
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            let _ = self.write_failed(&format!("{error:#}"));
            return Err(error);
        }
        event(&mut self.events, RunEvent::Stopped { at: now()?, clean })?;
        if clean {
            marker(&self.run_dir, "closed")?;
        }
        Ok(())
    }
}

fn append_to_receipt_file(store: &mut Store, bar: CtpBar) -> Result<bool> {
    let at = bar.ts_init;
    let mut files = bar_files::files(store, bar.bar_type, Some(at), Some(at))?;
    let Some(file) = files.pop() else {
        return Ok(false);
    };
    ensure!(files.is_empty(), "Overlapping CTP Bar files at {at}");
    let (start, end) =
        parse_filename_timestamps(&file).context("Unexpected CTP Parquet filename")?;
    let destination = store.root.join("catalog").join(&file);
    let mut rows = bar_files::read_extended(store, &file, bar.bar_type)?;
    rows.push(bar);
    rows.sort_by_key(|bar| (bar.ts_init, bar.ts_event));
    let temporary = tempfile::tempdir_in(&store.state)?;
    let staged = ParquetDataCatalog::builder()
        .uri(
            temporary
                .path()
                .to_str()
                .context("Staging path must be UTF-8")?,
        )
        .build()?;
    let staged_file = temporary.path().join(bar_files::write(
        &staged,
        &rows,
        Some(start.into()),
        Some(end.into()),
    )?);
    File::open(&staged_file)?.sync_all()?;
    let _publication = publish::publication_lock(&store.state)?;
    fs::rename(staged_file, &destination)?;
    File::open(
        destination
            .parent()
            .context("Missing Bar partition parent")?,
    )?
    .sync_all()?;
    Ok(true)
}

fn raw_writer(
    root: &Path,
    staging: &Path,
    promotion_interval_ms: Option<u64>,
) -> Result<StreamingDataSink> {
    let catalog_path = root.join("catalog");
    let catalog = CatalogConnectConfig::new(
        catalog_path
            .to_str()
            .context("Catalog path must be UTF-8")?,
        None,
    );
    let mut config = WriterConnectConfig::new(
        staging.to_str().context("Staging path must be UTF-8")?,
        Some(catalog),
    );
    config.delete_feather_after_promotion = true;
    config.promotion_interval_ms = promotion_interval_ms;
    create_writer(
        &WriterBackendType::Parquet,
        &config,
        WriterClock::Live,
        &default_writer_factories(),
    )
}

fn open_events(root: &Path) -> Result<File> {
    let path = root.join("events.jsonl");
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let previous = fs::read(path)?;
    if previous.last().is_some_and(|last| *last != b'\n') {
        // A stopped process may have written only part of its last event.
        let complete = previous
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |i| i + 1);
        file.set_len(u64::try_from(complete)?)?;
    }
    Ok(file)
}

fn event(file: &mut File, entry: RunEvent<'_>) -> Result<()> {
    let mut bytes = serde_json::to_vec(&entry)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_data()?;
    Ok(())
}

fn marker(root: &Path, name: &str) -> Result<()> {
    File::create(root.join(name))?.sync_all()?;
    File::open(root)?.sync_all()?;
    Ok(())
}

fn last_bar(store: &mut Store, kind: BarType) -> Result<Option<(CtpBar, UnixNanos)>> {
    let mut files = bar_files::files(store, kind, None, None)?;
    let upper = |file: &str| parse_filename_timestamps(file).map_or(u64::MAX, |(_, end)| end);
    files.sort_unstable_by_key(|file| std::cmp::Reverse(upper(file)));
    let mut latest: Option<CtpBar> = None;
    let mut latest_init = UnixNanos::default();
    for file in files {
        if latest.is_some_and(|bar| bar.ts_event.as_u64() > upper(&file)) {
            break;
        }
        for bar in bar_files::read_extended(store, &file, kind)? {
            latest_init = latest_init.max(bar.ts_init);
            if latest.is_none_or(|last| last.ts_event < bar.ts_event) {
                latest = Some(bar);
            }
        }
    }
    Ok(latest.map(|bar| (bar, latest_init)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instruments::{CtpInstrument, parse_shfe_future};

    const FIRST: u64 = 1_791_550_800_000_000_000;
    const SECOND: u64 = FIRST + 10_000_000_000;
    const THIRD: u64 = SECOND + 10_000_000_000;

    fn calendar() -> Result<Arc<TradingCalendar>> {
        Ok(Arc::new(TradingCalendar::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("test_data/trading-calendar"),
        )?))
    }

    fn definition(at: u64, multiplier: i32) -> Result<InstrumentAny> {
        Ok(parse_shfe_future(
            CtpInstrument {
                instrument_id: "rb2701",
                exchange_id: "SHFE",
                product_id: "rb",
                product_class: "1",
                delivery_year: 2027,
                delivery_month: 1,
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: multiplier,
                price_tick: "1".parse()?,
            },
            at.into(),
            at.into(),
        )?
        .into())
    }

    fn assert_versions(root: &Path, expected: &[InstrumentAny]) -> Result<()> {
        let actual = Store::open(root)?.catalog.query_instruments(None)?;
        assert_eq!(
            serde_json::to_value(actual)?,
            serde_json::to_value(expected)?
        );
        Ok(())
    }

    #[test]
    fn distinct_instrument_versions_survive_restart_and_as_of_read() -> Result<()> {
        let root = tempfile::tempdir()?;
        let calendar = calendar()?;
        let first = definition(FIRST, 10)?;
        let second = definition(SECOND, 10)?;
        let third = definition(THIRD, 20)?;
        let mut recording = Recording::start(root.path(), calendar.clone())?;
        recording.instruments(vec![first.clone()])?;
        recording.finish(true)?;
        assert_versions(root.path(), std::slice::from_ref(&first))?;

        let mut recording = Recording::start(root.path(), calendar)?;
        recording.instruments(vec![first.clone()])?; // exact repeat
        recording.instruments(vec![second.clone()])?; // unchanged market facts, new timestamp
        recording.instruments(vec![third.clone()])?; // changed market facts, new timestamp
        recording.finish(true)?;
        assert_versions(root.path(), &[first.clone(), second.clone(), third])?;

        let store = Store::open(root.path())?;
        let ids = [first.id().to_string()];
        let before = UnixNanos::from(FIRST - 1);
        assert!(
            store
                .catalog
                .query_instruments_filtered(Some(&ids), Some(before), Some(before))?
                .is_empty()
        );
        let between = UnixNanos::from(SECOND + 1);
        let as_of = store.catalog.query_instruments_filtered(
            Some(&ids),
            Some(between),
            Some(between),
        )?;
        assert_eq!(serde_json::to_value(as_of)?, serde_json::to_value([second])?);
        Ok(())
    }

    #[test]
    fn existing_same_time_conflict_does_not_replace_definition() -> Result<()> {
        let root = tempfile::tempdir()?;
        let calendar = calendar()?;
        let first = definition(FIRST, 10)?;
        let mut recording = Recording::start(root.path(), calendar.clone())?;
        recording.instruments(vec![first.clone()])?;
        recording.finish(true)?;

        let mut recording = Recording::start(root.path(), calendar)?;
        let error = recording
            .instruments(vec![definition(FIRST, 20)?])
            .unwrap_err();
        assert!(error.to_string().contains("Conflicting definitions"));
        assert!(recording.products.is_empty());
        recording.finish(false)?;
        assert_versions(root.path(), &[first])
    }

    #[test]
    fn all_persisted_same_time_rows_must_agree() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = definition(FIRST, 10)?;
        let conflict = definition(FIRST, 20)?;
        let mut recording = Recording::start(root.path(), calendar()?)?;
        // A Catalog prepared outside the recorder can contain repeated
        // timestamps. The first matching row is not sufficient evidence.
        recording
            .store
            .catalog
            .write_instruments(vec![first.clone(), conflict.clone()])?;
        let error = recording
            .instruments(vec![first.clone()])
            .unwrap_err();
        assert!(error.to_string().contains("Conflicting definitions"));
        assert!(recording.products.is_empty());
        recording.finish(false)?;
        assert_versions(root.path(), &[first, conflict])
    }

    #[test]
    fn identical_same_time_definitions_in_batch_are_idempotent() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = definition(FIRST, 10)?;
        let second = definition(SECOND, 10)?;
        let mut recording = Recording::start(root.path(), calendar()?)?;
        recording.instruments(vec![first.clone(), first.clone(), second.clone()])?;
        recording.finish(true)?;
        assert_versions(root.path(), &[first, second])
    }

    #[test]
    fn conflicting_same_time_definitions_in_batch_fail_before_writing() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut recording = Recording::start(root.path(), calendar()?)?;
        let error = recording
            .instruments(vec![
                definition(FIRST, 10)?,
                definition(SECOND, 10)?,
                definition(SECOND, 20)?,
            ])
            .unwrap_err();
        assert!(error.to_string().contains("Conflicting definitions"));
        assert!(recording.products.is_empty());
        recording.finish(false)?;
        assert_versions(root.path(), &[])
    }
}
