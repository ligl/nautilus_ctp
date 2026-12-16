import unittest
import tomllib
from datetime import date, timedelta

from generate import annual, check_sessions


class GeneratorTests(unittest.TestCase):
    def setUp(self):
        self.rows = [{"date": str(date(2026, 1, 1) + timedelta(days=i)), "trade_date": ""}
                     for i in range(365)]
        for i, prev, nxt in [(8, "2025-12-31", "2026-01-12"), (11, "2026-01-09", "2027-01-04")]:
            self.rows[i].update(trade_date=self.rows[i]["date"], pre_trade_date=prev,
                                next_trade_date=nxt)

    def test_friday_anchor(self):
        days = tomllib.loads(annual("SHFE", 2026, self.rows, {date(2026, 1, 9)}, True))["days"]
        self.assertNotIn("night", days[0])
        self.assertEqual(days[1]["night"], date(2026, 1, 9))

    def test_invalid_year(self):
        for rows in ([], self.rows[:-1], self.rows[:-1] + self.rows[:1]):
            with self.assertRaises(ValueError):
                annual("SHFE", 2026, rows, set(), True)

    def test_wrong_link(self):
        self.rows[11]["pre_trade_date"] = "2026-01-08"
        with self.assertRaises(ValueError):
            annual("SHFE", 2026, self.rows, set(), True)

    def test_conflict(self):
        rows = [dict(exchange="SHFE", symbol=f"SHFE.rb270{i}", time_auction=[],
                     time_trading=[dict(start="9:00", end=f"10:1{i}")]) for i in (1, 2)]
        with self.assertRaisesRegex(ValueError, "conflicting"):
            check_sessions({"SHFE-symbols": rows, "SHFE-sessions-0": rows}, "SHFE", {}, 2026, set())
