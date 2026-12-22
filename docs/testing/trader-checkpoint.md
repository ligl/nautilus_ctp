# Trader implementation checkpoint

> 2026-12-12 现行裁定：本文件是实施与证据流水账，不是领域设计权威。以 [Nautilus-centric 开发原则](../development/ctp-adapter-development.md) 与 [现行实施纠偏 §13.22](../architecture/ctp-refactoring-implementation.md#1322-nautilus-centric-现行实施纠偏2026-12-12) 为准。既有匹配式恢复及非空 fixture 属于受限候选，不得继续扩展为完整 CTP 业务恢复机制；同日/跨日是统一对账测试条件，R4 为连接生命周期。以下记录保留原有时间、证据和未验收状态。

## E2 route completion candidate — 2026-12-12

Through e63ca77 and this follow-up, external cancellation uses the complete account-scoped native order observation (including the raw padded OrderSysID), the actual Core venue/client indexes and owner context, and a separate request-echo attempt witness. A definitive rejection permits another action; a successful action response does not prove terminal order state. The terminal order observation goes through the standard report path. The new external-cancel-retry LiveNode fixture claims a venue-created order via Core, sends zero inserts and two actions, and tests delayed duplicate action rejection. Bidirectional live/report/held trade identity checks reject conflicting ownership before economic event publication; unproven route migrations require reconciliation rather than guessing. Selector/terminal/foreign identity tests and restart-pending negative assertions are encoded. No new production send authorization.

E2 implementation scope has a **conditional exit**: local same-generation pending query, report-owned cancel, tracked/recovered/external/suppressed routing are encoded. Cross-process unresolved submit with no Core venue binding and no retained native local selector cannot be safely attributed under the locked standard read-only CacheView and order-event contract. Preserve Submitted/unresolved and fail startup reconciliation where identity coverage is incomplete; no new insert, no rejection from absence, no terms matching, no separate durable identity ledger. Already confirmed Core venue indexes are restorable. E4 must handle connection generation and standard re-reconciliation; crash-window automatic identity recovery is explicitly unsupported absent authoritative identity evidence. Automatic periodic missing-order query capability remains conservatively disabled pending dual-SDK execution evidence. Existing four-stream isolated physical gate is still E3 work. Unknown historical commission and externally originated close allocation remain representability constraints; not solved by routing. No Cargo, SDK, Redis or live runs here. E2 code changes do not constitute acceptance. Local full offline regression and both SDK families remain mandatory.

## E2 continuation — 2026-12-12

Implementation batch through `4b06b3566c3393c97621b8093e9d822914bba4f6` and this follow-up: active/terminal native attribution separation; standard report routes for external and recovered facts; independent physical validity; NativeRouteSeed and PhysicalInventory handoffs instead of DispatchBaseline; generation-local pending selector queries; native order-before-fill report ordering, bounded exact replay witnesses, and original-fee-only recovered fills. Core reconciliation initialization distinguishes restored report-owned orders from local submits, including strategy-claimed external orders. Held external trades preserve arrival order and submit preparation supplies instrument definitions to the report route.

New fixture scenarios/assertions: cancel retry with late rejection, ambiguous submit resolved by exact original native selector despite same-terms distractor, external Core registration and late report routing, recovered fee evidence and replay, order-before-fill ingress. All changes are **uncompiled/unexecuted** in this session. No PASS claim. Public execution remains read-only; isolated SDK send permissions unchanged. No Core, ctp2rs, Data, Calendar, Provider, settlement or persistence changes.

E2 remains incomplete as an acceptance gate: external-order cancellation is not yet implemented by the isolated native command owner; automatic status-query capability remains disabled pending verification; cross-generation unresolved submit identity needs actual Core recovery evidence; report/typed trade identity conflict handling and external economic history/close representation require additional verification. Original commissions are not fabricated. E3 still owns physical projection/bootstrap refactoring, including removal of the remaining isolated four-stream gate. Do not start production acceptance on this checkpoint.

Validation: local locked Cargo tests for each SDK feature and full offline regression, including the newly authored scenarios. No live or simulated front access authorized by this checkpoint.

2026-12-10. Baseline `5b9f7bb8c5399059ac2fe41d3d2e8cc08cd48332`, Nautilus remains pinned to `663695d39621a249858e2e05c64b1e2035d5b803`.

## R1 slice 1 — standard QueryAccount

Implemented the standard asynchronous QueryAccount route (trader/client/account validation, bounded worker queue, generation check, native already-bound ReqQryTradingAccount, existing response scope/timeout/pacing, and standard reported AccountState emission). The query observes balances only. It does not mark recovery complete, reset the old private-fact freshness latch, query rates unnecessarily or authorize trading. Rate facts remain separately scoped observations; this refresh does not publish them as newly observed. On changed private activity no refreshed account state is emitted. Native query failure retains existing QueryGuard invalidation/reconnect behavior. Existing startup/recovery and real-send restrictions remain.

Added command-routing assertions to the existing startup report unit test, including foreign account rejection, queue saturation and stale session rejection. These assertions check worker admission, not end-to-end SDK query/Portfolio application.

Status: code changes submitted for local validation, not compiled or run here. Remaining: test native refresh and standard AccountState consumption, standard submit/cancel and genuine native events via isolated fixture, original identity durability and actual Core state recovery, standard cancel/modify denial, execution report interfaces. R1 is not complete. No fees, dependencies, Data/Calendar/Provider or production send permissions changed.

Local regression: `cargo test --locked --no-default-features --features ctp` and the same with `openctp`, then `bash tests/regression/run-execution-account-validation.sh "$HEADERS_CTP" "$HEADERS_OPENCTP"`. The existing runner does not establish new native refresh acceptance until the corresponding end-to-end test is added.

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

## Cleanup C2 — retire experimental host event application (2026-12-10)

Removed the unused host PrivateOrderOutcome/application handoff, pending application UUID, custom witness module, fixture-only close submission and observation/fee handoff, private trade event projection and corresponding worker command variants. The worker still retains native callbacks and revokes account freshness; production submit/cancel remain denied. No private callback is discarded because of a fabricated application receipt. The direct loopback SDK command test continues to exercise native return/reply uncertainty, native identity binding, Core order status and no resend; its old host publication witness has been removed. Seven private-worker fixture scenarios and the unit-test families tied to custom event application are retired from active execution, and standard live event/close acceptance is explicitly deferred. Their behavioral requirements remain for R1/R2, with history preserved in Git. This cut does not remove the remaining order projection used by native identity binding, virtual recovery, or low-level observation/admission machinery; their dependencies will be addressed in subsequent C cuts. No fees, stored records, Data/Calendar/Provider, dependencies, or upstream Core changed. Local dual-ABI regression required.

## Cleanup C3–C9 — remove remaining legacy economic recovery (2026-12-10)

Deleted VirtualRecovery, VirtualPositions, InventoryJournal, historical replay and position-detail economic reconstruction modules, custom recovery proof/dispatch, fee/history store logic and observation/admission cut refresh machinery. No synthetic logical PositionId is supplied by order reports. The remaining startup projection is deliberately restricted to fresh, unfilled working open orders, no native exposure or trades and no uncovered cached state. Retained identities or legacy configured fee/history inputs explicitly block mass-status generation, not silently restore or return empty coverage. Old public import methods are rejection-only compatibility boundaries until S reviews the public API. The original identity file schema, owner lock, immutable native identity/binding and unknown-send protection are retained; existing fee/history files block opening without deletion or migration. Raw native order/trade/position/detail queries, SDK callback scope, request pacing, protocol and isolated command fixture remain. The fixture-only initial command latch prevents repeat sends; it is not a production admission mechanism. Old economic test families are retired and filled/reconnect/private live cases deferred explicitly pending standard integration; raw tests and independent identity regression remain. No production command permission, upstream dependency, Data, Calendar, Provider, or fee policy changed. Code cleanup submitted for local dual-ABI validation; C exit requires local regression and any compile fixes, then S repository-wide consolidation. The remaining public compatibility stubs, fixture organization, historical docs and inactive validation cases are S scope.

Final C static review: removed the remaining synthetic Core order-event projection from native fixtures and restricted receipt grouping/retirement to test builds. Production retains raw observations and never acknowledges economic application. The native command fixture verifies SDK replies and native status facts, durable identity binding, unchanged Core cache and no resend, not standard adapter execution. The obsolete refreshed-cut test is replaced by the invariant that acknowledgements never restore initial evidence. A narrower startup report is not a complete reconciliation capability. Public compatibility stubs and historical documentation/fixture layout are to be reviewed in S. No local compilation or SDK execution was performed for this combined cut.

## C exit — local regression and S entry (2026-12-10)

Owner-reported local validation of main `46376d76a775490bb76681dd5f6547b40af97127`: evidence `target/validation/execution-account.A0ejbW`; 13 EXIT_0, zero executed failures, 20 deferred (ten per ABI). Both ctp and openctp passed unit tests, isolated SDK commands, example build, empty-account session, rates and wrong-scope rates. The verifier also passed. This meets C cleanup regression, not standard execution/reconciliation or production acceptance. The full C2–C9 pull removed 6,402 lines and inserted 219 (19 files). No new fee policy or production permissions. S is now active; R1–R5 remain gated.

### S inventory at the accepted C baseline

Complete Git tree (non-truncated): 644 tracked blobs. Root docs 26, all docs 157 (including 109 result files and 15 fixture files); production src 45; validation-probes 127 (five independent Cargo packages); tests 6; examples 3; bin 2; config 21; tools 6; test_data 272. The main Manifest pins Nautilus 663695d and ctp2rs f5d1e32; the five probe manifests share the relevant immutable revisions. Do not confuse probe-only SDK features with production ctp/openctp features. Raw WH6/JoinQuant samples are evidence inputs, not disposable generated files; remove only proven redundant derived artifacts after checking consumers and provenance.

First S corrections: README no longer claims filled-position recovery or read-only economic recovery after reconnect; current design and historical execution evidence clearly point to C/S gate. The old execution acceptance document and validation index are historical, not the current acceptance authority. This is an initial consistency change, not S exit. Remaining S work: audit code and public surface, eliminate obsolete compatibility inputs and fixture paths, determine per-probe retention from actual source consumers, consolidate historical documents and fixtures, then run applicable full regression. Do not delete independent native evidence or previously verified Data/Calendar/Provider contracts based solely on filenames or age.

### S public execution surface cleanup

Removed the retired settled-fee/history public types, config fields, rejection-only import methods, and all example parsers and old synthetic recovered-position inspection. Existing local economic evidence remains untouched, and the identity store still rejects legacy files. The example rejects old environment settings rather than silently accepting them. Retired filled-account recovery fixture choices and their synthetic fees/history construction are no longer executable; the old requirements remain deferred, not passed. Reused the native nonempty account fixture as an explicit negative test: it must reject startup upon observing active position details, with no successful mass status. Kept empty/rates/native SDK/MD coverage. No replacement fee calculation or standard reconciliation feature. Local dual-ABI validation pending.

### S retirement of obsolete research targets and active historical documents

Retired the independent tts-node prototype, obsolete synthetic economic recovery/fee/history/submit-gate experiment chain, D1 legacy runner, their dedicated fixtures and superseded design/evidence documents from the active tree. The immutable pre-retirement snapshot `980b0d1bb0b763574bde515dd5306ec04fd01831` preserves original source, manifests, locks, and exact evidence. See [history](history.md) for the explicit removal inventory and historical links. Retained raw native SDK collection, current production data replay and independent Core/field/session research; the latter are not current execution acceptance. No data sample, live account file or upstream dependency was changed. The current validation index identifies active runners; references to removed materials are pinned to the historical snapshot. S is not closed: remaining current specification consolidation, probe scope and public/source structure review, and local full regression are pending.

### S source organization

Separated the large inline unit/fixture modules in data.rs, execution.rs and execution/intent_store.rs into their existing domain directories. Module identity, private visibility, test names and assertions are unchanged; four data include_str paths were adjusted for file location. Multiline raw fixture content is preserved. No production logic change. This distinguishes 1,635 lines of data implementation from about 6,930 lines of tests and isolates the identity fixture from the durable store. Legacy synthetic non-calendar tests still require individual semantic review; moving them is not proof of validity. Local regression pending.

### S active design consolidation

The active implementation specification was reduced from 2062 lines to a compact common-domain and production-data contract plus the retained final Trader §13. Earlier contradictory D/P/E/V implementation candidates and 37-item audit are preserved in the immutable pre-consolidation revision `46c9e5c4a147585b48922dec8b357eb091de4722`; links to old sections are historical links. The final Trader contract keeps its scope, upstream evidence, unresolved fee and priority boundaries, and R1–R5 verification gates. Clarified native identity scope versus local generation using the existing §13.12/13.13 ruling, and that R1 is gated by S. No implementation or dependency change.

### S Data fixture migration

Removed the obsolete non-calendar observation and Bar fixture path only after mapping its assertions to current calendar/planned tests. See [Bar §53](../design/ctp-bar-publication-refactoring.md#53-s-migration-of-legacy-non-calendar-test-paths-2026-12-10) for migration, superseded expectations and fixed historical source. Added/migrated explicit counter quarantine, retirement, product isolation, OHLC/volume and compressed-window tests; existing stronger native/replay/worker tests retained. The planned production branches and default budgets are intended to be unchanged. Local compile/regression pending; no new measured performance claim.

### S closeout candidate — unified offline acceptance

Completed the scoped source/document/probe organization and legacy calendar fixture migration. Retain independent Core/field/session and persistence research as research rather than current acceptance; no dependency revision, raw sample, production trading permission or fee policy changed. Checked local inline Markdown destination paths across all 55 existing tracked Markdown files against the complete tree (no missing targets; fragments and external URLs not certified). The new layout audit checks tracked local destinations, Python/shell syntax, direct Git revision consistency and lock presence. The A/B runner now uses accepted C `46376d76a775490bb76681dd5f6547b40af97127` with identical root manifest/lock and benchmark body verified after removing only enclosing module indentation; it supports inline and separated tests, rejects duplicate/missing functions, and retains isolated builds and paired measurement. The unified project runner invokes current no-SDK, strict dual-ABI Trader, MD, native Provider lifecycle/discovery, and Data closeout suites, preserving nested evidence. Explicit deferred cases remain unpassed. S implementation candidate is submitted for owner-local regression and performance review; S exit is not granted here because Rust/native execution and the new Python regression have not yet been run. R1 remains gated.

## S offline regression (2026-12-10)

Owner-reported unified validation at `58bada0b9cf1899fafd8076f34e30b376d7f7316`: evidence `target/validation/project.daPpjh`, 12 top-level commands EXIT_0, no executed failure, four top-level deferred cases. SDK header autodetection resolved both pinned families. No-SDK, layout, A/B verifier, dual-ABI execution-account and MD, both Provider lifecycle/discovery suites and Data closeout returned zero. Nested evidence and actual A/B metrics were not supplied; performance review remains pending. This is an offline regression result, not production acceptance. S-Docs reorganization follows this baseline; R1 remains gated on final review.

## S-Docs — responsibility-based documentation organization

Moved 16 existing documents to architecture, design, development and validation plans/research, including renaming the validation index to README.md. Added eight navigational indexes (root docs, architecture, design, development, plans, research, fixtures and results). Retained the actual fixture and result JSON paths, raw test data, source code, manifests, and locks. Trader target contract remains in architecture §13; no duplicate execution design. Historical fixed-commit links are preserved. Checked all 63 tracked Markdown files for local inline link destinations against the candidate Git tree; no missing destinations. This does not certify external URLs, anchors, reference-style links, or dynamically constructed paths. S-Docs implementation is ready for the local layout check. Performance metrics from `project.daPpjh` remain to be reviewed; no additional production capability or S exit is claimed.

## S performance review — 2026-12-10

Reviewed the owner-supplied report.json from project.daPpjh, measured before documentation relocation at the 58bada0 source baseline against C 46376d7. Six paired comparisons: median paired elapsed regression raw -1.16%, five-period bars -1.43%, quote/book/trade -0.99%, all projections +0.04%. All-projection throughput medians 165842.75 vs 166386.75 frames/s; paired throughput regression +0.04%. P95 paired regression -0.69%, -1.90%, -1.07%, +0.22% respectively. Tail variation remains substantial; no stable speedup claimed. Soak: 12 instruments, 20 days, 864240 frames each, pending maximum 2 per series and capacity 240 unchanged; elapsed totals 7.401184724 vs 7.626078436 s (+3.04%), daily medians 369.575445 vs 380.7929545 ms; final memory 8288 vs 8444 KiB (+156 KiB), candidate stable from day 2. No observed growth of pending state or sampled memory after warm-up. One soak per version does not establish causality. Engineering disposition: accept measured performance for S cleanup scope (no blocking regression observed); no predeclared numeric threshold or production SLA is implied. Raw report verdict remains MEASURED_REVIEW_REQUIRED; human review is recorded here, not a rewritten measurement. See [review](s-performance-review-20261210.md). S final local post-relocation layout audit still pending; no R1 permission implied.

## S-Tests — permanent regression consolidation

The previous full regression and research tree is preserved at [archive baseline aeedb8c](https://github.com/ligl/nautilus_ctp/tree/aeedb8c0251cfa6c3f7fef65cbedf99bc482ba7f). Retire superseded experiments from the current tree; retain the actual full regression workload, native fixtures, replay, paired benchmark/soak, and Core consumer tests under tests/ and tools/. Historical native capture implementation remains available separately, not an approved online trading path. Unified entry: bash test.sh --full; command progress is streamed to terminal and persisted, including exit and log-write failures. Production src, root manifests/locks and test_data remain unchanged. This migration is a candidate until the owner-local full regression succeeds; R1 remains gated. See [testing index](README.md).


## Nautilus-first Execution refactor P1a (2026-12-10)

Owner approved the revised architecture: no adapter-owned identity persistence in the runtime. Removed IntentStore configuration, initialization, owner acquisition and runtime recovery gate; renamed the former implementation to a Unix test-only legacy_identity_fixture to retain the existing offline native command fixture and its assertions until standard integration replacements exist. No production submit/cancel enabled; restricted startup reports and reconnect behavior remain. Existing on-disk records are not deleted or migrated. Deployments with old records must review unresolved identities before upgrading. P0 native cross-process identity validation is still pending; this slice does not claim it is resolved. No fee, dependency, Data, Calendar or Provider changes. Local dual-ABI compilation and fixture execution pending; P1 is not complete until the legacy fixture is replaced and removed.


## Merge repair (2026-12-10)

The merge of the parallel R1 fixture branch with P1a retained a TraderWorker field and command branches referencing a removed production identity store. Remove the disconnected LiveOrders implementation and its unregistered integration fixture from the active tree (historical source remains in the merge parent), retaining native protocol/queries and the existing offline legacy identity regression. Keep production read-only and current-evidence query gates unchanged. Standard live execution fixture is deferred, not passed; no SDK commands executed here. Local ctp/openctp/no-SDK builds required.


### Merge repair follow-up

Owner reported successful fast-forward to c7a13b2, but both SDK builds failed E0596: TraderWorker::run still borrowed the worker mutably after removal of its last mutable field. Restore shared receivers on run/serve; native session and receiver remain mutable local arguments, atomic and mutex state unchanged. Remove unused outer Trader re-exports and restrict identity fixture imports to test builds. Native command implementations retained. No local compile/test executed by the assistant; dual SDK regression pending.


### Remove disconnected command consumer and query wiring

Owner reported successful compilation to the start of unit tests, with four dead-code warnings (not a completed test result). Remove unused LiveOrders-era private consumer registration and its adapter-facing enum, and the unconstructed scoped order query worker request/wrapper. Keep the existing bounded raw private observation queue, error handling, validity and account evidence checks, full account order queries, scoped query wire encoding, and native command fixture. Standard targeted reports and live dispatch are still deferred, not passed; reintroduce the necessary interface only with its real standard consumer. No production send, fee or dependency changes. Dual SDK compilation and tests pending.


## P0a — separate reference allocation from native session identity

Owner reported local tests OK at bc5a09a. OrderRefAllocator now owns only the numeric high-water mark; TraderLogin supplies the existing trading day/front/session facts, validates the session, filters observations by native session and constructs the local wire identity. Production and offline fixture preparation use the same semantics. Keep numeric bounds, invalid login/observations, monotonicity, cross-session isolation and exhaustion tests; add same numeric reference across distinct sessions. No changes to actual native identity, VenueOrderId, SDK send permissions, persistence or fee policy. Cross-process ClientOrderId correlation remains unresolved. Local dual-ABI regression pending.


## P2a — restore confirmed order identity through the Core cache

Owner reported tests OK at e7fb8b0. The current limited startup report path now uses Core venue/client indexes and shared OrderContext for confirmed order correlation. Verify account, instrument, client route, bidirectional index and order terms after identity lookup; never use economic terms to infer ownership. Unknown venue identity stays unassigned, and existing active-cache coverage gates remain in effect. Regression covers known association, same economics/different venue ID, account/client mismatch and contradictory terms. No new durable mapping, runtime shadow OMS, or native send permissions. The existing restricted startup coverage is unchanged. Targeted reports, pre-venue-ID recovery, positions and fills remain pending. Dual-ABI test execution pending.


## P3a — targeted confirmed order status reports

Owner reported tests OK at 409ab63. Implement the standard single-report method for confirmed native venue IDs (including client-ID-only requests with a proven Core binding). Use a scoped SDK query and existing serialized worker, current evidence, explicit login trading day, instrument/account checks, and Core correlation. Missing identity or absent rows return error, never a false definitive absence. Automatic supports_order_status_query remains false until unresolved client-ID-only recovery and coverage are established; bulk/fill/position and QueryOrder command remain deferred. Added trait-level mock worker query and absence assertions. No real order permission or fee changes. Local dual-ABI tests and native scoped query evidence pending.


## Overall review / R1–R5 realignment

Reviewed main 102a13e against architecture §13 and locked upstream interfaces. See §13.14 for the review and corrected sequencing. Removed orphan order_query.rs (not compiled, old parallel implementation); mark retired core-persistence runner as explicitly deferred rather than invoking a removed script. Prioritize standard LiveNode R1a known-fee offline command/event closure, not another round of isolated report methods. No production feature, dependency or Data changes. 102a13e has no explicit local test result; run full offline regression for the new baseline. No deferred capability is accepted.


## R1a — isolated standard LiveNode lifecycle candidate

At 0127034, implement the actual ExecutionClient SubmitOrder/CancelOrder worker path and native private-event dispatch with shared OrderContext and CommandFailure; Core receives standard events through ExecutionEventEmitter, not adapter-owned Orders or disk records. Empty-startup native coverage initializes OrderRef allocation. Only a private test factory supplies the isolated profile and explicit fee oracle; public production construction remains read-only, reconnect never reactivates it. Hold trade-first facts by venue identity, deduplicate exact fills, defer cancel until its observed fills are emitted, preserve ambiguous immediate outcomes without retry. Real LiveNode fixture uses standard strategy commands and checks Core orders/positions/PnL. Existing native command regression retained; added nine standard LiveNode scenarios to the same offline runner. This is an uncompiled candidate, not R1a acceptance: actual dual ABI fixture results, conflicting/late and cancel-unknown LiveNode cases, query/recovery, external events, bounded long-run retirement, physical inventory admission and real fee source remain pending. No live account contact, fee policy, upstream or Data changes.


### R1a static follow-up

Rechecked locked Core submit ownership and LiveNode shutdown. The engine claims client routing before dispatch; require the actual Core client and position index, no prior venue identity/fills and matching order context. A duplicate worker submit is a protocol invariant error, never Denied against the original order. TaskGroup joins unit-returning tasks, so carry the worker's terminal Result through a single oneshot and check it after native release. Normal shutdown closes request admission and denies commands demonstrably still queued before native send. Core itself reports retained unresolved submissions on shutdown; do not duplicate that recovery policy. No new production permission or fee policy. Local compilation and native fixture execution still pending; no R1a exit claimed.


## R1 overall approved domain contract

Owner approved fee policy and requested domain audit. See implementation §13.9 and §13.15 (supersede historical undecided fee and independent identity persistence wording). R1 is one approved delivery, a/b internal only. Reuse RateTerms estimate with verified scope, native exact Money, real standard fill/AccountState; no fabricated actual commission or duplicate debit. Unknown fees cannot suppress attributable real fills; preserve limitations, restrict new exposure, recovery requires evidence. Explicit SHFE fixture close is not general physical availability. Domain audit distinguishes transport, coverage, application, readiness, fee completeness, identity and exposure recovery. Baseline 932ac31 still lacks local full validation. Documentation only, no runtime changes or new tests run; no R1 exit or production authorization.


## R2 domain semantics approved

Owner confirmed R2 domain audit; implementation §13.16 and corrected strict priority in §13.7. Native inventory, reservations, derived available, logical/physical constraints, real trade independent of strategy attribution/fee, explicit allocation priority and coverage/unknown semantics are settled. No R2 code or runtime acceptance; R1 remains approved and pending implementation/regression, continue global R3–R5 semantic audit before coding.


## R3 domain semantics approved

Owner confirmed R3; implementation §13.17 records fact authority and coverage, missing-vs-absent, standard report tasks, gross vs net, identity/attribution/economic recovery, unknown fees and no invented history. Keep Core reconciliation and explicit unsupported boundaries. No new runtime tests or code changes; historical experiments remain scoped to their actual inputs and pin. Continue R4/R5 global semantics review before R1 coding.


## R4 domain contract — service lifecycle simplification

Owner noted production CTP availability is periodic and continued review. §13.18 establishes application-owned planned start/stop, standard LiveNode startup across service windows, limited in-service fault recovery, no adapter service scheduler or assumed 24h availability. Keep unresolved facts across sessions, strict native generation isolation, day/rate/inventory invalidation, no unverified settlement side effects. Old IntentStore-dependent takeover evidence does not certify the new architecture. R4 runtime gates pending. R5 review next; no code or new test run.


## Global R1–R5 domain review closed; R1 implementation resumed

§13.19 records R5 scope, evidence boundaries, economic/operational/performance gates and remaining compatibility risks. Initial R1 implementation correction: preserve typed queried RateFacts within isolated fixture only, calculate known synthetic effective fees with exact Money, record provenance, deliver unknown fee as None and restrict new exposure; retain independent oracle. Fix Order::tags comparison against locked upstream. Add calculated/unknown fee LiveNode fixture cases. No new runtime evidence; Rust toolchain and pinned SDK not available in this environment; production gate unchanged. Full R1 exit still pending.

R1 fee follow-up: pre-submit estimate checks the actual bound Trader login day; unknown-fee partial-fill fixture now attempts a second opening and requires Core Denied with the adapter's explicit reason and zero additional SDK insert. Candidate static changes, not run locally.

## R1 — account report ownership and refresh boundary

Re-read the 2026-12-11 Nautilus-centric development principle and implementation §§13.15/13.20. The locked upstream ExecutionClient::get_account and OKX execution client return the Core-owned account; OKX query_account obtains a venue report and publishes via ExecutionEventEmitter, independently of order reconciliation. Align CTP with these mechanisms: get_account reads Core Cache without a fixture-specific exception; QueryAccount requires the active connected generation, not the one-time initial execution coverage latch. Use the existing native activity counters around the serialized funds query to reject locally witnessed intervening activity, without resetting coverage or claiming a broker-atomic cut. Deliver private events retained during the account query through the existing dispatch consumer even when the report is rejected. No new account object, shadow ledger, durable state, task, or production order permission. Existing AccountProjection mapping is unchanged. Automatic/coalesced refresh after execution activity, native report interleaving and Core account/risk consumption require further implementation and actual fixture verification. The current initial coverage gate remains for the limited reconciliation path; publication alone does not establish account freshness or trading readiness. Owner requested centralized local Cargo validation, so no compilation or execution is claimed here.

### R1 — coalesced reported account refresh and in-query private events

Reuse the existing serialized native request ID, query pacing and callback consumer. A bound funds query with an execution consumer delivers scoped native private facts through Dispatch during pacing and response collection rather than deferring them until the query finishes. Bootstrap/read-only paths retain their existing private-fact coverage behavior. The isolated execution worker coalesces automatic refresh demand using the existing activity revision and one local last-attempt cursor; commands and callbacks outrank waiting for the next native query slot. Report publication uses the standard emitter, not calculated balances or a new account ledger. A locally witnessed activity conflict rejects that report; later activity permits another paced attempt. No new task, channel, timer cadence, persistent state, public production permissions or recovery readiness claim. The in-flight SDK query still serializes command dispatch; query errors still follow the existing native QueryGuard failure policy. Added deterministic pacing consumer regression; native account refresh and actual Core account/risk consumer verification remain required. Cargo execution deferred to owner.

R1 standard LiveNode fill regression now waits for the final authoritative account report, not a timer or just the order terminal event. The controlled native SDK provides explicit CNY funds for the open/close scenario (independent of the adapter's calculation); the standard Portfolio account topic subscriber verifies the closed fill reached Core first, the account is reported rather than calculated, the exact free/total and locked balance, and matching applied event identity. The runner requires native final funds evidence for both oracle and calculated commission cases. This tests report ownership and no duplicate funds deduction, not arbitrary production margin scope or risk admission. Code only; execution pending local dual-ABI validation.

### R1 — standard confirmed-order query tasks and QueryOrder

Use the locked Nautilus ExecutionReportTask contract: capture confirmed identity and raw contract symbol on the Core thread, collect through the existing serialized worker without Cache access, then validate generation/activity and the current Core association in its synchronous finalizer. The inline report method uses the same task. The standard QueryOrder command validates trader/strategy/client/account and confirmed bidirectional Core binding; its worker uses an owned instrument definition and standard OrderContext, projects only the exact venue identity, checks immutable order terms and emits the native ExecutionReport through the emitter. Targeted native queries accept the authoritative contract RawSymbol, not a derived wire identifier, and deliver retained private callbacks during pacing/collection. An activity conflict on a fully completed query rejects the report, not the transport; no inference from missing rows or status-only fills. Initial execution coverage stays separate. Automatic missing-order checks remain disabled until client-only unresolved identity recovery is implemented; full economic recovery and production sends remain closed. Static candidate, local Cargo/SDK regression pending.

R1 identity safety follow-up: a venue-only report with no proven Core association cannot be treated as external when an unconfirmed local submission for that contract may belong to the same account. Restrict this classification using the existing Core inflight order and account/client indexes, not economic similarity. Tests distinguish an unresolved same-account submit from an unrelated account, and verify an otherwise valid targeted query rejected specifically when activity occurs between task collection and finalization; a new query after normal activity is allowed. Locked upstream OrderSubmitted and OrderAccepted have no arbitrary native identity metadata field; accepted events persist the actual VenueOrderId, but a persisted Submitted alone does not recover the CTP day/front/session/ref tuple. Do not abuse event UUIDs, initialize tags after submission, or add an independent persistence mechanism. Same-session native association exists in Dispatch; recovery across lost processes without an authoritative association remains explicitly unresolved and is not inferred from terms. No production permissions changed, Cargo pending.

### Native-first correction — actual Trader transport only

Re-read AGENTS, the development principle, domain architecture and approved §§13.15–13.20. Locked upstream crates/common/src/messages/system/socket.rs defines SocketState as availability of a socket transport. Remove the fictitious ctp-trader-account socket and duplicate aggregate ctp-trader socket, the shared account-status mutex, and all business-activity status toggles. Publish one actual ctp-trader-front endpoint; Core account updates remain standard AccountState, execution readiness remains a separate existing generation/coverage gate. Native reconnect regression checks real disconnect/reconnect and absence of recovered AccountState/reconciliation; additionally reject synthetic sockets anywhere in the trace. No new readiness broadcaster, ledger or scheduling layer. No production permission changes. Local Rust/native regression deferred to owner. The design principle itself remains authoritative; unsupported cross-process unconfirmed identities remain explicit unresolved facts, not a new persistence project.

Native symbol correction: the production-path wire order insert and cancel use the already validated Nautilus instrument RawSymbol directly, matching Data and scoped order queries. Cancel verifies that the original scoped native row agrees with that definition. No extra symbol cache, mapping manager or native identity storage. Legacy isolated fixture helpers without a Core contract retain their candidate-symbol conversion under cfg(test); provider discovery can still derive a candidate query symbol before authoritative metadata exists. Wire regression rejects absent symbols; local execution pending. The standard confirmed-order binding plus explicit unresolved failure remains the R1 identity boundary; broader economic reconciliation is R3, not a precondition for inventing a persistence subsystem.

### R1 — native QueryOrder consumer regression

Use Strategy::query_order and the real LiveNode execution manager (locked crates/trading/src/strategy/mod.rs and crates/live/src/execution/manager.rs). Extend the existing SDK fixture, not a new test engine. In r1-query-canceled, an accepted order is canceled by the venue without a local cancel request or private order callback; the scoped native report alone must cause a standard Core reconciliation cancellation. In r1-query, a real trade and order callback arrive between scoped response rows: reject conflicting query evidence, deliver the real fill, and verify exact Core position, one trade ID and fee oracle without a synthetic fill. The runner checks exactly one submit, one scoped query, zero cancel commands and SDK release for each. Tests are candidates pending local execution; no production send admission or additional order state introduced.

### R2 — logical-side availability via existing Core handoff index

The locked ExecutionEngine marks orders_dispatched after synchronous adapter submit succeeds; Cache exposes is_order_dispatched and orders_for_position. Use these native APIs plus standard Order::is_open/is_inflight/is_closed/leaves_qty and Position.quantity for logical close admission; no shadow logical position, no extra logical reservations. Exclude the current candidate and unhanded local orders. Verify direction, ownership and nonnegative remaining quantity. Add Cache-based regression for local initialized vs dispatched vs accepted vs canceled and exhausted quantity. This is only the logical side of R2, not native today/yesterday availability or concurrent physical reservation. Code candidate under existing isolated send gate; R1 and R2 runtime acceptance remains pending per owner centralized testing.

### R2 — isolated physical-side close admission without a second ledger

The existing isolated Dispatch requires empty startup coverage, a single session/day and attributable native trades. Within that proven scope derive physical long/short today/yesterday inventory from retained actual native trade facts and derive reservations from native command qty and canceled cumulative qty minus real retained fills (Q-F or C-F). No separate position/quantity cache, no use of Core filled_qty for physical quantities, no guessed yesterday balance or double subtraction of broker frozen. Unassociated facts block admission; no synthetic fill. Reject when bucket/coverage/commitment is insufficient. Permit explicit yesterday-close command through logical preparation so physical admission can refuse it correctly. The new standard LiveNode r2-close-yesterday-empty fixture opens one today lot, submits a close-yesterday against a valid logical position, and requires Denied with no second native insert; existing r1-fill validates permitted today close. This is bounded isolated evidence candidate, NOT nonempty-startup, external-fill, rollover, or production inventory support. Query-only cancellation without a native terminal callback retains conservative commitments until authoritative native reconciliation is implemented. The current scan uses existing retained facts; optimize into minimal native aggregates only if justified by production needs. Local Cargo/native test execution pending.

### R2 — pure close allocation

Implement the approved strict bucket allocation as an SDK-independent public helper using native Quantity and the existing Offset domain enum. No new order model, client identity, state, default priority or SDK call. Missing native availability is distinct from zero. Explicit-only buckets never fall back; first policies consume the requested bucket first even when a single order could suffice in the other bucket. Return independent quantities for normal OrderFactory construction; sending still requires native and logical admission. Unit cases added, local execution pending.

R2 standard independent close OrderList candidate: verified locked Strategy::submit_order_list, OrderFactory::create_list, SubmitOrderList and ExecutionEngine::handle_submit_order_list. The host assigns actual list/member IDs and claims the orders; the adapter validates the list and reuses the exact Core member initialization and common position. Aggregate logical availability is checked before worker handoff, distinct explicit buckets are limited to two independent legs; one bounded worker request dispatches each with its existing physical gate. If the worker aborts, only demonstrably unsent remaining members are denied, never a previously handed-off leg; no atomic venue guarantee, hidden child order, compensating send or automatic cancellation. Scope is still isolated SHFE, no general list/contingent orders. Runtime verification pending.

### R2 — native strategy consumption of close availability (static candidate)

Verified locked upstream ExecutionEventEmitter::send_custom_data and AsyncRunner::handle_exec_event: that path publishes to the bus only. DataEngine::handle_custom_data in crates/data/src/engine/dispatch.rs instead caches first, then publishes. CacheApi::custom_data provides the late-reader entry and DataActor::subscribe_data with client_id=None is a local subscription without an MD command. Use the existing DataEvent sender and the standard CustomData envelope with an exact account identifier. No extra service/channel, direct cache writes or public market-data subscription. CloseAvailability is an account-level native observation with day, direction, today/yesterday quantity and effective reservation; None is unknown and absent rows do not authorize a close. Available is derived, not independently stored. The isolated Dispatch reuses the same physical-bucket calculation for admission and publication; retain only the last delivered projection for change suppression. Establish baseline at empty startup, invalidate on lost generation or unassociated trade. This is not an atomic cross-channel snapshot with Core orders, nor a guarantee of delivery after runner shutdown. The host must restrict external message-bus egress/recording of this private type; topic scope is routing, not an access-control mechanism. Nonempty/external/rollover coverage remains unsupported; no production enablement. Local Rust and native regression pending.

R2 consumer regression candidate: add account-key isolation, unknown/zero/reserved and standard JSON roundtrip unit tests. The real LiveNode r2-availability scenario subscribes through DataActor, checks that the callback payload already exists in the standard Cache, requires both actual opening fill and the native today availability, calls allocate_close, submits a normal one-leg OrderList through Strategy, and stops only after actual close fill plus native flat observation. No assumed cross-queue ordering, direct Cache writes or sleep. Runner requires two native inserts, zero cancel sends and release. This is a one-leg, same-day isolated test; two-leg partial failure and nonempty baselines still need evidence. Cargo and native runner deferred to owner.


### Overall implementation review

Reviewed current main de4a819 against locked upstream Core and approved contracts. Keep the Core-native design, but do not extend the isolated full-history Dispatch scan into production. See implementation §13.21 for concrete lifecycle, one-source coverage, incremental native-only physical projection and CustomData history/cardinality gates. Correct the verified EventSender import (nautilus_common::live::sender::EventSender) and close/drain unconsumed commands on both normal stop and terminal execution fault before SDK release. Already handed-off attempts remain unresolved; do not send a second denial or invent a terminal fact. No additional dependencies, no Core changes. Static correction only, pending owner-run Cargo/native tests.

R2/R3 shared native facts: live fill and query validation now share trade_fact (native identity, exact order ref, side/offset, positive quantity, price tick/limit and actual calendar time). The transient coverage index checks duplicate orders/trades, order membership and exact sums of authoritative trade quantities against every queried order's cumulative fills before any report admission. The existing empty-economic-state gate is intentionally retained until physical baseline and standard economic recovery are implemented. Candidate tests cover complete, missing, duplicate, wrong-offset, wrong-price, orphan and excessive trade observations. This is a local consistency check, not proof of an atomic remote snapshot or historical completeness. Cargo/native regression pending.

R2/R3 physical baseline validation candidate: introduce inventory::validate_baseline over the already validated order/trade coverage. SHFE PositionDate supplies bucket identity; Position and TodayPosition must agree. Match active explicit close commitments with counter frozen observations (not a double deduction), check position-detail remaining gross quantity, and verify today's quantity against current-day actual open/close-today trades. Do not infer a trading-day bucket from OpenDate. Ordinary empty SpecPosiType is allowed only when corroborated by a unique matching current-day opening trade. Other unsupported scopes fail closed. The baseline is a transient candidate, not yet installed into a running worker. Shared order reports are built once and reused. The economic recovery gate remains closed; no synthetic position IDs or fees. Unit candidates pending local execution; short-side and yesterday assumptions require further native evidence.

R3 known-history read-only mass report candidate: shared validated trades carry original native identity, quantity, price and event time. A FillReport is emitted only for the exactly matching original Core OrderFilled including offset/trading-day metadata and known original commission. Unknown/missing/corrected historical fills fail closed; current-day cached fills absent from native query also fail. Single-direction gross position report derives quantity from the validated physical baseline with no synthetic venue position ID or inferred entry price; Core gross per side must already match, and dual-sided contract coverage is rejected due to the locked startup net comparison. Standard MassStatus now contains actual order/fill/position reports for this limited read-only subset, not a new recovery engine. Isolated dispatch still requires empty startup; real missing history, both-sided position report compatibility, cost proof, runtime coverage and Core end-to-end acceptance remain deferred. Unit candidates added; Cargo/native tests not run.

R3 integrated projection test candidate: construct a native filled order/trade/position/detail batch and independently initialized Core order/position with original fee, assert one standard report of each kind, preserved historical fee and identity, no venue position ID, unchanged Core state, and rejection when native coverage is absent. Include the native Core handoff index in startup ownership checks (pre-Submitted already-dispatched orders cannot be external). Remove duplicated cache coverage check at the client boundary; projection now checks coverage once before returning. This remains a static unit candidate, not a LiveNode restart or persisted-cache recovery acceptance.

R2 incremental physical inventory: replace per-bucket scans of retained trades/commands with four checked quantity/reserved counters per instrument, shared by admission and publication. Reserve before native send, apply real fill quantity and reservation together before commission/Core delivery, release Q-C on cancellation or Q on proven rejection; duplicate facts do not apply twice and C-F remains committed. Tracked fill total becomes O(1). Invalidate coverage on native observation failure even if it occurs within a query callback; worker query/refresh gates then end execution rather than continue on invalid inventory. Counter unit cases cover partial close, terminal-before-last-fill, over-reservation, negative release and separate directions. Existing identity retention bounds remain (no evidence-based safe retirement yet); no production claim or Cargo run.

R2 CustomData granularity: exact AccountId + InstrumentId DataType, two directional bucket observations per payload. Normal inventory updates publish only changed contracts; lost/re-established coverage invalidates/revalidates every known contract. No full-account vector copied into each cache history or duplicate last-snapshot state. Existing consumers and isolated LiveNode fixture updated for the new API; no compatibility shim. DataType is routing, not authorization. Benchmark and private egress validation remain local acceptance gates.

R2/R3 native identity and scoped query convergence: add exact session-local/request/venue/raw-wire lookup indexes; no linear history lookup for private callbacks. Cross-order native TradeId conflicts fail closed. Unknown commission latch remains account scoped. Scoped query terminal cancellation shares the physical release rule with private SPI; Q-C releases once, real C-F stays reserved. Direct standard QueryOrder cancellation report remains the Core path; suppress duplicate SPI cancellation only after its report enqueues with all real fills covered. Generic report collection does not assert Core application. A conflicting query invalidates physical coverage. No invented terminal state from missing rows. Retained original facts remain session bounded; safe eviction of native duplicate witnesses is not demonstrated, so no arbitrary TTL. Cargo/native fixtures pending.

R3 runtime read collection: standard ExecutionReportTask for bulk order/fill/position commands uses the same four-query native coverage and Core-thread projection; only venue-default current login day, known scope, and unbounded command windows are accepted. Bounded history stays Err, no positive absent-position coverage or missing-order resolution claim. Preserve zero-activity startup/legacy fixture latch; runtime uses captured activity revision and common investor query collector with private facts delivered during pacing and responses. Query activity races reject only the observation when transport/inventory remains valid. Mass ts_init now captures collection start. Granular consumers filter validated native reports (unknown historical fees or gross mismatch still block); targeted missing-order behavior unchanged. No repeated account query scheduler; native pacing and bounded queue remain. Tests updated for unsupported windows and standard bulk task. Full runtime query performance and history coverage pending owner-run tests.

R4 lifecycle: public read-only transport reconnect has a finite three-attempt budget per LiveNode worker (conservative implementation default, not a broker trading-session rule), existing native release and cancellation/backoff retained. After successful native login/bind, update the existing shared health and epoch for explicitly requested read-only queries. No new account publication or execution activation is implied; startup mass reconciliation is restricted to first generation, runtime read-only reports use standard tasks. Offline dispatch faults still terminate instead of unsafe reconnect/replay. R3 full batch order reports derive average fill price and last real fill time from actual validated trades, check fills between acceptance and observed/cancel time. Runtime verification pending; no production permission.

## Consolidated R1–R5 implementation checkpoint (2026-12-11)

This checkpoint supersedes earlier interim implementation-status descriptions, not the evidence gates. The current bounded candidate is statically implemented, not accepted. No Cargo build/test or real/simulated trading was run in the remote development environment.

| Area | Current implementation | Remaining acceptance or blocker |
|---|---|---|
| R1 account | Reported account and fee-source restrictions | Real fee, margin and settlement evidence |
| R2 execution | Four-bucket checked deltas, identity indexes, close availability per account/instrument, standard order/list paths | Dual SDK fixture acceptance, real callback coverage, safe retirement and long-session performance; nonempty send disabled |
| R3 reports | Standard targeted/bulk tasks, scoped observations, known original fill fees, current-day read-only matching | Full history and unknown-order recovery, dual-sided gross without native position IDs, actual Core application |
| R4 lifecycle | Generation invalidation, release/backoff, finite read-only reconnect, isolated execution stops on fault | Trading-session rollover and actual execution recovery |
| R5 | Unified validation entrypoint and explicit deferred/blocking cases | Local build/test and benchmark evidence; production remains blocked |

Run the existing unified `bash test.sh --full` locally against the current main revision. The three-attempt reconnect budget is a provisional conservative policy, not a broker rule. The 4096 retained-order limit is a fail-closed bound, not evidence of safe retirement. Do not enable production submission based on command exit codes, unit assertions, or successful read-only reconnect. No Core changes or synthetic fee/identity/position facts.

## Local Cargo regression repair (2026-12-11)

Base `2794af0` plus the repair in this change, Linux x86_64, Rust 1.100.1, locked dependencies. The repair uses the physical market from the canonical ID for Bar admission, matches captures by their recorded delivery fields, and supplies a bounded window to the unsupported-position-history test.

| Command | Result |
|---|---|
| `cargo test --locked` | EXIT_0, 469 passed, 9 ignored |
| `cargo test --locked --no-default-features --features openctp` | EXIT_0, 469 passed, 9 ignored |
| `cargo test --locked --no-default-features` | EXIT_0, 46 passed, 1 ignored |
| `cargo test --locked --example node_data_tester instrument_capture::tests::` with each SDK family | EXIT_0, 2 passed per family using synthetic query records |
| `cargo check --locked --manifest-path tools/ctp-capture/Cargo.toml` with default `tts` and separately with `--no-default-features --features simnow` | EXIT_0 for each |

The full offline regression, ignored fixtures and production acceptance remain pending. No broker connections or trading actions occurred.

### R3 — standard Core mass-status consumer regression

Extend the existing covered-history regression to register the actual CTP execution client with the locked Nautilus ExecutionEngine and consume the adapter-produced mass status twice through ExecutionManager::reconcile_execution_mass_status (upstream crates/live/src/execution/manager.rs). Assert no new order events or external orders, no unresolved position, and unchanged original fill identity, commission, position events, PnL and cardinality. The starting cache is explicitly seeded recovered history; no SDK connection, persisted-cache restart, missing-history recovery, or account settlement verification is implied. No new production state or permission. Local Cargo validation pending.

### R2 — nonempty physical baseline projection regression

Exercise construction of the existing four-bucket PhysicalInventory from validated CloseInventory observations, preserving effective reservations exactly once and rejecting duplicate directions, invalid quantities and over-admission. Verify real close fill and proven release update only the correct bucket after a nonempty baseline. The constructor is test-only until recovered native order attribution and callback continuity are proven; a query snapshot alone must not enable dispatch or replace a running projection. No live baseline installation or production authorization is claimed. Cargo validation pending.

### R2/R3 — separate native local identity from submit attempt

Tracked now owns the native LocalOrderIdentity independently of the optional current-process insert CommandAttempt. Trade attribution uses the native identity; command replies still require the exact registered attempt. Existing submit initializes both. No fabricated historical request IDs or new persistence. This is preparatory refactoring only: no recovered order constructor, baseline activation, or production permission yet. Local dual-SDK Cargo and native fixture verification pending.

### R2/R3 — shared startup baseline and nonempty isolated LiveNode fixture

The scoped order/trade query rows now retain original wire identity and account scope. Standard mass status and the physical baseline are projected from the same native coverage; exact already-covered Core order history can initialize the existing native association indexes, historical trade deduplication and physical inventory on the serialized worker. The reference allocator is seeded only from the same current generation and scope. No historical command attempt is fabricated, no historical fill or reservation is replayed, no Core mutation is performed by the adapter. The public factory remains read-only. The offline `r3-covered` fixture starts from a preseeded Core order/position, queries the corresponding native history, closes the restored physical inventory through the normal strategy API, replays historical SPI facts during close and checks exactly one new native insert and original commission/position conservation through Core. This is not yet persisted-cache restart, missing-history recovery, or production acceptance. Local dual-SDK tests and actual offline fixture run pending.

The companion `r3-working` isolated fixture starts with an accepted order attributed in Core and a native query carrying the previous session ID and padded original OrderSysID. It cancels through the ordinary Strategy command, asserts exactly zero inserts, one native action targeting the original session, no new trade or position, and the standard Core canceled state. It exercises a recovered association with no insert attempt. Local execution remains pending.

### Integrated recovery review — original Core order terms (2026-12-12)

The isolated startup baseline must also pass the same SubmitIntent initialization and confirmed Core ownership checks used for original order admission: configured exchange, explicit ctp.offset tag, original quantity/price, position association and unsupported order attributes. A reduce-only boolean alone does not identify CloseToday versus CloseYesterday. Recovered fixtures now seed the actual explicit opening tag and use Cache::add_position for positions with a backing order. Public send remains disabled. Static review only; local tests pending.

### R3/R4 — standard persistent Cache process restart candidate

Add the two-process `r3-seed` → `r3-covered` regression. The first independent LiveNode receives an actual fixture SPI fill and persists Core order/position/route history through Nautilus's RedisCacheConfig factory. The second independent process uses standard LiveNode `load_cache`, with no injected Core order or position, retrieves the original PositionId from the loaded order-position index, checks original quantity/commission, reconciles native current-day coverage, and closes through ordinary Strategy submission. The fixture sends the duplicate historical native trade before the new close. The runner starts a dedicated loopback-only temporary Redis (no existing database, no FLUSHDB, no real trading), checks one insert per node, no native actions, standard final funds and exactly one new closing fill; dual-ABI full runner executes the separate persistence case if redis-server is available, otherwise records DEFERRED_REDIS_UNAVAILABLE. This checks application process restart with Redis kept alive, not Redis disk crash durability, abrupt application crash or cross-day recovery. Local execution pending.

### R2/R3 — recovered active close commitments and rejection regression

Restore the same logical Position ownership/direction and total outstanding close commitments used during new admission; no excluded candidate on startup, one aggregate check per linked logical position. Add isolated native `r3-close-working` (one recovered long lot, one existing CloseToday reservation, old session and padded raw OrderSysID): observe actual CustomData quantity=1/reserved=1, cancel through Core, duplicate native terminal callback, observe quantity=1/reserved=0, no insert or fill. The negative `r3-close-offset-conflict` has otherwise identical native facts but the original Core close tag specifies CloseYesterday; startup must return the specific offset mismatch before the strategy starts, no SDK commands. Fix CacheApi::position_id use to match the locked owned-value API. No production permission, no Cargo/native execution yet.

### R4 — next TradingDay restart candidate

Add `r4-rollover` to both standalone and two-process persisted-cache regression. First-day original fill remains in Core; second-day native query excludes the old order/trade, reports a yesterday PositionDate and corroborating prior opening lot, logs in with a new native session, uses the current-day order-ref allocator and sends explicit CloseYesterday. The new real fixture trade must carry the new TradingDay and venue/trade identity, and final Core lifecycle PnL includes original and new commissions exactly once. Separate fixture broker account fields distinguish prior-day commission (PreBalance) from new-day commission. No old-day trade replay, no automatic midnight/day scheduler or cross-session mutation. Restore the existing account-scoped unknown-fee opening gate from retained Core fill events rather than clearing it on generation restart; missing/purged history remains outside covered recovery. This tests an offline SHFE scenario, not an asserted real-broker settlement or previous-day frozen-quantity rule. Local run pending.

### Recovery negative boundaries

The `r4-prior-active-conflict` fixture retains a previous-day accepted Core order but deliberately returns an empty new-day native order query. Startup must reject the missing active order without synthesizing cancellation, fill, or retry; the runner checks zero native inserts and zero actions. An account-scoped unknown commission latch is rebuilt from retained Core order *and position* fill events, including a position whose opening order is no longer retained. Added a unit test for known fee, unknown fee and another-account isolation. This does not prove completeness of purged history. Runtime acceptance remains pending.

### Integrated restart acceptance checkpoint

The persistence seed now waits for the standard Core reported account event after its actual opening fill: total 999998 CNY, free 996898 CNY, locked 3100 CNY, with the original 2 CNY commission. It stops only after both the open position and authoritative funds have converged. The native fixture and runner assert the seed funds report independently. Same-day and next-day restart candidates, recovered working close, explicit-offset conflict, prior-day active-order conflict, and retained unknown-fee gate are implemented but unexecuted. The next evidence gate is the consolidated local dual-SDK offline regression (`bash test.sh --full`), including separate-process Redis cases when `redis-server` is available. Public execution remains read-only; live-broker validation, incomplete history, and crash durability are not accepted by these scenarios.


### Nautilus-centric implementation review (2026-12-12)

Static review at `75c4058`: [NC-01–NC-10 findings and ordered refactoring gates](../architecture/nautilus-centric-review-20261212.md). Report granularity and Core difference processing are the first refactoring target; previous already-matched recovery fixtures remain limited evidence candidates. No production changes or new run evidence.

E3-C verification candidate: r3-physical-refresh uses the real LiveNode and recovered original Core order/position; startup native Q=1/F=1 without working close makes physical unavailable while standard reports reconcile. Next paced position/order query returns Q=1/F=0; strategy consumes normal cached CloseAvailability and submits one CloseToday only after valid data, then observes flat inventory. Fixture rejects any PositionDetail request and any send before physical revalidation; expects exactly one startup trade query and one independent physical refresh, no history query in rebase. Report-owned held trades/unresolved native actions also defer physical rebase. All tests authored only; not run. Account-wide invalidation and the lack of independently verified remote atomicity remain explicit conservative limitations. No production send change. E3 code candidate (not accepted), E4 lifecycle next after local/offline gate as agreed.

## E4-A：Trader lifecycle 按当前 native generation 统一

基于 E3 HEAD 9375657。锁定上游 [LiveNode startup reconciliation](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/crates/live/src/node/mod.rs#L944-L1097) 与 [adapter reconnect/task contract](https://github.com/nautechsystems/nautilus_trader/blob/663695d39621a249858e2e05c64b1e2035d5b803/docs/developer_guide/adapters.md#L2224-L2299)：连接成功不是 Core reconciliation ACK；同日/跨日统一以真实 generation/day 证据处理。一个 serialized worker 持有 TraderSession，TaskGroup/NativeFrontSlot 仍独立保证 bounded drain/Release。连接代次单调分配，0 仅为 disconnected，不重用旧 epoch，移除首代次硬编码。重复 connect 只有真实 transport/account readiness 且 worker admission 仍在时成功；正在重连返回明确未连接，而不创建并行 SDK handle。未激活报告且无隔离 command owner 的只读重连重新 bind account 并通过标准 AccountState 发布，然后声明 transport connected；不自动打开执行路由。失去已激活执行路由仍结束当前 worker，标准上游 startup reconciliation 未重新运行之前不得冒充恢复。启动前 private callback 保留在 SDK bounded queue，只有 route/isolated native seed 安装后消费；explicit AccountState/独立 report 不因尚无物理/command seed 而结束 worker。连接代次溢出拒绝。仍不开放 production send，未执行测试。

E4-B lifecycle test candidate: dual SDK fixture exercises two actual native Trader handles in separate same-day/cross-day cases. Pre-activation cut -> native Release with late callbacks -> account rebind and changed funds/day AccountState -> standard initial MassStatus from new generation; old completed report continuation fails, repeated connect during retry fails, repeated healthy connect is idempotent. Activated-route cut -> worker terminates, no third native session, no late Release callback publication, bounded drain returns original failure. Exactly two native authentications/releases, zero inserts/actions. Independent scoped order and account queries before isolated route installation no longer depend on Dispatch readiness. Test encoded, not executed; no production/simulated broker contacted.

E4-C activation/loss fence: generation invalidation precedes worker inspection of route installation. Under the same ReportRoutes lock, activation validates current nonzero generation and native initial evidence; a stale continuation cannot install an old route after transport replacement. Successful activation followed by loss ends the worker rather than reopening an already activated route. Public mass finalization verifies transport/generation after activation. Negative stale-epoch activation assertion authored, not run.

E4-D mass collection generation fence: every standard Orders/Trades/Positions batch now receives the initiating native generation explicitly. An expired or zero epoch is rejected before task admission, and the worker/continuation retain their existing generation checks. A replacement transport requires a new mass rather than continuing an old collection. Same-day/cross-day lifecycle fixture adds stale and zero generation admission assertions. Changes 1606d7c and 6d4441f authored, not compiled or executed. No production permission change.

## E4-E / E5-A — lifecycle fence and obsolete runtime coverage removal

Scoped pending/confirmed order report preparation now verifies the captured generation after acquiring native health, and finish checks the same epoch, transport and revision both before and after Core projection. A completed targeted report from an expired generation must fail. The former WorkerRequest::Coverage runtime branch had no caller in the inspected execution client or its fixture modules; standard granular reports and independent position/order physical refresh remain the runtime paths. Removed the runtime bundled collector and retained only the isolated startup native collection (also used by the historical test-only identity fixture). The boolean request is still explicitly startup-only. The isolated startup projection still has stricter matched-history semantics than the public mass composition; do not claim it is a unified runtime report path. The legacy file-backed identity fixture is test-only and remains until equivalent standard-client native failure/no-resend evidence is executed; it is not a production identity store. No production gate, fee policy, Data, Calendar, Provider, Core or SDK ABI changes. Commits 3e129fe, 8542bb5, 49f7e1b, f9ba020. Static source inspection only; repository-wide connector code search returned no indexed matches even for known symbols. Cargo/dual SDK and full acceptance remain unrun. E4 candidate, E5 partial; the remaining startup projection consolidation and test-only legacy retirement are not accepted or deleted by this change.

## E5-B — single startup report projection and legacy retirement evidence

Public three-query MassStatus and isolated native startup coverage now use the same borrowed-row compose_mass_rows implementation (b9b1ab8); scoped identity, actual trade quantity/price/time coverage, original fees, missing current-day history and the temporary gross-position representability guard are shared. The separate already-matched Core order/fill projection has been removed. NativeRouteSeed still independently checks exact native identity/terms and covered economic evidence before admitting isolated commands; no Core apply acknowledgement is inferred. A forward cancellation scenario compares both projections (b476265), and the unused intermediate validated-trade allocation is removed (c9fb83e). No additional report policy or production send permission. Static source changes only, not compiled or executed.

Legacy retirement review: actual tests/regression/run-native-command-fixture.py invokes nine legacy native scenarios and the standard LiveNode cases. Seven legacy scenario names have standard counterparts (success, insert-error, insert-rejected, insert-unknown-no-reply, insert-unknown-accepted, cancel-error, insert-accepted-no-response), but equivalent executed assertions remain to be proven. cancel-unknown and insert-conflicting-reply currently lack standard LiveNode counterparts. Keep the test-only legacy fixture and its native protocol evidence until the missing replacements are implemented and both SDK families pass; its obsolete disk-store unit assertions are not current production requirements. This is not a request to reintroduce a durable identity ledger. Current standalone startup native seed/collection remains needed for command association and is distinct from report projection. Full offline acceptance: git pull --ff-only origin main; bash test.sh --full (headers auto-discovered or explicit overrides). Record exact HEAD, top-level status.tsv, nested Trader/native results and Redis DEFERRED status. Repository-wide search/compilation were not available; no online broker contacted. E5 not yet accepted.

## E5-C — standard LiveNode uncertainty fixtures

Added standard LiveNode candidates for cancel-unknown and insert-conflicting-reply, reusing the same loopback SDK fixture (5994597, 9572771, 95bd0d4). The former waits for a distinct reported AccountState observed by the native handle after an ambiguous action, not an artificial sleep or assumed cancellation acknowledgement; it asserts PendingCancel, existing venue identity, no fill or terminal/rejection event. The latter waits for the invalidated CloseAvailability from the actual native routing fault, rather than stopping on pre-send Submitted; shutdown must preserve an unresolved Submitted order with no venue binding, acceptance, rejection or fill. Native entry counters increment before fixture guards (a93ad7b, 841e302); the standard runner requires exactly one insert and respectively one/zero action calls, as well as native release. Both scenarios are wired into the existing dual-SDK offline runner. All nine legacy native scenario names now have standard counterparts, not nine verified equivalences. The test-only file identity fixture and existing legacy assertions remain until the replacement tests actually pass and their remaining protocol-specific assertions are mapped or retained in native tests. No production behavior, fees, dependency pins or Core changes in E5-C. No Cargo, SDK, Redis or live runs performed; full local offline regression and final legacy deletion remain gated. Do not treat an EXIT_0 alone as production acceptance.

## E5-D — final static architecture review and local acceptance handoff

Reviewed the current public factory/config, ExecutionClient lifecycle and command/report entry points, worker/query/physical branches, report routing, native route seed, intent, account projection boundaries, locked Nautilus contract study and the repository's design principles. Public factory has no isolated DispatchProfile constructor; the offline constructor is cfg(test, unix). Core remains sole owner of standard account/order/position/persistence. No new business state machine or ledger. Retained native identity, bounded dedup witnesses and four physical buckets have actual protocol/availability consumers; their present capacity bounds and exact startup seed conditions are provisional limits, not general production semantics. Source fixes: remove the redundant CoverageRequest.initial flag and enforce isolated startup admission in the worker; verify current generation again before physical rebase (bb1ef46, 4a783aa); correct transient intent documentation (615e933). README (5953d3f) and authoritative implementation §13.23 (a7e23f2) now describe the current candidate and supersede stale historical descriptions.

Concentrated acceptance is the next gate, not additional speculative implementation: run git pull --ff-only origin main and bash test.sh --full locally; inspect actual dual ABI/no SDK/standard Core and native fixture results, nested Redis status, MD/Provider/Data/calendar/replay/performance evidence, then retire the test-only legacy identity module and its exclusive helpers after replacement coverage passes; rerun the same full suite on the cleanup revision. This static review was scoped to the accessible source paths, not a complete repository-wide compiler or dead-code proof. No Cargo/SDK/Redis tests or broker contact were performed, no upstream Core, data/calendar/provider, fee policy or production permission changed. E5-D source/document candidate is ready for local verification; E5 acceptance and legacy deletion remain open.

## First concentrated local validation — 778a7ff (2026-12-12)

Owner-local project.41vx0g transcript: layout, no-SDK, A/B verifier, dual SDK Provider lifecycle/discovery, calendar tests/benchmark and Core market consumers succeeded. Strict Trader builds blocked by unused production Order import and owned CacheView ClientOrderId dereference; same lib-test compile failure blocked native commands, Redis seed, Data unit/benchmark/soak. Replay standalone tool had four missing delivery fields. MD builds without strict warnings succeeded but all six native MD fixture runs exited 1; the supplied outer transcript does not include child root-cause logs. Transcript ends during A/B worktree preparation, no final A/B verdict. Redis startup warning is not the observed compilation cause.

Repairs: ca2846d, 4526600, 89fddcc separate Order trait test scope and distinguish owned CacheView from borrowed Cache identity; 4b06ee0, c27a879, d7193e5, 8e33f5c supply delivery metadata; 44b8397, c87996b separate replay raw wire symbol/physical market from canonical instrument ID and Venue; a528810, ec40bc0 migrate fixture/verifier identities and add authoritative synthetic delivery fields plus child failure diagnostic. Real recorded definitions must carry native DeliveryYear/DeliveryMonth; do not infer them from expiry or the process clock. MD fixture migration omissions are directly confirmed by source inspection, but child root cause and repaired behavior require rerun. No Cargo or SDK execution in this environment; do not retire legacy tests yet. Re-run full local suite only after previous invocation ends. No production permissions, Core, or market projection algorithms changed.

## Second concentrated local validation — 7f3ed2d (2026-12-12)

Owner-local project.rLRPju: 11 of 12 top-level commands EXIT_0; only execution-account EXIT_1. Both SDK unit/build, Redis two-process r3-covered and r4-rollover, MD recovery, Provider, Data regression/replay/soak/storage and native delivery timing succeeded. OpenCTP standard oracle scenarios 25/25 passed, including all nine old command scenario counterparts and the same/cross-day lifecycle tests. Supplied transcript starts during CTP Redis seed, so CTP individual command failure/earlier scenario results are not directly shown; both native-command runners EXIT_1. OpenCTP rate-mode r1-fill failed final position PnL equality (-6.246 exact versus expected -6.25 cents), with original fill commissions and reported cash correct. Subsequent unknown-fee scenario not reached in that runner. Both public empty/rates probes still expected account schema 2/unmapped rather than actual schema 3/account_scope; old reconnect assertions also contradicted E4 active route retirement. Nonempty rejection wrapper found the required error but incorrectly required an unrelated position-detail query. Both wrong-scope probes EXIT_0.

Fixes: faa0540 preserves exact Position PnL assertion while retaining separate cent-based Portfolio and cash checks; c53c29f verifies actual account schema and projection flags; 360637f updates active-loss probe to require initial standard reconciliation, account/rate visibility, a native release after fault, continued MD quotes, no second authentication or synthetic account refresh, and propagation of the terminal worker failure on shutdown; nonempty refusal now checks completed native order query and absence of detail dependency/strategy start. 4b6e55d adds the native query completion witness. These are test/probe corrections, not changes to fee calculation, funds or production behavior. No local execution of these repairs yet. Retain legacy tests until complete replacement evidence.

Performance A/B against 41ee4e2: six pairs; all-projections throughput 168158 -> 171682 fps, p99 paired regression +16.88% (range -25% to +41.84%); raw throughput paired regression +4.16%, bars +0.53%, quote-book-trade -3.30%. MEASURED_REVIEW_REQUIRED, not automatic performance pass. No new data projection algorithm in this fix; inspect tails independently before claiming performance acceptance. All DEFERRED/BLOCKED remain open. Next run execution-account alone with both SDK headers, then full suite at cleanup revision. Actual HEAD and environment from local evidence; no live broker contact.

## Third local execution-account regression — 97dd8d3 (2026-12-12)

Owner-local evidence execution-account.cHDshT: 13 of 17 executed cases EXIT_0; both strict SDK unit/build, native-command suites (including rate and unknown-fee cases), wrong-scope and nonempty startup refusal, and Core Redis persistence EXIT_0. All four remaining failures are the same Python assertion at run_trader_fixture: len(releases) == 1, after initial reconciliation/account validation, MD survival and expected nonzero node exit checks passed. The supplied transcript includes the wrapper assertion but not the four .native.log files. Source confirms the MD bootstrap uses a separate temporary authenticated InstrumentQuery Trader session with the same fixture release marker, independent of the execution session. fd1ca18 distinguishes one provider release before the first quote-triggered fault and one execution release after it, requires two pre-fault authentications and no later authentication, preserves the late-callback, continued MD, no post-release account update and shutdown-error checks. No production change; focused dual-SDK empty/rates fixture rerun required. Eighteen historical deferred rows are not passes; legacy test retirement and final whole-project rerun remain outstanding.

## E5-E — legacy fixture retirement and final regression gate (2026-12-12)

Owner reported all four focused CTP/OpenCTP trader-empty and trader-rates probes PASS after fd1ca18/dd78ca6, with successful startup, active route loss propagation, continuing MD and native release. Combined with the 97dd8d3 execution-account results, every one of the 17 executed cases has a successful observation; these are two revisions, not one full-run receipt. The nine standard command replacements and dual-SDK Redis Core persistence passed before retirement. Removed the test-only legacy_identity_fixture.rs and its tests (20f71e0, 92eacee), removed module declaration (26928c6), and retained independent SDK protocol diagnostics in execution/tests/native_protocol.rs (18c8900, 6192b77) with updated runner (3de9c9a). The nine direct protocol cases still check monotonic reference allocation, one send per initial diagnostic cut, callback correlation and ambiguity, raw cancellation selectors, private revision and exact batch retirement. Removed obsolete file locking, record persistence and binding tests; no synthetic economic ledger/cache in the diagnostic. Standard LiveNode and Redis tests remain unchanged. No on-disk deployment records deleted or migrated. Production send gate, runtime logic, Core, dependencies, Data, Calendar and Provider unchanged; only comments updated in native helpers. The eighteen historical deferred rows remain explicit unverified coverage, not green results. Final cleanup revision requires bash test.sh --full locally and review of performance tails, warnings and nested evidence before E5 acceptance. No Rust compiler or SDK execution in this connector session; reviewed accessible source references, not a repository-wide compiled dead-code proof.

## E5 final cleanup regression and performance review — 4cc020c (2026-12-12)

Owner-local transcript (9185 lines, SHA256 8836516cf5000cb54112db4a18d3b8a384cbc746618df7f33230e6e48090d19f), evidence project.dCjtBK, measured HEAD 4cc020caa431d7d929111fe61a37409a83195521 (native recovery receipts and A/B worktree). Transcript starts during CTP persistence seed, not the command invocation; its final status tables establish all 12 executed top-level commands EXIT_0, no EXIT_1. execution-account.U9jYbK: all 17 executed cases EXIT_0 on this same run, 18 historical deferred rows retained; OpenCTP nine extracted native_protocol diagnostics, 25 standard oracle scenarios plus two fee variants directly visible, CTP native-command suite EXIT_0 in summary (earlier detailed output not supplied). Both SDK Redis r3-covered/r4-rollover receipts visible. MD recovery.RojDDn 11/11 executed commands EXIT_0; both SDK lib runs 414 passed, 9 ignored, zero failed. Provider lifecycle/discovery both SDKs, no SDK, replay, storage, subscription/projection soak and fixture native delivery timing succeeded. No real market/production send acceptance.

Performance: data-closeout.Kp8l8j/data-projection-ab.esz7rtdh, six paired runs baseline 41ee4e2 -> candidate 4cc020c. Positive paired regression is worse; paired medians are not ratios of independent summary medians.

| Profile | fps baseline -> candidate | throughput paired % | p50 % | p95 % | p99 % |
|---|---|---:|---:|---:|---:|
| all-projections | 168370 -> 169986 | -1.59 | -1.54 | -1.43 | -10.90 |
| bars-5-periods | 513829.8 -> 512799.2 | -0.34 | +0.23 | +0.77 | +0.79 |
| quote-book-trade | 213360.8 -> 212146 | -0.41 | -0.19 | -0.41 | +9.59 |
| raw | 742808.5 -> 727000.2 | +2.75 | +4.26 | +4.04 | -6.00 |

Raw p50 paired range +1.13% to +8.87% (all pairs worse); quote-book-trade p99 paired range -65.78% to +33.52%; all-projections p99 -55.30% to +33.42%. Earlier run on 7f3ed2d had all-projections p99 +16.88%; now -10.90%, so no stable tail improvement/regression established. Data soak: 12 contracts, 20 days, 864240 frames, max pending 2/capacity 240; memory 11100 -> 11856 KiB, stable days 3–20, 7.51s test wall time. Subscription soak: 240 cycles, 960 frames, 14 interruptions, max pending 1. These are bounded synthetic results, not long-session Trader or actual front latency. Redis overcommit/no authentication warnings present in local fixture; recovery tests passed, operational warnings not erased.

Review disposition: accept E5 cleanup **offline functional regression**; no blocking degradation demonstrated for its scope, record raw central latency slowdown and variable quote-book-trade tails as follow-up, not a performance optimization claim. Script MEASURED_REVIEW_REQUIRED remains as measured; no predefined acceptance threshold, no raw paired report.json or comparable baseline soak supplied in this transcript, so no unconditional performance certification. Preserve original evidence locally. No further full rerun requested merely for documentation. Top-level 9 DEFERRED + 2 BLOCKED and data-closeout four DEFERRED retained exactly; standard-execution-reconciliation/R1-R5, unknown historical identity/fees, gross startup, nonempty send, safe retirement, rollover, long-session performance and production send not accepted. No runtime code changed. This is the tested baseline preceding CTP 6.7.13 joint research (d1ff20d); subsequent changes must preserve this regression baseline and distinguish static conclusions from actual cabinet evidence.

## Post-research implementation batch 1 — native quantity evidence and cancellation civil date (2026-12-12)

Baseline: tested runtime 4cc020c; previous documentation HEAD 7c44e1a. Joint study J2/J5 identifies two locally actionable gaps. 4b2ca70 centralizes supported same-business-day DAY cancellation date resolution in order_report; uses a conservative civil-date superset [InsertDate, TradingDay] and [inserted, observed] time bounds, rejects zero/multiple candidates including ambiguous Friday-to-Monday windows. Does not claim a universal CTP date convention or acceptance timestamp fidelity; InsertTime remains the existing acceptance proxy, cross-business-day and ambiguous natural-date reconstruction remain evidence-gated. No new execution calendar configuration, no artificial date offsets, no scheduling assumption for asynchronous cancellation callbacks. Unit tests cover midnight, night-to-day, receipt-bounded, ambiguous and invalid cases.

Native quantity evidence: da8b78c, f66432b, e4c0d1d, d77806f, f5471f6, 95d0ab3, f1566bc, c0e99af, 1dfbd69, a7f7571, 763f776. Four native InstrumentField limit/market min/max quantities preserved in standard FuturesContract.info under ctp_order_quantity_limits. Only equal positive bounds for both types are applied to Core generic min/max fields; other values remain type-specific evidence. Missing observations and nonpositive raw values do not establish a venue limit, unlimited permission or disabled market order. Supported limit commands validate observed positive limits in addition to Core bounds (including close), only at new admission, not as retrospective validity conditions on retained original quantities. Provider checks integral positive generic bounds, compares these and its own native evidence when resolving simultaneous definitions, preserves unrelated host info. Capture/replay consume optional recorded fields; new capture records them. Missing old recording fields stay missing. No change to public CtpInstrument struct, no extra queries or risk state. Tests added for conversion, malformed/missing values, different limits, Core-bound conflicts, actual command vs retained quantity, and native Provider common/differing quantity fixtures (4e5ac83, 7c7786c, baab7e3). Both SDK families retained for engineering compatibility, research baseline only 6.7.13.

No compiler, test, real or simulated front access in this connector session. Source inspection and Git commits only; repository-wide code search returned zero matches even for known identifiers, so no compiled completeness assertion. Local owner can batch the next full regression after remaining source work; no production permissions, dependency pin, fee policy, Core changes, or data projection algorithm changes. Unverified order status combinations, timestamp meaning/ambiguous cases, fee/account freshness policy, private sequence, gross startup and physical inventory evidence remain explicit gates.

## Post-research implementation batch 2 — report semantics and account observation (2026-12-12)

Based on a171237 (batch 1 uncompiled) and tested runtime 4cc020c. Commit 7429f17: add explicit `CtpExecutionClientConfig.account_refresh_interval: Option<Duration>`; default behavior for all existing configuration literals is None. Some(positive duration) enables an idle reported-account observation only after report/command route activation, on the existing worker, with query pacing, command/private-event priority, and a single completion-relative deadline (success/failure/explicit account query resets). No catch-up, new task, calculated account or new query engine. The interval is a requested idle cadence, not a bounded freshness SLA; account receipt timestamp remains authoritative, no evidence of real cabinet latency/flow units. Current account query identity/transport/revision fences preserved. Unit deadline matrix and next-day isolated native lifecycle fixture (balance changes 1000001 -> 1000002 with no new order/trade/private revision) exercise opt-in behavior; same-day fixture retains None. Native fixture asserts no order insert/action and existing release checks.

Commit b3ccbc4: standard report-only interpretation of explicit NoTradeQueueing/PartTradedQueueing with CancelSubmitted/CancelRejected and venue identity, validated quantities and original supported order terms; the order remains Accepted/PartiallyFilled, not an inferred command outcome. Raw native state/admission remains unchanged; native command seed and command-owned projection still require verified raw state. No expansion of NotQueueing/triggered/unknown/terminal combinations. Existing exact Canceled+InsertRejected without venue ID and no fills centralized; open-only reports exclude that nonworking shape, full-history projection fails without a reportable ID, no guessed attribution or false rejection. Correlated native reply/OrderRejected remains existing mechanism. Cancel replay timestamp repair shares the earlier conservative cancellation resolver with the command-owned and report-owned bounded terminal witnesses; when a prior same-order cancellation timestamp is known, matching cumulative quantity/clock reuse it, not a later ambiguous date. Contradictory clocks/quantity or future times fail; no new persistent index. Unwitnessed ambiguous query still fails; InsertTime acceptance semantics remain unverified.

Added unit cases and actual standard report path assertions; native fixture adds idle funds test only for next-day case. Source changes were committed atomically in related sets. No Rust compilation, no actual SDK/native fixture run, no real or simulated cabinet access. Full local regression remains required after both batches. Research evidence gates (actual 6.7.13 native IDs/fees/market buckets, gross startup, unsupported state combinations, time interpretation, real account projection and cadence) remain; no production send permission. New public config field must be set in external struct literals (None for previous behavior). See protocol study J12.

## Post-research batches 1–2 owner-local regression — 4a2639e (2026-12-12)

Owner transcript 9195 lines, SHA256 0eff709f1b170d8c35e15c5222ebf9449a5e6c97c82f1bbea2c28a6e55ee6165; project.bQIfmA. Candidate HEAD 4a2639e1e77dda973d5062f3ef027b42426e60a8 confirmed by A/B worktree and native-delivery receipt. Transcript starts during CTP persistence seed, not invocation. Final tables: top-level 12/12, execution-account.7cWXAi 17/17, md-recovery.19oDCJ 11/11, data-closeout.oE3a6q 4/4 actual commands EXIT_0; top-level nine deferred and two blocked, execution-account 18 deferred, data-closeout four deferred remain. Both SDK lib suites 421 passed, 9 ignored, zero failures (seven more passing than 4cc020c). New quantity conversion/metadata, current command vs retained fact, cancellation date and replay, and idle refresh deadline unit tests directly visible for both SDKs; capture parity tests pass, provider lifecycle/discovery fixtures both pass. OpenCTP next-day idle account observation PASS directly visible, CTP native-command suite EXIT_0 in final table (earlier detail absent from transcript). Redis r3-covered and r4-rollover receipts for both families. Two ERROR lines at 2524–2525 are expected fail-closed insert-conflicting-reply fixture (scenario PASS, released handle), not unexpected functional regression. Provider fixture snprintf warning and Redis local configuration warnings retained as observations.

Six paired performance runs against 41ee4e2 (data-projection-ab.jttebt6o), positive paired regression means worse:

| Profile | fps baseline -> candidate | paired throughput % | p50 % | p95 % | p99 % |
|---|---:|---:|---:|---:|---:|
| all-projections | 162573.2 -> 166426.0 | -1.65 | -1.94 | -0.99 | -10.16 |
| bars-5-periods | 498642.8 -> 485489.0 | +0.68 | +1.00 | +0.32 | -2.06 |
| quote-book-trade | 205928.8 -> 208390.0 | -1.26 | -1.33 | -5.90 | +3.85 |
| raw | 742654.0 -> 696837.2 | +5.36 | +4.10 | +4.18 | -0.12 |

Raw central latency slowdown repeats vs 41ee4e2 across runs; throughput paired regression +5.36% (range -3.76% to +13.45%), compared to +2.75% at 4cc020c. Not a direct 4cc020c vs 4a2639e comparison; no attribution to batches 1–2 established. Quote/book/trade p99 range -46.12% to +55.14%, all-projections p99 -47.67% to +28.85%. Data soak 12 contracts, 20 days, 864240 frames, memory 11212 -> 11904 KiB (stable days 3–20), max pending 2/capacity 240, 7.58s wall; subscription soak 240 cycles, 960 frames, 14 interruptions, max pending 1. No long-session Trader or real-front acceptance. Review: local functional regression accepted for J11/J12, no demonstrated blocking regression for this scope; raw repeated slowdown warrants focused direct-baseline A/B if investigating Data performance, no unconditional performance sign-off (MEASURED_REVIEW_REQUIRED, no agreed threshold or original paired report JSON). Preserve actual evidence; no full rerun needed for docs. New report-only state interpretations and periodic funds path pass the offline tests, but remain subject to actual 6.7.13 cabinet evidence, original identity/fee, physical rules and gross/production gates. No runtime changes in this closeout.

## CTP 6.7.13 native evidence review and intake preparation (2026-12-12)

Runtime baseline 4a2639e unchanged. Historical 6.7.13 SimNow records 001/031/043/048/054/062 reviewed; raw owner-local captures unavailable in this session, no new cabinet contact. See [V1–V7 evidence review](ctp-6713-native-evidence-review.md). Historical same-side open freeze exposes conservative physical-admission gate; raw recheck before changing. Actual settlement detail exists in specific SimNow samples, not in real-time Trade. New capture tool 7e1dbcf records runtime versions and library hashes, fixes mismatched binding metadata, opt-in GetFrontInfo/private pre-processing sequence/native fields; no compile/native smoke executed. Inventory 19 historical paths (nine published hashes) plus discovered runs; local synthetic self-test PASS, no-data control 19 MISSING_EVENTS in this environment, no owner-local input accessed. No production or gross/history gate lifted; no full runtime regression required for this evidence-only change. Next owner action is one offline inventory, not a series of online experiments.

## Owner-local inventory received (2026-12-12)

120 runs, 69 structurally inventoried, 54 read-only candidates, 19/19 key historical captures retained, 9/9 published hashes match. Full JSON parsed; details and source hash in [native evidence review](ctp-6713-native-evidence-review.md#owner-local-inventory-intake--2026-12-12). Added targeted offline excerpts to recheck domain values without sharing native identifiers or private settlement text. No owner-local raw rows inspected here, no runtime changes or new cabinet connections. Full regression not repeated.

## Owner-local targeted evidence and SHFE opening-freeze correction (2026-12-12)

69/69 inventory hashes rechecked, 15/15 excerpts (1002 Trader events); SHA-256 and complete evidence disposition in [native review](ctp-6713-native-evidence-review.md#owner-local-targeted-excerpts--2026-12-12). 048 hash-matched active and independent query captures establish the earlier same-side-zero guard rejects valid physical observations. 3d8db43 narrows that guard with exact scoped working-opening evidence; no changes to standard reports, original close commitment equality, generation, production permissions, account/fees or Core. Reduced synthetic fixture reconstructs 048, with negative cases; uncompiled/unrun. Remaining V1/V2/V4–V7 uncertainties explicitly retained; no further historic inventory needed, no online experiments. Next local regression once; prior verified runtime baseline 4a2639e. Capture diagnostic tool remains a separate uncompiled change.


## 重复连接、撤单时间及成交范围修复（2026-12-12）

运行基线 `678ef193aac25be52d82e5a596853ab92518912f`，Nautilus 和 ctp2rs 锁未变。实施契约 §13.25。既有回归用例增加恢复期间重复 connect、当前代次撤单证据的单笔与批量投影、身份冲突、跨代拒绝及仅指定 VenueOrderId 时混入未加载合约的断言。SHFE 同向开仓冻结用例在两个 SDK 均通过。

`CARGO_NET_OFFLINE=true bash test.sh --full` 本机证据目录 `target/validation/project.hR9iaK`。顶层前 11 项 EXIT_0。无 SDK 库测试 9 通过。CTP 6.7.13、OpenCTP 6.7.11 各 422 通过、9 忽略。执行与账户实际命令 17/17 EXIT_0（含双 SDK 本地原生命令及独立进程 Redis），18 项历史场景 DEFERRED。MD 恢复 11/11 EXIT_0，双 SDK Provider 构建、生命周期、发现均 EXIT_0。

data-closeout 未完成。data-validation 前 19 项 EXIT_0（含 Core 消费、全投影及多合约负载回放）。data-projection-benchmark 编译阶段 EXIT_101，rustc 写入 nautilus-common 和 nautilus-live 的 release 对象文件时目标路径不存在，未产生性能结果。按用户要求终止后续 release 构建，顶层进程退出 143。未完成日历性能、soak、独立 A/B 性能与整批校验，未达到全量验收。未连接真实或模拟柜台，未改变生产权限。

独立 debug 补测（debug-followup）使用现有回放程序执行 storage-write 和 storage-read，均 EXIT_0。首次行情交付补测误用上轮 OpenCTP 程序配 CTP 测试库，版本检查拒绝，退出 1。用匹配的 CTP debug 程序重跑 md-live-recovery-fixture，退出 0。关闭阶段仍有 Unsubscribe CTP unreleased 日志，仅记录该脚本判据成功，未确认退订全部成功。补测不替代整批验收。

## Trader 端到端专项审查及行情停机（2026-12-12）

基线 `59dfdd4`。锁定上游 `663695d` 的 DataClientAdapter、LiveNode、ExecutionClient、ExecutionEngine、ExecutionManager 和本仓 session、routing、dispatch、inventory、account、reconciliation 对照结果见下表。两项修复的约束见实施契约 §13.26。

| 路径 | 当前行为及边界 |
|---|---|
| 账户与连接 | 私有路由安装前只读连接可有限重试，重发 reported AccountState。旧代次的报告任务和跨代 mass 批次失效。安装后失联会停止 worker 并向宿主返回错误，不自动重开执行。没有跨断线回报完整性的证明。 |
| 标准报告与 Core | 可交付已确认身份的订单状态差异。上游无 venue position ID 时按合约、账户合计比较，双向 gross 和未证明的持仓经济修正仍受限。未决提交缺原生身份时不能以查询缺行认定拒单或重发。 |
| 实时与历史成交 | 本地暂存成交的身份检查原先晚于终态恢复分支。新增反例在修复前错误返回成功，修复后要求零成交交付、无报告去重记录且派发失效。Core 的订单内去重无法替代跨订单归属校验。 |
| 物理可平量 | 隔离路径中，撤单仅释放原委托量减柜台累计成交量，未收到的成交仍占用预留。真实平仓成交同时扣减持仓和预留。失联或归属冲突时尝试发布不可用，后续准入关闭。未证明真实柜台多策略并发及跨日冻结全覆盖。 |
| 费用与生产门禁 | 隔离路径中，本地确认成交缺费时仍交付 OrderFilled，费用保持未知，限制新开仓。公开历史与外部 FillReport 仍需可证的原始费用。费率估算不证明实收。真实回放覆盖、无绑定提交的权威关联、历史费用及资金口径仍缺外部证据，生产发送保持关闭。 |

本轮 debug 离线证据位于 `target/validation/shutdown.lA3KlZ`，在上述基线的工作区修改上执行。CTP 和 OpenCTP 分别运行 `cargo test --locked --offline --no-default-features --features <family>`，各 423 库测试、44 集成测试通过，9 库测试和 1 性能测试默认忽略。无 SDK 库测试 9 通过。双 SDK 的 md-live-recovery-fixture 均通过，分别记录 9 个成功退订、0 个 unreleased。新增校验规则能拒绝上轮 9 个未释放错误的日志。校验器单元测试 17 通过。两套 SDK 分别运行独立回环 Redis 的 --persistence，r3-covered 和 r4-rollover 均成功。未运行 release、性能或全量回归，未连接任何柜台。

双 SDK 的 run-native-command-fixture.py 各 EXIT_0，每套 SDK 包含 2 个 Trader 生命周期场景、9 个原生命令协议场景和 27 个标准 LiveNode 场景。验证同日及跨日代次隔离、活动路由断线、未决提交查询、撤单重试、迟到回报、手续费未知和费率估算、已覆盖成交重放、平仓预留释放及物理刷新。上述结果仅覆盖本地隔离场景。

## 活动路由失联后的显式 Core 对账（2026-12-12）

基线 `9d83f1d`。修复前，CTP 离线场景在重连后的第二次快照请求报错 `CTP startup execution routes already installed for this generation`。修复后，同代只读查询复用路由。采集期间连接代次、活动版本或已知事实出现冲突时拒绝交付该批快照。详见实施契约 §13.27。

新增场景中，活动连接失联并释放后，宿主显式重连，调用 ExecutionEngine 获取并应用快照。Core 将同日已知 SHFE 挂单从 Accepted 更新为 Canceled。重复对账后仍只有一笔订单和一个撤销事件，原生报单和撤单次数均为零。此证据不覆盖断线期间成交完整性、跨日活动订单恢复或 LiveNode 自动重启对账。生产发送仍关闭。

本轮离线日志位于 `target/validation/reconcile.oH7G9h`。CTP 和 OpenCTP 分别执行 `cargo test --locked --offline --no-default-features --features <family> --lib`，各 423 通过、0 失败、9 忽略，两套 SDK 的 dev 库构建均通过。无 SDK 库测试 9 通过。两套 SDK 的 `run-native-command-fixture.py --lifecycle-only` 各通过 3 个场景，覆盖路由安装前同日及跨日重连、活动路由失联后显式对账。本轮未跑全量回归、Redis 持久化、性能或 release 构建，未连接柜台。

## 活动断线期间部分成交、全部成交与重复回报（2026-12-12）

基线 `3ea697f`。在本地 Trader SDK 中让同日已确认身份的 SHFE 两手外部挂单于断线期间成交一手或两手。复用宿主显式重连路径。未修改生产行为，详见实施契约 §13.28。

- 独立订单、持仓报告分别验证 PartiallyFilled 与 Filled、累计一手或两手和对应多头持仓。将订单报告交给 ExecutionEngine 后，缺少权威成交的订单仍为 Accepted，Core 成交和持仓未增加。定向成交和完整快照均因缺少原始手续费明确失败。未入账成交自动恢复为 DEFERRED。
- 对照组由测试显式输入带原始手续费和 CTP 元数据的 OrderFilled。两次重复快照和两次单笔报告重放后，订单保持一笔成交，持仓保持一个成交事件，数量、手续费和已实现盈亏不变。私有路由另测相同成交编号但数量冲突的回报，拒绝交付且不重新计费。

最终日志位于 `target/validation/gap-final`。CTP、OpenCTP 依次运行 `cargo test --locked --offline --no-default-features --features <family> --lib execution::`，各 50 通过、0 失败、3 忽略、379 过滤。两套 SDK 分别离线运行 `run-native-command-fixture.py --lifecycle-only`，各 5/5 通过，无报单或撤单。项目布局检查与 git diff --check 通过。未执行全量回归或 release 构建，未连接柜台。

## 历史手续费来源复核（2026-12-12）

基线 `37272d2`。核对双 SDK 头文件与历史实证，见[费用来源及本机校验](ctp-6713-native-evidence-review.md#历史手续费来源与结算正文离线复核2026-12-12)。特定环境结算后存在逐笔金额的历史证据，未证明断线期间日内可得。新增离线原始字节校验，不解析费用、不接入运行时。未入账成交恢复仍为 DEFERRED。

新工具合成自检 2 组匹配、15 组拒绝，另用临时文件验证 CLI 匹配、内容变化、无效 JSON 和输出脱敏。现有 inventory、extract 自检通过。工作区无实际结算正文，未重验原始账单。仅变更 Python 工具与文档，未运行 Cargo、release、全量回归、在线查询或结算确认。


## 批量撤单与 cancel-all 隔离候选（2026-12-12）

依据锁定 Core 标准命令语义补齐两入口，具体契约 §13.29。新增 batch-cancel 和 cancel-all 两个独立 LiveNode 夹具场景：原生查询三条已受理 SHFE 外部开仓委托（两买一卖），由标准启动对账及外部订单注册建立归属；分别通过 Strategy.cancel_orders 和 Strategy.cancel_all_orders(Buy, strategy_only=false) 撤两笔买单。要求 native ReqOrderInsert 入口0次、ReqOrderAction入口恰好2次、两个独立原生 selector 各一次，非目标卖单保持 Accepted；Core 两条撤销事件、无成交/持仓、正常 Release。新增 --multi-cancel 专项，同时纳入默认命令 runner。没有真实柜台调用，无编译/运行证据，不能称为 PASS；仍需本机双 ABI 验证。现有费用算法、报告与生产放行门禁未改。

## 批量撤单与 cancel-all 本机专项验收（2026-12-12）

运行基线 `94d51e0`（Nautilus `663695d`）。修复仅涉及标准执行测试中 CacheView 与底层 Cache 的返回值/借用差异。Owner 本机执行 CTP `--lib execution::`：51 通过、0 失败、3 忽略、381 过滤。两套 SDK 的 `run-native-command-fixture.py --multi-cancel` 各 2/2 PASS：CTP 6.7.13 和 OpenCTP 6.7.11 的 batch-cancel、cancel-all(BUY) 共四个独立 LiveNode 场景通过。启动对账注册三笔外部订单，42/43 两笔买单均 Cancelled（Core Canceled），44 卖单保持 Accepted；每个场景原生撤单入口两次，正常 Release。退出时 44 号卖单 residual 警告为隔离测试的预期非目标保留。Fixture 内的撤销事件去重、无成交/持仓及 runner 原生调用计数断言均通过。

接受 §13.29 的上述本地隔离场景；不扩展为混合失败、撤单与成交竞态、真实柜台或生产发送验收。本轮未执行全量回归、release 或性能测试；未连接真实/模拟柜台。此前未入账成交恢复及其他外部证据门禁保持原状态。本文档更新不改变运行时代码。

## 空 BizType 手续费估算（2026-12-12）

基线 `94d51e0`。按实施契约 §13.9，精确期货及唯一费率行绑定后，估算不再要求显式 Future。查询层保留空值并拒绝冲突及未知非空编码。详见[手续费验证记录](ctp-6713-commission-verification.md)。未改变交易准入、费率生效时间或历史费用恢复条件。

离线 `cargo test --locked --offline --no-default-features --lib` 无 SDK 9 通过，分别追加 `--features ctp` 和 `--features openctp` 各 427 通过、0 失败、9 忽略。分别运行 `python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents`，两套 SDK 的 settlement-cents 与空 BizType 的 settlement-rates 各通过一次，开仓和平今费用 3.11、3.14 元，已实现盈亏 -6.25 元。未执行全量回归或连接柜台。

## 公开客户端实时手续费进入 Nautilus（2026-12-12）

基线 `4157477`。公开 TraderWorker 保留本代账户绑定费率，启动前重连替换整批观测。按实施契约 §13.9 对已配置合约的新 SHFE 投机开仓回报估算原始手续费，复用标准 FillReport 和 Core 去重、入账流程。成交秒起点须晚于费率观测，不能确定时序、缺费率或金额不可精确表示时返回错误。历史报告仍要求原始费用。未启用公开交易发送或外部平仓恢复。

`cargo test --locked --offline --no-default-features --lib` 无 SDK 9 通过；分别追加 `--features ctp` 和 `--features openctp` 各 428 通过、0 失败、9 忽略。分别运行 `python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents`，每套 SDK 的两个隔离开平场景和一个公开客户端场景均通过，共 6/6。详见[公开客户端验证](ctp-6713-commission-verification.md)。未执行全量回归、在线查询或真实交易。

## 公开 ExecutionClient 和 Reconciliation 手续费（2026-12-12）

基线 `b5de1ed`，现行实施契约 §13.9 及 §13.28，详见[公开开平、查询与重放](ctp-6713-commission-verification.md)。公开实时回报和新查询成交使用同一连接的绑定费率。新增显式平今、平昨档位、会话内双边时间窗、真实成交覆盖的启动外部开仓，以及 Core 从 FillReport 生成且缺少专用 info 的原费用回放。推断成交因缺原生 offset 和交易日拒绝通用公式回退。未改变公开报单权限。

离线结果如下。CTP 在新增费率分档测试前运行库测试 428 通过，补测后复跑如下。

- `cargo check --locked --offline --no-default-features --features <family> --lib` 两套 SDK 均成功。
- `cargo test --locked --offline --no-default-features --lib` 9 通过。分别追加 `--features ctp` 和 `--features openctp` 各 429 通过、0 失败、9 忽略。
- `python3 tests/regression/run-native-command-fixture.py --family <family>` 分别追加 `--settlement-cents`、`--persistence` 和 `--lifecycle-only`，两套 SDK 各 4 个开平场景、3 组 Redis 双进程场景和 5 个生命周期场景通过。公开场景开仓 3.1062、平今 3.1372 元，持仓手续费 6.2434 元。重启后开仓费率改变，原成交金额未变，账户未重复扣费。首次 Redis 测试因合约未持久化失败，修正夹具的 DataEngine 发布时点后通过。

显式平昨档位选择有单测，公开 LiveNode 验证开仓和平今。真实结算、日内变更、跨会话未入账且无历史费用证据的成交恢复和多重持仓归属仍未验收。断线部分成交和全部成交测试证明缺费时拒绝及已有原费用时正确重放，不能计作自动找回缺失费用。未运行全量回归或连接外部柜台。

## 2026-12-12 六市场投机期货成交费用接入（基线 ed42d36）

公开 ExecutionClient 私有回报、GenerateFillReports 和 MassStatus 对 SHFE、INE、DCE、CZCE、CFFEX、GFEX 共用费率选择与已入账费用重放。普通 Close 只在平仓和平今两档按额与按手参数分别相等且有效时估算。未知费用不填零。持仓报告对 SHFE、INE 校验今昨行，对另外四个市场按方向使用单行总量，拒绝重复行或今仓超过总量。未扩展原生交易命令准入。

- `cargo check --locked --offline --no-default-features --features <family> --lib` 对 ctp 和 openctp 均通过。
- `cargo test --locked --offline --no-default-features --lib` 通过 9 项。分别追加 `--features ctp` 和 `--features openctp` 各通过 431 项、失败 0 项、忽略 9 项。
- `CARGO_NET_OFFLINE=true python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents` 两套 SDK 各通过 9 个场景。见[六市场验证记录](ctp-6713-commission-verification.md)。六个 public-mass 场景覆盖启动对账开仓、实时平仓及重复回报，合计费用 6.2434 元，账户未重复扣款。

本次未运行全量回归、Redis 重启或断线专项，未连接外部柜台。六市场覆盖使用合成费率，未核实实际结算、不同费率下普通 Close 的今昨分配或跨会话缺失费用。

## 2026-12-12 按合约选择手续费档位（基线 ae24f93）

RateFacts 在当前账户内按完整 InstrumentId 核对交易日和乘数。CommissionRate 选择计费档位，无交易所分支。普通 Close 在两档未舍入的每手金额相等时可估算，取代上节要求费率参数相同的限制。不同月份不共用费率。两档金额不同且缺失分配事实时仍无法生成有据可查的 FillReport 费用。隔离结算候选未放宽。

- 两套 SDK 分别运行 `cargo check --locked --offline --no-default-features --features <family> --lib` 均通过。相同参数运行 cargo test 各 433 通过、0 失败、9 忽略。无 SDK 的 `cargo test --locked --offline --no-default-features --lib` 9 通过。
- `CARGO_NET_OFFLINE=true python3 tests/regression/run-native-command-fixture.py --family <family> --settlement-cents` 对 ctp 和 openctp 各 9 项通过。GFEX 合成场景验证两个不同公式均得出每手 3.1372 元。单测验证仅取分后相等仍报错。

未运行全量回归，未连接外部柜台，未核实真实结算或推断各市场今昨扣减规则。

## ExchangeRules ER1/ER2 — 2026-12-13

Implemented SDK-independent shared close allocation and raw fee arithmetic; existing explicit close API and observed-offset fee admission unchanged. Candidate market consumption/quota rules compiled only in tests; no new command permissions, runtime quota state or broker queries. Reduced external DCE/CZCE evidence and invariant/error cases encoded as tests, not executed here. See [design §8](../design/ctp-exchange-rules-design.md). Owner offline regression pending. ER3a native fact retention before runtime integration.

## ExchangeRules ER3a — 2026-12-13 (retained prefix)

Normal worker and query-time private event consumers now retire only successfully handled prefixes; failure retains current and unprocessed observations until generation retirement, invalidates the session and does not replay potentially partially applied effects. Local held trade-before-order batches likewise retire only their successful prefix. Existing external held path already retains unprocessed facts. No durable ledger, new native commands or broader admission. This is a session-local failure-boundary correction, not proof of complete native history or Core application/recovery. Three focused offline tests added; uncompiled/unexecuted here. Unknown fee fact representation and shared economic witness integration remain ER3 work. See [design §9](../design/ctp-exchange-rules-design.md).

## ExchangeRules ER3a — shared validated trade facts

Consolidated native trade validation for typed local fills, external reports and query reports. Original route identity/coverage, fee representability, report admission and generation-retirement behavior remain. Added a focused validation test; uncompiled/unexecuted. No runtime quota state, new production permission or history recovery guarantee. See design §9.1.

## ExchangeRules ER3a — first-observation local held commission

Local trade-before-order records now retain the initially calculated commission/source (including explicit unknown), reuse the same local observed-offset arithmetic as immediate fills, and suppress exact pending repeats before association. No order is inferred from OrderRef; native association and standard event delivery remain unchanged. Added focused fixture-only regression, not compiled/executed here. Runtime quota and native sequence/coverage verification remain pending; no new production permissions. See design §9.2.

## ExchangeRules ER3b — recovery arithmetic and allocation binding

Encoded candidate quota recovery with complete chronological groups, no arbitrary tie-breaker and convergence of possible current quotas. Bound fee arithmetic accepts a supplied allocation internally while live observed-offset callers retain the existing gate. Added three Rust tests; not compiled/executed here. Extended the existing owner-local evidence extractor to retain diagnostic sequence fields and count same-second cross-offset evidence without treating it as proven order/coverage. No new runtime quota owner or admission. See design §10.

## ExchangeRules ER3b — bounded runtime report integration

Existing report route holds certified quotas only; real startup always unknown. Shared allocation arithmetic used on first valid report callback where a known fixture basis exists, not held/replayed callbacks. Fee/dispatch errors invalidate the taken basis; no invented historical amount or second economic index. New focused DCE fixture test (including reverse order association, duplicate suppression and failure). Existing SHFE-only native admission, independent query contract and production scope unchanged. Uncompiled/unexecuted here. See design §10.1.

## ExchangeRules ER4 — internal physical position representation

Shared per-direction PhysicalPosition storage replaces the four-bucket array; existing SHFE dated behavior and public observation schema retained. Test-only ordinary total-reservation variant consumes mixed lots via shared rule, with atomic checked changes and no fabricated dated availability. Non-SHFE route definitions do not seed dated zero. Added two offline tests, uncompiled/unexecuted. Ordinary native freeze projection, actual quota baseline/stream ordering, GFEX fee and offset-specific quantity limits remain evidence-blocked. See design §11.

## ExchangeRules — all six markets are the design target

User explicitly rejected SHFE-only scope. Canonical intent and pure native encoding now select market and offset across all six exchanges; ordinary Close callback echo mapped. The existing SHFE isolated send/recovery admission remains a clearly separated temporary boundary, not the domain rule. No new actual command permission. Added market/offset intent and wire tests, not executed. Native ordinary freeze and public availability migration, certified quota recovery, GFEX fee and market-specific quantity limits still pending. See design §12.

## ExchangeRules — six-market close availability and baseline projection

Unified public dated/total inventory representation, market-aware allocator, preserved legacy dated JSON and data type, migrated known Rust field consumers. Six-market cross-checked physical baseline and availability arithmetic implemented, including missing direction/scope handling; existing SHFE-specific isolated native-send gate unchanged. Added two multi-market tests (synthetic evidence only), Rust compilation and offline regressions pending. See design §13.

## ExchangeRules — one rate observation across typed and report routes

Fixed rate ownership split at bootstrap (shared immutable Arc instead of taking the rate facts into Dispatch). New external private reports use same bound rates and strict pre-execution observation/exact Money; independent query retains the same snapshot, original oracle and held/replayed fees take precedence, historical recovered fee requirement unchanged. Added all-six-market report-route synthetic regression, not executed here. Production send scope unchanged. See design §14.

## ExchangeRules — late private fill after terminal order

Recovered/terminal private trade path now shares the live report rate gate rather than requiring an independent fee oracle for every newly observed late fill. Historical query contracts and original-fee priority unchanged. Six-market synthetic regression added; uncompiled/unexecuted. No additional command permission or certified quota basis. See design §15.

## ExchangeRules — native quantity bounds are not generic Offset bounds

Preserve raw limit/market quantities without promoting identical type values to Core min/max. General intent validates independently supplied generic bounds and metadata shape; the existing isolated preparation retains its raw conservative comparison. Updated all-market intent cases, Provider unit/SDK fixture expectations and design docs. Rebuild old cached definitions through standard host loading if they contain legacy inferred bounds. No native send expansion, no per-offset evidence source or daily opening quota implementation. Rust and native tests not run. See design §16.

## ExchangeRules — quota continuity and recovery evidence

Account-wide repeat mass now requires retained native order, delivered trade and held trade coverage; mismatches or newly discovered query trades invalidate the certified quota map, not the existing identity witnesses or fees. Expanded controlled DCE test. Existing owner-local extraction now computes conditional day-start quota intervals and position cross-check counts on locally consistent three-query observations, without declaring completeness or activating a production seed. Rust and owner-local evidence checks not executed in this session. See design §17.


## Owner-local quota intake — evidence insufficient

Owner extractor self-test PASS; submitted aggregate: 3 runs, 3 connections, 2 locally cross-checked, 1 unusable, zero reported candidate scopes. No actual dynamic quota verification or production seed; no reason for the rejected connection in the aggregate. Current code remains uncompiled in connector session. Next consolidated offline project validation, then targeted ordinary-market native evidence if authorized. See design §17.1.

## Owner offline validation feedback — 93c53eb (2026-12-13)

Owner's partial full run: no-sdk passed; both SDK unit compilations succeeded, each 456 passed / 2 failed / 9 ignored; both native command suites including all six public-mass cases and Core persistence passed. Both trader-empty and trader-rates failed the positive reconciliation Info assertion after console policy changed; wrong-scope and nonempty rejection cases passed, but their negative Info assertions also need full child evidence. The two startup-report cases had stale mock repeat snapshots that omitted all initially retained orders. Correct the fixture to replay the initial native rows and explicitly test missing retained order rejection, including the mixed-market identity case; do not weaken runtime coverage checks. Pin Info in captured Trader fixture child logs independent of the outer Warn console. No new runtime command scope or fee changes. MD/data closeout results not supplied yet. Updated fixtures require owner rerun; no full PASS claim.

## Owner full offline regression — f473f31 (2026-12-13)

Evidence: project.pChU0C, execution-account.uSi4Yu, md-recovery.B6Rq6r, data-closeout.D7R6m9/data-validation.KCOhFL. Owner supplied console and four nested status tables. Top-level 11/12 executed groups EXIT_0; execution/account 17/17, MD recovery 11/11, both provider families build/lifecycle/discovery 6/6. Each SDK library 458 passed, 0 failed, 9 ignored; repeat mass and empty/rates regression now green. Data regression 23/25 executed groups EXIT_0; only instrument-capture-ctp/openctp failed the same old assertion (host min quantity expected 2, actual 1). Data closeout 3/4; failure propagated from data regression. Capture fixture must retain raw four order quantity limits as metadata without rewriting generic instrument bounds; added checks for actual limit validation and missing/zero metadata. No production mapping change. Release performance completed on f473f31 versus 41ee4e2, six pairs: paired throughput regressions all-projections -0.84%, bars +0.25%, quote-book-trade +1.00%, raw +3.81%; paired raw p99 +10.79%, bars p99 +8.24%, noisy pair ranges; measured only, not a performance acceptance. Subsequent 18351a9 makes Release opt-in. Targeted capture fixture rerun needed on both SDKs; exact current full-run and deferred real-native/economic coverage remain unaccepted.


## Return to Trader mainline — owner targeted capture result

Owner reported instrument_capture tests 3/3 for each SDK after b320598. Previous full run plus targeted fixes cover the reported failures; exact latest full run remains outstanding, and Release is now opt-in. Mainline next slice reuses existing report-route first commission across granular and mass query projection, including pre-Core-apply observations. Six-market fixture assertions extended; no new ledger, quota seed, production admission, or upstream Core modification. New Rust tests not executed in connector session. See ExchangeRules design §18.


## Trader mainline — query-first fee witness

Public report route retains immutable query-first commission in existing TradeWitness with delivery_covered=false. Validated query discovery invalidates certified quota even if fee projection fails; full selected fill projection is rechecked atomically before new fee witnesses are retained. No callback suppression before actual report coverage; held transition and subsequent private delivery retain the first amount. Account and generation checks; no new query-only claims on isolated Dispatch. Expanded six-market test plus failed DCE query invalidation assertion. No Rust execution in connector session; no new production scope. See design §19.


## Trader mainline — stateless commission decision

Unified original-fee precedence, exact nonnegative CNY conversion and explicit rate-evidence modes in execution/commission.rs; standard private and queried reports use report_fee, isolated Dispatch uses the same decision/amount validation and retains its fixture-specific rate/settlement evidence and unknown-fee behavior. Invalid supplied original fees no longer silently fall back in isolated Dispatch. Existing fee source labels and report log evidence preserved. No change to quota ownership, native send gate, production scope or Core. Two pure decision tests replace prior routing-only time/precision test. Rust compile/regression not run here; prior §18–19 changes still await owner tests.


## Trader mainline — shared local fee visibility

Existing TradeWitness carries native row, venue, optional commission and Query/Report/Local attribution instead of full FillReport. Isolated Dispatch retains first local fee before holding or typed delivery; queries reuse it and reject known unknown. Existing witness rechecked at query batch completion; isolated query-only discovery without Core original fee fails closed rather than competing with typed lifecycle. Public query-first unchanged. Local-held test extended with routed ingress and query projection. Shared existing 16384 capacity now includes new local witnesses. No new ledger or production scope. Rust not executed; cumulative sections 18–21 require owner regression.


## Trader mainline — quota initialization evidence

After §21, actual generation activation still has no certified quota. Added opt-in read-only SimNow double query round with local ingress markers, existing QUICK/RESTART comparison and aggregate-only extractor output. Local stable observations do not certify remote history, order or handoff. No production quota seed or change to trading. Offline Python self-tests and Rust probe build pending; cumulative §18–21 Rust regression pending. Existing historical captures lack ordinary-market scopes; any new order experiments need separate authorization. See design §22.


## Trader mainline — independent position-counter quota bounds

Pinned SDK 6.7.13 header exposes OpenVolume/CloseVolume/CombPosition/TasPosition; capture now records them and aggregate extractor checks conditional inventory identities, quota bounds and query trade totals. Missing fields, invalid fields and special positions are distinguished from known zero. Independent exhaustive mathematical enumeration: 165 quantity tuples, all reachable quota sets match bounds (75 exact, 90 ranges); no native validation. No production seed or trading scope changes. New Python self-tests and probe build still pending. See design §23.


## Trader mainline — joint quota constraints and interval allocation

Aggregate diagnostics now separate joint position-counter/replay inference from individually conditional results, require matching open/close totals and physically feasible chronological group prefixes, and flag conflicts. Fixed two missing fields in the synthetic handoff fixture (PositionDate, login received_ns). Test-only interval allocation reuses exact ExchangeRules endpoint calculations; unknown quota can still imply a unique allocation, and exhaustion may restore known zero. Independent 2875 small-state group enumeration passed (unit sequences only); Rust and Python test execution pending. Production seed remains absent. Next gate is actual read-only native evidence rather than further speculative model additions. See §24.


## Trader mainline — source-first correction

Owner distinguishes mathematically determinate commission from complete acquisition/lifecycle semantics. Rechecked current rate acquisition: explicit bootstrap rate_instruments only, empty disables; contract query is bound and single-row, effective_time_verified=false, same-generation observed snapshot. Missing configured rates are an adapter acquisition issue, not proof that CTP lacks rates. Pinned public SDK exposes six ordinary futures fee terms, position aggregates and detail, native trade facts; no explicit per-fill fee or remaining fee-quota field found in inspected interfaces. The quota model is a candidate explanation, not established native state. Prior conditional math retained only as research; acquisition/scope/effective-time and actual native rule investigation now precede local reconstruction or production integration. See design §25. Documentation-only correction; no new native tests, trading or code changes.


## Trader mainline — native rate acquisition audit

Pinned 6.7.13 headers and current adapter reviewed. Mirrored 6.7.11 release notes document contract response identity and product query with contract exceptions; 6.7.13 server behavior requires direct observation. Current adapter static bootstrap list, coupled margin/fee queries, exact-single-row All/Single binding, no same-day refresh identified as acquisition/lifecycle gaps. Native Group enum and InvestorGroupID exist; binding not relaxed. Added opt-in existing capture contract/product/repeat query and fee response identity relations. No trading, no production admission or quota changes; probe not compiled or run. See ExchangeRules design §26.


## Trader mainline — independent missing commission acquisition

Existing bootstrap full rate diagnostics preserved. Added independent exact contract lookup/commission observation in same Trader query owner with private callback consumption. Missing contract in isolated observed-rate opening now queries before send; original admission rechecked, old observations not replaced, shared immutable snapshot updated for dispatch and reports. Failure is explicit denial before native insert; existing generation retirement contract retained. New schema 2 only when extending with fee-only row, absent diagnostics null. Added append test and double SDK rates-on-demand round-trip fixture rejecting unrelated margin/broker-param requests. Run `python3 tests/regression/run-native-command-fixture.py --family ctp --on-demand-rates` and equivalent openctp. Rust and fixture not executed in connector environment. Product/group/empty-selector and refresh semantics still require native evidence, no production scope or quota change. See design §27.


## 2026-12-13 主线：手续费采集阻塞与不支持改单的命令闭合

101eaa2 双 SDK --on-demand-rates 各 r1-fill 与 commission-empty PASS（4/4）；de57b3d 原厂 6.7.13 采集器本地 build 和 Python --self-test PASS。原生采集 run-1797142893005123354-328187 和 connect-only run-1797143155073127601-328326 未收到 front_connected，用户本机 182.254.243.31:40001/40011/30001/30011 TCP 均 Connection refused，实际 local profile 为 40011/40001, production_mode=true。柜台费率实证 BLOCKED，非费率查询失败；具体服务拒绝原因未独立确认，不更改 SDK/前置。依据实施契约 §13.30 修正不支持改单的标准 OrderModifyDenied（单笔及批量）；新增 --modify-denied，未编译/运行。费用、数据、Core 和生产发送权限不变。


### 单笔及批量改单本地验证（2026-12-13）

Owner 报告 3aaf5dd 双 SDK `--modify-denied` 共四场景 PASS：CTP 6.7.13 / OpenCTP 6.7.11 各单笔、批量 1 passed / 0 failed。Core 收到对应 OrderModifyDenied，三笔原始挂单均保持 Accepted、价格 3100，原始 command causation 断言及零原生报撤单断言通过，Trader 正常 Release。Residual LimitOrder 为测试预期保留的挂单。接受 §13.30 的上述隔离场景；未执行全量回归、异常身份混合批次专项或真实柜台测试，不扩大改单或生产交易权限。


## 2026-12-13 主线：不支持撤单参数的本地拒绝

依据 §13.31 修复单笔/批量撤单在 unsupported params 时仅 Err 导致 PendingCancel 残留的路径。身份验证和参数支持分离，保留已确认身份的拒绝目标，批量仍在本地全拒绝，不改原生动作及未知结果。新增 --cancel-denied 与批量规划负例；待双 SDK 本机验证。无柜台访问、费用和权限变更。


### 撤单参数拒绝与命令专项本地回归（2026-12-13）

Owner 本机基线 1694512，CTP 6.7.13 / OpenCTP 6.7.11 各 cancel_collection_preserves_core_scope_and_member_identity 单测 1/1、--cancel-denied / --modify-denied / --multi-cancel 各 2/2，合计 14/14 PASS。单笔/批量非空参数撤单明确未发送，目标各恢复 Accepted，原命令因果及原生入口零调用断言通过。正常 batch-cancel 与 cancel-all 各两次 ReqOrderAction，目标 42/43 取消，非目标 44 保留；所有场景正常 Release。两次批量拒绝产生 Core Error batch canceling orders 日志，源于已发 CancelDenied 后返回 Err，不是状态恢复或测试失败；返回契约语义需进一步审查。Residual LimitOrder 是预期保留。未执行全量回归、真实柜台或 release 性能测试。接受 §13.31 此次隔离范围，不扩大生产权限。


## 2026-12-13 主线：批量拒绝返回及关闭队列

实现契约 §13.32：完全归属且已入队的全批本地拒绝返回 Ok，非完整结果仍 Err；未发事件逐个尝试并保留首错，关闭 channel 后接收至 None，覆盖已获得 permit 的尾部请求。新增两个无柜台单测，待本机双 SDK 及 --cancel-denied 回归。尚未闭合正在执行的异步预发送查询被 shutdown 中断的路径；未改变生产权限、手续费、Core 或 SDK。


### 批量拒绝返回及关闭队列本地验收（2026-12-13）

Owner 本机基线 cbccf3c，CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 65 passed / 0 failed / 3 ignored（需隔离 fixture 的入口），--cancel-denied 各单笔/批量 2/2 PASS，合计 134 项实际执行全部通过。新增 unsent_denial_attempts_all_members_after_delivery_error 与 closed_queue_drains_outstanding_permit_after_delivery_failure 双 SDK 通过；批量拒绝仍逐笔恢复 Accepted，原 Core Error batch canceling orders 日志不再出现，零 native 请求断言通过。接受 §13.32 已验证范围。尚未验收 shutdown 中断已取出异步预发送请求的路径；非全仓库、真实柜台或生产验收。


## 2026-12-13 主线：已出队预发送命令的取消安全性

依据 §13.33 拆分异步只读费率准备与同步发送；取消不再丢弃整个 serve，明确拒绝未发当前订单及批次后缀，准备后复核 admission，已开始原生 handoff 不撤销、不重试。新增 shutdown_drops_preparation_before_handoff / pre_send_completion_and_ready_shutdown_have_distinct_results。待本机验证；单测只验证选择及 future drop，未证明真实 LiveNode 停机期间 Core 已消费拒绝事件。


### Worker 预发送取消安全性本地回归（2026-12-13）

Owner 本机基线 99f058d，CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 67 passed / 0 failed / 3 ignored（隔离 fixture 入口），--lifecycle-only 5/5、--on-demand-rates 2/2、--multi-cancel 2/2，合计 152 次实际执行全部 PASS。新增 shutdown_drops_preparation_before_handoff 与 pre_send_completion_and_ready_shutdown_have_distinct_results 双 SDK 通过。同日/跨日会话、明确 Core reconciliation、partial/full gap、费率先于 insert、空费率两次拒绝、批量/按侧撤单维持既有断言。r1-fill 的 immediate insert -1 是原有 fixture 注入且最终 PASS。接受 §13.33 已覆盖回归；尚无真实 fee query 等待期间主动 shutdown 且 Core 消费 OrderDenied 的专项集成证据。非全仓库或生产验收，不扩大生产权限。


## 2026-12-13 主线：停机与混合撤单专项集成候选

依据 §13.34 增加 --command-races 三个 LiveNode 隔离场景（commission-shutdown、batch-cancel-rejected、batch-cancel-late），覆盖实际费率等待后停机的最终 Core cache、明确拒绝和未决后迟到回报与其他撤单成员的交错、重复回报与原始命令身份。尚未本机编译/执行；无生产源码、费率或权限改动。


### §13.34 首轮失败与上游停机契约（2026-12-13）

Owner 7ed8e92 CTP 6.7.13 已编译；commission-shutdown FAIL：已进入手续费查询等待、Trader 正常 Release、Strategy 收到 OrderDenied，Core 返回 Submission recovery incomplete at shutdown: unresolved client order IDs ["O-OPEN"]。原 run? 提前返回，最终 cache 未验证，后续两混合撤单场景和 OpenCTP 未执行。源码确认锁定 Core 在断开客户端前冻结 unresolved snapshot，晚到事件不能更改停机结论。§13.35 记录 clean shutdown BLOCKED，测试仅精确验证该错误与最终 Denied cache 的组合，不关闭保护、不绕过 Core。修改后待双 SDK --command-races；无生产代码或权限变化。


### §13.34–13.35 命令竞态本地专项验收（2026-12-13）

Owner 本机基线 fd1e20c，CTP 6.7.13 / OpenCTP 6.7.11 各 --command-races 3/3 PASS，合计 6/6。commission-shutdown：原生费率查询已进入且故意无终结响应，Trader Release，最终 Core Cache 一笔 Denied 且唯一未发拒绝、零 Submitted/venue/trade/position、零原生报撤单；精确复现 Core 在断开之前冻结未决清单的错误判定，clean shutdown 仍 BLOCKED，不能以测试 PASS 表示正常停机。batch-cancel-rejected：第一笔 error 32、重复拒绝在第二笔发送期间抵达，42 Accepted、43 Canceled、44 Accepted，拒绝 causation 与原 PendingCancel 一致、仅一拒绝、无 CancelDenied/重发。batch-cancel-late：第一笔 immediate -1 未决，第二笔发送期间收到重复的第一笔取消及第二笔取消回报，42/43 各唯一 Canceled，44 Accepted，原命令身份不变；两批次各两次 SDK action、零 insert，正常 Release。接受上述隔离场景，不泛化至任意回报交错、批量报单停机、全量回归或生产验收。生产权限、手续费事实及上游限制不变。


## 2026-12-13 主线复位 — §13.36

基线 f6034a0。命令生命周期已测范围收束，停止继续扩展同类 fixture。整体源码复审确认公开只读与隔离 Dispatch 的生产断点；M1 原生费率/计费事实获取优先，M2/M3 统一生产命令/报告/物理与六所约束，M4/M5 标准恢复、长期容量及综合验收。保留 Data/Calendar/Provider、Core 所有权及既有已验契约。真实 selector 证据仍缺失，§13.35 clean shutdown BLOCKED，历史费用/身份/双向 gross 限制不抹去。详见总规范 §13.36；此轮文档及静态审查，无运行证据、无需重新测试、不开放生产。


## 2026-12-13 M1 — 启动手续费预取与按需获取共用

候选代码按 §13.37 / ExchangeRules §30；去除启动无关 broker/margin 请求、保留独立诊断工具和 schema2 null 兼容键，完整空 fee 响应保持 reported account 且无费率。新增公共 factory commission-bootstrap-empty，--settlement-cents 公共/隔离费率路径明确零无关请求，--on-demand-rates 回归。待本机双 SDK，真实原生选择器/有效期与生产发送仍未闭合。无真实连接、Core、SDK pin 或权限变动。


### §13.37 M1 本机手续费获取回归验收（2026-12-13）

Owner 本机基线 441ab35，CTP 6.7.13 / OpenCTP 6.7.11 各 rates:: 11/11、--settlement-cents 10/10（两种隔离 round trip、公开 private fee、六所 mass/private fee、commission-bootstrap-empty）、--on-demand-rates 2/2，合计 46/46 PASS，零失败。两 SDK 启动预取空响应均正常初始化 reported account、schema 2 无合约记录、零报撤单；按需空响应在同一代次两次确定性 OrderDenied，正常释放。成功按需 query 先于 insert，既有 immediate -1 注入保持原断言。六所 public-mass 的费用与 Core position/commission 断言通过，所有相关费率模式均通过无 broker/margin 请求断言。接受 M1 获取机制收敛；不等于真实柜台选择器、有效期、混合计费依据或完整生产生命周期已证明。M1 剩余原生证据保持待取得，下一主线 M2 统一标准报告与命令路径，不追加等价 fee fixture。生产权限、Core、§13.35 上游正常停机限制不变。


## 2026-12-13 M2 — 共同首次对账采集候选

依据 §13.38，初次 public / isolated 共用 Worker Coverage（orders/trades/positions + 当代 rate facts）及标准投影，public 不依赖 native seed 或 physical，isolated 附加原门禁；repeat mass/独立报告维持现状。初次对账改用一个整体 timeout、实际采集开始时间，mock 对齐新请求/时间契约，原覆盖断言保留。待本机双 SDK regression；非完成 M2 或开放生产，M1 原生证据及 §13.35 仍待解决。


### §13.38 M2 第一批共同首次对账本机验收（2026-12-13）

Owner 本机基线 e448ec3，CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 67 passed / 0 failed / 3 ignored；--lifecycle-only 5/5（同日、跨日、活动路由失联后显式 Core 对账、partial/full gap），--settlement-cents 10/10（两种隔离 round trip、公开实时费用、六所 MassStatus、启动空费率），--persistence 三组双进程 public-replay / r3-covered / r4-rollover 全 PASS（各六次实际 Rust fixture 执行）。总计 176 次测试通过、零失败，6 个 ignored 入口不计入。接受共同首次采集与已覆盖报告/恢复回归，未见新增失败；原 immediate insert -1 为 fixture 注入，残余持仓为 seed 预期。非全仓库、真实柜台或生产验收；单次整体 timeout 边界未作极端延迟专项验证，§13.35 及 M1 原生经济事实限制保持。下一批继续 M2 NativeRouteSeed 与 ReportRoutes/Dispatch 职责收敛，不重复扩展等价 fixture，不扩大生产发送权限。


## 2026-12-13 M2 第二批 — 标准首次报告费率与历史归属统一

§13.39：共同初次 MassStatus 使用相同 scoped rate/original fee；移除 NativeRouteSeed 对已通过标准报告的外部经济历史的重复限制，全部 native trades 依订单归属种入 ReportRoutes 或保留于 Dispatch。已有本地 intent、身份、历史和物理保护保持；新增既有单元测试内混合历史断言，不添加新 fixture 体系。待双 SDK 本机，未解决完整未知费启动与本地恢复耦合，不扩大生产权限。


### §13.39 M2 第二批本机验收（2026-12-13）

Owner 本机基线 dd1e894，CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 67 passed / 0 failed / 3 ignored，--settlement-cents 10/10（两种隔离 round trip、公开实时费用、六所 MassStatus、启动空费率），--persistence 三组双进程 public-replay / r3-covered / r4-rollover 各六次实际 Rust fixture 执行全部通过。合计 166 次测试通过、零失败，6 个 ignored 入口不计入。扩展的 complete_native_batch_projects_original_core_history_without_economic_reconstruction 混合本地/外部历史断言通过两 SDK，原费和外部 report-owned witness 保持。混合历史本身为单元级验证，不是新增完整 LiveNode 场景；接受本批重构与既有 Core 路径回归，不宣称本地恢复耦合、运行时状态所有权、真实经济事实或生产发送已闭合。既有 fixture immediate -1 与无行情 mark-to-market 警告不构成本轮测试失败。下一批继续 M2 本地恢复命令关联，避免重复同类测试。


## 2026-12-13 M2 第三批 — 删除 NativeRouteSeed

§13.40 候选：所有首次恢复订单/成交走共同 ReportRoutes，Dispatch 不再重建历史关联；只保留工作单原意图安全检查、OrderRef 分配、unknown fee gate 和物理范围。恢复工作单标准撤单与原生物理重查；--working-recovery 聚合已有场景。待本机双 SDK；无真实连接、生产权限或 Core 修改，恢复后新增成交独立集成尚待证据。


### §13.40 M2 第三批本机验收（2026-12-13）

Owner 本机基线 756caff，CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 67 passed / 0 failed / 3 ignored；--working-recovery 5/5（r3-working、r3-close-working、r3-close-offset-conflict、r4-prior-active-conflict、r3-physical-refresh），--persistence 三组双进程 public-replay / r3-covered / r4-rollover 各六次实际 Rust fixture 全部通过。总计 156 次通过、零失败，6 个 ignored 入口不计入。两 SDK 恢复工作单各一次 native action；恢复平仓单经 native order/position 重查释放预留一次；初始物理冻结不一致保持报告有效，独立刷新后新平仓及覆盖历史成交回放正常，最终 Core 可平量及 flat inventory 断言通过。原开平属性与跨日活动单冲突继续阻断；Core 持久化恢复及跨日 CloseYesterday 通过。Redis overcommit/无认证本地 fixture 提示、预期 residual position、注入 immediate -1 不构成测试失败。接受删除 NativeRouteSeed 与恢复订单标准报告归属；未独立验证已恢复工作单在新会话继续产生新增成交的完整 LiveNode 场景，未证明长期容量、真实经济事实、全量生产或 §13.35 正常停机。下一批仅收敛运行时原生事实所有权及 fixture profile 与生产路径边界，不扩展同类恢复测试，生产发送不开放。


## 2026-12-13 M2 第四批 — 原生成交 witness 共用 / fixture 费用隔离

§13.41 候选：ReportRoutes 保留共同 first native trade/fee witness，Dispatch 仅持有已入队 typed fill ID/累计量及命令相关状态，去除重复 trade_owner 和完整已交付原生行。CommissionPolicy 默认 PriorTo，fixture oracle/稳定假定/分级舍入仅 test 编译；native_send_enabled 独立且公开构造固定 false。已有重复、held、terminal late fill、未知费与恢复保护保持，待双 SDK check/unit/native fixture 全量回归。本批架构候选不等于真实六所发送或经济事实验收，query-first 隔离保护仍在；无真实连接或生产权限变化。


### §13.41–13.42 M2 第四批本机验收与阶段收口（2026-12-13）

Owner 本机 `5e729d6`，CTP 6.7.13 / OpenCTP 6.7.11 各 cargo check 成功、execution:: 67 passed / 0 failed / 3 ignored、默认 native command fixture 62 次实际 Rust 测试 PASS、--persistence 6 次实际 Rust 测试 PASS（public-replay、r3-covered、r4-rollover 各双进程）。总计 270 次实际测试通过、零失败；两个 check 不计为测试，6 个 ignored 入口不计入，外层 PASS 不重复计数。双 SDK check 有同一 Money 未使用导入 warning，本提交移入测试模块，未重新运行本机编译。六所 public-mass、公开 private fee、空费率及按需查询、生命周期与各命令竞态、原费/重复及已覆盖 Core 恢复通过已测断言。SHFE public-rates 开/平为 3.1062/3.1372 CNY，原价往返 Core realized_pnl=-6.2434 CNY；仅为隔离输入与 Core 消费证据，不等同真实结算。注入协议冲突的 shutdown error、预期未决停机、residual position/order、无行情估值 warning 不误记为测试失败；§13.35 clean shutdown 仍 BLOCKED。

接受 M2 架构收敛及已覆盖离线回归：统一启动、历史 report owner、共同 native trade/first-fee witness、test-only fixture fee 与 native admission 分离。保留实际新命令 typed correlation，非 Core 第二账本。当前仅补警告和状态文档，不改变业务行为；集中双 SDK check/execution:: 复验后确认清理提交。下一主线 M3 六所实际约束，M1 原生事实证据、M4 恢复后新增工作单成交及历史表达边界、M5 长期容量/退休与全量生产验收仍未完成。公开生产发送关闭，不变更上游、SDK pin 或柜台权限。

### §13.42 M2 清理提交最终本机验收（2026-12-13）

Owner 本机基线 `5831656` 双 SDK cargo check 均成功、无 warning；execution:: 各 67 passed / 0 failed / 3 ignored，共 134/134 实际测试通过。此前 `5e729d6` 的双 SDK 270/270 行为回归证据仍有效，本次不重复执行 Native Fixture。接受 Money 导入隔离及 M2 工程阶段收口。生产交易及真实经济事实未验收的边界不变。

## 2026-12-13 M3 — 原生经济事实与物理约束补证

参见总规范 §13.43、ExchangeRules 设计 §31。当前代码已具备六所 canonical intent、dated/undated capacity、独立普通 Close 等值计费、显式档和条件 quota 候选；生产 quota 未初始化。历史原厂证据主要为 SHFE，缺六所实际计费/物理/Offset 数量作用域的判别样本。新增既有 extract-ctp-6713-evidence.py 的 --m3-only 聚合输出，先使用已有本机 captures；原生采集、发单权限、业务 Rust 不变。Python self-test（含合成 mixed freeze、dated、缺字段/冲突/延迟回调和四字段诊断）未在本轮执行，真实本机聚合结果待取得。M3 尚未通过，不可启动真实发送。没有新柜台连接或报撤单。

### §13.44 M3 原厂只读补证验收（2026-12-13）

Owner 本机 `797946b`：extract-ctp-6713-evidence.py --self-test、inventory-ctp-6713-evidence.py --self-test、verify-ctp-6713-commission.py --self-test PASS；六所 query-only 与 QUICK/RESTART 8/8 exit=0，MD/Trader 正常释放；11 hashes checked / 0 rejected。19/19 fee queries COMPLETE_ROWS，六所重复 exact 一致；精确合约/品种返回形态、六费率、四个量字段与 run ID 详见 ExchangeRules §32。收到的脱敏文件为 ctp-6713-m3-evidence.json、20261213-091630 终端输出及 20261213-091901 六所 rate-scope 输出；原始 events/SDK flow/账户配置不提交。原厂查询返回空 exchange/biztype，不构成错域；已核对现有 exact lookup、scope binding，不改 Rust。两轮 QUICK/RESTART 本地稳定但零成交；10 个新可比较 position/order 截面仅有重复 SHFE 零冻结匹配。接受此次只读采集及查询事实，不接受 M3 整体实证、生产准入或真实结算。下一步按判别样本选择模拟成交专项，不重复空查询，不自动确认结算。未执行新的柜台连接、报撤单或 Rust test。

### M3 纯今仓差档实验候选（2026-12-13）

见 ExchangeRules §33 与 ctp-capture README。仅四个明确差档合约、独立 SimNow-only 原生工具、单手开平、无结算确认、每腿稳定查询及非目标仓保护；失败即停止。新增 Rust scope/inventory 单测和 Python aggregate-only exporter self-test，批量脚本首失败即停止。尚未执行本机编译/SDK 测试/报撤单，未证真实收费、混仓、非零冻结、GFEX 或生产准入。Owner 使用 --execute 显式发起模拟实验前须独占账户；保留实际证据及未通过结果。

### M3 纯今仓实验首次本机结果与结算确认前置（2026-12-13）

Owner 本机 e7d199c：SimNow capture target_and_inventory_guards 1 passed / 0 failed、probe build、Python self-test PASS。首次 sc2701 run-1797153997239736648-352491 两前置连接及 Release 正常，SDK error 42 during position，summary FAIL、orders_submitted=1、insert_attempts=1、cancel_attempts=0、working_cuts=0，events SHA256=de549ceec876846c250cbeb630f1cfd90f02c53923f569d921188468c2757d3c。42 为原厂 SETTLEMENT_INFO_NOT_CONFIRMED（既有 SHFE 研究同错误），等待 position 阶段并不证明该查询自身失败。没有提供本次错误 callback 原始身份/成交事实，不能断言实际零成交。后续三所未执行。复用既有显式结算确认门禁，默认不变；批量脚本新增 --confirm-settlement 仅由 Owner 明确选择，执行前先一次独立 read-only preflight 验证四目标全空、账户无活动委托/冻结/特殊仓、同日完整本地查询，再允许四所单手实验；每次实际报单仍受原 scope/epoch gate 约束。确认授权/成功响应/报单顺序由脱敏 verifier 区分，不等于结算内容核对。此修改未在本机编译或实际连接；不开放生产权限。

### M3 INE 纯今仓原生验收与 DCE 查询竞态（2026-12-13）

Owner 8c5fd13 build/self-test PASS；preflight CLEAR，INE sc2701 2 inserts/0 errors、Open 569.7 x1 Commission +20 CNY、CloseToday 569.5 x1 +0 CNY，与原生 raw 完全一致，baseline_restored=true、settlement_verified=false。DCE m2701 1 insert/0 errors、execution activity during cut，未获可接受成交/库存观测，不断言零成交；后续未执行。证据 run ID/hash 及设计见 ExchangeRules §35。新增 post-command bounded requery（最多3个全新完整切面）、dirty cut 丢弃与独立 marker、非本次订单和历史成交不变检查、脱敏 cut diagnostics、--remaining / --preflight-only；不重发命令，不放宽原有 epoch gate，不使用失败旧截面进行自动清理。待本机验证。INE 已验日内样本不重复；M3 其他证据仍缺。

### M3 DCE 原生竞态确认及同日续测（2026-12-13）

Owner f5854c0 自测及编译通过，M3 2/2。原 DCE cut202 3→4，观察到1次迟到 TradeUpdate；新 preflight m2701=1、其他目标空、冻结/活动单/特殊仓0，3条查询成交，按保护停止。原持仓归属尚需核验。新增显式 hash-bound 研究续测（仅 m2701、旧 quiet cut 与同日新完整 query 交叉验证，旧 dirty cut 不使用），若成立只发一手普通 Close，并继续 CZCE/CFFEX；保留默认全空与失败停止，不能仅凭一手数量进行清理。详见 ExchangeRules §36。本次候选未本机编译或实际运行，M3/生产准入状态不变。

### M3 纯今仓差档三所完成（2026-12-13）

Owner aacd042 自测/编译通过。DCE 原生续测只发送一次 Close、基线恢复，Open 0.2 / Close 0.1；CZCE 2 / 6；CFFEX 28.23378 / 409.4573999999999，相较 Open raw、CloseToday raw 各差约1.005元。三市场 OffsetFlag=1。CFFEX 两个 dirty cut discard 并重取，未重复命令。详见 ExchangeRules §37 的 run IDs/hash。下一步 IF2701 独立报撤单费率和 GFEX ps2701/lc2701 当前差档及 native quantity 只读采集，新增 callback/脚本/verifier，尚待本机测试。不重复已完成开平，不增加常数，不修改生产 Adapter 或准入。

### M3 CFFEX 报撤单费率实证与 GFEX 候选（2026-12-13）

Owner 7fe44a4 build/self-test PASS、3只读 probe/tee=0。IF 原生 OrderCommRate 返回 All/product IF、三 hedge scope、0/0/1/1，支持1元额外项候选，不证明实际应用或最终结算；0.005仍未知。ps2701 三档按额0.0001/0.0001/0，乘数3、native limit min=1；lc2701 三档相同，无判别力。run ID/hash 见 ExchangeRules §38。新增 --gfex-only 复用现有一手实验，预检五目标空仓，原生定义/费率及所有身份/库存/epoch guard 不变。IF 旧 capture 只读输出 accepted-cut 账户/仓位费用字段，不新增 CFFEX 报单。待本机验证；不修改生产 Adapter。

### M3 六所日内样本阶段完成（2026-12-13）

Owner 69ba673 自测、M3 2/2、build PASS，GFEX ps2701 Open 9.9275、Close 0.005，相对 Open/CloseToday raw 各+0.005，2 inserts、3 accepted cut、基线恢复。IF 旧 accepted cuts 账户与仓位增量比较支持每腿额外账户1元候选（源 hash 不变）；初始仓位缺行不是累计费用0。见 ExchangeRules §39。下一步并行（串行登录）只读现有成交 QUICK/RESTART 对照及真实交易日混仓 seed/resume 候选，固定第一套 SimNow 前置、明确隔离模拟账户和留仓授权，禁止重复 seed/报单。新工具未本机验证，M3/生产准入不关闭。

### M3 RESTART 错误归属修订（2026-12-13）

Owner e941f9a 自测及编译通过。QUICK 两轮完成；RESTART error42 during MD login，真实 callback 类型待核实。新增严格只读 RESTART typed command rejection 观察、其余错误仍 fail-closed、脱敏分类和复用 QUICK/失败导出；详见 ExchangeRules §40。mixed seed Usage 后退出，未看到连接或订单证据；修正缺少本地 first profile 的诊断。待本机验证，不改变生产门禁。

### M3 非空回放对照验收（2026-12-13）

Owner f88c35e replay_rejection 1/1、build PASS。QUICK/RESTART 两个 capture PASS、各两轮本地稳定一致；QUICK 10 query/0 private，RESTART 10 query/10 private/10 match、零差异或重复、43 private sequence notifications；实际观察到 Trader insert_error request_id=200/error42 一次，不是本次命令，分类记录一次。DCE/CZCE/CFFEX 各1个日内已平仓 scope 条件额度一致，不等于混仓实证。六所零冻结共32次方向 scope 观察（重复样本）。见 ExchangeRules §41 完整 run/hash；不认定全日覆盖、后续交接或生产 seed。无需重跑此子阶段，第一套真实跨日混仓仍等待本地配置和交易时段。无生产修改。

### M3 非零冻结与结算可获得性准备（2026-12-13）

新增 --m3-freeze-test 和 run-m3-freeze.sh，六所逐合约只在明确授权隔离 SimNow 中执行，一手开/被动平/撤/最终平（若被动已实际成交且归属唯一则不重平），观察 LongFrozen/ShortFrozen/working leaves/释放；不因预期量不匹配而抹去证据，未取得 working/释放不算通过。新增 run-m3-settlement.sh 显式日只读查询及 availability 摘要，BODY_BYTES_MATCH 不等同实际费用结算，空正文仍缺证。混仓补充仓位费用差分。详见 ExchangeRules §42，候选未本机验证，生产准入及 M4/M5 不变。

### M3 六所单手冻结与撤单释放实证（2026-12-13）

Owner fc49ef1：Python 2/2、Rust 15/15、build PASS；六所 6/6 working/cancel/release，18 insert、6 cancel、12 fills、30 accepted/4 discarded cuts，无 errors，目标恢复。多仓 ShortFrozen 0→1→0；撤单原生 leaves 仍1、status5。CFFEX 无成交挂单/撤单 Account.Commission 各+1，独立费用与成交佣金不可混同。冻结手续费不等于最终费用。结算 20261211 terminal COMPLETE_EMPTY、0 bytes，不证明结算。详见 ExchangeRules §43 run/hash。补充 production projection 六所原生形状回归，算法不变，待本机双 SDK 测试。混仓跨日、结算有效期和其他数量/冻结范围仍待事实，不重复当前实验。

### M3 双 SDK 回归通过与跨日组合协议（2026-12-13）

Owner e250627 六市场库存投影 CTP/OpenCTP 各1/1 PASS；首次 OpenCTP 头文件混用修正环境后通过，不改 SDK 签名。新增独立两手 carry path 三阶段及同日 read-only QUICK/RESTART 对照，详见 ExchangeRules §44。每合约 D1两手隔夜，D2四腿建立路径判别，重新登录后两腿平仓。单手 mixed 入口保留。候选未本机测试；M3/M4/M5 生产准入不变。

### M3 跨日组合工具本机通过，第一套连接阻塞（2026-12-13）

Owner 69bb6e7 Python self-test PASS、SimNow lib 15/15 PASS、build PASS。第一套只读及 seed 均 connect timeout，seed 零报撤单、零私有回报、零查询截面、未结算确认，未建立隔夜仓。详见 ExchangeRules §45。失败不能作为跨日证据，不重复连接或以第二套替代；保留 M3 外部事实门禁。独立 M4 标准恢复审查可并行。

### M4 已恢复工作单后续成交验收候选（2026-12-13）

新增 `r3-recovered-close-fill` 纳入默认 native fixture 与 --working-recovery：从标准 LiveNode 恢复已知 opening + 原费2 CNY 及旧工作 close，确认冻结1；由本地 SDK fixture 主动送出 covered opening replay / 新 close fill×2 / filled order，零 ReqOrderInsert/ReqOrderAction；Core 两笔各一次、原费用不重算、close fee3 CNY（明确 test oracle）、同 PositionId 平仓及 -5 CNY realized、reported account total/free=999995 locked=0，物理重新投影有效且 flat 才停止。详见实施契约 §13.47 支持矩阵。当前候选尚未本机验证；不宣称 M4 全部可表达，不改变生产算法或门禁。

### M4 双 SDK 离线验收通过（2026-12-13）

Owner 7960d4a 集中回归：CTP 6.7.13 / OpenCTP 6.7.11 各 execution:: 67 PASS/0 FAIL/3 ignored，working-recovery 6/6、lifecycle-only 5/5、persistence 3/3（两进程/场景）PASS。新增 r3-recovered-close-fill 两套 SDK 均通过，历史/重复成交不重入，原始费用保持、同逻辑仓位 flat、reported funds 及有效物理库存归零、零新报撤单。接受 M4 §13.47 覆盖的离线范围，保留历史费用/身份/时间窗口/gross 限制；详见实施契约 §13.48。M3 真实跨日仍阻塞，M5 长会话退休和上游停机/全量验收为后续主线，生产门禁不变。此次仅文档记录，无需重跑。

### M5 性能优先与会话级资源边界（2026-12-13）

Owner 明确目标 CTP 柜台定时开放，性能优先于单连接长期运行。依实施契约 §13.49，先建立 Release 行情及 Execution 热点路径基线、同机 A/B 和峰值负载指标；资源验收聚焦单会话容量、峰值/增长及跨 session/generation 的正确释放，不为连续多日连接引入 TTL/LRU/复杂退休系统。交易日不等同 session，未决命令、迟到回报和 first fee 不凭时间清空。当前只调整计划，无性能实测、代码修改或生产门禁变更。

### M5-A Release 局部基准候选（2026-12-13）

新增 benchmark_m5_submit_and_inventory_publication、benchmark_m5_inventory_deltas、benchmark_m5_report_delivery 及独立双 SDK run-m5-baseline.py，保留 Data Release benchmark，详见实施契约 §13.50。默认五次重复，按 SDK header 隔离、可选 CPU pin、输出 28 个局部测量组合/次及 raw logs；不连接柜台、不调用原生报撤单、不改生产逻辑。尚未本机编译和测量，MEASURED_REVIEW_REQUIRED 也不等于验收 PASS。M5-B/C 等待基线，M3 与停机限制不变。

### M5 暂停优化，领域结构复审（2026-12-13）

Owner 2ceb10d run-m5-baseline.py 双 SDK 各5轮 Execution、CTP 5轮 Data 完成，上传 summary 为 MEASURED_REVIEW_REQUIRED。保留 2ceb10d 和 m5-baseline.0coheqnq 作重构前局部基线；未取得 Data 原始日志/环境完整分析或端到端预算。按 Owner 请求先审查领域模型、命名、职责及必要抽象。实施契约 §13.51 记录 Execution 核心实际调用链与候选收敛方向，保持标准 Core 消费契约、M3 阻塞及 M4 已验收基线。此次仅设计文档，无生产代码、SDK pin、测试结果或交易门禁变更；尚未实施候选。

### M5 前跨模块复审（2026-12-13）

Owner 同意彻底删除 Dispatch 抽象。实施契约 §13.52 记录 Data 中间行情重复身份验证及候选收敛、独立投影/订阅进度保留、Bar schedule 与 Calendar 边界、CTP API 原生资源/证据语义、test-only PrivateBatch、Close 公共模型和旧 Exchange→Venue 转换冲突。已验证生产算法不重写，公开 API/serde 迁移另审，M3/M4/生产发送门禁不变。仅文档，无生产改动或新测试。

### M5 结构复审第一切片（2026-12-13）

Owner e706512 双 SDK unit 各456 PASS/0 FAIL/12 ignored，Native SDK/LiveNode 离线回归通过。OpenCTP 初次构建的头文件/缓存混用在 unset CTP_API_INCLUDE_DIR + cargo clean -p ctp2rs 后消失。新候选 0a5acee/763189d/0f60a8d：费率快照唯一 Worker 所有权、移除无消费者 position detail 查询及失效 intent path、移除宽泛 dead_code allow、命令准备/恢复检查/确定未发送拒绝从 Dispatch 移至 commands.rs，测试随职责迁移。详见实施契约 §13.53。候选仅静态检查，尚未编译测试；CommissionPolicy fixture 路径与 Dispatch/ReportRoutes 状态收敛未完成，生产准入及 M3 外部证据门禁保持。

### M5 成交见证收敛第二切片（2026-12-13）

基线 6648a47。7ed0e52/58e6bf0/81343dc 与后续测试修改：唯一 TradeWitness 保存原生事实及首次费用；本地/报告 pending 队列只保留 VenueOrderId -> TradeId FIFO；Query/Startup/LocalObserved/LocalEnqueued/ReportEnqueued 及 pending 分开表达，删除 per-order 成交 ID 集合，保留已入队笔数限额。新增关闭发送通道及同 venue 两笔 FIFO 断言；原费与未知费不因关联/重放修改。详见 §13.54。未编译、未执行；此前 e706512 的 PASS 不覆盖本轮候选。未修改生产准入、费用计算规则或 Core；后续仍须消除 Dispatch 剩余订单/命令关联与库存发布，并解决 CommissionPolicy 测试路径。

补充 ReportObserved 与直接报告闭通道反例；不改变 Core apply 或重新连接契约，未执行。

### M5 物理可平状态及定义收敛第三切片（2026-12-13）

基线 bb2ff51；78cae80/24011ba/415e66a/cf6ffe4：Worker 独立拥有物理可平状态及发布水位，原投影/数量不变；删除 Dispatch.by_wire、统一定义/原生 venue 解析、补本地/报告归属冲突及 pending query 绑定门禁；benchmark 按职责迁移但保持原测量集合。新增库存覆盖、发布失败、同 venue 冲突反例；详见 §13.55。静态候选，未 Rust 编译/回归；e706512 PASS 不覆盖后续实现。无生产准入变化，M3、订单关联与命令相关性最终收敛、CommissionPolicy 和 Dispatch 删除仍未完成。

### 2026-12-13：M5 结构收敛候选

对应设计 §13.56。订单、请求、待关联成交与费率证据已完成源码层面的职责收敛，删除 Dispatch 与 fixture-only 手续费策略分叉。**待本机验收**：当前 commit 无 Rust 编译、双 SDK native fixture、完整离线回归或 Release A/B 结果；e706512 的历史通过证据不得继承。生产交易门禁及 M3 外部事实限制保持原状。建议在 clean checkout 上运行 `./test.sh --full`，随后 `./test.sh --full --release`（同一台机器、相同 SDK/CPU 与前基线）；保存实际 HEAD/status.tsv 和性能样本，失败不标记 PASS。

#### dd4a03b 本机首轮验收：编译阻断

用户本机日志确认 layout、no-sdk、A/B verifier 及 execution verifier 通过；双 SDK unit/build/native/persistence 均因同一源码编译问题阻断，后续 MD 回归被手动中止。修复两处 InvestorRow 测试构造缺失账户字段、未使用 venue 解构，删除无生产消费的命令回执附加描述字段（不影响请求 echo、ErrorID、回执来源、终结标记或原生身份验证），并修正 test.sh Git executable mode。仍需本机重新运行双 SDK 回归；无运行通过声明。

### 2026-12-13：4c3c7a4 结构收敛后的双 SDK 回归验收

Owner ./test.sh --full --release：Execution/Account 17/17 实际命令 EXIT_0（project.sF79oe/execution-account.oBxS9m），18 项旧恢复入口 DEFERRED；双 SDK 各459 unit passed/0 failed/13 ignored。native-commands、trader-rates、trader-rates-wrong-scope 三项修复通过。CTP MD 三项 fixture PASS；OpenCTP MD unit 编译时 Ctrl+C，全量离线及 Release 性能未完成。MD fixture 输出确认 HEAD 4c3c7a4。2026-12-14 静态复审、剩余验收与 Capitus 接入前置见 [系统集成与剩余验收复审](system-integration-review-20261214.md)。不改变生产准入，不将 DEFERRED 计入通过。

### 2026-12-14：恢复 M5 结构审查（静态候选）

见总规范 §13.57。b170606 删除无生产 seed 的 commission_quotas 与泛型费率残余，c6d0588 收敛 Data 所有权/投影模块及 canonical identity，8a58d36 明确 session evidence 和 commission observation 语义；本提交继续合并 Provider 重复 native symbol 转换。保留首费、原生 scope、所有实际覆盖、public JSON 和发送门禁；研究性 quota 算法仍在 tests，不把测试注入视作生产能力。在线环境无 rustc/cargo/rustfmt，未执行新版本测试。Owner 暂不可操作电脑，无需立即验证。恢复后统一 ./test.sh --full --release 及独立 run-m5-baseline.py，按实际 commit、双 ABI 与 2ceb10d 同机测量核对。全工程结构终审仍进行中。

### 2026-12-14：结构终审续（静态候选）

见总规范 §13.58。3908d43 拆分 native_facts/reports，7434423 收敛 ValidatedTrade 的关联验证，ae24f65 明确 Bar 聚合日计划和 dispatcher publication，5fd2a05 明确 Local/Report 是 ExecutionRoutes 交付路径而非 Core order ownership。公共 API 暂保留兼容、明确市场与 venue 边界；RawMarketData/CtpTick 29 个共享字段静态逐一核对及新增全字段测试。无 Rust 编译器或 SDK 验证，未将历史 PASS 计入这些 commit。Owner 当前无需操作本机，最终集中验证仍为 ./test.sh --full --release 与独立 run-m5-baseline.py；全工程终审尚未结束。

### 2026-12-14：CTP API 静态结构终审候选

见总规范 §13.59。4e4b85f 单一 typed private event 与作用域交付；be8e03c 先预留再复制 SDK response、明确统一 RequestID 与查询 pacing；521b94e 清除诊断常量运行字段、宽泛 dead_code suppression，补充 callback 容量与 request sequence 测试。保留原生资源 lease/Release、安全失效、OpenCTP 特定 quiet heuristic、MD native ACK、QueryGuard、OrderRef、CommandAttempt 等真实职责。无 Rust 工具链，本轮未执行测试或性能；后续统一 `./test.sh --full --release` 与独立 M5 runner。生产准入不变，尚未完成全工程终审。

### 2026-12-14：跨层结构静态收敛检查点

总规范 §13.60：549d3ce 合约规则移出 Provider；08d9af1 账户 projection 与手续费率所有权分离；全仓有限源码引用检查发现两处测试迁移遗漏并修正，README 与 Provider 当前状态同步。静态主线进入集中验证门禁。Capitus manifests 无当前 adapter 依赖，公开 legacy API 退役须另定兼容策略，不改 Capitus。用户暂不可操作本机；当前无 Rust/SDK 动态结果，既有 4c3c7a4 17/17 与部分 MD 不能覆盖当前候选。恢复后使用 docs/testing/README.md 统一离线入口和独立 M5 runner；不要把 DEFERRED 计入 PASS。M3 真实事实与上游 Core 限制继续独立。

### 2026-12-14：4c3c7a4 完整离线 Release 回归补证及 M5 证据入口修正

Owner 新上传的 `./test.sh --full --release` 完整终端日志（project.XVIsLU）补足此前 project.sF79oe 的中断证据。MD fixture 明确 head=4c3c7a46924b44ebf57b9dab942b9759f0bba1cb；顶层实际执行 12/12 EXIT_0，双 SDK 各 459 unit passed / 0 failed / 13 ignored；Execution/Account 17/17、MD Recovery、双 SDK Provider lifecycle/discovery、Data regression、soak、storage write/read、native delivery timing 均已执行成功。顶层仍有 9 DEFERRED / 2 BLOCKED，Data closeout 另有四项 deferred；不以 EXIT_0 推导生产验收。未取得完整原始 evidence 目录及环境哈希；本记录仅依据 owner 提供的终端输出。

Data A/B 六组配对，41ee4e2→4c3c7a4：raw 吞吐回归 +5.21%、p50 +6.32%、p95 +5.90%、p99 +4.58%，所有配对的各指标均退化；bars-5-periods 吞吐 +2.30%、quote-book-trade -0.09%、all-projections -1.90%（正值表示退化）。保留 MEASURED_REVIEW_REQUIRED，不宣称性能 PASS 或已定位根因。此证据属于 P0–P3 之前的 4c3c7a4，不能覆盖当前候选；无需重测旧版本以填充缺项。§13.65–13.69 已有 P0–P3 优化及第二轮静态审查，不继续无 profile 依据的大规模重构。

本轮发现 M5 runner 仅凭 Data cargo exit 0 即标 RAW_RELEASE_LOGS，未检查四种 profile 各四轮的完整输出。修复 [a44dd0c](https://github.com/ligl/nautilus_ctp/commit/a44dd0ca7e14fb7e1d875f69d06f391c5098c521)、[0c88ba0](https://github.com/ligl/nautilus_ctp/commit/0c88ba02e124d826aa4964162376a768c3c88926)：采集与比较共用 Data parser，拒绝空/缺失/重复、错误帧数/投影计数、错误延迟分位和无效吞吐；Execution 同时严格校验样本/规模/延迟整数及有限正吞吐。保持 28 个 Execution keys 与 16 个 Data keys 的 workload，未改变计时范围、阈值、生产行为或门禁。当前隔离环境对提取的 parser/self-test 执行 Python 验证：Execution 1 valid/9 rejected、Data 1 valid/6 rejected；实际 owner 日志 Data 16 条通过。未能克隆仓库或运行完整脚本、Rust、SDK、alloc 或性能测试，不能视为新 HEAD 回归通过。

Owner 暂无法操作本机；待恢复后统一使用最新 clean main 执行已有 full release、run-m5-baseline.py、run-hotpath-alloc.py 及 rate-admission 入口。当前不要求立刻重测，不开新柜台连接，不修改 Nautilus Core，不放宽生产发送限制。剩余无本机依赖的工作限于确定性源码/证据缺陷和标准消费者契约审查；真实混仓、历史费用、跨日与 M5 性能验收仍需独立证据。

### 2026-12-14：静态审查阶段收口，等待统一候选验证

实施契约 §13.70–13.73 已收口本轮计划范围：TradeId 表达边界（ee5583b）、Core-thread report finalizer 的 route fault（9228e38/1d09155）、Worker 直接查询证据及交付错误（8b8f853/21b1d8f）、绑定订单稳定原生事实（5bc1582/2cb6964）、TerminalReceipt 迟到撤单数量/status 一致性（517cd27）、Provider fixture 格式警告（70112e2）。§13.73（8e78680）逐项映射当前 top-level 9 Deferred/2 Blocked、双 ABI legacy reconciliation 与 Data deferred；未修改 gate。独立 GCC 4097 symbol 等价性检查通过，不代表完整 fixture；无 rustc/cargo，全部新 Rust 测试、SDK 和性能结果仍 pending。旧 4c3c7a4 回归只属于其自身。停止无新证据的推测性重构。

Owner 恢复本机后，按 §13.73 在 clean main 上依次执行 `./test.sh --full --release`、`python3 tests/regression/run-m5-baseline.py --family both`、`python3 tests/regression/run-hotpath-alloc.py --family both`；full 已包括 rate-admission/working-recovery 等 native fixture 场景，不必重复执行。先修复实际失败再采集性能，保存完整 evidence 而非仅退出码；M5/alloc 独立。保留实际 M3 native facts、TradeId 容量、历史费用、gross position Core blocker 和生产发送限制。当前不要求 Owner 操作电脑，状态 STATIC_REVIEW_COMPLETE_FOR_CURRENT_SCOPE / CANDIDATE_BUILD_AND_REGRESSION_PENDING / M5_MEASUREMENT_PENDING / PRODUCTION_EXECUTION_BLOCKED。

### 2026-12-14：Owner 96ca199 full Release 回归及 Data A/B 前置契约修复

Owner 上传 project.BSboyM 日志：顶层 11 EXIT_0、data-closeout EXIT_1、9 Deferred、2 Blocked；execution-account.nYgGiW 17 EXIT_0/18 legacy deferred，MD recovery 11 EXIT_0，CTP/OpenCTP 各 475 PASS/0 FAIL/13 ignored（各重复运行，不累加独立用例）；no-SDK 库 22 PASS。新 TradeId、route fault、local native terms、direct query guard、terminal replay 回归均通过；双 ABI native commands/persistence/provider discovery 通过，旧 snprintf warning 未再出现。insert-conflicting-reply 的 shutdown ERROR 是已有预期 fixture 拒绝。Data regression、calendar benchmark、soak 864240 frames（pending=2/capacity=240，RSS 11836→12972 KiB，day1–20稳定）、subscription soak、native delivery timing 都 EXIT_0。96ca199 的 Data 单次四轮中位数 raw 842120.5 fps/p50 1105ns、quote-book-trade 232734/4158、bars 598936/1592、all 176278.5/5542.5；不是配对 A/B 结论。

唯一失败 data-projection-ab.1u29ydwr 在 41ee4e2→96ca199 的 manifest/lock preflight，尚未编译配对二进制或测量。直接读取两版本 Cargo.toml/Cargo.lock：lock blob 相同（0281fda0acbf2abde063f9d415d1bec02edd96ef），manifest 只增加 opt-in 空 hotpath-alloc feature。benchmark body 也因 InstrumentData rename、bars member relocation 及 cfg allocation instrumentation 改变文本，但普通默认 CTP workload/timing/sink/assertions 不变。17e2c33 修复：仅允许精确已知空 feature declaration 差异及两份审查过的 benchmark body SHA256 组合；raw manifest/lock hashes 继续保留，拒绝其余差异，验证 compiler artifact features 为 ctp/default，记录 preflight contract。05001d1 新增正反例，未在当前环境执行整套 Python verifier 或实际 A/B。生产源码、依赖 pin、性能阈值、门禁不变。

无需重复执行本次已经通过的 full 功能回归。更新 main 后运行 python3 tests/regression/test-data-projection-ab.py，然后 python3 tests/regression/data-projection-ab.py --baseline 41ee4e2 --candidate 96ca199，保留 report.json/environment.json。以已验收功能的确切候选 commit 为配对对象。继续独立 M5 baseline 与 allocation runner；未取得实际新 A/B 不关闭性能问题。真实 M3、历史费用、gross identity、生产准入仍保持限制。

### 2026-12-14：Owner 0e1eb3d M5/Allocation 测量完成，待完整证据比较

Owner 日志 m5-baseline.bxj10qj9：HEAD 0e1eb3d24bb264feef2c372e7bf14365d51081a5，CTP/OpenCTP 各 28 路径/规模组合 ×5 repeats，56 个完整汇总；CTP Data 5 轮 RAW_RELEASE_LOGS。status MEASURED_REVIEW_REQUIRED、end_to_end UNMEASURED、production_admission NONE。对照 Owner 此前上传的 2ceb10dd7763eb0d80bcc69838a3342636bd9412 / m5-baseline.0coheqnq 汇总（相同 56 keys）：P50 40下降/6不变/10上升，P99 39下降/17上升，吞吐43上升/13下降。仅为独立运行汇总比较，尚无 environment.json、完整原始重复样本与 SHA256SUMS 的正式 compare-m5-baselines.py 结果；不能将它当配对 A/B 或端到端性能验收。

最大规模 P50（ns，旧→新）：CTP inventory_delta_publish 2500→877 (-64.9%)，report_fill 4810→2137 (-55.6%)，report_terminal 2364→1779 (-24.7%)，report_order 2243→1706 (-23.9%)，report_duplicate_fill 1020→838 (-17.8%)，submit_prepare_open 626→625（scale 1）；OpenCTP 对应 2467→876、4757→2029、2345→1720、2218→1632、1030→821、648→637。库存 delta publish 最大规模吞吐约 2.81/2.82 倍，report_fill 约 2.15/2.18 倍（CTP/OpenCTP）。库存基础 open/close/reserve/release 132–139ns P50、128 相对 1 scale 无显著增长；不是复杂度证明。report_order scale256 P99 CTP 10423→13271ns，report_terminal scale4096 CTP 2785→3770ns，OpenCTP report_terminal scale256 7155→9377ns，仍需结合逐轮样本判断尾延迟；新 report_fill scale4096 max 汇总 CTP 527116ns、OpenCTP 479397ns，不能忽略，亦不能据此确定分配/调度根因。回读两版 report_delivery benchmark：相同规模、订单/成交/terminal/duplicate 序列和 sink/fee/identity 断言，普通 timing 路径与 allocation instrumentation 区分；不以单个 benchmark 代表整个 Execution chain。

hotpath-alloc.1c0sk3f8：两 ABI calibration 与各3 repeats ×3 groups 均运行至 runner 的 Allocation evidence 终结输出。按当前 runner，该输出在完整重复记录、zero-path contract、源完整性与 report.json/SHA256SUMS 写出之后；仅收到终结日志，未收到 report.json/samples.json 或逐路径分配次数与 bytes/op，不能声称全 hot path 零分配。无需重新运行两套测量。下一步读取已有 allocation report.json、用 compare-m5-baselines.py 对比上述两个已有目录，补回 Data 配对 A/B report.json（此次日志未包含该结果）；有真实瓶颈证据再决定是否优化。不改变生产代码或准入，不解除 M3、history/gross blockers，不将 M5 状态改为 PASS。

### 2026-12-14：Allocation 证据审查与 M5 CPU 比较边界、执行身份分配候选

Owner 提供 0e1eb3d 的 hotpath-alloc.1c0sk3f8/report.json 与 compare-m5-baselines.py 报错。解析完整 92 组（每 ABI 46：28 Execution、2 zero-path、16 Data round），双 ABI 数值相同，failed_calls 全为 0。分配统计是当前线程 Rust allocator 请求及操作平均，不是 RSS、SDK 内存、Core apply 或延迟。md_raw_snapshot、inventory_no_change、submit_prepare_open、inventory_close/release 全零；inventory_open 每 20000 samples 一次 84 bytes；reserve scale32/128 每 20000 samples 4/6 次。inventory_delta_publish 各规模 9 alloc/634 bytes、3 realloc/142 new bytes。Data 每帧普通 alloc calls/bytes/realloc calls：raw 13/1094/0.10417，bars 2.00139/16.9333/0.10417，quote-book-trade 15/1704/1.10417，all 27.00139/2790.9333/1.10417；Data scale 0–3 是 round 而非合约数量。Report duplicate fill 2 alloc/22 bytes +4 realloc/132 new bytes，每规模一致；order ~3 alloc/446 bytes、fill ~3/810、terminal ~3/646–706，各 4 realloc/132 new bytes。避免将 realloc bytes 当作净增长或将平均值当作单次最大。

正式 M5 对比加载完整证据后拒绝 cpu 字段不同，Owner 未上传两份 environment.json，不能确认具体差异。1f94e8b 仅将 lscpu 的 CPU MHz / CPU(s) scaling MHz 两个瞬时观测字段从稳定身份比较分离，保留两侧数值和是否相同于输出；其余 CPU 行、频率上下限、affinity、pin、依赖/工具链/SDK/样本校验保持严格，其他 CPU 差异输出 unified diff 并继续拒绝。瞬时读数不同可能影响测量，不证明实际运行频率相等。a166dad 新增正反例，容器复现提取 helper+测试 3/3 PASS（非完整本机 evidence 比较）。不改历史 evidence SHA256，不需要重跑旧 benchmark。

7f4fcb6 执行身份分配候选：native_facts.rs 的 TradeIdentity::new 仍为 VenueOrderId/TradeId 各 format! 临时 String；与 duplicate fill 两次 alloc/四次 realloc 的固定模式一致，但尚无逐调用栈证据或复测。锁定 Core InstrumentId Display 为 symbol.venue，TradeId StackStr 36 bytes，VenueOrderId Ustr ASCII interned。改用 36/128 bytes stack buffer、复用同一 order encoder，保留 canonical 文本、36 bytes 上限与 encoded_bytes 诊断、超长 order fallback（不引入新 native limit），原生日期、ID、经济事实及持久化不变。六市场测试增加 128 bytes boundary/fallback。无 Rust 工具链，新增候选尚未编译，实际 alloc 节省未知；旧 0e1eb3d 测量不继承至新候选。Data Raw 公开 CtpTick 六 String 字段从 inline RawMarketData 转换、Arc CustomData 与 DataType 拥有型元数据是已确认开销位置；现阶段不改变公开类型、序列化或 Core。Quote/book/trade、inventory publication 进一步优化须先定位具体分配，不能由 profile 差值直接归因。

本机可先 git pull，python3 tests/regression/test-compare-m5-baselines.py，使用原两个目录重跑 compare-m5-baselines.py（若仍拒绝上传实际 diff）；原 Data A/B 尚缺结果。身份候选独立双 ABI execution:: 回归后，再针对 allocation 复测，保留既有证据目录用于比较。生产门禁、M3、historical original fee、gross blocker 不变。

### 2026-12-14：Owner db6d2c1 Execution Identity 候选功能验证

Owner 本机日志：fast-forward 0e1eb3d→db6d2c1；test-compare-m5-baselines.py 3/3 PASS；原 2ceb10d 与 0e1eb3d evidence 的 compare-m5-baselines.py 重跑无 traceback，stdout 重定向 /tmp/m5-comparison.json，尚未收到 JSON 本身、CPU observations 或实际退出码，不提前判定正式比较结论。CTP/OpenCTP 各 execution:: 76 PASS/0 FAIL/7 ignored/405 filtered out，新增 canonical_trade_id_preserves_identity_and_core_capacity_across_markets 双 ABI PASS（含 36 bytes TradeId、128 bytes VenueOrderId buffer boundary/fallback）；7f4fcb6 候选已实际编译及通过相关单元回归，未运行该 HEAD 的完整 native fixture。旧 0e1eb3d Allocation 结果不继承至候选；下一步采集双 ABI Allocation 与普通 Release M5，保留原证据、实际 HEAD 及 CPU 环境，补交已生成 M5 comparison JSON 和仍缺的 Data paired A/B。暂不继续修改生产代码，等待候选实际分配次数及延迟对比；不改变生产准入及真实原生证据门禁。

### 2026-12-14：Owner db6d2c1 System M5 复测与 mimalloc 迁移候选

Owner 日志 hotpath-alloc.apr_4ngl、m5-baseline.f16ojvxr，HEAD db6d2c1339c84fbb56d2ffbb5f13456de7a77626，双 ABI allocation runner 完成，M5 56 keys ×5 repetitions 全部汇总；未提供新 allocation report.json，不能确认 duplicate fill 已零分配。相对 0e1eb3d 4096 scale P50 ns CTP duplicate 838→595、fill 2137→1770、order 1706→1401、terminal 1779→1449；OpenCTP 821→580、2029→1788、1632→1453、1720→1430。CTP P99 对应 986→695、5365→2370、5703→4476、3770→2015；OpenCTP 919→682、4544→2571、6132→4662、3801→2065。独立运行汇总比较，不证明所有尾延迟改善；保留旧 System evidence，不修改历史数据。

Owner 决定 allocator 与 Nautilus 一致。核对锁定 663695d docs/concepts/rust.md、CLI、pyo3、backtest examples 和 logging headers：mimalloc 由最终 executable 决定，register_allocator_mimalloc 只记录元数据。新增开发依赖精确 0.1.52，lock 中 libmimalloc-sys 0.1.49/对应 checksum 来源于同一 upstream Cargo.lock；仅新增两个 package 与 root dependency 项，既有 cc/SDK/Core pin 不更新。普通 lib-test 使用 MiMalloc，hotpath-alloc 包裹 MiMalloc，两 examples 自己声明 allocator 且在 SDK main 注册日志；生产 adapter rlib 无 global allocator。M5/alloc 记录 allocator/version/environment，compare 保持旧 evidence 可读且拒绝混合 allocator。Data A/B 继续严格 lock/manifest/benchmark/artifact/allocator，首次迁移无可比新基线，full release 明确 DEFERRED_ALLOCATOR_BASELINE，后续由 CTP_DATA_AB_BASELINE 指定兼容基线；旧 41ee4e2→db6d2c1 System 仍可独立补测。没有对 Capitus 或生产二进制擅自修改。容器无 Rust/Cargo，新增 lock 按上游记录构造，尚未 Cargo 验证或编译；需本机 cargo fetch --locked、双 SDK 测试和新 M5/alloc。此次只迁移测试 allocator，不把旧性能结果继承为新 allocator PASS，不改变生产准入。

### 2026-12-14：Owner 3a317cb mimalloc 全量离线回归

Owner project.kS4ven 日志确认 libmimalloc-sys 0.1.49 / mimalloc 0.1.52 已实际编译；顶层 12 EXIT_0、9 Deferred、2 Blocked；execution-account.rnuf3p 17 EXIT_0/18 legacy deferred，md-recovery.QtnAmi 11 EXIT_0，双 ABI 各 475 PASS/0 FAIL/13 ignored（重复运行不累加独立用例），no-SDK lib 22 PASS，A/B verifier 7 PASS。两 ABI native commands、Core persistence、provider lifecycle/discovery、Data regression/storage、两种 soak 与 native-delivery-timing 全部成功。insert-conflicting-reply 双 ABI 的 shutdown ERROR 属于预期异常 fixture，紧随 PASS。Data paired A/B 按计划 DEFERRED_ALLOCATOR_BASELINE；不是已测量或性能通过。

本次 16 条 Data Release benchmark 四轮中位数（fps/P50/P99 ns）：raw 809346.5/1102.5/1244，quote-book-trade 223190.5/4270.5/9567，bars-5-periods 581147.5/1633.5/1976，all-projections 173277.5/5519/13485。独立单次全量回归样本，不证明 mimalloc 相对 System 加速或退化。Data soak 12 contracts ×20 days/864240 frames，pending=2/capacity=240；RSS initial 30448 KiB、day1 30836 KiB、day20 30464 KiB（第二内存观测值 30708 KiB）；较此前 System 11836→12972 KiB 的 RSS 更高，当前负载未见持续增长，不能据此证明泄漏或准确归因 allocator。subscription soak 240 cycles/960 frames/14 interruptions/max pending1。保留此前 System 证据。

mimalloc 迁移的功能编译和离线回归通过，尚未实际执行新 allocator 的独立 M5/CountingAllocator calibration & allocation profiling，也未收到 db6d2c1 System allocation report 或旧正式 M5 comparison JSON。下一步在已测功能版本（或仅文档更新的 HEAD）执行 test-compare-m5-baselines.py、run-m5-baseline.py --family both 与 run-hotpath-alloc.py --family both，建立 mimalloc 性能基线并保留 report/environment/samples/hash。历史 System Data A/B 如需补测，明确使用 41ee4e2→db6d2c1，不能作为新 allocator 验收；不重复全量功能回归。真实柜台经济事实、gross/history/reconciliation 与生产门禁仍不解除。本轮仅记录证据，不修改生产代码。

### 2026-12-14：Owner 首轮 mimalloc M5 基线与 allocation 采集

Owner 日志 HEAD 3a317cb03d2fd561ce7be4498e06f8bdd8451372；m5-baseline.yfnmac41，56 keys（每 ABI 28）×5 repeats 完整汇总，allocator=mimalloc 0.1.52/libmimalloc-sys 0.1.49，allocator environment={}，Data RAW_RELEASE_LOGS，end_to_end UNMEASURED，production_admission NONE。保留此版本为后续同 allocator 性能比较基线；仍需完整 evidence 及比较审查，不改状态为 PASS。

对照历史 System db6d2c1 / m5-baseline.f16ojvxr 的相同 56 keys 汇总，P50 34下降/6不变/16上升，P99 20下降/36上升，吞吐27上升/29下降。CTP 最大规模 P50 ns System→mimalloc：inventory_delta_publish 858→807、duplicate_fill 595→577、fill 1770→1767、order 1401→1452、terminal 1449→1420，submit_prepare_open scale1 629→626；P99 分别 919→1369、695→751、2370→2470、4476→1913、2015→2166、649→666。OpenCTP 最大规模 fill P99 2571→3948、terminal 2065→3246，max 汇总 1233285/1254990ns。此为不同 allocator 独立运行的描述性比较，不是隔离 A/B，不证明根因；继续沿用 mimalloc 与上游一致，不切换其他 allocator。后续只在同 allocator/版本、锁文件及可比环境内进行代码回归比较。

hotpath-alloc.vf3m6eye 双 ABI calibration 及各3 repeats ×3 groups 均执行至 Allocation evidence 终结输出。仍未收到实际 report.json（92 组分配计数），不推断 duplicate fill 零分配或其他具体收益。无需重跑性能测量；直接读取该目录 report.json，优先核验 zero-path contracts、身份优化后 duplicate fill 和其他 Report 路径的 alloc/realloc 及 publication/data 固定分配。新 Data 配对 A/B 的候选基线为 3a317cb，后续在真实代码候选且兼容时以 CTP_DATA_AB_BASELINE=3a317cb03d2fd561ce7be4498e06f8bdd8451372 执行，文档变更不需要重跑。旧 System paired A/B、旧正式 M5 comparison JSON 与 db6d2c1 System allocation report 尚未提交，保留旧证据，不混入新 allocator 验收。真实柜台经济事实及生产门禁不变。本轮仅更新证据记录。

### 2026-12-14：集中 Hot Path 收敛（Data / Inventory Publication / Execution Report）

Owner 3a317cb / hotpath-alloc.oakaoed3/report.json 已解析完整 92 rows（每 ABI 46 keys×3 repeats），CTP/OpenCTP 每项 median_per_op 完全相同，全部 failed_calls=0。report_duplicate_fill 三规模的 alloc/zeroed/realloc/dealloc 均为零（每次重复的平均最大也为零），此前 0e1eb3d 为 2 alloc/4 realloc；report_order 4096 为 1.000244 alloc/424.0518 bytes/0 realloc，report_fill 1.002930/787.9131/0，report_terminal 1.002930/624.0176/0。其余 Data 与 inventory_delta_publish 仍与此前相同。保留 3a317cb mimalloc 基线。第二次 M5 同 HEAD s15uqg3v 与 yfnmac41 的 CTP 4096 P50 ns duplicate 577→580/fill 1767→1793/order 1452→1429/terminal 1420→1400，P99 751→1031/2470→3389/1913→2570/2166→2826；OpenCTP fill max 汇总 1233285→161986ns，无代码变化，不能由尾部汇总推断 allocator 或特定函数根因。

98e8c13 生产候选：sdk_decimal 保持原 f64 Display 字节序列与 Decimal::FromStr/range/scale 语义，常见值 64 bytes stack formatter，异常长有限数值 fallback 原 to_string；非有限/DBL_MAX 保持 None。Book Deltas 按 CTP 5×2 levels 将最多 20 个删除/新增/更新动作暂存栈内，Core Vec 精确请求容量，保持 Clear、双边 Delete-before-Add/Update、F_LAST 与恢复行为。Raw CtpTick/CloseAvailability public String、Vec 及 Core boxed depth/deltas、DataType owned Strings/Params/Arc 不擅自更改；这些是剩余拥有型分配下限的一部分。

PhysicalAvailability 只缓存当前 account/contract 的不可变 DataType（install 清空/rebase retain covered，lost scope 仍发原 topic 的 None，一次性构造不纳入缓存）；事件仍有独立 DataType clone、Arc payload、day String、exact-direction Vec，发布顺序和完成 watermark 不变。Execution Report 复用前置已验证 order_id，保留标准 Box<Report>；将 native_orders（public 4096/isolated 4096+现有 local 4096）与 trades（16384）try_reserve 前移到 generation activate，既有域预算不增，接受 cold allocation/RSS 代价。保留真实 native/fee/selector/coverage witnesses 和 Core handoff；不推断 preallocation 必然消除全部尾延迟，SDK/queue/OS 调度/首次 Ustr intern 等未隔离。新增 duplicate fill、submit_prepare_open、inventory_close/release zero contracts；原独立 zero benchmark filters 保持不变。

新增 Decimal 8192 位模式+极值的 mantissa/scale/sign 等价回归及普通值零分配测试、全五档更换 20 deltas/顺序/flags/单 Vec 分配测试、inventory lost scope/meta 一致性、双 route 容量回归。回读三个原测量函数逐字一致，Cargo manifest/lock 与 mimalloc 不变。当前容器无 rustc/cargo，新 Rust 候选未编译或性能测量，不将预期收益记作 PASS。Owner 集中验收：git pull，python3 tests/regression/run-hotpath-alloc.py --self-test；双 SDK Release hotpath-alloc 下运行 common::decimal_tests::ordinary_sdk_decimal_is_allocation_free 与 data::tests::book_full_replacement_preserves_all_deletes_before_adds；CTP_DATA_AB_BASELINE=3a317cb03d2fd561ce7be4498e06f8bdd8451372 ./test.sh --full --release，之后各一次 M5 和 Allocation，使用旧 m5-baseline.yfnmac41 进行正式同 allocator 比较。Data paired A/B 保持真实候选与旧 mimalloc 基线。生产门禁及真实柜台缺口不变。

### 2026-12-14：Owner 集中 Hot Path 回归及性能复测

HEAD eb42ca2130eae5a10ac991d3be8193b978816a2c。project.NMVUp8 顶层已执行 12/12 EXIT_0，9 deferred/2 blocked 不计通过。双 SDK unit 各 479 passed/0 failed/13 ignored；新增 Decimal 等价、全盘口替换、lost-scope metadata、route reserve 均通过。Allocation workload self-test 46 keys/1 valid/10 rejected。Data closeout 四项 EXIT_0，native delivery timing 为 fixture 而非真实 front。Data soak 12 contracts×20 days=864240 frames，pending max2/cap240，RSS initial20492 KiB/day1 20996/day20 20616，20日处理约7.003s，无持续增长证据。

data-projection-ab.lkl4d808：3a317cb→eb42ca2 六对均完成。paired regression（负为改善）按 raw/bars-5-periods/quote-book-trade/all-projections：FPS -9.62/-3.41/-4.27/-5.17%，P50 -7.01/-3.59/-4.15/-5.30%，P95 -7.63/-6.23/-2.78/-3.69%，P99 -8.11/-8.50/-15.78/+2.37%。全部 profile 每对 FPS 与 P50 均改善；P99 每个 profile 范围均跨零，尤其 all P99 不能判定改善；报告的 paired median 与两个汇总值的比值不是同一统计量。Data 本地性能收益认可，历史不同 allocator 的 raw regression 不与本 A/B 混同。

m5-baseline.ketqxkz4，56 keys×5 repeats，mimalloc 0.1.52/libmimalloc-sys 0.1.49。相较 yfnmac41：P50 35降/5平/16升，P99 44降/12升，throughput43升/13降；相较同旧 HEAD s15uqg3v：P50 34降/8平/14升，P99 54降/2升，throughput52升/4降。CTP scale128 inventory publish P50 807/781→479ns、P99 1369/1252→548ns；OpenCTP 783/797→477、861/1762→546。CTP scale4096 order/fill/terminal P50 1452/1767/1420→1203/1805/1161ns，P99 1913/2470/2166→1529/2238/1512；OpenCTP P50 1462/1821/1446→1186/1818/1164，P99 3067/3948/3246→1499/2134/1450。OpenCTP fill/terminal max 汇总 1233285/1254990→16295/11627ns；与重复旧测量 161986/207871 比仍降低。不可把 max 汇总当全部单次样本最大或将变化归因于单一函数。OpenCTP scale256 fill/order P99 10464/10390ns 仍明显波动（范围2172..13843/3413..12819），小规模非单调，未隔离 OS/first-use/interner 等原因。独立运行描述性比较，尚未收到 formal compare-m5-baselines JSON。

hotpath-alloc.f7ojofws 两 ABI calibration 与3 repeats×3 groups 均正常结束。runner 在生成报告前逐轮检查46 keys和新增 zero contracts，故这些路径的零 allocation/reallocation 合约通过；实际92行 report.json 未提供，不能给出优化后非零路径计数。普通值 sdk_decimal 单元级零分配及完整五档更新 instrumentation 断言属于非 ignored feature 测试，现有 runner 的 ignored filters 不覆盖它们，尚无实际执行证据。无需重跑全量或 M5/Allocation，直接读取新 report.json，必要时单独运行两个 feature test 并正式比较已有 evidence。保留当前实现，本地 M5/Allocation 不是端到端/真实柜台准入；production_admission NONE。仅更新文档。

### 2026-12-14：Owner 集中 Hot Path Allocation 证据审查完成

Owner 提交 hotpath-alloc.f7ojofws/report.json（HEAD eb42ca2130eae5a10ac991d3be8193b978816a2c，mimalloc 0.1.52/libmimalloc-sys 0.1.49，allocator environment={}）。完整 92 rows（每 ABI 46 keys，3 repeats）；两 ABI 对应所有统计完全一致，各 row 的 median_per_op 与 max_per_op_average 亦相同。全部 rows failed/zeroed/realloc calls=0。max_per_op_average 是重复轮平均值的最大值，不是单次操作的最大值。

与 3a317cb hotpath-alloc.oakaoed3 同一 workload 对比，alloc calls / alloc bytes / realloc calls per op，Data 四 round 均一致：raw 13/1094/0.104167→12/1086/0；bars-5-periods 2.001389/16.933333/0.104167→0.001389/0.933333/0（每 3600 frames 仅5 allocations/3360 bytes，与五 BarSeries 初始窗口容器开销相符，具体位置未逐次追踪）；quote-book-trade 15/1704/1.104167→3/1704/0；all 27.001389/2790.933333/1.104167→15.001389/2790.933333/0。后两项 alloc_bytes 未下降，但 realloc_new_bytes 769.666667/op 已消除；不得将 alloc_bytes 误解成总申请量。标准 book projection 剩余三次分配与 Core boxed depth/deltas 及拥有型 delta Vec 一致；Raw 的十二次固定分配与拥有型公开 CtpTick/CustomData/DataType 成本相关，未做逐个分配位置归因。无需更改公共契约。

inventory_delta_publish 三规模均 9 alloc/634 B/3 realloc(142 B new)→6 alloc/450 B/0 realloc，结合 128 合约 P50 807→479 ns（CTP）、783→477 ns（OpenCTP）。inventory_open 每 20k ops 1 allocation/84 B；reserve scale1 zero、32/128 分别 4/6 allocations per 20k ops（2104/8664 B），不宣称全路径零分配。close/release、no-change、submit_prepare_open、md_raw_snapshot、duplicate_fill 的既有 zero contracts 继续通过。

report_order 所有规模 1 alloc/424 B，report_fill 1 alloc/240 B，符合标准 Box<Report> 拥有型传递；4096 fill 旧 787.913086→240 B，约减69.54%。report_terminal 256/2048/4096 每轮分别为 scale+1 allocation，除每报告424 B 外每轮额外16672 B（固定一次，未逐分配定位，不能声称绝对单次分配）；4096 624.017578→428.070313 B。三路径无 realloc，重复 fill 无 alloc/realloc/dealloc。预留容量已实测减少见证表增长成本，但不能将所有尾延迟变化归因于该改动；现有测试未覆盖 native SDK allocation、跨线程/队列积压、Core apply 或真实 front RTT。释放计数与申请计数不同的测量边界不等同内存泄漏。

本轮集中优化的功能、Data 配对 A/B、M5 描述性延迟与 Allocation 证据已审查；保留 eb42ca2，不再为追求零分配更改生产实现。Formal compare-m5-baselines 输出仍未提交；两个 feature-specific 非 ignored allocation 断言仍未单独执行，可作为剩余离线证据补齐，无需再次运行全量或 Benchmark。尚未隔离尾延迟根因，生产 admission NONE；真实柜台、Reconciliation、经济事实及其他 deferred/blocked 边界不变。本次仅文档记录，不能视为生产验收通过。

### 2026-12-14：M4 恢复主线——实际 LiveNode 启动中止

以 eb42ca2 已测实现为基础，41f7653 仅同步入口。核对锁定 Core 663695d 的 crates/live/src/node/mod.rs run_loop（complete_before_signal 包裹 perform_startup_reconciliation）、perform_startup_reconciliation（宿主 timeout）、abort_interrupted_startup / abort_startup / finalize_stop（停止、断开与最终 drain），以及 adapter Worker Coverage -> TraderSession::execution_coverage -> Orders/Trades/Positions、QueryGuard、begin_shutdown/drain。旧 trader-fills-stop-during-recovery 使用已退役的 position-detail query，不是当前消费者覆盖。

新增 native_live_node_orders 两个独立进程场景 startup-stop / startup-timeout，使用公开只读 factory、真实 LiveNode Hosted runner、local compiled SDK fixture。原生 ReqQryOrder 回送一条非终结 row 后刻意不回 terminal；文件 marker 只用于测试确认已到达查询边界。显式 stop 由测试观察 marker 后发起，另一场景 Core reconciliation deadline 8s（native timeout 25s）。断言 Core 停止、策略未启动、已报告账户存在、无部分订单/持仓应用；Python 额外验证 exactly one native authentication/query pending/release、零报撤单 API 入口、没有继续 Trade/Position query。不是用 sleep 掩盖生产同步缺陷；仅测试轮询 marker。默认 native command runner 包含两项，也可通过 --startup-abort 单独执行。未修改生产代码、Core、SDK pin 或发送门禁；旧 deferred 标记在本机验证及更广恢复覆盖前不解除。当前容器缺 Rust 和锁定 SDK headers，候选未编译、未运行；需 owner 对 ctp/openctp 各执行 python3 tests/regression/run-native-command-fixture.py --family <family> --startup-abort。后续独立处理活动路由后的查询中止、Core apply/late callback 以及多持仓/历史经济事实。无需重跑 M5。

### 2026-12-14：M4 活动路由的报告取消与私有回报交付候选

依据 Core 663695d crates/live/src/node/reconciliation.rs start_open_order_report_check/request_open_order_reports/cancel_report_tasks/finish_report_tasks、execution/client.rs collect_worker_report/reserve_report_task 及 manager::prepare_open_order_report_check：实际 Core runtime open check 即使 Cache 无活动订单仍查询执行客户端。默认 open_check_lookback_mins=Some(60) 不适合当前 CTP 无历史窗口契约，fixture 明确设 None、启用 1s open check，仅用于本专题。Core collection 被取消不等同原生查询已经完成；Worker 独立拥有 native query，在 session 保持期间不能丢弃已提交的请求或私有事实。停机通过 read_until_stop、QueryGuard 和 native release 收口，不把 query future cancellation 解释为订单撤单。未发现需因此重写生产 hot path 的确定性证据。

新增 runtime-stop / runtime-private-stop：公开只读 factory + 实际 Hosted LiveNode，SDK fixture 首次 Orders/Trades/Positions 均完整空，Strategy 确实启动；随后 Core 周期 open-order report 查询收到一条非终结 order 42，不回 terminal。runtime-stop 在 native marker 后请求停止；runtime-private-stop 在同一查询内另发合法 OnRtnOrder 43，要求真正通过 Core reconciliation 到达 Strategy OrderAccepted（已注册外部订单 claim），由该 callback 请求停止。最终 Stopped、报告 partial 42 未入 Cache，private 43 已正确 Accepted 或空场景无订单，零持仓、reported account 保留、双场景各一次认证和 release、零 native insert/action、没有多余 trade/position query。文件 marker/轮询仅用于测试，原有生产 Worker/SDK/Core 不改。默认 native runner 包含两场景，--runtime-abort 可单独运行。启动中止的 e21aa6b 尚未获 owner 测试；本轮同样仅静态候选，不将二者记为 PASS。尚未验证运行期 Core report timeout 后继续原会话、已收集 receipt 与 late private fill 的真实 Core apply 次序及历史/费用缺口。保留全部生产门禁，不接触真实柜台。

### 2026-12-14：Owner M4 startup-stop 失败定位与修正

Owner CTP 6.7.13 startup-stop 运行日志：已认证、native startup order query pending、released 各一次；Rust test FAIL，Startup reconciliation timeout reached while requesting mass status from CTP，20.02s（原配置 20s）；Python assert startup-stop 中止循环，startup-timeout/runtime-abort/OpenCTP 未运行。不能视为 native release 失败，也不能推断其他场景通过。

核对固定 Core 663695d crates/live/src/node/state.rs LiveNodeHandle::stop 只 fetch_or STOP_REQUESTED；NodeRunMode::Hosted 不 owns_signals；mod.rs wait_for_stop_signal 在 Hosted 永久 pending，run_loop 的 startup reconciliation 由 complete_before_signal(stop_signal, perform_startup_reconciliation()) 驱动，handle 标志在启动阶段前后检查而非唤醒该 future。Running 阶段另有 100ms stop-check timer。故先前 Hosted startup-stop 预期立即中止错误。保留为上游生命周期限制而非绕开 Core；宿主必须配置有限 reconciliation timeout，不能声称 Hosted stop 在启动查询中立即完成。

修正测试：startup-stop 改 Owned，native pending marker 后向唯一隔离 Rust test 进程自身发送 SIGTERM（Unix kill 命令；不向 cargo/父 shell 或真实交易进程发送），要求 clean abort；startup-hosted-stop 单列 Hosted handle.stop 后预期 Core 8s timeout、stop flag 确已设置且策略未启动；startup-timeout 无 stop flag，仍预期 8s timeout。三者均保持无 partial order/position 应用、reported account、Stopped、恰好一次 native release/认证、零报撤单入口、无后续 trade/position query。运行期 fixture 保留 Hosted，明确只对该场景配置 unbounded open check、1s interval、0 startup delay，其他场景恢复 Core 默认配置。未修改 adapter production、Nautilus 或依赖；未运行本机 Rust/SDK 新候选，不将失败修正记作 PASS。下一次 owner 执行 --startup-abort 与 --runtime-abort 双 ABI。运行期查询取消后继续服务与 receipt/fill 顺序仍未验。

### 2026-12-14：Owner 873a1ce M4 启动/运行期中止专项验收

Owner CTP 6.7.13 / OpenCTP 6.7.11 各编译成功、5/5 exact ignored fixture PASS，合计10/10。startup-stop 1.14/1.39s、startup-hosted-stop 8.03/8.03s、startup-timeout 8.02/8.02s、runtime-stop 4.53/4.68s、runtime-private-stop 4.43/4.68s（整项测试时间）。各一次认证/释放、零 native command entry，完整初始 coverage 后运行期才开始。Hosted stop 的 timeout 是锁定 Core 边界，非立即取消。runtime-private-stop 双 ABI Residual LimitOrder WARN 对应真实 Accepted 43，是正确保留的 Core 状态，不应擅自撤单/删单；部分 response 42 未应用。验证范围为这五项局部 fixture，非新全量回归或真实柜台验收。

继续 M4：Core ReportTaskGuard drop 仅 abort collection，ExecutionReportTask::finish 对 canceled collection 报错；Worker native collect_report 独立持有请求，QueryGuard 在 native timeout/incomplete drop 时使 session invalid。新增 native_report_timeout_continuity（--report-continuity，默认 runner 亦包含）通过公开只读 client 的标准 ExecutionReportTask API 直接验证这两类 deadline 的差异，而不是宣称完整 LiveNode runtime timeout 已验。初始三流均完整空，随后 native partial order 42。late-completion 在 marker 后 consumer 100ms timeout，丢弃 collection/确认 continuation 无结果，SDK marker 完成旧请求；下一 native query 先注入旧 ID 的 row/terminal，再回新 ID 的 43，要求只返回 43、同 generation/route/transport、无 execution event、一次 release。native-timeout 不释放 marker，native 12s deadline -> invalid transport/zero generation/拒绝新 query/错误传回 owner/完成 SDK release。仅测试/文档变化，原有五项不改业务逻辑，未编译新 fixture，后续 owner 双 ABI 验证。实际 LiveNode runtime deadline 后继续服务、receipt/late fill application 次序仍需独立覆盖；生产门禁不变。

### 2026-12-14：Owner 050b3a7 查询连续性验收

CTP 6.7.13/OpenCTP 6.7.11 各两项 exact native fixture PASS（合计4/4）。late-completion 5.52/5.77s，native-timeout 15.32/15.32s（整项耗时）；旧 native request 7 完成后在 fresh 8 前注入旧 row/terminal，新查询只返回 43，同 generation/route，无额外 execution event 或认证；native timeout 使 generation 归零、拒绝查询、错误传给 owner、SDK release。均由测试断言支持。编译产生三处 irrefutable_let_patterns warnings（SystemEvent 当前只有 SocketState），删除多余 else，不 suppress lint；生产逻辑不变。尚未运行修正后的 warning-free 编译。该测试为标准 ExecutionReportTask API 与原生 fixture，不是实际 LiveNode runtime deadline 或 receipt/private fill apply 的证明。累计本轮 M4 已验证14次专项运行（873a1ce 10次、050b3a7 4次），非全量回归/真实生产准入。

### 2026-12-14：实际 LiveNode runtime report timeout 后继续服务候选

扩展已通过的 report continuity 与 runtime-private-stop fixture。固定 Core 663695d node/reconciliation.rs Open-order report collection expired after timeout、ReportTaskGuard Drop 与 manager::reconcile_open_order_reports 已知 order positive report 路径。新 runtime-timeout-recovery 使用公开只读 factory、初始三流空、Core 实际周期 open check（interval 1s、lookback None、open_only=false、threshold=0、startup delay=0，只有此场景改变 terminal report/threshold）、Core deadline 8s 与 native deadline 25s。第一次 runtime native partial 42 加私有 Accepted 43；待 Core Strategy 已接收 43 后 fixture 延迟9s才发旧 query terminal，Python runner 必须观察实际 Core 8s expiration 在 native completion 之前；新 native query 注入旧 ID 42 后回真实已知 43 Canceled（仅 query response，不发私有 cancel），必须通过 Core standard reconciliation 产生 OrderCanceled，Strategy 停止。最终 42 不入 cache、43 Canceled/无 trade、无 position、reported account、各一次认证/release、零报撤单，验证同会话继续服务，不把旧响应当新查询。仅测试控制延迟，无生产 sleep/async/state 变更。新 --runtime-timeout-recovery 独立入口，默认 runner 包含；原 --runtime-abort 和 --report-continuity 子集不变。新候选尚未本机编译/运行；receipt 与 late private fill 的顺序仍待覆盖，生产门禁不变。

### 2026-12-14：Owner ae89308 实际 LiveNode runtime timeout recovery 验收

CTP 6.7.13 / OpenCTP 6.7.11 均编译成功且日志无 warning，runtime-timeout-recovery 各 PASS（13.54/13.69s，整项耗时）。两次均观察到实际 Core Open-order report collection expired after 8s -> native request 7 terminal -> stale 7 before fresh 8 -> Strategy OrderCanceled -> release 的顺序；私有 Accepted 43 在第一次查询未完成时已经应用，42 未进入 Cache，零交易命令，各一次认证/释放。c61309d 的 irrefutable pattern 修正已随本次编译验证。累计本轮 M4 16/16 专项运行通过（10+4+2），不是全量回归或生产准入。剩余离线专题为已收集 report receipt 与私有成交的 Core 应用次序；历史未知费用、gross position 与真实柜台证据门禁不变。

### 2026-12-14：M4 已采集 receipt 与私有 fill 交接候选

锁定 Core 663695d node/mod.rs OrderReportTask::Pending 保存收集完成时 exec_evt.len()，先处理该 prefix 再 apply；shutdown cancel_report_tasks 对未处理 prefix 的 targeted receipt 不应用，bulk pending 不保留。该 prefix 不是远程原子快照或 Core ACK；Adapter prepare_report_task_for_generation 在 continuation 前后校验 generation/transport/activity_revision/routes，独立 order/fill/position receipt 共有此契约。已有 mock targeted stale/fault 和运行期真实私有回报测试，本次补真实 native fill 在 collection 完成与 continuation 之间的确定性场景。

native_report_receipt_private_fill 使用公开只读 client + 实际 ExecutionEngine（非完整 Hosted LiveNode runner），真实 fixture SDK rate observation settlement-rates，当前 fixture trading day、合成 3.1062 CNY fee。初始 mass 已有 Accepted 43 且无持仓；独立 order receipt 采集完成后才以 marker 触发 private trade 73、duplicate、terminal Filled。要求标准 Core consumer 应用一笔成交，旧 continuation 明确 evidence changed，fresh Filled report 同 generation 可用；再次向 Core replay 同 fill，成交数量、TradeId、order/position commissions、position event count/identity/realized_pnl 及 order event count 不变，零报撤单、一次认证/release。允许已有 activity-driven reported account refresh，不增加生产查询。仅测试/fixture/文档修改。--receipt-fill 独立入口及默认 runner；未实际编译/运行。该确定性测试不声称验证了所有 LiveNode select 调度交错；Core prefix 的具体实现仍属上游约束。生产门禁和 M3 未知经济事实不变。

### 2026-12-14：Owner receipt-fill 初次运行及测试见证修正

1eade29 首次编译 E0308（Box<FillReport> 需显式借用），9401a26 修复。Owner CTP 6.7.13 在 9401a26 编译后实际进入运行期，观察 initial coverage、accepted receipt collection、private fill/duplicate/terminal、旧 receipt evidence changed、fresh filled receipt；到 tests.rs:955 routes.is_active(epoch) 断言失败（7.72s），OpenCTP 未执行。此前经济状态及 replay 等价断言、generation equality 已到达通过，但整项未 PASS，亦未观察正常 release。源码核对 execution.rs connect 在创建 native worker 前替换 execution_routes Arc；测试原来在 connect 前克隆 Arc，故所检查的是旧空路由，不能据此判定当前 Worker 路由失效。修正测试先 client.connect，再捕获当前 Arc，注册真实 ExecutionEngine，保持一次认证、标准 mass/receipt/私有回报消费和正常 disconnect。新增初始连接 route 未激活、mass 后 route 激活健康及最后 route 健康/engine connected 断言，不删除原有门禁或调整生产逻辑。此修正尚未本机运行，需原 --receipt-fill 双 SDK 复验；M4 已确认 16/16 不变，末项尚未闭合。

### 2026-12-14：Owner 57427f0 Receipt/Private Fill 与 M4 补充离线收尾

Owner 双 SDK CTP 6.7.13 / OpenCTP 6.7.11 无 warning 编译，native_report_receipt_private_fill 各 1/1 PASS（7.73/7.98s，整项耗时）。两次均有初始完整三流、accepted receipt collection、暂缓 continuation、private fill/duplicate/terminal、旧 receipt evidence changed、fresh Filled receipt、正常 Release。测试断言确认原订单一手成交、唯一 TradeID、合成费 3.1062 CNY、唯一 Long position 一手及一次 position event，Core 重放后 event count/fee/position identity/realized PnL 不变；连接后取得的真实 route 健康且 generation 不变，零 native insert/action。采用真实 ExecutionEngine 确定性消费顺序，不声称穷举 LiveNode 调度或真实柜台费率正确。此前编译与旧 Arc 见证错误均已修正并经本次复验。

M4 计划内补充离线验证结束：873a1ce 10/10（Owned/Hosted 启动中止、启动 timeout、runtime stop/private delivery）；050b3a7 4/4（consumer timeout/native timeout）；ae89308 2/2（实际 LiveNode runtime timeout 后继续对账）；57427f0 2/2（receipt/private fill）。合计 18/18 独立专项运行，不是一次新全量回归；此前 7960d4a 已覆盖 working recovery、lifecycle、Redis persistence。此轮未更改生产实现或上游 pin，保留 eb42ca2 本地性能/功能基线。当前不再扩展无明确缺陷的离线场景或重跑 benchmark。未验历史未知费/身份/跨日缺口、gross position、真实柜台回报完整性、真实原生迟到回报与完整生产 admission；Core Hosted startup handle stop 不唤醒待决对账，有限宿主 deadline 必需；Core 经济修正限制不变。最近全量 9 deferred/2 blocked 仍按原执行记录，不自动改为通过。

### M3 恢复主线（2026-12-14）

沿用 2026-12-13 已记录事实：797946b 六所 query-only 及 replay 8/8、19/19 fee queries COMPLETE_ROWS；69ba673 六所日内样本（CFFEX 约 1.005 残差、GFEX 0.005 残差未裁定，不写入公式）；f88c35e 非空 QUICK/RESTART 10/10 match；fc49ef1 六所单手冻结/撤单释放 6/6（非全仓位/全部数量覆盖）；e250627 六所库存投影双 ABI 通过。无需重复相同样本。69bb6e7 跨日组合工具本机通过，但第一套 SimNow read-only 与 seed connect timeout，零订单、无结算确认、无种子仓。结算 20261211 COMPLETE_EMPTY/0 bytes，未取得实际结算费用；不得把账户累计 Commission 或报撤单费用解释为单笔 FillReport 的真实手续费。

剩余 M3 优先顺序：1）明确隔离第一套 SimNow 可用性及真实 Trader day，若获 owner 独立授权，沿已验 run-m3-path.sh 协议建立/续接真实跨日混仓判别样本；没有 seed 不进入 resume，失败不重发，不用第二套或假时钟替代。2）优先从同账户同柜台已有私有原始证据取得可匹配的结算正文，必要时另行授权只读查询，验证交易日、TradeID、费率作用域/有效时间与取整粒度；空正文不是验证通过。3）区分 CFFEX 独立报撤单费与成交费，GFEX 通用 Close 的今昨分配规则及 0.005 残差保留未知；只对新增判别证据实现最小 Nautilus 适配。保持 production admission NONE。此次仅文档阶段收尾，未连接柜台、确认结算、报撤单或运行新测试。原始账户证据留本机，使用已有脱敏导出工具。

### 2026-12-14：M3 既有私有结算证据就绪度候选

先复用原始本机 captures，不重复六所日内开平、非零冻结或 QUICK/RESTART。现有 verify-ctp-6713-commission.py inventory 只列正文文件是否存在，无法区分空正文、损坏正文与严格可用输入。新增 --settlement-readiness 只读模式：保留锁定 SDK/只读/成功 capture provenance 门禁，复用 settlement_availability/settlement_text、complete_query、rate_observation；按日/合约列出 SHFE 完整 trade query、同日严格费率候选、显式结算日正文完整性。输出 run/hash/公开 scope/计数，不自动匹配实际账户、原生身份或计算费用；SCOPE_CANDIDATES_ONLY 非实际匹配。合成 self-test 增加有效候选、损坏/缺失正文与空目录断言。第一套 SimNow 连接及跨日 seed 仍未验证；本次未读 owner-local captures、未连接柜台、未确认结算、未报撤单，不修改生产逻辑或生产门禁。候选 Python 自测待实际执行。Owner 可只读运行 --self-test / --settlement-readiness，分享脱敏 JSON，依据实际输入决定是否需要独立授权的新查询；没有真实证据不推断 CFFEX/GFEX 残差。

### 2026-12-14：Owner e9d9b8d M3 结算就绪度验收

Owner 本机从 a93a46e fast-forward 至 e9d9b8d，设置 pipefail 并以 self-test 成功为 readiness 执行前置。self-test PASS；修复合成 JSONL 的字面转义换行错误，并加入独立空结算查询 inventory 覆盖。真实本机 readiness 与修复前一致：candidate_runs=17；skipped NOT_READ_ONLY_CAPTURE=18、INCOMPLETE_RUN=3；rejected INSTRUMENT_FUTURE_SCOPE=10、INCOMPLETE_OR_AMBIGUOUS_COMMISSION_RATE=1、INCOMPLETE_OR_AMBIGUOUS_TRADE=2。上述为扫描诊断计数，不代表生产故障数。

20261211 rb2701：一组完整成交候选（4 rows），两组同日费率候选；同一第二套 SimNow 的两次指定日结算观测均 COMPLETE_EMPTY/0 bytes，SHA256 均为空正文摘要 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855。对应 runs 为 run-1797083353428799943-212635 与 run-1797156784536126791-357951。报告保存在 owner-local test_data/local/evidence/validation/m3-settlement-readiness.json；本轮只依据 owner 提供的脱敏输出，不声称独立检查原始私有文件。case=MISSING_ELIGIBLE_INPUT，scope_candidate_cases=0，account_linkage/rate_effective_time=UNPROVEN，settlement_verified=false，production_acceptance=false。

离线就绪度工具验收通过，M3 实际结算一致性仍 BLOCKED（缺少非空、可匹配的原厂结算正文）；不能据此认定手续费公式错误或正确，也不推断空正文的柜台原因。第一套 SimNow 跨日 seed/resume 及 CFFEX/GFEX 未裁定经济事实仍未验。停止重复扫描同一批记录，不增加第二套报单，不据此调整生产代码、费率算法或准入门禁。M4 18/18 补充离线专项结论不变；production admission NONE。后续仅使用同环境/同账户的新证据推进 M3，真实柜台操作仍需独立授权。

### 2026-12-14：Owner 4549768 第一套 SimNow preflight 连接阻塞

Owner 本机 fast-forward 至 4549768。首次使用文档占位 FIRST_LOCAL.toml 得 Missing probe or first private TOML；改为实际 config/test-environments/simnow.first.local.toml 后，通过脚本 endpoint gate，MD/Trader Create/RegisterSpi 和 Release 均返回。validation/m3-path.BVS3TQ，capture simnow/run-1797243086932432174-510158，终端 Error: Timeout during connect，未取得完整双前置连接。run 时间戳折算 UTC+8 约 2026-12-14 18:11:26，周一日盘与夜盘之间，不能把该观察视为夜盘或交易时段服务故障。未提交 raw events 或 summary，未确定哪一端缺少 front_connected、是否有连接后断开或具体网络根因。

源码复查 tools/ctp-capture/src/lib.rs run_collector：md.init/td.init 后 collector.wait("connect") 直到两个 domain 的 front_connected，随后才 authenticate/login。现有日志不支持认证、账号、持仓、费率或对账故障结论。--preflight 为只读，无实验报单或结算确认；本轮没有建立 seed 或进入 resume/finish。第一套固定端点 182.254.243.31:30001/30011 与公开近期资料一致（[ek-ctp 0.12.6](https://docs.rs/crate/ek-ctp/0.12.6)，[CTP SimNow 接入说明](https://ctp.madongdong.com/6.7.11_API/CTP_SIMNOW.html)），另列 30002/30012、30003/30013 备用组；官网本轮未能直接访问，实际可达性未验证。保持现有 order experiment 指定端点门禁，不自动改址或重试。建议仅在实际夜盘开放期间一次只读 preflight，必要时先从现有 events.jsonl 汇总 front_connected/front_disconnected 的 domain、kind 计数；若仍失败再区分 TCP/SDK transport，不能将 TCP 成功当作 CTP 双端连接或登录成功。M3 仍 BLOCKED_EXTERNAL_ENVIRONMENT，M4/M5 既有证据及 production admission NONE 不变；本轮仅记录证据，不修改生产或执行新的连接。

### 2026-12-14：Owner TTS 74cbbd7 初次构建与 feature 修正

Owner 本机 TTS 6.7.11 独立构建（当前 binding f5d1e32）在 capture lib.rs:1452 E0425：共享 run_collector 的 cfg!(feature="simnow") 布尔表达式仍解析被 #[cfg(feature="simnow")] 排除的 native_diagnostics。f25a050 改为编译期分离 quota_supported，TTS 固定 false，SimNow 保持原有诊断、query_only、credentials 及 read-only 条件；不改变生产 Adapter、SDK pin 或权限。Python verify-tts-rollover.py self-test PASS；bash -n 无输出，实际 preflight 因探针未构建而在本地文件检查停止，未连接柜台、未报撤单。修正后须重新编译 TTS，采用 && 顺序执行 self-test/shell syntax/preflight；本次修正尚未编译运行。原厂 M3 与 TTS native/Core 验收门禁保持独立。

### 2026-12-14：Owner TTS 80602bc 构建通过，运行库缺失

Owner TTS 6.7.11 独立 build 2.90s PASS，无编译警告；Python self-test PASS，shell syntax PASS，运行时 preflight 退出1（validation/tts-rollover.Htip8i/preflight.log）。本机日志明确 Error: Read library test_data/local/sdk/tts/6.7.11/lib/thostmduserapi_se.so / os error 2；源码 prepare_run 在 native Create/Init 之前读取并校验两库。未连接柜台，Trader 库实际是否存在尚未知，不归因于账户、认证或交易日。7325d43 增加独立 restore-tts-sdk.py，仅恢复 ENV-PREP-001 两个已知 SHA256 的 runtime libraries，优先已存在/历史 target 路径或明确提供的原始 archive/source-dir，不联网、不加载 SDK、不改头文件、不覆盖不同内容。历史原包 SHA256 亦固定；原始下载为 HTTP，哈希校验是与已记录字节的一致性，不声称厂商签名认证。工具尚未本机执行，恢复成功后先复用已编译 probe 运行 --preflight。TTS/M3 原生及 Core 验收均未通过，production admission NONE。

### 2026-12-14：Owner TTS faaac45 SDK 恢复与 preflight 通过

Owner faaac45 本机 restore-tts-sdk.py PASS HISTORICAL_ARCHIVE_HASH_MATCH，两库与 ENV-PREP-001 一致；verify-tts-rollover self-test PASS；validation/tts-rollover.WLSBkw preflight PREFLIGHT_CLEAR，实际 Trader day 20261214，rb2701/hc2701 均 [0,0]，frozen=active_orders=query_trade_rows=query_order_rows=private_trade_callbacks=0，QUICK，events SHA256 6b4ffc6b23d463451082eb36aa33f2d555c732236fd9499ced5e594139d56caf。当前 pin 的 TTS 只读原生准备通过。未建立 seed，未报撤单或确认结算；remote snapshot atomicity/private stream coverage UNPROVEN，nautilus_engine_involved=false，settlement_verified=false，production admission NONE。下一阶段由 owner 明确执行 --seed --carry-two-lots（新目录、重新只读 preflight、两笔模拟开仓及两笔被动委托，故意跨日保留）；仅在验证器 SEEDED 后保存目录与 seed-proof，真正后续 Trader day 再 observe QUICK/RESTART；不以自然日期或循环行情时间替代 Trader day，失败不重跑交易阶段。SimNow M3 原厂普通 Close 计费及结算门禁不变。

### 2026-12-14：Owner TTS 4f5d2a9 跨日 seed 通过

Owner 本机 validation/tts-rollover.cN14QQ，独立 preflight PREFLIGHT_CLEAR，Trader day 20261214，零持仓/冻结/活动单/当日查询订单成交；preflight events SHA256 d923090d991753cb7b084ff140d24deb039660f2bd380d8c03b88146cf852a26。seed verifier SEEDED，实际 rb2701 long 1 today/0 yesterday、hc2701 short 1 today/0 yesterday；冻结字段合计2（含开仓冻结，不等于两手平仓冻结），四笔报单、两笔开仓成交、两笔被动活动单（由 seed verifier 判据确认）。seed events SHA256 4a74f29c18786cbed4cfb526a3dc83fa8b1896a8a66e0491f447216c42d1455e，carry SHA256 753c183b2f462d3d429b9921b07f89a3acbbca2b31a2f517dc116f4be51c2961。只接受该独立目录为后续来源，不重跑 seed、不手动改变账户；真实 Trader day 增加后执行 --observe test_data/local/evidence/validation/tts-rollover.cN14QQ，验证 QUICK/RESTART 与原成交明细。仅两次 CARRY_READY 且同一实际新交易日、操作者独立授权后才进入 resume；若发生挂单意外成交、状态变化或部分失败，先只读检查，不自动补单或清理。当前 raw 文件仍在 owner 本机，以上为 owner 输出及验证器判据，不声称独立核查 raw。Nautilus Engine 未参与、原厂结算/费用、远端原子性、私有回报覆盖、生产 admission 均未获验收；SimNow M3 gate 不变。

### 2026-12-14：Owner TTS 4e2f299 同交易日 QUICK/RESTART 非空对照

Owner 本机 validation/tts-rollover.cN14QQ --observe：两独立会话均 WAITING_FOR_NEW_TRADER_DAY，Trader day 20261214；rb2701 long 与 hc2701 short 的 [today,yesterday] 均 [1,0]，frozen=2、active_orders=2、query_trade_rows=2、query_order_rows=4，与 seed 预期数量一致。QUICK private_trade_callbacks=0，events SHA256 e16c3548728ab6879a78e5406762b0a8e53f44d0354f06182839ad6bb385dc37；RESTART private_trade_callbacks=2，events SHA256 615c7937fd1da4912be8c2cbc6a7dbf9d1c82fb5e54f337bdabe7ca569c92797。上述为 owner 输出；未独立核查原始回报身份、顺序或逐字段相等，不由数量推断 replay 完整性。原生同日非空查询/回报计数已观察，不是跨日恢复或 Core 去重验收；private stream coverage、remote snapshot atomicity UNPROVEN，settlement_verified=false，nautilus_engine_involved=false，production admission NONE。保留原 seed，不重复报单；待真实 Trader day 增加再执行只读 observe，只有同一新交易日两模式 CARRY_READY 才允许后续明确授权的 resume。无需重复采集同日样本，SimNow M3 原厂费用与结算 gate 不变。

### 2026-12-14：P5 跨交易日原生身份复用与 Core 持久化候选

TTS owner 再次 observe 仍为 20261214，与已有非空同日数量相同，无新领域结论；原 seed cN14QQ 留样不动。P5 不重复既有 7960d4a public-replay/r3-covered/r4-rollover Redis 证据及 57427f0 receipt-fill。复核当前 tests/standard_execution.rs、run-native-command-fixture.py、ctp-session-fixture.cpp：已验 r4-rollover 两进程使用标准 LiveNode/Core Redis load_cache，T 日开仓、下一 Trader day 原始订单/成交不再查询可见、昨仓平仓及 reported account；原生 OrderRef 101 跨日已复用，但 OrderSysID 42→43、TradeID 75→76 未覆盖相同 raw ID 跨日碰撞。新增独立 --rollover-identity 复用既有 r3-seed/r4-rollover，不增加第二套 OMS、账本或恢复机制。下一日 fixture 故意复用原生 OrderRef 101、OrderSysID 42、TradeID 75，保留实际不同 Trader day 及 SessionID，真实同一 C++ fixture 私有 trade/order duplicate 路径；这是合成对抗输入，不主张 TTS 或原厂实际必然复用这些 ID。

Rust 断言旧/新 day-qualified VenueOrderId、TradeId 均独立、Cache 双向订单索引、原 PositionId 贯穿两独立进程（Python 比对实际输出）、每单一笔 fill、Position 两笔事件、合成开2/平3 CNY、累计5 CNY、realized PnL -5 CNY、最终零仓及 reported account total/free 999995、locked 0；runner 断言每进程正常 SDK release、下一日仅一次 native insert entry、零 action。正常 r4 case 保留原 43/76；--persistence 亦增加实际跨进程 PositionId 比对。未修改 production adapter、SDK pin、Nautilus Core、费用算法或生产发送门禁。候选仅静态审查，未编译或运行，待 owner 双 feature 执行 --rollover-identity。现有 r4-prior-active-conflict 是人工 Core seed 的安全拒绝：reports::ensure_cache_covered 遇历史 active order 在新日 query batch 缺失会阻止 mass startup。缺失不是 terminal cancel/expire 证据，不能根据 TTS 日切清单自动构造状态或手续费；真实完整在线恢复、旧活动单最终事实、gross position 和未知历史费仍待证，不升级为已完成 P5。保留 M3/P2-P4 的外部交易日依赖。

### 2026-12-14：Owner 7b84c99 P5 跨日原生身份复用验收

Owner 本机 7b84c99 --rollover-identity 双 SDK CTP 6.7.13/OpenCTP 6.7.11 编译无 Rust warning；两独立 LiveNode + 隔离 loopback Redis，r3-seed 4.44/4.72s，r4-rollover 4.44/4.69s，合计4/4 exact tests PASS、两组 standard Core persistence recovery PASS。CTP PositionId P-20261214-104544-001-001-1、OpenCTP P-20261214-104605-001-001-1 各自贯穿两进程；实际 fixture marker 证明下一日复用 raw OrderRef 101、OrderSysID 42、TradeID 75、CloseYesterday，Core 区分 day-qualified order/trade identity，原 position 两笔 fill/一次开一次平，合成费用2+3=5 CNY、realized -5、最终 reported total/free 999995 CNY、locked 0、零仓；每阶段一次原生 insert、无 action，正常 release。以上由 owner 日志和本次断言支持，不外推为真实柜台 ID 复用规律或实收费用。

seed 的 Ambiguous immediate insert -1 是 fixture 故意模拟私有成交/订单回报与即时返回冲突；最终真实回报收敛并通过 Core 断言。Residual Position LONG 1 是有意跨日留仓，非测试泄漏。Redis overcommit/authentication warnings 属本地临时 Redis 环境提示（loopback、save/appendonly disabled），本轮不改变系统配置。当前结果为局部专项，不是新全量回归或生产准入。下一 P5 优先研究前一交易日 active order 在新日完整查询缺失时的标准 Core 对账契约；现有安全拒绝不是最终解决方案，不凭缺失推断撤销/过期。TTS cN14QQ 在线留样及 SimNow M3 原厂结算、未知历史经济事实、gross position 等 gate 不变。

### 2026-12-14：P5 历史活动订单缺失与标准对账职责分离候选

复核固定 Core 663695d docs/developer_guide/adapters.md:1142、crates/common/src/clients/execution.rs:176、crates/live/src/node/mod.rs:965–1080、execution/manager.rs:2520–2857。启动 mass 消费正向报告、unresolved_positions gate，不要求 Adapter 用本日查询补齐历史 active 终态；runtime supports_order_status_query=false 会将缺失订单排除于 retry/targeted absence resolution，正向报告仍正常处理。CTP 已使用 false，保留 targeted 缺失 Err、retain_unresolved_submissions=true、不伪造 terminal。Core absence resolution 仅在相应完整 coverage 下运行，不可用全历史假设。当前日查不到历史活动订单不意味着撤销/过期。P5 候选 e65b196/6b69f05 将可验证的 prior-day Accepted/PartiallyFilled（严格 canonical venue day、双向 Cache index、instrument/client/account 绑定）缺失与命令 admission 分离：mass 保留旧 Core 状态、记录 warning、继续报告本日有效事实；同日/未来日/无确认 venue/非支持状态/身份冲突仍保留原严格门禁，gross/fee/fill 约束不变；隔离 native command 恢复独立要求所有活动订单覆盖（None），原 r4-prior-active-conflict 仍拒绝启动。没有新增持久化/推断/订单终态，生产发送仍关闭。此为有限修正，不宣称历史订单最终状态已解决或跨日在线准入完成。

新增 r4-prior-active-observe 公开 factory 实际 LiveNode：人工 Core cache seed 前日 Accepted 42，新日完整 native 查询仅有同 raw 42 的独立 Accepted，要求两订单/索引正确、旧状态保留、无 fill/position/commission、reported account、零 native insert/action、正常 release；与旧 isolated conflict 配对。3a1691f unit 验证 prior-day 可报告、same/future day 拒绝及 command strict。--prior-active-orders 双 SDK 专项候选；未实际编译运行。TTS cN14QQ 不变；公共 TTS 7x24 官方 Wiki 仅说明循环行情，未找到普通用户指定 Trader TradingDay 或主动触发结算的公开控制接口；官网接口页本轮无法直接访问，精确切日时间未知，不用修改登录日期替代服务端日切。后续 owner 在真实新日 observe，工程验证用独立 fixture。

### 2026-12-14：Owner 91a0da9 P5 prior-active-orders 编译修正

Owner CTP 6.7.13 首次 --prior-active-orders 编译 E0614/E0308（standard_execution.rs:224–225），公开 observe fixture 尚未运行、isolated conflict/OpenCTP 未执行。核对固定 upstream 663695d crates/common/src/cache/api.rs 的 CacheView::client_order_id 返回 Option<ClientOrderId>（owned），CacheView::order 接受 &ClientOrderId；cache/mod.rs 的 Cache::client_order_id 返回 Option<&ClientOrderId>。d7d879a 修正 Strategy on_start 的 current != old 和 cache.order(&current)，后续直接借用 Cache 的断言保留。仅测试类型修正，不改变生产 report/command coverage 门禁，不删除断言；尚未本机复编译，原双 ABI 专项需重试，另运行 confirmed_prior_day_omission_is_not_command_coverage 单元用例。7b84c99 跨日身份复用 4/4 已验结果不变，TTS 留样不动，production admission NONE。

### 2026-12-14：Owner 4559b07 P5 prior-active-orders 双 SDK 验收

Owner 本机 4559b07，CTP 6.7.13 / OpenCTP 6.7.11 各编译成功、无 Rust warning。confirmed_prior_day_omission_is_not_command_coverage 各 0.01s PASS；公开 r4-prior-active-observe 3.33/3.58s PASS；隔离 r4-prior-active-conflict 3.32/3.57s PASS；合计 6/6 exact tests。公开 fixture 观察完整当日独立订单、旧 O-OPEN remains unresolved outside current-day report coverage 警告，标准 LiveNode 成功、两个不同 day-qualified order identities 保留 Accepted，零成交/仓位/费用；隔离 conflict 预期拒绝恢复命令而 PASS，不等于命令准入。两模式均一次认证/release、零 native insert/action，由 owner 日志和 runner 断言支持。d7d879a CacheView owned ID 类型修正已验证。此次为有限生产报告覆盖修正的专项验收，不是完整历史订单终态恢复、实际柜台或新全量回归；same-day/future-day/未确认身份严格 gate、历史经济证据与 position correction gate 不变。P5 累计本轮 10/10 独立专项（7b84c99 4/4 + 4559b07 6/6，不是同一 commit 的全量测试）。下一阶段优先复核实际在线跨日 evidence 与标准消费者差距，TTS cN14QQ 留样未变更，P2–P4 仍待真实 Trader day，SimNow M3 原厂费用及结算未闭合，production admission NONE。

### 2026-12-14：P5 现有 TTS 实际留样的离线身份审计候选

P5 10/10 既有离线专项不重跑。复核 reports::independent_fill_reports/covered_fill_report：已有 Core OrderFilled 是保留原历史费和订单归属的证据；新增历史成交需实际适用且先于成交的费率/可表示的 offset 等证据。当前 cN14QQ 原生 seed/observe 只采集 native Trade（commission_source=ABSENT_FROM_CTP_TRADE）、Order/Position/PositionDetail/Account，没有对应 Core cache 或逐笔经济事实。账户/持仓累计 Commission 不可替代逐笔 fee；PositionDetail 的 TradeID/OpenDate 不等于 Nautilus PositionId。不能从现有 raw 采集生成完整可信的经济回放，既不使用后验费率、零费用，也不制造 synthetic Core cache 冒充实际持久化。真实完整 P5 在线/回放仍待证；无需为此重新报撤单或改变 TTS 留样。

cd47f62/5dc3320 扩展既有 verify-tts-rollover.py 的独立 audit 模式（不增加生产 replay 路径）：读取指定 seed/carry/全部已有完整 QUICK/RESTART observation pairs，复核原 SDK/binding/hash、原存 proof 与 query terminal，按 exchange/instrument/Trader day/native id 比较 query order/trade 唯一身份、订单实际成交数量/开平方向等，private trade 以相同身份和不变事实匹配 query/seed，重复相同 callback 与冲突分别处理。订单 immutable terms 与 mutable state 分离，记录 seed pending 的实际 terminal-like private status 观察数，不将未见终态解释为撤单或过期。按 pair 输出同日 seed orders/trades/inventory equality、两 session query identity/state 与库存 equality；旧 observe 的 WAITING_FOR_NEW_TRADER_DAY 仅表明尚未切日，不保证账户仍完全一致。报告 OFFLINE_EVIDENCE_AUDITED 意味审计完成而非各 equality 必然 true；缺失 pair 单独计数，冲突或非法事实停止。仅导出数量、公开合约/日、原 hash、固定诊断标签，不导出 raw IDs/账户/原生价格；每回调 login relation MATCH 不等于跨 session 同账户证明，remote atomicity/private stream coverage UNPROVEN。合成 self-test 增加 raw ID 日限定、duplicate/conflicting fill、order linkage/quantity/terms/identity 缺失负例；尚未运行候选或读 owner-local captures。Owner 只读执行 python3 tests/regression/verify-tts-rollover.py self-test && python3 tests/regression/verify-tts-rollover.py audit --directory test_data/local/evidence/validation/tts-rollover.cN14QQ；不连接 SDK、无需 Rust rebuild、不改变现有 observe/resume 门禁、生产代码和 dependency pin。依据真实审计结果决定下一阶段是否具备有限 native replay 输入；若切日已实际发生，按既有 observe 协议另行获取。production admission NONE。

### 2026-12-14：Owner 2249e62 TTS 真实原生身份离线审计通过

Owner 本机 2249e62 verify-tts-rollover.py self-test PASS，audit cN14QQ OFFLINE_EVIDENCE_AUDITED。原 seed day 20261214、orders=4 trades=2、events SHA256 4a74f29c18786cbed4cfb526a3dc83fa8b1896a8a66e0491f447216c42d1455e；2 完整 QUICK/RESTART pairs、0 incomplete。两组 query_identity_and_state_equal、inventory_equal 均 true，四会话 same_day_seed_orders_equal/trades_equal/inventory_equal 均 true；rb/hc 各今仓1昨仓0、frozen字段合计2、active_orders2。QUICK private_trade_callbacks=0；两次 RESTART 各2 callback、2 unique、matching_query=matching_seed=2，private_unmatched_trades=0；四会话 seed_pending_terminal_callback_count=0。原四 capture hash 与此前 checkpoint 一致。身份/不变事实审计支持同一原生经济成交跨 query/private 的去重输入，不只计数；不能推出任意重放完整、历史活动单已终结、跨 session 账户关联或远端原子性。此次为已留存真实 native captures 的 owner-local 离线审计，不是新在线查询；当前实时 Trader day/账户状态未刷新。historical_fee_evidence ABSENT_FROM_TTS_TRADE、historical_core_cache NOT_CAPTURED_BY_NATIVE_PROBE、full_core_economic_replay BLOCKED_MISSING_ECONOMIC_AND_CACHE_EVIDENCE、nautilus_engine_involved=false、settlement_verified=false、production admission NONE。P5 既有双 SDK 10/10 专项不变；待新实际 Trader day 时再 observe，原留样不重 seed；当前 SimNow M3 第一套 preflight 仍需交易时段复查，无自动结算确认或报撤单。

### 2026-12-14：Owner c7ed247 夜盘 SimNow preflight 与 TTS 观察阻塞

Owner 夜盘执行 TTS cN14QQ --observe：self-test PASS，首个 QUICK 验证 BLOCKED_INVALID_OR_INCOMPLETE_EVIDENCE，driver 未继续 RESTART；没有新报撤单/结算确认，实际 Trader day、库存及阻塞原因尚未获得，不判断为日切成功或失败。02683ad 将现有固定 EvidenceError label 扩展至所有 verifier mode，普通异常仅导出固定 schema/read label 和异常类型，保持原退出码和全部门禁；候选未运行。使用已有最新 observe.*-QUICK-run 指向的原 capture 离线重验，先不重跑在线、不 resume、不清理留样。

第一套 SimNow 本机 validation/m3-path.lGrknz --preflight m2701 config/test-environments/simnow.first.local.toml：原厂 MD/Trader 连接成功、四流 query terminal 完成、两 API Release 正常；SMBIOS/dev/mem 权限提示未阻断此次查询，不要求 root。实际 Trader day 20261215，PREFLIGHT_CLEAR，sc2701/m2701/MA701/IF2701/ps2701 positions=0，active_orders/frozen/special/query_trade_rows=0；capture simnow/run-1797254778966629438-520300，events SHA256 49c43eff72391582f74da5e4426534c2dc3ad0cfa7b3643efe85a2ffc2045e7e。只读 preflight，不是 seed、结算验证或远端原子性证明；后续仅 owner 明确同意该隔离模拟账户结算确认及留两手多仓时运行 --seed --confirm-settlement m2701 config/test-environments/simnow.first.local.toml，保留 source run/hash，失败禁止盲重试。TTS 与 SimNow 独立，不因 TTS 阻塞而停止 SimNow M3。production admission NONE。

### 2026-12-14：Owner SimNow M3 seed 通过、TTS CARRY_DETAIL 阻塞

Owner 第一套 SimNow 20261215 Trader day，validation/m3-path.JSWbev、capture simnow/run-1797255438262304668-520552，events SHA256 713ab95c1b36e6829b6f30a16f3e61e7775367b319ee084a5c41c1b023ac7093。--seed --confirm-settlement m2701 实际授权确认成功，两次一手 Open 3117，multiplier=10；账户 Commission 0→0.2→0.4，第二腿 position commission delta=0.2，account residual 均0，最终两手今多/零昨仓、两条非零明细 OpenDate 20261215。Open/Close per lot 0.2，CloseToday per lot 0.1，money terms=0；三 accepted query cuts base100/202/242、0 discarded/unfinished，local epoch 均稳定；2 inserts/0 cancels，private order updates6/trades2，error_ids=[]、non_target_preserved=true，capture PASS、PATH_OBSERVATION_ONLY、remaining2、target_flat=false。费率适用时间、远端原子性及私有流覆盖 UNPROVEN，结算确认不是结算正文核验，settlement_verified=false。此为原厂真实 seed observation，不证明普通 Close 额度规则，不重复 seed 或擅自平仓；下一 actual Trader day >20261215 后才可用原 source path/hash、明确授权 --resume --confirm-settlement（两手原昨仓身份验证后执行四腿）。同日/状态异常不尝试。

TTS 最新 QUICK 原 capture offline observe 返回 CARRY_DETAIL。根据 observe 分支，已有 later Trader day、rb/hc 各[0,1]、frozen=active=0、当前 query orders/trades 为空且 seed proof 匹配，才会触发 old_details；但具体新日及明细失败字段未导出，旧委托终态未证，RESTART 未运行。0820957 增加失败时脱敏诊断：原 seed position_detail query61 与新 query15 的非零明细按合约/TradeID/方向本地匹配，输出 volume、OpenDate/detail TradingDay、exchange/hedge/unit flags、匹配计数、原明细/成交日期以及新日与 inventory/hash，绝不输出 raw ID 或账户。未放宽 CARRY_DETAIL/CARRY_IDENTITY、未改原生 resume 检查；候选尚未本机执行。先离线重验 latest QUICK，保留 TTS 留样、不重复 seed、不执行 resume、不以日期假设修改证据。两环境独立，production admission NONE。

### 2026-12-14：Owner TTS 真实日切及 PositionDetail 投资单元差异

Owner 5bf863f self-test PASS，原 QUICK capture events SHA256 0e535ffdd0a727da34f95e580b14a44454007ebafbabd5ac660b7c70ac505b78，Trader day 20261214→20261215；rb2701/hc2701 各 [0,1]，frozen=active=orders=trades=0。两条非零明细各1手，OpenDate 20261214、detail TradingDay 20261215，exchange/hedge match=true、各原 seed fill/detail key match count=1，seed detail dates 和 trade dates 均20261214；唯一显示的 CARRY_DETAIL 谓词失败是两条 InvestUnitID 非空，而聚合 Position 的非零行通过空单位检查。真实日切、库存转换及所检查的原始明细关联已观察；不能据此认定历史订单 terminal 或完整账户作用域。当前 Rust 原生 multi_rollover resume 对 detail 未检查 InvestUnitID，不能因此绕过 Python 门禁；生产 InvestorRow::ensure_scope 拒绝非空投资单元，不能由此单一 TTS 字段差异放宽生产范围。131f433 增补同一已有失败 capture 的脱敏 unit shape/长度、与 seed detail/另一明细精确相等及 login identity match（不输出 unit 原文），区分空格填充、转义字节/反斜杠、可打印 ASCII 等，尚待 owner 离线执行。若非空是明确投资单元或无法解释则继续阻塞；不预设 padding/内存异常。未改任何通过判据、原生 resume 或生产代码。TTS RESTART 尚未执行，禁止 resume/重复 seed；SimNow m2701 原厂 seed 两手保留，待下一真实 Trader day。

### 2026-12-14：TTS 跨日明细单字符投资单元及独立只读对照

Owner 5c0ead8 self-test PASS，既有 QUICK capture hash 0e535ffdd0a727da34f95e580b14a44454007ebafbabd5ac660b7c70ac505b78 复验：rb2701/hc2701 两条跨日 detail 的 InvestUnitID 均为相同单字符 ASCII_PRINTABLE，seed detail 均 EMPTY，unit_matches_seed_detail=false、unit_matches_other_nonzero_detail=true，seed/detail login identity match=true，原 fill/detail key match 各1，日期/数量及聚合持仓不变。排除空格填充和明显非ASCII捕获；不能认定该字符为默认值、投资者未发生真实作用域变化或厂商缺陷。CTP 6.7.11 接口参考镜像 https://ctp.madongdong.com/6.7.11_API/JYJK/CTHOSTFTDCTRADERAPI/REQQRYINVESTORPOSITIONDETAIL.html 将 InvestUnitID 定义为投资单元代码、非有效过滤条件；未找到 TTS 单字符默认约定的公开证据，不用 Mini/其他版本规则替代。保留生产 InvestorRow 空单元约束及 native resume 门禁。863accf 调整 driver 的 --observe：成功采集但 verifier 拒绝时仍独立取得另一个只读 session，保存两份原始 capture/diagnostic，任一拒绝最终 exit2；capture 失败仍停止；--resume 仍首次证据拒绝即停止，绝不进入订单 profile/attempt。候选尚未本机执行。下一步以两个独立 session 的实际字段/归属及历史054可用原始证据区分是否为 TTS 特有字段差异；不继续重复同一 QUICK 的局部诊断，不自动将非空映射为空。SimNow 两手原厂 seed 留样不变；production admission NONE。

### 2026-12-14：恢复 SimNow 原厂主线，TTS 专项挂起

Owner 明确先完成 SimNow 原厂 6.7.13 的 M3–M5 全部可验范围，再集中处理 TTS 差异。eeccf9e --observe bash -n/self-test PASS；第二个独立跨日 QUICK capture SHA256 12c52d458883c3038738859a24205795daf6771779da3788b31cea7218023c18，day20261215、两条相同单字符非空 detail InvestUnitID、原明细/成交与 login identity match、各一手昨仓，frozen/active/order/trade=0；仍 CARRY_DETAIL。随后 RESTART 进程 SIGSEGV exit139（observe.3krVCD-RESTART.log），无完成采集证据，崩溃位置未定位。SimNow 显式 Release/retain SDK 与 TTS 默认 binding Drop 的生命周期差异为待研究方向，非已定位根因。挂起 TTS InvestUnitID 与 RESTART 调查、保留原始日志及 core dump 在本机、不重试、不恢复订单、不主动清理留样。当前 TTS 两手（rb 多/hc 空）最后可证为昨仓，实际账户实时状态仍需后续核实。生产投资单元约束不变。

1293728 将此前已单独通过的 P5 public prior-active observe 纳入 default native-commands/working-recovery、保留原 isolated conflict 且校验 native insert/action entry=0；--persistence 在原三组独立 Redis 场景之外增加 raw-ID-reuse r4，保留原普通跨日。尚未执行新的默认全量套件，不将旧 10/10 变成新全量 PASS。f8692fe/253aae6/b2528ac 新增 SimNow seed --observe SYMBOL FIRST_LOCAL SOURCE_RUN SHA256（只读、无确认/报撤单、不生成 orders profile），复用原 SDK probe 与原 source hash，验证两手历史 TradeID/明细归属、Trader day、SDK hash、完整 query terminal、inventory 和活动单/冻结；新日 CARRY_OBSERVED、同日匹配 WAITING_FOR_NEW_TRADER_DAY、差异 CARRY_BLOCKED；仅报告已观察事实，跨会话同账户/远端原子性 UNPROVEN，原 Rust resume 门禁保留，不自动进入命令。新增 parser synthetic self-test，尚未实际执行；没有新柜台连接、编译或交易。SimNow 原厂 seed m2701 2手 20261215 保持不变，必须下一真实 Trader day 后才继续。M5 剩余已有 evidence 的 formal compare 用 m5-baseline.yfnmac41→m5-baseline.ketqxkz4、两 ABI 的 common::decimal_tests::ordinary_sdk_decimal_is_allocation_free 和 data::tests::book_full_replacement_preserves_all_deletes_before_adds Release hotpath-alloc 单元断言，均不需要重跑 M5 benchmark/alloc runner。尾延迟归因、真实经济及标准消费者验收仍独立，production admission NONE。

### 2026-12-14：Owner bc1a892 M5 正式比较与 SimNow 同日 carry 观察

Owner 本机 bc1a892 verify-m3-path.py --self-test（含 carry_observation_self_test）PASS、bash -n run-m3-path.sh 无错误、test-compare-m5-baselines.py 5/5 OK；compare-m5-baselines.py 对已有 m5-baseline.yfnmac41→m5-baseline.ketqxkz4 返回 COMPARABLE_REVIEW_REQUIRED，baseline 3a317cb03d2fd561ce7be4498e06f8bdd8451372、candidate eb42ca2130eae5a10ac991d3be8193b978816a2c，mimalloc 0.1.52/libmimalloc-sys 0.1.49、allocator env={}，CPU(s) scaling MHz 瞬时96%→87%（不等同测量期间频率或归因）。依据完整 owner comparison JSON 的60 keys（CTP/OpenCTP各28 Execution、CTP Data4）重新计数：P50改善/持平/退化38/5/17，P95 45/5/10，P99 48/0/12，max 45/0/15，吞吐47/0/13（Execution43/0/13，Data4/0/0）。CTP Execution 28 keys P99 22改善/6退化，OpenCTP 同22/6；原厂 scale128 inventory_delta_publish P50 807→479ns、P99 1369→548ns、吞吐+69.53%；scale4096 report_order/fill/terminal/duplicate_fill P99 1913→1529/2470→2238/2166→1512/751→720ns，吞吐+23.29/+8.10/+37.85/+2.83%；CTP submit_prepare_open P50 626→620、P99 666→987ns、max 汇总16983→84351ns、吞吐-1.37%；OpenCTP report_order scale256 P99 3997→10390ns，需保留为尾延迟异常，不归因。两个 ABI inventory basic scale1 P99 增量4–15ns。Data raw/bars/quote-book-trade/all throughput +7.46/+8.20/+5.09/+2.74%，P99 -47.25/-34.56/-31.88/-38.00%。Data warmup round0 已由 comparator 排除；max 指重复最大值的中位数，不是所有操作最大值。正式同环境比较已补齐，不是随机交错 paired A/B、无自动门槛、非端到端 RTT 或 Core apply；不据此再次优化或重新测量已验数据。Owner 此次未提交两个非 ignored hotpath-alloc 专项断言结果，仍待双 ABI 各两项，尾延迟根因未隔离。P5 新默认覆盖尚未全量执行。

SimNow 第一套 --observe m2701 原 seed hash 713ab95c1b36e6829b6f30a16f3e61e7775367b319ee084a5c41c1b023ac7093，validation/m3-path.aibQ3Q，capture simnow/run-1797256679216914269-521244、SHA256 0eb3e641f53d6f8295f12ae9f780915b0de2b477d57310f2ae94585390b72354。原厂 MD/Trader connect、account/position/order/trade/detail terminal、Release 均成功；WAITING_FOR_NEW_TRADER_DAY，seed/current day 20261215，today2/yesterday0，seed_detail_identity_matches=true，active/frozen/special=0、target order/trade各2、no_private_activity_observed=true。新只读 observer 的真实同日路径通过，不证明跨日或实时当前账户状态；跨 session 同账户、远端原子性、实际结算仍 UNPROVEN。无新交易、无确认、不重复 seed 或同日 observe；下一 actual Trader day >20261215 后观察。TTS 继续挂起，production admission NONE。

### 2026-12-14：Owner 双 ABI Release hotpath-alloc 专项验收

Owner 本机取消 CTP_API_INCLUDE_DIR 后，ctp/openctp + hotpath-alloc 各自 Release 编译成功（35.48/40.51s，无 Rust warning），common::decimal_tests::ordinary_sdk_decimal_is_allocation_free 与 data::tests::book_full_replacement_preserves_all_deletes_before_adds 各 exact 1 passed/0 failed/498 filtered out、0.00s，双 ABI 合计4/4。此次终端未打印 HEAD，按此前 owner checkout bc1a892 上下文记录，不假称已拉取后续文档 commit。两项实际 instrumentation 断言闭合；M5 既有 60组正式比较、92组 allocation 及六组 Data paired A/B 的已测范围全部审查，局部 Hot Path 优化阶段结束，不再重复 benchmark 或推测性重构。未隔离尾延迟原因、native callback/queue/Core apply/SDK RTT 与生产负载预算仍非已验范围；production admission NONE。M3 原厂 m2701 两手 seed 20261215 及只读同日观察已验，不重 seed、不重复同日查询；下一真实 Trader day 才 observe→明确授权 resume→同日 replay/finish。TTS 两项问题挂起。P5 新 default suites 尚待最终全量回归；不把历次局部测试合并成新的全量 PASS。

### 2026-12-15 六所 M3 分层验收及 M4/P5 边界

**阶段状态为未闭合。** [设计 §51](../design/ctp-exchange-rules-design.md) 记录六所公告、条款日期、72 格、申报费、实物与计费分离、主备月份和跨日顺序。[采集说明](../../tools/ctp-capture/README.md) 记录只读、单步和离线入口。未访问交易前置，未报撤、确认结算或处理 TTS 挂起样本。

- 本机旧资料 inventory-ctp-6713-evidence.py 含历史索引，35 INVENTORIED、10 INCOMPLETE_OR_CONFLICT、19 MISSING_EVENTS。当前 simnow 根目录 49 个 run，45 个有 events。--historical 严格限定旧只读选择器，第二套 20261211 有效精确观察 9 次、8 合约，覆盖 19/72 格，另 2 次未证和 IF 一次产品范围独立申报费。SHFE 既有两手单笔各一次，分批仍缺。--settlement-readiness 候选 18，作用域可关联 0，第二套两次完整空终结，不能据此认定第一套不支持。
- 第一套 DCE m2701 原 seed run-1797255438262304668-520552，events SHA256 713ab95c1b36e6829b6f30a16f3e61e7775367b319ee084a5c41c1b023ac7093。只读观察尾号 521244 的 events SHA256 0eb3e641f53d6f8295f12ae9f780915b0de2b477d57310f2ae94585390b72354。离线复核 WAITING_FOR_NEW_TRADER_DAY，20261215 今 2 昨 0，两笔身份匹配。以上为已有记录，当前柜台状态未知。原路径与 mixed 的重复 seed 已拦截，单步白名单排除 m2701。
- ac33750 上 CARGO_BUILD_JOBS=2 bash test.sh --full 完成，project.y0KrwK 顶层 12 EXIT_0、9 DEFERRED、2 BLOCKED。两 ABI 库各 481 通过、15 忽略。execution-account 内 17 EXIT_0、18 DEFERRED_STANDARD_RECONCILIATION。未执行 Release。gross recovery 缺 Core venue position id，生产执行仍受 R1–R5 验收限制。旧 M4 18/18、P5 10/10 仅限原专项，不能替代跨日在线验收。
- 工作区合入至 3512f98 的独立 Bar 等修改后，保留新增行情字段。当前改动按 ctp、openctp 分开跑 bash test.sh --lib --no-default-features --features SDK，各 496 通过、0 失败、15 忽略。六所报告专项各 192 组，覆盖 reconcile_fill_report、Cache 更新、撤去费率后原费用恢复和复报去重。冻结专项覆盖反向、多个工作单、部分成交和撤单释放。未改生产 adapter、依赖、上游或标准持久化机制。全量结果仅对应 ac33750。
- 锁定离线 capture lib 原厂 22/22、TTS 11/11，无 Rust warning。SimNow probe build 和隔离 loopback SDK smoke 成功，仅核哈希、版本、Init/Release。Python survey、path、commission、inventory、simnow-trial 自测、申报费 15 个分档边界、M3 shell 语法和项目布局检查通过。未做真实登录或实单演练。单步新入口仅适用于独占、已核准的样本，一次一单最多两手和一次已归属撤余。没有主动制造多笔同时挂单、拒单或高频流量。
- 下一授权仅需第一套只读观察。先查留样、确认状态和适用日结算，取得目录、当日成交量、精确费率及保证金，再按资金、交易窗口和流动性核定预算。单独批准模拟写操作、隔夜持仓与必要的结算确认后才运行对应路径。未知提交先核实，禁止自动重发清仓。第一套日终用 --day-snapshot 留完整查询。真实结算正文和标准消费者跨日回放仍待证。TTS 不重试。

### 2026-12-15 第一套只读授权执行结果

见[交易规则设计 §52](../design/ctp-exchange-rules-design.md)。本轮已用只读授权登录第一套。55 会话全部验证 query_only、零下单、无撤单及结算确认，未访问 TTS。SHFE 大目录 25 秒超时，保留失败记录，专用大查询延长截止时间后成功补查。六所同日目录、行情 849 合约，87 品种。189 个精确成交费率请求有 187 个有效、2 个空响应。按当日重读原始 capture，37/72 格 RATE_OBSERVED、35 格 NO_SAMPLE。12 次申报费查询中 IF2701 为 IF 产品级，另 11 次为空。27 个绝对保证金率及主备资金情景见 §52.3。

新确认状态查询仅报告日期 20261215，账户币种作用域未证。前日结算默认和显式账户+CNY 两次均有相同正文，片段序号全零，严格核验 BLOCKED。严格 checker 保留序列拒绝，另行报告接收顺序下的字节匹配。补充工具锁定测试原厂 22/22、TTS 11/11，原厂 build 成功，无 Rust warning。Python 普查、结算完整性与佣金自测通过。本轮改动限采集、验证及文档。

留样复核 events b2656a77b0c0，仍在交易日 20261215，m2701 今 2 昨 0，原始明细匹配、无工作单和冻结。下一次先只读 observe，Trader 日严格晚于 20261215 才可能证明日切。尚无模拟交易、撤单、隔夜新增持仓或结算确认授权。未做真实标准消费者在线验收，TTS 专项仍挂起。


### Calendar 数据源探测（2026-12-16）

从仓库根目录运行 `uv run --script tools/goldminer/calendar_probe.py --years 2025 2026 2027 --extra SHFE.au2306`。沿用 GM 本地配置，按六所逐年检查自然日覆盖和年内相邻交易日期，抓取当前期货代码及按批请求的实际月份合约时段。extra 单独检查到期合约能否查询，不代表历史时段生效日。输出目录内 summary.json 记录各项结果，原始日历、时段及筛选前代码列表分别保存。任一查询或结构检查失败返回 1。失败时仅保存 SDK 异常类型，不能直接判定权限不足。零退出仅表示所测结构一致，不能证明品种完整、节前夜盘、竞价阶段或历史有效期。探测脚本仅用于研究，未生成或发布日历。

正式 Python 生产端可独立部署，只交付候选 TOML 目录。消费端发布前必须对同一候选目录运行已有 Rust `ctp-calendar --root <目录> check`（TradingCalendar::load），缺少校验程序或校验失败不得发布。可追加 `check --coverage SHFE RB 2026-01-05 2026-12-30` 检查指定范围。加载成功不能证明外部事实完整。


### Calendar 2026 候选生成

见 tools/ctp-calendar-generator/README.md。GM 样本六所 12 个 TOML 解析相等，独立 wheel 重现，4 项离线测试通过。消费端 Rust 检查未执行（缺程序），未发布。时段依赖已审定模板。


### Calendar GM 时段生成与消费验收

Owner qcore 实测 c5ea7e7 离线无 SDK 构建 ctp-calendar 成功，六所候选 verify.sh 返回 calendar files are valid。新版改由 GM 时段生成模板，年度策略明确品种分组。6 项测试通过，隔离 wheel 无 --rules 生成 12 份 TOML 与旧候选解析相等。新版仍须单独进行 Rust 校验，未发布。


### Calendar 自动分组与 GM 导出

qcore 在 dc40a38 省略 --rules 后通过 Rust check。按实际时段分组后原始包和模拟 SDK 导出重建的 12 份文件均与 dc40a38 逐字节相同，7 项测试通过。真实在线 fetch 及新候选 Rust 验收待执行，未发布。


### Calendar 合约存续期与批量缺失诊断

Owner qcore c6247f2 实测 GM 在线导出、六所生成、Rust check 通过。INE.ec2702 批量缺失，其他 EC 月份提供品种证据。新 fetch 过滤年度不相交合约并单查批量缺项。离线 12 项测试通过，旧包重建 12 文件字节一致。旧包无挂牌日期，真实筛选和单查仍待验证。

### 2026 SO 上市边界

Owner 在 6413f9d 在线生成并通过 Rust check。gm-calendar.tar.gz SHA256 24069b122de2082e5c9dd96ca732f211fad57eb190f57836010f09f2edb808fb。1553 个入选合约，1552 个时段，INE.ec2702 单查空。78 个直接品种中只有 SO 在年度前段没有存续且返回时段的合约，缺口为上市前 206 个交易日。此前配置可加载但把全年模板应用到了上市前。

[郑商所公告转载](https://www.citicsf.com/e-futures/content/000204/826710?mobile=1)确认 SO 11 月 12 日日盘上市，当晚启动夜盘。day_session_launch 只用于已核实首日从日盘开始的夜盘品种，不自动从最早样本推断。11-12 仅日盘，11-13 交易日包含 11-12 夜盘。上市前无 assignment，按未知覆盖处理。旧包回归仅 CZCE/schedule.toml 的 SO 分配变化，13 项离线测试通过。新版候选仍须 Rust 验收，既有正式配置未改。

### SO 上市边界验收

Owner qcore 736c435 由原 GM 包生成候选，生产 ctp-calendar check 返回 calendar files are valid。合入 CZCE schedule 的 SO 分配，保留来源注释。按年度 242 日、21 品种离线比较：仅 SO 206 个上市前日期取消分配，11-12 仅日盘，11-13 起不变。Rust sessions 对未分配交易日返回 OutOfCoverage。此为源码核对，未执行逐日 Rust 查询或全量回归。


### Calendar 包集成

ctp-calendar-generator 在同一进程直接调用 GM，取消品种白名单，归档可选。14 项离线测试通过。Python 3.12 隔离 wheel 导入 gm.api，模拟六所 SDK 响应及原始生命周期包回放生成 12 份文件与 736c435 候选字节一致。旧包已筛选，真实无白名单查询及新候选 Rust 校验待执行。正式日历未改。

### Calendar generator 独立配置

Owner qcore 11e0175：18 项测试、CLI、离线 sdist/wheel 构建通过。生成器默认读取工作目录 config/goldminer.local.toml，显式 --config 优先，归档回放无需凭证；模板随 wheel 分发。本次配置变更的测试和真实在线生成待 owner 验证。

### Calendar generator 源码部署

Owner 明确不发布 wheel。uv 非打包项目，直接运行 main.py，年度策略随源码部署；移除构建及安装资源路径。锁文件和回归测试待本机验证，在线生成仍待执行。

### Calendar generator evidence-only generation validation（2026-12-17）

含 af3c2fe 的最新源码不再读取年度 policy 文件：常规夜盘由相邻交易日间隔推导（间隔中存在工作日则该交易日无夜盘，节假日首日输出无 night），年度 schedule 由 GM 合约存续区间与实际查询时段直接分组生成，未挂牌品种以 archived collection date 分类为 pending。无引用的 `policies/2026.toml` 已删除；输出仍为 planned calendar，不代表历史市场事实。

本机实际执行：`uv run --locked --offline python -m unittest discover -s tests -v` 25/25 通过；使用 19:30 采集的 `/tmp/gm-2026-20261216-193054.tar.gz`（metadata as_of 2026-12-16）离线生成六所候选，generation-report.json 仅记录 pending SHFE.CM listed_date 2026-12-18；`PATH="$PWD/target/debug:$PATH" sh tools/ctp-calendar-generator/verify.sh /tmp/calendar-mainline-check 2026` 返回 `calendar files are valid`、退出 0。生成日历六所各 242 个交易日的 night 字段与既有 config/calendar/2026.toml 逐项一致（0 差异）。schedule 差异来自 GM 证据发现的品种与存续区间（如 DCE BB/FB/RR、CZCE LR/ZC/JR/PM/RI/RS/WH、GFEX LI、SHFE WR），仍需独立核验；特别 CZCE SO 首个交易日被套用 NIGHT_2300，须按上市日盘先开始的事实人工修正为 11-12 DAY_ONLY、11-13 起夜盘。未修改或发布 config/calendar，未访问 GM 在线服务。

### Calendar generator day-session listing rule（2026-12-17）

上一轮“人工修正 SO”改为**通用规则**，不写死品种或日期：夜盘品种无法在上市日之前交易夜盘，因此当其覆盖区间起点落在生成年度内时，该首交易日用日盘模板（按值复用既有 `DAY_ONLY`，否则合成 `LAUNCH_<product>`），夜盘模板自 `next_trading_day(起点)` 起生效。核实依据：六所 2026 归档中所有 `listed_date` 落在 2026 内的合约 100% 是该所交易日，且年内挂牌的夜盘品种仅 CZCE.SO（11-12，与 CITIC/CZCE 公告一致），故该规则安全且当前只影响 SO。

本机实际执行：`uv run --locked --offline python -m unittest discover -s tests` 28/28 通过（新增 3 项：年内挂牌夜盘首日日盘、年初挂牌保持夜盘、缺交易日列表报错）；用同一归档重新生成候选，`verify.sh` 返回 `calendar files are valid`、退出 0；与上一候选逐项对比仅 CZCE/schedule.toml 的 SO 发生变化（11-12 `DAY_ONLY` 至 11-13、11-13 起 `NIGHT_2300`），其余五所 schedule 与六所年度 2026.toml 完全一致。未修改或发布 config/calendar，未访问 GM 在线服务。

### Calendar generator 上市首日覆盖边界（2026-12-17）

首日日盘规则仅适用于首段合约覆盖始于年内的品种。已有品种后续的合约证据缺口保留为未知。首日日盘分配截止于下一交易日或首段覆盖终点，以较早者为准。年内无后续交易日时使用首段覆盖终点。

`uv run --locked --offline python -m unittest discover -s tests -v` 29/29 通过。新增测试的三个子用例在 `6a9bb36` 均复现缺陷，修复后覆盖年末上市、已有品种覆盖缺口和下一交易日前到期。复用 2026-12-16 19:30 的 GM 归档，由 `6a9bb36` 与本次源码各生成一份候选。六所 12 份 TOML 和 `generation-report.json` 字节一致，待上市项仍为 SHFE.CM。Rust `verify.sh` 退出 0，`sessions CZCE SO` 确认 11-12 仅有日盘，11-13 交易日包含 11-12 自然日晚间夜盘。未访问 GM 在线服务，未发布候选。六所品种存续区间与特殊交易安排的独立核验仍待完成。

`cargo test --locked --offline --no-default-features --features <ctp|openctp> --test calendar` 分别执行，原厂 CTP 12/12、OpenCTP 12/12。未运行 `bash test.sh --full`。

### Calendar generator 验收前清理（2026-12-17）

移除无现行调用方的 `shfe.py` 及其 4 项专用测试。旧入口从上期所公告生成和发布单所年度文件，相关实现可在 `8ec9a88` 查阅。现行入口由 `main.py` 从 Goldminer 采集或回放六所候选。`verify.sh` 在缺少年度文件或 `schedule.toml` 时报告具体路径并退出 1。

以 `8ec9a88` 为基线，用同一份 2026-12-16 19:30 GM 归档在清理前后分别生成候选。12 份 TOML 和生成报告逐字节一致，完整候选通过 Rust 校验。分别在测试副本移除 `GFEX/2026.toml`、`GFEX/schedule.toml`，两次均退出 1 并报告缺件路径。`uv run --locked --offline python -m unittest discover -s tests -v` 25/25 通过，`cargo test --locked --offline --no-default-features --features <ctp|openctp> --test calendar` 分别通过 12/12。未运行全量回归或在线采集，未发布候选。正式发布仍须独立核验品种存续区间和特殊交易安排。


### CtpBar 离线实现（2026-12-18）

以 `bb82f4a` 为基线，当前实现接入 SDK 无关的 CtpBar、共享 Live/Replay 窗口、按需双发布、有界本地历史请求，以及可选的 Arrow/Catalog。验收状态、实际命令和完整证据见 [CB00–CB16](data-acceptance.md#ctpbar-离线实施与验收)。SHFE RB/HC/BU 的现有支持门禁及生产日线最终性约束继续适用。本次未采集在线行情。

### Nautilus 0.71.0 升级（2026-12-18）

以 `8678163` 为 Adapter 基线，将主工程、独立 Core 消费者和市场回放工具统一锁定至 Nautilus `930aa1a20ced4b7498718ba423657df951c94fa3`。三份锁文件的 Nautilus 来源一致，ctp2rs 锁定仍为 `f5d1e32`。兼容性边界见 [新版契约复核](../architecture/nautilus-adapter-contract-study.md#0-锁定版复核0710-930aa1a2)。

项目布局检查和 `cargo check --locked --offline --all-targets --no-default-features --features ctp,arrow,native-indicator-probe` 通过。独立 Core 消费者和市场回放均通过全目标编译检查，Core 消费者 `market-consumers` 实际运行退出 0。

普通离线回归无 SDK 65 项通过、2 项忽略，原厂 CTP 556 项通过、19 项忽略。原厂 `--startup-abort` 三个场景通过，覆盖 Owned 信号、Hosted 停止标志及启动对账超时后的 SDK Release。双 SDK 分别以 `<family>,native-indicator-probe` 运行 `actor_history_warmup_and_replay_share_native_cache_and_indicator_paths`，各 1 通过，确认历史/实时接缝上的原生 EMA 等价性。全量回归以干净的升级提交另行记录。

### Trader 启动对账合约范围（2026-12-18）

基线 `ace011c`，Nautilus `930aa1a2`。公开执行客户端处理 `LiveExecutionEngineConfig.reconciliation_instrument_ids` 传入的启动范围。按缓存提供的真实交易所和原生合约匹配订单、成交、持仓，在经济投影、Core 缓存覆盖检查和启动见证登记前筛选。账户级原生查询、交易日/会话校验、范围内费用及覆盖要求继续生效。空范围使用全账户逻辑。后续按范围查询只要求被选合约的已知见证出现在回包中。

离线执行 `python3 -u tests/regression/run-native-command-fixture.py --family <ctp|openctp> --startup-scope`，双 SDK 各 3/3 PASS。同一份模拟账户事实中，选择有费率的 rb2701 时，范围外 hc2701 的缺费成交不阻断启动，Core 仅对账 rb2701，后续私有平仓及重复回报通过；选择缺费 hc2701 或使用空范围时，启动均因缺少适用费率拒绝，Core 没有应用残缺报告。每案原生 SDK 执行 Release，报单和撤单原生入口均未进入。现有 `held_report_preserves_original_fee_and_never_infers_mixed_close_allocation` 专项增加范围内/外见证断言，双 SDK 各 1/1 PASS。证据目录 `test_data/local/evidence/validation/startup-scope.2b05n_mg`。

本次仅执行离线专项。升级后的全量回归按用户决定暂缓。

### 终态订单迟到成交重放（2026-12-18）

基线 `d4e325a`。终态本地订单首次收到可表达的迟到成交时，仍提交标准 FillReport 并使物理可平投影失效。原生身份、成交内容及会话一致且交付见证记录为 `ReportEnqueued` 时，重复回报直接结束，不重复发送报告或改变物理投影。同一 TradeID 携带冲突事实时仍拒绝，并使原可平投影失效。

以锁定依赖运行 `cargo test --locked --offline --no-default-features --features <ctp|openctp> --lib recovered_trade_cannot_bypass_a_pending_trade_identity`。修复前 CTP 1 通过、1 失败，重复回报使夹具建立的有效投影失效。修复后 CTP 和 OpenCTP 各 2/2 PASS，原 pending identity 负例继续通过。专项在可平投影层安装受控的新截面，用于隔离验证重复回报后的行为；实际原生刷新准入仍由原有订单与会话证据约束，首次迟到成交后的柜台刷新与状态回收继续待证。本轮未执行全量回归。证据目录 `test_data/local/evidence/validation/terminal-replay.v7d9qv0n`。

### CtpBar 双合约并发专项（2026-12-18）

基线 `4aca136`。CTP 与 OpenCTP 的本地 SDK 分别通过 `--md-history-overlap`，两套共 2/2 PASS。实际 LiveNode 中覆盖两个合约的标准/扩展历史请求、独立失败及重叠的原生行情回调，验证实时同源双发、Cache 和收线 OI。测量范围、日志和剩余生产负载证据见 [Data 双合约验收](data-acceptance.md#ctpbar-双合约行情与历史请求并发2026-12-18)。全量回归继续暂停。

### 启动对账恢复已撤订单的迟到全成（2026-12-18）

基线 `68104de`，Nautilus `930aa1a2`。修复前原厂 SDK fixture 复现报告投影以 `CTP conflicting terminal Core order requires separate evidence` 拒绝启动。现在对身份和订单条款已确认的 Core `Canceled` 订单，只有原生 `Filled` 与逐笔成交一致、未入账成交量精确补足 Core 剩余量且费用有依据时，MassStatus 才可交给 Core 应用这次状态推进。

双 SDK 运行 `python3 -u tests/regression/run-native-command-fixture.py --family <ctp|openctp> --canceled-fill-recovery`，各 3/3 PASS。成功场景由标准 LiveNode 推进原 ClientOrderId，保留一次成交和确切手续费，同一原生开仓成交重放后无重复入账。缺费和缺原生成交覆盖的负例保留原撤单状态，无新增持仓。各场景都验证了 SDK Release 和零原生报撤调用。原有 `all_market_external_private_fee_shares_bound_rates_without_repricing` 使用锁定依赖离线执行，双 SDK 各 1/1 PASS。证据目录 `test_data/local/evidence/validation/canceled-fill-recovery.1m_xfnhd`。

专项使用模拟会话中早于成交的费率观察。真实历史缺费、跨日恢复和生产发送仍受现有验收按项约束。全量回归继续暂停。

### 启动对账恢复已撤订单的迟到部分成交（2026-12-18）

基线 `4459dc0`。原厂 SDK 在修复前以 `CTP new queried trade conflicts with Core order` 拒绝一笔本可通过标准对账补记的部分成交。现复用迟到全成的身份、累计数量、剩余量及费用校验，也允许柜台仍报 `Canceled` 时补记由逐笔成交精确解释的累计增量。原生成交时间晚于已证撤单时间仍拒绝整批报告。

`python3 -u tests/regression/run-native-command-fixture.py --family <ctp|openctp> --canceled-fill-recovery` 双 SDK 各 5/5 PASS。两手订单补记一手后保留原 ClientOrderId 和 `Canceled`，重复原生回报未产生第二次成交或手续费。两套都拒绝执行时间晚于撤单时间的成交，且通过既有全成恢复、缺费和缺成交覆盖三案。SDK Release 与零原生报撤由每案断言确认。证据目录 `test_data/local/evidence/validation/canceled-partial-recovery.4y80m_7v`。全量回归继续暂停。

### 运行期成交查询恢复已撤订单（2026-12-18）

基线 `2e8ddb6`。修复前 CTP 夹具返回晚到的部分成交，独立报告任务以 `CTP new queried trade conflicts with Core order` 拒绝。现在同一交易日和受理窗口内，标准 `GenerateFillReports` 可为已确认归属的 `Canceled` 订单补报可验证的逐笔成交。查询保留账户、条款、剩余量及手续费检查。已有会话撤单见证时，报告还检查执行时间和累计成交量。Core 的本地撤单时间不作为柜台截止时间。

双 SDK 以锁定依赖离线运行 `python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --runtime-canceled-fill`，各 5/5 PASS。测试使用标准有界成交报告任务并由实际 ExecutionEngine 应用。两手补一手后保留 `Canceled`，一手补足后推进为 `Filled`。两案复查后均保留一笔原生 TradeID、一次手续费和一手持仓。缺少费用证据、成交晚于柜台撤单时间、成交量超过柜台撤单时的累计量三案均拒绝，Core 无新增成交或持仓。各案确认 SDK Release 和零原生报撤调用。

同次验证重跑 `--canceled-fill-recovery`，CTP 与 OpenCTP 的启动对账各 5/5 PASS。运行期结果覆盖报告任务和 Core 入账。全量回归继续暂停。证据目录 `test_data/local/evidence/validation/runtime-canceled-fill-5K1imE`。

### LiveNode 周期持仓检查补记迟到成交（2026-12-18）

基线 `80e3ed2`。用公开 CTP 执行客户端启动实际 LiveNode。启动时 Core 有两笔已撤订单，原生快照无成交和持仓。周期检查发现柜台多头两手后，LiveNode 自行发起有界成交查询。夹具返回同一合约的两笔原生成交。两手订单补一手后仍为 `Canceled`，一手订单补足后转为 `Filled`。Core 保留两个原 ClientOrderId 和两个原生 TradeID，各计入一笔成交及 3.1062 CNY 手续费，合计多头两手。

以锁定依赖离线执行 `python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --periodic-canceled-fill`，CTP 1/1 PASS，OpenCTP 1/1 PASS。各案检查一次周期差异、一次原生成交查询、一次 SDK Release 和零原生报撤调用。测试配置回看一分钟，启动对账完成 61 秒后开放周期调度，使回看窗口完整落在已观测会话内。停机保留测试持仓用于最终断言，两套均记录了两条残余持仓告警。全量回归继续暂停，实际柜台仍待验。证据目录 `test_data/local/evidence/validation/periodic-canceled-fill-yPzt5y`。

### 运行期独立持仓查询报告多空双侧（2026-12-18）

基线 `cc942c8`。修复前 CTP 单元测试复现独立查询拒绝已有多、空仓的合约。现在独立持仓查询分别返回两侧的柜台汇总量，保留原有交易日、投机属性及今昨仓字段校验，仓位 ID 和开仓均价留空。显式零仓、单侧报告与查询空结果的原有语义保持。启动 MassStatus 对无柜台仓位身份的双向持仓仍拒绝。

锁定依赖离线运行 `cargo test --locked --offline --no-default-features --features <ctp|openctp> --lib execution::reports::tests::`，双 SDK 各 12/12 PASS，覆盖双侧投影、今昨仓合计和启动拒绝。SDK 夹具通过 `--periodic-gross-position` 双 SDK 各 1/1 PASS。Core 空仓、柜台多一手空一手且双方净量均为零时，LiveNode 发起一次原生成交查询，按两笔原生 TradeID 各入账一次，最终分别保留一手多仓和空仓。既有 `--periodic-canceled-fill` 双 SDK 各 1/1 PASS。各 LiveNode 案例验证一次 SDK Release 和零原生报撤。全量回归继续暂停，实际柜台仍待验。证据目录 `test_data/local/evidence/validation/gross-position-report-jDr4rP`。

### 运行期持仓报告保留显式零仓方向（2026-12-18）

基线 `a0b8406`。修复前的 CTP 单元测试复现已观测的多仓零数量被投影为 `Flat`。运行期独立持仓报告现在保留柜台返回的每个方向，包括数量为零的方向。原生缺行仍不产生报告。启动 MassStatus 继续以单条 `Flat` 表示显式零仓，并保留已有的双向持仓限制。双 SDK 的报告模块测试各 12/12 PASS，覆盖单侧零、双侧零、一侧非零另一侧显式零、查询空结果以及启动零仓投影。

锁定依赖离线运行 `python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --periodic-zero-position`，双 SDK 各 1/1 PASS。LiveNode 首轮以两笔原生成交恢复多、空各一手。夹具收到两次 Core 持仓事件的信号后才实报双侧零仓，第二轮由 LiveNode 自动查询成交并按两个原生 TradeID 各补记一次平今成交。两笔各收取 3.1372 CNY，Core 两个原仓位均关闭，四笔成交各入账一次。既有 `--periodic-gross-position` 双 SDK 各 1/1 PASS。各案确认 SDK Release 和零原生报撤调用。实际柜台零仓行的返回范围仍待验，全量回归继续暂停。证据目录 `test_data/local/evidence/validation/directional-zero-prPJTS`。

### 私有迟到成交校验原生撤单时间（2026-12-18）

基线 `965f51a`。修复前 CTP 的两个反例均错误接受执行时间晚于撤单一秒的成交。现在普通报告路由使用同一原生订单已保留的撤单时间，退休本地订单使用终态收据里的撤单时间。只有执行时间不晚于已确认撤单时间的新增私有成交，才可继续生成标准 `FillReport`。已覆盖回报按原生身份去重。

锁定依赖离线运行 `execution::orders::tests::` 和 `execution::routing::tests::`，CTP 和 OpenCTP 各通过 8 项和 10 项，路由模块各有 1 项基准测试保持忽略。两条路由都验证了撤单前和同秒成交生成一次报告，撤单后一秒的成交没有报告及交付见证。原生 `--receipt-fill` 双 SDK 各 1/1 PASS，验证私有回报、重复回报、Core 成交应用和 SDK 释放。全量回归继续暂停。证据目录 `test_data/local/evidence/validation/private-cancel-time-WWDulO`。

### 等待成交的本地订单校验原生撤单时间（2026-12-18）

基线 `f796fa1`。两手本地订单收到柜台撤单确认时，柜台报告累计一手成交，适配器仍在等待这笔成交回报。修复前 CTP 反例复现执行时间晚于撤单一秒的成交被接受。现在本地订单使用已保留的原生撤单时间，在原生库存更新和标准事件入队前校验新增成交。

锁定依赖离线运行 `cargo test --locked --offline --no-default-features --features <ctp|openctp> --lib execution::orders::tests::`，双 SDK 各 11/11 PASS。撤单前和同秒执行的成交各交付一次 `OrderFilled`，随后交付 `OrderCanceled`。重复回报无新增事件，可平量保持一手。撤单后执行的成交在更新库存、累计成交量或交付见证前被拒绝，worker 按现有错误流程使可平量失效。原生夹具 `--command-races` 双 SDK 各 2/2 PASS。全量回归继续暂停。证据目录 `test_data/local/evidence/validation/local-fill-cancel-time-RJLZxK`。

### 成交先到时校验后续撤单时间（2026-12-19）

基线 `d8003f0`。修复前 CTP 两个反例确认，柜台撤单时间比已交付的原生成交执行时间早一秒时，本地订单和标准报告路由都接受了撤单。现在两条路径使用现有订单记录中的最晚已交付成交时间校验撤单，报告路由也从启动对账已覆盖的成交初始化该时间。普通状态更新保留这个时间，较早成交后来到达也不会使其倒退。

锁定依赖离线运行 `execution::orders::tests::` 和 `execution::routing::tests::`，CTP 与 OpenCTP 各通过 14 项和 13 项，各有 1 项路由基准测试保持忽略。双向到达、同秒撤单、正常撤单重放和较早成交乱序到达均通过。矛盾撤单没有交付或形成撤单证据，原成交保持已交付。原生 `--canceled-fill-recovery` 双 SDK 各 5/5 PASS。全量回归继续暂停。证据目录 `test_data/local/evidence/validation/cancel-after-fill-4y7XCq`。

### Core 应用撤单前的运行期成交查询（2026-12-19）

基线 `b05b570`。修复前的 CTP SDK 夹具先送达原生撤单回报，暂缓 Core 应用它，随后从独立成交查询收到一笔执行时间晚于撤单一秒的成交。Core 仍为 `Accepted` 时，旧实现错误返回了这笔成交。已知原生撤单的执行截止时间和累计成交量现在即刻约束该订单的新增独立查询成交。

锁定依赖离线执行 `python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --runtime-canceled-fill`，双 SDK 各 8/8 PASS。新增三案验证 Core 仍为 `Accepted` 时拒绝晚于撤单及超过撤单累计量的成交；同秒成交符合累计量时可正常补记，随后应用已排队的撤单，订单保留一手成交及 `Canceled` 状态。重查不增加成交、持仓或手续费。既有五案和每案的 SDK Release、零原生报撤调用检查均通过。全量回归继续暂停。证据目录 `test_data/local/evidence/validation/queued-cancel-query-itPhYa`。

### Adapter 上线审查与统一离线回归（2026-12-19）

候选提交 `e2e706f`。退役订单的晚到成交在标准报告入队后更新累计交付量，重复成交不增加数量。恢复可平量前须取得同会话、同原生委托的终态快照，累计量与已交付成交一致。独立查询和私有回报共享已验证的成交时间见证，拒绝早于已见成交的撤单。统一回归纳入两套 SDK 的启动范围、启动及运行期迟到成交、周期双向与零仓对账，以及行情与历史重叠专项。

在干净候选上离线执行 `bash test.sh --full --release`，退出码 0。顶层实际运行 14 项均成功。执行与账户 29 项成功、18 项旧恢复场景延期。CTP 与 OpenCTP 库测试各 527 通过、0 失败、21 忽略。两套 SDK 的 Redis 跨进程恢复、行情恢复及 Provider 夹具均通过。Release 多合约回放、行情和日历基准、三项持续运行、CtpBar 存储往返均通过或完成采样。兼容 mimalloc 配对基线缺失，配对性能延期。根清单 125 份文件 SHA-256 全部核验成功，证据目录 `test_data/local/evidence/validation/project.ykOSFv`。

生产报撤单、缺少真实柜台身份的启动双向持仓恢复、真实账户经济事实、交易日切换及宿主集成仍按 [上线清单](production-readiness.md) 跟踪。

### Adapter 只读端到端示例（2026-12-19）

从基线 `fc2efa0` 新增 `examples/read_only_livenode.rs`。同一标准 LiveNode 通过 Adapter 的公开 factory 加载合约、完成只读账户对账，DataActor 读取 Core 账户与合约缓存，使用 Nautilus `update_subscriptions` 请求并应用已批准的标准历史 Bar，再消费第一根晚于历史截止时间的实时 Bar 并正常停止。示例无报撤单入口。

`python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --read-only-example` 在锁定依赖下各通过两案。两套 SDK 都确认两份合约定义、一份 1,000,000 CNY 的账户报告、启动对账完成、两根历史 Bar，以及 `rb2701-XSGE.CTP` 的一根实时 Bar（收盘 3100，成交量 2 手）。要求三根历史但只收到两根时，示例退出非零且没有消费实时 Bar。两案均验证 MD 和 Trader 释放、零原生报撤调用。另通过无 SDK 示例编译和仓库布局检查。未运行全量回归或连接柜台，Capitus 未修改。证据目录 `test_data/local/evidence/validation/read-only-livenode-20261219`。

### 正式柜台只读配置入口（2026-12-19）

`ctp_livenode` 从 [正式柜台模板](../../config/test-environments/ctp-production.example.toml) 对应的私有 TOML 显式读取 Nautilus `environment`、原生 `production_mode` 和登录 `password`，使用认证时成对填写 `app_id` 与 `auth_code`。生产模板沿用默认 `ctp` 构建，正式动态库与锁定 ctp2rs 的 ABI 兼容是部署假设。实际库、前置、认证、账户绑定及终端采集由目标期货公司验收。当前示例只读。

锁定依赖运行 `python3 tests/regression/run-native-command-fixture.py --family <ctp|openctp> --read-only-example`，两套各通过六案。使用正式模板和本地夹具前置时，MD 与 Trader 构造器均收到 `true`，完成账户对账、历史预热、实时 Bar 消费及关闭。测评配置中两个构造器均收到 `false`，历史不足时正常释放原生会话并退出非零。夹具验证 MD、Trader 登录及认证请求使用 TOML 中的凭据。省略 SDK 模式、登录密码、配对认证码或传入错误类型的密码均在构造 SDK 前失败，诊断中无凭据。两套均无原生报撤调用。无 SDK 示例编译、仓库布局和日志 SHA-256 核验通过。未访问柜台，统一回归继续暂停。证据目录 `test_data/local/evidence/validation/ctp-production-20261219`。

后续修正配置入口。`ctp_livenode` 默认读取 `config/test-environments/ctp-production.local.toml`，可通过 `--config` 显式指定其他私有配置。`.example.toml` 用于初始化本地配置，示例程序和回归夹具各自读取私有 TOML。夹具在临时工作目录生成独立的本地配置，并验证缺少默认文件时在加载 SDK 前报错。上述锁定命令双 SDK 各通过七案。无 SDK 示例编译、仓库布局和日志 SHA-256 核验通过。仅生成权限为 `0600` 的本机空白配置副本，未写入真实凭据或连接柜台。证据目录 `test_data/local/evidence/validation/ctp-production-local-20261219`。

`ctp_livenode` 将 TOML 中有序的 `md_fronts` 列表交给现有行情前置选择逻辑，每个额外候选计入 LiveNode 连接期限。兼容旧的 `md_front` 单地址。交易会话按现有契约使用单个 `trader_front`。双 SDK 定向夹具均确认主行情前置登录超时后切到第二个地址，完成账户对账、预热、实时行情和停机。测评负例使用旧单地址配置，同样完成原生会话释放。两个 SDK 各七案通过，无 SDK 示例编译和仓库布局检查通过。未连接柜台，统一回归仍暂停。证据目录 `test_data/local/evidence/validation/ctp-production-fronts-20261219`。

Trader 多前置自动切换已列为待实现。默认 `ctp` 构建的 `cargo build --locked --offline --release --example ctp_livenode` 和 Release 程序 `--help` 均通过。正式柜台独立只读验收继续使用单 `trader_front`，等待认可的 MD/Trader 动态库、已填写的本地配置以及连接授权。

`ctp_livenode` 的 TOML 统一使用 `主机:端口` 填写 `md_fronts` 和 `trader_front`。示例在交给现有 Adapter 配置前补齐 `tcp://`，兼容带前缀的旧配置。CTP 和 OpenCTP 定向夹具均通过 10 案，确认无前缀地址以 TCP 格式注册到两个原生 API，主行情失败后切换到备用；旧配置可登录，非 TCP 和补全后重复的行情地址在构造 SDK 前拒绝。无 SDK 示例与仓库布局检查通过。未访问柜台，统一回归继续暂停。证据目录 `test_data/local/evidence/validation/ctp-endpoint-syntax-20261219`。

正式柜台示例的 `investor_id` 和 `native_account_id` 分别在缺省或留空时使用 `user_id`，`account_id` 缺省或留空时生成 `CTP-<user_id>`，其中大写前缀来自 Adapter 的 Nautilus venue。显式填写的值优先，原生账户绑定校验照常执行。CTP 与 OpenCTP 的 `--read-only-example` 各通过 13 案，新增覆盖缺省投资者、空资金账号、两项组合缺省，以及缺省和空串生成同一内部账户 ID。夹具匹配实际请求中的原生账号，Core 缓存确认生成的 `CTP-fixture` 账户。无 SDK 示例编译与仓库布局检查通过。未连接柜台，统一回归继续暂停。证据目录 `test_data/local/evidence/validation/ctp-account-defaults-20261219`。

### ctp2rs 0.2.0 升级 — 定向离线验证

按用户授权将 ctp2rs pin 更新到 `c116be6813aded017e155e36daf77d3dda84b33a`（0.2.0）。OpenCTP 改用上游支持的 6.7.2 binding；原厂 CTP 继续使用 6.7.13。采集器 `OrderMemo` 专项限定为 6.7.13。移除版 TTS 6.7.11 binding 已从当前入口标为历史。`test_data/local/sdk/tts/6.7.2` 内的标准 CTP SDK 仅完成版本探测和离线构建验证，不是供应方核验的 TTS SDK，未连接 TTS 前置，ABI/业务兼容性仍未验证。历史 SimNow SDK 恢复脚本仍固定使用旧版 `f5d1e32` 的已核验头文件；新版 6.7.13 库哈希相同但头文件哈希不同，文档已明确其历史范围。

本地离线测试：无 SDK、CTP 和 OpenCTP 主工程测试均通过；两套 SDK 各 527 passed / 0 failed / 21 ignored。采集器 OpenCTP 6.7.2 为 11 passed，SimNow CTP 6.7.13 为 23 passed。market-replay 与 core-consumers 独立项目 `cargo check --locked --offline --all-targets` 通过；更新后的 Python 回归定向测试 18/18 通过；布局检查通过。`cargo fmt --all -- --check` 因仓库中多处未格式化文件失败；双 feature Clippy 因现有多个未修复 lint 失败，诊断不在本次修改文件中。提交后仍需执行 `bash test.sh --full`；该项结果及最终可复现证据待补。

### 退役 mock 工厂注册程序（2026-12-20）

基线 `d4a50ea`。删除 `nautilus-ctp-compat-smoke` 二进制目标及实现。真实行情和执行工厂的注册与 LiveNode 构建由 `venue_routing` 集成测试覆盖。

`cargo build --locked --offline` 通过，Cargo 产物记录包含 Adapter 库和 `ctp-calendar`。两套 SDK 的 `cargo test --locked --offline --test integration venue_routing` 各通过 5 项，OpenCTP 使用 `--no-default-features --features openctp`。无 SDK 回归 65 项通过、2 项忽略，Cargo 报告 `nautilus-live` 和 `tempfile` 未使用依赖警告。布局与 `git diff --check` 通过。本次执行定向离线验证，未重跑全量回归或连接柜台。

### ctp-md-store 设计整理（2026-12-20）

基线 `50d797f`。[ctp-md-store](../design/ctp-md-store.md) 记录盘中行情录制、盘后第三方对账和多周期 Bar 发布、Nautilus 策略历史查询与预热。合约和周期由配置提供。整理内容包含失效与覆盖处理、版本发布、命令示例及双 SDK 离线验收计划。当前为文档交付，尚未编码或运行新功能回归。

录制设计已明确两种模式。独立录制按配置覆盖柜台可订阅的全市场行情。策略随录仅记录策略会话实际订阅的行情，在 Nautilus Core 入口前非阻塞投递到有界队列，写盘故障只影响录制覆盖。启用前须完成录制开关的同负载策略收件延迟对照，并验证队列饱和、慢盘和写盘失败下的故障隔离。此次只更新文档。

确认 `ctp-md-store` 为独立 Cargo crate，提供共用写盘 `lib` 和独立运行 `bin`，编译依赖单向指向 `nautilus_ctp`。策略宿主在构建单一 `LiveNode` 时把录制队列接到现有 CTP DataClient。具体接口及配置参数待实施阶段确定。本次同步设计文档，尚未开始编码。

确认 Live 预热与 Backtest 通过相应 CTP Adapter 入口查询 store。store 复用 Nautilus 持久化，只维护一套当前 Parquet Catalog。已收线的有效 Bar 盘中落盘后即可查询。盘后对账修正同一份数据，按次记录可逆差异，可逆序恢复对账前的结果。验收包含当日查询、断线范围、对账中断恢复与标准策略消费。本次只同步文档，未运行新功能测试。

### ctp-md-store 阶段 0：基线与接口验证

基线 `4ac4efe`，Nautilus 锁定于 `930aa1a20ced4b7498718ba423657df951c94fa3`。已同步 [阶段 0–5 开发计划](../design/ctp-md-store.md#6-开发计划与阶段验收)。核对了 Nautilus Adapter Developer Guide、`DataActor::request_bars`、DataEngine 路由和失败响应，以及官方 Parquet streaming writer。阶段 0 完成，生产代码与依赖锁未修改。

| 执行命令 | 结果 |
| --- | --- |
| `cargo test --locked --offline --no-default-features --features arrow --lib arrow_and_catalog_preserve_canonical_partitions` | 1 通过 |
| `cargo test --locked --offline --lib actor_history_warmup_and_replay_share_native_cache_and_indicator_paths` | 原厂 CTP 1 通过 |
| `cargo test --locked --offline --no-default-features --features openctp --lib actor_history_warmup_and_replay_share_native_cache_and_indicator_paths` | OpenCTP 1 通过 |

无 SDK 快照探针复用官方 writer 和 Parquet Catalog。两次写入共四条 `CtpTick`，分为两个合约分区，其中两条快照内容完全相同且接收时间相同。再次读取确认保留了重数、来源字段、可空的交易所时间和接收序号，并可跨分区按序号还原。flush 后有 Feather 暂存，成功关闭后暂存已清理。探针使用临时 JSON Arrow 列包装原有快照，生产列布局、异常退出后的恢复和带部分 Bar 的失败响应仍需相应阶段的专项验收。

探针源码、manifest、锁文件、原始输出和校验值保存在本机 `test_data/local/evidence/validation/ctp-md-store-stage0.9wL4n5/`。在仓库根目录重跑可使用 `CARGO_TARGET_DIR="$PWD/target" cargo run --locked --offline --manifest-path test_data/local/evidence/validation/ctp-md-store-stage0.9wL4n5/Cargo.toml --no-default-features --features arrow --bin stage0-recording-probe`。

双 SDK 原生夹具验收仍受既有 OpenCTP 兼容问题阻塞。先前的 `project.izHzPk` 全量回归在 OpenCTP 6.7.2 头文件下因 session/provider C++ 夹具的构造签名不匹配而失败。当前源码还保留针对 TTS 6.7.11 的运行时版本检查。两项均未在本阶段修复；以上定向用例未加载该原生夹具。本轮未复跑全量回归、未连接柜台。

### ctp-md-store 阶段 1：独立录制和盘中分钟 Bar

基线 `2e0682b`。新增独立的 [ctp-md-store crate](../../tools/ctp-md-store/Cargo.toml) 和 `record` 命令。行情侧复用只注册 CTP DataClient 的 LiveNode 和已有分钟 Bar 生成路径。后台把原始快照、标准分钟 Bar、合约定义写入同一套 Nautilus Catalog。进程运行期间可按窗口结束时间和 Bar 发布时间查询已落盘数据。

录制按合约和交易日消费。夜盘使用业务交易日。断线和重连是录制事件日志证据，进程的录制编号和接收序号用于恢复暂存批次及复原快照顺序。二者均不作为历史查询分区。一次会话中断只会影响其相应窗口。

| 定向验证 | 结果 |
| --- | --- |
| `cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml` | 原厂 CTP 3 通过。覆盖夜盘归属、同时间戳重复快照回读、进程异常退出后恢复完整批次、重启不重复导入、盘中查询和 Adapter 回放断线前后的收线。有 1 个用于注入异常退出的子进程入口，实际由恢复测试调用 |
| `cargo check --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --features openctp --all-targets` | OpenCTP 编译通过 |
| `cargo check --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --all-targets` | 无 SDK 编译通过 |
| 原厂 CTP 本地 SDK 夹具运行 `ctp-md-store record` | 2 个原生行情订阅，收到 Ctrl-C 前已有两份标准分钟 Bar 分区文件，退出后两份原始快照分区文件可用，Feather 暂存清理且录制正常封口。记录 socket 状态，零原生报撤单 |

命令输出与夹具运行记录在本机 `test_data/local/evidence/validation/ctp-md-store-stage1/`。OpenCTP 原生验收仍受阶段 0 的兼容问题阻塞。本轮采用定向验证，未运行全仓回归、未连接柜台。阶段 2 接入 Live 预热和 Backtest，标准历史请求的覆盖响应在该阶段验收。

### ctp-md-store 阶段 2：Live 预热和 Backtest

基线 `63b46c9`。宿主通过 `CtpDataClientFactory::with_history_source` 或 `CtpReplayDataClient::with_history_source` 将 `StoreHistory` 交给现有 CTP 客户端。标准历史请求和策略参数沿用 Nautilus，已有 JSON 来源和扩展 Bar 继续走原有入口。Live 读盘有界并由后台任务执行，回测沿用虚拟时钟交付。

实际消费者验证发现，锁定版 Core 用响应的 `ts_init` 范围裁剪 payload。现在由 store 按请求的窗口结束时间和可见时点选取 Bar，由 Adapter 将响应上界扩展到已选记录的实际发布时间。测试覆盖显式区间末端的晚发布 Bar、中间缺窗带部分结果、最近条数不足、请求完成后首根实时 Bar 及单次交付。

| 定向验证 | 结果 |
| --- | --- |
| `backtest_actor_reads_partial_and_complete_store_history` | 1 通过。真实 BacktestEngine 通过标准历史请求接收完整和部分响应，并以同一 Catalog 的 Bar 作为回放行情 |
| `live_and_backtest_read_the_same_store` | 1 通过。原厂 CTP 本地 SDK 夹具运行 LiveNode，再用同一 Catalog 执行 Backtest。两端验证 Bar、请求 ID、ClientId、响应完成状态与实时衔接 |
| `cargo check --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --features openctp --test history` | OpenCTP 定向编译通过 |
| `cargo check --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --lib` | 无 SDK 库编译通过 |

本机日志在 `test_data/local/evidence/validation/ctp-md-store-stage2/`。构建使用 `CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --test history -- -C link-arg=-Wl,--strip-debug`，再直接执行上述两个定向用例。OpenCTP 原生夹具兼容问题仍待处理。本轮未运行全仓回归、未连接柜台。

### ctp-md-store 阶段 3：盘后 Tick 对账和分钟 Bar 修正（2026-12-21）

基线 `6637bf9`。`ctp-md-store reconcile` 用交易日历确定上海交易日、收盘截止和可选时段，比较原生录制和归一化的参考 Tick。对照一致时保留盘中 Bar，有差异时通过 Adapter 重放原生快照，发布有证据的分钟 Bar 修正。发布记录字段级可逆差异。Store 查询可在文件安装中断时读取整批已提交数据，也可按截止时点重现修正前的结果。原生回放未覆盖的窗口保留为未决。

| 锁定依赖离线验证 | 实际结果 |
| --- | --- |
| `reconcile` 集成测试 | CTP 和 OpenCTP 各 1 通过。覆盖执行时点、对照一致、重算修改与补齐、安装中断、幂等重试、旧版本重现及已知移除的存储恢复 |
| `store` 集成测试 | CTP 和 OpenCTP 各 3 通过，无 SDK 2 通过。各有 1 个标记忽略的异常退出子进程入口，由恢复测试实际调用 |
| `history` 集成测试 | CTP 和 OpenCTP 各 1 个标准 Backtest 消费用例通过。原厂 CTP 的本地 SDK 夹具额外通过 LiveNode 与 Backtest 共用 Catalog 用例 |
| `cargo check --locked --offline --all-targets` | store crate 的 CTP、OpenCTP 和无 SDK 三种构建均通过 |

双 SDK 定向用例使用 `cargo rustc --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --features <ctp|openctp> --test <reconcile|store|history> -- -C link-arg=-Wl,--strip-debug` 构建后运行。无 SDK 使用 `cargo test --locked --offline --manifest-path tools/ctp-md-store/Cargo.toml --no-default-features --test store`。store crate 的格式、仓库布局、差异空白和本机证据哈希核验通过。证据在 `test_data/local/evidence/validation/ctp-md-store-stage3/`。

移除用例以独立夹具验证存储操作；参考源独有 Tick 或原生回放缺窗仍不足以判定原 Bar 应移除。OpenCTP 原生 LiveNode 夹具受已有 SDK 兼容问题阻塞。全仓回归、第三方实样和真实柜台测试未执行。多周期聚合与第三方实样资格在阶段 4 验收。

### ctp-md-store 阶段 4：多周期接入与实样复核（2026-12-21）

基线 `93ebf37`。独立录制可以配置标准 BarType，盘后对账可逐序列选择周期。store 复用 Adapter 交易时段计划，在历史请求中按对应周期报告缺窗，对账回放可跨过比较区间末端收完受影响的长窗口。日线以 Adapter 的标准收线规则入库，与结算最终值分开。参见 [ctp-md-store 设计](../design/ctp-md-store.md)。

| 锁定依赖离线验证 | 实际结果 |
| --- | --- |
| `reconcile` | CTP 和 OpenCTP 各 2 项通过。检查 `1m`、`5m`、`15m`、`30m`、`1-HOUR` 跨休市标签和缺窗。验证两分钟对照范围可重算其所在的五分钟 Bar，保持已有一分钟序列，以及夜盘后休市不把次日日盘纳入小时线修正范围。阶段 3 中断恢复用例继续覆盖 |
| `history` | CTP 和 OpenCTP 各 1 项标准 Backtest 消费用例通过，验证标准 `1d` 响应和已有 `1m` 预热。原厂 CTP 本地 SDK 夹具另通过 LiveNode 和 Backtest 对同一 Catalog 的标准请求 |
| `store` | CTP 和 OpenCTP 各 3 项通过，无 SDK 2 项通过。异常退出的子进程入口由恢复用例调用 |

本机证据目录 `test_data/local/evidence/validation/ctp-md-store-stage4/`。双 SDK 集成测试沿用阶段 3 的锁定离线构建方式。第三方样本使用现有 `compare_snapshots.py` 离线审计。2026-12-16 RB2701 日盘 13:30–15:00 的 GM 源标签减 500 毫秒后，双方 7,899 条和 7,899 个时间组全部匹配，退出 0。2026-12-17 业务日的夜盘样本套用同一规则，原生 10,858 条、GM 10,860 条，1,274 对有字段或标签差异，退出 1。日盘结果只支持该合约和该段已观察数据的对照，两个样本的连续覆盖均为 `NOT_ESTABLISHED`。

用已归档的上期所 2026-12-16 日统计独立复核 RB2701、RB2709。首次同时出现收盘价及结算价的帧分别于收盘后 46.301 秒及 46.554 秒接收，各自八项数值与官方参考一致，末帧也一致。原始帧 `ExchangeID` 为空，严格对照仍为 `IDENTITY_UNVERIFIED`。该事实晚于 Adapter 收线预算，日线结算最终性仍为 `NOT_ESTABLISHED`。周线入库所需的完整交易周和已确认最终日线证据待补。

OpenCTP 原生 LiveNode 夹具受既有 SDK 兼容问题阻塞。全仓回归、新下载和柜台连接未执行。

证据工具的离线回归中，Goldminer 发现 97 项，96 项通过、1 项跳过，日统计检查器 11 项通过。store 格式、布局及差异空白检查通过。

### ctp-md-store 阶段 5：策略随录（2026-12-21）

基线 `d3fd3b4`。宿主可把 `StrategyRecording` 的有界队列接到现有 CTP DataClient factory。MD worker 仅留存处于现有订阅准入范围的快照和同一生产路径收出的标准 Bar。队列首次溢出后关闭录制入口，后台提交已接纳的前缀并记录首个缺口。落盘失败由录制句柄返回，运行保留未封口。入口及停机顺序见 [ctp-md-store 设计](../design/ctp-md-store.md#55-客户端行情录制)。

| 锁定依赖离线验证 | 实际结果 |
| --- | --- |
| Native LiveNode 与 Backtest | CTP、OpenCTP 各通过关闭随录、正常写入、消费者暂停至队列饱和、磁盘写入失败四案。每案策略收到三条原始快照及同一根收盘价 3100、成交量 2 手的 Bar。正常录制另核对两个合约各三条落盘快照和一根与策略完全相同的 Bar。写失败有日志，运行未封口 |
| Adapter 准入、投影及分配 | 双 SDK 各通过准入和溢出 1 项、固定输入测量 1 项。未接纳的首帧未进入队列，溢出后策略继续收到全部已接纳投影。每个开关组合使用 2,048 个相同输入。仅 Quote 场景两侧均为零分配，含 CtpTick 场景两侧每组均为 24,576 次、2,224,128 字节，未发生重新分配 |
| Writer 与历史 | 双 SDK 的缺口日志和未封口断言各通过 1 项，标准 Backtest 历史请求各通过 1 项 |
| 无 SDK | store 集成测试 2 项通过，异常退出子进程入口由恢复用例调用，`cargo check --locked --offline --all-targets` 通过 |

固定输入的 Debug 投影测量含分配计数器，不含 Core dispatcher 和实际磁盘。原厂 CTP 的开启前后 p99 分别为 Quote 39.731 → 43.256 微秒、含 CtpTick 64.053 → 64.080 微秒。OpenCTP 分别为 49.980 → 58.482 微秒、81.436 → 100.174 微秒。双 SDK 本地 LiveNode 每案只有三条策略 CtpTick 的接收延迟样本，可复核交付，样本量不足以估计生产尾延迟。

OpenCTP 使用在锁定 6.7.2 头文件下编译的隔离 MD 夹具，适配测试构造签名并返回带 `stage5-fixture` 后缀的测试版本串。结果证明覆盖的 Adapter 路径，真实 TTS SDK、现有通用 C++ 夹具和柜台兼容性仍须独立验证。本机源码、构建及运行证据在 `test_data/local/evidence/validation/ctp-md-store-stage5/`。全仓回归、正式负载和柜台连接未执行。

### ctp-md-store 历史查询与对账解耦（2026-12-21）

基线 `2a8f6a1`。`Store::bars` 与 `StoreHistory` 复用同一个 Catalog 查询，范围按 `ts_event`、可用性按 `ts_init` 判定。查询直接读取已发布分区，涵盖从未运行对账的录制。盘后写入先固定封口的录制范围，再用暂存分区原子发布。执行时间留在对账日志中。录制同时收线的 Bar 共用相同的 `ts_init` 并写入同一文件。重算改变 Bar 时使用重算发布时点。

补齐用例从同一连续阶段的相邻实采锚点推导一个源时刻下的两条遗漏 Tick，保持重数及顺序。两条的 `ts_event` 相同，`ts_init` 均为已知源时刻后 6 毫秒。补齐输入改变了 Adapter 重算后的分钟最高价，原始快照分区仍只保存实采记录。推导字段和锚点保存在对账报告中。真实 GM 样本的完整覆盖和日终最终性仍按各自证据判定。

锁定依赖下，CTP 和 OpenCTP 的 `reconcile`、`history`、`store` 分别通过 3、1、3 项。每个 SDK 的本地 LiveNode 与 Backtest 共用 Catalog 用例另通过 1 项。无 SDK 的 store 通过 2 项。发布测试覆盖原子交换前后中断、写入侧恢复、修正后较早的 `ts_init` 和旧格式待安装事务。证据在 `test_data/local/evidence/validation/ctp-md-store-history-independence/`。本轮未执行全仓回归或连接柜台。

### ctp-md-store Tick 对账与多周期聚合拆分（2026-12-21）

基线 `08c7d85`。独立 `reconcile` 按合约、业务交易日和指定时段处理实采 Tick 与归一化的第三方 Tick。核对完成后输出最终 Tick 文件，保留实采和补齐记录的两个领域时间及顺序。存在未决差异时保留 Tick 报告，退出时没有最终文件。该命令无需指定 BarType。

`aggregate` 接受一个最终 Tick 文件和多个标准 BarType。一次 Adapter 回放生成各周期的 Bar，按序列原子发布到目标 Catalog。写入侧的暂存和恢复位于 `bar-publication/`，旧对账归档及待提交事务仍可恢复。策略仍通过标准历史请求和 store 查询消费结果。命令见 [盘后运行](../design/ctp-md-store.md#53-盘后运行)。

定向用例验证两条同源时刻的补齐 Tick 保持推导接收时间和顺序。同一文件在独立 Catalog 一次写入 `1m`、`5m`，可重复聚合。未决样本没有最终 Tick 文件，覆盖短区间时仅发布完整 Bar。Backtest 策略用标准 `request_bars` 读到独立聚合作业更新的 Bar，成交量由 2 手变为 3 手。用例还覆盖原子发布前后中断和旧格式恢复。

锁定依赖下，CTP 和 OpenCTP 的 `reconcile`、`history`、`store` 分别通过 3、1、3 项。本地 Native LiveNode 与 Backtest 共用 Catalog 的夹具用例每个 SDK 另通过 1 项。无 SDK 的 `store` 通过 2 项。三种配置的 `cargo check --locked --offline --all-targets` 通过。本轮未执行全仓回归或连接柜台。证据在 `test_data/local/evidence/validation/ctp-md-store-split-jobs/`。

### ctp-md-store 客户端录制生命周期（2026-12-21）

基线 `ac3d3d9`。宿主通过 `CtpDataClientFactory::enable_recording()` 为客户端启用录制。MD worker 管理录制的启动、前置切换、队列排空和停止，正常关机在 `LiveNode` 运行返回前完成封口。默认数据根目录沿用 `NAUTILUS_PATH`，目录按客户端 ID 区分。独立 `record --config` 保留原有调用方式。可选 `md-store` feature 让 CLI 和 Adapter 使用同一份存储实现。用法见 [客户端行情录制](../design/ctp-md-store.md#55-客户端行情录制)。

原厂 CTP 和 OpenCTP 的本地 SDK 夹具分别通过正常停止、目录打开失败、运行中写盘失败三项。正常案在 `LiveNode` 返回后核对封口、最后一条 socket 状态、两个合约各三条实采快照和一根与策略交付一致的 Bar。两个失败案均继续交付行情，写盘失败留下未封口记录。双 SDK 的 Backtest 历史查询各通过 1 项。

原厂 CTP 的录制准入与队列溢出用例和缺口日志用例各通过 1 项。锁定依赖下，`ctp-md-store` 的 CTP、OpenCTP 和无 SDK 配置均通过 `cargo check --locked --offline --all-targets`。本轮未运行全仓回归，未连接柜台。证据在 `test_data/local/evidence/validation/ctp-md-store-client-recording/`。

### ctp-md-store 采用 Nautilus Catalog 根目录（2026-12-21）

基线 `fd30798`。以 `NAUTILUS_PATH` 为数据根目录，行情位于 `catalog/`，CTP 的锁、运行日志、对账日志和暂存位于 `ctp-md-store/`。`ClientId` 写入运行日志。显式 store 同样采用这两个并列目录。

CTP 和 OpenCTP 各通过两次顺序录制及一次独立 Backtest 查询。第二次换用不同的 `ClientId`，用例从同一个 Catalog 合并查询到同合约的六条 Tick 和两根 Bar，两个运行日志分别保留各自的 ID。原厂 CTP 的 `reconcile` 和 `store` 定向用例各通过 3 项，覆盖 Tick 成品、多周期聚合、发布与录制异常恢复。CTP、OpenCTP、无 SDK 的 `cargo check --locked --offline --all-targets` 均通过。未执行全仓回归或连接柜台。证据在 `test_data/local/evidence/validation/ctp-md-store-catalog-path/`。

### ctp-md-store 统一 CtpBar 历史（2026-12-22）

基线 `64c5076`。锁定的 CTP 和 OpenCTP 行情回调结构分别提供累计成交量 `Volume` 和持仓量 `OpenInterest`。盘中录制和盘后聚合只持久化 `CtpBar`，成交量和持仓量均为必填字段。Tick 对账核对 `open_interest`，补齐记录使用第三方源经归一化的实际持仓量。

`request_bars` 在同一 CtpBar Parquet 分区只读取 OHLCV 和两个时间列，直接构造标准 `Bar`。`request_data(CtpBar::data_type(...))` 返回完整 `CtpBar`。两条路径按 `ts_event` 选窗口并按 `ts_init` 限制可用性，Live 走有界后台查询，Replay 走虚拟时钟响应。启用 `md-store` 时，Live 和 Replay 默认使用 Nautilus Catalog。JSON 历史加载与回退已移除。现行契约见 [ctp-md-store 历史接入](../design/ctp-md-store.md#4-live-预热和-backtest)。

原厂 CTP 的 `reconcile`、`history`、`store` 分别通过 3、1、3 项，隔离 SDK 的 LiveNode 与 Backtest 同库查询通过 1 项。Adapter 定向用例另通过 Arrow/Parquet 编解码 1 项、收线持仓量 6 项、Core 预热及回放 1 项、实时行情与历史查询并发 1 项。`tools/market-replay` 的锁定离线构建检查通过。证据在 `test_data/local/evidence/validation/ctp-md-store-ctp-bar/`。

OpenCTP 的 `reconcile`、`history`、`store` 分别通过 3、1、3 项，隔离 SDK 的 LiveNode 与 Backtest 同库查询通过 1 项。无 SDK 的 `store` 通过 2 项。三种构建的 `ctp-md-store` 均通过 `cargo check --locked --offline --all-targets`。原厂 CTP 的只读 LiveNode 示例首次遇到原生 MD 夹具释放超时，重跑通过全部场景，包括 Catalog 预热、预热不足拒绝和账户默认值。项目布局及定向格式检查通过。未执行全仓回归，未连接柜台。

### OpenCTP 6.7.2 ABI 与双 SDK 通用夹具对齐（2026-12-23）

基线 `a45710d5`，锁定 `ctp2rs@c116be6813aded017e155e36daf77d3dda84b33a` 不变。原厂 CTP 继续使用 6.7.13，OpenCTP 使用 6.7.2 头文件。此前 TTS 配置记录的是 ctp2rs 内的原厂 6.7.2 库（版本 `v6.7.2_20230913 10:48:10.4926`），不等同于 OpenCTP TTS。另有 ctp2rs TTS 示例库，不能仅凭路径认定与供方下载包相同。

从 [OpenCTP TTS 下载页](http://openctp.cn/TTS-CTPAPI.html) 获取 [6.7.2 下载包](http://openctp.cn/download/CTPAPI/TTS/tts_6.7.2.zip)，ZIP 完整性检查通过；实测 SHA-256 为 `2e03acaf1c608e10ae6a2ed339f884d3be3a77fb98fcd99ba50bdf4fbe2276dd`。下载使用 HTTP，该摘要记录本次获取的字节，不是供方签名或来源认证。

| Linux x86-64 库 | SHA-256 | 静态导出的工厂 |
| --- | --- | --- |
| MD | `3bad22baec4c179b66e98e59bb1c2c881f94ffc7230ba54f4fd1a7c2ed683e3c` | `CreateFtdcMdApi(char const*, bool, bool)` |
| Trader | `d941a86d5c5126dc52766e30f8a89822f198569c9d955dc67cf6cd0f1af5b` | `CreateFtdcTraderApi(char const*)` |

两库字符串均包含 `openctp-tts v6.7.2`，均导出对应 `GetApiVersion`。供方包与锁定 6.7.2 四份头文件的文本字节不同，但在同一 C++ 预处理条件下，MD（22,343 个 token）、Trader（26,446 个 token）预处理 token 序列及宏定义完全一致。以上为静态检查，不代表完整二进制 ABI、动态加载或前置连接验收。

运行时版本门禁改为 OpenCTP 明确家族前缀 `openctp-tts v6.7.2`，拒绝原厂 6.7.2、旧 TTS 6.7.11 及相近但不同版本；原厂 6.7.13 行为保持。旧 OpenCTP 回调静默期行为暂不改变，其原有证据只来自 6.7.11，不能作为 6.7.2 真实释放行为的验收。两套通用 SDK 夹具按各自锁定头文件声明生成工厂，原厂 CTP 保持 MD 四参、Trader 二参及 `production_mode` true/false 断言；OpenCTP 6.7.2 工厂无此参数，仅验证实际进入工厂的次数，不宣称向 SDK 转发了此参数。无效配置仍须在进入任一工厂前拒绝。OpenCTP 夹具版本明确标为 `openctp-tts v6.7.2_fixture`，不是实际供方库回报。

本轮云端使用锁定 commit 的两族各四份原编码头文件，逐文件核对 Git blob。Session 和 Provider 夹具各在 CTP、OpenCTP 编译通过，共 4 项；独立复验在 GCC 14.2 以原有 Python 编译入口外部注入 `-Werror`，4 项均无警告，静态符号核对均仅导出相应 ABI 的工厂，版本标签和原厂独有的模式诊断一致。Python evidence 回归以 `-W error` 运行 18 项通过，四个修改后的 Python 文件语法检查通过。独立审查确认旧日志和辅助函数没有其他仓内消费者。云端冷环境无 Rust 工具链与锁定 Cargo 缓存，Rust 版本门禁测试、Native LiveNode / Provider 业务回归、项目全量与 store 回归留待 qcore 锁定离线运行。真实 SDK 未加载，未连接真实或模拟柜台；生产发送权限不变。
