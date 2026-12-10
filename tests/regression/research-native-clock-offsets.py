#!/usr/bin/env python3
"""Audit signed CTP source/receipt offsets, not pure network latency.

Inputs are native events.jsonl files, in recorded order. Never pool
environments, captures, connections or trading days. The future-limit counts
are timestamp candidates, not proof of production acceptance/rejection.
"""
import argparse
import csv
import hashlib
import json
import re
import subprocess
from collections import defaultdict
from datetime import datetime, timezone, timedelta
from pathlib import Path
from zoneinfo import ZoneInfo

TZ = ZoneInfo("Asia/Shanghai")
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
NS = 1_000_000_000
FUTURE_LIMIT = 2 * NS
ROOT = Path(__file__).resolve().parents[2]


def ns(value):
    delta = value - EPOCH
    return (delta.days * 86400 + delta.seconds) * NS + delta.microseconds * 1000


def unsigned(value):
    if isinstance(value, bool) or not re.fullmatch(r"[0-9]+", str(value)):
        raise ValueError("invalid unsigned integer")
    result = int(value)
    if result >= 2**64:
        raise ValueError("outside u64")
    return result


def parse_pair(event):
    raw = event["data"]
    day, clock = raw["ActionDay"], raw["UpdateTime"]
    if not re.fullmatch(r"[0-9]{8}", day) or not re.fullmatch(r"[0-9]{2}:[0-9]{2}:[0-9]{2}", clock):
        raise ValueError("invalid source date/time format")
    ms = unsigned(raw["UpdateMillisec"])
    if ms >= 1000:
        raise ValueError("invalid UpdateMillisec")
    source = datetime.strptime(day + clock, "%Y%m%d%H:%M:%S").replace(tzinfo=TZ)
    return ns(source) + ms * 1_000_000, unsigned(event["received_ns"])


def distribution(values):
    if not values:
        return {"n": 0}
    ordered = sorted(values)
    result = {"n": len(ordered), "min_ns": ordered[0], "max_ns": ordered[-1]}
    for p in (1, 5, 50, 95, 99):
        # Nearest rank (ceil(p*n/100)), integer arithmetic.
        result[f"p{p:02}_ns"] = ordered[(p * len(ordered) + 99) // 100 - 1]
    return result


def summarize(rows):
    offsets = [row["offset_ns"] for row in rows]
    return {
        "offset": distribution(offsets),
        "negative": sum(x < 0 for x in offsets),
        "lead_gt_2s": sum(x < -FUTURE_LIMIT for x in offsets),
        "lead_eq_2s": sum(x == -FUTURE_LIMIT for x in offsets),
        "source_step": distribution([r["source_step_ns"] for r in rows if r["source_step_ns"] is not None]),
        "receipt_step": distribution([r["receipt_step_ns"] for r in rows if r["receipt_step_ns"] is not None]),
        "offset_step": distribution([r["offset_step_ns"] for r in rows if r["offset_step_ns"] is not None]),
        "source_regressions": sum(r["source_step_ns"] is not None and r["source_step_ns"] < 0 for r in rows),
        "receipt_regressions": sum(r["receipt_step_ns"] is not None and r["receipt_step_ns"] < 0 for r in rows),
    }


class PhaseLookup:
    """Optional reported-business-day schedule labels, not admission verdicts."""
    def __init__(self, binary, root, products):
        self.binary, self.root, self.products = binary, root, products
        self.cache = {}
        self.errors = {}

    def classify(self, symbol, exchange, day, source):
        mapping = self.products.get(symbol)
        if not self.binary or mapping is None:
            return "unclassified"
        venue, product = mapping
        if exchange and exchange != venue:
            return "exchange_conflict"
        key = (venue, product, day)
        if key not in self.cache:
            try:
                date = datetime.strptime(day, "%Y%m%d").date().isoformat()
                result = subprocess.run(
                    [str(self.binary), "--root", str(self.root), "sessions", venue, product, date],
                    check=True, capture_output=True, text=True,
                )
                phases = []
                for line in result.stdout.splitlines():
                    reported_day, start, end, phase = line.split("\t")
                    if reported_day != date:
                        raise ValueError("calendar returned unexpected business day")
                    phases.append((ns(datetime.fromisoformat(start.replace("Z", "+00:00"))),
                                   ns(datetime.fromisoformat(end.replace("Z", "+00:00"))), phase))
                self.cache[key] = phases
            except (OSError, ValueError, subprocess.CalledProcessError) as error:
                self.cache[key] = None
                self.errors["/".join(key)] = str(error)
        phases = self.cache[key]
        if phases is None:
            return "calendar_unavailable"
        for start, end, phase in phases:
            if start <= source < end:
                return phase
        if any(end == source and phase == "Continuous" for _, end, phase in phases):
            return "ContinuousEnd"
        # A missing match in the reported day's plan does not prove closure.
        return "outside_reported_day_plan"


def inspect(path, lookup):
    rows, errors = [], []
    previous = {}
    generation = defaultdict(int)
    # Clear adjacent-pair state at recorded lifecycle boundaries. A capture
    # starting with snapshots remains generation 0 with unknown prehistory.
    with path.open(encoding="utf-8") as stream:
        for line_number, line in enumerate(stream, 1):
            try:
                event = json.loads(line)
                if not isinstance(event, dict):
                    raise ValueError("event must be an object")
            except (ValueError, TypeError) as error:
                errors.append({"line": line_number, "error": str(error)})
                previous.clear()
                continue
            if event.get("domain") not in (None, "MD"):
                continue
            connection = str(event.get("connection") or "<legacy>")
            kind = event.get("kind")
            if kind in ("front_connected", "front_disconnected", "error", "unsubscribe") or event.get("error_id") not in (None, 0):
                generation[connection] += 1
                previous = {k: v for k, v in previous.items() if k[0] != connection}
            if kind != "quote_snapshot":
                continue
            try:
                raw = event["data"]
                if not isinstance(raw, dict):
                    raise ValueError("snapshot data must be an object")
                symbol, exchange, day = raw["InstrumentID"], raw.get("ExchangeID", ""), raw["TradingDay"]
                if not isinstance(symbol, str) or not symbol or not isinstance(exchange, str):
                    raise ValueError("invalid snapshot identity")
                if not re.fullmatch(r"[0-9]{8}", day):
                    raise ValueError("invalid TradingDay format")
                datetime.strptime(day, "%Y%m%d")
                source, received = parse_pair(event)
                if source < 0 or source >= 2**64:
                    raise ValueError("source outside UnixNanos")
                key = (connection, generation[connection], exchange, symbol, day)
                prior = previous.get(key)
                offset = received - source
                row = dict(line=line_number, connection=connection, generation=generation[connection],
                           exchange=exchange, instrument=symbol, trading_day=day,
                           phase=lookup.classify(symbol, exchange, day, source),
                           source_ns=source, received_ns=received, offset_ns=offset,
                           source_step_ns=None if prior is None else source-prior[0],
                           receipt_step_ns=None if prior is None else received-prior[1],
                           offset_step_ns=None if prior is None else offset-prior[2],
                           future_candidate=offset < -FUTURE_LIMIT)
                rows.append(row)
                previous[key] = (source, received, offset)
            except (KeyError, TypeError, ValueError, OverflowError) as error:
                errors.append({"line": line_number, "connection": connection, "error": str(error)})
                previous = {k: v for k, v in previous.items() if k[0] != connection}
    groups = defaultdict(list)
    phase_groups = defaultdict(list)
    for row in rows:
        key = tuple(row[k] for k in ("connection", "generation", "exchange", "instrument", "trading_day"))
        groups[key].append(row)
        phase_groups[key + (row["phase"],)].append(row)
    def describe(grouped):
        return [{"group": list(key), **summarize(items)} for key, items in sorted(grouped.items())]
    return rows, {"snapshots": len(rows), "parse_errors": errors,
                  "groups": describe(groups), "phase_groups": describe(phase_groups)}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("captures", nargs="+", type=Path)
    p.add_argument("--environment", required=True, choices=("simnow", "tts-7x24", "production", "unknown"))
    p.add_argument("--output", required=True, type=Path)
    p.add_argument("--calendar-bin", type=Path, help="optional built ctp-calendar executable")
    p.add_argument("--calendar-root", type=Path, default=ROOT / "config/calendar")
    p.add_argument("--instrument", action="append", default=[], metavar="SYMBOL.VENUE=PRODUCT")
    args = p.parse_args()
    paths = [path.resolve() for path in args.captures]
    if len(set(paths)) != len(paths) or not all(path.is_file() for path in paths):
        p.error("captures must be distinct existing files")
    if args.instrument and not args.calendar_bin:
        p.error("--instrument requires --calendar-bin")
    products = {}
    for value in args.instrument:
        try:
            identity, product = value.split("=")
            symbol, venue = identity.rsplit(".", 1)
            if not all((symbol, venue, product)) or symbol in products:
                raise ValueError()
        except ValueError:
            p.error("use a unique SYMBOL.VENUE=PRODUCT mapping")
        products[symbol] = (venue, product)
    lookup = PhaseLookup(args.calendar_bin.resolve() if args.calendar_bin else None,
                         args.calendar_root.resolve(), products)
    args.output.mkdir(parents=True, exist_ok=False)
    report = {"environment": args.environment, "future_limit_ns": FUTURE_LIMIT,
              "group_fields": ["connection", "generation", "exchange", "instrument", "trading_day"],
              "phase_group_extra_field": "phase", "phase_label_basis": "reported TradingDay plan",
              "offset_definition": "received_ns - source_ns", "captures": []}
    columns = ("line", "connection", "generation", "exchange", "instrument", "trading_day", "phase",
               "source_ns", "received_ns", "offset_ns", "source_step_ns", "receipt_step_ns",
               "offset_step_ns", "future_candidate")
    for i, path in enumerate(paths, 1):
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        rows, summary = inspect(path, lookup)
        summary.update(path=str(path), sha256=digest, rows_file=f"capture-{i}.csv")
        with (args.output / summary["rows_file"]).open("x", newline="", encoding="utf-8") as stream:
            writer = csv.DictWriter(stream, fieldnames=columns)
            writer.writeheader()
            writer.writerows(rows)
        report["captures"].append(summary)
        print(f"{path}: snapshots={len(rows)} parse_errors={len(summary['parse_errors'])}")
        for item in summary["groups"]:
            offsets = item["offset"]
            print("  ", "/".join(map(str, item["group"])), f"n={offsets['n']}",
                  f"min/p50/p99/max ms={offsets['min_ns']/1e6:.3f}/{offsets['p50_ns']/1e6:.3f}/"
                  f"{offsets['p99_ns']/1e6:.3f}/{offsets['max_ns']/1e6:.3f}",
                  f"negative={item['negative']} lead_gt_2s={item['lead_gt_2s']}")
    report["calendar_errors"] = lookup.errors
    with (args.output / "summary.json").open("x", encoding="utf-8") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")
    # Keep evidence even for partial/invalid captures; never imply a clean audit.
    return int(bool(lookup.errors) or any(not c["snapshots"] or c["parse_errors"] for c in report["captures"]))


if __name__ == "__main__":
    raise SystemExit(main())
