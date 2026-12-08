#!/usr/bin/env bash
# D1 local Rust regression collection. No SDK, live accounts, or native order modes.
# Invocation from any directory: bash validation-probes/run-d1-local.sh
# D1_OFFLINE=1 uses cached Cargo dependencies only.
set -u -o pipefail

root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
for command in cargo rustc timeout sha256sum; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$command" >&2
        exit 2
    fi
done

mkdir -p "$root/target/validation" || exit 1
out="$(mktemp -d "$root/target/validation/d1-local.XXXXXX")" || exit 1
# Use one explicit target directory; independent SDK builds remain separate.
export CARGO_TARGET_DIR="$root/target"
# Default to quiet diagnostics; an explicit caller setting takes precedence.
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
cargo_flags=(--locked)
if [[ "${D1_OFFLINE:-0}" == 1 ]]; then cargo_flags+=(--offline); fi
semantic="$root/validation-probes/semantic-probe/Cargo.toml"
fixture="$root/docs/validation/fixtures"
bin="$CARGO_TARGET_DIR/debug"
failed=0
skipped=0
{
    git rev-parse HEAD
    git status --porcelain
    rustc -Vv
    cargo -V
    uname -sm
    printf 'CARGO_TARGET_DIR=%s\nCARGO_BUILD_JOBS=%s\n' "$CARGO_TARGET_DIR" "$CARGO_BUILD_JOBS"
    printf 'NAUTILUS_LOG=%s\n' "$NAUTILUS_LOG"
    printf 'Cargo flags: %s\n' "${cargo_flags[*]}"
} > "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
# Record evidence; EXIT_0 is not an acceptance verdict.
run() {
    local name="$1" rc
    shift
    {
        printf '$'
        printf ' %q' "$@"
        printf '\n'
        "$@"
    } > "$out/$name.log" 2>&1
    rc=$?
    printf '%s\tEXIT_%s\t%s\n' "$name" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$name" "$rc"
    if (( rc != 0 )); then failed=1; fi
    return "$rc"
}
skip() {
    printf '%s\tNOT_RUN_BUILD_FAILED\t-\n' "$1" >> "$out/status.tsv"
    skipped=1
}
if ! git diff --quiet || ! git diff --cached --quiet; then
    printf 'Tracked working tree differs from HEAD; evidence cannot be attributed to HEAD alone. Commit or stash tracked changes before running.\n' >&2
    printf 'Evidence directory: %s\n' "$out" >&2
    exit 2
fi

# Root no-SDK tests include ctp_trade_matching; do not run it twice.
run root-no-sdk cargo test "${cargo_flags[@]}" --no-default-features
for target in provider-account v3-evidence ctp-close-reconstruction; do
    run "unit-$target" cargo test "${cargo_flags[@]}" --manifest-path "$semantic" --bin "$target"
done
provider_cases=(
    route inflight accepted-stale accepted-reflected equity
    two-accounts two-accounts-low ambiguous-accounts
    metadata-ready late-definition mass-none
    application-complete application-filtered application-disabled application-claim
    runtime-declined runtime-fill-retry retained-submission
    gate-current gate-old-generation gate-old-revision
)

# Compile each targeted binary once, sharing Cargo's incremental artifacts.
# A failing target must not suppress independent evidence or run stale binaries.
build() {
    run "build-$1" cargo build "${cargo_flags[@]}" --manifest-path "$semantic" --bin "$1"
}
if build provider-account; then
    for case in "${provider_cases[@]}"; do
        run "provider-$case" timeout 40s "$bin/provider-account" "$case" "$out/provider-$case.json"
    done
else
    for case in "${provider_cases[@]}"; do skip "provider-$case"; done
fi
if build market-consumers; then
    run market-consumers timeout 60s "$bin/market-consumers" "$out/market-consumers.json"
else skip market-consumers; fi
if build ctp-close-reconstruction; then
    run close-reconstruction timeout 60s "$bin/ctp-close-reconstruction" \
        "$fixture/close-reconstruction.json" "$out/close-reconstruction.json"
else skip close-reconstruction; fi
if build durable-intent; then
    run durable-intent timeout 60s "$bin/durable-intent" "$out/intent-run" "$out/durable-intent.json"
else skip durable-intent; fi
build v3-evidence
if build funds-fees; then
    run funds-fees timeout 180s "$bin/funds-fees" "$fixture/funds-fees.json" "$out/funds-fees.json"
    run fee-correction timeout 180s "$bin/funds-fees" "$fixture/fee-correction.json" "$out/fee-correction.json"
else skip funds-fees; skip fee-correction; fi
if build accepted-recovery; then
    run accepted-recovery timeout 180s "$bin/accepted-recovery" \
        "$fixture/accepted-recovery.json" "$out/accepted-run" "$out/accepted-recovery.json"
else skip accepted-recovery; fi
if build submit-gate; then
    run submit-gate timeout 300s "$bin/submit-gate" \
        "$fixture/submit-gate.json" "$out/gate-run" "$out/submit-gate.json"
else skip submit-gate; fi
if build fee-history; then
    run fee-history timeout 120s "$bin/fee-history" \
        "$fixture/fee-history.json" "$out/fee-history-run" "$out/fee-history.json"
else skip fee-history; fi
# Independent historical and native captures need their own inputs/SDK profiles.
printf '%s\t%s\t-\n' \
    session-backtest DEFERRED_SEPARATE_FEATURE \
    persistence-probe DEFERRED_EXTERNAL_SERVICE \
    sdk-builds DEFERRED_SDK_ENVIRONMENT \
    v3-native-captures DEFERRED_CAPTURE_INPUT \
    v4-native-recovery DEFERRED_AUTHORIZED_SIMULATION >> "$out/status.tsv"

# Detect source edits during execution. Never associate mixed-source evidence with a clean HEAD.
if ! git diff --quiet || ! git diff --cached --quiet || \
    [[ "$(git rev-parse HEAD)" != "$(head -n 1 "$out/environment.txt")" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(
    cd "$out" || exit 1
    find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum
) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
printf 'Inspect all JSON verdicts and logs. EXIT_0 does not establish production readiness.\n'
if (( failed || skipped )); then exit 1; fi
