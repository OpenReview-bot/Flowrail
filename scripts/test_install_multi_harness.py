#!/usr/bin/env python3
"""Regression tests for install_multi_harness (issues #33, #66)."""

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import install_multi_harness
import install_multi_harness as imh


class LinkSafeTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        td = Path(self._tmp.name)
        self.src = td / "repo" / "skills" / "my-skill"
        self.src.mkdir(parents=True)
        (self.src / "SKILL.md").write_text("flowrail version")
        self.dest_dir = td / "home" / "skills"
        self.dest_dir.mkdir(parents=True)
        self.dest = self.dest_dir / "my-skill"

    def make_user_dir(self):
        self.dest.mkdir(parents=True)
        sentinel = self.dest / "sentinel.txt"
        sentinel.write_text("USER DATA - DO NOT LOSE")
        return sentinel

    def test_existing_user_directory_preserved_by_default(self):
        sentinel = self.make_user_dir()
        imh.link_safe(self.src, self.dest, "skill")
        self.assertFalse(self.dest.is_symlink())
        self.assertTrue(sentinel.exists())
        self.assertEqual(sentinel.read_text(), "USER DATA - DO NOT LOSE")

    def test_install_skills_preserves_colliding_user_directory(self):
        sentinel = self.make_user_dir()
        imh.install_skills(self.src.parent, self.dest_dir, "Claude")
        self.assertFalse(self.dest.is_symlink())
        self.assertEqual(sentinel.read_text(), "USER DATA - DO NOT LOSE")

    def test_existing_unrelated_file_preserved_by_default(self):
        self.dest.write_text("user file")
        imh.link_safe(self.src, self.dest, "skill")
        self.assertFalse(self.dest.is_symlink())
        self.assertEqual(self.dest.read_text(), "user file")

    def test_foreign_symlink_preserved_by_default(self):
        other = Path(self._tmp.name) / "elsewhere"
        other.mkdir()
        self.dest.symlink_to(other)
        imh.link_safe(self.src, self.dest, "skill")
        self.assertTrue(self.dest.is_symlink())
        self.assertEqual(self.dest.resolve(), other.resolve())

    def test_fresh_destination_is_linked(self):
        imh.link_safe(self.src, self.dest, "skill")
        self.assertTrue(self.dest.is_symlink())
        self.assertEqual(self.dest.resolve(), self.src.resolve())

    def test_correct_existing_link_is_idempotent(self):
        self.dest.symlink_to(self.src)
        imh.link_safe(self.src, self.dest, "skill")
        self.assertTrue(self.dest.is_symlink())
        self.assertEqual(self.dest.resolve(), self.src.resolve())
        backups = [p for p in self.dest_dir.iterdir() if "backup" in p.name]
        self.assertEqual(backups, [])

    def test_explicit_replace_backs_up_user_directory(self):
        sentinel = self.make_user_dir()
        imh.link_safe(self.src, self.dest, "skill", replace=True)
        self.assertTrue(self.dest.is_symlink())
        self.assertEqual(self.dest.resolve(), self.src.resolve())
        # Backup must live outside the harness skills directory so skill loaders do not scan it.
        in_skills_backups = [p for p in self.dest_dir.iterdir() if "backup" in p.name]
        self.assertEqual(in_skills_backups, [])
        backup_root = self.dest_dir.parent / ".flowrail-backups" / self.dest_dir.name
        backups = list(backup_root.glob("my-skill.flowrail-backup-*/my-skill"))
        self.assertEqual(len(backups), 1)
        self.assertEqual((backups[0] / "sentinel.txt").read_text(), "USER DATA - DO NOT LOSE")
        self.assertFalse(sentinel.exists())

    def test_repeated_replace_creates_distinct_non_colliding_backups(self):
        self.make_user_dir()
        imh.link_safe(self.src, self.dest, "skill", replace=True)
        self.dest.unlink()
        self.dest.mkdir(parents=True)
        (self.dest / "sentinel.txt").write_text("SECOND VERSION")
        imh.link_safe(self.src, self.dest, "skill", replace=True)
        backup_root = self.dest_dir.parent / ".flowrail-backups" / self.dest_dir.name
        backups = sorted(
            (p / "sentinel.txt").read_text()
            for p in backup_root.glob("my-skill.flowrail-backup-*/my-skill")
        )
        self.assertEqual(backups, ["SECOND VERSION", "USER DATA - DO NOT LOSE"])

    def test_failed_link_creation_restores_original_on_replace(self):
        sentinel = self.make_user_dir()
        with mock.patch.object(Path, "symlink_to", side_effect=OSError("boom")):
            imh.link_safe(self.src, self.dest, "skill", replace=True)
        self.assertFalse(self.dest.is_symlink())
        self.assertTrue(self.dest.is_dir())
        self.assertEqual(sentinel.read_text(), "USER DATA - DO NOT LOSE")

    def test_failed_link_creation_leaves_conflict_untouched_by_default(self):
        sentinel = self.make_user_dir()
        with mock.patch.object(Path, "symlink_to", side_effect=OSError("boom")):
            imh.link_safe(self.src, self.dest, "skill")
        self.assertFalse(self.dest.is_symlink())
        self.assertEqual(sentinel.read_text(), "USER DATA - DO NOT LOSE")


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
