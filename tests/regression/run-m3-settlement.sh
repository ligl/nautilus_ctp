#!/usr/bin/env bash
# Read-only explicit-day capture; body remains in private local evidence.
set -euo pipefail
selector=default
if [[ "${1:-}" == --account-cny ]]; then
    [[ $# == 3 && "$2" =~ ^[0-9]{8}$ ]] || { echo 'Usage: --account-cny YYYYMMDD SIMULATION_LOCAL'; exit 2; }
    selector=account_cny
    shift
fi
[[ ( $# == 1 || $# == 2 ) && ( "$1" =~ ^[0-9]{8}$ || "$1" == --status || ( "$1" == --day-snapshot && $# == 2 ) ) ]] || { echo 'Usage: run-m3-settlement.sh YYYYMMDD|--status [SIMNOW_PROFILE.toml] | --day-snapshot SIMULATION_LOCAL'; exit 2; }
day="$1"
umask 077
unset CTP_CAPTURE_SETTLEMENT_ACCOUNT_CNY CTP_CAPTURE_M3_SAMPLE_ACK CTP_CAPTURE_M3_SAMPLE CTP_CAPTURE_FEE_SURVEY CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_M3_TEST CTP_CAPTURE_M3_FREEZE_TEST CTP_CAPTURE_M3_MIXED_TEST CTP_CAPTURE_M3_PATH_TEST \
      CTP_CAPTURE_M3_PATH_SOURCE CTP_CAPTURE_M3_PATH_SHA256 CTP_CAPTURE_SETTLEMENT_STATUS \
      CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256 \
      CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_POSITION_DETAIL CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE \
      CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY CTP_CAPTURE_ORDER_FEE_RATE CTP_CAPTURE_MARGIN_RATE \
      CTP_CAPTURE_TRADING_PARAMS CTP_CAPTURE_SETTLEMENT_CNY CTP_SETTLEMENT_BODY_PATH CTP_SIMNOW_INSTRUMENT
export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1
if [[ "$day" == --status ]]; then
    export CTP_CAPTURE_SETTLEMENT_STATUS=1
elif [[ "$day" == --day-snapshot ]]; then
    export CTP_CAPTURE_POSITION_DETAIL=1
else
    [[ "$selector" != account_cny ]] || export CTP_CAPTURE_SETTLEMENT_ACCOUNT_CNY=1
    export CTP_CAPTURE_SETTLEMENT_DAY="$day" CTP_CAPTURE_SETTLEMENT_BODY=1
fi
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
profile=config/test-environments/simnow.example.toml
local_profile="${2:-config/test-environments/simnow-7x24.local.toml}"
[[ -x "$probe" && -f "$local_profile" ]] || exit 2
# A settlement observation must use the intended source account, not silently
# fall back to the SimNow 7x24 fixed-day environment.
python3 - "$local_profile" "$day" "$selector" <<'PY'
import sys,tomllib
try:
    c=tomllib.load(open(sys.argv[1],"rb"))["connection"]
    pair=(c["trader_front"],c["md_front"])
    if (sys.argv[2]=="--day-snapshot" or sys.argv[3]=="account_cny") and pair!=("tcp://182.254.243.31:30001","tcp://182.254.243.31:30011"):
        raise ValueError
    if pair not in {
        ("tcp://182.254.243.31:30001","tcp://182.254.243.31:30011"),
        ("tcp://182.254.243.31:40001","tcp://182.254.243.31:40011"),
    }: raise ValueError
except (OSError,ValueError,KeyError,AssertionError):
    raise SystemExit("Invalid SimNow endpoint profile") from None
PY
mkdir -p test_data/local/evidence/validation
exec 9>test_data/local/evidence/validation/m3-fee-survey.lock
flock -n 9 || { echo "Another M3 session is running"; exit 2; }
out=$(mktemp -d test_data/local/evidence/validation/m3-settlement.XXXXXX)
echo "Results: $out"
set +e
timeout 210s "$probe" "$profile" "$local_profile" --read-only 2>&1 | tee "$out/capture.log"
codes=("${PIPESTATUS[@]}")
set -e
run=$(sed -n 's/^Evidence directory: //p' "$out/capture.log" | tail -n1)
[[ -n "$run" && -f "$run/summary.json" ]] || exit 2
if [[ "$day" == --day-snapshot ]]; then
    python3 tests/regression/verify-ctp-6713-commission.py --day-snapshot-run "$run" | tee "$out/day-snapshot.json"
elif [[ "$day" == --status ]]; then
    python3 tests/regression/verify-ctp-6713-commission.py --confirmation-status-run "$run" | tee "$out/status.json"
else
    python3 tests/regression/verify-ctp-6713-commission.py --settlement-availability-run "$run" --day "$day" | tee "$out/availability.json"
fi
if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 ]]; then exit 2; fi
echo 'Share sanitized diagnostics only; never share the private settlement body.'
