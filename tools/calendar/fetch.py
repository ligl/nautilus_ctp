# /// script
# requires-python = ">=3.13,<3.14"
# dependencies = ["gm==3.0.193", "pandas", "six"]
# ///
"""Read-only standalone GM export for generate.py."""
import argparse
import json
import os
import re
import stat
import tarfile
import tomllib
from datetime import date, datetime
from zoneinfo import ZoneInfo
from pathlib import Path
from tempfile import TemporaryDirectory

from generate import EXCHANGES, annual, observations, schedule_text


def market_date(value):
    if isinstance(value, datetime):
        if value.tzinfo is not None:
            value = value.astimezone(ZoneInfo("Asia/Shanghai"))
        return value.date()
    return date.fromisoformat(str(value))


def select_contracts(records, ex, wanted, year):
    """Use inclusive listing/last-trade bounds, never the digits in the name."""
    selected = {}
    for record in records:
        symbol = record["symbol"]
        match = re.fullmatch(ex + r"\.([A-Za-z-]+)[0-9]{3,4}", symbol)
        if not match or match[1].upper() not in wanted:
            continue
        try:
            first = market_date(record["listed_date"])
            last = market_date(record["delisted_date"])
            if first > last:
                raise ValueError
        except (KeyError, TypeError, ValueError):
            print(ex, "invalid listing dates", symbol, flush=True)
            raise ValueError("missing or reversed listing dates") from None
        if first.year <= year <= last.year:
            if symbol.upper() in selected:
                raise ValueError("ambiguous contract identity")
            selected[symbol.upper()] = dict(symbol=symbol, listed_date=str(first),
                                            delisted_date=str(last))
    return sorted(selected.values(), key=lambda r: r["symbol"])


def query_batch(api, batch):
    expected = {s.upper(): s for s in batch}
    rows = list(api.get_trading_session(batch, df=False))
    missing = expected.keys() - {r["symbol"].upper() for r in rows}
    diagnostics = []
    for key in sorted(missing):
        symbol = expected[key]
        try:
            single = list(api.get_trading_session(symbol, df=False))
        except Exception as exc:
            single = []
            status = type(exc).__name__
        else:
            status = "returned" if single else "empty"
        if single and (len(single) != 1 or single[0]["symbol"].upper() != key):
            raise ValueError("unexpected single-contract response")
        rows.extend(single)
        diagnostics.append(dict(symbol=symbol, single=status))
        print(symbol, "missing in batch, single query:", status, flush=True)
    if any(r["symbol"].upper() not in expected for r in rows):
        raise ValueError("unexpected session symbol")
    return rows, diagnostics


def collect(api, policy, folder):
    year = policy["year"]
    for ex in EXCHANGES:
        config = policy[ex]
        days = json.loads(api.get_trading_dates_by_year(ex, year, year).to_json(orient="records"))
        annual(ex, year, days, set(config["without_night"]), True)
        records = api.get_symbols(sec_type1=1040, exchanges=ex, skip_suspended=False, df=False)
        wanted = set(config["products"]) | set(config.get("same_hours_as", {}))
        selected = select_contracts(records, ex, wanted, year)
        contracts = [r["symbol"] for r in selected]
        print(ex, year, "overlapping contracts", len(contracts), flush=True)
        data = {f"{ex}-{year}": days, ex + "-symbols": selected, ex + "-retry": []}
        for i in range(0, len(contracts), 30):
            rows, diagnostics = query_batch(api, contracts[i:i+30])
            data[ex + "-retry"].extend(diagnostics)
            data[f"{ex}-sessions-{i}"] = rows
        schedule_text(ex, config, observations(data, ex), year)
        for key, rows in data.items():
            (folder / (key + ".json")).write_text(json.dumps(rows, ensure_ascii=False))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--policy", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    policy = tomllib.loads(args.policy.read_text())
    with os.fdopen(os.open(args.config, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        st = os.fstat(stream.fileno())
        if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid() or st.st_mode & 0o077:
            raise SystemExit("Use an owner-only GM configuration file (0600)")
        settings = tomllib.load(stream)
    import gm.api as api
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        try:
            api.set_serv_addr(settings["serv_addr"])
            api.set_token(settings["token"])
            collect(api, policy, folder)
        except Exception as exc:
            raise SystemExit(f"GM collection failed: {type(exc).__name__}") from None
        with tarfile.open(args.output, "x:gz") as archive:
            for file in sorted(folder.iterdir()):
                archive.add(file, arcname=file.name)


if __name__ == "__main__":
    main()
