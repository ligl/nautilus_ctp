#!/usr/bin/env python3
"""Extract native daily-statistics observations; never certify finality."""
import argparse
import csv
from collections import Counter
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


def review_capture_metadata(path, states, cutoff, stream):
    """Compare sidecars to the recorded stream, not to an inferred market state."""
    result = {"status": "LEGACY_NO_METADATA", "issues": [], "sha256": {},
              "native_stream_coverage": "NOT_ESTABLISHED"}
    symbols = states.keys()
    issues = result["issues"]
    documents = {}
    for name in ("capture-request.json", "summary.json"):
        try:
            raw = (path.parent / name).read_bytes()
        except FileNotFoundError:
            continue
        result["sha256"][name] = hashlib.sha256(raw).hexdigest()
        try:
            doc = json.loads(raw)
            if not isinstance(doc, dict):
                raise ValueError("Expected object")
            documents[name] = doc
        except (ValueError, UnicodeError):
            issues.append("INVALID_" + name.upper())
    if not result["sha256"]:
        return result
    request = documents.get("capture-request.json")
    summary = documents.get("summary.json")
    if request is None or summary is None:
        result["status"] = "INCOMPLETE_METADATA"
        issues.append("MISSING_OR_INVALID_SIDECAR")
        return result

    result["status"] = "INCONSISTENT_METADATA"
    if summary.get("request") != request:
        issues.append("REQUEST_SUMMARY_MISMATCH")
    # Keep output limited to known fields; do not copy arbitrary sidecar contents.
    environment = request.get("environment")
    result["environment"] = environment if environment in (
        "simnow-simulation", "simnow-7x24", "UNVERIFIED") else "UNVERIFIED"
    result["capture_status"] = summary.get("status") if summary.get("status") in (
        "PASS", "FAIL") else "UNKNOWN"
    result["callback_tail_after_deadline"] = (
        "NOT_DRAINED" if summary.get("callback_tail_after_deadline") == "NOT_DRAINED"
        else "UNVERIFIED")
    # These labels describe configured endpoint pairs only (same exact pair
    # table as the original SDK MD-only capture), not authenticated servers.
    pair = (request.get("configured_trader_front"), request.get("md_front"))
    simulation_pairs = [
        (f"tcp://182.254.243.31:{port}", f"tcp://182.254.243.31:{port + 10}")
        for port in (30001, 30002, 30003)]
    expected_environment = (
        "simnow-simulation" if pair in simulation_pairs else
        "simnow-7x24" if pair == ("tcp://182.254.243.31:40001", "tcp://182.254.243.31:40011")
        else "UNVERIFIED")
    if environment != expected_environment:
        issues.append("ENVIRONMENT_ENDPOINT_MISMATCH")
    if request.get("mode") != "--market-data-only" or any(
            request.get(field) is not False for field in
            ("credentials_recorded", "trader_connected", "orders_submitted")):
        issues.append("NOT_MD_ONLY_REQUEST")
    requested = request.get("requested_instruments")
    if (not isinstance(requested, list) or not requested
            or any(not isinstance(s, str) or not s for s in requested)
            or len(set(requested)) != len(requested)):
        issues.append("INVALID_REQUESTED_INSTRUMENTS")
        return result
    if not set(symbols).issubset(requested):
        issues.append("ANALYSIS_INSTRUMENT_NOT_REQUESTED")
    if stream["non_md_rows"]:
        issues.append("NON_MD_ROWS")

    # A failed/hard-stopped run may contain useful observations, but no
    # completed observation window or exact count equality is claimed.
    if summary.get("status") == "FAIL":
        result["status"] = "CAPTURE_FAILED" if not issues else "INCONSISTENT_METADATA"
        issues.append("CAPTURE_FAILED")
        return result
    if summary.get("status") != "PASS" or summary.get("phase") != "completed":
        issues.append("NOT_COMPLETED")
    if any(summary.get(field) != value for field, value in (
            ("callback_tail_after_deadline", "NOT_DRAINED"),
            ("finality", "NOT_ESTABLISHED"),
            ("native_stream_coverage", "NOT_ESTABLISHED"))):
        issues.append("UNEXPECTED_COVERAGE_DECLARATION")
    if (stream["subscription_terminals"] != 1
            or stream["subscriptions"] != Counter(requested)
            or stream["invalid_subscriptions"]):
        issues.append("SUBSCRIPTION_STREAM_MISMATCH")
    confirmed = summary.get("subscription_symbols_observed")
    if (not isinstance(confirmed, list) or
            any(not isinstance(s, str) for s in confirmed) or
            Counter(confirmed) != Counter(requested)):
        issues.append("SUBSCRIPTION_SUMMARY_MISMATCH")
    counts = {s: stream["post_subscription_counts"][s] for s in requested}
    result["recorded_quote_counts_after_subscription_terminal"] = counts
    result["recorded_quote_count_total"] = sum(stream["post_subscription_counts"].values())
    reported = summary.get("quote_counts_after_all_subscriptions")
    total = summary.get("quote_snapshots_after_all_subscriptions")
    if (not isinstance(reported, dict) or any(type(v) is not int for v in reported.values())
            or counts != reported or type(total) is not int or total != sum(counts.values())
            or result["recorded_quote_count_total"] != sum(counts.values())
            or stream["unknown_quote_symbols"]):
        issues.append("QUOTE_COUNT_MISMATCH")
    if stream["md_faults"]:
        issues.append("FAULT_IN_COMPLETED_STREAM")

    # Collection uses monotonic duration, while metadata records wall-clock
    # coordinates. Compare their ordering, not exact elapsed nanoseconds.
    try:
        duration = request["requested_observation_seconds"]
        timestamps = (request["started_ns"], summary["observation_started_ns"],
                      summary["observation_finished_ns"], summary["finished_ns"])
        if (type(duration) is not int or not 1 <= duration <= 97200
                or any(not isinstance(t, str) or not t.isascii() or not t.isdecimal()
                       for t in timestamps)):
            raise ValueError("Invalid window")
        started, observation_start, observation_end, finished = map(int, timestamps)
        if not 0 < started <= observation_start < observation_end <= finished:
            raise ValueError("Invalid wall-clock ordering")
        if (stream["min_receipt"] is not None and
                not started <= stream["min_receipt"] <= stream["max_receipt"] <= observation_end):
            issues.append("EVENT_OUTSIDE_CAPTURE_WINDOW")
        result["observation_started_ns"] = str(observation_start)
        result["observation_finished_ns"] = str(observation_end)
        result["requested_observation_seconds"] = duration
        result["receipt_cutoff_inside_observation_window"] = observation_start < cutoff < observation_end
    except (KeyError, TypeError, ValueError):
        issues.append("INVALID_OBSERVATION_WINDOW")

    if not issues:
        result["status"] = "RECORDED_STREAM_CONSISTENT"
    # These are explicit limitations, not reasons to reject raw observations.
    result["daily_close_limitations"] = []
    if expected_environment != "simnow-simulation":
        result["daily_close_limitations"].append("NOT_SIMULATION_ENDPOINT_PAIR")
    if not result.get("receipt_cutoff_inside_observation_window"):
        result["daily_close_limitations"].append("CUTOFF_NOT_INSIDE_OBSERVATION_WINDOW")
    if any(counts[s] == 0 for s in symbols if s in counts):
        result["daily_close_limitations"].append("ANALYZED_SYMBOL_WITH_ZERO_OBSERVATION_FRAMES")
    result["target_day_cutoff_observations"] = {
        symbol: {"before": state["before_receipt_cutoff"],
                 "at_or_after": state["at_or_after_receipt_cutoff"]}
        for symbol, state in states.items()}
    if any(not state["before_receipt_cutoff"] or not state["at_or_after_receipt_cutoff"]
           for state in states.values()):
        result["daily_close_limitations"].append("TARGET_DAY_CUTOFF_NOT_BRACKETED_BY_ALL_SYMBOLS")
    if any(state["receipt_regressions"] for state in states.values()):
        result["daily_close_limitations"].append("TARGET_DAY_RECEIPT_REGRESSION")
    result["daily_close_limitations"].append("CALLBACK_TAIL_NOT_DRAINED")
    return result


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
    stream_facts = {"non_md_rows": 0, "subscriptions": Counter(),
                    "subscription_terminals": 0, "invalid_subscriptions": 0,
                    "post_subscription_counts": Counter(), "unknown_quote_symbols": 0,
                    "md_faults": 0, "min_receipt": None, "max_receipt": None}
    with path.open("rb") as stream:
        for line_number, raw in enumerate(stream, 1):
            digest.update(raw)
            event = json.loads(raw)
            if event.get("domain") != "MD":
                stream_facts["non_md_rows"] += 1
                continue
            data = event.get("data") or {}
            kind = event.get("kind")
            symbol = data.get("InstrumentID")
            receipt = int(event["received_ns"])
            if receipt < 0:
                raise ValueError(f"Negative receipt at line {line_number}")
            if stream_facts["min_receipt"] is None:
                stream_facts["min_receipt"] = stream_facts["max_receipt"] = receipt
            else:
                stream_facts["min_receipt"] = min(stream_facts["min_receipt"], receipt)
                stream_facts["max_receipt"] = max(stream_facts["max_receipt"], receipt)
            if kind == "subscribe":
                if (stream_facts["subscription_terminals"]
                        or event.get("error_id") not in (None, 0)):
                    stream_facts["invalid_subscriptions"] += 1
                if isinstance(symbol, str) and symbol:
                    stream_facts["subscriptions"][symbol] += 1
                elif event.get("data") is not None or event.get("is_last") is not True:
                    stream_facts["invalid_subscriptions"] += 1
                if event.get("is_last") is True:
                    stream_facts["subscription_terminals"] += 1
            if kind == "quote_snapshot" and stream_facts["subscription_terminals"]:
                # Count in log order, across all trading days and instruments.
                # Callback receipt can precede the start of the receive loop.
                if isinstance(symbol, str) and symbol:
                    stream_facts["post_subscription_counts"][symbol] += 1
                else:
                    stream_facts["unknown_quote_symbols"] += 1
            if kind == "front_disconnected":
                stream_facts["md_faults"] += 1
                disconnects.append({"line": line_number, "received_ns": str(receipt)})
            if event.get("error_id") not in (None, 0) or kind == "error":
                stream_facts["md_faults"] += 1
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
            signature = tuple(row[f] for f in ("ExchangeID",) + FIELDS)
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
            "capture_metadata": review_capture_metadata(path, states, cutoff, stream_facts),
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
        return (item.get("ExchangeID"), *(number(item.get(field), field)
                   for field in REFERENCE_FIELDS + ("SettlementPrice",)))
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
