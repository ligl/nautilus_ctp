#!/usr/bin/env bash
# Reuse current second-environment trades; no orders or settlement changes.
set -euo pipefail
umask 077
quick_run=
if (( $# )); then
    [[ $# == 2 && "$1" == "--quick-run" && -f "$2/summary.json" && -f "$2/events.jsonl" ]] || {
        echo 'Usage: run-m3-replay.sh [--quick-run EXISTING_QUICK_CAPTURE]' >&2; exit 2;
    }
    quick_run="$2"
    python3 - "$quick_run" <<'PY'
import json,sys
from pathlib import Path
p=Path(sys.argv[1])
s=json.loads((p/"summary.json").read_text())
events=[json.loads(l) for l in (p/"events.jsonl").read_text().splitlines()]
assert s["environment"]=="simnow" and s["sdk_version"]=="6.7.13" and s["mode"]=="--read-only"
assert s["status"]=="PASS" and s["query_only"] is True and s["quota_evidence"] is True
assert s["orders_submitted"]==0 and s["settlement_confirmed"] is False and s["event_count"]==len(events)
assert [e["data"]["private_mode"] for e in events if e["kind"]=="test_private_flow_configuration"]==["QUICK"]
assert len([e for e in events if e["kind"]=="quota_query_round_end"])==2
PY
fi
unset CTP_PRIVATE_REPLAY CTP_CAPTURE_COMMISSION_TEST CTP_CAPTURE_COMMISSION_CONFIRM_SETTLEMENT \
      CTP_CAPTURE_M3_TEST CTP_CAPTURE_M3_MIXED_TEST CTP_CAPTURE_M3_MIXED_SOURCE CTP_CAPTURE_M3_MIXED_SHA256 \
      CTP_CAPTURE_M3_RESUME_DCE CTP_CAPTURE_M3_RESUME_SHA256 CTP_CAPTURE_SETTLEMENT_DAY \
      CTP_CAPTURE_SETTLEMENT_BODY CTP_SETTLEMENT_BODY_PATH CTP_CAPTURE_FEE_RATE CTP_CAPTURE_FEE_EXCHANGE \
      CTP_CAPTURE_FEE_PRODUCT CTP_CAPTURE_FEE_EMPTY CTP_CAPTURE_ORDER_FEE_RATE CTP_SIMNOW_INSTRUMENT \
      CTP_CAPTURE_MARGIN_RATE CTP_CAPTURE_TRADING_PARAMS
export CTP_CAPTURE_QUERY_ONLY=1 CTP_CAPTURE_NATIVE_DIAGNOSTICS=1 CTP_CAPTURE_QUOTA_EVIDENCE=1 CTP_CAPTURE_POSITION_DETAIL=1
probe=target/simnow-probe/debug/nautilus-ctp-simnow-probe
profile=config/test-environments/simnow.example.toml
local_profile=config/test-environments/simnow-7x24.local.toml
[[ -x "$probe" && -f "$local_profile" ]] || exit 2
mkdir -p test_data/local/evidence/validation
out=$(mktemp -d test_data/local/evidence/validation/m3-replay.XXXXXX)
echo "Results: $out"
failed=0
for mode in QUICK RESTART; do
    echo "========== $mode =========="
    if [[ "$mode" == QUICK && -n "$quick_run" ]]; then
        printf '%s\n' "$quick_run" > "$out/$mode.path"
        echo "Reuse previously completed QUICK capture"
        continue
    fi
    unset CTP_PRIVATE_REPLAY
    [[ "$mode" != RESTART ]] || export CTP_PRIVATE_REPLAY=1
    set +e
    timeout 210s "$probe" "$profile" "$local_profile" --read-only 2>&1 | tee "$out/$mode.log"
    codes=("${PIPESTATUS[@]}")
    set -e
    printf '%s\n' "${codes[*]}" > "$out/$mode.exit"
    if [[ "${codes[0]}" != 0 || "${codes[1]}" != 0 ]]; then failed=1; fi
    run=$(sed -n 's/^Evidence directory: //p' "$out/$mode.log" | tail -n1)
    if [[ -n "$run" && -f "$run/summary.json" ]]; then
        printf '%s\n' "$run" > "$out/$mode.path"
    else
        failed=1
    fi
done
python3 tests/regression/inventory-ctp-6713-evidence.py > "$out/inventory.json"
python3 tests/regression/extract-ctp-6713-evidence.py "$out/inventory.json" --m3-only > "$out/all.json"
python3 - "$out" <<'PY'
import json,sys,hashlib
from collections import Counter
from pathlib import Path
out=Path(sys.argv[1])
all_data=json.loads((out/"all.json").read_text())
root=Path("test_data/local/evidence/captures").resolve()
result={"production_admission":"NONE","private_stream_coverage":"UNPROVEN","modes":{}}
for mode in ("QUICK","RESTART"):
    path_file=out/f"{mode}.path"
    if not path_file.exists():
        result["modes"][mode]={"status":"MISSING_CAPTURE"}
        continue
    path=Path(path_file.read_text().strip())
    name=path.resolve().relative_to(root).as_posix()
    summary=json.loads((path/"summary.json").read_text())
    raw=(path/"events.jsonl").read_bytes()
    events=[json.loads(l) for l in raw.splitlines()]
    errors=Counter((e.get("domain"),e.get("kind"),e.get("request_id"),e["error_id"])
                   for e in events if type(e.get("error_id")) is int and e["error_id"]!=0)
    r={"run":name,"capture_status":summary["status"],"events_sha256":hashlib.sha256(raw).hexdigest(),
       "error_callbacks":[{"domain":d,"kind":k,"request_id":i,"error_id":c,"count":n}
                          for (d,k,i,c),n in errors.items()],
       "read_only_command_error_observations":sum(e.get("kind")=="read_only_replayed_command_error_observed" for e in events)}
    for key in ("quota_handoff_evidence_by_run","native_constraints_by_run","quota_recovery_candidates_by_run"):
        r[key]=all_data[key].get(name)
    r["inventory_rejected"]=name in all_data["rejected_runs"]
    result["modes"][mode]=r
text=json.dumps(result,indent=2,ensure_ascii=False)
(out/"replay.json").write_text(text+"\n")
print(text)
PY
exit "$failed"
