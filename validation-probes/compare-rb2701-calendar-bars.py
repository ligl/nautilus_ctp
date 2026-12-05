#!/usr/bin/env python3
"""Compare RB2701 Adapter day/week replay with native WH6 bars and CTP close counters."""

import argparse
import csv
import json
import tomllib
from collections import defaultdict
from datetime import date, datetime, time, timedelta
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

BEIJING = ZoneInfo("Asia/Shanghai")
FIELDS = ("open", "high", "low", "close", "volume")
CLOSE = time(15)


def week_start(day):
    return day - timedelta(days=day.weekday())


def indexed_bars(path, key, select=lambda _: True):
    bars = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            if not select(row):
                continue
            stamp = key(row)
            if stamp in bars:
                raise ValueError(f"Duplicate bar for {stamp} in {path}")
            bars[stamp] = {field: Decimal(row[field]) for field in FIELDS}
    return bars


def close_counters(path):
    counters = {}
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            row = event.get("data")
            if event.get("kind") != "quote_snapshot" or row["InstrumentID"].lower() != "rb2701":
                continue
            if not (row["TradingDay"] == row["ActionDay"] and row["Volume"] >= 0
                    and 0 <= row["UpdateMillisec"] < 1000):
                continue
            day = datetime.strptime(row["TradingDay"], "%Y%m%d").date()
            stamp = datetime.combine(day, time.fromisoformat(row["UpdateTime"]), tzinfo=BEIJING)
            stamp += timedelta(milliseconds=row["UpdateMillisec"])
            end = datetime.combine(day, CLOSE, tzinfo=BEIJING)
            if not end - timedelta(seconds=1) <= stamp <= end:
                continue
            received = int(event["received_ns"])
            end_ns = int(end.timestamp()) * 10**9
            if not end_ns - 3 * 10**9 <= received < end_ns + 2 * 10**9:
                continue
            if day in counters and (stamp, received) < counters[day][:2]:
                continue
            counters[day] = (stamp, received, row["Volume"])
    return {day: counter for day, (_, _, counter) in counters.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("adapter_csv", type=Path)
    parser.add_argument("wh6_directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--from", dest="start", type=date.fromisoformat, required=True)
    parser.add_argument("--through", type=date.fromisoformat, required=True)
    parser.add_argument("--calendar", type=Path, default=Path("config/calendar/SHFE/2026.toml"))
    args = parser.parse_args()
    if args.start > args.through:
        parser.error("--from must precede or equal --through")

    adapter = indexed_bars(
        args.adapter_csv,
        lambda row: (row["period"], datetime.fromisoformat(row["end"]).astimezone(BEIJING)),
        lambda row: row["instrument"].lower() == "rb2701.shfe",
    )
    native = {}
    for period, file in (("1-DAY", "rb2701_day.csv"), ("1-WEEK", "rb2701_week.csv")):
        native.update(indexed_bars(
            args.wh6_directory / file,
            lambda row: (period, datetime.fromisoformat(row["datetime"]).replace(tzinfo=BEIJING)),
            lambda row: datetime.fromisoformat(row["datetime"]).time() == CLOSE,
        ))
    with args.calendar.open("rb") as stream:
        calendar = tomllib.load(stream)
    start, finish = calendar["coverage_start"], calendar["coverage_end"]
    if not start <= args.start <= args.through <= finish:
        parser.error("requested dates must be covered by the SHFE calendar")
    trading_days = [row["date"] for row in calendar["days"]]
    weeks = defaultdict(list)
    for day in trading_days:
        weeks[week_start(day)].append(day)
    expected = {("1-DAY", datetime.combine(day, CLOSE, BEIJING)) for day in trading_days}
    expected.update(("1-WEEK", datetime.combine(days[-1], CLOSE, BEIJING))
                    for monday, days in weeks.items()
                    if start <= monday and monday + timedelta(days=6) <= finish)
    counters = close_counters(args.capture)
    keys = sorted((period, end) for period, end in adapter.keys() | native.keys() | expected
                  if args.start <= end.date() <= args.through)
    if not keys:
        parser.error("no closed bars from either source in requested date range")

    checks = []
    with args.output.open("x", newline="", encoding="utf-8") as output:
        writer = csv.writer(output)
        writer.writerow(("period", "end_beijing", "ohlcv_status", "different_fields",
                         "close_volume_status", "ctp_close_volume",
                         *(f"adapter_{field}" for field in FIELDS),
                         *(f"wh6_{field}" for field in FIELDS)))
        for period, end in keys:
            ours = adapter.get((period, end))
            wh6 = native.get((period, end))
            diffs = [field for field in FIELDS if ours and wh6 and ours[field] != wh6[field]]
            status = ("missing adapter bar" if ours is None else "missing WH6 bar" if wh6 is None
                      else "different" if diffs else "match")
            if period == "1-WEEK":
                days = weeks.get(week_start(end.date()), [])
                counter = (sum(counters[day] for day in days)
                           if (period, end) in expected and all(day in counters for day in days) else None)
            else:
                counter = counters.get(end.date())
            volume_status = ("missing close snapshot" if counter is None else
                             "missing bar" if not (ours and wh6) else
                             "match" if ours["volume"] == wh6["volume"] == counter else "different")
            checks.append((status, volume_status))
            writer.writerow((period, end.isoformat(), status, ",".join(diffs), volume_status,
                             "" if counter is None else counter,
                             *('' if ours is None else ours[field] for field in FIELDS),
                             *('' if wh6 is None else wh6[field] for field in FIELDS)))

    passed = sum(status == "match" and volume == "match" for status, volume in checks)
    print(f"{passed}/{len(checks)} checks passed; details in {args.output}")
    return 0 if passed == len(checks) else 1


if __name__ == "__main__":
    raise SystemExit(main())
