//! Shared exact-version admission for canonical Instrument writes.

use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use nautilus_model::instruments::{Instrument, InstrumentAny};
use nautilus_persistence::backend::parquet::catalog::ParquetDataCatalog;

/// The caller must hold the store's writer lock through this check and write.
/// All exact persisted and staged matches must agree before any write.
pub(super) fn write_versions(
    catalog: &ParquetDataCatalog,
    definitions: Vec<InstrumentAny>,
) -> Result<()> {
    let mut updates = BTreeMap::new();
    for definition in definitions {
        let id = definition.id();
        let at = definition.ts_init();
        let key = (id, at);
        let existing =
            catalog.query_instruments_filtered(Some(&[id.to_string()]), Some(at), Some(at))?;
        // The historical range query can return a preceding version; it
        // is not a duplicate of the requested initialization timestamp.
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
    catalog.write_instruments(updates.into_values().collect())?;
    Ok(())
}
