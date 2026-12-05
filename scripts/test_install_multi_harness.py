#!/usr/bin/env python3
"""Regression tests for install_multi_harness.setup_opencode (issue #33).

An existing ~/.opencode.json that cannot be read or parsed must be left
byte-for-byte untouched and reported as a failure; only an absent file
may be treated as an empty config.
"""

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import install_multi_harness


class SetupOpencodeTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.home = Path(self._tmp.name)
        self.config = self.home / ".opencode.json"
        self._old_home = os.environ.get("HOME")
        os.environ["HOME"] = str(self.home)

    def tearDown(self):
        if self._old_home is None:
            del os.environ["HOME"]
        else:
            os.environ["HOME"] = self._old_home
        self._tmp.cleanup()

    def run_setup(self):
        stderr = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(stderr):
            install_multi_harness.setup_opencode(Path("/nonexistent-root"))
        return stderr.getvalue()

    def test_absent_config_creates_new_file(self):
        self.run_setup()
        data = json.loads(self.config.read_text(encoding="utf-8"))
        self.assertEqual(data["mcpServers"]["flowrail"]["command"], "flowrail")

    def test_valid_config_preserves_unrelated_fields_and_is_idempotent(self):
        original = {
            "theme": "dark",
            "mcpServers": {"mine": {"command": "mine", "args": []}},
        }
        self.config.write_text(json.dumps(original, indent=2), encoding="utf-8")
        self.run_setup()
        merged = json.loads(self.config.read_text(encoding="utf-8"))
        self.assertEqual(merged["theme"], "dark")
        self.assertEqual(merged["mcpServers"]["mine"]["command"], "mine")
        self.assertEqual(merged["mcpServers"]["flowrail"]["command"], "flowrail")
        first = self.config.read_bytes()
        self.run_setup()
        self.assertEqual(self.config.read_bytes(), first)

    def test_malformed_config_left_untouched_and_reports_failure(self):
        broken = b'{"theme": "dark", "mcpServers": {"mine": '
        self.config.write_bytes(broken)
        stderr = self.run_setup()
        self.assertEqual(self.config.read_bytes(), broken)
        self.assertIn("[ERROR]", stderr)

    def test_unreadable_config_left_untouched_and_reports_failure(self):
        self.config.mkdir()  # a directory cannot be read as a config file
        stderr = self.run_setup()
        self.assertTrue(self.config.is_dir())
        self.assertIn("[ERROR]", stderr)

    def test_non_object_config_left_untouched_and_reports_failure(self):
        payload = b'["not", "an", "object"]'
        self.config.write_bytes(payload)
        stderr = self.run_setup()
        self.assertEqual(self.config.read_bytes(), payload)
        self.assertIn("[ERROR]", stderr)


if __name__ == "__main__":
    unittest.main()
