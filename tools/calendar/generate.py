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


def observations(data, exchange):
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
    return observed


def render_template(name, value):
    trading, auctions = value
    has_night = name.startswith("NIGHT_")
    if not trading or has_night != (trading[0][0].hour == 21):
        raise ValueError(f"{name}: unexpected night session")
    if has_night and trading[0][1].strftime("%H%M") != name[6:]:
        raise ValueError(f"{name}: night close changed")
    if len(auctions) != 1 + int(has_night):
        raise ValueError(f"{name}: incomplete auctions")
    lines = [f"[schedules.{name}]"]
    for label, windows, auction in [
        ("day", trading[int(has_night):], auctions[-1]),
        ("night", trading[:int(has_night)], auctions[0]),
    ]:
        if label == "night" and not has_night:
            continue
        start, end = auction
        if not windows or start >= end or end.minute not in (29, 59):
            raise ValueError(f"{name}: invalid auction")
        opening = windows[0][0]
        if (opening.hour * 60 + opening.minute) - (end.hour * 60 + end.minute) != 1:
            raise ValueError(f"{name}: unverified matching interval")
        lines += [f"{label} = [",
                  f'    {{ start = {start}, end = {end}, phase = "auction_ordering" }},',
                  f'    {{ start = {end}, end = {opening}, phase = "auction_matching" }},']
        for left, right in windows:
            offset = ", end_day_offset = 1" if right < left else ""
            lines.append(f'    {{ start = {left}, end = {right}{offset}, phase = "continuous" }},')
        lines.append("]")
    return lines + [""]


def classify(exchange, value):
    windows, _ = value
    if windows[0][0].hour == 21:
        return "NIGHT_" + windows[0][1].strftime("%H%M")
    if exchange == "CFFEX":
        close = windows[-1][1].strftime("%H%M")
        if close not in ("1500", "1515"):
            raise ValueError(f"unsupported CFFEX close {close}")
        return "INDEX_1500" if close == "1500" else "TREASURY_1515"
    return "DAY_ONLY"


def schedule_text(exchange, config, observed, year):
    lines = ["schema_version = 1", f'exchange = "{exchange}"', 'timezone = "Asia/Shanghai"', ""]
    assignments = []
    approved = set(config["products"])
    aliases = config.get("same_hours_as", {})
    if not approved or len(approved) != len(config["products"]) or approved & aliases.keys():
        raise ValueError(f"{exchange}: invalid product list")
    missing = approved - observed.keys()
    if missing:
        raise ValueError(f"{exchange}: missing {sorted(missing)}")
    groups = {}
    for product in sorted(approved):
        groups.setdefault(observed[product], []).append(product)
    for product, reference in aliases.items():
        if reference not in approved or product in observed:
            raise ValueError(f"{exchange}.{product}: review session exception")
        groups[observed[reference]].append(product)
    templates = {}
    for value, products in groups.items():
        name = classify(exchange, value)
        if name in templates:
            raise ValueError(f"{exchange}.{name}: different sessions share a name")
        templates[name] = value, products
    launches = config.get("day_session_launch", {})
    if launches.keys() - approved:
        raise ValueError(f"{exchange}: unknown launch product")

    def assign(name, products, start, end):
        if products and start < end:
            assignments.extend(["[[assignments]]", f'schedule = "{name}"',
                                f"products = {json.dumps(sorted(products))}",
                                f"valid_from = {start}", f"valid_until = {end}", ""])

    begin, end = date(year, 1, 1), date(year + 1, 1, 1)
    for name, (value, products) in sorted(templates.items()):
        lines.extend(render_template(name, value))
        assign(name, set(products) - launches.keys(), begin, end)
        for product in sorted(set(products) & launches.keys()):
            first = launches[product]
            if not begin <= first < end or not name.startswith("NIGHT_"):
                raise ValueError(f"{exchange}.{product}: invalid launch")
            # A launch starts with the day session. Other products retain their night.
            day = (value[0][1:], value[1][1:])
            if "DAY_ONLY" in templates and templates["DAY_ONLY"][0] == day:
                opening = "DAY_ONLY"
            else:
                opening = "LAUNCH_" + product
                lines.extend(render_template(opening, day))
            after = first + timedelta(days=1)
            assign(opening, [product], first, after)
            assign(name, [product], after, end)
    print(exchange, "GM", len(approved), "local", sorted(aliases),
          "unassigned", sorted(observed.keys() - approved))
    return "\n".join(lines + assignments)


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
            raw = schedule_text(ex, config, observations(data, ex), year)
            schedule = tomllib.loads(raw)
            if rules and schedule != tomllib.loads((rules / ex / "schedule.toml").read_text()):
                raise ValueError(f"{ex}: reference schedule differs")
            night = any(t.get("night") for t in schedule["schedules"].values())
            text = annual(ex, year, data[f"{ex}-{year}"], set(config["without_night"]), night)
            for product, first in config.get("day_session_launch", {}).items():
                if first not in {r["date"] for r in tomllib.loads(text)["days"]}:
                    raise ValueError(f"{ex}.{product}: launch outside trading days")
            folder = root / ex
            folder.mkdir(parents=True)
            (folder / "schedule.toml").write_text(raw)
            (folder / f"{year}.toml").write_text(text)
        root.rename(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--rules", type=Path, help="optional reference schedule directory")
    parser.add_argument("--policy", required=True, type=Path)
    parser.add_argument("--year", required=True, type=int)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    generate(args.source, args.rules, args.year, args.output, args.policy)
    print("Candidate only. Rust validation required before publication.")


if __name__ == "__main__":
    main()
