//! Local CTP recording and canonical Nautilus Catalog access.

mod bar_files;
mod instrument_versions;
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
    data::{Bar, BarType, HasTsInit},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
};
use nautilus_persistence::backend::parquet::{
    catalog::ParquetDataCatalog, paths::parse_filename_timestamps,
};

use crate::market_data::CtpBar;

#[cfg(any(feature = "ctp", feature = "openctp"))]
fn default_root() -> PathBuf {
    std::env::var_os("NAUTILUS_PATH")
        .filter(|path| !path.is_empty())
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub(crate) fn default_history(
    calendar: std::sync::Arc<crate::calendar::TradingCalendar>,
) -> StoreHistory {
    StoreHistory::new(default_root(), calendar)
}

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
        self.select(
            bar_type,
            start,
            end,
            available_at,
            limit,
            max_rows,
            bar_files::read_standard,
            |bar| bar.ts_event,
        )
    }

    /// Reads the full CTP Bar, including open interest.
    pub fn ctp_bars(
        &mut self,
        kind: BarType,
        start: UnixNanos,
        end: UnixNanos,
        available_at: UnixNanos,
    ) -> Result<Vec<CtpBar>> {
        self.select_ctp_bars(kind, Some(start), end, available_at, None, None)
    }

    pub(crate) fn select_ctp_bars(
        &mut self,
        kind: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        available_at: UnixNanos,
        limit: Option<usize>,
        max_rows: Option<usize>,
    ) -> Result<Vec<CtpBar>> {
        self.select(
            kind,
            start,
            end,
            available_at,
            limit,
            max_rows,
            bar_files::read_extended,
            |bar| bar.ts_event,
        )
    }

    #[expect(clippy::too_many_arguments)]
    fn select<T: HasTsInit>(
        &mut self,
        bar_type: BarType,
        start: Option<UnixNanos>,
        end: UnixNanos,
        available_at: UnixNanos,
        limit: Option<usize>,
        max_rows: Option<usize>,
        read: impl Fn(&Self, &str, BarType) -> Result<Vec<T>>,
        event: impl Fn(&T) -> UnixNanos,
    ) -> Result<Vec<T>> {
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
        let mut files = bar_files::files(self, bar_type, start, Some(available_at))?;
        // The largest ts_init in a file bounds its largest possible ts_event.
        let upper = |file: &str| parse_filename_timestamps(file).map_or(u64::MAX, |(_, end)| end);
        let recent = start.is_none();
        if recent {
            files.sort_unstable_by_key(|file| std::cmp::Reverse(upper(file)));
        }
        let start = start.unwrap_or_default();
        let mut rows = BTreeMap::<UnixNanos, T>::new();
        for group in files.chunks(FILE_BATCH_SIZE) {
            if recent
                && rows.len() == capacity
                && rows
                    .first_key_value()
                    .is_some_and(|(first, _)| first.as_u64() > upper(&group[0]))
            {
                break;
            }
            for file in group {
                for bar in read(self, file, bar_type)? {
                    let at = event(&bar);
                    if !(start..=end).contains(&at) || bar.ts_init() > available_at {
                        continue;
                    }
                    ensure!(
                        rows.insert(at, bar).is_none(),
                        "Duplicate CTP Bar window at {at} for {bar_type}"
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
