#!/usr/bin/env python3
"""Research contract tests; not production Rust scheduling tests."""
import importlib.util
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "boundary_research", Path(__file__).with_name("research-joinquant-boundaries.py")
)
research = importlib.util.module_from_spec(spec)
spec.loader.exec_module(research)
MIN = timedelta(minutes=1)
MS = timedelta(milliseconds=1)
ZERO = timedelta(0)


class BoundaryResearchTests(unittest.TestCase):
    def setUp(self):
        self.start = datetime(2026, 12, 3, 10, 0, tzinfo=timezone.utc)
        self.cutoff = self.start + MIN
        self.phase_end = self.start + 5 * MIN

    def index(self, t, profile, width=1):
        return research.window_index(
            t-self.start, t, self.start, self.phase_end,
            t == self.phase_end, profile, width
        )

    def test_exact_ordinary_boundary_is_next_window(self):
        for profile in ("plain", "half_second"):
            self.assertEqual(self.index(self.cutoff, profile), 1)

    def test_ordinary_half_second_is_profile_specific(self):
        t = self.cutoff - 500 * MS
        self.assertEqual(self.index(t, "plain"), 0)
        self.assertEqual(self.index(t, "half_second"), 1)
        self.assertEqual(self.index(t, "half_second", width=5), 0)

    def test_exact_phase_end_and_final_half_second_stay_left(self):
        for profile in ("plain", "half_second"):
            for t in (self.phase_end, self.phase_end - 500 * MS):
                self.assertEqual(self.index(t, profile), 4)
                self.assertEqual(self.index(t, profile, width=5), 0)

    def test_boundary_receipt_is_admitted(self):
        self.assertTrue(research.admitted(self.cutoff, self.cutoff, ZERO))
        self.assertFalse(research.admitted(self.cutoff + MS, self.cutoff, ZERO))

    def test_phase_end_receipt_requires_same_time_admission(self):
        self.assertTrue(research.admitted(self.phase_end, self.phase_end, ZERO))
        self.assertFalse(research.admitted(self.phase_end + MS, self.phase_end, ZERO))

    def test_late_empty_window_cannot_reopen(self):
        # Admission depends on the assigned end, not whether a bar exists.
        t = self.cutoff - 500 * MS
        self.assertEqual(self.index(t, "plain"), 0)
        self.assertTrue(research.admitted(t + 500 * MS, self.cutoff, ZERO))
        self.assertFalse(research.admitted(t + 501 * MS, self.cutoff, ZERO))

    def test_late_quantity_can_be_timely_for_parent(self):
        t = self.cutoff - 500 * MS
        received = t + 501 * MS
        self.assertFalse(research.admitted(received, self.cutoff, ZERO))
        self.assertTrue(research.admitted(received, self.phase_end, ZERO))

    def test_grace_is_a_distinct_policy(self):
        received = self.phase_end + 2 * MIN / 60
        self.assertTrue(research.admitted(received, self.phase_end, 2000 * MS))
        self.assertFalse(research.admitted(received + MS, self.phase_end, 2000 * MS))


if __name__ == "__main__":
    unittest.main()
