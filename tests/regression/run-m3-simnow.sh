#!/usr/bin/env bash
# Explicitly authorized SimNow-only one-lot trial. Stop on first incomplete leg.
set -euo pipefail
[[ "${1:-}" == "--execute" && ( $# == 1 || ( $# == 2 && "${2:-}" == "--confirm-settlement" ) ) ]] || {
    echo 'Usage: bash tests/regression/run-m3-simnow.sh --execute [--confirm-settlement] (exclusive SimNow account only)' >&2
    exit 2
}
confirm="${2:-}"
umask 077
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH \
      CTP_CAPTURE_QUERY_ONLY CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY \
      CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE CTP_CAPTURE_ORDER_MEMO CTP_CAPTURE_ORDER_IDENTITY \
      CTP_SIMNOW_INSTRUMENT CTP_CAPTURE_POSITION_DETAIL CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_TRADING_PARAMS
export CTP_CAPTURE_M3_TEST=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
local_profile=config/test-environments/simnow.local.toml
[[ -x "$probe" && -f "$local_profile" ]] || { echo "Build probe and configure local SimNow first"; exit 2; }
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-trades.XXXXXX)
profile="$out/orders-profile.toml"
python3 - "$profile" <<'PY'
import sys
from pathlib import Path
s = Path("config/test-environments/simnow.example.toml").read_text()
assert s.count("orders_enabled = false") == 1
Path(sys.argv[1]).write_text(s.replace("orders_enabled = false", "orders_enabled = true"))
PY
trap 'rm -f "$profile"' EXIT
echo "Results: $out"
python3 tests/regression/verify-m3-simnow-trial.py --self-test
# A fresh read-only check, before the optional account-state mutation or
# any insert. Never use a failed old capture as proof of no working order.
echo "========== read-only preflight =========="
CTP_CAPTURE_QUERY_ONLY=1 timeout 210s "$probe" \
    config/test-environments/simnow.example.toml "$local_profile" --read-only \
    2>&1 | tee "$out/preflight.log"
run=$(sed -n 's/^Evidence directory: //p' "$out/preflight.log" | tail -n1)
[[ -n "$run" && -f "$run/summary.json" ]] || { echo "Missing preflight evidence; STOP"; exit 2; }
python3 tests/regression/verify-m3-simnow-trial.py --preflight "$run" > "$out/preflight.json" || {
    cat "$out/preflight.json"
    echo "Preflight blocked; inspect simulated positions/orders/trades; STOP"
    exit 2
}
cat "$out/preflight.json"
if [[ "$confirm" == "--confirm-settlement" ]]; then
    export CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1
fi
for item in sc2701 m2701 MA701 IF2701; do
    echo "========== $item =========="
    set +e
    CTP_SIMNOW_INSTRUMENT="$item" timeout 240s "$probe" "$profile" "$local_profile" --m3-commission-test \
        2>&1 | tee "$out/$item.log"
    statuses=("${PIPESTATUS[@]}")
    set -e
    run=$(sed -n 's/^Evidence directory: //p' "$out/$item.log" | tail -n1)
    verified=2
    if [[ -n "$run" && -f "$run/summary.json" ]]; then
        verified=0
        python3 tests/regression/verify-m3-simnow-trial.py "$run" > "$out/$item.json" || verified=$?
        cat "$out/$item.json"
    fi
    if [[ "${statuses[0]}" != 0 || "${statuses[1]}" != 0 || "$verified" != 0 ]]; then
        echo "STOP: inspect simulated positions/orders/trades before any rerun. Results: $out" >&2
        exit 2
    fi
done
echo "Completed all four observation cases. Share only JSON summaries: $out"
