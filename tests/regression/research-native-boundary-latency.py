#!/usr/bin/env python3
"""Audit native CTP receipt offsets and boundary-late observed volume.

Research only: source timestamps are not proven individual fill times.
Receipt offsets include source timestamp convention, clock skew and callback
cost; they are not measurements of pure network latency.
"""
import argparse
import csv
import importlib.util
import json
from collections import Counter
from datetime import date, datetime, timedelta
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "boundary_research", Path(__file__).with_name("research-joinquant-boundaries.py")
)
research = importlib.util.module_from_spec(spec)
spec.loader.exec_module(research)
common = research.common
MIN = common.MIN
WIDTHS = tuple(common.PERIODS)


def summary(values):
    if not values:
        return {"n": 0}
    values = sorted(values)
    def percentile(p):
        return values[((len(values) - 1) * p + 99) // 100] / 1_000_000
    return {"n": len(values), "min_ms": values[0] / 1_000_000,
            "p50_ms": percentile(50), "p95_ms": percentile(95),
            "p99_ms": percentile(99), "max_ms": values[-1] / 1_000_000,
            "negative": sum(x < 0 for x in values)}


def connection_id(event):
    value = event.get("connection")
    return "<legacy>" if value is None or value == "" else str(value)


def inspect_capture(capture):
    groups = Counter()
    events = Counter()
    with capture.open(encoding="utf-8") as stream:
        for line in stream:
            e = json.loads(line)
            if e.get("domain") != "MD":
                continue
            connection = connection_id(e)
            kind = e.get("kind")
            events[connection, kind] += 1
            if kind == "quote_snapshot":
                r = e.get("data") or {}
                groups[connection, str(r.get("InstrumentID", "")).lower(),
                       str(r.get("TradingDay", ""))] += 1
    print("MD_EVENTS", dict(events))
    print("MD_QUOTES", dict(groups))
    return groups


def select_connection(groups, symbol, day, requested):
    candidates = sorted({connection for connection, instrument, trading_day in groups
                         if instrument == symbol and trading_day == day.strftime("%Y%m%d")})
    if requested is not None:
        if requested not in candidates:
            raise ValueError(f"no matching quotes on {requested}; matching connections: {candidates}")
        return requested
    if len(candidates) != 1:
        raise ValueError(f"expected one matching connection, found {candidates}; "
                         "check MD_QUOTES or specify --connection")
    return candidates[0]


def track_window_progress(high_water, policy, width, index, source, quantity):
    """Research-only mapped index progression, independent of receipt delay."""
    key = (policy, width)
    prior = high_water.get(key)
    if prior is not None and index < prior[0]:
        return {"policy": policy, "minutes": width,
                "prior_source": prior[1].isoformat(), "prior_index": prior[0],
                "source": source.isoformat(), "index": index, "quantity": quantity}
    high_water[key] = (index, source)
    return None


def audit(capture, symbol, day, connection, writer, snapshot_only=False):
    phases = common.calendar()[day]
    continuous = [(a, b) for a, b, kind in phases if kind == "continuous"]
    minutes = [a + i * MIN for a, b in continuous for i in range((b-a)//MIN)]
    previous = None
    connected = acknowledged = completed = False
    counts = Counter()
    offsets, positive_offsets, boundary_offsets = [], [], []
    late = {p: Counter() for p in ("plain", "half_second")}
    milliseconds = Counter()
    positive_milliseconds = Counter()
    ordinary_last_second = Counter()
    high_water = {}
    regressions = Counter()
    regression_quantity = Counter()
    with capture.open(encoding="utf-8") as stream:
        for line in stream:
            e = json.loads(line)
            if e.get("domain") != "MD" or connection_id(e) != connection:
                continue
            kind, r = e["kind"], e.get("data") or {}
            if e.get("error_id") not in (None, 0) or kind in ("error", "front_disconnected"):
                raise ValueError("use an uninterrupted successful MD capture")
            if kind == "front_connected":
                if connected:
                    raise ValueError("multiple MD connections")
                connected = True
            if kind == "subscribe":
                if r.get("InstrumentID", "").lower() == symbol:
                    acknowledged = True
                if e.get("is_last"):
                    completed = True
            if kind != "quote_snapshot" or r.get("InstrumentID", "").lower() != symbol:
                continue
            if r.get("TradingDay") != day.strftime("%Y%m%d"):
                continue
            if not snapshot_only and not (connected and acknowledged and completed):
                counts["before_subscription_complete"] += 1
                continue
            if r.get("ExchangeID", "") not in ("", "SHFE"):
                raise ValueError("unexpected exchange")
            ms = int(r["UpdateMillisec"])
            if not 0 <= ms < 1000:
                raise ValueError("invalid source milliseconds")
            t = datetime.strptime(r["ActionDay"] + " " + r["UpdateTime"],
                                  "%Y%m%d %H:%M:%S").replace(tzinfo=common.TZ)
            t += timedelta(milliseconds=ms)
            received, volume = int(e["received_ns"]), int(r["Volume"])
            if received < 0 or volume < 0:
                raise ValueError("invalid receipt or volume")
            if previous and (t < previous[0] or received < previous[1] or volume < previous[2]):
                raise ValueError("regressed source/receipt time or volume")
            offset = received - common.ns(t)
            offsets.append(offset)
            counts["snapshots"] += 1
            delta = 0 if previous is None else volume - previous[2]
            if previous is None:
                counts["initial_unobserved_volume"] = volume
            previous = (t, received, volume)
            pos = timedelta(0)
            location = None
            for a, b in continuous:
                if a <= t <= b:
                    location = (pos + (t-a), a, b)
                    break
                pos += b-a
            if location is None:
                if delta:
                    counts["noncontinuous_positive_quantity"] += delta
                continue
            pos, a, b = location
            at_close = t == b
            if at_close:
                counts["exact_phase_close_snapshots"] += 1
                boundary_offsets.append(offset)
            # Audit every mapped observation, including zero increments:
            # window progress can advance on a quote-only snapshot.
            milliseconds[ms] += 1
            if delta:
                positive_milliseconds[ms] += 1
            if t.second == 59 and t.replace(second=0, microsecond=0) + MIN < b:
                ordinary_last_second[ms] += 1
            for policy in late:
                for width in WIDTHS:
                    index = research.window_index(pos, t, a, b, at_close, policy, width)
                    regression = track_window_progress(high_water, policy, width, index, t, delta)
                    if regression is not None:
                        regressions[policy, width] += 1
                        regression_quantity[policy, width] += delta
                        print("MAPPED_WINDOW_REGRESSION", json.dumps(regression, sort_keys=True))
            if not delta:
                continue
            price = common.number(str(r["LastPrice"]))
            if price <= 0:
                raise ValueError("invalid positive-increment price")
            positive_offsets.append(offset)
            counts["continuous_positive_increments"] += 1
            counts["continuous_positive_quantity"] += delta
            category = ("phase_exact" if at_close else
                        "phase_final_half" if b-t == research.HALF else
                        "ordinary_exact" if t.second == 0 and t.microsecond == 0 else
                        "ordinary_half" if t.second == 59 and t.microsecond == 500000 else
                        "other")
            counts[category + "_positive_increments"] += 1
            for policy in late:
                for width in WIDTHS:
                    i = research.window_index(pos, t, a, b, at_close, policy, width)
                    end = minutes[min(i + width, len(minutes))-1] + MIN
                    excess = received - common.ns(end)
                    is_late = excess > 0
                    if is_late:
                        late[policy][width] += delta
                    if is_late or category != "other":
                        writer.writerow((symbol, day, policy, width, category, t.isoformat(),
                                         received, end.isoformat(), offset, excess, delta, price,
                                         int(is_late)))
    if not counts["snapshots"] or (not snapshot_only and not (connected and acknowledged and completed)):
        raise ValueError(
            f"no acknowledged matching MD capture: connection={connection!r}, "
            f"connected={connected}, acknowledged={acknowledged}, completed={completed}, "
            f"accepted={counts['snapshots']}, "
            f"before_subscription_complete={counts['before_subscription_complete']}. "
            "If the capture intentionally contains only snapshots, use --snapshot-only "
            "for a limited observed-delta audit; it does not establish subscription continuity."
        )
    if snapshot_only:
        print("WARNING: snapshot-only research; subscription continuity is not established")
    print("CAPTURE", capture, symbol, day, connection)
    print("SOURCE", dict(counts))
    print("CONTINUOUS_MILLISECONDS", dict(sorted(milliseconds.items())))
    print("POSITIVE_MILLISECONDS", dict(sorted(positive_milliseconds.items())))
    print("ORDINARY_LAST_SECOND_MILLISECONDS", dict(sorted(ordinary_last_second.items())))
    for policy in late:
        print("MAPPED_WINDOW_PROGRESS", policy, {w: {
            "regressed_observations": regressions[policy, w],
            "regressed_quantity": regression_quantity[policy, w]} for w in WIDTHS})
    print("RECEIPT_OFFSET", summary(offsets))
    print("POSITIVE_OFFSET", summary(positive_offsets))
    print("EXACT_PHASE_CLOSE_OFFSET", summary(boundary_offsets))
    for policy, quantities in late.items():
        print("QUANTITY", policy, {w: {"timely": counts["continuous_positive_quantity"] - quantities[w],
                                      "late": quantities[w]} for w in WIDTHS})
    if not counts["continuous_positive_increments"]:
        print("WARNING: no observed continuous positive increment")
    if not counts["phase_exact_positive_increments"]:
        print("WARNING: no exact phase-end positive increment; phase-close policy remains unverified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--symbol", choices=("rb2701", "rb2709"), required=True)
    parser.add_argument("--trading-day", type=date.fromisoformat, required=True)
    parser.add_argument("--connection", help="select a connection; default: unique matching group")
    parser.add_argument("--inspect", action="store_true", help="list MD event and quote groups only")
    parser.add_argument("--snapshot-only", action="store_true",
                        help="allow logs without subscription evidence; research only")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    groups = inspect_capture(args.capture)
    if args.inspect:
        parser.exit()
    if args.output is None:
        parser.error("--output is required unless --inspect is used")
    try:
        connection = select_connection(groups, args.symbol, args.trading_day, args.connection)
    except ValueError as error:
        parser.error(str(error))
    # Validate the entire audit before creating the output. A failed attempt
    # must not leave a header-only or partially populated evidence file.
    import io
    buffer = io.StringIO()
    writer = csv.writer(buffer)
    writer.writerow(("symbol", "trading_day", "profile", "minutes", "category",
                     "source_time", "received_ns", "window_end", "receipt_offset_ns",
                     "cutoff_excess_ns", "quantity", "last_price", "late"))
    audit(args.capture, args.symbol, args.trading_day, connection, writer, args.snapshot_only)
    with args.output.open("x", newline="", encoding="utf-8") as stream:
        stream.write(buffer.getvalue())
