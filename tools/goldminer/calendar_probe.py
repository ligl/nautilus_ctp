# /// script
# requires-python = ">=3.13,<3.14"
# dependencies = ["gm==3.0.193", "pandas", "six"]
# ///
"""Read-only GM calendar evidence. Never writes adapter configuration."""
import argparse
import json
import re
import runpy
import sys
from datetime import date, datetime, timedelta
from pathlib import Path
from zoneinfo import ZoneInfo

EXCHANGES = ("SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX")
HERE = Path(__file__).resolve().parent


def annual(rows, year):
    start = date(year, 1, 1)
    expected = [(start + timedelta(days=i)).isoformat()
                for i in range((date(year + 1, 1, 1) - start).days)]
    if sorted(r["date"] for r in rows) != expected:
        raise ValueError("missing, duplicate or unexpected civil dates")
    days = []
    for row in sorted(rows, key=lambda r: r["date"]):
        if row["trade_date"] in ("", None):
            continue
        if row["trade_date"] != row["date"]:
            raise ValueError("unexpected trade_date mapping")
        days.append(row)
    if not days:
        raise ValueError("no trading days")
    for a, b in zip(days, days[1:]):
        if a["next_trade_date"] != b["date"] or b["pre_trade_date"] != a["date"]:
            raise ValueError("inconsistent adjacent trading dates")
    return len(days)


def sessions(rows, requested):
    if sorted(r["symbol"].upper() for r in rows) != sorted(s.upper() for s in requested):
        raise ValueError("session identity or count mismatch")
    for row in rows:
        if row["exchange"] != row["symbol"].split(".")[0] or not row["time_trading"]:
            raise ValueError("exchange mismatch or empty trading session")
        for key in ("time_trading", "time_auction"):
            if not isinstance(row[key], list):
                raise ValueError("invalid phase list")
            for phase in row[key]:
                for field in ("start", "end"):
                    datetime.strptime(phase[field], "%H:%M")


def collect(api, years, out, extra=()):
    report = {}

    def query(key, call, check):
        try:
            rows = call()
        except Exception as error:
            # SDK error text can contain credentials.
            report[key] = {"error": type(error).__name__, "stage": "query"}
            return
        (out / (key + ".json")).write_text(json.dumps(rows, default=str, ensure_ascii=False))
        try:
            result = check(rows)
        except (KeyError, TypeError, ValueError, AttributeError) as error:
            report[key] = {"stage": "check", "error": str(error)}
            return
        report[key] = {"rows": len(rows)}
        if isinstance(result, int):
            report[key]["trading_days"] = result
        return result

    for ex in EXCHANGES:
        for year in years:
            query(f"{ex}-{year}", lambda: json.loads(
                api.get_trading_dates_by_year(ex, year, year).to_json(orient="records")),
                lambda rows: annual(rows, year))

        def contracts(rows):
            found = [r["symbol"] for r in rows if re.fullmatch(
                ex + r"\.[a-zA-Z]+[0-9]{3,4}", r["symbol"])]
            if not found or len(set(found)) != len(found):
                raise ValueError("missing or duplicate dated contracts")
            return sorted(found)

        symbols = query(ex + "-symbols", lambda: [
            {"symbol": row["symbol"]} for row in api.get_symbols(
                sec_type1=1040, exchanges=ex, skip_suspended=False, df=False)], contracts)
        for i in range(0, len(symbols or []), 30):
            batch = symbols[i:i + 30]
            query(f"{ex}-sessions-{i}", lambda: api.get_trading_session(batch, df=False),
                  lambda rows: sessions(rows, batch))
    for i, symbol in enumerate(extra):
        query(f"extra-{i}", lambda: api.get_trading_session(symbol, df=False),
              lambda rows: sessions(rows, [symbol]))
    (out / "summary.json").write_text(json.dumps(report, indent=2, ensure_ascii=False))
    return int(any("error" in item for item in report.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--years", type=int, nargs="+")
    parser.add_argument("--extra", nargs="+", default=[], help="additional or expired GM symbols")
    args = parser.parse_args()
    now = datetime.now(ZoneInfo("Asia/Shanghai"))
    years = args.years or [now.year - 1, now.year, now.year + 1]
    config = runpy.run_path(str(HERE / "goldminer_tool.py"))
    sys.path[:] = [p for p in sys.path if Path(p).resolve() != HERE]
    import gm.api as api
    addr = config["resolve_serv_addr"]()
    config["ensure_terminal"](addr)
    api.set_serv_addr(addr)
    api.set_token(config["load_token"]())
    out = config["default_out"]()
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    print(out, flush=True)
    return collect(api, years, out, args.extra)


if __name__ == "__main__":
    raise SystemExit(main())

