#!/usr/bin/env python3
"""Offline byte comparison for one ctp-capture settlement request. Never print private input."""
import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re


class CaptureMismatch(ValueError):
    """Only fixed, non-sensitive diagnostics may be printed."""


def require(condition, reason):
    if not condition:
        raise CaptureMismatch(reason)


def check(events, body, expected_hash):
    result = inspect_delivery(events, body, expected_hash)
    require(result["status"] == "BYTES_MATCH", "sequence")
    return result


def inspect_delivery(events, body, expected_hash):
    """Check captured byte order independently of native sequence continuity."""
    digest = sha256()
    all_zero = True
    sequential = True
    query = None
    scope = None
    last = False
    previous = None
    fragments = size = dated = 0
    for line in events:
        digest.update(line)
        event = json.loads(line)
        require(isinstance(event, dict), "event")
        kind = event.get("kind")
        if kind not in ("settlement_query", "settlement_statement"):
            continue
        require(type(event.get("request_id")) is int and event["request_id"] == 17, "request")
        row = event["data"]
        if kind == "settlement_query":
            require(query is None and isinstance(row, dict), "duplicate or missing query")
            query = row
            require(re.fullmatch(r"(?:[0-9]{8})?", query["TradingDay"])
                    and query["CurrencyID"] in ("", "CNY"), "query scope")
            continue
        require(query is not None and not last and event["domain"] == "Trader", "response order")
        error = event["error_id"]
        require(error is None or (type(error) is int and error == 0), "response error")
        last = event["is_last"]
        require(type(last) is bool, "terminal flag")
        if row is None:
            require(last, "empty intermediate response")
            continue
        require(isinstance(row, dict), "fragment")
        day, currency = row["TradingDay"], row["CurrencyID"]
        require(re.fullmatch(r"(?:[0-9]{8})?", day) and currency in ("", "CNY"), "fragment scope")
        for field in ("TradingDay", "CurrencyID"):
            require(not row[field] or not query[field] or row[field] == query[field], "query conflict")
        current = (event["connection"], row["account_alias"], row["SettlementID"], day, currency)
        require(current[0] in ("primary", "replacement") and current[1] == "A"
                and type(current[2]) is int and scope in (None, current), "mixed fragments")
        scope = current
        seq = row["SequenceNo"]
        require(type(seq) is int, "sequence")
        all_zero = all_zero and seq == 0
        sequential = sequential and (previous is None or seq == previous + 1)
        previous = seq
        count = row["content_bytes"]
        require(type(count) is int and 0 <= count <= 501, "fragment size")
        chunk = body.read(count)
        require(len(chunk) == count and sha256(chunk).hexdigest() == row["content_sha256"], "fragment hash")
        size += count
        fragments += 1
        dated += bool(day)
    require(digest.hexdigest() == expected_hash, "events hash")
    require(last and size and not body.read(1), "empty, unfinished or trailing data")
    require(sequential or all_zero, "sequence")
    return {"status": "BYTES_MATCH" if sequential else "CAPTURE_ORDER_ONLY_ALL_ZERO_SEQUENCE",
            "fragments": fragments, "bytes": size,
            "explicit_day_requested": bool(query["TradingDay"]), "dated_fragments": dated}


def self_test():
    chunks = [b"private", b" statement"]
    query = dict(kind="settlement_query", request_id=17, data=dict(TradingDay="20261201", CurrencyID=""))
    rows = [dict(kind="settlement_statement", domain="Trader", connection="primary",
                 request_id=17, is_last=False, error_id=None,
                 data=dict(TradingDay="", CurrencyID="CNY", account_alias="A", SettlementID=1,
                           SequenceNo=i, content_bytes=len(chunk), content_sha256=sha256(chunk).hexdigest()))
            for i, chunk in enumerate(chunks)]
    end = dict(rows[-1], data=None, is_last=True)
    body = b"".join(chunks)
    valid = [query, *rows, end]

    def run(records, content=body, digest=None):
        raw = b"".join(json.dumps(r).encode() + b"\n" for r in records)
        return check(BytesIO(raw), BytesIO(content), digest or sha256(raw).hexdigest())

    expected = dict(status="BYTES_MATCH", fragments=2, bytes=len(body),
                    explicit_day_requested=True, dated_fragments=0)
    require(run(valid) == expected, "null terminal")
    require(run([query, rows[0], dict(rows[1], is_last=True)]) == expected, "data terminal")
    zero = [query, rows[0], dict(rows[1], data=dict(rows[1]["data"],SequenceNo=0)), end]
    raw = b"".join(json.dumps(r).encode() + b"\n" for r in zero)
    observed = inspect_delivery(BytesIO(raw),BytesIO(body),sha256(raw).hexdigest())
    require(observed["status"]=="CAPTURE_ORDER_ONLY_ALL_ZERO_SEQUENCE", "zero sequence diagnostic")
    for tampered in (body[:-1],body.upper(),body+b"x"):
        try:
            inspect_delivery(BytesIO(raw),BytesIO(tampered),sha256(raw).hexdigest())
        except CaptureMismatch:
            continue
        raise AssertionError("accepted corrupt zero sequence")
    bad = [(valid, body[:-1]), (valid, body + b"x"), (valid, body.upper()), (valid, body, "0" * 64),
           (valid[1:],), (valid[:-1],), (valid + [end],), ([query, end], b""),
           (valid + [query],), ([query, *rows, dict(end, error_id=1)],)]
    for field, value in (("SequenceNo", 0), ("SequenceNo", 3), ("content_bytes", 502), ("SettlementID", 2), ("TradingDay", "20261202")):
        bad.append(([query, rows[0], dict(rows[1], data={**rows[1]["data"], field: value}), end],))
    for args in bad:
        try:
            run(*args)
        except CaptureMismatch:
            continue
        raise AssertionError("accepted inconsistent evidence")
    print(f"PASS 2 matching and {len(bad)} rejected synthetic captures")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--events", type=Path)
    parser.add_argument("--body", type=Path)
    parser.add_argument("--events-sha256", help="expected events.jsonl hash from the existing inventory")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    elif args.events and args.body and args.events_sha256:
        try:
            with args.events.open("rb") as events, args.body.open("rb") as body:
                print(json.dumps(check(events, body, args.events_sha256)))
        except CaptureMismatch as error:
            raise SystemExit(f"UNVERIFIED: {error}") from None
        except (OSError, ValueError, KeyError, TypeError, RecursionError):
            raise SystemExit("UNVERIFIED: missing, malformed, incomplete or inconsistent capture") from None
    else:
        parser.error("provide --events, --body and --events-sha256 together or use --self-test")
