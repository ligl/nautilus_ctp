# Dependency upgrade candidate — 2026-12-08

Status: LOCK_RESOLUTION_AND_REGRESSION_PENDING. Previous validated baseline: 4cb8ba9ee4ef52abf311250999f609977ec4a3a1. The candidate was fast-forwarded to main by explicit user request; upgraded acceptance remains pending.

## ctp2rs 0.2.0 upgrade — 2026-12-19

The current dependency upgrade is tracked separately from the 2026-12-08 candidate below. ctp2rs upstream released `0.2.0` at `c116be6813aded017e155e36daf77d3dda84b33a`, replacing bindgen/libclang with pure-Rust code generation, retaining CTP 6.7.13 and removing the 6.7.11 feature. The approved OpenCTP feature now selects upstream-supported CTP 6.7.2. Manifests and direct lockfiles are updated in the root package, `tools/ctp-capture`, and `tools/market-replay`; CTP-specific capture of `OrderMemo` remains limited to the 6.7.13 SimNow feature. The local 6.7.2 libraries are the upstream bundled Linux SDK, not a supplier-verified TTS distribution. Version probing and offline tests do not establish TTS front compatibility. Full regression and final acceptance are recorded in the current Trader checkpoint.

| Dependency | Previous | Candidate |
| --- | --- | --- |
| NautilusTrader develop | 0.69.0 / 4fe0e3c3b60f05b31f8682f24609d5914ddd4267 | 0.70.0 / 663695d39621a249858e2e05c64b1e2035d5b803 |
| ctp2rs master | 2bad971d48d30ee5923f75e82f39dd58b8fe0af9 | 0.1.11 / f5d1e3244bb1e8831742e0efbe7a707780e39261 |

The GitHub branch heads were read on 2026-12-08. Nautilus is 472 commits ahead; ctp2rs 3 ahead (release and macOS path changes). All six manifests use one immutable revision per dependency. Persistence probe's direct Arrow requirement follows upstream 60.2.0 to avoid incompatible Arrow major types. Preserve the existing CTP 6.7.13, OpenCTP 6.7.11, and probe-only LocalCTP feature choices. Upstream minimum Rust is 1.100.1. No new upstream dependencies or SDK feature choices are added by this patch.

Reviewed old/new trait signatures for DataClient, ExecutionClient, ExecutionEventEmitter, TaskGroup, Money, CacheView. New ExecutionClient::supports_order_status_query defaults true; override false for the read-only CTP client which does not implement targeted order status reports. New DataClient::allows_implicit_default_routing defaults true; preserve the existing routing behavior in this dependency-only candidate. Other upstream changes (including callback scheduling, reconciliation, cache validation and bar warmup) require local compilation and behavioral regressions. No claim of full compatibility based on signature review.

The environment creating this candidate has no Cargo/Rust compiler or direct git network access. Existing Cargo.lock files intentionally remain historical, not hand-edited; the upgrade is NOT a --locked buildable release until Cargo resolves all six locks. Use local Cargo with Rust >=1.100.1:

```bash
git ls-files '*Cargo.toml' | while IFS= read -r manifest; do
    cargo update --manifest-path "$manifest" || exit 1
done
```

Review all six lock diffs, check pinned revisions and dependency duplication, then run both ABI unit tests and the existing execution-account and MD regression entry points. Compile the independent probes against their own locks. Do not treat main as a validated upgraded release before resolving locks and checking compatibility. Historical accepted evidence applies to the prior pinned baseline; upgraded dependency evidence is separate. No actual order submission or broker connection required by this upgrade.

## Local upgrade regression — 2026-12-09

User reports Cargo resolution progressed to running the integration test binary after an anyhow 1.0.104/1.0.105 lock conflict; the earlier --workspace-only update was insufficient. User reports integration 24 passed, 2 failed, both LiveNode construction failures. Upstream 663695d `crates/live/src/node/mod.rs` and `builder.rs` confirm process ownership is acquired atomically on build and released by ProcessOwner::drop, not LiveNode::dispose. All three node-building sections in tests/integration/venue_routing.rs now share a test-only Mutex, with explicit node drop before releasing the test lease. Other tests remain parallel; no dependency additions or production behavior changes. Rerun the integration test under its normal parallel harness for both SDK families. Lockfiles remain to be synchronized from the user's local resolution; no claim of full regression success yet.
