#!/usr/bin/env python3
"""Run the fixed 50 native RB2701 Bar oracle through the production replay.

Requires the original local captures and a successful instrument query.
Experiments do not change production defaults or native timestamps.
"""
import argparse
import csv
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SLICES = (
    ("ordinary", "simnow-058-rb2701-20261203/events.jsonl",
     "2026-12-02T22:15:00+08:00", "2026-12-02T22:58:00+08:00", 44),
    ("opening", "simnow-054-night-bars.AVhWWD/events.jsonl",
     "2026-11-30T21:01:00+08:00", "2026-11-30T21:04:00+08:00", 4),
    ("closing", "simnow-054-close-bars.PM0HYP/events.jsonl",
     "2026-11-30T22:59:00+08:00", "2026-11-30T23:00:00+08:00", 2),
)
POLICIES = (("default", 2000, 2000), ("zero", 0, 0), ("hybrid", 400, 1000))


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run(command, log, env=None):
    with log.open("x", encoding="utf-8") as stream:
        result = subprocess.run(command, cwd=ROOT, stdout=stream,
                                stderr=subprocess.STDOUT, text=True, env=env)
    return result.returncode


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--release", action="store_true", help="Use the optimized Cargo profile (default: debug)")
    p.add_argument("--instrument-capture", required=True, type=Path)
    p.add_argument("--capture-root", type=Path, default=ROOT / "test_data/local/evidence/validation")
    for name, *_ in SLICES:
        p.add_argument("--" + name + "-capture", type=Path)
    p.add_argument("--wh6", type=Path, default=ROOT /
                   "test_data/wh6/2026-12-05/SHFE/rb2701/rb2701_min1.csv")
    p.add_argument("--output", required=True, type=Path)
    args = p.parse_args()
    captures = {name: (getattr(args, name + "_capture") or args.capture_root / relative).resolve()
                for name, relative, *_ in SLICES}
    metadata, wh6 = args.instrument_capture.resolve(), args.wh6.resolve()
    inputs = dict(captures, instrument=metadata, wh6=wh6)
    for path in inputs.values():
        if not path.is_file():
            p.error(f"missing original input: {path}")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    evidence = {
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "cargo_profile": "release" if args.release else "dev",
        "close_policies_ms": {name: {"ordinary": ordinary, "phase_end": phase_end}
                              for name, ordinary, phase_end in POLICIES},
        "inputs": {name: {"path": str(path), "sha256": sha(path)} for name, path in inputs.items()},
    }
    with (output / "inputs.json").open("x", encoding="utf-8") as stream:
        json.dump(evidence, stream, indent=2)
    results = []
    for policy, _, _ in POLICIES:
        for name, _, start, finish, expected in SLICES:
            stem = output / f"{policy}-{name}"
            bars = stem.with_suffix(".bars.csv")
            comparison = stem.with_suffix(".comparison.csv")
            env = dict(os.environ, CTP_NATIVE_RB_CAPTURE=str(captures[name]),
                       CTP_NATIVE_RB_INSTRUMENT=str(metadata), CTP_NATIVE_RB_OUTPUT=str(bars),
                       CTP_NATIVE_RB_POLICY=policy)
            code = run(["cargo", "test", "--locked", *(["--release"] if args.release else []),
                        "--test", "data_end_to_end", "fixed_native_rb2701_slice",
                        "--", "--exact", "--ignored", "--nocapture"], stem.with_suffix(".replay.log"), env)
            if code:
                print(f"{policy}/{name}: replay FAILED ({code}); {stem}.replay.log", flush=True)
                results.append((policy, name, expected, "", "replay_error"))
                continue
            code = run([sys.executable, str(ROOT / "tests/regression/compare-rb2701-minute-bars.py"),
                        str(bars), str(wh6), str(comparison), "--from-end", start,
                        "--through-end", finish], stem.with_suffix(".comparison.log"))
            if not comparison.is_file():
                results.append((policy, name, expected, "", "comparison_error"))
                print(f"{policy}/{name}: comparison FAILED ({code})", flush=True)
                continue
            with comparison.open(encoding="utf-8", newline="") as stream:
                rows = list(csv.DictReader(stream))
            matched = sum(row["status"] == "match" for row in rows)
            status = ("match" if code == 0 and matched == expected and len(rows) == expected
                      else "mismatch" if code == 1 and len(rows) == expected and matched < expected
                      else "comparison_error")
            results.append((policy, name, expected, matched, status))
            print(f"{policy}/{name}: {matched}/{expected} {status}", flush=True)
    with (output / "summary.csv").open("x", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(("policy", "slice", "expected", "matched", "status"))
        writer.writerows(results)
    # A mismatch for zero or hybrid is evidence, not an execution failure.
    # The unchanged default must preserve all 50 independently fixed rows.
    return int(any(row[-1].endswith("_error") or
                   (row[0] == "default" and row[-1] != "match") for row in results))


if __name__ == "__main__":
    raise SystemExit(main())
