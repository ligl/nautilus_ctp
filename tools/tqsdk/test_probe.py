import csv
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from compare import Snapshot, compare, gm_ns, gm_snapshots
from probe import SECOND, collect


class Finished(Exception):
    pass


class ProbeTest(unittest.TestCase):
    def test_collect_batch_keeps_nanoseconds_and_same_time_rows(self):
        try:
            import pandas as pd
        except ImportError:
            self.skipTest("needs the online SDK's pandas dependency")
        at = 1_797_398_200 * SECOND
        df = pd.DataFrame({"id": [-1, -1, 10], "datetime": [0, 0, at - 1],
                           "last_price": [float("nan"), float("nan"), 15.5]})

        class Replay:
            updates = iter([[(10, at - 1, 15.5), (11, at + 123, 15.5), (12, at + 123, 16.0)],
                            [(12, at + 123, 16.0), (14, at + 500, 16.0), (15, at + 1000, 16.5)]])

            def wait_update(self, *, deadline):
                rows = next(self.updates, None)
                if rows is None:
                    raise Finished
                for index, name in enumerate(df.columns):
                    df[name] = [row[index] for row in rows]
                return True

        stream = StringIO()
        result = {"rows": 0, "id_gap_events": 0}
        status = collect(Replay(), df, csv.writer(stream), at, at + 1000, Finished, 30, result)
        self.assertEqual(status, "BACKTEST_FINISHED")
        self.assertEqual(result, {"rows": 3, "id_gap_events": 1})
        self.assertEqual([row[:2] for row in csv.reader(StringIO(stream.getvalue()))],
                         [["11", str(at + 123)], ["12", str(at + 123)], ["14", str(at + 500)]])

    def test_overlap_and_field_multiplicity(self):
        at = 5 * SECOND
        tq = [Snapshot(at, 5, {"bid_price1": 1}), Snapshot(at, 5, {"bid_price1": 2}),
              Snapshot(at + 1, 6, {}), Snapshot(at + 3, 9, {})]
        gm = [Snapshot(at, 5, {"bid_price1": 1, "bid_price2": 2}),
              Snapshot(at + 2, 7, {}), Snapshot(at + 3, 9, {})]
        result = compare(tq, gm, at, at + SECOND)
        self.assertEqual(result["cumulative_volume_overlap"]["tq_only"], [6])
        self.assertEqual(result["cumulative_volume_overlap"]["gm_only"], [7])
        self.assertEqual(result["tq"]["same_timestamp_extra_rows"], 1)
        self.assertEqual(result["fields_at_exact_time_and_volume"]["bid_price1"],
                         {"comparable_keys": 1, "matching_values": 1,
                          "tq_unmatched_values": 1, "gm_unmatched_values": 0})
        self.assertNotIn("bid_price2", result["fields_at_exact_time_and_volume"])

    def test_gm_local_and_utc_offsets_keep_nanos(self):
        local = gm_ns("2026-12-16 13:30:00.123456789+08:00")
        self.assertEqual(local, gm_ns("2026-12-16T05:30:00.123456789Z"))
        self.assertEqual(local % SECOND, 123456789)

    def test_gm_window_keeps_start_excludes_end(self):
        start = "2026-12-16 13:30:00+08:00"
        end = "2026-12-16 15:00:00+08:00"
        with TemporaryDirectory() as directory:
            path = Path(directory) / "gm_ticks.csv"
            with path.open("w") as stream:
                writer = csv.writer(stream)
                writer.writerow(["created_at", "symbol", "price", "cum_position", "cum_volume", "quotes"])
                for stamp in (start, end):
                    writer.writerow([stamp, "CZCE.MA701", 10, 11, 12, "[{'ask_p': 13}]"])
            rows = list(gm_snapshots(path, "CZCE.MA701", gm_ns(start), gm_ns(end)))
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0].fields["ask_price1"], 13)


if __name__ == "__main__":
    unittest.main()
