#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = ["tqsdk==3.8.7"]
# ///
"""Observe the Tick serial exposed by TqBacktest for one contract."""

import argparse
import csv
from datetime import datetime, timedelta, timezone
from getpass import getpass
import hashlib
from importlib.metadata import version
import json
import os
from pathlib import Path
import re
import stat
import sys
import time
import tomllib
from zoneinfo import ZoneInfo


SHANGHAI = ZoneInfo("Asia/Shanghai")
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
SECOND = 1_000_000_000
LOCAL_CONFIG = Path(__file__).resolve().parents[2] / "config/tqsdk.local.toml"


def to_ns(stamp):
    elapsed = stamp - EPOCH
    return (elapsed.days * 86400 + elapsed.seconds) * SECOND + elapsed.microseconds * 1000


def boundary(value):
    stamp = datetime.fromisoformat(value)
    return stamp if stamp.tzinfo else stamp.replace(tzinfo=SHANGHAI)


def contract(value):
    if not re.fullmatch(r"(SHFE|INE|DCE|CZCE|CFFEX|GFEX)\.[A-Za-z]+\d{3,4}", value):
        raise argparse.ArgumentTypeError("expected an actual futures symbol, e.g. SHFE.rb2701")
    return value


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def new_rows(frame, last_id):
    """Take all unseen IDs without coercing whole rows to one pandas dtype."""
    ids = frame["id"].to_numpy()
    start = len(ids)
    while start and ids[start - 1] >= 0 and (last_id is None or ids[start - 1] > last_id):
        start -= 1
    return frame.iloc[start:].itertuples(index=False, name=None)


def collect(api, frame, writer, start_ns, end_ns, finished, timeout, result):
    last_id = None
    time_index = frame.columns.get_loc("datetime")
    id_index = frame.columns.get_loc("id")
    while True:
        for row in new_rows(frame, last_id):
            tick_id = int(row[id_index])
            tick_ns = int(row[time_index])
            if tick_ns == 0:  # SDK default for an unpopulated slot, including positive IDs.
                continue
            if tick_ns < 0:
                raise ValueError("negative Tick timestamp")
            if last_id is not None and tick_id != last_id + 1:
                result["id_gap_events"] += 1
            last_id = tick_id
            if start_ns <= tick_ns < end_ns:
                writer.writerow(row)
                result["rows"] += 1
        try:
            if not api.wait_update(deadline=time.time() + timeout):
                return "UPDATE_TIMEOUT"
        except finished:
            return "BACKTEST_FINISHED"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("symbol", type=contract)
    parser.add_argument("--start", type=boundary, required=True)
    parser.add_argument("--end", type=boundary, required=True)
    parser.add_argument("--out", type=Path, required=True, help="new local evidence directory")
    parser.add_argument("--prompt", action="store_true", help="enter credentials in a terminal")
    args = parser.parse_args()
    if args.start >= args.end:
        parser.error("--start must precede --end")
    user = os.environ.get("TQ_PROBE_USER")
    password = os.environ.get("TQ_PROBE_PASSWORD")
    if args.prompt:
        if not sys.stdin.isatty():
            parser.error("--prompt requires a terminal")
        user = input("天勤/快期账号: ").strip()
        password = getpass("密码: ")
    elif not user and not password and LOCAL_CONFIG.is_file():
        try:
            with LOCAL_CONFIG.open("rb") as stream:
                if stat.S_IMODE(os.fstat(stream.fileno()).st_mode) & 0o077:
                    parser.error("config/tqsdk.local.toml must be private (chmod 600)")
                settings = tomllib.load(stream)
            user, password = settings["username"], settings["password"]
        except (OSError, ValueError, KeyError):
            parser.error("invalid local TqSdk config; expected username and password")
    if not isinstance(user, str) or not user or not isinstance(password, str) or not password:
        parser.error("configure config/tqsdk.local.toml, set TQ_PROBE_USER and TQ_PROBE_PASSWORD, or use --prompt")

    from tqsdk import BacktestFinished, TqApi, TqAuth, TqBacktest, TqSim

    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=False)
    ticks = args.out / "ticks.csv"
    result = {
        "source": "TqBacktest/get_tick_serial",
        "sdk_version": version("tqsdk"),
        "symbol": args.symbol,
        "start": args.start.isoformat(),
        "end_exclusive": args.end.isoformat(),
        "rows": 0,
        "id_gap_events": 0,
        "status": "SDK_ERROR",
    }
    try:
        backtest = TqBacktest(start_dt=args.start, end_dt=args.end + timedelta(seconds=1))
        with TqApi(account=TqSim(), auth=TqAuth(user, password), backtest=backtest,
                   disable_print=True) as api:
            frame = api.get_tick_serial(args.symbol, data_length=200)
            result["datetime_dtype"] = str(frame["datetime"].dtype)
            with ticks.open("x", newline="", encoding="utf-8") as stream:
                writer = csv.writer(stream)
                writer.writerow(frame.columns)
                result["termination"] = collect(
                    api, frame, writer, to_ns(args.start), to_ns(args.end),
                    BacktestFinished, 30, result,
                )
        result["status"] = result["termination"]
        if result["status"] == "BACKTEST_FINISHED":
            if result["id_gap_events"]:
                result["status"] = "SERIAL_ID_GAP"
            elif not result["rows"]:
                result["status"] = "NO_ROWS"
    except Exception as error:
        result["error_type"] = type(error).__name__
    finally:
        if ticks.exists():
            result["ticks_sha256"] = sha(ticks)
        with (args.out / "manifest.json").open("x", encoding="utf-8") as stream:
            json.dump(result, stream, indent=2)
            stream.write("\n")
    print(json.dumps(result, ensure_ascii=False))
    return 0 if result["status"] == "BACKTEST_FINISHED" else 2


if __name__ == "__main__":
    raise SystemExit(main())
