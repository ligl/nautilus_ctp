#!/usr/bin/env python3
"""Replay JoinQuant snapshots through the existing CTP Rust replay test.

Run from any directory. Python 3.11+, cargo and a completed CTP instrument
query JSONL (RB2709) are required. No SDK connection is opened.
Only the production replay's supported SHFE RB contracts are accepted.
Exit 0: all comparisons match; 1: differences; 2: incomplete/error.
"""
import argparse
import csv
import gzip
import json
import os
import re
import subprocess
import tempfile
import tomllib
from collections import Counter
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[1]
TZ = ZoneInfo("Asia/Shanghai")
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
MIN = timedelta(minutes=1)
FIELDS = ("open", "high", "low", "close", "volume")
PERIODS = {1: "min1", 5: "min5", 15: "min15", 30: "min30", 60: "hour"}


def read_csv(path):
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf-8-sig", newline="") as f:
        yield from csv.DictReader(f)


def number(value):
    d = Decimal(value)
    if not d.is_finite():
        raise ValueError(f"nonfinite value {value}")
    return d


def stamp(value):
    t = datetime.fromisoformat(value)
    return t.replace(tzinfo=TZ) if t.tzinfo is None else t.astimezone(TZ)


def ns(t):
    delta = t - EPOCH
    return (delta.days * 86400 + delta.seconds) * 10**9 + delta.microseconds * 1000


def calendar():
    root = ROOT / "config/calendar/SHFE"
    schedule = tomllib.loads((root / "schedule.toml").read_text())["schedules"]["COMMODITY_2300"]
    plans = {}
    for path in sorted(root.glob("[0-9][0-9][0-9][0-9].toml")):
        for day in tomllib.loads(path.read_text())["days"]:
            phases = []
            for key, date in (("night", day.get("night")), ("day", day["date"])):
                if date is None:
                    continue
                for p in schedule[key]:
                    phases.append((datetime.combine(date, p["start"], TZ),
                                   datetime.combine(date, p["end"], TZ), p["phase"]))
            plans[day["date"]] = phases
    return plans


def convert(path, symbol, plans, temp):
    by_civil = {}
    for day, phases in plans.items():
        for a, b, phase in phases:
            by_civil.setdefault(a.date(), []).append((a, b, day))
    streams, bounds = {}, {}
    previous = None
    try:
        for row in read_csv(path):
            t = datetime.strptime(row["time"], "%Y%m%d%H%M%S.%f").replace(tzinfo=TZ)
            if previous is not None and t < previous:
                raise ValueError("tick timestamps out of order")
            previous = t
            candidates = {day for a, b, day in by_civil.get(t.date(), [])
                          if a <= t <= b}
            if len(candidates) != 1:
                raise ValueError(f"no unique calendar trading day for {t}")
            day = candidates.pop()
            volume = number(row["volume"])
            if volume < 0 or volume != int(volume) or volume > 2147483647:
                raise ValueError(f"invalid cumulative volume at {t}")
            if day not in streams:
                streams[day] = (temp / f"{day}.jsonl").open("w")
                bounds[day] = [t, t]
            bounds[day][1] = t
            data = dict(InstrumentID=symbol, ExchangeID="SHFE",
                        ActionDay=t.strftime("%Y%m%d"), TradingDay=day.strftime("%Y%m%d"),
                        UpdateTime=t.strftime("%H:%M:%S"), UpdateMillisec=t.microsecond//1000,
                        Volume=int(volume), LastPrice=str(number(row["current"])),
                        Turnover=str(number(row["money"])), HighestPrice=str(number(row["high"])),
                        LowestPrice=str(number(row["low"])))
            # CTP timestamps have millisecond precision; JoinQuant has no
            # recorded receipt time. Use normalized event time as virtual receipt.
            received = ns(t) // 1000000 * 1000000
            streams[day].write(json.dumps(dict(kind="quote_snapshot", data=data,
                                               received_ns=str(received))) + "\n")
    finally:
        for f in streams.values():
            f.close()
    return bounds


def values(row):
    return tuple(number(row[k]) for k in FIELDS)


def compare(path, args, plans, writer):
    name = path.name.removesuffix(".gz").removesuffix(".csv")
    m = re.fullmatch(r"(RB270[19])\.XSGE", name, re.I)
    if not m:
        raise ValueError(f"{name}: unsupported by current Rust replay")
    symbol = m[1].lower()
    refs = {}
    for width, suffix in PERIODS.items():
        candidates = sorted(args.wh6.rglob(f"{symbol}_{suffix}.csv"))
        if not candidates:
            raise ValueError(f"missing WH6 {symbol}_{suffix}.csv")
        # Merge overlapping cache exports only when identical.
        index = {}
        for candidate in candidates:
            for row in read_csv(candidate):
                t = stamp(row["datetime"])
                v = values(row)
                if t in index and index[t] != v:
                    raise ValueError(f"conflicting WH6 exports: {symbol} {suffix} {t}")
                index[t] = v
        if not index:
            raise ValueError(f"empty WH6 period {suffix}")
        refs[width] = index
    counts = Counter()
    with tempfile.TemporaryDirectory(prefix="jq-ctp-") as folder:
        temp = Path(folder)
        bounds = convert(path, symbol, plans, temp)
        if not bounds:
            raise ValueError("no ticks")
        for day, (first, last) in sorted(bounds.items()):
            output = temp / f"{day}.csv"
            env = dict(os.environ, CTP_WH6_CAPTURE=str(temp / f"{day}.jsonl"),
                       CTP_WH6_CSV=str(output), CTP_WH6_TRADING_DAY=day.strftime("%Y%m%d"),
                       CTP_WH6_LAST_TRADING_DAY=day.strftime("%Y%m%d"),
                       CTP_WH6_CALENDAR_BARS="0", CTP_WH6_INSTRUMENT=symbol)
            if symbol == "rb2709":
                if args.instrument_capture is None:
                    raise ValueError("RB2709 requires --instrument-capture (completed CTP query)")
                env["CTP_WH6_INSTRUMENT_CAPTURE"] = str(args.instrument_capture.resolve())
            subprocess.run(["cargo", "test", "--locked", "--lib",
                            "data::tests::export_rb2701_wh6_replay", "--",
                            "--ignored", "--exact", "--nocapture"],
                           cwd=ROOT, env=env, check=True)
            ours = {}
            for row in read_csv(output):
                key = int(row["period_minutes"]), stamp(row["end"])
                if key in ours:
                    raise ValueError(f"duplicate replay bar {key}")
                ours[key] = values(row)
            labels = []
            for a, b, phase in plans[day]:
                if phase == "continuous":
                    labels.extend(a+i*MIN for i in range((b-a)//MIN))
            for width, index in refs.items():
                for i in range(0, len(labels), width):
                    group = labels[i:i+width]
                    start, end = group[0], group[-1]+MIN
                    if not (first <= start and end <= last and min(index) <= start <= max(index)):
                        continue
                    left, right = ours.get((width, end)), index.get(start)
                    diffs = [f for f, a, b in zip(FIELDS, left or (), right or ()) if a != b]
                    status = ("both_absent" if left is None and right is None else
                              "missing_ctp" if left is None else
                              "missing_wh6" if right is None else
                              "different" if diffs else "match")
                    counts[status] += 1
                    writer.writerow((symbol, day, width, start.isoformat(), end.isoformat(),
                                     status, "|".join(diffs), *(left or [""]*5), *(right or [""]*5)))
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ticks", type=Path)
    parser.add_argument("--wh6", type=Path, default=ROOT/"test_data/wh6")
    parser.add_argument("--instrument-capture", type=Path)
    parser.add_argument("--output", type=Path, default=Path("joinquant-wh6-comparison.csv"))
    args = parser.parse_args()
    paths = ([args.ticks] if args.ticks.is_file() else
             sorted(p for p in args.ticks.rglob("*") if p.is_file() and
                    p.name.lower().endswith((".csv", ".csv.gz"))))
    if not paths:
        parser.error("no input tick files")
    plans = calendar()
    failure = False
    totals = Counter()
    with args.output.open("x", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(("symbol", "trading_day", "minutes", "start", "end", "status",
                         "different_fields", *("ctp_"+f for f in FIELDS), *("wh6_"+f for f in FIELDS)))
        for path in paths:
            try:
                counts = compare(path, args, plans, writer)
                print(path.name, dict(counts))
                totals.update(counts)
                if not counts["match"] and not counts["different"]:
                    failure = True
            except (ValueError, OSError, ArithmeticError, KeyError, subprocess.CalledProcessError) as exc:
                print(f"ERROR {path}: {exc}")
                failure = True
    print("TOTAL", dict(totals), "output", args.output)
    return 2 if failure else int(any(totals[s] for s in ("different", "missing_ctp", "missing_wh6")))


if __name__ == "__main__":
    raise SystemExit(main())
