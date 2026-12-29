#!/usr/bin/env python3
"""Trading-day attribution regression tests for the source converter."""
import importlib.util
import unittest
import subprocess
import sys
import tempfile
from datetime import date, datetime
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "compare_joinquant_wh6", Path(__file__).with_name("compare-joinquant-wh6.py")
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

def ts(value):
    return datetime.fromisoformat(value).replace(tzinfo=module.TZ)

class CalendarReaderTests(unittest.TestCase):
    def test_retired_experiment_is_not_a_silent_pass(self):
        result = subprocess.run([sys.executable, str(Path(__file__).with_name("compare-joinquant-wh6.py"))],
                                capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("experiment retired", result.stderr)

    def test_current_repository_rb_assignment(self):
        plans = module.calendar()
        day = date(2026, 11, 27)
        self.assertIn((ts("2026-11-26 21:00:00"), ts("2026-11-26 23:00:00"), "continuous"), plans[day])
        self.assertIn((ts("2026-11-27 09:00:00"), ts("2026-11-27 10:15:00"), "continuous"), plans[day])
        self.assertTrue(all(a.date() == date(2026, 10, 8) for a, _, _ in plans[date(2026, 10, 8)]))

    def test_assignment_names_and_exclusive_dates(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "schedule.toml").write_text("""schema_version = 1
exchange = "SHFE"
timezone = "Asia/Shanghai"
[schedules.A]
day = [{start = 09:00:00, end = 10:00:00, phase = "continuous"}]
[schedules.B]
day = [{start = 09:00:00, end = 11:00:00, phase = "continuous"}]
[[assignments]]
products = ["RB"]
schedule = "A"
valid_from = 2026-01-01
valid_until = 2026-01-06
[[assignments]]
products = ["RB"]
schedule = "B"
valid_from = 2026-01-06
valid_until = 2027-01-01
""", encoding="utf-8")
            (root / "2026.toml").write_text("""schema_version = 1
exchange = "SHFE"
coverage_start = 2026-01-01
coverage_end = 2026-12-31
days = [{date = 2026-01-05}, {date = 2026-01-06}]
""", encoding="utf-8")
            plans = module.calendar(root)
            self.assertEqual(plans[date(2026, 1, 5)][0][1], ts("2026-01-05 10:00:00"))
            self.assertEqual(plans[date(2026, 1, 6)][0][1], ts("2026-01-06 11:00:00"))
            with (root / "schedule.toml").open("a", encoding="utf-8") as stream:
                stream.write("""
[[assignments]]
products = ["RB"]
schedule = "A"
valid_from = 2026-01-06
valid_until = 2027-01-01
""")
            with self.assertRaisesRegex(ValueError, "expected one SHFE RB assignment"):
                module.calendar(root)


class TradingDayTests(unittest.TestCase):
    def setUp(self):
        self.day = date(2026, 12, 1)
        self.next_day = date(2026, 12, 2)
        self.phases = [
            (ts("2026-12-01 13:30:00"), ts("2026-12-01 15:00:00"),
             "continuous", self.day),
            (ts("2026-12-01 20:55:00"), ts("2026-12-01 20:59:00"),
             "auction_ordering", self.next_day),
            (ts("2026-12-01 20:59:00"), ts("2026-12-01 21:00:00"),
             "auction_matching", self.next_day),
            (ts("2026-12-01 21:00:00"), ts("2026-12-01 23:00:00"),
             "continuous", self.next_day),
        ]
        self.row = {"volume": "86.0", "money": "2625760.0", "current": "3049.0"}

    def resolve(self, when, previous=None, row=None, phases=None):
        return module.resolve_trading_day(
            ts(when), self.row if row is None else row,
            self.phases if phases is None else phases, previous,
        )

    def test_night_close_tail_keeps_next_business_day(self):
        previous = (ts("2026-12-01 22:59:58.5"), self.next_day, self.row)
        self.assertEqual(self.resolve("2026-12-01 23:00:00.5", previous),
                         (self.next_day, True))

    def test_post_close_duplicate_keeps_day(self):
        previous = (ts("2026-12-01 15:00:00.5"), self.day, self.row)
        self.assertEqual(self.resolve("2026-12-01 15:14:12", previous),
                         (self.day, True))

    def test_exact_close_and_auction_are_distinct(self):
        self.assertEqual(self.resolve("2026-12-01 15:00:00"), (self.day, False))
        self.assertEqual(self.resolve("2026-12-01 20:59:00"), (self.next_day, False))

    def test_timestamp_only_difference_is_accepted(self):
        previous = (ts("2026-12-01 15:00:00"), self.day,
                    dict(self.row, time="old"))
        self.assertEqual(self.resolve("2026-12-01 15:00:00.5", previous,
                                     dict(self.row, time="new")), (self.day, True))

    def test_changed_off_session_snapshot_rejected(self):
        previous = (ts("2026-12-01 15:00:00"), self.day, self.row)
        with self.assertRaises(ValueError):
            self.resolve("2026-12-01 15:00:00.5", previous, dict(self.row, volume="87.0"))

    def test_unanchored_or_wrong_day_rejected(self):
        with self.assertRaises(ValueError):
            self.resolve("2026-12-01 23:00:00.5")
        with self.assertRaises(ValueError):
            self.resolve("2026-12-01 23:00:00.5",
                         (ts("2026-12-01 15:00:00"), self.day, self.row))
        with self.assertRaises(ValueError):
            self.resolve("2026-12-01 23:00:00.5",
                         (ts("2026-12-01 22:59:58.5"), self.next_day, self.row),
                         phases=[])

if __name__ == "__main__":
    unittest.main()
