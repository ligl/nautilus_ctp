#!/usr/bin/env python3
"""V3 read-only evidence checker; no SDK, credentials or network required.

Checks one fresh --read-only run (Trader request IDs 1, 10–13, optional 15).
MATCHED is scoped to the captured common AccountID=InvestorID=UserID profile;
it does not prove an atomic server snapshot, complete private stream, or support
for other identity mappings. No raw row or account identifiers are printed.
"""
import argparse
import hashlib
import json
from pathlib import Path

QUERIES = {"account": 10, "position": 11, "order": 12, "trade": 13}


def check(events, summary):
    errors = []
    gaps = []
    counts = {}
    def require(ok, label):
        if not ok:
            errors.append(label)

    require(summary.get("mode") == "--read-only", "not_read_only")
    require(summary.get("status") == "PASS", "collector_not_pass")
    require(summary.get("orders_submitted") == 0, "orders_submitted_not_zero")
    require(summary.get("event_count") == len(events), "event_count_mismatch")
    trader = [e for e in events if e.get("domain") == "Trader"]
    logins = [e for e in trader if e.get("kind") == "login"]
    require(len(logins) == 1, "login_not_unique")
    login = logins[0] if len(logins) == 1 else {}
    login_data = login.get("data") or {}
    day = login_data.get("TradingDay")
    require(isinstance(day, str) and len(day) == 8 and day.isdigit(), "invalid_login_day")
    require(login.get("request_id") == 1 and login.get("is_last") is True,
            "login_not_complete")
    require(login.get("error_id") in (None, 0), "login_error")

    def identity(data, label):
        evidence = data.get("identity_evidence") or {}
        for field in ("broker", "subject_vs_login_user"):
            value = evidence.get(field)
            if value != "MATCH":
                gaps.append(label + ":" + field + ":" +
                            (value if value in ("EMPTY", "DIFFERENT", "UNVERIFIED") else "MISSING"))

    identity(login_data, "login")
    queries = dict(QUERIES)
    if any(e.get("kind") == "position_detail" for e in trader):
        queries["position_detail"] = 15
    previous_end = trader.index(login) if login in trader else -1
    for kind, request in queries.items():
        rows = [(i, e) for i, e in enumerate(trader)
                if e.get("kind") == kind and e.get("request_id") == request]
        counts[kind] = 0
        require(bool(rows), kind + ":missing_response")
        if not rows:
            continue
        require(rows[0][0] > previous_end, kind + ":query_order")
        previous_end = rows[-1][0]
        require([e.get("is_last") for _, e in rows] ==
                [False] * (len(rows) - 1) + [True], kind + ":terminal_sequence")
        require(all(e.get("error_id") in (None, 0) for _, e in rows), kind + ":response_error")
        payloads = [e["data"] for _, e in rows if isinstance(e.get("data"), dict)]
        counts[kind] = len(payloads)
        require(all(e.get("data") is not None or e.get("is_last") is True
                    for _, e in rows), kind + ":null_nonterminal")
        if kind == "account":
            require(len(payloads) == 1, "account:row_count_not_one")
            require(all(p.get("CurrencyID") == "CNY" for p in payloads), "account:currency_not_cny")
        elif not payloads:
            gaps.append(kind + ":empty_no_identity_coverage")
        for p in payloads:
            identity(p, kind)
            require(p.get("TradingDay") == day, kind + ":trading_day_mismatch")
            expected = "AccountID" if kind == "account" else "InvestorID"
            require(p.get("identity_subject") == expected, kind + ":identity_subject")
    if "position_detail" not in queries:
        gaps.append("position_detail:not_requested")
    # A received execution event during the captured sequence makes a mixed
    # cut possible. No received event is NOT proof of server-side consistency.
    if any(e.get("kind") in ("order_update", "trade_update", "front_disconnected")
           for e in trader[:previous_end + 1]):
        gaps.append("execution_or_disconnect_observed_before_query_end")
    return {"status": "REJECTED" if errors else "INCOMPLETE" if gaps else "MATCHED",
            "errors": sorted(set(errors)), "gaps": sorted(set(gaps)), "row_counts": counts,
            "server_atomic_snapshot": "UNPROVEN", "private_stream_coverage": "UNPROVEN"}


def self_test():
    match = {"broker": "MATCH", "subject_vs_login_user": "MATCH"}
    day = "20261201"
    events = [{"domain": "Trader", "kind": "login", "request_id": 1,
               "is_last": True, "error_id": 0,
               "data": {"TradingDay": day, "identity_evidence": match}}]
    for kind, request in dict(QUERIES, position_detail=15).items():
        events.append({"domain": "Trader", "kind": kind, "request_id": request,
                       "is_last": True, "error_id": 0,
                       "data": {"TradingDay": day, "CurrencyID": "CNY",
                                "identity_subject": "AccountID" if kind == "account" else "InvestorID",
                                "identity_evidence": dict(match)}})
    summary = {"mode": "--read-only", "status": "PASS", "orders_submitted": 0,
               "event_count": len(events)}
    assert check(events, summary)["status"] == "MATCHED"
    events[1]["data"]["identity_evidence"]["subject_vs_login_user"] = "DIFFERENT"
    assert check(events, summary)["status"] == "INCOMPLETE"
    events[1]["data"]["identity_evidence"]["subject_vs_login_user"] = "MATCH"
    events[1]["data"]["CurrencyID"] = "USD"
    assert check(events, summary)["status"] == "REJECTED"
    events[1]["data"]["CurrencyID"] = "CNY"
    events[2]["data"] = None
    assert check(events, summary)["status"] == "INCOMPLETE"
    events[2]["is_last"] = False
    assert check(events, summary)["status"] == "REJECTED"
    print("synthetic assertions passed; no native evidence verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", nargs="?", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    if args.run_dir is None:
        parser.error("provide run_dir or --self-test")
    raw = (args.run_dir / "events.jsonl").read_bytes()
    summary_raw = (args.run_dir / "summary.json").read_bytes()
    result = check([json.loads(line) for line in raw.splitlines()], json.loads(summary_raw))
    result["events_sha256"] = hashlib.sha256(raw).hexdigest()
    result["summary_sha256"] = hashlib.sha256(summary_raw).hexdigest()
    print(json.dumps(result, indent=2))
    return {"MATCHED": 0, "INCOMPLETE": 2, "REJECTED": 1}[result["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
