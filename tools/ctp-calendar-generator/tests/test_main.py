import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import main


class ConfigTests(unittest.TestCase):
    def test_config_selection(self):
        with tempfile.TemporaryDirectory() as directory:
            previous = Path.cwd()
            previous_umask = os.umask(0o077)
            try:
                os.chdir(directory)
                default = Path("config/goldminer.local.toml")
                default.parent.mkdir()
                default.touch()
                explicit = Path("other.toml")
                explicit.touch()
                for extra, expected in [([], default), (["--config", str(explicit)], explicit)]:
                    with patch("sys.argv", ["ctp-calendar-generator", "--year", "2026", "--output", "candidate", *extra]), patch("main.download", return_value={}) as download, patch("main.generate"), contextlib.redirect_stdout(io.StringIO()):
                        main.main()
                        self.assertEqual(download.call_args.args[0], expected)
                default.unlink()
                with patch("sys.argv", ["ctp-calendar-generator", "--year", "2026", "--output", "candidate", "--from-archive", "saved.tar.gz"]), patch("main.evidence", return_value={"metadata": {"as_of": "2026-12-16"}}), patch("main.download") as download, patch("main.generate"), contextlib.redirect_stdout(io.StringIO()):
                    main.main()
                    download.assert_not_called()
                with patch("sys.argv", ["ctp-calendar-generator", "--year", "2026", "--output", "candidate"]), patch("main.download") as download, contextlib.redirect_stderr(io.StringIO()) as stderr:
                    with self.assertRaises(SystemExit) as error:
                        main.main()
                    self.assertEqual(error.exception.code, 2)
                    self.assertIn(str(default), stderr.getvalue())
                    download.assert_not_called()
            finally:
                os.chdir(previous)
                os.umask(previous_umask)
