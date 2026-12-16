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


    def test_settlement_trigger_can_precede_final_statistics(self):
        close = "2026-12-15T15:00:00+08:00"
        cutoff = daily.cutoff_ns(close)

        def frame(offset, settlement, volume, close_price="3036"):
            return {"domain": "MD", "kind": "quote_snapshot",
                    "received_ns": str(cutoff + offset),
                    "data": {"InstrumentID": "rb2701", "TradingDay": "20261215",
                             "ExchangeID": "SHFE", "OpenPrice": "3047",
                             "HighestPrice": "3052", "LowestPrice": "3035",
                             "ClosePrice": close_price, "SettlementPrice": settlement,
                             "Volume": volume}}

        rows = [frame(-1, "3040", 100, "0"), frame(0, "1.7976931348623157e308", 100),
                frame(1, "3042", 100), frame(2, "3042", 110),
                frame(3, "3042.0", 110)]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "events.jsonl"
            path.write_text("\n".join(map(json.dumps, rows)) + "\n")
            report = daily.analyze(path, "20261215", close, ["rb2701"])
            ref = Path(tmp) / "reference.csv"
            ref.write_text("ExchangeID,InstrumentID,TradingDay,source,OpenPrice,HighestPrice,"
                           "LowestPrice,ClosePrice,Volume,SettlementPrice\n"
                           "SHFE,rb2701,20261215,fixture,3047,3052,3035,3036,110,3042\n")
            daily.compare_reference(report, ref)
        candidates = report["reference_comparison"]["instruments"]["rb2701"]["settlement_candidates"]
        self.assertTrue(candidates["valid_settlement_seen_before"])
        first = candidates["first_valid_close_and_settlement_after"]
        self.assertEqual(first["line"], 3)
        self.assertEqual(first["status"], "DIFFERENT")
        self.assertEqual(first["settlement_price"], "MATCH")
        self.assertEqual(first["later_changed_lines"], [4, 5])
        self.assertEqual(first["later_nonmatching_lines"], [])
        self.assertEqual(report["finality"], "NOT_ESTABLISHED")

    def test_settlement_trigger_without_volume_change(self):
        row = {"line": 1, "received_ns": "123", "ExchangeID": "SHFE",
               "OpenPrice": "3047", "HighestPrice": "3052", "LowestPrice": "3035",
               "ClosePrice": "3036", "SettlementPrice": "3042", "Volume": 100}
        state = {"after_stat_changes": [dict(row, SettlementPrice="0", line=0), row],
                 "last_after": row}
        candidates = daily.settlement_candidates(state)
        self.assertEqual(candidates["first_valid_settlement_after"], row)
        result = daily.compare_settlement_candidate(row, row, [row])
        self.assertEqual(result["status"], "MATCH")
        self.assertEqual(result["settlement_price"], "MATCH")
        self.assertEqual(result["later_changed_lines"], [])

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


class CaptureMetadata(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "events.jsonl"
        self.close = "2026-12-15T15:00:00+08:00"
        self.cutoff = daily.cutoff_ns(self.close)
        self.request = {
            "mode": "--market-data-only", "environment": "simnow-simulation",
            "configured_trader_front": "tcp://182.254.243.31:30001",
            "md_front": "tcp://182.254.243.31:30011",
            "requested_instruments": ["rb2701", "rb2709"],
            "requested_observation_seconds": 60,
            "started_ns": str(self.cutoff - 40_000_000_000),
            "credentials_recorded": False, "trader_connected": False,
            "orders_submitted": False,
        }
        self.summary = {
            "request": self.request, "status": "PASS", "phase": "completed",
            "subscription_symbols_observed": ["rb2701", "rb2709"],
            "observation_started_ns": str(self.cutoff - 30_000_000_000),
            "observation_finished_ns": str(self.cutoff + 30_000_000_000),
            "finished_ns": str(self.cutoff + 31_000_000_000),
            "quote_counts_after_all_subscriptions": {"rb2701": 2, "rb2709": 1},
            "quote_snapshots_after_all_subscriptions": 3,
            "callback_tail_after_deadline": "NOT_DRAINED",
            "finality": "NOT_ESTABLISHED", "native_stream_coverage": "NOT_ESTABLISHED",
        }
        self.rows = [
            self.event("subscribe", -32_000_000_000, "rb2701", is_last=False),
            self.event("quote_snapshot", -31_500_000_000, "rb2701"),
            self.event("subscribe", -31_000_000_000, "rb2709", is_last=True),
            # Count after terminal in log order, even before observation start.
            self.event("quote_snapshot", -30_500_000_000, "rb2701"),
            self.event("quote_snapshot", 1, "rb2701", day="20261216"),
            self.event("quote_snapshot", 2, "rb2709"),
        ]

    def event(self, kind, offset, symbol=None, day="20261215", **fields):
        data = {"InstrumentID": symbol} if symbol else None
        if kind == "quote_snapshot":
            data.update(TradingDay=day, ExchangeID="SHFE", Volume=10)
        return {"domain": "MD", "kind": kind,
                "received_ns": str(self.cutoff + offset), "data": data, **fields}

    def write(self):
        self.path.write_text("".join(json.dumps(row) + "\n" for row in self.rows))
        for name, doc in (("capture-request.json", self.request), ("summary.json", self.summary)):
            (self.path.parent / name).write_text(json.dumps(doc))

    def analyze(self, symbols=("rb2701",)):
        report = daily.analyze(self.path, "20261215", self.close, symbols)
        self.assertEqual(report["finality"], "NOT_ESTABLISHED")
        self.assertEqual(report["capture_metadata"]["native_stream_coverage"], "NOT_ESTABLISHED")
        return report

    def test_counts_use_stream_order_and_full_request_not_analysis_subset(self):
        self.write()
        report = self.analyze()
        capture = report["capture_metadata"]
        self.assertEqual(capture["status"], "RECORDED_STREAM_CONSISTENT")
        self.assertEqual(capture["recorded_quote_counts_after_subscription_terminal"],
                         {"rb2701": 2, "rb2709": 1})
        self.assertEqual(report["instruments"]["rb2701"]["frames"], 2)
        self.assertEqual(capture["daily_close_limitations"],
                         ["TARGET_DAY_CUTOFF_NOT_BRACKETED_BY_ALL_SYMBOLS", "CALLBACK_TAIL_NOT_DRAINED"])
        self.assertEqual(len(capture["sha256"]), 2)

    def test_legacy_missing_and_malformed_metadata_preserve_observations(self):
        self.write()
        summary = self.path.parent / "summary.json"
        summary.unlink()
        self.assertEqual(self.analyze()["capture_metadata"]["status"], "INCOMPLETE_METADATA")
        summary.write_text("{")
        self.assertEqual(self.analyze()["capture_metadata"]["status"], "INCOMPLETE_METADATA")
        summary.unlink()
        (self.path.parent / "capture-request.json").unlink()
        self.assertEqual(self.analyze()["capture_metadata"]["status"], "LEGACY_NO_METADATA")

    def test_failed_capture_does_not_claim_completed_window(self):
        self.summary.update(status="FAIL", phase="observe", observation_finished_ns=None)
        self.rows.append(self.event("front_disconnected", 3))
        self.write()
        report = self.analyze()
        self.assertEqual(report["capture_metadata"]["status"], "CAPTURE_FAILED")
        self.assertEqual(len(report["md_disconnects"]), 1)

    def test_metadata_mismatch_cases(self):
        from copy import deepcopy
        cases = [
            ("request", {"environment": "simnow-7x24"}, "ENVIRONMENT_ENDPOINT_MISMATCH"),
            ("summary", {"request": dict(self.request, started_ns="1")}, "REQUEST_SUMMARY_MISMATCH"),
            ("summary", {"subscription_symbols_observed": ["rb2701", "rb2701"]},
             "SUBSCRIPTION_SUMMARY_MISMATCH"),
            ("summary", {"quote_snapshots_after_all_subscriptions": 2}, "QUOTE_COUNT_MISMATCH"),
            ("summary", {"quote_counts_after_all_subscriptions": {"rb2701": 2, "rb2709": True}},
             "QUOTE_COUNT_MISMATCH"),
            ("summary", {"observation_finished_ns": "0"}, "INVALID_OBSERVATION_WINDOW"),
            ("summary", {"callback_tail_after_deadline": "DRAINED"}, "UNEXPECTED_COVERAGE_DECLARATION"),
            ("summary", {"phase": "release"}, "NOT_COMPLETED"),
            ("request", {"trader_connected": True}, "NOT_MD_ONLY_REQUEST"),
        ]
        original_request, original_summary = deepcopy((self.request, self.summary))
        for target, updates, issue in cases:
            with self.subTest(issue=issue):
                self.request, self.summary = deepcopy((original_request, original_summary))
                getattr(self, target).update(updates)
                self.write()
                capture = self.analyze()["capture_metadata"]
                self.assertEqual(capture["status"], "INCONSISTENT_METADATA")
                self.assertIn(issue, capture["issues"])

    def test_recorded_stream_mismatch_cases(self):
        original = self.rows[:]
        cases = [
            (self.event("quote_snapshot", 3, "rb2703"), "QUOTE_COUNT_MISMATCH"),
            (self.event("subscribe", 3, "rb2709", is_last=True), "SUBSCRIPTION_STREAM_MISMATCH"),
            (self.event("front_disconnected", 3), "FAULT_IN_COMPLETED_STREAM"),
            (self.event("error", 3, error_id=0), "FAULT_IN_COMPLETED_STREAM"),
            (dict(self.event("front_connected", 3), domain="Trader"), "NON_MD_ROWS"),
            (self.event("front_connected", 40_000_000_000), "EVENT_OUTSIDE_CAPTURE_WINDOW"),
        ]
        for row, issue in cases:
            with self.subTest(issue=issue):
                self.rows = original + [row]
                self.write()
                capture = self.analyze()["capture_metadata"]
                self.assertEqual(capture["status"], "INCONSISTENT_METADATA")
                self.assertIn(issue, capture["issues"])

    def test_zero_frames_and_non_simulation_are_not_daily_close_evidence(self):
        self.request.update(environment="simnow-7x24",
                            configured_trader_front="tcp://182.254.243.31:40001",
                            md_front="tcp://182.254.243.31:40011")
        self.rows = [row for row in self.rows if row["kind"] == "subscribe"]
        self.summary.update(quote_counts_after_all_subscriptions={"rb2701": 0, "rb2709": 0},
                            quote_snapshots_after_all_subscriptions=0)
        self.write()
        capture = self.analyze()["capture_metadata"]
        self.assertEqual(capture["status"], "RECORDED_STREAM_CONSISTENT")
        self.assertIn("NOT_SIMULATION_ENDPOINT_PAIR", capture["daily_close_limitations"])
        self.assertIn("ANALYZED_SYMBOL_WITH_ZERO_OBSERVATION_FRAMES", capture["daily_close_limitations"])
        self.close = "2026-12-15T16:00:00+08:00"
        capture = self.analyze()["capture_metadata"]
        self.assertIn("CUTOFF_NOT_INSIDE_OBSERVATION_WINDOW", capture["daily_close_limitations"])

    def test_exchange_identity_change_retained_even_with_same_statistics(self):
        self.rows = [self.event("quote_snapshot", i, "rb2701") for i in range(3)]
        self.rows[1]["data"]["ExchangeID"] = ""
        self.rows[2]["data"]["ExchangeID"] = "DCE"
        self.write()
        report = self.analyze()
        self.assertEqual([r["ExchangeID"] for r in
                          report["instruments"]["rb2701"]["after_stat_changes"]],
                         ["SHFE", "", "DCE"])


if __name__ == "__main__":
    unittest.main()
