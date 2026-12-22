use std::{borrow::Borrow, collections::HashMap, sync::Arc};

use arrow::{
    array::{Array, UInt64Array},
    datatypes::{Field, Schema},
    error::ArrowError,
    record_batch::RecordBatch,
};
use nautilus_core::UnixNanos;
use nautilus_model::data::DataType;
use nautilus_persistence::backend::parquet::catalog::ParquetDataCatalog;
use nautilus_serialization::arrow::{
    ArrowSchemaProvider, DecodeDataFromRecordBatch, EncodeToRecordBatch, EncodingError,
    KEY_PRICE_PRECISION, KEY_SIZE_PRECISION, decode_required_decimal_price,
    decode_required_decimal_quantity, extract_decimal_column, fixed_decimal_data_type,
    price_decimal_array, quantity_decimal_array, record_batch_with_timestamps,
    record_batch_with_u64_timestamps, timestamp_data_type,
};

use super::{Bar, CtpBar, CustomData, Data};

const IDENTITY: &str = "ctp_bar_data_type";
const PRICES: [&str; 4] = ["open", "high", "low", "close"];

impl CtpBar {
    /// Registers the Rust codec for standalone Nautilus Catalog readers and writers.
    pub fn register_arrow() -> anyhow::Result<()> {
        Self::register_json()?;
        nautilus_serialization::ensure_custom_data_registered::<Self>();
        Ok(())
    }

    /// Reads one explicit Catalog partition and validates the stored envelope
    /// against its payload. Bounds use Nautilus Catalog's ts_init coordinate.
    pub fn query_catalog(
        catalog: &mut ParquetDataCatalog,
        bar_type: super::BarType,
        start: UnixNanos,
        end: UnixNanos,
    ) -> anyhow::Result<Vec<Self>> {
        anyhow::ensure!(start <= end, "CtpBar Catalog start exceeds end");
        Self::register_arrow()?;
        let kind = Self::data_type(bar_type);
        let identifiers = [bar_type.to_string()];
        catalog
            .query_custom_data_dynamic(
                "CtpBar",
                Some(&identifiers),
                Some(start),
                Some(end),
                None,
                None,
                false,
            )?
            .into_iter()
            .map(|row| {
                let Data::Custom(custom) = row else {
                    anyhow::bail!("Unexpected Catalog data family");
                };
                anyhow::ensure!(
                    Self::parse_data_type(&custom.data_type)? == bar_type,
                    "Catalog CtpBar envelope does not match requested partition"
                );
                let item = custom
                    .data
                    .as_any()
                    .downcast_ref::<Self>()
                    .ok_or_else(|| anyhow::anyhow!("Unexpected CtpBar Catalog payload"))?;
                anyhow::ensure!(
                    item.bar_type == bar_type,
                    "Catalog CtpBar payload identity mismatch"
                );
                anyhow::ensure!(
                    (start..=end).contains(&item.ts_init),
                    "Catalog CtpBar outside request"
                );
                anyhow::ensure!(
                    custom.data_type == kind,
                    "Noncanonical Catalog CtpBar identity"
                );
                Ok(item.clone())
            })
            .collect()
    }
}

impl ArrowSchemaProvider for CtpBar {
    fn get_schema(metadata: Option<HashMap<String, String>>) -> Schema {
        let fields = PRICES
            .into_iter()
            .chain(["volume", "open_interest"])
            .map(|name| Field::new(name, fixed_decimal_data_type(), false))
            .chain(
                ["ts_event", "ts_init"].map(|name| Field::new(name, timestamp_data_type(), false)),
            )
            .collect::<Vec<_>>();
        Schema::new_with_metadata(fields, metadata.unwrap_or_default())
    }
}

impl EncodeToRecordBatch for CtpBar {
    fn metadata(&self) -> HashMap<String, String> {
        HashMap::from([
            (
                IDENTITY.to_owned(),
                Self::data_type(self.bar_type)
                    .to_persistence_json()
                    .expect("canonical CtpBar identity is serializable"),
            ),
            (
                KEY_PRICE_PRECISION.to_owned(),
                self.open.precision.to_string(),
            ),
            (
                KEY_SIZE_PRECISION.to_owned(),
                self.volume.precision.to_string(),
            ),
        ])
    }

    fn encode_batch<T: Borrow<Self>>(
        metadata: &HashMap<String, String>,
        data: &[T],
    ) -> Result<RecordBatch, ArrowError> {
        let rows = || data.iter().map(Borrow::borrow);
        let (identity, price_precision, size_precision) = parse_metadata(metadata)
            .map_err(|error| ArrowError::InvalidArgumentError(error.to_string()))?;
        for bar in rows() {
            if bar.bar_type != identity
                || bar.open.precision != price_precision
                || bar.volume.precision != size_precision
            {
                return Err(ArrowError::InvalidArgumentError(
                    "Mixed CtpBar identity or precision in one batch".into(),
                ));
            }
            Self::checked_projection(bar.bar())
                .and_then(|checked| Self::new(checked, bar.open_interest))
                .map_err(|error| ArrowError::InvalidArgumentError(error.to_string()))?;
        }
        record_batch_with_timestamps(
            Arc::new(Self::get_schema(Some(metadata.clone()))),
            vec![
                Arc::new(price_decimal_array(
                    rows().map(|bar| bar.open.raw()),
                    "open",
                )?),
                Arc::new(price_decimal_array(
                    rows().map(|bar| bar.high.raw()),
                    "high",
                )?),
                Arc::new(price_decimal_array(rows().map(|bar| bar.low.raw()), "low")?),
                Arc::new(price_decimal_array(
                    rows().map(|bar| bar.close.raw()),
                    "close",
                )?),
                Arc::new(quantity_decimal_array(
                    rows().map(|bar| bar.volume.raw()),
                    "volume",
                )?),
                Arc::new(quantity_decimal_array(
                    rows().map(|bar| bar.open_interest.raw()),
                    "open_interest",
                )?),
                Arc::new(UInt64Array::from_iter_values(
                    rows().map(|bar| bar.ts_event.as_u64()),
                )),
                Arc::new(UInt64Array::from_iter_values(
                    rows().map(|bar| bar.ts_init.as_u64()),
                )),
            ],
        )
    }
}

fn parse_metadata(
    metadata: &HashMap<String, String>,
) -> Result<(super::BarType, u8, u8), EncodingError> {
    let kind = metadata
        .get(IDENTITY)
        .ok_or(EncodingError::MissingMetadata(IDENTITY))?;
    let kind = DataType::from_persistence_json(kind)
        .and_then(|kind| CtpBar::parse_data_type(&kind))
        .map_err(|error| EncodingError::ParseError(IDENTITY, error.to_string()))?;
    let precision = |key| {
        metadata
            .get(key)
            .ok_or(EncodingError::MissingMetadata(key))?
            .parse::<u8>()
            .map_err(|error| EncodingError::ParseError(key, error.to_string()))
    };
    Ok((
        kind,
        precision(KEY_PRICE_PRECISION)?,
        precision(KEY_SIZE_PRECISION)?,
    ))
}

impl CtpBar {
    /// Projects only the standard columns of a CtpBar record batch.
    pub(crate) fn decode_bar_batch(
        metadata: &HashMap<String, String>,
        batch: &RecordBatch,
    ) -> Result<Vec<Bar>, EncodingError> {
        let (bar_type, price_precision, size_precision) = parse_metadata(metadata)?;
        let schema = batch.schema();
        for field in Self::get_schema(None).fields() {
            if field.name() == "open_interest" {
                continue;
            }
            let index = schema.index_of(field.name())?;
            if schema.field(index) != field.as_ref() || batch.column(index).null_count() != 0 {
                return Err(EncodingError::ParseError(
                    "CtpBar schema",
                    field.name().to_owned(),
                ));
            }
        }
        let batch = record_batch_with_u64_timestamps(batch)?;
        let price = |field| extract_decimal_column(&batch, field);
        let open = price("open")?;
        let high = price("high")?;
        let low = price("low")?;
        let close = price("close")?;
        let volume = price("volume")?;
        let time = |field: &'static str| {
            batch
                .column_by_name(field)
                .and_then(|column| column.as_any().downcast_ref::<UInt64Array>())
                .ok_or_else(|| EncodingError::ParseError(field, "required timestamp".into()))
        };
        let event = time("ts_event")?;
        let init = time("ts_init")?;
        (0..batch.num_rows())
            .map(|row| {
                Self::checked_projection(Bar {
                    bar_type,
                    open: decode_required_decimal_price(open, price_precision, "open", row)?,
                    high: decode_required_decimal_price(high, price_precision, "high", row)?,
                    low: decode_required_decimal_price(low, price_precision, "low", row)?,
                    close: decode_required_decimal_price(close, price_precision, "close", row)?,
                    volume: decode_required_decimal_quantity(
                        volume,
                        size_precision,
                        "volume",
                        row,
                    )?,
                    ts_event: event.value(row).into(),
                    ts_init: init.value(row).into(),
                })
                .map_err(|error| EncodingError::ParseError("CtpBar", format!("row {row}: {error}")))
            })
            .collect()
    }

    pub(crate) fn decode_ctp_bar_batch(
        metadata: &HashMap<String, String>,
        batch: &RecordBatch,
    ) -> Result<Vec<Self>, EncodingError> {
        let interest = extract_decimal_column(batch, "open_interest")?;
        if interest.data_type() != &fixed_decimal_data_type()
            || batch
                .schema()
                .field_with_name("open_interest")?
                .is_nullable()
        {
            return Err(EncodingError::ParseError(
                "open_interest",
                "Expected required decimal column".into(),
            ));
        }
        Self::decode_bar_batch(metadata, batch)?
            .into_iter()
            .enumerate()
            .map(|(row, bar)| {
                let quantity = decode_required_decimal_quantity(interest, 0, "open_interest", row)?;
                Self::new(bar, quantity).map_err(|error| {
                    EncodingError::ParseError("CtpBar", format!("row {row}: {error}"))
                })
            })
            .collect()
    }
}

impl DecodeDataFromRecordBatch for CtpBar {
    fn decode_data_batch(
        metadata: &HashMap<String, String>,
        batch: RecordBatch,
    ) -> Result<Vec<Data>, EncodingError> {
        Ok(Self::decode_ctp_bar_batch(metadata, &batch)?
            .into_iter()
            .map(|bar| {
                let kind = Self::data_type(bar.bar_type);
                Data::Custom(CustomData::new(Arc::new(bar), kind))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::Decimal128Array;

    #[test]
    fn catalog_decimals_decode_only_if_exact_at_active_model_precision() {
        use arrow::datatypes::DataType as ArrowType;
        use nautilus_model::types::fixed::FIXED_PRECISION;
        use rust_decimal::Decimal;

        // The local opt-in must enable the locked Nautilus model feature.
        // The converse is not required: a host may unify the model feature.
        #[cfg(feature = "high-precision")]
        assert_eq!(FIXED_PRECISION, 16);

        CtpBar::register_arrow().unwrap();
        let sample = super::super::tests::sample("1-MINUTE", 37);
        let seed = CtpBar::encode_batch(&sample.metadata(), &[&sample]).unwrap();
        let schema = seed.schema();
        for name in PRICES.into_iter().chain(["volume", "open_interest"]) {
            let field = schema.field_with_name(name).unwrap();
            assert_eq!(field.data_type(), &ArrowType::Decimal128(38, 16));
            assert!(!field.is_nullable());
        }

        // Both fixtures are authored at the on-disk scale, not via a Price
        // constructor which might reject or round before exercising the reader.
        let hundred = 100_i128 * 10_i128.pow(16);
        for (precision, stored) in [(9_u8, hundred + 10_000_000), (16, hundred + 1)] {
            let mut metadata = sample.metadata();
            metadata.insert(KEY_PRICE_PRECISION.to_owned(), precision.to_string());
            let prices = Arc::new(
                Decimal128Array::from(vec![stored])
                    .with_precision_and_scale(38, 16)
                    .unwrap(),
            );
            let mut columns = seed.columns().to_vec();
            for field in PRICES {
                columns[schema.index_of(field).unwrap()] = prices.clone();
            }
            let batch = RecordBatch::try_new(
                Arc::new(CtpBar::get_schema(Some(metadata.clone()))),
                columns,
            )
            .unwrap();
            let result = CtpBar::decode_ctp_bar_batch(&metadata, &batch);
            if precision > FIXED_PRECISION {
                assert!(
                    result.is_err(),
                    "an unrepresentable catalog price must not round"
                );
                continue;
            }

            let bars = result.unwrap();
            let [bar] = bars.as_slice() else {
                panic!("expected one CtpBar")
            };
            for price in [bar.open, bar.high, bar.low, bar.close] {
                assert_eq!(price.precision, precision);
                assert_eq!(
                    price.as_decimal(),
                    Decimal::from_i128_with_scale(stored, 16)
                );
            }
            assert_eq!(bar.open_interest, sample.open_interest);
            assert_eq!(
                CtpBar::encode_batch(&bar.metadata(), &[bar]).unwrap(),
                batch
            );
        }
    }

    #[test]
    fn arrow_and_catalog_preserve_canonical_partitions() {
        CtpBar::register_arrow().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut catalog = ParquetDataCatalog::new(dir.path(), None, None, None, None);
        let minute = super::super::tests::sample("1-MINUTE", 0);
        let day = super::super::tests::sample("1-DAY", 500);
        let mut paths = Vec::new();
        for bar in [&minute, &day] {
            let metadata = bar.metadata();
            let batch = CtpBar::encode_batch(&metadata, &[bar]).unwrap();
            let output = CtpBar::decode_data_batch(&metadata, batch.clone()).unwrap();
            let [Data::Custom(actual)] = output.as_slice() else {
                panic!("expected CtpBar");
            };
            assert_eq!(actual.data.as_any().downcast_ref(), Some(bar));
            assert_eq!(actual.data_type, CtpBar::data_type(bar.bar_type));
            paths.push(
                catalog
                    .write_custom_data_batch([actual.clone()], None, None, None)
                    .unwrap(),
            );
            let identifier = bar.bar_type.to_string();
            let stored = catalog
                .query_custom_data_dynamic(
                    "CtpBar",
                    Some(&[identifier]),
                    None,
                    None,
                    None,
                    None,
                    false,
                )
                .unwrap();
            assert_eq!(stored, output);
            assert_eq!(
                CtpBar::query_catalog(&mut catalog, bar.bar_type, bar.ts_init, bar.ts_init)
                    .unwrap(),
                [bar.clone()]
            );
            let mut fields = batch.schema().fields().to_vec();
            let index = batch.schema().index_of("open_interest").unwrap();
            fields[index] = Arc::new(fields[index].as_ref().clone().with_nullable(true));
            let legacy =
                RecordBatch::try_new(Arc::new(Schema::new(fields)), batch.columns().to_vec())
                    .unwrap();
            assert!(CtpBar::decode_data_batch(&metadata, legacy.clone()).is_err());
            let nullable_schema = legacy.schema();
            let missing_interest = Decimal128Array::new_null(1)
                .with_precision_and_scale(
                    nautilus_serialization::arrow::FIXED_DECIMAL_PRECISION,
                    nautilus_serialization::arrow::FIXED_DECIMAL_SCALE,
                )
                .unwrap();
            let mut columns = batch.columns().to_vec();
            columns[index] = Arc::new(missing_interest);
            assert!(RecordBatch::try_new(batch.schema(), columns.clone()).is_err());
            let actual_null = RecordBatch::try_new(nullable_schema, columns).unwrap();
            assert!(CtpBar::decode_data_batch(&metadata, actual_null).is_err());
            let missing = batch.project(&[0, 1, 2, 3, 4, 6, 7]).unwrap();
            assert!(CtpBar::decode_data_batch(&metadata, missing).is_err());

            use nautilus_serialization::arrow::{FIXED_DECIMAL_PRECISION, FIXED_DECIMAL_SCALE};
            for bad in [-10_i128.pow(FIXED_DECIMAL_SCALE as u32), 1, i128::MAX] {
                let invalid = Decimal128Array::from(vec![bad])
                    .with_precision_and_scale(FIXED_DECIMAL_PRECISION, FIXED_DECIMAL_SCALE)
                    .unwrap();
                let mut columns = batch.columns().to_vec();
                columns[index] = Arc::new(invalid);
                let invalid = RecordBatch::try_new(batch.schema(), columns).unwrap();
                assert!(CtpBar::decode_data_batch(&metadata, invalid).is_err());
            }
        }
        assert_ne!(paths[0].parent(), paths[1].parent());
        assert!(CtpBar::encode_batch(&minute.metadata(), &[minute.clone(), day]).is_err());
    }
}
