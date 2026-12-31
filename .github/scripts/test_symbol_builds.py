"""Tests of symbol_builds.py: python -m unittest discover -s .github/scripts"""

import contextlib
import io
import struct
import tempfile
import unittest
import uuid
import zipfile
from pathlib import Path

import symbol_builds

FIRST = uuid.UUID("00112233-4455-6677-8899-aabbccddeeff")
SECOND = uuid.UUID("ffeeddcc-bbaa-9988-7766-554433221100")
BLOCK = 512


def symbols(guid: uuid.UUID, age: int) -> bytes:
    """A .pdb file with nothing but the streams that are read."""
    information = struct.pack("<3I", 20000404, 0, 1) + guid.bytes_le
    debug = struct.pack("<3I", 0xFFFFFFFF, 19990903, age)
    # The third stream is deleted, which has a size of its own.
    directory = struct.pack("<8I", 4, 0, len(information), 0xFFFFFFFF, len(debug), 4, 5, 0)
    head = symbol_builds.MSF + struct.pack("<6I", BLOCK, 1, 6, len(directory), 0, 2)
    blocks = [head, b"", struct.pack("<I", 3), directory, information, debug]
    return b"".join(block.ljust(BLOCK, b"\0") for block in blocks)


def program(guid: uuid.UUID, age: int) -> bytes:
    """A Windows program with a debug directory in its one section."""
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x40)
    data[0x40:0x44] = b"PE\0\0"
    struct.pack_into("<H12xH", data, 0x46, 1, 240)
    struct.pack_into("<H", data, 0x58, 0x20B)
    struct.pack_into("<2I", data, 0x58 + 112 + 48, 0x1010, 28)
    struct.pack_into("<3I", data, 0x58 + 240 + 12, 0x1000, 0x200, 0x200)
    struct.pack_into("<4I", data, 0x210 + 12, 2, 24, 0x1040, 0x240)
    data[0x240:0x258] = b"RSDS" + guid.bytes_le + struct.pack("<I", age)
    return bytes(data)


class SymbolBuilds(unittest.TestCase):
    def run_with(self, *shipped: tuple[str, bytes]) -> tuple[int, str, str]:
        with tempfile.TemporaryDirectory() as folder:
            pdbs, archives = Path(folder, "symbols"), Path(folder, "archives")
            pdbs.mkdir()
            archives.mkdir()
            Path(pdbs, "pulsar_engine.pdb").write_bytes(symbols(FIRST, 11))
            with zipfile.ZipFile(archives / "release.zip", "w") as archive:
                for name, content in shipped:
                    archive.writestr(name, content)
            said = io.StringIO()
            with contextlib.redirect_stdout(said):
                code = symbol_builds.main([str(pdbs), str(archives), "abcdef"])
            return code, said.getvalue(), Path(pdbs, "builds.txt").read_text(encoding="utf-8")

    def test_symbols_of_the_shipped_program_are_listed_by_build(self):
        code, said, builds = self.run_with(
            ("release/pulsar-engine.exe", program(FIRST, 11)),
            ("release/vendor.dll", program(SECOND, 1)),
        )
        self.assertEqual(code, 0, said)
        self.assertEqual(builds, "commit abcdef\n00112233445566778899AABBCCDDEEFFB pulsar_engine.pdb\n")

    def test_symbols_of_another_build_fail(self):
        for other in [program(SECOND, 11), program(FIRST, 12)]:
            code, said, _ = self.run_with(("release/pulsar_engine.exe", other))
            self.assertEqual(code, 1)
            self.assertIn("::error::pulsar_engine is build", said)

    def test_symbols_that_nothing_shipped_has_fail(self):
        code, said, _ = self.run_with(("release/vendor.dll", program(SECOND, 1)))
        self.assertEqual(code, 1)
        self.assertIn("no program in the archives fits", said)


if __name__ == "__main__":
    unittest.main()
