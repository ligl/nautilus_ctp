#[cfg(feature = "arrow")]
mod arrow;

use std::{any::Any, sync::Arc};

use anyhow::{Context, Result, ensure};
use nautilus_core::{Params, UnixNanos};
use nautilus_model::{
    data::{Bar, BarType, CustomData, Data, DataType, HasTsInit, custom::CustomDataTrait},
    types::{
        Price, Quantity,
        fixed::FIXED_SCALAR,
        price::{PRICE_RAW_MAX, PRICE_RAW_MIN},
        quantity::{QUANTITY_RAW_MAX, QuantityRaw},
    },
};
use serde::{Deserialize, Deserializer, Serialize};

/// A finalized CTP OHLCV window with its last admitted market open interest.
#[derive(Clone, Debug, Serialize)]
pub struct CtpBar {
    pub bar_type: BarType,
    pub open: Price,
    pub high: Price,
    pub low: Price,
    pub close: Price,
    pub volume: Quantity,
    pub open_interest: Quantity,
    pub ts_event: UnixNanos,
    pub ts_init: UnixNanos,
}

impl CtpBar {
    /// Extends a checked Nautilus bar with an exact, whole-contract quantity.
    pub fn new(bar: Bar, open_interest: Quantity) -> Result<Self> {
        ensure!(
            open_interest.precision == 0
                && open_interest.raw() <= QUANTITY_RAW_MAX
                && open_interest.raw() % FIXED_SCALAR as QuantityRaw == 0,
            "CtpBar open interest must be a representable whole-contract quantity"
        );
        Ok(Self {
            bar_type: bar.bar_type,
            open: bar.open,
            high: bar.high,
            low: bar.low,
            close: bar.close,
            volume: bar.volume,
            open_interest,
            ts_event: bar.ts_event,
            ts_init: bar.ts_init,
        })
    }

    /// Extends a parent Bar already aggregated by its caller. The caller
    /// supplies the final standard child according to its coverage policy.
    /// A sparse tail can end after that child's timestamp.
    pub fn from_last_child(
        parent: Bar,
        last_child: &Bar,
        extension: Option<&Self>,
    ) -> Result<Option<Self>> {
        ensure!(
            parent.bar_type.instrument_id() == last_child.bar_type.instrument_id()
                && last_child.ts_event <= parent.ts_event
                && last_child.ts_init <= parent.ts_init,
            "Final child does not belong to the CtpBar parent instrument or time range"
        );
        extension
            .map(|child| {
                ensure!(
                    same_bar(last_child, &child.bar()),
                    "CtpBar does not match the final standard child"
                );
                Self::new(parent, child.open_interest)
            })
            .transpose()
    }

    #[must_use]
    pub fn bar(&self) -> Bar {
        Bar {
            bar_type: self.bar_type,
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
            ts_event: self.ts_event,
            ts_init: self.ts_init,
        }
    }

    /// Subscription and storage identity for one complete Nautilus BarType.
    #[must_use]
    pub fn data_type(bar_type: BarType) -> DataType {
        let identifier = bar_type.to_string();
        // Core clones the identity when publishing and retaining CustomData.
        // Share its immutable parameters across those clones.
        let metadata = Params::from_shared(
            [
                ("bar_type".to_owned(), Arc::new(identifier.clone().into())),
                (
                    "instrument_id".to_owned(),
                    Arc::new(bar_type.instrument_id().to_string().into()),
                ),
            ]
            .into_iter()
            .collect(),
        );
        DataType::new(Self::type_name_static(), Some(metadata), Some(identifier))
    }

    /// Checks the complete identity. Clients additionally apply their
    /// configured instrument, supported period and calendar admission.
    pub fn parse_data_type(data_type: &DataType) -> Result<BarType> {
        ensure!(
            data_type.type_name() == Self::type_name_static(),
            "Expected CtpBar data type"
        );
        let metadata = data_type.metadata().context("Missing CtpBar metadata")?;
        let bar_type: BarType = metadata
            .get_str("bar_type")
            .context("Missing CtpBar bar_type metadata")?
            .parse()?;
        let canonical = Self::data_type(bar_type);
        ensure!(
            data_type == &canonical
                && data_type.identifier() == canonical.identifier()
                && metadata.len() == 2
                && metadata.get_str("instrument_id")
                    == Some(bar_type.instrument_id().to_string().as_str()),
            "CtpBar identity must match the canonical BarType, instrument and identifier"
        );
        Ok(bar_type)
    }

    /// Registers the JSON codec for SDK-free readers and writers.
    pub fn register_json() -> Result<()> {
        nautilus_model::data::custom::ensure_custom_data_json_registered::<Self>()
    }

    /// Produces both events for one historical window in matching order.
    /// Supply only one pair per logical window to the backtest iterator.
    pub fn into_backtest_data(self) -> [Data; 2] {
        let bar = self.bar();
        let data_type = Self::data_type(self.bar_type);
        [
            Data::Bar(bar),
            Data::Custom(CustomData::new(Arc::new(self), data_type)),
        ]
    }

    pub(super) fn checked_projection(bar: Bar) -> Result<Bar> {
        ensure!(
            [bar.open, bar.high, bar.low, bar.close]
                .into_iter()
                .all(|price| price.precision == bar.open.precision
                    && (PRICE_RAW_MIN..=PRICE_RAW_MAX).contains(&price.raw())),
            "CtpBar prices must be valid and share one precision"
        );
        ensure!(
            bar.volume.raw() <= QUANTITY_RAW_MAX,
            "Invalid CtpBar volume"
        );
        ensure!(
            bar.ts_event <= bar.ts_init,
            "CtpBar closes after its initialization time"
        );
        Bar::new_checked(
            bar.bar_type,
            bar.open,
            bar.high,
            bar.low,
            bar.close,
            bar.volume,
            bar.ts_event,
            bar.ts_init,
        )
    }
}

#[derive(Deserialize)]
struct BarFields {
    bar_type: BarType,
    open: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: Quantity,
    ts_event: UnixNanos,
    ts_init: UnixNanos,
}

impl BarFields {
    fn validate(self) -> Result<Bar> {
        CtpBar::checked_projection(Bar {
            bar_type: self.bar_type,
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
            ts_event: self.ts_event,
            ts_init: self.ts_init,
        })
    }
}

pub(super) fn deserialize_bar<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Bar, D::Error> {
    BarFields::deserialize(deserializer)?
        .validate()
        .map_err(serde::de::Error::custom)
}

impl<'de> Deserialize<'de> for CtpBar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            #[serde(flatten)]
            bar: BarFields,
            open_interest: Quantity,
        }
        let row = Fields::deserialize(deserializer)?;
        row.bar
            .validate()
            .and_then(|bar| Self::new(bar, row.open_interest))
            .map_err(serde::de::Error::custom)
    }
}

impl PartialEq for CtpBar {
    fn eq(&self, other: &Self) -> bool {
        same_bar(&self.bar(), &other.bar())
            && self.open_interest == other.open_interest
            && self.open_interest.precision == other.open_interest.precision
    }
}

pub(super) fn same_bar(left: &Bar, right: &Bar) -> bool {
    left == right
        && left.volume.precision == right.volume.precision
        && [left.open, left.high, left.low, left.close]
            .into_iter()
            .zip([right.open, right.high, right.low, right.close])
            .all(|(left, right)| left.precision == right.precision)
}

impl HasTsInit for CtpBar {
    fn ts_init(&self) -> UnixNanos {
        self.ts_init
    }
}

impl CustomDataTrait for CtpBar {
    fn type_name_static() -> &'static str {
        "CtpBar"
    }
    fn type_name(&self) -> &'static str {
        Self::type_name_static()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn ts_event(&self) -> UnixNanos {
        self.ts_event
    }
    fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
    fn from_json(value: serde_json::Value) -> Result<Arc<dyn CustomDataTrait>> {
        Ok(Arc::new(serde_json::from_str::<Self>(
            &serde_json::to_string(&value)?,
        )?))
    }
    fn clone_arc(&self) -> Arc<dyn CustomDataTrait> {
        Arc::new(self.clone())
    }
    fn eq_arc(&self, other: &dyn CustomDataTrait) -> bool {
        other.as_any().downcast_ref::<Self>() == Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn sample(period: &str, open_interest: u32) -> CtpBar {
        let kind = format!("rb2701-XSGE.CTP-{period}-LAST-EXTERNAL")
            .parse()
            .unwrap();
        CtpBar::new(
            Bar::new(
                kind,
                Price::from("3000.0"),
                Price::from("3100.0"),
                Price::from("2999.0"),
                Price::from("3050.0"),
                Quantity::from(10),
                1_796_000_000_123_456_789_u64.into(),
                1_796_000_002_123_456_789_u64.into(),
            ),
            Quantity::from(open_interest),
        )
        .unwrap()
    }

    #[test]
    fn json_envelope_retains_precise_bar_and_canonical_identity() {
        CtpBar::register_json().unwrap();
        for value in [0, 100] {
            let expected = sample("1-MINUTE", value);
            let [Data::Bar(bar), Data::Custom(custom)] = expected.clone().into_backtest_data()
            else {
                panic!("expected ordered Bar and CtpBar");
            };
            let bytes = serde_json::to_vec(&custom).unwrap();
            let custom = CustomData::from_json_bytes(&bytes).unwrap();
            let decoded = custom.data.as_any().downcast_ref::<CtpBar>().unwrap();
            assert_eq!(decoded, &expected);
            assert_eq!(decoded.bar(), bar);
            assert_eq!(decoded.open.precision, 1);
            assert_eq!(custom.data_type, CtpBar::data_type(expected.bar_type));
            assert_eq!(
                CtpBar::parse_data_type(&custom.data_type).unwrap(),
                expected.bar_type
            );
        }
        let other = sample("1-DAY", 1);
        let kind = CtpBar::data_type(other.bar_type);
        assert!(
            CtpBar::parse_data_type(&DataType::new("CtpBar", kind.metadata().cloned(), None))
                .is_err()
        );
    }

    #[test]
    fn derived_parent_uses_only_the_last_standard_child() {
        let mut last = sample("1-MINUTE", 50);
        let earlier = sample("1-MINUTE", 100);
        last.ts_event = UnixNanos::from(last.ts_event.as_u64() + 60_000_000_000);
        last.ts_init = UnixNanos::from(last.ts_init.as_u64() + 60_000_000_000);
        let mut parent = sample("5-MINUTE", 1).bar();
        parent.ts_event = last.ts_event;
        parent.ts_init = last.ts_init;
        assert_eq!(
            CtpBar::from_last_child(parent, &last.bar(), Some(&last))
                .unwrap()
                .unwrap()
                .open_interest,
            last.open_interest
        );
        assert!(
            CtpBar::from_last_child(parent, &last.bar(), None)
                .unwrap()
                .is_none()
        );
        assert!(CtpBar::from_last_child(parent, &last.bar(), Some(&earlier)).is_err());
    }

    #[test]
    fn json_rejects_missing_null_fractional_and_malformed_values() {
        let expected = sample("1-MINUTE", 12);
        let value = serde_json::to_value(expected).unwrap();
        for invalid in [
            serde_json::Value::Null,
            "-1".into(),
            "0.1".into(),
            "1.0".into(),
            "184467440737095516160".into(),
            "NaN".into(),
        ] {
            let mut payload = value.clone();
            payload["open_interest"] = invalid;
            assert!(CtpBar::from_json(payload).is_err());
        }
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove("open_interest");
        assert!(CtpBar::from_json(missing).is_err());
        let mut mixed_precision = value;
        mixed_precision["close"] = "3050.00".into();
        assert!(CtpBar::from_json(mixed_precision).is_err());
    }
}
