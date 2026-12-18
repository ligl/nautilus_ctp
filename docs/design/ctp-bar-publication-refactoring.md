# CTP Bar aggregation and publication refactoring

Status (2026-12-07): sampled RB2701 Bar implementation passes the fixed native replay and local Rust regression at b9b24e8 (user-reported). See [§52 for the current contract and remaining acceptance gates](#52-bounded-implementation-review-disposition). Historical proposals below are superseded where later decisions differ. P3 as a whole is not production-certified.
Source baseline: 4a25ff20fc65ce9dfc4cb36274458e3161ca1dd1. Evidence: [boundary research](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/rb-bar-boundary-research.md).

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

Native CTP market data and its documented/observed semantics are the sole
authority for the adapter's input and allocation contract. Exchange-specific
trading rules, when established for native CTP data, are legitimate; a
vendor-specific historical-data compatibility mode is not. WH6 bars are
an independent comparison reference, not an input semantic authority.
JoinQuant and WH6 ticks are supplementary research data only. Their
timestamp provenance may differ; a mismatch does not justify changing
the CTP allocation rule or adding a selectable alternative. Live and
Replay must apply exactly the same native CTP rules. Do not shift or
rewrite third-party timestamps to force a match. The existing SHFE
half-second mapping remains a native-evidence-supported candidate, not
an officially documented CTP guarantee; continue validating it with
native captures and authoritative exchange/CTP documentation.

Candidate continuous same-business-day sampling contract assigns each
valid observed positive cumulative increment to its snapshot LastPrice
and allocated window, even after a long ordinary silent interval.
This is a documented sampled-price approximation (not all trades occurred
at LastPrice). Native CTP samples support testing it; third-party samples are exploratory
only and cannot establish the production contract.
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

C. Exercise production path via BacktestEngine using captured native CTP
snapshots and the same allocation/publication rules as Live. Preserve
actual receipt timestamps when available. The JoinQuant RB2709 independent
plain reconstruction (260 matches) remains research evidence only;
it is not a production acceptance target and may disagree under the
native rule. If replaying vendor input for diagnostic comparison, report
source-semantic and aggregation differences separately where established;
never require a perfect vendor match or alter the adapter to achieve it.

D. Full cargo test, native read-only runtime capture and real publication
latency distribution (P50/P95/P99/max, timer/processing lag and late
quantity). Validate day/week and other supported products before any
expanded claims. Current local native raw fixture not in repository;
user runs Rust builds and local oracle. No new production trading actions.

Implementation order: preserve the single native CTP allocation contract;
simplify observation/aggregation while preserving anomaly handling; design
shared publication coordination with timer and ingress contracts; then
run A-C before switching default behavior. Candidate design only.

## 7. Binding source-authority decision (2026-12-07)

The proposed CtpBarAttribution enum and per-source replay selection in
57cdc4c are withdrawn. Revert that entire implementation, including
constructor/CLI changes and tests dedicated to the alternative profile.
Keep independent research probes as research, not compatibility code.
Do not add replacement source switches or normalize vendor timestamps
to fit native CTP. Future implementation uses the single native rule,
and acceptance is based on native captures through the common production
path. The observed native SHFE half-second hypothesis still requires
broader verification; this decision does not assert official confirmation
of that particular mapping.

## 8. P2.1: move publication cutoff out of BarObservations

The shared projection no longer checks a wall-minute receipt deadline.
Observation carries the original receipt timestamp; planned intraday and
calendar series reject retired/late observations against their own assigned
window. The existing exclusive two-second cutoff is retained temporarily
until the runtime FIFO/publication refactor. Late observations cannot
invalidate earlier windows through cross-window allocation checks; the
shared counter remains advanced once. Known quantity is logged on rejection.
A delayed minute increment can remain eligible for a higher-period bar.
Auction amount/phase validation, gap and tail coverage checks, native
attribution and TradeTick behavior remain unchanged. New regression tests
exercise the delayed positive observation and a still-open 5m parent.
Rust compilation and local native replay are pending.

## 9. P2.2: same-phase silence is not counter discontinuity

P2.1 compiled and passed the user's full cargo test. Planned same-phase
BarObservations no longer rejects a trusted cumulative delta because
its endpoints are more than 60 seconds apart, or requires amount to
match one lot at LastPrice to relax that threshold. Cumulative volume
and optional turnover are independently validated by MarketObservationState.
An invalid or missing amount is still not trusted amount evidence; it
does not erase a valid volume endpoint. Positive increments require a
valid sampled price. This is consistent with existing short-gap semantics,
not a claim to reconstruct individual trades. BarSeries no longer rejects
same-window same-phase observations solely for elapsed gaps. Explicit
Rebase/Unallocated and interruptions remain invalidations. Cross-phase,
auction, inter-window attribution and remaining prefix/tail restrictions
are intentionally unchanged at this stage; legacy unplanned test fixture
and TradeTick remain unchanged. Regression cases cover long multi-lot,
missing/contradictory turnover, interrupted and parent-specific intervals.
Local Rust validation is pending.

## 10. P2.3a: ordinary intraday tail silence

P2.2 passed the user's local Cargo test. For planned intraday windows
ending strictly inside the last observed continuous phase, a valid
positive pending Bar no longer requires a snapshot near the window end.
A deadline retires it with the admitted quantity and sampled OHLC.
Silence is not a counter interruption; a later observation does not
retroactively revise the Bar. Explicit invalidations, unallocated
cross-window increments, subscription-prefix checks, the existing 2s
publication cutoff, phase-edge evidence, day/week and non-calendar
legacy fixture behavior remain unchanged. A parent whose end lies after
its last observed phase still requires the existing edge evidence.
Tests now cover no tail, late minute vs open parent, ordinary zero
progress with missing amount and Live/Replay parity without a tail.
Local Rust compilation and the fixed native oracle are pending.

## 11. P2.3b: ordinary intraday prefix silence

For later intraday windows within a continuously observed phase, a
missing near-start snapshot no longer rejects the new window by itself.
This is not a relaxation of counter admission or positive cross-window
attribution: Rebase and Unallocated remain invalidations. An incomplete
prior window may establish a baseline for a later window but cannot be
reopened. The first subscription/reconnect window, transitions between
continuous phases, calendar bars and legacy fixtures retain their
existing checks. Regression cases include delayed zero-prefix snapshots
with and without known turnover and an ordinary window starting silently.
Local Cargo validation is pending, as for P2.3a.

## 12. P2.4: one continuous-phase sampled allocation rule

P2.3a/b passed the user's local Cargo test. Trusted positive same-phase
increments now belong to the current snapshot's native allocation
coordinate regardless of how many ordinary windows the interval crosses.
Remove the two-second/2.5-second near-boundary attribution heuristic and
its redundant prior-tail repair. No positive increment is spread over
unobserved windows. A known unresolved cross-phase increment remains
Unallocated; auction, phase-edge, calendar and legacy rules and the
current per-window publication deadline remain unchanged. Tests assert
child/parent quantity and OHLC consistency when all are timely, sparse
windows, and late quantity exclusion while preserving the next delta.
Native source timing is unchanged; sampled OHLC is not a claim of exact
execution reconstruction. Local Rust validation is pending.

## 13. P3.1: drain the complete eligible FIFO horizon

P2.4 passed the user's local Cargo test. ActiveMarket::close_due now
retires every pending window whose deadline is at or before the fixed
cutoff, including rejected windows that produce no Bar. All emitted Bars
retain actual publication time; later deadlines require a new cutoff.
Replay delegates to the same drain rather than repeatedly scanning all
markets. The existing 2s deadline, receipt rejection and phase-edge
semantics remain unchanged. A regression test covers two due windows
and a third whose deadline has passed in processing time but not in the
frozen admission horizon. Local Rust validation is pending.

## 14. P3.2: runtime admission and lazy empty-window retirement

A pending nonempty window accepts observations from the runtime's
already admitted prefix until actual retirement, not a second receipt
cutoff. This matters when the native callback reservation precedes its
payload copy/receipt timestamp, or when the worker is delayed. The
existing two-second deadline still schedules closure; it is not an
upstream completeness guarantee. No callback outside the drained
prefix can reopen a retired window. For a window without a pending
object/timer, derive lateness from its own receipt deadline, admitting
equality and rejecting strictly later receipts. Keep source ordering,
subscription admission and interruption rules. Phase-close zero evidence
may repair only an existing pending matching window in the admitted
prefix. Tests simulate a reserved late copy, retirement, a subsequent
late increment, and exact/after-deadline empty windows. Native clock
and FIFO interleaving evidence and local Rust validation remain pending.

## 15. P3.3a: hybrid close for ordinary intraday windows

P3.1/2 passed the user's local Cargo test. A valid admitted observation
in a later window of the same continuous phase arms the preceding
ordinary pending window at max(window end, observation receipt), bounded
by its original two-second clock deadline. Positive and zero-volume
progress use the same rule, including a later empty window. No close
before the calendar end; Rebase/Unallocated do not arm a close. The
first qualifying receipt is retained. The existing native worker and
replay driver recompute the earliest deadline after input processing;
retirement still drains a bounded FIFO prefix and uses the actual
publication timestamp. Phase-end and calendar close behavior and
production grace budget remain unchanged. Added deterministic early,
pre-end, clock-fallback and equal-receipt replay cases. Local compilation
and full native replay remain pending.

## 16. P3.3b: phase-end progress is strictly later

Intraday windows ending at a continuous phase's actual close can now
arm early publication from the existing direct, trusted off-session
zero-counter evidence at a strictly later same-day source timestamp.
The eligibility time is the receipt, bounded by the unchanged two-second
clock deadline. Exact phase-end and final half-second snapshots remain
left-owned, and repeated equal-time increments do not arm early close.
The current phase-tail validity predicate and calendar Bar behavior are
unchanged pending P3.4. New tests exercise multiple exact-end positive
increments and later zero progress; unknown or contradictory turnover,
positive off-session increments and late observations cannot arm it.
Local Cargo and native replay validation are pending.

## 17. P3.4: final-phase coverage is not tail distance

P3.3a/b passed the user's local Cargo test. Planned Bar finalization no
longer uses distance from the last snapshot to the Bar end, including
actual continuous-phase close and day/week windows. Require that the
final continuous phase has been reached, so an entirely unobserved
later phase/day is still incomplete. Legacy fixture tail and unresolved
cross-phase transition checks remain separate. Off-session positive
same-day increments now explicitly invalidate the affected current
pending window, including a parent spanning the recess and a second
positive off-session observation after a zero. Never assign such quantity
to a price or reopen a retired Bar. Missing/invalid turnover with zero
quantity does not prove early closure but no longer vetoes clock closure.
Direct later trusted zero evidence is retained only as an early trigger;
no synthetic covered-through endpoint. Tests distinguish no tail from
an absent final phase and known off-session positive quantity from silence.
The two-second grace and cross-phase/auction rules remain unchanged.
Local Cargo validation and native acceptance are pending.

## 18. P4.1: recorded native replay ingress and oracle comparison

The production BacktestEngine probe now accepts a full event JSONL or a
snapshot-only legacy file. Select one instrument/connection; reject
recorded errors, disconnects, repeated connection generations and
subscription interruptions rather than merging counters across them.
A blank raw ExchangeID is preserved, as accepted by production identity
validation; the authoritative instrument query still provides the venue.
Print observed subscription acknowledgement status; snapshot-only evidence
cannot certify native coverage. Optional --through-ns controls the virtual
end without adding fake snapshots, and existing output files are not
overwritten. The existing 1m RB2701 comparison accepts both legacy
wall-time CSV and production replay integer-nanosecond CSV, and reports
virtual Bar publication lag P50/P95/P99/max within the fixed oracle range.
These are virtual publication timestamps, not measured live processing
latency. Native 44+4+2 comparison and local Rust/probe validation are pending.

## 19. P4.2a: experiment budgets on the common publication path

The user reproduced PASS for the independent synthetic BacktestEngine
probe. Explicit replay close budgets (including zero) are now selectable
with --ordinary-ms and --phase-end-ms. Native Live and existing replay
constructors keep the same 2000/2000ms default. Window classification
comes from the actual planned calendar end, including parents spanning
a recess; lazy empty-window retirement uses the same budget as pending
windows. Calendar day/week defaults remain unchanged. No source timing
or allocation rule is selectable. Local Rust and native oracle validation
remain pending; no production budget change has been selected.

## 20. P4.2b: bounded per-subscription quantity diagnostics

BarSeries now exposes scalar u128 totals for constructed/published,
pending, late, unallocated and invalidated projected quantities. Account
for discarded pending volume on interruption, unallocated interval,
invalidated window, overflow and finalization failure. Count projected
late trade/auction quantities without reopening windows, and record known
positive off-session quantity separately. The production replay probe
prints each currently subscribed BarType before disposal. These are
projection-level quantities, not a complete raw-volume reconciliation:
initial baselines, unknown/rebased source intervals, unsupported auction
quantities, non-admitted observations and pre-projection failures are not
asserted to be accounted for. Runtime shutdown may retire pending windows;
constructed Bars still require downstream acceptance. Native per-window
oracle comparison and local Rust validation remain pending.

## 21. P4.3 preparation: retained diagnostics and fixed native acceptance runner

User reports the synthetic production replay PASS with volume 2 and
2000ms lag. The pinned upstream BacktestEngine non-streaming end stops
actors before stopping data clients; automatic unsubscription can erase
active BarSeries before the probe inspects them. Retain aggregate
per-BarType replay diagnostics when a subscription ends; cancel pending
quantity explicitly and reset totals on client reset. The probe now
requires diagnostics for every subscribed series and checks constructed
quantity against actual actor delivery. No change to Live publication.
accept-native-rb2701.py runs the fixed three original slices (44+4+2),
with default, zero, and hybrid budgets via the production replay. It
preserves input SHA256, HEAD, rustc, per-run logs, CSV and comparisons;
zero/hybrid mismatches are experimental evidence, while default must
match all 50. The original local captures and actual completed instrument
query are prerequisites. No native comparison results are claimed yet.

## 22. P4.3 first native production replay result (2026-12-07)

User-reported completed run, instrument query:
`target/test-environment-state/simnow/run-1795876578845917616-25/events.jsonl`.
Fixed oracle, same three original slices:

| Policy | Ordinary | Opening | Closing | Total |
| --- | ---: | ---: | ---: | ---: |
| Default 2000/2000ms | 44/44 | 3/4 | 2/2 | 49/50 |
| Zero 0/0ms | 40/44 | 0/4 | 0/2 | 40/50 |
| Hybrid 400/1000ms | 44/44 | 3/4 | 2/2 | 49/50 |

All nine runs produced comparison results. No default or hybrid policy
passes the full fixed oracle. Ordinary and closing results reproduce the
prior research for those slices; opening requires separate investigation.
The summary alone does not identify the failing row or establish that the
default and hybrid failures are identical. Before changing aggregation or
budgets, inspect the opening comparison CSV, replay warnings and per-series
quantity diagnostics. The older ignored fixture path directly projects
observations; production replay additionally exercises live source-age
checks and runtime admission. Compare these paths and original opening
counter/auction facts if the difference points there. No causality is
asserted without the original local data. No production code or budget
changed. Full original evidence files and hashes not yet inspected.

## 23. P4.3 opening counter-prefix candidate

User supplied default and hybrid comparison CSV: identical missing 21:01
opening Bar (WH6 3071/3072/3064/3066, volume 21470); subsequent three
match, published 19748, late/unallocated 0, invalidated 10258 for 1m.
The invalidated quantity is only projected quantity, not all missing
source volume. Earlier native sample record establishes 19:53:17.500
zero volume/turnover and 20:59 matching 7207 at 3071, turnover exactly
221326970 with multiplier 10. Actual receipt of the first sample remains
unverified in this turn. The direct ignored probe bypasses live source
age, which is a plausible explanation, not a confirmed cause.

Candidate: distinguish a stale pre-open zero counter baseline from
standard current market data. Require known calendar coverage of the
previous business day's final phase and the current first matching
phase, source strictly after the prior final phase, receipt strictly
before matching, source not after receipt, volume and turnover exactly
zero, and source either closed or in the same business day's ordering/
cancel-only phase. Keep identity, lifetime, source order and counter
checks; observe through the same owner and prime only admitted Bar
subscriptions. Do not publish stale Quote/Book/Trade/Bar or assert ready.
No exception for stale trading phase, nonzero/unknown counters, receipt
after matching, missing calendar, or explicit interruption. This is a
shared Live/Replay rule, not a replay-only mode or a changed grace budget.
Regression tests cover these positive and negative cases through
ActiveMarket. Native 50-row re-run and local Rust tests required before
acceptance; default publication budget remains 2000/2000ms.

## 24. Failed opening candidate and evidence-only diagnostic slice

User reports all nine comparisons unchanged after 756a61b (default
49/50, zero 40/50, hybrid 49/50). The proposed pre-open stale-zero
exception is not validated by the native sample; withdraw that source
change and its candidate-specific tests rather than broaden it again.
The prior §23 is a historical candidate, not the current contract.

Add trace-level evidence at production source admission, counter result,
auction match, projection, subscription rebase and window invalidation.
The standalone probe opts in via CTP_REPLAY_TRACE=1 (pinned Nautilus
LoggerConfig::from_spec); default logging remains unchanged. No raw
snapshot mutation, synthetic prelude, policy change or WH6 oracle change.
Run only the original opening capture with default close policy and
inspect the CTP_REPLAY_TRACE prefix before deciding any further change.
Actual raw receipt/date fields are not available remotely. Local build
and trace evidence remain prerequisites for root-cause closure.

## 25. Release diagnostic level correction

User reproduced the opening failure but no CTP_REPLAY_TRACE messages
were emitted in the release probe. The pinned Nautilus workspace log
dependency enables release_max_level_debug (upstream Cargo.toml), so
trace macros are compiled out in release regardless of LoggerConfig.
Move the eight temporary diagnostic markers to Debug and enable Debug
with print_config in the opt-in probe. No change to aggregation, native
inputs or budgets. These per-frame messages are temporary debugging
instrumentation and should be removed after diagnosis. The source
admission/auction cause remains unconfirmed until the actual messages
or original source/receipt fields are inspected.

## 26. P4.3 native acceptance and source freshness separation (2026-12-07)

The root cause of the missing opening Bar was the shared source-age
rejection before counter observation, not the close budget. In the
original 2026-11-30 night capture (trading day 2026-12-01), the
19:53:17.500 zero baseline arrived at 20:55:13.199, the 20:59 auction
snapshot (7207 contracts at 3071) arrived 5.110s after its source time,
and the 21:00 snapshot (cumulative 7267) arrived 15.325s late. The
subsequent ordered snapshots also arrived late. The former five-second
gate could interrupt the counter and Bar streams despite valid native
counter continuity.

Commit 63c922d separates source-age admission for immediate Quote,
Book and snapshot-derived TradeTick publication from native counter
observation and Bar projection. Ordered, lifetime-valid observations
still pass the shared future-time, counter-domain, allocation,
subscription-admission and window-retirement contracts. A delayed
observation does not establish live readiness and suppresses immediate
standard publications in Live mode; immediate TradeTick is rebased
and book snapshots are requested for recovery. Raw diagnostics remain
independent. Actual interruptions still invalidate continuity. This
does not permit reopening retired windows or publishing a Bar before
its existing close policy allows it. HistoricalTest behavior is
unchanged. The delayed ordered native snapshot regression exercises
the production projection path.

User reports cargo test --locked PASS at 63c922d. The original opening
replay now publishes all four 1m Bars; first OHLCV is
3071/3072/3064/3066/21470, matching the repository WH6 oracle.
Published 1m quantity 41218; late/unallocated 0; invalidated 1499.
The latter quantity's exact attribution is not established by the
supplied prefix; the capture is truncated and does not establish
higher-period completeness.

User-reported fixed 50-row production replay:

| Policy | Ordinary | Opening | Closing | Total |
| --- | ---: | ---: | ---: | ---: |
| Default 2000/2000ms | 44/44 | 4/4 | 2/2 | 50/50 |
| Zero 0/0ms | 40/44 | 0/4 | 0/2 | 40/50 |
| Hybrid 400/1000ms | 44/44 | 4/4 | 2/2 | 50/50 |

P4.3 fixed native oracle acceptance is satisfied. Retain the existing
2000/2000ms production default; the hybrid result is experimental
evidence from one instrument and three slices, not a general latency
guarantee. Zero does not satisfy this oracle. Remove temporary
CTP_REPLAY_TRACE markers and probe logging override; keep regression
tests and bounded per-series quantity diagnostics. No new aggregation,
budget, or publication behavior changes in this cleanup. Full local
run artifacts and input hashes have not been independently inspected;
the cleanup commit still requires local compilation/test confirmation.

## 27. Source freshness and transport status separation

User reported the P4.3 cleanup HEAD 63cfb45 passes cargo test --locked.
The fixed 50-row RB2701 oracle is accepted; the following separate
MD source-time refactor does not change Bar policy or allocation.

At pinned Nautilus 4fe0e3c3, Binance Spot and Bybit parse and publish
ordered quote/trade observations without a generic absolute source-age
gate on the reviewed paths; Betfair derives trades from cumulative
volume. OKX's book-health monitor logs stale books separately from
sequence-based book recovery. DataEngine quote/trade dispatch stores
and publishes observations; Cache push_front does not sort ticks by
event time. RiskEngine market_order_price uses cached prices without
a source-age check on that path. Suppressing a delayed but newer
observation does not invalidate older cached prices. In particular,
SocketState in crates/common/src/messages/system/socket.rs expressly
represents transport availability, not market freshness or calendar
coverage.

Remove SOURCE_FRESHNESS_BUDGET, allows_source_age, source_is_fresh,
publish_immediate and the age-induced projection reset. Keep original
source/receipt timestamps, identity/lifetime validation, future
tolerance, source watermark, cumulative-domain checks, per-consumer
admission, actual interruption/recovery, separate TradeTick source
interval attribution and Bar close/retirement. No common projection
depends on the native source mode. Delayed but ordered observations
can be projected by all subscribed consumers under their own existing
contracts. This does not certify a price as suitable for immediate
orders and does not open unvalidated order capabilities.

Remove the per-instrument ctp-md-data and ctp-md-calendar pseudo
SocketState endpoints; retain real ctp-md transport events and existing
calendar validation, planning, error deduplication and quantity
diagnostics. This changes observable endpoint names; consumers must
use ctp-md for transport and data timestamps/session rules for age.
No new health protocol, timer, state manager or Core changes. Trader
account/transport status design remains outside this MD slice.

CtpMarketDataMode remains an explicit native source clock contract:
HistoricalTest still rejects native live Bar subscriptions, whose
deadlines use real time, but has no independent observation rules.
Replay already has a distinct historical virtual-clock boundary and
shares ActiveMarket without a source mode. Do not infer source type
from the SDK family or permit historical test feeds in production
trading nodes. MAX_CALLBACK_QUEUE_AGE is not source age and is
unchanged.

Regression: delayed and then timely ordered observations produce
QuoteTick, BookDeltas without age-induced CLEAR and valid TradeTicks
with original timestamps; older out-of-order arrival is rejected;
the same opening Bar remains volume 3. Existing actual interruption,
subscription boundaries and Bar tests remain. HistoricalTest Bar
admission rejection is tested with a configured calendar. Local
compilation and the fixed 50-row native replay must be repeated;
the previous P4.3 result is not new-commit evidence.

## 28. Mandatory trading calendar and trade projection

User reported ede7fce cargo test --locked and the fixed native Bar oracle
(default 50/50, hybrid 50/50, zero 40/50) passing. Those are prior-commit
results, not acceptance of this refactor.

TradingCalendar is mandatory for the standard CTP DataClient. A missing
exchange is rejected at client construction. After actual FuturesContract
metadata is available, require its normalized underlying product, not an
inferred wire-symbol prefix. Live connection also validates current local
civil-date coverage. HistoricalTest checks source-time coverage, not current
wall time; Replay validates configured exchange/product and shares the
source-time observation contract. Unknown dates/products never imply a
continuous trading phase. Known closed time remains a distinct result.
Quote/book projections retain their independent field validity; raw SDK
capture tools remain independent. No calendar data is invented for unsupported
production products. Current production calendar covers SHFE RB/HC/BU.

ActiveMarket has a nonoptional borrowed/shared MarketCalendar from construction;
Replay reset preserves the calendar. Production MarketObservationState::observe
takes an exchange calendar and product. The old isolated no-calendar synthetic
Bar fixture is cfg(test) only and does not exercise the live/replay API.
Remove MAX_TRADE_SNAPSHOT_GAP and calendar_configured. Same-phase ordered
CounterChange::Delta positive increments with a valid LastPrice are sampled
irrespective of silence duration. Real interruptions, invalid counters, day
changes, unknown/nontrading phases and cross-phase attribution guards remain.
Auction direct increments in the same matching or adjacent ordering/cancel phase
retain existing amount and phase checks, without an arbitrary 60s gate. No
claim of individual fill reconstruction. The shared auction candidate may
affect Bar opening recognition; other Bar allocation/coverage/deadline rules,
MAX_SNAPSHOT_GAP and 2000/2000ms defaults are unchanged.

Public calendar configuration is breaking: use Arc<TradingCalendar>, not
Option. node_data_tester defaults to config/calendar with explicit override.
The cross-venue routing unit fixture is synthetic and never used in production.
Tests cover missing exchange, actual live connect refusal for unknown product
and uncovered current date before native connection, replay constructor product
refusal, runtime uncovered source date, long same-phase increments and reconnect,
long auction ordering vs off-phase and invalid amount. Re-run all root tests,
examples and native 50-row replay; native environment verification and new
low-activity market samples remain outstanding.

## 29. Callback queue latency is not a feed gap

User reported e6122e9 cargo test --locked passing and unchanged native
Bar oracle results (default 50/50, hybrid 50/50, zero 40/50). The
previous failure at the final listed civil date was a fixture boundary
error: Oct 12 is fully covered, Oct 13 has unknown night assignment,
and Oct 14 is outside coverage. These are prior-commit results.

MAX_CALLBACK_QUEUE_AGE formerly failed ActiveMarket::process when an
admitted raw callback had waited over 5 seconds, discarding the frame
and initiating native generation recovery even if no event was lost.
Delete this condition and its constant. A valid FIFO prefix must not
be discarded solely because processing was delayed. Preserve the
monotonic receipt coordinate for subscription admission, and preserve
the original source and wall-clock receipt timestamps.

Keep the MD 1024-slot bounded callback transfer, try_reserve and
irreversible overflow/closed generation validity, overflow wakeup,
native disconnect recovery, Egress 256-event batches (at most 512
events and one marker outstanding), and actual delivery failure
recovery. EGRESS_RECOVERY_DRAIN_TIMEOUT remains a bound on waiting
for an explicit dispatcher receipt, not a market data age criterion.
No changes to Trader, SDK, Nautilus Core, queue capacities or Bar
publication policy. Do not claim completeness upstream of the SDK.

The Bar runtime's frozen FIFO prefix includes reserved slots;
deadline/retirement and observation receipt-time admission remain
independent of processing delay. Late processing can still delay
publication, and consumers must decide whether a cached market price
is sufficiently timely for their own decisions.

Pinned upstream 4fe0e3c3 data paths: Binance Spot, Bybit and OKX
send_data use EventSender; AsyncRunner owns an unbounded data channel,
and EventSender::send reports a closed receiver. Bybit book recovery
uses actual sequence validation. These inspected paths provide no
generic callback-age reconnect criterion. Do not replace our bounded
SPI/dispatcher transfer with upstream's unbounded ingress.

Regression: run the existing production worker mixed-consumer and
sparse-Bar tests both with ordinary monotonic receipt coordinates
and with coordinates shifted six seconds into the past. No actual
sleep and no changes to source/wall receipt timestamps. Preserve
Raw/Quote/Book/Trade delivery, independent consumer boundaries,
invalid-field handling, explicit recovery, Bar volume and retirement.
The sparse test checks genuine interruption separately in both age
cases. Existing callback overflow and Egress boundary regressions
remain unchanged. This simulates delayed processing at the worker
boundary, not a measured native SDK stall or throughput benchmark.
Repeat local compilation/tests and the fixed native Bar replay.

## 30. Validate time domain before committing the watermark

User reported e0b3b02 passing cargo test --locked and unchanged native
Bar oracle (default 50/50, hybrid 50/50, zero 40/50). These are
prior-commit results.

The existing 2s MAX_FUTURE_SKEW was a provisional guard against a
forward time coordinate poisoning the monotonic source watermark.
Clock skew and transport latency cannot be separated using only one
source/receipt pair. Nautilus pinned 4fe0e3c3 QuoteTick/TradeTick
constructors do not enforce ts_event <= ts_init; the inspected data
engine and adapter dispatch paths do not establish such an invariant.
Do not infer that removing the guard is safe: same-phase erroneous
forward coordinates can suppress subsequent valid observations and
advance Bar windows. The 2s value remains unchanged and provisional.

MarketObservationState::observe now owns time validation and commits
the watermark only after the market-time domain is resolved. It
distinguishes an old/out-of-lifetime ignored coordinate (None) from
an implausible forward time or invalid calendar/day domain (Err).
An old observation does not affect counter or projection state.
A future rejection interrupts the counter with InvalidTimestamp; a
domain rejection uses the existing InvalidTradingDay reason. Neither
commits the watermark. The common worker retains raw diagnostics,
rejects all standard projections on Err and interrupts its streams,
preserving the more specific counter reason. The next trusted sample
may establish a new baseline, never attribute uncertain volume to
its price. Known closed time (phase None after successful lookup)
continues to permit valid quote/book observations but not ordinary
trade attribution. This is an intentional tightening of standard
quote/book behavior on unknown coverage or TradingDay conflicts.
Independent quantity, amount and price validation remains distinct;
valid time commits even if a non-time field is invalid. Preserve the
existing exact continuous-close exception at unknown right coverage.
No correction, clamping or replacement of source or receipt time.

Remove split accept_time/observe calls from all test helpers and
recorded fixture paths; the latter remains fail-fast on domain errors,
including implausible future time, and ignores old coordinates without
interrupting Bar state. The legacy test-only phase resolver remains.
Production and Replay share the same observation. Tests cover
non-mutating source checks, both bad forward-time cases, raw-only
delivery, pending Bar invalidation, lower valid recovery coordinate,
book CLEAR, no attribution of the uncertain interval and ordinary
stale-frame handling without interruption. The clock bound is not
changed, and this does not resolve local clock synchronization or
prove a source timestamp is correct within the tolerance. Further
calibration needs actual paired source/receipt timestamps and trusted
clock evidence; existing native Bar comparisons cannot establish it.

## 31. Source/receipt clock-offset evidence

User reported 4e0ecaa passing the full local Rust suite and the fixed
native Bar replay (50/50 default, 50/50 hybrid, 40/50 zero).
MAX_FUTURE_SKEW remains the provisional 2s guard; no runtime changes.

Use the standalone research-native-clock-offsets.py on original
events.jsonl captures. Label each run's environment explicitly; never
pool separate files, native connections, recorded lifecycle segments,
instruments or reported business days. Preserve original file order,
integer nanoseconds, line numbers and SHA-256 inputs. Report signed
receipt-minus-source distributions (nearest-rank quantiles), negative
counts, strict leads over 2s, exact-boundary counts, source/receipt
steps, offset changes and regressions. Malformed rows are evidence,
not silently discarded successes; they break adjacency and produce
a nonzero exit with partial evidence retained.

Optional phase labels use the existing compiled ctp-calendar sessions
CLI and explicit instrument-to-product mappings; these describe the
reported TradingDay plan, not a complete session_at admission proof.
Unmatched times do not prove closure. Unknown calendars stay unknown.
The 2s counts are timestamp candidates, not actual production rejection
counts (other guards and subscription state are independent).
No credential fields are exported.

The original local native captures are not tracked in Git. Do not
infer production clock calibration from SimNow, TTS historical loops,
WH6 bars or JoinQuant ticks lacking original receipt timestamps.
Run the Python unit tests and capture the summary.json evidence; a
production conclusion additionally needs clock synchronization evidence
and representative actual production sessions.

## 32. Source order and runtime clock are independent

User reported 5,718 SimNow timestamp pairs in three captures (4,889,
505, 324), no negative receipt-minus-source offset and no leads over
2s. These samples do not justify a universal 2s clock assumption.
The largest observed offset was 3,715,698.793ms in the opening capture;
the reason is not established. The independent audit remains research.

Pinned Nautilus 4fe0e3c3 Bybit parse_ws_trade_tick and Binance Spot
parse_trade keep source and init time independently, without a
generic future-offset gate in the inspected paths. AtomicTime
time_since_epoch uses max(OS time, previous + 1ns), guaranteeing
monotonicity, not synchronization or absolute accuracy.
The generic BarAggregator handle_quote/handle_trade supplies ts_init
to its builder; BarBuilder rejects regressed ts_init. TimeBarAggregator
uses its runtime Clock for timer events and VirtualClock in historical
mode. This is not CTP's required source-time/session attribution.
References: crates/adapters/bybit/src/websocket/parse.rs:220-240,
crates/adapters/binance/src/spot/websocket/public_json/parse.rs:70-99,
crates/core/src/time.rs:324-365,
crates/data/src/aggregation.rs:74-101,265-290,1797-1906,1945-1974.

Delete MAX_FUTURE_SKEW and its InvalidTimestamp rejection reason.
A source timestamp that is valid in its own market domain and ordered
relative to the accepted watermark does not become invalid because a
different clock records a smaller number. No replacement threshold,
clamp, clock offset estimator, buffering or local-time substitution.
Keep parsing, lifetime, calendar/business-day validation before
committing the watermark, and independent counter/price checks.
An old coordinate is ignored without state effects. A proven domain
conflict still interrupts projections and must not advance the
watermark. Do not reset it at a reconnect merely to admit older data:
that could violate already published source order or reopen retired
Bar history. Equal source times remain admissible.

This deliberately accepts domain-valid forward source coordinates
even when their truth cannot be independently established. The
watermark guarantees nondecreasing accepted source coordinates,
not authenticity or upstream completeness; an undetectably erroneous
forward timestamp can still block later earlier observations. The old
2s gate only covered some such cases and could falsely reject correct
data when the local clock is slow. CTP snapshots lack an independent
authoritative sequence/time correction contract in the current adapter.
No automatic watermark reset or source correction is justified.

Live Bar source allocation, receipt-time deadline, frozen FIFO prefix
and retirement are unchanged. A later-window source observation can
arm early publication, but never before the prior planned window end
(max(end, receipt)); an off-session zero-progress observation likewise
requires receipt >= end. Runtime clock must be a correctly maintained
UTC epoch clock for live scheduling; wall-clock synchronization and
source-clock quality are deployment conditions, not frame validity.
Replay continues to use captured receipt on its VirtualClock and
requires ordered receipt scheduling. No claim that a misconfigured
clock can yield correct real-time close timing or complete coverage.

Regression: both signed receipt offsets in common worker projections
(+6s and -6s), original Quote/Trade/Book timestamps, ordinary Bar
volume, and no close before a planned end even if later source
progress has arrived ahead of the runtime clock. Proven business-day
conflict is rejected both within and beyond the former 2s bound, then
recovery and stale-coordinate suppression remain. No Bar policy,
Core, SDK, public API or calendar changes in this slice. Re-run local
Rust tests and fixed native Bar oracle.

## 33. Remove the production snapshot-gap budget

User reported 083aae7 cargo test --locked passing and the unchanged
native Bar oracle (default/hybrid 50/50, zero 40/50).
The previous MAX_SNAPSHOT_GAP=60s was shared by two production
cross-phase checks and two isolated historical non-calendar fixture
checks. Same-phase production projection already ignores silence
duration; actual interruption remains explicit.

BarSeries: when the spanning window is not covered by direct trusted
zero evidence and moves to another phase, the existing checks require
the prior observation no more than 1s before the prior phase end,
the current observation strictly less than 1s after the current phase
start, and equality of compressed trading coordinates at the join.
Consequently elapsed - prior.elapsed is the sum of those two distances,
strictly below 2s whenever those checks pass. The 60s check cannot
exclude any otherwise admissible transition; remove it. Do not remove
or endorse the provisional 1s phase-edge profile in this step.

BarObservations: preserve same-phase quantity sampling, exact
left-close requirement for a positive cross-phase increment,
Unallocated for a missing close or intervening matching auction,
adjacent-plan and existing right opening coordinate requirement.
The arbitrary prior-tail 60s test cannot establish attribution.
For a zero quantity with unknown amount, an observed first-second
coordinate in an adjacent phase is a valid current endpoint but not
a trusted zero-quantity-and-amount bridge. A spanning parent still
needs independent phase-edge/coordinate proof; a separately starting
window need not inherit the unobserved left tail. Remove the 60s
condition rather than transferring it to a smaller elapsed threshold.
Known zero quantity and amount direct-bridge policy is unchanged.
No new synthetic trades or bars, no changed auction policy.

The historical non-calendar fixture oracle retains 60s under
LEGACY_FIXTURE_MAX_SNAPSHOT_GAP, compiled only under cfg(test).
Do not interpret the old silent-gap and tail fixtures as native
market rules. No production path uses that constant. Existing
historical assertions are not changed. Further fixture migration is
separate from the production correction.

Regression: prior tail 5 minutes before recess, unchanged quantity
but missing amount at next phase open, then a valid positive
same-phase increment. The 30m spanning window must be invalidated,
but the new 1m window publishes only its own 1 contract. Existing
exact-close, unresolved positive gap, known-zero bridge, actual
interruption and sparse parent regressions remain intact. No change
to default/hybrid/zero publication budgets or Calendar, SDK/Core
or public API. Local compilation and fixed native replay required.

## 34. Close coordinate is not near-close proximity

User reported 0a10190 passing the Rust suite and unchanged fixed
native oracle (default/hybrid 50/50, zero 40/50).

Audit distinguishes left close, right opening profile, first-window
subscription coverage, auction/continuous attribution and runtime
publication. They are not one duration contract. The original
MAX_PHASE_EDGE_DISTANCE only mattered for production spanning-window
coverage; its other use was the historical unplanned close fallback.
auction_trade independently used a literal last-second interval.

A snapshot one second before continuous close leaves a trading
interval. For example, one trade at price 150 between that snapshot
and close followed by no trade in matching produces exactly the
same quantity/amount/LastPrice evidence as one trade in matching
at 150. The amount equality cannot distinguish these histories.
Use the actual left continuous close coordinate in the later auction
fallback; retain the same-business-day counter and amount checks.
Same matching, adjacent ordering/cancel and first-day zero/prior-day
baseline auction cases remain unchanged.

For a spanning Bar with no direct trusted zero quantity/amount
bridge, require the actual prior close coordinate instead of any
snapshot within the previous second. Keep the right opening profile
(< start + 1s), monotone compressed progress and adjacent coordinate
equality. Since prior.timestamp == prior.session.end, the prior
compressed end is exactly prior.elapsed; simplify that equality.
Known-zero evidence still bypasses the edge heuristic. An independent
new window and a window wholly in its final observed phase keep
their existing rules; the clock deadline does not require a last
second observation. No change to publication or reopening policy.

This is a conservative sampled-coordinate contract. An exact closing
timestamp is not an authoritative final-feed marker; same-timestamp
updates and unobserved trades remain possible. The change can reject
legitimate parent or later-auction projections when the source never
reports an exact left close and no separate proof exists. Do not
claim improved feed completeness or invent a close endpoint. A
stronger solution needs independent source evidence. Current native
50-minute comparison does not cover all parent or later-auction cases.

Remove MAX_PHASE_EDGE_DISTANCE, keep the old test-only one-second
unplanned tail oracle under LEGACY_FIXTURE_TAIL_DISTANCE and the
test-only 60s oracle; production close explicitly passes no fallback
for an unplanned window. No new runtime configuration or clock.
Tests intentionally replace the old near-close acceptance assertions:
exact close succeeds, last-second and earlier close fail without
proof, and exact close with contradictory amount or late reopening
still fails. Existing trusted-zero, exact-close, sparse final-phase,
calendar parent and real interruption tests remain.

The other literal first-second gates are not changed here. In
particular the mapping of opening Snapshot coordinates, auction
carry-in, and half-second minute assignment need a separate audit
against the existing external Bar profile. Do not infer their validity
from the deletion of the left near-close rule. The 2s publication
budget, Core, SDK and calendar are unchanged.


## 35. Positive reopen increments belong to a window, not a second

The user reported the Rust suite and fixed native oracle passing at bdf40a9: default and hybrid 50/50, zero 40/50 (the acceptance script prints matched/expected).

A direct trusted same-day positive counter delta between adjacent continuous phases without a matching auction, from an observed exact left close, has an identifiable right-phase interval under the sampled-coordinate contract of §34. No fixed elapsed time after the right open proves or disproves that interval's fit in a Bar. The source projection retains the positive quantity and the actual left endpoint in ContinuousDeltaEvidence. Each subscription must match its own admitted left endpoint and evaluate its own planned window. A new window must start at the right phase open; an existing spanning window must contain that open and retain adjacent compressed coordinates. A positive delta whose right prefix crosses the target window boundary is unallocated for that period, not moved to its last minute. Existing incomplete coverage is sticky; no reopening or synthetic endpoint. For a 10:15 exact close and 10:31:03 reopen, the 10:30–10:31 and 10:31–10:32 minute allocations are unknown, while the existing 10:00–10:45 compressed 30m window can sample the quantity once. The existing half-second window mapping applies to the right endpoint.

Do not change TradeTick, auction carry-in, unknown-amount zero opening profile, initial/reconnect coverage, close policy or Calendar/Core/SDK. The exact endpoint is still a sampled coordinate, not exchange finality, and OHLC remains sampled rather than reconstructed fills. Add production projection/admission regression cases at 10:30:03, 10:30:59.500 and 10:31:03; verify independent minute/parent quantity and unallocated diagnostics. Local compile and fixed native replay remain required.


## 36. Verified auction zero prefix

The user reported dc3b79a passing the Rust suite and the fixed native acceptance: default/hybrid 50/50, zero 40/50. CTP's client development guide states that matching-phase snapshots are published; it does not identify the first second of continuous trading as a finality signal. See https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md .

A verified first-business-day auction carry-in followed by a direct same-day counter delta of exactly zero quantity and zero turnover proves no additional trades in the interval. Accept this prefix regardless of elapsed seconds. The first continuous coordinate remains unchanged. Each subscription retains its existing priming and auction admission checks. Carry the verified auction only to a window containing the phase open. If the first continuous observation maps to a later window, do not synthesize or reopen the earlier window, or shift the auction volume forward; record the omitted auction as invalidated quantity and admit the later window's proven zero prefix. This deliberately does not reconstruct an earlier opening bar even if its publication grace has not yet expired. A larger current window containing the open may still carry the auction once. No broadening of positive matching-to-continuous attribution, unknown-amount zero, later-auction support, existing cross-day coverage or TradeTick policy. Existing exact coordinate/half-second window profile and publication rules remain unchanged. Regression cases cover 21:00:03, 21:00:59.500 and 21:01:03 with 1m and 5m consumers. Local compile and fixed native replay required.


## 37. Positive auction prefix and Bar attribution

The user reported abc4069 passing Rust tests and the native oracle (default/hybrid 50/50, zero 40/50). The CTP Client Development Guide §4.1.7 describes update-driven snapshots, variable millisecond coordinates, and matching-stage snapshots; no final-matching marker is established by the first continuous second. Neither the elapsed time nor aggregate turnover can in general identify the split of a positive increment across the matching/continuous boundary.

For the already verified first-business-day auction, the existing opening Bar profile includes the matching quantity. A direct trusted following positive delta, with valid LastPrice, belongs in total to a Bar containing the entire opening prefix. Under the existing sampled OHLCV contract it can be sampled once at the current LastPrice after the verified auction price; this is not reconstruction of fills or a claim that all the increment was continuous trading. Retain the same-phase sampling contract and the existing half-second coordinate mapping. The source projection offers the auction carry-in and delta without a one-second limit. The Bar subscription retains its own admission checks. When the mapped window starts after the phase open, the known auction quantity is invalidated and the positive difference is unallocated for that period; the current window is incomplete, not retroactively repaired. The next window can recover under normal same-phase rules. Larger windows containing the entire prefix can admit it independently. Opening-prefix evidence cannot initialize a calendar window with missing earlier business days; bypass the near-start check only when the new window starts at or after this phase open (positive requires equality).

Keep the TradeTick opening profile unchanged: its existing one-second guard is an admission heuristic, not proof of phase finality, and the Bar policy does not broaden it. No changes to later-auction support, unverified/inconsistent auction handling, unknown-amount zero, initial subscription/reconnect, calendar or publication policy. Regression cases use 21:00:03, 21:00:59.500 and 21:01:03 with 1m/5m consumers, distinct diagnostics, same-phase recovery and unchanged TradeTick suppression. Local compilation and fixed native replay remain required.


## 38. TradeTick adjacent auction-continuous delta

The user reported b6c0e0c passing the Rust suite and fixed native oracle (default/hybrid 50/50, zero 40/50). This supersedes the retained TradeTick first-second guard in §37, not any Bar rule.

A Snapshot-derived TradeTick is a sample of a trusted positive cumulative difference at the current valid LastPrice and source coordinate, not an actual individual fill or a claim that the entire difference occurred in the current phase. TradeTick has no phase-split or Bar-window field. A direct same-business-day counter difference from an AuctionMatching phase to its immediately adjacent Continuous phase spans only trading phases. The one-second opening gate cannot prove the actual split and arbitrarily loses valid observed volume under the sampling contract. Remove it; require matching phase end equal continuous phase start, same business day, direct CounterChange::Delta, positive quantity, valid LastPrice, and existing consumer priming. No new delay or configuration. Turnover remains optional for this sampled difference, unlike a matched-auction candidate emitted while in the matching phase. Keep auction_trade amount/phase verification, continuity loss, invalid price, unknown phase, counter regression, day reset and all other phase guards unchanged. In particular this change does not admit arbitrary positive gaps across recesses or allocate earlier auction volume when subscribing late. No changes to Bar projection, coverage, attribution or close policy.

Tests cover exact open, delayed and sparse open, a matching baseline without historical auction emission, duplicate suppression, reconnect and invalid price, and recovery with the next same-phase delta only. The §37 combined Bar/TradeTick cases now assert the sampled opening delta once at its native timestamp regardless of each period's admission; minute and parent Bar expectations remain unchanged. Local compilation and fixed native replay remain required. The 50 native Bar oracle alone does not verify every TradeTick case.


## 39. Missing turnover is not a counter conflict

The user reported b162f89 passing Rust and the fixed native acceptance (default/hybrid 50/50, zero 40/50). Cumulative volume is the primary trade-count invariant: a trusted zero quantity difference within a business day means no new counted contracts. Turnover is corroboration, not a second mandatory quantity field. However an unavailable amount is not the same as a supplied amount rejected by the counter validator (negative amount, nonzero amount at zero volume, regression, or changed amount with unchanged volume). The former Option-only normalization lost that distinction. Retain a turnover_conflicted flag on the counter sample, including when it becomes the next interval's previous endpoint. Do not alter the validated numeric amount, its independent recovery, or positive quantity semantics.

For a direct trusted zero quantity delta joining adjacent continuous phases of the same day without an intervening auction, neither endpoint may have an identified turnover conflict. A missing amount alone no longer blocks that recess bridge; known zero amount remains sufficient under existing rules. The Bar consumer still matches its own admitted left endpoint. This supersedes the direct no-auction part of the unknown-amount restriction in §§33–38. Retain the stricter amount requirement for off-session zero chains and early phase-close publication, and retain auction and other window rules pending separate review. An explicit amount conflict is not promoted to direct zero-recess evidence; existing independent fresh-window admission remains unchanged. The qualification is local to validated adjacent observations, not a claim that unavailable historical amounts can be reconstructed or that all upstream invalid representations can be distinguished from missing (SDK decimal conversion may normalize them first). No new threshold, configuration, or public API. Tests distinguish missing, unchanged, changed and regressed amounts, preserve the rejected endpoint flag, and check parent versus independent minute coverage. Local compilation and fixed native replay required.


## 40. Zero chain and publication evidence

The user reported e150552 passing Rust and the fixed native acceptance (default/hybrid 50/50, zero 40/50). Extend §39 to off-session zero chains without changing early publication.

A missing or rejected turnover endpoint must not erase the latest valid same-day turnover validation anchor. Validate supplied amounts against that anchor (nondecreasing amount, equal amount at equal volume), resetting at the next business day. Keep the direct amount delta dependent on two adjacent valid endpoints: the anchor is validation state, not reconstructed amount or counter continuity. An explicit conflict after a missing amount is now identifiable against the anchor. A subsequent valid amount can recover the numeric amount field but cannot restore a previously broken Bar zero chain. This does not identify invalid values normalized to absent by upstream conversion.

Apply the same qualified zero-quantity rule to each direct off-session link and the final link into the adjacent continuous phase without an intervening auction. Retain the original located endpoint, phase/day checks, subscription endpoint matching, and interruption/positive/conflict rejection. No synthetic observations or resurrection of retired bars. Missing amounts alone do not break a zero chain. Test missing intermediate amounts, missing final amount, contradiction after missing, contradiction followed by restoration, positive quantity and disconnect.

Publication is a separate contract. Keep the existing early phase-close candidate requiring a direct known zero quantity and amount from the actual left continuous endpoint to an off-session source coordinate, and retain the clock budget fallback. This is a local ordered-stream progress heuristic, not a final exchange watermark; broadening coverage evidence does not justify reducing the publication budget. No change to TradeTick policy, auction rules, Calendar or SDK. The stricter turnover anchor may reject amounts previously accepted after missing or rejected endpoints; this is intentional validation, not a new time threshold. Local compilation and fixed native replay required.


## 41. Opening coordinate is not first-second coverage

The user reported 1c0cc88 passing Rust and the fixed native oracle (default/hybrid 50/50, zero 40/50). A first subscription or post-interruption observation is a baseline/Rebase, not evidence of the missing prefix, even at the exact open. Preserve independent subscription admission, sticky invalidity, and retired-window guards. The next eligible intraday window may recover under the existing same-phase sampling rule.

Remove the BarSeries planned first-second prefix and cross-phase fallback thresholds. In the absence of any qualifying prefix (same-phase progress, auction, qualified zero bridge or positive reopen bridge), a new window requires its opening coordinate, including the existing mapped half-second source coordinate at ordinary boundaries. For an existing spanning window without bridge evidence, require exact left close and exact right open with adjacent compressed coordinates. Exact coordinates are sampled endpoints, not proof of exchange finality. A fresh minute at the exact reopening coordinate can still use its independent existing admission when the earlier parent is incomplete; 500ms after opening without a qualifying bridge no longer receives that fallback. With a qualified bridge, the delay itself does not invalidate coverage. Do not alter the legacy unplanned test oracle, the source projection's remaining auction/no-amount first-second profiles, half-second mapping, TradeTick, publication budget, Calendar or SDK.

Tests cover exact/500ms reopened parent edges, direct missing versus contradictory amount at exact/500ms reopen for minute and parent, and subscription/reconnect baselines at exact/500ms followed by next-window recovery. This is a conservative endpoint fallback; no claim that the exact coordinate reconstructs an unobserved prefix. Remaining source projection first-second conditions need a distinct audit, particularly a verified zero auction without a carried positive auction. Local compilation and fixed native replay required.


## 42. Empty auction prefix and exact opening fallback

The user reported c5f984a passing Rust and the native oracle (default/hybrid 50/50, zero 40/50). A verified first-business-day opening prefix is independent of a positive AuctionTrade carry-in. When the observed matching cumulative volume is zero, its empty prefix is known without inventing a zero-sized trade or a price. A direct trusted following delta may establish the opening prefix regardless of delay: positive quantity is sampled at current valid LastPrice only for a window containing the entire prefix, and zero quantity with neither endpoint having an identified amount conflict can establish a later quiet prefix. A supplied amount conflict during matching invalidates the planned auction coverage; missing amount alone does not invalidate a zero difference. Positive matching trades retain their existing amount validation. Rebase, subscription priming and skip-opening admission apply to both empty and positive prefixes. No fabricated price or Bar for empty windows. Cross-window positive differences are unallocated, not shifted to a later minute; a larger containing window may admit independently. Earlier missing calendar days cannot be covered by this prefix.

Replace planned source-projection first-second fallbacks with the exact opening coordinate; retain the legacy unplanned fixture profile only. Later-auction positive-volume Bar attribution remains unsupported; no broadening of later-auction fallback or independent parent coverage. TradeTick, calendar, half-second mapping and publication unchanged. Tests cover empty matching with missing turnover, delayed positive and zero differences, half-second mapping, independent minute/parent and absence of synthetic auction volume. Local compilation and native replay required. The fixed oracle does not establish the full later-auction domain.


## 43. Zero matching baseline subscription admission

The user reported 276 passing, 36 failing and 3 ignored after 4cb06b9. The failed ordinary boundary, parent, replay and worker tests share an initial matching observation with zero cumulative volume. §42 incorrectly broadened skip_opening_auction from guarding positive AuctionTrade carry-in to rejecting any opening_prefix, conflating coverage with historical quantity. A zero matching baseline contains no prior counted contracts; its direct subsequent increment belongs to the subscription's observed interval. Restore the positive-carry-in-only skip guard while retaining opening_prefix reset on Rebase. First continuous baselines, unsupported/contradicted auction evidence, positive pre-subscription carry-in, and all other coverage/retirement guards stay unchanged. No existing test expectations are relaxed. Add a subscription-level regression with zero versus positive matching baselines, including a subscription reset against a still-observed shared instrument stream, delayed first continuous sample, and independent Bar publication. This is a static diagnosis from the failed test names and inspected fixtures; full local tests and native acceptance must confirm it.


## 44. Native half-second mapping is an attribution convention

See [RB boundary research](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/rb-bar-boundary-research.md#half-second-mapping-domain-audit-2026-12-07). Preserve the existing single native CTP SHFE mapping as sample-supported, not exchange-proven. Do not infer a 500ms time translation from the usual snapshot frequency, and never change source event or receipt time. An exact :59.500 special case is nonmonotonic for a possible subsequent :59.800 ordinary observation; mapped-window regression can be classified as late by the existing retirement guard. The new research-only audit counts millisecond coordinates and mapped regressions independently of receipt cutoff. Do not expand the exception, add source-specific production profiles, or change publication budgets without independent native evidence. No production behavior changes. Broader SHFE/venue support and handling of observed mapping regressions remain unverified.


## 45. Native half-second audit disposition

The three user-reproduced RB2701 captures total 5262 observations, all on the 0/500ms lattice, with 84 ordinary last-second observations and zero mapped regressions in all five comparison periods. See [local audit reproduction](https://github.com/ligl/nautilus_ctp/blob/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f/docs/validation/results/rb-bar-boundary-research.md#native-millisecond-domain-audit-local-reproduction). The mapping is nondecreasing conditional on that lattice and the minute-aligned planned phases; add a full trading-day deterministic test of the property. Preserve the existing single production mapping and 2000ms default publication policy; no new admission restriction or public API. The general off-lattice counterexample remains unresolved, and a positive exact-close sample is still lacking. Close this specific audit for the observed RB domain, not for every SHFE contract or feed. Production behavior unchanged.


## 46. Matching admission is a quantity baseline, not a phase ban

The user reported 1360641 passing Rust. The overall admission audit finds an overly broad skip_opening_auction flag: §43 allowed an empty matching prefix but still set the flag on every initial matching observation. A first trusted matching baseline of zero followed by a verified positive matching increment would therefore incorrectly discard the observed carry-in and entire opening Bar. Zero cumulative volume establishes that no earlier same-business-day counted contracts need exclusion. Set the skip flag only upon the first trusted nonzero matching baseline; keep it sticky until the continuous observation or interruption. A frame without a trusted current counter cannot establish subscription priming or that flag. Positive initial matching baselines still reject historical carry-in; partial matching after such a baseline does not make an incomplete opening window complete. Extend the existing subscription baseline regression to zero/positive initial quantity, additional matching increment, and independent subscription reset. Verify volume, auction carry-in, OHLC, pending and published accounting. No change to shared auction verification, phase attribution, TradeTick, publication or calendars. Local Rust/native replay required. This is not a resolution of all raw counter quantity accounting; current diagnostics describe projected Bar observations, not all source increments.


## 47. Account for direct quantity rejected by Rebase

The user reported a486bd3 passing Rust and native acceptance (default/hybrid 50/50; zero output unchanged). Bar diagnostics are per subscription, not an exchange fill audit. A trusted direct positive delta can become Rebase because LastPrice is invalid, opening evidence is incomplete, or historical auction carry-in is refused. The activity then carries no continuous quantity, so ingest_window invalidates existing pending quantity but loses the newly observed direct increment from diagnostics. Once a subscription has a trusted baseline, account for the direct current CounterChange::Delta quantity as invalidated when its admitted observation is Rebase. Keep first-baseline exclusions, discontinuous differences, unprojected auction quantities and other noncontinuous coverage outside this narrowly scoped accounting step. No double count: Rebase carries no continuous trade quantity, and retained opening auction quantity is counted separately by existing window handling. No change to emitted Bars, source counters, publication, public diagnostics fields, or TradeTick. Extend admission regression and test invalid/missing LastPrice, duplicate, sticky invalidity, independent period recovery and sum of diagnostic categories against the known eight contracts. A comprehensive raw-counter conservation audit is not yet established; remaining auction/no-projection/continuity cases need separate treatment. Local validation required.


## 48. Unallocated interval evidence survives right-endpoint rejection

The user reported 5cc151d passing Rust. A direct same-business-day positive cumulative delta spanning nonadjacent continuous phases cannot be attributed even with an exact sampled left close. Classify it as Unallocated with its left endpoint, rather than losing the affected interval through Rebase. An admitted Unallocated observation has two independent consequences: account for its known quantity exactly once and invalidate pending windows intersecting the unresolved interval. Whether the right target window admits the observation must not suppress the latter. Evaluate the existing retirement/receipt admission against the original pending state, then apply range invalidation regardless of that decision; mark existing affected progress incomplete even if the right endpoint is rejected. Only ingest an admitted right window. Already retired windows remain immutable; earlier unaffected pending windows are preserved. Calendar-window handling follows the same distinction. No change to positive adjacent reopen attribution, ordinary same-phase sampling, source watermarks, subscription baseline or publication budgets. Tests span a completely unobserved continuous phase, exact/missing left close, timely/late right endpoint under a reserved-prefix scenario, independent 1m/30m quantities, and preservation of the earlier unaffected window. Local Rust and fixed native acceptance required. Auction-only and discontinuous accounting remain separate audit tasks.


## 49. Phase-ending windows retain the clock deadline

User reported 0c3bb62 passing Rust and fixed native acceptance (default/hybrid 50/50, zero 40/50 matched). The actual phase-end early trigger (§16, retained in §40) conflicts with the existing off-session positive-increment invalidation contract. Example: a valid final continuous sample, off-session zero quantity/amount at close+500ms, then positive quantity at close+1000ms, all within the default 2s deadline. If a timer runs between the two callbacks, the zero trigger irrevocably publishes a window that would have been invalidated if both had been admitted before retirement. A zero interval does not establish upstream finality or preclude a later unresolved positive increment. Remove the off-session zero early trigger; keep actual phase-ending windows on their configured clock deadline. Keep ordinary same-phase later-window progress, FIFO cutoff, all clock budgets (default 2000/2000ms, experimental 400/1000ms), zero-chain coverage and positive off-session invalidation unchanged. No new threshold, delay/sleep, exchange finality claim or published Bar mutation. Remove the now-unused receipt parameter from internal subscription admission; receipt remains on observations and the runtime clock path. Update the old early-phase-close tests to the revised contract, not to hide a regression: repeated exact-close positives remain left-owned, zero progress cannot shorten deadline, explicitly invoke close between zero and positive callbacks, and a positive after retirement is accounted as unallocated without changing published quantity. This reduces one unsupported early-publication heuristic; a finite clock budget remains a policy, not a proof of completeness. Local Rust and fixed native acceptance required.


## 50. Cache the shared Bar plan outcome

The user reported bc7cadf passing Rust and fixed native acceptance (default/hybrid 50/50; zero 40/50 matched). Engineering review: ActiveMarket owns a single source counter; TimedSnapshot caches validated LastPrice once; BarObservations owns only phase attribution and its per-day compiled plan; BarSeries owns per-subscription windows and coverage. Preserve these ownership boundaries. The shared plan previously cached success only; a deterministic calendar/profile compilation error could retain yesterday's plan, retain stale located/zero-chain evidence, and repeat compilation for every following snapshot. Store the per-business-day success or failure as a single cached outcome. On compilation failure clear only shared Bar attribution continuity; do not interrupt the source counter, Quote/TradeTick or unrelated pending Bars. Existing window coverage checks govern any parent spanning an unobserved phase/day. An immutable calendar cannot repair a rejected plan within that day. A new business day compiles independently, and no stale successful plan is visible via plan(). A failure to locate the accepted phase also clears local attribution continuity. Keep all ordinary allocation, subscription admission and close semantics. Add a real compiled calendar fixture with an unsupported matching phase only on a no-night day, surrounded by valid days; verify repeated error, absence of stale plan, unaffected direct source deltas and next-day recovery. No new public API, configuration or arbitrary timeout. No measured throughput claim. Local Rust and fixed native acceptance required.


## 51. Off-session positive intervals can affect ordinary pending windows

User reported dfeb52d passing Rust (the preceding shared-plan fixture needed full civil-date night coverage; production logic unchanged by the fixture corrections). The remaining off-session positive invalidation predicate restricted coverage loss to a phase-ending or spanning window. A direct positive cumulative interval from an earlier ordinary continuous observation to an off-session observation can include the unobserved tail of that ordinary window. A pending ordinary window cannot escape invalidation solely because it ends before the phase close. Preserve the existing same-day, admitted endpoint, sticky incomplete and retired-window guards; for an ordinary window reject the impact only when the positive interval's left endpoint is at or beyond its end. An intervening zero-quantity observation past the end therefore protects the earlier ordinary window from a subsequent off-session positive increment, while the phase-ending parent still follows the conservative phase-edge invalidation rule. The reserved FIFO prefix can contain observations beyond a nominal deadline; do not add a second receipt gate to pending windows. Test direct positive, zero followed by positive, and already retired ordinary window, with independent 1m/15m accounting and earlier unrelated quantity preserved. No new thresholds, source mapping, public API, or close policy change. Local Rust and fixed native replay required.


## 52. Bounded implementation review disposition

Baseline b9b24e8a817d83eb8e02b2bce9a1e1260018efac: user reports local cargo test --locked success and native acceptance default 44/44 ordinary, 4/4 opening, 2/2 closing; hybrid identical; zero 40/44, 0/4, 0/2. The acceptance script uses fixed 1-minute RB2701 comparisons, independent WH6 reference, native captures, production replay, instrument metadata and recorded receipt time. It records input SHA256, HEAD and rustc in inputs.json. Only default mismatch is a failing oracle (zero/hybrid are experiments). No claim that the reviewer independently executed these commands or received their raw logs. Do not convert repeated runs of the same oracle into independent samples.

### Current implementation contract (supersedes conflicting historical proposals)

- One immutable compiled exchange calendar; one instrument-scoped source time/counter owner; distinct subscription admission; shared per-frame price validation and per-business-day Bar projection; separate per-BarType OHLCV, coverage and retirement. No new manager, shared mutable global, alternative third-party allocation profile or Core modification.
- Source ordering, contract/calendar domain, trusted cumulative quantities and explicit transport interruptions are independent of wall-clock age, quiet markets and publication latency. No arbitrary production silence, queue age, future skew or near-boundary coverage thresholds. Counter and price validity are separate. Known zero does not mean a transport watermark.
- Retain native SHFE ordinary :59.500 allocation and phase-end left ownership, unmodified raw source time. Conditional monotonicity on the observed 0/500ms lattice was tested; general millisecond monotonicity is not guaranteed. First verified matching prefix and adjacent no-auction reopening use their own evidence; no historical subscription quantity import. Known positive unresolved intervals invalidate affected pending windows independently of right-endpoint admission. Per-series diagnostics account for projected quantities, including direct rejected Rebase increments, not every raw source quantity.
- Sparse output: no fabricated zero-volume Bars. An otherwise admitted same-phase window is not invalidated solely by silence. Explicit missing prefixes, unknown phase coverage, counter errors and interruptions remain distinct. Independent higher-period windows do not require successful publication of each child window.
- Ordinary same-phase progress may shorten a pending deadline; actual phase-ending windows retain configured clock cutoff, with no off-session zero early trigger. Default 2000/2000ms remains unchanged; 400/1000ms is a research candidate, not a new production default. Live uses reserved FIFO cutoff; Replay uses recorded receipt ordering; shared finalization preserves immutable retired Bars and actual ts_init. Finite publication is not a guarantee of exchange completeness.
- BarObservations caches both plan outcomes for the immutable business-day configuration. No stale successful plan fallback. A Bar plan failure is not a source counter or Quote/TradeTick failure.

### CtpBar

`market_data::CtpBar` carries a flat OHLCV projection, the original Nautilus BarType and timestamps, and one required whole-contract `Quantity` for market open interest. Subscribe to `CtpBar::data_type(bar_type)` with an explicit CTP client ID. Standard and custom demand share the same generations, window admission, native subscription and clock deadline. A later output subscriber attaches to the running series. The final unsubscribe retires it. The worker always emits the eligible standard Bar first. Custom demand adds a single extension if the last admitted observation supplies valid OI. A qualified zero-trade observation can replace the window's OI, including with a missing value. OI does not create a sparse window or alter retired windows, volume accounting, or the daily finality gate. For a parent produced by a separate standard aggregation, `CtpBar::from_last_child` requires the actual final standard child and its matching extension. Direct Tick aggregation can observe OI changes in a sparse child window that has no Bar.

Nautilus caches each event under its own standard identity. Strategies using the custom topic can feed `bar()` to indicators. Standard Bar subscriptions use Nautilus' automatic indicator handling. The EMA probe registers Nautilus' `RefCell<ExponentialMovingAverage>` directly with the standard Bar actor and compares its value and update count with the CtpBar consumer and an uninterrupted EMA reference. Approved local history is queried through native requests with inclusive event-time bounds and visibility checked against the client clock. See [local history](ctp-historical-market-data.md#ctpbar-本地历史) and [implementation and evidence](../testing/data-acceptance.md#ctpbar-离线实施与验收).

### Engineering disposition

Keep the existing ownership split; no evidence supports adding a general abstraction or a wholesale aggregation rewrite. The unplanned fixture entry points and the legacy-specific silence/near-tail branches were originally test-only. S retires those paths and migrates relevant assertions to the actual planned path (see S migration record below); this change awaits local regression. Historical non-calendar oracles remain reproducible at the pre-S snapshot. The production contract is unchanged. No measured performance bottleneck established; do not claim optimization without a controlled benchmark. Known scope of §51 remains conservative; do not invent new edge rules to force arbitrary synthetic inputs to match a historical reference.

### Acceptance and next gate

Close this bounded RB2701 implementation/refinement review on the above reported regression baseline. Keep P3 evidence collection open and do not promote the entire market data subsystem to verified production. Current Bar capability gate in bars::supports_instrument permits SHFE RB/HC/BU and minute/hour/day/week LAST external bars; the fixed native oracle only verifies RB2701 1m slices. Synthetic higher-period/calendar/coverage tests are separate, not independent native day/week or HC/BU evidence. Still required: real sparse/low-activity captures, independently covered native larger periods and other enabled products, official/independent timestamp attribution evidence including off-lattice cases and positive exact phase-close quantity, original SDK live scheduling and disconnect/overflow evidence, controlled throughput/latency/allocations baseline, and complete source-to-projection diagnostics if that becomes a stated requirement. Do not widen Bar support to other exchanges or change defaults from this oracle. No claim that all B/M/T acceptance items or the 37 original issues are closed. Missing empirical evidence must not be replaced by speculative implementation complexity. P4 account/funds/reconciliation is a distinct work package; begin by reviewing its existing code and actual evidence against the unified-account contract and explicit read-only trading gate. Do not unblock execution or claim formal production approval on the basis of this Bar review.

## 53. S migration of legacy non-calendar test paths (2026-12-10)

Pre-migration source and exact old synthetic tests: [fixed snapshot 4d5f032](https://github.com/ligl/nautilus_ctp/tree/4d5f032d5026264d6a788fdd4e372d84d8f95b1e/src/data). The old fixtures were never native calendar/receipt acceptance; some expected semantics contradict §52. No production scope, window attribution or cutoff setting changed.

| Legacy assertion | Current planned-path evidence |
| --- | --- |
| Closed-phase counter regression and quarantine | Same sequence in closed_frame_counter_is_not_ignored_by_bar_consumer, compiled calendar |
| Pending window retirement, no reopen after disconnect | a_gap_retires_pending_intraday_windows_without_reopening_closed_bars migrated to actual TradingDay; worker_recovery_isolates_gap_quantity_and_retires_interrupted_bars |
| Positive trade-only OHLC/volume, no invented empty bars, cross-period consistency | five_minute_bar_uses_the_same_trade_deltas_without_filling_empty_minutes migrated with actual calendar/admission and independently calculated turnover; zero_volume_windows_do_not_publish_before_or_after_a_trade |
| Break and new business-day counters | recess_increment_without_close_endpoint_is_not_allocated_to_the_reopen; worker_recovery_rebases_across_market_boundaries; calendar_resolves_the_night_session_before_accepting_the_ctp_trading_day |
| Silence as continuity loss and missing near-tail snapshot | Old policy superseded: worker_sparse_silence_is_not_a_counter_or_bar_interruption; sparse_ordinary_parent_closes_without_a_timely_following_snapshot; sparse_parent_keeps_same_phase_quantity_but_not_interrupted_intervals |
| Opening balance and auction trade distinction | Old synthetic nonzero auction balance cannot prove an opening prefix; first_auction_frame_alone_is_not_a_verified_trade, matching_subscription_baseline_excludes_only_historical_auction_quantity, empty_first_auction_provides_prefix_without_synthetic_trades, verified_auction_positive_prefix_requires_a_containing_window |
| Product-specific snapshots | minute_bar_uses_each_contracts_own_snapshots migrated to HC/BU actual calendar paths, wrong wire symbol rejection and own volume |
| Session-local 12m/1h windows | Old rule superseded by compressed business-day windows; planned_periods_follow_compressed_business_day_not_session_reset and located_segment_window_keeps_exact_recess_and_half_second_boundaries |
| Ignored historical SimNow replay without recorded receipts/adoption | Archived exact original oracles; production replay via accept-native-rb2701.py and market-replay (not a claim the old inputs satisfy new contract) |

Removed legacy session locator, observe_legacy_fixture, unplanned BarSeries::ingest/close_legacy_fixture, test-only 60s gap and tail oracle, and branches for planned=false. The actual planned logic is preserved; no new market algorithm. All new/migrated assertions require local regression before marking the S migration accepted.
