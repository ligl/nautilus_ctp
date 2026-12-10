#!/usr/bin/env python3
"""Loopback-only SDK fixture for R1.0; never sends orders."""
import argparse
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--headers", required=True, type=Path)
    parser.add_argument("--family", required=True, choices=("ctp", "openctp"))
    args = parser.parse_args()
    helper = Path(__file__).with_name("tts-front-faults.py")
    spec = importlib.util.spec_from_file_location("ctp_fixture_helpers", helper)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    env = {key: value for key, value in os.environ.items() if not key.startswith("CTP_")}
    with tempfile.TemporaryDirectory(prefix="ctp-r1-cleanup-fixture-") as directory:
        library = module.compile_trader_fixture(args.headers.resolve(), Path(directory))
        env["CTP_R1_CLEANUP_FIXTURE_LIBRARY"] = str(library.resolve())
        env["CTP_FIXTURE_SEND_SCENARIO"] = "success"
        for nonempty in (False, True):
            case = env.copy()
            if nonempty:
                case["CTP_FIXTURE_SETTLED_TRADE"] = "1"
            result = subprocess.run(
                ["cargo", "test", "--locked", "--no-default-features", "--features", args.family,
                 "--lib", "execution::tests::native_r1_cleanup_read_only_fixture",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=case, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (nonempty, result.returncode)
            assert "1 passed; 0 failed" in result.stdout, "Fixture test did not execute"
            assert f"R1 cleanup read-only fixture PASS: nonempty={str(nonempty).lower()}" in result.stdout
            assert result.stdout.count("Fixture Trader released") == 1
            assert "Fixture Trader received one order insert" not in result.stdout
            assert "Fixture Trader received one order action" not in result.stdout


if __name__ == "__main__":
    main()
