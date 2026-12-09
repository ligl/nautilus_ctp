#!/usr/bin/env bash
# Offline dual-ABI account regression and controlled native Trader fixtures.
# No actual broker connection or settlement confirmation; sends only to the compiled local SDK fixture.
set -u -o pipefail
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
if (( $# != 2 )); then echo "Usage: bash validation-probes/run-execution-account-validation.sh CTP_HEADERS OPENCTP_HEADERS" >&2; exit 2; fi
ctp="$(realpath "$1")" || exit 2
openctp="$(realpath "$2")" || exit 2
for headers in "$ctp" "$openctp"; do
    [[ -f "$headers/ThostFtdcMdApi.h" && -f "$headers/ThostFtdcTraderApi.h" ]] || { echo "Missing SDK headers: $headers" >&2; exit 2; }
done
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
mkdir -p target/validation || exit 1
out="$(mktemp -d "$root/target/validation/execution-account.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target"
export NAUTILUS_LOG="stdout=Info;is_colored=false"
printf 'HEAD=%s\nCTP_HEADERS=%s\nOPENCTP_HEADERS=%s\n' "$head" "$ctp" "$openctp" > "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc
    shift
    "$@" > "$out/$name.log" 2>&1
    rc=$?
    printf '%s\tEXIT_%s\t%s\n' "$name" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$name" "$rc"
    if (( rc != 0 )); then failed=1; fi
    return "$rc"
}
run verifier python3 validation-probes/test-md-failover-evidence.py
for family in ctp openctp; do
    headers="$ctp"
    [[ "$family" != openctp ]] || headers="$openctp"
    run "$family-unit" cargo test --locked --no-default-features --features "$family"
    run "$family-native-commands" python3 validation-probes/run-native-command-fixture.py --headers "$headers" --family "$family"
    if run "$family-build" cargo build --locked --example node_data_tester --no-default-features --features "$family"; then
        for case in trader-empty trader-fills trader-fills-overnight trader-fills-multi trader-fills-detail-mismatch trader-fills-private-trade trader-fills-private-live trader-fills-command-replies trader-fills-stop-during-recovery trader-rates trader-rates-wrong-scope; do
            run "$family-$case" python3 validation-probes/tts-front-faults.py "$case" "$out/$family-$case.native.log" --headers "$headers"
        done
    else
        for case in trader-empty trader-fills trader-fills-overnight trader-fills-multi trader-fills-detail-mismatch trader-fills-private-trade trader-fills-private-live trader-fills-command-replies trader-fills-stop-during-recovery trader-rates trader-rates-wrong-scope; do
            printf '%s-%s\tDEFERRED_BUILD_FAILED\t-\n' "$family" "$case" >> "$out/status.tsv"
        done
    fi
done
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
exit "$failed"
