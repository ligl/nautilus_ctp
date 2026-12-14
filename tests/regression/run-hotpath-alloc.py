#!/usr/bin/env python3
"""Opt-in allocation evidence; local synchronous Rust paths, not latency."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import statistics
import tempfile

ROOT = Path(__file__).resolve().parents[2]
FIELDS = (
    "alloc_calls", "alloc_bytes", "zeroed_calls", "zeroed_bytes",
    "realloc_calls", "realloc_old_bytes", "realloc_new_bytes",
    "dealloc_calls", "dealloc_bytes", "failed_calls",
)
PROFILES = ("raw", "quote-book-trade", "bars-5-periods", "all-projections")
ZERO_PATHS = {"md_raw_snapshot", "inventory_no_change"}
# Measured zero contracts in the existing M5 groups, not new test filters.
ZERO_CONTRACTS = ZERO_PATHS | {"report_duplicate_fill", "submit_prepare_open", "inventory_close", "inventory_release"}


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def workload():
    baseline = load("m5_baseline", Path(__file__).with_name("run-m5-baseline.py"))
    return baseline.expected_measurements()


def expected_records():
    return {
        **workload(),
        ("md_raw_snapshot", 1): 20_000,
        ("inventory_no_change", 1): 20_000,
        **{("data_projection_" + profile, round_): 3600
           for profile in PROFILES for round_ in range(4)},
    }


def parse(output, expected):
    rows = {}
    for line in output.splitlines():
        if "M5_ALLOC " not in line:
            continue
        row = json.loads(line.split("M5_ALLOC ", 1)[1])
        key = (row["path"], row["scale"])
        if type(row["scale"]) is not int or key not in expected or key in rows:
            raise ValueError(f"Unknown or duplicate allocation measurement {key}")
        if type(row["samples"]) is not int or row["samples"] != expected[key]:
            raise ValueError(f"Wrong allocation sample count {key}")
        counts = row["counts"]
        if set(counts) != set(FIELDS) or any(type(v) is not int or v < 0 for v in counts.values()):
            raise ValueError(f"Invalid allocation counts {key}")
        if counts["failed_calls"]:
            raise ValueError(f"Allocation failed in {key}")
        if key[0] in ZERO_CONTRACTS and any(counts[f] for f in
                ("alloc_calls", "zeroed_calls", "realloc_calls", "alloc_bytes",
                 "zeroed_bytes", "realloc_new_bytes", "realloc_old_bytes")):
            raise ValueError(f"Zero-allocation contract violated in {key}")
        rows[key] = row
    if rows.keys() != expected.keys():
        raise ValueError(f"Missing measurements: {sorted(expected.keys() - rows.keys())}")
    return list(rows.values())


def self_test():
    expected = expected_records()
    rows = [dict(path=p, scale=s, samples=n, counts=dict.fromkeys(FIELDS, 0))
            for (p, s), n in expected.items()]
    def encode(items):
        return "\n".join("M5_ALLOC " + json.dumps(r) for r in items)
    assert len(rows) == 46 and parse(encode(rows), expected) == rows
    zero = next(i for i, r in enumerate(rows) if r["path"] in ZERO_PATHS)
    duplicate = next(i for i, r in enumerate(rows) if r["path"] == "report_duplicate_fill")
    def changed(index, **kwargs):
        return [dict(r, **kwargs) if i == index else r for i, r in enumerate(rows)]
    invalid = [
        rows[:-1], rows + [rows[0]], changed(0, path="unknown"),
        changed(0, samples=1), changed(0, counts=dict.fromkeys(FIELDS, -1)),
        changed(0, counts=dict(rows[0]["counts"], failed_calls=1)),
        changed(zero, counts=dict(rows[zero]["counts"], alloc_calls=1, alloc_bytes=8)),
        changed(duplicate, counts=dict(rows[duplicate]["counts"], realloc_calls=1, realloc_new_bytes=8)),
        changed(0, counts=dict(rows[0]["counts"], alloc_calls=True)),
        changed(0, counts={}),
    ]
    for case in invalid:
        try:
            parse(encode(case), expected)
        except ValueError:
            continue
        raise AssertionError("Invalid allocation evidence accepted")
    print("Allocation workload contract: PASS (46 keys; 1 valid, 10 rejected)")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test", action="store_true")
    p.add_argument("--family", choices=("ctp", "openctp", "both"), default="both")
    p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--cpu", type=int)
    p.add_argument("--output-parent", type=Path)
    a = p.parse_args()
    if a.self_test:
        self_test()
        return
    if a.repeats < 3:
        p.error("At least three repetitions required")
    if a.cpu is not None and a.cpu not in os.sched_getaffinity(0):
        p.error("CPU outside affinity")
    m5 = load("m5_runner", Path(__file__).with_name("run-m5-baseline.py"))
    native = load("native_fixture", Path(__file__).with_name("run-native-command-fixture.py"))
    if m5.capture(["git", "status", "--porcelain", "--untracked-files=no"]):
        p.error("Tracked source must be clean")
    head = m5.capture(["git", "rev-parse", "HEAD"])
    families = ("ctp", "openctp") if a.family == "both" else (a.family,)
    headers = {f: str(native.resolve_headers(f)) for f in families}
    os.umask(0o077)
    parent = a.output_parent.resolve() if a.output_parent else ROOT / "test_data/local/evidence/validation"
    parent.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="hotpath-alloc.", dir=parent))
    print("Evidence directory:", out, flush=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith("CTP_")}
    env.update(CARGO_TARGET_DIR=str(ROOT / "target"), CARGO_TERM_COLOR="never", NAUTILUS_LOG="stdout=Warn")
    meta = dict(head=head, profile="release", instrumentation="hotpath-alloc",
        families=headers, repeats=a.repeats, cpu_pin=a.cpu, affinity=sorted(os.sched_getaffinity(0)),
        platform=platform.platform(), cpu=m5.capture(["lscpu"]), rustc=m5.capture(["rustc", "-Vv"]),
        cargo=m5.capture(["cargo", "-V"]), lock_sha256=hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest(),
        rustflags=env.get("RUSTFLAGS"), encoded_rustflags=env.get("CARGO_ENCODED_RUSTFLAGS"),
        scope="current thread requested Rust allocator bytes/calls; not SDK, other threads, RSS, live latency or Core application")
    meta["allocator"] = m5.test_allocator_evidence(ROOT, env)
    if meta["allocator"]["name"] != "mimalloc":
        raise ValueError("Allocation profiling requires the Nautilus-aligned allocator")
    (out / "environment.json").write_text(json.dumps(meta, indent=2) + "\n")
    expected = expected_records()
    groups = [
        ("benchmark_m5_", workload()),
        ("benchmark_hotpath_alloc_", {k: v for k, v in expected.items() if k[0] in ZERO_PATHS}),
        ("data::tests::benchmark_data_projection_profiles",
         {k: v for k, v in expected.items() if k[0].startswith("data_projection_")}),
    ]
    results = []
    for family in families:
        env["CTP_API_INCLUDE_DIR"] = headers[family]
        cargo = ["cargo", "test", "--locked", "--offline", "--release",
                 "--no-default-features", "--features", family + ",hotpath-alloc", "--lib"]
        calibration = m5.run([*cargo, "hotpath_alloc::allocation_counter_self_test",
                              "--", "--exact", "--test-threads=1"], env, out / f"{family}-calibration.log", a.cpu)
        if "1 passed; 0 failed" not in calibration:
            raise RuntimeError("Allocation calibration did not execute exactly one passing test")
        for repeat in range(1, a.repeats + 1):
            for index, (filter_, keys) in enumerate(groups):
                log = out / f"{family}-{repeat}-{index}.log"
                output = m5.run([*cargo, filter_, "--", "--ignored", "--nocapture", "--test-threads=1"], env, log, a.cpu)
                if "M5_BENCH " in output or "DATA_BENCH " in output:
                    raise RuntimeError("Timing output mixed with allocation measurement")
                results.extend(dict(row, family=family, repeat=repeat) for row in parse(output, keys))
            (out / "samples.json").write_text(json.dumps(results, indent=2) + "\n")
    if m5.capture(["git", "rev-parse", "HEAD"]) != head or m5.capture(["git", "status", "--porcelain", "--untracked-files=no"]):
        raise RuntimeError("Source changed during measurement")
    summary = []
    for family in families:
        for path, scale in sorted(expected):
            group = [r for r in results if (r["family"], r["path"], r["scale"]) == (family, path, scale)]
            if len(group) != a.repeats:
                raise RuntimeError("Incomplete allocation repetition set")
            summary.append(dict(family=family, path=path, scale=scale, repeats=len(group),
                samples=expected[path, scale],
                median_per_op={k: statistics.median(r["counts"][k] / r["samples"] for r in group) for k in FIELDS},
                max_per_op_average={k: max(r["counts"][k] / r["samples"] for r in group) for k in FIELDS}))
    report = dict(status="MEASURED_REVIEW_REQUIRED", head=head, summary=summary,
                  allocator=meta["allocator"],
                  latency="NOT_MEASURED", native_query_rtt="NOT_MEASURED", production_admission="NONE")
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    (out / "SHA256SUMS").write_text("".join(
        f"{hashlib.sha256(x.read_bytes()).hexdigest()}  {x.name}\n"
        for x in sorted(out.iterdir()) if x.is_file() and x.name != "SHA256SUMS"))
    print("Allocation evidence:", out, flush=True)


if __name__ == "__main__":
    main()
