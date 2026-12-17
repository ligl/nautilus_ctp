#!/usr/bin/env python3
"""Compare recorded TqBacktest and archived GM snapshots without shifting clocks."""

import argparse
import ast
from collections import Counter, defaultdict
from dataclasses import dataclass
from decimal import Decimal
import json
from math import gcd
from pathlib import Path
import re
import sys

from probe import SECOND, boundary, sha, to_ns

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "goldminer"))
from goldminer_tool import csv_rows, tick_rows


BOOK = {"bid_p": "bid_price", "bid_v": "bid_volume", "ask_p": "ask_price", "ask_v": "ask_volume"}


@dataclass
class Snapshot:
    ns: int
    volume: int
    fields: dict


def gm_ns(value):
    match = re.search(r"\.(\d+)(?=[+-]\d{2}:?\d{2}$|Z$|$)", value)
    extra = 0
    if match:
        fraction = match[1]
        if len(fraction) > 9:
            raise ValueError("GM timestamp exceeds nanosecond precision")
        extra = int(fraction.ljust(9, "0")[6:])
    return to_ns(boundary(value)) + extra


def number(value):
    if value in (None, ""):
        return None
    value = Decimal(str(value))
    return value if value.is_finite() else None


def volume(value):
    quantity = number(value)
    if quantity is None or quantity < 0 or quantity != int(quantity):
        raise ValueError("invalid cumulative volume")
    return int(quantity)


def tq_snapshots(path, start, end):
    for row in csv_rows(path):
        timestamp = row["datetime"]
        ns = int(timestamp) if timestamp.isdecimal() else int(float(timestamp))
        if not start <= ns < end:
            raise ValueError("TqSdk capture row lies outside its manifest window")
        fields = {"last_price": number(row["last_price"]),
                  "open_interest": number(row.get("open_interest"))}
        for level in range(1, 6):
            for name in BOOK.values():
                field = f"{name}{level}"
                fields[field] = number(row.get(field))
        yield Snapshot(ns, volume(row["volume"]), fields)


def gm_snapshots(path, symbol, start, end):
    for row in tick_rows(path):
        if row["symbol"] != symbol:
            raise ValueError(f"GM input contains a different symbol, expected {symbol}")
        ns = gm_ns(row["created_at"])
        if not start <= ns < end:
            continue
        fields = {"last_price": number(row["price"]), "open_interest": number(row["cum_position"])}
        for level, quote in enumerate(ast.literal_eval(row["quotes"])[:5], 1):
            for key, name in BOOK.items():
                fields[f"{name}{level}"] = number(quote.get(key))
        yield Snapshot(ns, volume(row["cum_volume"]), fields)


def describe(rows, start, end):
    times = [row.ns for row in rows]
    unique_times = sorted(set(times))
    minute = 60 * SECOND
    return {
        "rows": len(rows),
        "first_ns": times[0],
        "last_ns": times[-1],
        "start_gap_ns": min(times) - start,
        "end_gap_ns": end - max(times),
        "max_observed_time_gap_ns": max(
            (right - left for left, right in zip(unique_times, unique_times[1:])),
            default=0,
        ),
        "occupied_minutes": sorted({(ns - start) // minute for ns in times}),
        "observed_fractional_grid_ns": gcd(SECOND, *(ns % SECOND for ns in times)),
        "same_timestamp_extra_rows": len(times) - len(unique_times),
        "time_regressions": sum(right < left for left, right in zip(times, times[1:])),
        "volume_regressions": sum(right.volume < left.volume for left, right in zip(rows, rows[1:])),
        "field_rows": Counter(name for row in rows for name, value in row.fields.items()
                              if value is not None),
    }


def field_groups(rows):
    groups = defaultdict(lambda: defaultdict(Counter))
    for row in rows:
        fields = groups[row.ns, row.volume]
        for name, value in row.fields.items():
            if value is not None:
                fields[name][value] += 1
    return groups


def compare(tq, gm, start, end):
    if not tq or not gm:
        raise ValueError("both sources must contain snapshots in the requested window")
    tq_groups, gm_groups = field_groups(tq), field_groups(gm)
    keys = tq_groups.keys() & gm_groups.keys()
    matches = defaultdict(Counter)
    for key in keys:
        left, right = tq_groups[key], gm_groups[key]
        for name in left.keys() & right.keys():
            matched = sum((left[name] & right[name]).values())
            matches[name].update(
                comparable_keys=1, matching_values=matched,
                tq_unmatched_values=left[name].total() - matched,
                gm_unmatched_values=right[name].total() - matched,
            )

    tq_volumes, gm_volumes = {row.volume for row in tq}, {row.volume for row in gm}
    common = tq_volumes & gm_volumes
    path = {"shared_values": len(common)}
    if len(common) >= 2:
        lo, hi = min(common), max(common)
        path.update(first_common=lo, last_common=hi,
                    tq_only=sorted(v for v in tq_volumes - gm_volumes if lo < v < hi),
                    gm_only=sorted(v for v in gm_volumes - tq_volumes if lo < v < hi))
    return {
        "status": "DIAGNOSTIC_ONLY",
        "tq": describe(tq, start, end),
        "gm": describe(gm, start, end),
        "cumulative_volume_overlap": path,
        "exact_time_and_volume_common_keys": len(keys),
        "exact_time_and_volume_tq_only_keys": len(tq_groups) - len(keys),
        "exact_time_and_volume_gm_only_keys": len(gm_groups) - len(keys),
        "fields_at_exact_time_and_volume": matches,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path, help="directory produced by probe.py")
    parser.add_argument("--gm", required=True, type=Path, help="single-contract GM CSV or tar archive")
    parser.add_argument("--out", required=True, type=Path, help="new JSON report file")
    args = parser.parse_args()
    try:
        manifest = json.loads((args.capture / "manifest.json").read_text(encoding="utf-8"))
        ticks = args.capture / "ticks.csv"
        tick_hash = sha(ticks)
        if manifest["status"] != "BACKTEST_FINISHED" or manifest["ticks_sha256"] != tick_hash:
            raise ValueError("expected a finished capture with matching input SHA256")
        start, end = (to_ns(boundary(manifest[k])) for k in ("start", "end_exclusive"))
        symbol = manifest["symbol"]
        tq = list(tq_snapshots(ticks, start, end))
        if len(tq) != manifest["rows"]:
            raise ValueError("TqSdk CSV row count differs from its manifest")
        gm = list(gm_snapshots(args.gm, symbol, start, end))
        report = compare(tq, gm, start, end)
        report.update(symbol=symbol, start=manifest["start"], end_exclusive=manifest["end_exclusive"],
                      tq_sha256=tick_hash, gm_sha256=sha(args.gm))
        with args.out.open("x", encoding="utf-8") as stream:
            json.dump(report, stream, indent=2, ensure_ascii=False)
            stream.write("\n")
    except (OSError, ValueError, KeyError, SyntaxError, TypeError, ArithmeticError) as error:
        parser.exit(2, f"compare: {error}\n")
    print(f"{symbol}: {report['status']} ({len(tq)} TqSdk, {len(gm)} GM)")


if __name__ == "__main__":
    main()
