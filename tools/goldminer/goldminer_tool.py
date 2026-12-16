#!/usr/bin/env python3
# /// script
# requires-python = ">=3.13,<3.14"
# dependencies = ["gm==3.0.193", "pandas", "six"]
# ///
"""Goldminer historical Snapshot research: download, convert, replay, compare, run."""
import argparse
import ast
import csv
import getpass
import hashlib
import io
import json
import os
import re
import runpy
import socket
import stat
import tomllib
import subprocess
import sys
import tarfile
from collections import Counter
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal
from importlib.metadata import version
from pathlib import Path
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[2]
TZ = ZoneInfo("Asia/Shanghai")
EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)
MIN = timedelta(minutes=1)
FIELDS = ("open", "high", "low", "close", "volume")
PERIODS = {1: "min1", 5: "min5", 15: "min15", 30: "min30", 60: "hour", 1440: "day"}


def stamp(value):
    t = datetime.fromisoformat(value)
    return t.replace(tzinfo=TZ) if t.tzinfo is None else t.astimezone(TZ)


def ns(t):
    d = t - EPOCH
    return (d.days * 86400 + d.seconds) * 10**9 + d.microseconds * 1000


def dec(value):
    n = Decimal(str(value))
    if not n.is_finite():
        raise ValueError("nonfinite numeric value")
    return n


def integer(value):
    n = dec(value)
    if n != int(n) or not 0 <= n <= 2147483647:
        raise ValueError("invalid native quantity")
    return int(n)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2, default=str) + "\n",
                    encoding="utf-8")


def csv_rows(path):
    with path.open(encoding="utf-8-sig", newline="") as f:
        yield from csv.DictReader(f)


def tick_rows(path):
    if tarfile.is_tarfile(path):
        with tarfile.open(path) as archive:
            members = [m for m in archive.getmembers()
                       if m.isfile() and Path(m.name).name == "gm_ticks.csv"]
            if len(members) != 1:
                raise ValueError("archive must contain exactly one gm_ticks.csv")
            with io.TextIOWrapper(archive.extractfile(members[0]), encoding="utf-8-sig", newline="") as f:
                yield from csv.DictReader(f)
    else:
        yield from csv_rows(path)


def rb_symbol(symbol):
    if not re.fullmatch(r"SHFE\.rb[0-9]{4}", symbol):
        raise ValueError("conversion/replay currently supports only SHFE.rbNNNN")
    return symbol.split(".")[1]


def futures_identity(symbol):
    """Actual ordinary futures code; delivery century/decade comes from native definition."""
    match = re.fullmatch(r"(SHFE|INE|DCE|CZCE|CFFEX|GFEX)\.([A-Za-z-]+)([0-9]{3,4})", symbol)
    if not match or not 1 <= int(match[3][-2:]) <= 12:
        raise ValueError("expected an actual GM futures symbol")
    return match[1], match[2] + match[3], match[2], match[3]


def plans(symbol="SHFE.rb2701", requested_day=None):
    # Independent research calendar reader; the Rust calendar remains authoritative.
    exchange, _, product, _ = futures_identity(symbol)
    calendar = runpy.run_path(str(ROOT / "tests/regression/compare-joinquant-wh6.py"))["calendar"]
    return calendar(exchange=exchange, product=product.upper(), requested_day=requested_day)


def recent_scope(calendar, today, days=3):
    """Conservative free-history scope: exclude today's Shanghai civil date.

    Trading dates, including the civil date of the first night auction,
    come from the product calendar, never from weekday arithmetic.
    """
    if not 1 <= days <= 3:
        raise ValueError("automatic history range supports 1 to 3 trading days")
    selected = sorted(day for day in calendar if day < today)[-days:]
    if len(selected) != days:
        raise ValueError("insufficient calendar history for automatic range")
    first, last = selected[0], selected[-1]
    start = calendar[first][0][0]
    close = calendar[last][-1][1]
    # Include a bounded post-close observation interval without reaching
    # the next evening session; this is not settlement completeness.
    end = close + timedelta(minutes=30)
    return start, end, first, last


def automatic_scope(symbol, days, today=None):
    rb_symbol(symbol)
    today = today or datetime.now(TZ).date()
    path = ROOT / "config/calendar/SHFE" / f"{today.year}.toml"
    if not path.is_file():
        raise ValueError(f"missing current SHFE calendar: {path}")
    coverage = tomllib.loads(path.read_text(encoding="utf-8"))
    if not coverage["coverage_start"] <= today <= coverage["coverage_end"]:
        raise ValueError(f"today outside SHFE calendar coverage: {today}")
    return recent_scope(plans(), today, days)


def default_out():
    stamp = datetime.now(TZ).strftime("%Y%m%d-%H%M%S-%f")
    return ROOT / "test_data/local/evidence/validation/goldminer" / f"run-{stamp}"


def civil_index(calendar):
    result = {}
    for day, phases in calendar.items():
        for a, b, phase in phases:
            result.setdefault(a.date(), []).append((a, b, phase, day))
    return result


def classify(t, index, previous_day):
    phases = index.get(t.date(), [])
    for a, b, phase, day in phases:
        if a <= t < b:
            return day, phase
    for a, b, phase, day in phases:
        if phase == "continuous" and b <= t <= b + timedelta(milliseconds=500):
            return day, "close_endpoint"
    ended = [p for p in phases if p[1] < t]
    if ended and previous_day is not None:
        latest = max(ended, key=lambda p: p[1])
        if latest[3] == previous_day:
            return previous_day, "off_session"
    raise ValueError(f"unresolved calendar day: {t}")


def config_path():
    return ROOT / "config/goldminer.local.toml"


def read_config(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        st = os.fstat(stream.fileno())
        if (not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid()
                or st.st_mode & 0o077):
            raise ValueError(f"GM configuration must be an owner-only regular file: {path}")
        try:
            settings = tomllib.load(stream)
        except tomllib.TOMLDecodeError:
            raise ValueError(f"invalid GM TOML: {path}") from None
    if set(settings) != {"serv_addr", "token"}:
        raise ValueError(f"expected serv_addr and token in {path}; run init-config")
    return settings


def validate_token(token):
    if not isinstance(token, str) or not token or any(c.isspace() or c == "\0" for c in token):
        raise ValueError("missing or malformed GM token")
    return token


def init_config(path=None):
    path = config_path() if path is None else path
    if path.exists():
        if input("Replace existing GM configuration? [y/N] ").strip().lower() != "y":
            raise ValueError("configuration unchanged")
    host, port = parse_serv_addr(input("Windows GM RPC host:port: ").strip())
    token = validate_token(getpass.getpass("GM_TOKEN (stored locally): "))
    import tempfile
    fd, name = tempfile.mkstemp(prefix=".goldminer-token-", dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(f"serv_addr = {json.dumps(f'{host}:{port}')}\n")
            stream.write(f"token = {json.dumps(token, ensure_ascii=False)}\n")
        os.replace(name, path)
    finally:
        Path(name).unlink(missing_ok=True)
    print(f"GM configuration saved locally: {path} (0600)")


def load_token(path=None):
    token = os.environ.get("GM_TOKEN")
    if token is None:
        path = config_path() if path is None else path
        if not path.exists():
            raise ValueError("configure GM token with init-config or set GM_TOKEN")
        token = read_config(path)["token"]
    return validate_token(token)


def parse_serv_addr(value):
    """Accept an explicit IPv4/DNS host and TCP port, not a URL."""
    if not isinstance(value, str):
        raise ValueError("GM service address must be host:port")
    match = re.fullmatch(r"([A-Za-z0-9][A-Za-z0-9.-]*):([0-9]{1,5})", value)
    if not match or not 1 <= int(match[2]) <= 65535:
        raise ValueError("GM service address must be host:port (port 1-65535)")
    return match[1], int(match[2])


def resolve_serv_addr(explicit=None, config=None):
    """CLI > environment > project-local configuration; no implicit localhost."""
    config = config_path() if config is None else config
    value = explicit if explicit is not None else os.environ.get("GM_SERV_ADDR")
    if value is None:
        if not config.is_file():
            raise ValueError("configure the Windows GM endpoint in config/goldminer.local.toml "
                             "or set GM_SERV_ADDR / --serv-addr")
        value = read_config(config)["serv_addr"]
    host, port = parse_serv_addr(value)
    return f"{host}:{port}"


def ensure_terminal(serv_addr):
    """Probe the configured RPC listener; history still verifies authorization."""
    host, port = parse_serv_addr(serv_addr)
    try:
        with socket.create_connection((host, port), timeout=3):
            pass
    except OSError as exc:
        raise RuntimeError(f"GM RPC not reachable at {serv_addr}; check the Windows VM, "
                           "logged-in Goldminer terminal, listener and firewall") from exc
    print(f"GM RPC reachable at {serv_addr}; history request will verify authorization", flush=True)


def boundary_overlap(previous, incoming):
    """Only identical, ordered shared-endpoint groups may be collapsed."""
    if previous != incoming:
        raise ValueError("ambiguous GM shared timestamp group across pages")
    return len(incoming)


def download(symbol, start, end, out, serv_addr=None):
    """Explicit online operation; no order or account API calls."""
    serv_addr = resolve_serv_addr(serv_addr)
    import pandas as pd
    # The compatibility gm.py CLI is a sibling; exclude its directory for the SDK import.
    script_dir = str(Path(__file__).resolve().parent)
    original_path = sys.path[:]
    try:
        sys.path[:] = [p for p in sys.path if str(Path(p).resolve()) != script_dir]
        from gm.api import history, set_serv_addr, set_token
    finally:
        sys.path[:] = original_path
    if not re.fullmatch(r"(SHFE|DCE|CZCE|CFFEX|INE|GFEX)\.[A-Za-z0-9]+", symbol):
        raise ValueError("expected an actual GM futures symbol")
    out.mkdir(parents=True, exist_ok=False)
    manifest = {"symbol": symbol, "start": start, "end": end, "sdk": version("gm"),
                "status": "running", "pages": []}
    write_json(out / "manifest.json", manifest)
    token = load_token()
    frames = []

    def fetch(a, b):
        print("GM request", a, b, flush=True)
        frame = history(symbol=symbol, frequency="tick",
                        start_time=a.strftime("%Y-%m-%d %H:%M:%S"),
                        end_time=b.strftime("%Y-%m-%d %H:%M:%S"), df=True)
        if not isinstance(frame, pd.DataFrame):
            raise TypeError("GM response is not DataFrame")
        name = f"gm_page_{len(manifest['pages']):04d}.csv"
        frame.to_csv(out / name, index=False)
        page = {"start": a, "end": b, "rows": len(frame), "file": name,
                "sha256": sha(out / name), "split": len(frame) >= 33000}
        manifest["pages"].append(page)
        write_json(out / "manifest.json", manifest)
        if page["split"]:
            seconds = int((b - a).total_seconds())
            if seconds <= 2:
                raise ValueError("response cap in <=2 second interval")
            m = a + timedelta(seconds=seconds // 2)
            fetch(a, m)
            fetch(m, b)
        elif not frame.empty:
            if "created_at" not in frame or "symbol" not in frame:
                raise ValueError("missing GM identity/time")
            if not frame["symbol"].eq(symbol).all():
                raise ValueError("unexpected GM symbol")
            times = pd.to_datetime(frame["created_at"], utc=True)
            if times.isna().any() or not times.is_monotonic_increasing:
                raise ValueError("invalid or unordered GM page timestamps")
            if frames:
                old, old_times = frames[-1]
                if not old.columns.equals(frame.columns):
                    raise ValueError("GM page schema changed")
                boundary = old_times.iloc[-1]
                if times.iloc[0] < boundary:
                    raise ValueError("overlapping GM pages beyond a shared endpoint")
                if times.iloc[0] == boundary:
                    if boundary != pd.Timestamp(a):
                        raise ValueError("GM overlap outside requested shared endpoint")
                    previous = list(old.loc[old_times == boundary].astype(str)
                                    .itertuples(index=False, name=None))
                    incoming = list(frame.loc[times == boundary].astype(str)
                                    .itertuples(index=False, name=None))
                    count = boundary_overlap(previous, incoming)
                    frame = frame.iloc[count:]
                    times = times.iloc[count:]
            if not frame.empty:
                frames.append((frame, times))

    try:
        ensure_terminal(serv_addr)
        set_serv_addr(serv_addr)
        set_token(token)
        a = start
        while a < end:
            b = min(a + timedelta(hours=2), end)
            fetch(a, b)
            a = b
        if not frames:
            raise ValueError("no historical snapshots returned")
        result = pd.concat([frame for frame, _ in frames], ignore_index=True)
        times = pd.concat([times for _, times in frames], ignore_index=True)
        if times.isna().any() or not times.is_monotonic_increasing:
            raise ValueError("invalid or unordered GM timestamps")
        result.to_csv(out / "gm_ticks.csv", index=False)
        manifest.update(status="downloaded_not_validated", rows=len(result),
                        repeated_timestamp_rows=int(times.duplicated().sum()),
                        first=times.iloc[0], last=times.iloc[-1], sha256=sha(out / "gm_ticks.csv"))
    except Exception as exc:
        manifest.update(status="error", error_type=type(exc).__name__)
        # Raw SDK errors may contain credentials; display only locally, with token redacted.
        print("GM error (review before sharing):", str(exc).replace(token, "[REDACTED]"),
              file=sys.stderr)
        raise RuntimeError("GM download failed; see local output") from None
    finally:
        write_json(out / "manifest.json", manifest)
    return out / "gm_ticks.csv"


def convert(path, symbol, out):
    raw_symbol = rb_symbol(symbol)
    index = civil_index(plans())
    out.mkdir(parents=True, exist_ok=False)
    stats = Counter()
    daily = {}
    previous = None
    with (out / "snapshots.jsonl").open("x") as stream, (out / "off_session.csv").open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(("timestamp", "trading_day", "volume", "delta_volume", "delta_amount", "price"))
        for row in tick_rows(path):
            t = stamp(row["created_at"])
            if row["symbol"] != symbol or t.microsecond not in (0, 500000):
                raise ValueError(f"unexpected symbol or timestamp grid: {t}")
            if previous and t <= previous[0]:
                raise ValueError(f"non-increasing time: {t}")
            day, phase = classify(t, index, previous[1] if previous else None)
            v, amount, oi = integer(row["cum_volume"]), dec(row["cum_amount"]), integer(row["cum_position"])
            p = {k: dec(row[k]) for k in ("open", "high", "low", "price")}
            if not p["low"] <= p["price"] <= p["high"] or not p["low"] <= p["open"] <= p["high"]:
                raise ValueError(f"invalid daily extrema: {t}")
            book = ast.literal_eval(row["quotes"])
            if not isinstance(book, list) or not book:
                raise ValueError(f"missing L1 book: {t}")
            level = book[0]
            dv = da = None
            if previous and previous[1] == day:
                dv, da = v - previous[2], amount - previous[3]
                if dv < 0 or da < 0 or dv != integer(row["last_volume"]) or da != dec(row["last_amount"]):
                    raise ValueError(f"counter mismatch: {t}")
            elif previous:
                stats["day_transitions"] += 1
            if phase == "off_session":
                writer.writerow((t.isoformat(), day, v, dv, da, p["price"]))
                stats["off_session_positive"] += int(dv is not None and dv > 0)
            previous = (t, day, v, amount)
            stats["rows"] += 1
            stats[phase] += 1
            fact = dict(timestamp=t, open=p["open"], high=p["high"], low=p["low"],
                        close=p["price"], volume=v, turnover=amount, open_interest=oi)
            record = daily.setdefault(str(day), {"first": t.isoformat()})
            record["last"] = fact
            if phase == "close_endpoint" and t.date() == day and t.hour == 15:
                record["close_endpoint"] = fact
            data = dict(InstrumentID=raw_symbol, ExchangeID="SHFE",
                        ActionDay=t.strftime("%Y%m%d"), TradingDay=day.strftime("%Y%m%d"),
                        UpdateTime=t.strftime("%H:%M:%S"), UpdateMillisec=t.microsecond // 1000,
                        Volume=v, LastPrice=str(p["price"]), OpenPrice=str(p["open"]),
                        HighestPrice=str(p["high"]), LowestPrice=str(p["low"]),
                        Turnover=str(amount), OpenInterest=str(oi),
                        BidPrice1=str(dec(level["bid_p"])), AskPrice1=str(dec(level["ask_p"])),
                        BidVolume1=integer(level["bid_v"]), AskVolume1=integer(level["ask_v"]))
            stream.write(json.dumps(dict(kind="quote_snapshot", data=data, received_ns=str(ns(t)))) + "\n")
    if not stats["rows"]:
        raise ValueError("empty input")
    result = {"symbol": symbol, "input_sha256": sha(path), "counts": dict(stats), "daily": daily,
              "receipt_time": "synthetic source timestamp; no native subscription evidence"}
    write_json(out / "summary.json", result)
    print(json.dumps(result["counts"]), flush=True)
    return out / "snapshots.jsonl"


def instrument_facts(path, symbol, exchange="SHFE"):
    """Require a successfully terminated native instrument query and real delivery identity."""
    _, _, product, delivery = futures_identity(f"{exchange}.{symbol}")
    rows = []
    with path.open(encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            if event.get("kind") == "instrument" and event.get("domain") == "Trader":
                rows.append(event)
    matches = [e for e in rows if (e.get("data") or {}).get("InstrumentID") == symbol]
    if len(matches) != 1:
        raise ValueError("expected exactly one native instrument definition")
    event = matches[0]
    request = event.get("request_id")
    if type(request) is not int:
        raise ValueError("missing native request ID")
    responses = [r for r in rows if r.get("request_id") == request
                 and r.get("connection") == event.get("connection")]
    if (responses[-1].get("is_last") is not True
            or sum(r.get("is_last") is True for r in responses) != 1
            or any(r.get("error_id") not in (None, 0) for r in responses)):
        raise ValueError("instrument query not successfully completed")
    raw = event["data"]
    if raw.get("ExchangeID") != exchange or raw.get("ProductID", "").upper() != product.upper():
        raise ValueError("wrong native instrument identity")
    strings = ("InstrumentID", "ExchangeID", "ProductID", "ProductClass",
               "OpenDate", "ExpireDate", "PriceTick")
    integers = ("DeliveryYear", "DeliveryMonth", "VolumeMultiple")
    if any(not isinstance(raw.get(k), str) or not raw[k] for k in strings):
        raise ValueError("missing string instrument field")
    if any(type(raw.get(k)) is not int for k in integers):
        raise ValueError("missing integer instrument field")
    year_digits = len(delivery) - 2
    if (raw["ProductClass"] != "1" or raw["DeliveryYear"] <= 0
            or raw["DeliveryYear"] % (10 ** year_digits) != int(delivery[:-2])
            or raw["DeliveryMonth"] != int(delivery[-2:])
            or raw["VolumeMultiple"] <= 0 or dec(raw["PriceTick"]) <= 0):
        raise ValueError("invalid native instrument definition")
    first = datetime.strptime(raw["OpenDate"], "%Y%m%d")
    last = datetime.strptime(raw["ExpireDate"], "%Y%m%d")
    if (first.strftime("%Y%m%d") != raw["OpenDate"] or last.strftime("%Y%m%d") != raw["ExpireDate"]
            or first > last):
        raise ValueError("invalid native instrument lifetime")
    return tuple(raw[k] for k in (*strings[:-1], *integers)) + (dec(raw["PriceTick"]),)


def resolve_instrument(symbol, explicit=None, roots=None):
    """Search owner-local evidence only; never connect to a trading front."""
    exchange, raw_symbol, _, _ = futures_identity(symbol)
    if explicit and explicit != "auto":
        path = Path(explicit).expanduser().resolve()
        if not path.is_file():
            raise ValueError(f"instrument capture not found: {path}")
        instrument_facts(path, raw_symbol, exchange)
        print(f"Instrument capture: {path}", flush=True)
        return path
    roots = roots if roots is not None else (
        ROOT / "test_data/local/evidence", ROOT / "target/validation",
        ROOT / "evidence")
    paths = sorted({p.resolve() for root in roots if root.is_dir()
                    for p in root.rglob("*.jsonl") if p.is_file() and p.name != "snapshots.jsonl"})
    valid = []
    for path in paths:
        try:
            facts = instrument_facts(path, raw_symbol, exchange)
        except (OSError, ValueError, KeyError, TypeError, ArithmeticError):
            continue
        valid.append((path, facts))
    if not valid:
        searched = ", ".join(str(p) for p in roots)
        raise ValueError(f"no successful completed native instrument query for {raw_symbol}; "
                         f"searched {len(paths)} JSONL files under {searched}. "
                         "Use --instrument-capture /path/to/actual/events.jsonl; "
                         "no online query was attempted.")
    if len({facts for _, facts in valid}) != 1:
        raise ValueError("conflicting instrument definitions in local evidence; "
                         "select an actual capture explicitly with --instrument-capture")
    path = max((path for path, _ in valid), key=lambda p: (p.stat().st_mtime_ns, str(p)))
    print(f"Instrument capture: {path} ({len(valid)} matching local captures)", flush=True)
    return path


def nonempty_path(value):
    if not value.strip():
        raise argparse.ArgumentTypeError("path is empty; provide an actual local path")
    return Path(value).expanduser()


def check_baseline_inputs(baseline, snapshots, instrument):
    prior = json.loads((baseline / "provenance.json").read_text())
    if prior["snapshots_sha256"] != sha(snapshots) or prior["instrument_sha256"] != sha(instrument):
        raise ValueError("baseline replay input hashes differ")


def compare_replays(baseline, current, output):
    def load(path):
        result = {}
        for row in csv_rows(path):
            key = (int(row["period_minutes"]), int(row["end_ns"]))
            if key in result or key[0] not in PERIODS:
                raise ValueError(f"duplicate or invalid replay key: {key}")
            result[key] = tuple(dec(row[k]) for k in FIELDS)
        return result

    old, new = load(baseline), load(current)
    removed, added = sorted(old.keys() - new.keys()), sorted(new.keys() - old.keys())
    changed = sorted(key for key in old.keys() & new.keys() if old[key] != new[key])
    def describe(key):
        w, value = key
        return [w, (EPOCH + timedelta(microseconds=value // 1000)).astimezone(TZ).isoformat()]
    result = {
        "baseline_sha256": sha(baseline), "current_sha256": sha(current),
        "old": len(old), "new": len(new),
        "unchanged": len(old.keys() & new.keys()) - len(changed),
        "removed": [describe(k) for k in removed],
        "added": [describe(k) for k in added],
        "changed": [{"key": describe(k), "before": old[k], "after": new[k]} for k in changed],
        "periods": {str(w): {
            "old": sum(k[0] == w for k in old), "new": sum(k[0] == w for k in new),
            "old_volume": sum((v[-1] for k, v in old.items() if k[0] == w), Decimal(0)),
            "new_volume": sum((v[-1] for k, v in new.items() if k[0] == w), Decimal(0)),
            "added": sum(k[0] == w for k in added),
            "removed": sum(k[0] == w for k in removed),
            "changed": sum(k[0] == w for k in changed),
        } for w in PERIODS},
        "status": "regression" if removed or changed else "no_existing_bar_regression",
        "limitations": "exact OHLCV and event-key comparison; new bars are not independently validated; ts_init not compared",
    }
    write_json(output, result)
    print(json.dumps(result, default=str, indent=2), flush=True)
    return int(bool(removed or changed))


def replay(snapshots, symbol, instrument, out):
    if not instrument.is_file():
        raise ValueError("a real completed Trader instrument query JSONL is required")
    out.mkdir(parents=True, exist_ok=False)
    write_json(out / "provenance.json", {"head": subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "snapshots_sha256": sha(snapshots), "instrument_sha256": sha(instrument)})
    bars = out / "bars.csv"
    cmd = ["cargo", "run", "--locked", "--release", "--manifest-path",
           str(ROOT / "tools/market-replay/Cargo.toml"), "--", "recorded",
           str(snapshots.resolve()), str(instrument.resolve()), rb_symbol(symbol),
           str(bars.resolve()), "--daily"]
    with (out / "replay.log").open("x") as log:
        p = subprocess.Popen(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        for line in p.stdout:
            log.write(line)
            print(line, end="", flush=True)
        if p.wait():
            raise RuntimeError("Rust production replay failed")
    return bars


def windows(calendar, first, last):
    for day, phases in sorted(calendar.items()):
        if not first <= day <= last:
            continue
        labels = [a + i * MIN for a, b, phase in phases if phase == "continuous"
                  for i in range((b - a) // MIN)]
        if not labels:
            raise ValueError(f"no continuous phases on {day}")
        for width in PERIODS:
            for i in range(0, len(labels), width):
                group = labels[i:i + width]
                yield day, width, group[0], group[-1] + MIN


def daily_reference_label(t, calendar, by_civil):
    """RB cache label classification, not an exchange settlement certificate."""
    # A close label is admissible only at the last continuous phase end.
    # Earlier labels within a planned business day describe a forming bar.
    candidates = {}
    for a, b, phase, day in by_civil.get(t.date(), ()):
        if a <= t < b or (phase == "continuous" and t == b):
            candidates[day] = max(end for _, end, kind in calendar[day]
                                  if kind == "continuous")
    if len(candidates) != 1:
        return None, "unresolved_label"
    day, close = next(iter(candidates.items()))
    return day, "close_label" if t == close else "forming_label"


def compare(bars, wh6, symbol, start, end, first, last, out):
    """Independent fixed calendar scope; absence is never silently a pass."""
    raw = rb_symbol(symbol)
    out.mkdir(parents=True, exist_ok=False)
    ours, refs, evidence = {}, {}, {}
    conflicts = {}
    calendar = plans()
    by_civil = civil_index(calendar)
    daily_labels, forming_days = [], set()
    for row in csv_rows(bars):
        width, event_ns = int(row["period_minutes"]), int(row["end_ns"])
        if event_ns % 1000:
            raise ValueError("unexpected sub-microsecond replay bar")
        key = width, (EPOCH + timedelta(microseconds=event_ns // 1000)).astimezone(TZ)
        if key in ours:
            raise ValueError(f"duplicate replay key: {key}")
        ours[key] = tuple(dec(row[k]) for k in FIELDS)
    for width, suffix in PERIODS.items():
        index, observations = {}, {}
        files = sorted(wh6.rglob(f"{raw}_{suffix}.csv"))
        evidence[str(width)] = [{"file": str(p.relative_to(wh6)), "sha256": sha(p)} for p in files]
        for path in files:
            for record, row in enumerate(csv_rows(path), 1):
                t = stamp(row["datetime"])
                v = tuple(dec(row[k]) for k in FIELDS)
                observation = {"file": str(path.relative_to(wh6)), "record": record,
                               "raw": row, "ohlcv": v}
                key = t
                if width == 1440:
                    key, label = daily_reference_label(t, calendar, by_civil)
                    daily_labels.append({**observation, "trading_day": key,
                                         "label": label,
                                         "in_day_scope": key is not None and first <= key <= last})
                    if label == "forming_label":
                        forming_days.add(key)
                    if label != "close_label":
                        continue
                observations.setdefault(key, []).append(observation)
                index.setdefault(key, v)
        for key, rows in observations.items():
            if any(row["ohlcv"] != index[key] for row in rows):
                # Never select latest/earliest or use replay values to resolve
                # reference identity. Other independent windows remain usable.
                conflicts[width, key] = rows
                del index[key]
        refs[width] = index
    if conflicts:
        write_json(out / "wh6-conflicts.json", [
            {"period_minutes": width, "key": key.isoformat(), "observations": rows}
            for (width, key), rows in sorted(conflicts.items())])
    write_json(out / "wh6-daily-labels.json", daily_labels)
    unresolved_daily = sum(row["label"] == "unresolved_label" for row in daily_labels)
    counts, expected = Counter(), set()
    with (out / "comparison.csv").open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(("trading_day", "period_minutes", "start", "end", "status",
                         "different_fields", *("replay_" + k for k in FIELDS),
                         *("wh6_" + k for k in FIELDS)))
        for day, width, a, b in windows(calendar, first, last):
            key = width, b
            expected.add(key)
            reference_key = day if width == 1440 else a
            left, right = ours.get(key), refs[width].get(reference_key)
            diff = [k for k, x, y in zip(FIELDS, left or (), right or ()) if x != y]
            status = ("outside_request" if a < start or b > end else
                      "reference_conflict" if (width, reference_key) in conflicts else
                      "reference_forming" if width == 1440 and right is None and day in forming_days else
                      "both_absent" if left is None and right is None else
                      "missing_replay" if left is None else "missing_wh6" if right is None else
                      "different" if diff else "match")
            counts[width, status] += 1
            writer.writerow((day, width, a, b, status, "|".join(diff),
                             *(left or [""] * 5), *(right or [""] * 5)))
    extras = sorted((w, t.isoformat()) for w, t in ours if (w, t) not in expected)
    summary = {str(w): {s: n for (width, s), n in counts.items() if width == w} for w in PERIODS}
    incomplete = (bool(conflicts) or bool(unresolved_daily)
                  or not any(s == "match" or s == "different" for _, s in counts)
                  or any(not refs[w] for w in PERIODS)
                  or any(s in ("both_absent", "missing_wh6", "reference_forming") for _, s in counts))
    difference = bool(extras or any(s in ("different", "missing_replay") for _, s in counts))
    write_json(out / "summary.json", {"counts": summary, "unexpected_replay": extras,
               "wh6": evidence, "wh6_conflict_keys": len(conflicts),
               "wh6_daily_labels": dict(Counter(row["label"] for row in daily_labels)),
               "replay_sha256": sha(bars), "incomplete": incomplete,
               "differences": difference, "scope": [start, end, first, last]})
    print(json.dumps(summary, indent=2), flush=True)
    return 2 if incomplete else int(difference)


def audit_run(run, out=None):
    """Offline source/replay accounting. No OHLCV equivalence claim."""
    run = run.resolve()
    report = json.loads((run / "run.json").read_text())
    symbol = report["symbol"]
    start, end = stamp(report["start"]), stamp(report["end"])
    first, last = date.fromisoformat(report["from_day"]), date.fromisoformat(report["through_day"])
    index = civil_index(plans())
    out = out or run / "audit"
    out.mkdir(parents=True, exist_ok=False)
    daily, special = {}, []
    previous = None
    source = run / "convert/snapshots.jsonl"
    with source.open(encoding="utf-8") as f:
        for line in f:
            event = json.loads(line)
            raw = event["data"]
            if raw["InstrumentID"] != rb_symbol(symbol) or raw["ExchangeID"] != "SHFE":
                raise ValueError("unexpected replay source identity")
            t = stamp(datetime.strptime(raw["ActionDay"] + raw["UpdateTime"], "%Y%m%d%H:%M:%S").isoformat())
            t += timedelta(milliseconds=integer(raw["UpdateMillisec"]))
            day, phase = classify(t, index, previous[0] if previous else None)
            if raw["TradingDay"] != day.strftime("%Y%m%d"):
                raise ValueError("source calendar mismatch")
            volume = integer(raw["Volume"])
            amount = dec(raw["Turnover"])
            fact = daily.setdefault(day, {"rows": 0, "first": t.isoformat(),
                                         "first_volume": volume, "continuous_delta": 0,
                                         "auction_delta": 0, "close_delta": 0,
                                         "outside_phase_delta": 0})
            fact["rows"] += 1
            fact["last"] = t.isoformat()
            fact["last_volume"] = volume
            same_day = previous is not None and previous[0] == day
            delta = volume - previous[1] if same_day else None
            delta_amount = amount - previous[2] if same_day else None
            if delta is not None and delta < 0:
                raise ValueError("source cumulative volume regression")
            bucket = ("continuous_delta" if phase == "continuous" else
                      "auction_delta" if phase.startswith("auction") else
                      "close_delta" if phase == "close_endpoint" and t.microsecond == 0 else
                      "outside_phase_delta")
            if delta is not None:
                fact[bucket] += delta
            if t.hour == 15 and t.minute == 0 and t.second == 0:
                fact["close_volume"] = volume
            if not same_day or (phase != "continuous" and (delta or phase.startswith("auction"))):
                special.append({"trading_day": str(day), "time": t.isoformat(),
                                "phase": phase, "cumulative_volume": volume,
                                "delta_volume": delta, "delta_amount": str(delta_amount) if delta_amount is not None else None,
                                "last_price": raw["LastPrice"]})
            previous = (day, volume, amount)
    if not daily:
        raise ValueError("empty replay source")
    for day, fact in daily.items():
        if fact["last_volume"] - fact["first_volume"] != sum(
                fact[k] for k in ("continuous_delta", "auction_delta", "close_delta", "outside_phase_delta")):
            raise ValueError(f"source accounting mismatch on {day}")

    diagnostics = {}
    log = run / "replay/replay.log"
    fields = ("published_quantity", "pending_quantity", "late_quantity",
              "unallocated_quantity", "invalidated_quantity")
    labels = {"1-MINUTE": 1, "5-MINUTE": 5, "15-MINUTE": 15,
              "30-MINUTE": 30, "1-HOUR": 60, "1-DAY": 1440}
    for line in log.read_text(encoding="utf-8").splitlines():
        m = re.search(r"BAR_DIAGNOSTICS \S+-(1-MINUTE|5-MINUTE|15-MINUTE|30-MINUTE|1-HOUR|1-DAY)-LAST-EXTERNAL CtpBarDiagnostics \{([^}]+)\}", line)
        if m is None:
            continue
        width = labels[m[1]]
        values = {k: int(v) for k, v in re.findall(r"(\w+):\s*(\d+)", m[2])}
        if width in diagnostics or set(values) != set(fields):
            raise ValueError("duplicate or malformed Bar diagnostics")
        diagnostics[width] = values
    if set(diagnostics) != set(PERIODS):
        raise ValueError("missing replay diagnostics for one or more periods")
    bars = run / "replay/bars.csv"
    observed = {}
    for row in csv_rows(bars):
        width = int(row["period_minutes"])
        value = int(row["end_ns"])
        if width not in PERIODS or value % 1000:
            raise ValueError("invalid replay Bar identity/time")
        key = width, (EPOCH + timedelta(microseconds=value // 1000)).astimezone(TZ)
        if key in observed:
            raise ValueError("duplicate replay Bar")
        observed[key] = dec(row["volume"])
    periods = {width: {"expected": 0, "published": 0, "missing": 0, "volume": Decimal(0)}
               for width in PERIODS}
    by_day = {}
    expected = set()
    with (out / "missing_windows.csv").open("x", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(("trading_day", "period_minutes", "start", "end"))
        for day, width, a, b in windows(plans(), first, last):
            if a < start or b > end:
                continue
            key = width, b
            expected.add(key)
            day_row = by_day.setdefault(str(day), {}).setdefault(width,
                        {"expected": 0, "published": 0, "missing": 0, "volume": Decimal(0)})
            for row in (periods[width], day_row):
                row["expected"] += 1
                if key in observed:
                    row["published"] += 1
                    row["volume"] += observed[key]
                else:
                    row["missing"] += 1
            if key not in observed:
                writer.writerow((day, width, a.isoformat(), b.isoformat()))
    outside = sum(f["outside_phase_delta"] for f in daily.values())
    total_source = sum(f["last_volume"] for f in daily.values())
    for width, row in periods.items():
        diag = diagnostics[width]
        actual = sum((q for (w, _), q in observed.items() if w == width), Decimal(0))
        if actual != diag["published_quantity"]:
            raise ValueError(f"CSV volume and replay diagnostics disagree for {width}")
        row["diagnostics"] = diag
        row["diagnostic_total"] = sum(diag.values())
        row["source_cumulative_minus_diagnostic_total"] = total_source - row["diagnostic_total"]
        row["off_phase_delta_minus_unallocated"] = outside - diag["unallocated_quantity"]
    result = {
        "symbol": symbol, "scope": [start.isoformat(), end.isoformat(), str(first), str(last)],
        "source_rows": sum(f["rows"] for f in daily.values()),
        "source_final_cumulative_sum": total_source,
        "source_outside_phase_positive_delta": outside,
        "daily": {str(k): v for k, v in daily.items()},
        "special_observations": special, "periods": periods, "by_day": by_day,
        "published_outside_requested_windows": [
            [w, t.isoformat()] for w, t in sorted(set(observed) - expected)],
        "hashes": {"snapshots": sha(source), "bars": sha(bars), "replay_log": sha(log)},
        "status": "research_only",
        "limitations": ["missing windows are not classified as zero-volume or invalid without independent evidence",
                        "source cumulative totals can include pre-baseline and off-session quantities",
                        "diagnostic residuals are not automatically attributed to a specific event",
                        "no native subscription or WH6 equivalence established by this audit"]
    }
    write_json(out / "summary.json", result)
    print(f"Audit: {out / 'summary.json'}", flush=True)
    print(json.dumps({"source_rows": result["source_rows"], "source_outside_phase_positive_delta": outside,
                      "periods": periods}, default=str, indent=2), flush=True)
    return out / "summary.json"


def resolve_wh6_root(explicit=None, search_roots=None):
    # One source of truth for direct paths and configured SMB access.
    resolver = runpy.run_path(str(ROOT / "tools/wh6/wh6.py"))["resolve_root"]
    return resolver(explicit, search_roots)


def export_wh6(root, symbol, start, end, out):
    subprocess.run([sys.executable, str(ROOT / "tools/wh6/wh6.py"), "--root", str(root),
                    "export", rb_symbol(symbol), *PERIODS.values(), "--market", "SHME",
                    "--since", str(start.date()), "--until", str(end.date()), "-o", str(out)],
                   cwd=ROOT, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("init-config", help="save GM endpoint and token to one private local configuration")
    audit = sub.add_parser("audit", help="offline source/Bar diagnostics for an existing run")
    audit.add_argument("run_dir", type=nonempty_path)
    audit.add_argument("--out", type=nonempty_path)
    for command in ("download", "convert", "replay", "compare", "run"):
        p = sub.add_parser(command)
        p.add_argument("--symbol", default="SHFE.rb2701")
        p.add_argument("--out", required=command not in ("download", "run"), type=nonempty_path,
                       help="new evidence directory; online commands default to local validation storage")
        if command in ("download", "run"):
            p.add_argument("--serv-addr", help="Windows GM RPC host:port; defaults to GM_SERV_ADDR or local config")
            p.add_argument("--days", type=int, choices=(1, 2, 3),
                           help="automatic history scope (default: 3 previous trading days; RB only)")
        if command in ("download", "compare", "run"):
            p.add_argument("--start", required=command == "compare", type=stamp)
            p.add_argument("--end", required=command == "compare", type=stamp)
        if command in ("convert", "run"):
            p.add_argument("--ticks", type=nonempty_path, required=command == "convert")
        if command in ("replay", "run"):
            p.add_argument("--instrument-capture", default=None,
                           help="completed Trader query JSONL; omit or use auto to discover local evidence")
        if command == "replay":
            p.add_argument("--snapshots", required=True, type=nonempty_path)
            p.add_argument("--baseline", type=nonempty_path, help="prior replay directory; enforce identical input hashes and compare OHLCV")
        if command == "compare":
            p.add_argument("--bars", required=True, type=Path)
        if command in ("compare", "run"):
            p.add_argument("--from-day", required=command == "compare", type=date.fromisoformat)
            p.add_argument("--through-day", required=command == "compare", type=date.fromisoformat)
            group = p.add_mutually_exclusive_group(required=command == "compare")
            group.add_argument("--wh6", type=nonempty_path)
            if command == "run":
                group.add_argument("--wh6-root", help="WH6 installation; defaults to WH6_ROOT or local mount discovery")
                group.add_argument("--replay-only", action="store_true", help="skip WH6 discovery/export and defer comparison")
    a = parser.parse_args()
    os.umask(0o077)
    try:
        if a.command in ("download", "run"):
            names = ("start", "end", "from_day", "through_day") if a.command == "run" else ("start", "end")
            given = [getattr(a, name) is not None for name in names]
            if any(given):
                if not all(given) or a.days is not None:
                    raise ValueError("provide all explicit time/day bounds or use automatic --days, not both")
            else:
                if a.command == "run" and a.ticks is not None:
                    raise ValueError("offline --ticks requires explicit --start/--end/--from-day/--through-day")
                a.start, a.end, first, last = automatic_scope(a.symbol, a.days or 3)
                if a.command == "run":
                    a.from_day, a.through_day = first, last
                print(f"Automatic SHFE RB trading days: {first} through {last}", flush=True)
            if a.out is None:
                a.out = default_out()
            print(f"Request: {a.start.isoformat()} through {a.end.isoformat()}", flush=True)
            print(f"Evidence: {a.out.resolve()}", flush=True)
        if hasattr(a, "start") and (a.start >= a.end or a.start.microsecond or a.end.microsecond):
            raise ValueError("ascending whole-second request bounds required")
        if hasattr(a, "from_day") and a.from_day > a.through_day:
            raise ValueError("invalid trading day range")
        if a.command == "init-config":
            init_config()
        elif a.command == "audit":
            audit_run(a.run_dir, a.out)
        elif a.command == "download":
            download(a.symbol, a.start, a.end, a.out, serv_addr=a.serv_addr)
        elif a.command == "convert":
            convert(a.ticks, a.symbol, a.out)
        elif a.command == "replay":
            instrument = resolve_instrument(a.symbol, a.instrument_capture or os.environ.get("INSTRUMENT_CAPTURE"))
            if a.baseline:
                check_baseline_inputs(a.baseline, a.snapshots, instrument)
            bars = replay(a.snapshots, a.symbol, instrument, a.out)
            if a.baseline:
                return compare_replays(a.baseline / "bars.csv", bars, a.out / "baseline-comparison.json")
        elif a.command == "compare":
            return compare(a.bars, a.wh6, a.symbol, a.start, a.end, a.from_day, a.through_day, a.out)
        else:
            rb_symbol(a.symbol)
            instrument = resolve_instrument(a.symbol, a.instrument_capture or os.environ.get("INSTRUMENT_CAPTURE"))
            if a.ticks is not None and not a.ticks.is_file():
                raise ValueError(f"tick input not found: {a.ticks}")
            if a.wh6 is not None and not a.wh6.is_dir():
                raise ValueError(f"WH6 CSV directory not found: {a.wh6}")
            a.out.mkdir(parents=True, exist_ok=False)
            ticks = a.ticks or download(a.symbol, a.start, a.end, a.out / "download",
                                        serv_addr=a.serv_addr)
            snapshots = convert(ticks, a.symbol, a.out / "convert")
            bars = replay(snapshots, a.symbol, instrument, a.out / "replay")
            wh6 = a.wh6
            report = {"symbol": a.symbol, "start": a.start, "end": a.end,
                      "from_day": a.from_day, "through_day": a.through_day,
                      "replay": "completed_not_validated", "comparison": "DEFERRED",
                      "bars": str(bars.resolve())}
            write_json(a.out / "run.json", report)
            try:
                audit_run(a.out)
                report["audit"] = "completed_research_only"
            except (OSError, ValueError, KeyError, ArithmeticError) as exc:
                report["audit"] = "error"
                print(f"Audit error (replay retained): {exc}", file=sys.stderr)
                write_json(a.out / "run.json", report)
                return 2
            write_json(a.out / "run.json", report)
            try:
                if wh6 is None:
                    wh6_root = None if a.replay_only else resolve_wh6_root(a.wh6_root)
                    if wh6_root is None:
                        print("DEFERRED: no WH6 comparison; replay saved to", bars, flush=True)
                        return 2
                    print(f"WH6 root: {wh6_root}", flush=True)
                    wh6 = a.out / "wh6"
                    export_wh6(wh6_root, a.symbol, a.start, a.end, wh6)
                code = compare(bars, wh6, a.symbol, a.start, a.end, a.from_day, a.through_day, a.out / "compare")
                report["comparison"] = {0: "match", 1: "different", 2: "incomplete"}[code]
                return code
            except (OSError, ValueError, KeyError, ArithmeticError, RuntimeError, subprocess.SubprocessError):
                report["comparison"] = "error"
                raise
            finally:
                write_json(a.out / "run.json", report)
    except (ValueError, OSError, KeyError, ArithmeticError, RuntimeError, subprocess.SubprocessError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

