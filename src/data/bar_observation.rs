//! Bar-specific source attribution and continuity; not a second cumulative counter.

use anyhow::Result;
use jiff::civil::Date;
use nautilus_core::UnixNanos;
use nautilus_model::{instruments::FuturesContract, types::Price};
use rust_decimal::Decimal;

use crate::{
    bar_plan::{
        bar_period::boundary_policy,
        bar_schedule::{MINUTE, BarSession, BarDayPlan},
    },
    calendar::{ExchangeCalendar, TradingPhase},
};
use super::{
    projection::{TimedSnapshot, validated_price},
    observation::{AuctionTrade, CounterChange, CounterObservation, verified_auction_increment},
};

#[derive(Clone, Copy)]
pub(super) struct BarObservation {
    pub session: BarSession,
    pub timestamp: u64,
    pub received: UnixNanos,
    pub activity: BarActivity,
    pub continuity_evidence: Option<ContinuityEvidence>,
    // Source evidence for the opening prefix, even when matching quantity
    // is zero. Does not certify a particular subscription's window.
    // For a later auction, continuity_evidence can carry the prior close.
    pub opening_prefix_verified: bool,
    pub opening_auction: Option<AuctionTrade>,
    pub open_interest: Option<u64>,
    pub day_extrema: Option<(Price, Price)>,
}

/// Source-side continuity evidence from an actual preceding observation.
/// A subscription must still admit that endpoint before using the evidence.
/// This is not a counter delta or a complete-window coverage guarantee.
/// Same-business-day counter interval: a NoTrade interval is included
/// if its turnover difference is known zero, or for a direct adjacent
/// continuous-phase recess without an auction, if the quantity is zero
/// and neither amount endpoint is explicitly contradicted. An off-session
/// chain may carry this qualified zero evidence link by link.
/// Positive intervals always require direct endpoints.
/// A positive interval may cross adjacent continuous phases only when
/// the left close is covered, without an intervening matching auction.
/// A later opening auction may instead carry the preceding covered close.
/// Its origin lets each period decide whether the right interval fits.
/// A same-phase positive Trade interval retains its origin as counter
/// evidence, not as a separate allocation rule.
/// A planned same-phase positive interval has no elapsed-time limit:
/// the observed quantity is sampled at LastPrice, not reconstructed fills.
#[derive(Clone, Copy)]
pub(super) struct ContinuityEvidence {
    pub previous_session: BarSession,
    pub previous_timestamp: u64,
    // A real exact close, or a zero quantity AND turnover proof crossing it.
    // The actual previous timestamp remains unchanged.
    pub previous_close_covered: bool,
}

#[derive(Clone, Copy)]
pub(super) enum BarActivity {
    Rebase,
    NoTrade,
    Trade { price: Price, quantity: u64 },
    /// Known same-day cumulative difference, but the price path and
    /// attribution across a planned recess cannot be established.
    Unallocated {
        quantity: u64,
        previous_session: BarSession,
        previous_timestamp: u64,
    },
}

// Calendar eligibility only: adjacent continuous phases of the same
// business day without an intervening opening auction. Counter evidence
// is validated independently by the caller.
fn is_adjacent_recess_without_auction(plan: Option<&BarDayPlan>, last: SourceEndpoint, session: BarSession) -> bool {
    !last.is_auction_matching && last.session != session
        && last.session.trading_day == session.trading_day
        && plan.is_some_and(|plan| plan.adjacent(last.session, session)
            && !plan.has_opening_auction(session))
}

/// Bar-specific phase and attribution state. Does not own cumulative counters.
#[derive(Default)]
pub(super) struct BarObservationState {
    last_endpoint: Option<SourceEndpoint>,
    // Present exactly when last_endpoint is an auction-matching observation.
    // Continuous updates copy only the source endpoint.
    auction: Option<OpeningAuctionState>,
    // Zero-volume chain from last_endpoint through non-trading observations.
    // Its latest timestamp is not a continuous or matching source endpoint.
    zero_volume_chain: Option<ZeroVolumeChain>,
    // The compiled calendar is immutable for this market. Cache both
    // outcomes by business day; an unsupported plan is not retryable
    // on every snapshot, and a prior day's plan is not a fallback.
    plan: Option<(Date, std::result::Result<BarDayPlan, String>)>,
}

#[derive(Clone, Copy)]
struct ZeroVolumeChain {
    endpoint: UnixNanos,
    // For a silent close, every carried link must have known zero amount.
    // An actual located close retains the existing zero-volume contract.
    close_covered: bool,
}

#[derive(Clone, Copy)]
struct SourceEndpoint {
    session: BarSession,
    timestamp: UnixNanos,
    is_auction_matching: bool,
}

#[derive(Clone, Copy)]
struct OpeningAuctionState {
    // Verified cumulative matching quantity at a consistent auction price.
    matched_trade: Option<AuctionTrade>,
    incomplete: bool,
    // Independent of the matching quantity: a parent spanning the recess
    // must also own the preceding continuous endpoint.
    prior_close_evidence: Option<ContinuityEvidence>,
}

impl BarObservationState {
    pub(super) fn interrupt(&mut self) {
        self.last_endpoint = None;
        self.auction = None;
        self.zero_volume_chain = None;
    }

    pub(super) fn plan(&self) -> Option<&BarDayPlan> {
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
    ) -> Result<Option<BarObservation>> {
        let Some(phase) = observed.phase else {
            self.extend_zero_volume_chain(observed);
            return Ok(None);
        };
        if !phase.is_continuous() && phase.phase != TradingPhase::AuctionMatching {
            if matches!(phase.phase, TradingPhase::AuctionOrdering | TradingPhase::CancelOnly) {
                self.extend_zero_volume_chain(observed);
            } else {
                self.zero_volume_chain = None;
            }
            return Ok(None);
        }
        let day = phase.trading_day;
        if self.plan.as_ref().is_none_or(|(cached, _)| *cached != day) {
            let result = (|| -> Result<BarDayPlan> {
                BarDayPlan::with_boundary_policy(
                    calendar.sessions(product, day)?,
                    boundary_policy(instrument.id)?,
                )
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
        Ok(self.observe_trading_phase(snapshot, observed, auction_trade, instrument, session, auction))
    }

    // Preserve the actual source endpoint while independently
    // verifying every intervening non-trading counter interval. Nonzero
    // quantity, explicit amount conflict or discontinuity breaks this
    // proof; subsequent unchanged snapshots cannot repair it.
    fn extend_zero_volume_chain(&mut self, observed: CounterObservation) {
        let previous_endpoint = self.zero_volume_chain.take();
        let (Some(last), Some(current), CounterChange::Delta(delta)) =
            (self.last_endpoint, observed.current, observed.change)
        else { return; };
        if last.is_auction_matching
            || current.phase.is_some_and(|phase| {
                !matches!(phase.phase, TradingPhase::AuctionOrdering | TradingPhase::CancelOnly)
            })
            || current.trading_day != last.session.trading_day
            || delta.previous.trading_day != last.session.trading_day
            || delta.previous.ts_event != previous_endpoint.map_or(last.timestamp, |proof| proof.endpoint)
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
        let close_covered = last.timestamp.as_u64() == last.session.end
            || (delta.turnover == Some(Decimal::ZERO)
                && previous_endpoint.is_none_or(|proof| proof.close_covered));
        self.zero_volume_chain = Some(ZeroVolumeChain {
            endpoint: current.ts_event,
            close_covered,
        });
    }

    fn observe_trading_phase(
        &mut self,
        snapshot: &TimedSnapshot<'_>,
        observed: CounterObservation,
        matched: Option<AuctionTrade>,
        instrument: &FuturesContract,
        session: BarSession,
        auction: bool,
    ) -> Option<BarObservation> {
        let timestamp = snapshot.timestamp.as_u64();
        let row = snapshot.raw;
        if auction && timestamp < session.start.saturating_sub(MINUTE) {
            return None;
        }
        let last = self.last_endpoint;
        let zero_volume_chain = self.zero_volume_chain.take();
        if auction {
            let prior = last.filter(|last| last.session == session && last.is_auction_matching);
            let prior_auction = prior.and(self.auction);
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
            let plan = self.plan();
            let first = plan.is_some_and(|plan| plan.is_first(session));
            // A later matching prefix needs either a trusted ordering
            // baseline or a proven adjacent left close. Only the latter
            // can supply the earlier coverage of a spanning parent.
            let prior_close_evidence = if let Some(prefix) = prior_auction {
                prefix.prior_close_evidence
            } else if !first {
                match (last, observed.change) {
                    (Some(left), CounterChange::Delta(delta))
                        if !left.is_auction_matching && left.session.trading_day == session.trading_day
                            && delta.previous.trading_day == session.trading_day
                            && plan.is_some_and(|plan| plan.adjacent(left.session, session)
                                && plan.has_opening_auction(session))
                            && !delta.previous.turnover_conflicted
                            && observed.current.is_some_and(|current| !current.turnover_conflicted)
                            && ((left.timestamp.as_u64() == left.session.end
                                && left.timestamp == delta.previous.ts_event)
                                || zero_volume_chain.is_some_and(|proof| proof.close_covered
                                    && proof.endpoint == delta.previous.ts_event)) =>
                    {
                        Some(ContinuityEvidence {
                            previous_session: left.session,
                            previous_timestamp: left.timestamp.as_u64(),
                            previous_close_covered: true,
                        })
                    }
                    _ => None,
                }
            } else {
                None
            };
            let from_ordering = matches!(observed.change, CounterChange::Delta(delta)
                if delta.previous.phase.is_some_and(|phase| {
                    matches!(phase.phase, TradingPhase::AuctionOrdering | TradingPhase::CancelOnly)
                        && phase.trading_day == session.trading_day
                        && observed.phase.is_some_and(|matching| phase.end == matching.start)
                }));
            let missing_first_prefix = first && prior.is_none()
                && matches!(observed.change, CounterChange::Delta(delta) if delta.previous.volume != 0);
            let missing_later_prefix = !first && prior.is_none()
                && prior_close_evidence.is_none() && !from_ordering;
            let disconnected_matching = prior.is_some_and(|prior| {
                !matches!(observed.change, CounterChange::Delta(delta)
                    if delta.previous.ts_event == prior.timestamp)
            });
            // The shared candidate recognizes direct ordering/close
            // intervals. A proven zero chain may end at a non-trading
            // frame; verify the remaining real direct delta separately.
            let matched = matched.or_else(|| {
                if prior.is_none() && prior_close_evidence.is_some()
                    && let CounterChange::Delta(delta) = observed.change
                {
                    verified_auction_increment(snapshot, instrument, delta.quantity, delta.turnover)
                } else {
                    None
                }
            });
            let incomplete = prior_auction.is_some_and(|prefix| prefix.incomplete)
                || missing_first_prefix
                || missing_later_prefix
                || disconnected_matching
                || (positive_or_unknown && matched.is_none())
                || inconsistent_zero;
            let opening_auction = if !incomplete {
                match (prior_auction.and_then(|prefix| prefix.matched_trade), matched) {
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
            let incomplete = incomplete || (prior_auction.and_then(|prefix| prefix.matched_trade).is_some()
                && opening_auction.is_none());
            // Unknown or contradicted auction quantity must not become
            // a complete opening bar merely because continuous trades follow.
            self.last_endpoint = Some(SourceEndpoint {
                session,
                timestamp: snapshot.timestamp,
                is_auction_matching: true,
            });
            self.auction = Some(OpeningAuctionState {
                matched_trade: opening_auction,
                incomplete,
                prior_close_evidence,
            });
            return None;
        }

        // Take the cold opening auction state only on the transition out of
        // matching. A regular continuous frame neither copies nor resets it.
        let auction_state = if last.is_some_and(|last| last.is_auction_matching) {
            self.auction.take()
        } else {
            None
        };
        self.last_endpoint = observed.current.map(|sample| SourceEndpoint {
            session,
            timestamp: sample.ts_event,
            is_auction_matching: false,
        });
        // All three projections below require the same direct counter
        // endpoint. Match it once; a source endpoint alone is not a baseline.
        let direct = match (last, observed.change) {
            (Some(last), CounterChange::Delta(delta))
                if (last.timestamp == delta.previous.ts_event
                    || (zero_volume_chain.is_some_and(|proof| {
                            proof.endpoint == delta.previous.ts_event
                                && (delta.quantity == 0 || proof.close_covered)
                        })
                        && is_adjacent_recess_without_auction(self.plan(), last, session)
                        && !delta.previous.turnover_conflicted
                        && observed.current.is_some_and(|current| !current.turnover_conflicted)))
                    && last.session.trading_day == delta.previous.trading_day =>
            {
                Some((last, delta))
            }
            _ => None,
        };
        let plan = self.plan();
        let previous_close_covered = direct.is_some_and(|(last, delta)| {
            !last.is_auction_matching && last.session != session
                && (last.timestamp.as_u64() == last.session.end
                    || (zero_volume_chain.is_some_and(|proof| proof.close_covered
                        && proof.endpoint == delta.previous.ts_event)
                        && is_adjacent_recess_without_auction(plan, last, session)))
        });
        // Volume is the primary trade-count invariant. For a direct
        // adjacent no-auction recess, an unavailable amount does not
        // negate zero volume. A supplied contradicted amount is different.
        // A carried off-session chain qualifies each link independently.
        let zero_recess_bridge = direct.is_some_and(|(last, delta)| {
            is_adjacent_recess_without_auction(plan, last, session)
                && delta.quantity == 0
                && !delta.previous.turnover_conflicted
                && observed.current.is_some_and(|current| !current.turnover_conflicted)
        });
        // The verified auction and direct following cumulative
        // delta cover the opening prefix. Known zero proves no additional
        // fills; positive quantity does NOT identify the matching/continuous
        // split. A Bar containing the entire prefix can sample that quantity
        // at LastPrice without assigning it to a particular market phase.
        // A first-day matching observation with zero cumulative volume
        // establishes an empty opening prefix independently of carry-in.
        // For zero deltas, missing amount is not a counter conflict.
        let auction_prefix = auction_state.is_some_and(|prefix| {
            !prefix.incomplete && plan.is_some()
                && direct.is_some_and(|(last, delta)| {
                    last.is_auction_matching && last.session == session
                        && (prefix.matched_trade.is_some() || delta.previous.volume == 0
                            || plan.is_some_and(|plan| !plan.is_first(session)))
                        && (delta.quantity > 0 || (!delta.previous.turnover_conflicted
                            && observed.current.is_some_and(|current| !current.turnover_conflicted)))
                })
        });
        let unallocated = match direct {
            Some((last, delta))
                if plan.is_some()
                    && !last.is_auction_matching
                    && last.session.trading_day == session.trading_day
                    && last.session != session
                    && delta.quantity > 0
                    && (!previous_close_covered
                        || plan.is_some_and(|plan| !plan.adjacent(last.session, session)
                            || plan.has_opening_auction(session))) =>
            {
                Some(BarActivity::Unallocated {
                    quantity: delta.quantity,
                    previous_session: last.session,
                    previous_timestamp: last.timestamp.as_u64(),
                })
            }
            _ => None,
        };
        let delta = match direct {
            Some((last, delta)) => {
                let continuous = if last.session == session {
                    if last.is_auction_matching {
                        // Exact opening fallback, not a first-second threshold.
                        auction_prefix || (plan.is_some()
                            && timestamp == session.start
                            && (delta.quantity > 0 || (!delta.previous.turnover_conflicted
                                && observed.current.is_some_and(|current| !current.turnover_conflicted))))
                    } else {
                        // Trusted same-phase quantity is independent of elapsed silence.
                        plan.is_some()
                    }
                } else {
                    // Within one business day the unchanged trusted
                    // cumulative counters also prove no trades through
                    // a scheduled recess, even if its edges were silent.
                    zero_recess_bridge || (plan.is_some()
                        && !last.is_auction_matching
                        && last.session.trading_day == session.trading_day
                        && delta.quantity == 0
                        && delta.turnover == Some(Decimal::ZERO))
                    || plan.is_some_and(|plan| {
                        !last.is_auction_matching
                            && plan.adjacent(last.session, session)
                            // A positive increment requires covered left
                            // close and no intervening matching auction
                            // (otherwise handled as Unallocated above).
                            // Its right interval is checked by each Bar period,
                            // not by a fixed number of seconds after the open.
                            // Without a qualified zero bridge, an exact
                            // open can seed the independent fresh window.
                            && (if delta.quantity > 0 {
                                previous_close_covered
                            } else {
                                timestamp == session.start
                            })
                    })
                };
                continuous.then_some(delta.quantity)
            }
            _ => None,
        };
        let incomplete_auction = auction_state.is_some_and(|prefix| prefix.incomplete)
            && plan.is_some() && last.is_some_and(|last| last.session == session && last.is_auction_matching);
        let activity = if incomplete_auction {
            BarActivity::Rebase
        } else {
            unallocated.unwrap_or_else(|| match delta {
                Some(0) => BarActivity::NoTrade,
                Some(quantity) => snapshot.trade_price().map_or(BarActivity::Rebase, |price| BarActivity::Trade { price, quantity }),
                None => BarActivity::Rebase,
            })
        };
        let day_extrema = (|| {
            // A minute/hour-only consumer supplies neither field. Check
            // both before performing price-grid conversion for either.
            let (low, high) = (row.day_low?, row.day_high?);
            if observed.current?.volume == 0 || matches!(activity, BarActivity::Rebase | BarActivity::Unallocated { .. }) {
                return None;
            }
            let low = validated_price(Some(low), instrument)?;
            let high = validated_price(Some(high), instrument)?;
            let last_price = match activity {
                BarActivity::Trade { price, .. } => price,
                _ => snapshot.trade_price()?,
            };
            (low <= last_price && last_price <= high).then_some((low, high))
        })();
        let opening_auction = if auction_prefix {
            auction_state.and_then(|prefix| prefix.matched_trade)
        } else {
            None
        };
        let continuity_evidence = if auction_prefix {
            auction_state.and_then(|prefix| prefix.prior_close_evidence)
        } else { match direct {
            Some((last, delta))
                if ((matches!(activity, BarActivity::Trade { .. })
                        && (last.session == session || plan.is_some()))
                    || (matches!(activity, BarActivity::NoTrade)
                        && delta.quantity == 0
                        && (delta.turnover == Some(Decimal::ZERO) || zero_recess_bridge)
                        && (last.session == session || plan.is_some())))
                    && opening_auction.is_none()
                    && !last.is_auction_matching
                    && last.session.trading_day == session.trading_day =>
            {
                Some(ContinuityEvidence {
                    previous_session: last.session,
                    previous_timestamp: last.timestamp.as_u64(),
                    previous_close_covered,
                })
            }
            _ => None,
        }};
        Some(BarObservation {
            session, timestamp, received: row.received, activity, continuity_evidence, day_extrema,
            opening_prefix_verified: auction_prefix, opening_auction,
            open_interest: row.open_interest,
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, size_of};

    #[test]
    fn bar_hotpath_layout() {
        // Diagnostic only: Rust default repr and executable RSS are not
        // fixed ABI contracts. Do not impose machine-specific size limits.
        type Market = super::super::projection::InstrumentData<'static, u64>;
        println!("BAR_LAYOUT SourceEndpoint={} OpeningAuctionState={} BarObservationState={} ContinuityEvidence={} BarObservation={} InstrumentData={} InstrumentData_align={}",
            size_of::<SourceEndpoint>(), size_of::<OpeningAuctionState>(),
            size_of::<BarObservationState>(), size_of::<ContinuityEvidence>(),
            size_of::<BarObservation>(), size_of::<Market>(), align_of::<Market>());
    }
}
