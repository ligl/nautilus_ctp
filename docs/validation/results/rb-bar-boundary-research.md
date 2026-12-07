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
The numerical comparison was independently executed against repository data
in a research script; this equivalent Python entry still needs local
execution. No production code changed.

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
