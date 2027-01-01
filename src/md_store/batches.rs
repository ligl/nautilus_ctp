//! Bounded native history reads for long offline research intervals.
//!
//! Catalog files are named by receipt time; repaired old windows can have late
//! publication times. Sorting file names or page-local rows is therefore not
//! sufficient to reproduce Store's global event-time order. Scan once under
//! the Store read lock, then merge bounded sorted runs on disk if necessary.

use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    num::NonZeroUsize,
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarType, Data, HasTsInit, NautilusDataType},
    identifiers::InstrumentId,
};
use nautilus_persistence::{
    backend::parquet::paths::parse_filename_timestamps, catalog::types::parquet_data_path_prefix,
    common::paths::urisafe_instrument_id,
};
use nautilus_serialization::arrow::DecodeDataFromRecordBatch;
use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use super::{RecordedTick, Store, bar_files, publish, snapshot};
use crate::market_data::CtpBar;

const MERGE_FAN_IN: usize = 16;
const FILE_GROUP: usize = 128;

/// An owned, ordered history cursor. This is a snapshot of the selected
/// committed rows, independent of the lifetime of the Store. Construction
/// scans and validates the selection under a shared publication lock; after
/// that, the cursor does not lock or reread the catalog. Temporary runs are
/// automatically removed when the cursor is dropped.
///
/// Each successful item contains at most the requested number of rows. On
/// an I/O/decode error while reading temporary output, the error is emitted
/// once and iteration stops. The caller must consume to exhaustion and
/// propagate errors before admitting the result.
pub struct HistoryBatches<T> {
    rows: BatchRows<T>,
    batch_rows: NonZeroUsize,
    failed: bool,
}

enum BatchRows<T> {
    Memory(std::vec::IntoIter<T>),
    Disk {
        _file: NamedTempFile,
        reader: RunReader<T>,
    },
}

impl<T: DeserializeOwned> Iterator for HistoryBatches<T> {
    type Item = Result<Vec<T>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let mut rows = Vec::with_capacity(self.batch_rows.get().min(4096));
        while rows.len() < self.batch_rows.get() {
            let next = match &mut self.rows {
                BatchRows::Memory(iter) => Ok(iter.next()),
                BatchRows::Disk { reader, .. } => reader.next(),
            };
            match next {
                Ok(Some(row)) => rows.push(row),
                Ok(None) => break,
                Err(error) => {
                    self.failed = true;
                    return Some(Err(error));
                }
            }
        }
        (!rows.is_empty()).then_some(Ok(rows))
    }
}

impl<T: DeserializeOwned> std::iter::FusedIterator for HistoryBatches<T> {}

struct RunReader<T> {
    input: BufReader<File>,
    line: Vec<u8>,
    remaining: usize,
    _row: std::marker::PhantomData<T>,
}

impl<T: DeserializeOwned> RunReader<T> {
    fn new(file: &NamedTempFile, rows: usize) -> Result<Self> {
        Ok(Self {
            input: BufReader::new(file.reopen()?),
            line: Vec::new(),
            remaining: rows,
            _row: std::marker::PhantomData,
        })
    }

    fn next(&mut self) -> Result<Option<T>> {
        self.line.clear();
        if self.input.read_until(b'\n', &mut self.line)? == 0 {
            ensure!(self.remaining == 0, "Truncated temporary history run");
            return Ok(None);
        }
        ensure!(self.remaining > 0, "Unexpected extra temporary history row");
        let row = serde_json::from_slice(&self.line).context("Decoding temporary history row")?;
        self.remaining -= 1;
        Ok(Some(row))
    }
}

fn write_row(writer: &mut impl Write, row: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *writer, row).context("Encoding temporary history row")?;
    writer.write_all(b"\n")?;
    Ok(())
}

struct Run<K> {
    file: NamedTempFile,
    last: K,
    rows: usize,
}

/// One active ordered run, plus a logarithmic set of compacted runs. For a
/// chronologically ordered catalog, all batches append to one file and no
/// merge pass is required. Irregular physical order falls back to a bounded
/// merge without ever maintaining an all-row map or decoding a source twice.
struct Sorter<T, K> {
    rows: Vec<T>,
    batch_rows: NonZeroUsize,
    key: fn(&T) -> K,
    unique: bool,
    duplicate_context: String,
    active: Option<Run<K>>,
    levels: Vec<Vec<Run<K>>>,
}

impl<T: Serialize + DeserializeOwned, K: Copy + Ord> Sorter<T, K> {
    fn new(batch_rows: NonZeroUsize, key: fn(&T) -> K, unique: bool, context: String) -> Self {
        Self {
            rows: Vec::with_capacity(batch_rows.get().min(4096)),
            batch_rows,
            key,
            unique,
            duplicate_context: context,
            active: None,
            levels: Vec::new(),
        }
    }

    fn push(&mut self, row: T) -> Result<()> {
        if self.rows.len() == self.batch_rows.get() {
            self.flush()?;
        }
        self.rows.push(row);
        Ok(())
    }

    fn sort_rows(&mut self) -> Result<()> {
        self.rows.sort_unstable_by_key(self.key);
        if self.unique {
            ensure!(
                self.rows
                    .windows(2)
                    .all(|pair| (self.key)(&pair[0]) != (self.key)(&pair[1])),
                "{}",
                self.duplicate_context
            );
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        self.sort_rows()?;
        let first = (self.key)(&self.rows[0]);
        let last = (self.key)(self.rows.last().context("Empty sorted batch")?);
        if let Some(run) = &self.active {
            if self.unique && run.last == first {
                anyhow::bail!("{}", self.duplicate_context);
            }
            if run.last > first {
                let run = self.active.take().context("Missing active history run")?;
                self.compact(run)?;
            }
        }
        if self.active.is_none() {
            self.active = Some(Run {
                file: NamedTempFile::new().context("Creating temporary history run")?,
                last,
                rows: 0,
            });
        }
        let run = self.active.as_mut().context("Missing active history run")?;
        run.rows = run
            .rows
            .checked_add(self.rows.len())
            .context("History row count overflow")?;
        {
            let mut writer = BufWriter::new(run.file.as_file_mut());
            for row in self.rows.drain(..) {
                write_row(&mut writer, &row)?;
            }
            writer.flush()?;
        }
        run.last = last;
        Ok(())
    }

    fn compact(&mut self, mut run: Run<K>) -> Result<()> {
        let mut level = 0;
        loop {
            if self.levels.len() == level {
                self.levels.push(Vec::new());
            }
            self.levels[level].push(run);
            if self.levels[level].len() < MERGE_FAN_IN {
                return Ok(());
            }
            let group = std::mem::take(&mut self.levels[level]);
            run = self.merge(group)?;
            level += 1;
        }
    }

    fn merge(&self, runs: Vec<Run<K>>) -> Result<Run<K>> {
        ensure!(
            !runs.is_empty() && runs.len() <= MERGE_FAN_IN,
            "Invalid history merge fan-in"
        );
        let mut readers = runs
            .iter()
            .map(|r| RunReader::<T>::new(&r.file, r.rows))
            .collect::<Result<Vec<_>>>()?;
        let mut heads = Vec::with_capacity(readers.len());
        let mut heap = BinaryHeap::with_capacity(readers.len());
        for (i, reader) in readers.iter_mut().enumerate() {
            let head = reader.next()?;
            if let Some(row) = &head {
                heap.push(Reverse(((self.key)(row), i)));
            }
            heads.push(head);
        }
        let mut output = NamedTempFile::new().context("Creating merged history run")?;
        let mut previous = None;
        let mut row_count = 0_usize;
        {
            let mut writer = BufWriter::new(output.as_file_mut());
            while let Some(Reverse((key, i))) = heap.pop() {
                if self.unique {
                    ensure!(previous != Some(key), "{}", self.duplicate_context);
                }
                let row = heads[i].take().context("Missing history merge row")?;
                write_row(&mut writer, &row)?;
                previous = Some(key);
                row_count = row_count
                    .checked_add(1)
                    .context("History row count overflow")?;
                if let Some(next) = readers[i].next()? {
                    heap.push(Reverse(((self.key)(&next), i)));
                    heads[i] = Some(next);
                }
            }
            writer.flush()?;
        }
        Ok(Run {
            file: output,
            last: previous.context("Empty history merge")?,
            rows: row_count,
        })
    }

    fn finish(mut self) -> Result<HistoryBatches<T>> {
        let rows = if self.active.is_none() && self.levels.is_empty() {
            self.sort_rows()?;
            BatchRows::Memory(self.rows.into_iter())
        } else {
            self.flush()?;
            if let Some(run) = self.active.take() {
                self.compact(run)?;
            }
            // Fold levels using bounded fan-in. Inputs stay owned until the
            // replacement succeeds, then old temporary files close/unlink.
            let mut runs = std::mem::take(&mut self.levels)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            while runs.len() > 1 {
                let count = runs.len().min(MERGE_FAN_IN);
                let group = runs.split_off(runs.len() - count);
                runs.push(self.merge(group)?);
            }
            let run = runs.pop().context("Missing sorted history output")?;
            let reader = RunReader::new(&run.file, run.rows)?;
            BatchRows::Disk {
                _file: run.file,
                reader,
            }
        };
        Ok(HistoryBatches {
            rows,
            batch_rows: self.batch_rows,
            failed: false,
        })
    }
}

/// Local Store has exactly one canonical directory per custom-data identity.
/// The upstream query_files API collects every matching filename (including
/// other instruments before filtering). Walk the declared partition once and
/// retain only a small, filename-ordered group. Filename bounds are receipt
/// bounds, and an unrecognized name is included just as in the catalog
/// query. Do not enumerate arbitrary directory layouts or staging files.
fn visit_partition(
    store: &Store,
    kind: NautilusDataType,
    identity: &str,
    start: UnixNanos,
    end: UnixNanos,
    mut visit: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let identifier = urisafe_instrument_id(identity);
    // Reject path components rather than allowing a noncanonical identity to
    // escape its partition. Native CTP instrument IDs contain no separators.
    let path = std::path::Path::new(&identifier);
    ensure!(
        matches!(
            path.components().next(),
            Some(std::path::Component::Normal(_))
        ) && path.components().count() == 1,
        "Invalid canonical Store identity"
    );
    let partition = store
        .root
        .join("catalog")
        .join("data")
        .join(parquet_data_path_prefix(&kind).as_ref())
        .join(path);
    let entries = match fs::read_dir(&partition) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut group = Vec::<PathBuf>::with_capacity(FILE_GROUP);
    let mut drain = |group: &mut Vec<PathBuf>| -> Result<()> {
        group.sort_unstable();
        for file in group.drain(..) {
            visit(file.to_str().context("Catalog path must be UTF-8")?)?;
        }
        Ok(())
    };
    for entry in entries {
        let entry = entry?;
        let file = entry.path();
        if !entry.file_type()?.is_file() || !file.extension().is_some_and(|ext| ext == "parquet") {
            continue;
        }
        let name = file.to_str().context("Catalog path must be UTF-8")?;
        if parse_filename_timestamps(name)
            .is_some_and(|(first, last)| start.as_u64() > last || end.as_u64() < first)
        {
            continue;
        }
        group.push(file);
        if group.len() == FILE_GROUP {
            drain(&mut group)?;
        }
    }
    drain(&mut group)
}

trait MarketBar: HasTsInit + Serialize + DeserializeOwned {
    fn kind(&self) -> BarType;
    fn event(&self) -> UnixNanos;
}
impl MarketBar for Bar {
    fn kind(&self) -> BarType {
        self.bar_type
    }
    fn event(&self) -> UnixNanos {
        self.ts_event
    }
}
impl MarketBar for CtpBar {
    fn kind(&self) -> BarType {
        self.bar_type
    }
    fn event(&self) -> UnixNanos {
        self.ts_event
    }
}

impl Store {
    /// Native CtpBars selected by event/window-end time in the inclusive
    /// range; publication time must not exceed available_at. Rows are ordered
    /// by event time and duplicate window ends fail the selection, as in
    /// `ctp_bars`. This does not establish coverage.
    pub fn ctp_bar_batches(
        &mut self,
        kind: BarType,
        start: UnixNanos,
        end: UnixNanos,
        available_at: UnixNanos,
        batch_rows: NonZeroUsize,
    ) -> Result<HistoryBatches<CtpBar>> {
        self.market_batches(
            kind,
            start,
            end,
            available_at,
            batch_rows,
            None,
            CtpBar::decode_ctp_bar_batch,
        )
    }

    /// Standard Bar projection of the identical CTP selection. OI and its
    /// extension columns are not decoded.
    pub fn bar_batches(
        &mut self,
        kind: BarType,
        start: UnixNanos,
        end: UnixNanos,
        available_at: UnixNanos,
        batch_rows: NonZeroUsize,
    ) -> Result<HistoryBatches<Bar>> {
        self.market_batches(
            kind,
            start,
            end,
            available_at,
            batch_rows,
            Some(bar_files::STANDARD_COLUMNS),
            CtpBar::decode_bar_batch,
        )
    }

    #[expect(clippy::too_many_arguments)]
    fn market_batches<T: MarketBar>(
        &mut self,
        kind: BarType,
        start: UnixNanos,
        end: UnixNanos,
        available_at: UnixNanos,
        batch_rows: NonZeroUsize,
        columns: Option<&[&str]>,
        decode: impl Fn(
            &std::collections::HashMap<String, String>,
            &arrow::record_batch::RecordBatch,
        ) -> Result<Vec<T>, nautilus_serialization::arrow::EncodingError>,
    ) -> Result<HistoryBatches<T>> {
        ensure!(start <= end, "Bar range starts after its end");
        let mut sort = Sorter::new(
            batch_rows,
            T::event,
            true,
            format!("Duplicate CTP Bar window for {kind}"),
        );
        if start > available_at {
            return sort.finish();
        }
        let _reading = publish::read_lock(&self.state)?;
        // Keep the exact existing filename/availability selection, including
        // physically late revisions of old windows.
        let data_kind = NautilusDataType::Custom {
            type_name: "CtpBar".to_owned(),
        };
        visit_partition(
            self,
            data_kind,
            &kind.to_string(),
            start,
            available_at,
            |file| {
                bar_files::visit_file(self, file, columns, Some(batch_rows), &decode, |rows| {
                    for row in rows {
                        ensure!(
                            row.kind() == kind,
                            "Unexpected series in CTP Bar partition {file}"
                        );
                        if (start..=end).contains(&row.event()) && row.ts_init() <= available_at {
                            sort.push(row)?;
                        }
                    }
                    Ok(())
                })
            },
        )?;
        sort.finish()
    }

    /// Original raw snapshots selected by inclusive receipt time, ordered
    /// by (receipt time, run identity, sequence), just like `snapshots`.
    /// Multiplicity is preserved; sequence validation belongs to the caller.
    pub fn snapshot_batches(
        &mut self,
        instrument: InstrumentId,
        start: UnixNanos,
        end: UnixNanos,
        batch_rows: NonZeroUsize,
    ) -> Result<HistoryBatches<RecordedTick>> {
        ensure!(start <= end, "Snapshot range starts after its end");
        let _reading = publish::read_lock(&self.state)?;
        let mut sort = Sorter::new(
            batch_rows,
            |row: &RecordedTick| (row.tick.ts_init, row.run_id.as_bytes(), row.sequence),
            false,
            String::new(),
        );
        let kind = NautilusDataType::Custom {
            type_name: snapshot::TYPE_NAME.to_owned(),
        };
        visit_partition(self, kind, &instrument.to_string(), start, end, |file| {
            bar_files::visit_file(
                self,
                file,
                None,
                Some(batch_rows),
                |metadata, batch| RecordedTick::decode_data_batch(metadata, batch.clone()),
                |rows: Vec<Data>| {
                    for row in rows {
                        let row = snapshot::decode(&row)?;
                        ensure!(
                            row.tick.instrument_id == instrument,
                            "Unexpected snapshot instrument in {file}"
                        );
                        if (start..=end).contains(&row.tick.ts_init) {
                            sort.push(row)?;
                        }
                    }
                    Ok(())
                },
            )
        })?;
        sort.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nautilus_core::UUID4;
    use nautilus_model::types::{Price, Quantity};

    fn size(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }

    // A collect helper for equivalence tests with an explicit maximum.
    fn bounded<T: DeserializeOwned>(cursor: HistoryBatches<T>, n: usize) -> Result<Vec<T>> {
        let mut output = Vec::new();
        for batch in cursor {
            let batch = batch?;
            assert!(!batch.is_empty() && batch.len() <= n);
            output.extend(batch);
        }
        Ok(output)
    }

    #[test]
    fn sorter_compacts_many_runs_and_detects_duplicates_before_read() -> Result<()> {
        // Reverse order, enough to compact more than one fan-in level.
        let mut sort = Sorter::new(size(3), |row: &usize| *row, true, "duplicate".into());
        for n in (0..2_001).rev() {
            sort.push(n)?;
        }
        assert_eq!(bounded(sort.finish()?, 3)?, (0..2_001).collect::<Vec<_>>());

        let mut sort = Sorter::new(size(2), |row: &usize| *row, true, "duplicate".into());
        for n in [8, 9, 3, 4, 1, 8] {
            sort.push(n)?;
        }
        assert!(
            sort.finish()
                .err()
                .context("Duplicate was admitted")?
                .to_string()
                .contains("duplicate")
        );

        let mut sort = Sorter::new(size(1), |row: &usize| *row, false, String::new());
        for n in [2, 1, 2] {
            sort.push(n)?;
        }
        assert_eq!(bounded(sort.finish()?, 1)?, [1, 2, 2]);
        Ok(())
    }

    fn store() -> Result<(tempfile::TempDir, Store)> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("catalog"))?;
        let store = Store::open(root.path())?;
        Ok((root, store))
    }

    fn bar(kind: BarType, event: u64, init: u64, oi: u32) -> Result<CtpBar> {
        let p = Price::from("3100.00");
        CtpBar::new(
            Bar::new(
                kind,
                p,
                p,
                p,
                p,
                Quantity::from(1),
                event.into(),
                init.into(),
            ),
            Quantity::from(oi),
        )
    }

    #[test]
    fn canonical_partition_walk_is_bounded_and_excludes_other_identities() -> Result<()> {
        let (_root, store) = store()?;
        let kind = NautilusDataType::Custom {
            type_name: "CtpBar".into(),
        };
        let base = store
            .root
            .join("catalog/data")
            .join(parquet_data_path_prefix(&kind).as_ref());
        let requested = base.join("one");
        let other = base.join("other");
        fs::create_dir_all(&requested)?;
        fs::create_dir_all(&other)?;
        for index in 0..FILE_GROUP * 2 + 3 {
            File::create(requested.join(format!("fixture-{index}.parquet")))?;
        }
        File::create(requested.join("not-parquet.txt"))?;
        File::create(other.join("fixture.parquet"))?;
        let mut files = 0;
        visit_partition(&store, kind, "one", 0.into(), 10.into(), |file| {
            assert!(std::path::Path::new(file).starts_with(&requested));
            files += 1;
            Ok(())
        })?;
        assert_eq!(files, FILE_GROUP * 2 + 3);
        Ok(())
    }

    #[test]
    fn selected_native_and_projected_bars_match_across_files_and_late_revisions() -> Result<()> {
        let (root, mut store) = store()?;
        let kind: BarType = "rb2701.SHFE-1-MINUTE-LAST-EXTERNAL".parse()?;
        // Physical files are receipt-ordered but the final file contains an
        // older event-time window, as a late revision can.
        bar_files::write(
            &store.catalog,
            &[bar(kind, 120, 130, 11)?, bar(kind, 180, 190, 12)?],
            None,
            None,
        )?;
        bar_files::write(
            &store.catalog,
            &[bar(kind, 60, 200, 0)?, bar(kind, 240, 240, 13)?],
            None,
            None,
        )?;
        for n in [1, 2, 3, 64] {
            for (start, end, available) in [
                (0_u64, 240_u64, 240_u64),
                (60, 180, 190),
                (60, 180, 200),
                (200, 240, 199),
                (180, 180, 200),
            ] {
                let old = store.ctp_bars(kind, start.into(), end.into(), available.into())?;
                let new = bounded(
                    store.ctp_bar_batches(
                        kind,
                        start.into(),
                        end.into(),
                        available.into(),
                        size(n),
                    )?,
                    n,
                )?;
                assert_eq!(serde_json::to_vec(&new)?, serde_json::to_vec(&old)?);
                let old = store.bars(kind, start.into(), end.into(), available.into())?;
                let new = bounded(
                    store.bar_batches(kind, start.into(), end.into(), available.into(), size(n))?,
                    n,
                )?;
                assert_eq!(serde_json::to_vec(&new)?, serde_json::to_vec(&old)?);
            }
        }
        let cursor = store.ctp_bar_batches(kind, 0.into(), 240.into(), 240.into(), size(1))?;
        drop(store);
        // The cursor is an immutable snapshot; readers no longer keep the
        // publication lock across the caller's potentially long research run.
        let publication = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join("ctp-md-store/publication.lock"))?;
        publication.try_lock()?;
        drop(publication);
        let actual = bounded(cursor, 1)?;
        assert_eq!(
            actual
                .iter()
                .map(|bar| bar.ts_event.as_u64())
                .collect::<Vec<_>>(),
            [60, 120, 180, 240]
        );
        assert_eq!(actual[0].open_interest, Quantity::from(0));
        Ok(())
    }

    #[test]
    fn duplicate_window_in_different_parquet_files_fails_before_return() -> Result<()> {
        let (_root, mut store) = store()?;
        let kind: BarType = "rb2701.SHFE-1-MINUTE-LAST-EXTERNAL".parse()?;
        bar_files::write(
            &store.catalog,
            &[bar(kind, 60, 100, 11)?, bar(kind, 120, 130, 12)?],
            None,
            None,
        )?;
        bar_files::write(&store.catalog, &[bar(kind, 60, 200, 13)?], None, None)?;
        assert!(
            store
                .ctp_bars(kind, 0.into(), 240.into(), 240.into())
                .is_err()
        );
        assert!(
            store
                .ctp_bar_batches(kind, 0.into(), 240.into(), 240.into(), size(1))
                .is_err()
        );
        assert!(
            store
                .bar_batches(kind, 0.into(), 240.into(), 240.into(), size(1))
                .is_err()
        );
        // The late conflicting version is not available at the earlier cutoff.
        assert_eq!(
            bounded(
                store.ctp_bar_batches(kind, 0.into(), 240.into(), 130.into(), size(1))?,
                1
            )?
            .len(),
            2
        );
        Ok(())
    }

    fn tick(instrument: InstrumentId, init: u64, run_id: UUID4, sequence: u64) -> RecordedTick {
        use crate::market_data::{CtpMarketDataLevel, CtpTick};
        let absent = CtpMarketDataLevel {
            price: None,
            volume: 0,
        };
        RecordedTick {
            run_id,
            sequence,
            trading_day: "20261216".into(),
            phase_start: None,
            tick: CtpTick {
                instrument_id: instrument,
                sdk_instrument_id: "rb2701".into(),
                exchange_id: "SHFE".into(),
                exchange_instrument_id: String::new(),
                trading_day: "20261216".into(),
                action_day: "20261216".into(),
                update_time: "09:00:00".into(),
                update_millis: 0,
                last_price: Some(3100.0),
                prev_settlement_price: None,
                prev_close_price: None,
                prev_open_interest: None,
                open_price: None,
                highest_price: None,
                lowest_price: None,
                volume: 1,
                turnover: Some(12.3456789012345),
                open_interest: Some(12.0),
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
                exchange_timestamp: Some((init - 1).into()),
                ts_init: init.into(),
            },
        }
    }

    #[test]
    fn snapshots_match_native_reader_with_equal_receipts_and_run_ids() -> Result<()> {
        let (_root, mut store) = store()?;
        let instrument: InstrumentId = "rb2701.SHFE".parse()?;
        let a = UUID4::new();
        let b = UUID4::new();
        snapshot::register();
        let write = |rows: Vec<RecordedTick>| -> Result<()> {
            let data = rows
                .into_iter()
                .map(|row| match row.into_data() {
                    Data::Custom(row) => row,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>();
            store
                .catalog
                .write_custom_data_batch(data, None, None, None)?;
            Ok(())
        };
        write(vec![
            tick(instrument, 100, a, 1),
            tick(instrument, 110, b, 2),
            tick(instrument, 110, a, 2),
            tick(instrument, 110, b, 1),
            tick(instrument, 110, b, 1), // Original receipt multiplicity is retained.
        ])?;
        write(vec![
            tick(instrument, 120, a, 3),
            tick(instrument, 130, b, 3),
        ])?;
        for n in [1, 2, 3, 64] {
            for (start, end) in [(100_u64, 130_u64), (110, 110), (111, 130), (131, 140)] {
                let old = store.snapshots(instrument, start.into(), end.into())?;
                let new = bounded(
                    store.snapshot_batches(instrument, start.into(), end.into(), size(n))?,
                    n,
                )?;
                assert_eq!(serde_json::to_vec(&new)?, serde_json::to_vec(&old)?);
                if start == 110 && end == 110 {
                    assert_eq!(new.len(), 4, "Original equal-time receipt multiplicity");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn truncated_temporary_run_returns_error_then_fuses() -> Result<()> {
        let mut sort = Sorter::new(size(2), |row: &usize| *row, true, "duplicate".into());
        for n in 0..4 {
            sort.push(n)?;
        }
        let mut cursor = sort.finish()?;
        let BatchRows::Disk { _file, .. } = &cursor.rows else {
            anyhow::bail!("Expected disk-backed cursor");
        };
        _file.as_file().set_len(4)?; // Two complete lines, then truncation.
        assert_eq!(cursor.next().context("Missing batch")??, [0, 1]);
        assert!(cursor.next().context("Missing error")?.is_err());
        assert!(cursor.next().is_none());
        Ok(())
    }
}
