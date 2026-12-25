#!/usr/bin/env python3
import contextlib
import csv
import importlib.util
import io
import json
import subprocess
import sys
import tempfile
import unittest
from datetime import date, datetime, timedelta
from decimal import Decimal
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "native_boundary", Path(__file__).with_name("research-native-boundary-latency.py"))
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


class MappedProgressTests(unittest.TestCase):
    def test_exact_shift_can_regress_after_a_zero_delta_observation(self):
        a = datetime(2026, 12, 1, 9)
        b = a + timedelta(minutes=75)
        high = {}
        for ms, quantity in [(59500, 0), (59800, 2), (59900, 3), (60000, 1)]:
            t = a + timedelta(milliseconds=ms)
            for policy in ("plain", "half_second"):
                idx = audit.research.window_index(t-a, t, a, b, False, policy, 1)
                result = audit.track_window_progress(high, policy, 1, idx, t, quantity)
                if policy == "half_second" and ms in (59800, 59900):
                    self.assertEqual((result["prior_index"], result["index"], result["quantity"]), (1, 0, quantity))
                    self.assertEqual(result["prior_source"], (a + timedelta(milliseconds=59500)).isoformat())
                else:
                    self.assertIsNone(result)

    def test_phase_end_and_parent_do_not_regress(self):
        a = datetime(2026, 12, 1, 10)
        b = a + timedelta(minutes=15)
        high = {}
        for t in (a+timedelta(seconds=59.5), a+timedelta(seconds=59.8),
                  b-timedelta(milliseconds=500), b):
            idx = audit.research.window_index(t-a, t, a, b, t == b, "half_second", 5)
            self.assertIsNone(audit.track_window_progress(high, "half_second", 5, idx, t, 1))
        self.assertEqual(high["half_second", 5][0], 10)


DAY = date(2026, 12, 16)
SCRIPT = Path(__file__).with_name("research-native-boundary-latency.py")


def definition(exchange, raw, product, multiplier=10):
    return {
        "domain": "Trader", "kind": "instrument", "connection": "trader",
        "request_id": 1, "is_last": True, "error_id": 0,
        "data": {"InstrumentID": raw, "ExchangeID": exchange, "ProductID": product,
                 "ProductClass": "1", "DeliveryYear": 2027, "DeliveryMonth": 1,
                 "OpenDate": "20260101", "ExpireDate": "20270131",
                 "VolumeMultiple": multiplier, "PriceTick": "1"},
    }


def quote(exchange, raw, t, volume, turnover, price="100"):
    return {"domain": "MD", "kind": "quote_snapshot", "connection": "md",
            "received_ns": str(audit.common.ns(t) + 50_000_000),
            "data": {"InstrumentID": raw, "ExchangeID": exchange,
                     "TradingDay": DAY.strftime("%Y%m%d"), "ActionDay": t.strftime("%Y%m%d"),
                     "UpdateTime": t.strftime("%H:%M:%S"),
                     "UpdateMillisec": t.microsecond // 1000,
                     "Volume": volume, "Turnover": turnover, "LastPrice": price}}


def capture(path, exchange, raw, product, rows, multiplier=10, complete=True):
    instrument = definition(exchange, raw, product, multiplier)
    instrument["is_last"] = complete
    events = [instrument,
              {"domain": "MD", "kind": "front_connected", "connection": "md"},
              {"domain": "MD", "kind": "subscribe", "connection": "md", "is_last": True,
               "data": {"InstrumentID": raw}}]
    events.extend(quote(exchange, raw, *row) for row in rows)
    path.write_text("".join(json.dumps(e) + "\n" for e in events), encoding="utf-8")


class SixExchangeAuditTests(unittest.TestCase):
    def analyze(self, path, exchange, raw, product, metadata=True):
        evidence = audit.instrument_evidence(path, exchange, raw, DAY) if metadata else None
        output = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()):
            report = audit.audit(path, raw.lower(), DAY, "md", csv.writer(output),
                                 exchange=exchange, product=product, metadata=evidence)
        return report, list(csv.reader(io.StringIO(output.getvalue())))

    def test_six_exchange_calendars_and_candidate_regressions(self):
        # Synthetic samples, not evidence of any actual exchange convention.
        instruments = [("SHFE", "al2701", "AL"), ("INE", "sc2701", "SC"),
                       ("DCE", "y2701", "Y"), ("CZCE", "MA701", "MA"),
                       ("CFFEX", "IF2701", "IF"), ("GFEX", "ps2701", "PS")]
        with tempfile.TemporaryDirectory() as tmp:
            for exchange, raw, product in instruments:
                with self.subTest(exchange=exchange):
                    t = datetime(2026, 12, 16, 13, 30, 59, tzinfo=audit.common.TZ)
                    unit = 100 if exchange == "CZCE" else 1000
                    rows = [(t, 10, "10000"), (t+timedelta(milliseconds=500), 10, "10000"),
                            (t+timedelta(milliseconds=800), 11, str(10000+unit)),
                            (t+timedelta(seconds=1), 12, str(10000+2*unit))]
                    path = Path(tmp) / f"{exchange}.jsonl"
                    capture(path, exchange, raw, product, rows)
                    result, csv_rows = self.analyze(path, exchange, raw, product)
                    self.assertEqual(result["status"], "DIAGNOSTIC_ONLY")
                    self.assertEqual(result["source"]["snapshots"], 4)
                    self.assertEqual(result["source"]["continuous_positive_quantity"], 2)
                    self.assertEqual(result["mapped_window_progress"]["plain"][1],
                                     {"regressed_observations": 0, "regressed_quantity": 0})
                    self.assertEqual(result["mapped_window_progress"]["half_second"][1],
                                     {"regressed_observations": 1, "regressed_quantity": 1})
                    expected = "price_times_qty" if exchange == "CZCE" else "price_times_qty_times_multiplier"
                    self.assertEqual(result["amount_hypotheses_by_phase_relation"]["same_continuous"][expected], 2)
                    self.assertEqual(len(result["amount_hypothesis_witnesses"]["same_continuous"][expected]), 2)
                    self.assertEqual(result["positive_amount_hypotheses_by_observed_quantity"]["same_continuous"]["one_observed_unit"][expected], 2)
                    phase = next(p for p in result["phase_observations"] if p["snapshots"])
                    self.assertEqual(phase["milliseconds"][500], 1)
                    self.assertEqual(phase["mapped_window_regressions"]["half_second"][1]["quantity"], 1)
                    self.assertEqual(result["instrument_evidence"]["volume_multiple"], 10)
                    self.assertTrue(any(p["snapshots"] == 0 for p in result["phase_observations"]))
                    self.assertTrue(any(row[0].startswith(exchange + ".") for row in csv_rows))

    def test_auction_phase_and_raw_turnover_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "ma.jsonl"
            t = datetime(2026, 12, 16, 8, 58, 59, tzinfo=audit.common.TZ)
            capture(path, "CZCE", "MA701", "MA", [
                (t, 0, "0"),
                (t+timedelta(seconds=1), 2, "200"),
                (t+timedelta(seconds=30), 3, "300"),
                (t+timedelta(seconds=61), 4, "400"),
            ])
            report, _ = self.analyze(path, "CZCE", "MA701", "MA")
            counts = report["amount_hypotheses_by_phase_relation"]
            for relation in ("ordering_to_matching", "same_auction_matching", "matching_to_continuous"):
                self.assertEqual(counts[relation]["price_times_qty"], 1)
            # The research audit records observed increments, not auction attribution.
            self.assertEqual(report["source"]["noncontinuous_positive_quantity"], 3)
            self.assertEqual(report["source"]["continuous_positive_quantity"], 1)
            witness = report["amount_hypothesis_witnesses"]["ordering_to_matching"]["price_times_qty"][0]
            self.assertEqual((witness["previous_line"], witness["line"], witness["turnover_delta"]), (4, 5, "200"))

    def test_ine_cross_midnight_preserves_native_action_day(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sc.jsonl"
            t = datetime(2026, 12, 15, 23, 59, 59, tzinfo=audit.common.TZ)
            capture(path, "INE", "sc2701", "SC", [
                (t, 10, "10000"), (t+timedelta(seconds=1), 11, "11000")])
            report, _ = self.analyze(path, "INE", "sc2701", "SC")
            phase = next(p for p in report["phase_observations"] if p["snapshots"])
            self.assertEqual(phase["snapshots"], 2)
            self.assertTrue(phase["first_source"].startswith("2026-12-15"))
            self.assertTrue(phase["last_source"].startswith("2026-12-16"))
            self.assertEqual(report["source"]["continuous_positive_quantity"], 1)

    def test_amount_diagnostics_are_strict_and_unknowns_not_zero(self):
        D = Decimal
        self.assertEqual(audit.amount_class(D(0), D(100), D(100), 1, 1), "both_match")
        self.assertEqual(audit.amount_class(None, D(100), D(100), 1, 10), "missing_or_invalid_amount")
        self.assertEqual(audit.amount_class(D(100), D(50), D(100), 1, 10), "amount_regression")
        self.assertEqual(audit.amount_class(D(100), D(120), D(100), 0, 10), "zero_qty_amount_changed")
        self.assertEqual(audit.amount_class(D(0), D(101), D(100), 1, 10), "neither_matches")
        self.assertEqual(audit.amount_class(D(0), D(100), D(100), 1, None), "unknown_multiplier")
        for bad in (None, "NaN", "Infinity", "-1", str(sys.float_info.max)):
            self.assertIsNone(audit.raw_decimal(bad))
        self.assertEqual(audit.raw_decimal("0"), D(0))

    def test_cli_provenance_and_nonoverwrite(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "capture.jsonl"
            t = datetime(2026, 12, 16, 13, 30, tzinfo=audit.common.TZ)
            capture(path, "DCE", "y2701", "Y", [
                (t, 2, "2000"), (t+timedelta(seconds=1), 3, "3000")])
            source = audit.facts.sha(path)
            output, summary = root / "audit.csv", root / "audit.json"
            cmd = [sys.executable, str(SCRIPT), str(path), "--symbol", "DCE.y2701",
                   "--trading-day", str(DAY), "--output", str(output), "--summary", str(summary)]
            result = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads(summary.read_text())
            self.assertEqual(report["capture_sha256"], source)
            self.assertEqual(report["instrument_evidence"]["sha256"], source)
            self.assertIn("schedule.toml", report["calendar_sha256"])
            self.assertEqual(report["symbol"], "DCE.y2701")
            old = summary.read_bytes()
            retry = subprocess.run(cmd, capture_output=True, text=True)
            self.assertNotEqual(retry.returncode, 0)
            self.assertEqual(summary.read_bytes(), old)
            self.assertEqual(audit.facts.sha(path), source)

    def test_incomplete_query_and_wrong_exchange_fail_before_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "capture.jsonl"
            t = datetime(2026, 12, 16, 13, 30, tzinfo=audit.common.TZ)
            capture(path, "DCE", "y2701", "Y", [(t, 2, "2000")], complete=False)
            output, summary = root / "audit.csv", root / "audit.json"
            cmd = [sys.executable, str(SCRIPT), str(path), "--symbol", "DCE.y2701",
                   "--trading-day", str(DAY), "--output", str(output), "--summary", str(summary)]
            result = subprocess.run(cmd, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(output.exists())
            self.assertFalse(summary.exists())
            capture(path, "DCE", "y2701", "Y", [(t, 2, "2000")])
            events = path.read_text().splitlines()
            row = json.loads(events[-1])
            row["data"]["ExchangeID"] = "SHFE"
            events[-1] = json.dumps(row)
            path.write_text("\n".join(events) + "\n")
            result = subprocess.run(cmd, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unexpected exchange", result.stderr)
            self.assertFalse(output.exists())
            self.assertFalse(summary.exists())

    def test_explicit_time_only_does_not_invent_multiplier_or_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "snapshots.jsonl"
            t = datetime(2026, 12, 16, 13, 30, tzinfo=audit.common.TZ)
            path.write_text("".join(json.dumps(quote("", "y2701", *row)) + "\n"
                for row in [(t, 2, "2000"), (t+timedelta(seconds=1), 3, "3000")]))
            output, summary = root / "audit.csv", root / "audit.json"
            cmd = [sys.executable, str(SCRIPT), str(path), "--symbol", "DCE.y2701",
                   "--trading-day", str(DAY), "--output", str(output), "--summary", str(summary)]
            self.assertNotEqual(subprocess.run(cmd, capture_output=True).returncode, 0)
            result = subprocess.run(cmd + ["--snapshot-only", "--time-only"], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads(summary.read_text())
            self.assertTrue(report["snapshot_only"])
            self.assertIsNone(report["instrument_evidence"])
            self.assertEqual(report["source"]["blank_md_exchange"], 2)
            self.assertEqual(report["amount_hypotheses_by_phase_relation"]["same_continuous"]["unknown_multiplier"], 1)

    def test_failed_lifecycle_is_not_a_successful_observed_delta_audit(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "capture.jsonl"
            t = datetime(2026, 12, 16, 13, 30, tzinfo=audit.common.TZ)
            capture(path, "DCE", "y2701", "Y", [(t, 2, "2000")])
            with path.open("a") as out:
                out.write(json.dumps({"domain": "MD", "kind": "front_disconnected", "connection": "md"})+"\n")
            with self.assertRaisesRegex(ValueError, "uninterrupted"):
                self.analyze(path, "DCE", "y2701", "Y")


if __name__ == "__main__":
    unittest.main()
