#!/usr/bin/env python3
"""Explicit online download and independent offline snapshot comparisons."""
import argparse
import json
import os
import subprocess
import sys
from collections import Counter
from datetime import date, timedelta
from pathlib import Path

import compare_snapshots as cs
import goldminer_tool as gm


def download_bounds(start, end, offsets):
    # History accepts whole seconds; request the union of all comparison windows.
    lo = start + timedelta(milliseconds=min(0, *offsets))
    hi = end + timedelta(milliseconds=max(0, *offsets))
    return lo.replace(microsecond=0), (hi + timedelta(microseconds=999999)).replace(microsecond=0)


def checked_ticks(folder, symbol, start, end):
    manifest = json.loads((folder / "manifest.json").read_text())
    path = folder / "gm_ticks.csv"
    if (manifest["status"] != "downloaded_not_validated" or manifest["symbol"] != symbol
            or gm.stamp(manifest["start"]) > start or gm.stamp(manifest["end"]) < end
            or gm.sha(path) != manifest["sha256"]):
        raise ValueError("GM download manifest or checksum mismatch")
    return path


def analyze(native, ticks, instrument, symbol, day, start, end, out, offsets, phase):
    results = []
    for offset in offsets:
        # Each candidate has its own raw and alignment reports; neither source is changed.
        folder = out / ("raw" if offset is None else f"offset-{offset:+d}ms")
        status = cs.compare(native, ticks, instrument, symbol, day, start, end,
                            folder, gm_label_offset_ms=offset, phase=phase)
        raw = json.loads((folder / "report.json").read_text())
        entry = {"offset_ms": offset, "exit_status": status,
                 "raw_status": raw["status"], "native": raw["native"], "gm": raw["gm"],
                 "timestamp_groups": raw["timestamp_groups"], "counter_groups": raw["counter_groups"],
                 "native_connection_events": raw["native_connection_events"],
                 "report": str(folder / "report.json")}
        counts = Counter()
        with (folder / "counter-groups.jsonl").open() as f:
            for line in f:
                row = json.loads(line)
                if row["status"] == "equal":
                    counts[row["gm_minus_native_source_us"]] += 1
        entry["equal_unique_counter_offsets_us"] = dict(counts)
        if offset is not None:
            alignment = folder / "alignment-report.json"
            report = json.loads(alignment.read_text())
            entry["alignment"] = {k: report[k] for k in
                                  ("status", "ctp_rows", "gm_rows", "mismatched_rows",
                                   "unpaired_ctp_rows", "unpaired_gm_rows", "different_fields",
                                   "source_offset_us", "groups_after_alignment")}
            entry["alignment_report"] = str(alignment)
        results.append(entry)
    return results


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--native", required=True, type=gm.nonempty_path)
    p.add_argument("--symbols", nargs="+", required=True)
    p.add_argument("--trading-day", type=date.fromisoformat, required=True)
    p.add_argument("--start", type=gm.stamp, required=True)
    p.add_argument("--end", type=gm.stamp, required=True)
    p.add_argument("--phase", choices=("continuous", "auction_ordering", "auction_matching"),
                   default="continuous")
    p.add_argument("--offset-ms", type=int, action="append", default=[],
                   help="explicit hypothesis, repeatable; omitted means only raw comparison")
    p.add_argument("--timeout", type=int, default=180, help="per-symbol GM download timeout in seconds")
    p.add_argument("--out", type=gm.nonempty_path, required=True)
    a = p.parse_args()
    if (not a.native.is_file() or a.timeout <= 0 or len(set(a.symbols)) != len(a.symbols)
            or len(set(a.offset_ms)) != len(a.offset_ms)):
        p.error("require a native file, positive timeout and unique symbols/offsets")
    if any(abs(ms) > 60000 for ms in a.offset_ms):
        p.error("research offsets must be within one minute")
    os.umask(0o077)
    # Validate identities before using them as evidence-directory names.
    for symbol in a.symbols:
        gm.futures_identity(symbol)
    a.out.mkdir(parents=True, exist_ok=False)
    lo, hi = download_bounds(a.start, a.end, a.offset_ms or [0])
    summary = {"native": str(a.native.resolve()), "native_sha256": gm.sha(a.native),
               "trading_day": a.trading_day, "start": a.start, "end": a.end,
               "download_start": lo, "download_end": hi, "phase": a.phase,
               "offsets_ms": a.offset_ms, "repair_authorized": False,
               "native_coverage": "NOT_ESTABLISHED", "symbols": {}}
    for symbol in a.symbols:
        print(f"\n========== {symbol} ==========", flush=True)
        folder = a.out / symbol
        folder.mkdir()
        entry = summary["symbols"][symbol] = {}
        try:
            cs.scope(symbol, a.trading_day, a.start, a.end, a.phase)
            download = folder / "download"
            print(f"Downloading {lo} through {hi}; timeout {a.timeout}s; "
                  f"log: {folder / 'download.log'}", flush=True)
            with (folder / "download.log").open("w") as log:
                rc = subprocess.run([sys.executable, "-u", str(Path(gm.__file__).resolve()),
                                     "download", "--symbol", symbol, "--start", lo.isoformat(),
                                     "--end", hi.isoformat(), "--out", str(download)],
                                    stdout=log, stderr=subprocess.STDOUT, timeout=a.timeout).returncode
            if rc:
                raise ValueError(f"GM download failed ({rc}); see download.log")
            ticks = checked_ticks(download, symbol, lo, hi)
            entry["gm_sha256"] = gm.sha(ticks)
            if gm.sha(a.native) != summary["native_sha256"]:
                raise ValueError("native capture changed during batch")
            instrument = gm.resolve_instrument(symbol)
            entry["results"] = analyze(a.native, ticks, instrument, symbol, a.trading_day,
                                       a.start, a.end, folder, a.offset_ms or [None], a.phase)
            if gm.sha(a.native) != summary["native_sha256"]:
                raise ValueError("native capture changed during batch")
            statuses = [r["exit_status"] for r in entry["results"]]
            entry["status"] = ("MATCHED" if 0 in statuses else
                               "NO_OBSERVATIONS" if all(s == 2 for s in statuses) else "DIFFER")
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError, SyntaxError,
                subprocess.TimeoutExpired) as exc:
            entry.update(status="ERROR", error=str(exc))
        gm.write_json(a.out / "summary.json", summary)
        print(symbol, entry["status"], entry.get("error", ""), flush=True)
    states = {r["status"] for r in summary["symbols"].values()}
    print("Evidence:", a.out / "summary.json", flush=True)
    return 2 if states & {"ERROR", "NO_OBSERVATIONS"} else 1 if "DIFFER" in states else 0


if __name__ == "__main__":
    sys.exit(main())

