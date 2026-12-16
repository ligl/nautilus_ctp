"""Maintain SHFE planned trading dates outside the adapter (Python 3.11+, Linux)."""

import argparse
import difflib
import fcntl
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib
import unicodedata
from datetime import date, datetime, timedelta
from html.parser import HTMLParser
from pathlib import Path
from urllib.request import urlopen
from zoneinfo import ZoneInfo


SOURCE = "https://www.shfe.com.cn/services/calenderandholidays/holiday/"
DAY = timedelta(days=1)
HOLIDAYS = {"元旦", "春节", "清明节", "劳动节", "端午节", "中秋节", "国庆节"}
CHINESE_DATE = r"(?:\d{4}年)?\d{1,2}月\d{1,2}日(?:\(星期[一二三四五六日天]\))?"
CLAUSE = re.compile(
    rf"[一二三四五六七八九十]+、(?P<holiday>[\w、]+):"
    rf"(?P<start>{CHINESE_DATE})(?:至(?P<end>{CHINESE_DATE}))?休市,"
    rf"(?P<reopen>{CHINESE_DATE})起照常开市。"
    rf"(?P<weekends>(?:{CHINESE_DATE}(?:、{CHINESE_DATE})*为周末休市。)*)"
    rf"(?P<cancel>{CHINESE_DATE})晚上不进行夜盘交易。"
)


class HolidayPage(HTMLParser):
    """Extract the published title and copies of the rich-text article."""

    def __init__(self):
        super().__init__()
        self.titles = []
        self.articles = []
        self.depth = 0
        self.parts = None

    def handle_starttag(self, tag, attrs):
        if tag != "div":
            return
        classes = dict(attrs).get("class", "").split()
        if self.depth:
            self.depth += 1
        elif {"article_title", "m_content_tt", "TRS_Editor"}.intersection(classes):
            self.depth = 1
            self.parts = []
            self.destination = self.articles if "TRS_Editor" in classes else self.titles

    def handle_endtag(self, tag):
        if tag == "div" and self.depth:
            self.depth -= 1
            if self.depth == 0:
                text = unicodedata.normalize("NFKC", "".join(self.parts))
                self.destination.append(re.sub(r"\s+", "", text))
                self.parts = None

    def handle_data(self, data):
        if self.depth:
            self.parts.append(data)


def chinese_date(text, year):
    match = re.fullmatch(
        r"(?:(\d{4})年)?(\d{1,2})月(\d{1,2})日(?:\(星期([一二三四五六日天])\))?", text
    )
    explicit_year, month, day, weekday = match.groups()
    result = date(int(explicit_year or year), int(month), int(day))
    if weekday and "一二三四五六日"[result.weekday()] != weekday.replace("天", "日"):
        raise ValueError(f"weekday disagrees with {result} in the SHFE notice")
    return result


def dates(start, end):
    for offset in range((end - start).days + 1):
        yield start + offset * DAY


def collect(year, html):
    page = HolidayPage()
    page.feed(html)
    if f"{year}年休市安排" not in page.titles:
        raise ValueError(f"SHFE has no readable {year} annual notice at {SOURCE}")
    articles = {value for value in page.articles if "元旦" in value and "春节" in value}
    if len(articles) != 1:
        raise ValueError("SHFE annual notice missing or inconsistent across page copies")
    article = articles.pop()

    start, end = date(year, 1, 1), date(year, 12, 31)
    holidays, closed, cancellations = set(), set(), {}
    offset = 0
    for clause in CLAUSE.finditer(article):
        if clause.start() != offset:
            break
        offset = clause.end()
        names = set(clause["holiday"].split("、"))
        if names & holidays:
            raise ValueError("SHFE annual notice repeats a holiday")
        holidays.update(names)
        first = chinese_date(clause["start"], year)
        last = chinese_date(clause["end"] or clause["start"], year)
        reopen = chinese_date(clause["reopen"], year)
        cancel = chinese_date(clause["cancel"], year)
        if not start <= first <= last < reopen <= end or cancel >= first:
            raise ValueError(f"inconsistent SHFE holiday dates for {clause['holiday']}")
        interval = set(dates(first, last))
        if interval & closed or reopen in cancellations or cancel in cancellations.values():
            raise ValueError(f"duplicate or overlapping SHFE holiday facts for {clause['holiday']}")
        closed.update(interval)
        cancellations[reopen] = cancel
        for text in re.findall(CHINESE_DATE, clause["weekends"]):
            weekend = chinese_date(text, year)
            if weekend.year != year or weekend.weekday() < 5:
                raise ValueError(f"announced weekend closure is not a weekend of {year}: {weekend}")
    if offset != len(article) or holidays != HOLIDAYS:
        raise ValueError("SHFE annual notice contains missing or unrecognized provisions")
    opens = [day for day in dates(start, end) if day.weekday() < 5 and day not in closed]
    prior = cancellations.get(opens[0])
    if prior is None or prior.year != year - 1:
        raise ValueError("SHFE notice does not establish the first trading day's night boundary")
    if cancellations.keys() - set(opens):
        raise ValueError("SHFE reopening date is not an open date")
    rows = []
    for day in opens:
        cancelled = cancellations.get(day)
        if cancelled is not None and cancelled != prior:
            raise ValueError(f"night cancellation {cancelled} does not precede reopening {day}")
        night = "" if cancelled else f", night = {prior}"
        rows.append(f"    {{ date = {day}{night} }},")
        prior = day
    return (
        f"# Source: {SOURCE}\n"
        f'schema_version = 1\nexchange = "SHFE"\ncoverage_start = {start}\ncoverage_end = {end}\n\n'
        + "days = [\n" + "\n".join(rows) + "\n]\n"
    )


def check(cli, root, *coverage):
    command = [cli, "--root", str(root), "check"]
    if coverage:
        command.extend(["--coverage", *map(str, coverage)])
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    return result.returncode == 0, (result.stderr or result.stdout).strip()


def publish(candidate, root, cli, source, apply):
    """Validate a copy of the calendar root and atomically replace one SHFE file."""
    if candidate.name != "schedule.toml" and not re.fullmatch(r"[0-9]{4}\.toml", candidate.name):
        raise ValueError("candidate must be named YYYY.toml or schedule.toml")
    if not source.strip() or len(source.splitlines()) != 1:
        raise ValueError("supply a single-line source URL or exchange notice reference")
    target = root / "SHFE" / candidate.name
    candidate_text = candidate.read_text(encoding="utf-8")
    if candidate_text.startswith("# Source: "):
        candidate_text = candidate_text.split("\n", 1)[1]
    revised = f"# Source: {source}\n{candidate_text}"
    if not (target.parent / "schedule.toml").is_file():
        raise ValueError(f"missing {target.parent / 'schedule.toml'}")
    if candidate.resolve() == target.resolve():
        raise ValueError("stage edits in a separate directory before validating a publication")
    # Serialize cooperating publishers without creating a lock file alongside the facts.
    root_fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(root_fd, fcntl.LOCK_EX)
        current = target.read_text(encoding="utf-8") if target.exists() else ""
        with tempfile.TemporaryDirectory(prefix="ctp-calendar-check-") as directory:
            staged_root = Path(directory) / "calendar"
            shutil.copytree(root, staged_root)
            staged_file = staged_root / "SHFE" / target.name
            staged_file.write_text(revised, encoding="utf-8")
            valid, message = check(cli, staged_root)
            if not valid:
                raise ValueError(message)
        if current and tomllib.loads(current) == tomllib.loads(revised):
            print(f"{target} has identical calendar facts")
            return
        sys.stdout.writelines(difflib.unified_diff(
            current.splitlines(keepends=True), revised.splitlines(keepends=True),
            fromfile=str(target), tofile=str(candidate),
        ))
        if not apply:
            return
        with tempfile.NamedTemporaryFile(dir=target.parent, suffix=".tmp", delete=False) as temporary:
            staged = Path(temporary.name)
            try:
                os.fchmod(temporary.fileno(), stat.S_IMODE(target.stat().st_mode) if target.exists() else 0o644)
                temporary.write(revised.encode("utf-8"))
                temporary.flush()
                os.fsync(temporary.fileno())
                temporary.close()
                os.replace(staged, target)
            finally:
                staged.unlink(missing_ok=True)
        parent_fd = os.open(target.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(parent_fd)
        finally:
            os.close(parent_fd)
        print(f"Published {target}")
    finally:
        os.close(root_fd)


def coverage(root, cli, product, as_of, warn_days):
    valid, message = check(cli, root)
    if not valid:
        raise ValueError(message)
    ends = []
    for annual in (root / "SHFE").glob("[0-9][0-9][0-9][0-9].toml"):
        with annual.open("rb") as file:
            ends.append(tomllib.load(file)["coverage_end"])
    valid, message = check(cli, root, "SHFE", product, as_of, as_of)
    if not valid:
        raise ValueError(f"{product} has no verified coverage on {as_of}: {message}")
    low, high = as_of, max(ends)
    while low < high:
        middle = low + ((high - low).days + 1) // 2 * DAY
        valid, message = check(cli, root, "SHFE", product, as_of, middle)
        if valid:
            low = middle
        elif "outside known calendar coverage" not in message:
            raise ValueError(message)
        else:
            high = middle - DAY
    remaining = (low - as_of).days
    print(f"SHFE {product}: verified natural dates {as_of} through {low}, {remaining} days remaining")
    if remaining < warn_days:
        print(f"SHFE {product}: coverage is below {warn_days} days", file=sys.stderr)
        return 1
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    fetch = commands.add_parser("collect", help="collect annual SHFE dates into a candidate")
    fetch.add_argument("year", type=int)
    fetch.add_argument("--output-dir", type=Path, required=True)
    fetch.add_argument("--html", type=Path, help="read a saved copy of the annual page")
    release = commands.add_parser("publish", help="validate and review a candidate, then apply on request")
    release.add_argument("candidate", type=Path)
    release.add_argument("--source", required=True)
    release.add_argument("--apply", action="store_true")
    status = commands.add_parser("status", help="report remaining uninterrupted product coverage")
    status.add_argument("product")
    status.add_argument("--as-of", type=date.fromisoformat)
    status.add_argument("--warn-days", type=int, default=14)
    for command in (release, status):
        command.add_argument("--root", type=Path, required=True)
        command.add_argument("--validator", type=Path, default=Path("target/debug/ctp-calendar"))
    args = parser.parse_args()

    try:
        if args.command == "collect":
            if (args.output_dir / "schedule.toml").exists():
                raise ValueError("collect into a staging directory outside the published exchange directory")
            if args.html:
                html = args.html.read_text(encoding="utf-8")
            else:
                with urlopen(SOURCE, timeout=15) as response:
                    html = response.read(1_000_001)
                if len(html) > 1_000_000:
                    raise ValueError("SHFE annual page exceeds the supported response size")
                html = html.decode("utf-8")
            candidate = collect(args.year, html)
            args.output_dir.mkdir(parents=True, exist_ok=True)
            output = args.output_dir / f"{args.year:04}.toml"
            with output.open("x", encoding="utf-8") as file:
                file.write(candidate)
            print(output)
        elif args.command == "publish":
            publish(args.candidate, args.root, args.validator, args.source, args.apply)
        else:
            today = args.as_of or datetime.now(ZoneInfo("Asia/Shanghai")).date()
            return coverage(args.root, args.validator, args.product, today, args.warn_days)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
