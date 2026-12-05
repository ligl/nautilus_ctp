"""Offline tests for the SHFE maintenance entry point."""

import contextlib
import io
import tempfile
import tomllib
import unittest
from datetime import date
from pathlib import Path

from shfe import collect, coverage, publish


REPO = Path(__file__).resolve().parents[2]
VALIDATOR = REPO / "target/debug/ctp-calendar"

# Construct a page using the observed markup conventions and the independent
# source dates. The inputs exercise a duplicated desktop/mobile article.
PROVISIONS = [
    ("元旦", "1月1日", "1月3日", "1月5日", "2025年12月31日"),
    ("春节", "2月15日", "2月23日", "2月24日", "2月13日"),
    ("清明节", "4月4日", "4月6日", "4月7日", "4月3日"),
    ("劳动节", "5月1日", "5月5日", "5月6日", "4月30日"),
    ("端午节", "6月19日", "6月21日", "6月22日", "6月18日"),
    ("中秋节", "9月25日", "9月27日", "9月28日", "9月24日"),
    ("国庆节", "10月1日", "10月7日", "10月8日", "9月30日"),
]


def sample_page():
    clauses = [
        f"<div>{index}、{name}：{start}至{end}休市，{reopen}起照常开市。"
        f"{'10月10日为周末休市。' if name == '国庆节' else ''}"
        f"{cancel}晚上不进行夜盘交易。&nbsp;</div>"
        for index, (name, start, end, reopen, cancel) in zip("一二三四五六七", PROVISIONS)
    ]
    content = '<div class="TRS_Editor">' + "".join(clauses) + "</div>"
    return '<div class="article_title">2026年休市安排</div>' + content * 2


class CollectionTest(unittest.TestCase):
    def test_expands_trading_dates_and_nights(self):
        actual = tomllib.loads(collect(2026, sample_page()))
        days = {row["date"]: row.get("night") for row in actual["days"]}
        self.assertEqual(len(days), 242)
        self.assertEqual(sum(night is not None for night in days.values()), 235)
        self.assertNotIn(date(2026, 10, 10), days)
        self.assertIsNone(days[date(2026, 10, 8)])
        self.assertEqual(days[date(2026, 10, 12)], date(2026, 10, 9))

    def test_missing_year_and_changed_notice_fail_closed(self):
        with self.assertRaisesRegex(ValueError, "no readable 2027"):
            collect(2027, sample_page())
        with self.assertRaisesRegex(ValueError, "unrecognized provisions"):
            collect(2026, sample_page().replace("2月13日晚上不进行夜盘交易。", ""))
        with self.assertRaisesRegex(ValueError, "weekday disagrees"):
            collect(2026, sample_page().replace("9月24日", "9月24日（星期五）"))
        with self.assertRaisesRegex(ValueError, "inconsistent across page copies"):
            collect(2026, sample_page().replace("1月5日", "1月6日", 1))


@unittest.skipUnless(VALIDATOR.is_file(), "build ctp-calendar for publication tests")
class PublicationTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.root = self.directory / "calendar"
        exchange = self.root / "SHFE"
        exchange.mkdir(parents=True)
        schedule = REPO / "test_data/trading-calendar/SHFE/schedule.toml"
        (exchange / "schedule.toml").write_text(schedule.read_text())
        (exchange / "2026.toml").write_text(
            'schema_version = 1\nexchange = "SHFE"\n'
            "coverage_start = 2026-12-28\ncoverage_end = 2026-12-31\n"
            "days = [{ date = 2026-12-28 }, { date = 2026-12-29, night = 2026-12-28 },"
            " { date = 2026-12-30, night = 2026-12-29 }, { date = 2026-12-31, night = 2026-12-30 }]\n"
        )
        self.candidate = self.directory / "2027.toml"
        self.target = self.root / "SHFE/2027.toml"
        self.text = (
            'schema_version = 1\nexchange = "SHFE"\n'
            "coverage_start = 2027-01-01\ncoverage_end = 2027-01-05\n"
            "days = [{ date = 2027-01-04 }, { date = 2027-01-05, night = 2027-01-04 }]\n"
        )

    def test_invalid_facts_keep_previous_annual_file(self):
        self.target.write_text(self.text)
        self.candidate.write_text(self.text.replace(
            "{ date = 2027-01-04 }", "{ date = 2027-01-04, night = 2026-12-27 }"
        ))
        with self.assertRaisesRegex(ValueError, "skips known trading day"):
            publish(self.candidate, self.root, VALIDATOR, "test notice", True)
        self.assertEqual(self.target.read_text(), self.text)

    def test_dry_run_and_atomic_cross_year_publication(self):
        self.candidate.write_text(self.text)
        with contextlib.redirect_stdout(io.StringIO()):
            publish(self.candidate, self.root, VALIDATOR, "test notice", False)
        self.assertFalse(self.target.exists())
        with self.assertRaisesRegex(ValueError, "no verified coverage"):
            coverage(self.root, VALIDATOR, "RB", date(2026, 12, 31), 0)

        output = io.StringIO()
        schedule = self.directory / "schedule.toml"
        schedule.write_text((self.root / "SHFE/schedule.toml").read_text().replace(
            "2027-01-01", "2027-02-01"
        ))
        with contextlib.redirect_stdout(output):
            publish(schedule, self.root, VALIDATOR, "test product hours", True)
            publish(self.candidate, self.root, VALIDATOR, "test notice", True)
            self.assertEqual(coverage(self.root, VALIDATOR, "RB", date(2026, 12, 31), 0), 0)
        self.assertEqual(self.target.read_text(), "# Source: test notice\n" + self.text)
        self.assertIn("through 2027-01-04, 4 days remaining", output.getvalue())


if __name__ == "__main__":
    unittest.main()
