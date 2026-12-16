#!/usr/bin/env python3
"""Offline completion candidates; never reconstruct timestamps or publish data."""
import argparse
import json
import os
import sys
from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from datetime import date, timedelta
from decimal import Decimal
from pathlib import Path

import compare_snapshots as cs
import goldminer_tool as gm
from compare_batch import checked_ticks
from study_batch import parse_hypotheses, price_grid, scaled_turnover

SCHEMA = 1


def implementation_hashes():
    root = Path(__file__).resolve().parent
    return {name: gm.sha(root / name) for name in
            ("plan_completion.py", "compare_snapshots.py", "compare_batch.py",
             "study_batch.py", "goldminer_tool.py")}


def embedding_bounds(native, vendor):
    """Earliest/latest indices in all complete ordered embeddings, or None."""
    earliest = []
    pos = 0
    for key in native:
        while pos < len(vendor) and vendor[pos] != key:
            pos += 1
        if pos == len(vendor):
            return None
        earliest.append(pos)
        pos += 1
    latest = [0] * len(native)
    pos = len(vendor) - 1
    for i in range(len(native) - 1, -1, -1):
        while vendor[pos] != native[i]:
            pos -= 1
        latest[i] = pos
        pos -= 1
    return earliest, latest


def placement_bounds(bounds, vendor_index):
    """Min/max count of native rows preceding a necessarily unmatched GM row."""
    earliest, latest = bounds
    return bisect_left(latest, vendor_index), bisect_left(earliest, vendor_index)


def classify_gap(native, vendor):
    """One result per source row; compact feasible ranges, not a chosen embedding."""
    bounds = embedding_bounds(native, vendor)
    if bounds is None:
        return ([("unresolved", None)] * len(native), [("unresolved", None)] * len(vendor))
    earliest, latest = bounds
    by_state = defaultdict(lambda: ([], [], []))
    n, g = [], []
    for i, key in enumerate(native):
        lo, hi = earliest[i], latest[i]
        n.append(("matched" if lo == hi else "ambiguous", (lo, hi)))
        starts, ends, indices = by_state[key]
        starts.append(lo)
        ends.append(hi)
        indices.append(i)
    for j, key in enumerate(vendor):
        starts, ends, indices = by_state[key]
        lo, hi = bisect_left(ends, j), bisect_right(starts, j)
        if lo >= hi:
            g.append(("extra_candidate", None))
        elif hi == lo + 1 and earliest[indices[lo]] == latest[indices[lo]]:
            g.append(("matched", (indices[lo], indices[lo])))
        else:
            g.append(("ambiguous", (indices[lo], indices[hi-1])))
    return n, g


def row_ref(row, source):
    # Ordinals are original native JSONL line / merged GM CSV data record, not indexes.
    ref = {"source": source, "ordinal": row.ordinal, "source_label": str(row.time)}
    if source == "native":
        ref["receipt_ns"] = row.receipt_ns
    return ref


def decisions(native, vendor, nkeys, gkeys):
    """Yield source-row decisions partitioned by unique, ordered anchors."""
    if len(native) != len(nkeys) or len(vendor) != len(gkeys):
        raise ValueError("comparison key length mismatch")
    ac, bc = Counter(nkeys), Counter(gkeys)
    unique = {key: i for i, key in enumerate(gkeys) if bc[key] == 1}
    anchors = [(i, unique[key]) for i, key in enumerate(nkeys)
               if ac[key] == 1 and key in unique]

    def record(row, source, status, **context):
        return {"row": row_ref(row, source), "status": status, **context}

    crossed = any(j >= k for (_, j), (_, k) in zip(anchors, anchors[1:]))
    if len(anchors) < 2 or crossed:
        reason = "crossed_unique_anchors" if crossed else "insufficient_unique_anchors"
        for source, rows in (("native", native), ("gm", vendor)):
            for row in rows:
                yield record(row, source, "unresolved", reason=reason)
        return
    first, last = anchors[0], anchors[-1]
    for source, rows, lo, hi in (("native", native, first[0], last[0]),
                                  ("gm", vendor, first[1], last[1])):
        for row in rows[:lo]:
            yield record(row, source, "edge_unverified", reason="before_first_common_anchor")
        for row in rows[hi+1:]:
            yield record(row, source, "edge_unverified", reason="after_last_common_anchor")
    for i, j in anchors:
        yield record(native[i], "native", "matched", method="unique_anchor",
                     counterpart=row_ref(vendor[j], "gm"))
        yield record(vendor[j], "gm", "matched", method="unique_anchor",
                     counterpart=row_ref(native[i], "native"))
    for (i, j), (k, l) in zip(anchors, anchors[1:]):
        native_gap, vendor_gap = nkeys[i+1:k], gkeys[j+1:l]
        n, g = classify_gap(native_gap, vendor_gap)
        embedding = embedding_bounds(native_gap, vendor_gap)
        nd = tuple(nkeys[k][q] - nkeys[i][q] for q in range(2))
        gd = tuple(gkeys[l][q] - gkeys[j][q] for q in range(2))
        if nd != gd or any(d < 0 for d in nd):
            raise ValueError("anchor cumulative counters do not conserve")
        context = {"anchors": {"native": [row_ref(native[i], "native"), row_ref(native[k], "native")],
                               "gm": [row_ref(vendor[j], "gm"), row_ref(vendor[l], "gm")]},
                   "anchor_comparison_counter_delta": {"volume": str(nd[0]), "turnover": str(nd[1])}}
        for source, rows, statuses, base, other, other_source, other_base in (
            ("native", native, n, i+1, vendor, "gm", j+1),
            ("gm", vendor, g, j+1, native, "native", i+1)
        ):
            for p, (status, bounds) in enumerate(statuses):
                details = dict(context)
                if status == "matched":
                    details.update(method="forced_in_all_embeddings",
                                   counterpart=row_ref(other[other_base+bounds[0]], other_source))
                elif status == "ambiguous":
                    details.update(feasible_counterpart_range=[
                        row_ref(other[other_base+bounds[0]], other_source),
                        row_ref(other[other_base+bounds[1]], other_source)],
                        range_constraint="same_state_key_and_ordered_embedding_in_this_gap")
                elif status == "extra_candidate":
                    lo, hi = placement_bounds(embedding, p)
                    details.update(state_seen_in_native_window=gkeys[base+p] in ac,
                                   placement_status="unique" if lo == hi else "ambiguous",
                                   possible_predecessor_range=[row_ref(native[i+lo], "native"),
                                                               row_ref(native[i+hi], "native")],
                                   possible_successor_range=[row_ref(native[i+lo+1], "native"),
                                                             row_ref(native[i+hi+1], "native")],
                                   native_time_qualification="UNKNOWN", repair_authorized=False)
                else:
                    details.update(reason="native_gap_not_subsequence")
                yield record(rows[base+p], source, status, **details)


def validate_rows(rows, source):
    if not rows:
        raise ValueError(f"{source}: no observations")
    if any(v for k, v in cs.stats(rows).items() if k.endswith("_regressions")):
        raise ValueError(f"{source}: time or cumulative counter regression")
    sentinel = Decimal(str(sys.float_info.max))
    for row in rows:
        d = dict(zip(cs.FIELDS, row.values, strict=True))
        if d["turnover"] < 0 or d["open_interest"] < 0:
            raise ValueError(f"{source}: invalid cumulative/position field at {row.ordinal}")
        for field in ("last", "open", "high", "low", "bid_price", "ask_price"):
            if d[field] < 0 or d[field] >= sentinel:
                raise ValueError(f"{source}: invalid price at {row.ordinal}, {field}")
        if any(d[f] == 0 for f in ("last", "open", "high", "low")):
            raise ValueError(f"{source}: missing continuous trade price at {row.ordinal}")
        for side in ("bid", "ask"):
            if d[side+"_volume"] and d[side+"_price"] == 0:
                raise ValueError(f"{source}: priced quote missing at {row.ordinal}")


def read_json(path):
    return json.loads(path.read_text())


def hash_paths(paths):
    return {key: gm.sha(path) for key, path in paths.items()}


def original_inputs(batch, symbol, entry, native_path, instrument, ticks, day, start, end, phase):
    exchange, raw, _, _ = gm.futures_identity(symbol)
    report_dir = Path(entry["results"][0]["report"]).parent.name
    report_path = batch / symbol / report_dir / "report.json"
    report_sha = gm.sha(report_path)
    report = read_json(report_path)
    if gm.sha(report_path) != report_sha:
        raise ValueError("comparison report changed")
    if (report["symbol"] != symbol or report["trading_day"] != day.isoformat()
            or [gm.stamp(x) for x in report["request"]] != [start, end]
            or report["phase"] != phase):
        raise ValueError("original report scope differs")
    paths = {"native": native_path, "gm": ticks, "instrument": instrument}
    calendar = gm.ROOT / "config/calendar" / exchange
    for p in [calendar / "schedule.toml", *sorted(calendar.glob("[0-9][0-9][0-9][0-9].toml"))]:
        paths["calendar/" + p.name] = p
    for name in ("capture-request.json", "summary.json"):
        p = native_path.parent / name
        if p.is_file():
            paths["native_sidecar/" + name] = p
    if hash_paths(paths) != report["input_sha256"]:
        raise ValueError("original comparison input hashes differ")
    facts = gm.instrument_facts(instrument, raw, exchange)
    if not facts[4] <= day.strftime("%Y%m%d") <= facts[5]:
        raise ValueError("instrument lifetime does not cover scope")
    paths["comparison_report"] = report_path
    return paths, report, facts, report_sha


def download_inputs(folder):
    path = folder / "manifest.json"
    manifest_sha = gm.sha(path)
    manifest = read_json(path)
    if gm.sha(path) != manifest_sha:
        raise ValueError("download manifest changed")
    paths = {"download_manifest": path}
    if not manifest["pages"]:
        raise ValueError("download has no page evidence")
    for page in manifest["pages"]:
        name = page["file"]
        if Path(name).name != name or name in paths:
            raise ValueError("invalid or repeated page name")
        p = folder / name
        if gm.sha(p) != page["sha256"]:
            raise ValueError("raw GM page checksum differs")
        paths[name] = p
    return paths, manifest, manifest_sha


def plan_symbol(batch, summary, native_path, symbol, instrument, hypothesis, out):
    day = date.fromisoformat(summary["trading_day"])
    start, end = gm.stamp(summary["start"]), gm.stamp(summary["end"])
    lo, hi = gm.stamp(summary["download_start"]), gm.stamp(summary["download_end"])
    phase = summary["phase"]
    if phase != "continuous":
        raise ValueError("only continuous-phase candidate studies are admitted")
    entry = summary["symbols"][symbol]
    exchange, _ = cs.scope(symbol, day, start, end, phase)
    _, raw, _, _ = gm.futures_identity(symbol)
    ticks = checked_ticks(batch / symbol / "download", symbol, lo, hi)
    if gm.sha(ticks) != entry["gm_sha256"] or gm.sha(native_path) != summary["native_sha256"]:
        raise ValueError("batch input hashes differ")
    paths, report, facts, report_sha = original_inputs(batch, symbol, entry, native_path, instrument,
                                           ticks, day, start, end, phase)
    page_paths, download, manifest_sha = download_inputs(ticks.parent)
    paths.update(page_paths)
    hashes = hash_paths(paths)
    if (any(hashes[k] != v for k, v in report["input_sha256"].items())
            or hashes["comparison_report"] != report_sha
            or hashes["download_manifest"] != manifest_sha
            or any(hashes[p["file"]] != p["sha256"] for p in download["pages"])):
        raise ValueError("comparison input changed")
    n, connection, lifecycle = cs.load_native(native_path, raw, day, start, end,
                                               report["connection"], exchange)
    g = cs.load_gm(ticks, symbol, lo, hi + timedelta(microseconds=1))
    if report["native"]["rows"] != len(n):
        raise ValueError("original native row count differs")
    validate_rows(n, "native")
    validate_rows(g, "gm")
    if len(g) != download["rows"]:
        raise ValueError("download window does not account for every merged GM record")
    if not hypothesis:
        n2, g2, policy = n, g, {"kind": "exact"}
    elif hypothesis == "price_grid":
        n2, nd = price_grid(n, facts[-1])
        g2, gd = price_grid(g, facts[-1])
        policy = {"kind": hypothesis, "price_tick": str(facts[-1]), "native_grid": nd, "gm_grid": gd}
    elif hypothesis == "turnover_multiple":
        n2, g2 = scaled_turnover(n, facts[-2]), g
        policy = {"kind": hypothesis, "native_turnover_multiple": facts[-2]}
    else:
        raise ValueError("unknown hypothesis")
    if hashes != hash_paths(paths):
        raise ValueError("input changed during candidate preparation")
    counts = {"native": Counter(), "gm": Counter()}
    candidate_placements, candidate_states = Counter(), Counter()
    target = out / symbol
    target.mkdir()
    decision_path = target / "decisions.jsonl"
    # No output is a patched stream. Every source row is accounted once.
    with decision_path.open("x") as f:
        for record in decisions(n, g, [r.values for r in n2], [r.values for r in g2]):
            counts[record["row"]["source"]][record["status"]] += 1
            if record["status"] == "extra_candidate":
                candidate_placements[record["placement_status"]] += 1
                candidate_states["seen" if record["state_seen_in_native_window"] else "absent"] += 1
            f.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
    if sum(counts["native"].values()) != len(n) or sum(counts["gm"].values()) != len(g):
        raise ValueError("source row accountability failed")
    if counts["native"]["matched"] != counts["gm"]["matched"]:
        raise ValueError("matched pairs not balanced")
    ambiguous_extra = counts["gm"]["ambiguous"] - counts["native"]["ambiguous"]
    if ambiguous_extra < 0:
        raise ValueError("ambiguous multiplicity inconsistent")
    excess = {"forced_extra_rows": counts["gm"]["extra_candidate"],
              "ambiguous_extra_multiplicity": ambiguous_extra,
              "bounded_extra_total": counts["gm"]["extra_candidate"] + ambiguous_extra,
              "forced_extra_state_keys_seen_or_absent_in_native": dict(candidate_states)}
    if hashes != hash_paths(paths):
        raise ValueError("input changed during decision generation")
    manifest = {"schema_version": SCHEMA, "tool": "plan_completion.py",
                "implementation_sha256": implementation_hashes(),
                "symbol": symbol, "trading_day": day, "phase": phase, "native_window": [start, end],
                "gm_download_window_inclusive": [lo, hi], "native_connection": connection,
                "native_connection_events": lifecycle, "gm_sdk": download["sdk"],
                "sources": {k: {"path": str(p.resolve()), "sha256": hashes[k]} for k, p in paths.items()},
                "instrument": {"identity": list(facts[:-1]), "price_tick": str(facts[-1]),
                               "volume_multiple": facts[-2]}, "comparison_key_policy": policy,
                "counts": counts, "bounded_excess": excess, "candidate_placements": dict(candidate_placements),
                "native_rows": len(n), "gm_rows": len(g),
                "decision_sha256": gm.sha(decision_path), "decision_file": decision_path.name,
                "native_coverage": "NOT_ESTABLISHED", "repair_authorized": False,
                "status": "UNRESOLVED" if any(c["unresolved"] for c in counts.values()) else "CANDIDATE_ONLY",
                "limitations": ["state matching, not packet identity", "unknown candidate native event/receipt time",
                                "original CTP and GM provenance retained; no merged stream"]}
    gm.write_json(target / "manifest.json", manifest)
    return {k: manifest[k] for k in ("status", "counts", "native_rows", "gm_rows", "decision_sha256",
                                    "comparison_key_policy", "candidate_placements", "bounded_excess")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", required=True, type=gm.nonempty_path)
    parser.add_argument("--out", required=True, type=gm.nonempty_path)
    parser.add_argument("--native", type=gm.nonempty_path)
    parser.add_argument("--expected-batch-sha256", help="pin a previously audited batch summary hash")
    parser.add_argument("--instrument", action="append", default=[], metavar="SYMBOL=CAPTURE")
    parser.add_argument("--price-grid", action="append", default=[], metavar="SYMBOL=CAPTURE")
    parser.add_argument("--turnover-multiple", action="append", default=[], metavar="SYMBOL=CAPTURE")
    a = parser.parse_args()
    os.umask(0o077)
    bindings = parse_hypotheses((("exact", a.instrument), ("price_grid", a.price_grid),
                                 ("turnover_multiple", a.turnover_multiple)))
    source = a.batch / "summary.json"
    batch_sha = gm.sha(source)
    if a.expected_batch_sha256 and batch_sha != a.expected_batch_sha256:
        parser.error("batch summary SHA differs from pinned evidence")
    summary = read_json(source)
    native_path = a.native or gm.nonempty_path(summary["native"])
    if bindings.keys() != summary["symbols"].keys():
        parser.error("provide exactly one original instrument capture per batch symbol")
    if gm.sha(native_path) != summary["native_sha256"]:
        parser.error("native SHA differs from original batch")
    a.out.mkdir(parents=True, exist_ok=False)
    result = {"schema_version": SCHEMA, "batch_sha256": batch_sha,
              "implementation_sha256": implementation_hashes(),
              "native_sha256": summary["native_sha256"], "native_coverage": "NOT_ESTABLISHED",
              "repair_authorized": False, "symbols": {}}
    for symbol, (kind, instrument) in bindings.items():
        print("Planning", symbol, flush=True)
        try:
            if gm.sha(source) != batch_sha:
                raise ValueError("batch summary changed")
            row = plan_symbol(a.batch, summary, native_path, symbol, instrument,
                              None if kind == "exact" else kind, a.out)
            if gm.sha(source) != batch_sha:
                raise ValueError("batch summary changed")
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError, SyntaxError) as exc:
            row = {"status": "INPUT_REJECTED", "error": str(exc)}
        result["symbols"][symbol] = row
        gm.write_json(a.out / "summary.json", result)
        print(symbol, row["status"], row.get("error", ""), flush=True)
    print("Evidence:", a.out / "summary.json", flush=True)
    statuses = {row["status"] for row in result["symbols"].values()}
    return 2 if "INPUT_REJECTED" in statuses else 1 if "UNRESOLVED" in statuses else 0


if __name__ == "__main__":
    sys.exit(main())
