#!/usr/bin/env python3
"""Extract native daily-statistics observations; never certify finality."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path

FIELDS = ("OpenPrice", "HighestPrice", "LowestPrice", "ClosePrice",
          "SettlementPrice", "Volume", "Turnover", "OpenInterest")
CONTEXT = ("ExchangeID", "TradingDay", "ActionDay", "UpdateTime",
           "UpdateMillisec", "LastPrice", "PreSettlementPrice",
           "PreClosePrice", "PreOpenInterest")


def cutoff_ns(value):
    dt = datetime.fromisoformat(value)
    if dt.utcoffset() is None:
        raise ValueError("Close must include an explicit UTC offset")
    delta = dt.astimezone(timezone.utc) - datetime(1970, 1, 1, tzinfo=timezone.utc)
    return ((delta.days * 86400 + delta.seconds) * 1000000 + delta.microseconds) * 1000


def quantity(data):
    value = data.get("Volume")
    return value if type(value) is int and value >= 0 else None


def analyze(path, trading_day, close, symbols):
    datetime.strptime(trading_day, "%Y%m%d")
    if len(trading_day) != 8 or not symbols or len(set(symbols)) != len(symbols):
        raise ValueError("Explicit trading day and distinct instruments required")
    cutoff = cutoff_ns(close)
    states = {s: {"frames": 0, "before_receipt_cutoff": 0,
                  "at_or_after_receipt_cutoff": 0,
                  "last_before": None, "first_after": None, "last_after": None,
                  "after_stat_changes": [], "exchange_ids": [],
                  "other_trading_days": {}, "successful_subscription_rows": 0,
                  "receipt_regressions": 0} for s in symbols}
    previous_receipt = {}
    previous_signature = {}
    digest = hashlib.sha256()
    disconnects, md_errors = [], []
    with path.open("rb") as stream:
        for line_number, raw in enumerate(stream, 1):
            digest.update(raw)
            event = json.loads(raw)
            if event.get("domain") != "MD":
                continue
            data = event.get("data") or {}
            kind = event.get("kind")
            symbol = data.get("InstrumentID")
            receipt = int(event["received_ns"])
            if receipt < 0:
                raise ValueError(f"Negative receipt at line {line_number}")
            if kind == "front_disconnected":
                disconnects.append({"line": line_number, "received_ns": str(receipt)})
            if event.get("error_id") not in (None, 0) or kind == "error":
                md_errors.append({"line": line_number, "kind": kind,
                                  "error_id": event.get("error_id")})
            if symbol not in states:
                continue
            state = states[symbol]
            if kind == "subscribe" and event.get("error_id") in (None, 0):
                state["successful_subscription_rows"] += 1
            if kind != "quote_snapshot":
                continue
            if data.get("TradingDay") != trading_day:
                day = str(data.get("TradingDay"))
                state["other_trading_days"][day] = state["other_trading_days"].get(day, 0) + 1
                continue
            exchange = data.get("ExchangeID")
            if exchange and exchange not in state["exchange_ids"]:
                state["exchange_ids"].append(exchange)
            state["frames"] += 1
            if receipt < previous_receipt.get(symbol, receipt):
                state["receipt_regressions"] += 1
            previous_receipt[symbol] = receipt
            row = {"line": line_number, "received_ns": str(receipt),
                   **{field: data.get(field) for field in CONTEXT + FIELDS}}
            signature = tuple(row[f] for f in FIELDS)
            if receipt < cutoff:
                state["before_receipt_cutoff"] += 1
                state["last_before"] = row
            else:
                state["at_or_after_receipt_cutoff"] += 1
                if state["first_after"] is None:
                    state["first_after"] = row
                if previous_signature.get(symbol) != signature or state["last_after"] is None:
                    state["after_stat_changes"].append(row)
                state["last_after"] = row
            previous_signature[symbol] = signature

    for state in states.values():
        before = quantity(state["last_before"] or {})
        after = quantity(state["last_after"] or {})
        state["volume_change_across_receipt_cutoff"] = (
            after - before if before is not None and after is not None else None)
    return {"source_sha256": digest.hexdigest(), "trading_day": trading_day,
            "close": close, "close_ns": str(cutoff),
            "instruments": states, "md_disconnects": disconnects,
            "md_errors": md_errors, "finality": "NOT_ESTABLISHED",
            "limitations": ["Cutoff uses receipt, not exchange event time.",
                            "Rows retain raw SDK strings, including sentinels; missing fields are null.",
                            "Last observed values and subscription rows do not certify coverage or finality.",
                            "Compare with independently confirmed exchange daily statistics."]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("events", type=Path)
    parser.add_argument("--trading-day", required=True, help="CTP YYYYMMDD")
    parser.add_argument("--close", required=True, help="Explicit ISO timestamp with UTC offset")
    parser.add_argument("--instrument", nargs="+", required=True)
    args = parser.parse_args()
    path = args.events / "events.jsonl" if args.events.is_dir() else args.events
    print(json.dumps(analyze(path, args.trading_day, args.close, args.instrument),
                     ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
