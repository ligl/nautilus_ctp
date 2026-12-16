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
from pathlib import Path
from tempfile import TemporaryDirectory

from generate import EXCHANGES, annual, observations, schedule_text


def collect(api, policy, folder):
    year = policy["year"]
    for ex in EXCHANGES:
        config = policy[ex]
        days = json.loads(api.get_trading_dates_by_year(ex, year, year).to_json(orient="records"))
        annual(ex, year, days, set(config["without_night"]), True)
        symbols = sorted(r["symbol"] for r in api.get_symbols(
            sec_type1=1040, exchanges=ex, skip_suspended=False, df=False))
        wanted = set(config["products"]) | set(config.get("same_hours_as", {}))
        contracts = []
        print(ex, "checking approved products", flush=True)
        for symbol in symbols:
            match = re.fullmatch(ex + r"\.([A-Za-z-]+)[0-9]{3,4}", symbol)
            if match and match[1].upper() in wanted:
                contracts.append(symbol)
        data = {f"{ex}-{year}": days, ex + "-symbols": [{"symbol": s} for s in symbols]}
        for i in range(0, len(contracts), 30):
            batch = contracts[i:i+30]
            expected = {s.upper() for s in batch}
            rows = api.get_trading_session(batch, df=False)
            if any(r["symbol"].upper() not in expected for r in rows):
                raise ValueError(f"{ex}: unexpected session symbol")
            missing = expected - {r["symbol"].upper() for r in rows}
            if missing:
                print(ex, "missing contracts", sorted(missing), flush=True)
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
