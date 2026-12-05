# Official Adapter Integration Contract — Pure Rust

Date: 2026-11-11  
Status: revised; supersedes all Python/PyO3 proposals.

Execution planning and evidence requirements are tracked in [validation-plan.md](validation-plan.md). The component responsibilities below guide the implementation. Static API findings do not substitute for runtime compatibility results.

The [active CTP Rust adapter design](ctp-rust-adapter-design.md) applies the pinned guide to the current implementation and tracks the delivery sequence.

The adapter uses [ctp2rs](ctp-binding-selection.md) only within its private `src/ctp_api/` boundary. Other modules use adapter-owned Rust interfaces and values. The [CTP API boundary](ctp-rust-adapter-design.md#ctp-api-封装边界) defines ownership and visibility. The [CTP requirements](ctp-requirements-map.md) drive acceptance.

## Confirmed domain boundary and refactoring policy (2026-12-05)

Nautilus connects to the CTP gateway, not directly to the underlying exchanges. The real CTP funding account is the shared capital, margin and risk boundary across authorized exchanges. Exchange remains the market identity and rules boundary; instrument retains its actual exchange venue. Never duplicate or invent per-exchange capital accounts, or exclude unimplemented markets from account-wide risk and recovery evidence. Provider account / multi-venue routing is an integration candidate pending runtime verification, not a change to the underlying domain fact. The implementation follows domain-driven refactoring, not incremental patches to an incorrect model; preserve valid mechanisms and evidence, not obsolete interfaces. See [domain refactoring design and acceptance](ctp-domain-refactoring.md). Core remains unmodified.

## Non-negotiable architecture

1. The entire `nautilus_ctp` implementation is **Rust only**. No Python interface, Python façade, PyO3, or Python runtime.
2. All source code, documents, binaries and tests live in independent `ligl/nautilus_ctp`.
3. **Never modify, fork or patch NautilusTrader Core.**
4. Reuse the upstream Nautilus Rust crates and public client traits. Pin all Nautilus crates to the **same immutable upstream revision or compatible published version**.
5. Prove compilation and real Rust `LiveNode` registration using a standalone Cargo package. Do not claim success from existence of traits alone.

## Official references and correct interpretation

- [Developer guide: Adapters](https://nautilustrader.io/docs/latest/developer_guide/adapters/) describes *in-tree* adapter crate wiring and optional Python projections. Its instructions to modify the upstream Rust workspace or PyO3 registry **do not apply**.
- [Concepts: Rust](https://nautilustrader.io/docs/latest/concepts/rust/) confirms a complete pure-Rust engine, Rust `LiveNode`, independent Cargo binary, and Nautilus crates on crates.io; hence Python is **not** a required runtime or integration boundary.
- [Rust live trading how-to](https://nautilustrader.io/docs/latest/how_to/live_trading_rust/) offers Rust builder patterns (exact location and compatibility must be checked against pinned source).
- Out-of-tree direct Rust adapter registration is a **compatibility test to perform**: build adapter crate implementing public `DataClient`/`ExecutionClient` and corresponding factory traits, then register via public `LiveNode` builder/factory APIs in a standalone executable. The official Rust docs support independently compiled Rust applications; they do not automatically prove every intended CTP factory signature is public and stable.

## Standalone package architecture

See the [crate framework and module layout](ctp-rust-adapter-design.md#crate-框架) for proposed module paths and state ownership.

```text
ligl/nautilus_ctp (single Cargo package named nautilus-ctp)
  src/                          Rust data/execution adapter with ctp2rs at the SDK boundary
  bin/compat_smoke.rs           Existing factory-registration smoke target
  tests/integration/            Rust integration tests
  test_data/                    Captured deterministic fixtures
  validation-probes/            Independent experimental validation packages
                     |
                     v
    nautilus-live + nautilus-data + nautilus-execution
    nautilus-common + nautilus-model (unmodified crates)
```

CTP C++ SDK at the FFI boundary is unavoidable external SDK code and **does not introduce Python into the implementation**.

## Stage 0 proof of independent Rust integration

- Instantiate an adapter through public Rust interfaces without vendoring/modifying Nautilus.
- Add it to a Rust `LiveNode` via public builder/factory interface, start and stop without CTP SDK (mock transport).
- Deliver a typed `QuoteTick` and optionally `Bar` to `DataEngine` and a Rust strategy subscriber.
- Deliver a controlled `OrderAccepted`, `OrderFilled`, and account report through the public execution path; verify Engine/Cache.
- Verify same lockfile/revision and no duplicate versions of Nautilus types.
- Verify restart and persistence limitations **in the native Rust deployment**. Prior claimed Python-client Redis/PostgreSQL restriction is inapplicable and must not be carried into the Rust-only design.
- Run tests and capture commands/output. Until executed, the result remains **UNVERIFIED**.

## CTP-specific P0 tests retained

- Trading-session-aware K-line aggregation: irregular morning/lunch/night sessions, holiday, trading day, no-update bars, volume counter reset.
- MD and Trader connection sessions must be modeled independently.
- HEDGING and simultaneous long/short, today/yesterday split, explicit CTP OffsetFlag, order identity, duplicate fills, disconnection and fail-closed reconciliation.

## Risk statement

**Supported at a product level:** Rust NautilusTrader runtime, Rust LiveNode, public Rust crates and standalone binaries.  
**Still needs compile/integration proof:** exact external adapter factory registration and event propagation using current pinned crates.  
**No permitted fallback to Python or upstream Core patches.** If a required API is unavailable, search public Rust composition alternatives; otherwise flag the feature as blocked rather than silently changing constraints.
