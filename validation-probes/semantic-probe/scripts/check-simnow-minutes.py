"""Compare SimNow real minute snapshots in both engines, optionally with a wall-clock minute."""
import argparse
from collections import defaultdict
from datetime import datetime
from decimal import Decimal
import json
from pathlib import Path
import runpy
import subprocess
import time

audit = runpy.run_path(str(Path(__file__).with_name("check-shfe-rb-day.py")))
SECOND = audit["SECOND"]
MINUTE = 60 * SECOND


def rows(journal, day):
    with journal.open() as stream:
        for line in stream:
            if line.endswith("\n"):
                event = json.loads(line)
                quote = event["data"]
                if (event["kind"] == "quote_snapshot" and quote["TradingDay"] == day
                        and quote["InstrumentID"] == "rb2701"):
                    yield audit["snapshot_time"](quote), quote


def local(ns):
    return datetime.fromtimestamp(ns // SECOND, audit["SHANGHAI"]).replace(tzinfo=None).isoformat()


def make_case(day, start, end, seed, actual, observed):
    return {
        "id": "simnow_real_minutes", "aggregation": "MINUTE", "step": 1,
        "bar_policy": "SESSION_ANCHORED", "initial_cumulative_volume": seed,
        "sessions": [{"trading_day": day, "start_ns": start, "end_ns": end,
                      "start_local": local(start), "end_local": local(end)}],
        "finish_ns": end, "snapshots": actual, "expected": observed,
        "expected_contexts": [{"window_start": bar["ts_event"] - MINUTE,
                               "policy": "SESSION_ANCHORED", "active_duration_ns": MINUTE}
                              for bar in observed] if observed and observed[0] is not None else [
                                  {"window_start": start, "policy": "SESSION_ANCHORED", "active_duration_ns": MINUTE}],
    }


def validated_case(journal, day, start, end):
    earlier = None
    grouped = defaultdict(list)
    for stamp, quote in rows(journal, day):
        if stamp < start:
            if earlier is None or earlier[0] <= stamp:
                earlier = (stamp, quote)
        elif stamp < end:
            grouped[stamp // MINUTE * MINUTE].append((stamp, quote))
    if earlier is None or start - earlier[0] > 5 * SECOND:
        raise ValueError("Missing nearby pre-window volume baseline")
    seed = earlier[1]["Volume"]
    previous = seed
    golden, snapshots = [], []
    for minute in range(start, end, MINUTE):
        ticks = grouped[minute]
        times = [ts for ts, _ in ticks]
        if (not times or times[0] > minute + 5 * SECOND or times[-1] < minute + MINUTE - 5 * SECOND
                or any(not 0 <= b - a <= 5 * SECOND for a, b in zip(times, times[1:]))):
            raise ValueError(f"Snapshot coverage gap in {local(minute)}")
        raw = [quote for _, quote in ticks]
        prices = [Decimal(quote["LastPrice"]) for quote in raw]
        final = raw[-1]["Volume"]
        golden.append({"open": str(prices[0]), "high": str(max(prices)), "low": str(min(prices)),
                       "close": str(prices[-1]), "volume": str(final - previous),
                       "ts_event": minute + MINUTE, "trading_day": day, "partial": False})
        snapshots.extend(raw)
        previous = final
    return make_case(day, start, end, seed, snapshots, golden)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("journal", type=Path)
    parser.add_argument("trading_day")
    parser.add_argument("output", type=Path)
    parser.add_argument("--engine", type=Path, default=Path("target/debug/session-bars"))
    parser.add_argument("--wall", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(mode=0o700)
    live_output = args.output / "wall.json"
    if args.wall:
        # Leave at least five seconds for the watcher to read the existing journal.
        start = ((time.time_ns() + 5 * SECOND) // MINUTE + 1) * MINUTE
        end = start + MINUTE
        wall_spec = args.output / "wall-case.json"
        case = make_case(args.trading_day, start, end, 0, [], [None])
        case["use_previous_snapshot_as_seed"] = True
        wall_spec.write_text(json.dumps(case))
        with (args.output / "wall.log").open("wb") as log:
            subprocess.run([args.engine, "--watch-live", wall_spec, args.journal, live_output],
                           stdout=log, stderr=subprocess.STDOUT, timeout=140, check=True)
    else:
        captured = list(rows(args.journal, args.trading_day))
        start = (captured[0][0] // MINUTE + 1) * MINUTE
        end = captured[-1][0] // MINUTE * MINUTE
        if start >= end:
            raise ValueError("No complete minute was captured")
    case = validated_case(args.journal, args.trading_day, start, end)
    spec = args.output / "spec.json"
    spec.write_text(json.dumps({"origin": "simnow_current_rb2701_resolved_minutes", "cases": [case]}))
    comparison = args.output / "comparison.json"
    subprocess.run([args.engine, "--compare-backtest", spec, args.output / "engines", comparison], check=True)
    if args.wall:
        wall = json.loads(live_output.read_text())
        backtest = json.loads(comparison.read_text())["results"][0]["backtest"]
        if any(wall[key] != backtest[key] for key in ("observed", "context_events")):
            raise ValueError("Wall-clock output differs from BacktestEngine")
    print(local(start), local(end), "minutes", len(case["expected"]), "snapshots", len(case["snapshots"]))


if __name__ == "__main__":
    main()
