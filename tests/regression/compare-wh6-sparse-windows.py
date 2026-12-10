#!/usr/bin/env python3
"""Research sparse WH6 intraday windows, not CTP delivery or cache completeness."""
import argparse
import csv
import tomllib
from collections import Counter, defaultdict
from datetime import datetime, time, timedelta
from decimal import Decimal
from pathlib import Path

FIELDS = ("open", "high", "low", "close", "volume")
MINUTE = timedelta(minutes=1)
PERIODS = {"min5": 5, "min15": 15, "min30": 30, "hour": 60}
DAY = ((time(9), time(10, 15)), (time(10, 30), time(11, 30)), (time(13, 30), time(15)))
# Research-only regular sessions. Only examine a phase on a civil date
# bracketed by actual cached minute bars. No inferred holiday/trading days.
PROFILES = {"rb2709": (*DAY, (time(21), time(23))),
            "y2709": (*DAY, (time(21), time(23))),
            "jd2709": DAY}


def load(path, calendar_period=False):
    result = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            stamp = datetime.fromisoformat(row["datetime"])
            # WH6 day/week can end with a still-forming live row carrying
            # the latest tick timestamp, not a final business-day close.
            if calendar_period and stamp.time() != time(15):
                continue
            if stamp.tzinfo is not None or stamp.second or stamp.microsecond:
                raise ValueError(f"expected naive Beijing minute label: {path}: {stamp}")
            if stamp in result:
                raise ValueError(f"duplicate label: {path}: {stamp}")
            values = tuple(Decimal(row[field]) for field in FIELDS)
            if not all(v.is_finite() for v in values) or values[-1] < 0:
                raise ValueError(f"invalid OHLCV: {path}: {stamp}")
            result[stamp] = values
    return result


def minutes(start, end):
    return [start + i * MINUTE for i in range((end - start) // MINUTE)]


def aggregate(rows):
    positive = [r for r in rows if r[4] > 0]
    if not positive:
        return None
    return (positive[0][0], max(r[1] for r in positive),
            min(r[2] for r in positive), positive[-1][3],
            sum(r[4] for r in positive))


def inspect(symbol, folder, writer):
    minute = load(folder / f"{symbol}_min1.csv")
    native = {period: load(folder / f"{symbol}_{period}.csv") for period in PERIODS}
    groups = defaultdict(list)
    outside = 0
    for stamp in sorted(minute):
        for index, (start, end) in enumerate(PROFILES[symbol]):
            if start <= stamp.time() < end:
                groups[(stamp.date(), index)].append(stamp)
                break
        else:
            outside += 1
    gaps = []
    totals = {p: Counter() for p in PERIODS}
    for (day, index), stamps in sorted(groups.items()):
        start_clock, end_clock = PROFILES[symbol][index]
        start, end = datetime.combine(day, start_clock), datetime.combine(day, end_clock)
        # The 120-minute night phase does not shift day boundaries for
        # these four periods. Use cumulative day-phase offsets, not a
        # clock-aligned restart after recess. Never examine crossing windows.
        offset = sum((datetime.combine(day, b)-datetime.combine(day, a)) // MINUTE
                     for a, b in DAY[:index]) if index < len(DAY) else 0
        for left, right in zip(stamps, stamps[1:]):
            gap = (right-left)//MINUTE - 1
            if gap:
                gaps.append((gap, left, right))
        for period, width in PERIODS.items():
            first = start + ((-offset) % width) * MINUTE
            for anchor in minutes(first, end)[::width]:
                stop = anchor + width * MINUTE
                # Strict interior bracket: exclude phase/capture edges,
                # cross-recess windows and final short windows.
                if anchor <= stamps[0] or stop > stamps[-1] or stop > end:
                    continue
                labels = minutes(anchor, stop)
                observed = [minute[t] for t in labels if t in minute]
                absent = width - len(observed)
                expected = aggregate(observed)
                actual = native[period].get(anchor)
                # A missing parent outside its cache range is not evidence.
                parent_times = native[period]
                if not parent_times or anchor < min(parent_times) or anchor > max(parent_times):
                    totals[period]["outside_parent_cache"] += 1
                    continue
                if not observed:
                    status = "empty_absent" if actual is None else ("empty_zero_parent" if actual[4] == 0 else "empty_positive_parent")
                elif expected is None:
                    status = "zero_children_parent_absent" if actual is None else ("zero_children_zero_parent" if actual[4] == 0 else "zero_children_positive_parent")
                elif actual is None:
                    status = "positive_children_parent_absent"
                else:
                    status = "match" if actual == expected else ("volume_match_price_diff" if actual[4] == expected[4] else "volume_diff")
                kind = "sparse" if absent else "dense"
                totals[period][f"{kind}:{status}"] += 1
                writer.writerow((symbol, period, anchor.isoformat(sep=" "), stop.isoformat(sep=" "),
                                 len(observed), absent, status,
                                 "" if expected is None else expected[4],
                                 "" if actual is None else actual[4],
                                 "" if expected is None else "/".join(map(str, expected[:4])),
                                 "" if actual is None else "/".join(map(str, actual[:4]))))
    print(f"\n{symbol}: {len(minute)} minutes; outside regular phases={outside}; interior gaps={len(gaps)}; absent minute labels={sum(g[0] for g in gaps)}")
    for count, left, right in sorted(gaps, reverse=True)[:5]:
        print(f"  {left} -> {right}: {count} absent minute labels")
    for period, counts in totals.items():
        print(f"  {period}: {dict(sorted(counts.items()))}")


def inspect_shfe_calendar(folder, calendar, writer):
    """Calendar-aligned RB2709 windows, including recesses and short closes.

    Only business days wholly within minute-cache first/last labels.
    This is a range check, not a claim that the underlying cache is complete.
    """
    symbol = "rb2709"
    minute = load(folder / f"{symbol}_min1.csv")
    if not minute:
        raise ValueError("empty minute cache")
    native = {period: load(folder / f"{symbol}_{period}.csv", calendar_period=period in ("day", "week"))
              for period in (*PERIODS, "day", "week")}
    with calendar.open("rb") as stream:
        cal = tomllib.load(stream)
    if cal["exchange"] != "SHFE":
        raise ValueError("expected SHFE calendar")
    totals = defaultdict(Counter)
    examples = {}
    accepted = defaultdict(list)
    all_weeks = defaultdict(list)
    low, high = min(minute), max(minute)
    if not cal["coverage_start"] <= low.date() <= high.date() <= cal["coverage_end"]:
        raise ValueError("minute cache outside calendar coverage")

    def compare(period, labels, anchor, source):
        parents = native["week" if period == "day_to_week" else period]
        counts = totals[period]
        if not parents or not min(parents) <= anchor <= max(parents):
            counts["outside_parent_cache"] += 1
            return
        observed = [source[t] for t in labels if t in source]
        expected = aggregate(observed)
        actual = parents.get(anchor)
        absent = len(labels) - len(observed)
        kind = "sparse" if absent else "dense"
        if expected is None:
            status = "empty_absent" if actual is None else ("empty_zero_parent" if actual[4] == 0 else "empty_positive_parent")
        elif actual is None:
            status = "positive_children_parent_absent"
        else:
            status = "match" if actual == expected else ("volume_match_price_diff" if actual[4] == expected[4] else "volume_diff")
        counts[f"{kind}:{status}"] += 1
        writer.writerow((symbol, f"calendar:{period}", labels[0].isoformat(sep=" "),
                         anchor.isoformat(sep=" ") if period in ("day", "week", "day_to_week")
                         else (labels[-1] + MINUTE).isoformat(sep=" "),
                         len(observed), absent, status,
                         "" if expected is None else expected[4], "" if actual is None else actual[4],
                         "" if expected is None else "/".join(map(str, expected[:4])),
                         "" if actual is None else "/".join(map(str, actual[:4]))))
        if status not in ("match", "empty_absent"):
            examples.setdefault(period, []).append((str(anchor), expected, actual))

    for row in cal["days"]:
        day = row["date"]
        monday = day - timedelta(days=day.weekday())
        all_weeks[monday].append(day)
        labels = []
        if "night" in row:
            labels.extend(minutes(datetime.combine(row["night"], time(21)),
                                  datetime.combine(row["night"], time(23))))
        for a, b in DAY:
            labels.extend(minutes(datetime.combine(day, a), datetime.combine(day, b)))
        if labels[0] < low or labels[-1] > high:
            continue
        accepted[monday].append((day, labels))
        for period, width in PERIODS.items():
            for i in range(0, len(labels), width):
                group = labels[i:i+width]
                compare(period, group, group[0], minute)
        compare("day", labels, datetime.combine(day, time(15)), minute)
    for monday, group in accepted.items():
        if [d for d, _ in group] != all_weeks[monday]:
            continue
        if monday < cal["coverage_start"] or monday + timedelta(days=6) > cal["coverage_end"]:
            continue
        end = datetime.combine(group[-1][0], time(15))
        compare("week", [t for _, labels in group for t in labels], end, minute)
        compare("day_to_week", [datetime.combine(d, time(15)) for d, _ in group], end, native["day"])
    print(f"\n{symbol} SHFE calendar: {sum(map(len, accepted.values()))} business days within cache bounds")
    for period, counts in totals.items():
        print(f"  {period}: {dict(sorted(counts.items()))}")
    for period, differences in examples.items():
        for stamp, expected, actual in differences[:10]:
            print(f"  {period} {stamp}: expected={expected}; native={actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="WH6 CSV export root")
    parser.add_argument("output", type=Path)
    parser.add_argument("--symbols", nargs="+", choices=sorted(PROFILES), default=sorted(PROFILES))
    parser.add_argument("--shfe-calendar", type=Path, help="Also compare RB2709 complete calendar-range windows, day and week")
    args = parser.parse_args()
    if args.shfe_calendar and "rb2709" not in args.symbols:
        parser.error("--shfe-calendar requires rb2709")
    folders = {}
    for symbol in args.symbols:
        paths = sorted(args.root.rglob(f"{symbol}_min1.csv"))
        if len(paths) != 1:
            parser.error(f"{symbol}: expected exactly one minute CSV, found {paths}")
        folders[symbol] = paths[0].parent
    with args.output.open("x", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(("symbol", "period", "start_beijing", "end_beijing", "observed_minutes", "absent_minutes",
                         "status", "sum_minute_volume", "native_volume", "minute_ohlc", "native_ohlc"))
        for symbol, folder in folders.items():
            inspect(symbol, folder, writer)
        if args.shfe_calendar:
            inspect_shfe_calendar(folders["rb2709"], args.shfe_calendar, writer)
    print(f"Research observations: {args.output}; gaps alone do not prove zero trades.")


if __name__ == "__main__":
    main()
