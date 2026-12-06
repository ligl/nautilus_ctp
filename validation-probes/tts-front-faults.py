"""Cut or pause a local relay to test the read-only CTP LiveNode."""

import argparse
import asyncio
from datetime import datetime
import json
import os
from pathlib import Path
import re
import shlex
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
    "trader-fills-missing-fee": "Missing settled per-trade CTP commission",
    "trader-fills-overnight-no-history": "CTP position has no verified opening history",
    "trader-fills-overnight-no-fee": "missing field `commission`",
    "trader-fills-multi-no-fee": "Missing settled per-trade CTP commission for bu2701.SHFE on 20261201 trade 74",
    "trader-fills-stale-day": "CTP reconciliation batch spans trading days",
}
TRADER_FIXTURES = (
    "trader-empty", "trader-fills", "trader-fills-overnight", "trader-fills-multi", *STARTUP_FAILURES,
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


def clean_environment():
    env = os.environ.copy()
    for name in (
        "CTP_APP_ID", "CTP_AUTH_CODE", "CTP_TEST_RECONCILE", "CTP_TEST_ACCOUNT_ID",
        "CTP_PEER_INSTRUMENT", "CTP_EXTRA_INSTRUMENTS", "CTP_TEST_SETTLED_FEES", "CTP_TEST_SETTLED_HISTORY",
        "CTP_TEST_EXPECT_RECOVERED_POSITION", "CTP_FIXTURE_SETTLED_TRADE",
        "CTP_FIXTURE_RECOVERY_FAULT", "CTP_FIXTURE_RECOVERY_FAULT_FILE",
        "CTP_FIXTURE_LOGIN_DAY",
        "CTP_FIXTURE_OVERNIGHT",
        "CTP_FIXTURE_MULTIPLE_TRADES", "CTP_TEST_RECOVERY_DETAILS", "CTP_TEST_BAR",
        "CTP_TEST_BAR_PERIODS", "CTP_TEST_MARKET_DATA_MODE",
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


def compile_trader_fixture(headers, directory):
    header = (headers / "ThostFtdcTraderApi.h").read_text(errors="replace")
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
         "-I", str(directory), str(source), "-o", str(library)],
        check=True,
    )
    return library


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
    with tempfile.TemporaryDirectory(prefix="ctp-session-fixture-") as name:
        directory = Path(name)
        trigger = directory / "disconnect"
        recovery_fault_file = directory / "recovery-fault"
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
            CTP_TEST_OBSERVE_SECS="11",
            CTP_FIXTURE_DISCONNECT_FILE=str(trigger),
            CTP_INSTRUMENT=instrument,
        )
        if fault in RECOVERY_FAULTS:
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
        try:
            async with asyncio.timeout(24):
                with args.log.open("w") as record:
                    async for data in child.stdout:
                        line = data.decode(errors="replace")
                        record.write(line)
                        lines.append(line)
                        if " bid=" in line:
                            quotes.add(line.partition(" bid=")[0])
                        required_quotes = MULTI_POSITIONS.keys() if multi else {instrument}
                        if trigger_index is None and required_quotes <= quotes:
                            if fault in RECOVERY_FAULTS:
                                recovery_fault_file.touch()
                            trigger.touch()
                            trigger_index = len(lines)
                assert await child.wait() == (1 if startup_failure else 0), "Fixture node returned the wrong status"
        finally:
            if child.returncode is None:
                child.terminate()
                await child.wait()
    if startup_failure:
        assert any(startup_failure in line for line in lines)
        assert not any(line.startswith(("CTP restored", "CTP recovery ")) for line in lines)
        print(f"{args.fault}: refused startup")
        return
    lost = next(i for i, line in enumerate(lines) if "CTP Trader session lost" in line)
    auth = next(i for i, line in enumerate(lines) if i > lost and "Fixture Trader authenticated" in line)
    late = next(i for i, line in enumerate(lines) if "Fixture Trader emitted late callbacks" in line)
    assert lost < late < auth
    assert sum("Fixture Trader released" in line for line in lines) == 3
    assert trigger_index is not None
    disconnected = next(i for i, line in enumerate(lines[trigger_index:], trigger_index) if
                        "CTP socket ctp-trader Disconnected" in line)
    reconnect_message = "CTP Trader account reconciled after reconnect"
    mass_status = "Mass status reconciliation complete"
    marker = (
        f"CTP restored 1 lot(s), 1 trade, 1 external order, commission=3.18, "
        f"order={instrument}:20261201:42, trade={instrument}:20261201:73, fill_price=3179"
    )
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fault", choices=[
        "md", "trader", "md-timeout", "md-subscription-timeout", "trader-timeout",
        "trader-query-timeout", "trader-query-disconnect", *TRADER_FIXTURES, "shutdown-loop",
    ])
    parser.add_argument("log", type=Path)
    parser.add_argument("--binary", default="./target/debug/examples/node_data_tester")
    parser.add_argument("--environment", choices=["tts", "simnow"], default="tts")
    parser.add_argument("--headers", type=Path, help="Linux CTP header directory matching the Trader fixture ABI")
    parser.add_argument("--repeats", type=int, default=40, help="Number of shutdown-loop runs")
    parser.add_argument("--peer-instrument", "--same-venue-peer", help="Also subscribe and recover another CTP instrument on the same MD front")
    options = parser.parse_args()
    if options.peer_instrument and options.fault != "md":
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
