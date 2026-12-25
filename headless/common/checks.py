"""What the tests of both emulators share: a PNG reader, the picture hash, and a way to run the program."""
import os
import struct
import subprocess
import tempfile
import unittest
import zlib
from pathlib import Path

NDK = sorted(Path(os.environ["LOCALAPPDATA"]).glob("Android/Sdk/ndk/*/toolchains/llvm/prebuilt/windows-x86_64/bin"))


def png(path):
    """Width, height and the RGB bytes of an 8-bit PNG."""
    data, at, body = path.read_bytes(), 8, b""
    while at < len(data):
        size, name = struct.unpack(">I4s", data[at:at + 8])
        part = data[at + 8:at + 8 + size]
        assert zlib.crc32(name + part) == struct.unpack(">I", data[at + 8 + size:at + 12 + size])[0], "checksum"
        if name == b"IHDR":
            width, height, depth, kind = struct.unpack(">IIBB", part[:10])
        body += part if name == b"IDAT" else b""
        at += 12 + size
    assert depth == 8 and kind in (2, 6)
    n, raw = {2: 3, 6: 4}[kind], zlib.decompress(body)
    line, before, rows = width * n, bytearray(width * n), bytearray()
    for y in range(height):
        how, row = raw[y * (line + 1)], bytearray(raw[y * (line + 1) + 1:(y + 1) * (line + 1)])
        for x in range(line):
            a, b, c = row[x - n] if x >= n else 0, before[x], before[x - n] if x >= n else 0
            if how == 4:
                p = a + b - c
                a = min((abs(p - a), 0, a), (abs(p - b), 1, b), (abs(p - c), 2, c))[2]
            row[x] = (row[x] + (0, a, b, (a + b) // 2, a)[how]) & 255
        before = row
        rows += row
    if n == 4:
        del rows[3::4]
    return width, height, bytes(rows)


def fnv(data):
    h = 0xCBF29CE484222325
    for b in data:
        h = (h ^ b) * 0x100000001B3 & 0xFFFFFFFFFFFFFFFF
    return f"{h:016x}"


class Case(unittest.TestCase):
    exe: Path

    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.t = Path(t.name)

    def play(self, rom, frames, script="", *more, out="out", code=0):
        (self.t / "keys.txt").write_text(script)
        done = subprocess.run([self.exe, rom, "--out", self.t / out, "--frames", str(frames), "--input", self.t / "keys.txt", *map(str, more)], capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        self.said = done.stdout + done.stderr
        return self.t / out

    def trace(self, out):
        return [line.split("\t") for line in (out / "frames.tsv").read_text().splitlines()[1:]]

    def same(self, a, b):
        files = sorted(p.name for p in a.iterdir())
        self.assertEqual(files, sorted(p.name for p in b.iterdir()))
        for name in files:
            self.assertEqual((a / name).read_bytes(), (b / name).read_bytes(), name)
        return files


def link(folder, source, address, *options):
    """Compile one C file to the plain bytes that belong at ADDRESS."""
    name = source.stem
    (folder / f"{name}.ld").write_text(f"SECTIONS {{ . = {address:#x}; .all : {{ *(.start) *(.text*) *(.rodata*) }} /DISCARD/ : {{ *(.ARM*) *(.comment) }} }}")
    tool = lambda program, *args: subprocess.run([NDK[-1] / program, *args], check=True, cwd=folder)
    tool("clang", "-marm", "-O2", "-ffreestanding", "-fno-builtin", *options, "-c", source, "-o", f"{name}.o")
    tool("ld.lld", "-T", f"{name}.ld", "-e", "start", f"{name}.o", "-o", f"{name}.elf")
    tool("llvm-objcopy", "-O", "binary", f"{name}.elf", f"{name}.bin")
    return (folder / f"{name}.bin").read_bytes()
