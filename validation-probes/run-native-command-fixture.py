#!/usr/bin/env python3
"""Compile our loopback-only SDK fixture and run the ignored native command test."""
import argparse
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import select
import socket
import time


def verify_core_persistence(command, env, directory):
    with socket.socket() as socket_guard:
        socket_guard.bind(("127.0.0.1", 0))
        port = socket_guard.getsockname()[1]
    server = subprocess.Popen(
        ["redis-server", "--bind", "127.0.0.1", "--port", str(port), "--save", "",
         "--appendonly", "no", "--protected-mode", "yes", "--dir", str(directory)],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    try:
        deadline = time.monotonic() + 10
        output = b""
        while b"Ready to accept connections" not in output:
            remaining = deadline - time.monotonic()
            assert remaining > 0 and select.select([server.stdout], [], [], remaining)[0], output
            received = os.read(server.stdout.fileno(), 4096)
            assert received, output
            output += received
        env["CTP_FIXTURE_REDIS_PORT"] = str(port)
        env["CTP_FIXTURE_SEND_SCENARIO"] = "r1-fill"
        env["CTP_FIXTURE_SCOPED_ORDER_QUERY"] = "1"
        env["CTP_FIXTURE_IDENTITY_DIR"] = str(directory / "redis-order-identity")
        for test, marker in (
            ("native_live_node_orders", "native LiveNode orders: r1-fill PASS"),
            ("native_live_node_restores_core_order_and_position", "native LiveNode Core Redis restore PASS"),
        ):
            result = subprocess.run(
                [*command, f"execution::tests::live_fixture::{test}",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0 and marker in result.stdout, test
            inserts = 2 if test == "native_live_node_orders" else 0
            assert result.stdout.count("Fixture Trader received one order insert") == inserts
    finally:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()
        server.stdout.close()

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--headers", required=True, type=Path)
    parser.add_argument("--family", required=True, choices=("ctp", "openctp"))
    parser.add_argument("--core-persistence", action="store_true")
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
        command = ["cargo", "test", "--locked", "--no-default-features", "--features", args.family,
                   "--lib"]
        if args.core_persistence:
            verify_core_persistence(command, env, Path(directory))
            return
        for scenario in ("success", "insert-error", "insert-rejected", "insert-unknown-no-reply",
                         "insert-unknown-accepted", "cancel-unknown", "cancel-error", "insert-conflicting-reply",
                         "insert-accepted-no-response"):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            result = subprocess.run(
                [*command, "execution::intent_store::tests::native_fixture_command_lifecycle",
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
        del env["CTP_FIXTURE_SEND_SCENARIO"]
        env["CTP_FIXTURE_SCOPED_ORDER_QUERY"] = "1"
        for test, marker in (
            ("native_scoped_order_query", "native scoped order query PASS"),
            ("native_live_node_provider_account", "native provider account PASS"),
        ):
            result = subprocess.run(
                [*command, f"execution::tests::{test}",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, test
            assert marker in result.stdout, test
            assert "Fixture Trader received one order insert" not in result.stdout, test
            assert "Fixture Trader received one order action" not in result.stdout, test
            assert result.stdout.count("Fixture Trader released") == 1, test

        for scenario, inserts, actions in (
            ("success", 1, 1),
            ("insert-error", 1, 0),
            ("insert-rejected", 1, 0),
            ("insert-unknown-no-reply", 1, 0),
            ("cancel-error", 1, 1),
            ("r1-fill", 2, 0),
            ("r1-partial", 1, 1),
            ("r1-query", 1, 0),
            ("intent-write-error", 0, 0),
        ):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            env["CTP_FIXTURE_IDENTITY_DIR"] = str(Path(directory) / f"identity-{scenario}")
            result = subprocess.run(
                [*command, "execution::tests::live_fixture::native_live_node_orders",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, scenario
            assert f"native LiveNode orders: {scenario} PASS" in result.stdout, scenario
            assert result.stdout.count("Fixture Trader received one order insert") == inserts, scenario
            assert result.stdout.count("Fixture Trader received one order action") == actions, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            if scenario == "r1-query":
                assert result.stdout.count("Fixture Trader received scoped query for accepted order") == 1

        env["CTP_FIXTURE_IDENTITY_DIR"] = str(Path(directory) / "identity-takeover")
        env["CTP_FIXTURE_SEND_SCENARIO"] = "r1-takeover"
        start = subprocess.run(
            [*command, "execution::tests::live_fixture::native_live_node_orders",
             "--", "--exact", "--ignored", "--nocapture"],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
        )
        print(start.stdout, flush=True)
        assert start.returncode != 0 and "exit status: 73" in start.stdout
        assert start.stdout.count("Fixture Trader received one order insert") == 1
        recovery = subprocess.run(
            [*command, "execution::tests::live_fixture::native_live_node_retained_identity_blocks_startup",
             "--", "--exact", "--ignored", "--nocapture"],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
        )
        print(recovery.stdout, flush=True)
        assert recovery.returncode == 0
        assert "native LiveNode retained identity PASS" in recovery.stdout
        assert "Fixture Trader received one order insert" not in recovery.stdout
        assert "Fixture Trader received one order action" not in recovery.stdout
        assert recovery.stdout.count("Fixture Trader released") == 1




if __name__ == "__main__":
    main()
