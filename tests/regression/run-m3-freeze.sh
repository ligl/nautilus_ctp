#!/usr/bin/env bash
# Fixed SimNow 7x24 API-test environment, exclusive simulated account only.
# One-lot open, one passive close, at most one cancel and one final close.
set -euo pipefail
[[ $# -ge 3 && "$1" == --execute && "$2" == --confirm-settlement ]] || {
    echo 'Usage: run-m3-freeze.sh --execute --confirm-settlement SYMBOL [SYMBOL ...]' >&2; exit 2;
}
shift 2
declare -A seen=()
for symbol in "$@"; do
    case "$symbol" in rb2709|sc2701|m2701|MA701|IF2701|ps2701) ;; *) exit 2 ;; esac
    [[ ! ${seen[$symbol]+x} ]] || { echo 'Duplicate target'; exit 2; }
    seen[$symbol]=1
done
umask 077
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_M3_TEST \
      CTP_CAPTURE_QUERY_ONLY CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_POSITION_DETAIL \
      CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY \
      CTP_CAPTURE_ORDER_FEE_RATE CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_TRADING_PARAMS \
      CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH \
      CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 CTP_CAPTURE_M3_MIXED_TEST \
      CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256 CTP_CAPTURE_ORDER_MEMO CTP_CAPTURE_ORDER_IDENTITY
export CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 CTP_CAPTURE_M3_FREEZE_TEST=1 CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT=1
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
local_profile=config/test-environments/simnow-7x24.local.toml
[[ -x "$probe" && -f "$local_profile" ]] || { echo 'Missing probe or local profile'; exit 2; }
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-freeze.XXXXXX)
profile="$out/orders-profile.toml"
python3 - "$profile" <<'PY'
import sys
from pathlib import Path
s=Path("config/test-environments/simnow.example.toml").read_text()
assert s.count("orders_enabled = false")==1
Path(sys.argv[1]).write_text(s.replace("orders_enabled = false","orders_enabled = true"))
PY
trap 'rm -f "$profile"' EXIT
echo "Results: $out"
python3 tests/regression/verify-m3-simnow-trial.py --self-test
for symbol in "$@"; do
    echo "========== $symbol =========="
    set +e
    CTP_SIMNOW_INSTRUMENT="$symbol" timeout 300s "$probe" "$profile" "$local_profile" --m3-freeze-test 2>&1 | tee "$out/$symbol.log"
    codes=("${PIPESTATUS[@]}")
    set -e
    run=$(sed -n 's/^Evidence directory: //p' "$out/$symbol.log" | tail -n1)
    status=2
    if [[ -n "$run" && -f "$run/summary.json" ]]; then
        status=0
        python3 tests/regression/verify-m3-simnow-trial.py --freeze "$run" > "$out/$symbol.json" || status=$?
        cat "$out/$symbol.json"
    fi
    if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 || "$status" != 0 ]]; then
        echo "STOP: inspect simulated account before another command. Results: $out"; exit 2
    fi
done
echo "Completed selected freeze observations. Share JSON summaries only: $out"
