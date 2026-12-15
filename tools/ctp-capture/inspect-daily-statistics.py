#!/usr/bin/env python3
"""Extract native daily-statistics observations; never certify finality."""
import argparse
import csv
from decimal import Decimal, InvalidOperation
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
                  "first_valid_settlement_before": None,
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
                if (state["first_valid_settlement_before"] is None
                        and valid_positive_price(row, "SettlementPrice")):
                    state["first_valid_settlement_before"] = row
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
        state["settlement_candidates"] = settlement_candidates(state)
    return {"source_sha256": digest.hexdigest(), "trading_day": trading_day,
            "close": close, "close_ns": str(cutoff),
            "instruments": states, "md_disconnects": disconnects,
            "md_errors": md_errors, "finality": "NOT_ESTABLISHED",
            "limitations": ["Cutoff uses receipt, not exchange event time.",
                            "Rows retain raw SDK strings, including sentinels; missing fields are null.",
                            "Last observed values and subscription rows do not certify coverage or finality.",
                            "Compare with independently confirmed exchange daily statistics."]}


# Explicitly normalized independent reference. No source-specific parser
# and no assumption that the reference is official or finalized.
REFERENCE_FIELDS = ("OpenPrice", "HighestPrice", "LowestPrice", "ClosePrice", "Volume")
EXCHANGES = {"SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX"}


def number(value, field):
    if value is None or value == "":
        return None
    try:
        n = Decimal(str(value))
    except InvalidOperation:
        return None
    # CTP DBL_MAX and values outside a representable market price/quantity
    # domain are not evidence. This is an offline sanity check, not the
    # production instrument precision/tick-size validator.
    if not n.is_finite() or abs(n) >= Decimal("1e100"):
        return None
    if field == "Volume" and (n < 0 or n != n.to_integral_value()):
        return None
    return n


def valid_positive_price(row, field):
    # Diagnostic for the positive-price futures under study only.
    # Zero, DBL_MAX, blank and absent fields cannot qualify.
    value = number(row.get(field), field)
    return value is not None and value > 0


def settlement_candidates(state):
    changes = state["after_stat_changes"]
    first_settlement = next((row for row in changes
                             if valid_positive_price(row, "SettlementPrice")), None)
    first_both = next((row for row in changes
                       if valid_positive_price(row, "SettlementPrice")
                       and valid_positive_price(row, "ClosePrice")), None)
    return {
        "first_valid_settlement_after": first_settlement,
        "first_valid_close_and_settlement_after": first_both,
        "valid_settlement_seen_before": state.get("first_valid_settlement_before") is not None,
        "last_observed_after": state["last_after"],
    }


def load_reference(path, trading_day, symbols):
    raw = path.read_bytes()
    import io
    reader = csv.DictReader(io.StringIO(raw.decode("utf-8-sig")))
    required = {"ExchangeID", "InstrumentID", "TradingDay", "source", *REFERENCE_FIELDS}
    if not required.issubset(reader.fieldnames or ()):
        raise ValueError("Reference CSV lacks required columns")
    records = {}
    for row in reader:
        symbol = row["InstrumentID"]
        if row["TradingDay"] != trading_day or symbol not in symbols:
            raise ValueError("Reference row outside requested day/instruments")
        if (symbol in records or row["ExchangeID"] not in EXCHANGES
                or not row["source"].strip()):
            raise ValueError("Duplicate reference or missing exchange/source identity")
        for field in REFERENCE_FIELDS:
            if row[field] != "" and number(row[field], field) is None:
                raise ValueError(f"Invalid reference {symbol} {field}")
        if number(row["Volume"], "Volume") is None:
            raise ValueError(f"Missing reference volume for {symbol}")
        if row.get("SettlementPrice") not in (None, ""):
            if not valid_positive_price(row, "SettlementPrice"):
                raise ValueError(f"Invalid reference {symbol} SettlementPrice")
        records[symbol] = row
    if set(records) != set(symbols):
        raise ValueError("Reference must cover every requested instrument")
    return records, hashlib.sha256(raw).hexdigest()


def compare_row(row, reference):
    if row is None:
        return {"status": "NO_OBSERVATION", "fields": {}}
    if row["ExchangeID"] != reference["ExchangeID"]:
        return {"status": "IDENTITY_UNVERIFIED", "fields": {}}
    fields = {}
    for field in REFERENCE_FIELDS:
        a, b = number(row.get(field), field), number(reference[field], field)
        status = ("REFERENCE_MISSING" if b is None else
                  "OBSERVATION_MISSING_OR_INVALID" if a is None else
                  "MATCH" if a == b else "DIFFERENT")
        fields[field] = {"observed": row.get(field), "reference": reference[field],
                         "status": status}
    statuses = {f["status"] for f in fields.values()}
    status = ("DIFFERENT" if "DIFFERENT" in statuses else
              "MATCH" if statuses == {"MATCH"} else "INCOMPLETE")
    return {"status": status, "line": row["line"], "received_ns": row["received_ns"],
            "fields": fields}


def compare_settlement_candidate(row, reference, later):
    result = compare_row(row, reference)
    if row is None:
        return result
    if reference.get("SettlementPrice") not in (None, ""):
        observed = number(row.get("SettlementPrice"), "SettlementPrice")
        expected = number(reference["SettlementPrice"], "SettlementPrice")
        result["settlement_price"] = (
            "IDENTITY_UNVERIFIED" if result["status"] == "IDENTITY_UNVERIFIED" else
            "OBSERVATION_MISSING_OR_INVALID" if not valid_positive_price(row, "SettlementPrice") else
            "MATCH" if observed == expected else "DIFFERENT")
    else:
        result["settlement_price"] = "NO_REFERENCE"
    def signature(item):
        return tuple(number(item.get(field), field) for field in REFERENCE_FIELDS + ("SettlementPrice",))
    result["later_changed_lines"] = [
        item["line"] for item in later if item["line"] > row["line"]
        and signature(item) != signature(row)]
    result["later_nonmatching_lines"] = [
        item["line"] for item in later if item["line"] > row["line"]
        and compare_row(item, reference)["status"] != "MATCH"]
    return result


def compare_reference(report, path):
    refs, digest = load_reference(path, report["trading_day"], report["instruments"])
    result = {}
    for symbol, state in report["instruments"].items():
        reference = refs[symbol]
        # Compare all retained statistic-change coordinates, and both
        # ends of the receipt cutoff. A match can precede a later change.
        after = [compare_row(row, reference) for row in state["after_stat_changes"]]
        candidates = settlement_candidates(state)
        result[symbol] = {
            "settlement_candidates": {
                "first_valid_settlement_after": compare_settlement_candidate(
                    candidates["first_valid_settlement_after"], reference,
                    state["after_stat_changes"]),
                "first_valid_close_and_settlement_after": compare_settlement_candidate(
                    candidates["first_valid_close_and_settlement_after"], reference,
                    state["after_stat_changes"]),
                "valid_settlement_seen_before": candidates["valid_settlement_seen_before"],
            },
            "exchange": reference["ExchangeID"], "source": reference["source"],
            "last_before": compare_row(state["last_before"], reference),
            "first_after": compare_row(state["first_after"], reference),
            "last_after": compare_row(state["last_after"], reference),
            "after_stat_changes": after,
            "first_matching_change": next((r["line"] for r in after if r["status"] == "MATCH"), None),
        }
    report["reference_comparison"] = {
        "sha256": digest, "instruments": result,
        "limitations": "Caller-supplied normalized reference; no verification of provenance or finality. "
                       "Missing OHLC, including zero-volume days, is not a match. "
                       "Blank exchange identity is not inferred from symbol spelling. "
                       "Settlement candidates use positive numeric fields and receipt cutoff only; "
                       "they are retrospective tests of a trigger, not a finality guarantee."
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("events", type=Path)
    parser.add_argument("--trading-day", required=True, help="CTP YYYYMMDD")
    parser.add_argument("--close", required=True, help="Explicit ISO timestamp with UTC offset")
    parser.add_argument("--instrument", nargs="+", required=True)
    parser.add_argument("--reference", type=Path, help="Normalized independent daily statistics CSV")
    args = parser.parse_args()
    path = args.events / "events.jsonl" if args.events.is_dir() else args.events
    report = analyze(path, args.trading_day, args.close, args.instrument)
    if args.reference:
        compare_reference(report, args.reference)
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
