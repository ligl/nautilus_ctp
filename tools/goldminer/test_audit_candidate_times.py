import unittest
import goldminer_tool as gm
import test_plan_completion as tpc
from collections import Counter
from dataclasses import replace
from datetime import timedelta

import audit_candidate_times as audit
import plan_completion as pc
from test_study_batch import row


def fixture(native_shifts=None):
    n = [row(i, volume=v) for i, v in enumerate([1, 3, 4, 6])]
    g = [row(i, volume=v) for i, v in enumerate([1, 2, 3, 4, 5, 6])]
    base = n[0].time
    n = [replace(r, time=base+timedelta(seconds=i)) for i, r in enumerate(n)]
    g = [replace(r, time=base+timedelta(seconds=t, milliseconds=500))
         for r, t in zip(g, [0, .5, 1, 2, 2.5, 3])]
    if native_shifts:
        g = [replace(r, time=r.time+timedelta(milliseconds=delta))
             for r, delta in zip(g, native_shifts)]
    records = list(pc.decisions(n, g, [r.values for r in n], [r.values for r in g]))
    counts = {s: Counter(d["status"] for d in records if d["row"]["source"] == s)
              for s in ("native", "gm")}
    return records, {"counts": counts, "native_rows": len(n), "gm_rows": len(g),
                     "native_window": [str(base), str(base+timedelta(seconds=4))],
                     "bounded_excess": {"forced_extra_rows": 2, "ambiguous_extra_multiplicity": 0}}


class TimingTests(unittest.TestCase):
    def test_constant_observed_but_never_qualified(self):
        records, m = fixture()
        report, candidates = audit.inspect_decisions(records, m)
        self.assertEqual(report["matched_offset_us_by_native_half"], [{500000: 2}, {500000: 2}])
        self.assertEqual(report["fixed_offset_study"], "SAME_CONSTANT_OBSERVED_IN_BOTH_HALVES")
        self.assertEqual(report["candidate_compatibility_with_first_half_offsets"], {"one": 2})
        self.assertEqual(report["native_time_qualified_rows"], 0)
        self.assertEqual(len(candidates), 2)
        for candidate in candidates:
            self.assertEqual(candidate["conditional_bound_width_us"], 1000000)
            self.assertEqual(candidate["native_time_qualification"], "UNKNOWN")
            self.assertNotIn("native_timestamp", candidate)

    def test_minute_conditional_interior_exception_not_monotone(self):
        self.assertEqual(audit.minute_membership(59_499_000, 59_501_000, 120_000_000),
                         {"civil_half_open": 1, "exact_59_500_exception": 2})

    def test_minute_exact_exception_and_phase_end(self):
        self.assertEqual(audit.minute_membership(59_500_000, 59_500_000, 120_000_000),
                         {"civil_half_open": 1, "exact_59_500_exception": 1})
        self.assertEqual(audit.minute_membership(59_499_000, 59_501_000, 60_000_000),
                         {"civil_half_open": 1, "exact_59_500_exception": 1})

    def test_minute_closed_interval_crosses_boundary(self):
        self.assertEqual(audit.minute_membership(59_900_000, 60_000_000, 120_000_000),
                         {"civil_half_open": 2, "exact_59_500_exception": 2})
        with self.assertRaises(ValueError):
            audit.minute_membership(59_000_000, 60_000_000, 60_000_000)

    def test_shift_falsified_by_holdout(self):
        records, m = fixture([0, 0, 0, 100, 100, 100])
        report, _ = audit.inspect_decisions(records, m)
        self.assertEqual(report["fixed_offset_study"], "REJECTED_BY_SECOND_HALF")

    def test_nonconstant_training(self):
        records, m = fixture([0, 0, 100, 0, 0, 0])
        report, _ = audit.inspect_decisions(records, m)
        self.assertEqual(report["fixed_offset_study"], "FIRST_HALF_NOT_CONSTANT")

    def test_duplicate_reference_rejected(self):
        records, m = fixture()
        with self.assertRaises(ValueError):
            audit.inspect_decisions(records+[records[0]], m)

    def test_mismatched_references_rejected(self):
        records, m = fixture()
        d = next(r for r in records if r["status"] == "matched")
        d["counterpart"]["source_label"] = "2026-01-01 00:00:00+08:00"
        with self.assertRaises(ValueError):
            audit.inspect_decisions(records, m)

    def test_nonadjacent_bounds_rejected(self):
        records, m = fixture()
        d = next(r for r in records if r["status"] == "extra_candidate")
        d["possible_successor_range"] = d["possible_predecessor_range"]
        with self.assertRaises(ValueError):
            audit.inspect_decisions(records, m)

    def test_outside_scope_rejected(self):
        records, m = fixture()
        m["native_window"][1] = m["native_window"][0]
        with self.assertRaises(ValueError):
            audit.inspect_decisions(records, m)

    def test_unresolved_input_rejected(self):
        records, m = fixture()
        m["counts"]["native"]["unresolved"] = 1
        with self.assertRaises(ValueError):
            audit.inspect_decisions(records, m)


class TimingIntegrationTests(unittest.TestCase):
    setUp = tpc.CompletionIntegrationTests.setUp
    plan = tpc.CompletionIntegrationTests.plan
    def test_audit_artifact_and_reject_tampering(self):
        entry, folder = self.plan("timing-plan")
        plan = folder.parent
        summary = {"symbols": {self.symbol: entry},
                   "implementation_sha256": pc.implementation_hashes(),
                   "native_sha256": gm.sha(self.native)}
        out = self.root / "audit"
        out.mkdir()
        report = audit.audit_symbol(plan, summary, self.symbol, out)
        self.assertEqual(report["candidate_rows"], 1)
        self.assertEqual(report["conditional_minute_membership"]["civil_half_open"], {"single": 1})
        self.assertTrue(report["current_adapter_bar_product_supported"])
        self.assertEqual(report["native_time_qualified_rows"], 0)
        self.assertEqual(report["candidate_bounds_sha256"],
                         gm.sha(out / self.symbol / "candidate-time-bounds.jsonl"))
        self.page.write_text("tampered")
        with self.assertRaisesRegex(ValueError, "original input checksum"):
            audit.audit_symbol(plan, summary, self.symbol, out)
        self.page.write_bytes(self.ticks.read_bytes())
        with (folder / "decisions.jsonl").open("a") as f:
            f.write("{}\n")
        with self.assertRaisesRegex(ValueError, "plan checksum"):
            audit.audit_symbol(plan, summary, self.symbol, out)


if __name__ == "__main__":
    unittest.main()
