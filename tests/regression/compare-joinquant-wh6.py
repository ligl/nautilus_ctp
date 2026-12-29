#!/usr/bin/env python3
"""Independent calendar/source helpers used by JoinQuant and GM diagnostics.

The old executable experimental replay is recorded at Git dcd35a6.
These helpers are not a production historical source or completeness proof.
"""
import csv
import gzip
import tomllib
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


def values(row):
    return tuple(number(row[k]) for k in FIELDS)

if __name__ == "__main__":
    raise SystemExit("JoinQuant production replay experiment retired; use research-joinquant-boundaries.py for independent diagnostics or the pinned historical commit for reproduction.")
