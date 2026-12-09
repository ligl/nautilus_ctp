#!/usr/bin/env python3
"""Offline minimal identity sufficiency check using a preserved 027/028 checkpoint."""
import argparse
import copy
import json
import shutil
import subprocess
from pathlib import Path
import os

def read(path):
    return json.loads(path.read_text())

def write(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")

def run(args):
    os.umask(0o077)
    source = args.source.resolve()
    root = args.output.resolve()
    # Source is only used by the preparation stage and independent oracle.
    expected = read(source / "core-recovery.json")
    if expected.get("order_status") != "ACCEPTED" or expected.get("new_orders_sent") != 0:
        raise ValueError("source must be a successful 027/028 working-close checkpoint")
    root.mkdir(mode=0o700)
    binary = str(args.binary.resolve())
    template = root / "minimal-input"
    subprocess.run([binary, "--tts-native-minimal-identity-prepare", str(source), str(template)], check=True)
    files = {"identity.json", "core-cache.json", "fresh-query.json", "preflight-account.json"}
    if {p.name for p in template.iterdir()} != files:
        raise ValueError("unexpected files in minimal fixture")
    original = read(template / "identity.json")
    client = original["client_order_id"]
    fields = ("TradingDay", "FrontID", "SessionID", "OrderRef")
    def target(snapshot):
        matches = [r for r in snapshot["orders"] if all(r[k] == original[k] for k in fields)]
        if len(matches) != 1:
            raise ValueError("source native key missing or duplicated")
        return matches[0]
    def change_identity(directory, field, value):
        path = directory / "identity.json"
        identity = read(path)
        identity[field] = value
        write(path, identity)
    def drop_core(directory, space):
        path = directory / "core-cache.json"
        core = read(path)
        del core[space][client]
        write(path, core)
    def alter_query(directory, kind):
        path = directory / "fresh-query.json"
        query = read(path)
        row = target(query)
        if kind == "wrong-ref":
            # Same order properties, different native key.
            row["OrderRef"] = str(int(row["OrderRef"]) + 100000)
        elif kind == "duplicate-local":
            query["orders"].append(copy.deepcopy(row))
        elif kind == "duplicate-system":
            other = copy.deepcopy(row)
            other["OrderRef"] = str(int(row["OrderRef"]) + 100000)
            query["orders"].append(other)
        elif kind == "missing-system":
            row["OrderSysID"] = ""
        elif kind == "wrong-price":
            row["LimitPrice"] = str(int(float(row["LimitPrice"])) + 1)
        elif kind == "missing-query":
            del query["orders"]
        write(path, query)
    cases = [
        ("minimal", lambda d: None, None),
        ("wrong-account", lambda d: change_identity(d, "account_id", "OTHER-ACCOUNT"), "Core account or client route mismatch"),
        ("wrong-session", lambda d: change_identity(d, "SessionID", -1 if original["SessionID"] != -1 else -2), "native identity not found"),
        ("wrong-day", lambda d: change_identity(d, "TradingDay", "20000101"), "native identity not found"),
        ("missing-core-order", lambda d: drop_core(d, "orders"), "Core order missing"),
        ("missing-client-index", lambda d: drop_core(d, "index_client"), "Core account or client route mismatch"),
        ("missing-position-index", lambda d: drop_core(d, "index_position"), "Core position index missing or inconsistent"),
        ("same-economics-wrong-reference", lambda d: alter_query(d, "wrong-ref"), "native identity not found"),
        ("duplicate-local-key", lambda d: alter_query(d, "duplicate-local"), "native identity duplicated"),
        ("duplicate-system-key", lambda d: alter_query(d, "duplicate-system"), "native system identity duplicated"),
        ("missing-system-id", lambda d: alter_query(d, "missing-system"), "native identity has no system ID"),
        ("wrong-price", lambda d: alter_query(d, "wrong-price"), "native order disagrees with Core attributes"),
        ("missing-order-query", lambda d: alter_query(d, "missing-query"), "Missing native order query"),
    ]
    results = []
    for name, mutate, error in cases:
        directory = root / name
        shutil.copytree(template, directory)
        mutate(directory)
        with (directory / "restore.log").open("w") as log:
            result = subprocess.run(
                [binary, "--tts-native-minimal-identity-restore", str(args.market.resolve()), str(directory)],
                stdout=log, stderr=subprocess.STDOUT, timeout=90)
        if error is None:
            if result.returncode:
                raise ValueError(f"{name}: recovery failed; see {directory / 'restore.log'}")
            actual = read(directory / "core-recovery.json")
            for k in ("client_order_id", "strategy_id", "venue_order_id", "order_status",
                      "restored_open_trade", "position_lots", "frozen_lots", "new_orders_sent"):
                if actual.get(k) != expected.get(k):
                    raise ValueError(f"positive recovery disagrees with original: {k}")
        else:
            if (result.returncode == 0 or error not in (directory / "restore.log").read_text()
                    or (directory / "restored-core.json").exists() or (directory / "core-recovery.json").exists()):
                raise ValueError(f"{name}: expected specific pre-Core rejection {error!r}; see {directory / 'restore.log'}")
        print(f"{name}: PASS", flush=True)
        results.append({"case": name, "status": "PASS", "expected_rejection": error})
    write(root / "result.json", {"status": "PASS", "mode": "OFFLINE_FIXTURE", "source": str(source),
                                "cases": results, "native_sdk_started": False, "orders_submitted": 0})
    print(f"Evidence directory: {root}")

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--source", type=Path, required=True)
    p.add_argument("--market", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    try:
        run(p.parse_args())
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        p.exit(1, f"FAIL/NOT VERIFIED: {error}\n")
