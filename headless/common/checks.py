"""What the tests of the headless emulators share: a PNG reader, the picture hash, a way to run the program, and ways to make test games."""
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


def rust():
    """The newest nightly that has its source, as rustup names it, and its folder."""
    listed = subprocess.run(["rustup", "toolchain", "list", "-v"], capture_output=True, text=True).stdout.splitlines()
    found = [(line.split()[0], Path(line.split(maxsplit=1)[1].split(") ")[-1].split("\t")[-1].strip())) for line in listed if line.startswith("nightly")]
    return max(((name, at) for name, at in found if (at / "lib/rustlib/src/rust/library/core/src/lib.rs").is_file()), default=None)


def rust_game(toolchain, built, target, source, script, folder):
    """Compiles SOURCE for TARGET and links it with SCRIPT. Rust's core library is kept in BUILT: it takes 15 seconds."""
    name, at = toolchain
    built.mkdir(parents=True, exist_ok=True)
    rustc = lambda *a: subprocess.run(["rustc", f"+{name}", "--target", target, "-Cpanic=abort", "-Copt-level=1", "--cap-lints", "allow", *map(str, a)], check=True, cwd=built)
    core = built / f"libcore-{name}.rlib"
    if not core.is_file():
        rustc("--edition", "2024", "--crate-name", "core", "--crate-type", "rlib", at / "lib/rustlib/src/rust/library/core/src/lib.rs", "-o", "core.part")
        (built / "core.part").replace(core)
    empty = built / "empty.rs"  # Rust insists on this library, the game does not need anything from it
    empty.write_text("#![feature(compiler_builtins)]\n#![compiler_builtins]\n#![no_std]\n")
    rustc("--crate-name", "compiler_builtins", "--crate-type", "rlib", "--extern", f"core={core}", empty, "-o", folder / "libcompiler_builtins.rlib")
    rustc("--edition", "2024", "--emit", "obj", "--crate-type", "lib", "-L", folder, "--extern", f"core={core}", source, "-o", folder / "game.o")
    lld = next(at.glob("lib/rustlib/*/bin/rust-lld.exe"))
    subprocess.run([lld, "-flavor", "gnu", "--gc-sections", "-T", script, folder / "game.o", core, "-o", folder / "game.elf"], check=True)
    return (folder / "game.elf").read_bytes()


def disc(files, system=b"PSP GAME"):
    """An ISO of files given as {"FOLDER/NAME": bytes}, with one sector for each folder."""
    both = lambda v: struct.pack("<I", v) + struct.pack(">I", v)
    folders = sorted({"/".join(name.split("/")[:i]) for name in files for i in range(name.count("/") + 1)})
    at = {name: 20 + i for i, name in enumerate(folders)}
    end = 20 + len(folders)
    for name, data in files.items():
        at[name] = end
        end += -(-len(data) // 2048)

    def record(name, where, size, folder):
        head = both(where) + both(size) + bytes((126, 1, 2, 3, 4, 5, 0, 2 * folder, 0, 0)) + b"\1\0\0\1" + bytes((len(name),)) + name
        head += bytes(len(head) % 2)
        return bytes((len(head) + 2, 0)) + head

    image = bytearray(end * 2048)
    root = record(b"\0", at[""], 2048, True)
    image[16 * 2048:16 * 2048 + 190 - 34 + len(root)] = (b"\1CD001\1\0" + system.ljust(32) + b"TEST".ljust(32) + bytes(8) + both(end)).ljust(156, b"\0") + root
    image[16 * 2048 + 128:16 * 2048 + 132] = struct.pack("<H", 2048) + struct.pack(">H", 2048)
    image[17 * 2048:17 * 2048 + 7] = b"\xFFCD001\1"
    for folder in folders:
        body = root + record(b"\1", at[""], 2048, True)
        for name in [*folders[1:], *files]:
            parent, _, short = name.rpartition("/")
            if parent == folder:
                body += record(short.encode(), at[name], len(files.get(name, bytes(2048))), name not in files)
        image[at[folder] * 2048:at[folder] * 2048 + len(body)] = body
    for name, data in files.items():
        image[at[name] * 2048:at[name] * 2048 + len(data)] = data
    return bytes(image)
