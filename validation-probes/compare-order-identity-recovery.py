#!/usr/bin/env python3
"""Compare a completed identity experiment with a new same-account read-only run.

The operator must use the same simulation account; redacted logs alone cannot
prove cross-run account identity. Never treat missing rows as safe to resend.
"""
import argparse
import json
from pathlib import Path

FIELDS = ("TradingDay", "FrontID", "SessionID", "OrderRef", "InstrumentID", "ExchangeID")

def require(condition, message):
    if not condition:
        raise ValueError(message)

def load(directory):
    return (json.loads((directory / "summary.json").read_text()),
            [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()])

def key(row):
    return tuple(str(row[field]).strip() for field in FIELDS)

def query(events, request, connection):
    rows = [e for e in events if e.get("domain") == "Trader" and e.get("kind") == "order"
            and e.get("connection") == connection and e.get("request_id") == request]
    require(rows and rows[-1].get("is_last") is True, f"incomplete query {request}")
    require(all(e.get("error_id") in (None, 0) for e in rows), f"query {request} error")
    return [e["data"] for e in rows if isinstance(e.get("data"), dict)]

def unique(rows, identity, label):
    matches = [r for r in rows if key(r) == identity]
    require(len(matches) == 1, f"{label}: identity missing or duplicated: {identity}")
    return matches[0]

def verify(source, recovery):
    require(source.resolve() != recovery.resolve(), "use distinct evidence directories")
    old, oe = load(source)
    new, ne = load(recovery)
    require(old.get("mode") == "--order-identity-test" and old.get("status") == "PASS"
            and old.get("orders_submitted") == 3, "source experiment incomplete")
    require(new.get("mode") == "--read-only" and new.get("status") == "PASS"
            and new.get("orders_submitted") == 0, "recovery must be successful read-only")
    for field in ("environment", "sdk_version", "binding_revision"):
        require(old.get(field) == new.get(field), f"{field} mismatch")
    require(new["environment"] in ("tts-7x24", "simnow"), "simulation only")
    inserts = [e for e in oe if e.get("kind") == "test_insert"]
    require([e["request_id"] for e in inserts] == [50, 70, 100], "unexpected source inserts")
    sent = [e["data"] for e in inserts]
    logins = [e["data"] for e in ne if e.get("domain") == "Trader"
              and e.get("kind") == "login" and e.get("connection") == "primary"
              and e.get("request_id") == 1 and e.get("is_last") is True
              and e.get("error_id") in (None, 0) and isinstance(e.get("data"), dict)]
    require(len(logins) == 1, "missing/duplicate fresh Trader login")
    login = logins[0]
    require(all(r["TradingDay"] == login["TradingDay"] for r in sent),
            "different trading day; same-day recovery NOT VERIFIED")
    require(all((r["FrontID"], r["SessionID"]) != (login["FrontID"], login["SessionID"])
                for r in sent), "fresh session not established")
    require(any(e.get("kind") == "test_private_flow_configuration"
                and e.get("data", {}).get("flow_directory") == "FRESH_PER_RUN" for e in ne),
            "missing fresh flow evidence")
    old_rows, new_rows = query(oe, 112, "replacement"), query(ne, 12, "primary")
    for request, r, terminal in zip((50, 70, 100), sent, ("0", "5", "0")):
        a = unique(old_rows, key(r), "source final query")
        b = unique(new_rows, key(r), "fresh query")
        sys_id = str(a["OrderSysID"]).strip()
        require(sys_id and sys_id == str(b["OrderSysID"]).strip(), f"system id mismatch {request}")
        for row in (a, b):
            require(row["OrderStatus"] == terminal, f"terminal status mismatch {request}")
            require(row["OrderRefBytes"] == r["OrderRefBytes"], f"reference mismatch {request}")
            require(row["OriginalRequestID"] == r["InputRequestID"], f"request marker mismatch {request}")
        print(f"MATCH ref={r['OrderRef']} request_id={r['InputRequestID']} status={terminal}")
    print("PASS: same-day identity recovered through a fresh read-only Trader query; zero new submissions")
    print("Scope: same account as configured by operator; cross-day, arbitrary values and uniqueness NOT VERIFIED")

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("source", type=Path)
    p.add_argument("recovery", type=Path)
    args = p.parse_args()
    try:
        verify(args.source, args.recovery)
    except (ValueError, KeyError, OSError, TypeError) as e:
        p.exit(1, f"FAIL/NOT VERIFIED: {e}\n")
