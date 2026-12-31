#!/usr/bin/env python3
"""Write what a test run's results belong to: revision, target, configuration and test tools.

    run_info.py --out run-info.json -- <the command that runs the tests>
"""

import argparse
import datetime
import json
import os
import subprocess
import sys


def output(command):
    """The first line a command prints, or None when it can't be run."""
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=True)
    except (OSError, subprocess.CalledProcessError):
        return None
    lines = result.stdout.strip().splitlines()
    return lines[0] if lines else ""


def host_target():
    try:
        result = subprocess.run(["rustc", "-vV"], capture_output=True, text=True, check=True)
    except (OSError, subprocess.CalledProcessError):
        return None
    for line in result.stdout.splitlines():
        if line.startswith("host: "):
            return line[len("host: "):]
    return None


def run_info(command, environment):
    changed = output(["git", "status", "--porcelain", "--untracked-files=no"])
    return {
        "revision": output(["git", "rev-parse", "HEAD"]),
        "uncommitted_changes": None if changed is None else changed != "",
        "target": host_target(),
        "configuration": {
            "command": command,
            "environment": {
                name: value
                for name, value in sorted(environment.items())
                if name.startswith(("CARGO_PROFILE_", "PULSAR_")) or name == "RUSTFLAGS"
                if not any(secret in name for secret in ("TOKEN", "SECRET", "PASSWORD", "KEY"))
            },
        },
        "harness": {
            "nextest": output(["cargo", "nextest", "--version"]),
            "cargo": output(["cargo", "--version"]),
            "rustc": output(["rustc", "--version"]),
        },
        "run": environment.get("GITHUB_RUN_ID"),
        "written": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    with open(args.out, "w", encoding="utf-8") as file:
        json.dump(run_info(command, os.environ), file, indent=2)
        file.write("\n")


if __name__ == "__main__":
    sys.exit(main())
