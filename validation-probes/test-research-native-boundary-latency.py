#!/usr/bin/env python3
import importlib.util
import unittest
from datetime import datetime, timedelta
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


if __name__ == "__main__":
    unittest.main()
