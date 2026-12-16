#!/usr/bin/env python3
"""Compare native CTP and raw GM futures snapshots; no merging or repair."""
import argparse
import ast
import json
import os
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass
from datetime import date, datetime, timedelta

from goldminer_tool import (ROOT, TZ, dec, futures_identity, integer, instrument_facts, nonempty_path, plans,
                resolve_instrument, sha, stamp, tick_rows, write_json)

FIELDS = ("volume", "turnover", "last", "open", "high", "low", "open_interest",
          "bid_price", "bid_volume", "ask_price", "ask_volume")


@dataclass(frozen=True)
class Snapshot:
    time: datetime
    ordinal: int
    values: tuple
    receipt_ns: int | None = None

    @property
    def counters(self):
        return self.values[:2]

    def evidence(self):
        return {"time": self.time, "ordinal": self.ordinal, "receipt_ns": self.receipt_ns,
                "fields": dict(zip(FIELDS, self.values, strict=True))}


def scope(symbol, day, start, end, phase="continuous"):
    if phase not in ("continuous", "auction_ordering", "auction_matching"):
        raise ValueError("unknown research phase")
    exchange, _, product, _ = futures_identity(symbol)
    if start >= end or not any(a <= start < end <= b and category == phase
                               for a, b, category in plans(symbol, day).get(day, [])):
        raise ValueError(f"request must be within one {product.upper()} {phase} phase of the selected trading day")
    return exchange, product.upper()


def native_time(raw):
    ms = raw["UpdateMillisec"]
    if type(ms) is not int or not 0 <= ms < 1000:
        raise ValueError("invalid native UpdateMillisec")
    coordinate = raw["ActionDay"] + " " + raw["UpdateTime"]
    t = datetime.strptime(coordinate, "%Y%m%d %H:%M:%S")
    if t.strftime("%Y%m%d %H:%M:%S") != coordinate:
        raise ValueError("invalid native source coordinate")
    return t.replace(tzinfo=TZ, microsecond=ms * 1000)


def native_values(raw):
    return (integer(raw["Volume"]), dec(raw["Turnover"]), dec(raw["LastPrice"]),
            dec(raw["OpenPrice"]), dec(raw["HighestPrice"]), dec(raw["LowestPrice"]),
            dec(raw["OpenInterest"]), dec(raw["BidPrice1"]), integer(raw["BidVolume1"]),
            dec(raw["AskPrice1"]), integer(raw["AskVolume1"]))


def gm_values(raw):
    book = ast.literal_eval(raw["quotes"])
    if not isinstance(book, list) or not book or not isinstance(book[0], dict):
        raise ValueError("missing GM L1 book")
    level = book[0]
    return (integer(raw["cum_volume"]), dec(raw["cum_amount"]), dec(raw["price"]),
            dec(raw["open"]), dec(raw["high"]), dec(raw["low"]), dec(raw["cum_position"]),
            dec(level["bid_p"]), integer(level["bid_v"]), dec(level["ask_p"]),
            integer(level["ask_v"]))


def events(path):
    with path.open(encoding="utf-8") as stream:
        for ordinal, line in enumerate(stream, 1):
            row = json.loads(line)
            if row.get("domain") == "MD":
                yield ordinal, row


def selected_quote(event, raw_symbol):
    return (event.get("kind") == "quote_snapshot"
            and (event.get("data") or {}).get("InstrumentID") == raw_symbol)


def load_native(path, raw_symbol, day, start, end, connection, exchange="SHFE"):
    connections = {e.get("connection") for _, e in events(path) if selected_quote(e, raw_symbol)}
    if any(not isinstance(c, str) or not c for c in connections):
        raise ValueError("native snapshots require an identified MD connection")
    if connection is None and len(connections) == 1:
        connection = next(iter(connections))
    if connection not in connections:
        raise ValueError("select one native connection with target snapshots; found " + str(sorted(connections)))
    rows = []
    metadata = Counter()
    for ordinal, event in events(path):
        if event.get("connection") != connection:
            continue
        kind = event.get("kind")
        if kind in {"front_connected", "front_disconnected", "subscribe", "unsubscribe", "error"}:
            metadata[kind] += 1
        if event.get("error_id") not in (None, 0):
            metadata["error_responses"] += 1
        if not selected_quote(event, raw_symbol):
            continue
        raw = event["data"]
        if raw.get("ExchangeID") not in ("", exchange):
            raise ValueError(f"unexpected native exchange at line {ordinal}")
        # Do not substitute receipt time, shift ActionDay, or infer an absent day.
        t = native_time(raw)
        if raw.get("TradingDay") == day.strftime("%Y%m%d"):
            metadata["target_day_action_date:" + t.date().isoformat()] += 1
            if not start <= t < end:
                metadata["target_day_outside_scope"] += 1
        if not start <= t < end:
            continue
        if raw["TradingDay"] != day.strftime("%Y%m%d"):
            raise ValueError(f"native TradingDay disagrees with scope at line {ordinal}")
        receipt = event["received_ns"]
        if not isinstance(receipt, str) or not receipt.isdigit():
            raise ValueError(f"invalid native receipt at line {ordinal}")
        if raw["ExchangeID"] == "":
            metadata["blank_exchange_in_scope"] += 1
        rows.append(Snapshot(t, ordinal, native_values(raw), int(receipt)))
    return rows, connection, dict(metadata)


def load_gm(path, symbol, start, end):
    futures_identity(symbol)
    rows = []
    for ordinal, raw in enumerate(tick_rows(path), 1):
        if raw["symbol"] != symbol:
            raise ValueError(f"unexpected GM symbol at record {ordinal}")
        t = stamp(raw["created_at"])
        # Observe the source label without imposing any market's timestamp grid.
        fraction = raw["created_at"].partition(".")[2]
        digits = fraction.split("+", 1)[0].split("-", 1)[0].rstrip("Z")
        if len(digits) > 6 and any(c != "0" for c in digits[6:]):
            raise ValueError(f"unsupported GM sub-microsecond time at record {ordinal}")
        if start <= t < end:
            rows.append(Snapshot(t, ordinal, gm_values(raw)))
    return rows


def stats(rows):
    return {"rows": len(rows),
            "first_source_time": min((r.time for r in rows), default=None),
            "last_source_time": max((r.time for r in rows), default=None),
            "timestamp_regressions": sum(b.time < a.time for a, b in zip(rows, rows[1:])),
            "volume_regressions": sum(b.counters[0] < a.counters[0] for a, b in zip(rows, rows[1:])),
            "turnover_regressions": sum(b.counters[1] < a.counters[1] for a, b in zip(rows, rows[1:])),
            "receipt_regressions": sum(b.receipt_ns < a.receipt_ns for a, b in zip(rows, rows[1:])
                                       if a.receipt_ns is not None and b.receipt_ns is not None)}


def group_rows(rows, key):
    groups = defaultdict(list)
    for row in rows:
        groups[key(row)].append(row)
    return groups


def compare_groups(native, gm, path, by_counter=False, gm_offset=timedelta(0)):
    key = (lambda r: r.counters) if by_counter else (lambda r: r.time)
    gm_key = key if by_counter else lambda r: r.time - gm_offset
    a, b = group_rows(native, key), group_rows(gm, gm_key)
    counts = Counter()
    with path.open("x", encoding="utf-8") as out:
        for k in sorted(a.keys() | b.keys()):
            left, right = a.get(k, []), b.get(k, [])
            if not left:
                status = "gm_only"
            elif not right:
                status = "native_only"
            elif by_counter and (len(left) != 1 or len(right) != 1):
                status = "ambiguous_counter_group"
            elif [r.values for r in left] == [r.values for r in right]:
                status = "equal"
            else:
                status = "different"
            record = {"key": k, "status": status,
                      "native": [r.evidence() for r in left], "gm": [r.evidence() for r in right]}
            if len(left) == len(right) == 1:
                record["gm_minus_native_source_us"] = (
                    (right[0].time - left[0].time) // timedelta(microseconds=1))
                record["different_fields"] = [name for name, l, r in zip(
                    FIELDS, left[0].values, right[0].values, strict=True) if l != r]
            out.write(json.dumps(record, default=str, ensure_ascii=False) + "\n")
            counts[status] += 1
    return dict(counts)


def verify_label_offset(native, gm, start, end, offset, out, context):
    """Explicit hypothesis over the whole native window, without rewriting either source."""
    counts = compare_groups(native, gm, out / "alignment-groups.jsonl", gm_offset=offset)
    offsets, fields = Counter(), Counter()
    different = 0
    for a, b in zip(native, gm):
        delta = (b.time - a.time) // timedelta(microseconds=1)
        offsets[delta] += 1
        if a.values != b.values:
            different += 1
            fields.update(name for name, l, r in zip(FIELDS, a.values, b.values, strict=True)
                          if l != r)
    expected = offset // timedelta(microseconds=1)
    anomaly = any(v for rows in (native, gm) for k, v in stats(rows).items()
                  if k.endswith("_regressions"))
    matched = (bool(native) and len(native) == len(gm) and different == 0
               and offsets == {expected: len(native)} and set(counts) == {"equal"}
               and not anomaly)
    status = ("HYPOTHESIS_MATCHED" if matched else "NO_OBSERVATIONS" if not native or not gm
              else "HYPOTHESIS_NOT_MATCHED")
    report = {**context, "status": status, "expected_gm_minus_native_us": expected,
              "native_request": [start, end], "gm_label_request": [start + offset, end + offset],
              "ctp_rows": len(native), "gm_rows": len(gm),
              "paired_rows": min(len(native), len(gm)), "mismatched_rows": different,
              "unpaired_ctp_rows": max(0, len(native) - len(gm)),
              "unpaired_gm_rows": max(0, len(gm) - len(native)),
              "different_fields": dict(fields), "source_offset_us": dict(offsets),
              "groups_after_alignment": counts, "source_regression_observed": anomaly,
              "native_coverage": "NOT_ESTABLISHED", "repair_authorized": False,
              "ordinal_pairing": "diagnostic; not identity when rows differ"}
    write_json(out / "alignment-report.json", report)
    return 0 if matched else 2 if status == "NO_OBSERVATIONS" else 1


def compare(native_path, gm_path, instrument, symbol, day, start, end, out, connection=None,
            gm_label_offset_ms=None, phase="continuous"):
    exchange, raw_symbol, _, _ = futures_identity(symbol)
    if out.exists():
        raise ValueError("output directory already exists")
    paths = {"native": native_path, "gm": gm_path, "instrument": instrument}
    calendar = ROOT / "config/calendar" / exchange
    for p in [calendar / "schedule.toml", *sorted(calendar.glob("[0-9][0-9][0-9][0-9].toml"))]:
        paths["calendar/" + p.name] = p
    for name in ("capture-request.json", "summary.json"):
        p = native_path.parent / name
        if p.is_file():
            paths["native_sidecar/" + name] = p
    hashes = {name: sha(p) for name, p in paths.items()}
    scope(symbol, day, start, end, phase)
    definition = instrument_facts(instrument, raw_symbol, exchange)
    if not definition[4] <= day.strftime("%Y%m%d") <= definition[5]:
        raise ValueError("instrument lifetime does not cover selected trading day")
    native, connection, lifecycle = load_native(native_path, raw_symbol, day, start, end, connection, exchange)
    gm = load_gm(gm_path, symbol, start, end)
    offset = timedelta(milliseconds=gm_label_offset_ms) if gm_label_offset_ms is not None else None
    aligned_gm = (load_gm(gm_path, symbol, start + offset, end + offset)
                  if offset is not None else None)
    if hashes != {name: sha(p) for name, p in paths.items()}:
        raise ValueError("input changed while reading; use immutable captures")
    nstats, gstats = stats(native), stats(gm)
    overlap = None
    if native and gm:
        lo = max(nstats["first_source_time"], gstats["first_source_time"])
        hi = min(nstats["last_source_time"], gstats["last_source_time"])
        if lo <= hi:
            overlap = (lo, hi)
    ncommon = [r for r in native if overlap and overlap[0] <= r.time <= overlap[1]]
    gcommon = [r for r in gm if overlap and overlap[0] <= r.time <= overlap[1]]
    out.mkdir(parents=True, exist_ok=False)
    times = compare_groups(ncommon, gcommon, out / "timestamp-groups.jsonl")
    counters = compare_groups(ncommon, gcommon, out / "counter-groups.jsonl", by_counter=True)
    anomaly = any(v for summary in (nstats, gstats) for k, v in summary.items()
                  if k.endswith("_regressions"))
    status = ("NO_OBSERVED_OVERLAP" if overlap is None else
              "OBSERVED_GROUPS_DIFFER" if set(times) - {"equal"} else "OBSERVED_GROUPS_EQUAL")
    result = {"symbol": symbol, "trading_day": day, "request": [start, end],
              "observed_overlap": overlap, "status": status, "connection": connection, "phase": phase,
              "input_sha256": hashes, "native": nstats, "gm": gstats,
              "native_outside_overlap": len(native) - len(ncommon),
              "gm_outside_overlap": len(gm) - len(gcommon),
              "native_connection_events": lifecycle, "timestamp_groups": times,
              "counter_groups": counters, "source_regression_observed": anomaly,
              "native_coverage": "NOT_ESTABLISHED",
              "repair_authorized": False,
              "limitations": ["single explicitly selected calendar phase; raw source times, not receipt time",
                              "counter keys are diagnostic and only unique within observed overlap",
                              "no unit scaling, tolerance, timestamp shifting, deduplication or repair",
                              "one-sided observations do not establish packet loss or source authority"]}
    if offset is not None:
        result["alignment_report"] = "alignment-report.json"
    write_json(out / "report.json", result)
    if offset is not None:
        return verify_label_offset(native, aligned_gm, start, end, offset, out,
                                   {"symbol": symbol, "trading_day": day, "connection": connection, "phase": phase,
                                    "input_sha256": hashes})
    return 2 if overlap is None else int(anomaly or status == "OBSERVED_GROUPS_DIFFER")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--native", type=nonempty_path, required=True)
    parser.add_argument("--gm", type=nonempty_path, required=True, help="raw gm_ticks.csv or its archive")
    parser.add_argument("--instrument-capture", default="auto",
                        help="completed native instrument query or auto (local evidence only)")
    parser.add_argument("--symbol", required=True)
    parser.add_argument("--trading-day", type=date.fromisoformat, required=True)
    parser.add_argument("--start", type=stamp, required=True)
    parser.add_argument("--end", type=stamp, required=True, help="exclusive source-time endpoint")
    parser.add_argument("--connection")
    parser.add_argument("--phase", choices=("continuous", "auction_ordering", "auction_matching"),
                        default="continuous", help="one explicitly selected research calendar phase")
    parser.add_argument("--out", type=nonempty_path, required=True)
    parser.add_argument("--gm-label-offset-ms", type=int,
                        help="explicit GM-minus-CTP label hypothesis; separate alignment report and exit status")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        instrument = resolve_instrument(args.symbol, args.instrument_capture)
        result = compare(args.native, args.gm, instrument, args.symbol,
                         args.trading_day, args.start, args.end, args.out, args.connection,
                         args.gm_label_offset_ms, args.phase)
    except (OSError, ValueError, KeyError, TypeError, SyntaxError, ArithmeticError) as exc:
        print("Snapshot comparison failed:", exc, file=sys.stderr)
        return 2
    print("Snapshot comparison:", args.out / "report.json")
    if args.gm_label_offset_ms is not None:
        print("Label alignment:", args.out / "alignment-report.json")
    return result


if __name__ == "__main__":
    sys.exit(main())

