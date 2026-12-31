#!/usr/bin/env python3
"""Say which build each debug symbol file is of, and check that it fits what is shipped.

    symbol_builds.py <folder of .pdb files> <folder of the release's archives> <commit>

A crash report names the build of the program that crashed (`pulsar_crash`). This writes
`builds.txt` beside the .pdb files: the commit, then a line `<build> <file>` for each. It fails when
a program or library in an archive has symbols here that are of another build, or when no archive
has a program that these symbols fit.
"""

from __future__ import annotations

import struct
import sys
import uuid
import zipfile
from pathlib import Path, PurePosixPath

MSF = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0"


def of_symbols(pdb: bytes) -> str:
    """The GUID and age in a .pdb file, as a symbol server writes them."""
    if not pdb.startswith(MSF):
        raise ValueError("not a .pdb file")
    block, _, _, directory_bytes, _, map_at = struct.unpack_from("<6I", pdb, len(MSF))

    def pages(numbers: tuple[int, ...]) -> bytes:
        return b"".join(pdb[n * block : (n + 1) * block] for n in numbers)

    def count(size: int) -> int:
        return 0 if size == 0xFFFFFFFF else -(-size // block)

    numbers = struct.unpack_from(f"<{count(directory_bytes)}I", pdb, map_at * block)
    directory = pages(numbers)
    streams = struct.unpack_from("<I", directory)[0]
    sizes = struct.unpack_from(f"<{streams}I", directory, 4)

    def stream(which: int) -> bytes:
        before = sum(count(size) for size in sizes[:which])
        at = 4 + 4 * streams + 4 * before
        return pages(struct.unpack_from(f"<{count(sizes[which])}I", directory, at))

    # The information stream has the GUID, and the debug stream the age that the linker writes
    # into the program.
    guid = uuid.UUID(bytes_le=stream(1)[12:28])
    age = struct.unpack_from("<I", stream(3), 8)[0]
    return f"{guid.hex.upper()}{age:X}"


def of_program(program: bytes) -> str | None:
    """The same as a program or library names it, or None when it names none."""
    header = struct.unpack_from("<I", program, 0x3C)[0]
    if program[:2] != b"MZ" or program[header : header + 4] != b"PE\0\0":
        raise ValueError("not a Windows program")
    sections, optional_size = struct.unpack_from("<H12xH", program, header + 6)
    optional = header + 24
    if struct.unpack_from("<H", program, optional)[0] != 0x20B:
        raise ValueError("not a 64-bit program")
    address, size = struct.unpack_from("<2I", program, optional + 112 + 6 * 8)
    if not size:
        return None
    for number in range(sections):
        section = optional + optional_size + number * 40
        start, length, at = struct.unpack_from("<3I", program, section + 12)
        if start <= address < start + length:
            address += at - start
            break
    else:
        raise ValueError("its debug directory is nowhere")
    for entry in range(address, address + size, 28):
        kind, _, _, at = struct.unpack_from("<4I", program, entry + 12)
        if kind == 2 and program[at : at + 4] == b"RSDS":
            guid = uuid.UUID(bytes_le=program[at + 4 : at + 20])
            return f"{guid.hex.upper()}{struct.unpack_from('<I', program, at + 20)[0]:X}"
    return None


def shipped(archives: Path) -> list[tuple[str, str | None]]:
    """The name without its ending and the build of every program and library in the archives."""
    found = []
    for archive in sorted(archives.glob("*.zip")):
        with zipfile.ZipFile(archive) as files:
            for name in files.namelist():
                path = PurePosixPath(name)
                if path.suffix.lower() in (".exe", ".dll"):
                    found.append((path.stem, of_program(files.read(name))))
    return found


def check(symbols: dict[str, str], programs: list[tuple[str, str | None]]) -> list[str]:
    """What is wrong, in English."""
    # rustc writes a dash in a program's name as an underscore in its symbols' name.
    by_name = {name.replace("-", "_"): build for name, build in symbols.items()}
    wrong = []
    fitting = 0
    for name, build in programs:
        has = by_name.get(name.replace("-", "_"))
        if has is None:
            continue
        if has == build:
            fitting += 1
        else:
            wrong.append(f"{name} is build {build}, but its symbols are of {has}")
    if not fitting:
        wrong.append("no program in the archives fits these symbols")
    return wrong


def main(arguments: list[str]) -> int:
    if len(arguments) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    folder, archives, commit = Path(arguments[0]), Path(arguments[1]), arguments[2]
    symbols = {file.stem: of_symbols(file.read_bytes()) for file in sorted(folder.glob("*.pdb"))}
    lines = [f"commit {commit}"] + [f"{build} {name}.pdb" for name, build in symbols.items()]
    (folder / "builds.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    wrong = check(symbols, shipped(archives))
    for line in wrong:
        print(f"::error::{line}")
    print(f"{len(symbols)} symbol files")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
