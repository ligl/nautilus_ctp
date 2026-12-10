#!/usr/bin/env python3
"""Find sparse-market candidates; never certify coverage from silence."""
import argparse
import csv
import json
import re
from datetime import datetime, timedelta
from decimal import Decimal
from pathlib import Path

SUPPORTED = re.compile(r"(rb|hc|bu)\d+", re.I)
MINUTE = timedelta(minutes=1)


def wh6(path):
    with path.open(encoding="utf-8-sig", newline="") as stream:
        rows = sorted(
            (datetime.fromisoformat(r["datetime"]), Decimal(r["volume"]))
            for r in csv.DictReader(stream)
        )
    best = run = zeros = gaps = 0
    start = best_start = best_end = previous = None
    for stamp, volume in rows:
        if previous is not None and stamp <= previous:
            raise ValueError(f"duplicate minute label: {path}: {stamp}")
        if previous is not None and stamp - previous > MINUTE:
            gaps += 1
        if volume == 0:
            zeros += 1
            if run == 0 or stamp - previous != MINUTE:
                start, run = stamp, 0
            run += 1
            if run > best:
                best, best_start, best_end = run, start, stamp
        else:
            run = 0
        previous = stamp
    return len(rows), zeros, best, best_start, best_end, gaps, rows[0][0] if rows else None, rows[-1][0] if rows else None


def capture(path, selected):
    previous = {}
    gaps = {}
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            if event.get("kind") != "quote_snapshot":
                continue
            r = event["data"]
            symbol = r["InstrumentID"].lower()
            if not selected(symbol):
                continue
            day = r["TradingDay"]
            stamp = datetime.strptime(r["ActionDay"] + " " + r["UpdateTime"], "%Y%m%d %H:%M:%S")
            stamp += timedelta(milliseconds=int(r["UpdateMillisec"]))
            key = (symbol, day)
            volume = int(r["Volume"])
            amount = r.get("Turnover")
            if key in previous:
                old_stamp, old_volume, old_amount = previous[key]
                seconds = (stamp - old_stamp).total_seconds()
                if seconds >= 5:
                    gaps.setdefault(key, []).append((seconds, old_stamp, stamp, old_volume, volume, old_amount, amount))
            previous[key] = (stamp, volume, amount)
    for key, items in sorted(gaps.items()):
        print(path, *key, f"gaps>=5s:{len(items)}", f"gaps>60s:{sum(g[0] > 60 for g in items)}")
        for seconds, left, right, old_v, v, old_a, a in sorted(items, key=lambda g: g[0], reverse=True)[:3]:
            print(f"  {left} -> {right} gap={seconds:g}s V={old_v}->{v} turnover={old_a}->{a}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wh6_root", type=Path)
    parser.add_argument("capture_root", type=Path)
    parser.add_argument("--symbols", nargs="+", help="Explicit research symbols, independent of production support")
    args = parser.parse_args()
    symbols = {symbol.lower() for symbol in args.symbols or []}
    if symbols and any(not re.fullmatch(r"[a-z]+\d+", symbol) for symbol in symbols):
        parser.error("--symbols requires actual contract IDs")
    if not args.wh6_root.is_dir():
        parser.error("WH6 export root is not a directory")
    def selected(symbol):
        return symbol.lower() in symbols if symbols else bool(SUPPORTED.fullmatch(symbol))

    print("WH6 candidates (start labels; gaps include recesses and other non-trading time):")
    found = set()
    paths = args.wh6_root.rglob("*_min1.csv") if symbols else args.wh6_root.glob("SHFE/*/*_min1.csv")
    for path in sorted(paths):
        symbol = path.name.removesuffix("_min1.csv").lower()
        if selected(symbol):
            found.add(symbol)
            count, zeros, best, start, end, gaps, first, last = wh6(path)
            print(path, f"rows={count} zero={zeros} longest_zero_run={best} from={start} through={end} label_gaps={gaps} first={first} last={last}")
    for symbol in sorted(symbols - found):
        print(f"Missing WH6 minute CSV: {symbol}")
    print("\nRecorded CTP candidate gaps (may span recesses; not evidence of loss):")
    if args.capture_root.is_file():
        captures = [args.capture_root]
    elif (args.capture_root / "events.jsonl").is_file():
        captures = [args.capture_root / "events.jsonl"]
    else:
        captures = sorted(args.capture_root.glob("simnow-*/**/events.jsonl"))
    for path in captures:
        capture(path, selected)


if __name__ == "__main__":
    main()
