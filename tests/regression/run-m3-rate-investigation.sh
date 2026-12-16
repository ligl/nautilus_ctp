#!/usr/bin/env bash
# Read-only investigation: never confirm settlement, insert or cancel.
set -euo pipefail
umask 077
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_M3_TEST CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 \
      CTP_CAPTURE_SETTLEMENT_DAY CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH \
      CTP_CAPTURE_QUOTA_EVIDENCE CTP_CAPTURE_POSITION_DETAIL CTP_CAPTURE_TRADING_PARAMS \
      CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_FEE_EMPTY CTP_CAPTURE_ORDER_FEE_RATE
export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 CTP_CAPTURE_FEE_RATE=1
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
profile=config/test-environments/simnow.example.toml
local_profile=config/test-environments/simnow-7x24.local.toml
[[ -x "$probe" && -f "$local_profile" ]] || { echo "Build probe and configure the SimNow 7x24 profile"; exit 2; }
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-rate-investigation.XXXXXX)
echo "Results: $out"
python3 tests/regression/verify-ctp-6713-commission.py --self-test
failed=0
for case in CFFEX:IF2701:IF GFEX:ps2701:ps GFEX:lc2701:lc; do
    IFS=: read -r exchange instrument product <<< "$case"
    echo "========== $exchange $instrument =========="
    unset CTP_CAPTURE_ORDER_FEE_RATE
    if [[ "$exchange" == CFFEX ]]; then export CTP_CAPTURE_ORDER_FEE_RATE=1; fi
    export CTP_SIMNOW_INSTRUMENT="$instrument" CTP_CAPTURE_FEE_EXCHANGE="$exchange" CTP_CAPTURE_FEE_PRODUCT="$product"
    set +e
    timeout 210s "$probe" "$profile" "$local_profile" --read-only 2>&1 | tee "$out/$instrument.log"
    codes=("${PIPESTATUS[@]}")
    set -e
    run=$(sed -n 's/^Evidence directory: //p' "$out/$instrument.log" | tail -n1)
    if [[ -n "$run" && -f "$run/summary.json" ]]; then
        python3 tests/regression/verify-ctp-6713-commission.py --rate-scope-run "$run" > "$out/$instrument.json" || failed=1
        cat "$out/$instrument.json"
    else
        failed=1
    fi
    printf '%s probe=%s tee=%s\n' "$instrument" "${codes[0]}" "${codes[1]}" >> "$out/results.txt"
    if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 ]]; then failed=1; fi
done
echo "Read-only investigation complete: $out"
cat "$out/results.txt"
exit "$failed"
