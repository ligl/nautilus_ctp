"""Generate planned calendar TOML from Goldminer evidence."""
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


def regular_night(prior, day):
    """Infer the regular night anchor; exceptional closures require correction."""
    cursor = prior + timedelta(days=1)
    while cursor < day:
        if cursor.weekday() < 5:
            return None
        cursor += timedelta(days=1)
    return prior


def annual(exchange, year, rows, night):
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
    if not days:
        raise ValueError(f"{exchange}: empty calendar")
    lines = ["schema_version = 1", f'exchange = "{exchange}"',
             f"coverage_start = {start}", f"coverage_end = {end}", "", "days = ["]
    for i, row in enumerate(days):
        day = date.fromisoformat(row["date"])
        prior = date.fromisoformat(row["pre_trade_date"])
        if prior >= day or (not i and prior >= start) or (i and (
                str(prior) != days[i-1]["date"] or days[i-1]["next_trade_date"] != str(day))):
            raise ValueError(f"{exchange}: inconsistent date links at {day}")
        night_date = regular_night(prior, day) if night else None
        anchor = f", night = {night_date}" if night_date is not None else ""
        lines.append(f"    {{ date = {day}{anchor} }},")
    return "\n".join(lines + ["]", ""])


def signature(row):
    def clock(value):
        return datetime.strptime(value, "%H:%M").time()
    return tuple(tuple((clock(p["start"]), clock(p["end"])) for p in row[field])
                 for field in ("time_trading", "time_auction"))


def observations(data, exchange, as_of=None, pending=None):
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
    required = {re.sub(r"[0-9]+$", "", symbol.split(".")[1]) for symbol in requested
                if re.fullmatch(exchange + r"\.[A-Z-]+[0-9]{3,4}", symbol)}
    missing = required - observed.keys()
    for product in sorted(missing):
        contracts = [r for r in data[exchange + "-symbols"]
                     if re.fullmatch(exchange + r"\." + re.escape(product) + r"[0-9]{3,4}",
                                     r["symbol"].upper())]
        if as_of is not None and pending is not None and all(
                date.fromisoformat(r["listed_date"]) > as_of for r in contracts):
            pending.append(dict(exchange=exchange, product=product,
                                listed_date=min(r["listed_date"] for r in contracts),
                                reason="not_yet_listed"))
        else:
            raise ValueError(f"{exchange}: missing sessions for {product}")
    return observed


def render_template(name, value):
    trading, auctions = value
    has_night = bool(trading and trading[0][0].hour == 21)
    if not trading:
        raise ValueError(f"{name}: unexpected night session")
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


def next_trading_day(day, days):
    """Return the first strictly later trading day, or raise when none exists."""
    for candidate in days:
        if candidate > day:
            return candidate
    raise ValueError(f"no trading day after {day}")


def coverage(records, exchange, year):
    """Union real contract lifetimes, clipped to the half-open civil year."""
    begin, end = date(year, 1, 1), date(year + 1, 1, 1)
    groups = {}
    for row in records:
        match = re.fullmatch(exchange + r"\.([A-Z-]+)[0-9]{3,4}", row["symbol"].upper())
        if not match:
            raise ValueError("unexpected contract in annual evidence")
        first = date.fromisoformat(row["listed_date"])
        last = date.fromisoformat(row["delisted_date"])
        if first > last or first >= end or last < begin:
            raise ValueError("invalid annual contract lifetime")
        groups.setdefault(match[1], []).append(
            (max(begin, first), min(end, last + timedelta(days=1))))
    for product, intervals in groups.items():
        merged = []
        for left, right in sorted(intervals):
            if merged and left <= merged[-1][1]:
                merged[-1] = (merged[-1][0], max(right, merged[-1][1]))
            else:
                merged.append((left, right))
        groups[product] = merged
    return groups


def schedule_text(exchange, observed, year, lifetimes=None, trading_days=None):
    lines = ["schema_version = 1", f'exchange = "{exchange}"', 'timezone = "Asia/Shanghai"', ""]
    assignments = []
    products_found = set(observed)
    if not products_found:
        raise ValueError(f"{exchange}: missing sessions")
    groups = {}
    for product in sorted(products_found):
        groups.setdefault(observed[product], []).append(product)
    templates = {}
    for value, products in groups.items():
        name = classify(exchange, value)
        if name in templates:
            raise ValueError(f"{exchange}.{name}: different sessions share a name")
        templates[name] = value, products

    begin, end = date(year, 1, 1), date(year + 1, 1, 1)

    def ranges(product):
        return [(begin, end)] if lifetimes is None else lifetimes[product]

    # A night-session product cannot trade a night session before its listing day.
    # Where its coverage starts inside the year, the first trading day is day-only
    # and its night template begins on the next trading day.
    launches = {}
    for name, (value, products) in sorted(templates.items()):
        if not name.startswith("NIGHT_"):
            continue
        for product in products:
            first = min((left for left, _ in ranges(product) if begin < left < end), default=None)
            if first is None:
                continue
            if trading_days is None:
                raise ValueError(f"{exchange}.{product}: day-session launch needs trading days")
            day_value = (value[0][1:], value[1][1:])
            day_name = next((n for n, (v, _) in templates.items() if v == day_value), None)
            if day_name is None:
                day_name = "LAUNCH_" + product
                templates[day_name] = (day_value, [])
            after = next_trading_day(first, trading_days)
            launches[product] = (name, day_name, first, after)

    def assign(name, products, start, end):
        if products and start < end:
            assignments.extend(["[[assignments]]", f'schedule = "{name}"',
                                f"products = {json.dumps(sorted(products))}",
                                f"valid_from = {start}", f"valid_until = {end}", ""])

    launch_products = set(launches)
    for name, (value, products) in sorted(templates.items()):
        lines.extend(render_template(name, value))
        intervals = {}
        for product in sorted(products):
            if product in launch_products:
                continue
            for bounds in ranges(product):
                intervals.setdefault(bounds, []).append(product)
        for (left, right), members in sorted(intervals.items()):
            assign(name, members, left, right)

    for product, (night_name, day_name, first, after) in sorted(launches.items()):
        assign(day_name, [product], first, after)
        for left, right in ranges(product):
            if left <= first < right:
                assign(night_name, [product], max(left, after), right)
            else:
                assign(night_name, [product], left, right)
    return "\n".join(lines + assignments)


def generate(data, year, out):
    if data["metadata"].get("year", year) != year:
        raise ValueError("archive year mismatch")
    if out.exists():
        raise FileExistsError(out)
    as_of = date.fromisoformat(data["metadata"]["as_of"])
    pending = []
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out.parent) as tmp:
        root = Path(tmp) / "candidate"
        for ex in EXCHANGES:
            trading_days = [date.fromisoformat(r["date"]) for r in data[f"{ex}-{year}"]
                            if r["trade_date"]]
            raw = schedule_text(ex, observations(data, ex, as_of, pending), year,
                                coverage(data[ex + "-symbols"], ex, year), trading_days)
            schedule = tomllib.loads(raw)
            night = any(t.get("night") for t in schedule["schedules"].values())
            text = annual(ex, year, data[f"{ex}-{year}"], night)
            folder = root / ex
            folder.mkdir(parents=True)
            (folder / "schedule.toml").write_text(raw)
            (folder / f"{year}.toml").write_text(text)
        (root / "generation-report.json").write_text(json.dumps(
            dict(as_of=str(as_of), year=year, pending=pending),
            indent=2, sort_keys=True) + "\n")
        root.rename(out)
    for item in pending:
        print("Pending listing:", item["exchange"], item["product"], item["listed_date"])
