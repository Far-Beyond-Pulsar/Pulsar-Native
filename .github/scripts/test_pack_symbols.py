"""scripts/pack-symbols.sh, on stand-ins for the packages and their symbols."""

import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

SCRIPT = pathlib.Path(__file__).resolve().parents[2] / "scripts" / "pack-symbols.sh"


@unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("zip"), "needs Linux and zip")
class PackSymbols(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name)
        (self.root / "assets").mkdir()

    def package(self, architecture):
        (self.root / "assets" / f"pulsar_engine-windows-{architecture}.zip").write_bytes(b"package")

    def symbols(self, architecture):
        folder = self.root / "symbols" / f"symbols-engine-windows-{architecture}"
        folder.mkdir(parents=True)
        (folder / "pulsar_engine.pdb").write_bytes(b"pdb")
        (folder / "builds.txt").write_text("commit abc\n")

    def pack(self):
        return subprocess.run(
            ["bash", str(SCRIPT), "symbols", "assets"], cwd=self.root, capture_output=True, text=True
        )

    def test_each_package_gets_its_symbols_and_a_checksum(self):
        for architecture in ("x86_64", "arm64"):
            self.package(architecture)
            self.symbols(architecture)
        run = self.pack()
        self.assertEqual(run.returncode, 0, run.stderr)
        for asset in ("pulsar-symbols-win-x64.zip", "pulsar-symbols-win-arm64.zip"):
            with zipfile.ZipFile(self.root / "assets" / asset) as files:
                self.assertEqual(sorted(files.namelist()), ["builds.txt", "pulsar_engine.pdb"])
            self.assertIn(asset, (self.root / "assets" / f"{asset}.sha256").read_text())

    def test_a_package_without_its_symbols_fails(self):
        self.package("x86_64")
        self.package("arm64")
        self.symbols("x86_64")
        run = self.pack()
        self.assertEqual(run.returncode, 1)
        self.assertIn("arm64 package has no debug symbols", run.stderr)

    def test_a_platform_without_a_package_needs_none(self):
        self.package("x86_64")
        self.symbols("x86_64")
        run = self.pack()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertFalse((self.root / "assets" / "pulsar-symbols-win-arm64.zip").exists())


if __name__ == "__main__":
    unittest.main()
