use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use jiff::civil::{Date, Time};
use serde::{Deserialize, Deserializer, de::Error};
use toml::value::Datetime;

use super::TradingPhase;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnnualFile {
    pub schema_version: u32,
    pub exchange: String,
    #[serde(deserialize_with = "date")]
    pub coverage_start: Date,
    #[serde(deserialize_with = "date")]
    pub coverage_end: Date,
    pub days: Vec<TradingDay>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TradingDay {
    #[serde(deserialize_with = "date")]
    pub date: Date,
    #[serde(default, deserialize_with = "optional_date")]
    pub night: Option<Date>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScheduleFile {
    pub schema_version: u32,
    pub exchange: String,
    pub timezone: String,
    pub schedules: BTreeMap<String, ScheduleCategory>,
    pub assignments: Vec<ProductAssignment>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScheduleCategory {
    pub day: Vec<Phase>,
    #[serde(default)]
    pub day_without_night: Option<Vec<Phase>>,
    #[serde(default)]
    pub night: Vec<Phase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Phase {
    #[serde(deserialize_with = "time")]
    pub start: Time,
    #[serde(deserialize_with = "time")]
    pub end: Time,
    #[serde(default)]
    pub start_day_offset: u8,
    #[serde(default)]
    pub end_day_offset: u8,
    pub phase: TradingPhase,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProductAssignment {
    pub schedule: String,
    pub products: Vec<String>,
    #[serde(deserialize_with = "date")]
    pub valid_from: Date,
    #[serde(deserialize_with = "date")]
    pub valid_until: Date,
}

pub(super) fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let content = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&content).with_context(|| format!("parse {}", path.display()))
}

fn date<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Date, D::Error> {
    let raw = Datetime::deserialize(deserializer)?;
    let parsed = || -> Result<Date> {
        ensure!(
            raw.time.is_none() && raw.offset.is_none(),
            "expected a TOML local date"
        );
        let value = raw.date.context("expected a TOML local date")?;
        Ok(value.to_string().parse()?)
    };
    parsed().map_err(D::Error::custom)
}

fn optional_date<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Date>, D::Error> {
    date(deserializer).map(Some)
}

fn time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Time, D::Error> {
    let raw = Datetime::deserialize(deserializer)?;
    let parsed = || -> Result<Time> {
        ensure!(
            raw.date.is_none() && raw.offset.is_none(),
            "expected a TOML local time"
        );
        let value = raw.time.context("expected a TOML local time")?;
        // Jiff normalizes leap seconds. A schedule has no such normalization rule.
        ensure!(
            value.second.unwrap_or(0) < 60,
            "schedule seconds must be less than 60"
        );
        Ok(value.to_string().parse()?)
    };
    parsed().map_err(D::Error::custom)
}
