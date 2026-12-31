"""The CI page of the documentation names only files that exist."""

import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
PAGE = ROOT / "docs" / "public" / "docs" / "engine-dev" / "building" / "ci.md"
# Named by the page, and in other repositories.
ELSEWHERE = {"mac.yml", "sdk-release.yml", "scripts/build-versions.mjs"}


def missing(text, root):
    names = set(re.findall(r"`((?:scripts|architecture|\.github)/[\w./-]+)", text))
    names |= set(re.findall(r"`([\w-]+\.yml)`", text))
    wrong = []
    for name in sorted(names - ELSEWHERE):
        path = root / name if "/" in name else root / ".github" / "workflows" / name
        if not path.exists():
            wrong.append(name)
    return wrong


class CiDocs(unittest.TestCase):
    def test_a_file_that_is_gone_is_found(self):
        self.assertEqual(missing("`scripts/gone.sh` and `gone.yml`", ROOT), ["gone.yml", "scripts/gone.sh"])

    @unittest.skipUnless(PAGE.is_file(), "the docs submodule is not checked out")
    def test_the_page_names_files_that_exist(self):
        self.assertEqual(missing(PAGE.read_text(encoding="utf-8"), ROOT), [])


if __name__ == "__main__":
    unittest.main()
