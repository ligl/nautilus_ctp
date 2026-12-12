#!/usr/bin/env bash
# Offline V3 evidence intake; no SDK/network trading, no credentials or orders.
set -u -o pipefail
export PYTHONUNBUFFERED=1
umask 077
root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 1
# Resolve caller paths before changing directory.
if (( $# == 0 )); then
    echo "Usage: bash tests/regression/run-execution-evidence.sh RUN_DIR [RUN_DIR ...]" >&2
    exit 2
fi
inputs=()
for arg in "$@"; do
    dir="$(realpath "$arg")" || exit 2
    [[ -f "$dir/events.jsonl" && -f "$dir/summary.json" ]] || { echo "Missing capture files: $dir" >&2; exit 2; }
    inputs+=("$dir")
done
cd "$root" || exit 1
git diff --quiet && git diff --cached --quiet || { echo "Tracked source must be clean" >&2; exit 2; }
head="$(git rev-parse HEAD)" || exit 1
mkdir -p test_data/local/evidence/validation || exit 1
out="$(mktemp -d "$root/test_data/local/evidence/validation/execution-evidence.XXXXXX")" || exit 1
export CARGO_TARGET_DIR="$root/target"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
semantic="$root/tests/core-consumers/Cargo.toml"
printf 'HEAD=%s\n' "$head" > "$out/environment.txt"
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
run verifier-unit cargo test --locked --manifest-path "$semantic" --bin v3-evidence
if run verifier-build cargo build --locked --manifest-path "$semantic" --bin v3-evidence; then
    sha256sum "$CARGO_TARGET_DIR/debug/v3-evidence" > "$out/verifier.sha256" || failed=1
    index=0
    for dir in "${inputs[@]}"; do
        index=$((index+1))
        name="capture-$index"
        printf '%s\t%s\n' "$name" "$dir" >> "$out/inputs.tsv"
        if ! (cd "$dir" && sha256sum events.jsonl summary.json) > "$out/$name.input.sha256"; then
            printf '%s\tINPUT_HASH_FAILED\t-\n' "$name" >> "$out/status.tsv"
            failed=1
            continue
        fi
        run "$name" "$CARGO_TARGET_DIR/debug/v3-evidence" "$dir" "$out/$name.json"
        if ! (cd "$dir" && sha256sum -c "$out/$name.input.sha256") > "$out/$name.integrity.log" 2>&1; then
            printf '%s-integrity\tINPUT_CHANGED\t-\n' "$name" >> "$out/status.tsv"
            failed=1
        fi
    done
else
    for ((i=1; i<=${#inputs[@]}; i++)); do
        printf 'capture-%s\tDEFERRED_BUILD_FAILED\t-\n' "$i" >> "$out/status.tsv"
    done
fi
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$head" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\n' "$out"
cat "$out/status.tsv"
printf 'EXIT_0 is evidence structure/arithmetic, not proof of production projection. Outputs may contain private financial facts; review before sharing.\n'
exit "$failed"
