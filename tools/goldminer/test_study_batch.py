import unittest
from datetime import timedelta
from decimal import Decimal

import compare_snapshots as cs
import goldminer_tool as gm
from study_batch import state_study, time_study


def row(i, volume=1, turnover=10, price="1.2"):
    return cs.Snapshot(gm.stamp("2026-12-14 09:00") + timedelta(milliseconds=500*i),
                       i, (volume, Decimal(turnover), Decimal(price), Decimal(1), Decimal(2),
                           Decimal(1), Decimal(100), Decimal(1), 2, Decimal(2), 3))


class StudyTests(unittest.TestCase):
    def test_multiset_duplicate_and_order_are_distinct(self):
        n = [row(0), row(1), row(2, 2)]
        g = [row(0, 2), row(1), row(2)]
        report = state_study(n, g)
        self.assertEqual(report["common_multiset_rows"], 3)
        self.assertFalse(report["native_sequence_is_subsequence_of_gm"])
        self.assertEqual(report["unique_state_pairs"]["pairs"], 1)

    def test_subsequence_with_insertions(self):
        n = [row(0), row(2, 2)]
        g = [row(1), row(2, 3), row(3, 2)]
        report = state_study(n, g)
        self.assertTrue(report["native_sequence_is_subsequence_of_gm"])
        self.assertEqual(report["gm_multiset_excess"], 1)
        self.assertEqual(report["unique_state_pairs"]["offset_us_top"], [["500000", 2]])

    def test_projection_preserves_excluded_field_difference(self):
        n, g = [row(0, turnover=100)], [row(1, turnover=10)]
        self.assertEqual(state_study(n, g)["common_multiset_rows"], 0)
        report = state_study(n, g, (1,))
        self.assertEqual(report["common_multiset_rows"], 1)
        detail = report["unique_state_pairs"]["excluded_field_differences"]["turnover"]
        self.assertEqual(detail["ratio_gm_over_native_top"], [["1/10", 1]])
        self.assertEqual(detail["delta_range"], ["-90", "-90"])

    def test_time_pairs_do_not_choose_ambiguous_groups(self):
        report = time_study([row(0), row(1)], [row(1, price="1.2000000000000001"),
                             row(2), row(2)], timedelta(milliseconds=500))
        self.assertEqual(report["pairs"], 1)
        self.assertEqual(report["ambiguous_common_time_groups"], 1)
        self.assertEqual(report["excluded_field_differences"]["last"]["delta_range"], ["1E-16", "1E-16"])
