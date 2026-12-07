//! Apply CTP bar aggregation policy to compiled planned trading phases.

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
#[cfg(test)]
use jiff::civil::DateTime;

use crate::calendar::{TradingPhase, TradingSession};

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
    offset: u64,
    opening_auction: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub start: u64,
    pub end: u64,
    pub elapsed: u64,
    pub ends_at_phase_close: bool,
}

impl TradingDay {
    pub fn new(sessions: &[TradingSession]) -> Result<Self> {
        // A valid calendar can contain schedules unsupported by this Bar
        // profile. Do not silently drop an unmatched auction.
        for (index, phase) in sessions.iter().enumerate() {
            if phase.phase == TradingPhase::AuctionMatching {
                ensure!(
                    sessions.get(index + 1).is_some_and(|next| {
                        next.is_continuous() && next.start == phase.end
                            && next.trading_day == phase.trading_day
                    }),
                    "CTP Bar profile requires auction matching to end at its continuous open"
                );
            }
        }
        let mut duration = 0_u64;
        let mut segments = Vec::new();
        for (index, phase) in sessions.iter().enumerate().filter(|(_, phase)| phase.is_continuous()) {
            let session = Session {
                start: phase.start.as_u64(),
                end: phase.end.as_u64(),
                trading_day: phase.trading_day,
            };
            ensure!(session.start < session.end, "empty continuous phase");
            let opening_auction = index.checked_sub(1)
                .and_then(|previous| sessions.get(previous))
                .is_some_and(|previous| previous.phase == TradingPhase::AuctionMatching
                    && previous.end == phase.start
                    && previous.trading_day == phase.trading_day);
            segments.push(TradingSegment { session, offset: duration, opening_auction });
            duration = duration.checked_add(session.end - session.start)
                .context("CTP trading day duration overflows")?;
        }
        ensure!(!segments.is_empty(), "CTP Bar profile has no continuous phase");
        Ok(Self { segments, duration })
    }

    pub fn session_for_phase(&self, phase: &TradingSession) -> Option<(Session, bool)> {
        let (start, auction) = match phase.phase {
            TradingPhase::Continuous => (phase.start, false),
            TradingPhase::AuctionMatching => (phase.end, true),
            _ => return None,
        };
        self.segments
            .iter()
            .map(|segment| segment.session)
            .find(|session| session.start == start.as_u64())
            .map(|session| (session, auction))
    }

    pub fn adjacent(&self, previous: Session, current: Session) -> bool {
        self.segments
            .windows(2)
            .any(|pair| pair[0].session == previous && pair[1].session == current)
    }

    pub fn has_opening_auction(&self, session: Session) -> bool {
        self.segments.iter().any(|segment| segment.session == session && segment.opening_auction)
    }

    pub fn is_first(&self, session: Session) -> bool {
        self.segments
            .first()
            .is_some_and(|first| first.session == session)
    }

    pub fn window(&self, session: Session, timestamp: u64, width: u64) -> Option<Window> {
        if width == 0 || !(session.start..=session.end).contains(&timestamp) {
            return None;
        }
        let segment = self
            .segments
            .iter()
            .find(|segment| segment.session == session)?;
        let elapsed = segment.offset.checked_add(timestamp - session.start)?;
        // Native SHFE attribution convention supported by the fixed
        // SimNow/WH6 oracle, not an exchange timestamp guarantee. Apply
        // only the observed exact ordinary :59.500 coordinate; do not
        // extrapolate to other milliseconds or mutate source time.
        // See docs/validation/results/rb-bar-boundary-research.md for the
        // conflicting third-party sample and nonmonotonicity limitation.
        let half_second = SECOND / 2;
        let position = if timestamp == session.end {
            elapsed.checked_sub(1)?
        } else if timestamp % MINUTE == MINUTE - half_second
            && session.end - timestamp > half_second
        {
            elapsed.checked_add(half_second)?
        } else {
            elapsed
        };
        let start_offset = position / width * width;
        let end_offset = start_offset.saturating_add(width).min(self.duration);
        // Most intraday windows stay inside the already located segment.
        // Use the very same half-open start / right-closed end predicates
        // as the fallback, so a recess boundary keeps its original meaning.
        let segment_end = segment.offset + (segment.session.end - segment.session.start);
        let start = if (segment.offset..segment_end).contains(&start_offset) {
            segment.session.start + (start_offset - segment.offset)
        } else {
            self.segments.iter().find_map(|segment| {
                let duration = segment.session.end - segment.session.start;
                (segment.offset..segment.offset + duration)
                    .contains(&start_offset)
                    .then(|| segment.session.start + (start_offset - segment.offset))
            })?
        };
        let end = if segment.offset < end_offset && end_offset <= segment_end {
            segment.session.start + (end_offset - segment.offset)
        } else {
            self.segments.iter().find_map(|segment| {
                let duration = segment.session.end - segment.session.start;
                (segment.offset < end_offset && end_offset <= segment.offset + duration)
                    .then(|| segment.session.start + (end_offset - segment.offset))
            })?
        };
        Some(Window {
            start,
            end,
            elapsed,
            ends_at_phase_close: self.segments.iter().any(|segment| segment.session.end == end),
        })
    }
}
