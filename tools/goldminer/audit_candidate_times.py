#!/usr/bin/env python3
"""Audit observed label offsets and conditional candidate time bounds; never assign timestamps."""
import argparse
import json
import os
import sys
from collections import Counter
from datetime import date
from pathlib import Path

import compare_snapshots as cs
import goldminer_tool as gm


def micros(t):
    return gm.ns(gm.stamp(t)) // 1000


MINUTE_US = 60_000_000
HALF_SECOND_US = 500_000


def minute_membership(lo, hi, phase_end):
    """Conservative closed-interval minute membership, not an assigned Bar.

    Both policies are diagnostic. The exact :59.500 exception can be
    nonmonotone, so checking only both endpoints is insufficient.
    """
    if not lo <= hi < phase_end:
        raise ValueError("candidate interval outside continuous phase")
    first, last = lo // MINUTE_US, hi // MINUTE_US
    civil = set(range(first, last+1))
    special = set(civil)
    for minute in civil:
        point = (minute+1)*MINUTE_US-HALF_SECOND_US
        if lo <= point <= hi and phase_end-point > HALF_SECOND_US:
            special.add(minute+1)
            if lo == hi == point:
                special.discard(minute)
    return {"civil_half_open": len(civil),
            "exact_59_500_exception": len(special)}


def inspect_decisions(records, manifest, phase_end=None):
    """Validate row references and measure time relations without selecting an embedding."""
    index = {"native": {}, "gm": {}}
    counts = {s: Counter() for s in index}
    statuses = {"matched", "ambiguous", "extra_candidate", "edge_unverified", "unresolved"}
    for d in records:
        r = d["row"]
        source, ordinal = r["source"], r["ordinal"]
        if (type(ordinal) is not int or ordinal < 0 or ordinal in index[source]
                or d["status"] not in statuses):
            raise ValueError("invalid or duplicate decision reference")
        index[source][ordinal] = d
        counts[source][d["status"]] += 1
    if counts != manifest["counts"] or any(counts[s]["unresolved"] for s in counts):
        raise ValueError("decision counts differ or unresolved input")
    times, ranks = {}, {}
    for source, rows in index.items():
        ordered = sorted(rows)
        ranks[source] = {ordinal: i for i, ordinal in enumerate(ordered)}
        times[source] = {i: micros(rows[i]["row"]["source_label"]) for i in ordered}
        values = list(times[source].values())
        if not values or any(a > b for a, b in zip(values, values[1:])):
            raise ValueError("empty or regressing source labels")
        if len(values) != manifest[source + "_rows"]:
            raise ValueError("row count differs")
    def resolve(ref, source):
        d = index[source][ref["ordinal"]]
        if ref != d["row"]:
            raise ValueError("decision row reference disagrees")
        return d

    start, end = map(micros, manifest["native_window"])
    mid = start + (end - start) // 2
    if any(not start <= t < end for t in times["native"].values()):
        raise ValueError("native label outside phase window")
    offsets = [Counter(), Counter()]
    # The split is chronological and fixed by scope, never chosen to maximize a fit.
    for source, other in (("native", "gm"), ("gm", "native")):
        for d in index[source].values():
            if d["status"] != "matched":
                continue
            peer = resolve(d["counterpart"], other)
            if peer["status"] != "matched" or peer["counterpart"] != d["row"]:
                raise ValueError("nonreciprocal matched reference")
            if source == "native":
                t = times[source][d["row"]["ordinal"]]
                shift = times[other][peer["row"]["ordinal"]] - t
                offsets[int(t >= mid)][shift] += 1

    if not all(offsets):
        fixed = "INSUFFICIENT_SPLIT_EVIDENCE"
    elif len(offsets[0]) != 1:
        fixed = "FIRST_HALF_NOT_CONSTANT"
    elif offsets[0].keys() != offsets[1].keys():
        fixed = "REJECTED_BY_SECOND_HALF"
    else:
        fixed = "SAME_CONSTANT_OBSERVED_IN_BOTH_HALVES"
    # Use the first-half observed offsets only as diagnostic hypotheses, not a
    # claim that the distribution exhausts possible vendor timestamp semantics.
    learned = sorted(offsets[0])
    from bisect import bisect_left, bisect_right
    candidates = []
    compatibility = Counter()
    widths = []
    minute_counts = {k: Counter() for k in ("civil_half_open", "exact_59_500_exception")}
    for ordinal, d in sorted(index["gm"].items()):
        if d["status"] != "extra_candidate":
            continue
        if d["repair_authorized"] is not False or d["native_time_qualification"] != "UNKNOWN":
            raise ValueError("unexpected candidate authorization")
        pred, succ = d["possible_predecessor_range"], d["possible_successor_range"]
        if len(pred) != 2 or len(succ) != 2:
            raise ValueError("invalid placement range")
        for ref in pred + succ:
            resolve(ref, "native")
        p, q = [[ranks["native"][ref["ordinal"]] for ref in group] for group in (pred, succ)]
        if p[0] > p[1] or q != [p[0]+1, p[1]+1]:
            raise ValueError("candidate placement range is not adjacent")
        if d["placement_status"] != ("unique" if p[0] == p[1] else "ambiguous"):
            raise ValueError("candidate placement classification disagrees")
        lo = times["native"][pred[0]["ordinal"]]
        hi = times["native"][succ[1]["ordinal"]]
        label = times["gm"][ordinal]
        # Conditional on the unproven same-stream monotone native-label model.
        # Do not return a native timestamp, even for a collapsed interval.
        a, b = bisect_left(learned, label-hi), bisect_right(learned, label-lo)
        compatible = b - a
        key = ("no_training_offsets" if not learned else
               "none" if compatible == 0 else "one" if compatible == 1 else "multiple")
        compatibility[key] += 1
        widths.append(hi-lo)
        membership = minute_membership(lo, hi, phase_end) if phase_end is not None else None
        if membership is not None:
            for policy, count in membership.items():
                minute_counts[policy]["single" if count == 1 else "multiple"] += 1
        candidates.append({"gm_row": d["row"], "placement_status": d["placement_status"],
                           "conditional_native_label_bounds": [pred[0]["source_label"], succ[1]["source_label"]],
                           "conditional_bound_width_us": hi-lo,
                           "compatible_first_half_observed_offset_count": compatible,
                           "conditional_minute_membership_counts": membership,
                           "native_time_qualification": "UNKNOWN", "repair_authorized": False})
    excess = manifest["bounded_excess"]
    if len(candidates) != excess["forced_extra_rows"]:
        raise ValueError("candidate count differs")
    widths.sort()
    return {"matched_pairs": sum(map(Counter.total, offsets)),
            "matched_offset_us_by_native_half": [dict(sorted(x.items())) for x in offsets],
            "fixed_offset_study": fixed,
            "candidate_rows": len(candidates),
            "ambiguous_extra_multiplicity": excess["ambiguous_extra_multiplicity"],
            "conditional_bound_width_us": ({"min": widths[0], "median_lower": widths[(len(widths)-1)//2],
                                             "max": widths[-1], "zero_width_rows": widths.count(0)}
                                            if widths else None),
            "candidate_compatibility_with_first_half_offsets": dict(compatibility),
            "conditional_minute_membership": {k: dict(v) for k, v in minute_counts.items()},
            "native_time_qualified_rows": 0, "repair_authorized": False}, candidates


def audit_symbol(plan, summary, symbol, out):
    gm.futures_identity(symbol)
    path = plan / symbol / "manifest.json"
    manifest_sha = gm.sha(path)
    m = json.loads(path.read_text())
    entry = summary["symbols"][symbol]
    if (m["schema_version"] != 1 or m["symbol"] != symbol or m["status"] != "CANDIDATE_ONLY"
            or m["repair_authorized"] is not False or m["phase"] != "continuous"
            or m["implementation_sha256"] != summary["implementation_sha256"]
            or any(m[k] != v for k, v in entry.items())):
        raise ValueError("plan manifest differs from summary or is not eligible")
    start, end = map(gm.stamp, m["native_window"])
    day = date.fromisoformat(m["trading_day"])
    exchange, product = cs.scope(symbol, day, start, end, m["phase"])
    phase_ends = [gm.ns(b)//1000 for a, b, kind in gm.plans(symbol, day)[day]
                  if a <= start < end <= b and kind == m["phase"]]
    if len(phase_ends) != 1:
        raise ValueError("continuous phase not unique")
    if m["sources"]["native"]["sha256"] != summary["native_sha256"]:
        raise ValueError("native hash differs from plan summary")

    def verify():
        if gm.sha(path) != manifest_sha or gm.sha(decision_path) != m["decision_sha256"]:
            raise ValueError("plan checksum differs")
        for source in m["sources"].values():
            if gm.sha(Path(source["path"])) != source["sha256"]:
                raise ValueError("original input checksum differs")

    if m["decision_file"] != "decisions.jsonl":
        raise ValueError("unexpected decision filename")
    decision_path = path.parent / m["decision_file"]
    verify()
    with decision_path.open() as f:
        report, candidates = inspect_decisions((json.loads(line) for line in f), m, phase_ends[0])
    verify()
    target = out / symbol
    target.mkdir()
    candidate_path = target / "candidate-time-bounds.jsonl"
    with candidate_path.open("x") as f:
        for row in candidates:
            f.write(json.dumps(row, sort_keys=True) + "\n")
    report.update(plan_manifest_sha256=manifest_sha, decision_sha256=m["decision_sha256"],
                  candidate_bounds_sha256=gm.sha(candidate_path), status="DIAGNOSTIC_ONLY",
                  current_adapter_bar_product_supported=(exchange == "SHFE" and product in {"RB", "HC", "BU"}))
    gm.write_json(target / "report.json", report)
    return report


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--plan", required=True, type=gm.nonempty_path)
    p.add_argument("--expected-plan-sha256", required=True)
    p.add_argument("--out", required=True, type=gm.nonempty_path)
    args = p.parse_args()
    source = args.plan / "summary.json"
    digest = gm.sha(source)
    if digest != args.expected_plan_sha256:
        p.error("plan summary checksum differs")
    s = json.loads(source.read_text())
    if s["schema_version"] != 1 or s["repair_authorized"] is not False or not s["symbols"]:
        p.error("unexpected plan schema or authority")
    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=False)
    result = {"plan_sha256": digest, "schema_version": 1, "native_coverage": "NOT_ESTABLISHED",
              "repair_authorized": False, "native_time_qualified_rows": 0,
              "tool_sha256": gm.sha(Path(__file__)), "symbols": {},
              "limitations": ["matched states are not packet identity",
                              "candidate bounds conditional on a common monotone native-label sequence",
                              "observed offsets neither exhaustive nor a mapping",
                              "no historical availability or receipt qualification",
                              "minute membership conditional; exact :59.500 is a diagnostic hypothesis outside supported SHFE products",
                              "single minute does not qualify prices, quantity allocation, OHLCV, finality or repair"]}
    for symbol in s["symbols"]:
        print("Auditing", symbol, flush=True)
        try:
            if gm.sha(source) != digest:
                raise ValueError("plan summary changed")
            r = audit_symbol(args.plan, s, symbol, args.out)
            if gm.sha(source) != digest:
                raise ValueError("plan summary changed")
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError, SyntaxError) as exc:
            r = {"status": "INPUT_REJECTED", "error": str(exc)}
        result["symbols"][symbol] = r
        gm.write_json(args.out / "summary.json", result)
        print(symbol, r["status"], r.get("error", ""), flush=True)
    return 2 if any(r["status"] != "DIAGNOSTIC_ONLY" for r in result["symbols"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
