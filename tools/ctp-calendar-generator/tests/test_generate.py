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
            observations({"SHFE-symbols": rows, "SHFE-sessions-0": rows}, "SHFE")

    def test_night(self):
        from generate import signature, schedule_text
        row = dict(time_trading=[dict(start="21:00", end="2:30"),
                                 dict(start="9:00", end="10:15")],
                   time_auction=[dict(start="20:55", end="20:59"),
                                 dict(start="8:55", end="8:59")])
        config = {}
        raw = schedule_text("SHFE", config, {"AU": signature(row)}, 2026)
        template = tomllib.loads(raw)["schedules"]["NIGHT_0230"]
        self.assertEqual(template["night"][-1]["end_day_offset"], 1)
        self.assertEqual(template["day"][1]["phase"], "auction_matching")
        row["time_auction"].pop()
        with self.assertRaises(ValueError):
            schedule_text("SHFE", config, {"AU": signature(row)}, 2026)

    def test_missing_product(self):
        from generate import schedule_text
        with self.assertRaisesRegex(ValueError, "missing"):
            schedule_text("SHFE", {}, {}, 2026)

    def test_group_and_exception(self):
        from generate import signature, schedule_text
        hours = signature(dict(time_trading=[dict(start="9:00", end="10:15")],
                               time_auction=[dict(start="8:55", end="8:59")]))
        config = {"same_hours_as": {"A-F": "A"}}
        observed = {"A": hours, "B": hours}
        raw = schedule_text("DCE", config, observed, 2026)
        self.assertEqual(tomllib.loads(raw)["assignments"][0]["products"], ["A", "A-F", "B"])
        with self.assertRaisesRegex(ValueError, "exception"):
            schedule_text("DCE", config, dict(observed, **{"A-F": (hours[0] * 2, hours[1])}), 2026)
        observed["B"] = (hours[0] * 2, hours[1])
        with self.assertRaisesRegex(ValueError, "different sessions"):
            schedule_text("DCE", config, observed, 2026)

    def test_launch_is_product_specific(self):
        from generate import signature, schedule_text
        hours = signature(dict(time_trading=[dict(start="21:00", end="23:00"),
                                             dict(start="9:00", end="10:15")],
                               time_auction=[dict(start="20:55", end="20:59"),
                                             dict(start="8:55", end="8:59")]))
        cfg = {"day_session_launch": {"SO": date(2026, 11, 12)}}
        data = tomllib.loads(schedule_text("CZCE", cfg, {"SO": hours, "MA": hours}, 2026))

        def active(product, day):
            return [data["schedules"][r["schedule"]] for r in data["assignments"]
                    if product in r["products"] and r["valid_from"] <= day < r["valid_until"]]

        self.assertEqual(active("SO", date(2026, 11, 11)), [])
        self.assertNotIn("night", active("SO", date(2026, 11, 12))[0])
        self.assertIn("night", active("MA", date(2026, 11, 12))[0])
        self.assertIn("night", active("SO", date(2026, 11, 13))[0])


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
        result = tomllib.loads(schedule_text("SHFE", {}, {"RB": hours, "WR": hours}, 2026, bounds))
        self.assertEqual(len(result["assignments"]), 3)
        self.assertEqual([r["valid_from"] for r in result["assignments"] if "WR" in r["products"]],
                         [date(2026, 3, 1), date(2026, 7, 1)])


    def test_session_fallback(self):
        from generate import coverage, schedule_text
        rows = [
            dict(symbol="SHFE.rb2701", listed_date="2025-01-01", delisted_date="2027-01-15"),
            dict(symbol="SHFE.cm2705", listed_date="2026-12-18", delisted_date="2027-05-15"),
        ]
        session = dict(symbol="SHFE.rb2701", exchange="SHFE",
                       time_trading=[dict(start="21:00", end="23:00"), dict(start="9:00", end="10:15")],
                       time_auction=[dict(start="20:55", end="20:59"), dict(start="8:55", end="8:59")])
        data = {"SHFE-symbols": rows, "SHFE-sessions-0": [session]}
        with self.assertRaisesRegex(ValueError, "missing sessions"):
            observations(data, "SHFE")
        obs = observations(data, "SHFE", {"CM": "RB"})
        result = tomllib.loads(schedule_text("SHFE", {"day_session_launch": {"CM": date(2026, 12, 18)}},
                                             obs, 2026, coverage(rows, "SHFE", 2026)))
        cm = [a for a in result["assignments"] if "CM" in a["products"]]
        self.assertEqual([a["valid_from"] for a in cm], [date(2026, 12, 18), date(2026, 12, 19)])
        with self.assertRaisesRegex(ValueError, "invalid session fallback"):
            observations(data, "SHFE", {"UNKNOWN": "RB"})
        data["SHFE-sessions-0"].append(dict(session, symbol="SHFE.cm2705"))
        self.assertEqual(observations(data, "SHFE", {"CM": "RB"}), obs)
        data["SHFE-sessions-0"][-1]["time_trading"] = [dict(start="9:00", end="10:15")]
        with self.assertRaisesRegex(ValueError, "conflicts"):
            observations(data, "SHFE", {"CM": "RB"})
