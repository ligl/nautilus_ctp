#!/usr/bin/env python3
"""Compile our loopback-only SDK fixture and run the ignored native command test."""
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
                 "--lib", "execution::legacy_identity_fixture::tests::native_fixture_command_lifecycle",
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

        # Standard public LiveNode lifecycle: same compiled SDK, no identity files.
        for scenario, fee_mode in (
            *((scenario, "") for scenario in ("success", "insert-error", "insert-rejected", "insert-unknown-no-reply",
                         "insert-unknown-accepted", "insert-accepted-no-response", "cancel-error", "r1-fill", "r1-partial", "r1-query", "r1-query-canceled", "r2-close-yesterday-empty", "r2-availability", "r3-covered", "r3-working")),
            ("r1-fill", "rates"), ("r1-partial", "unknown"),
        ):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            if fee_mode:
                env["CTP_FIXTURE_FEE_MODE"] = fee_mode
            else:
                env.pop("CTP_FIXTURE_FEE_MODE", None)
            if scenario in ("r1-query", "r1-query-canceled"):
                env["CTP_FIXTURE_SCOPED_ORDER_QUERY"] = "1"
            else:
                env.pop("CTP_FIXTURE_SCOPED_ORDER_QUERY", None)
            print(f"standard fixture {scenario}, fee mode={fee_mode or 'oracle'}", flush=True)
            result = subprocess.run(
                ["cargo", "test", "--locked", "--no-default-features", "--features", args.family,
                 "--lib", "execution::tests::standard_execution::native_live_node_orders",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (scenario, result.returncode)
            assert "1 passed; 0 failed" in result.stdout, scenario
            inserts = 0 if scenario == "r3-working" else 2 if scenario in ("r1-fill", "r2-availability") else 1
            assert result.stdout.count("Fixture Trader received one order insert") == inserts, scenario
            actions = 1 if scenario in ("success", "cancel-error", "r1-partial",
                                        "insert-unknown-accepted", "insert-accepted-no-response", "r3-working") else 0
            assert result.stdout.count("Fixture Trader received one order action") == actions, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            if scenario in ("r1-query", "r1-query-canceled"):
                assert result.stdout.count("Fixture Trader received scoped query for accepted order") == 1, scenario
            if scenario == "r2-availability":
                assert "Strategy observed Core-cached native close availability and flat inventory" in result.stdout, scenario
            if scenario == "r2-close-yesterday-empty":
                assert "ERROR: yesterday close reached native SDK" not in result.stdout, scenario
            if scenario in ("r1-fill", "r3-covered"):
                assert result.stdout.count("Fixture Trader final funds report") >= 1, scenario
            if scenario == "r3-covered":
                assert result.stdout.count("Fixture Trader replayed covered historical trade") == 1, scenario
            if fee_mode == "rates":
                assert result.stdout.count("Fixture Trader rate query commission completed") == 1, scenario
            assert f"standard LiveNode execution: {scenario} PASS" in result.stdout, scenario


if __name__ == "__main__":
    main()
