#!/usr/bin/env python3
"""Compare recorded sparse RB bars; distinguish absence from proven zero trades."""
import argparse
import csv
import json
import tomllib
from bisect import bisect_left
from collections import Counter
from datetime import date, datetime, time, timedelta, timezone
from decimal import Decimal, InvalidOperation
from pathlib import Path

BEIJING = timezone(timedelta(hours=8))
MINUTE = timedelta(minutes=1)
HALF = timedelta(milliseconds=500)
FIELDS = ("open", "high", "low", "close", "volume")
PERIODS = {1: "min1", 5: "min5", 15: "min15", 30: "min30", 60: "hour"}


def stamp(value):
    t = datetime.fromisoformat(value)
    return t.replace(tzinfo=BEIJING) if t.tzinfo is None else t.astimezone(BEIJING)


def phase_for_range(calendar, day, start, end):
    with calendar.open("rb") as stream:
        cal = tomllib.load(stream)
    if cal["exchange"] != "SHFE":
        raise ValueError("expected SHFE calendar")
    rows = [r for r in cal["days"] if r["date"] == day]
    if len(rows) != 1:
        raise ValueError("business day is not in SHFE calendar")
    phases = []
    if "night" in rows[0]:
        n = rows[0]["night"]
        phases.append((datetime.combine(n, time(21), BEIJING), datetime.combine(n, time(23), BEIJING)))
    phases.extend((datetime.combine(day, a, BEIJING), datetime.combine(day, b, BEIJING))
                  for a, b in ((time(9), time(10, 15)), (time(10, 30), time(11, 30)), (time(13, 30), time(15))))
    offset = 0
    for a, b in phases:
        if a < start < end < b:
            return a, b, offset
        offset += (b - a) // MINUTE
    raise ValueError("comparison range must be strictly inside one continuous phase")


def amount(value):
    try:
        v = Decimal(str(value))
        return v if v.is_finite() and 0 <= v <= Decimal("79228162514264337593543950335") else None
    except (InvalidOperation, ValueError):
        return None


def read_capture(path, symbol, day, phase_start, phase_end):
    connected = 0
    acknowledged = False
    completed = False
    samples = []
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            e = json.loads(line)
            if e.get("domain") != "MD":
                continue
            kind, r = e["kind"], e.get("data") or {}
            if e.get("error_id") not in (0, None) or kind in ("error", "front_disconnected"):
                raise ValueError("capture contains MD error/disconnection")
            if kind == "front_connected":
                connected += 1
            if kind == "subscribe":
                if r.get("InstrumentID") == symbol:
                    acknowledged = True
                if e.get("is_last"):
                    completed = True
            if kind != "quote_snapshot" or r.get("InstrumentID") != symbol or not (acknowledged and completed):
                continue
            if r["TradingDay"] != day.strftime("%Y%m%d"):
                continue
            t = datetime.strptime(r["ActionDay"] + " " + r["UpdateTime"], "%Y%m%d %H:%M:%S").replace(tzinfo=BEIJING)
            ms = int(r["UpdateMillisec"])
            if not 0 <= ms < 1000 or r.get("ExchangeID", "") not in ("", "SHFE"):
                raise ValueError("invalid capture identity or time")
            t += timedelta(milliseconds=ms)
            if not phase_start <= t < phase_end:
                continue
            v, receipt = int(r["Volume"]), int(e["received_ns"])
            if v < 0 or (samples and (t < samples[-1][0] or receipt < samples[-1][1] or v < samples[-1][2])):
                raise ValueError("invalid or regressed capture counter/time")
            samples.append((t, receipt, v, amount(r.get("Turnover"))))
    if connected != 1 or not acknowledged or not completed or not samples:
        raise ValueError("need one acknowledged complete MD capture with matching snapshots")
    return samples


def zero_evidence(samples, times, start, end):
    # Ordinary SHFE half-second allocation boundary, not actual session close.
    i, j = bisect_left(times, start - HALF) - 1, bisect_left(times, end - HALF)
    if i < 0 or j >= len(samples):
        return "unproved", None, None
    left, right = samples[i], samples[j]
    if left[3] is None or left[2:] != right[2:] or any(s[2:] != left[2:] for s in samples[i:j+1]):
        return "unproved", left, right
    cutoff = (int(end.timestamp()) + 2) * 1_000_000_000
    return ("timely" if right[1] < cutoff else "posthoc"), left, right


def indexed(path, key, select=lambda _: True):
    result = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for r in csv.DictReader(stream):
            if not select(r):
                continue
            k = key(r)
            if k in result:
                raise ValueError(f"duplicate bar {k}: {path}")
            values = tuple(Decimal(r[f]) for f in FIELDS)
            if not all(v.is_finite() for v in values) or values[4] < 0:
                raise ValueError(f"invalid OHLCV: {path}: {k}")
            result[k] = values
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("adapter_csv", type=Path)
    parser.add_argument("wh6_directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--symbol", choices=("rb2701", "rb2709"), default="rb2709")
    parser.add_argument("--trading-day", type=date.fromisoformat, required=True)
    parser.add_argument("--from-start", type=stamp, required=True)
    parser.add_argument("--through-end", type=stamp, required=True)
    parser.add_argument("--calendar", type=Path, default=Path("config/calendar/SHFE/2026.toml"))
    args = parser.parse_args()
    start, end = args.from_start, args.through_end
    if any(t.second or t.microsecond for t in (start, end)):
        parser.error("range endpoints must be minute aligned")
    phase_start, phase_end, offset = phase_for_range(args.calendar, args.trading_day, start, end)
    samples = read_capture(args.capture, args.symbol, args.trading_day, phase_start, phase_end)
    times = [s[0] for s in samples]
    if not times[0] < start - HALF or times[-1] < end - HALF:
        parser.error("capture does not bracket the fixed comparison range")
    adapter = indexed(args.adapter_csv, lambda r: (int(r["period_minutes"]), stamp(r["end"])),
                      lambda r: r["instrument"].lower() == args.symbol + ".shfe")
    totals = {}
    with args.output.open("x", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(("period_minutes", "start_beijing", "end_beijing", "status", "zero_evidence",
                         "left_source", "right_source", "left_volume", "right_volume", "left_turnover", "right_turnover",
                         "right_received_ns", *(f"adapter_{f}" for f in FIELDS), *(f"wh6_{f}" for f in FIELDS)))
        for width, file in PERIODS.items():
            native = indexed(args.wh6_directory / f"{args.symbol}_{file}.csv", lambda r: stamp(r["datetime"]))
            if not native:
                raise ValueError(f"empty native {file} cache")
            counts = totals[width] = Counter()
            first = phase_start + ((-offset) % width) * MINUTE
            anchor = first
            eligible = set()
            while anchor + width * MINUTE <= end:
                stop = anchor + width * MINUTE
                if anchor >= start:
                    eligible.add(stop)
                    if not min(native) <= anchor <= max(native):
                        raise ValueError(f"native {file} cache does not bracket {anchor}")
                    left, right = adapter.get((width, stop)), native.get(anchor)
                    proof, before, after = "not_applicable", None, None
                    if left is None and right is None:
                        proof, before, after = zero_evidence(samples, times, anchor, stop)
                        status = "empty_agrees_" + proof
                    elif left is None:
                        status = "missing_adapter"
                    elif right is None:
                        status = "unexpected_adapter"
                    elif left[4] == 0 or right[4] == 0:
                        status = "unexpected_zero_bar"
                    else:
                        status = "match" if left == right else "different"
                    counts[status] += 1
                    writer.writerow((width, anchor.isoformat(), stop.isoformat(), status, proof,
                                     "" if before is None else before[0].isoformat(),
                                     "" if after is None else after[0].isoformat(),
                                     "" if before is None else before[2], "" if after is None else after[2],
                                     "" if before is None else before[3], "" if after is None else after[3],
                                     "" if after is None else after[1],
                                     *("" if left is None else v for v in (left or ("",)*5)),
                                     *("" if right is None else v for v in (right or ("",)*5))))
                anchor = stop
            # An off-grid output whose entire nominal duration is inside
            # the fixed range cannot be hidden by enumerating expected keys.
            extras = [t for (w, t) in adapter if w == width and start + width * MINUTE <= t <= end and t not in eligible]
            if extras:
                raise ValueError(f"unexpected off-grid {width}m bars: {extras}")
    for width, counts in totals.items():
        print(f"{width}m: {dict(sorted(counts.items()))}")
    print(f"Evidence: {args.output}")
    # Absence is an output agreement, not a correctness pass without
    # independent counter evidence. Posthoc is NOT timely verification.
    bad = sum(n for counts in totals.values() for k, n in counts.items()
              if k not in ("match", "empty_agrees_timely", "empty_agrees_posthoc"))
    observed = sum(c["match"] for c in totals.values())
    if not observed:
        print("No positive-bar OHLCV match; insufficient validation sample")
    return int(bool(bad or not observed))


if __name__ == "__main__":
    raise SystemExit(main())
