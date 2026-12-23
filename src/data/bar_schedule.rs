//! Apply CTP bar aggregation policy to compiled planned trading phases.

use anyhow::{Context, Result, ensure};
#[cfg(any(feature = "ctp", feature = "openctp"))]
use jiff::civil::Date;

use crate::calendar::{TradingPhase, TradingSession};

pub(super) const SECOND: u64 = 1_000_000_000;
pub(super) const MINUTE: u64 = 60 * SECOND;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BarSession {
    pub start: u64,
    pub end: u64,
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub trading_day: Date,
}

pub(super) struct BarDayPlan {
    segments: Vec<BarSegment>,
    duration: u64,
}

struct BarSegment {
    session: BarSession,
    offset: u64,
    #[cfg(any(feature = "ctp", feature = "openctp"))]
    opening_auction: bool,
}

#[cfg(any(feature = "ctp", feature = "openctp"))]
#[derive(Clone, Copy)]
pub(super) struct BarWindow {
    pub start: u64,
    pub end: u64,
    pub elapsed: u64,
    pub ends_at_phase_close: bool,
}

impl BarDayPlan {
    pub fn window_bounds(&self, width: u64) -> impl Iterator<Item = (u64, u64)> + '_ {
        let mut offset = 0;
        self.window_ends(width).map(move |end| {
            let segment = self.segments.iter().find(|segment| {
                let next = segment.offset + (segment.session.end - segment.session.start);
                (segment.offset..next).contains(&offset)
            }).expect("planned Bar start lies in a continuous phase");
            let start = segment.session.start + (offset - segment.offset);
            offset = offset.saturating_add(width);
            (start, end)
        })
    }

    pub fn window_ends(&self, width: u64) -> impl Iterator<Item = u64> + '_ {
        self.segments.iter().flat_map(move |segment| {
            let end = segment.offset + (segment.session.end - segment.session.start);
            (segment.offset / width + 1..=end / width)
                .map(move |index| segment.session.start + (index * width - segment.offset))
                .chain((end == self.duration && end % width != 0).then_some(segment.session.end))
        })
    }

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
        for (_index, phase) in sessions.iter().enumerate().filter(|(_, phase)| phase.is_continuous()) {
            let session = BarSession {
                start: phase.start.as_u64(),
                end: phase.end.as_u64(),
                #[cfg(any(feature = "ctp", feature = "openctp"))]
                trading_day: phase.trading_day,
            };
            ensure!(session.start < session.end, "empty continuous phase");
            #[cfg(any(feature = "ctp", feature = "openctp"))]
            let opening_auction = _index.checked_sub(1)
                .and_then(|previous| sessions.get(previous))
                .is_some_and(|previous| previous.phase == TradingPhase::AuctionMatching
                    && previous.end == phase.start
                    && previous.trading_day == phase.trading_day);
            segments.push(BarSegment { session, offset: duration, #[cfg(any(feature = "ctp", feature = "openctp"))] opening_auction });
            duration = duration.checked_add(session.end - session.start)
                .context("CTP trading day duration overflows")?;
        }
        ensure!(!segments.is_empty(), "CTP Bar profile has no continuous phase");
        Ok(Self { segments, duration })
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub fn session_for_phase(&self, phase: &TradingSession) -> Option<(BarSession, bool)> {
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

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub fn adjacent(&self, previous: BarSession, current: BarSession) -> bool {
        self.segments
            .windows(2)
            .any(|pair| pair[0].session == previous && pair[1].session == current)
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub fn has_opening_auction(&self, session: BarSession) -> bool {
        self.segments.iter().any(|segment| segment.session == session && segment.opening_auction)
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub fn is_first(&self, session: BarSession) -> bool {
        self.segments
            .first()
            .is_some_and(|first| first.session == session)
    }

    #[cfg(any(feature = "ctp", feature = "openctp"))]
    pub fn window(&self, session: BarSession, timestamp: u64, width: u64) -> Option<BarWindow> {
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
        Some(BarWindow {
            start,
            end,
            elapsed,
            ends_at_phase_close: self.segments.iter().any(|segment| segment.session.end == end),
        })
    }
}
