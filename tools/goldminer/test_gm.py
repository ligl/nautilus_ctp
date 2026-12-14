import csv
import tempfile
import unittest
from collections import Counter
from datetime import date
from pathlib import Path

import gm


class GoldminerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.calendar = gm.plans()
        cls.index = gm.civil_index(cls.calendar)

    def test_friday_night_and_close(self):
        day = date(2026, 12, 14)
        self.assertEqual(gm.classify(gm.stamp("2026-12-11 20:59:00.500"), self.index, None),
                         (day, "auction_matching"))
        self.assertEqual(gm.classify(gm.stamp("2026-12-14 15:00:00.500"), self.index, day),
                         (day, "close_endpoint"))
        self.assertEqual(gm.classify(gm.stamp("2026-12-14 15:15:00"), self.index, day),
                         (day, "off_session"))
        with self.assertRaises(ValueError):
            gm.classify(gm.stamp("2026-12-12 12:00:00"), self.index, day)

    def test_fixed_windows(self):
        day = date(2026, 12, 14)
        rows = list(gm.windows(self.calendar, day, day))
        self.assertEqual(Counter(w for _, w, _, _ in rows),
                         {1: 345, 5: 69, 15: 23, 30: 12, 60: 6, 1440: 1})
        daily = [r for r in rows if r[1] == 1440][0]
        self.assertEqual(daily[2], gm.stamp("2026-12-11 21:00:00"))
        self.assertEqual(daily[3], gm.stamp("2026-12-14 15:00:00"))

    def test_conversion_preserves_off_session(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            path = root / "ticks.csv"
            rows = [
                dict(created_at="2026-12-14 14:59:59.500", cum_volume=10, cum_amount=300000,
                     last_volume=1, last_amount=30000),
                dict(created_at="2026-12-14 15:00:00.500", cum_volume=11, cum_amount=330000,
                     last_volume=1, last_amount=30000),
                dict(created_at="2026-12-14 15:15:00", cum_volume=13, cum_amount=390000,
                     last_volume=2, last_amount=60000),
            ]
            for row in rows:
                row.update(symbol="SHFE.rb2701", open=3000, high=3000, low=3000, price=3000,
                           cum_position=100, quotes="[{'bid_p':2999,'bid_v':1,'ask_p':3001,'ask_v':1}]")
            with path.open("w", newline="") as f:
                writer = csv.DictWriter(f, fieldnames=list(rows[0]))
                writer.writeheader()
                writer.writerows(rows)
            result = gm.convert(path, "SHFE.rb2701", root / "out")
            self.assertEqual(len(result.read_text().splitlines()), 3)
            self.assertIn("15:15:00", (root / "out/off_session.csv").read_text())
            with self.assertRaises(FileExistsError):
                gm.convert(path, "SHFE.rb2701", root / "out")


if __name__ == "__main__":
    unittest.main()
