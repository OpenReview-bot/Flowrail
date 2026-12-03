#!/usr/bin/env python3
"""Regression tests for install_multi_harness link safety (issue #66).

Run: python3 -m unittest scripts.test_install_multi_harness
     python3 scripts/test_install_multi_harness.py
"""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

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
        backups = [p for p in self.dest_dir.iterdir() if "backup" in p.name]
        self.assertEqual(len(backups), 1)
        self.assertEqual((backups[0] / "sentinel.txt").read_text(), "USER DATA - DO NOT LOSE")
        self.assertFalse(sentinel.exists())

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


if __name__ == "__main__":
    unittest.main()
