"""Cut or pause a local relay to test the read-only CTP LiveNode."""

import argparse
import asyncio
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
import time
from pathlib import Path
import re
import shlex
import signal
import subprocess
import tempfile
import tomllib
from urllib.parse import urlsplit
from uuid import uuid4


RECOVERY_FAULTS = {
    "new-order": "CTP execution changed during disconnection",
    "private-trade": "CTP private execution state changed before reconciliation",
}
STARTUP_FAILURES = {
    "trader-rates-wrong-scope": "CTP rate investor mismatch",
    "trader-fills-missing-fee": "Missing settled per-trade CTP commission",
    "trader-fills-detail-mismatch": "CTP position detail disagrees with verified opening fill",
    "trader-fills-overnight-no-history": "CTP position has no verified opening history",
    "trader-fills-overnight-no-fee": "missing field `commission`",
    "trader-fills-multi-no-fee": "Missing settled per-trade CTP commission for bu2701.SHFE on 20261201 trade 74",
    "trader-fills-stale-day": "CTP reconciliation batch spans trading days",
}
TRADER_FIXTURES = (
    "trader-empty", "trader-fills", "trader-rates", "trader-fills-overnight", "trader-fills-multi",
    "trader-fills-stop-during-recovery", "trader-fills-private-live", "trader-fills-command-replies", *STARTUP_FAILURES,
    *(f"trader-fills-{fault}" for fault in RECOVERY_FAULTS),
)
MULTI_FILLS = (
    ("rb2701.SHFE", "40", "70", "3098", "3.01"),
    ("rb2701.SHFE", "41", "71", "3100", "3.02"),
    ("hc2701.SHFE", "42", "73", "3179", "3.18"),
    ("bu2701.SHFE", "43", "74", "4399", "4.40"),
)
MULTI_POSITIONS = {
    "rb2701.SHFE": ("2", 2, "6.03"),
    "hc2701.SHFE": ("-1", 1, "3.18"),
    "bu2701.SHFE": ("1", 1, "4.40"),
}


class FrontRelay:
    def __init__(self, endpoint):
        peer = urlsplit(endpoint)
        self.peer = (peer.hostname, peer.port)
        self.active = set()
        self.connections = 0
        self.forwarded = 0
        self.forward_started_ns = None
        self.mode = "forward"
        self.accepted = asyncio.Event()

    async def serve(self, reader, writer):
        self.active.add(writer)
        self.connections += 1
        self.accepted.set()
        upstream = None
        pipes = []
        try:
            if self.mode in {"cut", "silent"}:
                await reader.read()
                return
            began_ns = time.time_ns()
            incoming, upstream = await asyncio.open_connection(*self.peer)
            self.forward_started_ns = began_ns
            self.forwarded += 1
            pipes = [
                asyncio.create_task(self.forward(reader, upstream)),
                asyncio.create_task(self.forward_replies(incoming, writer)),
            ]
            await asyncio.wait(pipes, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for pipe in pipes:
                pipe.cancel()
            await asyncio.gather(*pipes, return_exceptions=True)
            if upstream is not None:
                upstream.close()
            writer.close()
            self.active.discard(writer)

    @staticmethod
    async def forward(reader, writer):
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()

    async def forward_replies(self, reader, writer):
        while data := await reader.read(65536):
            if self.mode != "block-replies":
                writer.write(data)
                await writer.drain()

    def cut(self):
        self.mode = "cut"
        for writer in tuple(self.active):
            writer.close()


def clean_environment():
    env = os.environ.copy()
    for name in (
        "CTP_APP_ID", "CTP_AUTH_CODE", "CTP_TEST_RECONCILE", "CTP_TEST_ACCOUNT_ID",
        "CTP_PEER_INSTRUMENT", "CTP_EXTRA_INSTRUMENTS", "CTP_TEST_SETTLED_FEES", "CTP_TEST_SETTLED_HISTORY",
        "CTP_TEST_EXPECT_RECOVERED_POSITION", "CTP_FIXTURE_SETTLED_TRADE",
        "CTP_FIXTURE_RECOVERY_FAULT", "CTP_FIXTURE_RECOVERY_FAULT_FILE", "CTP_FIXTURE_PRIVATE_FILE",
        "CTP_FIXTURE_COMMAND_REPLIES", "CTP_FIXTURE_SEND_SCENARIO", "CTP_FIXTURE_COMMAND_LIBRARY",
        "CTP_FIXTURE_PRIVATE_ORDER_FILE", "CTP_FIXTURE_PRIVATE_CANCEL_FILE", "CTP_FIXTURE_PRIVATE_TRADE_FILE",
        "CTP_FIXTURE_LOGIN_DAY", "CTP_FIXTURE_MD_LOGIN_TIMEOUT_FRONT", "CTP_FIXTURE_MD_CUT_FILE",
        "CTP_FIXTURE_OVERNIGHT",
        "CTP_FIXTURE_MULTIPLE_TRADES", "CTP_TEST_RECOVERY_DETAILS", "CTP_TEST_BAR",
        "CTP_TEST_BAR_PERIODS", "CTP_TEST_MARKET_DATA_MODE", "CTP_TEST_STOP_SIGNAL",
        "CTP_TEST_INSTRUMENT_CAPTURE", "CTP_TEST_RATE_FACTS", "CTP_FIXTURE_VERIFY_RATE_VALUES", "CTP_FIXTURE_WRONG_RATE_SCOPE",
    ):
        env.pop(name, None)
    return env


def config(environment):
    root = Path("config/test-environments")
    env = clean_environment()
    if environment == "simnow":
        settings = tomllib.loads((root / "simnow.local.toml").read_text())
        sdk = tomllib.loads((root / "simnow.example.toml").read_text())["sdk"]
        front = settings["connection"]
        credentials = settings["credentials"]
        env.update(
            CTP_MD_LIBRARY=sdk["md_library"],
            CTP_TRADER_LIBRARY=sdk["trader_library"],
            CTP_PRODUCTION_MODE=str(front["production_mode"]).lower(),
            CTP_BROKER_ID=credentials["broker_id"],
            CTP_USER_ID=credentials["user_id"],
            CTP_PASSWORD=credentials["password"],
            CTP_APP_ID=credentials["app_id"],
            CTP_AUTH_CODE=credentials["auth_code"],
            CTP_INSTRUMENT="rb2701.SHFE",
        )
        return env, front

    profile = tomllib.loads((root / "tts-7x24.example.toml").read_text())
    for line in (root / "tts-7x24.local.env").read_text().splitlines():
        if line.strip().startswith("export "):
            key, value = line.strip()[7:].split("=", 1)
            env[key] = shlex.split(value)[0]
    sdk, front, credentials = (profile[key] for key in ("sdk", "connection", "credentials"))
    env.update(
        CTP_MD_LIBRARY=sdk["md_library"],
        CTP_TRADER_LIBRARY=sdk["trader_library"],
        CTP_TEST_MARKET_DATA_MODE="historical-test",
        CTP_PRODUCTION_MODE=str(front["production_mode"]).lower(),
        CTP_BROKER_ID=front["broker_id_published"],
        CTP_USER_ID=env[credentials["user_id_env"]],
        CTP_PASSWORD=env[credentials["password_env"]],
        CTP_INSTRUMENT="rb2701.SHFE",
    )
    return env, front


async def run(args):
    env, front = config(args.environment)
    peer = getattr(args, "peer_instrument", None)
    symbols = ("rb2701.SHFE", peer) if peer else ("rb2701.SHFE",)
    if peer:
        env["CTP_EXTRA_INSTRUMENTS"] = peer
    relay = FrontRelay(front["md_front" if args.fault.startswith("md") else "trader_front"])
    server = await asyncio.start_server(relay.serve, "127.0.0.1", 0)
    env["CTP_MD_FRONT"] = front["md_front"]
    env["CTP_TRADER_FRONT"] = front["trader_front"]
    address_key = "CTP_MD_FRONT" if args.fault.startswith("md") else "CTP_TRADER_FRONT"
    env[address_key] = f"tcp://127.0.0.1:{server.sockets[0].getsockname()[1]}"
    holding = args.fault.endswith("timeout")
    subscription_timeout = args.fault == "md-subscription-timeout"
    env["CTP_TEST_OBSERVE_SECS"] = "24" if peer else "18" if holding else "12"
    if not args.fault.startswith("md"):
        env["CTP_TEST_ACCOUNT_ID"] = "CTP-RECOVERY"
    during_query = args.fault.startswith("trader-query")
    if during_query:
        env["CTP_TEST_RECONCILE"] = "1"
    lines = []
    fault_task = None
    cut_index = None
    seen_quotes = set()

    async def interrupt():
        if args.fault == "trader-query-timeout" or subscription_timeout:
            relay.mode = "block-replies"
            return
        if args.fault == "trader-query-disconnect":
            relay.mode = "block-replies"
            await asyncio.sleep(1.5)
        relay.cut()
        await asyncio.sleep(0.4)
        relay.mode = "silent" if holding else "forward"

    async with server:
        child = await asyncio.create_subprocess_exec(
            args.binary, env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
        )
        try:
            async with asyncio.timeout(42 if peer else 30):
                with args.log.open("w") as record:
                    async for data in child.stdout:
                        line = data.decode(errors="replace")
                        record.write(line)
                        lines.append(line)
                        if during_query:
                            marker = "Requesting mass status from"
                        elif subscription_timeout:
                            marker = "Subscribed rb2701.SHFE quotes"
                        else:
                            marker = "rb2701.SHFE bid="
                        if peer:
                            seen_quotes.update(symbol for symbol in symbols if line.startswith(f"{symbol} bid="))
                        trigger = len(seen_quotes) == len(symbols) if peer else marker in line
                        if fault_task is None and trigger:
                            cut_index = len(lines)
                            fault_task = asyncio.create_task(interrupt())
                        if subscription_timeout and "CTP MD subscription acknowledgement timed out" in line:
                            relay.mode = "forward"
                expected = 1 if during_query else 0
                code = await child.wait()
                assert code == expected, f"Read-only node exit status {code}, expected {expected}"
        finally:
            if child.returncode is None:
                child.terminate()
                await child.wait()
            if fault_task is not None:
                await fault_task
            relay.cut()

    assert cut_index is not None, "No baseline event"
    following = lines[cut_index:]
    if args.fault == "md":
        lost = next(i for i, line in enumerate(following) if "CTP MD session lost" in line)
        login = next(i for i, line in enumerate(following) if "CTP MD login recovered" in line)
        if peer:
            assert sum("Registered DataClient-" in line for line in lines) == 1, "Expected one shared MD client"
        for symbol in symbols:
            ack = next(i for i, line in enumerate(following) if f"CTP MD subscription confirmed for {symbol}: true" in line)
            after = next(i for i, line in enumerate(following) if i > lost and line.startswith(f"{symbol} bid="))
            assert lost < login < ack < after, f"{symbol} quotes resumed before subscription confirmation"
            pattern = re.compile(rf"{re.escape(symbol)} .*event_ns=(\d+)")
            quote_times = [int(m.group(1)) for line in lines if (m := pattern.match(line))]
            assert quote_times == sorted(quote_times), f"{symbol} quote timestamps regressed"
        assert any("CTP socket ctp-md Disconnected" in line for line in following[:after])
        assert any("CTP socket ctp-md Connected" in line for line in following[:after])
    elif args.fault == "trader":
        lost = next(i for i, line in enumerate(following) if "CTP Trader session lost" in line)
        recovered = next(i for i, line in enumerate(following) if
                         "CTP Trader reconnected but account remains unavailable" in line
                         or "CTP Trader account reconciled after reconnect" in line)
        assert lost < recovered, "Trader recovery did not follow the observed disconnect"
        assert any("CTP socket ctp-trader Disconnected" in line for line in following)
        assert any(line.startswith("rb2701.SHFE bid=") for line in following[lost:]), "MD stopped with Trader"
    elif during_query:
        assert any("Startup reconciliation failed" in line for line in following)
        failure = "CTP execution queries timed out" if holding else "CTP Trader disconnected"
        assert any(failure in line for line in following)
    elif subscription_timeout:
        lost = next(i for i, line in enumerate(following) if "CTP MD subscription acknowledgement timed out" in line)
        ack = next(i for i, line in enumerate(following) if "CTP MD subscription confirmed" in line and "true" in line)
        after = next(i for i, line in enumerate(following) if line.startswith("rb2701.SHFE bid="))
        assert lost < ack < after, "A quote was delivered before a fresh subscription acknowledgement"
    else:
        component = "MD" if args.fault.startswith("md") else "Trader"
        assert any(f"CTP {component} session lost" in line for line in following), "Disconnect was not observed"
        assert any(f"CTP {component} reconnect failed" in line and "timed out" in line for line in following), "Reconnect timeout was not observed"
    assert relay.connections >= 2, "SDK did not open a replacement connection"
    print(f"{args.fault}: passed, {relay.connections} local front connections ({relay.forwarded} forwarded)")


MD_BOOTSTRAP_TIMEOUT_CASE = "md-failover-bootstrap-timeout"
# Retain the legacy strict login-timeout case for existing callers; a silent
# TCP relay does not guarantee the SDK reaches OnFrontConnected.
MD_TIMEOUT_CASES = (MD_BOOTSTRAP_TIMEOUT_CASE, "md-failover-login-timeout")
MD_FAILOVER_CASES = ("md-failover-startup", *MD_TIMEOUT_CASES, "md-failover-runtime",
                     "md-failover-all-down-startup", "md-failover-all-down-recover",
                     "md-failover-shutdown-backoff", "md-failover-shutdown-connect")
MD_SHUTDOWN_CASES = ("md-failover-shutdown-backoff", "md-failover-shutdown-connect")
MD_SOAK_CASE = "md-failover-soak"
MD_LOGIN_FIXTURE_CASE = "md-login-timeout-fixture"
MD_PROJECTION_FIXTURE_CASE = "md-projection-recovery-fixture"
MD_LIVE_FIXTURE_CASE = "md-live-recovery-fixture"
MD_RUNTIME_CASES = ("md-failover-runtime", "md-failover-all-down-recover", *MD_SHUTDOWN_CASES)


# Strip SGR/CSI escapes only in the verifier; preserve the original log.
ANSI_CSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")


def md_lifecycle(lines):
    """Extract adapter lifecycle records in logger FIFO order.

    Strategy stdout and the logger use distinct delivery paths; do not infer
    callback ordering by comparing their interleaved output line numbers.
    """
    events = []
    markers = {
        "front attempt": "attempt",
        "login confirmed": "confirmed",
        "connection failed": "failed",
        "session lost": "lost",
        "session released": "released",
        "login recovered": "recovered",
        "session release failed": "release_failed",
    }
    for line in lines:
        for marker, kind in markers.items():
            if f"CTP MD {marker} for " not in line:
                continue
            match = re.search(r"front_index=(\d+)", line)
            if match:
                events.append((kind, int(match.group(1))))
            break
    return events


def verify_md_failover(case, lines, symbol):
    lines = [ANSI_CSI.sub("", line) for line in lines]
    events = md_lifecycle(lines)
    backoff_seconds = None
    if case in MD_SHUTDOWN_CASES:
        expected = [("attempt", 0), ("confirmed", 0), ("released", 0), ("lost", 0)]
        if case == "md-failover-shutdown-connect":
            expected.append(("attempt", 1))
        # A cancelled bootstrap may complete with a failure before shutdown
        # reaches the worker. That does not prove in-flight cancellation.
        assert events == expected, f"Unexpected shutdown lifecycle: {events}"
        assert any("CTP probe stop signal received" in line for line in lines), "Missing explicit stop"
        assert any("CTP MD reconnect backoff for " in line for line in lines), "No recovery backoff"
        if case == "md-failover-shutdown-connect":
            assert any("CTP MD reconnect cancelled for " in line for line in lines), "No bootstrap cancellation"
        assert any("CTP MD native shutdown confirmed for " in line for line in lines), "Native cleanup unconfirmed"
        assert any("Event loop stopped" in line for line in lines), "Node did not stop"
        assert not any("CTP MD session release failed" in line or "Previous CTP native resources are not confirmed released" in line
                       for line in lines), "Native release failure"
        acks = sum(f"CTP MD subscription confirmed for {symbol}: true" in line for line in lines)
        assert acks == 1, f"Unexpected subscription recovery: {acks}"
        return {"lifecycle": events, "subscription_acks": acks, "native_shutdown_confirmed": True}
    if case == "md-failover-all-down-startup":
        assert events == [("attempt", 0), ("failed", 0), ("attempt", 1), ("failed", 1)], events
        assert sum("CTP MD connection failed for " in line and "action=TryNextFront" in line
                   for line in lines) == 2, "Missing front failure decisions"
        assert not any(f"CTP MD subscription confirmed for {symbol}: true" in line
                       or line.startswith(f"{symbol} bid=") for line in lines), "Unexpected startup data"
        return {"lifecycle": events, "subscription_acks": 0, "quote_count": 0}
    if case == "md-failover-all-down-recover":
        required = [("attempt", 0), ("confirmed", 0), ("released", 0), ("lost", 0),
                    ("attempt", 1), ("failed", 1), ("attempt", 0), ("failed", 0),
                    ("attempt", 1), ("confirmed", 1), ("recovered", 1)]
        # Both failed attempts must finish before the next round begins.
        # Logger timestamps represent the cold-path event emission, not
        # delayed stdout delivery. This verifies the minimum pacing only.
        stamped = [(event, datetime.fromisoformat(line.split()[0]))
                   for line in lines for event in md_lifecycle([line])]
        failure = next(at for event, at in stamped if event == ("failed", 0))
        retry = next(at for event, at in stamped if event == ("attempt", 1) and at > failure)
        backoff_seconds = (retry - failure).total_seconds()
        assert backoff_seconds >= 1.0, f"No inter-round backoff: {backoff_seconds}s"
        assert sum("CTP MD connection failed for " in line and "action=TryNextFront" in line
                   for line in lines) == 2, "Missing complete failed sweep"
    elif case == "md-failover-runtime":
        required = [("attempt", 0), ("confirmed", 0), ("released", 0), ("lost", 0),
                    ("attempt", 1), ("confirmed", 1), ("recovered", 1)]
    else:
        required = [("attempt", 0), ("failed", 0), ("attempt", 1), ("confirmed", 1)]
    cursor = 0
    for event in events:
        if cursor < len(required) and event == required[cursor]:
            cursor += 1
    assert cursor == len(required), f"Missing ordered lifecycle evidence: {events}"
    assert ("release_failed", 0) not in events and ("release_failed", 1) not in events
    # The production worker logs the recovery decision before opening the
    # successor. A native transport failure must actually select it.
    failures = [line for line in lines if "front_index=0" in line
                and ("CTP MD connection failed for " in line or "CTP MD session lost for " in line)]
    assert any("action=TryNextFront" in line for line in failures), "No front-failure decision"
    timeout_phase = None
    if case in MD_TIMEOUT_CASES:
        phases = [phase for phrase, phase in (
            ("CTP MD front connection timed out", "front_connect"),
            ("CTP MD login response timed out", "login_response"),
        ) if any(phrase in line and "action=TryNextFront" in line for line in failures)]
        assert len(phases) == 1, "Exactly one bootstrap timeout phase must be observed"
        timeout_phase = phases[0]
        if case == "md-failover-login-timeout":
            assert timeout_phase == "login_response", "Login timeout was not observed"
    first_backup = events.index(("confirmed", 1))
    assert not any(kind == "attempt" for kind, _ in events[first_backup + 1:]), "Unexpected reconnect after backup login"
    assert sum(kind == "attempt" for kind, _ in events) == (
        4 if case == "md-failover-all-down-recover" else 2), events
    assert ("released", 1) in events, "Missing final Native Release confirmation"

    acknowledgements = [line for line in lines if f"CTP MD subscription confirmed for {symbol}: true" in line]
    expected_acks = 2 if case in MD_RUNTIME_CASES else 1
    assert len(acknowledgements) >= expected_acks, "Missing native subscription recovery"
    quote_re = re.compile(rf"^{re.escape(symbol)} bid=.*event_ns=(\d+)")
    timestamps = [int(m.group(1)) for line in lines if (m := quote_re.search(line))]
    assert timestamps and timestamps == sorted(timestamps), "Quote source watermark regressed"
    if case in MD_RUNTIME_CASES:
        states = [state for line in lines
                  if (m := re.search(r"^CTP socket ctp-md (Connected|Disconnected)", line))
                  for state in [m.group(1)]]
        assert any(a == "Disconnected" and b == "Connected"
                   for a, b in zip(states, states[1:])), f"No logical socket recovery: {states}"
    result = {"lifecycle": events, "subscription_acks": len(acknowledgements),
              "quote_count": len(timestamps)}
    if backoff_seconds is not None:
        result["inter_round_backoff_seconds"] = backoff_seconds
    if timeout_phase is not None:
        result["bootstrap_timeout_phase"] = timeout_phase
    return result


async def run_md_failover(args):
    # Keep the same logical client, credentials and market semantics across
    # both relay endpoints. Distinct upstreams require explicit operator input.
    env, front = config(args.environment)
    market_mode = env.get("CTP_TEST_MARKET_DATA_MODE", "live")
    for key in list(env):
        if key.startswith("CTP_TEST_") or key in ("CTP_PEER_INSTRUMENT", "CTP_EXTRA_INSTRUMENTS"):
            env.pop(key)
    symbol = args.instrument
    if args.instrument_capture is not None:
        env["CTP_TEST_INSTRUMENT_CAPTURE"] = str(args.instrument_capture.resolve(strict=True))
        env.pop("CTP_TRADER_LIBRARY", None)
        env.pop("CTP_TRADER_FRONT", None)
    env.update(
        CTP_INSTRUMENT=symbol,
        CTP_TEST_MARKET_DATA_MODE=market_mode,
        CTP_TEST_RAW="1",
        CTP_TEST_BOOK_DEPTH="1",
        CTP_TEST_OBSERVE_SECS=str(args.observe_secs),
        NAUTILUS_LOG="stdout=Info;is_colored=false",
    )
    if args.instrument_capture is None:
        env["CTP_TRADER_FRONT"] = front["trader_front"]
    primary = FrontRelay(front["md_front"])
    backup = FrontRelay(args.backup_md_front or front["md_front"])
    shutdown_case = args.fault in MD_SHUTDOWN_CASES
    if shutdown_case:
        env["CTP_TEST_STOP_SIGNAL"] = "1"
    all_down_start = args.fault == "md-failover-all-down-startup"
    all_down_recover = args.fault == "md-failover-all-down-recover"
    unreachable = args.fault == "md-failover-startup" or all_down_start
    startup = args.fault not in MD_RUNTIME_CASES
    if all_down_recover or shutdown_case:
        backup.mode = "silent"
    if args.fault in MD_TIMEOUT_CASES:
        primary.mode = "silent"
    # Unreachable startup: reserve the port without listening.
    # Bootstrap timeout startup: accept TCP, but do not send protocol replies.
    server_a = await asyncio.start_server(primary.serve, "127.0.0.1", 0,
                                          start_serving=not unreachable)
    server_b = None
    child = None
    lines = []
    injected = startup
    restored_at = None
    baseline = set()
    resumed = set()
    after_restore_quote = False
    restored_counts = None
    confirmed_backup = False
    ack_count = 0
    failed_fronts = set()
    started = time.monotonic()
    code = None
    stop_task = None
    stop_sent = False
    try:
        server_b = await asyncio.start_server(backup.serve, "127.0.0.1", 0,
                                              start_serving=not all_down_start)
        address = lambda server: f"tcp://127.0.0.1:{server.sockets[0].getsockname()[1]}"
        env["CTP_MD_FRONT"] = f"{address(server_a)},{address(server_b)}"
        with args.log.open("x", encoding="utf-8") as record:
            child = await asyncio.create_subprocess_exec(
                args.binary, env=env, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.STDOUT,
            )
            async with asyncio.timeout(args.observe_secs + 20):
                async for data in child.stdout:
                    line = data.decode(errors="replace")
                    record.write(line)
                    record.flush()
                    lines.append(line)
                    kind = next((kind for prefix, kind in [
                        (f"{symbol} bid=", "quote"), (f"CTP raw {symbol} ", "raw"),
                        (f"CTP book {symbol} ", "book"),
                    ] if line.startswith(prefix)), None)
                    if (args.fault == "md-failover-shutdown-backoff" and
                            "CTP MD reconnect backoff for " in line):
                        assert injected and not stop_sent, "Unexpected stop trigger"
                        child.send_signal(signal.SIGUSR1)
                        stop_sent = True
                        record.write("PROBE stop_during_backoff\n")
                    for event, index in md_lifecycle([line]):
                        if event == "confirmed" and index == 1:
                            confirmed_backup = True
                        if event == "failed":
                            failed_fronts.add(index)
                    if all_down_recover and failed_fronts == {0, 1} and backup.mode == "silent":
                        # Both attempts have failed and their native cleanup
                        # has returned. Restore B only before the next round.
                        backup.mode = "forward"
                        record.write("PROBE backup_restored_after_failed_sweep\n")
                    if f"CTP MD subscription confirmed for {symbol}: true" in line:
                        ack_count += 1
                    if not injected:
                        if kind:
                            baseline.add(kind)
                        if baseline == {"quote", "raw", "book"}:
                            assert primary.forwarded > 0 and backup.forwarded == 0, "Baseline did not use primary relay"
                            primary.cut()
                            injected = True
                            record.write("PROBE primary_cut\n")
                            if args.fault == "md-failover-shutdown-connect":
                                async def stop_after_accept():
                                    nonlocal stop_sent
                                    await backup.accepted.wait()
                                    child.send_signal(signal.SIGUSR1)
                                    stop_sent = True
                                    record.write("PROBE stop_during_connect\n")
                                    record.flush()
                                stop_task = asyncio.create_task(stop_after_accept())
                        continue
                    # Only count data after backup login/ACK evidence, not
                    # the possibly queued tail of the old generation.
                    if confirmed_backup and kind and ack_count >= (1 if startup else 2):
                        resumed.add(kind)
                    if restored_at is None and resumed == {"quote", "raw", "book"}:
                        assert backup.forwarded > 0, "No data transport through backup relay"
                        if unreachable:
                            await server_a.start_serving()
                        primary.mode = "forward"
                        restored_at = time.monotonic()
                        restored_counts = (primary.forwarded, backup.forwarded)
                        record.write("PROBE primary_restored\n")
                    elif restored_at is not None and kind == "quote":
                        after_restore_quote = True
                code = await child.wait()
        if all_down_start:
            assert code == 1, f"Expected startup refusal, got exit {code}"
            assert primary.connections == backup.connections == 0, "Unexpected accepted connection"
            assert "Failed to connect data clients" in "".join(lines), "Missing startup failure"
        else:
            assert code == 0, f"Read-only node exited {code}"
        assert injected, f"Primary baseline incomplete: {sorted(baseline)}; injection not performed"
        if shutdown_case:
            assert stop_sent, "Explicit stop was not injected"
            assert baseline == {"quote", "raw", "book"}, baseline
            assert backup.forwarded == 0, "Backup unexpectedly reached the upstream"
            if args.fault == "md-failover-shutdown-connect":
                assert backup.connections > 0, "No accepted backup TCP connection"
            else:
                assert backup.connections == 0, "Shutdown failed to prevent next connection"
        elif not all_down_start:
            assert restored_at is not None, (
                f"Backup recovery incomplete: lifecycle={md_lifecycle(lines)}, "
                f"subscription_acks={ack_count}, resumed={sorted(resumed)}, "
                f"relay_connections=({primary.connections}, {backup.connections}), "
                f"relay_forwarded=({primary.forwarded}, {backup.forwarded})"
            )
            if args.fault in MD_TIMEOUT_CASES:
                assert primary.connections > 0 and primary.forwarded == 0, "Silent primary did not accept TCP without forwarding"
            if all_down_recover:
                assert backup.connections >= 2 and failed_fronts == {0, 1}, "Failed sweep was not exercised"
            assert time.monotonic() - restored_at >= 5, "Insufficient no-failback observation window"
            assert after_restore_quote, "No quote after restoring primary"
            assert primary.forwarded == restored_counts[0], "Primary was used again after restoration"
            assert backup.forwarded == restored_counts[1], "Backup reconnected during stability observation"
        result = verify_md_failover(args.fault, lines, symbol)
        def sha256(path):
            with Path(path).open("rb") as stream:
                return hashlib.file_digest(stream, "sha256").hexdigest()

        if args.instrument_capture is not None:
            assert any(f"CTP probe preloaded instrument {symbol}" in line for line in lines)
            result["instrument_capture_sha256"] = sha256(args.instrument_capture)
        result.update(case=args.fault, environment=args.environment, instrument=symbol,
                      head=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                      binary_sha256=sha256(args.binary),
                      md_library_sha256=sha256(env["CTP_MD_LIBRARY"]),
                      log_sha256=sha256(args.log),
                      distinct_upstreams=primary.peer != backup.peer,
                      primary_connections=primary.connections, primary_forwarded=primary.forwarded,
                      backup_connections=backup.connections, backup_forwarded=backup.forwarded,
                      baseline=sorted(baseline), resumed=sorted(resumed),
                      elapsed_seconds=round(time.monotonic() - started, 3),
                      child_exit=code)
        with args.log.with_suffix(args.log.suffix + ".json").open("x") as evidence:
            json.dump(result, evidence, indent=2)
        print(f"{args.fault}: passed, {result}")
    finally:
        if stop_task is not None:
            stop_task.cancel()
            await asyncio.gather(stop_task, return_exceptions=True)
        if child is not None and child.returncode is None:
            child.terminate()
            try:
                await asyncio.wait_for(child.wait(), timeout=5)
            except TimeoutError:
                child.kill()
                await child.wait()
        primary.cut()
        backup.cut()
        for server in (server_a, server_b):
            if server is not None:
                server.close()
                await server.wait_closed()



def md_soak_resources(pid, flow_root):
    """Read-only Linux process observations at comparable healthy checkpoints."""
    proc = Path("/proc") / str(pid)
    status = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines()
                  if ":" in line)
    fds = []
    for fd in (proc / "fd").iterdir():
        try:
            fds.append(os.readlink(fd))
        except FileNotFoundError:
            continue  # a transient fd closed during enumeration
    return {
        "threads": int(status["Threads"]),
        "fds": len(fds),
        "socket_fds": sum(target.startswith("socket:[") for target in fds),
        "rss_kib": int(status["VmRSS"].split()[0]),
        "hwm_kib": int(status["VmHWM"].split()[0]),
        "md_flow_dirs": sorted(path.name for path in flow_root.glob("nautilus-ctp-md-*")
                               if path.is_dir()),
    }


def soak_receipt(line, symbol):
    match = re.fullmatch(
        rf"CTP probe receipt (raw|quote|book) {re.escape(symbol)} event_ns=(\d+) init_ns=(\d+)",
        line.strip(),
    )
    if match:
        return match.group(1), int(match.group(2)), int(match.group(3))
    return None


def remember_soak_receipt(frames, receipt, lower_bound, previous_init):
    if receipt is None or lower_bound is None:
        return
    kind, event_ns, init_ns = receipt
    if init_ns < lower_bound or (previous_init is not None and init_ns <= previous_init):
        return
    frames.setdefault((event_ns, init_ns), set()).add(kind)
    while len(frames) > 256:
        del frames[next(iter(frames))]


def verify_md_soak(lines, symbol, cycles, checkpoints, final_flow_dirs):
    lines = [ANSI_CSI.sub("", line) for line in lines]
    expected = []
    for generation in range(cycles + 1):
        front = generation % 2
        expected.extend([("attempt", front), ("confirmed", front)])
        if generation:
            expected.append(("recovered", front))
        expected.append(("released", front))
        if generation < cycles:
            expected.append(("lost", front))
    events = md_lifecycle(lines)
    assert events == expected, f"Unexpected native lifecycle: {events}"
    failures = [line for line in lines if "CTP MD session lost for " in line]
    assert len(failures) == cycles and all("action=TryNextFront" in line for line in failures)
    generation_acks = []
    for line in lines:
        for event, _ in md_lifecycle([line]):
            if event == "confirmed":
                generation_acks.append(0)
            elif event == "released":
                assert generation_acks and generation_acks[-1] == 1, "Missing per-generation ACK"
        if f"CTP MD subscription confirmed for {symbol}: true" in line:
            assert generation_acks, "Subscription ACK before login"
            generation_acks[-1] += 1
    assert generation_acks == [1] * (cycles + 1), generation_acks
    acks = sum(generation_acks)
    states = [m.group(1) for line in lines
              if (m := re.search(r"^CTP socket ctp-md (Connected|Disconnected)", line))]
    # The initial Connected notification may predate strategy registration.
    # All post-cut Disconnected/Connected transitions must be observed.
    if states and states[0] == "Connected":
        states.pop(0)
    # Final Disconnected may be delivered after strategy stop.
    expected_states = ["Disconnected", "Connected"] * cycles
    assert states in (expected_states, expected_states + ["Disconnected"]), states
    quote_re = re.compile(rf"^{re.escape(symbol)} bid=.*event_ns=(\d+)")
    timestamps = [int(m.group(1)) for line in lines if (m := quote_re.search(line))]
    assert len(timestamps) >= cycles + 1 and timestamps == sorted(timestamps), "Quote watermark/count"
    assert any("CTP probe stop signal received" in line for line in lines)
    assert any("CTP MD native shutdown confirmed for " in line for line in lines)
    assert any("Event loop stopped" in line for line in lines)
    assert not any("CTP MD session release failed" in line or
                   "Previous CTP native resources are not confirmed released" in line for line in lines)
    assert len(checkpoints) == cycles + 1
    seen_dirs = set()
    previous_quote = None
    previous_init = None
    receipt_frames = {}
    for line in lines:
        receipt = soak_receipt(line, symbol)
        if receipt is not None:
            kind, event_ns, init_ns = receipt
            receipt_frames.setdefault((event_ns, init_ns), set()).add(kind)
    source_advances = 0
    for i, row in enumerate(checkpoints):
        assert row["generation"] == i and row["front"] == i % 2, row
        assert row["data"] == ["book", "quote", "raw"], row
        assert row["subscription_acks"] == i + 1, row
        quote = row["quote_event_ns"]
        assert quote in timestamps, f"Missing checkpoint quote in strategy output: {row}"
        assert previous_quote is None or quote >= previous_quote, f"Regressed quote source time: {row}"
        if previous_quote is not None and quote > previous_quote:
            source_advances += 1
        receipt = row["snapshot_init_ns"]
        lower_bound = row["relay_forward_started_ns"]
        assert receipt >= lower_bound, f"Receipt predates current route: {row}"
        assert previous_init is None or lower_bound > previous_init, f"Overlapping route boundary: {row}"
        assert previous_init is None or receipt > previous_init, f"Repeated old receipt: {row}"
        assert receipt_frames.get((quote, receipt)) == {"raw", "quote", "book"}, f"No correlated snapshot: {row}"
        previous_quote, previous_init = quote, receipt
        assert row["forwarded"] == [(i + 2) // 2, (i + 1) // 2], row
        dirs = row["resources"]["md_flow_dirs"]
        assert len(dirs) == 1 and dirs[0] not in seen_dirs, f"Overlapping/reused flow directories: {row}"
        seen_dirs.add(dirs[0])
    assert not final_flow_dirs, f"Leaked MD flow directories: {final_flow_dirs}"
    # RSS includes allocator retention, SDK, logger and host cache. Threads/fds
    # can vary transiently. Preserve every checkpoint; never turn an arbitrary
    # RSS tolerance into a proof of no native leaks.
    metrics = {}
    for key in ("threads", "fds", "socket_fds", "rss_kib", "hwm_kib"):
        values = [row["resources"][key] for row in checkpoints]
        metrics[key] = {"first": values[0], "last": values[-1],
                        "min": min(values), "max": max(values), "series": values}
    return {"lifecycle": events, "subscription_acks": acks, "quote_count": len(timestamps),
            "cycles": cycles, "native_shutdown_confirmed": True,
            "source_time_advances": source_advances,
            "source_time_equal_transitions": cycles - source_advances,
            "resources": metrics, "checkpoints": checkpoints,
            "resource_verdict": "MEASURED_REVIEW_REQUIRED"}


async def run_md_soak(args):
    """Alternate two relay routes in one read-only LiveNode; never merge streams."""
    env, front = config(args.environment)
    market_mode = env.get("CTP_TEST_MARKET_DATA_MODE", "live")
    for key in list(env):
        if key.startswith("CTP_TEST_") or key in ("CTP_PEER_INSTRUMENT", "CTP_EXTRA_INSTRUMENTS"):
            env.pop(key)
    symbol = args.instrument
    if args.instrument_capture is not None:
        env["CTP_TEST_INSTRUMENT_CAPTURE"] = str(args.instrument_capture.resolve(strict=True))
        env.pop("CTP_TRADER_LIBRARY", None)
        env.pop("CTP_TRADER_FRONT", None)
    else:
        env["CTP_TRADER_FRONT"] = front["trader_front"]
    # A dedicated temporary root makes flow-directory evidence attributable
    # to this child, including directories retained by unconfirmed cleanup.
    flow_root = args.log.with_suffix(args.log.suffix + ".flow")
    flow_root.mkdir(exist_ok=False)
    env.update(CTP_INSTRUMENT=symbol,
               CTP_TEST_MARKET_DATA_MODE=market_mode, CTP_TEST_RAW="1",
               CTP_TEST_BOOK_DEPTH="1", CTP_TEST_STOP_SIGNAL="1",
               CTP_TEST_SOAK_RECEIPTS="1", CTP_TEST_OBSERVE_SECS=str(args.observe_secs),
               TMPDIR=str(flow_root.resolve()), NAUTILUS_LOG="stdout=Info;is_colored=false")
    relays = [FrontRelay(front["md_front"]), FrontRelay(args.backup_md_front or front["md_front"])]
    servers, lines, checkpoints = [], [], []
    child = None
    started = time.monotonic()
    generation = 0
    confirmed = 0
    recovered = 0
    acks = 0
    frames = {}
    stop_sent = False
    waiting_for_release = False
    last_release = None
    last_quote = None
    previous_init = None
    quote_re = re.compile(rf"^{re.escape(symbol)} bid=.*event_ns=(\d+)")
    try:
        for relay in relays:
            servers.append(await asyncio.start_server(relay.serve, "127.0.0.1", 0))
        env["CTP_MD_FRONT"] = ",".join(f"tcp://127.0.0.1:{s.sockets[0].getsockname()[1]}"
                                       for s in servers)
        with args.log.open("x", encoding="utf-8") as record:
            child = await asyncio.create_subprocess_exec(
                args.binary, env=env, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.STDOUT,
            )
            async with asyncio.timeout(args.observe_secs + 20):
                async for raw in child.stdout:
                    original = raw.decode(errors="replace")
                    record.write(original)
                    record.flush()
                    line = ANSI_CSI.sub("", original)
                    lines.append(line)
                    if stop_sent:
                        continue
                    for event, index in md_lifecycle([line]):
                        if event == "released" and waiting_for_release:
                            assert index == (generation - 1) % 2
                            # Re-enable the old route only after its native
                            # release, never while its SDK may auto-reconnect.
                            relays[index].mode = "forward"
                            waiting_for_release = False
                            last_release = time.monotonic()
                        elif event == "confirmed":
                            assert index == generation % 2
                            confirmed += 1
                        elif event == "recovered":
                            assert index == generation % 2
                            recovered += 1
                        elif event in ("failed", "release_failed"):
                            raise AssertionError(f"Unexpected soak failure: {line}")
                    if f"CTP MD subscription confirmed for {symbol}: true" in line:
                        acks += 1
                    quote = quote_re.search(line)
                    if quote:
                        timestamp = int(quote.group(1))
                        assert last_quote is None or timestamp >= last_quote, "Quote watermark regressed"
                        last_quote = timestamp
                    # Logger and strategy stdout arrive independently. Keep
                    # receipt evidence even before login/ACK log delivery,
                    # but only from the current forwarded TCP connection.
                    route = relays[generation % 2]
                    forwarded = [relay.forwarded for relay in relays]
                    expected_forwarded = [(generation + 2) // 2, (generation + 1) // 2]
                    if forwarded == expected_forwarded and not waiting_for_release:
                        remember_soak_receipt(frames, soak_receipt(line, symbol),
                                              route.forward_started_ns, previous_init)
                    if confirmed != generation + 1 or recovered != generation or acks != generation + 1:
                        continue
                    complete = next((key for key, kinds in frames.items()
                                     if kinds == {"raw", "quote", "book"}), None)
                    if complete is None:
                        continue
                    checkpoint_quote, checkpoint_init = complete
                    assert forwarded == expected_forwarded, forwarded
                    assert checkpoint_init >= route.forward_started_ns
                    assert not waiting_for_release
                    resources = md_soak_resources(child.pid, flow_root)
                    row = {"generation": generation, "front": generation % 2,
                           "elapsed_seconds": round(time.monotonic() - started, 3),
                           "since_previous_release_seconds": None if last_release is None else
                               round(time.monotonic() - last_release, 3),
                           "forwarded": forwarded, "data": ["book", "quote", "raw"], "resources": resources,
                           "subscription_acks": acks, "quote_event_ns": checkpoint_quote,
                           "snapshot_init_ns": checkpoint_init,
                           "relay_forward_started_ns": route.forward_started_ns}
                    checkpoints.append(row)
                    record.write("PROBE checkpoint " + json.dumps(row) + "\n")
                    record.flush()
                    print("MD_SOAK " + json.dumps(row), flush=True)
                    if generation == args.cycles:
                        child.send_signal(signal.SIGUSR1)
                        stop_sent = True
                        continue
                    relays[generation % 2].cut()
                    waiting_for_release = True
                    generation += 1
                    previous_init = checkpoint_init
                    frames.clear()
                    record.write(f"PROBE cut generation={generation - 1}\n")
                    record.flush()
                code = await child.wait()
        assert code == 0 and stop_sent, (
            f"Soak did not complete: child_exit={code}, generation={generation}, "
            f"confirmed={confirmed}, recovered={recovered}, acks={acks}, "
            f"forwarded={[r.forwarded for r in relays]}, "
            f"pending_receipts={list(frames.items())[-3:]}, last_quote={last_quote}"
        )
        final_dirs = sorted(p.name for p in flow_root.glob("nautilus-ctp-md-*") if p.is_dir())
        result = verify_md_soak(lines, symbol, args.cycles, checkpoints, final_dirs)
        def digest(path):
            with Path(path).open("rb") as stream:
                return hashlib.file_digest(stream, "sha256").hexdigest()
        if args.instrument_capture is not None:
            assert any(f"CTP probe preloaded instrument {symbol}" in line for line in lines)
            result["instrument_capture_sha256"] = digest(args.instrument_capture)
        result.update(case=MD_SOAK_CASE, environment=args.environment, instrument=symbol,
                      head=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                      binary_sha256=digest(args.binary), md_library_sha256=digest(env["CTP_MD_LIBRARY"]),
                      log_sha256=digest(args.log), distinct_upstreams=relays[0].peer != relays[1].peer,
                      connections=[r.connections for r in relays], forwarded=[r.forwarded for r in relays],
                      child_exit=code, elapsed_seconds=round(time.monotonic() - started, 3),
                      final_md_flow_dirs=final_dirs)
        with args.log.with_suffix(args.log.suffix + ".json").open("x") as output:
            json.dump(result, output, indent=2)
        print(f"{MD_SOAK_CASE}: lifecycle passed; resource review required: {result['resources']}")
    finally:
        if child is not None and child.returncode is None:
            child.terminate()
            try:
                await asyncio.wait_for(child.wait(), timeout=5)
            except TimeoutError:
                child.kill()
                await child.wait()
        for relay in relays:
            relay.cut()
        for server in servers:
            server.close()
            await server.wait_closed()


def fixture_sdk_version(header):
    # Use the same header-family discriminator as the Provider fixture.
    private = re.search(r"virtual void SubscribePrivateTopic\(([^)]*)\)", header)
    if not private:
        raise ValueError("Cannot identify SDK family from Trader header")
    return "v6.7.13" if "," in private[1] else "openctp-tts v6.7.11"


def compile_trader_fixture(headers, directory):
    header = (headers / "ThostFtdcTraderApi.h").read_text(errors="replace")
    version = fixture_sdk_version(header)
    source = Path(__file__).with_name("ctp-session-fixture.cpp")
    implemented = source.read_text().split("class FixtureTrader", 1)[1]
    stubs = []
    for signature in re.findall(r"^\s*virtual ([^;{}]+)\s*=\s*0\s*;", header, re.MULTILINE):
        result, name, arguments = re.fullmatch(r"(.+?)\s*(\w+)\((.*)\)\s*", signature).groups()
        if re.search(rf"\b{name}\(", implemented):
            continue
        return_type = re.sub(r"\s*\*\s*", "*", result.strip())
        value = {"void": "", "int": "return -1;", "const char*": 'return "";'}.get(return_type)
        if value is None:
            raise ValueError(f"Unknown fixture return type for {name}: {result}")
        stubs.append(f"{result} {name}({arguments}) override {{ {value} }}")
    (directory / "ctp-unimplemented.inc").write_text("\n".join(stubs))
    library = directory / "fixture-trader.so"
    subprocess.run(
        ["c++", "-std=c++20", "-shared", "-fPIC", "-pthread", "-I", str(headers),
         "-I", str(directory), f'-DFIXTURE_VERSION="{version}"', str(source), "-o", str(library)],
        check=True,
    )
    return library


def verify_md_login_fixture(lines, symbol):
    result = verify_md_failover("md-failover-login-timeout", lines, symbol)
    events = md_lifecycle(lines)
    assert events == [("attempt", 0), ("failed", 0), ("attempt", 1),
                      ("confirmed", 1), ("released", 1)], events
    assert result["subscription_acks"] == 1
    markers = ["Fixture MD login request accepted without reply",
               "Fixture MD silent session released"]
    for marker in markers:
        assert sum(line.strip() == marker for line in lines) == 1, marker
    assert any("CTP MD native shutdown confirmed for " in line for line in lines)
    assert any("Event loop stopped" in line for line in lines)
    return result


def summarize_delivery(lines, expected_counts):
    samples = {kind: [] for kind in expected_counts}
    for line in lines:
        match = re.fullmatch(r"CTP probe delivery (\w+) event_ns=(\d+) init_ns=(\d+) actor_ns=(\d+)", line)
        if not match:
            continue
        kind, event, init, actor = match.groups()
        assert kind in samples, kind
        event, init, actor = map(int, (event, init, actor))
        samples[kind].append((init - event, actor - init))
    def stats(values):
        values = sorted(values)
        return {"n": len(values), "min_ns": values[0],
                "p50_ns": values[(len(values) - 1) // 2],
                "p95_ns": values[(95 * len(values) + 99) // 100 - 1],
                "max_ns": values[-1], "negative": sum(value < 0 for value in values)}
    for kind, expected in expected_counts.items():
        assert len(samples[kind]) == expected, (kind, len(samples[kind]), expected)
    return {kind: {"source_to_init": stats([a for a, _ in values]),
                   "init_to_actor": stats([b for _, b in values])}
            for kind, values in samples.items()}


def verify_md_projection_fixture(lines, symbol, live_base=None):
    lines = [ANSI_CSI.sub("", line) for line in lines]
    live = live_base is not None
    base = live_base if live else int(datetime.fromisoformat("2026-11-30T21:01:00+08:00").timestamp()) * 10**9
    expected = [("attempt", 0), ("confirmed", 0), ("released", 0), ("lost", 0),
                ("attempt", 1), ("confirmed", 1), ("recovered", 1)]
    if live:
        expected += [("released", 1), ("lost", 1), ("attempt", 0),
                     ("confirmed", 0), ("recovered", 0), ("released", 0)]
        events = md_lifecycle(lines)
        assert events == expected, events
        acks = sum(f"CTP MD subscription confirmed for {symbol}: true" in line for line in lines)
        assert acks == 3, acks
        lost = [line for line in lines if "CTP MD session lost for " in line]
        assert len(lost) == 2 and all("action=TryNextFront" in line for line in lost), lost
        uptimes = [int(re.search(r"uptime_ms=(\d+)", line)[1]) for line in lost]
        # The first retry consumes the initial delay even if the initial
        # connection waited for the fixture opening. The second retry must
        # reset the now-accumulated state after a stable backup generation.
        assert uptimes[1] >= 30_000, uptimes
        delays = [int(re.search(r"delay_ms=(\d+)", line)[1]) for line in lines
                  if "CTP MD reconnect backoff for " in line]
        assert len(delays) == 2 and all(1000 <= delay <= 1250 for delay in delays), delays
        assert sum(line.strip() == "PROBE fixture_backup_cut" for line in lines) == 1
        result = dict(lifecycle=events, subscription_acks=acks, uptime_ms=uptimes, backoff_ms=delays)
    else:
        result = verify_md_failover("md-failover-runtime", lines, symbol)
        assert result["lifecycle"] == expected + [("released", 1)], result
        assert result["subscription_acks"] == 2, result

    raw_rows = [(int(m[1]), int(m[2])) for line in lines if
                (m := re.match(rf"^CTP raw {re.escape(symbol)} volume=(\d+) .*event_ns=Some\((\d+)\)", line))]
    expected_raw = [100, 105, 110, 108, 130, 133, 138, 138]
    raw_offsets = [0, 1, 2, 1, 3, 4, 5, 5]
    if live:
        expected_raw = [0] + expected_raw + [140, 150]
        raw_offsets = [-1] + raw_offsets + [63, 125]
    assert raw_rows == list(zip(expected_raw, (base + second * 10**9 for second in raw_offsets))), raw_rows
    raw = [volume for volume, _ in raw_rows]
    trades = [(m[1], float(m[2]), float(m[3]), int(m[4])) for line in lines if
              (m := re.match(rf"^CTP trade {re.escape(symbol)} trade_id=(\S+) price=(\S+) size=(\S+) event_ns=(\d+)", line))]
    sizes = [100, 5, 5, 3, 5, 2] if live else [5, 5, 3, 5]
    trade_offsets = [0, 1, 2, 4, 5, 63] if live else [1, 2, 4, 5]
    assert [size for _, _, size, _ in trades] == sizes, trades
    assert all(price == 3100 for _, price, _, _ in trades), trades
    assert len({trade_id for trade_id, _, _, _ in trades}) == len(sizes), trades
    assert [at for _, _, _, at in trades] == [base + second * 10**9 for second in trade_offsets], trades
    offsets = [-1, 0, 1, 2, 3, 4, 5, 63, 125] if live else [0, 1, 2, 3, 4, 5]
    timestamps = [base + second * 10**9 for second in offsets]
    for prefix in (f"{symbol} bid=", f"CTP book {symbol} "):
        stamps = [int(m.group(1)) for line in lines if line.startswith(prefix)
                  and (m := re.search(r"event_ns=(\d+)", line))]
        assert stamps == timestamps, (prefix, stamps)
    deltas = [(int(m[1]), int(m[2]), float(m[3]), float(m[4]), float(m[5]), float(m[6]))
              for line in lines if (m := re.match(rf"^CTP deltas {re.escape(symbol)} event_ns=(\d+) clear=(\d+) bid=(\S+) ask=(\S+) bid_size=(\S+) ask_size=(\S+)$", line))]
    volumes = [0, 100, 105, 110, 130, 133, 138, 140, 150] if live else [100, 105, 110, 130, 133, 138]
    clears = {0, 4, 8} if live else {0, 3}
    assert deltas == [(at, int(i in clears), 3100, 3101, volume + int(live), 3)
                      for i, (at, volume) in enumerate(zip(timestamps, volumes))], deltas
    assert sum(line.strip() == f"CTP delta cache matched {symbol}" for line in lines) == 1
    bars = [line for line in lines if line.startswith("CTP bar ")]
    if live:
        assert len(bars) == 1, bars
        match = re.fullmatch(rf"CTP bar {re.escape(symbol)}-1-MINUTE-LAST-EXTERNAL event_ns=(\d+) open=(\S+) high=(\S+) low=(\S+) close=(\S+) volume=(\S+)", bars[0])
        assert match and int(match[1]) == base + 120 * 10**9 and [float(v) for v in match.groups()[1:]] == [3100, 3100, 3100, 3100, 2], bars
        publications = [(int(m[1]), int(m[2])) for line in lines if
                        (m := re.fullmatch(rf"CTP probe bar publication {re.escape(symbol)}-1-MINUTE-LAST-EXTERNAL event_ns=(\d+) init_ns=(\d+)", line))]
        assert len(publications) == 1 and publications[0][0] == base + 120 * 10**9 and publications[0][1] >= base + 122 * 10**9, publications
        result["bar_publication_ns"] = publications[0][1]
    else:
        assert not bars, bars
    assert sum(line.strip() == "PROBE fixture_primary_cut" for line in lines) == 1
    assert any("CTP MD native shutdown confirmed for " in line for line in lines)
    assert any("Event loop stopped" in line for line in lines)
    return dict(result, quote_count=len(timestamps), raw_volumes=raw, trade_sizes=sizes,
                delta_batches=len(deltas), clear_batches=len(clears), bars=bars)


def prepare_live_fixture_calendar(directory):
    # A private synthetic exchange schedule, not a claim about the real SHFE
    # session. Use real wall time and the production live deadline path.
    tz = timezone(timedelta(hours=8))
    now = datetime.now(tz)
    base = (int(now.timestamp()) + 30 + 59) // 60 * 60
    opening = datetime.fromtimestamp(base, tz)
    closing = opening + timedelta(minutes=2)
    assert opening.date() == now.date() == (closing + timedelta(seconds=10)).date(), \
        "Live fixture requires a single civil date; retry outside the midnight boundary"
    root = directory / "calendar"
    exchange = root / "SHFE"
    exchange.mkdir(parents=True)
    today = opening.date()
    tomorrow = today + timedelta(days=1)
    for year in {today.year, tomorrow.year}:
        dates = [d for d in (today, tomorrow) if d.year == year]
        (exchange / f"{year}.toml").write_text(
            f'schema_version = 1\nexchange = "SHFE"\ncoverage_start = {dates[0]}\ncoverage_end = {dates[-1]}\n'
            + "days = [" + ", ".join(f"{{ date = {d} }}" for d in dates) + "]\n")
    (exchange / "schedule.toml").write_text(
        'schema_version = 1\nexchange = "SHFE"\ntimezone = "Asia/Shanghai"\n'
        '[schedules.FIXTURE]\nday = [\n'
        f'  {{ start = {(opening - timedelta(seconds=5)):%H:%M:%S}, end = {opening:%H:%M:%S}, phase = "auction_matching" }},\n'
        f'  {{ start = {opening:%H:%M:%S}, end = {closing:%H:%M:%S}, phase = "continuous" }},\n]\n'
        '[[assignments]]\nschedule = "FIXTURE"\nproducts = ["RB"]\n'
        f'valid_from = {today}\nvalid_until = {tomorrow + timedelta(days=1)}\n')
    return base, root, today

def run_md_login_fixture(args):
    # No real credentials, online Trader bootstrap or upstream network.
    env = clean_environment()
    for key in list(env):
        if key.startswith(("CTP_TEST_", "CTP_FIXTURE_")):
            env.pop(key)
    with tempfile.TemporaryDirectory(prefix="ctp-md-login-fixture-") as name:
        directory = Path(name)
        library = compile_trader_fixture(args.headers, directory)
        capture = directory / "instrument.jsonl"
        live = args.fault == MD_LIVE_FIXTURE_CASE
        projection = live or args.fault == MD_PROJECTION_FIXTURE_CASE
        base, calendar, day = prepare_live_fixture_calendar(directory) if live else (None, Path("config/calendar").resolve(), None)
        capture.write_text(json.dumps({
            "kind": "instrument", "domain": "Trader", "connection": "fixture",
            "request_id": 1, "is_last": True, "error_id": 0,
            "received_ns": "1796717273230805297",
            "data": {"InstrumentID": "rb2701", "ExchangeID": "SHFE", "ProductID": "rb",
                     "ProductClass": "1",
                     "OpenDate": (day - timedelta(days=1)).strftime("%Y%m%d") if live else "20260116",
                     "ExpireDate": (day + timedelta(days=1)).strftime("%Y%m%d") if live else "20270115",
                     "VolumeMultiple": 10, "PriceTick": "1"}
        }) + "\n")
        env.update(CTP_MD_FRONT="tcp://127.0.0.1:1,tcp://127.0.0.1:2",
                   CTP_MD_LIBRARY=str(library), CTP_PRODUCTION_MODE="false",
                   CTP_BROKER_ID="0000", CTP_USER_ID="fixture", CTP_PASSWORD="fixture",
                   CTP_INSTRUMENT="rb2701.SHFE", CTP_TEST_INSTRUMENT_CAPTURE=str(capture),
                   CTP_TEST_MARKET_DATA_MODE="historical-test",
                   CTP_TEST_RAW="1", CTP_TEST_BOOK_DEPTH="1", CTP_TEST_OBSERVE_SECS="35",
                   CTP_FIXTURE_MD_LOGIN_TIMEOUT_FRONT="tcp://127.0.0.1:1")
        env.pop("CTP_TRADER_LIBRARY", None)
        env.pop("CTP_TRADER_FRONT", None)
        env.update(CTP_CALENDAR_DIR=str(calendar), NAUTILUS_LOG="stdout=Info;is_colored=false")
        cut = directory / "cut-primary"
        if projection:
            env.pop("CTP_FIXTURE_MD_LOGIN_TIMEOUT_FRONT")
            env.update(CTP_FIXTURE_MD_CUT_FILE=str(cut), CTP_TEST_TRADE="1",
                       CTP_TEST_BOOK_DELTAS="1", CTP_TEST_STOP_SIGNAL="1",
                       CTP_TEST_OBSERVE_SECS="20")
        if live:
            env.update(CTP_FIXTURE_MD_LIVE_BASE=str(base), CTP_TEST_MARKET_DATA_MODE="live",
                       CTP_TEST_BAR="1", CTP_TEST_BAR_PERIODS="1-MINUTE,5-MINUTE,15-MINUTE,1-DAY",
                       CTP_TEST_EXPECT_BAR_COUNT="1", CTP_TEST_BAR_PUBLICATION="1",
                       CTP_TEST_DELIVERY_LATENCY="1",
                       CTP_TEST_OBSERVE_SECS="240")
        with args.log.open("x", encoding="utf-8") as record:
            if live:
                record.write(f"PROBE live_base_ns={base * 10**9}\n")
                for file in sorted(calendar.rglob("*.toml")):
                    record.write(f"PROBE calendar {file.relative_to(calendar)} {file.read_text()!r}\n")
                record.flush()
            if projection:
                code = asyncio.run(run_projection_fixture_child(args.binary, env, record, cut, base))
            else:
                code = subprocess.run([args.binary], env=env, stdout=record,
                                      stderr=subprocess.STDOUT, timeout=60).returncode
        assert code == 0, f"Fixture node exited {code}"
        lines = args.log.read_text().splitlines()
        verify = verify_md_projection_fixture if projection else verify_md_login_fixture
        result = verify(lines, "rb2701.SHFE", base * 10**9 if live else None) if projection else verify(lines, "rb2701.SHFE")
        if live:
            result["delivery_timing"] = summarize_delivery(
                [ANSI_CSI.sub("", line) for line in lines],
                {"raw": 11, "quote": 9, "depth": 9, "deltas": 9, "trade": 6, "bar": 1})
        result.update(case=args.fault, child_exit=code,
                      head=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                      binary_sha256=hashlib.sha256(Path(args.binary).read_bytes()).hexdigest(),
                      fixture_sha256=hashlib.sha256(library.read_bytes()).hexdigest(),
                      log_sha256=hashlib.sha256(args.log.read_bytes()).hexdigest())
        print(f"{args.fault}: passed, {result}")


async def run_projection_fixture_child(binary, env, record, cut, base):
    # The primary cut requires delivered Strategy evidence. In the live
    # scenario the second cut requires the recovered minute's publication.
    child = await asyncio.create_subprocess_exec(
        binary, env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
    trade_count = raw_count = delta_count = 0
    stop_sent = False
    try:
        async with asyncio.timeout(260 if base is not None else 40):
            async for data in child.stdout:
                line = data.decode(errors="replace")
                record.write(line)
                record.flush()
                if line.startswith("CTP trade rb2701.SHFE "):
                    trade_count += 1
                    if trade_count == (3 if base is not None else 2):
                        record.write("PROBE fixture_primary_cut\n")
                        record.flush()
                        cut.touch()
                if line.startswith("CTP raw rb2701.SHFE "):
                    raw_count += 1
                if line.startswith("CTP deltas rb2701.SHFE "):
                    delta_count += 1
                if base is not None and line.startswith("CTP bar rb2701.SHFE-1-MINUTE-LAST-EXTERNAL "):
                    if f"event_ns={(base + 120) * 10**9} " in line:
                        record.write("PROBE fixture_backup_cut\n")
                        record.flush()
                        Path(str(cut) + ".second").touch()
                # Historical observation runs to its bounded deadline so
                # an unexpected projection of the final duplicate cannot
                # escape the verifier by racing a stop on raw delivery.
                if not stop_sent and base is not None and raw_count >= 11 and delta_count >= 9 and trade_count >= 6:
                    stop_sent = True
                    child.send_signal(signal.SIGUSR1)
            return await child.wait()
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()


def overnight_history(instrument, account, with_fee):
    accepted = int(datetime.fromisoformat("2026-11-30T21:00:47+08:00").timestamp()) * 10**9
    filled = accepted + 10**9
    order_id = f"{instrument}:20261201:42"
    position_id = f"{account}:{instrument}:SHORT"
    common = {
        "instrument_id": instrument, "account_id": account,
        "venue_position_id": position_id, "ts_init": filled,
    }
    order = dict(common, report_id=str(uuid4()), venue_order_id=order_id,
                 order_side="SELL", order_type="LIMIT", time_in_force="DAY",
                 order_status="FILLED", quantity="1", filled_qty="1",
                 ts_accepted=accepted, ts_last=filled, price="3177",
                 post_only=False, reduce_only=False)
    fill = dict(common, report_id=str(uuid4()), venue_order_id=order_id,
                trade_id=f"{instrument}:20261201:73", order_side="SELL",
                last_qty="1", last_px="3179", liquidity_side="NO_LIQUIDITY_SIDE", ts_event=filled)
    if with_fee:
        fill["commission"] = "3.18 CNY"
    position = dict(common, report_id=str(uuid4()), position_side="SHORT",
                    quantity="1", signed_decimal_qty="-1", ts_last=filled)
    return {
        "for_trading_day": "20261202",
        "report": {
            "client_id": "CTP", "account_id": account, "venue": "CTP",
            "report_id": str(uuid4()), "ts_init": filled,
            "order_reports": {order_id: order},
            "fill_reports": {order_id: [fill]},
            "position_reports": {instrument: [position]},
        },
    }


def verify_multi_recovery(lines):
    seen = set()
    for line in lines:
        if not line.startswith("CTP recovery "):
            continue
        row = json.loads(line.removeprefix("CTP recovery "))
        instrument = row["instrument"]
        quantity, count, commission = MULTI_POSITIONS[instrument]
        assert row["positions"] == [{
            "quantity": quantity, "trade_count": count, "commission": commission,
        }], row
        assert row["order_count"] == count, row
        expected_fills = [
            (f"{instrument}:20261201:{order}", f"{instrument}:20261201:{trade}", "1", price, f"{fee} CNY")
            for symbol, order, trade, price, fee in MULTI_FILLS if symbol == instrument
        ]
        actual_fills = [
            (fill["order_id"], fill["trade_id"], fill["quantity"], fill["price"], fill["commission"])
            for fill in row["fills"]
        ]
        assert sorted(actual_fills) == sorted(expected_fills), row
        seen.add(instrument)
    assert seen == MULTI_POSITIONS.keys(), seen


async def run_trader_fixture(args):
    env = clean_environment()
    with_trade = args.fault.startswith("trader-fills")
    startup_failure = STARTUP_FAILURES.get(args.fault)
    fault = args.fault.removeprefix("trader-fills-")
    overnight = fault.startswith("overnight")
    multi = fault.startswith("multi")
    command_replies = fault == "command-replies"
    private_live = fault == "private-live" or command_replies
    with tempfile.TemporaryDirectory(prefix="ctp-session-fixture-") as name:
        directory = Path(name)
        trigger = directory / "disconnect"
        recovery_fault_file = directory / "recovery-fault"
        private_trigger = directory / "private"
        instrument = "hc2701.SHFE" if with_trade else "rb2701.SHFE"
        library = str(compile_trader_fixture(args.headers, directory))
        env.update(
            CTP_MD_FRONT="tcp://127.0.0.1:1",
            CTP_TRADER_FRONT="tcp://127.0.0.1:1",
            CTP_MD_LIBRARY=library,
            CTP_TRADER_LIBRARY=library,
            CTP_PRODUCTION_MODE="false",
            CTP_TEST_MARKET_DATA_MODE="historical-test",
            CTP_BROKER_ID="0000",
            CTP_USER_ID="fixture",
            CTP_INVESTOR_ID="investor",
            CTP_NATIVE_ACCOUNT_ID="funds",
            CTP_PASSWORD="fixture",
            CTP_APP_ID="fixture",
            CTP_AUTH_CODE="fixture",
            CTP_TEST_ACCOUNT_ID="CTP-RECOVERY",
            CTP_TEST_RECONCILE="1",
            # The observation timer is a watchdog, not the completion condition.
            CTP_TEST_OBSERVE_SECS="35",
            CTP_TEST_STOP_SIGNAL="1",
            CTP_FIXTURE_DISCONNECT_FILE=str(trigger),
            CTP_INSTRUMENT=instrument,
        )
        if private_live:
            env["CTP_FIXTURE_PRIVATE_FILE"] = str(private_trigger)
        if command_replies:
            env["CTP_FIXTURE_COMMAND_REPLIES"] = "1"
            env["NAUTILUS_LOG"] = "stdout=Debug;is_colored=false"
        with_rates = args.fault.startswith("trader-rates")
        if with_rates:
            env.update(CTP_TEST_RATE_FACTS="1", CTP_FIXTURE_VERIFY_RATE_VALUES="1")
        if args.fault == "trader-rates-wrong-scope":
            env["CTP_FIXTURE_WRONG_RATE_SCOPE"] = "1"
        if fault == "detail-mismatch":
            env["CTP_FIXTURE_WRONG_POSITION_DETAIL"] = "1"
        if fault in RECOVERY_FAULTS or fault == "stop-during-recovery":
            env.update(CTP_FIXTURE_RECOVERY_FAULT=fault,
                       CTP_FIXTURE_RECOVERY_FAULT_FILE=str(recovery_fault_file))
        if overnight or fault == "stale-day":
            env["CTP_FIXTURE_LOGIN_DAY"] = "20261202"
        if multi:
            env.update(CTP_FIXTURE_SETTLED_TRADE="1", CTP_FIXTURE_MULTIPLE_TRADES="1",
                       CTP_TEST_RECOVERY_DETAILS="1", CTP_EXTRA_INSTRUMENTS="rb2701.SHFE,bu2701.SHFE")
            fees = directory / "settled-fees.json"
            rows = MULTI_FILLS[:-1] if fault == "multi-no-fee" else MULTI_FILLS
            fees.write_text(json.dumps([
                {"instrument_id": symbol, "trading_day": "20261201", "trade_id": trade,
                 "order_system_id": order, "quantity": "1", "price": price, "commission_cny": fee}
                for symbol, order, trade, price, fee in rows
            ]))
            env["CTP_TEST_SETTLED_FEES"] = str(fees)
        elif with_trade:
            env.update(CTP_FIXTURE_SETTLED_TRADE="1", CTP_TEST_EXPECT_RECOVERED_POSITION="-1")
        if overnight:
            env["CTP_FIXTURE_OVERNIGHT"] = "1"
            if fault != "overnight-no-history":
                history = directory / "settled-history.json"
                history.write_text(json.dumps(overnight_history(
                    instrument, env["CTP_TEST_ACCOUNT_ID"], fault != "overnight-no-fee",
                )))
                env["CTP_TEST_SETTLED_HISTORY"] = str(history)
        elif with_trade and not multi and fault != "missing-fee":
            fees = directory / "settled-fees.json"
            fees.write_text(json.dumps([{
                "instrument_id": instrument, "trading_day": "20261201",
                "trade_id": "73", "order_system_id": "42", "quantity": "1",
                "price": "3179", "commission_cny": "3.18",
            }]))
            env["CTP_TEST_SETTLED_FEES"] = str(fees)
        child = await asyncio.create_subprocess_exec(
            args.binary, env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
        )
        lines = []
        quotes = set()
        trigger_index = None
        recovery_started = False
        reconciled = False
        applied = False
        blocked = False
        stop_sent = False
        recovery_quotes = set()
        command_sources = []
        required_command_sources = ["InsertResponse", "InsertError", "CancelResponse", "CancelError"]
        required_quotes = set(MULTI_POSITIONS) if multi else {instrument}
        try:
            async with asyncio.timeout(55):
                with args.log.open("w") as record:
                    async for data in child.stdout:
                        line = data.decode(errors="replace")
                        record.write(line)
                        lines.append(line)
                        if " bid=" in line:
                            quotes.add(line.partition(" bid=")[0])
                        if trigger_index is None and required_quotes <= quotes:
                            if fault in RECOVERY_FAULTS or fault == "stop-during-recovery":
                                recovery_fault_file.touch()
                            if private_live:
                                private_trigger.touch()
                            else:
                                trigger.touch()
                            trigger_index = len(lines)
                        if trigger_index is not None and not startup_failure and not stop_sent and private_live:
                            if "CTP socket ctp-trader-account Disconnected" in line:
                                blocked = True
                            if "CTP private command retained at " in line:
                                command_sources.extend(source for source in required_command_sources
                                                       if f": {source}," in line)
                            ready = not command_replies or command_sources == required_command_sources
                            if blocked and ready and line.startswith(f"{instrument} bid="):
                                child.send_signal(signal.SIGUSR1)
                                stop_sent = True
                        if trigger_index is not None and not startup_failure and not stop_sent and not private_live:
                            if "CTP Trader session lost" in line:
                                recovery_started = True
                            if recovery_started:
                                if "CTP Trader account reconciled after reconnect" in line:
                                    reconciled = True
                                if "Mass status reconciliation complete" in line:
                                    applied = True
                                if fault in RECOVERY_FAULTS and "account remains unavailable" in line and RECOVERY_FAULTS[fault] in line:
                                    blocked = True
                                ready = (reconciled and applied) or blocked
                                if ready and " bid=" in line:
                                    recovery_quotes.add(line.partition(" bid=")[0])
                                cancel_pending = (fault == "stop-during-recovery"
                                                  and "Fixture Trader recovery detail query pending" in line)
                                if cancel_pending or (ready and required_quotes <= recovery_quotes):
                                    child.send_signal(signal.SIGUSR1)
                                    stop_sent = True
                actual = await child.wait()
                expected = 1 if startup_failure else 0
                assert actual == expected, (
                    f"Fixture node returned {actual}, expected {expected}; log: {args.log}\n"
                    + "".join(lines[-60:])
                )
        finally:
            if child.returncode is None:
                child.terminate()
                await child.wait()
    if startup_failure:
        assert any(startup_failure in line for line in lines), (
            f"Missing expected rejection: {startup_failure}; see {args.log}"
        )
        assert not any(line.startswith(("CTP restored", "CTP recovery ")) for line in lines)
        if args.fault == "trader-rates-wrong-scope":
            margin = next(i for i, line in enumerate(lines)
                          if "Fixture Trader rate query margin completed" in line)
            rejected = next(i for i, line in enumerate(lines)
                            if "CTP account bootstrap failed: CTP rate investor mismatch" in line)
            released = next(i for i, line in enumerate(lines)
                            if i > rejected and "Fixture Trader released" in line)
            assert margin < rejected < released
            assert not any("Fixture Trader rate query commission completed" in line for line in lines)
            assert not any("CTP account facts visible in Nautilus" in line
                           or "CTP rate facts visible in Nautilus" in line
                           or "Updated AccountState" in line
                           or "Mass status reconciliation complete" in line
                           or "CTP socket ctp-trader Connected" in line for line in lines)
        if fault == "detail-mismatch":
            queried = next(i for i, line in enumerate(lines) if "Fixture Trader position detail query completed" in line)
            rejected = next(i for i, line in enumerate(lines) if startup_failure in line)
            assert queried < rejected
            assert not any("Mass status reconciliation complete" in line for line in lines)
        print(f"{args.fault}: refused startup")
        return
    assert stop_sent, (
        f"Trader fixture did not reach its witnessed stop boundary; "
        f"blocked={blocked}, private_live={private_live}, command_sources={command_sources}; see {args.log}"
    )
    if private_live:
        fixture_marker = "Fixture Trader live command replies" if command_replies else "Fixture Trader live private trade"
        emitted = next(i for i, line in enumerate(lines) if fixture_marker in line)
        stale = next(i for i, line in enumerate(lines) if i > emitted and
                     "CTP socket ctp-trader-account Disconnected" in line)
        stopped = next(i for i, line in enumerate(lines) if i > stale and
                       "CTP probe stop signal received" in line)
        marker = (
            f"CTP restored 1 lot(s), 1 trade, 1 external order, commission=3.18, "
            f"order={instrument}:20261201:42, trade={instrument}:20261201:73, fill_price=3179"
        )
        assert any(marker in line for line in lines[:emitted])
        assert any(marker in line for line in lines[stale:stopped]), "No unchanged Core position after private activity"
        assert any(line.startswith(f"{instrument} bid=") for line in lines[stale:stopped])
        assert not any("CTP Trader session lost" in line for line in lines[:stopped])
        assert not any("CTP socket ctp-trader Disconnected" in line or
                       "CTP socket ctp-trader-front Disconnected" in line
                       for line in lines[emitted:stopped])
        assert not any("CTP socket ctp-trader-account Connected" in line or
                       "Mass status reconciliation complete" in line or "Updated AccountState" in line
                       for line in lines[stale:stopped])
        assert sum("Fixture Trader released" in line for line in lines) == 2
        assert sum("Fixture Trader authenticated" in line for line in lines) == 2
        count = 4 if command_replies else 1
        assert any(f"retired with {count} unresolved private observations" in line for line in lines[stopped:])
        if command_replies:
            assert command_sources == required_command_sources, command_sources
            retained = [line for line in lines[emitted:stopped] if "CTP private command retained at " in line]
            assert len(retained) == 4
            assert all(value in line for value, line in zip(
                ("error_id=None", "error_id=Some(31)", "error_id=None", "error_id=Some(31)"), retained))
        assert any("CTP Trader native shutdown confirmed" in line for line in lines[stopped:])
        assert not any("CTP Trader shutdown failed" in line for line in lines)
        print(f"{args.fault}: private activity revoked account evidence without retiring Trader transport")
        return
    lost = next(i for i, line in enumerate(lines) if "CTP Trader session lost" in line)
    assert any("CTP account facts visible in Nautilus" in line for line in lines[:lost]), (
        "No Core-applied account observation before fault"
    )
    if with_rates:
        assert any("CTP rate facts visible in Nautilus" in line for line in lines[:lost])
    auth = next(i for i, line in enumerate(lines) if i > lost and "Fixture Trader authenticated" in line)
    late = next(i for i, line in enumerate(lines) if "Fixture Trader emitted late callbacks" in line)
    assert lost < late < auth
    releases = [i for i, line in enumerate(lines) if "Fixture Trader released" in line]
    assert len(releases) == 3
    shutdown = next(i for i, line in enumerate(lines) if i > releases[-1] and
                    "CTP Trader native shutdown confirmed" in line)
    assert not any("CTP Trader shutdown failed" in line for line in lines)
    assert trigger_index is not None
    disconnected = next(i for i, line in enumerate(lines[trigger_index:], trigger_index) if
                        "CTP socket ctp-trader Disconnected" in line)
    reconnect_message = "CTP Trader account reconciled after reconnect"
    mass_status = "Mass status reconciliation complete"
    marker = (
        f"CTP restored 1 lot(s), 1 trade, 1 external order, commission=3.18, "
        f"order={instrument}:20261201:42, trade={instrument}:20261201:73, fill_price=3179"
    )
    if fault == "stop-during-recovery":
        pending = next(i for i, line in enumerate(lines) if i > auth and
                       "Fixture Trader recovery detail query pending" in line)
        stopped = next(i for i, line in enumerate(lines) if i > pending and
                       "CTP probe stop signal received" in line)
        assert auth < pending < stopped < releases[-1] < shutdown
        assert any(marker in line for line in lines[:lost])
        assert not any(reconnect_message in line or mass_status in line or
                       "Updated AccountState" in line or "CTP socket ctp-trader Connected" in line
                       for line in lines[auth:])
        print(f"{args.fault}: cancelled in-flight recovery and confirmed native cleanup")
        return
    if fault in RECOVERY_FAULTS:
        blocked = next((i for i, line in enumerate(lines) if i > auth and
                        "account remains unavailable" in line and
                        RECOVERY_FAULTS[fault] in line), None)
        assert blocked is not None, f"Trader did not report rejection for {fault}"
        assert not any(reconnect_message in line for line in lines[disconnected + 1:])
        assert not any("CTP socket ctp-trader Connected" in line for line in lines[disconnected + 1:])
        assert not any("Updated AccountState" in line for line in lines[auth:])
        assert not any(mass_status in line for line in lines[auth:])
        assert any(marker in line for line in lines[:lost])
        assert any(marker in line for line in lines[blocked + 1:])
        print(f"{args.fault}: blocked execution recovery and kept the original cache and quotes")
        return
    recovered = next(i for i, line in enumerate(lines) if i > auth and reconnect_message in line)
    detail_marker = "Fixture Trader position detail query completed"
    assert sum(detail_marker in line for line in lines[:lost]) == 1
    assert sum(detail_marker in line for line in lines[auth:recovered]) == 1
    if with_rates:
        for kind in ("broker params", "margin", "commission"):
            marker = f"Fixture Trader rate query {kind} completed"
            assert sum(marker in line for line in lines[:lost]) == 1, kind
            assert sum(marker in line for line in lines[auth:recovered]) == 1, kind
    assert any("CTP socket ctp-trader Connected" in line for line in lines[disconnected + 1:])
    assert any("Updated AccountState" in line for line in lines[auth:])
    if multi:
        applied = next(i for i, line in enumerate(lines) if i > auth and
                       f"{mass_status}: 4 orders, 4 fills, 3 positions" in line)
        verify_multi_recovery(lines[:lost])
        verify_multi_recovery(lines[max(recovered, applied):])
        print(f"{args.fault}: restored and replayed four original fills on three SHFE contracts")
        return
    if with_trade:
        applied = next(i for i, line in enumerate(lines) if i > auth and
                       f"{mass_status}: 1 orders, 1 fills, 1 positions" in line)
        assert any(marker in line for line in lines[:lost])
        assert any(marker in line for line in lines[max(recovered, applied):])
        assert not any("Recovered positions or trades differ" in line for line in lines)
        print(f"{args.fault}: restored and replayed one external order, fill and short position")
        return
    print("trader-empty: reauthenticated, reconciled, released all three Trader handles")


def run_shutdown_loop(args):
    env, front = config(args.environment)
    env.pop("CTP_TEST_OBSERVE_SECS", None)
    env.update(
        CTP_MD_FRONT=front["md_front"],
        CTP_TRADER_FRONT=front["trader_front"],
        CTP_TEST_ACCOUNT_ID="CTP-RECOVERY",
    )
    for run in range(1, args.repeats + 1):
        path = args.log.with_name(f"{args.log.stem}-{run}{args.log.suffix}")
        with path.open("wb") as record:
            result = subprocess.run(
                [args.binary], env=env, stdout=record, stderr=subprocess.STDOUT, timeout=55,
            )
        if result.returncode != 0:
            raise SystemExit(
                f"shutdown-loop: {run - 1} clean exits, run {run} exited {result.returncode}. See {path}"
            )
        evidence = path.read_text(errors="replace")
        if "CTP MD subscription confirmed for rb2701.SHFE: false" not in evidence or "Event loop stopped" not in evidence:
            raise SystemExit(f"shutdown-loop: incomplete shutdown evidence in {path}")
    print(f"shutdown-loop: {args.repeats} clean exits")


def soak_backoff_seconds(cycles):
    """Nominal backoff budget, mirroring src/common/reconnect.rs (1s, 2x, 30s)."""
    return sum(min(1 << i, 30) for i in range(min(cycles, 5))) + max(0, cycles - 5) * 30


def default_soak_observe_secs(cycles):
    # Allow extra time for jitter, SDK release/bootstrap, ACK and fresh data.
    # This is a practical budget, not a guaranteed upper bound.
    return max(65, soak_backoff_seconds(cycles) + 10 * (cycles + 1))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fault", choices=[
        "md", "trader", "md-timeout", "md-subscription-timeout", "trader-timeout",
        "trader-query-timeout", "trader-query-disconnect", *TRADER_FIXTURES, "shutdown-loop",
        *MD_FAILOVER_CASES, MD_SOAK_CASE, MD_LOGIN_FIXTURE_CASE, MD_PROJECTION_FIXTURE_CASE, MD_LIVE_FIXTURE_CASE,
    ])
    parser.add_argument("log", type=Path)
    parser.add_argument("--binary", default="./target/debug/examples/node_data_tester")
    parser.add_argument("--environment", choices=["tts", "simnow"], default="tts")
    parser.add_argument("--headers", type=Path, help="Linux CTP header directory matching the Trader fixture ABI")
    parser.add_argument("--repeats", type=int, default=40, help="Number of shutdown-loop runs")
    parser.add_argument("--peer-instrument", "--same-venue-peer", help="Also subscribe and recover another CTP instrument on the same MD front")
    parser.add_argument("--instrument", default="rb2701.SHFE", help="Instrument for MD failover acceptance")
    parser.add_argument("--observe-secs", type=int, help="Node observation window (default 65s; soak derives from cycles)")
    parser.add_argument("--backup-md-front", help="Optional distinct MD endpoint of the same logical service")
    parser.add_argument("--cycles", type=int, default=12, help="Number of cuts in the native MD soak")
    parser.add_argument("--instrument-capture", type=Path,
                        help="Completed native Trader instrument query recording; no online Trader bootstrap")
    options = parser.parse_args()
    if options.observe_secs is None:
        options.observe_secs = default_soak_observe_secs(options.cycles) if options.fault == MD_SOAK_CASE else 65
    if options.instrument_capture is not None:
        if options.fault not in (*MD_FAILOVER_CASES, MD_SOAK_CASE):
            parser.error("--instrument-capture requires an MD failover/soak case")
        if not options.instrument_capture.is_file():
            parser.error("--instrument-capture must be an existing JSONL file")
    if options.fault in (MD_LOGIN_FIXTURE_CASE, MD_PROJECTION_FIXTURE_CASE, MD_LIVE_FIXTURE_CASE):
        if options.headers is None or options.peer_instrument or options.backup_md_front:
            parser.error("MD login fixture requires matching --headers and no peer or backup endpoint")
        run_md_login_fixture(options)
        raise SystemExit(0)
    if options.fault == MD_SOAK_CASE:
        if options.cycles < 2 or options.observe_secs < 35 or options.peer_instrument:
            parser.error("MD soak requires >=2 cycles, >=35 seconds and one instrument")
        if options.observe_secs <= soak_backoff_seconds(options.cycles):
            parser.error("MD soak observation window must exceed nominal cumulative backoff")
        asyncio.run(run_md_soak(options))
        raise SystemExit(0)
    if options.fault in MD_FAILOVER_CASES:
        if options.observe_secs < 35:
            parser.error("MD failover requires at least 35 observation seconds")
        if options.peer_instrument:
            parser.error("MD failover currently accepts one instrument")
        asyncio.run(run_md_failover(options))
        raise SystemExit(0)
    elif options.backup_md_front:
        parser.error("--backup-md-front requires an MD failover case")
    elif options.peer_instrument and options.fault != "md":
        parser.error("--peer-instrument requires the md fault test")
    if options.fault in TRADER_FIXTURES:
        if options.headers is None:
            parser.error("Trader fixtures require --headers for the selected build")
        asyncio.run(run_trader_fixture(options))
    elif options.fault == "shutdown-loop":
        if options.repeats <= 0:
            parser.error("--repeats must be positive")
        run_shutdown_loop(options)
    else:
        asyncio.run(run(options))
