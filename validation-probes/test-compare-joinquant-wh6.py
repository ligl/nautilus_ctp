#!/usr/bin/env python3
"""Trading-day attribution regression tests for the source converter."""
import importlib.util
import unittest
from datetime import date, datetime
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "compare_joinquant_wh6", Path(__file__).with_name("compare-joinquant-wh6.py")
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

def ts(value):
    return datetime.fromisoformat(value).replace(tzinfo=module.TZ)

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
