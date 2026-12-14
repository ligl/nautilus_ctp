import csv
import json
import tempfile
import unittest
from unittest.mock import patch
from collections import Counter
from datetime import date
from pathlib import Path

import gm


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

    def test_default_token_path_is_project_local(self):
        self.assertEqual(gm.token_path(), gm.ROOT / "config/goldminer.local.token")

    def test_token_file_permissions(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "token"
            with patch.dict(gm.os.environ, {}, clear=True), patch.object(gm.getpass, "getpass", return_value="test-token"):
                gm.save_token(path)
                self.assertEqual(gm.load_token(path), "test-token")
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                path.chmod(0o644)
                with self.assertRaisesRegex(ValueError, "owner-only"):
                    gm.load_token(path)

    def test_already_running_terminal_is_reused(self):
        with patch.object(gm, "service_ready", return_value=True), patch.object(gm.subprocess, "Popen") as start:
            gm.ensure_terminal()
            start.assert_not_called()

    def test_terminal_autostart_can_be_disabled(self):
        with patch.object(gm, "service_ready", return_value=False), patch.object(gm.subprocess, "Popen") as start:
            with self.assertRaisesRegex(RuntimeError, "not listening"):
                gm.ensure_terminal(autostart=False)
            start.assert_not_called()

    def test_terminal_start_uses_local_prefix_and_waits_for_rpc(self):
        with tempfile.TemporaryDirectory() as folder:
            prefix = Path(folder)
            exe = prefix / "drive_c/users/test/AppData/Roaming/Hongshu Goldminer3/goldminer3.exe"
            exe.parent.mkdir(parents=True)
            exe.touch()
            with patch.dict(gm.os.environ, {"GM_WINEPREFIX": str(prefix), "GM_TOKEN": "test-secret"}, clear=True), \
                    patch.object(gm, "service_ready", side_effect=[False, True]), \
                    patch.object(gm.subprocess, "Popen") as start:
                gm.ensure_terminal()
                self.assertEqual(start.call_args.args[0], ["wine", str(exe), "--disable-gpu"])
                self.assertNotIn("GM_TOKEN", start.call_args.kwargs["env"])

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
