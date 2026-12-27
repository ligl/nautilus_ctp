"""Offline acceptance-verifier tests; no CTP SDK or accounts."""
import importlib.util
import json
from pathlib import Path
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "front_faults", Path(__file__).with_name("ctp-front-faults.py"))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

SYMBOL = "rb2701-XSGE.CTP"


def md(kind, index, extra=""):
    return f"CTP MD {kind} for CTP: front_index={index} {extra}"


ACK = f"CTP MD subscription confirmed for {SYMBOL}: true"
QUOTE = f"{SYMBOL} bid=3100 ask=3101 event_ns=100"


class TestFailoverEvidence(unittest.TestCase):
    def startup(self):
        return [md("front attempt", 0), md("connection failed", 0, "action=TryNextFront"),
                md("front attempt", 1), md("login confirmed", 1), ACK, QUOTE,
                md("session released", 1)]

    def runtime(self):
        return [md("front attempt", 0), md("login confirmed", 0), ACK, QUOTE,
                "CTP socket ctp-md Disconnected", md("session released", 0),
                md("session lost", 0, "action=TryNextFront"), md("front attempt", 1),
                md("login confirmed", 1), md("login recovered", 1), ACK,
                "CTP socket ctp-md Connected", QUOTE, md("session released", 1)]

    def test_startup_and_runtime(self):
        probe.verify_md_failover("md-failover-startup", self.startup(), SYMBOL)
        probe.verify_md_failover("md-failover-runtime", self.runtime(), SYMBOL)

    def test_silent_primary_requires_login_timeout(self):
        lines = [line.replace("action=TryNextFront", "action=TryNextFront: CTP MD login response timed out")
                 for line in self.startup()]
        probe.verify_md_failover("md-failover-login-timeout", lines, SYMBOL)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-login-timeout", self.startup(), SYMBOL)

    def test_bootstrap_timeout_records_actual_phase(self):
        for phrase, phase in (
            ("CTP MD front connection timed out", "front_connect"),
            ("CTP MD login response timed out", "login_response"),
        ):
            lines = [line.replace("action=TryNextFront", "action=TryNextFront: " + phrase)
                     for line in self.startup()]
            result = probe.verify_md_failover(probe.MD_BOOTSTRAP_TIMEOUT_CASE, lines, SYMBOL)
            self.assertEqual(result["bootstrap_timeout_phase"], phase)
            if phase == "front_connect":
                with self.assertRaises(AssertionError):
                    probe.verify_md_failover("md-failover-login-timeout", lines, SYMBOL)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover(probe.MD_BOOTSTRAP_TIMEOUT_CASE, self.startup(), SYMBOL)

    def test_soak_budget_scales_with_backoff(self):
        self.assertEqual(probe.soak_backoff_seconds(2), 3)
        self.assertEqual(probe.soak_backoff_seconds(6), 61)
        self.assertEqual(probe.soak_backoff_seconds(12), 241)
        self.assertGreater(probe.default_soak_observe_secs(12), 241)
        self.assertGreater(probe.default_soak_observe_secs(24),
                           probe.default_soak_observe_secs(12))

    def test_login_fixture_requires_actual_suppressed_request_and_release(self):
        lines = [line.replace("action=TryNextFront", "action=TryNextFront: CTP MD login response timed out")
                 for line in self.startup()]
        lines += ["Fixture MD login request accepted without reply",
                  "Fixture MD silent session released",
                  "CTP MD native shutdown confirmed for CTP", "Event loop stopped"]
        probe.verify_md_login_fixture(lines, SYMBOL)
        for marker in ("Fixture MD login request accepted without reply",
                       "Fixture MD silent session released"):
            with self.assertRaises(AssertionError):
                probe.verify_md_login_fixture([line for line in lines if line != marker], SYMBOL)

    def test_projection_fixture_requires_delta_rebuild_and_exact_trade_sequence(self):
        base = int(probe.datetime.fromisoformat("2026-11-30T21:01:00+08:00").timestamp()) * 10**9
        lines = [line for line in self.runtime() if line != QUOTE]
        lines += ["CTP MD native shutdown confirmed for CTP", "Event loop stopped",
                  "PROBE fixture_primary_cut", f"CTP delta cache matched {SYMBOL}"]
        for offset, volume in zip([0,1,2,1,3,4,5,5], [100,105,110,108,130,133,138,138]):
            at = base + offset * 10**9 + (125_000_000 if volume == 108 else 0)
            lines.append(f"CTP raw {SYMBOL} volume={volume} last=Some(3100) event_ns=Some({at})")
        for offset, volume in enumerate([100, 105, 110, 130, 133, 138]):
            at = base + offset * 10**9
            lines += [f"{SYMBOL} bid=3100 ask=3101 event_ns={at}",
                      f"CTP book {SYMBOL} bids=[] asks=[] event_ns={at}",
                      f"CTP deltas {SYMBOL} event_ns={at} clear={int(offset in (0,3))} bid=3100 ask=3101 bid_size={volume} ask_size=3"]
        for offset, size in [(1,5), (2,5), (4,3), (5,5)]:
            lines.append(f"CTP trade {SYMBOL} trade_id=t{offset} price=3100 size={size} event_ns={base+offset*10**9}")
        result = probe.verify_md_projection_fixture(lines, SYMBOL)
        self.assertEqual(result["clear_batches"], 2)
        for bad in [
            [line.replace("clear=1 bid=3100 ask=3101 bid_size=130", "clear=0 bid=3100 ask=3101 bid_size=130") for line in lines],
            [line.replace("size=3 event_ns=", "size=23 event_ns=") for line in lines],
            [line for line in lines if not line.startswith("CTP delta cache matched ")],
        ]:
            with self.assertRaises(AssertionError):
                probe.verify_md_projection_fixture(bad, SYMBOL)

    def test_raw_callback_witness_requires_one_ordered_actor_tick_per_input(self):
        source_ns = int(probe.datetime.fromisoformat("2026-11-30T21:01:00+08:00").timestamp()) * 10**9
        native = {"sdk_instrument_id": "rb2701", "exchange_instrument_id": "rb2701 ",
                  "exchange_id": "", "trading_day": "20261201", "action_day": "20261130",
                  "update_time": "21:01:00", "update_millis": 125, "volume": 100,
                  "close_price": 1.7976931348623157e308, "settlement_price": "NaN",
                  "asks": [{"price": 3101, "volume": 3}]}
        actor = dict(native, instrument_id=SYMBOL, exchange_instrument_id="rb2701",
                     settlement_price=None, exchange_timestamp=source_ns + 125_000_000)
        callbacks, ticks = [], []
        for generation, sequence, volume in ((0, 1, 100), (0, 2, 100), (1, 1, 125)):
            before = source_ns + generation * 10 + sequence
            callbacks.append("Fixture MD callback " + json.dumps({
                "generation": generation, "sequence": sequence, "before_callback_ns": before,
                "wire": dict(native, volume=volume)}))
            ticks.append(f"CTP probe raw callback actor_ns={before + 2} " +
                         json.dumps(dict(actor, volume=volume, ts_init=before + 1)))
        self.assertEqual(probe.verify_md_raw_callbacks(callbacks + ticks, SYMBOL, (2, 1)),
                         {"callback_rows": 3, "actor_raw_rows": 3, "raw_rows_by_generation": [2, 1]})
        for bad in (ticks[1:], ticks + ticks[-1:], ticks[::-1],
                    [ticks[0].replace('"settlement_price": null', '"settlement_price": 0'), *ticks[1:]],
                    [ticks[0].replace('"ts_init": ' + str(source_ns + 2),
                                      '"ts_init": ' + str(source_ns)), *ticks[1:]]):
            with self.assertRaises(AssertionError):
                probe.verify_md_raw_callbacks(callbacks + bad, SYMBOL, (2, 1))

    def test_live_fixture_requires_wall_clock_bar_and_reset(self):
        base = 1800000000000000000
        lines = [
            md("front attempt", 0), md("login confirmed", 0), ACK,
            md("session released", 0), md("session lost", 0, "uptime_ms=50000 action=TryNextFront"),
            "CTP MD reconnect backoff for CTP: front_index=1 delay_ms=1100",
            md("front attempt", 1), md("login confirmed", 1), md("login recovered", 1), ACK,
            md("session released", 1), md("session lost", 1, "uptime_ms=118000 action=TryNextFront"),
            "CTP MD reconnect backoff for CTP: front_index=0 delay_ms=1200",
            md("front attempt", 0), md("login confirmed", 0), md("login recovered", 0), ACK,
            md("session released", 0), "CTP MD native shutdown confirmed for CTP", "Event loop stopped",
            "PROBE fixture_primary_cut", "PROBE fixture_backup_cut", f"CTP delta cache matched {SYMBOL}",
        ]
        for offset, volume in zip([-1,0,1,2,1,3,4,5,5,63,125], [0,100,105,110,108,130,133,138,138,140,150]):
            at = base + offset * 10**9 + (125_000_000 if volume == 108 else 0)
            lines.append(f"CTP raw {SYMBOL} volume={volume} last=Some(3100) event_ns=Some({at})")
        for index, (offset, volume) in enumerate(zip([-1,0,1,2,3,4,5,63,125], [0,100,105,110,130,133,138,140,150])):
            at = base + offset * 10**9
            lines += [f"{SYMBOL} bid=3100 ask=3101 event_ns={at}",
                      f"CTP book {SYMBOL} bids=[] asks=[] event_ns={at}",
                      f"CTP deltas {SYMBOL} event_ns={at} clear={int(index in (0,4,8))} bid=3100 ask=3101 bid_size={volume+1} ask_size=3"]
        for offset, size in zip([0,1,2,4,5,63], [100,5,5,3,5,2]):
            lines.append(f"CTP trade {SYMBOL} trade_id=t{offset} price=3100 size={size} event_ns={base+offset*10**9}")
        kind = f"{SYMBOL}-1-MINUTE-LAST-EXTERNAL"
        lines += [f"CTP bar {kind} event_ns={base+120*10**9} open=3100 high=3100 low=3100 close=3100 volume=2",
                  f"CTP probe bar publication {kind} event_ns={base+120*10**9} init_ns={base+122*10**9}"]
        result = probe.verify_md_projection_fixture(lines, SYMBOL, base)
        self.assertEqual(result["backoff_ms"], [1100,1200])
        for bad in [
            lines + ["Client command failed: Unsubscribe CTP unreleased [Quotes]"],
            [line.replace("delay_ms=1200", "delay_ms=2200") for line in lines],
            [line.replace("uptime_ms=118000", "uptime_ms=29999") for line in lines],
            [line.replace(f"init_ns={base+122*10**9}", f"init_ns={base+121*10**9}") for line in lines],
            lines + [f"CTP bar {SYMBOL}-5-MINUTE-LAST-EXTERNAL event_ns={base+120*10**9} open=3100 high=3100 low=3100 close=3100 volume=2"],
        ]:
            with self.assertRaises(AssertionError):
                probe.verify_md_projection_fixture(bad, SYMBOL, base)

    def test_delivery_statistics_preserve_negative_and_distinct_clocks(self):
        lines = [
            "CTP probe delivery raw event_ns=100 init_ns=90 actor_ns=110",
            "CTP probe delivery raw event_ns=200 init_ns=230 actor_ns=250",
            "CTP probe delivery bar event_ns=300 init_ns=400 actor_ns=399",
        ]
        result = probe.summarize_delivery(lines, {"raw": 2, "bar": 1})
        self.assertEqual(result["raw"]["source_to_init"]["min_ns"], -10)
        self.assertEqual(result["raw"]["source_to_init"]["negative"], 1)
        self.assertEqual(result["raw"]["init_to_actor"]["max_ns"], 20)
        self.assertEqual(result["bar"]["init_to_actor"]["negative"], 1)
        with self.assertRaises(AssertionError):
            probe.summarize_delivery(lines[:-1], {"raw": 2, "bar": 1})

    def test_fixture_requires_official_ctp_header(self):
        probe.require_ctp_header("virtual void SubscribePrivateTopic(int type, int seq)")
        with self.assertRaises(ValueError):
            probe.require_ctp_header("virtual void SubscribePrivateTopic(int type)")
        with self.assertRaises(ValueError):
            probe.require_ctp_header("")

    def test_simnow_profiles_are_explicit_and_use_shared_sdk(self):
        sdk = '[sdk]\nmd_library = "fixture-md.so"\ntrader_library = "fixture-trader.so"\n'
        credentials = (
            '[credentials]\nbroker_id = "fixture"\nuser_id = "fixture"\n'
            'password = "fixture"\napp_id = "fixture"\nauth_code = "fixture"\n'
        )
        for environment, port, mode in (
            ("simnow-simulation", 1, False), ("simnow-7x24", 2, True),
        ):
            with self.subTest(environment=environment):
                profile = (
                    '[connection]\n'
                    f'md_front = "tcp://127.0.0.1:{port}"\n'
                    f'production_mode = {str(mode).lower()}\n'
                    + credentials
                )
                files = {
                    Path("config/test-environments") / f"{environment}.local.toml": profile,
                    Path("config/test-environments/simnow.example.toml"): sdk,
                }
                with mock.patch.object(probe, "clean_environment", return_value={}), \
                     mock.patch.object(Path, "read_text", autospec=True, side_effect=files.__getitem__):
                    env, front = probe.config(environment)
                self.assertEqual(front["md_front"], f"tcp://127.0.0.1:{port}")
                self.assertEqual(env["CTP_PRODUCTION_MODE"], str(mode).lower())
                self.assertEqual(env["CTP_MD_LIBRARY"], "fixture-md.so")
                self.assertEqual(env["CTP_TRADER_LIBRARY"], "fixture-trader.so")
                self.assertNotIn("CTP_TEST_MARKET_DATA_MODE", env)

    def test_simnow_profile_never_implicitly_selects_a_front(self):
        with mock.patch.object(Path, "read_text") as read:
            for environment in (None, "", "simnow"):
                with self.subTest(environment=environment), self.assertRaises(ValueError):
                    probe.config(environment)
            read.assert_not_called()

    def test_all_down_startup_is_bounded(self):
        lines = [md("front attempt", 0), md("connection failed", 0, "action=TryNextFront"),
                 md("front attempt", 1), md("connection failed", 1, "action=TryNextFront")]
        probe.verify_md_failover("md-failover-all-down-startup", lines, SYMBOL)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-all-down-startup",
                                     lines + [md("front attempt", 0)], SYMBOL)

    def test_all_down_recovery_requires_paced_next_sweep(self):
        from datetime import datetime, timedelta, timezone
        rows = self.runtime()
        insert = rows.index(md("front attempt", 1)) + 1
        rows[insert:insert] = [
            md("connection failed", 1, "action=TryNextFront"),
            md("front attempt", 0), md("connection failed", 0, "action=TryNextFront"),
            md("front attempt", 1),
        ]
        def stamp(step):
            start = datetime(2026, 12, 8, tzinfo=timezone.utc)
            return [(start + timedelta(seconds=i * step)).isoformat() + " " + row
                    if row.startswith("CTP MD ") else row for i, row in enumerate(rows)]
        result = probe.verify_md_failover("md-failover-all-down-recover", stamp(2), SYMBOL)
        self.assertEqual(result["inter_round_backoff_seconds"], 2.0)
        # Nautilus emits ANSI SGR around its ISO timestamp even with the
        # requested plain output configuration in the native test.
        colored = [("\x1b[1m" + row.split(" ", 1)[0] + "\x1b[0m " +
                    "\x1b[32m" + row.split(" ", 1)[1] + "\x1b[0m")
                   if "CTP MD " in row else row for row in stamp(2)]
        self.assertEqual(probe.verify_md_failover("md-failover-all-down-recover",
                                                 colored, SYMBOL), result)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-all-down-recover", stamp(0.1), SYMBOL)

    def test_shutdown_requires_cleanup_and_correct_phase(self):
        rows = self.runtime()
        lost = rows.index(md("session lost", 0, "action=TryNextFront"))
        prefix = rows[:lost + 1]
        prefix += ["CTP MD reconnect backoff for CTP: front_index=1 delay_ms=1000"]
        stopped = ["CTP probe stop signal received", "CTP MD native shutdown confirmed for CTP",
                   "Event loop stopped"]
        probe.verify_md_failover("md-failover-shutdown-backoff", prefix + stopped, SYMBOL)
        connecting = prefix + [md("front attempt", 1), "CTP MD reconnect cancelled for CTP"] + stopped
        probe.verify_md_failover("md-failover-shutdown-connect", connecting, SYMBOL)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-shutdown-backoff", connecting, SYMBOL)
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-shutdown-connect",
                                     connecting[:-2] + connecting[-1:], SYMBOL)

    def test_soak_requires_exact_generations_and_unique_flow_dirs(self):
        rows, checkpoints = [], []
        for i in range(3):
            index = i % 2
            rows.extend([md("front attempt", index), md("login confirmed", index)])
            if i:
                rows.extend([md("login recovered", index), "CTP socket ctp-md Connected"])
            event, receipt = 100, 1000 + 100 * i
            rows.extend([ACK, QUOTE, *[
                f"CTP probe receipt {kind} {SYMBOL} event_ns={event} init_ns={receipt}"
                for kind in ("raw", "quote", "book")
            ], md("session released", index)])
            if i < 2:
                rows.extend(["CTP socket ctp-md Disconnected",
                             md("session lost", index, "action=TryNextFront")])
            checkpoints.append({"generation": i, "front": index,
                                "data": ["book", "quote", "raw"],
                                "subscription_acks": i + 1, "quote_event_ns": event,
                                "snapshot_init_ns": receipt, "relay_forward_started_ns": receipt - 50,
                                "forwarded": [(i + 2) // 2, (i + 1) // 2],
                                "resources": {"threads": 6, "fds": 12, "socket_fds": 1,
                                              "rss_kib": 1000, "hwm_kib": 1100,
                                              "md_flow_dirs": [f"nautilus-ctp-md-{i}"]}})
        rows += ["CTP probe stop signal received", "CTP MD native shutdown confirmed for CTP",
                 "Event loop stopped"]
        result = probe.verify_md_soak(rows, SYMBOL, 2, checkpoints, [])
        self.assertEqual(result["resources"]["threads"]["series"], [6, 6, 6])
        self.assertEqual(result["source_time_advances"], 0)
        self.assertEqual(result["source_time_equal_transitions"], 2)
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(rows, SYMBOL, 2, checkpoints, ["leftover"])
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(rows + [md("front attempt", 0)], SYMBOL, 2, checkpoints, [])
        bad_acks = rows.copy()
        bad_acks.remove(ACK)
        bad_acks.insert(bad_acks.index(ACK), ACK)
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(bad_acks, SYMBOL, 2, checkpoints, [])
        checkpoints[2]["snapshot_init_ns"] = checkpoints[1]["snapshot_init_ns"]
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(rows, SYMBOL, 2, checkpoints, [])
        checkpoints[2]["snapshot_init_ns"] = 1200
        missing_book = [line for line in rows if "receipt book" not in line or "init_ns=1200" not in line]
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(missing_book, SYMBOL, 2, checkpoints, [])
        checkpoints[2]["quote_event_ns"] = 99
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(rows, SYMBOL, 2, checkpoints, [])
        checkpoints[2]["quote_event_ns"] = 100
        checkpoints[2]["resources"]["md_flow_dirs"] = checkpoints[0]["resources"]["md_flow_dirs"]
        with self.assertRaises(AssertionError):
            probe.verify_md_soak(rows, SYMBOL, 2, checkpoints, [])

    def test_soak_receipt_correlation_rejects_old_and_mixed_frames(self):
        frames = {}
        for kind, init in (("raw", 1000), ("quote", 1001), ("book", 1001)):
            probe.remember_soak_receipt(frames, (kind, 100, init), 1000, 999)
        self.assertNotIn({"raw", "quote", "book"}, frames.values())
        probe.remember_soak_receipt(frames, ("raw", 100, 1001), 1000, 999)
        self.assertEqual(frames[100, 1001], {"raw", "quote", "book"})
        probe.remember_soak_receipt(frames, ("book", 100, 999), 1000, 998)
        self.assertNotIn((100, 999), frames)
        self.assertEqual(probe.soak_receipt(
            f"CTP probe receipt quote {SYMBOL} event_ns=100 init_ns=1001", SYMBOL),
            ("quote", 100, 1001))

    def test_release_must_precede_next_attempt(self):
        lines = self.runtime()
        lines.remove(md("session released", 0))
        lines.insert(-1, md("session released", 0))
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-runtime", lines, SYMBOL)

    def test_no_failback_or_wrong_classification(self):
        lines = self.startup()
        lines.insert(-1, md("front attempt", 0))
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-startup", lines, SYMBOL)
        lines = [line.replace("TryNextFront", "RetryCurrent") for line in self.startup()]
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-startup", lines, SYMBOL)

    def test_regressed_quote(self):
        lines = self.runtime()
        lines.insert(-1, QUOTE.replace("100", "99"))
        with self.assertRaises(AssertionError):
            probe.verify_md_failover("md-failover-runtime", lines, SYMBOL)


if __name__ == "__main__":
    unittest.main()
