#!/usr/bin/env python3
"""Independent RB2701 1m comparison over an explicitly selected closed range."""

import argparse
import csv
from datetime import datetime, timedelta
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

BEIJING = ZoneInfo("Asia/Shanghai")
EPOCH = datetime(1970, 1, 1, tzinfo=ZoneInfo("UTC"))
MINUTE = timedelta(minutes=1)
FIELDS = ("open", "high", "low", "close", "volume")


def local_stamp(value):
    stamp = datetime.fromisoformat(value)
    return stamp.replace(tzinfo=BEIJING) if stamp.tzinfo is None else stamp.astimezone(BEIJING)


def indexed(path, stamp, select, start, finish):
    bars = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            if not select(row):
                continue
            end = stamp(row)
            if not start <= end <= finish:
                continue
            if end.second or end.microsecond:
                raise ValueError(f"Non-minute boundary {end} in {path}")
            if end in bars:
                raise ValueError(f"Duplicate bar {end} in {path}")
            values = {field: Decimal(row[field]) for field in FIELDS}
            if not all(value.is_finite() for value in values.values()):
                raise ValueError(f"Non-finite OHLCV at {end} in {path}")
            bars[end] = values
    return bars


def adapter_stamp(row):
    # The production replay exports exact integer nanoseconds, while the
    # historical export used a Beijing wall-time label.
    if "end_ns" in row:
        ns = int(row["end_ns"])
        if ns % 60_000_000_000:
            raise ValueError(f"Non-minute replay boundary: {ns}")
        return (EPOCH + timedelta(seconds=ns // 1_000_000_000)).astimezone(BEIJING)
    return local_stamp(row["end"])


def adapter_select(row):
    return (row["period_minutes"] == "1" and
            ("instrument" not in row or row["instrument"].lower() == "rb2701.shfe"))


def report_latency(path, start, finish):
    lags = []
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            if not adapter_select(row) or "ts_init_ns" not in row or "end_ns" not in row:
                continue
            if start <= adapter_stamp(row) <= finish:
                lag = int(row["ts_init_ns"]) - int(row["end_ns"])
                if lag < 0:
                    raise ValueError("Bar published before its window end")
                lags.append(lag)
    if not lags:
        return
    lags.sort()
    def percentile(p):
        return lags[((len(lags) - 1) * p + 99) // 100] / 1_000_000
    print("Replay publication lag (virtual ms):",
          "n", len(lags), "min", lags[0] / 1_000_000,
          "p50", percentile(50), "p95", percentile(95),
          "p99", percentile(99), "max", lags[-1] / 1_000_000)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("adapter_csv", type=Path)
    parser.add_argument("wh6_csv", type=Path, help="Original WH6 1m cache export, start-labeled")
    parser.add_argument("output", type=Path)
    parser.add_argument("--from-end", required=True, type=local_stamp)
    parser.add_argument("--through-end", required=True, type=local_stamp)
    args = parser.parse_args()
    start, finish = args.from_end, args.through_end
    if start > finish or any(t.second or t.microsecond for t in (start, finish)):
        parser.error("use an increasing, minute-aligned range within one continuous session")

    # No calendar inference or filtering based on Adapter output. The caller
    # selects an independently known continuous range, including every minute.
    ours = indexed(args.adapter_csv, adapter_stamp, adapter_select, start, finish)
    native = indexed(args.wh6_csv,
                     lambda row: local_stamp(row["datetime"]) + MINUTE,
                     lambda row: True, start, finish)
    count = int((finish - start) // MINUTE) + 1
    passed = 0
    with args.output.open("x", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(("end_beijing", "status", "different_fields",
                         *(f"adapter_{field}" for field in FIELDS),
                         *(f"wh6_{field}" for field in FIELDS)))
        for index in range(count):
            end = start + index * MINUTE
            left, right = ours.get(end), native.get(end)
            diffs = [field for field in FIELDS
                     if left is not None and right is not None and left[field] != right[field]]
            status = ("missing both" if left is None and right is None else
                      "missing adapter" if left is None else
                      "missing WH6" if right is None else
                      "different" if diffs else "match")
            passed += status == "match"
            writer.writerow((end.isoformat(), status, ",".join(diffs),
                             *("" if left is None else left[field] for field in FIELDS),
                             *("" if right is None else right[field] for field in FIELDS)))
    print(f"{passed}/{count} checks passed; details in {args.output}")
    report_latency(args.adapter_csv, start, finish)
    return 0 if passed == count else 1


if __name__ == "__main__":
    raise SystemExit(main())
