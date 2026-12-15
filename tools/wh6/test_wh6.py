"""Tests for futures code resolution and cache export through the CLI."""

import csv
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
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


class SmbTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.config = self.root / "wh6.local.toml"
        self.mount = self.root / "mount"
        self.mount.mkdir()
        self.config.write_text('host = "192.168.122.100"\nshare = "wh6"\nusername = "test"\ndomain = ""\n')
        self.info = {"source": "//192.168.122.100/wh6", "fstype": "cifs",
                     "options": "ro,nosuid,nodev,noexec", "target": str(self.mount)}

    def test_reuse_only_matching_read_only_mount(self):
        with patch.object(wh6, "mount_info", return_value=self.info), \
                patch.object(wh6, "mount_authorized") as command:
            self.assertEqual(wh6.ensure_smb(self.config, self.mount), self.mount)
            command.assert_not_called()
        for info in (dict(self.info, options="rw"), dict(self.info, source="//other/wh6"),
                     dict(self.info, fstype="tmpfs")):
            with patch.object(wh6, "mount_info", return_value=info), \
                    patch.object(wh6, "mount_authorized") as command:
                with self.assertRaisesRegex(ValueError, "already mounted"):
                    wh6.ensure_smb(self.config, self.mount)
                command.assert_not_called()

    def test_mount_uses_only_fixed_authorization(self):
        with patch.object(wh6, "mount_info", side_effect=[None, self.info]), \
                patch.object(wh6, "mount_authorized") as command:
            self.assertEqual(wh6.ensure_smb(self.config, self.mount), self.mount)
            command.assert_called_once_with()

    def test_refuse_nonempty_mount_and_legacy_configuration(self):
        with patch.object(wh6, "mount_info", return_value=None), \
                patch.object(wh6, "mount_authorized") as command:
            (self.mount / "existing").touch()
            with self.assertRaisesRegex(ValueError, "hide existing"):
                wh6.ensure_smb(self.config, self.mount)
            (self.mount / "existing").unlink()
            self.config.write_text('host = "192.168.122.100"\nshare = "wh6"\n')
            with self.assertRaisesRegex(ValueError, "legacy SMB"):
                wh6.ensure_smb(self.config, self.mount)
            command.assert_not_called()

    def test_init_passes_single_space_without_trimming(self):
        self.config.unlink()
        with patch("builtins.input", side_effect=["192.168.122.100", "", "user", ""]), \
                patch.object(wh6.getpass, "getpass", return_value=" "), \
                patch.object(wh6, "install_mount_access") as setup:
            wh6.init_smb(self.config)
        setup.assert_called_once_with("//192.168.122.100/wh6", "user", "", " ")
        self.assertEqual(self.config.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("password", self.config.read_text())

    def test_install_stages_exact_password_and_narrow_sudo_rule(self):
        captured = {}
        def command(*args):
            if args[0] == "/usr/bin/install" and "-d" not in args:
                source, destination = args[-2:]
                captured[destination] = (Path(source).read_bytes(), Path(source).stat().st_mode & 0o777)
        with patch.object(wh6.os, "getuid", return_value=1234), \
                patch.object(wh6.os, "getgid", return_value=1234), \
                patch.object(wh6, "trusted_directory"), \
                patch.object(wh6, "mount_info", return_value=None), \
                patch.object(wh6, "SMB_MOUNT", self.mount), \
                patch.object(wh6, "SMB_SYSTEM_DIR", self.root / "system"), \
                patch.object(wh6.subprocess, "run") as sudo, \
                patch.object(wh6, "setup_command", side_effect=command):
            wh6.install_mount_access("//192.168.122.100/wh6", "test", "", " ")
        sudo.assert_called_once_with(["sudo", "-v"], check=True, timeout=120)
        self.assertEqual(captured[wh6.SMB_PASSWORD], (b" ", 0o600))
        helper = captured[wh6.SMB_HELPER][0].decode()
        self.assertIn("PASSWD_FILE=", helper)
        self.assertIn("ro,nosuid,nodev,noexec", helper)
        self.assertIn("uid=1234,gid=1234", helper)
        self.assertNotIn("password=", helper)
        self.assertEqual(captured[wh6.SMB_SUDOERS][0].decode(),
                         f' #1234 ALL=(root) NOPASSWD: {wh6.SMB_HELPER} ""\n'.lstrip())
        subprocess.run(["sh", "-n"], input=helper, text=True, check=True)

    def test_daily_mount_never_prompts(self):
        with patch.object(wh6, "SMB_HELPER", self.config), \
                patch.object(wh6.subprocess, "run") as command:
            wh6.mount_authorized()
            command.assert_called_once_with(["sudo", "-n", "--", str(self.config)],
                                            check=True, timeout=120, stdin=subprocess.DEVNULL)

    def test_username_cannot_inject_mount_options(self):
        with self.assertRaisesRegex(ValueError, "invalid SMB"):
            wh6.mount_options("test,rw", "", 1000, 1000)

    def test_explicit_root_bypasses_smb(self):
        (self.root / "Data").mkdir()
        (self.root / "WHData/CodeTable").mkdir(parents=True)
        with patch.object(wh6, "ensure_smb") as mount:
            self.assertEqual(wh6.resolve_root(self.root), self.root)
            mount.assert_not_called()
