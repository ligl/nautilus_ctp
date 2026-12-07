#!/usr/bin/env python3
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "clock_audit", Path(__file__).with_name("research-native-clock-offsets.py"))
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


class ClockAuditTests(unittest.TestCase):
    def event(self, time="09:00:00", offset=0, connection="primary", symbol="rb2701"):
        event = {"domain": "MD", "kind": "quote_snapshot", "connection": connection,
                 "data": {"ActionDay": "20261008", "UpdateTime": time, "UpdateMillisec": 500,
                          "TradingDay": "20261008", "InstrumentID": symbol, "ExchangeID": "SHFE"},
                 "received_ns": "0"}
        source, _ = audit.parse_pair(event)
        event["received_ns"] = str(source + offset)
        return event

    def inspect(self, events):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "events.jsonl"
            path.write_text("\n".join(json.dumps(e) for e in events), encoding="utf-8")
            return audit.inspect(path, audit.PhaseLookup(None, None, {}))

    def test_exact_threshold_and_signed_steps(self):
        rows, result = self.inspect([
            self.event(offset=-2*audit.NS),
            self.event("09:00:01", offset=-2*audit.NS-1),
            self.event("09:00:00", offset=100),
        ])
        self.assertFalse(rows[0]["future_candidate"])
        self.assertTrue(rows[1]["future_candidate"])
        self.assertEqual(rows[1]["offset_step_ns"], -1)
        self.assertLess(rows[2]["source_step_ns"], 0)
        group = result["groups"][0]
        self.assertEqual((group["negative"], group["lead_gt_2s"], group["lead_eq_2s"]), (2, 1, 1))
        self.assertEqual(group["source_regressions"], 1)
        self.assertEqual(group["offset"]["min_ns"], -2*audit.NS-1)

    def test_separate_streams_and_lifecycle(self):
        rows, result = self.inspect([
            self.event(),
            self.event(connection="secondary"),
            self.event(symbol="hc2701"),
            {"domain": "MD", "kind": "front_disconnected", "connection": "primary"},
            self.event("09:00:01"),
        ])
        self.assertEqual(len(result["groups"]), 4)
        self.assertTrue(all(row["source_step_ns"] is None for row in rows))

    def test_bad_millis_breaks_adjacency_without_erasing_evidence(self):
        bad = self.event()
        bad["data"]["UpdateMillisec"] = 1000
        rows, result = self.inspect([self.event(), bad, self.event("09:00:02")])
        self.assertEqual(len(result["parse_errors"]), 1)
        self.assertEqual(len(rows), 2)
        self.assertIsNone(rows[-1]["source_step_ns"])

    def test_phase_labels_use_reported_day_plan(self):
        event = self.event()
        source, _ = audit.parse_pair(event)
        lookup = audit.PhaseLookup(Path("unused"), None, {"rb2701": ("SHFE", "RB")})
        lookup.cache[("SHFE", "RB", "20261008")] = [(source-1, source+1, "Continuous")]
        self.assertEqual(lookup.classify("rb2701", "SHFE", "20261008", source), "Continuous")
        self.assertEqual(lookup.classify("rb2701", "SHFE", "20261008", source+1), "ContinuousEnd")
        self.assertEqual(lookup.classify("rb2701", "SHFE", "20261008", source+2), "outside_reported_day_plan")


if __name__ == "__main__":
    unittest.main()
