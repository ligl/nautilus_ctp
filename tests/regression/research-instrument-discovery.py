"""Read-only native discovery research; use local environment config, no orders or MD login."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("front_faults", root / "tests/regression/ctp-front-faults.py")
front_faults = importlib.util.module_from_spec(spec)
spec.loader.exec_module(front_faults)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--environment", choices=front_faults.SIMNOW_ENVIRONMENTS,
                        required=True, help="Explicit SimNow profile for this online probe")
    parser.add_argument("--exchange", choices=["SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX"])
    parser.add_argument("--provider", action="store_true", help="Exercise production load_all instead of raw research")
    args = parser.parse_args()
    if args.provider and args.exchange:
        parser.error("Provider load_all is unfiltered")
    os.chdir(root)
    env, front = front_faults.config(args.environment)
    env["CTP_TRADER_FRONT"] = front["trader_front"]
    env.pop("CTP_DISCOVERY_EXCHANGE", None)
    if args.exchange:
        env["CTP_DISCOVERY_EXCHANGE"] = args.exchange
    # Only test-only instrument discovery opens a native session.
    cmd = ["cargo", "test", "--locked", "--no-default-features", "--features", "ctp", "--lib"]
    test = "instrument_provider_discovery_native_probe" if args.provider else "instrument_discovery_native_probe"
    cmd += [f"ctp_api::trader::tests::{test}",
            "--", "--ignored", "--exact", "--nocapture"]
    summaries = []
    with args.log.open("x") as log:
        with subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as proc:
            for line in proc.stdout:
                log.write(line)
                log.flush()
                print(line, end="", flush=True)
                if line.startswith("INSTRUMENT_DISCOVERY "):
                    summaries.append(json.loads(line.split(" ", 1)[1]))
            code = proc.wait()
    if code != 0 or len(summaries) != 1:
        raise SystemExit(f"Discovery incomplete: exit={code}, summaries={len(summaries)}")
    result = summaries[0]
    result["environment"] = args.environment
    result["head"] = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    with args.log.with_suffix(args.log.suffix + ".json").open("x") as out:
        json.dump(result, out, indent=2)


if __name__ == "__main__":
    main()
