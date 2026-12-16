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


class AnchorAndHypothesisTests(unittest.TestCase):
    def test_anchor_bounded_excess_distinguishes_edges_and_states(self):
        from study_batch import anchor_gaps
        n = [row(0, 1), row(2, 2), row(3, 2), row(5, 3)]
        g = [row(0, 9), row(1, 1), row(2, 2), row(3, 4),
             row(4, 2), row(5, 2), row(6, 3), row(7, 9)]
        report = anchor_gaps(n, g)
        self.assertEqual(report["gm_prefix_rows"], 1)
        self.assertEqual(report["gm_suffix_rows"], 1)
        self.assertEqual(report["interior_gm_excess_rows"], 2)
        self.assertEqual(report["interior_gm_excess_state_absent_in_native_window"], 1)
        self.assertEqual(report["interior_gm_excess_state_seen_in_native_window"], 1)

    def test_crossed_anchors_are_unresolved(self):
        from study_batch import anchor_gaps
        n = [row(0, 1), row(1, 2)]
        g = [row(0, 2), row(1, 1)]
        self.assertEqual(anchor_gaps(n, g)["status"], "UNRESOLVED_ANCHORS")

    def test_missing_native_state_is_not_an_excess_only_gap(self):
        from study_batch import anchor_gaps
        n = [row(0, 1), row(1, 2), row(2, 3)]
        g = [row(0, 1), row(1, 4), row(2, 3)]
        report = anchor_gaps(n, g)
        self.assertEqual(report["unresolved_intervals"], 1)
        self.assertEqual(report["interior_gm_excess_rows"], 0)

    def test_price_grid_preserves_raw_and_rejects_off_grid(self):
        from study_batch import price_grid
        a, b = [row(0, price="1.2000000000001")], [row(1, price="1.2")]
        na, diag = price_grid(a, Decimal("0.1"))
        nb, _ = price_grid(b, Decimal("0.1"))
        self.assertEqual(na[0].values, nb[0].values)
        self.assertEqual(diag["nonzero_residuals"], {"last": 1})
        self.assertEqual(a[0].values[2], Decimal("1.2000000000001"))
        with self.assertRaisesRegex(ValueError, "off-grid price"):
            price_grid([row(0, price="1.2001")], Decimal("0.1"))

    def test_turnover_multiplier_only_changes_diagnostic_key(self):
        from study_batch import scaled_turnover
        a, b = [row(0, turnover=10)], [row(1, turnover=100)]
        self.assertEqual(scaled_turnover(a, 10)[0].values, b[0].values)
        self.assertEqual(a[0].values[1], Decimal(10))
