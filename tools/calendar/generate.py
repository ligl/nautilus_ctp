"""Produce one year of candidate TOML from GM evidence and reviewed market rules."""
import argparse
import json
import re
import tarfile
import tomllib
from datetime import date, datetime, timedelta
from pathlib import Path
from tempfile import TemporaryDirectory

EXCHANGES = ("SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX")


def evidence(path):
    data = {}
    with tarfile.open(path, "r:gz") as archive:
        for member in archive:
            if not member.isfile():
                continue
            key = Path(member.name).stem
            if key in data:
                raise ValueError(f"duplicate evidence: {key}")
            data[key] = json.load(archive.extractfile(member))
    return data


def annual(exchange, year, rows, closures, night):
    start, end = date(year, 1, 1), date(year, 12, 31)
    rows = sorted(rows, key=lambda r: r["date"])
    if len(rows) != (end - start).days + 1:
        raise ValueError(f"{exchange} {year}: incomplete civil year")
    days = []
    for i, row in enumerate(rows):
        day = start + timedelta(days=i)
        if row["date"] != str(day) or row["trade_date"] not in ("", str(day)):
            raise ValueError(f"{exchange}: invalid calendar at {day}")
        if row["trade_date"]:
            days.append(row)
    if not days or not closures <= {date.fromisoformat(r["date"]) for r in days}:
        raise ValueError(f"{exchange}: empty calendar or invalid no-night dates")
    lines = ["schema_version = 1", f'exchange = "{exchange}"',
             f"coverage_start = {start}", f"coverage_end = {end}", "", "days = ["]
    for i, row in enumerate(days):
        day = date.fromisoformat(row["date"])
        prior = date.fromisoformat(row["pre_trade_date"])
        if prior >= day or (not i and prior >= start) or (i and (
                str(prior) != days[i-1]["date"] or days[i-1]["next_trade_date"] != str(day))):
            raise ValueError(f"{exchange}: inconsistent date links at {day}")
        anchor = f", night = {prior}" if night and day not in closures else ""
        lines.append(f"    {{ date = {day}{anchor} }},")
    return "\n".join(lines + ["]", ""])


def signature(row):
    def clock(value):
        return datetime.strptime(value, "%H:%M").time()
    return tuple(tuple((clock(p["start"]), clock(p["end"])) for p in row[field])
                 for field in ("time_trading", "time_auction"))


def check_sessions(data, exchange, schedule, year, exceptions):
    observed = {}
    requested = {x["symbol"].upper() for x in data[exchange + "-symbols"]}
    seen = set()
    for key, rows in data.items():
        if not key.startswith(exchange + "-sessions-"):
            continue
        for row in rows:
            sym = row["symbol"].upper()
            match = re.fullmatch(exchange + r"\.([A-Z-]+)[0-9]{3,4}", sym)
            if not match or row["exchange"] != exchange or sym not in requested or sym in seen:
                raise ValueError(f"unexpected or repeated session: {sym}")
            seen.add(sym)
            product = match[1]
            value = signature(row)
            if not value[0] or observed.setdefault(product, value) != value:
                raise ValueError(f"missing or conflicting sessions: {sym}")
    approved = set()
    for rule in schedule["assignments"]:
        if rule["valid_from"] >= date(year+1, 1, 1) or rule["valid_until"] <= date(year, 1, 1):
            continue
        template = schedule["schedules"][rule["schedule"]]
        phases = template.get("night", []) + template["day"]
        expected = tuple(tuple((p["start"], p["end"]) for p in phases if p["phase"] == phase)
                         for phase in ("continuous", "auction_ordering"))
        for product in rule["products"]:
            approved.add(product)
            if product not in observed and product in exceptions:
                continue
            if observed.get(product) != expected:
                raise ValueError(f"{exchange}.{product}: absent or different GM sessions")
    if not approved or exceptions - (approved - observed.keys()):
        raise ValueError(f"{exchange}: no applicable assignments or stale exceptions")
    print(exchange, "matched", len(approved & observed.keys()), "local only", sorted(exceptions),
          "GM only", sorted(observed.keys() - approved))


def generate(source, rules, year, out, policy_path):
    data = evidence(source)
    policy = tomllib.loads(policy_path.read_text())
    if policy["year"] != year:
        raise ValueError("policy year mismatch")
    if out.exists():
        raise FileExistsError(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out.parent) as tmp:
        root = Path(tmp) / "candidate"
        for ex in EXCHANGES:
            config = policy[ex]
            raw = (rules / ex / "schedule.toml").read_bytes()
            schedule = tomllib.loads(raw.decode())
            if schedule["exchange"] != ex or schedule["schema_version"] != 1:
                raise ValueError(f"unexpected schedule for {ex}")
            night = any(t.get("night") for t in schedule["schedules"].values())
            text = annual(ex, year, data[f"{ex}-{year}"], set(config["without_night"]), night)
            check_sessions(data, ex, schedule, year, set(config.get("local_only", [])))
            folder = root / ex
            folder.mkdir(parents=True)
            (folder / "schedule.toml").write_bytes(raw)
            (folder / f"{year}.toml").write_text(text)
        root.rename(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--rules", required=True, type=Path)
    parser.add_argument("--policy", required=True, type=Path)
    parser.add_argument("--year", required=True, type=int)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    generate(args.source, args.rules, args.year, args.output, args.policy)
    print("Candidate only. Rust validation required before publication.")


if __name__ == "__main__":
    main()
