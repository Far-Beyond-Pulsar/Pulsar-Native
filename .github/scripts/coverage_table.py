#!/usr/bin/env python3
"""Print the line coverage of each crate, least covered first, as a Markdown table.

Reads `cargo llvm-cov report --json --summary-only` on standard input.
"""
import json
import pathlib
import sys


def crate_of(path, cache):
    """The directory of the nearest manifest above `path`."""
    for folder in pathlib.Path(path).parents:
        if folder not in cache:
            cache[folder] = (folder / "Cargo.toml").is_file()
        if cache[folder]:
            return folder
    return None


def main():
    files = json.load(sys.stdin)["data"][0]["files"]
    cache, crates = {}, {}
    for file in files:
        folder = crate_of(file["filename"], cache)
        if folder is None:
            continue
        lines = file["summary"]["lines"]
        here = pathlib.Path.cwd()
        name = folder.relative_to(here).as_posix() if folder.is_relative_to(here) else folder.name
        total = crates.setdefault(name, [0, 0])
        total[0] += lines["covered"]
        total[1] += lines["count"]
    print("| Crate | Lines never run | Lines | Run |")
    print("|---|--:|--:|--:|")
    for name, (covered, count) in sorted(crates.items(), key=lambda c: c[1][0] / max(c[1][1], 1)):
        print(f"| `{name}` | {count - covered:,} | {count:,} | {covered / max(count, 1):.0%} |")


if __name__ == "__main__":
    main()
