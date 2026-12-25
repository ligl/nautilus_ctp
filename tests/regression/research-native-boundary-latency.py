#!/usr/bin/env python3
"""Audit native CTP receipt offsets and boundary-late observed volume.

Research only: source timestamps are not proven individual fill times.
Receipt offsets include source timestamp convention, clock skew and callback
cost; they are not measurements of pure network latency. Both candidate window
policies and raw turnover amount checks are diagnostic hypotheses, never
production admission, source repair, or attribution of individual fills.
"""
import argparse
import csv
import importlib.util
import io
import json
import sys
from collections import Counter
from datetime import date, datetime, timedelta
from decimal import Decimal, InvalidOperation
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "boundary_research", Path(__file__).with_name("research-joinquant-boundaries.py")
)
research = importlib.util.module_from_spec(spec)
spec.loader.exec_module(research)
common = research.common
MIN = common.MIN
WIDTHS = tuple(common.PERIODS)
# The existing helper validates a completed original Trader instrument query,
# including exchange, ProductClass, delivery identity and native multiplier.
# Importing the helper does not initialize the GM SDK or read credentials.
facts_spec = importlib.util.spec_from_file_location(
    "native_instrument_facts", common.ROOT / "tools/goldminer/goldminer_tool.py")
facts = importlib.util.module_from_spec(facts_spec)
facts_spec.loader.exec_module(facts)
DBL_MAX = Decimal(str(sys.float_info.max))


def qualified_symbol(symbol):
    # Preserve the old research entry point for the two original RB samples.
    if symbol in ("rb2701", "rb2709"):
        symbol = "SHFE." + symbol
    return facts.futures_identity(symbol)


def instrument_evidence(path, exchange, symbol, day):
    identity = facts.sha(path)
    raw = facts.instrument_facts(path, symbol, exchange)
    if facts.sha(path) != identity:
        raise ValueError("instrument capture changed during audit")
    if not datetime.strptime(raw[4], "%Y%m%d").date() <= day <= datetime.strptime(raw[5], "%Y%m%d").date():
        raise ValueError("native instrument lifetime does not include the trading day")
    return {"exchange": exchange, "symbol": symbol, "product": raw[2],
            "delivery_year": raw[6], "delivery_month": raw[7],
            "volume_multiple": raw[8], "price_tick": str(raw[9]),
            "sha256": identity}


def raw_decimal(value):
    # The SDK can emit DBL_MAX for missing doubles; never convert to zero.
    try:
        d = Decimal(str(value))
        if d.is_finite() and 0 <= d < DBL_MAX:
            return d
    except (InvalidOperation, ValueError):
        pass
    return None


def source_phase(phases, t):
    # Actual half-open phase first, then an exact continuous close endpoint.
    for i, (start, end, _) in enumerate(phases):
        if start <= t < end:
            return i
    for i, (_, end, kind) in enumerate(phases):
        if kind == "continuous" and t == end:
            return i
    return None


def phase_relation(phases, prior, current):
    if prior is None or current is None:
        return "outside_or_unknown"
    a, b = phases[prior], phases[current]
    if prior == current:
        return "same_" + b[2]
    if a[1] == b[0] and (a[2], b[2]) == ("auction_ordering", "auction_matching"):
        return "ordering_to_matching"
    if a[1] == b[0] and (a[2], b[2]) == ("auction_matching", "continuous"):
        return "matching_to_continuous"
    return "other_phase_transition"


def amount_class(previous_amount, amount, price, quantity, multiplier):
    """Compare exact raw amount delta against two explicit hypotheses.

    An equality does not establish single-price execution or auction
    attribution. A mismatch on continuous multi-price increments likewise
    does not prove a different unit.
    """
    if previous_amount is None or amount is None:
        return "missing_or_invalid_amount"
    difference = amount - previous_amount
    if difference < 0:
        return "amount_regression"
    if not quantity:
        return "zero_qty_amount_changed" if difference else "zero_qty_zero_amount"
    if price is None or price <= 0:
        return "missing_or_invalid_price"
    if multiplier is None:
        return "unknown_multiplier"
    unscaled = price * quantity
    raw_matches = difference == unscaled
    scaled_matches = difference == unscaled * multiplier
    if raw_matches and scaled_matches:
        return "both_match"
    if raw_matches:
        return "price_times_qty"
    if scaled_matches:
        return "price_times_qty_times_multiplier"
    return "neither_matches"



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


def audit(capture, symbol, day, connection, writer, snapshot_only=False,
          *, exchange="SHFE", product="RB", metadata=None, calendar_root=None):
    root = common.ROOT / "config/calendar" if calendar_root is None else calendar_root
    phases = common.calendar(root / exchange, exchange=exchange,
                             product=product.upper(), requested_day=day)[day]
    phase_evidence = [dict(start=a.isoformat(), end=b.isoformat(), kind=kind,
                           snapshots=0, observed_delta_quantity_at_phase=0,
                           first_source=None, last_source=None,
                           milliseconds=Counter(), positive_milliseconds=Counter(),
                           arriving_amount_hypotheses={}, mapped_window_regressions={})
                      for a, b, kind in phases]
    amount_checks = {}
    positive_amount_checks = {}
    amount_examples = {}
    multiplier = metadata["volume_multiple"] if metadata else None
    continuous = [(a, b) for a, b, kind in phases if kind == "continuous"]
    if any((b - a) % MIN for a, b in continuous):
        raise ValueError("research minute-index model requires minute-aligned continuous durations")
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
        for ordinal, line in enumerate(stream, 1):
            e = json.loads(line, parse_float=Decimal)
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
            if r.get("ExchangeID", "") not in ("", exchange):
                raise ValueError("unexpected exchange")
            if r.get("ExchangeID", "") == "":
                counts["blank_md_exchange"] += 1
            ms = r["UpdateMillisec"]
            if type(ms) is not int or not 0 <= ms < 1000:
                raise ValueError("invalid source milliseconds")
            coordinate = r["ActionDay"] + " " + r["UpdateTime"]
            t = datetime.strptime(coordinate, "%Y%m%d %H:%M:%S")
            if t.strftime("%Y%m%d %H:%M:%S") != coordinate:
                raise ValueError("invalid native source coordinate")
            t = t.replace(tzinfo=common.TZ, microsecond=ms * 1000)
            received, volume = e["received_ns"], r["Volume"]
            if isinstance(received, str) and received.isdigit():
                received = int(received)
            if type(received) is not int or type(volume) is not int or received < 0 or not 0 <= volume <= 2147483647:
                raise ValueError("invalid receipt or volume")
            if previous and (t < previous[0] or received < previous[1] or volume < previous[2]):
                raise ValueError("regressed source/receipt time or volume")
            offset = received - common.ns(t)
            offsets.append(offset)
            counts["snapshots"] += 1
            delta = 0 if previous is None else volume - previous[2]
            phase = source_phase(phases, t)
            amount = raw_decimal(r.get("Turnover"))
            observed_price = raw_decimal(r.get("LastPrice"))
            if previous is None:
                counts["initial_unobserved_volume"] = volume
            else:
                relation = phase_relation(phases, previous[4], phase)
                result = amount_class(previous[3], amount, observed_price, delta, multiplier)
                amount_checks.setdefault(relation, Counter())[result] += 1
                if delta:
                    size = "one_observed_unit" if delta == 1 else "multiple_observed_units"
                    positive_amount_checks.setdefault(relation, {}).setdefault(size, Counter())[result] += 1
                if phase is not None:
                    phase_evidence[phase]["arriving_amount_hypotheses"].setdefault(relation, Counter())[result] += 1
                # Preserve bounded source-line witnesses for every positive
                # increment category and suspicious zero-quantity amount change.
                if delta or result not in ("zero_qty_zero_amount", "missing_or_invalid_amount"):
                    examples = amount_examples.setdefault(relation, {}).setdefault(result, [])
                    if len(examples) < 3:
                        examples.append({
                            "previous_line": previous[5], "line": ordinal,
                            "previous_source": previous[0].isoformat(), "source": t.isoformat(),
                            "quantity": delta, "price": str(observed_price) if observed_price is not None else None,
                            "previous_turnover_raw": previous[6], "turnover_raw": str(r.get("Turnover")),
                            "turnover_delta": str(amount - previous[3]) if amount is not None and previous[3] is not None else None,
                        })
            previous = (t, received, volume, amount, phase, ordinal, str(r.get("Turnover")))
            if phase is None:
                counts["outside_planned_phases"] += 1
            else:
                evidence = phase_evidence[phase]
                evidence["snapshots"] += 1
                evidence["observed_delta_quantity_at_phase"] += delta
                evidence["milliseconds"][ms] += 1
                if delta:
                    evidence["positive_milliseconds"][ms] += 1
                if evidence["first_source"] is None:
                    evidence["first_source"] = t.isoformat()
                evidence["last_source"] = t.isoformat()
            if phase is None or phases[phase][2] != "continuous":
                if delta:
                    counts["noncontinuous_positive_quantity"] += delta
                continue
            a, b, _ = phases[phase]
            pos = sum((q - p for p, q in continuous if q <= a), timedelta())
            location = (pos + (t-a), a, b)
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
                        counter = phase_evidence[phase]["mapped_window_regressions"].setdefault(
                            policy, {}).setdefault(width, Counter())
                        counter["observations"] += 1
                        counter["quantity"] += delta
                        print("MAPPED_WINDOW_REGRESSION", json.dumps(regression, sort_keys=True))
            if not delta:
                continue
            price = observed_price
            if price is None or price <= 0:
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
                        writer.writerow((f"{exchange}.{symbol}", day, policy, width, category, t.isoformat(),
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
    print("CAPTURE", capture, f"{exchange}.{symbol}", day, connection)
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
    print("AMOUNT_HYPOTHESES", {k: dict(v) for k, v in amount_checks.items()})
    for evidence in phase_evidence:
        print("PHASE_OBSERVATIONS", json.dumps(evidence, sort_keys=True))
    return {
        "status": "DIAGNOSTIC_ONLY",
        "symbol": f"{exchange}.{symbol}", "trading_day": str(day), "connection": connection,
        "snapshot_only": snapshot_only,
        "instrument_evidence": metadata,
        "source": dict(counts),
        "phase_observations": phase_evidence,
        "amount_hypotheses_by_phase_relation": {k: dict(v) for k, v in amount_checks.items()},
        "positive_amount_hypotheses_by_observed_quantity": positive_amount_checks,
        "amount_hypothesis_witnesses": amount_examples,
        "continuous_milliseconds": dict(sorted(milliseconds.items())),
        "positive_milliseconds": dict(sorted(positive_milliseconds.items())),
        "ordinary_last_second_milliseconds": dict(sorted(ordinary_last_second.items())),
        "mapped_window_progress": {p: {w: {
            "regressed_observations": regressions[p, w],
            "regressed_quantity": regression_quantity[p, w]} for w in WIDTHS} for p in late},
        "receipt_offsets": {"all": summary(offsets), "positive": summary(positive_offsets),
                            "exact_phase_close": summary(boundary_offsets)},
        "quantity_by_policy": {p: {w: {
            "timely": counts["continuous_positive_quantity"] - quantities[w],
            "late": quantities[w]} for w in WIDTHS} for p, quantities in late.items()},
        "limitations": [
            "Raw native ActionDay/UpdateTime retained; no offset or repair.",
            "Observed delta is not an individual fill. Equality of raw amount with a hypothesis cannot prove attribution or units.",
            "Phase counts are observations only, not coverage of every update or confirmation of production readiness. A delta arriving at a phase is not volume attributed to that phase.",
            "Blank MD exchange is recorded; instrument metadata does not prove every frame's venue identity."
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--symbol", help="exchange-qualified futures symbol, e.g. CZCE.MA701")
    parser.add_argument("--trading-day", type=date.fromisoformat)
    parser.add_argument("--instrument-capture", type=Path,
                        help="completed original Trader instrument query; defaults to capture")
    parser.add_argument("--calendar", type=Path, default=common.ROOT / "config/calendar",
                        help="root containing exchange calendar directories")
    parser.add_argument("--summary", type=Path, help="exclusive diagnostic JSON output")
    parser.add_argument("--time-only", action="store_true",
                        help="explicitly audit timestamps without native instrument metadata")
    parser.add_argument("--connection", help="select a connection; default: unique matching group")
    parser.add_argument("--inspect", action="store_true", help="list MD event and quote groups only")
    parser.add_argument("--snapshot-only", action="store_true",
                        help="allow logs without subscription evidence; research only")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    capture_sha = facts.sha(args.capture)
    groups = inspect_capture(args.capture)
    if args.inspect:
        parser.exit()
    if args.output is None or args.symbol is None or args.trading_day is None:
        parser.error("--symbol, --trading-day and --output are required unless --inspect is used")
    if args.time_only and args.instrument_capture is not None:
        parser.error("--time-only cannot be combined with --instrument-capture")
    try:
        exchange, raw, product, _ = qualified_symbol(args.symbol)
        connection = select_connection(groups, raw.lower(), args.trading_day, args.connection)
        metadata = (None if args.time_only else instrument_evidence(
            args.instrument_capture or args.capture, exchange, raw, args.trading_day))
    except (ValueError, OSError, KeyError, ArithmeticError) as error:
        parser.error(str(error) + "; use --instrument-capture with an original completed query, "
                     "or --time-only for explicitly limited evidence")
    # Validate the entire audit before creating outputs. Never overwrite
    # original input or an existing evidence file.
    targets = [args.output] + ([args.summary] if args.summary is not None else [])
    if len({p.resolve() for p in targets}) != len(targets) or any(p.exists() for p in targets):
        parser.error("outputs must be distinct new files")
    buffer = io.StringIO()
    writer = csv.writer(buffer)
    writer.writerow(("symbol", "trading_day", "profile", "minutes", "category",
                     "source_time", "received_ns", "window_end", "receipt_offset_ns",
                     "cutoff_excess_ns", "quantity", "last_price", "late"))
    def calendar_hashes():
        directory = args.calendar / exchange
        return {p.name: facts.sha(p) for p in [directory / "schedule.toml"] +
                sorted(directory.glob("[0-9][0-9][0-9][0-9].toml"))}
    calendar_identity = calendar_hashes()
    report = audit(args.capture, raw.lower(), args.trading_day, connection, writer,
                   args.snapshot_only, exchange=exchange, product=product,
                   metadata=metadata, calendar_root=args.calendar)
    if facts.sha(args.capture) != capture_sha:
        raise ValueError("capture changed during audit")
    if metadata is not None and facts.sha(args.instrument_capture or args.capture) != metadata["sha256"]:
        raise ValueError("instrument capture changed during audit")
    if calendar_hashes() != calendar_identity:
        raise ValueError("calendar changed during audit")
    report["capture_sha256"] = capture_sha
    report["calendar_sha256"] = calendar_identity
    outputs = [(args.output, buffer.getvalue())]
    if args.summary is not None:
        outputs.append((args.summary, json.dumps(report, indent=2, sort_keys=True) + "\n"))
    created = []
    try:
        for path, content in outputs:
            with path.open("x", newline="", encoding="utf-8") as stream:
                created.append(path)
                stream.write(content)
    except OSError:
        for path in created:
            path.unlink()
        raise
