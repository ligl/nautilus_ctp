#!/usr/bin/env python3
"""Report native OrderRef and RequestID observations, without inferring global uniqueness."""
import argparse
import json
from pathlib import Path

EXPECTED_CASES = {
    "default": [100050, 100070, 100],
    "duplicate-max": [2147483647, 2147483647, 100],
    "zero-min": [0, -2147483648, 100],
    "zero-only": [0, 100070, 100],
    "min-only": [100050, -2147483648, 100],
}

def run(directory, expect_case=None):
    summary = json.loads((directory / "summary.json").read_text())
    events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
    if summary.get("mode") != "--order-identity-test":
        raise ValueError("wrong experiment mode")
    print("Native experiment:", summary.get("status"), "submissions:", summary.get("orders_submitted"))
    fields = ("TradingDay", "FrontID", "SessionID", "OrderRef", "InstrumentID", "ExchangeID")
    def key(row):
        return tuple(str(row.get(f, "")).strip() for f in fields)
    inserts = [e for e in events if e.get("kind") == "test_insert"]
    print("Evidence directory:", directory)
    if expect_case is not None:
        actual = [e["data"]["InputRequestID"] for e in inserts]
        expected = EXPECTED_CASES[expect_case]
        if actual != expected:
            raise ValueError(f"wrong/incomplete experiment {expect_case}: expected {expected}, got {actual}")
        print("Expected experiment:", expect_case)
    all_refs_match = True
    all_request_ids_match = True
    all_scopes_covered = True
    for sent in inserts:
        row = sent["data"]
        expected = row["OrderRefBytes"]
        payload_id, api_id = row["InputRequestID"], row["ApiRequestID"]
        print(f"\nINSERT ref={row['OrderRef']} raw={bytes(expected)!r} payload_id={payload_id} api_id={api_id}")
        observations = []
        for e in events:
            data = e.get("data")
            if not isinstance(data, dict):
                continue
            kind = e.get("kind")
            if kind in ("order", "order_update") and key(data) == key(row):
                observed = data.get("OriginalRequestID")
                all_request_ids_match &= observed == payload_id
                classification = ("BOTH" if observed == payload_id == api_id else
                    "INPUT" if observed == payload_id else "API" if observed == api_id else
                    "ZERO" if observed == 0 else "OTHER")
                raw = data.get("OrderRefBytes")
                ref_ok = raw == expected
                all_refs_match &= ref_ok
                observations.append(e)
                print(f" {kind:12s} {e.get('connection'):11s} query_id={e.get('request_id')} "
                      f"status={data.get('OrderStatus')} ref={raw} match={ref_ok} "
                      f"request_id={observed} ({classification})")
            elif kind in ("insert_response", "insert_error") and data.get("OrderRef") == row["OrderRef"]:
                print(f" {kind}: callback_id={e.get('request_id')} payload_id={data.get('OriginalRequestID')} "
                      f"raw={data.get('OrderRefBytes')} error={e.get('error_id')}")
        system_ids = {str(e["data"].get("OrderSysID", "")).strip() for e in observations} - {""}
        for e in events:
            data = e.get("data")
            if e.get("kind") in ("trade", "trade_update") and isinstance(data, dict):
                if (str(data.get("OrderSysID", "")).strip() in system_ids
                    and data.get("TradingDay") == row["TradingDay"]
                    and data.get("InstrumentID") == row["InstrumentID"]
                    and data.get("ExchangeID") == row["ExchangeID"]):
                    raw = data.get("OrderRefBytes")
                    all_refs_match &= raw == expected
                    print(f" {e['kind']:12s} {e.get('connection'):11s} trade_id={data.get('TradeID')} "
                          f"ref={raw} match={raw == expected}")
        expected_scopes = {("order_update", "primary"), ("order", "primary"), ("order", "replacement")}
        if sent["request_id"] == 100:
            expected_scopes = {("order_update", "replacement"), ("order", "replacement")}
        scopes = {(e["kind"], e.get("connection")) for e in observations}
        if not expected_scopes <= scopes or len(system_ids) != 1:
            all_scopes_covered = False
            print(" INCOMPLETE/CONFLICT: expected callback and query scopes or unique system id not established")
    completed = (summary.get("status") == "PASS" and summary.get("orders_submitted") == 3
                 and [e["request_id"] for e in inserts] == [50, 70, 100])
    print("\nOrderRef exact observed bytes:", "MATCH" if all_refs_match and inserts else "FAIL/NO EVIDENCE")
    print("Native test and expected scopes:", "PASS" if completed and all_scopes_covered else "INCOMPLETE")
    print("RequestID exact observed values:", "MATCH" if all_request_ids_match and completed and all_scopes_covered else "FAIL/NO EVIDENCE")
    print("RequestID: classifications are observations, not a persistence or uniqueness guarantee")
    return completed and all_refs_match and all_scopes_covered and all_request_ids_match

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("directory", type=Path)
    p.add_argument("--expect-case", choices=EXPECTED_CASES)
    args = p.parse_args()
    try:
        ok = run(args.directory, args.expect_case)
    except (ValueError, KeyError, OSError, TypeError) as error:
        p.exit(1, f"FAIL: {error}\n")
    raise SystemExit(0 if ok else 1)
