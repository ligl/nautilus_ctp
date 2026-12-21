//! Local CTP recording and canonical Nautilus Catalog access.

mod publish;
mod snapshot;
mod writer;

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod aggregate;
#[cfg(any(feature = "ctp", feature = "openctp"))]
mod history;
#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod reconcile;
#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod record;
#[cfg(any(feature = "ctp", feature = "openctp"))]
mod tick_file;

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub use history::StoreHistory;
pub use snapshot::RecordedTick;
pub use writer::Recording;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarType, NautilusDataType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
};
use nautilus_persistence::backend::parquet::{
    catalog::ParquetDataCatalog, paths::parse_filename_timestamps,
};

const FILE_BATCH_SIZE: usize = 64;

fn validate_bar_type(kind: BarType) -> Result<()> {
    let spec = kind.spec();
    ensure!(
        kind.is_standard()
            && kind.is_externally_aggregated()
            && spec.price_type == PriceType::Last
            && matches!(
                (spec.aggregation, spec.step.get()),
                (BarAggregation::Minute, 1 | 5 | 15 | 30)
                    | (BarAggregation::Hour | BarAggregation::Day, 1)
            ),
        "CTP store requires an external LAST Bar with period 1m, 5m, 15m, 30m, 60m or 1d"
    );
    Ok(())
}

/// Reads the store's current data. A successful read does not establish coverage.
pub struct Store {
    root: PathBuf,
    state: PathBuf,
    catalog: ParquetDataCatalog,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let path = root.join("catalog");
        ensure!(path.is_dir(), "No store catalog at {}", path.display());
        let state = root.join("ctp-md-store");
        Ok(Self {
            root,
            state,
            catalog: ParquetDataCatalog::builder()
                .uri(path.to_str().context("Catalog path must be UTF-8")?)
                .build()?,
        })
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    fn future(
        &mut self,
        instrument: InstrumentId,
    ) -> Result<nautilus_model::instruments::FuturesContract> {
        use nautilus_model::instruments::InstrumentAny;

        self.catalog
            .query_instruments(Some(&[instrument.to_string()]))?
            .into_iter()
            .filter_map(|definition| match definition {
                InstrumentAny::FuturesContract(future) if future.id == instrument => Some(future),
                _ => None,
            })
            .max_by_key(|future| future.ts_init)
            .with_context(|| format!("Missing recorded CTP futures definition for {instrument}"))
    }

    /// Returns the committed bars with window ends in the inclusive range.
    /// `available_at` applies to the standard Bar's publication timestamp.
    pub fn bars(
        &mut self,
        bar_type: BarType,
        start: UnixNanos,
        end: UnixNanos,
        available_at: UnixNanos,
    ) -> Result<Vec<Bar>> {
        self.select_bars(bar_type, Some(start), end, available_at, None, None)
    }

    pub(crate) fn select_bars(
        &mut self,
        bar_type: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        available_at: UnixNanos,
        limit: Option<usize>,
        max_rows: Option<usize>,
    ) -> Result<Vec<Bar>> {
        ensure!(
            start.is_none_or(|start| start <= end),
            "Bar range starts after its end"
        );
        if start.is_some_and(|start| start > available_at) {
            return Ok(Vec::new());
        }
        let capacity = limit.or(max_rows).unwrap_or(usize::MAX);
        ensure!(
            max_rows.is_none_or(|max| capacity <= max),
            "CTP history limit exceeds store capacity"
        );
        let _reading = publish::read_lock(&self.state)?;
        let mut files = self.catalog.query_files(
            &NautilusDataType::Bar.into(),
            Some(vec![bar_type.to_string()]),
            start,
            Some(available_at),
        )?;
        // The largest ts_init in a file bounds its largest possible ts_event.
        let upper = |file: &str| parse_filename_timestamps(file).map_or(u64::MAX, |(_, end)| end);
        let recent = start.is_none();
        if recent {
            files.sort_unstable_by_key(|file| std::cmp::Reverse(upper(file)));
        }
        let filter = format!(
            "CAST(ts_event AS BIGINT) >= {} AND CAST(ts_event AS BIGINT) <= {}",
            start.unwrap_or_default().as_u64(),
            end.as_u64(),
        );
        let mut rows = BTreeMap::new();
        for group in files.chunks(FILE_BATCH_SIZE) {
            if recent
                && rows.len() == capacity
                && rows
                    .first_key_value()
                    .is_some_and(|(first, _): (&UnixNanos, &Bar)| first.as_u64() > upper(&group[0]))
            {
                break;
            }
            for bar in self
                .catalog
                .query::<Bar>()
                .files(group.to_vec())
                .optimize_file_loading(false)
                .maybe_start(start)
                .end(available_at)
                .where_clause(&filter)
                .execute()?
            {
                ensure!(
                    bar.bar_type == bar_type && bar.ts_event <= bar.ts_init,
                    "Invalid Bar for {bar_type} in CTP Catalog"
                );
                ensure!(
                    rows.insert(bar.ts_event, bar).is_none(),
                    "Duplicate CTP Bar window at {} for {bar_type}",
                    bar.ts_event
                );
                if rows.len() > capacity {
                    ensure!(
                        limit.is_some(),
                        "CTP history response exceeds {capacity} rows"
                    );
                    if recent {
                        rows.pop_first();
                    } else {
                        rows.pop_last();
                    }
                }
            }
        }
        Ok(rows.into_values().collect())
    }

    /// Reads an inclusive range of raw receipt times for one instrument.
    pub fn snapshots(
        &mut self,
        instrument: InstrumentId,
        start: UnixNanos,
        end: UnixNanos,
    ) -> Result<Vec<RecordedTick>> {
        ensure!(start <= end, "Snapshot range starts after its end");
        snapshot::register();
        let rows = self.catalog.query_custom_data_dynamic(
            snapshot::TYPE_NAME,
            Some(&[instrument.to_string()]),
            Some(start),
            Some(end),
            None,
            None,
            true,
        )?;
        let mut result = rows
            .iter()
            .map(snapshot::decode)
            .collect::<Result<Vec<_>>>()?;
        result.sort_unstable_by_key(|row| (row.tick.ts_init, row.run_id.as_bytes(), row.sequence));
        Ok(result)
    }
}
