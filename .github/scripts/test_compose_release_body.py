"""Tests of compose_release_body.py: python -m unittest discover -s .github/scripts"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import compose_release_body as body
from upgrade_sections import NOT_ASSESSED, missing_sections

COMMITS = [
    ("abc1234", "Change levels", ["BREAKING CHANGE: old levels", "do not open.", "", "Migration: re-save them."]),
    ("def5678", "Fix a typo", []),
]


class Compose(unittest.TestCase):
    def test_complete_generated_notes_are_used_as_they_are(self):
        notes = "## Known Incompatibilities\n\n- None.\n\n## Migration Steps\n\n- None."
        self.assertEqual(body.compose(notes, True, COMMITS), notes)

    def test_the_commit_list_says_what_breaks_and_how_to_upgrade(self):
        for generated, succeeded in [("", True), ("half written", False), ("x" * (body.LIMIT + 1), True)]:
            text = body.compose(generated, succeeded, COMMITS)
            self.assertTrue(text.startswith("## What's Changed\n\n* Change levels (abc1234)\n* Fix a typo"))
            self.assertIn("Known Incompatibilities\n\n- BREAKING CHANGE: old levels do not open. (abc1234)", text)
            self.assertIn("Migration Steps\n\n- Migration: re-save them. (abc1234)", text)
            self.assertNotIn(NOT_ASSESSED, text)

    def test_the_placeholder_says_that_nothing_was_assessed(self):
        text = body.compose("", False, [])
        self.assertTrue(text.startswith(body.PLACEHOLDER))
        self.assertEqual(missing_sections(text), [])
        self.assertEqual(text.count(NOT_ASSESSED), 2)

    def test_a_list_that_does_not_fit_still_leaves_the_sections(self):
        commits = [(f"{n:07}", "s" * 100, ["Migration: " + "m" * 100]) for n in range(2_000)]
        text = body.compose("", False, commits)
        self.assertTrue(text.startswith(body.PLACEHOLDER))
        self.assertIn("more in the commits of this release.", text)
        self.assertEqual(missing_sections(text), [])
        self.assertLess(len(text), body.LIMIT)


class Script(unittest.TestCase):
    def test_it_reads_the_commits_since_the_previous_tag(self):
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]
        script = Path(body.__file__).resolve()
        with tempfile.TemporaryDirectory() as folder:
            for command in (
                ["init", "-q"],
                ["commit", "-q", "--allow-empty", "-m", "Before"],
                ["tag", "v1"],
                ["commit", "-q", "--allow-empty", "-m", "After", "-m", "Migration: reimport."],
            ):
                subprocess.run(git + command, cwd=folder, check=True)
            env = {**os.environ, "NOTES_AI": "", "NOTES_RESULT": "failure"}
            for tag, expected in [("v1", "* After ("), ("", body.PLACEHOLDER), ("gone", body.PLACEHOLDER)]:
                run = subprocess.run([sys.executable, script, "--previous", tag], cwd=folder, env=env,
                                     check=True, capture_output=True, encoding="utf-8")
                self.assertIn(expected, run.stdout)
                self.assertNotIn("Before", run.stdout)
                self.assertEqual(missing_sections(run.stdout), [])


if __name__ == "__main__":
    unittest.main()
