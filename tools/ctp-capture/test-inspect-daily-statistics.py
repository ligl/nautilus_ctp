import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("daily", Path(__file__).with_name("inspect-daily-statistics.py"))
daily = importlib.util.module_from_spec(spec)
spec.loader.exec_module(daily)


class DailyEvidence(unittest.TestCase):
    def test_cutoff_and_no_finality(self):
        close = "2026-12-15T15:00:00+08:00"
        cutoff = daily.cutoff_ns(close)
        self.assertEqual(cutoff, daily.cutoff_ns("2026-12-15T07:00:00+00:00"))
        with self.assertRaises(ValueError):
            daily.cutoff_ns("2026-12-15T15:00:00")

        def frame(offset, volume, day="20261215", settlement=None):
            data = {"InstrumentID": "rb2701", "TradingDay": day,
                    "Volume": volume, "ClosePrice": "3021"}
            if settlement is not None:
                data["SettlementPrice"] = settlement
            return {"domain": "MD", "kind": "quote_snapshot",
                    "received_ns": str(cutoff + offset), "data": data}

        rows = [frame(-1, 100), frame(0, 100, settlement="1.7976931348623157e308"),
                frame(1, 105, settlement="3030"), frame(2, 105, settlement="3030"),
                frame(3, 1, "20261216"),
                {"domain": "MD", "kind": "front_disconnected",
                 "received_ns": str(cutoff + 4), "data": None}]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.jsonl"
            path.write_text("\n".join(map(json.dumps, rows)) + "\n")
            result = daily.analyze(path, "20261215", close, ["rb2701", "rb2709"])
        rb = result["instruments"]["rb2701"]
        self.assertEqual(result["finality"], "NOT_ESTABLISHED")
        self.assertEqual(rb["frames"], 4)
        self.assertEqual(rb["first_after"]["received_ns"], str(cutoff))
        self.assertIsNone(rb["last_before"]["SettlementPrice"])
        self.assertEqual(rb["first_after"]["SettlementPrice"], "1.7976931348623157e308")
        self.assertEqual(rb["volume_change_across_receipt_cutoff"], 5)
        self.assertEqual(len(rb["after_stat_changes"]), 2)
        self.assertEqual(rb["other_trading_days"], {"20261216": 1})
        self.assertEqual(len(result["md_disconnects"]), 1)
        self.assertIsNone(result["instruments"]["rb2709"]["last_after"])


    def test_reference_comparison_is_not_finality(self):
        from copy import deepcopy
        row = {"line": 7, "received_ns": "123", "ExchangeID": "DCE",
               "OpenPrice": "3000.0", "HighestPrice": "3100",
               "LowestPrice": "2990", "ClosePrice": "3050", "Volume": 10}
        reference = {"ExchangeID": "DCE", "OpenPrice": "3000",
                     "HighestPrice": "3100.00", "LowestPrice": "2990",
                     "ClosePrice": "3050", "Volume": "10"}
        self.assertEqual(daily.compare_row(row, reference)["status"], "MATCH")
        zero = dict(row, Volume=0, OpenPrice=None, HighestPrice=None, LowestPrice=None)
        zero_reference = dict(reference, Volume="0", OpenPrice="", HighestPrice="", LowestPrice="")
        self.assertEqual(daily.compare_row(zero, zero_reference)["status"], "INCOMPLETE")
        self.assertEqual(daily.compare_row(dict(row, ExchangeID=""), reference)["status"], "IDENTITY_UNVERIFIED")
        self.assertEqual(daily.compare_row(dict(row, Volume=11), reference)["status"], "DIFFERENT")
        self.assertEqual(daily.compare_row(dict(row, OpenPrice="1.7976931348623157e308"), reference)["status"], "INCOMPLETE")
        self.assertEqual(daily.compare_row(None, reference)["status"], "NO_OBSERVATION")
        report = {"trading_day": "20261215", "finality": "NOT_ESTABLISHED",
                  "instruments": {"m2701": {"last_before": None, "first_after": row,
                      "last_after": dict(row, line=8, Volume=11),
                      "after_stat_changes": [row, dict(row, line=8, Volume=11)]}}}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "reference.csv"
            header = "ExchangeID,InstrumentID,TradingDay,source,OpenPrice,HighestPrice,LowestPrice,ClosePrice,Volume\n"
            record = "DCE,m2701,20261215,independent-fixture,3000,3100,2990,3050,10\n"
            path.write_text(header + record)
            daily.compare_reference(report, path)
            result = report["reference_comparison"]["instruments"]["m2701"]
            self.assertEqual(result["first_matching_change"], 7)
            self.assertEqual(result["last_after"]["status"], "DIFFERENT")
            self.assertEqual(report["finality"], "NOT_ESTABLISHED")
            for bad in (record + record, record.replace("20261215", "20261216"),
                        record.replace("DCE", "UNKNOWN"), record.replace(",10\n", ",-1\n")):
                path.write_text(header + bad)
                with self.assertRaises(ValueError):
                    daily.compare_reference(deepcopy(report), path)


if __name__ == "__main__":
    unittest.main()
