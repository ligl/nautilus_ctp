# CTP Bar aggregation and publication refactoring

Status: candidate design for review; no production behavior changed.
Source baseline: 4a25ff20fc65ce9dfc4cb36274458e3161ca1dd1. Evidence: [boundary research](../results/rb-bar-boundary-research.md).

## 1. Scope and semantic contract

A CTP Bar is the aggregation of admitted market snapshot observations
according to an explicit sampling/allocation rule, not a reconstruction of
every individual exchange execution. Ordinary MD lacks an established
end-of-window delivery acknowledgement. No algorithm can guarantee exact
exchange completeness, finite publication, and immutable Bars under
unbounded input delay. We choose bounded publication as a latency policy
and expose known data defects; never infer a defect from silence alone.

Separate:
- source timestamp (unchanged ActionDay/UpdateTime/UpdateMillisec);
- allocation coordinate (sampling convention + trading calendar);
- local admission/receipt ordering;
- publication time (actual runtime time, never backdated).
Nautilus Bar ts_event remains the calendar window end, ts_init the actual
emission timestamp. Existing Nautilus sequence validation requires
nondecreasing event and initialization times per BarType. No Core changes.

## 2. Source and allocation

Maintain one counter state per instrument and generation, with subscription
admission baselines. Do not manufacture a delta from a first mid-session
cumulative snapshot. Validate identity, date, price grid, cumulative
counter consistency and explicitly known interruption. Keep opening
auction treatment and validated day/week extrema handling independent.

For native SHFE use the existing ordinary :59.500 shift to the following
minute, and exact ordinary-minute timestamps to the following minute.
At actual continuous phase end both the final half-second and exact end
belong to the last window. Keep the cumulative trading-time calendar
for parent periods including recesses. A phase-end policy is relevant
only when the Bar itself ends there, not to an open parent spanning recess.

JoinQuant RB2709 uses ordinary half-open attribution in the validated
historical experiment. The two source samples do not establish a universal
transformation between feeds. Do not change native timestamps or pretend
historical input was received from native CTP. A replay input must declare
its allocation convention explicitly; production native retains its
current convention. Do not choose per symbol, by WH6 feedback, or by
minimizing lateness.

Candidate continuous same-business-day sampling contract assigns each
valid observed positive cumulative increment to its snapshot LastPrice
and allocated window, even after a long ordinary silent interval.
This is a documented sampled-price approximation (not all trades occurred
at LastPrice). The two independent intraday samples support testing it.
Do not fabricate positive off-session events or bridge known interruptions,
unobserved auction quantities, inconsistent counters, or unresolved
cross-phase positive intervals merely to satisfy a reference. Keep these
failures explicit; validate opening/phase transitions independently.

## 3. Aggregation responsibilities

MarketObservationState: identity/time/counter facts, one baseline and
delta computation. BarObservations: project admissible sampled trade,
auction and source progress, with explicit unknown/invalid evidence.
No global minute receipt cutoff; a late minute may still be timely for
a parent. TradeTick remains a separate projection with its own contract.

TradingDay and CalendarWindow: map source observation to immutable
calendar window and phase. BarSeries: maintain positive OHLCV by ordered
window end, subscription eligibility, explicit invalidation and retirement.
No empty carry-price Bars. A valid quiet interval does not invalidate an
otherwise admitted window. Starting a subscription after its window
started is different from observing a quiet period; explicitly partial
initial windows are not treated as complete. A known disconnect or
overflow is not silence; retain current conservative invalidation until
validated, account for affected quantity and recover on trustworthy
baseline. Preserve valid day/week handling and test it separately.

Remove or simplify only coverage machinery whose sole purpose is
near-start/tail distance or elapsed gap: MAX_TAIL_DISTANCE, missing_start,
lost_coverage, prior-tail repair, phase-close zero proof and off-session
zero-chain state where no longer needed. Do not indiscriminately delete
genuine counter/auction/instrument/transport checks or alter TradeTicks.
Replace arbitrary positive interval gap restrictions by the explicitly
reviewed sampling rule above, not by a larger number. No production
removals before equivalent tests and source review.

## 4. Publication policy

For a positive pending window with end E, a bounded hybrid candidate
publishes at the first of:
- source progress sufficient to pass its allocated right boundary,
  but not before E;
- clock deadline E + configured budget.

This is an eligibility rule, not an upstream watermark. A later-window
valid observation (including zero increment) is progress of the local
ordered stream. Process that observation and its counter facts before
evaluating closure. If progress arrives before E, schedule E. If after
E, close as soon as eligible; no sleep after evidence. A known interruption
is not progress. For a window ending at actual phase close, exact end
is still left-owned; do not certify finality from one exact timestamp
(possible repeated equal-time snapshots). Strictly later same-day trusted
zero-delta progress is a candidate early trigger; otherwise use deadline.
No need to wait for next phase. Exact positive phase-end increments must
be admitted if in the bounded local prefix, with tests for late arrivals.

Candidate budgets for experimental replay: ordinary 400ms, phase end
1000ms, configurable including zero. They fit 46 native bars only.
Avoid expanding configuration per contract or introducing an adaptive
estimator without evidence. Production defaults and abnormal-data
response remain decisions to review. Latency measured from E and from
eligibility to actual publication, not inferred from timer settings.

## 5. Runtime and retirement

Retain bounded FIFO admission barrier in native worker, including
reserved callback copies; preserve source processing order. A cutoff
must never block indefinitely on subsequently arriving callbacks. Use
the same event ordering in replay (received prefix before same-time
timer; outside synchronous DataEngine borrow). Do not delay independent
raw/quote/trade output to wait for Bar eligibility.

A nonempty window may be pending while a following window accumulates.
Maintain increasing window ends and publish/retire in order per BarType;
drain all eligible windows before returning to normal scheduling.
A newly arriving older-window delta cannot reopen a retired window.
Empty elapsed windows are equally retired even without a timer or stored
object. Derive that eligibility lazily from the window's own deadline
and admission order. Retain a retirement horizon for actually closed
windows. Do not equate processing wall time with ingress time: a delayed
worker must still admit the already reserved FIFO prefix. For no-pending
empty windows and no timer, use the source receipt/admission boundary
rather than current processing time, with explicit same-time tie policy.
Test delayed worker and equal-time reserved callbacks; if required
restructure admission representation rather than add timing heuristics.

If an observed positive delta belongs to a retired window, record it
as late for that series (not reassigned, not applied to published Bar).
Continue the trusted shared counter baseline. A parent still open can
use it normally. Invalid and unallocated quantities, accepted pending
quantity and published quantity must be distinguishable in diagnostics.
No silent loss, no double attribution, no historical Bar revision via
normal live topic. Use bounded counters/structured diagnostics rather
than logging every normal tick; report identified affected BarType and
window when a late or invalid event occurs.

Live and Replay share allocation, aggregation and eligibility decisions.
Live supplies real ingress order/clock, Replay supplies virtual receipt
order/clock. Runtime integrates due-event path with timer rearming:
source progress can make a previously scheduled deadline earlier; an
already elapsed eligible deadline must be drained without spinning.
Keep ordinary Nautilus DataEngine/cache/Actor route. Do not use a second
production aggregator or direct-call validation shortcut.

## 6. Acceptance sequence

A. Synthetic runtime cases: ordinary exact and half-second attribution,
phase-end exact positive with repeated same timestamps, final half-second
late arrival, no subsequent snapshot, zero-volume windows, delayed
callback/reserved FIFO ties, empty-window late arrival, per-series late
vs timely parent, invalid counters/disconnect/reconnect/subscribe-midway,
sparse multi-minute and recess observations, future-window coexistence.
Assert quantity accounting, timestamps, order, no duplicate output and
timer liveness. No guessed trades or silence invalidations.

B. Preserve fixed native RB2701 44 ordinary + 4 opening + 2 closing
oracle. Test actual recorded receipts, not just retrospective assignment.
Explicitly test both zero-budget and experimental hybrid policies; a
zero-budget late-quantity count is expected rather than a false match.
Preserve native opening auction and phase closure.

C. JoinQuant RB2709 260 positive bars and 1560 both absent in existing
comparison range, explicitly declared plain attribution and synthetic
receipt times. Exercise production path via BacktestEngine, not the
research Python aggregator. Verify all 290 observed lots per period.
No assertion that absent windows prove no exchange trades.

D. Full cargo test, native read-only runtime capture and real publication
latency distribution (P50/P95/P99/max, timer/processing lag and late
quantity). Validate day/week and other supported products before any
expanded claims. Current local native raw fixture not in repository;
user runs Rust builds and local oracle. No new production trading actions.

Implementation order: first explicit attribution and policy interfaces;
then simplify observation/aggregation, preserve anomaly handling; then
shared publication coordinator with timer and ingress contracts; finally
run A-C before switching default behavior. Candidate design only.


## 7. Implementation stage 1: explicit input attribution

Native production keeps the existing SHFE half-second convention. The
historical CtpReplayDataClient constructor now requires the source
attribution explicitly (CtpBarAttribution in config); recorded probe
accepts plain or shfe-half-second as its last argument, and JoinQuant
comparison declares plain. Source timestamps and actual elapsed
coordinates are unchanged. The per-source BarObservations plan retains
this convention across resets, reconnects and removal of all Bar
subscriptions. Existing day/week mapping and TradeTick are unaffected.
No coverage or publication logic has changed at this stage. Changing
the JoinQuant allocation convention alone does not establish complete
production replay parity. Six focused cases added; compile and native
regression remain local acceptance requirements.
