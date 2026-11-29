#!/usr/bin/env python3
"""Exercise every LocalCTP account-flatten child across adapter SIGKILL."""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

ROOT = Path(__file__).resolve().parents[2]
LOCALCTP_REV = "273988397c4c1cbf6b0b9537175df4df1e96f0b8"
VENDOR = ROOT / "target/test-environments/localctp" / f"LocalCTP-{LOCALCTP_REV}"
LIBRARY = VENDOR / "bin/linux/libthosttraderapi_se.so"
PROBE = ROOT / "target/localctp-probe/debug/nautilus-ctp-localctp-probe"
NODE = ROOT / "target/debug/nautilus-ctp-tts-node"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def rows(path):
    lines = path.read_bytes().splitlines(keepends=True)
    return [json.loads(line) for line in lines if line.endswith(b"\n")]


def wait_for(condition, processes):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if condition():
            return
        assert all(p.poll() is None for p in processes), "Process exited before checkpoint"
        time.sleep(0.025)
    raise TimeoutError("LocalCTP checkpoint was not reached")


def verify_case(base, child, mode):
    case = base / f"{mode}-{child}"
    broker = case / "broker"
    broker.mkdir(parents=True)
    capture = broker / "events.jsonl"
    job = case / "job"
    journal = job / "job.json"
    reference = 99 + child
    working = mode == "working"
    corrupt = mode == "bad-prior-trade"
    marker = "test_close_working_reply_withheld" if working else "test_close_reply_withheld"
    flag = "--account-working-server" if working else "--account-server"
    processes = []

    def start(args, log, cwd=ROOT):
        with (case / log).open("wb") as output:
            proc = subprocess.Popen(
                args, cwd=cwd, stdout=output, stderr=subprocess.STDOUT,
                env={**os.environ, "TZ": "Asia/Shanghai"},
            )
        processes.append(proc)
        return proc

    with tempfile.TemporaryDirectory(prefix="ctp036-") as socket_dir:
        socket = Path(socket_dir) / "venue.sock"
        try:
            venue = start([PROBE, LIBRARY, digest(LIBRARY), VENDOR / "bin/linux/instrument.csv",
                           flag, socket, str(child)], "broker.log", broker)
            wait_for(socket.exists, [venue])
            args = [NODE, "--localctp-flatten-socket", socket, broker, job, "flatten-036"]
            old = start([*args, "start"], "original.log")
            wait_for(lambda: capture.exists() and any(
                r["kind"] == marker and r["request_id"] == reference for r in rows(capture)
            ),
                     [venue, old])
            checkpoint = json.loads(journal.read_bytes())
            (case / "checkpoint.json").write_bytes(journal.read_bytes())
            assert checkpoint["controller_pid"] == old.pid
            assert len(checkpoint["children"]) == child
            prior = checkpoint["children"][:-1]
            assert all(r["state"] == "FILLED" for r in prior)
            assert checkpoint["children"][-1]["state"] == "PENDING_BROKER"
            old.kill()
            assert old.wait(timeout=5) == -signal.SIGKILL
            if corrupt:
                checkpoint["children"][0]["trade"] = "fixture-wrong-trade"
                journal.write_text(json.dumps(checkpoint))
            new = start([*args, "resume"], "resumed.log")
            assert new.wait(timeout=20) == int(corrupt)
            state = json.loads(journal.read_bytes())
            events = rows(capture)
            sends = Counter(r["request_id"] for r in events
                            if r["kind"] == "test_insert" and r["request_id"] >= 100)
            if corrupt:
                assert sends == {ref: 1 for ref in range(100, reference + 1)}
                assert state["status"] == "RECONCILIATION_REQUIRED"
                assert "Earlier child no longer matches" in state["reason"]
                assert not state.get("recovery")
            else:
                assert venue.wait(timeout=5) == 0
                assert sends == {ref: 1 for ref in range(100, 106 if working else 105)}
                assert state["status"] == "COMPLETED" and state["remaining_confirmed"]
                assert state["remaining"] == [] and state["active_orders"] == 0
                for kind in ("position", "order"):
                    queried = [r for r in events if r["kind"] == kind and r.get("data")]
                    final = [r["data"] for r in queried if r["request_id"] == queried[-1]["request_id"]]
                    if kind == "order":
                        assert all(r["OrderStatus"] in ("0", "5") for r in final)
                    else:
                        assert all(r["Position"] == r["LongFrozen"] == r["ShortFrozen"] == 0 for r in final)
                recovery = state["recovery"]
                assert recovery["old_session"] != recovery["new_session"]
                assert (recovery["old_pid"], recovery["new_pid"]) == (old.pid, new.pid)
                assert recovery["original_ref"] == reference and recovery["canceled_remainder"] == working
                assert recovery["filled_lots"] == (0 if working else checkpoint["children"][-1]["command"]["quantity"])
                restart = next(i for i, r in enumerate(events) if r["kind"] == "login"
                               and r["request_id"] == 3 and r["data"]["SessionID"] == recovery["new_session"])
                new_send = next((i for i, r in enumerate(events) if r["kind"] == "test_insert"
                                 and r["request_id"] > reference), len(events))
                assert any(
                    r["kind"] == "order" and (r.get("data") or {}).get("OrderSysID") == recovery["venue_order"]
                    and r["data"]["OrderStatus"] == ("5" if working else "0")
                    for r in events[restart:new_send]
                )
                assert recovery["restored_prior_orders"] == [
                    {"ref": r["command"]["ref"], "venue_order": r["venue_order"],
                     "filled_lots": r["command"]["quantity"], "trade_ids": [r["trade"]]}
                    for r in prior
                ]
                assert state["children"][child - 1]["state"] == ("RECOVERED_CANCELED" if working else "RECOVERED_FILLED")
            return {
                "mode": mode, "interrupted_child": child, "status": state["status"],
                "old_process_signal": "SIGKILL", "native_close_sends": dict(sorted(sends.items())),
                "new_close_sends": sum(sends.values()) - child,
                "recovery": state.get("recovery"), "reason": state.get("reason"),
                "artifacts": {str(f.relative_to(ROOT)): digest(f) for f in
                              (capture, case / "checkpoint.json", journal, case / "resumed.log")},
            }
        except Exception as error:
            raise RuntimeError(f"{case.relative_to(ROOT)} failed. See broker.log and resumed.log") from error
        finally:
            for proc in processes:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()


def main():
    validation = ROOT / "target/validation"
    validation.mkdir(parents=True, exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="account-resume-036.", dir=validation))
    print(base, flush=True)
    cases = [(child, mode) for child in range(1, 6) for mode in ("filled", "working")]
    cases.append((3, "bad-prior-trade"))
    with ThreadPoolExecutor(max_workers=3) as pool:
        work = [pool.submit(verify_case, base, child, mode) for child, mode in cases]
        results = [task.result() for task in work]
    summary = {
        "case": "CTP-ACCOUNT-FLATTEN-036", "status": "PASS_SAME_TRADING_DAY",
        "nautilus_commit": "4fe0e3c3b60f05b31f8682f24609d5914ddd4267",
        "localctp_commit": LOCALCTP_REV, "localctp_library_sha256": digest(LIBRARY),
        "cases": results,
    }
    (base / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(f"{len(results)} cases passed. Results in {base / 'summary.json'}")


if __name__ == "__main__":
    main()
