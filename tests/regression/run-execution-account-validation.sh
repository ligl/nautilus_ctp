#!/usr/bin/env bash
# Offline dual-ABI account regression and controlled native Trader fixtures.
# No actual broker connection or settlement confirmation; sends only to the compiled local SDK fixture.
set -u -o pipefail
export PYTHONUNBUFFERED=1
umask 077
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
if (( $# != 2 )) || [[ -z "$1" || -z "$2" ]]; then
    echo "Usage: bash tests/regression/run-execution-account-validation.sh CTP_HEADERS OPENCTP_HEADERS (both paths must be nonempty)" >&2
    exit 2
fi
ctp="$(realpath "$1")" || exit 2
openctp="$(realpath "$2")" || exit 2
for headers in "$ctp" "$openctp"; do
    [[ -f "$headers/ThostFtdcMdApi.h" && -f "$headers/ThostFtdcTraderApi.h" ]] || { echo "Missing SDK headers: $headers" >&2; exit 2; }
done
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
parent="${CTP_VALIDATION_PARENT:-$root/test_data/local/evidence/validation}"
mkdir -p "$parent" || exit 1
out="$(mktemp -d "$parent/execution-account.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target"
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn;is_colored=false}"
# Treat rustc warnings as errors without discarding caller flags.
# Cargo gives encoded flags precedence over RUSTFLAGS.
export CARGO_TERM_COLOR=never
# Validation must not depend on a potentially corrupt incremental dep graph.
# Keep normal Cargo dependency caching; do not change development profiles.
export CARGO_INCREMENTAL=0
if [[ -v CARGO_ENCODED_RUSTFLAGS ]]; then
    if [[ -n "$CARGO_ENCODED_RUSTFLAGS" ]]; then
        export CARGO_ENCODED_RUSTFLAGS="$CARGO_ENCODED_RUSTFLAGS"$'\x1f'"-Dwarnings"
    else
        export CARGO_ENCODED_RUSTFLAGS="-Dwarnings"
    fi
else
    export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Dwarnings"
fi
printf 'HEAD=%s\nCTP_HEADERS=%s\nOPENCTP_HEADERS=%s\n' "$head" "$ctp" "$openctp" > "$out/environment.txt"
rustc -Vv >> "$out/environment.txt" 2>&1
printf 'RUST_WARNING_POLICY=-Dwarnings\nCARGO_INCREMENTAL=%s\n' "$CARGO_INCREMENTAL" >> "$out/environment.txt"
printf 'case\tstatus\texit\n' > "$out/status.tsv"
failed=0
run() {
    local name="$1" rc state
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
    state="EXIT_$rc"
    case "$name" in
        *-unit|*-build|*-native-commands|*-core-persistence|*-read-only-example|*-startup-scope|*-canceled-fill-recovery|*-runtime-canceled-fill|*-periodic-*-position|*-periodic-canceled-fill)
            # Catch Cargo/build-script/C++ diagnostics outside rustc lint
            # control. Keep actual command exit unchanged in status.tsv.
            if grep -E '^warning(:|\[)|: warning:' "$out/$name.log" > "$out/$name.warnings"; then
                if (( rc == 0 )); then state="WARNINGS"; fi
                failed=1
            elif [[ $? != 1 ]]; then
                state="WARNING_CHECK_FAILED"
                failed=1
            else
                rm -f "$out/$name.warnings"
            fi
            ;;
    esac
    printf '%s\t%s\t%s\n' "$name" "$state" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s status=%s\n' "$name" "$rc" "$state"
    if (( rc != 0 )); then failed=1; fi
    # Distinguish validation failure from actual command exit code.
    [[ "$state" == EXIT_0 ]]
}
run verifier python3 tests/regression/test-md-failover-evidence.py
for family in ctp openctp; do
    headers="$ctp"
    [[ "$family" != openctp ]] || headers="$openctp"
    run "$family-unit" cargo test --locked --no-default-features --features "$family"
    run "$family-read-only-example" env NAUTILUS_LOG='stdout=Info;is_colored=false' \
        python3 tests/regression/run-native-command-fixture.py --headers "$headers" --family "$family" --read-only-example
    run "$family-native-commands" python3 tests/regression/run-native-command-fixture.py --headers "$headers" --family "$family"
    for suite in startup-scope canceled-fill-recovery runtime-canceled-fill periodic-canceled-fill periodic-gross-position periodic-zero-position; do
        run "$family-$suite" python3 tests/regression/run-native-command-fixture.py --headers "$headers" --family "$family" "--$suite"
    done
    if run "$family-build" cargo build --locked --example node_data_tester --no-default-features --features "$family"; then
        for case in trader-empty trader-rates trader-rates-wrong-scope trader-nonempty-rejected; do
            run "$family-$case" python3 tests/regression/tts-front-faults.py "$case" "$out/$family-$case.native.log" --headers "$headers"
        done
    else
        for case in trader-empty trader-rates trader-rates-wrong-scope trader-nonempty-rejected; do
            printf '%s-%s\tDEFERRED_BUILD_FAILED\t-\n' "$family" "$case" >> "$out/status.tsv"
        done
    fi
    # Standard two-process recovery, not the removed identity-store probe.
    # The test starts a dedicated loopback Redis; absence is explicitly deferred.
    if command -v redis-server >/dev/null 2>&1; then
        run "$family-core-persistence" python3 tests/regression/run-native-command-fixture.py --headers "$headers" --family "$family" --persistence
    else
        printf '%s-%s\tDEFERRED_REDIS_UNAVAILABLE\t-\n' "$family" core-persistence >> "$out/status.tsv"
    fi
    # These entries describe the retired recovery protocol. Standard consumer
    # coverage is recorded under the native, reconciliation and persistence suites above.
    for case in trader-fills trader-fills-overnight trader-fills-multi trader-fills-detail-mismatch trader-fills-private-live trader-fills-command-replies trader-fills-stop-during-recovery trader-fills-new-order trader-fills-private-trade; do
        printf '%s-%s\tDEFERRED_STANDARD_RECONCILIATION\t-\n' "$family" "$case" >> "$out/status.tsv"
    done
done
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
exit "$failed"
