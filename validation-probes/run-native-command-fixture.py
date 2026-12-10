#!/usr/bin/env python3
"""Compile our loopback-only SDK fixture and run the ignored native command test."""
import argparse
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile

def main():
    raise SystemExit("Legacy native-command validation retired on R1 refactor; use run-trader-r1-cleanup-fixture.py or the historical baseline 04dd50e.")
    parser = argparse.ArgumentParser()
    parser.add_argument("--headers", required=True, type=Path)
    parser.add_argument("--family", required=True, choices=("ctp", "openctp"))
    args = parser.parse_args()
    path = Path(__file__).with_name("tts-front-faults.py")
    spec = importlib.util.spec_from_file_location("ctp_fixture_helpers", path)
    helpers = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helpers)
    # Do not inherit any real broker configuration or fixture fault settings.
    env = {key: value for key, value in os.environ.items() if not key.startswith("CTP_")}
    with tempfile.TemporaryDirectory(prefix="ctp-command-sdk-fixture-") as directory:
        library = helpers.compile_trader_fixture(args.headers.resolve(), Path(directory))
        env["CTP_FIXTURE_COMMAND_LIBRARY"] = str(library.resolve())
        for scenario in ("success", "insert-error", "insert-rejected", "insert-unknown-no-reply",
                         "insert-unknown-accepted", "cancel-unknown", "cancel-error", "insert-conflicting-reply",
                         "insert-accepted-no-response"):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            result = subprocess.run(
                ["cargo", "test", "--locked", "--no-default-features", "--features", args.family,
                 "--lib", "execution::intent_store::tests::native_fixture_command_lifecycle",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (scenario, result.returncode)
            assert "1 passed; 0 failed" in result.stdout, scenario
            assert result.stdout.count("Fixture Trader received one order insert") == 1, scenario
            actions = 1 if scenario in ("success", "cancel-unknown", "cancel-error") else 0
            assert result.stdout.count("Fixture Trader received one order action") == actions, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            assert f"native fixture command lifecycle: {scenario} PASS" in result.stdout, scenario

        env["CTP_FIXTURE_PRIVATE_ORDER_FILE"] = str(Path(directory) / "private-order")
        env["CTP_FIXTURE_PRIVATE_CANCEL_FILE"] = str(Path(directory) / "private-cancel")
        env["CTP_FIXTURE_PRIVATE_TRADE_FILE"] = str(Path(directory) / "private-trade")
        for scenario in ("private-worker-handoff", "private-worker-first-canceled", "private-worker-fill", "private-worker-multi-order", "private-worker-close", "private-worker-close-core-conflict", "private-worker-close-dispatched-conflict"):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            result = subprocess.run(
                ["cargo", "test", "--locked", "--no-default-features", "--features", args.family,
                 "--lib", "execution::intent_store::tests::native_fixture_private_worker_handoff",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (scenario, result.returncode)
            assert "1 passed; 0 failed" in result.stdout
            accepted = 2 if scenario == "private-worker-handoff" else 1 if scenario == "private-worker-multi-order" else 0
            assert result.stdout.count("Fixture Trader isolated accepted order") == accepted, scenario
            filled_scenario = scenario in ("private-worker-fill", "private-worker-multi-order")
            canceled = 0 if filled_scenario or scenario.startswith("private-worker-close") else 1
            fills = 1 if filled_scenario else 0
            assert result.stdout.count("Fixture Trader isolated canceled order") == canceled, scenario
            assert result.stdout.count("Fixture Trader isolated filled order") == fills, scenario
            assert result.stdout.count("Fixture Trader isolated opening trade") == fills, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            inserts = 2 if scenario == "private-worker-close" else 0
            assert result.stdout.count("Fixture Trader received one order insert") == inserts, scenario
            assert "Fixture Trader received one order action" not in result.stdout
            assert not any("retired with" in line and "unresolved private observations" in line
                           for line in result.stdout.splitlines()), scenario
            assert "native fixture private worker handoff PASS" in result.stdout


if __name__ == "__main__":
    main()
