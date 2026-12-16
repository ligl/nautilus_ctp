#!/usr/bin/env python3
"""Offline state and field diagnostics over an existing dual-source batch."""
import argparse
import json
import os
import sys
from collections import Counter, defaultdict
from dataclasses import replace
from datetime import date, timedelta
from fractions import Fraction
from pathlib import Path

import compare_snapshots as cs
import goldminer_tool as gm
from compare_batch import checked_ticks


def subsequence(a, b):
    """Existence of an ordered exact-state embedding, not evidence of packet identity."""
    pos = 0
    for value in b:
        if pos < len(a) and a[pos] == value:
            pos += 1
    return pos == len(a)


def top(counter, limit=8):
    return [[str(k), v] for k, v in counter.most_common(limit)]


def pair_diagnostics(pairs, excluded):
    offsets, deltas, ratios = Counter(), defaultdict(Counter), defaultdict(Counter)
    count = 0
    for a, b in pairs:
        count += 1
        offsets[(b.time - a.time) // timedelta(microseconds=1)] += 1
        for i in excluded:
            x, y = a.values[i], b.values[i]
            if x != y:
                field = cs.FIELDS[i]
                deltas[field][y - x] += 1
                if field == "turnover" and x != 0:
                    ratios[field][Fraction(y) / Fraction(x)] += 1
    return {"pairs": count, "offset_us_top": top(offsets),
            "offset_us_distinct": len(offsets),
            "offset_us_range": [min(offsets), max(offsets)] if offsets else None,
            "excluded_field_differences": {
                field: {"different_pairs": sum(c.values()), "delta_gm_minus_native_top": top(c),
                        "delta_range": [str(min(c)), str(max(c))],
                        "ratio_gm_over_native_top": top(ratios[field])}
                for field, c in deltas.items()}}


def state_study(native, history, excluded=()):
    keep = tuple(i for i, _ in enumerate(cs.FIELDS) if i not in excluded)
    a = [tuple(row.values[i] for i in keep) for row in native]
    b = [tuple(row.values[i] for i in keep) for row in history]
    ac, bc = Counter(a), Counter(b)
    common = sum((ac & bc).values())
    b_unique = {v: i for i, v in enumerate(b) if bc[v] == 1}
    anchors = [(i, b_unique[v]) for i, v in enumerate(a) if ac[v] == 1 and v in b_unique]
    return {"fields": [cs.FIELDS[i] for i in keep], "common_multiset_rows": common,
            "native_multiset_excess": len(a) - common, "gm_multiset_excess": len(b) - common,
            "native_sequence_is_subsequence_of_gm": bool(a and b) and subsequence(a, b),
            "gm_sequence_is_subsequence_of_native": bool(a and b) and subsequence(b, a),
            "unique_anchor_adjacent_order_conflicts": sum(
                j >= k for (_, j), (_, k) in zip(anchors, anchors[1:])),
            "unique_state_pairs": pair_diagnostics(
                ((native[i], history[j]) for i, j in anchors), excluded)}


def time_study(native, history, offset):
    a = cs.group_rows(native, lambda row: row.time)
    b = cs.group_rows(history, lambda row: row.time - offset)
    keys = a.keys() & b.keys()
    unique = [t for t in sorted(keys) if len(a[t]) == len(b[t]) == 1]
    return {"offset_ms": offset // timedelta(milliseconds=1),
            "ambiguous_common_time_groups": len(keys) - len(unique),
            **pair_diagnostics(((a[t][0], b[t][0]) for t in unique),
                               tuple(range(len(cs.FIELDS))))}


def anchor_gaps(native, history):
    """Bound extra states between unique exact-state anchors, never infer packet loss."""
    a, b = [r.values for r in native], [r.values for r in history]
    ac, bc = Counter(a), Counter(b)
    index = {v: i for i, v in enumerate(b) if bc[v] == 1}
    anchors = [(i, index[v]) for i, v in enumerate(a) if ac[v] == 1 and v in index]
    conflicts = sum(j >= k for (_, j), (_, k) in zip(anchors, anchors[1:]))
    result = {"anchors": len(anchors), "adjacent_order_conflicts": conflicts,
              "repair_authorized": False}
    if len(anchors) < 2 or conflicts:
        return {**result, "status": "UNRESOLVED_ANCHORS"}
    first, last = anchors[0], anchors[-1]
    result.update(status="DIAGNOSTIC_ONLY",
                  native_prefix_rows=first[0], gm_prefix_rows=first[1],
                  native_suffix_rows=len(a)-last[0]-1, gm_suffix_rows=len(b)-last[1]-1)
    counts = Counter()
    examples = []
    for (i, j), (k, l) in zip(anchors, anchors[1:]):
        left, right = a[i+1:k], b[j+1:l]
        if left == right:
            continue
        if not subsequence(left, right):
            counts["unresolved_intervals"] += 1
            counts["unresolved_native_rows"] += len(left)
            counts["unresolved_gm_rows"] += len(right)
            if len(examples) < 8:
                examples.append({"kind": "unresolved", "native_anchor_ordinals":
                                 [native[i].ordinal, native[k].ordinal],
                                 "gm_anchor_ordinals": [history[j].ordinal, history[l].ordinal],
                                 "native_rows": len(left), "gm_rows": len(right)})
            continue
        extra = Counter(right) - Counter(left)
        counts["intervals_with_gm_excess"] += 1
        counts["interior_gm_excess_rows"] += sum(extra.values())
        counts["interior_gm_excess_state_absent_in_native_window"] += sum(
            n for v, n in extra.items() if v not in ac)
        counts["interior_gm_excess_state_seen_in_native_window"] += sum(
            n for v, n in extra.items() if v in ac)
        if len(examples) < 8:
            examples.append({"kind": "gm_excess", "native_anchor_ordinals":
                             [native[i].ordinal, native[k].ordinal],
                             "gm_anchor_ordinals": [history[j].ordinal, history[l].ordinal],
                             "native_rows": len(left), "gm_rows": len(right)})
    return {**result, **{key: counts[key] for key in
                        ("unresolved_intervals", "unresolved_native_rows", "unresolved_gm_rows",
                         "intervals_with_gm_excess", "interior_gm_excess_rows",
                         "interior_gm_excess_state_absent_in_native_window",
                         "interior_gm_excess_state_seen_in_native_window")},
            "examples": examples}


def price_grid(rows, tick):
    """Diagnostic exact integer tick coordinates with a strict sub-tick residual bound."""
    tick = Fraction(tick)
    if tick <= 0:
        raise ValueError("invalid price tick")
    bound = min(Fraction(1, 10**12), tick / 10**6)
    fields = tuple(cs.FIELDS.index(f) for f in ("last", "open", "high", "low", "bid_price", "ask_price"))
    changed, maximum, transformed = Counter(), Fraction(0), []
    for row in rows:
        values = list(row.values)
        for i in fields:
            value = Fraction(values[i])
            units = round(value / tick)
            residual = abs(value - units * tick)
            if residual > bound:
                raise ValueError(f"off-grid price: ordinal {row.ordinal}, field {cs.FIELDS[i]}")
            if residual:
                changed[cs.FIELDS[i]] += 1
                maximum = max(maximum, residual)
            values[i] = units
        transformed.append(replace(row, values=tuple(values)))
    return transformed, {"nonzero_residuals": dict(changed), "maximum_residual": str(maximum),
                         "residual_bound": str(bound)}


def scaled_turnover(rows, multiple):
    if type(multiple) is not int or multiple <= 0:
        raise ValueError("invalid turnover multiplier")
    index = cs.FIELDS.index("turnover")
    return [replace(r, values=r.values[:index] + (Fraction(r.values[index]) * multiple,)
                    + r.values[index+1:]) for r in rows]


def hypothesis_instrument(batch, symbol, entry, capture, day):
    """Check the original comparison's instrument hash, not a newly chosen definition."""
    exchange, raw, _, _ = gm.futures_identity(symbol)
    report_path = Path(entry["results"][0]["report"])
    report = json.loads((batch / symbol / report_path.parent.name / "report.json").read_text())
    h = gm.sha(capture)
    if report["symbol"] != symbol or report["input_sha256"]["instrument"] != h:
        raise ValueError("instrument differs from original batch comparison")
    facts = gm.instrument_facts(capture, raw, exchange)
    if not facts[4] <= day.strftime("%Y%m%d") <= facts[5] or gm.sha(capture) != h:
        raise ValueError("instrument lifetime or checksum invalid")
    return facts, h


def parse_hypotheses(items):
    result = {}
    for kind, args in items:
        for arg in args:
            symbol, sep, path = arg.partition("=")
            gm.futures_identity(symbol)
            if not sep or not path or symbol in result:
                raise ValueError("require unique SYMBOL=INSTRUMENT_CAPTURE hypotheses")
            result[symbol] = kind, Path(path).expanduser()
    return result


def compact_audit(result):
    def state(value):
        return {k: value[k] for k in ("common_multiset_rows", "native_multiset_excess",
                "gm_multiset_excess", "native_sequence_is_subsequence_of_gm",
                "gm_sequence_is_subsequence_of_native")}
    def gaps(value):
        return {k: v for k, v in value.items() if k != "examples"}

    symbols = {}
    for symbol, value in result["symbols"].items():
        row = symbols[symbol] = {}
        if "error" in value:
            row["error"] = value["error"]
        if "exact_state" in value:
            row.update(native_rows=value["native"]["rows"], gm_rows=value["gm"]["rows"],
                       state=state(value["exact_state"]), anchor_gaps=gaps(value["exact_anchor_gaps"]))
        if "explicit_hypothesis" in value:
            h = value["explicit_hypothesis"]
            row["hypothesis"] = {**h, "state": state(h["state"]), "anchor_gaps": gaps(h["anchor_gaps"])}
    return {"batch_sha256": result["batch_sha256"], "native_sha256": result["native_sha256"],
            "native_coverage": "NOT_ESTABLISHED", "repair_authorized": False, "symbols": symbols}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", required=True, type=gm.nonempty_path)
    parser.add_argument("--native", type=gm.nonempty_path, help="native capture override; SHA must match batch")
    parser.add_argument("--out", required=True, type=gm.nonempty_path)
    parser.add_argument("--price-grid", action="append", default=[], metavar="SYMBOL=CAPTURE",
                        help="explicit price-tick hypothesis using original instrument capture")
    parser.add_argument("--turnover-multiple", action="append", default=[], metavar="SYMBOL=CAPTURE",
                        help="explicit native turnover times original instrument VolumeMultiple")
    a = parser.parse_args()
    hypotheses = parse_hypotheses((("price_grid", a.price_grid),
                                   ("turnover_multiple", a.turnover_multiple)))
    os.umask(0o077)
    source = a.batch / "summary.json"
    summary = json.loads(source.read_text())
    if hypotheses.keys() - summary["symbols"].keys():
        parser.error("hypothesis symbol not in batch")
    native_path = a.native or gm.nonempty_path(summary["native"])
    native_sha = gm.sha(native_path)
    if native_sha != summary["native_sha256"]:
        raise ValueError("native batch checksum mismatch")
    day = date.fromisoformat(summary["trading_day"])
    start, end = gm.stamp(summary["start"]), gm.stamp(summary["end"])
    lo, hi = gm.stamp(summary["download_start"]), gm.stamp(summary["download_end"])
    a.out.mkdir(parents=True, exist_ok=False)
    result = {"batch_sha256": gm.sha(source), "native_sha256": native_sha,
              "native_window": [start, end], "gm_download_window_inclusive": [lo, hi],
              "native_coverage": "NOT_ESTABLISHED", "repair_authorized": False,
              "limitations": ["download window includes label margins",
                              "state multiplicity and ordered embeddings are diagnostic, not packet identity",
                              "excluded fields are hypothetical projections, not normalization",
                              "anchor-bounded excess is not proof of source packet loss",
                              "explicit instrument hypotheses transform only research comparison keys",
                              "unique pairs are unique only in the supplied windows"],
              "symbols": {}}
    for symbol, entry in summary["symbols"].items():
        print("Studying", symbol, flush=True)
        exchange, raw, _, _ = gm.futures_identity(symbol)
        try:
            cs.scope(symbol, day, start, end, summary["phase"])
            ticks = checked_ticks(a.batch / symbol / "download", symbol, lo, hi)
            if gm.sha(ticks) != entry["gm_sha256"]:
                raise ValueError("GM batch checksum mismatch")
            n, _, _ = cs.load_native(native_path, raw, day, start, end, None, exchange)
            g = cs.load_gm(ticks, symbol, lo, hi + timedelta(microseconds=1))
            if gm.sha(native_path) != native_sha or gm.sha(ticks) != entry["gm_sha256"]:
                raise ValueError("input changed during study")
            result["symbols"][symbol] = {"native": cs.stats(n), "gm": cs.stats(g),
                "gm_sha256": entry["gm_sha256"],
                "gm_labels_outside_native_window": sum(not start <= row.time < end for row in g),
                "exact_state": state_study(n, g), "exact_anchor_gaps": anchor_gaps(n, g),
                "excluding_turnover": state_study(n, g, (cs.FIELDS.index("turnover"),)),
                "excluding_last_and_l1_prices": state_study(n, g, tuple(
                    cs.FIELDS.index(f) for f in ("last", "bid_price", "ask_price"))),
                "fixed_label_diagnostics": [time_study(n, g, timedelta(milliseconds=ms))
                                            for ms in summary["offsets_ms"]]}
            if symbol in hypotheses:
                kind, capture = hypotheses[symbol]
                facts, h = hypothesis_instrument(a.batch, symbol, entry, capture, day)
                hypothesis = {"kind": kind, "instrument_sha256": h, "price_tick": str(facts[-1]),
                              "volume_multiple": facts[-2]}
                if kind == "price_grid":
                    n2, nd = price_grid(n, facts[-1])
                    g2, gd = price_grid(g, facts[-1])
                    hypothesis.update(native_grid=nd, gm_grid=gd)
                else:
                    n2, g2 = scaled_turnover(n, facts[-2]), g
                hypothesis.update(state=state_study(n2, g2), anchor_gaps=anchor_gaps(n2, g2))
                result["symbols"][symbol]["explicit_hypothesis"] = hypothesis
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError, SyntaxError) as exc:
            result["symbols"].setdefault(symbol, {})["error"] = str(exc)
        gm.write_json(a.out / "study.json", result)
        gm.write_json(a.out / "audit-summary.json", compact_audit(result))
    print("Evidence:", a.out / "study.json", flush=True)
    return 2 if any("error" in v for v in result["symbols"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
