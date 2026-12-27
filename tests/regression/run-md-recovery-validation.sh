#!/usr/bin/env bash
# Offline official CTP MD regression and native fixture evidence. No Trader login.
set -u -o pipefail
export PYTHONUNBUFFERED=1
umask 077
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
cd "$root" || exit 1
if (( $# != 1 )); then echo "Usage: bash tests/regression/run-md-recovery-validation.sh CTP_HEADERS" >&2; exit 2; fi
ctp="$(realpath "$1")" || exit 2
[[ -f "$ctp/ThostFtdcMdApi.h" && -f "$ctp/ThostFtdcTraderApi.h" ]] || { echo "Missing SDK headers: $ctp" >&2; exit 2; }
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
parent="${CTP_VALIDATION_PARENT:-$root/test_data/local/evidence/validation}"
mkdir -p "$parent" || exit 1
out="$(mktemp -d "$parent/md-recovery.XXXXXX")" || exit 1
head="$(git rev-parse HEAD)" || exit 1
export CARGO_TARGET_DIR="$root/target"
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn;is_colored=false}"
printf 'HEAD=%s\nCTP_HEADERS=%s\n' "$head" "$ctp" > "$out/environment.txt"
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
run verifier python3 tests/regression/test-md-failover-evidence.py
run ctp-unit cargo test --locked --no-default-features --features ctp
if run ctp-build cargo build --locked --example node_data_tester --no-default-features --features ctp; then
    for case in md-login-timeout-fixture md-projection-recovery-fixture md-live-recovery-fixture; do
        run "ctp-$case" python3 tests/regression/ctp-front-faults.py "$case" "$out/ctp-$case.native.log" --headers "$ctp"
    done
else
    for case in md-login-timeout-fixture md-projection-recovery-fixture md-live-recovery-fixture; do
        printf 'ctp-%s\tDEFERRED_BUILD_FAILED\t-\n' "$case" >> "$out/status.tsv"
    done
fi
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
exit "$failed"
