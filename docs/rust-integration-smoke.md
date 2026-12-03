# Stage 0: Pure Rust out-of-tree integration smoke

## Purpose

Prove **a standalone Cargo package** can refer to the published Rust traits and register external factories using public `LiveNodeBuilder` methods without editing NautilusTrader Core. No Python/PyO3 or CTP SDK is involved.

Source contract:
- [Client factory traits](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/common/src/factories/client.rs)
- [LiveNodeBuilder registration methods](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/crates/live/src/node/builder.rs)
- [Run live trading in Rust](https://github.com/nautechsystems/nautilus_trader/blob/4fe0e3c3b60f05b31f8682f24609d5914ddd4267/docs/how_to/run_rust_live_trading.md)

## Instructions

Requires Rust toolchain >= 1.99.1 (confirmed in the pinned workspace manifest; see [baseline](validation-baseline.md)) and available Cargo dependencies/network access:

```bash
cargo check --bin nautilus-ctp-compat-smoke
cargo run --bin nautilus-ctp-compat-smoke
```

Expected program output after successful compile/run:

```text
External Rust data/execution factories accepted by LiveNodeBuilder
```

**Recorded evidence:** `cargo check --locked` and `cargo run --locked --offline` passed on 2026-11-11 with Rust/Cargo 1.99.1. The program printed the output above and exited 0. See [G0-REG-001](validation/results/g0-registration.md) for commands and scope. The smoke retains its binary name within the current `nautilus-ctp` package.

This smoke proves only factory registration; factory `create` intentionally returns an error. Calling `build()` or `run()` is out of scope and expected to fail until functional stub clients are added. Next gate is implementation of complete `DataClient` and `ExecutionClient` mocks with `LiveNode.build`, start/stop, events, cache and reconciliation.

Subsequent work added a separate [node probe](../validation-probes/tts-node/README.md), leaving this registration example intact. Public factories now construct minimal clients in that probe, with real LiveNode start/stop and a real TTS connection failure/cleanup path. See [NODE-LIFECYCLE-001](validation/results/node-lifecycle.md); account, instrument, strategy and business reconciliation remain unverified.

## Fixed upstream revision

`4fe0e3c3b60f05b31f8682f24609d5914ddd4267`

All Nautilus crates use that exact revision. Do not mix git and crates.io Nautilus versions or add `python` features.

## Status

| Gate | Status |
|---|---|
| Public trait and builder signatures inspected | PASS (source review) |
| Standalone Cargo package prepared | READY |
| cargo check | PASS |
| cargo run | PASS (registration only) |
| LiveNode build and lifecycle | PASS for separate probe's basic subcases; full G1-01 pending |
| Data/execution event propagation | NOT IMPLEMENTED |
| Session-aware bars and CTP semantics | NOT IMPLEMENTED |

This is validation infrastructure, not a production adapter.

The [validation plan](validation-plan.md) defines the wider goal and stage gates. This registration smoke covers only part of G0; it does not satisfy the full Stage 0 lifecycle/event proof in the integration contract.
