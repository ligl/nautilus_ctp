//! Standard Bar history supplied by the host that owns the persisted data.

use std::num::NonZeroUsize;

use anyhow::{Result, ensure};
use nautilus_core::UnixNanos;
use nautilus_model::data::{Bar, BarType};

use crate::calendar::ExchangeCalendar;

use super::bar_schedule::{BarDayPlan, MINUTE};

#[derive(Clone, Copy, Debug)]
pub struct BarHistoryQuery {
    pub bar_type: BarType,
    pub start: Option<UnixNanos>,
    pub end: UnixNanos,
    pub limit: Option<NonZeroUsize>,
    pub available_at: UnixNanos,
}

#[derive(Debug)]
pub struct BarHistoryResult {
    pub bars: Vec<Bar>,
    /// Explains unverified coverage or a shortfall. The rows can still be used.
    pub incomplete: Option<String>,
}

pub trait BarHistorySource: Send + Sync + 'static {
    fn bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult>;
}

/// Finds the first planned minute end without a visible Bar. Market recesses
/// and shortened final windows follow the same plan as the live producer.
pub fn first_missing_minute(
    calendar: &ExchangeCalendar,
    product: &str,
    start: UnixNanos,
    end: UnixNanos,
    bars: &[Bar],
) -> Result<Option<UnixNanos>> {
    ensure!(start <= end, "Invalid CTP history range");
    let mut rows = bars.iter().peekable();
    for day in calendar.trading_days_with_phases(product, start, end)? {
        let plan = BarDayPlan::new(calendar.sessions(product, day)?)?;
        for window in plan.window_ends(MINUTE).map(UnixNanos::from) {
            if window < start {
                continue;
            }
            if window > end {
                break;
            }
            while rows.peek().is_some_and(|bar| bar.ts_event < window) {
                rows.next();
            }
            if !rows.peek().is_some_and(|bar| bar.ts_event == window) {
                return Ok(Some(window));
            }
        }
    }
    Ok(None)
}
