import csv
import json
import tempfile
import unittest
from unittest.mock import Mock, patch
from types import SimpleNamespace
from collections import Counter
from datetime import date
from pathlib import Path

import goldminer_tool as gm


class GoldminerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.calendar = gm.plans()
        cls.index = gm.civil_index(cls.calendar)

    def test_friday_night_and_close(self):
        day = date(2026, 12, 14)
        self.assertEqual(gm.classify(gm.stamp("2026-12-11 20:59:00.500"), self.index, None),
                         (day, "auction_matching"))
        self.assertEqual(gm.classify(gm.stamp("2026-12-14 15:00:00.500"), self.index, day),
                         (day, "close_endpoint"))
        self.assertEqual(gm.classify(gm.stamp("2026-12-14 15:15:00"), self.index, day),
                         (day, "off_session"))
        with self.assertRaises(ValueError):
            gm.classify(gm.stamp("2026-12-12 12:00:00"), self.index, day)

    def test_discover_completed_instrument_query(self):
        row = {"kind": "instrument", "domain": "Trader", "request_id": 7,
               "connection": "primary", "is_last": True, "error_id": 0,
               "data": {"InstrumentID": "rb2701", "ExchangeID": "SHFE",
                        "ProductID": "rb", "ProductClass": "1", "DeliveryYear": 2027,
                        "DeliveryMonth": 1, "OpenDate": "20260116", "ExpireDate": "20270115",
                        "PriceTick": "1", "VolumeMultiple": 10}}
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            bad = root / "incomplete.jsonl"
            bad.write_text(json.dumps(dict(row, is_last=False)) + "\n")
            with self.assertRaisesRegex(ValueError, "no successful"):
                gm.resolve_instrument("SHFE.rb2701", roots=[root])
            good = root / "events.jsonl"
            good.write_text(json.dumps(row) + "\n")
            self.assertEqual(gm.resolve_instrument("SHFE.rb2701", roots=[root]), good)
            self.assertEqual(gm.resolve_instrument("SHFE.rb2701", str(good)), good)
            other = root / "conflict.jsonl"
            other.write_text(json.dumps(dict(row, data=dict(row["data"], VolumeMultiple=20))) + "\n")
            with self.assertRaisesRegex(ValueError, "conflicting"):
                gm.resolve_instrument("SHFE.rb2701", roots=[root])

    def test_wh6_root_discovery(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.assertIsNone(gm.resolve_wh6_root(search_roots=[root]))
            a = root / "first"
            (a / "Data").mkdir(parents=True)
            self.assertIsNone(gm.resolve_wh6_root(search_roots=[root]))
            (a / "WHData/CodeTable").mkdir(parents=True)
            self.assertEqual(gm.resolve_wh6_root(search_roots=[root]), a)
            self.assertEqual(gm.resolve_wh6_root(str(a)), a)
            b = root / "second"
            (b / "Data").mkdir(parents=True)
            (b / "WHData/CodeTable").mkdir(parents=True)
            with self.assertRaisesRegex(ValueError, "multiple WH6"):
                gm.resolve_wh6_root(search_roots=[root])

    def test_default_config_path_is_project_local(self):
        self.assertEqual(gm.config_path(), gm.ROOT / "config/goldminer.local.toml")

    def test_init_config_and_permissions(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "goldminer.local.toml"
            with patch.dict(gm.os.environ, {}, clear=True), \
                    patch("builtins.input", return_value="guest:7001"), \
                    patch.object(gm.getpass, "getpass", return_value="test-token"):
                gm.init_config(path)
                self.assertEqual(gm.load_token(path), "test-token")
                self.assertEqual(gm.resolve_serv_addr(config=path), "guest:7001")
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                path.chmod(0o644)
                with self.assertRaisesRegex(ValueError, "owner-only"):
                    gm.load_token(path)

    def test_service_address_precedence_and_missing_config(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(gm.os.environ, {}, clear=True):
            config = Path(folder) / "goldminer.local.toml"
            with self.assertRaisesRegex(ValueError, "configure the Windows GM endpoint"):
                gm.resolve_serv_addr(config=config)
            config.write_text('serv_addr = "192.168.122.10:7001"\ntoken = "test-token"\n')
            config.chmod(0o600)
            self.assertEqual(gm.resolve_serv_addr(config=config), "192.168.122.10:7001")
            with patch.dict(gm.os.environ, {"GM_SERV_ADDR": "guest.local:7002", "GM_TOKEN": "override"}):
                self.assertEqual(gm.resolve_serv_addr(config=config), "guest.local:7002")
                self.assertEqual(gm.resolve_serv_addr("127.0.0.1:7003", config), "127.0.0.1:7003")
                self.assertEqual(gm.load_token(config), "override")
            config.write_text('serv_addr = "guest:7001"\nextra = 1\n')
            with self.assertRaisesRegex(ValueError, "expected serv_addr and token"):
                gm.resolve_serv_addr(config=config)

    def test_invalid_service_address_is_rejected(self):
        for value in ("", "guest", "http://guest:7001", "guest:0", "guest:65536",
                      "guest:abc", "guest:7001/path", "guest:7001\n", 7001):
            with self.subTest(value=value), self.assertRaises(ValueError):
                gm.parse_serv_addr(value)

    def test_remote_terminal_probe_uses_configured_endpoint(self):
        with patch.object(gm.socket, "create_connection") as connect:
            gm.ensure_terminal("guest.local:7002")
            connect.assert_called_once_with(("guest.local", 7002), timeout=3)

    def test_unreachable_terminal_fails_without_launching_process(self):
        with patch.object(gm.socket, "create_connection", side_effect=OSError("refused")), \
                patch.object(gm.subprocess, "Popen") as start:
            with self.assertRaisesRegex(RuntimeError, "GM RPC not reachable at guest:7001"):
                gm.ensure_terminal("guest:7001")
            start.assert_not_called()

    def test_download_sets_remote_address_before_token_and_history(self):
        calls = Mock()
        calls.history.side_effect = RuntimeError("stop after SDK configuration")
        sdk = SimpleNamespace(history=calls.history, set_serv_addr=calls.set_serv_addr,
                              set_token=calls.set_token)
        with tempfile.TemporaryDirectory() as folder, \
                patch.dict(gm.sys.modules, {"gm.api": sdk, "pandas": SimpleNamespace()}), \
                patch.object(gm, "version", return_value="3.0.193"), \
                patch.object(gm, "load_token", return_value="test-token"), \
                patch.object(gm, "ensure_terminal") as probe:
            out = Path(folder) / "download"
            with self.assertRaisesRegex(RuntimeError, "GM download failed"):
                gm.download("SHFE.rb2701", gm.stamp("2026-12-14 09:00:00"),
                            gm.stamp("2026-12-14 09:01:00"), out, "guest:7001")
            probe.assert_called_once_with("guest:7001")
            self.assertEqual([call[0] for call in calls.mock_calls],
                             ["set_serv_addr", "set_token", "history"])
            calls.set_serv_addr.assert_called_once_with("guest:7001")
            self.assertEqual(json.loads((out / "manifest.json").read_text())["status"], "error")

    def test_boundary_overlap_preserves_order_and_multiplicity(self):
        a, b = ("same time", "quote A"), ("same time", "quote B")
        self.assertEqual(gm.boundary_overlap([a, a, b], [a, a, b]), 3)
        for incoming in ([a, b], [b, a, a], [a, a, b, b], [a, a, a]):
            with self.subTest(incoming=incoming), self.assertRaisesRegex(ValueError, "ambiguous"):
                gm.boundary_overlap([a, a, b], incoming)

    def test_download_preserves_same_timestamp_rows(self):
        try:
            import pandas as pd
        except ImportError:
            self.skipTest("online download integration requires pandas")
        symbol = "DCE.m2701"
        def frame(rows):
            return pd.DataFrame({"symbol": symbol,
                                 "created_at": [gm.stamp(t) for t, _ in rows],
                                 "cum_volume": [v for _, v in rows]})
        start = gm.stamp("2026-12-14 11:00:00")
        middle = "2026-12-14 13:00:00"
        end = gm.stamp("2026-12-14 15:00:00")
        left = frame([("2026-12-14 11:00:00", 1), (middle, 2), (middle, 3)])
        right = frame([(middle, 2), (middle, 3),
                       ("2026-12-14 14:00:00", 4), ("2026-12-14 14:00:00", 4)])
        with tempfile.TemporaryDirectory() as folder, \
                patch.object(gm, "version", return_value="3.0.193"), \
                patch.object(gm, "load_token", return_value="test-token"), \
                patch.object(gm, "ensure_terminal"):
            for i, second in enumerate((right, right.iloc[1:])):
                sdk = SimpleNamespace(history=Mock(side_effect=[left, second]),
                                      set_serv_addr=Mock(), set_token=Mock())
                out = Path(folder) / str(i)
                with patch.dict(gm.sys.modules, {"gm.api": sdk}):
                    if i == 0:
                        path = gm.download(symbol, start, end, out, "guest:7001")
                        self.assertEqual(pd.read_csv(path)["cum_volume"].tolist(), [1, 2, 3, 4, 4])
                        self.assertEqual(json.loads((out / "manifest.json").read_text())["repeated_timestamp_rows"], 2)
                    else:
                        with self.assertRaisesRegex(RuntimeError, "GM download failed"):
                            gm.download(symbol, start, end, out, "guest:7001")
                        self.assertFalse((out / "gm_ticks.csv").exists())
                        self.assertEqual(json.loads((out / "manifest.json").read_text())["status"], "error")

    def test_automatic_range_preserves_friday_night(self):
        start, end, first, last = gm.recent_scope(self.calendar, date(2026, 12, 15))
        self.assertEqual((first, last), (date(2026, 12, 10), date(2026, 12, 14)))
        self.assertEqual(start, gm.stamp("2026-12-09 20:55:00"))
        self.assertEqual(end, gm.stamp("2026-12-14 15:30:00"))
        start, end, first, last = gm.recent_scope(self.calendar, date(2026, 12, 15), 1)
        self.assertEqual((first, last), (date(2026, 12, 14), date(2026, 12, 14)))
        self.assertEqual(start, gm.stamp("2026-12-11 20:55:00"))

    def test_automatic_range_excludes_today_and_handles_holidays(self):
        _, _, first, last = gm.recent_scope(self.calendar, date(2026, 12, 14))
        self.assertEqual((first, last), (date(2026, 12, 9), date(2026, 12, 11)))
        start, _, first, last = gm.recent_scope(self.calendar, date(2026, 10, 9), 1)
        self.assertEqual((first, last), (date(2026, 10, 8), date(2026, 10, 8)))
        self.assertEqual(start, gm.stamp("2026-10-08 08:55:00"))
        with self.assertRaisesRegex(ValueError, "insufficient calendar"):
            gm.recent_scope({}, date(2026, 12, 15))
        with self.assertRaisesRegex(ValueError, "1 to 3"):
            gm.recent_scope(self.calendar, date(2026, 12, 15), 5)

    def test_default_evidence_outside_cargo_target(self):
        self.assertEqual(gm.default_out().parent,
                         gm.ROOT / "test_data/local/evidence/validation/goldminer")

    def test_audit_existing_run_reconciles_source_and_diagnostics(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "convert").mkdir()
            (root / "replay").mkdir()
            gm.write_json(root / "run.json", {"symbol": "SHFE.rb2701",
                "start": "2026-12-14T14:59:00+08:00", "end": "2026-12-14T15:30:00+08:00",
                "from_day": "2026-12-14", "through_day": "2026-12-14"})
            events = []
            for clock, millis, volume in [("14:59:59", 500, 10), ("15:00:00", 0, 11),
                                          ("15:15:00", 0, 13)]:
                events.append({"data": {"InstrumentID": "rb2701", "ExchangeID": "SHFE",
                    "TradingDay": "20261214", "ActionDay": "20261214", "UpdateTime": clock,
                    "UpdateMillisec": millis, "Volume": volume, "Turnover": str(volume * 30000),
                    "LastPrice": "3000"}})
            (root / "convert/snapshots.jsonl").write_text("".join(json.dumps(e) + "\n" for e in events))
            (root / "replay/bars.csv").write_text("period_minutes,end_ns,volume\n")
            labels = ("1-MINUTE", "5-MINUTE", "15-MINUTE", "30-MINUTE", "1-HOUR", "1-DAY")
            (root / "replay/replay.log").write_text("".join(
                "BAR_DIAGNOSTICS rb2701-XSGE.CTP-" + label +
                "-LAST-EXTERNAL CtpBarDiagnostics { published_quantity: 0, pending_quantity: 0, late_quantity: 0, unallocated_quantity: 2, invalidated_quantity: 1 }\n"
                for label in labels))
            result = json.loads(gm.audit_run(root).read_text())
            self.assertEqual(result["source_rows"], 3)
            self.assertEqual(result["source_outside_phase_positive_delta"], 2)
            self.assertEqual(result["periods"]["1"]["missing"], 1)
            self.assertEqual(result["periods"]["1"]["diagnostic_total"], 3)
            self.assertEqual(result["periods"]["1"]["source_cumulative_minus_diagnostic_total"], 10)
            self.assertEqual(result["status"], "research_only")

    def test_replay_baseline_exact_ohlcv_and_input_hashes(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            snapshots, instrument = root / "snapshots", root / "instrument"
            snapshots.write_text("source")
            instrument.write_text("definition")
            gm.write_json(root / "provenance.json", {"snapshots_sha256": gm.sha(snapshots),
                                                       "instrument_sha256": gm.sha(instrument)})
            gm.check_baseline_inputs(root, snapshots, instrument)
            snapshots.write_text("different")
            with self.assertRaisesRegex(ValueError, "hashes differ"):
                gm.check_baseline_inputs(root, snapshots, instrument)
            old, new = root / "old.csv", root / "new.csv"
            header = "period_minutes,end_ns,open,high,low,close,volume,ts_init_ns\n"
            old.write_text(header + "1,1000000000,100,100,100,100,2,2000000000\n")
            new.write_text(header + "1,1000000000,100.0,100,100,100,2.0,3000000000\n"
                           + "1,2000000000,100,101,100,101,3,3000000000\n")
            self.assertEqual(gm.compare_replays(old, new, root / "result.json"), 0)
            result = json.loads((root / "result.json").read_text())
            self.assertEqual(result["unchanged"], 1)
            self.assertEqual(result["periods"]["1"]["added"], 1)
            new.write_text(header + "1,1000000000,100,100,100,100,3,3000000000\n")
            self.assertEqual(gm.compare_replays(old, new, root / "changed.json"), 1)
            new.write_text(header)
            self.assertEqual(gm.compare_replays(old, new, root / "removed.json"), 1)

    def test_fixed_windows(self):
        day = date(2026, 12, 14)
        rows = list(gm.windows(self.calendar, day, day))
        self.assertEqual(Counter(w for _, w, _, _ in rows),
                         {1: 345, 5: 69, 15: 23, 30: 12, 60: 6, 1440: 1})
        daily = [r for r in rows if r[1] == 1440][0]
        self.assertEqual(daily[2], gm.stamp("2026-12-11 21:00:00"))
        self.assertEqual(daily[3], gm.stamp("2026-12-14 15:00:00"))

    def test_conflicting_daily_reference_keeps_intraday_comparison(self):
        day = date(2026, 12, 14)
        start, end = gm.stamp("2026-12-14 09:00:00"), gm.stamp("2026-12-14 15:00:00")
        # Small independent fixture with a minute and a daily window.
        windows = [(day, 1, start, start + gm.MIN), (day, 1440, start, end)]
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            wh6 = root / "wh6"
            wh6.mkdir()
            bars = root / "bars.csv"
            bars.write_text("period_minutes,end_ns,open,high,low,close,volume\n"
                            f"1,{gm.ns(start + gm.MIN)},100,101,99,100,2\n"
                            f"1440,{gm.ns(end)},100,101,99,100,20\n")
            header = "datetime,open,high,low,close,volume\n"
            (wh6 / "rb2701_min1.csv").write_text(header +
                "2026-12-14 09:00:00,100,101,99,100,2\n")
            (wh6 / "rb2701_day.csv").write_text(header +
                "2026-12-14 15:00:00,100,101,99,100,20\n"
                "2026-12-14 15:00:00,101,102,99,101,4\n")
            with patch.object(gm, "windows", return_value=iter(windows)):
                self.assertEqual(gm.compare(bars, wh6, "SHFE.rb2701", start, end,
                                            day, day, root / "compare"), 2)
            result = json.loads((root / "compare/summary.json").read_text())
            self.assertEqual(result["counts"]["1"], {"match": 1})
            self.assertEqual(result["counts"]["1440"], {"reference_conflict": 1})
            self.assertEqual(result["wh6_conflict_keys"], 1)
            self.assertTrue(result["incomplete"])
            self.assertFalse(result["differences"])
            conflict, = json.loads((root / "compare/wh6-conflicts.json").read_text())
            self.assertEqual(conflict["key"], "2026-12-14")
            self.assertEqual([r["raw"]["datetime"] for r in conflict["observations"]],
                             ["2026-12-14 15:00:00", "2026-12-14 15:00:00"])
            rows = list(gm.csv_rows(root / "compare/comparison.csv"))
            self.assertEqual(rows[1]["replay_volume"], "20")
            self.assertEqual(rows[1]["wh6_volume"], "")

    def test_daily_labels_use_business_day_not_civil_date(self):
        cases = [
            ("2026-12-14 15:00:00", date(2026, 12, 14), "close_label"),
            ("2026-12-14 22:59:55", date(2026, 12, 15), "forming_label"),
            ("2026-12-11 22:59:55", date(2026, 12, 14), "forming_label"),
            ("2026-12-14 15:00:01", None, "unresolved_label"),
            ("2026-12-12 15:00:00", None, "unresolved_label"),
            ("2026-12-14 11:30:00", date(2026, 12, 14), "forming_label"),
        ]
        for label, day, kind in cases:
            with self.subTest(label=label):
                self.assertEqual(gm.daily_reference_label(gm.stamp(label),
                                                          self.calendar, self.index), (day, kind))

    def test_night_daily_row_does_not_conflict_with_closed_day(self):
        first, last = date(2026, 12, 14), date(2026, 12, 15)
        start, end = gm.stamp("2026-12-11 21:00:00"), gm.stamp("2026-12-15 15:00:00")
        close = gm.stamp("2026-12-14 15:00:00")
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            wh6 = root / "wh6"
            wh6.mkdir()
            bars = root / "bars.csv"
            bars.write_text("period_minutes,end_ns,open,high,low,close,volume\n"
                            f"1440,{gm.ns(close)},3045,3045,3009,3021,185071\n")
            (wh6 / "rb2701_day.csv").write_text("datetime,open,high,low,close,volume\n"
                "2026-12-14 15:00:00,3045,3045,3009,3021,185291\n"
                "2026-12-14 22:59:55,3021,3030,3021,3027,26536\n")
            code = gm.compare(bars, wh6, "SHFE.rb2701", start, end, first, last,
                              root / "compare")
            self.assertEqual(code, 2)
            result = json.loads((root / "compare/summary.json").read_text())
            self.assertEqual(result["counts"]["1440"], {"different": 1, "reference_forming": 1})
            self.assertEqual(result["wh6_conflict_keys"], 0)
            labels = json.loads((root / "compare/wh6-daily-labels.json").read_text())
            self.assertEqual([row["trading_day"] for row in labels], ["2026-12-14", "2026-12-15"])
            self.assertEqual([row["label"] for row in labels], ["close_label", "forming_label"])
            daily = [row for row in gm.csv_rows(root / "compare/comparison.csv")
                     if row["period_minutes"] == "1440"]
            self.assertEqual(daily[0]["different_fields"], "volume")
            self.assertEqual(daily[1]["wh6_volume"], "")
            # Restricting the request to the closed day leaves the forming row
            # as out-of-scope evidence, not a reference conflict.
            gm.compare(bars, wh6, "SHFE.rb2701", start, close, first, first,
                       root / "closed")
            result = json.loads((root / "closed/summary.json").read_text())
            self.assertEqual(result["counts"]["1440"], {"different": 1})
            self.assertEqual(result["wh6_conflict_keys"], 0)
            labels = json.loads((root / "closed/wh6-daily-labels.json").read_text())
            self.assertFalse(labels[1]["in_day_scope"])

    def test_identical_reference_overlap_is_not_a_conflict(self):
        day = date(2026, 12, 14)
        start, end = gm.stamp("2026-12-14 09:00:00"), gm.stamp("2026-12-14 15:00:00")
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            wh6 = root / "wh6"
            wh6.mkdir()
            bars = root / "bars.csv"
            bars.write_text("period_minutes,end_ns,open,high,low,close,volume\n"
                            f"1440,{gm.ns(end)},100,101,99,100,20\n")
            header = "datetime,open,high,low,close,volume\n"
            for sub in ("a", "b"):
                (wh6 / sub).mkdir()
                (wh6 / sub / "rb2701_day.csv").write_text(header +
                    "2026-12-14 15:00:00,100,101,99,100,20\n")
            with patch.object(gm, "windows", return_value=iter([(day, 1440, start, end)])):
                gm.compare(bars, wh6, "SHFE.rb2701", start, end, day, day, root / "compare")
            result = json.loads((root / "compare/summary.json").read_text())
            self.assertEqual(result["counts"]["1440"], {"match": 1})
            self.assertEqual(result["wh6_conflict_keys"], 0)
            self.assertFalse((root / "compare/wh6-conflicts.json").exists())

    def test_conversion_preserves_off_session(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            path = root / "ticks.csv"
            rows = [
                dict(created_at="2026-12-14 14:59:59.500", cum_volume=10, cum_amount=300000,
                     last_volume=1, last_amount=30000),
                dict(created_at="2026-12-14 15:00:00.500", cum_volume=11, cum_amount=330000,
                     last_volume=1, last_amount=30000),
                dict(created_at="2026-12-14 15:15:00", cum_volume=13, cum_amount=390000,
                     last_volume=2, last_amount=60000),
            ]
            for row in rows:
                row.update(symbol="SHFE.rb2701", open=3000, high=3000, low=3000, price=3000,
                           cum_position=100, quotes="[{'bid_p':2999,'bid_v':1,'ask_p':3001,'ask_v':1}]")
            with path.open("w", newline="") as f:
                writer = csv.DictWriter(f, fieldnames=list(rows[0]))
                writer.writeheader()
                writer.writerows(rows)
            result = gm.convert(path, "SHFE.rb2701", root / "out")
            self.assertEqual(len(result.read_text().splitlines()), 3)
            self.assertIn("15:15:00", (root / "out/off_session.csv").read_text())
            with self.assertRaises(FileExistsError):
                gm.convert(path, "SHFE.rb2701", root / "out")


if __name__ == "__main__":
    unittest.main()

