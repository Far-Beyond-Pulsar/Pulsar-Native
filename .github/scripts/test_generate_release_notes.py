"""Tests of generate_release_notes.py: python -m unittest discover -s .github/scripts"""

import contextlib
import io
import sys
import unittest
from unittest import mock

# The tests ask nothing of GitHub, so they run where `requests` is not installed too.
sys.modules.setdefault("requests", mock.MagicMock())

import generate_release_notes as notes  # noqa: E402
import upgrade_sections  # noqa: E402

KNOWN = "Known Incompatibilities"
STEPS = "Migration Steps"


def titles(missing):
    return [title for title, _ in missing]


class RequiredSections(unittest.TestCase):
    def test_complete_notes_are_left_as_they_are(self):
        text = "## A Known Incompatibilities\n\n- None.\n\n## B Migration Steps\n\n- Reimport."
        self.assertEqual(notes.require_sections(text), text)

    def test_missing_sections_are_added_without_claiming_there_is_nothing(self):
        result = notes.require_sections("## Features\n\n- A thing.")
        self.assertEqual(notes.missing_sections(result), [])
        self.assertTrue(result.startswith("## Features\n\n- A thing."))
        self.assertEqual(result.count(upgrade_sections.NOT_ASSESSED), 2)

    def test_an_empty_section_is_replaced_not_repeated(self):
        text = "## Known Incompatibilities\n\n## Migration Steps\n\n- Reimport."
        self.assertEqual(titles(notes.missing_sections(text)), [KNOWN])
        result = notes.require_sections(text)
        self.assertEqual(result.count(KNOWN), 1)
        self.assertEqual(result.count(STEPS), 1)
        self.assertEqual(notes.missing_sections(result), [])


class UpgradeNotes(unittest.TestCase):
    def test_notes_are_read_from_the_commit_body(self):
        body = ["", "Some detail.", "BREAKING CHANGE: levels need", "re-saving.", "",
                "Migration: reimport meshes.", "Co-Authored-By: Someone"]
        self.assertEqual(notes.upgrade_notes(body), [
            "BREAKING CHANGE: levels need re-saving.",
            "Migration: reimport meshes.",
        ])

    def test_the_prompt_asks_for_both_sections_and_holds_the_notes(self):
        commit = {"message": "Change levels", "author": "a",
                  "upgrade_notes": ["Migration: re-save levels."]}
        prompt = notes.build_prompt("o", "r", "1.0.0", [commit])
        self.assertIn(KNOWN, prompt)
        self.assertIn(STEPS, prompt)
        self.assertIn("  Migration: re-save levels.", prompt)


class Script(unittest.TestCase):
    def test_what_the_script_prints_has_both_sections(self):
        argv = ["x", "--github-token", "t", "--repo-token", "t", "--repo-owner", "o",
                "--repo-name", "r", "--version", "1.0.0"]
        out = io.TextIOWrapper(io.BytesIO(), encoding="cp1252", write_through=True)
        with mock.patch.object(sys, "argv", argv), \
                mock.patch.object(notes, "fetch_commits", return_value=[{"message": "m", "author": "a"}]), \
                mock.patch.object(notes, "generate_release_notes", return_value="## Features\n\n- A."), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            notes.main()
        printed = out.buffer.getvalue().decode("utf-8")
        self.assertEqual(notes.missing_sections(printed), [])


if __name__ == "__main__":
    unittest.main()
