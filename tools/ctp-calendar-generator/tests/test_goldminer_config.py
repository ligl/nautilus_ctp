"""Pure fixtures; configuration validation must not import or call the SDK."""
import tempfile
import unittest
from pathlib import Path
from types import ModuleType
from unittest.mock import Mock, patch

import goldminer
from goldminer_config import load_config


class GoldminerConfigTests(unittest.TestCase):
    def test_valid_file_and_sdk_configuration_order(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "credentials.toml"
            path.write_text('serv_addr = "guest:07001"\ntoken = "fixture-token"\n')
            path.chmod(0o600)
            self.assertEqual(load_config(path), dict(serv_addr="guest:7001", token="fixture-token"))
            api = ModuleType("gm.api")
            calls = Mock()
            api.set_serv_addr = calls.set_serv_addr
            api.set_token = calls.set_token
            sdk = ModuleType("gm")
            sdk.__path__ = []
            sdk.api = api
            with patch.dict("sys.modules", {"gm": sdk, "gm.api": api}), \
                    patch.object(goldminer, "collect", return_value={"fixture": True}) as collect:
                self.assertEqual(goldminer.download(path, 2026), {"fixture": True})
                collect.assert_called_once_with(api, 2026)
                self.assertEqual([call[0] for call in calls.method_calls], ["set_serv_addr", "set_token"])
                calls.set_serv_addr.assert_called_once_with("guest:7001")
                calls.set_token.assert_called_once_with("fixture-token")

    def test_bad_config_fails_without_sdk_and_does_not_disclose_contents(self):
        for payload in (
            b'serv_addr = "guest:0"\ntoken = "fixture-secret"\n',
            b'serv_addr = "guest:7001"\ntoken = "fixture-secret bad"\n',
            b'serv_addr = "guest:7001"\ntoken = "fixture-secret"\nextra = 1\n',
            b'serv_addr = "guest:7001"\ntoken = "fixture-secret\n',
            b'serv_addr = "guest:7001"\ntoken = "fixture-secret\xff"\n',
        ):
            with self.subTest(payload=payload), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "credentials.toml"
                path.write_bytes(payload)
                path.chmod(0o600)
                with patch.object(goldminer, "collect") as collect, self.assertRaises(SystemExit) as error:
                    goldminer.download(path, 2026)
                self.assertNotIn("fixture-secret", str(error.exception))
                collect.assert_not_called()

    def test_insecure_or_indirect_file_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "credentials.toml"
            path.write_text('serv_addr = "guest:7001"\ntoken = "fixture-token"\n')
            path.chmod(0o644)
            with self.assertRaisesRegex(ValueError, "owner-only"):
                load_config(path)
            path.chmod(0o600)
            symlink = Path(directory) / "linked.toml"
            symlink.symlink_to(path)
            with self.assertRaisesRegex(ValueError, "owner-only"):
                load_config(symlink)
            with self.assertRaisesRegex(ValueError, "owner-only"):
                load_config(Path(directory))
