//! Trading-date window construction for multi-day and multi-week bars.

use anyhow::{Context, Result, ensure};
use jiff::{Span, Timestamp, civil::Date};
use nautilus_core::datetime::get_timezone;
use nautilus_model::instruments::FuturesContract;

use crate::calendar::ExchangeCalendar;

#[cfg(any(feature = "ctp", feature = "openctp"))]
use super::bar_schedule::{BarSession, BarWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalendarPeriod {
    Days(usize),
    Weeks(usize),
}

pub(crate) struct CalendarWindow {
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    first_day: Date,
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    last_day: Date,
    start: u64,
    end: u64,
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    segments: Vec<PeriodSegment>,
}

struct PeriodSegment {
    source_start: u64,
    start: u64,
    end: u64,
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    elapsed: u64,
}

impl CalendarWindow {
    pub(crate) fn new(
        period: CalendarPeriod,
        day: Date,
        calendar: &ExchangeCalendar,
        product: &str,
        instrument: &FuturesContract,
    ) -> Result<Self> {
        let activation = instrument.activation_ns.as_u64();
        let expiration = instrument.expiration_ns.as_u64();
        let timezone = get_timezone("Asia/Shanghai")?;
        let civil = |timestamp| -> Result<Date> {
            Ok(timezone
                .to_datetime(Timestamp::from_nanosecond(i128::from(timestamp))?)
                .date())
        };
        let listed = civil(activation)?;
        let expires = civil(expiration)?;
        ensure!(
            (listed..=expires).contains(&day),
            "trading date {day} is outside the contract dates"
        );
        let (first_day, last_day) = period.range(calendar, listed, expires, day)?;
        let mut segments = Vec::new();
        for &trading_day in calendar.trading_days(first_day, last_day)? {
            let mut has_continuous = false;
            for phase in calendar
                .sessions(product, trading_day)?
                .iter()
                .filter(|phase| phase.is_continuous())
            {
                let start = phase.start.as_u64().max(activation);
                let close = phase.end.as_u64().min(expiration.saturating_add(1));
                if start >= close {
                    continue;
                }
                has_continuous = true;
                segments.push(PeriodSegment {
                    source_start: phase.start.as_u64(),
                    start,
                    end: close,
                    #[cfg(any(feature = "ctp", feature = "openctp"))]
                    elapsed: 0,
                });
            }
            ensure!(
                has_continuous,
                "no continuous phase for {product} on {trading_day}"
            );
        }
        segments.sort_unstable_by_key(|segment| segment.source_start);
        let mut elapsed = 0_u64;
        for segment in &mut segments {
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            { segment.elapsed = elapsed; }
            elapsed = elapsed
                .checked_add(segment.end - segment.start)
                .context("CTP calendar window duration overflows")?;
        }
        let start = segments
            .first()
            .context("calendar window has no continuous phases")?
            .start;
        let end = segments.last().unwrap().end;
        Ok(Self {
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            first_day,
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            last_day,
            start,
            end,
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            segments,
        })
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn contains(&self, day: Date) -> bool {
        (self.first_day..=self.last_day).contains(&day)
    }

    pub(crate) fn end(&self) -> u64 {
        self.end
    }

    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub(crate) fn window(&self, session: BarSession, timestamp: u64) -> Result<BarWindow> {
        let index = self
            .segments
            .binary_search_by_key(&session.start, |segment| segment.source_start)
            .ok()
            .context("continuous phase missing from the compiled bar window")?;
        let segment = &self.segments[index];
        ensure!(
            (segment.start..=segment.end).contains(&timestamp),
            "snapshot outside its contract window"
        );
        Ok(BarWindow {
            start: self.start,
            end: self.end,
            elapsed: segment.elapsed + (timestamp - segment.start),
            ends_at_phase_close: true,
        })
    }
}

impl CalendarPeriod {
    fn range(
        self,
        calendar: &ExchangeCalendar,
        listed: Date,
        expires: Date,
        day: Date,
    ) -> Result<(Date, Date)> {
        match self {
            Self::Days(1) => Ok((day, day)),
            Self::Days(step) => {
                let elapsed = calendar.trading_days(listed, day)?;
                ensure!(elapsed.last() == Some(&day), "{day} is not a trading date");
                let offset = (elapsed.len() - 1) % step;
                let first = elapsed[elapsed.len() - 1 - offset];
                let mut last = day;
                for _ in offset + 1..step {
                    if last == expires {
                        break;
                    }
                    match calendar.next_trading_day(last) {
                        Ok(next) if next <= expires => last = next,
                        Ok(_) => break,
                        Err(error) => {
                            // The contract may expire within covered closed dates.
                            if calendar.trading_days(last, expires).is_err() {
                                return Err(error.into());
                            }
                            break;
                        }
                    }
                }
                Ok((first, last))
            }
            Self::Weeks(step) => {
                let anchor = Date::constant(1970, 1, 5);
                let day_offset = day.duration_since(anchor).as_secs() / 86_400;
                let width = i64::try_from(step)?
                    .checked_mul(7)
                    .context("CTP week range overflows")?;
                let offset = day_offset.rem_euclid(width);
                let first = day.checked_sub(Span::new().days(offset))?.max(listed);
                let last = day
                    .checked_add(Span::new().days(width - offset - 1))?
                    .min(expires);
                Ok((first, last))
            }
        }
    }
}
