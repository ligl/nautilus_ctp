#!/usr/bin/env bash
# Read-only explicit-day capture; body remains in private local evidence.
set -euo pipefail
[[ $# == 1 && "$1" =~ ^[0-9]{8}$ ]] || { echo 'Usage: run-m3-settlement.sh YYYYMMDD'; exit 2; }
day="$1"
umask 077
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_M3_TEST CTP_CAPTURE_M3_FREEZE_TEST CTP_CAPTURE_M3_MIXED_TEST \
      CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256 \
      CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_POSITION_DETAIL CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE \
      CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY CTP_CAPTURE_ORDER_FEE_RATE CTP_CAPTURE_MARGIN_RATE \
      CTP_CAPTURE_TRADING_PARAMS CTP_CAPTURE_SETTLEMENT_CNY CTP_SETTLEMENT_BODY_PATH CTP_SIMNOW_INSTRUMENT
export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1
export CTP_CAPTURE_SETTLEMENT_DAY="$day" CTP_CAPTURE_SETTLEMENT_BODY=1
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
profile=config/test-environments/simnow.example.toml
local_profile=config/test-environments/simnow.local.toml
[[ -x "$probe" && -f "$local_profile" ]] || exit 2
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-settlement.XXXXXX)
echo "Results: $out"
set +e
timeout 210s "$probe" "$profile" "$local_profile" --read-only 2>&1 | tee "$out/capture.log"
codes=("${PIPESTATUS[@]}")
set -e
run=$(sed -n 's/^Evidence directory: //p' "$out/capture.log" | tail -n1)
[[ -n "$run" && -f "$run/summary.json" ]] || exit 2
python3 tests/regression/verify-ctp-6713-commission.py --settlement-availability-run "$run" --day "$day" | tee "$out/availability.json"
if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 ]]; then exit 2; fi
echo 'Share availability.json only; never share the private settlement body.'
