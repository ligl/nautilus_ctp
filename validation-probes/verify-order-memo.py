#!/usr/bin/env python3
"""Check same-day OrderMemo evidence after the bounded simulation run."""
import argparse
import json
from pathlib import Path

def require(condition, message):
    if not condition:
        raise ValueError(message)

def verify(directory):
    summary = json.loads((directory / "summary.json").read_text())
    events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
    require(summary["mode"] == "--order-memo-test", "wrong probe mode")
    require(summary["status"] == "PASS", "native bounded run/cleanup not PASS")
    require(summary["environment"] in ("tts-7x24", "simnow"), "not a simulation run")
    require(summary["orders_submitted"] == 3, "expected open, resting close and flatten")
    fields = ("TradingDay", "FrontID", "SessionID", "OrderRef", "InstrumentID", "ExchangeID")
    def key(data):
        return tuple(str(data.get(field, "")).strip() for field in fields)
    def selected(kind, request=None, connection=None):
        return [e for e in events if e.get("kind") == kind
                and (request is None or e.get("request_id") == request)
                and (connection is None or e.get("connection") == connection)]
    def order_rows(request, connection):
        rows = selected("order", request, connection)
        require(rows and rows[-1].get("is_last") is True, f"incomplete order query {request}")
        require(all(e.get("error_id") in (None, 0) for e in rows), f"order query error {request}")
        return [e["data"] for e in rows if isinstance(e.get("data"), dict)]
    def one_match(rows, identity, label):
        matches = [row for row in rows if key(row) == identity]
        require(len(matches) == 1, f"{label}: missing/duplicate native identity")
        return matches[0]
    inserts = selected("test_insert")
    require(len(inserts) == 3, "unexpected insert count")
    for request, memo in ((50, b"OM-Open"), (70, b"OM-Close1234")):
        sent = selected("test_insert", request)
        require(len(sent) == 1 and sent[0]["data"]["OrderMemoBytes"] == list(memo),
                f"missing outbound marker {request}")
        identity = key(sent[0]["data"])
        updates = [e["data"] for e in selected("order_update", connection="primary")
                   if isinstance(e.get("data"), dict) and key(e["data"]) == identity
                   and str(e["data"].get("OrderSysID", "")).strip()]
        require(updates, f"no private venue order callback {request}")
        require(all(row.get("OrderMemoBytes") == list(memo) for row in updates),
                f"private callback memo mismatch {request}")
        primary = one_match(order_rows(62 if request == 50 else 82, "primary"), identity, "primary query")
        recovered = one_match(order_rows(132, "replacement"), identity, "replacement query")
        final = one_match(order_rows(112, "replacement"), identity, "post-cleanup query")
        system_id = str(primary.get("OrderSysID", "")).strip()
        require(system_id and all(str(row.get("OrderSysID", "")).strip() == system_id
                                  for row in updates + [recovered, final]), "OrderSysID conflict")
        for row in (primary, recovered, final):
            require(row.get("OrderMemoBytes") == list(memo), f"query memo mismatch {request}")
        if request == 70:
            require(primary["OrderStatus"] == recovered["OrderStatus"] == "3", "close not resting")
            require(final["OrderStatus"] == "5", "close not canceled")
            canceled = [e["data"] for e in selected("order_update", connection="replacement")
                        if isinstance(e.get("data"), dict) and key(e["data"]) == identity
                        and e["data"].get("OrderStatus") == "5"]
            require(canceled and all(row.get("OrderMemoBytes") == list(memo) for row in canceled),
                    "canceled callback memo mismatch")
    released = selected("test_trader_released")
    require(len(released) == 1, "missing Trader replacement evidence")
    row = released[0]["data"]
    require((row["old_front"], row["old_session"]) != (row["new_front"], row["new_session"]),
            "replacement not distinct")
    print("PASS: same-day exact OrderMemo echo in callbacks, queries, replacement session and canceled order")
    print("NOT VERIFIED: process restart, trading-day rollover, rejection echo, live broker, collision/recovery architecture")

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        verify(args.directory)
    except (ValueError, KeyError, OSError, TypeError) as error:
        parser.exit(1, f"FAIL: {error}\n")
