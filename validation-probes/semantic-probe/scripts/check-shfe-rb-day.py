"""Check a SimNow capture against the same daily OHLCV reported by the MD front."""
import argparse
from datetime import datetime, timedelta, timezone
from decimal import Decimal
import json
from pathlib import Path
import subprocess


SHANGHAI = timezone(timedelta(hours=8))
SECOND = 1_000_000_000


def snapshot_time(quote):
    local = datetime.strptime(quote["ActionDay"] + quote["UpdateTime"], "%Y%m%d%H:%M:%S")
    return int(local.replace(tzinfo=SHANGHAI).timestamp()) * SECOND + quote["UpdateMillisec"] * 1_000_000


def rb_sessions(trading_day, night_date):
    day = datetime.strptime(trading_day, "%Y%m%d").date()
    previous = datetime.strptime(night_date, "%Y%m%d").date()
    if previous >= day or day.weekday() >= 5 or previous.weekday() >= 5:
        raise ValueError("Supply the verified previous trading date and the day session date")
    sessions = []
    for date, start, end, auction in [
        (previous, "20:59:00", "21:00:00", "night"),
        (previous, "21:00:00", "23:00:00", None),
        (day, "08:59:00", "09:00:00", "morning"),
        (day, "09:00:00", "10:15:00", None),
        (day, "10:30:00", "11:30:00", None),
        (day, "13:30:00", "15:00:00", None),
    ]:
        start_local, end_local = f"{date}T{start}", f"{date}T{end}"
        first, last = [int(datetime.fromisoformat(t).replace(tzinfo=SHANGHAI).timestamp()) * SECOND
                       for t in (start_local, end_local)]
        sessions.append(dict(trading_day=trading_day, start_local=start_local, end_local=end_local,
                             start_ns=first, end_ns=last, auction=auction))
    return sessions


def expected_context(sessions):
    return {"window_start": sessions[0]["start_ns"], "policy": "TRADING_DAY",
            "active_duration_ns": sum(s["end_ns"] - s["start_ns"] for s in sessions)}


def read_quotes(files, day):
    quotes = []
    for path in files:
        with path.open() as stream:
            for line in stream:
                record = json.loads(line)
                if record["kind"] != "quote_snapshot":
                    continue
                quote = record["data"]
                if quote["InstrumentID"] == "rb2701" and quote["TradingDay"] == day:
                    quotes.append((int(record["received_ns"]), quote))
    quotes.sort(key=lambda item: item[0])
    return [(snapshot_time(quote), quote) for _, quote in quotes]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trading_day")
    parser.add_argument("output_directory", type=Path)
    parser.add_argument("captures", nargs="+", type=Path)
    parser.add_argument("--engine", type=Path, default=Path("target/debug/session-bars"))
    parser.add_argument("--live-output", type=Path)
    parser.add_argument("--night-date", help="Previous business date as YYYYMMDD, from the exchange calendar")
    args = parser.parse_args()
    fixture = Path(__file__).resolve().parents[3] / "docs/validation/fixtures/shfe-daily-backtest.json"
    original = json.loads(fixture.read_text())["cases"][0]
    sessions = (rb_sessions(args.trading_day, args.night_date) if args.night_date else
                [item for item in original["sessions"] if item["trading_day"] == args.trading_day])
    if len(sessions) not in (5, 6):
        parser.error("The fixture must supply the auction and four continuous sessions for this TradingDay")

    quotes = read_quotes(args.captures, args.trading_day)
    selected = []
    coverage = []
    for index, session in enumerate(sessions):
        start, end = session["start_ns"], session["end_ns"]
        rows = [(ts, quote) for ts, quote in quotes if start <= ts < end]
        selected.extend(rows)
        times = [ts for ts, _ in rows]
        max_gap = max((b - a for a, b in zip(times, times[1:])), default=0)
        auction = session.get("auction")
        coverage.append({
            **session, "snapshots": len(rows),
            "first_ns": times[0] if times else None, "last_ns": times[-1] if times else None,
            "max_gap_seconds": max_gap / SECOND,
            # This liquid contract is sampled at both sides of every session and across the interior.
            "coverage_required": auction != "morning",
            "covered": bool(times) and 0 <= times[0] - start <= 5 * SECOND
            and (index == 0 or auction == "morning"
                 or (end - 5 * SECOND <= times[-1] < end and max_gap <= 10 * SECOND)),
        })

    close_ns = sessions[-1]["end_ns"]
    final = [quote for ts, quote in quotes if ts == close_ns]
    report = {"trading_day": args.trading_day, "coverage": coverage,
              "raw_snapshot_count": len(quotes), "close_snapshots": len(final),
              "captures": [str(path) for path in args.captures]}
    cases = []
    if final:
        close = final[-1]
        prices = {key: close.get(key) for key in ("OpenPrice", "HighestPrice", "LowestPrice", "ClosePrice", "LastPrice")}
        report["front_close"] = {**prices, "Volume": close["Volume"]}
        limit = Decimal(close["UpperLimitPrice"])
        valid = all(value is not None and 0 < Decimal(value) <= limit
                    for key, value in prices.items() if key != "LastPrice")
        report["front_daily_ohlc_valid"] = valid
        if valid and all(item["covered"] for item in coverage if item["coverage_required"]):
            expected = {
                "trading_day": args.trading_day, "ts_event": close_ns, "partial": False,
                "open": prices["OpenPrice"], "high": prices["HighestPrice"],
                "low": prices["LowestPrice"], "close": prices["ClosePrice"], "volume": str(close["Volume"]),
            }
            report["right_open_last"] = {key: selected[-1][1][key] for key in ("LastPrice", "Volume")}
            cases.append({
                **original, "id": "simnow_rb2701_full_day", "sessions": sessions,
                "trade_ohlc_only": True,
                "snapshots": [quote for _, quote in selected], "expected": [expected],
                "expected_contexts": [expected_context(sessions)],
                "finish_ns": close_ns,
            })

    out = args.output_directory
    out.mkdir()
    (out / "coverage.json").write_text(json.dumps(report, indent=2) + "\n")
    if not cases:
        raise SystemExit("Full-session sample coverage or the front's closing fields are missing; see coverage.json")
    spec = out / "spec.json"
    spec.write_text(json.dumps({"origin": "simnow_first_rb2701_contemporaneous_full_day", "cases": cases}) + "\n")
    subprocess.run([args.engine, "--compare-backtest", spec, out / "engines", out / "comparison.json"], check=True)
    if args.live_output:
        live = json.loads(args.live_output.read_text())
        replay = json.loads((out / "comparison.json").read_text())["results"][0]["backtest"]
        matched = live["matched"] and all(live[key] == replay[key] for key in ("observed", "context_events"))
        (out / "live-comparison.json").write_text(json.dumps({
            "matched": matched, "live": live, "backtest": replay,
        }, indent=2) + "\n")
        if not matched:
            raise SystemExit("Wall-clock LiveNode and BacktestEngine differ; see live-comparison.json")


if __name__ == "__main__":
    main()
