import unittest
import tomllib
from datetime import date, timedelta

from generate import annual, observations


class GeneratorTests(unittest.TestCase):
    def setUp(self):
        self.rows = [{"date": str(date(2026, 1, 1) + timedelta(days=i)), "trade_date": ""}
                     for i in range(365)]
        for i, prev, nxt in [(8, "2025-12-31", "2026-01-12"), (11, "2026-01-09", "2027-01-04")]:
            self.rows[i].update(trade_date=self.rows[i]["date"], pre_trade_date=prev,
                                next_trade_date=nxt)

    def test_friday_anchor(self):
        days = tomllib.loads(annual("SHFE", 2026, self.rows, True))["days"]
        self.assertNotIn("night", days[0])
        self.assertEqual(days[1]["night"], date(2026, 1, 9))

    def test_regular_night(self):
        from generate import regular_night
        for prior, day, expected in [
            (date(2026, 1, 8), date(2026, 1, 9), date(2026, 1, 8)),
            (date(2026, 1, 9), date(2026, 1, 12), date(2026, 1, 9)),
            (date(2026, 2, 13), date(2026, 2, 24), None),
            (date(2026, 4, 3), date(2026, 4, 7), None),
            (date(2025, 12, 31), date(2026, 1, 5), None),
        ]:
            with self.subTest(prior=prior, day=day):
                self.assertEqual(regular_night(prior, day), expected)

    def test_invalid_year(self):
        for rows in ([], self.rows[:-1], self.rows[:-1] + self.rows[:1]):
            with self.assertRaises(ValueError):
                annual("SHFE", 2026, rows, True)

    def test_wrong_link(self):
        self.rows[11]["pre_trade_date"] = "2026-01-08"
        with self.assertRaises(ValueError):
            annual("SHFE", 2026, self.rows, True)

    def test_conflict(self):
        rows = [dict(exchange="SHFE", symbol=f"SHFE.rb270{i}", time_auction=[],
                     time_trading=[dict(start="9:00", end=f"10:1{i}")]) for i in (1, 2)]
        with self.assertRaisesRegex(ValueError, "conflicting"):
            observations({"SHFE-symbols": rows, "SHFE-sessions-0": rows}, "SHFE")

    def test_night(self):
        from generate import signature, schedule_text
        row = dict(time_trading=[dict(start="21:00", end="2:30"),
                                 dict(start="9:00", end="10:15")],
                   time_auction=[dict(start="20:55", end="20:59"),
                                 dict(start="8:55", end="8:59")])
        raw = schedule_text("SHFE", {"AU": signature(row)}, 2026)
        template = tomllib.loads(raw)["schedules"]["NIGHT_0230"]
        self.assertEqual(template["night"][-1]["end_day_offset"], 1)
        self.assertEqual(template["day"][1]["phase"], "auction_matching")
        row["time_auction"].pop()
        with self.assertRaises(ValueError):
            schedule_text("SHFE", {"AU": signature(row)}, 2026)

    def test_missing_product(self):
        from generate import schedule_text
        with self.assertRaisesRegex(ValueError, "missing"):
            schedule_text("SHFE", {}, 2026)

    def test_group_and_conflict(self):
        from generate import signature, schedule_text
        hours = signature(dict(time_trading=[dict(start="9:00", end="10:15")],
                               time_auction=[dict(start="8:55", end="8:59")]))
        observed = {"A": hours, "B": hours}
        raw = schedule_text("DCE", observed, 2026)
        self.assertEqual(tomllib.loads(raw)["assignments"][0]["products"], ["A", "B"])
        observed["B"] = (hours[0] * 2, hours[1])
        with self.assertRaisesRegex(ValueError, "different sessions"):
            schedule_text("DCE", observed, 2026)

    def test_night_product_listed_mid_year_starts_day_only(self):
        from generate import coverage, schedule_text, signature
        night = dict(
            time_trading=[dict(start="21:00", end="23:00"),
                          dict(start="9:00", end="10:15"),
                          dict(start="10:30", end="11:30"),
                          dict(start="13:30", end="15:00")],
            time_auction=[dict(start="20:55", end="20:59"),
                          dict(start="8:55", end="8:59")])
        day = dict(
            time_trading=[dict(start="9:00", end="10:15"),
                          dict(start="10:30", end="11:30"),
                          dict(start="13:30", end="15:00")],
            time_auction=[dict(start="8:55", end="8:59")])
        records = [
            dict(symbol="CZCE.so2701", listed_date="2026-11-12", delisted_date="2027-05-15"),
            dict(symbol="CZCE.ap601", listed_date="2025-01-01", delisted_date="2027-06-01"),
        ]
        bounds = coverage(records, "CZCE", 2026)
        observed = {"SO": signature(night), "AP": signature(day)}
        days = [date(2026, 11, 11), date(2026, 11, 12), date(2026, 11, 13)]
        result = tomllib.loads(schedule_text("CZCE", observed, 2026, bounds, days))

        def active(product, day):
            return [r["schedule"] for r in result["assignments"]
                    if product in r["products"] and r["valid_from"] <= day < r["valid_until"]]

        self.assertEqual(active("SO", date(2026, 11, 12)), ["DAY_ONLY"])
        self.assertEqual(active("SO", date(2026, 11, 13)), ["NIGHT_2300"])
        self.assertEqual(active("AP", date(2026, 11, 12)), ["DAY_ONLY"])
        self.assertNotIn("night", result["schedules"]["DAY_ONLY"])

    def test_night_product_listed_at_year_start_keeps_night(self):
        from generate import coverage, schedule_text, signature
        night = dict(
            time_trading=[dict(start="21:00", end="23:00"),
                          dict(start="9:00", end="10:15")],
            time_auction=[dict(start="20:55", end="20:59"),
                          dict(start="8:55", end="8:59")])
        records = [dict(symbol="CZCE.ma601", listed_date="2025-01-01", delisted_date="2027-01-01")]
        bounds = coverage(records, "CZCE", 2026)
        result = tomllib.loads(schedule_text("CZCE", {"MA": signature(night)}, 2026, bounds,
                                             [date(2026, 1, 4), date(2026, 1, 5)]))
        active = [r["schedule"] for r in result["assignments"]
                  if "MA" in r["products"] and r["valid_from"] <= date(2026, 1, 5) < r["valid_until"]]
        self.assertEqual(active, ["NIGHT_2300"])

    def test_mid_year_night_needs_trading_days(self):
        from generate import schedule_text, signature
        night = dict(
            time_trading=[dict(start="21:00", end="23:00"),
                          dict(start="9:00", end="10:15")],
            time_auction=[dict(start="20:55", end="20:59"),
                          dict(start="8:55", end="8:59")])
        with self.assertRaisesRegex(ValueError, "needs trading days"):
            schedule_text("CZCE", {"SO": signature(night)}, 2026,
                          {"SO": [(date(2026, 11, 12), date(2027, 1, 1))]}, None)

    def test_night_launch_coverage_boundaries(self):
        from generate import coverage, schedule_text, signature
        night = signature(dict(
            time_trading=[dict(start="21:00", end="23:00"),
                          dict(start="9:00", end="10:15")],
            time_auction=[dict(start="20:55", end="20:59"),
                          dict(start="8:55", end="8:59")]))
        for label, lifetimes, days, expected in [
            ("last trading day", [("2026-12-31", "2027-04-15")], ["2026-12-31"],
             [("LAUNCH_SO", "2026-12-31", "2027-01-01")]),
            ("coverage gap", [("2025-12-01", "2026-01-05"), ("2026-01-12", "2027-04-15")],
             ["2026-01-05", "2026-01-12", "2026-01-13"],
             [("NIGHT_2300", "2026-01-01", "2026-01-06"),
              ("NIGHT_2300", "2026-01-12", "2027-01-01")]),
            ("expires before next trading day", [("2026-11-13", "2026-11-13")],
             ["2026-11-13", "2026-11-16"],
             [("LAUNCH_SO", "2026-11-13", "2026-11-14")]),
        ]:
            with self.subTest(label=label):
                records = [dict(symbol=f"CZCE.so270{i}", listed_date=first, delisted_date=last)
                           for i, (first, last) in enumerate(lifetimes, 1)]
                bounds = coverage(records, "CZCE", 2026)
                result = tomllib.loads(schedule_text("CZCE", {"SO": night}, 2026, bounds,
                                                     [date.fromisoformat(day) for day in days]))
                self.assertEqual(
                    [(row["schedule"], str(row["valid_from"]), str(row["valid_until"]))
                     for row in result["assignments"]], expected)

    def test_annual_coverage(self):
        from generate import coverage, schedule_text, signature
        rows = [
            dict(symbol="SHFE.rb2601", listed_date="2025-01-01", delisted_date="2026-01-15"),
            dict(symbol="SHFE.rb2701", listed_date="2026-01-16", delisted_date="2027-01-15"),
            dict(symbol="SHFE.wr2605", listed_date="2026-03-01", delisted_date="2026-05-15"),
            dict(symbol="SHFE.wr2610", listed_date="2026-07-01", delisted_date="2026-10-15"),
        ]
        bounds = coverage(rows, "SHFE", 2026)
        self.assertEqual(bounds["RB"], [(date(2026, 1, 1), date(2027, 1, 1))])
        self.assertEqual(bounds["WR"], [(date(2026, 3, 1), date(2026, 5, 16)),
                                       (date(2026, 7, 1), date(2026, 10, 16))])
        hours = signature(dict(time_trading=[dict(start="9:00", end="10:15")],
                               time_auction=[dict(start="8:55", end="8:59")]))
        result = tomllib.loads(schedule_text("SHFE", {"RB": hours, "WR": hours}, 2026, bounds))
        self.assertEqual(len(result["assignments"]), 3)
        self.assertEqual([r["valid_from"] for r in result["assignments"] if "WR" in r["products"]],
                         [date(2026, 3, 1), date(2026, 7, 1)])


    def test_pending_listing(self):
        rows = [dict(symbol="SHFE.cm2705", listed_date="2026-12-18", delisted_date="2027-05-15")]
        data = {"SHFE-symbols": rows}
        pending = []
        self.assertEqual(observations(data, "SHFE", date(2026, 12, 16), pending), {})
        self.assertEqual(pending[0]["product"], "CM")
        for day in (date(2026, 12, 18), date(2027, 6, 1)):
            with self.assertRaisesRegex(ValueError, "missing sessions"):
                observations(data, "SHFE", day, [])


class EvidenceBoundaryTests(unittest.TestCase):
    def test_collection_uses_evidence_only(self):
        import json
        from goldminer import collect
        from generate import EXCHANGES

        rows = GeneratorTests()
        rows.setUp()

        class Frame:
            def to_json(self, orient):
                return json.dumps(rows.rows)

        class Api:
            def get_trading_dates_by_year(self, exchange, start, end):
                assert start == end == 2026
                return Frame()

            def get_symbol_infos(self, **kwargs):
                return []

        data = collect(Api(), 2026)
        self.assertEqual(data["metadata"]["session_scope"], "undated")
        for exchange in EXCHANGES:
            self.assertEqual(data[f"{exchange}-2026"], rows.rows)

    def test_archive_only_uses_evidence(self):
        import sys
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from main import main
        from generate import evidence

        with TemporaryDirectory() as tmp:
            config = Path(tmp) / "config.toml"
            config.touch()
            archive = Path(tmp) / "annual.tar.gz"
            data = {"metadata": {"as_of": "2026-12-16", "session_scope": "undated"}}
            with patch.object(sys, "argv", ["main.py", "--year", "2020",
                              "--config", str(config), "--save-archive", str(archive)]), \
                    patch("main.download", return_value=data) as download:
                main()
            download.assert_called_once_with(config, 2020)
            self.assertEqual(evidence(archive), data)

    def test_output_requires_source_config(self):
        import sys
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from main import main

        with TemporaryDirectory() as tmp:
            output = Path(tmp) / "candidate"
            with patch.object(sys, "argv", ["main.py", "--year", "2026",
                              "--output", str(output), "--config", str(Path(tmp) / "missing.toml")]), \
                    patch("main.download") as download:
                with self.assertRaises(SystemExit) as exc:
                    main()
            self.assertEqual(exc.exception.code, 2)
            download.assert_not_called()
            self.assertFalse(output.exists())

    def test_generation_report_records_pending_without_status(self):
        import json
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from generate import EXCHANGES, generate

        rows = GeneratorTests()
        rows.setUp()
        data = {"metadata": {"as_of": "2026-12-16"}}
        for exchange in EXCHANGES:
            symbol = f"{exchange}.a2605"
            data[f"{exchange}-2026"] = rows.rows
            data[f"{exchange}-symbols"] = [
                dict(symbol=symbol, listed_date="2025-01-01", delisted_date="2026-12-31")
            ]
            data[f"{exchange}-sessions-0"] = [
                dict(symbol=symbol, exchange=exchange,
                     time_trading=[dict(start="9:00", end="15:00")],
                     time_auction=[dict(start="8:55", end="8:59")])
            ]
        with TemporaryDirectory() as tmp:
            output = Path(tmp) / "candidate"
            self.assertIsNone(generate(data, 2026, output))
            report = json.loads((output / "generation-report.json").read_text())
            self.assertNotIn("complete", report)
            self.assertEqual(report["pending"], [])
            self.assertNotIn("unverified", report)
