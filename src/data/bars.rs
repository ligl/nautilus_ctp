//! Session-aligned windows for standard external trade-price bar subscriptions.

use std::collections::VecDeque;

use anyhow::{Context, Result, ensure};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::{Bar, BarSpecification, BarType},
    enums::{BarAggregation, PriceType},
    identifiers::InstrumentId,
    instruments::FuturesContract,
    types::{Price, Quantity},
};

use crate::{calendar::{ExchangeCalendar, TradingPhase}, common::enums::CtpExchange};

use super::{
    observation::{CounterChange, CounterObservation},
    periods::{CalendarPeriod, CalendarWindow},
    sessions::{SECOND, Session, TradingDay, Window},
    trade_snapshots::{Activity, CLOSE_DELAY, Observation},
};
#[cfg(test)]
use super::trade_snapshots::LEGACY_FIXTURE_MAX_SNAPSHOT_GAP;

// Historical unplanned fixtures use their own tail oracle. It is not
// a production phase-coverage or source-admission threshold.
#[cfg(test)]
const LEGACY_FIXTURE_TAIL_DISTANCE: u64 = SECOND;

pub(super) fn supports_instrument(instrument: InstrumentId) -> bool {
    let symbol = instrument.symbol.as_str();
    let product = symbol.trim_end_matches(|c: char| c.is_ascii_digit());
    instrument.venue == CtpExchange::Shfe.into()
        && product.len() < symbol.len()
        && ["rb", "hc", "bu"]
            .iter()
            .any(|supported| product.eq_ignore_ascii_case(supported))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BarPeriod {
    Intraday(u64),
    Calendar(CalendarPeriod),
}

pub(super) fn period(bar_type: BarType, instrument: InstrumentId) -> Result<BarPeriod> {
    ensure!(
        bar_type.instrument_id() == instrument
            && supports_instrument(instrument)
            && bar_type.is_standard()
            && bar_type.is_externally_aggregated(),
        "CTP requires an external bar for the configured SHFE rb, hc or bu contract"
    );
    let spec = bar_type.spec();
    ensure!(
        spec.price_type == PriceType::Last
            && matches!(
                spec.aggregation,
                BarAggregation::Minute
                    | BarAggregation::Hour
                    | BarAggregation::Day
                    | BarAggregation::Week
            ),
        "CTP requires a MINUTE, HOUR, DAY or WEEK LAST bar"
    );
    let checked =
        BarSpecification::new_checked(spec.step.get(), spec.aggregation, spec.price_type)?;
    Ok(match checked.aggregation {
        BarAggregation::Day => BarPeriod::Calendar(CalendarPeriod::Days(checked.step.get())),
        BarAggregation::Week => BarPeriod::Calendar(CalendarPeriod::Weeks(checked.step.get())),
        _ => BarPeriod::Intraday(
            u64::try_from(checked.timedelta().as_nanos()).context("CTP bar duration overflows")?,
        ),
    })
}

/// Publication latency budgets, not a completeness guarantee. The live
/// default is unchanged. Historical experiments can select other budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtpBarClosePolicy {
    ordinary_ns: u64,
    phase_end_ns: u64,
}

impl Default for CtpBarClosePolicy {
    fn default() -> Self {
        Self { ordinary_ns: CLOSE_DELAY, phase_end_ns: CLOSE_DELAY }
    }
}

impl CtpBarClosePolicy {
    pub fn from_millis(ordinary: u64, phase_end: u64) -> Result<Self> {
        Ok(Self {
            ordinary_ns: ordinary.checked_mul(1_000_000).context("Ordinary close budget overflow")?,
            phase_end_ns: phase_end.checked_mul(1_000_000).context("Phase close budget overflow")?,
        })
    }

    fn budget(self, period: BarPeriod, ends_at_phase_close: bool) -> u64 {
        match period {
            BarPeriod::Calendar(_) => CLOSE_DELAY,
            BarPeriod::Intraday(_) if ends_at_phase_close => self.phase_end_ns,
            BarPeriod::Intraday(_) => self.ordinary_ns,
        }
    }
}

/// Quantity accounting for projected Bar observations in the current
/// subscription instance. Not a raw feed completeness or exchange fill audit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CtpBarDiagnostics {
    pub published_quantity: u128,
    pub pending_quantity: u128,
    pub late_quantity: u128,
    pub unallocated_quantity: u128,
    pub invalidated_quantity: u128,
}

pub(super) struct BarSeries {
    bar_type: BarType,
    close_policy: CtpBarClosePolicy,
    diagnostics: CtpBarDiagnostics,
    period: BarPeriod,
    calendar_window: Option<CalendarWindow>,
    failed_plan: Option<(Date, String)>,
    // Latest observed window end and planned trading-time coordinate.
    // Exists even if there is not yet a price with which to seed OHLCV.
    progress: Option<CoverageProgress>,
    source_primed: bool,
    skip_opening_auction: bool,
    closed_through: u64,
    reference: Option<(Date, Price)>,
    // End times are strictly increasing. Only the newest pending window
    // can receive observations; the oldest is always the next to close.
    windows: VecDeque<(u64, Ohlcv)>,
}

struct CoverageProgress {
    end: u64,
    elapsed: u64,
    session: Session,
    timestamp: u64,
    // Sticky for this window, even when it has no OHLCV.
    incomplete: bool,
}

struct Ohlcv {
    open: Price,
    high: Price,
    low: Price,
    close: Price,
    volume: u64,
    last_observation_at: u64,
    // None is restricted to historical unplanned fixture aggregation.
    // A planned parent must actually reach its final continuous phase.
    planned_phase_end: Option<u64>,
    early_close_at: Option<u64>,
    clock_deadline: u64,
    day_extrema: Option<(Date, Price, Price)>,
}

impl BarSeries {
    pub(super) fn new(bar_type: BarType, period: BarPeriod) -> Self {
        Self {
            bar_type,
            close_policy: CtpBarClosePolicy::default(),
            diagnostics: CtpBarDiagnostics::default(),
            period,
            calendar_window: None,
            failed_plan: None,
            progress: None,
            source_primed: false,
            skip_opening_auction: false,
            closed_through: 0,
            reference: None,
            windows: VecDeque::new(),
        }
    }

    pub(super) fn with_close_policy(mut self, policy: CtpBarClosePolicy) -> Self {
        self.close_policy = policy;
        self
    }

    pub(super) fn diagnostics(&self) -> CtpBarDiagnostics {
        CtpBarDiagnostics {
            pending_quantity: self.windows.iter().map(|(_, window)| u128::from(window.volume)).sum(),
            ..self.diagnostics
        }
    }

    // Structural evidence for the streaming soak; never a production API.
    #[cfg(test)]
    pub(super) fn pending_storage(&self) -> (usize, usize) {
        (self.windows.len(), self.windows.capacity())
    }

    /// Admission belongs to each subscription, not to the shared counter.
    pub(super) fn admit_source(
        &mut self,
        observed: CounterObservation,
        observation: Option<Observation>,
    ) -> Option<Observation> {
        let was_primed = self.source_primed;
        if was_primed && observation.is_none() {
            self.observe_off_session(observed);
        }
        if !was_primed && let Some(current) = observed.current {
            self.source_primed = true;
            // The first trusted matching baseline may already contain
            // historical quantity. A zero baseline cannot: subsequently
            // verified matching increments belong to this subscription.
            self.skip_opening_auction = current.volume > 0
                && observed.phase.is_some_and(|phase| phase.phase == TradingPhase::AuctionMatching);
        }
        let mut observation = observation?;
        // A zero-volume matching baseline contains no historical trades.
        // It may establish an opening prefix for this subscription. Only
        // an actual positive auction carry-in risks importing quantity
        // observed before this subscription was primed.
        if !was_primed || (self.skip_opening_auction && observation.opening_auction.is_some()) {
            observation.activity = Activity::Rebase;
            observation.continuous_delta = None;
            observation.opening_prefix = false;
            observation.opening_auction = None;
            observation.day_extrema = None;
        }
        self.skip_opening_auction = false;
        // Rebase does not carry a continuous quantity into ingest_window.
        // Once this subscription has a trusted baseline, a direct known
        // increment rejected by the projection/admission must not disappear
        // from its diagnostics. Historical pre-baseline quantity and
        // discontinuous differences are outside this accounting step.
        if was_primed
            && matches!(observation.activity, Activity::Rebase)
            && let CounterChange::Delta(delta) = observed.change
        {
            self.diagnostics.invalidated_quantity += u128::from(delta.quantity);
        }
        Some(observation)
    }

    // Outside-session observations are not trades. A known positive
    // same-day increment across the phase edge is an explicit allocation
    // fault, whereas silence or unavailable turnover is not one.
    fn observe_off_session(&mut self, observed: CounterObservation) {
        let (Some(current), CounterChange::Delta(delta)) = (observed.current, observed.change) else {
            return;
        };
        if current.phase.is_some() || delta.quantity == 0 {
            // A zero interval is coverage evidence, not a finality marker.
            // Phase-ending windows retain the configured clock deadline.
            return;
        }
        self.diagnostics.unallocated_quantity += u128::from(delta.quantity);
        let Some(prior) = &self.progress else { return };
        if current.trading_day != prior.session.trading_day
            || delta.previous.trading_day != prior.session.trading_day
            || current.ts_event.as_u64() <= prior.session.end
            || delta.previous.ts_event.as_u64() < prior.timestamp
            // A direct unresolved increment can span the remaining
            // tail of an ordinary window as well as the phase end.
            // Once its left endpoint is beyond an ordinary window,
            // later off-session increments cannot affect that window.
            || (prior.end < prior.session.end
                && delta.previous.ts_event.as_u64() >= prior.end)
            || prior.incomplete
        {
            return;
        }
        let end = prior.end;
        // A parent spanning this recess also loses its coverage.
        // Preserve unrelated earlier windows and retired Bars.
        if end > self.closed_through {
            log::warn!("CTP bar {} cannot attribute {} off-session contracts in window ending at {end}",
                self.bar_type, delta.quantity);
            self.invalidate_current();
        }
    }

    pub(super) fn deadline(&self) -> Option<u64> {
        self.windows
            .front()
            .map(|(_, window)| {
                window.early_close_at.map_or(window.clock_deadline, |at| at.min(window.clock_deadline))
            })
    }

    pub(super) fn has_planned_window(&self, day: Date) -> bool {
        matches!(self.period, BarPeriod::Intraday(_))
            || self
                .calendar_window
                .as_ref()
                .is_some_and(|window| window.contains(day))
    }

    /// Retire all windows that were open or known incomplete when coverage
    /// was lost. Retain the publication boundary across native generations.
    pub(super) fn interrupt(&mut self) {
        let through = self.windows.back().map(|(end, _)| *end)
            .into_iter()
            .chain(self.progress.as_ref().map(|progress| progress.end))
            .max();
        if let Some(end) = through {
            self.closed_through = self.closed_through.max(end);
        }
        self.diagnostics.invalidated_quantity += self.windows.iter()
            .map(|(_, window)| u128::from(window.volume)).sum::<u128>();
        self.windows.clear();
        self.progress = None;
        self.reference = None;
        self.source_primed = false;
        self.skip_opening_auction = false;
    }

    #[cfg(test)]
    pub(super) fn ingest(&mut self, observation: Observation) {
        let Observation {
            session, timestamp, ..
        } = observation;
        let BarPeriod::Intraday(width) = self.period else {
            unreachable!("legacy aggregation only supports intraday bars")
        };
        let start = session.start + (timestamp - session.start) / width * width;
        let end = start + width;
        if end <= session.end {
            self.ingest_window(
                observation,
                Window {
                    start,
                    end,
                    elapsed: timestamp,
                    ends_at_phase_close: end == session.end,
                },
                false,
            );
        }
    }

    pub(super) fn ingest_on_day(&mut self, observation: Observation, plan: &TradingDay) {
        let BarPeriod::Intraday(width) = self.period else {
            unreachable!("intraday aggregation requires an intraday period")
        };
        if let Some(window) = plan.window(observation.session, observation.timestamp, width) {
            let rejected = self.reject_retired_or_late(&observation, window);
            // Trusted same-phase increments are sampled at their current
            // source coordinate, independent of period or elapsed silence.
            // Only the projection's genuinely unresolved cross-phase
            // increments invalidate affected windows.
            if let Activity::Unallocated { quantity, previous_session, previous_timestamp } = observation.activity {
                let previous = plan.window(previous_session, previous_timestamp, width);
                let first_end = previous.map_or(window.end, |previous| previous.end);
                self.invalidate_unallocated(first_end, window.end, quantity);
            }
            // A rejected right endpoint still supplies evidence that
            // earlier, not-yet-retired affected windows are incomplete.
            if !rejected {
                self.ingest_window(observation, window, true);
            } else {
                self.observe_retired_intraday(&observation, window);
            }
        }
    }

    /// A retired publication window can still contain newly admitted source
    /// endpoints after a discontinuity. Keep only coverage coordinates, never
    /// OHLCV, reference prices or a timer. Do not replace newer live progress.
    fn observe_retired_intraday(&mut self, observation: &Observation, window: Window) {
        if !self.source_primed
            || window.end > self.closed_through
            || matches!(observation.activity, Activity::Unallocated { .. })
            || self.progress.as_ref().is_some_and(|prior| {
                !prior.incomplete || prior.end > self.closed_through
                    || window.end < prior.end
                    || observation.timestamp < prior.timestamp
            })
        {
            return;
        }
        self.progress = Some(CoverageProgress {
            end: window.end,
            elapsed: window.elapsed,
            session: observation.session,
            timestamp: observation.timestamp,
            incomplete: true,
        });
    }

    pub(super) fn ingest_planned(
        &mut self,
        observation: Observation,
        plan: &TradingDay,
        calendar: &ExchangeCalendar,
        product: &str,
        instrument: &FuturesContract,
    ) -> Result<()> {
        let BarPeriod::Calendar(period) = self.period else {
            self.ingest_on_day(observation, plan);
            return Ok(());
        };
        let day = observation.session.trading_day;
        if self
            .calendar_window
            .as_ref()
            .is_none_or(|window| !window.contains(day))
        {
            if let Some((failed_day, reason)) = &self.failed_plan
                && *failed_day == day
            {
                anyhow::bail!("{reason}");
            }
            match CalendarWindow::new(period, day, calendar, product, instrument) {
                Ok(window) => {
                    self.calendar_window = Some(window);
                    self.failed_plan = None;
                }
                Err(error) => {
                    self.failed_plan = Some((day, format!("{error:#}")));
                    return Err(error);
                }
            }
        }
        let window = self
            .calendar_window
            .as_ref()
            .unwrap()
            .window(observation.session, observation.timestamp)?;
        let rejected = self.reject_retired_or_late(&observation, window);
        if let Activity::Unallocated { quantity, .. } = observation.activity {
            // Both endpoints are within the same business day. The calendar
            // window's total is known, but its sampled OHLC/coverage is not.
            self.invalidate_unallocated(window.end, window.end, quantity);
        }
        if !rejected {
            self.ingest_window(observation, window, true);
        }
        Ok(())
    }

    // For an existing pending window the runtime owns admission: Live
    // drains the reserved FIFO prefix before retirement, Replay admits the
    // equal-time receipt prefix before closing. Do not apply a second wall
    // deadline to an observation already admitted by that runtime.
    //
    // Empty windows do not schedule timers. Derive their retirement lazily
    // from receipt time (not worker processing time); equality is admitted.
    fn reject_retired_or_late(&mut self, observation: &Observation, window: Window) -> bool {
        let end = window.end;
        let deadline = end.saturating_add(self.close_policy.budget(self.period, window.ends_at_phase_close));
        let pending = self.windows.back().is_some_and(|(window_end, _)| *window_end == end);
        let rejected = end <= self.closed_through
            || self.progress.as_ref().is_some_and(|previous| end < previous.end)
            || (!pending && observation.received.as_u64() > deadline);
        if rejected {
            match observation.activity {
                Activity::Trade { quantity, .. } => self.diagnostics.late_quantity += u128::from(quantity),
                // Unallocated is counted once by invalidate_unallocated,
                // independently of the right endpoint's admission.
                Activity::Unallocated { .. } => {},
                _ => {}
            }
            if let Some(auction) = observation.opening_auction {
                self.diagnostics.late_quantity += u128::from(auction.quantity);
            }
            if let Activity::Trade { quantity, .. } | Activity::Unallocated { quantity, .. } = observation.activity {
                log::warn!("CTP bar {} rejected observed {quantity} contracts for retired or late window ending at {end}, receipt={}",
                    self.bar_type, observation.received);
            }
            if let Some(auction) = observation.opening_auction {
                log::warn!("CTP bar {} rejected {} auction contracts for retired or late window ending at {end}",
                    self.bar_type, auction.quantity);
            }
        }
        rejected
    }

    fn invalidate_unallocated(&mut self, first_end: u64, end: u64, quantity: u64) {
        // Pending earlier windows that could contain part of this increment
        // cannot be finalized as complete. Already published windows remain
        // immutable; their tail-evidence contract is addressed in P3.4.
        self.diagnostics.unallocated_quantity += u128::from(quantity);
        let mut discarded = 0_u128;
        self.windows.retain(|(window_end, window)| {
            let keep = *window_end < first_end || *window_end > end;
            if !keep { discarded += u128::from(window.volume); }
            keep
        });
        self.diagnostics.invalidated_quantity += discarded;
        // If the right endpoint was rejected, ingest_window will not
        // run. Preserve sticky invalidity for existing affected progress.
        if let Some(progress) = self.progress.as_mut()
            && (first_end..=end).contains(&progress.end)
        {
            progress.incomplete = true;
        }
        // An admitted new right window is invalidated by ingest_window.
        log::trace!(
            "CTP bar {} cannot attribute {quantity} contracts across windows {first_end}..={end}",
            self.bar_type
        );
    }

    fn ingest_window(&mut self, observation: Observation, window: Window, planned: bool) {
        let Observation {
            session,
            timestamp,
            activity,
            continuous_delta,
            opening_prefix,
            mut opening_auction,
            day_extrema,
            received,
        } = observation;
        let Window {
            start,
            end,
            elapsed,
            ends_at_phase_close,
        } = window;
        let clock_deadline = end.saturating_add(self.close_policy.budget(self.period, ends_at_phase_close));
        if end <= self.closed_through
            || self.progress.as_ref().is_some_and(|previous| end < previous.end)
        {
            return;
        }
        // A verified auction and its direct positive or known-zero
        // following delta cover the opening prefix under the sampled Bar
        // contract. Only a window containing the open can own the auction
        // and the entire positive delta. Zero can establish a later prefix
        // without moving the auction volume forward.
        let auction_prefix = planned && opening_prefix
            && matches!(activity, Activity::Trade { .. } | Activity::NoTrade);
        let unresolved_auction = auction_prefix && start > session.start
            && matches!(activity, Activity::Trade { .. });
        if planned && start > session.start
            && let Some(auction) = opening_auction.take()
        {
            self.diagnostics.invalidated_quantity += u128::from(auction.quantity);
            log::trace!(
                "CTP bar {} cannot carry {} auction contracts into later window ending at {end}",
                self.bar_type, auction.quantity,
            );
        }
        if planned {
            match activity {
                Activity::Trade { price, .. } => {
                    self.reference = Some((session.trading_day, price))
                }
                Activity::Rebase | Activity::Unallocated { .. } => self.reference = None,
                Activity::NoTrade => {
                    if let Some(trade) = opening_auction {
                        self.reference = Some((session.trading_day, trade.price));
                    }
                }
            }
        }
        let incomplete = self.progress.as_ref()
            .is_some_and(|prior| prior.end == end && prior.incomplete);
        let previous = self.progress.replace(CoverageProgress {
            end, elapsed, session, timestamp, incomplete,
        });
        // The producer supplies qualified no-trade interval evidence
        // (known zero amount, or direct adjacent no-auction zero quantity
        // without an explicit amount conflict). Require this subscription's
        // own matching admitted endpoint as well.
        let direct_bridge = planned
            && opening_auction.is_none()
            && previous.as_ref().zip(continuous_delta).is_some_and(|(prior, evidence)| {
                prior.session == evidence.previous_session
                    && prior.session.trading_day == session.trading_day
                    && prior.timestamp == evidence.previous_timestamp
                    && timestamp >= prior.timestamp
                    && elapsed >= prior.elapsed
            });
        let zero_bridge = direct_bridge && matches!(activity, Activity::NoTrade);
        let same_window = previous.as_ref().filter(|previous| previous.end == end);
        // Positive increments from the exact prior close can be sampled
        // only if the entire right-phase prefix fits this period's window.
        // Require this subscription's own admitted left endpoint.
        let cross_phase_positive = planned
            && matches!(activity, Activity::Trade { .. })
            && continuous_delta.is_some_and(|evidence| evidence.previous_session != session);
        let reopen_bridge = cross_phase_positive && direct_bridge
            && start <= session.start
            && previous.as_ref().is_some_and(|prior| prior.timestamp == prior.session.end);
        let unresolved_reopen = cross_phase_positive
            && (!reopen_bridge || (same_window.is_none() && start != session.start));
        // A later window in an already observed continuous phase does
        // not require its own near-start snapshot. The observation
        // projection has validated the counter interval and samples the
        // positive quantity at its current coordinate. Without a prefix
        // proof, require the window's opening coordinate, including an
        // earlier source coordinate mapped to that opening by the plan.
        // Rebase still invalidates the first subscription/reconnect window.
        let continuous_prefix = planned
            && matches!(self.period, BarPeriod::Intraday(_))
            && previous.as_ref().is_some_and(|prior| {
                prior.end < end && prior.session == session && prior.timestamp <= timestamp
                    // A retired incomplete window supplies only a source
                    // endpoint, not coverage of the window itself. Require
                    // the direct admitted counter interval to use that endpoint.
                    && (!(prior.incomplete && prior.end <= self.closed_through) || direct_bridge)
            });
        let missing_start = if planned {
            same_window.is_none()
                && timestamp > start
                && !continuous_prefix
                // An opening prefix cannot establish a missing earlier
                // business day or earlier part of a larger calendar window.
                && !(auction_prefix && start >= session.start)
                && !(reopen_bridge && start == session.start)
                && !(zero_bridge && previous.as_ref().is_some_and(|prior| prior.timestamp < start))
        } else {
            // Historical non-calendar test fixture only.
            previous.is_none() && self.closed_through == 0 && timestamp >= start.saturating_add(SECOND)
        };
        let lost_coverage = planned && same_window.is_some_and(|prior| {
            if elapsed < prior.elapsed {
                return true;
            }
            // Normal silence within one continuous phase is not loss of
            // coverage. Explicit Rebase/Unallocated still invalidate.
            if zero_bridge || prior.session == session {
                return false;
            }
            // Without direct no-trade evidence, an observation before
            // the left close does not establish the remaining interval.
            // Require the actual observed close and open coordinates
            // (or the qualified positive reopen bridge), and adjacent
            // compressed coordinates.
            // This is a sampled-endpoint contract, not proof of all fills.
            let next_start = elapsed.checked_sub(timestamp - session.start);
            prior.timestamp != prior.session.end
                || (!reopen_bridge && timestamp != session.start)
                || next_start != Some(prior.elapsed)
        });
        let projected_quantity = match activity {
            Activity::Trade { quantity, .. } => u128::from(quantity),
            _ => 0,
        } + opening_auction.map_or(0, |auction| u128::from(auction.quantity));
        if unresolved_reopen || unresolved_auction {
            self.diagnostics.unallocated_quantity += projected_quantity;
            self.invalidate_current();
            log::trace!(
                "CTP bar {} cannot allocate {projected_quantity} contracts from the opening prefix to window ending at {end}",
                self.bar_type
            );
            return;
        }
        if matches!(activity, Activity::Rebase | Activity::Unallocated { .. })
            || missing_start
            || lost_coverage
        {
            self.diagnostics.invalidated_quantity += projected_quantity;
            self.invalidate_current();
            log::trace!(
                "CTP bar {} has incomplete coverage for window ending at {end}",
                self.bar_type
            );
            return;
        }
        if incomplete {
            self.diagnostics.invalidated_quantity += projected_quantity;
            return;
        }
        // A valid later-window observation advances the ordered local
        // stream, not an exchange watermark. Arm the previous ordinary
        // window no earlier than its end and no earlier than this receipt.
        // Do this even when the new window is empty. A Rebase, unresolved
        // phase transition or invalid window above is not early evidence.
        if planned
            && previous.as_ref().is_some_and(|prior| {
                prior.session == session && prior.end < end && !prior.incomplete
            })
            && let Some((pending_end, pending)) = self.windows.back_mut()
            && *pending_end < end
            && matches!(self.period, BarPeriod::Intraday(_))
            && pending.planned_phase_end.is_some_and(|phase_end| *pending_end < phase_end)
            && pending.early_close_at.is_none()
        {
            pending.early_close_at = Some((*pending_end).max(received.as_u64()));
        }
        // WH6's sparse series has no Bar for a zero-trade window.
        // Keep its coverage progress, but allocate OHLCV only for a trade
        // (including an admitted opening auction). No carried-price seed.
        if self.windows.back().is_none_or(|(last_end, _)| *last_end != end) {
            let seed = opening_auction.map(|trade| trade.price).or_else(|| match activity {
                Activity::Trade { price, .. } => Some(price),
                Activity::NoTrade | Activity::Rebase | Activity::Unallocated { .. } => None,
            });
            let Some(price) = seed else { return };
            debug_assert!(self.windows.back().is_none_or(|(last_end, _)| *last_end < end));
            self.windows.push_back((end, Ohlcv::new(price, timestamp)));
        }
        let (_, window) = self.windows.back_mut().expect("current pending window");
        if let Some(trade) = opening_auction
            && !window.add_trade(trade.price, trade.quantity, timestamp)
        {
            self.diagnostics.invalidated_quantity += projected_quantity;
            self.invalidate_overflow(end);
            return;
        }
        window.last_observation_at = timestamp;
        if let Activity::Trade { price, quantity } = activity
            && !window.add_trade(price, quantity, timestamp)
        {
            // The auction (if present) is already in the pending volume.
            if let Activity::Trade { quantity, .. } = activity {
                self.diagnostics.invalidated_quantity += u128::from(quantity);
            }
            self.invalidate_overflow(end);
            return;
        }
        window.planned_phase_end = planned.then_some(session.end);
        window.clock_deadline = clock_deadline;
        if matches!(self.period, BarPeriod::Calendar(_))
            && let Some((low, high)) = day_extrema
            // The producer checks the raw LastPrice. A zero-delta snapshot
            // cannot replace this consumer's independently observed trade
            // reference or establish a new daily price range around a
            // different, unobserved price.
            && self.reference.is_some_and(|(day, price)| {
                day == session.trading_day && low <= price && price <= high
            })
            && window.volume > 0
        {
            let previous = window.day_extrema.replace((session.trading_day, low, high));
            // Commit each business day's latest valid range once. A later
            // snapshot may correct an earlier range within the same day.
            if let Some((previous_day, previous_low, previous_high)) = previous
                && previous_day != session.trading_day
            {
                window.low = window.low.min(previous_low);
                window.high = window.high.max(previous_high);
            }
        }
    }

    fn invalidate_current(&mut self) {
        let progress = self.progress.as_mut().expect("current window progress");
        progress.incomplete = true;
        if self.windows.back().is_some_and(|(end, _)| *end == progress.end) {
            if let Some((_, window)) = self.windows.pop_back() {
                self.diagnostics.invalidated_quantity += u128::from(window.volume);
            }
        }
    }

    fn invalidate_overflow(&mut self, end: u64) {
        self.invalidate_current();
        log::warn!("CTP bar {} quantity exceeds u64 for window ending at {end}", self.bar_type);
    }

    #[cfg(test)]
    pub(super) fn close(
        &mut self,
        now: UnixNanos,
        instrument: &FuturesContract,
    ) -> Result<Option<Bar>> {
        self.close_at(now, now, instrument)
    }

    /// Eligibility is fixed at the FIFO cutoff; ts_init remains the actual
    /// publication time. A later deadline requires a new cutoff.
    pub(super) fn close_at(
        &mut self,
        cutoff: UnixNanos,
        now: UnixNanos,
        instrument: &FuturesContract,
    ) -> Result<Option<Bar>> {
        #[cfg(test)]
        let legacy_tail = Some(LEGACY_FIXTURE_TAIL_DISTANCE);
        #[cfg(not(test))]
        let legacy_tail = None;
        self.close_inner(cutoff, now, instrument, legacy_tail)
    }

    // The old non-calendar fixture tests are not evidence for the live
    // profile. Keep their historical behavior isolated during migration.
    #[cfg(test)]
    pub(super) fn close_legacy_fixture(
        &mut self,
        now: UnixNanos,
        instrument: &FuturesContract,
    ) -> Result<Option<Bar>> {
        self.close_inner(now, now, instrument, Some(LEGACY_FIXTURE_MAX_SNAPSHOT_GAP))
    }

    fn close_inner(
        &mut self,
        cutoff: UnixNanos,
        now: UnixNanos,
        instrument: &FuturesContract,
        legacy_tail: Option<u64>,
    ) -> Result<Option<Bar>> {
        if self.deadline().is_none_or(|at| cutoff.as_u64() < at) {
            return Ok(None);
        }
        let (end, window) = self
            .windows
            .pop_front()
            .expect("the deadline belongs to a window");
        self.closed_through = self.closed_through.max(end);
        if window.volume == 0 {
            return Ok(None);
        }
        // Silence inside the final observed phase is not a defect,
        // even at the actual session close. A parent with an entirely
        // unobserved final phase/day is a different coverage problem.
        let complete = match window.planned_phase_end {
            Some(phase_end) => end <= phase_end,
            None => legacy_tail.is_some_and(|budget| {
                window.last_observation_at >= end.saturating_sub(budget)
            }),
        };
        if !complete {
            self.diagnostics.invalidated_quantity += u128::from(window.volume);
            log::trace!(
                "CTP bar {} has incomplete final-phase or legacy coverage at {end}",
                self.bar_type
            );
            return Ok(None);
        }
        let (low, high) = window
            .day_extrema
            .map_or((window.low, window.high), |(_, low, high)| {
                (window.low.min(low), window.high.max(high))
            });
        let result = (|| -> Result<Bar> {
            Ok(Bar::new_checked(
                self.bar_type,
                window.open,
                high,
                low,
                window.close,
                Quantity::from_decimal_dp(window.volume.into(), instrument.size_precision)?,
                end.into(),
                now,
            )?)
        })();
        match result {
            Ok(bar) => {
                self.diagnostics.published_quantity += u128::from(window.volume);
                Ok(Some(bar))
            }
            Err(error) => {
                self.diagnostics.invalidated_quantity += u128::from(window.volume);
                Err(error)
            }
        }
    }
}

impl Ohlcv {
    fn add_trade(&mut self, price: Price, quantity: u64, timestamp: u64) -> bool {
        let Some(volume) = self.volume.checked_add(quantity) else {
            return false;
        };
        // The first admitted trade determines the opening price.
        if self.volume == 0 {
            *self = Self::new(price, timestamp);
        }
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.volume = volume;
        true
    }

    fn new(price: Price, timestamp: u64) -> Self {
        Self {
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 0,
            last_observation_at: timestamp,
            planned_phase_end: None,
            early_close_at: None,
            clock_deadline: 0,
            day_extrema: None,
        }
    }
}
