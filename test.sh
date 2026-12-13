#!/usr/bin/env bash
# Ordinary Cargo tests by default; --full runs offline correctness checks.
# --full --release additionally runs Release performance and soak checks.
set -euo pipefail
export NAUTILUS_LOG="stdout=Warn;is_colored=false"

# Some native fixtures deliberately capture Info for evidence assertions.
# Filter only the final console stream, leaving their raw captured output,
# tee evidence files, non-logger diagnostics and pipeline exit status intact.
console_logs() {
    awk '
    {
        line = $0
        gsub(/\033\[[0-9;]*m/, "", line)
        if (match(line, /[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[^[:space:]]+[[:space:]]+\[(TRACE|DEBUG|INFO)\][[:space:]]/)) {
            prefix = substr(line, 1, RSTART - 1)
            if (prefix == "") next
            if (prefix ~ /^test .* \.\.\. $/) {
                print prefix
                fflush()
                next
            }
        }
        print
        fflush()
    }'
}

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
if [[ "${1:-}" == "--full" ]]; then
    shift
    export CTP_TEST_RELEASE=0
    if [[ "${1:-}" == "--release" ]]; then
        shift
        export CTP_TEST_RELEASE=1
    fi
    bash tests/regression/run-project-validation.sh "$@" 2>&1 | console_logs
else
    cargo test --locked "$@" 2>&1 | console_logs
fi
