//! Standard Bar and CtpBar history supplied by the host that owns the persisted data.

mod contract;

pub use contract::{same_market_contract, select_visible_contract};

use std::num::NonZeroUsize;

use anyhow::{Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::data::{Bar, BarType};
use nautilus_model::instruments::FuturesContract;

use crate::{calendar::ExchangeCalendar, market_data::CtpBar};

use crate::bar_plan::{
    bar_period::{BarPeriod, boundary_policy, period},
    bar_schedule::{BarBoundaryPolicy, BarDayPlan, MINUTE},
    periods::CalendarWindow,
};
use crate::calendar::TradingSession;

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
        BarPeriod::Intraday(width) => BarDayPlan::with_boundary_policy(
            phases,
            boundary_policy(instrument.id)?,
        )?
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
                let plan = BarDayPlan::with_boundary_policy(
                    calendar.sessions(&product, day)?,
                    boundary_policy(instrument.id)?,
                )?;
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
    let plan = BarDayPlan::with_boundary_policy(phases, boundary_policy(kind.instrument_id())?)?;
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
        // This helper enumerates labels only, without an instrument or
        // source coordinate. The geometry is identical for both policies.
        let plan = BarDayPlan::with_boundary_policy(
            calendar.sessions(product, day)?,
            BarBoundaryPolicy::OrdinaryMinute,
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        calendar::TradingCalendar,
        common::enums::CtpExchange,
        instruments::{CtpInstrument, parse_shfe_future},
    };
    use std::path::Path;

    fn at(iso: &str) -> UnixNanos {
        let timestamp: jiff::Timestamp = iso.parse().unwrap();
        UnixNanos::from(u64::try_from(timestamp.as_nanosecond()).unwrap())
    }

    fn instrument() -> FuturesContract {
        parse_shfe_future(
            CtpInstrument {
                instrument_id: "rb2701",
                exchange_id: "SHFE",
                product_id: "rb",
                product_class: "1",
                delivery_year: 2027,
                delivery_month: 1,
                open_date: "20260102",
                expire_date: "20270115",
                volume_multiple: 10,
                price_tick: "1".parse().unwrap(),
            },
            0.into(),
            0.into(),
        )
        .unwrap()
    }

    #[test]
    fn planned_minute_and_daily_windows_use_the_same_business_day_without_sdk() {
        let calendar = TradingCalendar::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("test_data/trading-calendar"),
        )
        .unwrap();
        let exchange = calendar.exchange(CtpExchange::Shfe).unwrap();
        let instrument = instrument();
        let day = Date::new(2026, 10, 12).unwrap();
        let minute: BarType = format!("{}-1-MINUTE-LAST-EXTERNAL", instrument.id)
            .parse()
            .unwrap();
        let daily: BarType = format!("{}-1-DAY-LAST-EXTERNAL", instrument.id)
            .parse()
            .unwrap();
        let first = at("2026-10-09T13:01:00Z");
        let last = at("2026-10-12T07:00:00Z");
        let minute_windows = bar_windows_for_day(exchange, &instrument, minute, day).unwrap();
        assert_eq!(minute_windows.len(), 345);
        assert_eq!(minute_windows.first().unwrap().1, first);
        assert_eq!(minute_windows.last().unwrap().1, last);
        assert_eq!(
            minute_windows.first().unwrap().0,
            at("2026-10-09T12:59:00Z")
        );
        let ends = bar_window_ends(exchange, &instrument, minute, first, last).unwrap();
        assert_eq!(
            ends,
            minute_windows
                .iter()
                .map(|(_, end)| *end)
                .collect::<Vec<_>>()
        );
        assert!(ends.contains(&at("2026-10-12T02:15:00Z")));
        assert!(ends.contains(&at("2026-10-12T02:31:00Z")));
        assert!(!ends.contains(&at("2026-10-12T02:16:00Z")));
        assert_eq!(
            bar_window_ends(exchange, &instrument, daily, first, last).unwrap(),
            vec![last]
        );
        assert_eq!(
            bar_windows_for_day(exchange, &instrument, daily, day).unwrap(),
            vec![(at("2026-10-09T12:59:00Z"), last)]
        );
    }
}
