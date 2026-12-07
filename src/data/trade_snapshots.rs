//! Normalize one CTP cumulative market-data stream into observed trade increments.

use anyhow::{Context, Result};
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{
    data::TradeTick,
    enums::AggressorSide,
    identifiers::TradeId,
    instruments::FuturesContract,
    types::{Price, Quantity},
};
use rust_decimal::Decimal;

use crate::calendar::{ExchangeCalendar, TradingPhase};

use super::{
    TimedSnapshot, validated_price,
    observation::{CounterChange, CounterObservation},
    sessions::{MINUTE, SECOND, Session, TradingDay},
};

pub(super) const CLOSE_DELAY: u64 = 2 * SECOND;
// Historical, non-calendar fixtures only. This is not a native feed rule.
#[cfg(test)]
pub(super) const LEGACY_FIXTURE_MAX_SNAPSHOT_GAP: u64 = MINUTE;

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub session: Session,
    pub timestamp: u64,
    pub received: UnixNanos,
    pub activity: Activity,
    pub continuous_delta: Option<ContinuousDeltaEvidence>,
    // The first business-day opening prefix can be established even
    // when the verified matching quantity is zero.
    pub opening_prefix: bool,
    pub opening_auction: Option<AuctionTrade>,
    pub day_extrema: Option<(Price, Price)>,
}

/// Same-business-day counter interval. A NoTrade interval is included
/// if its turnover difference is known zero, or for a direct adjacent
/// continuous-phase recess without an auction, if the quantity is zero
/// and neither amount endpoint is explicitly contradicted. An off-session
/// chain may carry this qualified zero evidence link by link.
/// Positive intervals always require direct endpoints.
/// A positive interval may cross adjacent continuous phases only from the
/// observed left close without an intervening matching auction. Its origin
/// lets each Bar period decide whether the right interval fits its window.
/// A same-phase positive Trade interval retains its origin as counter
/// evidence, not as a separate allocation rule.
/// A planned same-phase positive interval has no elapsed-time limit:
/// the observed quantity is sampled at LastPrice, not reconstructed fills.
#[derive(Clone, Copy)]
pub(super) struct ContinuousDeltaEvidence {
    pub previous_session: Session,
    pub previous_timestamp: u64,
}

#[derive(Clone, Copy)]
pub(super) struct AuctionTrade {
    pub price: Price,
    pub quantity: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Activity {
    Rebase,
    NoTrade,
    Trade { price: Price, quantity: u64 },
    /// Known same-day cumulative difference, but the price path and
    /// attribution across a planned recess cannot be established.
    Unallocated {
        quantity: u64,
        previous_session: Session,
        previous_timestamp: u64,
    },
}

#[derive(Default)]
pub(super) struct TradeTicks {
    primed: bool,
}

impl TradeTicks {
    pub(super) fn request_rebase(&mut self) {
        self.primed = false;
    }

    pub(super) fn consume(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observed: CounterObservation,
        auction: Option<AuctionTrade>,
        instrument: &FuturesContract,
    ) -> Result<Option<TradeTick>> {
        let Some(current) = observed.current else {
            return Ok(None);
        };
        if !std::mem::replace(&mut self.primed, true) {
            return Ok(None);
        }
        let ordinary = || {
            let CounterChange::Delta(delta) = observed.change else { return None };
            if delta.quantity == 0 {
                return None;
            }
            let current_phase = current.phase?;
            let previous_phase = delta.previous.phase?;
            // Same-phase cumulative observations remain valid through normal
            // silence; actual interruptions never produce CounterChange::Delta.
            let same_continuous_phase = previous_phase == current_phase
                && current_phase.is_continuous();
            // Adjacent matching and continuous phases contain no intervening
            // non-trading interval. A trusted delta can be sampled at the
            // current coordinate regardless of silence duration. This does
            // not identify the matching/continuous split or actual fills.
            let auction_to_open = previous_phase.phase == TradingPhase::AuctionMatching
                && current_phase.is_continuous()
                && previous_phase.trading_day == current_phase.trading_day
                && previous_phase.end == current_phase.start;
            if !same_continuous_phase && !auction_to_open {
                return None;
            }
            Some((snapshot.trade_price()?, delta.quantity))
        };
        let trade = match observed.phase.map(|phase| phase.phase) {
            Some(TradingPhase::AuctionMatching) => auction.map(|trade| (trade.price, trade.quantity)),
            Some(TradingPhase::Continuous) => ordinary(),
            _ => None,
        };
        let Some((price, quantity)) = trade else { return Ok(None) };
        let size = Quantity::from_decimal_dp(quantity.into(), instrument.size_precision)?;
        let id = TradeId::new_checked(format!("CTP-{:x}-{:x}", current.ts_event.as_u64(), current.volume))?;
        Ok(Some(TradeTick::new_checked(
            instrument.id, price, size, AggressorSide::NoAggressor,
            id, current.ts_event, snapshot.raw.received,
        )?))
    }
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
    let price = snapshot.trade_price().filter(|_| quantity > 0)?;
    let amount = price.as_decimal().checked_mul(Decimal::from(quantity))?
        .checked_mul(instrument.multiplier.as_decimal())?;
    (turnover_delta == Some(amount)).then_some(AuctionTrade { price, quantity })
}

// A carried zero-counter proof may join only adjacent continuous phases
// of the same business day, without an intervening opening auction.
fn plan_zero_recess_bridge(plan: Option<&TradingDay>, last: LocatedSample, session: Session) -> bool {
    !last.auction && last.session.trading_day == session.trading_day
        && plan.is_some_and(|plan| plan.adjacent(last.session, session)
            && !plan.has_opening_auction(session))
}

/// Bar-specific phase and attribution state. Does not own cumulative counters.
#[derive(Default)]
pub(super) struct BarObservations {
    last: Option<LocatedSample>,
    // Right endpoint of a directly evidenced zero-counter chain from
    // last through off-session snapshots. This is NOT a located sample.
    off_session_zero: Option<UnixNanos>,
    // The compiled calendar is immutable for this market. Cache both
    // outcomes by business day; an unsupported plan is not retryable
    // on every snapshot, and a prior day's plan is not a fallback.
    plan: Option<(Date, std::result::Result<TradingDay, String>)>,
}

#[derive(Clone, Copy)]
struct LocatedSample {
    session: Session,
    timestamp: UnixNanos,
    auction: bool,
    opening_auction: Option<AuctionTrade>,
    auction_incomplete: bool,
}

impl BarObservations {
    pub(super) fn interrupt(&mut self) {
        self.last = None;
        self.off_session_zero = None;
    }

    pub(super) fn plan(&self) -> Option<&TradingDay> {
        self.plan.as_ref().and_then(|(_, plan)| plan.as_ref().ok())
    }

    pub(super) fn consume(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observed: CounterObservation,
        auction_trade: Option<AuctionTrade>,
        instrument: &FuturesContract,
        calendar: &ExchangeCalendar,
        product: &str,
    ) -> Result<Option<Observation>> {
        let Some(phase) = observed.phase else {
            self.extend_off_session_zero(observed);
            return Ok(None);
        };
        if !phase.is_continuous() && phase.phase != TradingPhase::AuctionMatching {
            self.off_session_zero = None;
            return Ok(None);
        }
        let day = phase.trading_day;
        if self.plan.as_ref().is_none_or(|(cached, _)| *cached != day) {
            let result = (|| -> Result<TradingDay> {
                TradingDay::new(calendar.sessions(product, day)?)
            })();
            if result.is_err() {
                // A rejected day supplies no located endpoint or carried
                // coverage. Leave the common counter and other consumers
                // independent, and do not discard unrelated prior Bars.
                self.interrupt();
            }
            self.plan = Some((day, result.map_err(|error| format!("{error:#}"))));
        }
        let (_, result) = self.plan.as_ref().expect("compiled day outcome");
        let plan = result.as_ref().map_err(|message| anyhow::anyhow!("{message}"))?;
        let Some((session, auction)) = plan.session_for_phase(&phase) else {
            self.interrupt();
            anyhow::bail!("CTP bar cannot locate the planned trading phase");
        };
        Ok(self.ingest_located(snapshot, observed, auction_trade, instrument, session, auction))
    }

    // Preserve the actual located left endpoint while independently
    // verifying every intervening non-trading counter interval. Nonzero
    // quantity, explicit amount conflict or discontinuity breaks this
    // proof; subsequent unchanged snapshots cannot repair it.
    fn extend_off_session_zero(&mut self, observed: CounterObservation) {
        let previous_endpoint = self.off_session_zero.take();
        let (Some(last), Some(current), CounterChange::Delta(delta)) =
            (self.last, observed.current, observed.change)
        else { return; };
        if last.auction
            || current.phase.is_some()
            || current.trading_day != last.session.trading_day
            || delta.previous.trading_day != last.session.trading_day
            || delta.previous.ts_event != previous_endpoint.unwrap_or(last.timestamp)
            || delta.quantity != 0
            || delta.previous.turnover_conflicted
            || current.turnover_conflicted
            || delta.previous.ts_event > current.ts_event
            || current.ts_event.as_u64() <= last.session.end
        {
            return;
        }
        // The first skipped endpoint must follow the actual continuous
        // phase. Later endpoints may be outside the trading schedule.
        if previous_endpoint.is_none()
            && !delta.previous.phase.is_some_and(|phase| {
                phase.is_continuous() && phase.start.as_u64() == last.session.start
                    && phase.end.as_u64() == last.session.end
            })
        {
            return;
        }
        self.off_session_zero = Some(current.ts_event);
    }

    pub(super) fn ingest_located(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observed: CounterObservation,
        matched: Option<AuctionTrade>,
        instrument: &FuturesContract,
        session: Session,
        auction: bool,
    ) -> Option<Observation> {
        let timestamp = snapshot.timestamp.as_u64();
        let row = snapshot.raw;
        if auction && timestamp < session.start.saturating_sub(MINUTE) {
            return None;
        }
        let last = self.last;
        let off_session_zero = self.off_session_zero.take();
        if auction {
            let prior = last.filter(|last| last.session == session && last.auction);
            let positive_or_unknown = match observed.change {
                CounterChange::Delta(delta) => delta.quantity > 0,
                CounterChange::Baseline { .. } => observed.current.is_none_or(|sample| sample.volume > 0),
                _ => true,
            };
            let inconsistent_zero = observed.current.is_some_and(|current|
                current.volume == 0 && current.turnover_conflicted)
                || matches!(observed.change, CounterChange::Delta(delta)
                    if delta.quantity == 0 && (delta.previous.turnover_conflicted
                        || observed.current.is_some_and(|current| current.turnover_conflicted)));
            let first = self.plan().is_some_and(|plan| plan.is_first(session));
            // A matching increment is not proof of the preceding cumulative
            // amount at the first auction of a business day. For later
            // auctions the WH6 positive-volume allocation remains unverified.
            let missing_first_prefix = first && prior.is_none()
                && matches!(observed.change, CounterChange::Delta(delta) if delta.previous.volume != 0);
            let unsupported_later_quantity = self.plan().is_some() && !first && matched.is_some();
            let incomplete = prior.is_some_and(|sample| sample.auction_incomplete)
                || missing_first_prefix
                || unsupported_later_quantity
                || (positive_or_unknown && matched.is_none())
                || (self.plan().is_some() && inconsistent_zero);
            let opening_auction = if !incomplete && first {
                match (prior.and_then(|sample| sample.opening_auction), matched) {
                    (Some(left), Some(right)) if left.price == right.price => {
                        left.quantity.checked_add(right.quantity)
                            .map(|quantity| AuctionTrade { price: left.price, quantity })
                    }
                    (Some(_), Some(_)) => None,
                    (Some(left), None) => Some(left),
                    (None, Some(right)) => Some(right),
                    (None, None) => None,
                }
            } else {
                None
            };
            let incomplete = incomplete || (prior.and_then(|sample| sample.opening_auction).is_some()
                && opening_auction.is_none());
            // Unknown or contradicted auction quantity must not become
            // a complete opening bar merely because continuous trades follow.
            self.last = Some(LocatedSample {
                session,
                timestamp: snapshot.timestamp,
                auction: true,
                opening_auction,
                auction_incomplete: incomplete,
            });
            return None;
        }

        self.last = observed.current.map(|sample| LocatedSample {
            session,
            timestamp: sample.ts_event,
            auction: false,
            opening_auction: None,
            auction_incomplete: false,
        });
        // All three projections below require the same direct counter
        // endpoint. Match it once; a located frame alone is not a baseline.
        let direct = match (last, observed.change) {
            (Some(last), CounterChange::Delta(delta))
                if (last.timestamp == delta.previous.ts_event
                    || (plan_zero_recess_bridge(self.plan(), last, session)
                        && off_session_zero == Some(delta.previous.ts_event)
                        && delta.quantity == 0
                        && !delta.previous.turnover_conflicted
                        && observed.current.is_some_and(|current| !current.turnover_conflicted)))
                    && last.session.trading_day == delta.previous.trading_day =>
            {
                Some((last, delta))
            }
            _ => None,
        };
        let plan = self.plan();
        // Volume is the primary trade-count invariant. For a direct
        // adjacent no-auction recess, an unavailable amount does not
        // negate zero volume. A supplied contradicted amount is different.
        // A carried off-session chain qualifies each link independently.
        let zero_recess_bridge = direct.is_some_and(|(last, delta)| {
            plan_zero_recess_bridge(plan, last, session)
                && delta.quantity == 0
                && !delta.previous.turnover_conflicted
                && observed.current.is_some_and(|current| !current.turnover_conflicted)
        });
        // The verified first auction and direct following cumulative
        // delta cover the opening prefix. Known zero proves no additional
        // fills; positive quantity does NOT identify the matching/continuous
        // split. A Bar containing the entire prefix can sample that quantity
        // at LastPrice without assigning it to a particular market phase.
        // A first-day matching observation with zero cumulative volume
        // establishes an empty opening prefix independently of carry-in.
        // For zero deltas, missing amount is not a counter conflict.
        let auction_prefix = plan.is_some_and(|plan| plan.is_first(session))
            && direct.is_some_and(|(last, delta)| {
                last.session == session && last.auction && !last.auction_incomplete
                    && (last.opening_auction.is_some() || delta.previous.volume == 0)
                    && (delta.quantity > 0 || (!delta.previous.turnover_conflicted
                        && observed.current.is_some_and(|current| !current.turnover_conflicted)))
            });
        let unallocated = match direct {
            Some((last, delta))
                if plan.is_some()
                    && !last.auction
                    && last.session.trading_day == session.trading_day
                    && last.session != session
                    && delta.quantity > 0
                    && (last.timestamp.as_u64() != last.session.end
                        || plan.is_some_and(|plan| !plan.adjacent(last.session, session)
                            || plan.has_opening_auction(session))) =>
            {
                Some(Activity::Unallocated {
                    quantity: delta.quantity,
                    previous_session: last.session,
                    previous_timestamp: last.timestamp.as_u64(),
                })
            }
            _ => None,
        };
        let delta = match direct {
            Some((last, delta)) => {
                let prior = last.timestamp.as_u64();
                let continuous = if last.session == session {
                    if last.auction {
                        // The legacy unplanned fixtures have their own
                        // historical opening oracle. Planned fallback is
                        // the exact open, not an arbitrary first second.
                        auction_prefix || (if plan.is_some() {
                            timestamp == session.start
                                && (delta.quantity > 0 || (!delta.previous.turnover_conflicted
                                    && observed.current.is_some_and(|current| !current.turnover_conflicted)))
                        } else {
                            timestamp < session.start + SECOND
                        })
                    } else {
                        // A trusted same-phase cumulative delta is a source
                        // fact regardless of silence duration. Turnover is
                        // independently optional; do not invent fill prices.
                        if plan.is_some() {
                            true
                        } else {
                            // Only the historical non-calendar fixtures lack
                            // a plan; retain their original regression oracle.
                            #[cfg(test)]
                            { timestamp.saturating_sub(prior) <= LEGACY_FIXTURE_MAX_SNAPSHOT_GAP }
                            #[cfg(not(test))]
                            { false }
                        }
                    }
                } else {
                    // Within one business day the unchanged trusted
                    // cumulative counters also prove no trades through
                    // a scheduled recess, even if its edges were silent.
                    zero_recess_bridge || (plan.is_some()
                        && !last.auction
                        && last.session.trading_day == session.trading_day
                        && delta.quantity == 0
                        && delta.turnover == Some(Decimal::ZERO))
                    || plan.is_some_and(|plan| {
                        !last.auction
                            && plan.adjacent(last.session, session)
                            // A positive increment requires the exact left
                            // close and no intervening matching auction
                            // (otherwise handled as Unallocated above).
                            // Its right interval is checked by each Bar period,
                            // not by a fixed number of seconds after the open.
                            // Without a qualified zero bridge, an exact
                            // open can seed the independent fresh window.
                            && (if delta.quantity > 0 {
                                prior == last.session.end
                            } else {
                                timestamp == session.start
                            })
                    })
                };
                continuous.then_some(delta.quantity)
            }
            _ => None,
        };
        let incomplete_auction = plan.is_some() && last.is_some_and(|last| {
            last.session == session && last.auction && last.auction_incomplete
        });
        let activity = if incomplete_auction {
            Activity::Rebase
        } else {
            unallocated.unwrap_or_else(|| match delta {
                Some(0) => Activity::NoTrade,
                Some(quantity) => snapshot.trade_price().map_or(Activity::Rebase, |price| Activity::Trade { price, quantity }),
                None => Activity::Rebase,
            })
        };
        let day_extrema = (|| {
            // A minute/hour-only consumer supplies neither field. Check
            // both before performing price-grid conversion for either.
            let (low, high) = (row.day_low?, row.day_high?);
            if observed.current?.volume == 0 || matches!(activity, Activity::Rebase | Activity::Unallocated { .. }) {
                return None;
            }
            let low = validated_price(Some(low), instrument)?;
            let high = validated_price(Some(high), instrument)?;
            let last_price = match activity {
                Activity::Trade { price, .. } => price,
                _ => snapshot.trade_price()?,
            };
            (low <= last_price && last_price <= high).then_some((low, high))
        })();
        let opening_auction = last
            .filter(|last| last.session == session && last.auction
                && (auction_prefix || (plan.is_none() && timestamp < session.start + SECOND)))
            .and_then(|last| last.opening_auction);
        let continuous_delta = match direct {
            Some((last, delta))
                if ((matches!(activity, Activity::Trade { .. })
                        && (last.session == session || plan.is_some()))
                    || (matches!(activity, Activity::NoTrade)
                        && delta.quantity == 0
                        && (delta.turnover == Some(Decimal::ZERO) || zero_recess_bridge)
                        && (last.session == session || plan.is_some())))
                    && opening_auction.is_none()
                    && !last.auction
                    && last.session.trading_day == session.trading_day =>
            {
                Some(ContinuousDeltaEvidence {
                    previous_session: last.session,
                    previous_timestamp: last.timestamp.as_u64(),
                })
            }
            _ => None,
        };
        Some(Observation {
            session, timestamp, received: row.received, activity, continuous_delta, day_extrema,
            opening_prefix: auction_prefix, opening_auction,
        })
    }
}
