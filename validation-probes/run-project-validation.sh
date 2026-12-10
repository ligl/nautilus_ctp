#!/usr/bin/env bash
# S closeout: current offline production regressions and controlled SDK fixtures.
# No broker login, real market connection, or real order submission.
set -u -o pipefail
umask 077
if (( $# < 2 || $# > 4 )) || [[ -z "$1" || -z "$2" ]]; then
    echo "Usage: bash validation-probes/run-project-validation.sh CTP_HEADERS OPENCTP_HEADERS [instrument-capture] [CPU]" >&2
    exit 2
fi
ctp="$(realpath "$1")" || exit 2
openctp="$(realpath "$2")" || exit 2
capture="${3:-}"
cpu="${4:-}"
if [[ -n "$capture" ]]; then
    capture="$(realpath "$capture")" || exit 2
    [[ -f "$capture" ]] || exit 2
fi
for headers in "$ctp" "$openctp"; do
    [[ -f "$headers/ThostFtdcMdApi.h" && -f "$headers/ThostFtdcTraderApi.h" ]] || { echo "Missing SDK headers: $headers" >&2; exit 2; }
done
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
mkdir -p target/validation || exit 1
out="$(mktemp -d "$root/target/validation/project.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CTP_VALIDATION_PARENT="$out"
export CARGO_TARGET_DIR="$root/target"
export CARGO_TERM_COLOR=never
printf 'HEAD=%s\nCTP_HEADERS=%s\nOPENCTP_HEADERS=%s\nINSTRUMENT_CAPTURE=%s\nCPU=%s\n' "$head" "$ctp" "$openctp" "$capture" "$cpu" > "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
cargo -V >> "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc
    shift
    printf 'Running %s\n' "$name"
    "$@" > "$out/$name.log" 2>&1
    rc=$?
    printf '%s\tEXIT_%s\t%s\n' "$name" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$name" "$rc"
    if (( rc != 0 )); then failed=1; fi
    return "$rc"
}
defer() { printf '%s\t%s\t-\n' "$1" "$2" >> "$out/status.tsv"; }
run layout python3 validation-probes/check-project-layout.py
run no-sdk cargo test --locked --no-default-features
run ab-verifier python3 validation-probes/test-data-projection-ab.py
run execution-account bash validation-probes/run-execution-account-validation.sh "$ctp" "$openctp"
run md-recovery bash validation-probes/run-md-recovery-validation.sh "$ctp" "$openctp"
for family in ctp openctp; do
    headers="$ctp"
    [[ "$family" != openctp ]] || headers="$openctp"
    if run "$family-provider-build" cargo build --locked --example instrument_provider_fixture --no-default-features --features "$family"; then
        run "$family-provider-lifecycle" python3 validation-probes/test-instrument-provider-native.py "$out/$family-provider-lifecycle.native.log" --headers "$headers" --family "$family"
        run "$family-provider-discovery" python3 validation-probes/test-instrument-provider-native.py "$out/$family-provider-discovery.native.log" --headers "$headers" --family "$family" --discovery
    else
        defer "$family-provider-lifecycle" DEFERRED_BUILD_FAILED
        defer "$family-provider-discovery" DEFERRED_BUILD_FAILED
    fi
done
run data-closeout bash validation-probes/run-data-closeout.sh "$ctp" "$capture" "$cpu"
defer native-evidence-intake DEFERRED_EXISTING_CAPTURE
defer real-native-market DEFERRED_EXTERNAL_ENVIRONMENT
defer historical-research DEFERRED_NOT_CURRENT_ACCEPTANCE
defer standard-execution-reconciliation DEFERRED_R1_R5
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    defer source-integrity CHANGED_DURING_RUN
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
printf '\nNested status reports:\n'
find "$out" -mindepth 2 -name status.tsv -type f -print | sort
printf 'Performance requires review. Deferred cases are not passed.\n'
exit "$failed"
