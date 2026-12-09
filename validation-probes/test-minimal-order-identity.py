#!/usr/bin/env python3
"""Offline minimal identity sufficiency check using a preserved 027/028/029 checkpoint."""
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
    if expected.get("order_status") != args.expect_status or expected.get("new_orders_sent") != 0:
        raise ValueError(f"source must be a successful {args.expect_status} checkpoint with zero new orders")
    filled = args.expect_status == "FILLED"
    if filled and (not isinstance(expected.get("closing"), dict)
                   or expected["closing"].get("order_fill_event_count") != 1
                   or expected["closing"].get("position_trade_count") != 2
                   or expected["closing"].get("commission") is not None):
        raise ValueError("source must contain exactly one verified closing fill with unknown fees")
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
    if filled:
        def alter_close(directory, kind):
            path = directory / "fresh-query.json"
            query = read(path)
            order = target(query)
            matches = [t for t in query["trades"]
                       if t["ExchangeID"] == order["ExchangeID"] and t["OrderSysID"] == order["OrderSysID"]]
            if len(matches) != 1:
                raise ValueError("source must have exactly one actual closing trade")
            trade = matches[0]
            if kind == "missing":
                query["trades"].remove(trade)
            elif kind == "duplicate":
                query["trades"].append(copy.deepcopy(trade))
            elif kind == "offset":
                trade["OffsetFlag"] = "0"
            elif kind == "volume":
                trade["Volume"] = 2
            elif kind == "freeze":
                if query["position"]:
                    query["position"][0]["ShortFrozen"] = 1
                    query["position"][0]["InstrumentID"] = order["InstrumentID"]
                else:
                    query["position"].append({"InstrumentID": order["InstrumentID"],
                        "Position": 0, "TodayPosition": 0, "YdPosition": 0,
                        "ShortFrozen": 1, "LongFrozen": 0})
            write(path, query)
        cases.extend([
            ("missing-closing-trade", lambda d: alter_close(d, "missing"), "Missing or ambiguous CTP closing trade"),
            ("duplicate-closing-trade", lambda d: alter_close(d, "duplicate"), "Missing or ambiguous CTP closing trade"),
            ("wrong-trade-offset", lambda d: alter_close(d, "offset"), "Actual closing trade does not match"),
            ("wrong-trade-volume", lambda d: alter_close(d, "volume"), "Actual closing trade does not match"),
            ("nonzero-broker-freeze", lambda d: alter_close(d, "freeze"), "Wrong native inventory after takeover"),
        ])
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
                      "restored_open_trade", "position_lots", "frozen_lots", "new_orders_sent",
                      "available_today", "closing"):
                if actual.get(k) != expected.get(k):
                    raise ValueError(f"positive recovery disagrees with original: {k}")
            if actual.get("closing_events_dispatched") != int(filled):
                raise ValueError("unexpected closing event dispatch count")
        else:
            if (result.returncode == 0 or error not in (directory / "restore.log").read_text()
                    or (directory / "restored-core.json").exists() or (directory / "core-recovery.json").exists()):
                raise ValueError(f"{name}: expected specific pre-Core rejection {error!r}; see {directory / 'restore.log'}")
        print(f"{name}: PASS", flush=True)
        results.append({"case": name, "status": "PASS", "expected_rejection": error})
    write(root / "result.json", {"status": "PASS", "mode": "OFFLINE_FIXTURE", "source": str(source),
                                "expected_order_status": args.expect_status,
                                "cases": results, "native_sdk_started": False, "orders_submitted": 0})
    print(f"Evidence directory: {root}")

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument("--source", type=Path, required=True)
    p.add_argument("--market", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--expect-status", choices=("ACCEPTED", "FILLED"), default="ACCEPTED")
    try:
        run(p.parse_args())
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        p.exit(1, f"FAIL/NOT VERIFIED: {error}\n")
