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
