#!/usr/bin/env bash
# Native engineering evidence only, explicitly authorized isolated TTS account.
set -euo pipefail
umask 077
usage() {
    echo 'Usage: run-tts-rollover.sh --preflight | --seed --carry-two-lots | --observe DIRECTORY | --resume --close-carried-lots DIRECTORY' >&2
    exit 2
}
phase="${1:-}"
case "$phase" in
    --preflight) [[ $# == 1 ]] || usage ;;
    --seed) [[ $# == 2 && "$2" == --carry-two-lots ]] || usage ;;
    --observe) [[ $# == 2 && -d "$2" ]] || usage ;;
    --resume) [[ $# == 3 && "$2" == --close-carried-lots && -d "$3" ]] || usage ;;
    *) usage ;;
esac
probe=target/tts-probe/debug/nautilus-ctp-tts-probe
base=config/test-environments/tts-7x24.example.toml
credentials=config/test-environments/tts-7x24.local.env
verifier=tests/regression/verify-tts-rollover.py
root=test_data/local/evidence/validation
[[ -x "$probe" && -f "$credentials" ]] || { echo 'Missing TTS probe or private credential file'; exit 2; }
# Do not allow shell tracing to expose the private environment.
set +x
source "$credentials"
export CTP_TTS_USER_ID CTP_TTS_PASSWORD
[[ -n "${CTP_TTS_USER_ID:-}" && -n "${CTP_TTS_PASSWORD:-}" ]] || { echo 'Missing TTS credentials'; exit 2; }
# Clear inherited trial controls before selecting the narrow test contract.
while IFS= read -r name; do
    case "$name" in
        CTP_CAPTURE_*|CTP_PRIVATE_REPLAY|CTP_SETTLEMENT_BODY_PATH|CTP_TTS_INSTRUMENT|CTP_TTS_QUOTE_COUNT|CTP_TTS_ROLLOVER_EXPECT_DAY|CTP_CARRY_DIR|CTP_BRIDGE_*|CTP_OWNERSHIP_*|CTP_IDENTITY_REQUEST_CASE)
            unset "$name" ;;
    esac
done < <(compgen -v)
python3 "$verifier" self-test
mkdir -p "$root"
exec 8>"$root/tts-rollover.driver.lock"
flock -n 8 || { echo "Another TTS rollover driver is running"; exit 2; }
case "$phase" in
    --preflight|--seed) directory=$(mktemp -d "$root/tts-rollover.XXXXXX") ;;
    --observe) directory="$2" ;;
    --resume) directory="$3" ;;
esac
directory=$(realpath "$directory")
root=$(realpath "$root")
[[ "$directory" == "$root"/tts-rollover.* && ! -L "$directory" ]] || { echo 'Invalid private carry directory'; exit 2; }
exec 9>"$directory/driver.lock"
flock -n 9 || { echo 'Carry experiment already running'; exit 2; }
echo "Results: $directory"
# Read-only captures do not subscribe to replayed market data and never confirm settlement.
capture() {
    local label="$1" mode="$2" profile="$3"
    local out="$directory/$label.log" code=0
    [[ ! -e "$out" ]] || { echo 'Capture label already used; STOP'; exit 2; }
    timeout 420s "$probe" "$profile" "$mode" >"$out" 2>&1 || code=$?
    run=$(sed -n 's/^Evidence directory: //p' "$out" | tail -n1)
    if [[ "$code" != 0 || -z "$run" || ! -f "$run/summary.json" ]]; then
        echo "STOP: capture failed (exit=$code). Private log: $out"
        exit 2
    fi
    run=$(realpath "$run")
    [[ "$run" == "$(realpath test_data/local/evidence/captures/tts-7x24)"/run-* ]] || exit 2
}
read_only() {
    local label="$1" replay="$2"
    (
        export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_POSITION_DETAIL=1
        unset CTP_PRIVATE_REPLAY
        [[ "$replay" != RESTART ]] || export CTP_PRIVATE_REPLAY=1
        capture "$label" --read-only "$base"
        printf '%s\n' "$run" > "$directory/$label-run"
    )
    run=$(cat "$directory/$label-run")
}
order_profile() {
    profile=$(mktemp "$directory/orders-profile.XXXXXX")
    trap 'rm -f "$profile"' EXIT
    python3 - "$base" "$profile" <<'PY'
from pathlib import Path
import sys
s = Path(sys.argv[1]).read_text()
assert s.count("orders_enabled = false") == 1
Path(sys.argv[2]).write_text(s.replace("orders_enabled = false", "orders_enabled = true"))
PY
    export CTP_CARRY_DIR="$directory" CTP_TTS_INSTRUMENT=rb2701
}
if [[ "$phase" == --preflight || "$phase" == --seed ]]; then
    read_only preflight QUICK
    python3 "$verifier" preflight "$run" | tee "$directory/preflight.json"
    [[ "$phase" == --seed ]] || exit 0
    echo 'SEED: intentionally retain one simulated rb2701 long and one hc2701 short, with two passive orders.'
    # Mark before entering the SDK; a failed or ambiguous phase is never retried.
    CTP_TTS_ROLLOVER_EXPECT_DAY=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["trading_day"])' "$directory/preflight.json")
    export CTP_TTS_ROLLOVER_EXPECT_DAY
    touch "$directory/seed-attempted"
    order_profile
    capture seed --multi-rollover-open "$profile"
    printf '%s\n' "$run" > "$directory/seed-run"
    python3 "$verifier" seed "$run" --directory "$directory" | tee "$directory/seed-proof.json"
    exit 0
fi
[[ -f "$directory/seed-proof.json" && -f "$directory/seed-run" && ! -e "$directory/resume-attempted" ]] || {
    echo 'Missing validated seed or resume already attempted; STOP'; exit 2;
}
# Fresh labels for independently authorized read-only checks, no trading retry.
observation=$(mktemp -d "$directory/observe.XXXXXX")
label=$(basename "$observation")
observation_failed=0
for replay in QUICK RESTART; do
    read_only "$label-$replay" "$replay"
    if python3 "$verifier" observe "$run" --directory "$directory" --replay "$replay" | tee "$observation/$replay.json"; then
        :
    else
        # Independent read-only evidence is useful even after a semantic
        # rejection in the first session. Never make this a command bypass.
        observation_failed=1
        [[ "$phase" == --observe ]] || exit 2
        echo "READ_ONLY: $replay evidence blocked; retaining diagnostic" >&2
    fi
done
[[ "$observation_failed" == 0 ]] || exit 2
[[ "$phase" == --resume ]] || exit 0
python3 - "$observation" <<'PY'
import json
from pathlib import Path
import sys
root = Path(sys.argv[1])
a, b = (json.loads((root / (m + ".json")).read_bytes()) for m in ("QUICK", "RESTART"))
if not (a["status"] == b["status"] == "CARRY_READY" and a["trading_day"] == b["trading_day"]
        and a["positions"] == b["positions"]):
    raise SystemExit("STOP: genuine later Trader day and matching carry observations required")
PY
CTP_TTS_ROLLOVER_EXPECT_DAY=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["trading_day"])' "$observation/QUICK.json")
export CTP_TTS_ROLLOVER_EXPECT_DAY
touch "$directory/resume-attempted"
order_profile
capture resume --multi-rollover-resume "$profile"
printf '%s\n' "$run" > "$directory/resume-run"
python3 "$verifier" resume "$run" --directory "$directory" | tee "$directory/resume-proof.json"
