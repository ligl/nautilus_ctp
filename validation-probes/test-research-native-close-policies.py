#!/usr/bin/env python3
"""Focused research-policy tests, not production runtime tests."""
import importlib.util
import unittest
from datetime import timedelta
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "close_policies", Path(__file__).with_name("research-native-close-policies.py")
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)
MIN = timedelta(minutes=1)
HALF = timedelta(milliseconds=500)


class ClosePoliciesTests(unittest.TestCase):
    def setUp(self):
        self.end = probe.common.stamp("2026-11-30T23:00:00+08:00")

    def test_exact_phase_end_stays_left(self):
        for p in ("plain", "half_second"):
            self.assertEqual(probe.allocate(self.end, p, self.end), self.end-MIN)

    def test_final_half_second_stays_left(self):
        for p in ("plain", "half_second"):
            self.assertEqual(probe.allocate(self.end-HALF, p, self.end), self.end-MIN)

    def test_ordinary_exact_and_half_second(self):
        t = self.end-MIN
        for p in ("plain", "half_second"):
            self.assertEqual(probe.allocate(t, p, self.end), t)
        self.assertEqual(probe.allocate(t-HALF, "plain", self.end), t-MIN)
        self.assertEqual(probe.allocate(t-HALF, "half_second", self.end), t)

    def test_progress_before_window_end(self):
        self.assertEqual(probe.close_at(1000, 900, None), 1000)
        self.assertEqual(probe.close_at(1000, 900, 400), 1000)

    def test_progress_missing_or_after_deadline(self):
        self.assertIsNone(probe.close_at(1000, None, None))
        self.assertEqual(probe.close_at(1000, None, 400), 400001000)
        self.assertEqual(probe.close_at(1000, 500001000, 400), 400001000)
        self.assertEqual(probe.close_at(1000, 200001000, 400), 200001000)

    def test_cutoff_includes_exact_receipt(self):
        from decimal import Decimal
        events = [(self.end, 1000, 2, Decimal("3000")),
                  (self.end, 1001, 1, Decimal("3001"))]
        self.assertEqual(probe.aggregate(events, 1000),
                         (Decimal("3000"), Decimal("3000"), Decimal("3000"), Decimal("3000"), 2))


if __name__ == "__main__":
    unittest.main()
