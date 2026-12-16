import csv
import itertools
import json
import tempfile
import unittest
from collections import Counter
from dataclasses import replace
from decimal import Decimal
from pathlib import Path

import compare_batch as batch
import goldminer_tool as gm
import plan_completion as pc
from test_compare_snapshots import native, gm_row, DAY
from test_study_batch import row


class EmbeddingTests(unittest.TestCase):
    def test_exhaustive_binary_sequences_against_independent_enumeration(self):
        seqs = [s for size in range(6) for s in itertools.product((0, 1), repeat=size)]
        checked = 0
        for a in seqs:
            for b in seqs:
                # Independent exhaustive oracle (small only); production never enumerates.
                matches = [m for m in itertools.combinations(range(len(b)), len(a))
                           if tuple(b[j] for j in m) == a]
                n, g = pc.classify_gap(a, b)
                if not matches:
                    self.assertIsNone(pc.embedding_bounds(a, b))
                    self.assertTrue(all(status == "unresolved" for status, _ in n+g))
                    continue
                checked += 1
                for i, (status, bounds) in enumerate(n):
                    possible = {m[i] for m in matches}
                    self.assertEqual(bounds, (min(possible), max(possible)))
                    self.assertEqual(status, "matched" if len(possible) == 1 else "ambiguous")
                    self.assertEqual(possible, {j for j in range(bounds[0], bounds[1]+1) if b[j] == a[i]})
                for j, (status, bounds) in enumerate(g):
                    possible = {i for m in matches for i, k in enumerate(m) if k == j}
                    forced = len(possible) == 1 and all(j in m for m in matches)
                    self.assertEqual(status, "extra_candidate" if not possible else
                                     "matched" if forced else "ambiguous")
                    self.assertEqual(bounds, (min(possible), max(possible)) if possible else None)
                    if not possible:
                        preceding = {sum(k < j for k in m) for m in matches}
                        self.assertEqual(pc.placement_bounds(pc.embedding_bounds(a, b), j),
                                         (min(preceding), max(preceding)))
                    if possible:
                        self.assertEqual(possible, {i for i in range(bounds[0], bounds[1]+1) if a[i] == b[j]})
        self.assertEqual(checked, 665)

    def test_duplicate_occurrences_are_ambiguous_not_individually_extra(self):
        n, g = pc.classify_gap([1], [1, 1, 2])
        self.assertEqual(n, [("ambiguous", (0, 1))])
        self.assertEqual(g, [("ambiguous", (0, 0)), ("ambiguous", (0, 0)),
                             ("extra_candidate", None)])

    def test_order_can_make_a_repeated_value_determinately_extra(self):
        n, g = pc.classify_gap([1, 2], [2, 1, 2])
        self.assertEqual(g, [("extra_candidate", None), ("matched", (0, 0)), ("matched", (1, 1))])

    def test_large_duplicate_run_is_bounded(self):
        n, g = pc.classify_gap([1]*5000, [1]*10000)
        self.assertEqual(len(n), 5000)
        self.assertEqual(len(g), 10000)
        self.assertTrue(all(s == "ambiguous" for s, _ in n+g))

    @staticmethod
    def records(a, b):
        n = [row(i, volume=x) for i, x in enumerate(a)]
        g = [row(i, volume=x) for i, x in enumerate(b)]
        return list(pc.decisions(n, g, [r.values for r in n], [r.values for r in g]))

    def test_boundary_and_gap_accountability(self):
        rows = self.records([1, 2, 2, 4], [0, 1, 2, 2, 3, 4, 5])
        self.assertEqual(len(rows), 11)
        self.assertEqual(len({(r["row"]["source"], r["row"]["ordinal"]) for r in rows}), 11)
        extra = [r for r in rows if r["status"] == "extra_candidate"]
        self.assertEqual(len(extra), 1)
        self.assertEqual(extra[0]["row"]["ordinal"], 4)
        self.assertFalse(extra[0]["repair_authorized"])
        self.assertEqual(extra[0]["native_time_qualification"], "UNKNOWN")
        self.assertEqual(extra[0]["placement_status"], "unique")
        self.assertEqual(extra[0]["possible_predecessor_range"][0]["ordinal"], 2)
        self.assertEqual(extra[0]["possible_successor_range"][0]["ordinal"], 3)
        self.assertEqual(extra[0]["anchor_comparison_counter_delta"]["volume"], "3")
        self.assertEqual(sum(r["status"] == "edge_unverified" for r in rows), 2)

    def test_extra_can_have_ambiguous_placement(self):
        rows = self.records([1, 2, 4], [1, 2, 3, 2, 4])
        extra = [r for r in rows if r["status"] == "extra_candidate"]
        self.assertEqual(len(extra), 1)
        self.assertEqual(extra[0]["placement_status"], "ambiguous")
        self.assertEqual([r["ordinal"] for r in extra[0]["possible_predecessor_range"]], [0, 1])

    def test_conflicting_gap_and_crossed_anchors(self):
        rows = self.records([1, 2, 4], [1, 3, 4])
        self.assertEqual(Counter(r["status"] for r in rows), {"matched": 4, "unresolved": 2})
        rows = self.records([1, 2, 3], [2, 1, 3])
        self.assertTrue(all(r["status"] == "unresolved" for r in rows))

    def test_insufficient_anchors(self):
        rows = self.records([1, 1], [1, 1, 1])
        self.assertTrue(all(r["reason"] == "insufficient_unique_anchors" for r in rows))

    def test_validation_rejects_regression_and_invalid_price(self):
        with self.assertRaisesRegex(ValueError, "regression"):
            pc.validate_rows([row(0, volume=2), row(1, volume=1)], "native")
        with self.assertRaisesRegex(ValueError, "invalid price"):
            pc.validate_rows([row(0, price="1.7976931348623157e308")], "gm")
        with self.assertRaisesRegex(ValueError, "missing"):
            pc.validate_rows([row(0, price="0")], "gm")


class CompletionIntegrationTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.symbol = "SHFE.rb2701"
        self.native = self.root / "events.jsonl"
        self.instrument = self.root / "instrument.jsonl"
        self.batch = self.root / "batch"
        self.folder = self.batch / self.symbol
        download = self.folder / "download"
        download.mkdir(parents=True)
        self.ticks = download / "gm_ticks.csv"
        self.page = download / "gm_page_0000.csv"
        self.start, self.end = gm.stamp("2026-12-14 09:00"), gm.stamp("2026-12-14 09:01")
        self.native.write_text("".join(json.dumps(native(i, i)) + "\n" for i in (1, 3, 4)))
        rows = [gm_row(i, i) for i in range(6)]
        with self.ticks.open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=list(rows[0]))
            writer.writeheader()
            writer.writerows(rows)
        self.page.write_bytes(self.ticks.read_bytes())
        self.instrument.write_text(json.dumps(dict(kind="instrument", domain="Trader", request_id=7,
            connection="td", is_last=True, error_id=0, data=dict(InstrumentID="rb2701",
            ExchangeID="SHFE", ProductID="rb", ProductClass="1", DeliveryYear=2027,
            DeliveryMonth=1, OpenDate="20260116", ExpireDate="20270115", VolumeMultiple=10,
            PriceTick="1"))) + "\n")
        gm.write_json(download / "manifest.json", dict(status="downloaded_not_validated",
            symbol=self.symbol, start=self.start, end=self.end, sha256=gm.sha(self.ticks),
            rows=len(rows), sdk="fixture", pages=[{"file": self.page.name, "sha256": gm.sha(self.page)}]))
        results = batch.analyze(self.native, self.ticks, self.instrument, self.symbol, DAY,
                                self.start, self.end, self.folder, [0], "continuous")
        self.summary = {"native_sha256": gm.sha(self.native), "native": str(self.native),
            "trading_day": DAY.isoformat(), "start": str(self.start), "end": str(self.end),
            "download_start": str(self.start), "download_end": str(self.end), "phase": "continuous",
            "symbols": {self.symbol: {"gm_sha256": gm.sha(self.ticks), "results": results}}}

    def plan(self, name):
        out = self.root / name
        out.mkdir()
        result = pc.plan_symbol(self.batch, self.summary, self.native, self.symbol, self.instrument,
                                None, out)
        return result, out / self.symbol

    def test_deterministic_output_and_immutable_inputs(self):
        paths = [self.native, self.ticks, self.page, self.instrument]
        hashes = [gm.sha(p) for p in paths]
        a, folder = self.plan("one")
        b, _ = self.plan("two")
        self.assertEqual(a, b)
        self.assertEqual([gm.sha(p) for p in paths], hashes)
        self.assertEqual(a["counts"]["gm"]["extra_candidate"], 1)
        self.assertEqual(a["bounded_excess"]["bounded_extra_total"], 1)
        self.assertEqual(a["bounded_excess"]["ambiguous_extra_multiplicity"], 0)
        self.assertEqual(a["counts"]["gm"]["edge_unverified"], 2)
        manifest = pc.read_json(folder / "manifest.json")
        self.assertFalse(manifest["repair_authorized"])
        self.assertEqual(manifest["decision_sha256"], gm.sha(folder / "decisions.jsonl"))
        self.assertEqual(manifest["sources"]["native"]["sha256"], hashes[0])

    def test_tampered_page_rejected(self):
        self.page.write_text("changed")
        with self.assertRaisesRegex(ValueError, "page checksum"):
            self.plan("bad")

    def test_tampered_native_and_instrument_rejected(self):
        original = self.native.read_bytes()
        self.native.write_text("")
        with self.assertRaisesRegex(ValueError, "batch input hashes"):
            self.plan("bad-native")
        self.native.write_bytes(original)
        self.instrument.write_text("{}")
        with self.assertRaisesRegex(ValueError, "comparison input hashes"):
            self.plan("bad-instrument")

    def test_unknown_phase_and_changed_calendar_hash_rejected(self):
        self.summary["phase"] = "auction_matching"
        with self.assertRaisesRegex(ValueError, "continuous-phase"):
            self.plan("bad-phase")
        self.summary["phase"] = "continuous"
        p = self.folder / "offset-+0ms" / "report.json"
        report = pc.read_json(p)
        report["input_sha256"]["calendar/2026.toml"] = "invalid"
        gm.write_json(p, report)
        with self.assertRaisesRegex(ValueError, "comparison input hashes"):
            self.plan("bad-calendar")

    def test_tampered_merged_gm_rejected(self):
        self.ticks.write_text("changed")
        with self.assertRaisesRegex(ValueError, "manifest or checksum"):
            self.plan("bad-gm")
