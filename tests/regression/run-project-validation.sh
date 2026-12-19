#!/usr/bin/env bash
# S closeout: current offline production regressions and controlled SDK fixtures.
# No broker login, real market connection, or real order submission.
set -u -o pipefail
export PYTHONUNBUFFERED=1
# Release-only performance evidence is opt-in, even for direct invocation.
export CTP_TEST_RELEASE="${CTP_TEST_RELEASE:-0}"
if [[ "$CTP_TEST_RELEASE" != 0 && "$CTP_TEST_RELEASE" != 1 ]]; then
    echo "CTP_TEST_RELEASE must be 0 or 1" >&2
    exit 2
fi
umask 077
if (( $# > 4 )); then
    echo "Usage: $0 [CTP_HEADERS [OPENCTP_HEADERS [instrument-capture [CPU]]]]" >&2
    exit 2
fi
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
# Resolve explicit paths before changing directories, preserving caller-relative paths.
ctp_override="${1:-${HEADERS_CTP:-}}"
openctp_override="${2:-${HEADERS_OPENCTP:-}}"
capture="${3:-}"
cpu="${4:-}"
if [[ -n "$capture" ]]; then
    capture="$(realpath "$capture")" || exit 2
    [[ -f "$capture" ]] || exit 2
fi
# Read the same immutable SDK dependency revision as the production adapter.
pin="$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["dependencies"]["ctp2rs"]["rev"])' "$root/Cargo.toml")" || exit 2
resolve_headers() {
    local family="$1" override="$2" relative="$3" checkout revision candidate
    local cache="${CARGO_HOME:-$HOME/.cargo}/git/checkouts"
    local -a matches=()
    if [[ -n "$override" ]]; then
        candidate="$(realpath "$override")" || return 2
        if [[ ! -f "$candidate/ThostFtdcMdApi.h" || ! -f "$candidate/ThostFtdcTraderApi.h" ]]; then
            echo "Missing $family SDK headers: $candidate" >&2
            return 2
        fi
        printf '%s\n' "$candidate"
        return
    fi
    for checkout in "$cache"/ctp2rs-*/"${pin:0:7}"*; do
        [[ -d "$checkout" ]] || continue
        revision="$(git -C "$checkout" rev-parse --verify HEAD 2>/dev/null)" || continue
        [[ "$revision" == "$pin" ]] || continue
        candidate="$checkout/$relative"
        [[ -f "$candidate/ThostFtdcMdApi.h" && -f "$candidate/ThostFtdcTraderApi.h" ]] || continue
        matches+=("$(realpath "$candidate")")
    done
    if (( ${#matches[@]} != 1 )); then
        echo "Cannot uniquely locate $family SDK headers in $cache at ctp2rs $pin (found ${#matches[@]})." >&2
        echo "Fetch the locked Cargo dependencies or pass the $family header directory explicitly." >&2
        return 2
    fi
    printf '%s\n' "${matches[0]}"
}
ctp="$(resolve_headers CTP "$ctp_override" 'ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64')" || exit 2
openctp="$(resolve_headers OpenCTP "$openctp_override" 'ctp-dyn/api/ctp/v6.7.11/v6.7.11_20250617_api_traderapi_se_linux64')" || exit 2
printf 'CTP_HEADERS=%s\nOPENCTP_HEADERS=%s\n' "$ctp" "$openctp"
cd "$root" || exit 1
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
mkdir -p test_data/local/evidence/validation || exit 1
out="$(mktemp -d "$root/test_data/local/evidence/validation/project.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CTP_VALIDATION_PARENT="$out"
export CARGO_TARGET_DIR="$root/target"
export CARGO_TERM_COLOR=never
printf 'HEAD=%s\nCTP_HEADERS=%s\nOPENCTP_HEADERS=%s\nINSTRUMENT_CAPTURE=%s\nCPU=%s\n' "$head" "$ctp" "$openctp" "$capture" "$cpu" > "$out/environment.txt"
printf 'CTP_TEST_RELEASE=%s\n' "$CTP_TEST_RELEASE" >> "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
cargo -V >> "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc
    local -a pipe_rc
    shift
    printf 'Running %s\n' "$name"
    "$@" 2>&1 | tee "$out/$name.log"
    pipe_rc=("${PIPESTATUS[@]}")
    rc=${pipe_rc[0]}
    if (( pipe_rc[1] != 0 )); then
        echo "Cannot write evidence log: $out/$name.log" >&2
        failed=1
    fi
    printf '%s\tEXIT_%s\t%s\n' "$name" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$name" "$rc"
    if (( rc != 0 )); then failed=1; fi
    return "$rc"
}
defer() { printf '%s\t%s\t-\n' "$1" "$2" >> "$out/status.tsv"; }
run layout python3 tests/regression/check-project-layout.py
run no-sdk cargo test --locked --no-default-features
run ab-verifier python3 tests/regression/test-data-projection-ab.py
run execution-account bash tests/regression/run-execution-account-validation.sh "$ctp" "$openctp"
run md-recovery bash tests/regression/run-md-recovery-validation.sh "$ctp" "$openctp"
for family in ctp openctp; do
    headers="$ctp"
    [[ "$family" != openctp ]] || headers="$openctp"
    run "$family-md-history-overlap" python3 tests/regression/run-native-command-fixture.py --headers "$headers" --family "$family" --md-history-overlap
    if run "$family-provider-build" cargo build --locked --example instrument_provider_fixture --no-default-features --features "$family"; then
        run "$family-provider-lifecycle" python3 tests/regression/test-instrument-provider-native.py "$out/$family-provider-lifecycle.native.log" --headers "$headers" --family "$family"
        run "$family-provider-discovery" python3 tests/regression/test-instrument-provider-native.py "$out/$family-provider-discovery.native.log" --headers "$headers" --family "$family" --discovery
    else
        defer "$family-provider-lifecycle" DEFERRED_BUILD_FAILED
        defer "$family-provider-discovery" DEFERRED_BUILD_FAILED
    fi
done
run data-closeout bash tests/regression/run-data-closeout.sh "$ctp" "$capture" "$cpu"
defer native-evidence-intake DEFERRED_EXISTING_CAPTURE
defer real-native-market DEFERRED_EXTERNAL_ENVIRONMENT
defer historical-research DEFERRED_NOT_CURRENT_ACCEPTANCE
defer standard-execution-reconciliation DEFERRED_R1_R5
defer execution-history-recovery DEFERRED_ORIGINAL_IDENTITY_AND_FEE
defer execution-gross-recovery BLOCKED_CORE_NO_VENUE_POSITION_ID
defer execution-nonempty-send DEFERRED_NATIVE_BASELINE_AND_OWNERSHIP
defer execution-safe-retirement DEFERRED_LATE_CALLBACK_COVERAGE
defer execution-rollover DEFERRED_NATIVE_EVIDENCE
defer execution-long-session-performance DEFERRED_BENCHMARK
defer production-execution BLOCKED_R1_R5_ACCEPTANCE
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    defer source-integrity CHANGED_DURING_RUN
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
printf '\nNested status reports:\n'
find "$out" -mindepth 2 -name status.tsv -type f -print | sort
printf 'Release performance enabled: %s. Deferred cases are not passed.\n' "$CTP_TEST_RELEASE"
exit "$failed"
