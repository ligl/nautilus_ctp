"""Tests for futures code resolution and cache export through the CLI."""

import csv
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import wh6


def tag(number, kind):
    return bytes([number * 8 + kind])


def embedded(number, payload):
    return tag(number, 2) + bytes([len(payload)]) + payload


def contract(code, asset_class, symbol):
    return embedded(
        2,
        tag(2, 0) + bytes([code]) + tag(3, 0) + bytes([asset_class])
        + embedded(7, embedded(3, symbol.encode("ascii"))),
    )


class ExportTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.work = Path(self.temporary.name)
        self.root = self.work / "WH6"
        table = self.root / "WHData" / "CodeTable"
        table.mkdir(parents=True)
        (table / "sample.dat").write_bytes(contract(37, 8, "RB2701") + contract(37, 1, "ABC2701"))
        self.cache = self.root / "Data" / "SHME" / "min1"
        self.cache.mkdir(parents=True)
        record = wh6.BAR.pack(1_796_000_000, 3100, 3101, 3102, 3099, 3, 100, 3100.5, 0.5)
        (self.cache / "00000037.dat").write_bytes(wh6.COUNT.pack(1) + record)

    def cli(self, *args):
        return subprocess.run(
            [sys.executable, "-B", wh6.__file__, "--root", str(self.root), *map(str, args)],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_export_resolves_futures_code_and_keeps_market_data_read_only(self):
        listed = self.cli("list", "rb")
        self.assertEqual(listed.returncode, 0, listed.stderr)
        self.assertIn("SHME,rb2701,37,min1,1", listed.stdout)
        output = self.work / "out"
        args = ("export", "RB2701", "min1", "--market", "SHME", "--full", "--raw", "-o", output)
        result = self.cli(*args)
        self.assertEqual(result.returncode, 0, result.stderr)
        with (output / "rb2701_min1.csv").open(encoding="utf-8-sig", newline="") as stream:
            row, = csv.DictReader(stream)
        self.assertEqual(
            [row[field] for field in ("open", "high", "low", "close", "volume", "tail_ratio")],
            ["3100.0", "3102.0", "3099.0", "3101.0", "3.0", "0.5"],
        )
        self.assertNotEqual(self.cli(*args).returncode, 0)
        forbidden = self.cli(*args[:-1], self.root / "out")
        self.assertIn("output must be outside", forbidden.stderr)
        self.assertFalse((self.root / "out").exists())

    def test_decode_calendar_bar_without_code_table(self):
        source = self.work / "native.dat"
        source.write_bytes(
            wh6.CALENDAR_BAR.pack(1_796_000_000, 1, 2, 3, 1, 4, 5, 2.5, 0.5, 0)
        )
        output = self.work / "one.csv"
        result = self.cli("decode", source, "day", "-o", output)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("tail_ratio", output.read_text(encoding="utf-8-sig"))

    def test_invalid_record_count_does_not_create_csv(self):
        path = self.cache / "00000037.dat"
        path.write_bytes(wh6.COUNT.pack(2) + path.read_bytes()[4:])
        output = self.work / "bad.csv"
        result = self.cli("decode", path, "min1", "-o", output)
        self.assertIn("header expects 2 records", result.stderr)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(output.exists())
