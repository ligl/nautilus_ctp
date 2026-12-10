# S — Data Projection performance review (2026-12-10)

Scope: offline cleanup regression, not performance optimization or production certification. Source: owner-provided report.json from target/validation/project.daPpjh, six paired measurements and one 20-day soak per version. Baseline C: 46376d76a775490bb76681dd5f6547b40af97127. Candidate measured at reported unified validation baseline 58bada0b9cf1899fafd8076f34e30b376d7f7316. The original report's verdict is MEASURED_REVIEW_REQUIRED; this document records the subsequent engineering review, not a new run.

## Paired median regression (%)

Negative is better. Paired statistics are not ratios of separate medians.

| Workload | elapsed | throughput regression | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| raw | -1.16 | -1.21 | -0.84 | -0.69 | -1.29 | -9.99 |
| bars-5-periods | -1.43 | -1.45 | -0.64 | -1.90 | -7.55 | -18.94 |
| quote-book-trade | -0.99 | -1.00 | -0.80 | -1.07 | -7.76 | -1.99 |
| all-projections | +0.04 | +0.04 | +0.22 | +0.22 | -1.68 | +7.57 |

All-projections elapsed paired range -3.47% to +1.20%; throughput regression range -3.60% to +1.19%. P99 and max are variable; quote/book/trade P99 ranges -26.43% to +53.07%. No stable optimization claimed.

## Soak

| Metric | C | S |
| --- | ---: | ---: |
| instruments | 12 | 12 |
| simulated days | 20 | 20 |
| frames | 864240 | 864240 |
| max pending per series | 2 | 2 |
| pending capacity | 240 | 240 |
| initial memory KiB | 7852 | 8064 |
| final memory KiB | 8288 | 8444 |
| total measured elapsed s | 7.401184724 | 7.626078436 |
| median day elapsed ms | 369.575445 | 380.7929545 |

Candidate memory stable from day 2. Total elapsed +3.04%, final memory +156 KiB (+1.88%). Single soak per version cannot establish causal regression or prove unbounded lifetime behavior.

## Review disposition

Accepted for S cleanup scope: no blocking degradation observed in paired throughput or central latency, no pending expansion or sampled post-warm-up memory growth. The modest soak slowdown is recorded, not ignored. No predeclared numerical threshold; no production performance certification. Preserve original report locally. The later post-relocation layout audit and S exit are recorded in the phase checkpoint. Deferred execution and native-market capabilities remain unverified.

[Phase checkpoint](../plans/ctp-trader-r1-checkpoint.md) · [Validation index](../README.md)
