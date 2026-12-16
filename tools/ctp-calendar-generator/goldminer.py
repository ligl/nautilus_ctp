"""Goldminer SDK access for six exchanges."""
import json
import os
import re
import stat
import tomllib
from datetime import date, datetime
from zoneinfo import ZoneInfo

from generate import EXCHANGES, annual


def market_date(value):
    if isinstance(value, datetime):
        if value.tzinfo is not None:
            value = value.astimezone(ZoneInfo("Asia/Shanghai"))
        return value.date()
    return date.fromisoformat(str(value))


def select_contracts(records, ex, year):
    """Use inclusive listing/last-trade bounds, never the digits in the name."""
    selected = {}
    for record in records:
        symbol = record["symbol"]
        match = re.fullmatch(ex + r"\.([A-Za-z-]+)[0-9]{3,4}", symbol)
        if not match:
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


def collect(api, year):
    """Collect GM facts without applying a calendar policy."""
    result = {"metadata": {"as_of": str(datetime.now(ZoneInfo("Asia/Shanghai")).date()),
                           "year": year, "session_scope": "undated"}}
    for ex in EXCHANGES:
        days = json.loads(api.get_trading_dates_by_year(ex, year, year).to_json(orient="records"))
        annual(ex, year, days, set(), False)
        records = api.get_symbol_infos(sec_type1=1040, exchanges=ex, df=False)
        selected = select_contracts(records, ex, year)
        contracts = [r["symbol"] for r in selected]
        print(ex, year, "overlapping contracts", len(contracts), flush=True)
        data = {f"{ex}-{year}": days, ex + "-symbols": selected, ex + "-retry": []}
        for i in range(0, len(contracts), 30):
            rows, diagnostics = query_batch(api, contracts[i:i+30])
            data[ex + "-retry"].extend(diagnostics)
            data[f"{ex}-sessions-{i}"] = rows
        result.update(data)
    return result


def download(config, year):
    with os.fdopen(os.open(config, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        st = os.fstat(stream.fileno())
        if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid() or st.st_mode & 0o077:
            raise SystemExit("Use an owner-only GM configuration file (0600)")
        settings = tomllib.load(stream)
    import gm.api as api
    try:
        api.set_serv_addr(settings["serv_addr"])
        api.set_token(settings["token"])
        return collect(api, year)
    except Exception as exc:
        status = getattr(exc, "status", None)
        detail = f" (status={status})" if isinstance(status, int) else ""
        raise SystemExit(f"GM collection failed: {type(exc).__name__}{detail}") from None
