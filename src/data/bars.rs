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
    trade_snapshots::{Activity, CLOSE_DELAY, MAX_SNAPSHOT_GAP, Observation},
};

// Candidate tail-evidence budget for the SHFE sampled-price profile.
// This is not the inter-snapshot gap or the publication grace period.
const MAX_TAIL_DISTANCE: u64 = SECOND;

// RB2701/WH6 recorded ordinary-boundary comparisons support an interval
// from boundary-2s through boundary+0.5s, including skipped half-second
// samples. This allocation profile is not the standalone tail budget or
// a permission to bridge a recess. Wider positive gaps remain unallocated.
const MAX_BOUNDARY_PRE_DISTANCE: u64 = 2 * SECOND;
const MAX_BOUNDARY_DELTA_GAP: u64 = 5 * SECOND / 2;

fn ordinary_boundary_trade(previous: u64, current: u64, boundary: u64) -> bool {
    previous >= boundary.saturating_sub(MAX_BOUNDARY_PRE_DISTANCE)
        && current >= boundary.saturating_sub(SECOND / 2)
        && current < boundary.saturating_add(SECOND)
        && current.checked_sub(previous).is_some_and(|gap| gap <= MAX_BOUNDARY_DELTA_GAP)
}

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

pub(super) struct BarSeries {
    bar_type: BarType,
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
    covered_through: u64,
    ordinary_planned_close: bool,
    day_extrema: Option<(Date, Price, Price)>,
}

impl BarSeries {
    pub(super) fn new(bar_type: BarType, period: BarPeriod) -> Self {
        Self {
            bar_type,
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

    /// Admission belongs to each subscription, not to the shared counter.
    pub(super) fn admit_source(
        &mut self,
        observed: CounterObservation,
        observation: Option<Observation>,
        received: UnixNanos,
    ) -> Option<Observation> {
        let was_primed = self.source_primed;
        if was_primed && observation.is_none() {
            self.prove_phase_close(observed, received);
        }
        if observed.current.is_some() {
            self.source_primed = true;
        }
        if !was_primed && observed.phase.is_some_and(|phase| phase.phase == TradingPhase::AuctionMatching) {
            self.skip_opening_auction = true;
        }
        let mut observation = observation?;
        if !was_primed || (self.skip_opening_auction && observation.opening_auction.is_some()) {
            observation.activity = Activity::Rebase;
            observation.continuous_delta = None;
            observation.opening_auction = None;
            observation.day_extrema = None;
        }
        self.skip_opening_auction = false;
        Some(observation)
    }

    // A raw snapshot after a planned phase can prove zero trades through
    // its close without itself becoming a trade or a located observation.
    // Only the matching pending window may use this evidence. In particular,
    // do not move progress.timestamp or claim a continuous-phase sample at
    // the synthetic close, and do not repair a window that already failed.
    fn prove_phase_close(&mut self, observed: CounterObservation, received: UnixNanos) {
        let (Some(current), CounterChange::Delta(delta)) = (observed.current, observed.change) else {
            return;
        };
        let Some(phase) = delta.previous.phase.filter(|phase| phase.is_continuous()) else {
            return;
        };
        if current.phase.is_some()
            || current.trading_day != phase.trading_day
            || delta.previous.trading_day != phase.trading_day
            || current.ts_event <= phase.end
            || delta.previous.ts_event > phase.end
            || delta.quantity != 0
            || delta.turnover != Some(rust_decimal::Decimal::ZERO)
        {
            return;
        }
        let end = phase.end.as_u64();
        if received.as_u64() < end || received.as_u64() >= end.saturating_add(CLOSE_DELAY) {
            return;
        }
        let Some(prior) = &self.progress else { return };
        if prior.incomplete || prior.end != end
            || prior.session.start != phase.start.as_u64()
            || prior.session.end != end
            || prior.session.trading_day != phase.trading_day
            || prior.timestamp != delta.previous.ts_event.as_u64()
        {
            return;
        }
        if let Some((pending_end, window)) = self.windows.back_mut()
            && *pending_end == end
            && window.covered_through == prior.timestamp
        {
            window.covered_through = end;
        }
    }

    pub(super) fn deadline(&self) -> Option<u64> {
        self.windows
            .front()
            .map(|(end, _)| end.saturating_add(CLOSE_DELAY))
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
                },
                false,
            );
        }
    }

    pub(super) fn ingest_on_day(&mut self, mut observation: Observation, plan: &TradingDay) {
        let BarPeriod::Intraday(width) = self.period else {
            unreachable!("intraday aggregation requires an intraday period")
        };
        if let Some(window) = plan.window(observation.session, observation.timestamp, width) {
            if self.reject_retired_or_late(&observation, window.end) {
                return;
            }
            // A positive sampled increment is not proof of its allocation
            // across an arbitrary gap at a Bar boundary. Keep the existing
            // SHFE near-boundary candidate, but reject a wider interval that
            // straddles this particular series' windows. Larger windows may
            // contain both endpoints and remain eligible independently.
            if let Activity::Trade { quantity, .. } = observation.activity
                && let Some(evidence) = observation.continuous_delta
                // With a direct same-session interval, a previous source
                // timestamp at or after this window's start cannot belong
                // to an earlier window. Earlier timestamps still require
                // the exact half-second/session-close mapping.
                && evidence.previous_timestamp < window.start
                && let Some(prior) = plan.window(observation.session, evidence.previous_timestamp, width)
                && prior.end < window.end
                && (prior.end != window.start
                    || !ordinary_boundary_trade(evidence.previous_timestamp, observation.timestamp, window.start))
            {
                observation.activity = Activity::Unallocated {
                    quantity,
                    previous_session: observation.session,
                    previous_timestamp: evidence.previous_timestamp,
                };
                observation.continuous_delta = None;
                self.invalidate_unallocated(prior.end, window.end, quantity);
            } else if let Activity::Unallocated { quantity, previous_session, previous_timestamp } = observation.activity {
                let previous = plan.window(previous_session, previous_timestamp, width);
                let first_end = previous.map_or(window.end, |previous| previous.end);
                self.invalidate_unallocated(first_end, window.end, quantity);
            }
            self.ingest_window(observation, window, true);
        }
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
        if self.reject_retired_or_late(&observation, window.end) {
            return Ok(());
        }
        if let Activity::Unallocated { quantity, .. } = observation.activity {
            // Both endpoints are within the same business day. The calendar
            // window's total is known, but its sampled OHLC/coverage is not.
            self.invalidate_unallocated(window.end, window.end, quantity);
        }
        self.ingest_window(observation, window, true);
        Ok(())
    }

    // Transitional deadline policy: retain the existing exclusive 2s cutoff,
    // but apply it to the assigned BarType window, not to a shared minute.
    // The publication/FIFO refactor will replace this receipt-time test
    // with the runtime admission boundary. Never mutate retired windows.
    fn reject_retired_or_late(&self, observation: &Observation, end: u64) -> bool {
        let rejected = end <= self.closed_through
            || observation.received.as_u64() >= end.saturating_add(CLOSE_DELAY)
            || self.progress.as_ref().is_some_and(|previous| end < previous.end);
        if rejected {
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
        self.windows.retain(|(window_end, _)| *window_end < first_end || *window_end > end);
        // The current window is marked incomplete by ingest_window.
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
            opening_auction,
            day_extrema,
            ..
        } = observation;
        let Window {
            start,
            end,
            elapsed,
        } = window;
        if end <= self.closed_through
            || self.progress.as_ref().is_some_and(|previous| end < previous.end)
        {
            return;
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
        // Exact counter endpoints with known zero quantity AND turnover
        // establish a no-trade interval independently of its duration.
        // The producer excludes auction, discontinuity and unknown amount;
        // require this subscription's own matching admitted endpoint too.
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
        // A direct zero interval or a positive interval admitted under
        // the ordinary-boundary sampling profile may complete the preceding
        // pending tail. The positive quantity belongs solely to the new
        // window; never change the preceding window's price or volume.
        // Require its own matching, still-pending coverage endpoint.
        if planned
            && opening_auction.is_none()
            && let (Some(prior), Some(evidence)) = (previous.as_ref(), continuous_delta)
            && prior.end == start
            && prior.end < end
            && prior.session == session
            && prior.timestamp == evidence.previous_timestamp
            && (zero_bridge
                || (matches!(activity, Activity::Trade { .. })
                    && ordinary_boundary_trade(prior.timestamp, timestamp, start)))
            && timestamp >= prior.timestamp
            && timestamp >= start.saturating_sub(SECOND)
            // A known zero-volume AND zero-turnover interval has no trade
            // to allocate to either side. Its right endpoint need not fit
            // the positive-trade near-boundary profile; it only has to be
            // received before the preceding pending window's cutoff.
            && (zero_bridge || timestamp < start.saturating_add(SECOND))
            && elapsed >= prior.elapsed
            && (zero_bridge || elapsed - prior.elapsed <= MAX_SNAPSHOT_GAP)
            && evidence.received.as_u64() < prior.end.saturating_add(CLOSE_DELAY)
            && let Some((pending_end, pending)) = self.windows.back_mut()
            && *pending_end == prior.end
            && pending.covered_through == prior.timestamp
        {
            pending.covered_through = timestamp.min(prior.end);
        }
        let same_window = previous.as_ref().filter(|previous| previous.end == end);
        // A later window in an already observed continuous phase does
        // not require its own near-start snapshot. The observation
        // projection has validated the counter interval; cross-window
        // positive ambiguity is handled before ingestion. The initial
        // subscription/reconnect window and phase transitions retain
        // their existing admission checks.
        let continuous_prefix = planned
            && matches!(self.period, BarPeriod::Intraday(_))
            && previous.as_ref().is_some_and(|prior| {
                prior.end < end && prior.session == session && prior.timestamp <= timestamp
            });
        let missing_start = if planned {
            same_window.is_none()
                && timestamp >= start.saturating_add(SECOND)
                && !continuous_prefix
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
            if elapsed - prior.elapsed > MAX_SNAPSHOT_GAP {
                return true;
            }
            // Without direct no-trade evidence, compressed trading time removes planned recesses, not missing
            // observations at their edges. Require both phase endpoints and
            // equality of the planned coordinates at the join (no skipped phase).
            let prior_end = prior.elapsed.checked_add(prior.session.end - prior.timestamp);
            let next_start = elapsed.checked_sub(timestamp - session.start);
            prior.timestamp < prior.session.end.saturating_sub(MAX_TAIL_DISTANCE)
                || timestamp >= session.start.saturating_add(SECOND)
                || prior_end.is_none()
                || prior_end != next_start
        });
        if matches!(activity, Activity::Rebase | Activity::Unallocated { .. })
            || missing_start
            || lost_coverage
        {
            self.invalidate_current();
            log::trace!(
                "CTP bar {} has incomplete coverage for window ending at {end}",
                self.bar_type
            );
            return;
        }
        if incomplete {
            return;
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
            self.invalidate_overflow(end);
            return;
        }
        window.covered_through = timestamp;
        if let Activity::Trade { price, quantity } = activity
            && !window.add_trade(price, quantity, timestamp)
        {
            self.invalidate_overflow(end);
            return;
        }
        // A normal intraday close inside the current continuous phase
        // needs no trailing snapshot. Keep phase-end, calendar and legacy
        // contracts separate until their edge semantics are migrated.
        window.ordinary_planned_close = planned
            && matches!(self.period, BarPeriod::Intraday(_))
            && end < session.end;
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
            self.windows.pop_back();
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
        self.close_with_tail_budget(cutoff, now, instrument, MAX_TAIL_DISTANCE)
    }

    // The old non-calendar fixture tests are not evidence for the live
    // profile. Keep their historical behavior isolated during migration.
    #[cfg(test)]
    pub(super) fn close_legacy_fixture(
        &mut self,
        now: UnixNanos,
        instrument: &FuturesContract,
    ) -> Result<Option<Bar>> {
        self.close_with_tail_budget(now, now, instrument, MAX_SNAPSHOT_GAP)
    }

    fn close_with_tail_budget(
        &mut self,
        cutoff: UnixNanos,
        now: UnixNanos,
        instrument: &FuturesContract,
        tail_budget: u64,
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
        if !window.ordinary_planned_close
            && window.covered_through < end.saturating_sub(tail_budget)
        {
            log::trace!(
                "CTP bar {} lacks observations near its close at {end}",
                self.bar_type
            );
            return Ok(None);
        }
        let (low, high) = window
            .day_extrema
            .map_or((window.low, window.high), |(_, low, high)| {
                (window.low.min(low), window.high.max(high))
            });
        Ok(Some(Bar::new_checked(
            self.bar_type,
            window.open,
            high,
            low,
            window.close,
            Quantity::from_decimal_dp(window.volume.into(), instrument.size_precision)?,
            end.into(),
            now,
        )?))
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
            covered_through: timestamp,
            ordinary_planned_close: false,
            day_extrema: None,
        }
    }
}
