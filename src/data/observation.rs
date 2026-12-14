//! Instrument-scoped source time and cumulative counter facts.

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{instruments::FuturesContract, types::Price};
use rust_decimal::Decimal;

use crate::calendar::{CalendarQueryError, ExchangeCalendar, TradingPhase, TradingSession};

use super::TimedSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CounterIssue {
    InvalidVolume,
    VolumeRegression,
    InvalidTradingDay,
    DayRegression,
    ContinuityLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CounterSample {
    pub trading_day: Date,
    pub ts_event: UnixNanos,
    pub volume: u64,
    pub turnover: Option<Decimal>,
    // A supplied amount rejected by counter validation is not the
    // same as an unavailable amount. Retain that endpoint distinction.
    pub turnover_conflicted: bool,
    pub phase: Option<TradingSession>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CounterDelta {
    pub previous: CounterSample,
    pub quantity: u64,
    pub turnover: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CounterChange {
    Baseline { previous_day: Option<CounterSample> },
    Delta(CounterDelta),
    Unavailable(CounterIssue),
    Discontinuous {
        known_delta: Option<CounterDelta>,
        reason: CounterIssue,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CounterObservation {
    pub current: Option<CounterSample>,
    pub change: CounterChange,
    pub phase: Option<TradingSession>,
}

#[derive(Clone, Copy, Default)]
enum CounterState {
    #[default]
    Empty,
    Anchored(CounterSample),
    Interrupted {
        last_trusted: CounterSample,
        reason: CounterIssue,
    },
}

#[derive(Default)]
pub(super) struct MarketObservationState {
    watermark: Option<UnixNanos>,
    counter: CounterState,
    // Validation anchor only: missing or rejected amounts do not erase
    // the last known amount. Never use it to manufacture a delta.
    last_known_turnover: Option<(Date, u64, Decimal)>,
}

impl MarketObservationState {
    /// Ordering of accepted source coordinates, not a clock-synchronization
    /// test or proof of the source timestamp's truth. Equal-time snapshots
    /// are allowed. The watermark is committed only after domain validation.
    fn is_out_of_order(&self, timestamp: UnixNanos) -> bool {
        self.watermark.is_some_and(|previous| timestamp < previous)
    }

    pub(super) fn interrupt(&mut self, reason: CounterIssue) {
        self.counter = match self.counter {
            CounterState::Empty => CounterState::Empty,
            CounterState::Anchored(last_trusted) => CounterState::Interrupted { last_trusted, reason },
            CounterState::Interrupted { last_trusted, reason: previous } => {
                // A connection loss cannot erase evidence of a counter/domain error.
                let reason = if reason == CounterIssue::ContinuityLost { previous } else { reason };
                CounterState::Interrupted { last_trusted, reason }
            }
        };
    }

    /// Validate source time and its market domain, then advance the common
    /// observation once, irrespective of consumers. None is an ignored old
    /// or out-of-lifetime frame; Err is an untrusted time-domain observation.
    /// Independent quantity/amount errors are represented by CounterChange.
    pub(super) fn observe(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        (calendar, product): (&ExchangeCalendar, &str),
    ) -> Result<Option<CounterObservation>> {
        let timestamp = snapshot.timestamp;
        self.observe_with_phase(snapshot, instrument, |state, day| {
            // Calendar stays half-open. An exact closing snapshot
            // can belong to the known phase on its left, without
            // asserting anything about coverage on its right.
            let left_close = || -> Result<Option<&TradingSession>> {
                let Some(before) = timestamp.as_u64().checked_sub(1) else {
                    return Ok(None);
                };
                Ok(calendar.session_at(product, before.into())?
                    .filter(|phase| phase.is_continuous() && phase.end == timestamp))
            };
            let phase = match calendar.session_at(product, timestamp) {
                Ok(Some(phase)) => Some(phase),
                Ok(None) => left_close()?,
                Err(CalendarQueryError::OutOfCoverage) => {
                    // The unknown-right exception requires an already
                    // anchored endpoint in precisely that known phase.
                    // It must not create a new baseline or bridge a gap.
                    let close = left_close()?;
                    match (close, state.counter) {
                        (Some(phase), CounterState::Anchored(previous))
                            if previous.phase == Some(*phase)
                                && previous.trading_day == day
                                && phase.trading_day == day
                                && previous.ts_event >= phase.start
                                && previous.ts_event <= phase.end =>
                        {
                            Some(phase)
                        }
                        _ => return Err(CalendarQueryError::OutOfCoverage.into()),
                    }
                }
                Err(error) => return Err(error.into()),
            };
            ensure!(
                phase.is_none_or(|phase| phase.trading_day == day),
                "CTP TradingDay {day} conflicts with calendar business day {} at {}",
                phase.expect("conflicting phase exists").trading_day, snapshot.local
            );
            Ok(phase.copied())
        })
    }

    fn observe_with_phase(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        instrument: &FuturesContract,
        resolve: impl FnOnce(&Self, Date) -> Result<Option<TradingSession>>,
    ) -> Result<Option<CounterObservation>> {
        let timestamp = snapshot.timestamp;
        if timestamp < instrument.activation_ns || timestamp > instrument.expiration_ns {
            return Ok(None);
        }
        let row = snapshot.raw;
        if self.is_out_of_order(timestamp) {
            return Ok(None);
        }
        let domain = (|| -> Result<_> {
            ensure!(
                row.trading_day.as_str().len() == 8 && row.trading_day.as_str().bytes().all(|byte| byte.is_ascii_digit()),
                "invalid CTP TradingDay"
            );
            let day = Date::strptime("%Y%m%d", row.trading_day.as_str()).context("invalid CTP TradingDay")?;
            let phase = resolve(self, day)?;
            Ok((day, phase))
        })();
        let (day, phase) = match domain {
            Ok(domain) => domain,
            Err(error) => {
                self.interrupt(CounterIssue::InvalidTradingDay);
                return Err(error);
            }
        };

        // Market-time domain is now valid. Field-specific failures may
        // invalidate the counter but must not invalidate this time coordinate.
        self.watermark = Some(timestamp);
        let (current, change) = self.advance(day, timestamp, row.volume, row.turnover, phase);
        match change {
            CounterChange::Unavailable(reason) => {
                log::debug!("CTP counter unavailable for {}: {reason:?}", instrument.id);
            }
            CounterChange::Discontinuous { known_delta, reason } => {
                log::debug!("CTP counter rebased for {}: {reason:?}, unallocated quantity={:?}",
                    instrument.id, known_delta.map(|delta| delta.quantity));
            }
            _ => {}
        }
        Ok(Some(CounterObservation { current, change, phase }))
    }

    fn advance(
        &mut self,
        day: Date,
        timestamp: UnixNanos,
        volume: i32,
        turnover: Option<Decimal>,
        phase: Option<TradingSession>,
    ) -> (Option<CounterSample>, CounterChange) {
        let previous = match self.counter {
            CounterState::Empty => None,
            CounterState::Anchored(sample) | CounterState::Interrupted { last_trusted: sample, .. } => Some(sample),
        };
        let issue = if previous.is_some_and(|sample| day < sample.trading_day) {
            Some(CounterIssue::DayRegression)
        } else if volume < 0 {
            Some(CounterIssue::InvalidVolume)
        } else if previous.is_some_and(|sample| day == sample.trading_day && (volume as u64) < sample.volume) {
            Some(CounterIssue::VolumeRegression)
        } else {
            None
        };
        if let Some(issue) = issue {
            self.interrupt(issue);
            return (None, CounterChange::Unavailable(issue));
        }

        let volume = volume as u64;
        let supplied_turnover = turnover;
        let turnover = turnover.filter(|amount| {
            *amount >= Decimal::ZERO
                && (volume != 0 || *amount == Decimal::ZERO)
                && self.last_known_turnover.filter(|(prior_day, _, _)| *prior_day == day)
                    .is_none_or(|(_, prior_volume, prior)| {
                        *amount >= prior && (volume != prior_volume || *amount == prior)
                    })
        });
        if self.last_known_turnover.is_some_and(|(prior_day, _, _)| prior_day != day) {
            self.last_known_turnover = None;
        }
        if let Some(amount) = turnover {
            self.last_known_turnover = Some((day, volume, amount));
        }
        // An invalid or missing amount remains unavailable to the next
        // direct difference, even though validation retains the anchor.
        // Quantity still has its own trusted endpoint.
        let current = CounterSample {
            trading_day: day,
            ts_event: timestamp,
            volume,
            turnover,
            turnover_conflicted: supplied_turnover.is_some() && turnover.is_none(),
            phase,
        };
        let delta = |previous: CounterSample| {
            (previous.trading_day == day).then(|| {
                let quantity = current.volume - previous.volume;
                let turnover = current.turnover.zip(previous.turnover)
                    .and_then(|(current, previous)| current.checked_sub(previous))
                    .filter(|amount| *amount >= Decimal::ZERO && (quantity != 0 || *amount == Decimal::ZERO));
                CounterDelta { previous, quantity, turnover }
            })
        };
        let change = match self.counter {
            CounterState::Empty => CounterChange::Baseline { previous_day: None },
            CounterState::Anchored(previous) => match delta(previous) {
                Some(delta) => CounterChange::Delta(delta),
                None => CounterChange::Baseline { previous_day: Some(previous) },
            },
            CounterState::Interrupted { last_trusted, reason } => CounterChange::Discontinuous {
                known_delta: if reason == CounterIssue::ContinuityLost { delta(last_trusted) } else { None },
                reason,
            },
        };
        self.counter = CounterState::Anchored(current);
        (Some(current), change)
    }
}

#[derive(Clone, Copy)]
pub(super) struct AuctionTrade {
    pub price: Price,
    pub quantity: u64,
}

/// Shared auction attribution candidate. Coverage and allocation to a Bar
/// remain distinct consumer policies.
pub(super) fn auction_trade(
    snapshot: &TimedSnapshot<'_>,
    observed: CounterObservation,
    instrument: &FuturesContract,
    (calendar, product): (&ExchangeCalendar, &str),
) -> Option<AuctionTrade> {
    let current = observed.current?;
    let matching = observed.phase.filter(|phase| phase.phase == TradingPhase::AuctionMatching)?;
    let (previous, ordinary) = match observed.change {
        CounterChange::Delta(delta) => (delta.previous, Some(delta)),
        CounterChange::Baseline { previous_day: Some(previous) } => (previous, None),
        _ => return None,
    };
    let same_matching_or_ordering = previous.phase.is_some_and(|phase| {
        phase == matching
            || (phase.trading_day == matching.trading_day
                && matches!(phase.phase, TradingPhase::AuctionOrdering | TradingPhase::CancelOnly)
                && phase.end == matching.start)
    });
    let (quantity, turnover_delta) = if let Some(delta) = ordinary.filter(|_| same_matching_or_ordering) {
        (delta.quantity, delta.turnover)
    } else {
        let phases = calendar.sessions(product, current.trading_day).ok()?;
        let first_trading_phase = phases.iter().find(|phase| {
            matches!(phase.phase, TradingPhase::AuctionMatching | TradingPhase::Continuous)
        });
        let prior_continuous = phases.iter().rev()
            .find(|phase| phase.is_continuous() && phase.end <= matching.start);
        if (current.trading_day > previous.trading_day
            || (previous.volume == 0 && previous.turnover == Some(Decimal::ZERO)))
            && previous.ts_event < matching.start
            && first_trading_phase == Some(&matching)
        {
            (current.volume, current.turnover)
        } else if let Some(delta) = ordinary.filter(|_| {
            prior_continuous.is_some_and(|prior| {
                // The last second of continuous trading is still a trading
                // interval. A positive difference may contain its trades
                // even when the amount equals the later matching price.
                previous.phase == Some(*prior)
                    && previous.ts_event == prior.end
            })
        }) {
            (delta.quantity, delta.turnover)
        } else {
            return None;
        }
    };
    verified_auction_increment(snapshot, instrument, quantity, turnover_delta)
}

// Exact arithmetic verifies a candidate only after its phase attribution
// has been established by the consumer. No change to TradeTick admission.
pub(super) fn verified_auction_increment(
    snapshot: &TimedSnapshot<'_>,
    instrument: &FuturesContract,
    quantity: u64,
    turnover_delta: Option<Decimal>,
) -> Option<AuctionTrade> {
    let price = snapshot.trade_price().filter(|_| quantity > 0)?;
    let amount = price.as_decimal().checked_mul(Decimal::from(quantity))?
        .checked_mul(instrument.multiplier.as_decimal())?;
    (turnover_delta == Some(amount)).then_some(AuctionTrade { price, quantity })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> Date {
        "2026-10-08".parse().unwrap()
    }

    #[test]
    fn counter_recovery_preserves_high_water_and_does_not_claim_bad_intervals() {
        let mut state = MarketObservationState::default();
        let mut advance = |time: u64, volume| state.advance(day(), time.into(), volume, None, None).1;
        assert!(matches!(advance(1, 100), CounterChange::Baseline { previous_day: None }));
        assert!(matches!(advance(2, 105), CounterChange::Delta(CounterDelta { quantity: 5, .. })));
        assert!(matches!(advance(2, 108), CounterChange::Delta(CounterDelta { quantity: 3, .. })));
        assert!(matches!(advance(2, 108), CounterChange::Delta(CounterDelta { quantity: 0, .. })));
        assert_eq!(advance(3, 90), CounterChange::Unavailable(CounterIssue::VolumeRegression));
        assert_eq!(advance(4, 95), CounterChange::Unavailable(CounterIssue::VolumeRegression));
        assert_eq!(advance(5, 109), CounterChange::Discontinuous { known_delta: None, reason: CounterIssue::VolumeRegression });
        assert!(matches!(advance(6, 112), CounterChange::Delta(CounterDelta { quantity: 3, .. })));
        assert_eq!(advance(7, -1), CounterChange::Unavailable(CounterIssue::InvalidVolume));
        assert_eq!(advance(8, 120), CounterChange::Discontinuous { known_delta: None, reason: CounterIssue::InvalidVolume });
        assert!(matches!(advance(9, 122), CounterChange::Delta(CounterDelta { quantity: 2, .. })));
    }

    #[test]
    fn disconnect_preserves_known_difference_but_not_continuity() {
        let mut state = MarketObservationState::default();
        state.advance(day(), 1.into(), 100, Some(1000.into()), None);
        state.interrupt(CounterIssue::ContinuityLost);
        let (_, change) = state.advance(day(), 2.into(), 110, Some(1100.into()), None);
        assert!(matches!(change, CounterChange::Discontinuous {
            known_delta: Some(CounterDelta { quantity: 10, turnover: Some(amount), .. }),
            reason: CounterIssue::ContinuityLost,
        } if amount == Decimal::from(100)));
        assert!(matches!(state.advance(day(), 3.into(), 112, None, None).1, CounterChange::Delta(CounterDelta { quantity: 2, .. })));
        let tomorrow = "2026-10-09".parse().unwrap();
        assert!(matches!(state.advance(tomorrow, 4.into(), 20, None, None).1, CounterChange::Baseline { previous_day: Some(_) }));
        assert_eq!(state.advance(day(), 5.into(), 120, None, None).1, CounterChange::Unavailable(CounterIssue::DayRegression));
        assert_eq!(state.advance(tomorrow, 6.into(), 21, None, None).1, CounterChange::Discontinuous { known_delta: None, reason: CounterIssue::DayRegression });
    }

    #[test]
    fn missing_or_regressed_amount_does_not_erase_quantity_or_bridge_amount() {
        let mut state = MarketObservationState::default();
        let mut advance = |time: u64, volume, amount: Option<i32>| {
            state.advance(day(), time.into(), volume, amount.map(Decimal::from), None)
        };
        let (current, _) = advance(1, 0, None);
        assert_eq!(current.unwrap().turnover, None);
        assert!(matches!(advance(2, 1, Some(100)).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: None, .. })));
        assert!(matches!(advance(3, 2, Some(90)).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: None, .. })));
        assert!(matches!(advance(4, 3, None).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: None, .. })));
        assert!(matches!(advance(5, 4, Some(400)).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: None, .. })));
        assert!(matches!(advance(6, 4, Some(410)).1, CounterChange::Delta(CounterDelta { quantity: 0, turnover: None, .. })));
        assert!(matches!(advance(7, 5, Some(500)).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: None, .. })));
        assert!(matches!(advance(8, 6, Some(600)).1, CounterChange::Delta(CounterDelta { quantity: 1, turnover: Some(amount), .. }) if amount == Decimal::from(100)));
    }

    #[test]
    fn missing_amount_does_not_erase_the_same_day_validation_anchor() {
        let mut state = MarketObservationState::default();
        let day = day();
        state.advance(day, 1.into(), 100, Some(100_000.into()), None);
        state.advance(day, 2.into(), 100, None, None);
        let (current, change) = state.advance(day, 3.into(), 100, Some(101_000.into()), None);
        assert!(current.unwrap().turnover_conflicted);
        assert!(matches!(change, CounterChange::Delta(CounterDelta { quantity: 0, turnover: None, .. })));
        let (current, change) = state.advance(day, 4.into(), 100, Some(100_000.into()), None);
        assert!(!current.unwrap().turnover_conflicted);
        assert!(matches!(change, CounterChange::Delta(CounterDelta { quantity: 0, turnover: None, .. })));
        state.advance(day, 5.into(), 101, None, None);
        let (current, _) = state.advance(day, 6.into(), 102, Some(99_000.into()), None);
        assert!(current.unwrap().turnover_conflicted);
        let (current, _) = state.advance(day, 7.into(), 102, Some(102_000.into()), None);
        assert!(!current.unwrap().turnover_conflicted);
        let tomorrow = "2026-10-09".parse().unwrap();
        let (current, _) = state.advance(tomorrow, 8.into(), 1, Some(1000.into()), None);
        assert_eq!(current.unwrap().turnover, Some(1000.into()));
    }

    #[rstest::rstest]
    #[case(None, false)]
    #[case(Some(1000), false)]
    #[case(Some(1100), true)]
    #[case(Some(900), true)]
    #[case(Some(-1), true)]
    fn missing_and_conflicting_turnover_endpoints_are_distinct(
        #[case] amount: Option<i32>,
        #[case] conflicted: bool,
    ) {
        let mut state = MarketObservationState::default();
        state.advance(day(), 1.into(), 1, Some(1000.into()), None);
        let (current, change) = state.advance(day(), 2.into(), 1, amount.map(Decimal::from), None);
        let current = current.unwrap();
        assert_eq!(current.turnover_conflicted, conflicted);
        assert_eq!(current.turnover, amount.filter(|value| *value == 1000).map(Decimal::from));
        assert!(matches!(change, CounterChange::Delta(CounterDelta { quantity: 0, .. })));
        // The rejected endpoint must remain distinguishable from missing
        // data when it is the previous endpoint of the next interval.
        let (_, change) = state.advance(day(), 3.into(), 1, None, None);
        assert!(matches!(change, CounterChange::Delta(CounterDelta { previous, .. })
            if previous.turnover_conflicted == conflicted));
    }

    #[test]
    fn source_order_check_is_non_mutating_and_allows_equal_coordinates() {
        let state = MarketObservationState {
            watermark: Some(100.into()),
            ..Default::default()
        };
        assert!(state.is_out_of_order(99.into()));
        assert!(!state.is_out_of_order(100.into()));
        assert!(!state.is_out_of_order(101.into()));
        assert_eq!(state.watermark, Some(100.into()));
    }
}
