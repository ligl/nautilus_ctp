#!/usr/bin/env bash
# Data-only closeout. Optional existing instrument capture and CPU pin.
# No Trader login or online market endpoints.
set -u -o pipefail
export PYTHONUNBUFFERED=1
# Release-only performance evidence is opt-in, even for direct invocation.
export CTP_TEST_RELEASE="${CTP_TEST_RELEASE:-0}"
if [[ "$CTP_TEST_RELEASE" != 0 && "$CTP_TEST_RELEASE" != 1 ]]; then
    echo "CTP_TEST_RELEASE must be 0 or 1" >&2
    exit 2
fi
umask 077
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
if (( $# < 1 || $# > 3 )); then
    echo "Usage: bash tests/regression/run-data-closeout.sh CTP_HEADERS [instrument-capture] [CPU]" >&2
    exit 2
fi
headers="$(realpath "$1")" || exit 2
[[ -f "$headers/ThostFtdcMdApi.h" && -f "$headers/ThostFtdcTraderApi.h" ]] || exit 2
capture="${2:-}"
cpu="${3:-}"
if [[ -n "$capture" ]]; then
    capture="$(realpath "$capture")" || exit 2
    [[ -f "$capture" ]] || exit 2
fi
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
parent="${CTP_VALIDATION_PARENT:-$root/test_data/local/evidence/validation}"
mkdir -p "$parent" || exit 1
out="$(mktemp -d "$parent/data-closeout.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target"
printf 'HEAD=%s\nCTP_HEADERS=%s\n' "$head" "$headers" > "$out/environment.txt"
printf 'CTP_TEST_RELEASE=%s\n' "$CTP_TEST_RELEASE" >> "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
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
args=()
[[ -z "$capture" ]] || args+=("$capture")
run data-regression env CTP_DATA_VALIDATION_PARENT="$out" bash tests/regression/run-data-validation.sh "${args[@]}"
ab=(--output-parent "$out")
[[ -z "$cpu" ]] || ab+=(--cpu "$cpu")
if [[ "$CTP_TEST_RELEASE" == 1 ]]; then
    if [[ -n "${CTP_DATA_AB_BASELINE:-}" ]]; then
        run performance-ab python3 tests/regression/data-projection-ab.py --baseline "$CTP_DATA_AB_BASELINE" "${ab[@]}"
    else
        # The previous System baseline cannot compare with the new allocator.
        # Do not silently substitute a historical candidate or claim a pass.
        printf 'performance-ab\tDEFERRED_ALLOCATOR_BASELINE\t-\n' >> "$out/status.tsv"
        echo "Data A/B deferred: set CTP_DATA_AB_BASELINE to a verified compatible mimalloc commit"
    fi
else
    printf 'performance-ab\tDEFERRED_RELEASE_OPT_IN\t-\n' >> "$out/status.tsv"
fi
if run native-build cargo build --locked --example node_data_tester --no-default-features --features ctp; then
    run native-delivery-timing python3 tests/regression/tts-front-faults.py md-live-recovery-fixture "$out/native-delivery.native.log" --headers "$headers"
else
    printf 'native-delivery-timing\tDEFERRED_BUILD_FAILED\t-\n' >> "$out/status.tsv"
fi
printf 'real-independent-fronts\tDEFERRED_NATIVE_MARKET\t-\nreal-multi-product-oracle\tDEFERRED_CAPTURE\t-\nreal-native-latency\tDEFERRED_NATIVE_MARKET\t-\nall-projection-parquet-catalog-roundtrip\tDEFERRED_STORAGE_BACKEND\t-\n' >> "$out/status.tsv"
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
printf 'Performance EXIT_0 means measured, not accepted. Deferred cases are not passed.\n'
exit "$failed"
