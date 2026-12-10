#!/usr/bin/env bash
# R1.0 cleanup-only validation. Does not certify R1 execution or recovery.
set -u -o pipefail
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
if (( $# != 2 )) || [[ -z "$1" || -z "$2" ]]; then
    echo "Usage: bash validation-probes/run-trader-r1-cleanup-validation.sh CTP_HEADERS OPENCTP_HEADERS" >&2
    exit 2
fi
ctp="$(realpath "$1")" || exit 2
openctp="$(realpath "$2")" || exit 2
for headers in "$ctp" "$openctp"; do
    [[ -f "$headers/ThostFtdcTraderApi.h" && -f "$headers/ThostFtdcMdApi.h" ]] || { echo "Missing SDK headers: $headers" >&2; exit 2; }
done
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
mkdir -p target/validation || exit 1
out="$(mktemp -d "$root/target/validation/trader-r1-cleanup.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target" CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0
if [[ -v CARGO_ENCODED_RUSTFLAGS ]]; then
    if [[ -n "$CARGO_ENCODED_RUSTFLAGS" ]]; then
        export CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS"$'\x1f'"-Dwarnings"
    else
        export CARGO_ENCODED_RUSTFLAGS="-Dwarnings"
    fi
else
    export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Dwarnings"
fi
printf 'HEAD=%s\nCTP_HEADERS=%s\nOPENCTP_HEADERS=%s\nSCOPE=R1.0_CLEANUP_ONLY\n' "$head" "$ctp" "$openctp" > "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc state
    shift
    "$@" > "$out/$name.log" 2>&1
    rc=$?
    state="EXIT_$rc"
    if grep -E '^warning(:|\[)|: warning:' "$out/$name.log" > "$out/$name.warnings"; then
        if (( rc == 0 )); then state=WARNINGS; fi
        failed=1
    elif [[ $? != 1 ]]; then
        state=WARNING_CHECK_FAILED
        failed=1
    else
        rm -f "$out/$name.warnings"
    fi
    printf '%s\t%s\t%s\n' "$name" "$state" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s status=%s\n' "$name" "$rc" "$state"
    if (( rc != 0 )); then failed=1; fi
    [[ "$state" == EXIT_0 ]]
}
for family in ctp openctp; do
    headers="$ctp"
    [[ "$family" != openctp ]] || headers="$openctp"
    run "$family-unit" cargo test --locked --no-default-features --features "$family"
    run "$family-build" cargo build --locked --example node_data_tester --no-default-features --features "$family"
    run "$family-cleanup-fixture" python3 validation-probes/run-trader-r1-cleanup-fixture.py --headers "$headers" --family "$family"
done
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
exit "$failed"
