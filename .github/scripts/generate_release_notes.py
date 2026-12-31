#!/usr/bin/env python3
"""
Generate structured release notes using GitHub Models API.
Uses official GitHub Models API with PAT authentication.
"""

import requests
import json
import argparse
import re
import sys

# Every set of notes has these two sections, whatever the release holds: (title, H2 heading).
REQUIRED_SECTIONS = (
    ("Known Incompatibilities", "## \N{BROKEN HEART} Known Incompatibilities"),
    ("Migration Steps", "## \N{ANTICLOCKWISE DOWNWARDS AND UPWARDS OPEN CIRCLE ARROWS} Migration Steps"),
)
# Written when the model leaves a required section out. It must not claim there is nothing.
NOT_ASSESSED = "- Not assessed for this release. Check the changes and back up your project before upgrading."
# Lines of a commit message that say what an upgrade breaks or asks of the user.
UPGRADE_NOTE = re.compile(r"^(BREAKING[ -]CHANGE|Migration|Incompatible|Known issue)s?:", re.IGNORECASE)

def get_args():
    """Parse and return command-line arguments."""
    parser = argparse.ArgumentParser(description="Generate structured release notes with GitHub Models API.")
    parser.add_argument("--github-token", required=True, help="GitHub PAT with models:read permission (GitHub Models API).")
    parser.add_argument("--repo-token", required=True, help="GitHub token for REST API access (GITHUB_TOKEN).")
    parser.add_argument("--repo-owner", required=True, help="Repository owner.")
    parser.add_argument("--repo-name", required=True, help="Repository name.")
    parser.add_argument("--version", required=True, help="Current version being released.")
    parser.add_argument("--prev-tag", default="", help="Previous release tag to compare against. If empty, fetches all commits.")
    parser.add_argument("--model", default="gpt-4o", help="Model to use (default: gpt-4o).")
    return parser.parse_args()


BODY_PREVIEW_CHARS = 300


def read_json(response, request_name):
    """Return the parsed JSON body, or raise naming the request and the start of the body."""
    content_type = response.headers.get("Content-Type", "")
    body = response.text
    preview = body[:BODY_PREVIEW_CHARS]
    details = (
        f"status {response.status_code}, content-type '{content_type or 'none'}', "
        f"{len(response.content)} bytes, body starts: {preview!r}"
    )
    if response.status_code != 200:
        raise Exception(f"{request_name} failed: {details}")
    if not body.strip():
        raise Exception(f"{request_name} returned an empty body: {details}")
    if "json" not in content_type.lower():
        raise Exception(f"{request_name} did not return JSON: {details}")
    try:
        return response.json()
    except ValueError as e:
        raise Exception(f"{request_name} returned invalid JSON ({e}): {details}")


def fetch_commits(github_token, repo_owner, repo_name, prev_tag, current_tag="HEAD"):
    """Fetch commits between two refs using the GitHub REST API."""
    headers = {
        "Authorization": f"Bearer {github_token}",
        "Accept": "application/vnd.github+json",
    }
    if prev_tag:
        url = f"https://api.github.com/repos/{repo_owner}/{repo_name}/compare/{prev_tag}...{current_tag}"
        response = requests.get(url, headers=headers, timeout=30)
        data = read_json(response, f"GitHub compare API ({prev_tag}...{current_tag})")
        raw_commits = data.get("commits", [])
    else:
        # No previous tag — fetch the most recent 100 commits
        url = f"https://api.github.com/repos/{repo_owner}/{repo_name}/commits?per_page=100"
        response = requests.get(url, headers=headers, timeout=30)
        raw_commits = read_json(response, "GitHub commits API")

    commits = []
    for c in raw_commits:
        lines = c["commit"]["message"].split("\n")
        message = lines[0]  # subject line only, and below it the upgrade notes
        notes = upgrade_notes(lines[1:])
        author = c["author"]["login"] if c.get("author") else c["commit"]["author"]["name"]
        commits.append({"sha": c["sha"], "message": message, "author": author, "upgrade_notes": notes})
    return commits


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


def build_prompt(repo_owner, repo_name, version, commits):
    """Build the prompt for generating release notes."""
    if not commits:
        return None
    
    commits_text = "\n".join([
        f"- {commit['message']} (by {commit['author']})"
        + "".join(f"\n  {note}" for note in commit.get("upgrade_notes", []))
        for commit in commits
    ])
    
    return f"""Generate structured release notes for version {version} of {repo_owner}/{repo_name}.

Commits since last release:
{commits_text}

Please analyze these commits and categorize the changes into sections. Use these sections in this order and include the emoji in the H2 heading:
- **✨ Highlights**: 2 to 5 most important user-facing changes
- **⚠️ Breaking Changes**: Any breaking changes (see special rules below)
- **💔 Known Incompatibilities**: Projects, saved files, plugins or platforms that do not work with this version (required)
- **🔄 Migration Steps**: What a user or plugin author does to upgrade, in order (required)
- **🚀 Features**: New functionality or capabilities
- **🛠️ Improvements**: Enhancements to existing features
- **🐛 Bug Fixes**: Corrections to defects
- **⚡ Performance**: Speed, memory, or efficiency improvements
- **🔒 Security**: Vulnerability fixes or security hardening
- **🧩 Plugin API**: Changes that affect plugin authors, even if not breaking
- **📚 Documentation**: Documentation updates
- **🧰 Developer Experience**: Tooling, build system, CI, scripts, tests, or internal workflows
- **🧹 Internal**: Refactoring, dependencies, code cleanup

Breaking changes rules:
- If any change is a breaking change to the plugins API, include a GitHub CAUTION callout under the **Breaking Changes** section.
- Use the exact format:
> [!CAUTION]
> Breaking change: <short description>
- If there are multiple breaking changes, include multiple callouts.

Known Incompatibilities and Migration Steps rules:
- Both sections are required in every release, even when there is nothing to report.
- Base them only on the commits and the upgrade notes under them. Do not invent steps.
- If the commits show none, write "- None found in the changes of this release."

Formatting rules (strict):
- Use GitHub Markdown with H2 headings (e.g. "## Features").
- One blank line between sections, and one blank line between a heading and its list.
- Use '-' bullet points only, no nested lists.
- Each bullet: short sentence, sentence case, ends with a period.
- Each bullet MUST include GitHub mentions for everyone involved in the commit (author and any co-authors).
- Use @username mentions when available; otherwise include the provided name as plain text.
- No trailing whitespace.

General guidelines:
- If a section has no items, omit that section entirely, except the two required ones.
- Merge similar commits into single entries when appropriate.
- Focus on user-facing changes for Highlights, Features, Improvements, Bug Fixes.
- Place technical/infrastructure changes in Developer Experience or Internal.

Return ONLY the markdown content without code fences or explanations/anecdotes."""

def generate_release_notes(github_token, model, prompt):
    """Call GitHub Models API to generate release notes."""
    headers = {
        "Authorization": f"Bearer {github_token}",
        "Accept": "application/vnd.github+json",
        "Content-Type": "application/json"
    }
    
    data = {
        "model": model,
        "messages": [
            {"role": "user", "content": prompt}
        ],
        "temperature": 0.3,
        "max_tokens": 2000
    }
    
    response = requests.post(
        "https://models.github.ai/inference/chat/completions",
        headers=headers,
        json=data,
        timeout=30
    )
    
    request_name = f"GitHub Models API (model '{model}')"
    result = read_json(response, request_name)
    try:
        return result['choices'][0]['message']['content'].strip()
    except (KeyError, IndexError, TypeError, AttributeError):
        raise Exception(f"{request_name} returned no message content: {response.text[:BODY_PREVIEW_CHARS]!r}")

def main():
    # The headings have emoji, which the default encoding of some consoles lacks.
    sys.stdout.reconfigure(encoding="utf-8")
    args = get_args()
    
    try:
        commits = fetch_commits(
            github_token=args.repo_token,
            repo_owner=args.repo_owner,
            repo_name=args.repo_name,
            prev_tag=args.prev_tag,
        )

        prompt = build_prompt(
            repo_owner=args.repo_owner,
            repo_name=args.repo_name,
            version=args.version,
            commits=commits,
        )
        
        if not prompt:
            print("## What's Changed\n\nNo commits found since last release.", file=sys.stderr)
            sys.exit(1)
        
        release_notes = generate_release_notes(
            github_token=args.github_token,
            model=args.model,
            prompt=prompt
        )
        
        missing = missing_sections(release_notes)
        if missing:
            print(f"Warning: the model left out: {', '.join(t for t, _ in missing)}", file=sys.stderr)

        # Output the release notes
        print(require_sections(release_notes))
        
    except Exception as e:
        print(f"Error: {e}", file=sys.stderr)
        sys.exit(1)

if __name__ == "__main__":
    main()
