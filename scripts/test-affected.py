#!/usr/bin/env python3
"""Runs the tests that a change can affect, in one cargo build and one test run.

    python scripts/test-affected.py                 what differs from origin/main, submodules and uncommitted work included
    python scripts/test-affected.py --dry-run       only say what would run
    python scripts/test-affected.py --base <ref>
    python scripts/test-affected.py --path plugins/vendor/physics [--path ...]     these paths instead of a diff

It tests the crates with a changed file and the crates that depend on them directly. Crates further away are named and left
to the full run (`scripts/run-tests.sh --all`), which what goes to staging gets. A change outside every crate that can
reach all of them (Cargo.toml, .cargo, the toolchain) is named too: it needs the full run.
"""
import argparse
import json
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Built beside every test, as `just test-crate` does: the libraries the tests load at run time.
IMPLS = ["profiling_impl", "scenedb_impl", "pulsar_workspace_hack"]
FEATURES = "scenedb_impl/gpu"
# They depend on nearly everything, so as a dependent they would turn every change into a build of the whole engine.
# Changed themselves, they are tested.
GATHERING = {"pulsar_engine", "installed_plugins", "load_tester"}
EVERYTHING = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/")


def git(*args, cwd=ROOT):
    done = subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True, encoding="utf-8")
    return done.stdout if done.returncode == 0 else None


def changed_paths(base):
    """Files that differ from where the branch left `base`, those inside submodules by their own names."""
    fork = git("merge-base", base, "HEAD")
    if fork is None:
        sys.exit(f"no common commit with {base}: fetch it, or name another with --base")

    def walk(folder, since, prefix):
        raw = git("diff", "--raw", "--no-renames", "--abbrev=40", "--ignore-submodules=none", since, cwd=folder) or ""
        for line in raw.splitlines():
            meta, path = line.split("\t", 1)
            old_mode, new_mode, old, _ = meta[1:].split()[:4]
            inside = folder / path
            if "160000" in (old_mode, new_mode):
                # Without the old commit here, or without a checkout, the whole submodule counts as changed.
                if (inside / ".git").exists() and git("cat-file", "-e", old, cwd=inside) is not None:
                    yield from walk(inside, old, f"{prefix}{path}/")
                else:
                    yield f"{prefix}{path}/"
            else:
                yield f"{prefix}{path}"
        for path in (git("ls-files", "--others", "--exclude-standard", cwd=folder) or "").splitlines():
            yield f"{prefix}{path}"

    return sorted(set(walk(ROOT, fork.strip(), "")))


def packages():
    """{name: (folder relative to the root, names of the workspace packages it depends on)}"""
    done = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, capture_output=True,
                          text=True, encoding="utf-8")
    if done.returncode != 0:
        sys.exit(done.stderr.strip())
    found = json.loads(done.stdout)["packages"]
    names = {p["name"] for p in found}
    return {
        p["name"]: (
            pathlib.Path(p["manifest_path"]).parent.resolve().relative_to(ROOT).as_posix(),
            {d["name"] for d in p["dependencies"] if d["name"] in names},
        )
        for p in found
    }


def owners(path, crates):
    """The crates a changed path belongs to: the nearest crate folder above it, or every crate below it for a folder."""
    if path.endswith("/"):
        return {name for name, (folder, _) in crates.items() if f"{folder}/".startswith(path)}
    above = [(len(folder), name) for name, (folder, _) in crates.items() if folder != "." and path.startswith(f"{folder}/")]
    return {max(above)[1]} if above else set()


def affected(paths, crates):
    """(crates to test, crates further away, paths that need the full run, other paths outside every crate)"""
    changed, full, other = set(), [], []
    for path in paths:
        mine = owners(path, crates)
        changed |= mine
        if not mine:
            (full if path.startswith(EVERYTHING) else other).append(path)
    users = {name: {user for user, (_, needs) in crates.items() if name in needs} for name in crates}
    near = set(changed)
    for name in changed:
        near |= users[name] - GATHERING
    reached, todo = set(near), list(near)
    while todo:
        for user in users[todo.pop()] - reached:
            reached.add(user)
            todo.append(user)
    return sorted(near), sorted(reached - near), full, other


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="origin/main")
    parser.add_argument("--path", action="append", help="a changed file or folder (ending in /), instead of the diff")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    paths = args.path or changed_paths(args.base)
    test, further, full, other = affected(paths, packages())
    if full:
        print(f"these can change every crate, so this needs the full run (scripts/run-tests.sh --all): {', '.join(full)}")
    if other:
        print(f"in no crate, so no test here covers them: {', '.join(other)}")
    if further:
        print(f"{len(further)} crates further away are left to the full run: {', '.join(further)}")
    if not test:
        print("no crate has a changed file: nothing to test")
        return 0
    print(f"tests {len(test)} crates: {', '.join(test)}")
    selection = ["--release"]
    for name in [*test, *(i for i in IMPLS if i not in test)]:
        selection += ["-p", name]
    selection += ["--features", FEATURES]
    # One build of the libraries and every test program: cargo does not build `cdylib` targets for a test run.
    for command in (["cargo", "build", *selection, "--lib", "--tests"], ["cargo", "test", *selection, "--no-fail-fast"]):
        print(" ".join(command), flush=True)
        if not args.dry_run:
            code = subprocess.run(command, cwd=ROOT, env=os.environ).returncode
            if code != 0:
                return code
    return 0


if __name__ == "__main__":
    sys.exit(main())
