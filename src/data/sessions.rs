//! Convert published calendar segments into runtime session boundaries and trading-time windows.

use anyhow::Result;
#[cfg(test)]
use anyhow::{Context, ensure};
use jiff::civil::{Date, DateTime};
use nautilus_core::datetime::{get_timezone, try_datetime_to_unix_nanos};
use nautilus_model::identifiers::InstrumentId;

use crate::calendar::Calendar;

pub(super) const SECOND: u64 = 1_000_000_000;
pub(super) const MINUTE: u64 = 60 * SECOND;
#[cfg(test)]
const NIGHT_OPEN: u16 = 21 * 60;
#[cfg(test)]
const MORNING_OPEN: u16 = 9 * 60;
#[cfg(test)]
const LEGACY_FIXTURE_SESSIONS: [(u16, u16); 4] = [
    (NIGHT_OPEN, 23 * 60),
    (MORNING_OPEN, 10 * 60 + 15),
    (10 * 60 + 30, 11 * 60 + 30),
    (13 * 60 + 30, 15 * 60),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Session {
    pub start: u64,
    pub end: u64,
    pub trading_day: Date,
}

#[cfg(test)]
pub(super) fn locate_legacy_fixture(
    local: DateTime,
    timestamp: u64,
    trading_day: &str,
) -> Result<Option<(Session, bool)>> {
    let minute = local.hour() as u16 * 60 + local.minute() as u16;
    let Some((open, close)) = LEGACY_FIXTURE_SESSIONS.into_iter().find(|&(open, close)| {
        (open <= minute && minute < close)
            || (matches!(open, NIGHT_OPEN | MORNING_OPEN) && minute + 1 == open)
    }) else {
        return Ok(None);
    };
    let day = Date::strptime("%Y%m%d", trading_day)?;
    ensure!(
        if open == NIGHT_OPEN {
            day > local.date()
        } else {
            day == local.date()
        },
        "CTP SHFE snapshot does not match its trading day"
    );
    let minute_start = timestamp / MINUTE * MINUTE;
    let midnight = minute_start
        .checked_sub(u64::from(minute) * MINUTE)
        .context("CTP SHFE session precedes the Unix epoch")?;
    Ok(Some((
        Session {
            start: midnight + u64::from(open) * MINUTE,
            end: midnight + u64::from(close) * MINUTE,
            trading_day: day,
        },
        minute < open,
    )))
}

pub(super) struct TradingDay {
    segments: Vec<TradingSegment>,
    duration: u64,
}

struct TradingSegment {
    session: Session,
    auction_start: u64,
    offset: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub start: u64,
    pub end: u64,
    pub elapsed: u64,
}

impl TradingDay {
    pub fn new(calendar: &Calendar, instrument: InstrumentId, day: Date) -> Result<Self> {
        let segments =
            calendar.segments(instrument.venue.as_str(), instrument.symbol.as_str(), day)?;
        let timezone = get_timezone("Asia/Shanghai")?;
        let timestamp = |local: DateTime| -> Result<u64> {
            Ok(try_datetime_to_unix_nanos(local.to_zoned(timezone.clone())?.timestamp())?.as_u64())
        };
        let mut duration = 0;
        let mut plan = Vec::with_capacity(segments.len());
        for segment in segments {
            let start = timestamp(segment.start)?;
            let end = timestamp(segment.end)?;
            plan.push(TradingSegment {
                session: Session {
                    start,
                    end,
                    trading_day: day,
                },
                auction_start: timestamp(segment.opens_at())?,
                offset: duration,
            });
            duration += end - start;
        }
        Ok(Self {
            segments: plan,
            duration,
        })
    }

    /// Translate the segment index returned by the published calendar.
    pub fn segment(&self, index: usize, timestamp: u64) -> Option<(Session, bool)> {
        self.segments
            .get(index)
            .filter(|segment| (segment.auction_start..=segment.session.end).contains(&timestamp))
            .map(|segment| (segment.session, timestamp < segment.session.start))
    }

    pub fn adjacent(&self, previous: Session, current: Session) -> bool {
        self.segments
            .windows(2)
            .any(|pair| pair[0].session == previous && pair[1].session == current)
    }

    pub fn window(&self, session: Session, timestamp: u64, width: u64) -> Option<Window> {
        let segment = self
            .segments
            .iter()
            .find(|segment| segment.session == session)?;
        let elapsed = segment.offset + (timestamp - session.start);
        let position = if timestamp == session.end {
            elapsed - 1
        } else {
            elapsed
        };
        let start_offset = position / width * width;
        let end_offset = start_offset.saturating_add(width).min(self.duration);
        let start = self.segments.iter().find_map(|segment| {
            let duration = segment.session.end - segment.session.start;
            (segment.offset..segment.offset + duration)
                .contains(&start_offset)
                .then(|| segment.session.start + (start_offset - segment.offset))
        })?;
        let end = self.segments.iter().find_map(|segment| {
            let duration = segment.session.end - segment.session.start;
            (segment.offset < end_offset && end_offset <= segment.offset + duration)
                .then(|| segment.session.start + (end_offset - segment.offset))
        })?;
        Some(Window {
            start,
            end,
            elapsed,
        })
    }
}

#[cfg(test)]
pub(super) fn locate_in_calendar(
    calendar: &Calendar,
    instrument: InstrumentId,
    local: DateTime,
    trading_day: &str,
) -> Result<Option<(Session, bool)>> {
    let reported = Date::strptime("%Y%m%d", trading_day)?;
    let Some((day, index)) =
        calendar.segment_at(instrument.venue.as_str(), instrument.symbol.as_str(), local)?
    else {
        return Ok(None);
    };
    if day != reported {
        return Ok(None);
    }
    let day = TradingDay::new(calendar, instrument, day)?;
    Ok(day.segment(index, super::snapshot_timestamp(local)?.as_u64()))
}
