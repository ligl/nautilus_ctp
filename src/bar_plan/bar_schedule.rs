//! Apply CTP bar aggregation policy to compiled planned trading phases.

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;

use crate::calendar::{TradingPhase, TradingSession};

pub(crate) const SECOND: u64 = 1_000_000_000;
pub(crate) const MINUTE: u64 = 60 * SECOND;

/// Source-coordinate attribution, independent of publication deadlines,
/// calendar geometry and the production admission gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarBoundaryPolicy {
    OrdinaryMinute,
    ShfeHalfSecond,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BarSession {
    pub start: u64,
    pub end: u64,
    pub trading_day: Date,
}

pub(crate) struct BarDayPlan {
    segments: Vec<BarSegment>,
    duration: u64,
    boundary: BarBoundaryPolicy,
}

struct BarSegment {
    session: BarSession,
    offset: u64,
    opening_auction: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct BarWindow {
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

    // Existing SHFE-only regression fixtures retain their original behavior.
    // Production callers must explicitly choose a policy rather than default
    // to the SHFE convention for an unrelated instrument.
    #[cfg(test)]
    pub fn new(sessions: &[TradingSession]) -> Result<Self> {
        Self::with_boundary_policy(sessions, BarBoundaryPolicy::ShfeHalfSecond)
    }

    pub fn with_boundary_policy(
        sessions: &[TradingSession],
        boundary: BarBoundaryPolicy,
    ) -> Result<Self> {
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
                trading_day: phase.trading_day,
            };
            ensure!(session.start < session.end, "empty continuous phase");
            let opening_auction = _index.checked_sub(1)
                .and_then(|previous| sessions.get(previous))
                .is_some_and(|previous| previous.phase == TradingPhase::AuctionMatching
                    && previous.end == phase.start
                    && previous.trading_day == phase.trading_day);
            segments.push(BarSegment { session, offset: duration, opening_auction });
            duration = duration.checked_add(session.end - session.start)
                .context("CTP trading day duration overflows")?;
        }
        ensure!(!segments.is_empty(), "CTP Bar profile has no continuous phase");
        Ok(Self { segments, duration, boundary })
    }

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

    pub fn adjacent(&self, previous: BarSession, current: BarSession) -> bool {
        self.segments
            .windows(2)
            .any(|pair| pair[0].session == previous && pair[1].session == current)
    }

    pub fn has_opening_auction(&self, session: BarSession) -> bool {
        self.segments.iter().any(|segment| segment.session == session && segment.opening_auction)
    }

    pub fn is_first(&self, session: BarSession) -> bool {
        self.segments
            .first()
            .is_some_and(|first| first.session == session)
    }

    pub fn window(&self, session: BarSession, timestamp: u64, width: u64) -> Option<BarWindow> {
        if width == 0 || !(session.start..=session.end).contains(&timestamp) {
            return None;
        }
        let segment = self
            .segments
            .iter()
            .find(|segment| segment.session == session)?;
        let elapsed = segment.offset.checked_add(timestamp - session.start)?;
        // Exact continuous phase close belongs to its left window under
        // both policies. The SHFE-specific convention additionally moves
        // only an ordinary :59.500 to the next minute, as supported by
        // the fixed SimNow/WH6 oracle. Neither policy changes source time.
        // See docs/design/ctp-historical-market-data.md for evidence limits.
        let half_second = SECOND / 2;
        let position = if timestamp == session.end {
            elapsed.checked_sub(1)?
        } else if self.boundary == BarBoundaryPolicy::ShfeHalfSecond
            && timestamp % MINUTE == MINUTE - half_second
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
