# Engineering instructions

## Context

Read [README](README.md), [documentation index](docs/README.md), [domain constraints](docs/architecture/ctp-domain-refactoring.md), [implementation contract](docs/architecture/ctp-refactoring-implementation.md), [development principles](docs/development/ctp-adapter-development.md), [testing](docs/testing/README.md) and [current checkpoint](docs/testing/trader-checkpoint.md). Read task-specific design and actual source. Git history is evidence, not an alternative current architecture.

## Invariants

- This is a Rust NautilusTrader CTP adapter, not an independent trading engine. Do not modify upstream Nautilus Core or ctp2rs. Verify actual locked upstream interfaces and semantics before designing. Use standard Nautilus execution, cache, portfolio and reconciliation mechanisms instead of a parallel economic ledger.
- CTP is the native access boundary, account the funding boundary, exchange the rule boundary, instrument the trading object. Never fabricate per-exchange accounts or fictitious native facts. No invented commission, margin, close-offset or settlement mapping. Ask for evidence when authoritative facts are absent.
- Preserve validated Data, Calendar and Provider contracts unless there is a demonstrated defect or necessary interface change. Keep both mutually exclusive SDK features working, and support no-SDK modules. Do not change dependency pins without explicit scope and regression.
- Keep designs minimal, state bounded and evidence-driven; no sleeps to conceal synchronization defects. Keep source, tests and documentation aligned; do not weaken valid assertions to make tests pass.
- Default to offline testing, local SDK fixtures and replay. Never contact real or simulated trading fronts, place/cancel actual orders, confirm settlement or mutate live account state without explicit authorization. Keep credentials, raw private logs and SDK state out of Git.

## Workflow

Inspect source and contracts, implement coherent changes, test locally, update authoritative docs and the current checkpoint. Autonomous continuation is preferred for derivable decisions; escalate true domain conflicts, unavailable external evidence, or contract changes. Preserve stage gates and report exact executed results; DEFERRED is never PASS. Use cargo --locked; run both SDK families separately. `bash test.sh --full` is the full offline regression; `bash test.sh` forwards ordinary Cargo test arguments. Historical research is accessible via [archive](docs/testing/history.md), not a permanent parallel implementation. Commit coherent changes; do not push/overwrite other work without authorization.
