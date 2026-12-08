"""Unit tests for the A/B parser and paired comparison."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("ab", Path(__file__).with_name("data-projection-ab.py"))
ab = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ab)


def sample():
    counts = {"raw": [3600, 0, 0, 0, 0], "quote-book-trade": [0, 3600, 3600, 3600, 3600],
              "bars-5-periods": [0] * 5, "all-projections": [3600] * 5}
    return "\n".join(f"DATA_BENCH profile={p} round={i} frames=3600 elapsed_ns=3600 "
                     f"frames_per_sec=100 p50_ns=10 p95_ns=20 p99_ns=30 max_ns=40 "
                     f"output_counts={c}" for p, c in counts.items() for i in range(4))


class TestAB(unittest.TestCase):
    def test_complete_workload(self):
        self.assertEqual(ab.parse_bench(sample())["raw"]["p50_ns"], 10)
        with self.assertRaises(ValueError):
            ab.parse_bench(sample().rsplit("\n", 1)[0])
        with self.assertRaises(ValueError):
            ab.parse_bench(sample() + "\n" + sample())
        with self.assertRaises(ValueError):
            ab.parse_bench(sample().replace("frames=3600", "frames=1"))

    def test_regression_direction(self):
        baseline = ab.parse_bench(sample())
        candidate = ab.parse_bench(sample().replace("frames_per_sec=100", "frames_per_sec=90")
                                   .replace("p50_ns=10", "p50_ns=11"))
        summary = ab.paired_summary([{"baseline": baseline, "candidate": candidate}])
        self.assertAlmostEqual(summary["raw"]["frames_per_sec"]["paired_regression_pct_median"], 10)
        self.assertAlmostEqual(summary["raw"]["p50_ns"]["paired_regression_pct_median"], 10)


if __name__ == "__main__":
    unittest.main()
