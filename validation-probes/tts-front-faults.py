"""Cut or pause a local relay to test the read-only CTP LiveNode."""

import argparse
import asyncio
import os
from pathlib import Path
import re
import shlex
import subprocess
import tempfile
import tomllib
from urllib.parse import urlsplit


class FrontRelay:
    def __init__(self, endpoint):
        peer = urlsplit(endpoint)
        self.peer = (peer.hostname, peer.port)
        self.active = set()
        self.connections = 0
        self.forwarded = 0
        self.mode = "forward"

    async def serve(self, reader, writer):
        self.active.add(writer)
        self.connections += 1
        upstream = None
        pipes = []
        try:
            if self.mode in {"cut", "silent"}:
                await reader.read()
                return
            incoming, upstream = await asyncio.open_connection(*self.peer)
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


def config(environment):
    root = Path("config/test-environments")
    env = os.environ.copy()
    for name in ("CTP_APP_ID", "CTP_AUTH_CODE", "CTP_TEST_RECONCILE", "CTP_TEST_ACCOUNT_ID", "CTP_PEER_INSTRUMENT"):
        env.pop(name, None)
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
        CTP_PRODUCTION_MODE=str(front["production_mode"]).lower(),
        CTP_BROKER_ID=front["broker_id_published"],
        CTP_USER_ID=env[credentials["user_id_env"]],
        CTP_PASSWORD=env[credentials["password_env"]],
        CTP_INSTRUMENT="rb2701.SHFE",
    )
    return env, front


async def run(args):
    env, front = config(args.environment)
    relay = FrontRelay(front["md_front" if args.fault.startswith("md") else "trader_front"])
    server = await asyncio.start_server(relay.serve, "127.0.0.1", 0)
    env["CTP_MD_FRONT"] = front["md_front"]
    env["CTP_TRADER_FRONT"] = front["trader_front"]
    address_key = "CTP_MD_FRONT" if args.fault.startswith("md") else "CTP_TRADER_FRONT"
    env[address_key] = f"tcp://127.0.0.1:{server.sockets[0].getsockname()[1]}"
    holding = args.fault.endswith("timeout")
    subscription_timeout = args.fault == "md-subscription-timeout"
    env["CTP_TEST_OBSERVE_SECS"] = "18" if holding else "12"
    if not args.fault.startswith("md"):
        env["CTP_TEST_ACCOUNT_ID"] = "SHFE-RECOVERY"
    during_query = args.fault.startswith("trader-query")
    if during_query:
        env["CTP_TEST_RECONCILE"] = "1"
    lines = []
    fault_task = None
    cut_index = None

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
            async with asyncio.timeout(30):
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
                        if fault_task is None and marker in line:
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
        ack = next(i for i, line in enumerate(following) if "CTP MD subscription confirmed" in line and "true" in line)
        after = next(i for i, line in enumerate(following) if i > lost and line.startswith("rb2701.SHFE bid="))
        assert lost < login < ack < after, "Quotes resumed before the new subscription was confirmed"
        assert any("CTP socket ctp-md Disconnected" in line for line in following[:after])
        assert any("CTP socket ctp-md Connected" in line for line in following[:after])
        quote_times = [int(m.group(1)) for line in lines if (m := re.match(r"rb2701.SHFE .*event_ns=(\d+)", line))]
        assert quote_times == sorted(quote_times), "Quote timestamps regressed after reconnect"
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


def compile_trader_fixture(headers, directory):
    header = (headers / "ThostFtdcTraderApi.h").read_text(errors="replace")
    source = Path(__file__).with_name("ctp-session-fixture.cpp")
    implemented = source.read_text()
    stubs = []
    for signature in re.findall(r"^\s*virtual ([^;{}]+)\s*=\s*0\s*;", header, re.MULTILINE):
        result, name, arguments = re.fullmatch(r"(.+?)\s*(\w+)\((.*)\)\s*", signature).groups()
        if re.search(rf"\b{name}\(", implemented):
            continue
        value = {"void": "", "int": "return -1;", "const char*": 'return "";'}.get(result.strip())
        if value is None:
            raise ValueError(f"Unknown fixture return type for {name}: {result}")
        stubs.append(f"{result} {name}({arguments}) override {{ {value} }}")
    (directory / "ctp-unimplemented.inc").write_text("\n".join(stubs))
    library = directory / "fixture-trader.so"
    subprocess.run(
        ["c++", "-std=c++20", "-shared", "-fPIC", "-pthread", "-I", str(headers),
         "-I", str(directory), str(source), "-o", str(library)],
        check=True,
    )
    return library


async def run_empty_fixture(args):
    env, front = config(args.environment)
    with tempfile.TemporaryDirectory(prefix="ctp-session-fixture-") as name:
        directory = Path(name)
        trigger = directory / "disconnect"
        env.update(
            CTP_MD_FRONT=front["md_front"],
            CTP_TRADER_FRONT=front["trader_front"],
            CTP_TRADER_LIBRARY=str(compile_trader_fixture(args.headers, directory)),
            CTP_APP_ID="fixture",
            CTP_AUTH_CODE="fixture",
            CTP_TEST_ACCOUNT_ID="SHFE-RECOVERY",
            CTP_TEST_RECONCILE="1",
            CTP_TEST_OBSERVE_SECS="11",
            CTP_FIXTURE_DISCONNECT_FILE=str(trigger),
        )
        child = await asyncio.create_subprocess_exec(
            args.binary, env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT
        )
        lines = []
        trigger_index = None
        try:
            async with asyncio.timeout(24):
                with args.log.open("w") as record:
                    async for data in child.stdout:
                        line = data.decode(errors="replace")
                        record.write(line)
                        lines.append(line)
                        if line.startswith("rb2701.SHFE bid=") and trigger_index is None:
                            trigger.touch()
                            trigger_index = len(lines)
                assert await child.wait() == 0, "Read-only fixture node did not stop cleanly"
        finally:
            if child.returncode is None:
                child.terminate()
                await child.wait()
    lost = next(i for i, line in enumerate(lines) if "CTP Trader session lost" in line)
    auth = next(i for i, line in enumerate(lines) if i > lost and "Fixture Trader authenticated" in line)
    recovered = next(i for i, line in enumerate(lines) if "CTP Trader account reconciled after reconnect" in line)
    late = next(i for i, line in enumerate(lines) if "Fixture Trader emitted late callbacks" in line)
    assert lost < late < auth < recovered
    assert sum("Fixture Trader released" in line for line in lines) == 3
    assert trigger_index is not None
    disconnected = next(i for i, line in enumerate(lines[trigger_index:], trigger_index) if
                        "CTP socket ctp-trader Disconnected" in line)
    assert any("CTP socket ctp-trader Connected" in line for line in lines[disconnected + 1:])
    assert any("Updated AccountState" in line for line in lines[auth:])
    print("trader-empty: reauthenticated, reconciled, released all three Trader handles")


def run_shutdown_loop(args):
    env, front = config(args.environment)
    env.pop("CTP_TEST_OBSERVE_SECS", None)
    env.update(
        CTP_MD_FRONT=front["md_front"],
        CTP_TRADER_FRONT=front["trader_front"],
        CTP_TEST_ACCOUNT_ID="SHFE-RECOVERY",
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fault", choices=[
        "md", "trader", "md-timeout", "md-subscription-timeout", "trader-timeout",
        "trader-query-timeout", "trader-query-disconnect", "trader-empty", "shutdown-loop",
    ])
    parser.add_argument("log", type=Path)
    parser.add_argument("--binary", default="./target/debug/examples/node_data_tester")
    parser.add_argument("--environment", choices=["tts", "simnow"], default="tts")
    parser.add_argument("--headers", type=Path, help="CTP 6.7.11 Linux header directory for the empty Trader fixture")
    parser.add_argument("--repeats", type=int, default=40, help="Number of shutdown-loop runs")
    options = parser.parse_args()
    if options.fault == "trader-empty":
        if options.headers is None or options.environment != "tts":
            parser.error("trader-empty requires the TTS build and --headers")
        asyncio.run(run_empty_fixture(options))
    elif options.fault == "shutdown-loop":
        if options.repeats <= 0:
            parser.error("--repeats must be positive")
        run_shutdown_loop(options)
    else:
        asyncio.run(run(options))
