//! Immutable planned futures calendars compiled from local TOML facts.

mod compile;
mod format;
mod query;

use std::{collections::HashMap, path::Path};

use jiff::civil::Date;
use nautilus_core::UnixNanos;
use serde::Deserialize;

use crate::common::enums::CtpExchange;

const UNKNOWN: u32 = u32::MAX;
const CLOSED: u32 = UNKNOWN - 1;
const DAY_NS: i128 = 86_400_000_000_000;

/// Calendar initialization failed. The error carries the source path and invalid fact.
#[derive(Debug)]
pub struct CalendarLoadError(anyhow::Error);

impl std::fmt::Display for CalendarLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for CalendarLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

/// Calendar facts are absent for the requested product, date or search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarQueryError {
    UnknownProduct,
    OutOfCoverage,
    InvalidDateRange,
}

impl std::fmt::Display for CalendarQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownProduct => "unknown calendar product",
            Self::OutOfCoverage => "outside known calendar coverage",
            Self::InvalidDateRange => "calendar range starts after its end",
        })
    }
}

impl std::error::Error for CalendarQueryError {}

/// An exchange's planned phase, independent of actual market status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradingPhase {
    AuctionOrdering,
    AuctionMatching,
    Continuous,
    CancelOnly,
}

/// A complete planned phase in absolute time, with a half-open interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradingSession {
    pub trading_day: Date,
    pub start: UnixNanos,
    pub end: UnixNanos,
    pub phase: TradingPhase,
}

impl TradingSession {
    #[must_use]
    pub fn contains(&self, timestamp: UnixNanos) -> bool {
        self.start <= timestamp && timestamp < self.end
    }

    #[must_use]
    pub const fn is_continuous(&self) -> bool {
        matches!(self.phase, TradingPhase::Continuous)
    }
}

#[derive(Debug)]
pub struct TradingCalendar {
    exchanges: Box<[ExchangeCalendar]>,
}

impl TradingCalendar {
    pub fn load(root: &Path) -> Result<Self, CalendarLoadError> {
        compile::load(root).map_err(CalendarLoadError)
    }

    #[must_use]
    pub fn exchange(&self, exchange: CtpExchange) -> Option<&ExchangeCalendar> {
        self.exchanges
            .iter()
            .find(|entry| entry.exchange == exchange)
    }
}

#[derive(Debug)]
pub struct ExchangeCalendar {
    exchange: CtpExchange,
    timezone: String,
    civil_start: Date,
    civil_days: Box<[CivilDayEntry]>,
    time_index: TimeIndex,
    trading_days: Box<[Date]>,
    product_lookup: HashMap<String, usize>,
    products: Box<[ProductCalendar]>,
    sessions: Box<[TradingSession]>,
}

impl ExchangeCalendar {
    /// Whether this calendar defines the normalized product code.
    #[must_use]
    pub fn contains_product(&self, product: &str) -> bool {
        self.product_lookup.contains_key(product)
    }

    /// Timezone used to compile the exchange's civil-time schedule.
    #[must_use]
    pub fn timezone(&self) -> &str {
        &self.timezone
    }
}

#[derive(Debug, Clone, Copy)]
struct CivilDayEntry {
    day: u32,
    night: u32,
}

#[derive(Debug)]
enum TimeIndex {
    Fixed { first_midnight: i128 },
    Variable { midnights: Box<[i128]> },
}

#[derive(Debug)]
struct ProductCalendar {
    session_ranges: Box<[SessionRange]>,
}

#[derive(Debug, Clone, Copy)]
struct SessionRange {
    start: u32,
    end: u32,
}

impl SessionRange {
    const UNKNOWN: Self = Self {
        start: UNKNOWN,
        end: UNKNOWN,
    };
}
