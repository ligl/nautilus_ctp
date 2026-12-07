# RB2709 / RB2701 timestamp attribution and close semantics research

Status: research, not an accepted production design. Source tree: 6a5aed30d3ffcafe671fc5d4f2be1d0e2db21ab9.

## Independent RB2709 comparison (2026-12-07)

Inputs: repository JoinQuant RB2709 CSV, SHFE 2026 calendar, and raw WH6 RB2709
1/5/15/30/60-minute CSV. 50,740 snapshots, 148 positive cumulative-volume
increments, 290 contracts over four business days. The comparison uses
common complete windows within the fixed capture/reference range and the
existing planned trading-time coordinates. Each observed positive delta is
assigned to the reported snapshot LastPrice and timestamp; planned matching
snapshots, if present, are assigned to the opening window. No coverage-distance
or fixed-delay filtering. This is a retrospective attribution experiment, not a
Nautilus runtime test, proof of individual fills, or transport completeness.

| Period | WH6 positive bars | Plain half-open + exact phase close | Existing ordinary half-second shift |
| --- | ---: | ---: | ---: |
| 1m | 94 | 94 | 93 |
| 5m | 67 | 67 | 67 |
| 15m | 46 | 46 | 46 |
| 30m | 33 | 33 | 33 |
| 60m | 20 | 20 | 20 |
| Total | 260 | 260 | 259 |

Plain rule: 260 matches, 1560 both absent, zero missing, zero extra and zero
OHLCV differences. Shift rule: 259 matches, 1559 both absent, one missing
and one extra, zero differing paired bars. The absent windows are not by
themselves proof of zero trades.

Positive exact ordinary-minute timestamps:
- 2026-12-02 22:59:00.000: volume 26 -> 31, price 3059; WH6 22:59 has 5.
- 2026-12-04 14:59:00.000: volume 109 -> 110, price 3059; WH6 14:59 has 1.

Positive ordinary half-second timestamp:
- 2026-12-03 22:58:50.000: cumulative 74, amount 2271080.
- 2026-12-03 22:58:59.500: cumulative 76, amount 2332640, price 3078.
- 2026-12-03 22:59:00.500: same cumulative volume and amount.
- WH6 22:58 has exactly 2 lots at 3078; no 22:59 bar. Shifting this
  snapshot to 22:59 is demonstrably wrong for this input.

No positive delta at an actual continuous-phase end or its last half second
in this sample; it cannot validate that positive endpoint case.

The previously documented native SimNow RB2701 44-minute sample supported
ordinary half-second shift (see ../ctp-bar-aggregation.md). The two samples
are not from identical contracts/feeds/timestamp provenance. Do not infer
which source transforms timestamps or make the shift universally true.
Require raw native source capture + independent WH6 reference before
changing the production attribution profile.

Reproduction entry: `python3 validation-probes/research-joinquant-boundaries.py`.
The independent comparison was reproduced by the user locally after the
probe arithmetic fix `7af1366` (2026-12-07): 50,740 snapshots, 148 positive
increments, two positive exact ordinary-minute timestamps and one positive
ordinary half-second timestamp. Plain: 260 match / 1560 both absent;
half-second: 259 match / 1559 both absent / 1 missing / 1 extra. The two
mismatches have the exact timestamps and values documented above.
No production code changed.

## Candidate publication contract

1. Keep source event time, source-specific allocation coordinate, local receipt
   time and publication time separate. CTP UpdateTime/UpdateMillisec is not
   proven last execution time.
2. Keep regular minute boundaries distinct from actual continuous-phase
   closes. Exact ordinary-boundary positive deltas belong to the following
   window under both profiles. Exact actual phase-end positive deltas are
   candidates for the last window; validate with native data.
3. Normal timer eligibility at window end; process a bounded admitted FIFO
   prefix before finalization. Do not impose a fixed wait or use last-tick
   distance alone to invalidate a bar. Clock boundary is not proof of
   upstream completeness.
4. If a snapshot assigned to an already published window arrives after the
   cutoff, do not silently discard it, assign it to the wrong window, or
   reopen an immutable standard Bar. Preserve source/counter facts and
   report late/unallocated quantity. Explicitly decide whether the phase-end
   window needs a different confirmation policy; a timer cannot ensure a
   not-yet-arrived final trade is included. Any fallback or bounded wait
   must be documented as policy rather than proof.
5. Validate the same policies with live receipt ordering and virtual
   receipt ordering, including simultaneous timer/Tick, delayed callbacks,
   empty final windows, exact phase close, reconnect and multi-period
   windows. Track actual publication latency and late quantity.
6. Keep the existing native RB2701 50-bar oracle and RB2709 260-bar
   comparison range fixed. Do not change production rules to fit the
   JoinQuant source until timestamp semantics and phase-close policy are
   resolved.

## Next experiment: isolate allocation from publication

The reproduced historical result establishes that the source is sufficient for
the observed retrospective reconstruction, not that all needed events are
available at a real-time boundary. Do not infer a transport watermark from a
snapshot's proximity to the boundary, or from a quiet connection.

Keep allocation and publication separate in the experiment:
- For normal continuous-phase boundaries, use the existing calendar windows.
  Determine the allocation coordinate before evaluating whether the window
  is already retired. Do not shift source event or receipt timestamps.
- Evaluate plain and ordinary-half-second attribution as distinct hypotheses.
  The latter is supported by the existing native RB2701 oracle, while the
  former is supported by the JoinQuant RB2709 oracle. Do not make a
  per-contract exception or claim a source-specific production profile is
  established until native data is independently checked.
- Compare a no-fixed-delay clock policy to the existing production baseline.
  At a timer boundary drain only the bounded admitted FIFO prefix. A same-time
  input must be processed before the close when it belongs to that prefix.
  A following-window increment does not block preceding-window publication.
- An observed positive increment assigned to a retired window must be
  accounted for as late/unallocated, not silently added to another window.
  Continue the trustworthy cumulative counter baseline. No retrospective
  mutation of a published standard Bar.
- Treat actual phase-end positive increments separately. A snapshot timestamp
  equal to the phase end belongs to the final window under the candidate
  allocation rule; the ordinary half-second shift does not apply there.
  A positive exact-close sample has not yet been observed in this RB2709
  fixture. A final snapshot that has not entered the queue cannot be included
  by a local barrier. Test synthetic ordering and acquire native evidence
  before deciding on a phase-close-specific policy.

Acceptance must include zero silence-based invalidations in the candidate,
explicit accounting for positive observed quantity, no generated zero-volume
bars, unchanged calendar alignment, per-BarType chronological publication,
and separate measurement of publication lag and late quantity. Preserve the
native 50-bar and JoinQuant 260-bar oracles; the latter uses assumed receipt
time equal to source time and cannot measure actual network delay. Stress
synthetic delayed arrivals, exact ties, and phase-close arrivals after the
timer. Do not change production code or replace the existing runtime path
until these constraints are reviewed.

## Simulated clock-boundary experiment (2026-12-07)

Independent numerical calculation against the repository fixture, not an
execution of the production Rust adapter. Constant synthetic receipt lag
preserves snapshot order. The idealized timer admits inputs at or before its
cutoff, including an exact tie. It retires all elapsed calendar windows,
including those with no positive quantity. Each observed increment belongs
to its assigned window or is reported as late for that period; no transfer
to the next window. The two-second experiment is a simplified grace policy,
not the existing production baseline with coverage invalidations.

Plain allocation, zero fixed grace:

| Synthetic lag (ms) | Match | Missing | Different | Extra | 1m late contracts |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 260 | 0 | 0 | 0 | 0 |
| 100 | 260 | 0 | 0 | 0 | 0 |
| 250 | 260 | 0 | 0 | 0 | 0 |
| 500 | 260 | 0 | 0 | 0 | 0 |
| 501 | 259 | 1 | 0 | 0 | 2 |
| 1000 | 259 | 1 | 0 | 0 | 2 |
| 1500 | 255 | 5 | 0 | 0 | 10 |
| 2000 | 254 | 6 | 0 | 0 | 13 |
| 2500 | 254 | 6 | 0 | 0 | 13 |
| 5000 | 250 | 7 | 3 | 0 | 15 |

At 501 ms, the two lots of the 22:58:59.500 snapshot miss the 1m cutoff,
but remain timely for every larger subscribed window. At 5000 ms the
5m and 15m windows each have one late contract, while 30m and 60m still
have none. The independently checked volume invariant per period is
accepted quantity + late quantity = 290. Zero-delay half-second profile
still has the known 259/260 match and one extra. A 2s grace with plain
allocation and lag up to 2500ms matches 260/260 on this particular sample;
this is not a general latency bound and not evidence that 2s is required.

Reproduce with:
```sh
python3 validation-probes/test-research-joinquant-boundaries.py
for lag in 0 100 250 500 501 1000 1500 2000 2500 5000; do
  python3 validation-probes/research-joinquant-boundaries.py --receipt-lag-ms "$lag"
done
python3 validation-probes/research-joinquant-boundaries.py --receipt-lag-ms 2500 --close-grace-ms 2000
```

The user reproduced all eight focused regression tests successfully and the
0/100/250/500/501/1000/2000/5000 ms scenarios on 2026-12-07. Counts and
per-period quantity accounting match the independent calculation. No production
code changed.

### Implementation consequences

- A retired horizon cannot be derived solely from previously published
  nonempty windows. An empty elapsed window is equally retired. This does
  not imply materializing every empty window or scheduling empty-bar timers;
  derive eligibility from the publication horizon and actual calendar
  window. Distinguish an admitted FIFO prefix from future arrivals so a
  delayed worker is not mistaken for a delayed source.
- A late increment for a 1m series may be timely for 5m or 1h; decide
  retirement per BarType, not globally, and maintain the shared counter
  baseline once.
- Keep original exchange event time and local receipt time. Equality at the
  timer cutoff is defined by admission order in a real runtime, not by
  timestamp comparison alone. A local barrier can drain reserved callbacks,
  but cannot see a callback that has not yet been admitted.
- For actual phase ends, an exact endpoint belongs to the last window.
  Synthetic tests prove the attribution/eligibility distinction, not that
  such endpoint snapshots will arrive by the cutoff. Native capture with
  actual receipt times is needed to decide a distinct final-window
  confirmation policy. No native quote-capture JSONL is present in the
  inspected repository tree; do not infer timing from JoinQuant.


## Native receipt-offset audit

The new research-native-boundary-latency.py reads native probe JSONL with
ActionDay/UpdateTime/UpdateMillisec and received_ns. It requires a selected
business day, symbol and uninterrupted acknowledged MD connection, does not
invent the initial cumulative delta, and reports noncontinuous increments
separately. Both attribution hypotheses are evaluated at an inclusive clock
cutoff per period. CSV records positive exact-minute, half-second and
phase-end events and all late increments. Zero late volume is not proof of
upstream completeness.

Receipt offset is not pure network latency. Clock synchronization, source
timestamp convention and callback cost matter. TTS 7x24 replay is unsuitable
for real-world latency inference. Use SimNow during actual trading hours
or production read-only MD. This tool awaits execution against local native
captures. No production code changed.


### Native RB2701 receipt-offset audit: local reproduction 2026-12-07

User-reported output from the existing SimNow RB2701 20261203 legacy
snapshot-only capture (4889 snapshots; no connection/subscription events).
The first cumulative volume of 67915 is not an observed increment.
1315 continuous positive increments total 11038 lots, with 15 positive
ordinary exact-minute and 7 positive ordinary half-second observations.

| Population | Min ms | P50 ms | P95 ms | P99 ms | Max ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| All snapshots | 197.005770 | 1063.350911 | 1592.232012 | 2175.864661 | 4364.872564 |
| Positive increments | 201.458700 | 1058.547427 | 1611.640013 | 2327.202096 | 4364.872564 |

All receipt offsets are nonnegative. Under ideal inclusive zero-grace
cutoff, 1m plain attribution counts 10946 timely and 92 late lots; existing
half-second attribution counts 11034 timely and 4 late lots. Each larger
period counts 11038 timely, zero late under both hypotheses. These are
observed quantity counts over the capture, not a WH6 Bar comparison over
the historical 44-window oracle. A net reduction in late quantity does
not independently establish correctness of shifting source timestamps:
allocation must be validated against independent WH6 OHLCV. Receipt
offset includes clock skew, sampling convention, and processing/transport
delay; no physical one-way latency inference is justified.

No exact continuous-phase-end snapshot was recorded in this capture.
Subscription continuity and real-time completeness remain unverified.
The CSV of individual boundary and late increments has not been supplied;
cannot yet identify the remaining four lots, their cutoff excess, or
whether any affected windows are within the fixed 44-bar oracle. Next
inspect the existing audit CSV and separately obtain exact phase-end
evidence. Production rules remain unchanged.

Candidate design direction: keep native half-second attribution as the
existing independently tested hypothesis, not a latency compensation
heuristic. No fixed ordinary-window grace is the latency-first candidate;
a small grace cannot be selected from global receipt-offset percentiles.
Measure cutoff excess of positive increments by allocated window, and
separately test actual final-window publication with late exact-phase-end
input. Explicitly account for late increments without changing their
assigned windows or already-published Bars. A phase ending is not a
source-delivery acknowledgement.


### Four residual late lots, native RB2701 (2026-12-02 night)

User supplied the four half-second-profile late rows:
| Source time | Assigned end | Cutoff excess ns | Quantity |
| --- | --- | ---: | ---: |
| 22:46:58.000 | 22:47:00 | 390597719 | 1 |
| 22:47:59.000 | 22:48:00 | 173011679 | 1 |
| 22:48:59.000 | 22:49:00 | 98618229 | 1 |
| 22:55:58.500 | 22:56:00 | 49143046 | 1 |

All are in the fixed 44-window oracle. At ideal inclusive cutoff with
fixed 0/50/100/200/400/2000ms grace, residual quantity is 4/3/2/1/0/0.
This does not establish a universal bound; no grace has been selected.

A source-progress trigger is a distinct candidate: for ordinary windows,
the first observed snapshot allocated to the following window is evidence
that this ordered local stream has advanced. It is not proof of all upstream
trades being delivered. The source timestamp, assigned coordinate, receipt
and wall-clock publication remain separate. A pure progress trigger can
wait indefinitely on a silent symbol. A bounded hybrid publishes at the
earlier of the progress trigger (not before the window end) and a clock
deadline. The clock deadline is a latency policy, not completeness evidence.
A real phase close is excluded because exact endpoint increments belong left.

The new research-native-close-policies.py compares retrospective, pure
clock, pure progress and hybrid policies against the fixed native WH6
44-window oracle using recorded receipt timestamps. Both allocation
hypotheses are evaluated, no WH6 feedback is used to assign data, and no
production code is modified. The simplified observed delta at LastPrice
is a candidate, not a guarantee of exact OHLCV for coalesced executions.
The tool requires local native input and has not yet been run against it.


### Ordinary native 44-window close-policy comparison: reproduced locally

2026-12-07 user output, fixed 2026-12-02 22:15–22:58 end labels:
retrospective plain 32/44, half-second 44/44, both 10818 observed lots.
The half-second evidence-only policy matches 44/44 with median
549.518726ms and maximum 1842.770974ms. The following results are
idealized publication timestamps from recorded receipt times, not runtime
latency measurements.

| Half-second policy | Matches | Late lots | Median ms | Max ms |
| --- | ---: | ---: | ---: | ---: |
| clock 0ms | 40 | 4 | 0 | 0 |
| hybrid 50ms | 41 | 3 | 50 | 50 |
| hybrid 100ms | 42 | 2 | 100 | 100 |
| hybrid 200ms | 43 | 1 | 200 | 200 |
| hybrid 400ms | 44 | 0 | 400 | 400 |
| hybrid 1000ms | 44 | 0 | 549.518726 | 1000 |
| evidence only | 44 | 0 | 549.518726 | 1842.770974 |
| clock 2000ms | 44 | 0 | 2000 | 2000 |

Clock 400ms also matches all 44; hybrid 400ms can publish earlier for
some windows (min 0ms), without increasing the modeled maximum.
400ms is a candidate budget on this sample only; no production setting
has been approved. The plain profile remains wrong even with unlimited
retrospective data. Do not select attribution by minimizing late volume.

### Actual phase-end follow-up

Extend the existing probe to allow the final continuous-phase minute.
An exact phase-end sample and its final half-second stay in the final
window under both hypotheses. Multiple snapshots with the same exact
source time may be admitted; that time alone does not establish finality.
For the experimental progress trigger, require a strictly later same-day
observation with zero volume delta; positive cross-phase increments are
reported, not silently assigned. This is stream progress, not proof
of upstream completeness. If there is no such observation, the final
pure-progress policy is unresolved. A clock policy may still be simulated;
count cutoffs beyond the last recorded receipt, which cannot establish
observed capture coverage. No production code has changed.

Existing native closing slice from previous local validation:
target/validation/simnow-054-close-bars.PM0HYP/events.jsonl (business day
2026-12-01), fixed two closing bars ending 2026-11-30 22:59 and 23:00.
Local file existence and updated tool execution remain to be checked.


### Actual phase-end experiment: local reproduction 2026-12-07

Six focused tests passed. Native RB2701 legacy capture (business day
2026-12-01) includes one front connection, one login, one subscription
event and 324 snapshots. The comparison probe does not certify continuous
subscription coverage. Fixed end labels 2026-11-30 22:59 and 23:00:

- 22:59:59.500: +1 lot at 3065, receipt 1796050800577228771,
  577228771ns after session end.
- 23:00:00.000: +0 lots, receipt 1796050802011204079,
  2011204079ns after session end.
- No later snapshot in this capture. Pure progress leaves final window
  unresolved. No positive exact phase-end increment was observed.

Retrospective plain attribution differs in both windows (1716 lots);
half-second attribution matches both (1718 lots). The fixed range
includes a left boundary affected by attribution, hence totals differ.
With half-second attribution the 0/50/100/200/400/1000/2000ms hybrid
matches are 0/0/0/1/1/2/2 of 2, with late lots 17/17/17/8/1/0/0.
At 1000ms the first window publishes at 521.515670ms after its end,
the final window at 1000ms. No tested cutoff is beyond last receipt.
These are modeled, not measured adapter publication times.

Ordinary 400ms and actual phase-end 1000ms budgets with the hybrid
trigger fit the two independent native slices (46/46). The four
opening-window oracle is separate and not yet replayed with this
candidate. Budgets are sample-supported, not universally correct and
not approved as production defaults. Exact phase-end positive input
and absent final snapshots require deterministic synthetic tests.
A longer fixed wait does not establish upstream completeness.

Proceed to candidate design in ../design/ctp-bar-publication-refactoring.md.


## Source-authority decision (2026-12-07; supersedes source-specific proposals)

The adapter has one native CTP data contract, shared by Live and Replay.
JoinQuant/WH6 tick data is supplementary research only. WH6 bars are an
independent comparison reference. Neither third-party source can define
an alternative production allocation rule. Earlier two-profile comparisons
remain valid historical experiments, not proposals to support both
profiles. The 260/260 plain JoinQuant result is not a production CTP
acceptance requirement. The native SHFE half-second mapping has support
from the recorded native/WH6 comparison, but official specification and
cross-feed generality are not established by that observation alone.
Do not force third-party timestamps into the native convention.
The 57cdc4c implementation introducing CtpBarAttribution is reverted
in full; the single native path and prior API are restored.


## Half-second mapping domain audit (2026-12-07)

The user reported 60db13b passing Rust and the fixed native 50-bar oracle (default/hybrid 50/50, zero 40/50). Re-read the independent evidence above: native retrospective plain 32/44 versus half-second 44/44, closing plain 0/2 versus half-second 2/2; JoinQuant retrospective plain 260/260 versus half-second 259/260, with a displaced positive 22:58:59.500 snapshot. These are distinct sources and contracts, not a reason for per-source production profiles.

The CTP Client Development Guide §4.1.7 (https://github.com/ctp-api/CTP-Quantitative-Trading/blob/main/CTP%20Client%20Development%20Guide.md) states two pushes per second are typical but millisecond coordinates may be 300/800 rather than 0/500. This is not a guarantee of the native SHFE allocation convention or proof that the reported update time is the time of every fill. As an implementation comparison, vn.py BarGenerator.update_tick (https://github.com/vnpy/vnpy/blob/master/vnpy/trader/utility.py) uses tick hour/minute to partition observations; this is another aggregation convention, not evidence about exchange matching times. No authoritative specification proving the SHFE ordinary :59.500 shift has been located in this review.

The existing exact-coordinate exception is not globally monotonic over arbitrary valid source milliseconds. Example: ordinary 09:00:59.500 maps to the next minute, then 09:00:59.800 maps back to the previous minute. MarketObservationState can admit both in source order, but BarSeries::reject_retired_or_late can classify the latter as late solely because its mapped window precedes progress, even if receipt is before the cutoff. This is a theoretical counterexample, not a reported native occurrence. Do not silently generalize the exception to >=500ms or rewrite timestamps; either would change quantity assignment without evidence. Preserve the single native production mapping, final-half/exact-close rules, public API and close policy. No production behavior change in this audit.

Extend research-native-boundary-latency.py to report continuous and positive milliseconds histograms, ordinary last-second milliseconds, and per-policy/per-period mapped window regressions against the greatest previously observed index, including zero-delta observations. Each regression prints the prior source/index, current source/index and observed quantity. This is a retrospective mapping audit, not an adapter runtime or late-quantity oracle. Existing CSV and receipt metrics unchanged. Run against the fixed native capture first, then other independent native SHFE captures. An absence of regressions in a sample is not a universal monotonicity proof. Resolve unsupported coordinates and broader product/venue support only with independent native evidence; do not reopen the third-party attribution-profile proposal.


### Research calendar reader correction

The native audit could not start on the user-provided 49-snapshot RB2701 capture (TradingDay 20261127): the shared Python research reader still hard-coded the removed COMMODITY_2300 schedule identifier. Resolve RB assignments on the business day with exclusive valid_until, using the configured schedule, night date and day templates. This also repairs the dependent JoinQuant and native research probes. Add current-repository and synthetic assignment transition/overlap regression tests. No production Rust calendar, Bar attribution or acceptance oracle changes. Local Python tests and native audit remain required.


### Native millisecond-domain audit: local reproduction

User-reported execution of the corrected research reader on 2026-12-07:

| RB2701 TradingDay | Snapshots | ms=0 | ms=500 | Other ms | Positive increments | Observed contracts | Ordinary last-second observations |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2026-11-27 | 49 | 25 | 24 | 0 | 28 | 228 | 0 |
| 2026-12-01 | 324 | 162 | 162 | 0 | 164 | 2057 | 4 |
| 2026-12-03 | 4889 | 2474 | 2415 | 0 | 1315 | 11038 | 80 |
| Total | 5262 | 2661 | 2601 | 0 | 1507 | 13323 | 84 |

No mapped window regressions or regressed quantity in either hypothesis at 1/5/15/30/60m. The ordinary sample contains seven positive ordinary :59.500 increments, the closing sample two. The latter also contains one positive final-half-second increment and one exact phase-close observation with zero increment. No positive exact phase-close observation in these samples. The 49-row sample has source/receipt offset around 47.87h, no ordinary last-second observations and no use as contemporaneous latency or attribution evidence. The 4889-row sample is snapshot-only, not evidence of subscription continuity. The 324-row sample passed the probe's subscription checks.

At inclusive zero-grace cutoff, the ordinary sample has 92 (plain) versus 4 (half-second) late contracts at 1m; the closing sample 26 versus 20 at 1m, and 11 under both hypotheses at 5/15/30/60m. This is a modeled cutoff comparison, not production publication latency or attribution proof.

On the observed 0/500ms lattice and the minute-aligned RB phases, the allocation coordinate is nondecreasing: an ordinary final half-second moves forward by exactly one lattice step, the next ordinary exact minute shares that allocation coordinate, and the actual phase end remains in its left window. Compressed trading-time offsets preserve order across recesses. Integer window partitioning preserves the resulting order. Add exhaustive lattice tests over the planned RB trading day, including the night segment, all phase ends and supported comparison periods. This is a conditional mathematical property, not an official exchange timestamp contract. Retain current native mapping and existing close policy. Do not reject off-lattice source coordinates or broaden the shift without independent evidence. Other SHFE products, venues, live production feeds and positive exact phase-end quantities remain outside this audit's proof. Local Rust regression execution still required.
