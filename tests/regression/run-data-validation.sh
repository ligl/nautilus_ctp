#!/usr/bin/env bash
# Data-only regression/evidence collection. No Trader login or order actions.
# Optional argument: an EXISTING instrument-query recording for native replay.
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
if (( $# > 1 )); then echo "Usage: bash tests/regression/run-data-validation.sh [instrument-capture]" >&2; exit 2; fi
instrument_capture="${1:-}"
if [[ -n "$instrument_capture" ]]; then
    instrument_capture="$(realpath "$instrument_capture")" || exit 2
    [[ -f "$instrument_capture" ]] || { echo "Missing instrument capture" >&2; exit 2; }
fi
for cmd in cargo rustc git python3 sha256sum; do
    command -v "$cmd" >/dev/null || { echo "Missing $cmd" >&2; exit 2; }
done
if ! git diff --quiet || ! git diff --cached --quiet; then
    echo "Commit or stash tracked changes before collecting evidence." >&2
    exit 2
fi
parent="${CTP_DATA_VALIDATION_PARENT:-$root/test_data/local/evidence/validation}"
mkdir -p "$parent" || exit 1
out="$(mktemp -d "$parent/data-validation.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target"
# Default to quiet diagnostics; an explicit caller setting takes precedence.
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn}"
semantic="$root/tests/core-consumers/Cargo.toml"
replay="$root/tools/market-replay/Cargo.toml"
{
    printf 'HEAD=%s\n' "$head"
    rustc -Vv
    cargo -V
    uname -sm
    command -v lscpu >/dev/null && lscpu
    printf 'CARGO_TARGET_DIR=%s\n' "$CARGO_TARGET_DIR"
    printf 'NAUTILUS_LOG=%s\n' "$NAUTILUS_LOG"
    printf 'CTP_TEST_RELEASE=%s\n' "$CTP_TEST_RELEASE"
    git status --porcelain
} > "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc
    local -a pipe_rc
    shift
    {
        printf '$'; printf ' %q' "$@"; printf '\n'
        "$@"
    } 2>&1 | tee "$out/$name.log"
    pipe_rc=("${PIPESTATUS[@]}")
    rc=${pipe_rc[0]}
    if (( pipe_rc[1] != 0 )); then
        echo "Cannot write evidence log: $out/$name.log" >&2
        failed=1
    fi
    printf '%s\tEXIT_%s\t%s\n' "$name" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$name" "$rc"
    if (( rc != 0 )); then failed=1; fi
}
defer() { printf '%s\t%s\t-\n' "$1" "$2" >> "$out/status.tsv"; }
run data-unit cargo test --locked --lib 'data::'
run provider-unit-ctp cargo test --locked --lib 'provider::'
run provider-unit-openctp cargo test --locked --no-default-features --features openctp --lib 'provider::'
run trader-query-unit-ctp cargo test --locked --lib 'ctp_api::trader::tests::'
run trader-query-unit-openctp cargo test --locked --no-default-features --features openctp --lib 'ctp_api::trader::tests::'
run instrument-capture-ctp cargo test --locked --example node_data_tester 'instrument_capture::tests::'
run instrument-capture-openctp cargo test --locked --no-default-features --features openctp --example node_data_tester 'instrument_capture::tests::'
run calendar-unit cargo test --locked --no-default-features --test calendar
run data-core-consumers cargo run --locked --manifest-path "$semantic" --bin market-consumers -- "$out/market-consumers.json"
run production-replay-synthetic cargo run --locked --manifest-path "$replay"
run production-replay-all-projections cargo run --locked --manifest-path "$replay" -- all-projections
profile=()
[[ "$CTP_TEST_RELEASE" == 0 ]] || profile+=(--release)
# The multi-load oracle checks correctness in either profile. Only
# Release timings are eligible for comparison with Release baselines.
run production-replay-multi-load cargo run --locked "${profile[@]}" --manifest-path "$replay" -- multi-load 12
for probe in tests/regression/test-compare-joinquant-wh6.py tests/regression/test-research-native-boundary-latency.py tests/regression/test-research-native-close-policies.py tests/regression/test-research-native-clock-offsets.py tests/regression/test-research-joinquant-boundaries.py tests/regression/test-md-failover-evidence.py tests/regression/test-data-projection-ab.py; do
    run "$(basename "$probe" .py)" python3 "$probe"
done
if [[ "$CTP_TEST_RELEASE" == 1 ]]; then
    run data-projection-benchmark cargo test --locked --release --lib 'data::tests::benchmark_data_projection_profiles' -- --ignored --nocapture --test-threads=1
    run calendar-benchmark cargo test --locked --release --no-default-features --test calendar_performance -- --ignored --nocapture --test-threads=1
    run data-projection-soak cargo test --locked --release --lib 'data::tests::soak_data_projection_state' -- --ignored --nocapture --test-threads=1
    run ctp-bar-projection-soak cargo test --locked --offline --release --lib 'data::tests::soak_ctp_bar_projection_state' -- --ignored --nocapture --test-threads=1
    run data-subscription-soak cargo test --locked --release --lib 'data::tests::soak_data_subscription_lifecycle' -- --ignored --nocapture --test-threads=1
else
    for case in data-projection-benchmark calendar-benchmark data-projection-soak ctp-bar-projection-soak data-subscription-soak; do
        defer "$case" DEFERRED_RELEASE_OPT_IN
    done
fi
if [[ -n "$instrument_capture" ]]; then
    run native-rb2701 python3 tests/regression/accept-native-rb2701.py "${profile[@]}" --instrument-capture "$instrument_capture" --output "$out/native-rb2701"
else
    defer native-rb2701 DEFERRED_EXISTING_CAPTURE
fi
defer live-md-core DEFERRED_NATIVE_MD
defer native-multi-product-periods DEFERRED_CAPTURE
defer native-faults-and-latency DEFERRED_NATIVE_MD
run storage-write cargo run --locked --manifest-path "$replay" -- storage-write "$out/market-data.json"
if [[ -f "$out/market-data.json" ]]; then
    run storage-read cargo run --locked --manifest-path "$replay" -- storage-read "$out/market-data.json"
else
    defer storage-read DEFERRED_WRITE_FAILED
fi
run ctpbar-json-write cargo run --locked --offline --manifest-path "$replay" -- ctp-bar-json-write "$out/ctp-bar.json"
if [[ -f "$out/ctp-bar.json" ]]; then
    run ctpbar-json-read cargo run --locked --offline --manifest-path "$replay" -- ctp-bar-json-read "$out/ctp-bar.json"
else
    defer ctpbar-json-read DEFERRED_WRITE_FAILED
fi
for scenario in ctp-bar-custom-only ctp-bar-paired ctp-bar-driver; do
    run "$scenario" cargo run --locked --offline --manifest-path "$replay" -- "$scenario"
done
run ctpbar-catalog-roundtrip cargo test --locked --offline --no-default-features --features arrow --lib arrow_and_catalog_preserve_canonical_partitions
defer all-projection-parquet-catalog-roundtrip DEFERRED_STORAGE_BACKEND
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
printf 'EXIT_0 is a command result, not a production-readiness claim. Deferred cases are not passed.\n'
exit "$failed"
