# Trader R1 implementation checkpoint

2026-12-10. Baseline `5b9f7bb8c5399059ac2fe41d3d2e8cc08cd48332`, Nautilus remains pinned to `663695d39621a249858e2e05c64b1e2035d5b803`.

## R1 slice 1 — standard QueryAccount

Implemented the standard asynchronous QueryAccount route (trader/client/account validation, bounded worker queue, generation check, native already-bound ReqQryTradingAccount, existing response scope/timeout/pacing, and standard reported AccountState emission). The query observes balances only. It does not mark recovery complete, reset the old private-fact freshness latch, query rates unnecessarily or authorize trading. Rate facts remain separately scoped observations; this refresh does not publish them as newly observed. On changed private activity no refreshed account state is emitted. Native query failure retains existing QueryGuard invalidation/reconnect behavior. Existing startup/recovery and real-send restrictions remain.

Added command-routing assertions to the existing startup report unit test, including foreign account rejection, queue saturation and stale session rejection. These assertions check worker admission, not end-to-end SDK query/Portfolio application.

Status: code changes submitted for local validation, not compiled or run here. Remaining: test native refresh and standard AccountState consumption, standard submit/cancel and genuine native events via isolated fixture, original identity durability and actual Core state recovery, standard cancel/modify denial, execution report interfaces. R1 is not complete. No fees, dependencies, Data/Calendar/Provider or production send permissions changed.

Local regression: `cargo test --locked --no-default-features --features ctp` and the same with `openctp`, then `bash validation-probes/run-execution-account-validation.sh "$HEADERS_CTP" "$HEADERS_OPENCTP"`. The existing runner does not establish new native refresh acceptance until the corresponding end-to-end test is added.

## Cleanup C1 — remove legacy reconnect baseline (2026-12-10)

Removed RecoveryBaseline, its temporary Core Cache and report equality comparison, empty-cache reconnect eligibility, and the worker's autonomous mass-report replay. Startup report construction and retained identity handling are unchanged. Native reconnect still authenticates, binds the account and checks scope; only the transport status reconnects. Generation remains unavailable, no account state or execution report is emitted, and all host queries and native command permissions remain blocked after reconnect. The previously separate identity-reconnect branch is also blocked until standard reconciliation is integrated. This is an intentional intermediate fail-closed cleanup, not a production capability or R1 completion. No stored identity, fee, or history files are deleted or migrated.

Existing loopback startup/reconnect cases now assert unchanged Core observations, no post-reconnect mass/account publication, unavailable execution, continued MD and confirmed native cleanup. Historical fault-specific replay and stop-during-recovery tests are deferred, not counted as passed; their old mechanism has been removed. The runner retains explicit deferred entries. Local dual-ABI regression is required; no Rust or SDK execution was performed in this session. Do not proceed to R1 additions while obsolete application/proof/virtual recovery paths still require cleanup.

## Project-wide cleanup and consolidation gate (2026-12-10)

Owner direction: complete removal of obsolete Trader implementation first; then perform a repository-wide review and structural consolidation covering documentation, production source, verification projects and their supporting assets. Do not resume R1 feature development before both gates have been reviewed. This supersedes the earlier immediate R1 implementation sequence, not the approved domain architecture.

### Gate C — remove legacy Trader mechanisms

- Remove obsolete self-managed economic/application/recovery responsibilities, including ApplicationProof, VirtualRecovery, VirtualPositions, InventoryJournal, ObservationCut/AdmissionCut and legacy settled-history duties. Reduce IntentStore to the irreducible durable native identity responsibilities. Determine removal order from actual dependencies; do not remove native protocol facts, account binding, callback isolation, unknown-send protections or durable identity merely because their current names overlap.
- Keep production sends disabled; preserve explicit unavailable states where a replacement is not yet implemented. No replacement feature work, fee policy invention, upstream Core changes or dependency upgrades in this gate.
- Remove or classify dependent obsolete tests with the corresponding code, preserve evidence in Git history, and mark capabilities awaiting standard integration as deferred. Never substitute a test count for semantic acceptance.
- C1 local evidence, owner reported: HEAD b49c492; execution-account.2QJcpQ; 25 EXIT_0, six DEFERRED_STANDARD_RECONCILIATION, zero executed failures. Prior 04dd50e evidence is historical. This establishes the C1 cleanup regression only, not production readiness or standard reconciliation acceptance.

### Gate S — repository-wide consolidation after C

- Inventory the actual tracked tree, public exports, module/dependency graph, Cargo features, runtime entry points, configs, examples, fixtures, test data, verification projects/scripts, CI and docs. Classify each by current domain responsibility, consumers, validity and evidence. Review Data/Calendar/Provider as well as Trader; preserve their established contracts unless a concrete defect is identified.
- Production code: remove unreachable, redundant, experimental, outdated and semantically incorrect implementations, stale APIs/configs and obsolete dependencies. Consolidate layout and naming by domain responsibility; avoid purely cosmetic module moves or speculative abstractions. Do not mutate actual account persistence or delete source evidence casually.
- Docs: establish one current authoritative contract per subject; reconcile contradictions, obsolete implementation plans, duplicated descriptions, README/API guidance, examples and broken links. Remove obsolete active documents and claims, retaining historical evidence in Git or clearly identified historical records where still necessary. Distinguish supported, unavailable, deferred and not-yet-implemented functionality.
- Verification: review all unit/integration/native ABI/semantic probe/replay/benchmark/soak projects and runner scripts against retained contracts. Delete tests that require rejected architecture; retain independent behavioral and safety evidence, and distinguish unsupported/deferred coverage from passed cases. Check fixture isolation, evidence provenance and reproducibility. Do not lower semantic assertions simply to make a suite green.
- Exit: coherent tracked tree and public surface; no known obsolete active contracts or unused legacy implementations; documentation-to-code-to-test traceability; no unexplained warnings, broken links or invalid runner entries; local dual-ABI and applicable Data/Calendar/Provider regression; explicit remaining defects and deferred capabilities. Establish a reviewed clean baseline commit before restarting R1 under the approved Nautilus-first design.

Gate S is a review of the whole adapter, not authorization to rewrite proven components without cause. Current work remains Gate C, next dependency-based removal of self-managed application proofs. This checkpoint records the sequence; no new production functionality is introduced by this entry.
