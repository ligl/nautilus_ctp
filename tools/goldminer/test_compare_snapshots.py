import csv
import json
import tempfile
import unittest
from datetime import date
from pathlib import Path

from goldminer_tool import stamp
from compare_snapshots import compare, scope

DAY = date(2026, 12, 14)


def native(second, volume, *, millis=0, connection="md", **extra):
    raw = dict(InstrumentID="rb2701", ExchangeID="", TradingDay="20261214",
               ActionDay="20261214", UpdateTime=f"09:00:{second:02d}", UpdateMillisec=millis,
               Volume=volume, Turnover=str(volume * 30000),
               LastPrice="3000", OpenPrice="3000", HighestPrice="3001", LowestPrice="2999",
               OpenInterest="100", BidPrice1="2999", BidVolume1=2, AskPrice1="3001", AskVolume1=3)
    raw.update(extra)
    return dict(kind="quote_snapshot", domain="MD", connection=connection,
                received_ns=str(1797200000000000000 + second * 10**9 + millis * 10**6),
                data=raw)


def gm_row(second, volume, *, millis=0, **extra):
    raw = dict(symbol="SHFE.rb2701", created_at=f"2026-12-14 09:00:{second:02d}.{millis:03d}+08:00",
               cum_volume=volume, cum_amount=volume * 30000, price=3000, open=3000,
               high=3001, low=2999, cum_position=100,
               quotes=str([dict(bid_p=2999, bid_v=2, ask_p=3001, ask_v=3)]))
    raw.update(extra)
    return raw


class SnapshotCompareTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.n = self.root / "events.jsonl"
        self.g = self.root / "gm_ticks.csv"
        self.i = self.root / "instrument.jsonl"
        self.out = self.root / "report"
        self.i.write_text(json.dumps(dict(
            kind="instrument", domain="Trader", request_id=7, connection="td",
            is_last=True, error_id=0, data=dict(
                InstrumentID="rb2701", ExchangeID="SHFE", ProductID="rb", ProductClass="1",
                DeliveryYear=2027, DeliveryMonth=1, OpenDate="20260116", ExpireDate="20270115",
                PriceTick="1", VolumeMultiple=10))) + "\n")

    def run_compare(self, native_rows, gm_rows, connection=None, *, offset=None,
                    end="2026-12-14 09:01:00"):
        self.n.write_text("".join(json.dumps(r) + "\n" for r in native_rows))
        with self.g.open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=list(gm_row(0, 1)))
            writer.writeheader()
            writer.writerows(gm_rows)
        return compare(self.n, self.g, self.i, "SHFE.rb2701", DAY, stamp("2026-12-14 09:00:00"),
                       stamp(end), self.out, connection, offset)

    def report(self):
        return json.loads((self.out / "report.json").read_text())

    def groups(self, name):
        return [json.loads(line) for line in (self.out / name).read_text().splitlines()]

    def test_exact_same_timestamp_group_preserves_order_and_multiplicity(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(0, 2), native(1, 3)],
            [gm_row(0, 1), gm_row(0, 2), gm_row(1, 3)]), 0)
        report = self.report()
        self.assertEqual(report["timestamp_groups"], {"equal": 2})
        self.assertEqual(report["native"]["rows"], 3)
        self.assertEqual(report["native_connection_events"]["blank_exchange_in_scope"], 3)
        self.assertFalse(report["repair_authorized"])
        self.assertEqual(report["native_coverage"], "NOT_ESTABLISHED")
        self.assertEqual([r["ordinal"] for r in self.groups("timestamp-groups.jsonl")[0]["native"]], [1, 2])
        self.assertIn("calendar/2026.toml", report["input_sha256"])

    def test_timestamp_only_and_different_fields(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 2), native(2, 4), native(4, 5)],
            [gm_row(0, 1), gm_row(2, 4, price=3001), gm_row(3, 4), gm_row(4, 5)]), 1)
        self.assertEqual(self.report()["timestamp_groups"],
                         {"equal": 2, "native_only": 1, "different": 1, "gm_only": 1})
        groups = self.groups("timestamp-groups.jsonl")
        self.assertEqual(groups[2]["different_fields"], ["last"])

    def test_counter_alignment_reports_offset_without_fuzzy_match(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 2), native(3, 3)],
            [gm_row(0, 1), gm_row(1, 2, millis=500), gm_row(3, 3)]), 1)
        group = self.groups("counter-groups.jsonl")[1]
        self.assertEqual(group["status"], "equal")
        self.assertEqual(group["gm_minus_native_source_us"], 500000)

    def test_repeated_counter_is_ambiguous_even_if_timestamp_equal(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 1)], [gm_row(0, 1), gm_row(1, 1)]), 0)
        self.assertEqual(self.report()["counter_groups"], {"ambiguous_counter_group": 1})

    def test_edges_not_claimed_as_missing(self):
        self.assertEqual(self.run_compare(
            [native(1, 2), native(2, 3)],
            [gm_row(0, 1), gm_row(1, 2), gm_row(2, 3), gm_row(3, 4)]), 0)
        report = self.report()
        self.assertEqual(report["gm_outside_overlap"], 2)
        self.assertEqual(report["timestamp_groups"], {"equal": 2})

    def test_no_overlap_is_not_success(self):
        self.assertEqual(self.run_compare([native(0, 1)], [gm_row(1, 2)]), 2)
        self.assertEqual(self.report()["status"], "NO_OBSERVED_OVERLAP")

    def test_source_regression_is_not_hidden_by_grouping(self):
        self.assertEqual(self.run_compare(
            [native(1, 2), native(0, 1)], [gm_row(0, 1), gm_row(1, 2)]), 1)
        report = self.report()
        self.assertEqual(report["timestamp_groups"], {"equal": 2})
        self.assertTrue(report["source_regression_observed"])
        self.assertEqual(report["native"]["volume_regressions"], 1)

    def test_connection_selection_and_wrong_day(self):
        with self.assertRaisesRegex(ValueError, "select one native connection"):
            self.run_compare([native(0, 1), native(0, 1, connection="other")], [gm_row(0, 1)])
        with self.assertRaisesRegex(ValueError, "TradingDay"):
            self.run_compare([native(0, 1, TradingDay="20261215")], [gm_row(0, 1)], "md")
        with self.assertRaisesRegex(ValueError, "exchange"):
            self.run_compare([native(0, 1, ExchangeID="DCE")], [gm_row(0, 1)], "md")

    def test_reject_scope_crossing_auction_or_break(self):
        with self.assertRaisesRegex(ValueError, "one RB continuous phase"):
            scope("SHFE.rb2701", DAY, stamp("2026-12-14 08:55"), stamp("2026-12-14 09:01"))
        with self.assertRaisesRegex(ValueError, "one RB continuous phase"):
            scope("SHFE.rb2701", DAY, stamp("2026-12-14 10:14"), stamp("2026-12-14 10:31"))

    def test_wrong_symbol_and_submicrosecond_are_not_repaired(self):
        with self.assertRaisesRegex(ValueError, "GM symbol"):
            self.run_compare([native(0, 1)], [gm_row(0, 1, symbol="SHFE.rb2705")])
        with self.assertRaisesRegex(ValueError, "sub-microsecond"):
            self.run_compare([native(0, 1)], [gm_row(
                0, 1, created_at="2026-12-14 09:00:00.000000001+08:00")])

    def test_duplicate_order_and_count_not_deduplicated(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(0, 1, LastPrice="3001"), native(1, 2)],
            [gm_row(0, 1, price=3001), gm_row(0, 1), gm_row(0, 1), gm_row(1, 2)]), 1)
        group = self.groups("timestamp-groups.jsonl")[0]
        self.assertEqual(group["status"], "different")
        self.assertEqual((len(group["native"]), len(group["gm"])), (2, 3))

    def test_native_disconnect_remains_visible_on_equal_groups(self):
        disconnect = dict(domain="MD", connection="md", kind="front_disconnected")
        self.assertEqual(self.run_compare(
            [native(0, 1), disconnect, native(1, 2)], [gm_row(0, 1), gm_row(1, 2)]), 0)
        report = self.report()
        self.assertEqual(report["native_connection_events"]["front_disconnected"], 1)
        self.assertEqual(report["native_coverage"], "NOT_ESTABLISHED")
        self.assertFalse(report["repair_authorized"])

    def test_archive_input_and_no_overwrite(self):
        import tarfile
        self.assertEqual(self.run_compare([native(0, 1)], [gm_row(0, 1)]), 0)
        archive = self.root / "gm.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(self.g, arcname="download/gm_ticks.csv")
        other = self.root / "second"
        self.assertEqual(compare(self.n, archive, self.i, "SHFE.rb2701", DAY,
                                 stamp("2026-12-14 09:00"), stamp("2026-12-14 09:01"), other), 0)
        with self.assertRaisesRegex(ValueError, "already exists"):
            compare(self.n, archive, self.i, "SHFE.rb2701", DAY,
                    stamp("2026-12-14 09:00"), stamp("2026-12-14 09:01"), other)

    def alignment(self):
        return json.loads((self.out / "alignment-report.json").read_text())

    def test_explicit_label_hypothesis_uses_shifted_end_and_keeps_raw_report(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(0, 2, millis=500)],
            [gm_row(0, 1, millis=500), gm_row(1, 2)],
            offset=500, end="2026-12-14 09:00:01"), 0)
        raw = self.report()
        self.assertEqual(raw["gm"]["rows"], 1)
        self.assertEqual(raw["status"], "OBSERVED_GROUPS_DIFFER")
        aligned = self.alignment()
        self.assertEqual(aligned["status"], "HYPOTHESIS_MATCHED")
        self.assertEqual(aligned["gm_rows"], 2)
        self.assertEqual(aligned["source_offset_us"], {"500000": 2})
        self.assertEqual(aligned["groups_after_alignment"], {"equal": 2})
        self.assertEqual(aligned["input_sha256"], raw["input_sha256"])
        self.assertFalse(aligned["repair_authorized"])
        self.assertEqual(aligned["native_coverage"], "NOT_ESTABLISHED")

    def test_wrong_offset_is_not_matched(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 2)],
            [gm_row(0, 1, millis=500), gm_row(1, 2, millis=500)],
            offset=0), 1)
        self.assertEqual(self.alignment()["status"], "HYPOTHESIS_NOT_MATCHED")

    def test_aligned_times_do_not_hide_changed_fields(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 2)],
            [gm_row(0, 1, millis=500), gm_row(1, 2, millis=500, price=3001)],
            offset=500), 1)
        report = self.alignment()
        self.assertEqual(report["different_fields"], {"last": 1})
        self.assertEqual(report["groups_after_alignment"], {"equal": 1, "different": 1})

    def test_alignment_does_not_clip_unpaired_edges(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(1, 2), native(2, 3)],
            [gm_row(1, 2, millis=500), gm_row(2, 3, millis=500)],
            offset=500), 1)
        report = self.alignment()
        self.assertEqual(report["unpaired_ctp_rows"], 1)
        self.assertEqual(report["groups_after_alignment"], {"native_only": 1, "equal": 2})

    def test_alignment_preserves_repeated_counters_and_same_time_order(self):
        self.assertEqual(self.run_compare(
            [native(0, 1), native(0, 1, LastPrice="3001"), native(1, 2)],
            [gm_row(0, 1, millis=500), gm_row(0, 1, millis=500, price=3001),
             gm_row(1, 2, millis=500)],
            offset=500), 0)
        self.assertEqual(self.alignment()["groups_after_alignment"], {"equal": 2})
        self.assertEqual(self.alignment()["paired_rows"], 3)

    def test_alignment_without_observations_is_not_success(self):
        self.assertEqual(self.run_compare([native(0, 1)], [], offset=500), 2)
        self.assertEqual(self.alignment()["status"], "NO_OBSERVATIONS")

    def test_six_market_exact_research_with_non_grid_times(self):
        for index, symbol in enumerate(("SHFE.rb2701", "INE.sc2701", "DCE.m2701",
                                        "CZCE.MA701", "CFFEX.IF2701", "GFEX.ps2701")):
            with self.subTest(symbol=symbol):
                exchange, contract = symbol.split(".")
                event = json.loads(self.i.read_text())
                event["data"].update(ExchangeID=exchange, InstrumentID=contract,
                                     ProductID=contract.rstrip("0123456789"))
                self.i.write_text(json.dumps(event) + "\n")
                n = native(0, 1, millis=125, InstrumentID=contract, ExchangeID=exchange,
                           UpdateTime="13:30:00")
                g = gm_row(0, 1, symbol=symbol, created_at="2026-12-14 13:30:00.125+08:00")
                self.n.write_text(json.dumps(n) + "\n")
                with self.g.open("w", newline="") as f:
                    writer = csv.DictWriter(f, fieldnames=list(g))
                    writer.writeheader()
                    writer.writerow(g)
                out = self.root / str(index)
                self.assertEqual(compare(self.n, self.g, self.i, symbol, DAY,
                                         stamp("2026-12-14 13:30"), stamp("2026-12-14 13:31"), out), 0)
                report = json.loads((out / "report.json").read_text())
                self.assertEqual(report["timestamp_groups"], {"equal": 1})
                self.assertEqual(report["phase"], "continuous")
                self.assertFalse(report["repair_authorized"])

    def test_czce_delivery_identity(self):
        from goldminer_tool import instrument_facts
        record = json.loads(self.i.read_text())
        record["data"].update(ExchangeID="CZCE", InstrumentID="MA701", ProductID="MA")
        self.i.write_text(json.dumps(record) + "\n")
        instrument_facts(self.i, "MA701", "CZCE")
        record["data"]["DeliveryYear"] = 2026
        self.i.write_text(json.dumps(record) + "\n")
        with self.assertRaisesRegex(ValueError, "invalid native instrument definition"):
            instrument_facts(self.i, "MA701", "CZCE")
        with self.assertRaisesRegex(ValueError, "wrong native instrument identity"):
            instrument_facts(self.i, "MA701", "DCE")

    def test_explicit_auction_phase(self):
        start, end = stamp("2026-12-14 09:29"), stamp("2026-12-14 09:30")
        self.assertEqual(scope("CFFEX.IF2701", DAY, start, end, "auction_matching"),
                         ("CFFEX", "IF"))
        with self.assertRaises(ValueError):
            scope("CFFEX.IF2701", DAY, start, end)

    def test_night_crosses_civil_midnight_with_one_business_day(self):
        start, end = stamp("2026-12-11 23:59"), stamp("2026-12-12 00:01")
        self.assertEqual(scope("INE.sc2701", DAY, start, end), ("INE", "SC"))
        with self.assertRaises(ValueError):
            scope("SHFE.rb2701", DAY, start, end)
        from compare_snapshots import load_native
        rows = [native(0, 1, InstrumentID="sc2701", ExchangeID="INE",
                       ActionDay="20261211", UpdateTime="23:59:00"),
                native(1, 2, InstrumentID="sc2701", ExchangeID="INE",
                       ActionDay="20261212", UpdateTime="00:00:00"),
                native(2, 3, InstrumentID="sc2701", ExchangeID="INE",
                       ActionDay="20261214", UpdateTime="00:00:00")]
        self.n.write_text("".join(json.dumps(row) + "\n" for row in rows))
        observed, _, meta = load_native(self.n, "sc2701", DAY, start, end, "md", "INE")
        self.assertEqual(len(observed), 2)
        self.assertEqual(meta["target_day_action_date:2026-12-14"], 1)
        self.assertEqual(meta["target_day_outside_scope"], 1)

    def test_empty_cli_path_rejected_before_discovery(self):
        import contextlib
        import io
        from unittest.mock import patch
        from compare_snapshots import main
        with (
            patch("sys.argv", ["compare_snapshots.py", "--native", "", "--gm", "data.csv",
                              "--symbol", "SHFE.rb2701", "--trading-day", "2026-12-14",
                              "--start", "2026-12-14 09:00", "--end", "2026-12-14 09:01",
                              "--out", "report"]),
            patch("compare_snapshots.resolve_instrument") as resolve,
            contextlib.redirect_stderr(io.StringIO()) as err,
        ):
            with self.assertRaises(SystemExit) as exc:
                main()
            self.assertEqual(exc.exception.code, 2)
            self.assertIn("path is empty", err.getvalue())
            resolve.assert_not_called()

