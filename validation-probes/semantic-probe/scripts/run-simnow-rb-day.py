"""Capture a SimNow rb2701 business day and compare the wall-clock bars with replay."""
import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import runpy
import subprocess
import time

AUDITOR = Path(__file__).with_name("check-shfe-rb-day.py")
audit = runpy.run_path(str(AUDITOR))
SHANGHAI = audit["SHANGHAI"]
SECOND = audit["SECOND"]


def timestamp(day, at):
    return datetime.strptime(day + at, "%Y%m%d%H:%M").replace(tzinfo=SHANGHAI).timestamp()


def wait_until(target):
    while time.time() < target:
        time.sleep(max(0, min(30, target - time.time())))


def capture_attempt(probe, sdk, front, finish, log, journal, trading_day, on_fresh):
    env = dict(os.environ, CTP_SIMNOW_INSTRUMENT="rb2701",
               CTP_CAPTURE_QUOTE_SECONDS=str(max(1, int(finish - time.time()))))
    with log.open("wb") as stdout:
        process = subprocess.Popen([probe, sdk, front, "--market-data-only"], stdout=stdout,
                                   stderr=subprocess.STDOUT, env=env)
        native = None
        copied = 0
        subscribed = False
        fresh = False
        since = time.time()
        while True:
            if native is None or not subscribed:
                for line in log.read_text(errors="replace").splitlines():
                    if line.startswith("Evidence directory: "):
                        native = Path(line.removeprefix("Evidence directory: ")) / "events.jsonl"
                    if line == "MD subscription confirmed" and not subscribed:
                        subscribed = True
            if subscribed and native and native.is_file():
                with native.open("rb") as source:
                    source.seek(copied)
                    for line in source:
                        if not line.endswith(b"\n"):
                            break
                        copied += len(line)
                        event = json.loads(line)
                        quote = event["data"]
                        if event["kind"] != "quote_snapshot" or quote["TradingDay"] != trading_day:
                            continue
                        event_ns = audit["snapshot_time"](quote)
                        if abs(int(event["received_ns"]) - event_ns) > 30 * SECOND:
                            continue
                        if not fresh:
                            fresh = True
                            on_fresh()
                        journal.write(line)
                    journal.flush()
            status = process.poll()
            if status is not None:
                return status, subscribed, fresh
            if time.time() >= (finish + 5 if fresh else since + 100):
                process.terminate()
                try:
                    return process.wait(timeout=5), subscribed, fresh
                except subprocess.TimeoutExpired:
                    process.kill()
                    return process.wait(), subscribed, fresh
            time.sleep(0.2)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trading_day")
    parser.add_argument("night_date")
    parser.add_argument("output", type=Path)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("fronts", type=Path, nargs="+")
    parser.add_argument("--probe", type=Path, default=Path("target/simnow-probe/debug/nautilus-ctp-simnow-probe"))
    parser.add_argument("--engine", type=Path, default=Path("target/debug/session-bars"))
    args = parser.parse_args()

    sessions = audit["rb_sessions"](args.trading_day, args.night_date)
    windows = [(timestamp(args.night_date, "20:45"), timestamp(args.night_date, "23:03")),
               (timestamp(args.trading_day, "08:45"), timestamp(args.trading_day, "11:32")),
               (timestamp(args.trading_day, "13:20"), timestamp(args.trading_day, "15:02"))]
    finish = windows[-1][1]
    args.output.mkdir(mode=0o700)
    spec = args.output / "wall-case.json"
    spec.write_text(json.dumps({
        "id": "simnow_rb2701_wall_clock", "aggregation": "DAY", "step": 1,
        "bar_policy": "TRADING_DAY", "trade_ohlc_only": True, "initial_cumulative_volume": 0,
        "sessions": sessions,
        "snapshots": [], "expected": [None], "expected_contexts": [audit["expected_context"](sessions)],
        "finish_ns": sessions[-1]["end_ns"],
    }) + "\n")
    log_file = args.output / "live.log"
    journal_path = args.output / "events.jsonl"
    live_output = args.output / "live.json"
    selected_front = None
    attempt = 0
    print("Scheduled MD-only windows", [(datetime.fromtimestamp(a, SHANGHAI).isoformat(),
                                        datetime.fromtimestamp(b, SHANGHAI).isoformat()) for a, b in windows], flush=True)
    with journal_path.open("xb") as journal, log_file.open("xb") as live_log:
        wait_until(windows[0][0])
        started_ns = time.time_ns()
        print("Capture process launch", datetime.fromtimestamp(started_ns / SECOND, SHANGHAI).isoformat(), flush=True)
        if started_ns < sessions[0]["start_ns"]:
            live = subprocess.Popen([args.engine, "--watch-live", spec, journal_path, live_output],
                                    stdout=live_log, stderr=subprocess.STDOUT)
        else:
            live = None
            print("Auction already passed; retaining supplemental capture only", flush=True)
        for start, end in windows:
            wait_until(start)
            while time.time() < end:
                front_index = selected_front if selected_front is not None else attempt % len(args.fronts)
                attempt += 1

                def acknowledge():
                    nonlocal selected_front
                    selected_front = front_index
                    print("Current trading-day quote on configured front", front_index + 1, flush=True)

                log = args.output / f"md-{attempt:02d}.log"
                status, subscribed, fresh = capture_attempt(args.probe, args.sdk, args.fronts[front_index],
                                                            finish, log, journal, args.trading_day, acknowledge)
                print("MD attempt", attempt, "front", front_index + 1, "exit", status,
                      "subscribed", subscribed, "fresh", fresh, flush=True)
                if time.time() < end:
                    time.sleep(20)
        live_result = live.wait(timeout=20) if live is not None else 1
    print("Wall-clock LiveNode exit", live_result, flush=True)
    live_args = ["--live-output", live_output] if live_output.exists() else []
    audit_result = subprocess.run(["python3", AUDITOR, args.trading_day, args.output / "audit", journal_path,
                                   "--night-date", args.night_date, "--engine", args.engine, *live_args])
    raise SystemExit(audit_result.returncode or live_result)


if __name__ == "__main__":
    main()
