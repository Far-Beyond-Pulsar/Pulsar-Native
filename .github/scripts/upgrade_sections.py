"""The two sections that say what an upgrade breaks and what to do about it, which every release has."""

import re

# Every set of notes has these two sections, whatever the release holds: (title, H2 heading).
REQUIRED_SECTIONS = (
    ("Known Incompatibilities", "## \N{BROKEN HEART} Known Incompatibilities"),
    ("Migration Steps", "## \N{ANTICLOCKWISE DOWNWARDS AND UPWARDS OPEN CIRCLE ARROWS} Migration Steps"),
)
# Written when the model leaves a required section out. It must not claim there is nothing.
NOT_ASSESSED = "- Not assessed for this release. Check the changes and back up your project before upgrading."
# Lines of a commit message that say what an upgrade breaks or asks of the user.
UPGRADE_NOTE = re.compile(r"^(BREAKING[ -]CHANGE|Migration|Incompatible|Known issue)s?:", re.IGNORECASE)


def upgrade_notes(body_lines):
    """The upgrade notes in a commit body, each with the lines that continue its paragraph."""
    notes = []
    continuing = False
    for line in body_lines:
        line = line.strip()
        if UPGRADE_NOTE.match(line):
            notes.append(line)
            continuing = True
        elif continuing and line and not re.match(r"^[A-Za-z-]+:\s", line):
            notes[-1] += " " + line
        else:
            continuing = False
    return notes


def missing_sections(notes):
    """The required sections that the notes lack, or leave empty."""
    present = set()
    title = None
    for line in notes.splitlines():
        if line.startswith("## "):
            title = next((t for t, _ in REQUIRED_SECTIONS if t.lower() in line.lower()), None)
        elif title and line.strip():
            present.add(title)
    return [(t, heading) for t, heading in REQUIRED_SECTIONS if t not in present]


def require_sections(notes):
    """Return the notes with every required section, saying so where one was not written."""
    missing = missing_sections(notes)
    # An empty heading goes, so that the section is not there twice.
    for title, _ in missing:
        notes = re.sub(rf"(?im)^## .*{title}.*\n?", "", notes)
    added = [f"{heading}\n\n{NOT_ASSESSED}" for _, heading in missing]
    return "\n\n".join([notes.strip(), *added])
