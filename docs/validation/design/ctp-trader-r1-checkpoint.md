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
