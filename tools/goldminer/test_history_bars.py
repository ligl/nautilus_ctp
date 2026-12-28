import csv
import json
import unittest
from datetime import date
from pathlib import Path
import history_bars as hb
import goldminer_tool as gm
import test_plan_completion as tpc

DAY=date(2026,12,14)

class BarHistoryTests(unittest.TestCase):
    setUp=tpc.CompletionIntegrationTests.setUp

    def query(self,symbol,frequency,start,end):
        _,windows,_=hb.scope(symbol,DAY,self.instrument)
        rows=windows if frequency=="60s" else [(windows[0][0],windows[-1][1])]
        return [dict(symbol=symbol,bob=a,eob=b,open=100,high=101,low=99,close=100,
                     volume=1 if frequency=="60s" else len(windows)) for a,b in rows]

    def prepare(self, query=None):
        download=self.root/"direct"
        hb.download(self.symbol,DAY,self.instrument,download,query or self.query)
        wh6=self.root/"wh6"
        wh6.mkdir()
        for f,suffix in (("60s","min1"),("1d","day")):
            rows=self.query(self.symbol,f,None,None)
            with (wh6/f"rb2701_{suffix}.csv").open("w") as stream:
                writer=csv.writer(stream)
                writer.writerow(["datetime",*gm.FIELDS])
                for r in rows:
                    writer.writerow([r["bob"] if f=="60s" else r["eob"],*[r[k] for k in gm.FIELDS]])
        return download,wh6

    def test_complete_observed_reference_agreement(self):
        d,w=self.prepare()
        r=hb.audit(self.symbol,DAY,self.instrument,d,w,self.root/"audit")
        self.assertEqual(r["status"],"OBSERVED_MATCH")
        self.assertEqual(r["minute_vs_daily"]["status"],"match")
        self.assertFalse(r["historical_provider_authorized"])

    def test_absent_minutes_and_daily_not_pass(self):
        d,w=self.prepare(lambda *a: [])
        r=hb.audit(self.symbol,DAY,self.instrument,d,w,self.root/"audit")
        self.assertEqual(r["status"],"DIAGNOSTIC_ONLY")
        _, windows, _ = hb.scope(self.symbol, DAY, self.instrument)
        self.assertEqual(r["counts"]["60s"], {"coverage_unproven": len(windows)})
        self.assertEqual(r["counts"]["1d"], {"coverage_unproven": 1})
        self.assertEqual(r["invalid_rows"], 0)

    def test_midnight_business_day_label_matches_observed_reference(self):
        midnight = gm.stamp("2026-12-14 00:00:00")

        def query(symbol, frequency, start, end):
            rows = self.query(symbol, frequency, start, end)
            if frequency == "1d":
                rows[0].update(bob=midnight, eob=midnight)
            return rows

        d, w = self.prepare(query)
        r = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(r["status"], "OBSERVED_MATCH")
        self.assertEqual(r["counts"]["1d"], {"match": 1})
        self.assertEqual(r["daily_labels"][0], {
            "source": "gm", "row": 1, "bob": midnight, "eob": midnight,
        })
        self.assertEqual(r["daily_finality"], "NOT_ESTABLISHED")

    def test_independent_frequency_failure(self):
        def query(s,f,a,b):
            if f=="60s":
                raise RuntimeError("fake credential")
            return self.query(s,f,a,b)
        d,w=self.prepare(query)
        self.assertNotIn("fake credential",(d/"manifest.json").read_text())
        r=hb.audit(self.symbol,DAY,self.instrument,d,w,self.root/"audit")
        self.assertEqual(r["counts"]["1d"],{"match":1})
        self.assertEqual(r["status"],"DIAGNOSTIC_ONLY")

    def test_duplicate_retained_and_unresolved_daily_label(self):
        def query(s,f,a,b):
            rows=self.query(s,f,a,b)
            if f=="60s":
                rows.insert(0,dict(rows[0]))
            else:
                rows[0]["eob"]=gm.stamp("2026-12-14 00:00:00")
            return rows
        d,w=self.prepare(query)
        audit = self.root / "audit"
        r=hb.audit(self.symbol,DAY,self.instrument,d,w,audit)
        self.assertEqual(r["counts"]["60s"]["gm_duplicate"],1)
        self.assertEqual(r["status"], "DIAGNOSTIC_ONLY")
        self.assertEqual(r["counts"]["1d"], {"coverage_unproven": 1})
        self.assertEqual(r["invalid_rows"], 1)
        self.assertEqual(json.loads((audit / "invalid.json").read_text()), [{
            "source": "gm", "frequency": "1d", "row": 1,
            "reason": "daily label/coverage unresolved",
        }])

    def test_page_sha_rejected(self):
        d,w=self.prepare()
        (d/"60s.jsonl").write_text("")
        with self.assertRaisesRegex(ValueError,"checksum"):
            hb.audit(self.symbol,DAY,self.instrument,d,w,self.root/"audit")

    def test_ohlcv_checks(self):
        self.assertRaises(ValueError,hb.source_time,"2026-12-14 09:00:00")
        self.assertRaises(ValueError,hb.ohlcv,dict(open=100,high=99,low=98,close=100,volume=1),gm.dec(1))
        self.assertRaises(ValueError,hb.ohlcv,dict(open=100,high=101,low=98,close=100,volume=1.5),gm.dec(1))


class SoybeanOilHistoryTests(unittest.TestCase):
    """Synthetic vendor/Instrument fixtures; the actual DCE calendar is used."""

    def setUp(self):
        import tempfile

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.symbol = "DCE.y2709"
        self.instrument = self.root / "instrument.jsonl"
        self.definition = dict(
            kind="instrument", domain="Trader", request_id=17, connection="td",
            is_last=True, error_id=0,
            data=dict(InstrumentID="y2709", ExchangeID="DCE", ProductID="y",
                      ProductClass="1", DeliveryYear=2027, DeliveryMonth=9,
                      OpenDate="20260901", ExpireDate="20270915",
                      VolumeMultiple=10, PriceTick="1"),
        )
        self.write_definition()

    def write_definition(self):
        self.instrument.write_text(json.dumps(self.definition) + "\n")

    def query(self, symbol, frequency, start, end):
        _, windows, _ = hb.scope(symbol, DAY, self.instrument)
        periods = windows if frequency == "60s" else [(windows[0][0], windows[-1][1])]
        return [dict(symbol=symbol, bob=a, eob=b, open=101, high=103,
                     low=100, close=101, volume=1 if frequency == "60s" else len(windows),
                     position=0 if frequency == "60s" and i == 0 else 42)
                for i, (a, b) in enumerate(periods)]

    def prepare(self, query=None, wh6_change=None):
        download = self.root / "download"
        hb.download(self.symbol, DAY, self.instrument, download, query or self.query)
        wh6 = self.root / "wh6"
        wh6.mkdir()
        for frequency, suffix in (("60s", "min1"), ("1d", "day")):
            rows = self.query(self.symbol, frequency, None, None)
            if wh6_change is not None:
                rows = wh6_change(frequency, rows)
            with (wh6 / f"y2709_{suffix}.csv").open("w", newline="") as stream:
                writer = csv.writer(stream)
                writer.writerow(["datetime", *gm.FIELDS, "open_interest"])
                for r in rows:
                    writer.writerow([r["bob"] if frequency == "60s" else r["eob"],
                                     *[r[k] for k in gm.FIELDS], r.get("position")])
        return download, wh6

    def test_dce_calendar_night_weekend_recesses_and_hashes(self):
        phases, windows, facts = hb.scope(self.symbol, DAY, self.instrument)
        self.assertEqual(len(windows), 345)
        self.assertEqual(phases[0][0], gm.stamp("2026-12-11 20:55:00"))
        self.assertEqual(windows[0], (gm.stamp("2026-12-11 21:00:00"),
                                      gm.stamp("2026-12-11 21:01:00")))
        self.assertEqual(windows[-1][1], gm.stamp("2026-12-14 15:00:00"))
        ends = {end for _, end in windows}
        for stamp in ("2026-12-11 23:00:00", "2026-12-14 10:15:00",
                      "2026-12-14 10:31:00", "2026-12-14 11:30:00",
                      "2026-12-14 13:31:00"):
            self.assertIn(gm.stamp(stamp), ends)
        for stamp in ("2026-12-12 00:01:00", "2026-12-14 10:16:00",
                      "2026-12-14 11:31:00"):
            self.assertNotIn(gm.stamp(stamp), ends)
        self.assertEqual(facts[1], "DCE")
        self.assertEqual(facts[-1], gm.dec(1))
        paths = hb.input_paths(self.symbol, self.instrument, DAY)
        self.assertEqual(paths["schedule"], gm.ROOT / "config/calendar/DCE/schedule.toml")
        self.assertEqual(paths["2026.toml"], gm.ROOT / "config/calendar/DCE/2026.toml")

    def test_no_night_after_holiday(self):
        day = date(2026, 10, 8)
        phases, windows, _ = hb.scope(self.symbol, day, self.instrument)
        self.assertEqual(phases[0][0], gm.stamp("2026-10-08 08:55:00"))
        self.assertEqual(len(windows), 225)
        self.assertEqual(windows[0][0], gm.stamp("2026-10-08 09:00:00"))
        self.assertEqual(windows[-1][1], gm.stamp("2026-10-08 15:00:00"))

    def test_complete_vendor_agreement_keeps_oi_and_evidence_boundary(self):
        d, w = self.prepare()
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["status"], "OBSERVED_MATCH")
        self.assertEqual(report["counts"], {"60s": {"match": 345}, "1d": {"match": 1}})
        self.assertEqual(report["open_interest_counts"],
                         {"60s": {"match": 345}, "1d": {"match": 1}})
        self.assertEqual(report["minute_vs_daily"]["status"], "match")
        self.assertEqual(report["availability"], "NOT_ESTABLISHED")
        self.assertEqual(report["daily_finality"], "NOT_ESTABLISHED")
        self.assertFalse(report["historical_provider_authorized"])
        self.assertFalse(report["repair_authorized"])
        self.assertIsNone(report["native_open_interest_counts"])
        rows = json.loads((self.root / "audit/comparisons.json").read_text())
        self.assertEqual(rows[0]["gm_oi"][0][1:], ["zero", "0"])
        self.assertEqual(rows[0]["wh6_oi"][0][1:], ["zero", "0"])

    def test_missing_and_conflicting_oi_are_not_matches(self):
        def changed(frequency, rows):
            if frequency == "60s":
                rows[0].pop("position")
                rows[1]["position"] = 43
            return rows

        d, w = self.prepare(wh6_change=changed)
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["open_interest_counts"]["60s"],
                         {"missing_or_uncomparable": 1, "different": 1, "match": 343})
        self.assertFalse(report["historical_provider_authorized"])
        self.assertFalse(report["repair_authorized"])

    def test_duplicate_and_conflicting_wh6_rows_are_not_coverage(self):
        def changed(frequency, rows):
            if frequency == "60s":
                rows = [rows[0], dict(rows[0]), rows[1],
                        dict(rows[1], close=102), *rows[2:]]
            return rows

        d, w = self.prepare(wh6_change=changed)
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["status"], "DIAGNOSTIC_ONLY")
        self.assertEqual(report["counts"]["60s"],
                         {"wh6_duplicate": 1, "wh6_conflict": 1, "match": 343})

    def test_wrong_instrument_and_unresolved_daily_label_are_rejected(self):
        def changed(symbol, frequency, start, end):
            rows = self.query(symbol, frequency, start, end)
            if frequency == "60s":
                rows[0]["symbol"] = "DCE.y2705"
            else:
                rows[0]["eob"] = gm.stamp("2026-12-14 11:30:00")
            return rows

        d, w = self.prepare(query=changed)
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["status"], "DIAGNOSTIC_ONLY")
        self.assertEqual(report["invalid_rows"], 2)
        invalid = json.loads((self.root / "audit/invalid.json").read_text())
        self.assertEqual([row["reason"] for row in invalid],
                         ["wrong instrument", "daily label/coverage unresolved"])
        self.assertEqual(report["counts"]["60s"], {"coverage_unproven": 1, "match": 344})

    def test_native_definition_identity_lifetime_and_scope_fail_closed(self):
        for symbol in ("DCE.m2709", "SHFE.y2709", "DCE.y709", "DCE.y2713"):
            with self.subTest(symbol=symbol), self.assertRaises(ValueError):
                hb.scope(symbol, DAY, self.instrument)
        self.definition["data"]["ExchangeID"] = "SHFE"
        self.write_definition()
        with self.assertRaisesRegex(ValueError, "wrong native instrument identity"):
            hb.scope(self.symbol, DAY, self.instrument)
        self.definition["data"]["ExchangeID"] = "DCE"
        self.definition["data"]["OpenDate"] = "20261215"
        self.write_definition()
        with self.assertRaisesRegex(ValueError, "instrument lifetime"):
            hb.scope(self.symbol, DAY, self.instrument)
        self.definition["data"]["OpenDate"] = "20260901"
        self.write_definition()
        with self.assertRaisesRegex(ValueError, "calendar"):
            hb.scope(self.symbol, date(2026, 12, 13), self.instrument)

    def test_price_tick_uses_definition_not_hardcoded_market_value(self):
        self.definition["data"]["PriceTick"] = "2"
        self.write_definition()
        d, w = self.prepare()
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["status"], "DIAGNOSTIC_ONLY")
        self.assertEqual(report["counts"]["60s"], {"coverage_unproven": 345})
        self.assertEqual(report["invalid_rows"], 692)

    def test_y_cannot_consume_unidentified_shfe_native_replay_csv(self):
        with self.assertRaisesRegex(ValueError, "native replay comparison is not admitted"):
            hb.audit(self.symbol, DAY, self.instrument, self.root / "download",
                     self.root / "wh6", self.root / "audit", self.root / "bars.csv")
        self.assertFalse((self.root / "audit").exists())

    def test_exact_vendor_request_and_dce_calendar_hash_rejected_if_replaced(self):
        calls = []

        def query(symbol, frequency, start, end):
            calls.append((symbol, frequency, start, end))
            return self.query(symbol, frequency, start, end)

        d, w = self.prepare(query=query)
        self.assertEqual(calls, [
            (self.symbol, "60s", gm.stamp("2026-12-11 20:55:00"),
             gm.stamp("2026-12-14 15:00:00")),
            (self.symbol, "1d", gm.stamp("2026-12-14 00:00:00"),
             gm.stamp("2026-12-14 15:00:00")),
        ])
        manifest_path = d / "manifest.json"
        manifest = json.loads(manifest_path.read_text())
        self.assertEqual(manifest["input_sha256"]["schedule"],
                         gm.sha(gm.ROOT / "config/calendar/DCE/schedule.toml"))
        manifest["input_sha256"]["schedule"] = gm.sha(
            gm.ROOT / "config/calendar/SHFE/schedule.toml")
        gm.write_json(manifest_path, manifest)
        with self.assertRaisesRegex(ValueError, "download scope or source hashes differ"):
            hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")

    def test_duplicate_and_conflicting_gm_rows_are_not_coverage(self):
        def changed(symbol, frequency, start, end):
            rows = self.query(symbol, frequency, start, end)
            if frequency == "60s":
                rows = [rows[0], dict(rows[0]), rows[1],
                        dict(rows[1], close=102), *rows[2:]]
            return rows

        d, w = self.prepare(query=changed)
        report = hb.audit(self.symbol, DAY, self.instrument, d, w, self.root / "audit")
        self.assertEqual(report["status"], "DIAGNOSTIC_ONLY")
        self.assertEqual(report["counts"]["60s"],
                         {"gm_duplicate": 1, "gm_conflict": 1, "match": 343})
