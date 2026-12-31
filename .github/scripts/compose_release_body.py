#!/usr/bin/env python3
"""
Write the body of a release: the generated notes, else the list of commits since the previous tag, else a
placeholder. Whichever it is, it says what does not work with the release and how to upgrade.

The notes come in NOTES_AI and the result of the job that wrote them in NOTES_RESULT.
"""

import argparse
import os
import re
import subprocess
import sys

from upgrade_sections import REQUIRED_SECTIONS, missing_sections, require_sections, upgrade_notes

# A release body holds 125,000 characters. The rest is for these sections and the audit's.
LIMIT = 100_000
SECTION_LIMIT = 5_000
PLACEHOLDER = "Release notes coming soon."


def commits_since(previous):
    """(short hash, subject, body lines) of each commit since the tag `previous`; none without a tag."""
    if not previous:
        return []
    log = subprocess.run(
        ["git", "log", f"{previous}..HEAD", "--format=%h%x1f%s%x1f%b%x1e"],
        check=True, capture_output=True, encoding="utf-8", errors="replace",
    ).stdout
    commits = []
    for entry in filter(None, (entry.strip("\n") for entry in log.split("\x1e"))):
        short, subject, body = entry.split("\x1f", 2)
        commits.append((short, subject, body.splitlines()))
    return commits


def commit_sections(commits):
    """The required sections that the commits' own upgrade notes fill."""
    found = {title: [] for title, _ in REQUIRED_SECTIONS}
    for short, _, body in commits:
        for note in upgrade_notes(body):
            migration = re.match("migration", note, re.IGNORECASE)
            title = "Migration Steps" if migration else "Known Incompatibilities"
            found[title].append(f"- {note} ({short})")
    sections = []
    for title, heading in REQUIRED_SECTIONS:
        lines, length = [], 0
        for line in found[title]:
            length += len(line) + 1
            if length > SECTION_LIMIT:
                lines.append(f"- {len(found[title]) - len(lines)} more in the commits of this release.")
                break
            lines.append(line)
        if lines:
            sections.append(f"{heading}\n\n" + "\n".join(lines))
    return sections


def compose(generated, succeeded, commits):
    """The body of the release, without the audit."""
    if succeeded and generated.strip() and len(generated) <= LIMIT:
        body = generated.strip()
        return require_sections(body) if missing_sections(body) else body
    listed = "## What's Changed\n\n" + "\n".join(f"* {subject} ({short})" for short, subject, _ in commits)
    body = listed if commits and len(listed) <= LIMIT else PLACEHOLDER
    return require_sections("\n\n".join([body, *commit_sections(commits)]))


def main():
    # The headings have emoji, which the default encoding of some consoles lacks.
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", default="", help="The previous release tag.")
    previous = parser.parse_args().previous
    try:
        commits = commits_since(previous)
    except (OSError, subprocess.CalledProcessError) as error:
        # Missing notes never stop a release.
        print(f"::warning::The commits since {previous} could not be read: {error}", file=sys.stderr)
        commits = []
    print(compose(os.environ.get("NOTES_AI", ""), os.environ.get("NOTES_RESULT") == "success", commits))


if __name__ == "__main__":
    main()
