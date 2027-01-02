"""What ships comes from somewhere that is written down: crates under a licence the policy allows
(scripts/third-party-notices.py), submodules from our own organisation, and media files with a row in
ASSET_ATTRIBUTION.md.
"""

import contextlib
import fnmatch
import importlib.util
import io
import pathlib
import re
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
MEDIA = re.compile(r"(?i)\.(png|jpe?g|gif|webp|bmp|tga|ico|icns|svg|hdr|exr|ttf|otf|woff2?|ogg|mp3|wav|flac|mp4|webm|fbx|obj|glb|gltf|blend|mesh)$")

spec = importlib.util.spec_from_file_location("notices", ROOT / "scripts" / "third-party-notices.py")
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)


def package(licence, source="registry+https://github.com/rust-lang/crates.io-index", repository=None, folder="."):
    return {
        "name": "example",
        "version": "1.0.0",
        "license": licence,
        "license_file": None,
        "source": source,
        "repository": repository,
        "authors": [],
        "manifest_path": str(pathlib.Path(folder) / "Cargo.toml"),
    }


def unrecorded(files, attribution):
    """The media files that no name in backticks in `attribution` covers. A name is a file, a glob or a
    folder, whole or from any folder on."""
    names = [name.rstrip("/") for name in re.findall(r"`([^`\n]+)`", attribution)]
    names = [name for name in names if "/" in name or MEDIA.search(name)]

    def covers(name, path):
        return any(
            fnmatch.fnmatchcase(path, pattern)
            for pattern in (name, "*/" + name, name + "/*", "*/" + name + "/*")
        )

    return [path for path in files if MEDIA.search(path) and not any(covers(name, path) for name in names)]


class LicencePolicy(unittest.TestCase):
    def refused(self, packages):
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit) as stopped:
            notices.check(packages)
        return str(stopped.exception)

    def test_a_licence_outside_the_policy_is_refused(self):
        for licence in ["GPL-3.0-only", "MIT AND GPL-3.0-only", "(Apache-2.0 OR MIT) AND SSPL-1.0", None]:
            with tempfile.TemporaryDirectory() as empty:
                self.assertIn("example 1.0.0", self.refused([package(licence, folder=empty)]))

    def test_a_vendored_copy_is_checked_like_any_dependency(self):
        vendored = package("GPL-3.0-only", source=None, repository="https://github.com/somebody/example")
        self.assertIn("GPL-3.0-only", self.refused([vendored]))

    def test_allowed_licences_and_our_own_crates_pass(self):
        ours = package(None, source=None, repository="https://github.com/Far-Beyond-Pulsar/Pulsar-Native")
        with contextlib.redirect_stdout(io.StringIO()):
            notices.check([package("MIT OR GPL-3.0-only"), package("Apache-2.0 WITH LLVM-exception"), ours])

    def test_the_notices_name_a_vendored_copy_without_a_licence_file(self):
        with tempfile.TemporaryDirectory() as folder, contextlib.redirect_stdout(io.StringIO()):
            vendored = package("MPL-2.0", source=None, repository="https://github.com/somebody/example", folder=folder)
            out = pathlib.Path(folder) / "NOTICES.txt"
            notices.write_notices([vendored], [], str(out))
            written = out.read_text(encoding="utf-8")
        self.assertIn("example 1.0.0  MPL-2.0", written)
        self.assertIn("(a copy of https://github.com/somebody/example)", written)


class Sources(unittest.TestCase):
    def test_submodules_come_from_our_organisation(self):
        urls = re.findall(r"(?m)^\s*url\s*=\s*(\S+)", (ROOT / ".gitmodules").read_text(encoding="utf-8"))
        self.assertTrue(urls)
        self.assertEqual([u for u in urls if not u.startswith("https://github.com/Far-Beyond-Pulsar/")], [])

    def test_an_unrecorded_media_file_is_refused(self):
        attribution = "| `sounds/*.wav`, `assets/fonts/` and `logo.png` | ours |"
        files = ["a/sounds/x.wav", "assets/fonts/f.ttf", "assets/logo.png", "assets/other.png", "src/lib.rs"]
        self.assertEqual(unrecorded(files, attribution), ["assets/other.png"])

    def test_every_media_file_has_a_recorded_source(self):
        files = subprocess.check_output(["git", "ls-files"], cwd=ROOT, text=True, encoding="utf-8").split("\n")
        attribution = (ROOT / "ASSET_ATTRIBUTION.md").read_text(encoding="utf-8")
        self.assertEqual(unrecorded(files, attribution), [], "add a row to ASSET_ATTRIBUTION.md")


if __name__ == "__main__":
    unittest.main()
