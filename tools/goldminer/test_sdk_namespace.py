"""Regression for an installed GM namespace preloaded at interpreter startup."""
import subprocess
import sys
import unittest
from pathlib import Path


class SdkNamespaceTests(unittest.TestCase):
    def test_cli_entrypoints_with_preloaded_sdk_namespace(self):
        here = str(Path(__file__).resolve().parent)
        program = """
import runpy
import sys
import types
from pathlib import Path

here, entry = sys.argv[1:]
sys.path.insert(0, here)
sdk = types.ModuleType("gm")
sdk.__path__ = []
sys.modules["gm"] = sdk
sys.argv = [str(Path(here) / entry), "--help"]
try:
    runpy.run_path(sys.argv[0], run_name="__main__")
except SystemExit as exc:
    assert exc.code == 0, exc.code
else:
    raise AssertionError("expected help exit")
assert sys.modules["gm"] is sdk
"""
        for entry in ("gm.py", "goldminer_tool.py", "compare_snapshots.py",
                      "compare_batch.py", "calendar_probe.py"):
            with self.subTest(entry=entry):
                result = subprocess.run([sys.executable, "-B", "-c", program, here, entry],
                                        capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("usage:", result.stdout)
