#!/usr/bin/env python3
"""Run cargo-shear for the in-tree workspace crates only.

Submodule packages belong to their own repositories, and pulsar_workspace_hack
is a generated feature-pin crate (its deps are deliberately unused).
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path


def run(cmd: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, text=True, capture_output=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fix", action="store_true", help="remove unused dependencies")
    parser.add_argument("--deny-warnings", action="store_true", help="fail on warnings too")
    args = parser.parse_args()

    git = run(["git", "rev-parse", "--show-toplevel"], Path.cwd())
    if git.returncode != 0:
        print(git.stderr, file=sys.stderr)
        return git.returncode
    root = Path(git.stdout.strip())

    metadata = run(["cargo", "metadata", "--format-version", "1", "--no-deps"], root)
    if metadata.returncode != 0:
        print(metadata.stderr, file=sys.stderr)
        return metadata.returncode
    packages = json.loads(metadata.stdout)["packages"]

    tracked = set(
        subprocess.check_output(
            ["git", "-C", str(root), "ls-files", "-z"], text=True
        ).split("\0")
    )
    excludes = {"pulsar_workspace_hack"}
    for package in packages:
        manifest = Path(package["manifest_path"]).resolve()
        if str(manifest.relative_to(root.resolve())) not in tracked:
            excludes.add(package["name"])

    command = ["cargo", "shear", "--locked"]
    if args.fix:
        command.append("--fix")
    else:
        command += ["--format=json"]
    for name in sorted(excludes):
        command += ["--exclude", name]
    result = run(command, root)
    if args.fix:
        sys.stdout.write(result.stdout)
        sys.stderr.write(result.stderr)
        return result.returncode

    try:
        report = json.loads(result.stdout or "{}")
    except json.JSONDecodeError:
        sys.stderr.write(result.stderr)
        return result.returncode or 2
    findings = report.get("findings", [])
    errors = []
    warnings = []
    for finding in findings:
        location = finding.get("file") or "<workspace>"
        line = f"{location}: {finding['message']}"
        if finding["severity"] == "error":
            errors.append(line)
        elif args.deny_warnings:
            warnings.append(line)
    for line in errors + warnings:
        print(line, file=sys.stderr)
    if errors or warnings:
        return 1
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
