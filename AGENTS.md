# Engineering instructions

## First principle — Nautilus is the client of this adapter

NautilusTrader is the design authority for the adapter's purpose, public contracts, domain model, ownership and lifecycle. CTP is an external source of facts, execution capabilities and constraints, not a second domain system to implement. The task is to satisfy the Nautilus consumer correctly, not reproduce CTP's business architecture or provide a complete CTP management system. This principle takes precedence over older implementation plans, checkpoints and fixture assumptions.

For each feature, start from an actual locked Nautilus consumer and its standard mechanism; identify the specific missing external fact or translation; implement only the smallest required adaptation. If a Core state differs from a valid venue observation, that is normally an input to Core reconciliation, not an invalid observation. Separate fact validity, report representability/coverage, Core application and command-specific native admission. Do not require complete broker business reconstruction, already-matching Core state, or unrelated capabilities before serving a valid standard request. Do not invent facts or weaken an evidenced safety constraint; if the locked public interfaces cannot represent a required fact safely, document the exact limitation. Temporary fail-closed fixture gates are not target domain requirements. Review and remove obsolete mechanisms instead of extending them.

## Context

Read [README](README.md), [documentation index](docs/README.md), [domain constraints](docs/architecture/ctp-domain-refactoring.md), [implementation contract](docs/architecture/ctp-refactoring-implementation.md), [development principles](docs/development/ctp-adapter-development.md), [testing](docs/testing/README.md) and [current checkpoint](docs/testing/trader-checkpoint.md). Read task-specific design and actual source. Git history is evidence, not an alternative current architecture.

Read [Nautilus architecture and adapter contract study](docs/architecture/nautilus-adapter-contract-study.md) before changing adapter behavior. Inspect the locked upstream Adapter Developer Guide, the relevant trait, its actual Core caller and lifecycle/error paths, plus applicable standard tests. Distinguish shared rules, examples and venue exceptions. An exception requires concrete venue evidence and a focused test; do not infer architecture from CTP or fixture limitations. Recheck the study against the lock on dependency upgrades.

## Invariants

- This is a Rust NautilusTrader CTP adapter, not an independent trading engine. Do not modify upstream Nautilus Core or ctp2rs. Verify actual locked upstream interfaces and semantics before designing. Use standard Nautilus execution, cache, portfolio and reconciliation mechanisms instead of a parallel economic ledger.
- Use Nautilus Venue, Account and Instrument semantics as the target. CTP is the external access/fact boundary; actual account funding and exchange-specific rules constrain that mapping. Never fabricate per-exchange accounts or fictitious native facts. No invented commission, margin, close-offset or settlement mapping. Ask for evidence when authoritative facts are absent.
- Preserve validated Data, Calendar and Provider contracts unless there is a demonstrated defect or necessary interface change. Keep both mutually exclusive SDK features working, and support no-SDK modules. Do not change dependency pins without explicit scope and regression.
- Keep designs minimal, state bounded and evidence-driven; no sleeps to conceal synchronization defects. Keep source, tests and documentation aligned; do not weaken valid assertions to make tests pass.
- Default to offline testing, local SDK fixtures and replay. Never contact real or simulated trading fronts, place/cancel actual orders, confirm settlement or mutate live account state without explicit authorization. Keep credentials, raw private logs and SDK state out of Git.

## Workflow

Before planning online SimNow tests, read the [canonical environment/service-window reference](docs/development/test-environments.md#simnow-两套环境与开放时段现行研究基线2026-12-16), identify the actual local profile and check the Shanghai time and applicable trading day. Use the first environment (`simnow.first.local.toml`) for actual market-close, business-day rollover and settlement evidence; the second (`simnow.local.toml`) is a scheduled API-test environment, not a continuous 24-hour service. Do not schedule connections outside known windows, infer exact broker front hours from trading sessions, or silently substitute environments. Existing authorization requirements remain unchanged.

Inspect source and contracts, implement coherent changes, test locally, update authoritative docs and the current checkpoint. Autonomous continuation is preferred for derivable decisions; escalate true domain conflicts, unavailable external evidence, or contract changes. Preserve stage gates and report exact executed results; DEFERRED is never PASS. Use cargo --locked; run both SDK families separately. `bash test.sh --full` is the full offline regression; `bash test.sh` forwards ordinary Cargo test arguments. Historical research is accessible via [archive](docs/testing/history.md), not a permanent parallel implementation. Commit coherent changes; do not push/overwrite other work without authorization.
