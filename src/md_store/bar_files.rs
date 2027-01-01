//! The canonical Nautilus custom-data partition for CTP Bar history.

use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, ensure};
use arrow::record_batch::RecordBatch;
use nautilus_core::UnixNanos;
use nautilus_model::data::{Bar, BarType, CustomData, NautilusDataType};
use nautilus_persistence::{
    backend::parquet::catalog::ParquetDataCatalog, catalog::types::parquet_data_path_prefix,
};
use nautilus_serialization::arrow::EncodingError;
use parquet::arrow::{ProjectionMask, arrow_reader::ParquetRecordBatchReaderBuilder};

use super::Store;
use crate::market_data::CtpBar;

pub(super) const STANDARD_COLUMNS: &[&str] = &[
    "open", "high", "low", "close", "volume", "ts_event", "ts_init",
];

fn kind() -> NautilusDataType {
    NautilusDataType::Custom {
        type_name: "CtpBar".to_owned(),
    }
}

pub(super) fn partition(bar_type: BarType) -> PathBuf {
    Path::new("data")
        .join(parquet_data_path_prefix(&kind()).as_ref())
        .join(bar_type.to_string())
}

pub(super) fn files(
    store: &Store,
    bar_type: BarType,
    start: Option<UnixNanos>,
    end: Option<UnixNanos>,
) -> Result<Vec<String>> {
    store
        .catalog
        .query_files(&kind().into(), Some(vec![bar_type.to_string()]), start, end)
}

pub(super) fn read_standard(store: &Store, file: &str, kind: BarType) -> Result<Vec<Bar>> {
    let rows = read(
        store,
        file,
        Some(STANDARD_COLUMNS),
        CtpBar::decode_bar_batch,
    )?;
    ensure!(
        rows.iter().all(|bar| bar.bar_type == kind),
        "Unexpected series in CTP Bar partition {file}"
    );
    Ok(rows)
}

pub(super) fn read_extended(store: &Store, file: &str, kind: BarType) -> Result<Vec<CtpBar>> {
    let rows = read(store, file, None, CtpBar::decode_ctp_bar_batch)?;
    ensure!(
        rows.iter().all(|bar| bar.bar_type == kind),
        "Unexpected series in CTP Bar partition {file}"
    );
    Ok(rows)
}

fn read<T>(
    store: &Store,
    file: &str,
    columns: Option<&[&str]>,
    decode: impl Fn(&HashMap<String, String>, &RecordBatch) -> Result<Vec<T>, EncodingError>,
) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    visit_file(store, file, columns, None, decode, |batch| {
        rows.extend(batch);
        Ok(())
    })?;
    Ok(rows)
}

/// Decode each native Arrow batch once, retaining the physical projection
/// and schema checks used by the existing Store readers.
pub(super) fn visit_file<T>(
    store: &Store,
    file: &str,
    columns: Option<&[&str]>,
    batch_rows: Option<std::num::NonZeroUsize>,
    decode: impl Fn(&HashMap<String, String>, &RecordBatch) -> Result<Vec<T>, EncodingError>,
    mut visit: impl FnMut(Vec<T>) -> Result<()>,
) -> Result<()> {
    let mut builder = ParquetRecordBatchReaderBuilder::try_new(File::open(
        store.root.join("catalog").join(file),
    )?)?;
    let metadata = builder
        .schema()
        .metadata()
        .iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    if let Some(columns) = columns {
        let indices = columns
            .iter()
            .map(|name| builder.schema().index_of(name))
            .collect::<Result<Vec<_>, _>>()?;
        let mask = ProjectionMask::roots(builder.parquet_schema(), indices);
        builder = builder.with_projection(mask);
    }
    if let Some(batch_rows) = batch_rows {
        builder = builder.with_batch_size(batch_rows.get());
    }
    for batch in builder.build()? {
        visit(decode(&metadata, &batch?)?)?;
    }
    Ok(())
}

pub(super) fn write(
    catalog: &ParquetDataCatalog,
    rows: &[CtpBar],
    start: Option<UnixNanos>,
    end: Option<UnixNanos>,
) -> Result<PathBuf> {
    let Some(first) = rows.first() else {
        return Ok(PathBuf::new());
    };
    CtpBar::register_arrow()?;
    let data_type = CtpBar::data_type(first.bar_type);
    let data: Vec<_> = rows
        .iter()
        .map(|bar| CustomData::new(Arc::new(*bar), data_type.clone()))
        .collect();
    catalog.write_custom_data_batch(data, start, end, None)
}
