# Trader R1 implementation checkpoint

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
