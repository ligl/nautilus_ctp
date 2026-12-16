#!/usr/bin/env python3
"""Compare JoinQuant snapshots with WH6 through the production replay path.

Python 3.11+, cargo and a completed CTP instrument query JSONL are required.
Runs native Nautilus BacktestEngine, CtpReplayDataClient and DataActor.
Only the currently validated SHFE RB contract profile is accepted.
Exit 0: all comparisons match; 1: differences; 2: incomplete/error.
"""
import argparse
import csv
import gzip
import json
import re
import subprocess
import tempfile
import tomllib
from collections import Counter
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[2]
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


def calendar(root=None, *, exchange="SHFE", product="RB", requested_day=None):
    """Independent research calendar reader (default: SHFE RB).

    Resolve the product assignment by business day (valid_until exclusive),
    rather than treating a schedule's internal name as a product identifier.
    The production Rust calendar remains authoritative for runtime admission.
    """
    root = ROOT / "config/calendar" / exchange if root is None else Path(root)
    config = tomllib.loads((root / "schedule.toml").read_text())
    if (config["schema_version"], config["exchange"], config["timezone"]) != (1, exchange, "Asia/Shanghai"):
        raise ValueError(f"unsupported {exchange} research calendar schema")
    rules = [r for r in config["assignments"] if product in r["products"]]
    plans = {}
    for path in sorted(root.glob("[0-9][0-9][0-9][0-9].toml")):
        year = tomllib.loads(path.read_text())
        if (year["schema_version"], year["exchange"]) != (1, exchange):
            raise ValueError(f"unsupported calendar schema: {path}")
        for day in year["days"]:
            business_day = day["date"]
            if not year["coverage_start"] <= business_day <= year["coverage_end"]:
                raise ValueError(f"trading day outside calendar coverage: {business_day}")
            if requested_day is not None and business_day != requested_day:
                continue
            active = [r for r in rules if r["valid_from"] <= business_day < r["valid_until"]]
            if len(active) != 1:
                raise ValueError(f"expected one {exchange} {product} assignment for {business_day}, found {len(active)}")
            schedule = config["schedules"][active[0]["schedule"]]
            night = day.get("night") if schedule.get("night") else None
            day_template = schedule["day"] if night is not None else schedule.get("day_without_night", schedule["day"])
            phases = []
            for civil_day, template in ((night, schedule.get("night", [])), (business_day, day_template)):
                if civil_day is None:
                    continue
                for p in template:
                    start = datetime.combine(civil_day + timedelta(days=p.get("start_day_offset", 0)), p["start"], TZ)
                    end = datetime.combine(civil_day + timedelta(days=p.get("end_day_offset", 0)), p["end"], TZ)
                    if start >= end or (phases and start < phases[-1][1]):
                        raise ValueError(f"invalid/overlapping {exchange} {product} phase on {business_day}")
                    phases.append((start, end, p["phase"]))
            if business_day in plans or not phases:
                raise ValueError(f"duplicate or empty {exchange} {product} trading day: {business_day}")
            plans[business_day] = phases
    if not plans:
        raise ValueError(f"no {exchange} {product} calendar days")
    return plans


def resolve_trading_day(t, row, phases, previous):
    """Resolve the business-day field, not eligibility for aggregation.

    A timestamp outside the planned phases is NOT a trading timestamp.
    A repeated snapshot after a known phase may retain that phase's business
    day if its previous input already established the same day. Never move
    the source timestamp, extend the calendar, or invent a new baseline.
    """
    active = {day for a, b, phase, day in phases if a <= t < b}
    if not active:
        active = {day for a, b, phase, day in phases
                  if phase == "continuous" and t == b}
    if len(active) == 1:
        return active.pop(), False
    if active:
        raise ValueError(f"ambiguous calendar trading day for {t}")

    # Between planned phases or after the final close, only an unchanged
    # snapshot from the already established business day is attributable.
    # Do not infer a trading day across an uncovered civil date.
    ended = [p for p in phases if p[1] < t]
    if ended and previous is not None:
        latest_end = max(p[1] for p in ended)
        days = {day for a, b, phase, day in ended if b == latest_end}
        previous_time, previous_day, previous_row = previous
        if (days == {previous_day} and previous_time.date() == t.date()
                and {k: v for k, v in row.items() if k != "time"}
                    == {k: v for k, v in previous_row.items() if k != "time"}):
            return previous_day, True
    raise ValueError(f"no evidenced calendar trading day for {t}")


def convert(path, symbol, plans, capture):
    by_civil = {}
    for day, phases in plans.items():
        for a, b, phase in phases:
            by_civil.setdefault(a.date(), []).append((a, b, phase, day))
    bounds = {}
    previous = None
    count = 0
    off_session = 0
    with capture.open("w", encoding="utf-8") as stream:
        for row in read_csv(path):
            t = datetime.strptime(row["time"], "%Y%m%d%H%M%S.%f").replace(tzinfo=TZ)
            if previous is not None and t < previous[0]:
                raise ValueError("tick timestamps out of order")
            day, outside = resolve_trading_day(t, row, by_civil.get(t.date(), []), previous)
            previous = (t, day, row)
            count += 1
            off_session += int(outside)
            volume = number(row["volume"])
            if volume < 0 or volume != int(volume) or volume > 2147483647:
                raise ValueError(f"invalid cumulative volume at {t}")
            bounds.setdefault(day, [t, t])[1] = t
            def level_size(key):
                value = number(row[key])
                if value < 0 or value != int(value) or value > 2147483647:
                    raise ValueError(f"invalid {key} at {t}")
                return int(value)
            def optional_price(key):
                value = row.get(key)
                return None if value in (None, "") else str(number(value))
            data = dict(InstrumentID=symbol, ExchangeID="SHFE",
                        ActionDay=t.strftime("%Y%m%d"), TradingDay=day.strftime("%Y%m%d"),
                        UpdateTime=t.strftime("%H:%M:%S"), UpdateMillisec=t.microsecond//1000,
                        Volume=int(volume), LastPrice=str(number(row["current"])),
                        Turnover=str(number(row["money"])), HighestPrice=str(number(row["high"])),
                        LowestPrice=str(number(row["low"])), OpenInterest=str(number(row["position"])),
                        BidPrice1=optional_price("b1_p"), BidVolume1=level_size("b1_v"),
                        AskPrice1=optional_price("a1_p"), AskVolume1=level_size("a1_v"))
            # No recorded receipt time: use millisecond-normalized source time.
            received = ns(t) // 1000000 * 1000000
            stream.write(json.dumps(dict(kind="quote_snapshot", data=data,
                                         received_ns=str(received))) + "\n")
    print(f"{path.name}: {count} snapshots, {off_session} unchanged off-session snapshots retained")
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
        capture = temp / "snapshots.jsonl"
        bounds = convert(path, symbol, plans, capture)
        if not bounds:
            raise ValueError("no ticks")
        output = temp / "bars.csv"
        subprocess.run(["cargo", "run", "--release", "--manifest-path",
                        str(ROOT / "tools/market-replay/Cargo.toml"),
                        "--", "recorded", str(capture),
                        str(args.instrument_capture.resolve()), symbol, str(output)],
                       cwd=ROOT, check=True)
        ours = {}
        for row in read_csv(output):
            epoch_ns = int(row["end_ns"])
            if epoch_ns % 1000:
                raise ValueError("unexpected sub-microsecond bar end")
            end = (EPOCH + timedelta(microseconds=epoch_ns // 1000)).astimezone(TZ)
            key = int(row["period_minutes"]), end
            if key in ours:
                raise ValueError(f"duplicate replay bar {key}")
            ours[key] = values(row)
        for day, (first, last) in sorted(bounds.items()):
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
    parser.add_argument("--instrument-capture", type=Path, required=True,
                        help="completed CTP Trader instrument query JSONL")
    parser.add_argument("--output", type=Path, default=Path("joinquant-wh6-comparison.csv"))
    args = parser.parse_args()
    if not args.instrument_capture.is_file():
        parser.error(f"instrument capture is not a file: {args.instrument_capture}; "
                     "use an actual completed CTP Trader instrument query log")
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
