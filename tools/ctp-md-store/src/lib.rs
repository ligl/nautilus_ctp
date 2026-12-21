//! Local CTP recording and canonical Nautilus Catalog access.

mod publish;
mod snapshot;
mod writer;

#[cfg(any(feature = "ctp", feature = "openctp"))]
mod history;
#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod reconcile;
#[cfg(any(feature = "ctp", feature = "openctp"))]
pub mod record;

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
    data::{Bar, BarType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
};
use nautilus_persistence::backend::parquet::catalog::ParquetDataCatalog;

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
    catalog: ParquetDataCatalog,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let path = root.join("catalog");
        ensure!(path.is_dir(), "No store catalog at {}", path.display());
        Ok(Self {
            root,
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
        ensure!(start <= end, "Bar range starts after its end");
        if start > available_at {
            return Ok(Vec::new());
        }
        let filter = format!(
            "CAST(ts_event AS BIGINT) >= {} AND CAST(ts_event AS BIGINT) <= {}",
            start.as_u64(),
            end.as_u64()
        );
        let _reading = publish::read_lock(&self.root)?;
        let overlay = publish::overlay(&self.root, bar_type, Some(start), end, available_at)?;
        let bars = self
            .catalog
            .query::<Bar>()
            .identifiers(vec![bar_type.to_string()])
            .start(start)
            .end(available_at)
            .where_clause(&filter)
            .execute()?;
        let mut visible = BTreeMap::new();
        for bar in bars {
            if let Some(bar) = overlay.row(bar) {
                ensure!(
                    visible.insert(bar.ts_event, bar).is_none(),
                    "Duplicate CTP Bar window at {} for {bar_type}",
                    bar.ts_event
                );
            }
        }
        for bar in overlay.restored() {
            visible.insert(bar.ts_event, bar);
        }
        Ok(visible.into_values().collect())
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
