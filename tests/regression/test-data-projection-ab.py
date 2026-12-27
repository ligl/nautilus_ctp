"""Unit tests for the A/B parser and paired comparison."""
import importlib.util
import json
import tempfile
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

    def test_benchmark_relocated_without_workload_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "src"
            source.mkdir()
            inline = source / "data.rs"
            inline.write_text("mod tests {\n    fn benchmark_data_projection_profiles() {\n        work();\n    }\n}\n")
            expected = ab.benchmark_body(root)
            (source / "data").mkdir()
            separate = source / "data/tests.rs"
            separate.write_text("fn benchmark_data_projection_profiles() {\n    work();\n}\n")
            with self.assertRaises(ValueError):
                ab.benchmark_body(root)
            inline.write_text("mod tests;\n")
            self.assertEqual(ab.benchmark_body(root), expected)
            separate.write_text("fn benchmark_data_projection_profiles() {\n    changed();\n}\n")
            self.assertNotEqual(ab.benchmark_body(root), expected)
            separate.unlink()
            with self.assertRaises(ValueError):
                ab.benchmark_body(root)

    def test_manifest_contract_only_accepts_known_inactive_feature(self):
        baseline = '[features]\ndefault = ["ctp"]\nctp = []\n[dependencies]\nanyhow = "1"\n'
        candidate = baseline.replace("[features]\n", ab.ALLOC_FEATURE_DECLARATION)
        self.assertEqual(ab.manifest_contract(baseline, baseline), "identical")
        self.assertEqual(ab.manifest_contract(baseline, candidate), "audited_inactive_hotpath_alloc")
        for changed in (
            candidate.replace('anyhow = "1"', 'anyhow = "2"'),
            candidate.replace('default = ["ctp"]', 'default = ["ctp", "hotpath-alloc"]'),
            candidate.replace("hotpath-alloc = []", 'hotpath-alloc = ["ctp"]'),
            candidate + "\n[profile.release]\nopt-level = 2\n",
        ):
            with self.assertRaises(ValueError):
                ab.manifest_contract(baseline, changed)

    def test_benchmark_contract_rejects_unreviewed_changes(self):
        from unittest.mock import patch
        before, after = "original", "reviewed candidate"
        approved = frozenset(ab.hashlib.sha256(x.encode()).hexdigest() for x in (before, after))
        self.assertEqual(ab.benchmark_contract(before, before)["mode"], "identical")
        with self.assertRaises(ValueError):
            ab.benchmark_contract(before, after)
        with patch.object(ab, "AUDITED_BENCHMARKS", approved):
            self.assertEqual(ab.benchmark_contract(before, after)["mode"], "audited_ordinary_workload")
            with self.assertRaises(ValueError):
                ab.benchmark_contract(before, after + " altered")

    def test_artifact_provenance(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            worktree = root / "source"
            target = root / "target"
            binary = target / "release/test"
            worktree.mkdir()
            manifest = worktree / "Cargo.toml"
            manifest.write_text('[features]\ndefault = ["ctp"]\n'
                                'ctp = ["ctp2rs/ctp_v6_7_13"]\n')
            artifact = {
                "reason": "compiler-artifact", "fresh": False,
                "features": ["ctp", "default"],
                "manifest_path": str(worktree / "Cargo.toml"),
                "target": {"name": "nautilus_ctp", "src_path": str(worktree / "src/lib.rs")},
                "profile": {"test": True, "opt_level": "3", "debug_assertions": False},
                "executable": str(binary),
            }
            self.assertEqual(ab.select_fresh_binary(json.dumps(artifact), worktree, target), binary)
            for bad in [
                dict(artifact, fresh=True),
                dict(artifact, features=["ctp", "default", "hotpath-alloc"]),
                dict(artifact, features=["openctp"]),
                dict(artifact, manifest_path=str(root / "other/Cargo.toml")),
                dict(artifact, executable=str(root / "other/test")),
                dict(artifact, target=dict(artifact["target"], src_path=str(root / "other/src/lib.rs"))),
                dict(artifact, profile=dict(artifact["profile"], opt_level="0")),
            ]:
                with self.assertRaises(ValueError):
                    ab.select_fresh_binary(json.dumps(bad), worktree, target)
            with self.assertRaises(ValueError):
                ab.select_fresh_binary(json.dumps(artifact) + "\n" + json.dumps(artifact), worktree, target)

            native_manifest = ('[features]\ndefault = []\nhotpath-alloc = []\n[dependencies]\n'
                               'ctp2rs = { default-features = false, features = ["v1alpha1", "ctp_v6_7_13"] }\n')
            manifest.write_text(native_manifest)
            ordinary = dict(artifact, features=["default"])
            self.assertEqual(ab.select_fresh_binary(json.dumps(ordinary), worktree, target), binary)
            for bad_features in (["ctp", "default"], [], ["default", "hotpath-alloc"],
                                 ["default", "high-precision"], ["default", "md-store"]):
                with self.assertRaises(ValueError):
                    ab.select_fresh_binary(json.dumps(dict(ordinary, features=bad_features)), worktree, target)
            manifest.write_text(native_manifest.replace('default-features = false', 'default-features = false, optional = true'))
            with self.assertRaises(ValueError):
                ab.select_fresh_binary(json.dumps(ordinary), worktree, target)
            manifest.write_text(native_manifest.replace('ctp_v6_7_13', 'ctp_v6_7_2'))
            with self.assertRaises(ValueError):
                ab.select_fresh_binary(json.dumps(ordinary), worktree, target)

    def test_identical_binaries_rejected(self):
        with self.assertRaises(ValueError):
            ab.require_distinct_binaries({"baseline": {"binary": "a"}, "candidate": {"binary": "a"}})
        ab.require_distinct_binaries({"baseline": {"binary": "a"}, "candidate": {"binary": "b"}})

    def test_soak_workload_and_pair_direction(self):
        def log(elapsed):
            return "\n".join(
                [f"DATA_SOAK day={day} frames_total={day * 43212} "
                 f"max_pending_per_series=2 pending_capacity=240 elapsed_ns={elapsed}"
                 for day in range(1, 21)]
                + ["PASS data-soak contracts=12 days=20 frames=864240"])
        baseline = ab.parse_soak(log(100))
        candidate = ab.parse_soak(log(110))
        self.assertEqual(baseline, {"elapsed_ns": 2000, "daily_median_ns": 100})
        summary = ab.paired_soak_summary([{"baseline": baseline, "candidate": candidate}])
        self.assertEqual(summary["elapsed_ns"]["paired_regression_pct_median"], 10)
        for bad in (log(100).replace("day=20 ", "day=19 "),
                    log(100).replace("pending_capacity=240", "pending_capacity=241"),
                    log(100).replace("frames_total=864240", "frames_total=864239"),
                    log(100).replace("elapsed_ns=100", "elapsed_ns=0"),
                    log(100).replace("PASS data-soak", "FAIL data-soak")):
            with self.assertRaises(ValueError):
                ab.parse_soak(bad)

    def test_regression_direction(self):
        baseline = ab.parse_bench(sample())
        candidate = ab.parse_bench(sample().replace("frames_per_sec=100", "frames_per_sec=90")
                                   .replace("p50_ns=10", "p50_ns=11"))
        summary = ab.paired_summary([{"baseline": baseline, "candidate": candidate}])
        self.assertAlmostEqual(summary["raw"]["frames_per_sec"]["paired_regression_pct_median"], 10)
        self.assertAlmostEqual(summary["raw"]["p50_ns"]["paired_regression_pct_median"], 10)


if __name__ == "__main__":
    unittest.main()
