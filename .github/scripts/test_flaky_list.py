"""A test is retried only when .config/flaky-tests.toml says who fixes it and by when."""

import datetime
import pathlib
import re
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
FIELDS = ("name", "owner", "issue", "remove_when", "review_by")


def retries(nextest):
    """Every `retries` or `flaky-result` setting of a nextest configuration, with its test filter."""
    found = []
    for profile_name, profile in nextest.get("profile", {}).items():
        tables = [(profile_name, profile)]
        tables += [(override.get("filter", profile_name), override) for override in profile.get("overrides", [])]
        for where, table in tables:
            if table.get("retries") or "flaky-result" in table:
                found.append(where)
    return found


def problems(nextest, flaky, today):
    wrong = []
    entries = flaky.get("test", [])
    for entry in entries:
        name = entry.get("name", "(no name)")
        missing = [field for field in FIELDS if not str(entry.get(field, "")).strip()]
        if missing:
            wrong.append(f"{name}: no {', '.join(missing)}")
            continue
        if datetime.date.fromisoformat(str(entry["review_by"])) < today:
            wrong.append(f"{name}: review was due {entry['review_by']}")
    for where in retries(nextest):
        if not any(re.search(rf"(?<![\w:]){re.escape(e.get('name', ''))}(?![\w:])", where) for e in entries if e.get("name")):
            wrong.append(f"retries without an entry in flaky-tests.toml: {where.strip()}")
    return wrong


def load(name):
    with open(ROOT / ".config" / name, "rb") as file:
        return tomllib.load(file)


class FlakyTests(unittest.TestCase):
    today = datetime.date(2026, 1, 2)
    entry = dict(name="a::b", owner="o", issue="i", remove_when="r", review_by="2026-02-01")

    def test_the_repository_keeps_the_rule(self):
        self.assertEqual(problems(load("nextest.toml"), load("flaky-tests.toml"), datetime.date.today()), [])

    def test_a_retry_needs_an_entry(self):
        nextest = {"profile": {"ci": {"overrides": [{"filter": "test(=a::b)", "retries": 2}]}}}
        self.assertEqual(len(problems(nextest, {}, self.today)), 1)
        self.assertEqual(problems(nextest, {"test": [self.entry]}, self.today), [])

    def test_a_retry_of_every_test_is_refused(self):
        nextest = {"profile": {"ci": {"retries": 1}}}
        self.assertEqual(len(problems(nextest, {"test": [self.entry]}, self.today)), 1)

    def test_an_entry_needs_its_fields_and_a_date_to_come(self):
        self.assertEqual(len(problems({}, {"test": [{"name": "a::b"}]}, self.today)), 1)
        late = dict(self.entry, review_by="2026-01-01")
        self.assertEqual(len(problems({}, {"test": [late]}, self.today)), 1)


if __name__ == "__main__":
    unittest.main()
