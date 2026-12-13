#!/usr/bin/env python3
"""M5 Release baseline, local hot paths only; no connection or native orders."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]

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

def records(output):
    rows=[]
    for line in output.splitlines():
        if "M5_BENCH " in line:
            rows.append(json.loads(line.split("M5_BENCH ",1)[1]))
    keys={(r["path"],r["scale"]) for r in rows}
    if len(rows)!=28 or len(keys)!=28:
        raise ValueError(f"Expected 28 distinct local measurements, got {len(rows)} / {len(keys)}")
    for r in rows:
        if not (r["samples"]>0 and 0<=r["min_ns"]<=r["p50_ns"]<=r["p95_ns"]<=r["p99_ns"]<=r["max_ns"]):
            raise ValueError("Invalid samples")
    return rows

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--family",choices=("ctp","openctp","both"),default="both")
    p.add_argument("--repeats",type=int,default=5)
    p.add_argument("--cpu",type=int)
    p.add_argument("--skip-data",action="store_true")
    p.add_argument("--output-parent",type=Path)
    a=p.parse_args()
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
                run([*cargo,"data::tests::benchmark_data_projection_profiles","--","--ignored","--nocapture","--test-threads=1"],
                    env,out/f"{f}-data-{i+1}.log",a.cpu)
    if capture(["git","rev-parse","HEAD"])!=head or capture(["git","status","--porcelain","--untracked-files=no"]):
        raise RuntimeError("Source changed during measurement")
    summary=[]
    for f,path,scale in sorted({(r["family"],r["path"],r["scale"]) for r in results}):
        group=[r for r in results if (r["family"],r["path"],r["scale"])==(f,path,scale)]
        summary.append({"family":f,"path":path,"scale":scale,"repeats":len(group),
                        **{k:statistics.median(r[k] for r in group) for k in ("p50_ns","p95_ns","p99_ns","max_ns","sampled_ops_per_sec")},
                        "p99_range_ns":[min(r["p99_ns"] for r in group),max(r["p99_ns"] for r in group)]})
    report={"status":"MEASURED_REVIEW_REQUIRED","head":head,"summary":summary,
            "data":"DEFERRED_BY_OPTION" if a.skip_data else "RAW_RELEASE_LOGS",
            "end_to_end":"UNMEASURED","production_admission":"NONE"}
    (out/"report.json").write_text(json.dumps(report,indent=2)+"\n")
    (out/"SHA256SUMS").write_text("".join(f"{hashlib.sha256(x.read_bytes()).hexdigest()}  {x.name}\n" for x in sorted(out.iterdir()) if x.is_file() and x.name!="SHA256SUMS"))
    print(json.dumps(report,indent=2))
    print("Evidence directory:",out,flush=True)

if __name__=="__main__":
    main()
