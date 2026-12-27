#!/usr/bin/env python3
"""Paired, offline release A/B for the unchanged CTP projection benchmark."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import tomllib

from allocator_evidence import test_allocator_evidence

ROOT = Path(__file__).resolve().parents[2]
BASE = "41ee4e2dbf7dc5bf07fd334c7b809ceda7f5cc13"
BENCH = "data::tests::benchmark_data_projection_profiles"
SOAK = "data::tests::soak_data_projection_state"
PROFILES = {"raw", "quote-book-trade", "bars-5-periods", "all-projections"}
METRICS = ("elapsed_ns", "frames_per_sec", "p50_ns", "p95_ns", "p99_ns", "max_ns")
# Audited 41ee4e2 -> 96ca199 benchmark bodies (indent-normalized).
# Ordinary builds retain the same input, timed operations, sink, assertions
# and samples. Changes are the InstrumentData rename, bars member relocation
# and opt-in allocation branches; do not ignore arbitrary Rust cfg or edits.
AUDITED_BENCHMARKS = frozenset({
    "4495e7aff90f981e66712920f0687e35ed79265eb107745ae824cdbaa2e4e8fb",
    "24f91617501f21cdd7f62130721d294e55cd2ed529ce22eb768493ab27e3bb4a",
})
ALLOC_FEATURE_DECLARATION = (
    "[features]\n"
    "# Opt-in unit-test allocator instrumentation; no production allocator changes.\n"
    "hotpath-alloc = []\n"
)


def manifest_contract(baseline, candidate):
    if baseline == candidate:
        return "identical"
    # Permit exactly the known inactive empty feature declaration, not a
    # general manifest normalization or a dependency/profile difference.
    def without_alloc(manifest):
        return manifest.replace(ALLOC_FEATURE_DECLARATION, "[features]\n", 1)
    if (baseline.count(ALLOC_FEATURE_DECLARATION) + candidate.count(ALLOC_FEATURE_DECLARATION) == 1
            and without_alloc(baseline) == without_alloc(candidate)):
        return "audited_inactive_hotpath_alloc"
    raise ValueError("Manifest mismatch; not an isolated A/B")


def benchmark_contract(baseline, candidate):
    hashes = [hashlib.sha256(body.encode("utf-8")).hexdigest()
              for body in (baseline, candidate)]
    if baseline == candidate:
        return {"mode": "identical", "sha256": hashes}
    if frozenset(hashes) == AUDITED_BENCHMARKS:
        return {"mode": "audited_ordinary_workload", "sha256": hashes}
    raise ValueError("Benchmark implementation mismatch")


def parse_bench(log):
    records = {}
    expected_counts = {
        "raw": [3600, 0, 0, 0, 0],
        "quote-book-trade": [0, 3600, 3600, 3600, 3600],
        "bars-5-periods": [0, 0, 0, 0, 0],
        "all-projections": [3600] * 5,
    }
    for line in log.splitlines():
        if "DATA_BENCH " not in line:
            continue
        row = dict(re.findall(r"(\w+)=([^\s]+)", line.split("DATA_BENCH ", 1)[1]))
        profile, round_id = row["profile"], int(row["round"])
        counts = re.search(r"output_counts=(\[[^\]]+\])", line)
        if (profile not in PROFILES or round_id not in range(4) or
                int(row["frames"]) != 3600 or not counts or
                json.loads(counts.group(1)) != expected_counts[profile]):
            raise ValueError(f"Unexpected benchmark workload: {line}")
        key = profile, round_id
        if key in records:
            raise ValueError(f"Duplicate benchmark row: {key}")
        values = {name: int(row[name]) for name in METRICS}
        if min(values.values()) <= 0:
            raise ValueError(f"Invalid measurement: {values}")
        records[key] = values
    if set(records) != {(p, i) for p in PROFILES for i in range(4)}:
        raise ValueError("Incomplete benchmark output")
    return {p: {m: statistics.median(records[p, i][m] for i in range(4))
                for m in METRICS} for p in sorted(PROFILES)}


def paired_summary(pairs):
    result = {}
    for profile in sorted(PROFILES):
        metrics = {}
        for name in METRICS:
            a = [pair["baseline"][profile][name] for pair in pairs]
            b = [pair["candidate"][profile][name] for pair in pairs]
            # Positive = slower for time metrics, worse for throughput.
            delta = [100 * (x - y) / x if name == "frames_per_sec"
                     else 100 * (y - x) / x for x, y in zip(a, b)]
            metrics[name] = {
                "baseline_median": statistics.median(a),
                "candidate_median": statistics.median(b),
                "paired_regression_pct_median": statistics.median(delta),
                "paired_regression_pct_range": [min(delta), max(delta)],
                "paired_regression_pct": delta,
            }
        result[profile] = metrics
    return result


def parse_soak(log):
    """Validate the fixed 12-contract, 20-day workload before timing it."""
    if "PASS data-soak contracts=12 days=20 frames=864240" not in log:
        raise ValueError("Incomplete soak evidence")
    times = []
    for line in log.splitlines():
        if "DATA_SOAK day=" not in line:
            continue
        row = dict(re.findall(r"(\w+)=([^\s]+)", line.split("DATA_SOAK ", 1)[1]))
        day = len(times) + 1
        if (day > 20 or int(row["day"]) != day
                or int(row["frames_total"]) != day * 43212
                or not 0 <= int(row["max_pending_per_series"]) <= 2
                or int(row["pending_capacity"]) != 240
                or int(row["elapsed_ns"]) <= 0):
            raise ValueError(f"Unexpected soak workload: {line}")
        times.append(int(row["elapsed_ns"]))
    if len(times) != 20:
        raise ValueError("Expected exactly 20 soak checkpoints")
    return {"elapsed_ns": sum(times), "daily_median_ns": statistics.median(times)}


def paired_soak_summary(pairs):
    result = {}
    for name in ("elapsed_ns", "daily_median_ns"):
        a = [pair["baseline"][name] for pair in pairs]
        b = [pair["candidate"][name] for pair in pairs]
        delta = [100 * (y - x) / x for x, y in zip(a, b)]
        result[name] = {
            "baseline_median": statistics.median(a),
            "candidate_median": statistics.median(b),
            "paired_regression_pct_median": statistics.median(delta),
            "paired_regression_pct_range": [min(delta), max(delta)],
            "paired_regression_pct": delta,
        }
    return result


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def capture(command, cwd=ROOT, env=None):
    return subprocess.check_output(command, cwd=cwd, env=env, text=True).strip()


def run_logged(command, cwd, env, path):
    with path.open("x", encoding="utf-8") as stream:
        subprocess.run(command, cwd=cwd, env=env, stdout=stream,
                       stderr=subprocess.STDOUT, check=True)


def ordinary_ctp_features(worktree):
    """Read the default official SDK build contract of this measured revision."""
    manifest = tomllib.loads((worktree / "Cargo.toml").read_text())
    features = manifest.get("features", {})
    dependency = manifest.get("dependencies", {}).get("ctp2rs", {})
    # Historical baselines used a single default official CTP feature.
    if features.get("default") == ["ctp"] and "ctp" in features:
        if "ctp2rs/ctp_v6_7_13" in features["ctp"]:
            return ["ctp", "default"]
    # The current adapter always builds the official binding; no optional
    # SDK switch, allocator instrumentation, precision or Store features.
    if ("ctp" not in features and features.get("default", []) == []
            and dependency.get("optional", False) is False
            and dependency.get("default-features") is False
            and set(dependency.get("features", [])) == {"v1alpha1", "ctp_v6_7_13"}):
        return ["default"] if "default" in features else []
    raise ValueError("Manifest does not declare an ordinary official CTP build")


def select_fresh_binary(log, worktree, target):
    candidates = []
    for line in log.splitlines():
        if not line.startswith("{"):
            continue
        row = json.loads(line)
        if (row.get("reason") == "compiler-artifact" and row.get("executable")
                and row["target"]["name"] == "nautilus_ctp" and row["profile"]["test"]):
            candidates.append(row)
    if len(candidates) != 1:
        raise ValueError(f"Expected one lib test artifact, got {len(candidates)}")
    row = candidates[0]
    if row.get("fresh") is not False:
        raise ValueError("Adapter test artifact was reused rather than compiled")
    if sorted(row.get("features", [])) != ordinary_ctp_features(worktree):
        raise ValueError("Artifact does not use the ordinary default CTP features")
    if Path(row["manifest_path"]).resolve() != (worktree / "Cargo.toml").resolve():
        raise ValueError("Artifact manifest does not match requested worktree")
    if Path(row["target"]["src_path"]).resolve() != (worktree / "src/lib.rs").resolve():
        raise ValueError("Artifact source does not match requested worktree")
    if row["profile"].get("opt_level") != "3" or row["profile"].get("debug_assertions") is not False:
        raise ValueError("Artifact is not the expected release test profile")
    binary = Path(row["executable"]).resolve()
    if not binary.is_relative_to(target.resolve()):
        raise ValueError("Artifact escaped the isolated target directory")
    return binary


def require_distinct_binaries(hashes):
    if hashes["baseline"]["binary"] == hashes["candidate"]["binary"]:
        raise ValueError("Identical A/B binaries: cannot establish a version-specific comparison")


def build_test(worktree, env, out, label, target):
    # Separate, newly created targets for each revision. A shared target
    # previously reported fresh=true for the second detached worktree.
    target.mkdir(exist_ok=False)
    build_env = dict(env, CARGO_TARGET_DIR=str(target), CARGO_BUILD_BUILD_DIR=str(target))
    command = ["cargo", "test", "--locked", "--release", "--lib", "--no-run",
               "--message-format=json"]
    stdout = out / f"{label}-build.jsonl"
    with stdout.open("x") as stream, (out / f"{label}-build.stderr").open("x") as err:
        subprocess.run(command, cwd=worktree, env=build_env, stdout=stream, stderr=err, check=True)
    artifact = select_fresh_binary(stdout.read_text(), worktree, target)
    binary = out / f"{label}-lib-test"
    shutil.copy2(artifact, binary)
    return binary


def benchmark_body(worktree):
    """Compare the full benchmark, ignoring only its enclosing module indent."""
    bodies = []
    for path in (worktree / "src/data.rs", worktree / "src/data/tests.rs"):
        if not path.is_file():
            continue
        lines = path.read_text().splitlines()
        for i, line in enumerate(lines):
            match = re.fullmatch(r"( *)fn benchmark_data_projection_profiles\(\) \{", line)
            if not match:
                continue
            indent = match.group(1)
            end = next((j for j in range(i + 1, len(lines))
                        if lines[j] == indent + "}"), None)
            if end is None:
                raise ValueError(f"Unterminated benchmark in {path}")
            bodies.append("\n".join(
                s[len(indent):] if s.startswith(indent) else s
                for s in lines[i:end + 1]))
    if len(bodies) != 1:
        raise ValueError(f"Expected one benchmark definition in {worktree}, got {len(bodies)}")
    return bodies[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", default=BASE)
    parser.add_argument("--candidate", default="HEAD")
    parser.add_argument("--pairs", type=int, default=6)
    parser.add_argument("--soak-pairs", type=int, default=1,
                        help="Alternate soak A/B order across pairs (default: one legacy pair)")
    parser.add_argument("--output-parent", type=Path, help="Place A/B evidence under a batch evidence directory")
    parser.add_argument("--cpu", type=int, help="Pin both test binaries to one allowed Linux CPU")
    args = parser.parse_args()
    if args.pairs < 4:
        parser.error("At least four pairs are required")
    if args.soak_pairs < 1:
        parser.error("At least one soak pair is required")
    if args.cpu is not None and args.cpu not in os.sched_getaffinity(0):
        parser.error("CPU is outside the process affinity mask")
    if capture(["git", "status", "--porcelain", "--untracked-files=no"]):
        parser.error("Tracked source must be clean")
    commits = {label: capture(["git", "rev-parse", "--verify", ref + "^{commit}"])
               for label, ref in (("baseline", args.baseline), ("candidate", args.candidate))}
    parent = args.output_parent.resolve() if args.output_parent else ROOT / "test_data/local/evidence/validation"
    parent.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="data-projection-ab.", dir=parent))
    print(f"Evidence directory: {out}", flush=True)
    # The one-time rebuild is intentional: isolate Cargo artifact and
    # fingerprint state. Keep both source worktrees and copied binaries;
    # remove each disposable target after copying to bound disk usage.
    env = dict(os.environ, NAUTILUS_LOG="stdout=Warn")
    paths, binaries = {}, {}
    scratch = tempfile.TemporaryDirectory(prefix="ctp-ab-build-", dir=ROOT / "target")
    scratch_root = Path(scratch.name)
    meta = {"commits": commits, "pairs": args.pairs, "soak_pairs": args.soak_pairs, "cpu": args.cpu,
            "affinity": sorted(os.sched_getaffinity(0)),
            "uname": capture(["uname", "-sm"]),
            "build_environment": {key: env.get(key) for key in
                                  ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                                   "CARGO_PROFILE_RELEASE_OPT_LEVEL", "RUSTUP_TOOLCHAIN",
                                   "CTP_API_INCLUDE_DIR", "LIBCLANG_PATH", "NAUTILUS_LOG")},
            "versions": {}, "hashes": {}, "build_isolation": "fresh_target_per_revision"}
    if shutil.which("lscpu"):
        (out / "lscpu.txt").write_text(capture(["lscpu"]) + "\n")
    try:
        for label, commit in commits.items():
            path = out / f"{label}-source"
            subprocess.run(["git", "worktree", "add", "--detach", str(path), commit],
                           cwd=ROOT, check=True)
            paths[label] = path
            meta["versions"][label] = [capture(["rustc", "-Vv"], cwd=path),
                                       capture(["cargo", "-V"], cwd=path)]
            meta["hashes"][label] = {name: sha256(path / name)
                                      for name in ("Cargo.toml", "Cargo.lock")}
        if meta["versions"]["baseline"] != meta["versions"]["candidate"]:
            raise ValueError("Toolchain mismatch")
        # Preserve raw hashes and reject all lockfile changes. The only
        # manifest/benchmark exceptions are explicitly reviewed above.
        (out / "environment.json").write_text(json.dumps(meta, indent=2) + "\n")
        if meta["hashes"]["baseline"]["Cargo.lock"] != meta["hashes"]["candidate"]["Cargo.lock"]:
            raise ValueError("Lockfile mismatch; not an isolated A/B")
        meta["allocator"] = {label: test_allocator_evidence(path, env) for label, path in paths.items()}
        if meta["allocator"]["baseline"] != meta["allocator"]["candidate"]:
            raise ValueError("Allocator mismatch; not an isolated A/B")
        meta["comparison_contract"] = {
            "manifest": manifest_contract(
                (paths["baseline"] / "Cargo.toml").read_text(),
                (paths["candidate"] / "Cargo.toml").read_text()),
            "benchmark": benchmark_contract(
                benchmark_body(paths["baseline"]), benchmark_body(paths["candidate"])),
            "features": ordinary_ctp_features(paths["candidate"]),
        }
        if ordinary_ctp_features(paths["baseline"]) != ordinary_ctp_features(paths["candidate"]):
            raise ValueError("Default feature contract mismatch; not an isolated A/B")
        (out / "environment.json").write_text(json.dumps(meta, indent=2) + "\n")
        for label, path in paths.items():
            target = scratch_root / label
            binaries[label] = build_test(path, env, out, label, target)
            meta["hashes"][label]["binary"] = sha256(binaries[label])
            shutil.rmtree(target)
        (out / "environment.json").write_text(json.dumps(meta, indent=2) + "\n")
        require_distinct_binaries(meta["hashes"])

        def measure(label, test, name):
            command = ([ "taskset", "-c", str(args.cpu)] if args.cpu is not None else [])
            command += [str(binaries[label]), test, "--exact", "--ignored",
                        "--nocapture", "--test-threads=1"]
            log = out / f"{name}-{label}.log"
            run_logged(command, paths[label], env, log)
            text = log.read_text()
            if "1 passed; 0 failed" not in text:
                raise ValueError(f"Expected exactly one successful test: {log}")
            return text

        # Warm both executables once; discard warmup from the statistics.
        for label in paths:
            parse_bench(measure(label, BENCH, "warmup"))
        pairs = []
        for i in range(args.pairs):
            order = ("baseline", "candidate") if i % 2 == 0 else ("candidate", "baseline")
            pair = {}
            for label in order:
                pair[label] = parse_bench(measure(label, BENCH, f"pair-{i:02d}"))
            pairs.append(pair)
            print(f"Pair {i + 1}/{args.pairs} complete", flush=True)
        soak, soak_pairs = {}, []
        for i in range(args.soak_pairs):
            order = ("baseline", "candidate") if i % 2 == 0 else ("candidate", "baseline")
            pair = {}
            for label in order:
                log = measure(label, SOAK, "soak" if i == 0 else f"soak-{i:02d}")
                pair[label] = parse_soak(log)
                if i == 0:
                    # Keep the original report field and first-pair log names.
                    soak[label] = [line for line in log.splitlines() if "DATA_SOAK " in line]
            soak_pairs.append(pair)
            print(f"Soak pair {i + 1}/{args.soak_pairs} complete", flush=True)
        report = {"pairs": pairs, "summary": paired_summary(pairs), "soak": soak,
                  "soak_pairs": soak_pairs, "soak_summary": paired_soak_summary(soak_pairs),
                  "verdict": "MEASURED_REVIEW_REQUIRED"}
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        for profile, metrics in report["summary"].items():
            print(profile)
            for name in ("frames_per_sec", "p50_ns", "p95_ns", "p99_ns"):
                row = metrics[name]
                print(f"  {name}: {row['baseline_median']:.1f} -> {row['candidate_median']:.1f}"
                      f"  paired regression={row['paired_regression_pct_median']:+.2f}%"
                      f"  range={row['paired_regression_pct_range']}")
        for name, row in report["soak_summary"].items():
            print(f"soak {name}: {row['baseline_median']:.1f} -> {row['candidate_median']:.1f}"
                  f"  paired regression={row['paired_regression_pct_median']:+.2f}%"
                  f"  range={row['paired_regression_pct_range']}")
        print("MEASURED_REVIEW_REQUIRED: positive regression means worse; no automatic pass")
        for binary in binaries.values():
            binary.unlink()
    finally:
        scratch.cleanup()
        for path in paths.values():
            subprocess.run(["git", "worktree", "remove", str(path)], cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
