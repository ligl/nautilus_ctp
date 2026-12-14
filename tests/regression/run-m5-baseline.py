#!/usr/bin/env python3
"""M5 Release baseline, local hot paths only; no connection or native orders."""
import argparse
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]

PROFILES = {
    "raw": [3600, 0, 0, 0, 0],
    "quote-book-trade": [0, 3600, 3600, 3600, 3600],
    "bars-5-periods": [0, 0, 0, 0, 0],
    "all-projections": [3600, 3600, 3600, 3600, 3600],
}
DATA_LINE = re.compile(
    r"DATA_BENCH profile=(\S+) round=(\d+) frames=(\d+) elapsed_ns=(\d+) "
    r"frames_per_sec=(\d+) p50_ns=(\d+) p95_ns=(\d+) p99_ns=(\d+) max_ns=(\d+) "
    r"output_counts=(\[[^\]]*\])$"
)


def capture(args):
    return subprocess.check_output(args,cwd=ROOT,text=True).strip()

def run(cmd,env,log,cpu):
    if cpu is not None:
        cmd=["taskset","-c",str(cpu),*cmd]
    print("Running",log.name,flush=True)
    # Keep the full output for provenance, including compiler failures.
    with log.open("w") as f:
        rc=subprocess.run(cmd,cwd=ROOT,env=env,stdout=f,stderr=subprocess.STDOUT).returncode
    output=log.read_text(errors="replace")
    if rc:
        print(output[-12000:],flush=True)
        raise RuntimeError(f"{log.name}: exit {rc}")
    return output

def expected_measurements():
    # Stable workload contract shared by 2ceb10d and the structure review.
    # Deliberate benchmark changes must update this contract explicitly.
    expected = {("submit_prepare_open", 1): 20_000}
    for name in ("inventory_delta_publish", "inventory_open", "inventory_reserve",
                 "inventory_release", "inventory_close"):
        for scale in (1, 32, 128):
            expected[name, scale] = 20_000
    for name in ("report_order", "report_fill", "report_terminal", "report_duplicate_fill"):
        for scale in (256, 2048, 4096):
            expected[name, scale] = scale
    return expected


def records(output):
    rows = []
    expected = expected_measurements()
    seen = set()
    for line in output.splitlines():
        if "M5_BENCH " not in line:
            continue
        r = json.loads(line.split("M5_BENCH ", 1)[1])
        key = (r["path"], r["scale"])
        if type(r["scale"]) is not int or key not in expected or key in seen:
            raise ValueError(f"Unexpected or duplicate measurement: {key}")
        seen.add(key)
        if type(r["samples"]) is not int or r["samples"] != expected[key]:
            raise ValueError(f"Unexpected sample count for {key}: {r['samples']}")
        latency = ("min_ns", "p50_ns", "p95_ns", "p99_ns", "max_ns")
        if any(type(r.get(k)) is not int for k in latency):
            raise ValueError(f"Missing or invalid latency values for {key}")
        throughput = r.get("sampled_ops_per_sec")
        if type(throughput) not in (int, float) or not math.isfinite(throughput) or throughput <= 0:
            raise ValueError(f"Invalid throughput for {key}")
        if not (0 <= r["min_ns"] <= r["p50_ns"] <= r["p95_ns"] <= r["p99_ns"] <= r["max_ns"]):
            raise ValueError(f"Invalid latency quantiles for {key}")
        rows.append(r)
    if seen != expected.keys():
        raise ValueError(f"Missing measurements: {sorted(expected.keys() - seen)}")
    return rows


def data_rows(output):
    result = {}
    for line in output.splitlines():
        if "DATA_BENCH " not in line:
            continue
        match = DATA_LINE.search(line)
        if not match:
            raise ValueError("Malformed DATA_BENCH row")
        profile, round_, frames, elapsed, throughput, p50, p95, p99, maximum, counts = match.groups()
        round_, frames, elapsed, throughput, p50, p95, p99, maximum = map(
            int, (round_, frames, elapsed, throughput, p50, p95, p99, maximum))
        key = (profile, round_)
        if profile not in PROFILES or round_ not in range(4) or key in result:
            raise ValueError("Unexpected/duplicate data profile")
        if frames != 3600 or json.loads(counts) != PROFILES[profile]:
            raise ValueError("Data workload/output mismatch")
        if not (0 <= p50 <= p95 <= p99 <= maximum and elapsed > 0 and throughput > 0):
            raise ValueError("Invalid data latency/throughput")
        result[key] = dict(p50_ns=p50, p95_ns=p95, p99_ns=p99,
                           max_ns=maximum, frames_per_sec=throughput)
    if result.keys() != {(p, r) for p in PROFILES for r in range(4)}:
        raise ValueError("Incomplete data measurement")
    return result


def self_test():
    rows = [dict(path=path, scale=scale, samples=n, min_ns=1, p50_ns=2,
                 p95_ns=3, p99_ns=4, max_ns=5, sampled_ops_per_sec=123.0)
            for (path, scale), n in expected_measurements().items()]
    def encode(items):
        return "\n".join("M5_BENCH " + json.dumps(r) for r in items)
    if len(rows) != 28 or records(encode(rows)) != rows:
        raise AssertionError("Valid measurement contract failed")
    invalid = [
        rows[:-1],
        rows[:-1] + [rows[0]],
        rows[:-1] + [dict(rows[-1], path="unexpected")],
        rows[:-1] + [dict(rows[-1], samples=1)],
        rows[:-1] + [dict(rows[-1], p99_ns=0)],
        rows[:-1] + [dict(rows[-1], sampled_ops_per_sec=float("nan"))],
        rows[:-1] + [dict(rows[-1], sampled_ops_per_sec=0)],
        rows[:-1] + [dict(rows[-1], p99_ns=True)],
        rows[:-1] + [{k: v for k, v in rows[-1].items() if k != "sampled_ops_per_sec"}],
    ]
    for case in invalid:
        try:
            records(encode(case))
        except ValueError:
            continue
        raise AssertionError("Invalid measurement accepted")
    data = [f"DATA_BENCH profile={profile} round={round_} frames=3600 elapsed_ns=3600000 "
            f"frames_per_sec=1000000 p50_ns=1 p95_ns=2 p99_ns=3 max_ns=4 output_counts={counts}"
            for profile, counts in PROFILES.items() for round_ in range(4)]
    assert len(data_rows("\n".join(data))) == 16
    for invalid_data in ([], data[:-1], data + [data[0]],
                         [data[0].replace("frames=3600", "frames=0"), *data[1:]],
                         [data[0].replace("p99_ns=3", "p99_ns=0"), *data[1:]],
                         [data[0].replace("output_counts=[3600", "output_counts=[0"), *data[1:]]):
        try:
            data_rows("\n".join(invalid_data))
        except ValueError:
            continue
        raise AssertionError("Invalid data measurement accepted")
    print("M5 workload contract: PASS (Execution 1 valid, 9 rejected; Data 1 valid, 6 rejected)")


from allocator_evidence import test_allocator_evidence


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--self-test",action="store_true",help="Validate workload parser without Cargo or SDK")
    p.add_argument("--family",choices=("ctp","openctp","both"),default="both")
    p.add_argument("--repeats",type=int,default=5)
    p.add_argument("--cpu",type=int)
    p.add_argument("--skip-data",action="store_true")
    p.add_argument("--output-parent",type=Path)
    a=p.parse_args()
    if a.self_test:
        self_test()
        return
    if a.repeats<3: p.error("At least three repeated measurements")
    if a.cpu is not None and a.cpu not in os.sched_getaffinity(0): p.error("CPU outside affinity")
    if capture(["git","status","--porcelain","--untracked-files=no"]): p.error("Tracked source must be clean")
    head=capture(["git","rev-parse","HEAD"])
    spec=importlib.util.spec_from_file_location("native_fixture",ROOT/"tests/regression/run-native-command-fixture.py")
    helper=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    families=("ctp","openctp") if a.family=="both" else (a.family,)
    headers={f:str(helper.resolve_headers(f)) for f in families}
    os.umask(0o077)
    parent=a.output_parent.resolve() if a.output_parent else ROOT/"test_data/local/evidence/validation"
    parent.mkdir(parents=True,exist_ok=True)
    out=Path(tempfile.mkdtemp(prefix="m5-baseline.",dir=parent))
    print("Evidence directory:",out,flush=True)
    env={k:v for k,v in os.environ.items() if not k.startswith("CTP_")}
    env.update(CARGO_TARGET_DIR=str(ROOT/"target"),CARGO_TERM_COLOR="never",NAUTILUS_LOG="stdout=Warn")
    meta={"head":head,"profile":"release","families":headers,"repeats":a.repeats,
          "cpu_pin":a.cpu,"affinity":sorted(os.sched_getaffinity(0)),
          "platform":platform.platform(),"cpu":capture(["lscpu"]),
          "rustc":capture(["rustc","-Vv"]),"cargo":capture(["cargo","-V"]),
          "lock_sha256":hashlib.sha256((ROOT/"Cargo.lock").read_bytes()).hexdigest(),
          "scope":"local adapter functions including standard enqueue; not SDK RTT or Core application",
          "rustflags":env.get("RUSTFLAGS"),"encoded_rustflags":env.get("CARGO_ENCODED_RUSTFLAGS")}
    meta["allocator"] = test_allocator_evidence(ROOT, env)
    if meta["allocator"]["name"] != "mimalloc":
        raise ValueError("M5 requires the Nautilus-aligned lib-test allocator")
    (out/"environment.json").write_text(json.dumps(meta,indent=2)+"\n")
    results=[]
    for f in families:
        env["CTP_API_INCLUDE_DIR"]=headers[f]
        cargo=["cargo","test","--locked","--offline","--release","--no-default-features","--features",f,"--lib"]
        for i in range(a.repeats):
            log=out/f"{f}-execution-{i+1}.log"
            rows=records(run([*cargo,"benchmark_m5_","--","--ignored","--nocapture","--test-threads=1"],env,log,a.cpu))
            results.extend(dict(r,family=f,repeat=i+1) for r in rows)
            (out/"samples.json").write_text(json.dumps(results,indent=2)+"\n")
        if not a.skip_data and f==families[0]:
            for i in range(a.repeats):
                data_rows(run([*cargo,"data::tests::benchmark_data_projection_profiles","--","--ignored","--nocapture","--test-threads=1"],
                    env,out/f"{f}-data-{i+1}.log",a.cpu))
    if capture(["git","rev-parse","HEAD"])!=head or capture(["git","status","--porcelain","--untracked-files=no"]):
        raise RuntimeError("Source changed during measurement")
    summary=[]
    for f,path,scale in sorted({(r["family"],r["path"],r["scale"]) for r in results}):
        group=[r for r in results if (r["family"],r["path"],r["scale"])==(f,path,scale)]
        summary.append({"family":f,"path":path,"scale":scale,"repeats":len(group),
                        **{k:statistics.median(r[k] for r in group) for k in ("p50_ns","p95_ns","p99_ns","max_ns","sampled_ops_per_sec")},
                        "p99_range_ns":[min(r["p99_ns"] for r in group),max(r["p99_ns"] for r in group)]})
    report={"status":"MEASURED_REVIEW_REQUIRED","head":head,"summary":summary,
            "allocator":meta["allocator"],
            "data":"DEFERRED_BY_OPTION" if a.skip_data else "RAW_RELEASE_LOGS",
            "end_to_end":"UNMEASURED","production_admission":"NONE"}
    (out/"report.json").write_text(json.dumps(report,indent=2)+"\n")
    (out/"SHA256SUMS").write_text("".join(f"{hashlib.sha256(x.read_bytes()).hexdigest()}  {x.name}\n" for x in sorted(out.iterdir()) if x.is_file() and x.name!="SHA256SUMS"))
    print(json.dumps(report,indent=2))
    print("Evidence directory:",out,flush=True)

if __name__=="__main__":
    main()
