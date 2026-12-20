//! Local CTP recording and canonical Nautilus Catalog access.

mod snapshot;
mod writer;

#[cfg(any(feature = "ctp", feature = "openctp"))]
mod history;
#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod record;

#[cfg(any(feature = "ctp", feature = "openctp"))]
pub use history::StoreHistory;
pub use snapshot::RecordedTick;
pub use writer::Recording;

use std::path::Path;

use anyhow::{Context, Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarType},
    identifiers::InstrumentId,
};
use nautilus_persistence::backend::parquet::catalog::ParquetDataCatalog;

/// Reads the store's current data. A successful read does not establish coverage.
pub struct Store {
    catalog: ParquetDataCatalog,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join("catalog");
        ensure!(path.is_dir(), "No store catalog at {}", path.display());
        Ok(Self {
            catalog: ParquetDataCatalog::builder()
                .uri(path.to_str().context("Catalog path must be UTF-8")?)
                .build()?,
        })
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
        ensure!(start <= end, "Bar range starts after its end");
        if start > available_at {
            return Ok(Vec::new());
        }
        let filter = format!(
            "CAST(ts_event AS BIGINT) >= {} AND CAST(ts_event AS BIGINT) <= {}",
            start.as_u64(),
            end.as_u64()
        );
        let mut bars = self
            .catalog
            .query::<Bar>()
            .identifiers(vec![bar_type.to_string()])
            .start(start)
            .end(available_at)
            .where_clause(&filter)
            .execute()?;
        bars.sort_unstable_by_key(|bar| bar.ts_event);
        Ok(bars)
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
