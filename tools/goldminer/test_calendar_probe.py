import importlib.util
import json
import tempfile
import unittest
from datetime import date, timedelta
from pathlib import Path
from unittest.mock import Mock

spec = importlib.util.spec_from_file_location("probe", Path(__file__).with_name("calendar_probe.py"))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


class CalendarProbeTests(unittest.TestCase):
    def setUp(self):
        self.rows = [{"date": (date(2024, 1, 1) + timedelta(days=i)).isoformat(),
                      "trade_date": ""} for i in range(366)]
        for i in (1, 2):
            self.rows[i]["trade_date"] = self.rows[i]["date"]
        self.rows[1]["next_trade_date"] = self.rows[2]["date"]
        self.rows[2]["pre_trade_date"] = self.rows[1]["date"]

    def test_dates(self):
        self.assertEqual(probe.annual(self.rows, 2024), 2)
        for invalid in (self.rows[:-1], self.rows + self.rows[:1]):
            with self.assertRaises(ValueError):
                probe.annual(invalid, 2024)
        self.rows[2]["pre_trade_date"] = ""
        with self.assertRaises(ValueError):
            probe.annual(self.rows, 2024)

    def test_session(self):
        row = dict(symbol="SHFE.AU2702", exchange="SHFE", time_auction=[],
                   time_trading=[dict(start="21:00", end="2:30")])
        probe.sessions([row], ["SHFE.au2702"])
        with self.assertRaises(ValueError):
            probe.sessions([row, row], ["SHFE.au2702"])

    def test_partial(self):
        api = Mock()
        api.get_trading_dates_by_year.return_value.to_json.return_value = json.dumps(self.rows)
        api.get_symbols.side_effect = RuntimeError("private")
        with tempfile.TemporaryDirectory() as root:
            self.assertEqual(probe.collect(api, [2024], Path(root)), 1)
            report = (Path(root) / "summary.json").read_text()
            self.assertNotIn("private", report)
            self.assertEqual(json.loads(report)["GFEX-2024"]["trading_days"], 2)
