#!/usr/bin/env python3
"""Research sparse WH6 intraday windows, not CTP delivery or cache completeness."""
import argparse
import csv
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


def load(path):
    result = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        for row in csv.DictReader(stream):
            stamp = datetime.fromisoformat(row["datetime"])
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="WH6 CSV export root")
    parser.add_argument("output", type=Path)
    parser.add_argument("--symbols", nargs="+", choices=sorted(PROFILES), default=sorted(PROFILES))
    args = parser.parse_args()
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
    print(f"Research observations: {args.output}; gaps alone do not prove zero trades.")


if __name__ == "__main__":
    main()
