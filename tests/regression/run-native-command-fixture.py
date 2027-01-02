#!/usr/bin/env python3
"""Compile the loopback-only CTP SDK fixture and run focused native tests."""
import argparse
from datetime import datetime, timedelta
import importlib.util
import json
import os
import re
from pathlib import Path
import selectors
import shutil
import socket
import subprocess
import tempfile
import time
import tomllib
from zoneinfo import ZoneInfo


ROOT = Path(__file__).resolve().parents[2]
SDK_HEADERS = "ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64"


def resolve_headers(override=None):
    """Use the same locked checkout and official headers as project validation."""
    def valid(path):
        return all((path / name).is_file() for name in
                   ("ThostFtdcMdApi.h", "ThostFtdcTraderApi.h"))

    override = override or os.environ.get("HEADERS_CTP")
    if override:
        path = Path(override).expanduser().resolve()
        if not valid(path):
            raise ValueError(f"Missing official CTP SDK headers in {path}")
        return path
    with (ROOT / "Cargo.toml").open("rb") as stream:
        pin = tomllib.load(stream)["dependencies"]["ctp2rs"]["rev"]
    cache = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo") / "git/checkouts"
    matches = set()
    for checkout in cache.glob(f"ctp2rs-*/{pin[:7]}*"):
        result = subprocess.run(["git", "-C", str(checkout), "rev-parse", "--verify", "HEAD"],
                                capture_output=True, text=True, check=False)
        if result.returncode != 0 or result.stdout.strip() != pin:
            continue
        candidate = checkout / SDK_HEADERS
        if valid(candidate):
            matches.add(candidate.resolve())
    if len(matches) != 1:
        raise ValueError(f"Cannot uniquely locate official CTP SDK headers at ctp2rs {pin} "
                         f"in {cache} (found {len(matches)}). Fetch locked Cargo dependencies "
                         "or pass --headers with the correct SDK directory.")
    return matches.pop()


def run_read_only_example(env, directory, library):
    """Run the public example against the same isolated MD and Trader SDK."""
    build = subprocess.run(
        ["cargo", "build", "--locked", "--offline", "--features", "md-store",
         "--example", "ctp_livenode", "--message-format=json-render-diagnostics"],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True, check=True,
    )
    executable = next(
        message["executable"] for line in build.stdout.splitlines()
        if (message := json.loads(line)).get("reason") == "compiler-artifact"
        and message["target"]["name"] == "ctp_livenode" and message["executable"]
    )

    test_build = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "--features", "md-store", "--example", "ctp_livenode", "--no-run", "--message-format=json"],
        cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True, check=True,
    )
    seed_executable = next(
        message["executable"] for line in test_build.stdout.splitlines()
        if (message := json.loads(line)).get("reason") == "compiler-artifact"
        and message.get("profile", {}).get("test") and message.get("executable")
    )

    opening = int(time.time()) + 20
    closing = opening + 7
    zone = ZoneInfo("Asia/Shanghai")
    start = datetime.fromtimestamp(opening, zone)
    end = datetime.fromtimestamp(closing, zone)
    auction = start - timedelta(seconds=2)
    history_open = start - timedelta(seconds=140)
    history_close = start - timedelta(seconds=20)
    if history_open.date() != end.date():
        raise RuntimeError("Example fixture requires a session contained within one Shanghai civil date")
    dates = (start.date() - timedelta(days=1), start.date(), start.date() + timedelta(days=1))
    calendar = directory / "calendar"
    exchange = calendar / "SHFE"
    exchange.mkdir(parents=True)
    for year in sorted({day.year for day in dates}):
        year_days = [day for day in dates if day.year == year]
        entries = ", ".join(f"{{ date = {day} }}" for day in year_days)
        (exchange / f"{year}.toml").write_text(
            f'schema_version = 1\nexchange = "SHFE"\ncoverage_start = {year_days[0]}\n'
            f'coverage_end = {year_days[-1]}\ndays = [{entries}]\n'
        )
    (exchange / "schedule.toml").write_text(
        'schema_version = 1\nexchange = "SHFE"\ntimezone = "Asia/Shanghai"\n'
        '[schedules.HISTORY]\n'
        f'day = [{{ start = {history_open.time()}, end = {history_close.time()}, phase = "continuous" }}]\n'
        '[[assignments]]\nschedule = "HISTORY"\nproducts = ["RB", "HC"]\n'
        f'valid_from = {dates[0]}\nvalid_until = {start.date()}\n'
        '[schedules.FIXTURE]\n'
        f'day = [{{ start = {auction.time()}, end = {start.time()}, phase = "auction_matching" }}, '
        f'{{ start = {start.time()}, end = {end.time()}, phase = "continuous" }}]\n'
        '[[assignments]]\nschedule = "FIXTURE"\nproducts = ["RB", "HC"]\n'
        f'valid_from = {start.date()}\nvalid_until = {dates[-1]}\n'
    )
    day = start.strftime("%Y%m%d")
    (directory / "schedule").write_text(f"{day} {opening}\n")
    # Release the existing MD fixture's callback barrier. The SDK still waits
    # for both subscriptions before emitting its synthetic session.
    (directory / "requests").touch()

    history_start, history_end = opening - 86_400 - 80, opening - 86_400 - 20
    bar_type = "rb2701-XSGE.CTP-1-MINUTE-LAST-EXTERNAL"
    subprocess.run(
        [seed_executable, "seed_history_catalog", "--exact", "--ignored"],
        cwd=directory, check=True,
        env=dict(env, NAUTILUS_PATH=str(directory), CTP_FIXTURE_HISTORY_START=str(history_start),
                 CTP_FIXTURE_HISTORY_END=str(history_end)),
    )
    config = directory / "config/test-environments/ctp-production.local.toml"
    config.parent.mkdir(parents=True)
    production_config = dict(
        environment="Live", production_mode=True,
        md_library=str(library), trader_library=str(library),
        md_fronts=["127.0.0.1:2", "127.0.0.1:1"], trader_front="127.0.0.1:1",
        broker_id="0000", user_id="fixture", password="local-fixture-password",
        app_id="fixture", auth_code="fixture-auth",
        account_id="CTP-TEST", investor_id="investor", native_account_id="funds",
        calendar=str(calendar), instruments=["rb2701-XSGE.CTP", "hc2701-XSGE.CTP"],
        bar_type=bar_type, history_start_unix_secs=history_start, history_end_unix_secs=history_end,
        expected_history_bars=2, observation_secs=38,
    )
    child_env = dict(env, NAUTILUS_PATH=str(directory), CTP_FIXTURE_MD_HISTORY_DIR=str(directory), CTP_FIXTURE_LOGIN_DAY=day,
                     CTP_FIXTURE_MD_LOGIN_TIMEOUT_FRONT="tcp://127.0.0.1:2",
                     CTP_FIXTURE_SEND_SCENARIO="read-only-example")

    def run_example(values=None, *, default_investor=False, default_funds=False):
        if values is not None:
            config.write_text("".join(f"{key} = {json.dumps(value, ensure_ascii=False)}\n"
                                      for key, value in values.items()))
        case_env = child_env.copy()
        if default_investor:
            case_env["CTP_FIXTURE_DEFAULT_INVESTOR_ID"] = "1"
        if default_funds:
            case_env["CTP_FIXTURE_DEFAULT_FUNDS_ID"] = "1"
        result = subprocess.run(
            [executable], cwd=directory, env=case_env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=50, check=False,
        )
        print(result.stdout, flush=True)
        assert "local-fixture-password" not in result.stdout
        assert "fixture-auth" not in result.stdout
        assert "Fixture Trader entered ReqOrderInsert" not in result.stdout
        assert "Fixture Trader entered ReqOrderAction" not in result.stdout
        assert "Fixture Trader entered ReqSettlementInfoConfirm" not in result.stdout
        return result

    def verify_session(result, production_mode, md_attempts):
        assert result.stdout.count("Fixture Trader entered ReqQryInstrument") == 2
        assert result.stdout.count("Fixture Trader released") == 2
        assert result.stdout.count("CTP MD native shutdown confirmed for CTP") == 1
        assert result.stdout.count("Fixture Trader factory") == 2
        assert result.stdout.count("Fixture MD factory") == md_attempts
        assert result.stdout.count(f"Fixture Trader factory production_mode={production_mode}") == 2
        assert result.stdout.count(f"Fixture MD factory production_mode={production_mode}") == md_attempts
        assert result.stdout.count("Fixture Trader registered tcp://127.0.0.1:1") == 2
        assert result.stdout.count("Fixture MD registered tcp://127.0.0.1:1") == 1

    missing = run_example()
    assert missing.returncode != 0
    assert "Cannot read local CTP configuration config/test-environments/ctp-production.local.toml" in missing.stdout
    assert "Fixture Trader factory" not in missing.stdout
    assert "Fixture MD factory" not in missing.stdout

    for field in ("production_mode", "password", "auth_code"):
        incomplete = production_config.copy()
        del incomplete[field]
        rejected = run_example(incomplete)
        expected = ("Set both app_id and auth_code" if field == "auth_code"
                    else "Invalid read-only LiveNode TOML")
        assert rejected.returncode != 0 and expected in rejected.stdout, field
        assert "Fixture Trader factory" not in rejected.stdout
        assert "Fixture MD factory" not in rejected.stdout

    malformed = run_example(dict(production_config, password=["local-fixture-password"]))
    assert malformed.returncode != 0 and "Invalid read-only LiveNode TOML" in malformed.stdout
    assert "Fixture Trader factory" not in malformed.stdout
    assert "Fixture MD factory" not in malformed.stdout

    for overrides, expected in (
        ({"md_fronts": ["udp://127.0.0.1:1"]}, "Invalid CTP front address"),
        ({"trader_front": "udp://127.0.0.1:1"}, "Invalid CTP front address"),
        ({"md_fronts": ["127.0.0.1:1", "tcp://127.0.0.1:1"]}, "Duplicate CTP front address"),
    ):
        rejected = run_example(dict(production_config, **overrides))
        assert rejected.returncode != 0 and expected in rejected.stdout
        assert "Fixture Trader factory" not in rejected.stdout
        assert "Fixture MD factory" not in rejected.stdout

    result = run_example(production_config)
    assert result.returncode == 0
    verify_session(result, "true", 2)
    assert result.stdout.count("Fixture MD registered tcp://127.0.0.1:2") == 1
    front_stages = ["CTP MD front attempt for CTP: front_index=0",
                    "CTP MD connection failed for CTP: front_index=0",
                    "CTP MD front attempt for CTP: front_index=1",
                    "CTP MD login confirmed for CTP: front_index=1"]
    offsets = [result.stdout.index(stage) for stage in front_stages]
    assert offsets == sorted(offsets)
    # The async Core logger and the example's stdout can interleave.
    assert "Startup reconciliation completed" in result.stdout
    stages = ["Account CTP-TEST ready, balance 1000000.00 CNY", "Warmup complete, 2 bars",
              f"Live bar {bar_type} close=3100 volume=2", "Read-only LiveNode finished"]
    offsets = [result.stdout.index(stage) for stage in stages]
    assert offsets == sorted(offsets)

    assessment_config = dict(production_config, environment="Sandbox", production_mode=False,
                             expected_history_bars=3, md_front="tcp://127.0.0.1:1",
                             trader_front="tcp://127.0.0.1:1")
    del assessment_config["md_fronts"]
    rejected = run_example(assessment_config)
    assert rejected.returncode != 0
    verify_session(rejected, "false", 1)
    assert "Expected 3 historical bars, received 2" in rejected.stdout
    assert "Warmup complete" not in rejected.stdout and "Live bar " not in rejected.stdout

    omitted = assessment_config.copy()
    del omitted["account_id"]
    del omitted["investor_id"]
    empty = dict(assessment_config, account_id="", native_account_id="")
    both = dict(omitted, native_account_id="")
    for values, default_investor, default_funds in (
        (omitted, True, False),
        (empty, False, True),
        (both, True, True),
    ):
        inferred = run_example(values, default_investor=default_investor, default_funds=default_funds)
        assert inferred.returncode != 0
        verify_session(inferred, "false", 1)
        assert "Startup reconciliation completed" in inferred.stdout
        assert "Account CTP-fixture ready, balance 1000000.00 CNY" in inferred.stdout
        assert "Expected 3 historical bars, received 2" in inferred.stdout

    print("Read-only LiveNode rejects insufficient warmup: PASS", flush=True)
    print("Read-only LiveNode account defaults: PASS", flush=True)
    print("Read-only LiveNode SDK factory production_mode forwarding: PASS", flush=True)
    print("Read-only LiveNode TOML credentials: PASS", flush=True)
    print("Read-only LiveNode front address syntax: PASS", flush=True)
    print("Read-only LiveNode MD front failover: PASS", flush=True)
    print("Read-only LiveNode zero native order insert/action and settlement confirmation: PASS", flush=True)
    print("Read-only LiveNode example: PASS", flush=True)


def run_persistence(args, env, directory, recovery_scenario):
    """Actual first-node execution and second-node load_cache, with isolated Redis."""
    redis = shutil.which("redis-server")
    if redis is None:
        raise RuntimeError("redis-server required for the explicit persistence regression")
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    # Never connect to an existing local database or issue FLUSHDB.
    server = subprocess.Popen(
        [redis, "--bind", "127.0.0.1", "--port", str(port), "--protected-mode", "yes",
         "--save", "", "--appendonly", "no", "--dir", str(directory)],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, bufsize=0,
    )
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(server.stdout, selectors.EVENT_READ)
            deadline = time.monotonic() + 10
            output = b""
            while b"Ready to accept connections" not in output:
                if server.poll() is not None:
                    raise RuntimeError(f"Isolated Redis exited: {output!r}")
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise TimeoutError(f"Isolated Redis readiness timeout: {output!r}")
                chunk = os.read(server.stdout.fileno(), 4096)
                if not chunk:
                    raise RuntimeError(f"Isolated Redis output closed: {output!r}")
                output += chunk
        print(output.decode(errors="replace"), flush=True)
        env["CTP_FIXTURE_REDIS_PORT"] = str(port)
        public = recovery_scenario == "public-replay"
        if public:
            env["CTP_FIXTURE_LOGIN_DAY"] = time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600))
            env["CTP_FIXTURE_PRIVATE_TRADE_FILE"] = str(directory / "replay-trade")
        persisted_position = None
        unresolved = recovery_scenario in ("r3-unconfirmed", "r3-unconfirmed-ambiguous")
        released = recovery_scenario == "e8-release-recovery"
        seed_scenario = ("e8-release-seed" if released else "public-mass" if public
                         else "insert-unknown-no-reply" if unresolved else "r3-seed")
        for scenario in (seed_scenario, recovery_scenario):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            if public:
                env["CTP_FIXTURE_FEE_MODE"] = "settlement-rates"
            else:
                env.pop("CTP_FIXTURE_FEE_MODE", None)
            # Fee-source evidence is an explicit Info assertion in these cases.
            # Keep it in the captured child output; test.sh filters the console.
            child_env = dict(env, NAUTILUS_LOG="stdout=Info;is_colored=false") if public else env
            result = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (scenario, result.returncode)
            assert "1 passed; 0 failed" in result.stdout, scenario
            assert result.stdout.count("Fixture Trader received one order insert") == (0 if public or ((unresolved or released) and scenario == recovery_scenario) else 1), scenario
            assert result.stdout.count("Fixture Trader received one order action") == 0, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            if released:
                status = "BLOCKED" if scenario == recovery_scenario else "PASS"
                assert f"standard LiveNode execution: {scenario} {status}" in result.stdout, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == int(scenario == seed_scenario)
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout
                continue
            assert f"standard LiveNode execution: {scenario} PASS" in result.stdout, scenario
            if scenario == "r3-covered":
                assert result.stdout.count("Fixture Trader replayed covered historical trade") == 1
            if recovery_scenario == "r4-rollover":
                identities = re.findall(r"^Fixture Core persisted position identity (\S+)$",
                                        result.stdout, re.MULTILINE)
                assert len(identities) == 1, scenario
                if scenario == "r3-seed":
                    persisted_position = identities[0]
                else:
                    assert identities[0] == persisted_position, "Core position identity changed on restart"
            if scenario == "r4-rollover":
                assert result.stdout.count("Fixture Trader received next-day CloseYesterday") == 1
                assert "Fixture Trader replayed covered historical trade" not in result.stdout
                assert result.stdout.count("Fixture Trader reused prior-day native system and trade IDs") == int("CTP_FIXTURE_ROLLOVER_REUSE_IDS" in env)
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 1
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0
            if scenario == "r3-seed":
                assert "Fixture Trader seed funds report" in result.stdout
            if public:
                assert result.stdout.count("commission_source=calculated_from_rate rate_received_at_ns=") == 1
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout
                if scenario == "public-mass":
                    stamp = re.search(r"Fixture public opening timestamp ([0-9]{8}[0-9:]{8})", result.stdout)
                    assert stamp
                    env["CTP_FIXTURE_REPLAY_TIME"] = stamp[1]
                continue
            if unresolved:
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == (1 if scenario == seed_scenario else 0), scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                if scenario == "r3-unconfirmed-ambiguous":
                    assert "Fixture Trader returned an unassociated prior-session order" in result.stdout
                continue
            if scenario == recovery_scenario:
                assert "Fixture Trader final funds report" in result.stdout
        status = "BLOCKED" if released else "PASS"
        print(f"standard Core persistence recovery {recovery_scenario}: {status}", flush=True)
    finally:
        if server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        server.stdout.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--headers", help="SDK header directory; defaults to the pinned Cargo checkout")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--dated-inventory", action="store_true",
                       help="verify two instruments and all dated-inventory buckets across a simulated day boundary")
    modes.add_argument("--lifecycle-only", action="store_true",
                       help="run only reconnect and explicit Core reconciliation scenarios")
    modes.add_argument("--persistence", action="store_true",
                        help="run only the two-process standard Core persistence case (isolated Redis)")
    modes.add_argument("--unconfirmed-restart", action="store_true",
                       help="two-process unresolved submission recovery with empty or ambiguous native coverage")
    modes.add_argument("--rollover-identity", action="store_true",
                       help="two-process Redis rollover with adversarial prior-day native ID reuse")
    modes.add_argument("--prior-active-orders", action="store_true",
                       help="public reports preserve missing prior-day orders; isolated command recovery remains blocked")
    modes.add_argument("--settlement-cents", action="store_true",
                       help="run settled-cent round trips, public fee estimation and empty commission prefetch")
    modes.add_argument("--rate-admission", "--on-demand-rates", dest="on_demand_rates", action="store_true",
                       help="verify prefetched, absent and empty commission rates without pre-send queries")
    modes.add_argument("--multi-cancel", action="store_true",
                       help="run only standard batch and side-filtered cancel-all scenarios")
    modes.add_argument("--modify-denied", action="store_true",
                       help="run single and batch unsupported-modification outcomes")
    modes.add_argument("--cancel-denied", action="store_true",
                       help="run single and batch unsupported-cancellation-parameter outcomes")
    modes.add_argument("--command-races", action="store_true",
                       help="run mixed native cancel outcomes")
    modes.add_argument("--working-recovery", action="store_true",
                       help="run recovered working open/close, subsequent fill, and conflicting recovery cases")
    modes.add_argument("--startup-abort", action="store_true",
                       help="Owned signal stop, Hosted handle-stop boundary, and startup reconciliation timeout")
    modes.add_argument("--runtime-abort", action="store_true",
                       help="stop during periodic open-order reconciliation, with and without private activity")
    modes.add_argument("--report-continuity", action="store_true",
                       help="consumer timeout with late SDK completion and native query timeout")
    modes.add_argument("--runtime-timeout-recovery", action="store_true",
                       help="actual LiveNode report deadline followed by fresh reconciliation")
    modes.add_argument("--receipt-fill", action="store_true",
                       help="hold a collected report receipt across a real private fill")
    modes.add_argument("--startup-scope", action="store_true",
                       help="verify LiveNode startup with a limited instrument scope")
    modes.add_argument("--canceled-fill-recovery", action="store_true",
                       help="verify recovery of a canceled order with authoritative fills")
    modes.add_argument("--runtime-canceled-fill", action="store_true",
                       help="verify late fills through the standard independent fill query")
    modes.add_argument("--periodic-canceled-fill", action="store_true",
                       help="verify late fills triggered by LiveNode's periodic position check")
    modes.add_argument("--periodic-gross-position", action="store_true",
                       help="verify that LiveNode detects a gross position difference when net is equal")
    modes.add_argument("--periodic-zero-position", action="store_true",
                       help="verify recovery when the venue explicitly reports both sides as zero")
    modes.add_argument("--md-history-overlap", action="store_true",
                       help="verify two native MD streams during LiveNode history requests")
    modes.add_argument("--read-only-example", action="store_true",
                       help="run the public LiveNode example using offline SDK fixtures")
    modes.add_argument("--six-market-limit", action="store_true",
                       help="run the six-market standard Limit lifecycle matrix")
    modes.add_argument("--market-and-list", action="store_true",
                       help="run supported Market and independent OrderList lifecycle cases")
    modes.add_argument("--position-lifecycle", action="store_true",
                       help="run six-market Hedging and Netting position semantics and recovery")
    modes.add_argument("--netting-gross-startup", action="store_true",
                       help="verify Netting directional startup comparison and retained fill recovery")
    modes.add_argument("--emulated-release", action="store_true",
                       help="verify standalone Core-released Market/Limit orders and restart recovery")
    modes.add_argument("--external-close", action="store_true",
                       help="verify external close status, cancellation and claimed Netting fill recovery")
    modes.add_argument("--external-hedging-close", action="store_true",
                       help="verify claimed Hedging fill recovery")
    modes.add_argument("--unclaimed-close", action="store_true",
                       help="verify Core EXTERNAL position close recovery")
    modes.add_argument("--external-roundtrip", action="store_true",
                       help="verify same-batch real external opening and closing fills")
    modes.add_argument("--joint-recovery", action="store_true",
                       help="verify retained Core positions with same-batch actual additions and reductions")
    modes.add_argument("--netting-external-fallback", action="store_true",
                       help="verify claimed Netting reductions of shared EXTERNAL positions")
    modes.add_argument("--hedging-dual-roundtrip", action="store_true",
                       help="verify independent Hedging directions with comparable final exposure")
    modes.add_argument("--hedging-implicit-close", action="store_true",
                       help="verify Hedging ReduceOnly with omitted PositionId and existing or absent Core association")
    args = parser.parse_args()
    try:
        headers = resolve_headers(args.headers)
    except (ValueError, OSError, KeyError) as error:
        parser.error(str(error))
    print(f"SDK_HEADERS={headers}", flush=True)
    path = Path(__file__).with_name("ctp-front-faults.py")
    spec = importlib.util.spec_from_file_location("ctp_fixture_helpers", path)
    helpers = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helpers)
    # Do not inherit any real broker configuration or fixture fault settings.
    env = {key: value for key, value in os.environ.items() if not key.startswith("CTP_")}
    with tempfile.TemporaryDirectory(prefix="ctp-command-sdk-fixture-") as directory:
        library = helpers.compile_trader_fixture(headers, Path(directory))
        env["CTP_FIXTURE_COMMAND_LIBRARY"] = str(library.resolve())
        markets = (("SHFE", "rb2701"), ("INE", "sc2701"), ("DCE", "jd2701"),
                   ("CZCE", "SR701"), ("CFFEX", "IF2701"), ("GFEX", "si2701"))
        if args.six_market_limit or args.market_and_list or args.position_lifecycle or args.netting_gross_startup or args.emulated_release or args.external_close or args.external_hedging_close or args.unclaimed_close or args.external_roundtrip or args.joint_recovery or args.netting_external_fallback or args.hedging_dual_roundtrip or args.hedging_implicit_close:
            market_cases = {
                "SHFE": ("e5-list-reject", "e5-list-mixed"),
                "DCE": ("e5-market-ioc", "e5-market-fok", "e5-market-ioc-partial", "e5-market-fok-empty", "e5-market-ioc-no-quote"),
                "CZCE": ("e5-market-ioc", "e5-market-ioc-empty"),
                "CFFEX": ("e5-market-one", "e5-market-five", "e5-market-one-empty", "e5-market-five-partial"),
                "GFEX": ("e5-market-ioc", "e5-market-fok", "e5-market-ioc-partial"),
            }
            for market, symbol in markets:
                if args.hedging_implicit_close:
                    cases = ("e6-hedging-implicit", "e6-hedging-implicit-list")
                elif args.hedging_dual_roundtrip:
                    cases = tuple(f"e9-external-close-hedging-roundtrip-dual{case}" for case in ("", "-long", "-short"))
                    if market == "SHFE":
                        cases += tuple(f"e9-external-close-hedging-roundtrip-dual-{case}"
                                       for case in ("tie", "ambiguous", "over", "both", "missing", "tail", "claimed", "staggered", "open-only"))
                        cases += ("e9-external-close-netting-roundtrip-dual",)
                elif args.netting_external_fallback:
                    cases = ("e9-external-close-netting-fallback", "e9-external-close-netting-fallback-shared")
                    if market == "SHFE":
                        cases += tuple(f"e9-external-close-netting-fallback-{case}"
                                       for case in ("shared-over", "ambiguous", "other", "missing", "indexed", "competing", "open-before", "open-after"))
                elif args.joint_recovery:
                    cases = tuple(f"e9-external-close-{oms}-joint{case}"
                                  for oms in ("hedging", "netting") for case in ("", "-partial"))
                    if market == "SHFE":
                        cases += tuple(f"e9-external-close-{oms}-joint-{case}"
                                       for oms in ("hedging", "netting") for case in ("reverse", "tie", "history", "yesterday", "partial-over", "mixed", "unclaimed", "prices"))
                        cases += ("e9-external-close-hedging-joint-competitor", "e9-external-close-hedging-joint-competitor-indexed")
                elif args.external_roundtrip:
                    cases = tuple(f"e9-external-close-{oms}-roundtrip{case}"
                                  for oms in ("hedging", "netting")
                                  for case in ("", "-multi-close", "-partial-open", "-partial-close"))
                    if market == "SHFE":
                        cases += tuple(f"e9-external-close-{oms}-roundtrip-{case}"
                                       for oms in ("hedging", "netting") for case in ("reverse", "tie", "over", "multiple", "yesterday", "claimed", "partial-over", "sequential", "interleaved", "interleaved-over"))
                elif args.unclaimed_close:
                    cases = tuple(f"e9-external-close-{oms}-unclaimed" for oms in ("hedging", "netting"))
                    if market == "SHFE":
                        cases += tuple(f"e9-external-close-{oms}-unclaimed-{case}"
                                       for oms in ("hedging", "netting") for case in ("other", "ambiguous", "over"))
                        cases += ("e9-external-close-netting-unclaimed-legacy", "e9-external-close-unclaimed")
                elif args.external_hedging_close:
                    cases = ("e9-external-close-hedging", "e9-external-close-hedging-indexed")
                    if market == "SHFE":
                        cases += ("e9-external-close-hedging-ambiguous", "e9-external-close-hedging-partial", "e9-external-close-hedging-indexed-both", "e9-external-close-hedging-indexed-over")
                elif args.external_close:
                    cases = ("e9-external-close-cancel", "e9-external-close-filled")
                    if market == "SHFE":
                        cases += ("e9-external-close-terminal", "e9-external-close-unclaimed", "e9-external-close-over")
                elif args.emulated_release:
                    cases = ("e8-release-limit",)
                    if market in ("DCE", "CZCE", "CFFEX", "GFEX"):
                        cases += ("e8-release-market",)
                    if market in ("SHFE", "DCE"):
                        cases += ("e8-release-close",)
                    if market in ("SHFE", "INE"):
                        cases += ("e8-release-protected-denied",)
                    if market == "SHFE":
                        cases += ("e8-release-halted",)
                elif args.netting_gross_startup:
                    cases = ("e7-netting-gross-match", "e7-netting-gross-difference", "e7-netting-gross-fill")
                    if market == "SHFE":
                        cases += ("e7-netting-gross-zero", "e7-netting-gross-missing", "e7-netting-gross-mixed")
                elif args.position_lifecycle:
                    cases = ("e6-hedging", "e6-netting", "e6-hedging-recovery", "e6-netting-recovery")
                else:
                    cases = (("e4-limit-day", "e4-limit-ioc", "e4-limit-fok", "r3-close-working")
                             if args.six_market_limit else ("e5-list", "e5-list-open", *market_cases.get(market, ())))
                for scenario in cases:
                    single = scenario.endswith(("-partial", "-empty"))
                    no_quote = scenario == "e5-market-ioc-no-quote"
                    open_list = scenario in ("e5-list-open", "e5-list-reject", "e5-list-mixed")
                    recovery = scenario == "r3-close-working" or scenario.endswith("-recovery")
                    inserts = (0 if recovery or no_quote else 1 if single else 2 if open_list
                               else 6 if args.position_lifecycle or args.hedging_implicit_close else 4)
                    actions = 0 if single or open_list or no_quote else 1
                    if args.netting_gross_startup:
                        inserts = actions = 0
                    if args.external_close or args.external_hedging_close or args.unclaimed_close or args.external_roundtrip or args.joint_recovery or args.netting_external_fallback or args.hedging_dual_roundtrip:
                        inserts, actions = 0, int(scenario == "e9-external-close-cancel")
                    if args.emulated_release:
                        inserts = 0 if scenario in ("e8-release-halted", "e8-release-protected-denied") else 2 if scenario == "e8-release-close" else 1
                        actions = 0
                    child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO=scenario,
                                     CTP_FIXTURE_FEE_MARKET=market, CTP_FIXTURE_FEE_SYMBOL=symbol)
                    print(f"standard fixture {scenario}, market={market}", flush=True)
                    result = subprocess.run(
                        ["cargo", "test", "--locked", "--offline", "--lib",
                         "execution::tests::standard_execution::native_live_node_orders", "--",
                         "--exact", "--ignored", "--nocapture"], cwd=ROOT,
                        env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
                    )
                    print(result.stdout, flush=True)
                    assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, (market, scenario)
                    assert f"standard LiveNode execution: {scenario} PASS" in result.stdout, (market, scenario)
                    assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == inserts, (market, scenario)
                    assert result.stdout.count("Fixture Trader received one order insert") == inserts, (market, scenario)
                    assert result.stdout.count("Fixture Trader entered ReqOrderAction") == actions, (market, scenario)
                    assert result.stdout.count("Fixture Trader received one order action") == actions, (market, scenario)
                    assert result.stdout.count("Fixture Trader released") == 1, (market, scenario)
                    if recovery or scenario == "e9-external-close-cancel":
                        assert "Strategy observed recovered reservation released exactly once" in result.stdout
            if args.emulated_release:
                run_persistence(args, env.copy(), Path(directory), "e8-release-recovery")
            return
        if args.dated_inventory:
            for phase, day in (("before", "20261201"), ("after", "20261202")):
                child_env = dict(env, CTP_FIXTURE_DATED_INVENTORY=phase,
                                 CTP_FIXTURE_LOGIN_DAY=day,
                                 CTP_FIXTURE_SEND_SCENARIO="dated-inventory")
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--offline", "--lib",
                     "execution::tests::native_protocol::native_dated_inventory_projection",
                     "--", "--ignored", "--exact", "--nocapture"],
                    cwd=ROOT, env=child_env, stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT, text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, phase
                assert f"native dated inventory {phase}: PASS" in result.stdout
                assert result.stdout.count(f"Fixture Trader dated inventory {phase}") == 1
                assert result.stdout.count("Fixture Trader released") == 1
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout
            return
        if args.read_only_example:
            run_read_only_example(env, Path(directory), library)
            return
        if args.periodic_canceled_fill or args.periodic_gross_position or args.periodic_zero_position:
            day = time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600))
            mode = ("periodic-zero" if args.periodic_zero_position
                    else "periodic-gross" if args.periodic_gross_position else "periodic")
            child_env = dict(env, CTP_FIXTURE_RUNTIME_CANCELED_FILL=mode,
                             CTP_FIXTURE_FEE_MODE="settlement-rates", CTP_FIXTURE_LOGIN_DAY=day)
            if args.periodic_zero_position:
                child_env["CTP_FIXTURE_PERIODIC_OPENED"] = str(Path(directory) / "positions-opened")
            result = subprocess.run(
                ["cargo", "test", "--locked", "--offline", "--lib",
                 "execution::tests::standard_execution::native_periodic_canceled_fill_recovery",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=child_env,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout
            assert result.stdout.count("Fixture Trader exposed the periodic position discrepancy") == 1
            assert result.stdout.count("Fixture Trader returned two late fills to periodic reconciliation") == 1
            assert result.stdout.count("Fixture Trader reported explicit zero for both directions") == int(args.periodic_zero_position)
            assert result.stdout.count("Fixture Trader returned the two closing fills to periodic reconciliation") == int(args.periodic_zero_position)
            assert result.stdout.count("Fixture Trader released") == 1
            assert "Fixture Trader entered ReqOrderInsert" not in result.stdout
            assert "Fixture Trader entered ReqOrderAction" not in result.stdout
            assert f"LiveNode {mode} canceled fill recovery: PASS" in result.stdout
            return
        if args.runtime_canceled_fill:
            day = time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600))
            for case in ("queued-after-cancel", "queued-over-cancel-quantity", "queued-valid",
                         "partial", "full", "missing-fee", "trade-after-cancel", "over-cancel-quantity"):
                child_env = dict(env, CTP_FIXTURE_RUNTIME_CANCELED_FILL=case, CTP_FIXTURE_LOGIN_DAY=day)
                queued = case.startswith("queued-")
                if queued:
                    child_env["CTP_FIXTURE_QUERY_CANCEL_NOTICE"] = str(Path(directory) / f"notice-{case}")
                if case != "missing-fee":
                    child_env["CTP_FIXTURE_FEE_MODE"] = "settlement-rates"
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--offline", "--lib",
                     "execution::tests::native_canceled_fill_query_recovery",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, case
                assert result.stdout.count("Fixture Trader released") == 1, case
                queries = 2 if case in ("partial", "full", "queued-valid") else 1
                assert result.stdout.count("Fixture Trader sent the private cancellation before the fill query") == int(queued), case
                assert result.stdout.count("Fixture Trader returned late fill through the independent query") == queries, case
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, case
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, case
                assert f"native canceled fill query recovery: {case} PASS" in result.stdout, case
            return
        if args.md_history_overlap:
            result = subprocess.run(
                ["cargo", "test", "--locked", "--offline", "--features", "md-store", "--lib",
                 "data::tests::ctp_bar_core::live_history_overlap::native_two_contracts_during_history_requests",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=dict(env, CTP_FIXTURE_MD_HISTORY_DIR=directory),
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout
            assert result.stdout.count("Fixture MD delivered four callbacks during pending history requests") == 1
            assert result.stdout.count("CTP history overlap PASS") == 1
            return
        if args.canceled_fill_recovery:
            for case in ("partial", "trade-after-cancel", "covered", "missing-fee", "missing-trade"):
                marker = Path(directory) / f"canceled-recovery-{case}"
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO="public-mass",
                                 CTP_FIXTURE_CANCELED_RECOVERY=case,
                                 CTP_FIXTURE_LOGIN_DAY=time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600)),
                                 CTP_FIXTURE_PRIVATE_TRADE_FILE=str(marker))
                if case != "missing-fee":
                    child_env["CTP_FIXTURE_FEE_MODE"] = "settlement-rates"
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--offline", "--lib",
                     "execution::tests::standard_execution::native_live_node_orders",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, case
                assert result.stdout.count("Fixture Trader released") == 1, case
                recovered = case in ("partial", "covered")
                assert result.stdout.count("Fixture Trader replayed the recovered opening trade") == int(recovered), case
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, case
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, case
                expected = ("standard LiveNode execution: public-mass PASS" if recovered
                            else "Canceled startup recovery refused")
                assert expected in result.stdout and not marker.exists(), case
            return
        if args.startup_scope:
            for scope in ("funded", "unpriced", "account", "funded-position-difference", "funded-flat-difference", "funded-submit", "funded-bad-ref"):
                marker = Path(directory) / f"scope-{scope}"
                submit = scope == "funded-submit"
                isolated = submit or scope == "funded-bad-ref"
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO="r1-fill" if isolated else "public-mass",
                                 CTP_FIXTURE_MASS_SCOPE=scope,
                                 CTP_FIXTURE_FEE_MODE="" if isolated else "settlement-rates",
                                 CTP_FIXTURE_PRIVATE_TRADE_FILE=str(marker))
                if not isolated:
                    child_env["CTP_FIXTURE_LOGIN_DAY"] = time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600))
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, scope
                assert result.stdout.count("Fixture Trader provided a second startup trade without a rate") == 1, scope
                assert result.stdout.count("Fixture Trader released") == 1, scope
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == (2 if submit else 0), scope
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scope
                if isolated:
                    expected = ("standard LiveNode execution: r1-fill PASS" if submit else
                                "Scoped startup report remained usable despite unavailable native order allocator")
                    assert expected in result.stdout, scope
                    assert not marker.exists(), scope
                    continue
                expected = ("standard LiveNode execution: public-mass PASS" if scope == "funded"
                            else "Scoped startup Core retained unresolved position after applying the native fill"
                            if scope in ("funded-position-difference", "funded-flat-difference")
                            else "Scoped startup rejected missing commission as expected")
                assert expected in result.stdout, scope
                assert not marker.exists(), scope
            return
        if args.prior_active_orders:
            for scenario in ("r4-prior-active-observe", "r4-prior-active-conflict"):
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO=scenario)
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, scenario
                assert f"standard LiveNode execution: {scenario} PASS" in result.stdout, scenario
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader released") == 1, scenario
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                if scenario == "r4-prior-active-observe":
                    assert "Fixture Trader observed independent current-day order" in result.stdout
                    assert "remains unresolved outside current-day report coverage" in result.stdout
            return
        if args.rollover_identity:
            env["CTP_FIXTURE_ROLLOVER_REUSE_IDS"] = "1"
            run_persistence(args, env.copy(), Path(directory), "r4-rollover")
            return
        if args.unconfirmed_restart:
            for scenario in ("r3-unconfirmed", "r3-unconfirmed-ambiguous"):
                run_persistence(args, env.copy(), Path(directory), scenario)
            return
        if args.persistence:
            for scenario in ("public-replay", "r3-covered", "r4-rollover", "r3-unconfirmed", "r3-unconfirmed-ambiguous"):
                run_persistence(args, env.copy(), Path(directory), scenario)
            # Preserve the ordinary rollover and the separately accepted
            # adversarial raw-ID reuse case in the full persistence suite.
            run_persistence(args, dict(env, CTP_FIXTURE_ROLLOVER_REUSE_IDS="1"),
                            Path(directory), "r4-rollover")
            return
        # Incomplete initial coverage is a real LiveNode startup abort, not
        # the obsolete position-detail recovery protocol.
        if args.startup_abort or not (args.lifecycle_only or args.settlement_cents
                or args.multi_cancel or args.on_demand_rates or args.modify_denied
                or args.cancel_denied or args.command_races or args.working_recovery or args.runtime_abort
                or args.report_continuity or args.runtime_timeout_recovery or args.receipt_fill):
            for scenario in ("startup-stop", "startup-hosted-stop", "startup-timeout"):
                marker = Path(directory) / scenario
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO=scenario,
                                 CTP_FIXTURE_PENDING_ORDER_FILE=str(marker))
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, scenario
                assert marker.is_file(), scenario
                assert result.stdout.count("Fixture Trader startup order query pending") == 1, scenario
                assert result.stdout.count("Fixture requested Owned startup SIGTERM") == int(scenario == "startup-stop"), scenario
                assert result.stdout.count("Fixture requested Hosted handle stop") == int(scenario == "startup-hosted-stop"), scenario
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader released") == 1, scenario
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                assert "ERROR: startup abort advanced beyond incomplete order query" not in result.stdout, scenario
                assert f"standard LiveNode startup abort: {scenario} PASS" in result.stdout, scenario
            if args.startup_abort:
                return
        if args.runtime_abort or args.runtime_timeout_recovery or not (args.lifecycle_only or args.settlement_cents
                or args.multi_cancel or args.on_demand_rates or args.modify_denied
                or args.cancel_denied or args.command_races or args.working_recovery or args.report_continuity
                or args.receipt_fill):
            scenarios = (("runtime-stop", "runtime-private-stop") if args.runtime_abort
                         else ("runtime-timeout-recovery",) if args.runtime_timeout_recovery
                         else ("runtime-stop", "runtime-private-stop", "runtime-timeout-recovery"))
            for scenario in scenarios:
                marker = Path(directory) / scenario
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO=scenario,
                                 CTP_FIXTURE_RUNTIME_ORDER_FILE=str(marker))
                recovery = scenario == "runtime-timeout-recovery"
                if recovery:
                    child_env["CTP_FIXTURE_REPORT_CONTINUITY"] = "live-node"
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, scenario
                assert marker.is_file(), scenario
                for fact in ("order", "trade", "position"):
                    assert result.stdout.count(f"Fixture Trader initial {fact} coverage completed") == 1, scenario
                assert result.stdout.count("Strategy started after complete initial coverage") == 1, scenario
                assert result.stdout.count("Fixture Trader runtime order query pending") == 1, scenario
                private = int(scenario == "runtime-private-stop" or recovery)
                assert result.stdout.count("Fixture Trader runtime private order during query") == private, scenario
                assert result.stdout.count("Strategy observed authoritative private order while collection was pending") == private, scenario
                assert result.stdout.count("Fixture Trader completed abandoned native request") == int(recovery), scenario
                assert result.stdout.count("Fixture Trader injected old request") == int(recovery), scenario
                assert result.stdout.count("Strategy observed fresh reconciliation cancellation after timeout") == int(recovery), scenario
                if recovery:
                    # The actual Core deadline must precede the SDK's late
                    # terminal response and the new query. Not just a sleep.
                    expired = result.stdout.index("Open-order report collection expired after 8s")
                    completed = result.stdout.index("Fixture Trader completed abandoned native request")
                    fresh = result.stdout.index("Fixture Trader injected old request")
                    applied = result.stdout.index("Strategy observed fresh reconciliation cancellation after timeout")
                    assert expired < completed < fresh < applied, scenario
                    assert "ERROR: reused or duplicate report continuity request" not in result.stdout, scenario
                    assert "ERROR: concurrent native report requests" not in result.stdout, scenario
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader released") == 1, scenario
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                assert "ERROR: unexpected runtime" not in result.stdout, scenario
                assert f"standard LiveNode runtime abort: {scenario} PASS" in result.stdout, scenario
            if args.runtime_abort or args.runtime_timeout_recovery:
                return
        if args.report_continuity or not (args.lifecycle_only or args.settlement_cents
                or args.multi_cancel or args.on_demand_rates or args.modify_denied
                or args.cancel_denied or args.command_races or args.working_recovery or args.receipt_fill):
            for scenario in ("late-completion", "native-timeout"):
                marker = Path(directory) / scenario
                child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO="report-continuity",
                                 CTP_FIXTURE_RUNTIME_ORDER_FILE=str(marker),
                                 CTP_FIXTURE_REPORT_CONTINUITY=scenario)
                result = subprocess.run(
                    ["cargo", "test", "--locked", "--lib", "execution::tests::native_report_timeout_continuity",
                     "--", "--exact", "--ignored", "--nocapture"],
                    env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
                )
                print(result.stdout, flush=True)
                assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout, scenario
                assert marker.is_file(), scenario
                for fact in ("order", "trade", "position"):
                    assert result.stdout.count(f"Fixture Trader initial {fact} coverage completed") == 1, scenario
                assert result.stdout.count("Fixture Trader runtime order query pending") == 1, scenario
                late = int(scenario == "late-completion")
                assert result.stdout.count("Consumer report collection canceled with native query pending") == late, scenario
                assert result.stdout.count("Fixture Trader completed abandoned native request") == late, scenario
                assert result.stdout.count("Fixture Trader injected old request") == late, scenario
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader released") == 1, scenario
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                assert "ERROR:" not in result.stdout, scenario
                assert f"native report timeout continuity: {scenario} PASS" in result.stdout, scenario
            if args.report_continuity:
                return
        if args.receipt_fill or not (args.lifecycle_only or args.settlement_cents
                or args.multi_cancel or args.on_demand_rates or args.modify_denied
                or args.cancel_denied or args.command_races or args.working_recovery):
            marker = Path(directory) / "receipt-fill"
            child_env = dict(env, CTP_FIXTURE_SEND_SCENARIO="receipt-fill",
                             CTP_FIXTURE_RUNTIME_ORDER_FILE=str(marker),
                             CTP_FIXTURE_RECEIPT_FILL="1",
                             CTP_FIXTURE_FEE_MODE="settlement-rates",
                             CTP_FIXTURE_LOGIN_DAY=time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600)))
            result = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "execution::tests::native_report_receipt_private_fill",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0 and "1 passed; 0 failed" in result.stdout
            for fact in ("order", "trade", "position"):
                assert result.stdout.count(f"Fixture Trader initial {fact} coverage completed") == 1
            for witness in ("Fixture Trader authenticated", "Fixture Trader released",
                            "Fixture Trader collected accepted order receipt",
                            "Core continuation held after native collection",
                            "Fixture Trader private fill, duplicate and terminal after collection",
                            "Collected receipt rejected after private fill application",
                            "Fixture Trader collected fresh filled order receipt",
                            "native report receipt private fill: PASS"):
                assert result.stdout.count(witness) == 1, witness
            assert "Fixture Trader entered ReqOrderInsert" not in result.stdout
            assert "Fixture Trader entered ReqOrderAction" not in result.stdout
            assert "ERROR: unexpected receipt query sequence" not in result.stdout
            if args.receipt_fill:
                return
        # Separate processes/markers keep same-day and cross-day native evidence independent.
        for case in (() if args.settlement_cents or args.multi_cancel or args.on_demand_rates or args.modify_denied or args.cancel_denied or args.command_races or args.working_recovery else ("same", "next", "explicit", "partial", "full")):
            next_day = case == "next"
            explicit = case in ("explicit", "partial", "full")
            lifecycle_env = env.copy()
            lifecycle_env["CTP_FIXTURE_SEND_SCENARIO"] = "lifecycle"
            lifecycle_env["CTP_FIXTURE_DISCONNECT_FILE"] = str(Path(directory) / f"cut-{case}")
            lifecycle_env["CTP_FIXTURE_LIFECYCLE_PHASE_FILE"] = str(Path(directory) / f"phase-{case}")
            if explicit:
                lifecycle_env["CTP_FIXTURE_EXPLICIT_RECONCILIATION"] = case
            if next_day:
                lifecycle_env["CTP_FIXTURE_LIFECYCLE_NEXT_DAY"] = "1"
                lifecycle_env["CTP_FIXTURE_IDLE_ACCOUNT_FILE"] = str(Path(directory) / "idle-account-next")
            result = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "execution::tests::native_trader_lifecycle_generation",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=lifecycle_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, case
            assert "1 passed; 0 failed" in result.stdout
            assert result.stdout.count("Fixture Trader authenticated") == 2
            assert result.stdout.count("Fixture Trader released") == 2
            assert result.stdout.count("Fixture Trader emitted late callbacks") == (1 if explicit else 2)
            assert "Fixture Trader received one order insert" not in result.stdout
            assert "Fixture Trader received one order action" not in result.stdout
            if explicit:
                assert "explicit Core reconciliation after active disconnect: PASS" in result.stdout
                assert result.stdout.count("Fixture Trader order query completed") == (3 if case == "explicit" else 5)
                if case != "explicit":
                    assert f"{case} gap fee gate and covered replay: PASS" in result.stdout
                continue
            assert f"native Trader lifecycle generation {'20261202' if next_day else '20261201'}: PASS" in result.stdout
            if next_day:
                assert "native Trader idle account observation: PASS" in result.stdout
            else:
                assert "native Trader idle account observation: PASS" not in result.stdout

        if args.lifecycle_only:
            return

        # Native SDK callback, selector and revision diagnostics; no file ledger.
        for scenario in (() if args.settlement_cents or args.multi_cancel or args.on_demand_rates or args.modify_denied or args.cancel_denied or args.command_races or args.working_recovery else ("success", "insert-error", "insert-rejected", "insert-unknown-no-reply",
                         "insert-unknown-accepted", "cancel-unknown", "cancel-error", "insert-conflicting-reply",
                         "insert-accepted-no-response")):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            result = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "execution::tests::native_protocol::native_fixture_protocol",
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
            assert f"native fixture protocol: {scenario} PASS" in result.stdout, scenario

        # Standard public LiveNode lifecycle: same compiled SDK, no identity files.
        scenarios = ((("r1-fill", "rates"), ("commission-empty", "rates-missing"), ("commission-empty", "rates")) if args.on_demand_rates else
            (("batch-cancel", ""), ("cancel-all", "")) if args.multi_cancel else
            (("modify-denied", ""), ("batch-modify-denied", "")) if args.modify_denied else
            (("cancel-denied", ""), ("batch-cancel-denied", "")) if args.cancel_denied else
            (("batch-cancel-rejected", ""), ("batch-cancel-late", "")) if args.command_races else
            (("r3-working", ""), ("r3-close-working", ""), ("r3-recovered-close-fill", ""), ("r3-close-offset-conflict", ""), ("r4-prior-active-conflict", ""), ("r4-prior-active-observe", ""), ("r3-physical-refresh", "")) if args.working_recovery else
            (("r1-partial", "unknown"), ("r1-fill", "settlement-cents"), ("r1-fill", "settlement-rates"), ("public-rates", "settlement-rates"), ("public-mass", "settlement-rates"), ("commission-bootstrap-empty", "rates")) if args.settlement_cents else (
            *((scenario, "") for scenario in ("success", "insert-error", "insert-rejected", "insert-unknown-no-reply",
                         "insert-unknown-accepted", "insert-accepted-no-response", "insert-unknown-query", "insert-conflicting-reply", "cancel-error", "cancel-unknown", "cancel-retry", "external-cancel-retry", "r1-fill", "r1-partial", "r1-query", "r1-query-canceled", "r2-close-yesterday-empty", "r2-availability", "e2-split-reducing", "e3-split-reducing", "e3-ioc-full", "e3-ioc-partial", "e3-ioc-empty", "e3-fok-full", "e3-fok-empty", "r3-covered", "r3-physical-refresh", "r3-working", "r3-close-working", "r3-recovered-close-fill", "r3-close-offset-conflict", "r4-rollover", "r4-prior-active-conflict", "r4-prior-active-observe", "batch-cancel", "cancel-all", "modify-denied", "batch-modify-denied", "cancel-denied", "batch-cancel-denied", "batch-cancel-rejected", "batch-cancel-late")),
            ("r1-fill", "rates"), ("commission-empty", "rates-missing"), ("commission-empty", "rates"), ("r1-fill", "settlement-cents"), ("r1-fill", "settlement-rates"), ("public-rates", "settlement-rates"), ("public-mass", "settlement-rates"), ("commission-bootstrap-empty", "rates"), ("r1-partial", "unknown"),
        ))
        # Synthetic multiplier/tick/rates, with native wire symbols and canonical IDs.
        for scenario, fee_mode, (market, symbol) in (
            (case, mode, pair) for case, mode in scenarios
            for pair in (markets if case == "public-mass" else markets[:1])
        ):
            env["CTP_FIXTURE_SEND_SCENARIO"] = scenario
            env["CTP_FIXTURE_FEE_MARKET"] = market
            env["CTP_FIXTURE_FEE_SYMBOL"] = symbol
            if scenario in ("public-rates", "public-mass") or (scenario == "r1-fill" and fee_mode in ("rates", "settlement-rates")):
                env["CTP_FIXTURE_LOGIN_DAY"] = time.strftime("%Y%m%d", time.gmtime(time.time() + 8 * 3600))
            else:
                env.pop("CTP_FIXTURE_LOGIN_DAY", None)
            if scenario in ("public-rates", "public-mass"):
                env["CTP_FIXTURE_PRIVATE_TRADE_FILE"] = str(Path(directory) / "public-trade")
            else:
                env.pop("CTP_FIXTURE_PRIVATE_TRADE_FILE", None)
            if scenario == "r3-recovered-close-fill":
                marker = Path(directory) / "recovered-close-fill"
                marker.unlink(missing_ok=True)
                env["CTP_FIXTURE_PRIVATE_TRADE_FILE"] = str(marker)
            if fee_mode:
                env["CTP_FIXTURE_FEE_MODE"] = fee_mode
            else:
                env.pop("CTP_FIXTURE_FEE_MODE", None)
            if scenario in ("r1-query", "r1-query-canceled", "insert-unknown-query"):
                env["CTP_FIXTURE_SCOPED_ORDER_QUERY"] = "1"
            else:
                env.pop("CTP_FIXTURE_SCOPED_ORDER_QUERY", None)
            print(f"standard fixture {scenario}, market={market}, fee mode={fee_mode or 'oracle'}", flush=True)
            # Fee-source evidence is an explicit Info assertion in these cases.
            # Keep it in the captured child output; test.sh filters the console.
            child_env = dict(env, NAUTILUS_LOG="stdout=Info;is_colored=false") if scenario in ("public-rates", "public-mass") else env
            result = subprocess.run(
                ["cargo", "test", "--locked", "--lib", "execution::tests::standard_execution::native_live_node_orders",
                 "--", "--exact", "--ignored", "--nocapture"],
                env=child_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, check=False,
            )
            print(result.stdout, flush=True)
            assert result.returncode == 0, (scenario, result.returncode)
            assert "1 passed; 0 failed" in result.stdout, scenario
            inserts = 0 if scenario in ("commission-bootstrap-empty", "batch-cancel-rejected", "batch-cancel-late", "commission-empty", "public-rates", "public-mass", "r3-working", "r3-close-working", "r3-recovered-close-fill", "r3-close-offset-conflict", "r4-prior-active-conflict", "r4-prior-active-observe", "external-cancel-retry", "batch-cancel", "cancel-all", "modify-denied", "batch-modify-denied", "cancel-denied", "batch-cancel-denied") else 2 if scenario in ("r1-fill", "r2-availability", "e2-split-reducing", "e3-split-reducing") else 1
            assert result.stdout.count("Fixture Trader received one order insert") == inserts, scenario
            actions = 2 if scenario in ("cancel-retry", "external-cancel-retry", "batch-cancel", "cancel-all", "batch-cancel-rejected", "batch-cancel-late") else 1 if scenario in ("success", "cancel-error", "cancel-unknown", "r1-partial",
                                        "insert-unknown-accepted", "insert-accepted-no-response", "insert-unknown-query", "r3-working", "r3-close-working") else 0
            assert result.stdout.count("Fixture Trader received one order action") == actions, scenario
            if scenario in ("modify-denied", "batch-modify-denied", "cancel-denied", "batch-cancel-denied"):
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0, scenario
            if scenario in ("cancel-unknown", "insert-conflicting-reply"):
                # Count entry before the native fixture's validation guards:
                # a duplicate attempted send must fail even if rejected by the fixture.
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 1, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == actions, scenario
            if scenario in ("batch-cancel", "cancel-all", "batch-cancel-rejected", "batch-cancel-late"):
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 2, scenario
                assert result.stdout.count("Fixture Trader multi cancellation target 0") == 1, scenario
                assert result.stdout.count("Fixture Trader multi cancellation target 1") == 1, scenario
                assert "ERROR: invalid or duplicate multi cancellation selector" not in result.stdout, scenario
            if scenario == "cancel-unknown":
                assert "Fixture Trader account observed after ambiguous action" in result.stdout, scenario
            if scenario in ("cancel-retry", "external-cancel-retry"):
                assert result.stdout.count("Fixture Trader replayed first cancel rejection during second action") == 1, scenario
            if scenario == "insert-unknown-query":
                assert result.stdout.count("Fixture Trader resolved pending query by original native selector") == 1, scenario
            assert result.stdout.count("Fixture Trader released") == 1, scenario
            if scenario in ("r1-query", "r1-query-canceled"):
                assert result.stdout.count("Fixture Trader received scoped query for accepted order") == 1, scenario
            if scenario.startswith(("e3-ioc-", "e3-fok-")):
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 1
                assert result.stdout.count("Fixture Trader native immediate limit outcome") == 1
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0
            if scenario in ("e2-split-reducing", "e3-split-reducing"):
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 2
                assert result.stdout.count("Fixture Trader reducing CloseToday") == 1
                assert result.stdout.count("Fixture Trader reducing CloseYesterday") == 1
                assert "Strategy observed two independent reducing closes and flat inventory" in result.stdout
            if scenario in ("r2-availability", "r3-physical-refresh"):
                assert "Strategy observed Core-cached native close availability and flat inventory" in result.stdout, scenario
            if scenario == "r3-physical-refresh":
                assert result.stdout.count("Fixture Trader initial physical freeze mismatch") == 1, scenario
                assert result.stdout.count("Fixture Trader independently refreshed physical freeze") == 1, scenario
                assert result.stdout.count("Fixture Trader physical scenario trade history query") == 1, scenario
                assert "ERROR: physical refresh must not query opening lot history" not in result.stdout, scenario
                assert "ERROR: close reached SDK before physical revalidation" not in result.stdout, scenario
            if scenario == "r2-close-yesterday-empty":
                assert "ERROR: yesterday close reached native SDK" not in result.stdout, scenario
            if scenario in ("r1-fill", "r3-covered", "r4-rollover"):
                assert result.stdout.count("Fixture Trader final funds report") >= 1, scenario
            if scenario == "r4-rollover":
                assert result.stdout.count("Fixture Trader received next-day CloseYesterday") == 1, scenario
            if scenario == "r3-covered":
                assert result.stdout.count("Fixture Trader replayed covered historical trade") == 1, scenario
            if scenario in ("r4-prior-active-observe", "r4-prior-active-conflict"):
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert "Fixture Trader entered ReqOrderInsert" not in result.stdout, scenario
                assert "Fixture Trader entered ReqOrderAction" not in result.stdout, scenario
                if scenario == "r4-prior-active-observe":
                    assert "Fixture Trader observed independent current-day order" in result.stdout
                    assert "remains unresolved outside current-day report coverage" in result.stdout
            if scenario in ("r3-close-working", "r3-close-offset-conflict"):
                assert "ERROR: recovered working-close scenario received an insert" not in result.stdout
            if scenario == "r3-close-working":
                assert "Strategy observed recovered reservation released exactly once" in result.stdout
            if scenario == "r3-recovered-close-fill":
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0, scenario
                assert result.stdout.count("Fixture Trader recovered close filled with duplicate and covered history") == 1, scenario
                assert "Fixture Trader final funds report" in result.stdout, scenario
            if scenario in ("public-rates", "public-mass"):
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0, scenario
                assert result.stdout.count("commission_source=calculated_from_rate rate_received_at_ns=") == 2, scenario
            if scenario == "batch-cancel-rejected":
                assert result.stdout.count("Fixture Trader duplicate first batch rejection during second action") == 1, scenario
            if scenario == "batch-cancel-late":
                assert result.stdout.count("Fixture Trader late first batch cancellation during second action") == 1, scenario
            if fee_mode in ("rates", "settlement-rates"):
                assert "ERROR: on-demand commission entered broker params query" not in result.stdout, scenario
                assert "ERROR: on-demand commission entered margin query" not in result.stdout, scenario
                assert "Fixture Trader rate query broker params completed" not in result.stdout, scenario
                assert "Fixture Trader rate query margin completed" not in result.stdout, scenario
            if scenario == "commission-bootstrap-empty":
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader commission query completed empty") == 1, scenario
                assert result.stdout.count("Fixture Trader rate query commission completed") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0, scenario
            elif scenario == "commission-empty":
                assert result.stdout.count("Fixture Trader authenticated") == 1, scenario
                assert result.stdout.count("Fixture Trader entered ReqQryInstrumentCommissionRate") == (1 if fee_mode == "rates" else 0), scenario
                assert result.stdout.splitlines().count("Fixture Trader entered ReqQryInstrument") == (1 if fee_mode == "rates" else 0), scenario
                assert result.stdout.count("Fixture Trader commission query completed empty") == (1 if fee_mode == "rates" else 0), scenario
                assert result.stdout.count("Fixture Trader rate query commission completed") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 0, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 0, scenario
                assert "ERROR: on-demand commission entered broker params query" not in result.stdout, scenario
                assert "ERROR: on-demand commission entered margin query" not in result.stdout, scenario
            elif fee_mode in ("rates", "settlement-rates"):
                assert result.stdout.count("Fixture Trader entered ReqQryInstrumentCommissionRate") == 1, scenario
                assert result.stdout.count("Fixture Trader rate query commission completed") == 1, scenario
                if scenario == "r1-fill":
                    assert result.stdout.splitlines().count("Fixture Trader entered ReqQryInstrument") == 1, scenario
                    assert result.stdout.index("Fixture Trader rate query commission completed") < result.stdout.index("Fixture Trader entered ReqOrderInsert"), scenario
            if fee_mode == "unknown":
                assert "Unpriced local execution left pending for authoritative reconciliation" in result.stdout, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderInsert") == 1, scenario
                assert result.stdout.count("Fixture Trader entered ReqOrderAction") == 1, scenario
            assert f"standard LiveNode execution: {scenario} PASS" in result.stdout, scenario


if __name__ == "__main__":
    main()
