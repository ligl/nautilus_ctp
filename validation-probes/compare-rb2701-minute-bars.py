#!/usr/bin/env python3
"""Independent RB2701 1m comparison over an explicitly selected closed range."""

import argparse
import csv
from datetime import datetime, timedelta
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

BEIJING = ZoneInfo("Asia/Shanghai")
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
    ours = indexed(args.adapter_csv,
                   lambda row: local_stamp(row["end"]),
                   lambda row: row["instrument"].lower() == "rb2701.shfe"
                   and row["period_minutes"] == "1",
                   start, finish)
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
    return 0 if passed == count else 1


if __name__ == "__main__":
    raise SystemExit(main())
