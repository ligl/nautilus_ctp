//! Standard Bar and CtpBar history supplied by the host that owns the persisted data.

use std::num::NonZeroUsize;

use anyhow::{Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::data::{Bar, BarType};
use nautilus_model::instruments::FuturesContract;

use crate::{
    calendar::{ExchangeCalendar, TradingSession},
    market_data::CtpBar,
};

use super::bar_schedule::{BarDayPlan, MINUTE};
use super::bars::{BarPeriod, period};
use super::periods::CalendarWindow;

#[derive(Clone, Copy, Debug)]
pub struct BarHistoryQuery {
    pub bar_type: BarType,
    pub start: Option<UnixNanos>,
    pub end: UnixNanos,
    pub limit: Option<NonZeroUsize>,
    pub available_at: UnixNanos,
}

#[derive(Debug)]
pub struct BarHistoryResult<T = Bar> {
    pub bars: Vec<T>,
    /// Explains unverified coverage or a shortfall. The rows can still be used.
    pub incomplete: Option<String>,
}

pub trait BarHistorySource: Send + Sync + 'static {
    fn bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult>;
    fn ctp_bars(&self, query: BarHistoryQuery) -> Result<BarHistoryResult<CtpBar>>;
}

/// Planned start and end of each Bar window associated with a business day.
pub fn bar_windows_for_day(
    calendar: &ExchangeCalendar,
    instrument: &FuturesContract,
    kind: BarType,
    day: Date,
) -> Result<Vec<(UnixNanos, UnixNanos)>> {
    let product = instrument.underlying.to_ascii_uppercase();
    let phases = calendar.sessions(&product, day)?;
    let mut windows: Vec<_> = match period(kind, instrument.id)? {
        BarPeriod::Intraday(width) => BarDayPlan::new(phases)?
            .window_bounds(width)
            .map(|(start, end)| (start.into(), end.into()))
            .collect(),
        BarPeriod::Calendar(period) => {
            let window = CalendarWindow::new(period, day, calendar, &product, instrument)?;
            vec![(window.start().into(), window.end().into())]
        }
    };
    // The opening auction can contribute to the window beginning at
    // the following continuous open.
    for (start, _) in &mut windows {
        if let Some(phase) = phases.iter().find(|phase| {
            phase.phase == crate::calendar::TradingPhase::AuctionMatching && phase.end == *start
        }) {
            *start = phase.start;
        }
    }
    Ok(windows)
}

/// Returns the producer's planned window labels in the inclusive range.
/// A planned window does not establish that a Bar was observed or finalized.
pub fn bar_window_ends(
    calendar: &ExchangeCalendar,
    instrument: &FuturesContract,
    kind: BarType,
    start: UnixNanos,
    end: UnixNanos,
) -> Result<Vec<UnixNanos>> {
    ensure!(start <= end, "Invalid CTP history range");
    let product = instrument.underlying.to_ascii_uppercase();
    let period = period(kind, instrument.id)?;
    let mut windows = Vec::new();
    for day in calendar.trading_days_with_phases(&product, start, end)? {
        match period {
            BarPeriod::Intraday(width) => {
                let plan = BarDayPlan::new(calendar.sessions(&product, day)?)?;
                windows.extend(
                    plan.window_ends(width)
                        .map(UnixNanos::from)
                        .filter(|window| (start..=end).contains(window)),
                );
            }
            BarPeriod::Calendar(period) => {
                let window = CalendarWindow::new(period, day, calendar, &product, instrument)?;
                let close = UnixNanos::from(window.end());
                if (start..=end).contains(&close) && windows.last() != Some(&close) {
                    windows.push(close);
                }
            }
        }
    }
    Ok(windows)
}

/// Projects a source coordinate onto its intraday window label.
pub fn intraday_bar_end_at(
    kind: BarType,
    phases: &[TradingSession],
    timestamp: UnixNanos,
) -> Result<Option<UnixNanos>> {
    let BarPeriod::Intraday(width) = period(kind, kind.instrument_id())? else {
        return Ok(None);
    };
    let phase = phases
        .iter()
        .find(|phase| phase.contains(timestamp))
        .or_else(|| {
            phases
                .iter()
                .find(|phase| phase.is_continuous() && phase.end == timestamp)
        });
    let Some(phase) = phase else {
        return Ok(None);
    };
    let plan = BarDayPlan::new(phases)?;
    Ok(plan
        .session_for_phase(phase)
        .and_then(|(session, auction)| {
            let coordinate = if auction {
                session.start
            } else {
                timestamp.as_u64()
            };
            plan.window(session, coordinate, width)
                .map(|window| window.end.into())
        }))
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
