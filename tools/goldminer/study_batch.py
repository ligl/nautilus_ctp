#!/usr/bin/env python3
"""Offline state and field diagnostics over an existing dual-source batch."""
import argparse
import json
import os
import sys
from collections import Counter, defaultdict
from datetime import date, timedelta
from fractions import Fraction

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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", required=True, type=gm.nonempty_path)
    parser.add_argument("--native", type=gm.nonempty_path, help="native capture override; SHA must match batch")
    parser.add_argument("--out", required=True, type=gm.nonempty_path)
    a = parser.parse_args()
    os.umask(0o077)
    source = a.batch / "summary.json"
    summary = json.loads(source.read_text())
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
                "exact_state": state_study(n, g),
                "excluding_turnover": state_study(n, g, (cs.FIELDS.index("turnover"),)),
                "excluding_last_and_l1_prices": state_study(n, g, tuple(
                    cs.FIELDS.index(f) for f in ("last", "bid_price", "ask_price"))),
                "fixed_label_diagnostics": [time_study(n, g, timedelta(milliseconds=ms))
                                            for ms in summary["offsets_ms"]]}
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError, SyntaxError) as exc:
            result["symbols"][symbol] = {"error": str(exc)}
        gm.write_json(a.out / "study.json", result)
    print("Evidence:", a.out / "study.json", flush=True)
    return 2 if any("error" in v for v in result["symbols"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
