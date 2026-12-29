#!/usr/bin/env python3
"""Inherit in-tree dependencies from the workspace root with cargo-autoinherit.

Submodule crates belong to their own repositories and are excluded. A few in-tree
packages keep a dependency inline because edition 2021 workspace inheritance
cannot express a differing `default-features` value (or renamed package).
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

# Packages whose manifests need an inline dependency that workspace inheritance
# cannot express (default-features conflicts or a renamed package path).
INLINE_PACKAGES = {
    "catalog_fixture_plugin",
    "installed_plugins",
    "lifecycle_fixture_plugin",
    "pulsar-relay",
    "pulsar_game",
    "pulsar_platforms",
    "pulsar_workspace_hack",
    "sprite_editor_plugin",
    "trait_fixture_plugin",
    "ui_build",
    "ui_log_viewer",
    "wgpui-base",
}


def run(cmd: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, text=True, capture_output=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if any manifest would change")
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
    excludes = set(INLINE_PACKAGES)
    manifests = {root / "Cargo.toml"}
    for package in packages:
        manifest = Path(package["manifest_path"]).resolve()
        rel = str(manifest.relative_to(root.resolve()))
        if rel not in tracked:
            excludes.add(package["name"])
        else:
            manifests.add(manifest)

    before = {path: path.read_bytes() for path in manifests if path.exists()}
    command = ["cargo", "autoinherit"]
    for name in sorted(excludes):
        command += ["-e", name]
    result = run(command, root)
    if result.returncode != 0:
        print(result.stderr, file=sys.stderr)
        if "no such command" in result.stderr or "no such subcommand" in result.stderr:
            print(
                "Install it with `cargo install --locked cargo-autoinherit` (0.1.6).",
                file=sys.stderr,
            )
        return result.returncode

    changed = sorted(path for path, data in before.items() if path.read_bytes() != data)
    if args.check:
        for path in changed:
            path.write_bytes(before[path])
        if changed:
            print(
                "workspace dependencies are not inherited; run `just workspace-deps`:",
                file=sys.stderr,
            )
            for path in changed:
                print(f"  {path.relative_to(root)}", file=sys.stderr)
            return 1
        return 0

    for path in changed:
        print(f"updated {path.relative_to(root)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
