import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import main


class ConfigTests(unittest.TestCase):
    def test_default_config_is_anchored_to_repository_not_cwd(self):
        self.assertEqual(main.config_path(), Path(main.__file__).resolve().parents[2]
                         / "config/goldminer.local.toml")

    def test_config_selection(self):
        with tempfile.TemporaryDirectory() as directory:
            previous = Path.cwd()
            previous_umask = os.umask(0o077)
            try:
                os.chdir(directory)
                default = Path(directory) / "config/goldminer.local.toml"
                default.parent.mkdir()
                default.touch()
                explicit = Path("other.toml")
                explicit.touch()
                facts = {"metadata": {"as_of": "2026-12-16"}}
                archive = Path("saved.tar.gz")
                args = ["ctp-calendar-generator", "--year", "2026"]
                for extra, expected in [([], default), (["--config", str(explicit)], explicit)]:
                    with (
                        patch("main.config_path", return_value=default),
                        patch("sys.argv", args + ["--save-archive", str(archive), *extra]),
                        patch("main.download", return_value=facts) as download,
                        patch("main.save") as save,
                        patch("main.generate") as generate,
                        contextlib.redirect_stdout(io.StringIO()),
                    ):
                        main.main()
                        download.assert_called_once_with(expected, 2026)
                        save.assert_called_once_with(facts, archive)
                        generate.assert_not_called()

                default.unlink()
                output = Path("candidate")
                with (
                    patch("sys.argv", args + ["--output", str(output), "--from-archive", str(archive)]),
                    patch("main.evidence", return_value=facts) as evidence,
                    patch("main.download") as download,
                    patch("main.generate") as generate,
                    contextlib.redirect_stdout(io.StringIO()),
                ):
                    main.main()
                    evidence.assert_called_once_with(archive)
                    download.assert_not_called()
                    generate.assert_called_once_with(facts, 2026, output)

                with (
                    patch("main.config_path", return_value=default),
                    patch("sys.argv", args + ["--save-archive", str(archive)]),
                    patch("main.download") as download,
                    contextlib.redirect_stderr(io.StringIO()) as stderr,
                ):
                    with self.assertRaises(SystemExit) as error:
                        main.main()
                    self.assertEqual(error.exception.code, 2)
                    self.assertIn(str(default), stderr.getvalue())
                    download.assert_not_called()
            finally:
                os.chdir(previous)
                os.umask(previous_umask)
