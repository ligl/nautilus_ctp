#!/usr/bin/env python3
"""Compare two completed same-machine M5 Release evidence directories."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import statistics

EXEC_METRICS = ("p50_ns", "p95_ns", "p99_ns", "max_ns", "sampled_ops_per_sec")
ENV_KEYS = ("profile", "families", "repeats", "cpu_pin", "affinity", "platform",
            "cpu", "rustc", "cargo", "lock_sha256", "rustflags", "encoded_rustflags", "scope")


# lscpu reports instantaneous frequency/scaling observations in addition
# to CPU identity. Preserve the observations in the comparison report;
# do not treat different instantaneous readings as different hardware.
DYNAMIC_CPU_FIELDS = frozenset({"CPU MHz", "CPU(s) scaling MHz"})


def cpu_contract(baseline, candidate):
    def partition(value):
        if not isinstance(value, str) or not value.strip():
            raise ValueError("Missing CPU evidence")
        stable, dynamic = [], {}
        for line in value.splitlines():
            key, sep, reading = line.partition(":")
            if sep and key.strip() in DYNAMIC_CPU_FIELDS:
                key = key.strip()
                if key in dynamic:
                    raise ValueError(f"Duplicate CPU observation: {key}")
                dynamic[key] = reading.strip()
            else:
                stable.append(line)
        return stable, dynamic
    old, old_dynamic = partition(baseline)
    new, new_dynamic = partition(candidate)
    if old != new or old_dynamic.keys() != new_dynamic.keys():
        import difflib
        detail = "\n".join(difflib.unified_diff(
            baseline.splitlines(), candidate.splitlines(),
            fromfile="baseline cpu", tofile="candidate cpu", lineterm=""))
        raise ValueError("CPU identity/evidence differs:\n" + detail)
    return {"baseline": old_dynamic, "candidate": new_dynamic,
            "instantaneous_readings_equal": old_dynamic == new_dynamic}


def allocator_contract(baseline, candidate):
    if baseline.get("allocator") != candidate.get("allocator"):
        raise ValueError("Non-comparable measurement allocator")
    # Preserve pre-migration evidence without pretending it recorded an allocator.
    return baseline.get("allocator", {"name": "legacy-unrecorded"})


def read_json(path):
    return json.loads(path.read_text())


def verify_manifest(directory):
    entries = {}
    for line in (directory / "SHA256SUMS").read_text().splitlines():
        digest, name = line.split("  ", 1)
        if Path(name).name != name or name in entries or not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError("Invalid evidence manifest entry")
        entries[name] = digest
    actual = {p.name for p in directory.iterdir() if p.is_file() and p.name != "SHA256SUMS"}
    if actual != entries.keys():
        raise ValueError("Evidence manifest file set mismatch")
    for name, digest in entries.items():
        if hashlib.sha256((directory / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"Evidence hash mismatch: {name}")


def load(directory, m5):
    verify_manifest(directory)
    env = read_json(directory / "environment.json")
    report = read_json(directory / "report.json")
    if (env["profile"] != "release" or report["status"] != "MEASURED_REVIEW_REQUIRED"
            or report["head"] != env["head"] or report["production_admission"] != "NONE"):
        raise ValueError("Incomplete/non-M5 evidence")
    if report.get("allocator") != env.get("allocator"):
        raise ValueError("Allocator evidence differs between report and environment")
    if not re.fullmatch("[0-9a-f]{40}", env["head"]) or env["repeats"] < 3:
        raise ValueError("Invalid HEAD/repetitions")
    samples = {}
    families = tuple(env["families"])
    if not families or set(families) - {"ctp", "openctp"}:
        raise ValueError("Invalid SDK family")
    for family in families:
        for repeat in range(1, env["repeats"] + 1):
            for row in m5.records((directory / f"{family}-execution-{repeat}.log").read_text()):
                key = (family, row["path"], row["scale"])
                samples.setdefault(key, []).append({k: row[k] for k in EXEC_METRICS})
    has_data = report["data"] == "RAW_RELEASE_LOGS"
    if has_data:
        for repeat in range(1, env["repeats"] + 1):
            rows = m5.data_rows((directory / f"{families[0]}-data-{repeat}.log").read_text())
            for (profile, round_), row in rows.items():
                if round_ != 0:
                    samples.setdefault((families[0], "data_" + profile, 1), []).append(row)
    elif report["data"] != "DEFERRED_BY_OPTION":
        raise ValueError("Unrecognized data evidence scope")
    return env, has_data, samples


def compare(baseline, candidate):
    old_env, old_data, old = baseline
    new_env, new_data, new = candidate
    mismatch = [k for k in ENV_KEYS if k not in old_env or k not in new_env
                or (k != "cpu" and old_env[k] != new_env[k])]
    if mismatch or old_data != new_data or old.keys() != new.keys():
        raise ValueError(f"Non-comparable measurement environment/workload: {mismatch}")
    allocator = allocator_contract(old_env, new_env)
    cpu_observations = cpu_contract(old_env["cpu"], new_env["cpu"])
    if old_env["head"] == new_env["head"]:
        raise ValueError("Expected different baseline and candidate commits")
    result = []
    for family, path, scale in sorted(old):
        key = (family, path, scale)
        a, b = old[key], new[key]
        metrics = tuple(a[0])
        expected_count = old_env["repeats"] * (3 if path.startswith("data_") else 1)
        if len(a) != expected_count or len(b) != expected_count:
            raise ValueError("Missing repetitions")
        values = {}
        for metric in metrics:
            x = statistics.median(r[metric] for r in a)
            y = statistics.median(r[metric] for r in b)
            values[metric] = dict(baseline=x, candidate=y,
                change_pct=None if x == 0 else (y / x - 1) * 100)
        result.append(dict(family=family, path=path, scale=scale, metrics=values))
    return dict(status="COMPARABLE_REVIEW_REQUIRED", baseline=old_env["head"],
                candidate=new_env["head"], allocator=allocator, cpu_observations=cpu_observations, comparisons=result,
                limitation="No automatic regression threshold; local measurements only, not live RTT/Core application")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("baseline", type=Path)
    p.add_argument("candidate", type=Path)
    a = p.parse_args()
    spec = importlib.util.spec_from_file_location("m5", Path(__file__).with_name("run-m5-baseline.py"))
    m5 = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m5)
    print(json.dumps(compare(load(a.baseline, m5), load(a.candidate, m5)), indent=2))


if __name__ == "__main__":
    main()
