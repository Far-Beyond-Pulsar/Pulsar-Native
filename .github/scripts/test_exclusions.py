"""CI leaves out only the tests .config/test-exclusions.toml names, each with a reason and a review date.

`python3 .github/scripts/test_exclusions.py --write` writes the default filter of .config/nextest.toml from
that list. Run without arguments by `unittest`, it checks that the two agree.
"""

import datetime
import pathlib
import sys
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
PLATFORMS = {"linux": 'cfg(target_os = "linux")', "windows": 'cfg(windows)', "macos": 'cfg(target_os = "macos")'}
BEGIN, END = "# BEGIN {} (test-exclusions.toml)\n", "# END {}\n"


def problems(entries, today):
    wrong = []
    for entry in entries:
        name = entry.get("tests") or entry.get("package") or "(no tests)"
        name = " ".join(name.split())
        if bool(entry.get("tests")) == bool(entry.get("package")):
            wrong.append(f"{name}: one of `tests` and `package`")
        if not str(entry.get("reason", "")).strip():
            wrong.append(f"{name}: no reason")
        platforms = entry.get("platforms", [])
        if not platforms or set(platforms) - set(PLATFORMS):
            wrong.append(f"{name}: platforms are some of {', '.join(PLATFORMS)}")
        if not entry.get("review_by"):
            wrong.append(f"{name}: no review_by")
        elif datetime.date.fromisoformat(str(entry["review_by"])) < today:
            wrong.append(f"{name}: review was due {entry['review_by']}")
    return wrong


def expression(entries):
    clauses = "\n    | ".join("(" + entry["tests"].replace("\n", "\n    ") + ")" for entry in entries)
    return f'default-filter = """\nnot (\n    {clauses}\n)\n"""\n'


def generated(entries):
    """The two blocks of nextest.toml: the filter every platform has, and what one has on top of it."""
    filters = [entry for entry in entries if entry.get("tests")]
    everywhere = [entry for entry in filters if set(entry["platforms"]) == set(PLATFORMS)]
    extra = ""
    for platform, cfg in PLATFORMS.items():
        here = [entry for entry in filters if platform in entry["platforms"]]
        if len(here) != len(everywhere):
            extra += f"[[profile.ci.overrides]]\nplatform = '{cfg}'\n{expression(here)}\n"
    return {"the default filter": expression(everywhere) if everywhere else "", "one platform's filter": extra}


def render(nextest, entries):
    for name, text in generated(entries).items():
        begin, end = BEGIN.format(name), END.format(name)
        head, rest = nextest.split(begin)
        _, tail = rest.split(end)
        nextest = head + begin + text + end + tail
    return nextest


def load():
    with open(ROOT / ".config/test-exclusions.toml", "rb") as file:
        return tomllib.load(file).get("exclude", [])


def nextest_path():
    return ROOT / ".config/nextest.toml"


class TestExclusions(unittest.TestCase):
    entry = dict(tests="binary(a)", platforms=["linux", "windows", "macos"], reason="r", review_by="2026-02-01")
    today = datetime.date(2026, 1, 2)

    def test_every_exclusion_has_a_reason_and_a_date_to_come(self):
        self.assertEqual(problems(load(), datetime.date.today()), [])

    def test_the_nextest_filter_is_the_one_the_list_says(self):
        nextest = nextest_path().read_text(encoding="utf-8")
        self.assertEqual(render(nextest, load()), nextest, "run test_exclusions.py --write")

    def test_the_packages_left_out_are_the_ones_the_test_script_leaves_out(self):
        script = (ROOT / "scripts/run-tests.sh").read_text(encoding="utf-8")
        listed = {entry["package"] for entry in load() if entry.get("package")}
        # `--exclude "$name"` leaves out the submodules' crates, which their own repositories test.
        words = script.replace("(", " ").replace(")", " ").split()
        named = {words[i + 1] for i, word in enumerate(words[:-1]) if word == "--exclude" and words[i + 1][0] != '"'}
        self.assertEqual(named, listed)

    def test_a_late_or_empty_entry_is_refused(self):
        self.assertEqual(problems([self.entry], self.today), [])
        self.assertEqual(len(problems([dict(self.entry, review_by="2026-01-01")], self.today)), 1)
        self.assertEqual(len(problems([dict(self.entry, reason=" ", platforms=["beos"])], self.today)), 2)

    def test_an_exclusion_of_one_platform_goes_to_that_platform_alone(self):
        windows = dict(self.entry, tests="binary(b)", platforms=["windows"])
        blocks = generated([self.entry, windows])
        self.assertNotIn("binary(b)", blocks["the default filter"])
        parsed = tomllib.loads(blocks["one platform's filter"])["profile"]["ci"]["overrides"]
        self.assertEqual([override["platform"] for override in parsed], ["cfg(windows)"])
        self.assertIn("binary(a)", parsed[0]["default-filter"])
        self.assertIn("binary(b)", parsed[0]["default-filter"])


if __name__ == "__main__":
    if sys.argv[1:] == ["--write"]:
        path = nextest_path()
        path.write_text(render(path.read_text(encoding="utf-8"), load()), encoding="utf-8", newline="\n")
    else:
        unittest.main()
