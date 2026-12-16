import csv
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import compare_batch as batch
import goldminer_tool as gm
from test_compare_snapshots import native, gm_row, DAY


class BatchTests(unittest.TestCase):
    def test_download_bounds_union_rounds_outward(self):
        start, end = gm.stamp("2026-12-14 09:00"), gm.stamp("2026-12-14 09:01")
        self.assertEqual(batch.download_bounds(start, end, [-500, 500]),
                         (gm.stamp("2026-12-14 08:59:59"), gm.stamp("2026-12-14 09:01:01")))
        self.assertEqual(batch.download_bounds(start, end, [0]), (start, end))

    def test_checked_download_rejects_wrong_hash_and_scope(self):
        with tempfile.TemporaryDirectory() as td:
            folder = Path(td)
            ticks = folder / "gm_ticks.csv"
            ticks.write_text("data")
            start, end = gm.stamp("2026-12-14 09:00"), gm.stamp("2026-12-14 09:01")
            manifest = dict(status="downloaded_not_validated", symbol="SHFE.rb2701",
                            start=start, end=end, sha256=gm.sha(ticks))
            gm.write_json(folder / "manifest.json", manifest)
            self.assertEqual(batch.checked_ticks(folder, "SHFE.rb2701", start, end), ticks)
            with self.assertRaises(ValueError):
                batch.checked_ticks(folder, "SHFE.rb2701", start, end.replace(second=1))
            ticks.write_text("changed")
            with self.assertRaises(ValueError):
                batch.checked_ticks(folder, "SHFE.rb2701", start, end)

    def test_multiple_hypotheses_are_distinct_and_raw_preserved(self):
        with tempfile.TemporaryDirectory() as td:
            folder = Path(td)
            n, g, i = (folder / name for name in ("events.jsonl", "gm.csv", "instrument.jsonl"))
            n.write_text("".join(json.dumps(row) + "\n" for row in [native(0, 1), native(0, 2, millis=500)]))
            rows = [gm_row(0, 1, millis=500), gm_row(1, 2)]
            with g.open("w", newline="") as f:
                writer = csv.DictWriter(f, fieldnames=list(rows[0]))
                writer.writeheader()
                writer.writerows(rows)
            i.write_text(json.dumps(dict(kind="instrument", domain="Trader", request_id=7,
                connection="td", is_last=True, error_id=0, data=dict(InstrumentID="rb2701",
                ExchangeID="SHFE", ProductID="rb", ProductClass="1", DeliveryYear=2027,
                DeliveryMonth=1, OpenDate="20260116", ExpireDate="20270115", VolumeMultiple=10,
                PriceTick="1"))) + "\n")
            results = batch.analyze(n, g, i, "SHFE.rb2701", DAY,
                                    gm.stamp("2026-12-14 09:00"), gm.stamp("2026-12-14 09:00:01"),
                                    folder, [0, 500], "continuous")
            self.assertEqual([r["exit_status"] for r in results], [1, 0])
            self.assertEqual(results[0]["raw_status"], results[1]["raw_status"])
            self.assertEqual(results[1]["alignment"]["source_offset_us"], {"500000": 2})
            self.assertEqual(results[1]["alignment"]["mismatched_rows"], 0)

    def test_failure_does_not_abort_other_symbols(self):
        with tempfile.TemporaryDirectory() as td:
            folder = Path(td)
            n = folder / "events.jsonl"
            n.write_text("{}\n")
            argv = ["compare_batch.py", "--native", str(n), "--symbols", "SHFE.rb2701", "DCE.m2701",
                    "--trading-day", "2026-12-14", "--start", "2026-12-14 13:30",
                    "--end", "2026-12-14 15:00", "--out", str(folder / "out")]
            with patch("sys.argv", argv), patch("compare_batch.subprocess.run") as run:
                run.return_value.returncode = 1
                self.assertEqual(batch.main(), 2)
                self.assertEqual(run.call_count, 2)
            summary = json.loads((folder / "out/summary.json").read_text())
            self.assertEqual([r["status"] for r in summary["symbols"].values()], ["ERROR", "ERROR"])
            self.assertFalse(summary["repair_authorized"])

