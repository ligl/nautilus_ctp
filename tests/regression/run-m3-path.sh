#!/usr/bin/env bash
# Explicit isolated SimNow simulation account only. Never retry a failed phase.
set -euo pipefail
usage() { echo 'Usage: run-m3-path.sh --sample-observe SYMBOL SIMULATION_LOCAL | --sample --one-insert-cancel-remainder SYMBOL SIMULATION_LOCAL PLAN_JSON | --preflight|--screen SYMBOL SIMULATION_LOCAL | --observe SYMBOL SIMULATION_LOCAL SOURCE_RUN SHA256 | --seed --confirm-settlement SYMBOL SIMULATION_LOCAL | --resume|--finish|--finish-economic-only --confirm-settlement SYMBOL SIMULATION_LOCAL SOURCE_RUN SHA256' >&2; exit 2; }
[[ $# -ge 1 ]] || usage
phase="$1"
if [[ "$phase" == --preflight || "$phase" == --screen || "$phase" == --sample-observe ]]; then
    [[ $# == 3 ]] || usage
    symbol="$2"; local_profile="$3"
elif [[ "$phase" == --sample ]]; then
    [[ $# == 5 && "$2" == --one-insert-cancel-remainder && -f "$5" ]] || usage
    symbol="$3"; local_profile="$4"
elif [[ "$phase" == --observe ]]; then
    [[ $# == 5 && "$5" =~ ^[0-9a-f]{64}$ && -f "$4/events.jsonl" && -f "$4/summary.json" ]] || usage
    symbol="$2"; local_profile="$3"
else
    [[ $# -ge 4 && "$2" == --confirm-settlement ]] || usage
    symbol="$3"; local_profile="$4"
fi
if [[ "$phase" == --sample || "$phase" == --sample-observe ]]; then
    case "$symbol" in rb2701|rb2705|sc2701|sc2702|m2705|MA701|MA705|IF2701|IF2703|ps2701|ps2705) ;; *) usage ;; esac
else
    case "$symbol" in m2701|MA701|IF2701|ps2701|m2705|MA705|IF2703|ps2705) ;; *) usage ;; esac
fi
# The original flat-account preflight only knows the original five targets.
# Do not present that check as screening an alternate contract.
if [[ "$phase" == --preflight ]]; then
    case "$symbol" in m2701|MA701|IF2701|ps2701) ;; *) usage ;; esac
fi
case "$phase" in
    --preflight|--observe|--screen|--sample-observe) ;;
    --sample) mode=--m3-sample ;;
    --seed) [[ $# == 4 && "$symbol" != m2701 ]] || usage; mode=--m3-path-seed ;;
    --resume|--finish|--finish-economic-only) [[ $# == 6 && "$6" =~ ^[0-9a-f]{64}$ && -f "$5/events.jsonl" && -f "$5/summary.json" ]] || usage
        if [[ "$phase" == --finish-economic-only ]]; then
            # Explicitly selected by the operator only after a read-only
            # replay failure. Native finish still requires the same exact
            # same-day source, inventory, orders, trades and fee checkpoint.
            mode=--m3-path-finish
        else
            mode="--m3-path-${phase#--}"
        fi ;;
    *) usage ;;
esac
umask 077
unset CTP_CAPTURE_M3_SAMPLE CTP_CAPTURE_M3_SAMPLE_ACK CTP_CAPTURE_FEE_SURVEY CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_M3_PATH_TEST CTP_CAPTURE_SETTLEMENT_STATUS CTP_CAPTURE_M3_TEST CTP_CAPTURE_M3_FREEZE_TEST \
      CTP_CAPTURE_M3_MIXED_TEST CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256 \
      CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 CTP_CAPTURE_M3_PATH_SOURCE CTP_CAPTURE_M3_PATH_SHA256 \
      CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH \
      CTP_CAPTURE_QUERY_ONLY CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY \
      CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE CTP_CAPTURE_ORDER_FEE_RATE CTP_CAPTURE_POSITION_DETAIL \
      CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_TRADING_PARAMS CTP_CAPTURE_ORDER_MEMO CTP_CAPTURE_ORDER_IDENTITY
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
[[ -x "$probe" && -f "$local_profile" ]] || { echo 'Missing probe or private SimNow simulation TOML'; exit 2; }
python3 - "$local_profile" <<'PY'
import sys,tomllib
try:
    c=tomllib.load(open(sys.argv[1],"rb"))["connection"]
    if (c["trader_front"],c["md_front"])!=("tcp://182.254.243.31:30001","tcp://182.254.243.31:30011"): raise ValueError
except (OSError,ValueError,KeyError,AssertionError):
    raise SystemExit("Invalid SimNow simulation endpoint profile") from None
PY
export CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 CTP_SIMNOW_INSTRUMENT="$symbol"
if [[ "$phase" == --observe ]]; then
    actual=$(sha256sum "$4/events.jsonl")
    [[ "${actual%% *}" == "$5" ]] || { echo 'Source hash mismatch; STOP'; exit 2; }
fi
mkdir -p test_data/local/evidence/validation
exec 9>test_data/local/evidence/validation/m3-fee-survey.lock
flock -n 9 || { echo 'Another M3 path or survey session is running'; exit 2; }
out=$(mktemp -d test_data/local/evidence/validation/m3-path.XXXXXX)
if [[ "$phase" == --preflight || "$phase" == --observe || "$phase" == --screen || "$phase" == --sample-observe ]]; then
    # Separate read-only availability/flat-target or carry check; never enable orders
    # or confirm settlement. No automatic transition into seed.
    export CTP_CAPTURE_QUERY_ONLY=1
    [[ "$phase" != --observe ]] || export CTP_CAPTURE_POSITION_DETAIL=1
    if [[ "$phase" == --sample-observe ]]; then
        export CTP_CAPTURE_POSITION_DETAIL=1
    fi
    if [[ "$phase" == --screen || "$phase" == --sample-observe ]]; then
        case "$symbol" in
            rb2701|rb2705) exchange=SHFE ;;
            sc2701|sc2702) exchange=INE ;;
            m2701|m2705) exchange=DCE ;;
            MA701|MA705) exchange=CZCE ;;
            IF2701|IF2703) exchange=CFFEX ;;
            ps2701|ps2705) exchange=GFEX ;;
        esac
        export CTP_CAPTURE_MARGIN_RATE=1 CTP_CAPTURE_FEE_RATE=1 CTP_CAPTURE_FEE_EXCHANGE="$exchange"
    fi
    echo "Results: $out"
    timeout 210s "$probe" config/test-environments/simnow.example.toml "$local_profile" --read-only 2>&1 | tee "$out/preflight.log"
    run=$(sed -n 's/^Evidence directory: //p' "$out/preflight.log" | tail -n1)
    [[ -n "$run" && -f "$run/summary.json" ]] || { echo 'Missing read-only capture; STOP'; exit 2; }
    if [[ "$phase" == --observe ]]; then
        echo "Capture: $run"
        python3 tests/regression/verify-m3-path.py "$run" --carry-observation "$symbol" \
            --source "$4" --source-sha256 "$5" | tee "$out/observation.json"
    elif [[ "$phase" == --sample-observe ]]; then
        echo "Capture: $run"
        python3 tests/regression/verify-m3-path.py "$run" --sample-observe "$symbol" | tee "$out/sample-baseline.json"
    elif [[ "$phase" == --screen ]]; then
        echo "Capture: $run"
        python3 tests/regression/verify-m3-path.py "$run" --screen "$symbol" | tee "$out/screen.json"
    else
        python3 tests/regression/verify-m3-simnow-trial.py --preflight "$run" | tee "$out/preflight.json"
        echo "Capture: $run"
    fi
    exit 0
fi
if [[ "$phase" == --sample ]]; then
    CTP_CAPTURE_M3_SAMPLE=$(python3 - "$5" "$symbol" <<'END'
import json,sys
from pathlib import Path
try:
    plan=json.loads(Path(sys.argv[1]).read_bytes())
    if plan["symbol"]!=sys.argv[2]:
        raise ValueError()
    print(json.dumps(plan,allow_nan=False))
except Exception:
    raise SystemExit("Invalid sample plan") from None
END
    )
    export CTP_CAPTURE_M3_SAMPLE CTP_CAPTURE_M3_SAMPLE_ACK=ISOLATED_FIRST_ONE_INSERT_CANCEL_REMAINDER
else
    export CTP_CAPTURE_M3_PATH_TEST=1 CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1
fi
profile="$out/orders-profile.toml"
python3 - "$profile" <<'PY'
from pathlib import Path
import sys
s=Path("config/test-environments/simnow.example.toml").read_text()
if s.count("orders_enabled = false")!=1: raise SystemExit("Invalid SDK template")
Path(sys.argv[1]).write_text(s.replace("orders_enabled = false","orders_enabled = true"))
PY
trap 'rm -f "$profile"' EXIT
verifier=tests/regression/verify-m3-path.py
python3 "$verifier" --self-test
args=()
if [[ "$phase" == --sample ]]; then
    args+=(--sample "$symbol")
elif [[ "$phase" == --seed ]]; then
    echo 'SEED: TWO simulated long lots intentionally carried; do not repeat.'
else
    actual=$(sha256sum "$5/events.jsonl")
    [[ "${actual%% *}" == "$6" ]] || { echo 'Source hash mismatch; STOP'; exit 2; }
    export CTP_CAPTURE_M3_PATH_SOURCE="$5" CTP_CAPTURE_M3_PATH_SHA256="$6"
    args+=(--source "$5")
fi
echo "Results: $out"
if [[ "$phase" == --finish-economic-only ]]; then
    printf '%s\n' 'REPLAY_EVIDENCE_DEFERRED_EXPLICIT_OPERATOR_SELECTION' > "$out/replay-status.txt"
    echo 'Economic path only: no replay acceptance; native checkpoint gate unchanged.'
fi
# Two independent read-only sessions precede the final order session.
# Record differences, but do not treat replay completeness as established.
if [[ "$phase" == --finish ]]; then
    (
        unset CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT CTP_CAPTURE_M3_PATH_TEST
        export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_QUOTA_EVIDENCE=1 CTP_CAPTURE_POSITION_DETAIL=1
        for private in QUICK RESTART; do
            unset CTP_CAPTURE_FEE_SURVEY CTP_PRIVATE_REPLAY
            [[ "$private" != RESTART ]] || export CTP_PRIVATE_REPLAY=1
            echo "========== $private (same day checkpoint) =========="
            timeout 210s "$probe" config/test-environments/simnow.example.toml "$local_profile" --read-only 2>&1 | tee "$out/$private.log" || exit 2
            observed=$(sed -n 's/^Evidence directory: //p' "$out/$private.log" | tail -n1)
            [[ -n "$observed" && -f "$observed/summary.json" ]] || exit 2
            python3 "$verifier" "$observed" --source "$5" --replay "$private" | tee "$out/$private.json" || exit 2
        done
    ) || { echo 'STOP: checkpoint read-only observation failed; no final orders sent.'; exit 2; }
fi
set +e
timeout 420s "$probe" "$profile" "$local_profile" "$mode" 2>&1 | tee "$out/experiment.log"
codes=("${PIPESTATUS[@]}")
set -e
run=$(sed -n 's/^Evidence directory: //p' "$out/experiment.log" | tail -n1)
status=2
if [[ -n "$run" && -f "$run/summary.json" ]]; then
    status=0
    python3 "$verifier" "$run" "${args[@]}" > "$out/observation.json" || status=$?
    cat "$out/observation.json"
    echo "Capture: $run"
fi
if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 || "$status" != 0 ]]; then
    echo 'STOP: inspect simulated account; do not rerun phase.'; exit 2
fi
