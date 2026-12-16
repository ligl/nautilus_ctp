#!/usr/bin/env bash
# SimNow simulation fronts only. Explicit seed holds a lot overnight; resume is
# never automatic and never retries failed orders. Local profile stays private.
set -euo pipefail
usage() {
    echo 'Usage: bash tests/regression/run-m3-mixed.sh --seed --confirm-settlement SYMBOL SIMULATION_LOCAL | --resume --confirm-settlement SYMBOL SIMULATION_LOCAL SEED_RUN SHA256' >&2
    exit 2
}
[[ $# -ge 4 && "$2" == "--confirm-settlement" ]] || usage
phase="$1"; symbol="$3"; local_profile="$4"
case "$symbol" in m2701|MA701|IF2701|ps2701) ;; *) usage ;; esac
case "$phase" in
    --seed) [[ $# == 4 ]] || usage; mode=--m3-mixed-seed ;;
    --resume) [[ $# == 6 && "$6" =~ ^[0-9a-f]{64}$ && -f "$5/events.jsonl" && -f "$5/summary.json" ]] || usage
        mode=--m3-mixed-resume ;;
    *) usage ;;
esac
umask 077
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_M3_TEST \
      CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH \
      CTP_CAPTURE_QUERY_ONLY CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY \
      CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE CTP_CAPTURE_ORDER_FEE_RATE \
      CTP_CAPTURE_ORDER_MEMO CTP_CAPTURE_ORDER_IDENTITY CTP_CAPTURE_POSITION_DETAIL \
      CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_TRADING_PARAMS CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 \
      CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
[[ -x "$probe" ]] || { echo "Missing probe: $probe; build first" >&2; exit 2; }
[[ -f "$local_profile" ]] || {
    echo "Missing private SimNow simulation TOML: $local_profile" >&2
    echo "Select the actual local SimNow simulation profile; no credentials or profile are copied automatically." >&2
    exit 2
}
export CTP_CAPTURE_M3_MIXED_TEST=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1
export CTP_SIMNOW_INSTRUMENT="$symbol"
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-mixed.XXXXXX)
profile="$out/orders-profile.toml"
python3 - "$profile" <<'PY'
import sys
from pathlib import Path
s=Path("config/test-environments/simnow.example.toml").read_text()
assert s.count("orders_enabled = false")==1
Path(sys.argv[1]).write_text(s.replace("orders_enabled = false","orders_enabled = true"))
PY
trap 'rm -f "$profile"' EXIT
verifier=tests/regression/verify-m3-simnow-trial.py
python3 "$verifier" --self-test
args=(--mixed)
if [[ "$phase" == --resume ]]; then
    actual=$(sha256sum "$5/events.jsonl")
    [[ "${actual%% *}" == "$6" ]] || { echo 'Seed hash mismatch; STOP'; exit 2; }
    python3 "$verifier" --mixed "$5" > "$out/seed.json"
    export CTP_CAPTURE_M3_MIXED_SOURCE="$5" CTP_CAPTURE_M3_MIXED_SHA256="$6"
    args+=(--resume-source "$5")
else
    echo 'SEED: intentionally carry ONE simulated long lot into next Trader day; do not repeat seed.'
fi
echo "Results: $out"
set +e
timeout 360s "$probe" "$profile" "$local_profile" "$mode" 2>&1 | tee "$out/experiment.log"
codes=("${PIPESTATUS[@]}")
set -e
run=$(sed -n 's/^Evidence directory: //p' "$out/experiment.log" | tail -n1)
status=2
if [[ -n "$run" && -f "$run/summary.json" ]]; then
    status=0
    python3 "$verifier" "${args[@]}" "$run" > "$out/observation.json" || status=$?
    cat "$out/observation.json"
    echo "Capture: $run"
fi
if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 || "$status" != 0 ]]; then
    echo 'STOP: inspect simulated account; do not rerun failed seed or resume.'
    exit 2
fi
