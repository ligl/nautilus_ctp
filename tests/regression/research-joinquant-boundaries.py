#!/usr/bin/env python3
"""Research only: compare timestamp attribution, not production completeness.

JoinQuant has no original receipt timestamps. The optional simulated receipt
lag is constant and preserves source order. Neither actual runtime scheduling,
transport completeness, nor true individual execution time is inferred.
The independently recomputed OHLCV uses each observed positive cumulative
increment at LastPrice. This is not an executable production policy.
"""
import argparse
import importlib.util
from collections import Counter
from datetime import datetime, timedelta
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "compare_joinquant_wh6", Path(__file__).with_name("compare-joinquant-wh6.py")
)
common = importlib.util.module_from_spec(spec)
spec.loader.exec_module(common)

MIN = common.MIN
HALF = timedelta(milliseconds=500)


def window_index(pos, t, a, b, at_close, policy, width):
    """Return the index of the first trading minute in the assigned window."""
    if at_close:
        pos -= timedelta(microseconds=1)
    elif policy == "half_second" and a <= t < b and t.second == 59 and t.microsecond == 500000 and b-t > HALF:
        pos += HALF
    return pos // (width * MIN) * width


def admitted(received, end, grace):
    # Idealized runtime ordering: inputs at the exact cutoff are admitted
    # before finalization. A real FIFO admission barrier is not a time test.
    # This applies even if the earlier window had no trades at its cutoff.
    return received <= end + grace


def research(ticks, wh6, receipt_lag_ms=None, close_grace_ms=0):
    lag = None if receipt_lag_ms is None else timedelta(milliseconds=receipt_lag_ms)
    grace = timedelta(milliseconds=close_grace_ms)
    plans = common.calendar()
    by_civil = {}
    for day, phases in plans.items():
        for a, b, phase in phases:
            by_civil.setdefault(a.date(), []).append((a, b, phase, day))
    labels = {}
    continuous = {}
    for day, phases in plans.items():
        continuous[day] = [(a, b) for a, b, kind in phases if kind == "continuous"]
        labels[day] = [a + i * MIN for a, b in continuous[day]
                       for i in range((b-a)//MIN)]

    previous = None
    previous_volume = None
    bounds = {}
    counts = Counter()
    output = {"plain": {}, "half_second": {}}
    late = {policy: Counter() for policy in output}
    accepted = {policy: Counter() for policy in output}
    total_quantity = 0
    for row in common.read_csv(ticks):
        t = datetime.strptime(row["time"], "%Y%m%d%H%M%S.%f").replace(tzinfo=common.TZ)
        if previous is not None and t < previous[0]:
            raise ValueError("unordered source")
        day, outside = common.resolve_trading_day(t, row, by_civil.get(t.date(), []), previous)
        volume = common.number(row["volume"])
        price = common.number(row["current"])
        if volume < 0 or volume != int(volume):
            raise ValueError("invalid cumulative volume")
        if previous is None:
            if volume:
                raise ValueError("initial positive cumulative baseline not observed")
            delta = 0
        elif previous[1] != day:
            delta = volume
        else:
            delta = volume - previous_volume
        if delta < 0:
            raise ValueError("cumulative volume regression")
        previous = (t, day, row)
        previous_volume = volume
        bounds.setdefault(day, [t, t])[1] = t
        counts["snapshots"] += 1
        if not delta:
            continue
        if price <= 0 or outside:
            raise ValueError(f"unattributed positive increment {t}")
        counts["positive_increments"] += 1
        total_quantity += int(delta)
        pos = timedelta(0)
        location = None
        for a, b in continuous[day]:
            if a <= t <= b:
                location = (pos + (t - a), t == b, a, b)
                break
            # Auction assignment here is a hypothesis, not proof of
            # unobserved fills. Require the actual planned matching phase.
            if any(kind == "auction_matching" and p <= t < q and q == a
                   for p, q, kind in plans[day]):
                location = (pos, False, a, b)
                break
            pos += b - a
        if location is None:
            raise ValueError(f"no continuous or matching phase for {t}")
        pos, at_close, a, b = location
        if at_close:
            counts["positive_exact_phase_close"] += 1
        elif a <= t < b and t.second == 0 and t.microsecond == 0:
            counts["positive_exact_ordinary_minute"] += 1
        if a <= t < b and t.second == 59 and t.microsecond == 500000:
            counts["positive_phase_final_half" if b-t == HALF else "positive_ordinary_half"] += 1
        for policy, series in output.items():
            for width in common.PERIODS:
                i = window_index(pos, t, a, b, at_close, policy, width)
                minutes = labels[day]
                key = (width, minutes[i])
                end = minutes[min(i + width, len(minutes)) - 1] + MIN
                if lag is not None and not admitted(t + lag, end, grace):
                    late[policy][width] += int(delta)
                    continue
                accepted[policy][width] += int(delta)
                bar = series.get(key)
                if bar is None:
                    series[key] = [price, price, price, price, delta]
                else:
                    bar[1] = max(bar[1], price)
                    bar[2] = min(bar[2], price)
                    bar[3] = price
                    bar[4] += delta

    print("SOURCE", dict(counts))
    if lag is not None:
        print("CLOCK", {"receipt_lag_ms": receipt_lag_ms,
                        "close_grace_ms": close_grace_ms, "equal_time": "input_first"})
    for policy, series in output.items():
        total = Counter()
        for width, suffix in common.PERIODS.items():
            path = wh6 / f"rb2709_{suffix}.csv"
            ref = {}
            for row in common.read_csv(path):
                key = common.stamp(row["datetime"])
                if key in ref:
                    raise ValueError(f"duplicate WH6 timestamp {key}")
                ref[key] = common.values(row)
            count = Counter()
            for day, (first, last) in bounds.items():
                minutes = labels[day]
                for i in range(0, len(minutes), width):
                    start = minutes[i]
                    end = minutes[min(i+width, len(minutes))-1] + MIN
                    if not (first <= start and end <= last and min(ref) <= start <= max(ref)):
                        continue
                    left = series.get((width, start))
                    right = ref.get(start)
                    status = ("both_absent" if left is None and right is None else
                              "missing" if left is None else "extra" if right is None else
                              "match" if tuple(left) == right else "different")
                    count[status] += 1
                    if status in ("missing", "extra", "different"):
                        print("DIFF", policy, width, start.isoformat(), status, left, right)
            print(policy, width, dict(count))
            total.update(count)
        print("TOTAL", policy, dict(total))
        for width in common.PERIODS:
            published = sum(int(bar[4]) for (w, _), bar in series.items() if w == width)
            if published != accepted[policy][width] or published + late[policy][width] != total_quantity:
                raise ValueError(f"quantity conservation failed: {policy} {width}")
        if lag is not None:
            print("QUANTITY", policy, {width: {"accepted": accepted[policy][width],
                                               "late": late[policy][width]}
                                       for width in common.PERIODS})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ticks", type=Path, default=common.ROOT/"test_data/joinquant/RB2709.XSGE.csv")
    parser.add_argument("--wh6", type=Path, default=common.ROOT/"test_data/wh6/2026-12-06/SHFE/rb2709")
    parser.add_argument("--receipt-lag-ms", type=int,
                        help="simulate constant event-to-receipt lag; absent means retrospective")
    parser.add_argument("--close-grace-ms", type=int, default=0,
                        help="simulated close delay, not the production coverage policy")
    args = parser.parse_args()
    if (args.receipt_lag_ms is not None and args.receipt_lag_ms < 0) or args.close_grace_ms < 0:
        parser.error("lag and grace must be nonnegative")
    if args.receipt_lag_ms is None and args.close_grace_ms:
        parser.error("grace requires an explicit simulated receipt lag")
    research(args.ticks, args.wh6, args.receipt_lag_ms, args.close_grace_ms)
