use std::{any::Any, borrow::Borrow, collections::HashMap, sync::Arc};

use anyhow::{Context, Result};
use arrow::{
    array::{LargeStringArray, StringArray, StringViewArray, UInt64Array},
    datatypes::{DataType as ArrowType, Field, Schema},
    error::ArrowError,
    record_batch::RecordBatch,
};
use nautilus_core::{UUID4, UnixNanos};
use nautilus_ctp::market_data::CtpTick;
use nautilus_model::data::{CustomData, CustomDataTrait, Data, DataType, HasTsInit};
use nautilus_serialization::{
    arrow::{
        ArrowSchemaProvider, DecodeDataFromRecordBatch, EncodeToRecordBatch, EncodingError,
        record_batch_with_timestamps, record_batch_with_u64_timestamps, timestamp_data_type,
    },
    ensure_custom_data_registered,
};
use serde::{Deserialize, Serialize};

pub(crate) const TYPE_NAME: &str = "CtpRecordedTick";

/// An original snapshot with an arrival sequence scoped to one recorder run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedTick {
    pub run_id: UUID4,
    pub sequence: u64,
    /// Venue trading day, formatted YYYYMMDD. Uses the calendar at an observed
    /// exchange timestamp when available, otherwise retains the venue label.
    pub trading_day: String,
    /// Start of the planned calendar phase containing the exchange timestamp.
    pub phase_start: Option<UnixNanos>,
    pub tick: CtpTick,
}

pub(crate) fn register() {
    ensure_custom_data_registered::<RecordedTick>();
}

pub(crate) fn decode(row: &Data) -> Result<RecordedTick> {
    if let Data::Custom(custom) = row {
        return custom
            .data
            .as_any()
            .downcast_ref::<RecordedTick>()
            .cloned()
            .context("Unexpected snapshot payload");
    }
    anyhow::bail!("Unexpected Catalog data type for CTP snapshots");
}

impl RecordedTick {
    pub(crate) fn into_data(self) -> Data {
        let kind = DataType::new(TYPE_NAME, None, Some(self.tick.instrument_id.to_string()));
        Data::Custom(CustomData::new(Arc::new(self), kind))
    }
}

impl HasTsInit for RecordedTick {
    fn ts_init(&self) -> UnixNanos {
        self.tick.ts_init
    }
}

impl CustomDataTrait for RecordedTick {
    fn type_name_static() -> &'static str {
        TYPE_NAME
    }

    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn ts_event(&self) -> UnixNanos {
        self.tick.ts_event()
    }

    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    fn from_json(value: serde_json::Value) -> Result<Arc<dyn CustomDataTrait>> {
        Ok(Arc::new(serde_json::from_value::<Self>(value)?))
    }

    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }

    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

impl ArrowSchemaProvider for RecordedTick {
    fn get_schema(metadata: Option<HashMap<String, String>>) -> Schema {
        Schema::new_with_metadata(
            vec![
                Field::new("payload", ArrowType::Utf8, false),
                Field::new("ts_event", timestamp_data_type(), false),
                Field::new("ts_init", timestamp_data_type(), false),
            ],
            metadata.unwrap_or_default(),
        )
    }
}

impl EncodeToRecordBatch for RecordedTick {
    fn metadata(&self) -> HashMap<String, String> {
        HashMap::new()
    }

    fn encode_batch<T: Borrow<Self>>(
        metadata: &HashMap<String, String>,
        data: &[T],
    ) -> Result<RecordBatch, ArrowError> {
        let payload = data
            .iter()
            .map(|row| row.borrow().to_json())
            .collect::<Result<Vec<_>>>()
            .map_err(|error| ArrowError::InvalidArgumentError(error.to_string()))?;
        record_batch_with_timestamps(
            Arc::new(Self::get_schema(Some(metadata.clone()))),
            vec![
                Arc::new(StringArray::from(payload)),
                Arc::new(UInt64Array::from_iter_values(
                    data.iter().map(|row| row.borrow().ts_event().as_u64()),
                )),
                Arc::new(UInt64Array::from_iter_values(
                    data.iter().map(|row| row.borrow().ts_init().as_u64()),
                )),
            ],
        )
    }
}

impl DecodeDataFromRecordBatch for RecordedTick {
    fn decode_data_batch(
        _metadata: &HashMap<String, String>,
        batch: RecordBatch,
    ) -> Result<Vec<Data>, EncodingError> {
        let batch = record_batch_with_u64_timestamps(&batch)?;
        let invalid = |message: &str| EncodingError::ParseError("CTP snapshot", message.to_owned());
        let column = |name: &str| batch.column_by_name(name).ok_or_else(|| invalid(name));
        let payload = column("payload")?.as_any();
        let event = column("ts_event")?
            .as_any()
            .downcast_ref::<UInt64Array>()
            .ok_or_else(|| invalid("Invalid event timestamp array"))?;
        let init = column("ts_init")?
            .as_any()
            .downcast_ref::<UInt64Array>()
            .ok_or_else(|| invalid("Invalid receipt timestamp array"))?;
        (0..batch.num_rows())
            .map(|index| {
                // DataFusion may return a string view even for an Utf8 field.
                let value = if let Some(values) = payload.downcast_ref::<StringArray>() {
                    values.value(index)
                } else if let Some(values) = payload.downcast_ref::<StringViewArray>() {
                    values.value(index)
                } else if let Some(values) = payload.downcast_ref::<LargeStringArray>() {
                    values.value(index)
                } else {
                    return Err(invalid("Invalid snapshot payload array"));
                };
                let row: Self =
                    serde_json::from_str(value).map_err(|error| invalid(&error.to_string()))?;
                if row.ts_event().as_u64() != event.value(index)
                    || row.ts_init().as_u64() != init.value(index)
                {
                    return Err(invalid("Payload timestamps differ from Catalog timestamps"));
                }
                Ok(row.into_data())
            })
            .collect()
    }
}
