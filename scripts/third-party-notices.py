#!/usr/bin/env python3
"""Write the third-party licence notices of a release, or check the licence policy.

    scripts/third-party-notices.py --target <triple> --features <list> --root <package>... --out <file>
    scripts/third-party-notices.py --check

The notices cover the crates the named packages link, read from `cargo metadata`, with the licence files
each crate ships. A crate that ships none gets the standard text of its licence. `--extra NAME=FILE`
adds what Cargo does not know about (DirectML, the Rust standard library).

`--check` fails when a crate of the workspace, with every feature on, has a licence that ALLOWED does
not satisfy. Vendored copies of other people's crates count as third-party.

The editor writes the same kind of file beside a packaged game
(crates/core/pulsar_platforms/src/notices.rs); the standard texts are shared with it.
"""
import argparse
import json
import os
import re
import subprocess
import sys

# Licences a release may carry. Adding one is a decision: it says the engine and every game made
# with it can meet that licence's terms.
ALLOWED = {
    "0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0", "CDLA-Permissive-2.0",
    "ISC", "MIT", "MIT-0", "MPL-2.0", "MPL-2.0+", "Unicode-3.0", "Unlicense", "Zlib",
    # The fonts egui carries.
    "OFL-1.1", "Ubuntu-font-1.0",
}

OUR_REPOSITORIES = "github.com/Far-Beyond-Pulsar/"

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TEXTS = os.path.join(ROOT, "crates", "core", "pulsar_platforms", "licenses", "spdx")
LICENSE_NAME = re.compile(r"(?i)^(licen[cs]e|copying|copyright|notice|unlicense|third.?party)")
NOT_A_TEXT = (".rs", ".py", ".c", ".h", ".cpp", ".js", ".toml", ".json")

PREAMBLE = """THIRD-PARTY SOFTWARE NOTICES

This software contains the components listed below, each under its own licence. The licence texts
follow the list.

Components under the Mozilla Public License 2.0 (MPL-2.0), Pulsar Engine among them, are available in
source form at the address listed beside each. The MPL covers its own files only: a game may be
licensed on any terms, but it must say where the source of the MPL files it contains can be had, and
changes to those files stay under the MPL.
"""


def tokens(expression):
    return re.findall(r"\(|\)|[^\s()]+", expression.replace("/", " OR "))


def satisfied(expression):
    """Whether ALLOWED satisfies an SPDX expression. `A WITH exception` counts as `A`."""
    left = tokens(expression)

    def either():
        value = both()
        while left and left[0] == "OR":
            left.pop(0)
            value = both() or value
        return value

    def both():
        value = one()
        while left and left[0] == "AND":
            left.pop(0)
            value = one() and value
        return value

    def one():
        token = left.pop(0)
        if token == "(":
            value = either()
            left.pop(0)
            return value
        if left and left[0] == "WITH":
            del left[:2]
        return token in ALLOWED

    return either()


def metadata(args, more=()):
    command = ["cargo", "metadata", "--locked", "--format-version", "1"]
    if args.target:
        command += ["--filter-platform", args.target]
    if args.features:
        command += ["--features", args.features]
    command += more
    return json.loads(subprocess.check_output(command, cwd=ROOT).decode("utf-8"))


def linked(data, roots):
    """The packages `roots` link: normal dependencies, followed to the end."""
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    members = set(data["workspace_members"])
    found = [i for i in members if packages[i]["name"] in roots]
    missing = set(roots) - {packages[i]["name"] for i in found}
    if missing:
        sys.exit("not in the workspace: " + ", ".join(sorted(missing)))
    seen = set(found)
    while found:
        for dependency in nodes[found.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                found.append(dependency["pkg"])
    return [packages[i] for i in seen]


def read(path):
    with open(path, encoding="utf-8", errors="replace") as file:
        return file.read().replace("\r\n", "\n").strip()


def files_in(folder, deep):
    found = []
    for current, folders, files in os.walk(folder):
        # libgit2's winhttp headers are for a toolchain no release is built with.
        folders[:] = sorted(f for f in folders if deep and f not in (".git", "target", "winhttp"))
        for name in sorted(files):
            if LICENSE_NAME.match(name) and not name.lower().endswith(NOT_A_TEXT):
                found.append(os.path.join(current, name))
    return found


def license_files(package):
    folder = os.path.dirname(package["manifest_path"])
    # A -sys crate carries the C library it builds, with that library's licence further down.
    found = files_in(folder, package["name"].endswith("-sys"))
    named = package.get("license_file")
    if named:
        path = os.path.normpath(os.path.join(folder, named))
        if os.path.isfile(path) and path not in found:
            found.append(path)
    # A crate of a Git repository often leaves the licence at the repository's root.
    if not found and (package["source"] or "").startswith("git+"):
        while not os.path.exists(os.path.join(folder, ".git")):
            parent = os.path.dirname(folder)
            if parent == folder:
                break
            folder = parent
            found = files_in(folder, False)
            if found:
                break
    return found


def is_ours(package):
    """A path package is the engine's own, under LICENSE.md, unless its manifest names somebody else's
    repository: then it is a vendored copy of their crate."""
    repository = package.get("repository")
    return package["source"] is None and (not repository or OUR_REPOSITORIES in repository)


def source_of(package):
    source = package["source"] or ""
    if source.startswith("registry+"):
        return "https://crates.io/crates/{}/{}".format(package["name"], package["version"])
    if source.startswith("git+"):
        return source[4:]
    ours = "https://github.com/Far-Beyond-Pulsar/Pulsar-Native"
    if is_ours(package):
        return ours
    # The copy that ships, with our changes, and where it came from.
    return "{} (a copy of {})".format(ours, package["repository"])


def standard_texts(package):
    ids = [t for t in tokens(package["license"] or "") if os.path.isfile(os.path.join(TEXTS, t + ".txt"))]
    if not ids:
        sys.exit("{} {} has no licence file and no standard text for '{}'".format(
            package["name"], package["version"], package["license"]))
    # With a choice, one text is enough.
    if " AND " not in package["license"]:
        ids = ["Apache-2.0"] if "Apache-2.0" in ids else ids[:1]
    authors = ", ".join(package.get("authors") or []) or "the {} authors".format(package["name"])
    return ["{} {}: copyright {}\n\n{}".format(
        package["name"], package["version"], authors, read(os.path.join(TEXTS, i + ".txt"))) for i in ids]


def write_notices(packages, extras, out):
    listing = []
    texts = {}
    engine = read(os.path.join(ROOT, "LICENSE.md"))
    texts[engine] = ["Pulsar Engine"]
    listing.append("Pulsar Engine  MPL-2.0  https://github.com/Far-Beyond-Pulsar/Pulsar-Native")
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        label = "{} {}".format(package["name"], package["version"])
        found = [read(path) for path in license_files(package)]
        if is_ours(package) and not found:
            continue
        listing.append("{}  {}  {}".format(label, package["license"] or "see text", source_of(package)))
        for text in found or standard_texts(package):
            texts.setdefault(text, []).append(label)
    for name, path in extras:
        listing.append("{}  see text".format(name))
        texts.setdefault(read(path), []).append(name)
    rule = "=" * 100
    with open(out, "w", encoding="utf-8", newline="\n") as file:
        file.write(PREAMBLE + "\n" + rule + "\nCOMPONENTS\n" + rule + "\n\n" + "\n".join(listing) + "\n")
        for text, users in texts.items():
            file.write("\n{0}\n{1}\n{0}\n\n{2}\n".format(rule, "\n".join(users), text))
    print("{}: {} components, {} texts".format(out, len(listing), len(texts)))


def check(packages):
    wrong = []
    for package in packages:
        if is_ours(package):
            continue
        expression = package.get("license")
        if expression:
            if not satisfied(expression):
                wrong.append("{} {}: {}".format(package["name"], package["version"], expression))
        elif not license_files(package):
            wrong.append("{} {}: no licence".format(package["name"], package["version"]))
    if wrong:
        sys.exit("licences outside the policy (ALLOWED in scripts/third-party-notices.py):\n  "
                 + "\n  ".join(sorted(wrong)))
    print("licence policy: {} crates pass".format(len(packages)))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--target")
    parser.add_argument("--features")
    parser.add_argument("--root", action="append", default=[])
    parser.add_argument("--extra", action="append", default=[], metavar="NAME=FILE")
    parser.add_argument("--out")
    args = parser.parse_args()
    if args.check:
        # An optional dependency is still one that a build of ours may ship.
        check(metadata(args, ["--all-features"])["packages"])
        return
    if not args.root or not args.out:
        parser.error("--root and --out are required")
    extras = [tuple(extra.split("=", 1)) for extra in args.extra]
    write_notices(linked(metadata(args), args.root), extras, args.out)


if __name__ == "__main__":
    main()
