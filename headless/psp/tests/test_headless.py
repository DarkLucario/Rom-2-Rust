"""Tests psp-headless.exe with a small game that is built here. Needs a Rust nightly with its source: rustup component add rust-src --toolchain nightly"""
import struct
import subprocess
import sys
import tempfile
import unittest
import wave
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "common"))
import checks
from checks import fnv, png

SHARED = 0x100000  # SHARED in game.rs, counted from where programs start
PROGRAMS = 0x800000  # and that, from the start of the main memory
BUILT = HERE.parent / "build/test-game"  # Rust's core library for the PSP is kept here: it takes 15 seconds


def rust():
    """The newest nightly that has its source, as rustup names it, and its folder."""
    listed = subprocess.run(["rustup", "toolchain", "list", "-v"], capture_output=True, text=True).stdout.splitlines()
    found = [(line.split()[0], Path(line.split(maxsplit=1)[1].split(") ")[-1].split("\t")[-1].strip())) for line in listed if line.startswith("nightly")]
    return max(((name, at) for name, at in found if (at / "lib/rustlib/src/rust/library/core/src/lib.rs").is_file()), default=None)


RUST = rust()


def build_game(folder):
    name, at = RUST
    BUILT.mkdir(parents=True, exist_ok=True)
    rustc = lambda *a: subprocess.run(["rustc", f"+{name}", "--target", "mipsel-sony-psp", "-Cpanic=abort", "-Copt-level=1", "--cap-lints", "allow", *map(str, a)], check=True, cwd=BUILT)
    core = BUILT / f"libcore-{name}.rlib"
    if not core.is_file():
        rustc("--edition", "2024", "--crate-name", "core", "--crate-type", "rlib", at / "lib/rustlib/src/rust/library/core/src/lib.rs", "-o", "core.part")
        (BUILT / "core.part").replace(core)
    empty = BUILT / "empty.rs"  # Rust insists on this library, the game does not need anything from it
    empty.write_text("#![feature(compiler_builtins)]\n#![compiler_builtins]\n#![no_std]\n")
    rustc("--crate-name", "compiler_builtins", "--crate-type", "rlib", "--extern", f"core={core}", empty, "-o", folder / "libcompiler_builtins.rlib")
    rustc("--edition", "2024", "--emit", "obj", "--crate-type", "lib", "-L", folder, "--extern", f"core={core}", HERE / "game.rs", "-o", folder / "game.o")
    lld = next(at.glob("lib/rustlib/*/bin/rust-lld.exe"))
    subprocess.run([lld, "-flavor", "gnu", "--gc-sections", "-T", HERE / "game.ld", folder / "game.o", core, "-o", folder / "game.elf"], check=True)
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


def sfo(**values):
    keys = data = index = b""
    for key, text in sorted(values.items()):
        value = text.encode() + b"\0"
        index += struct.pack("<HHIII", len(keys), 0x204, len(value), len(value) + -len(value) % 4, len(data))
        keys += key.encode() + b"\0"
        data += value + bytes(-len(value) % 4)
    keys += bytes(-len(keys) % 4)
    start = 20 + len(index)
    return struct.pack("<4sIIII", b"\0PSF", 0x101, start, start + len(keys), len(values)) + index + keys + data


def cso(image):
    parts, places, at = [], [], 24 + 4 * (len(image) // 2048 + 1)
    for i in range(0, len(image), 2048):
        z = zlib.compressobj(9, zlib.DEFLATED, -15)
        part = z.compress(image[i:i + 2048]) + z.flush()
        plain = len(part) >= 2048
        parts.append(image[i:i + 2048] if plain else part)
        places.append(at | plain << 31)
        at += len(parts[-1])
    return struct.pack("<4sIQIBBH", b"CISO", 24, len(image), 2048, 1, 0, 0) + struct.pack(f"<{len(places) + 1}I", *places, at) + b"".join(parts)


@unittest.skipUnless(RUST, "no Rust nightly with rust-src")
class Game(checks.Case):
    exe = HERE.parent / "psp-headless.exe"

    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        folder = Path(t.name)
        elf = build_game(folder)
        cls.elf = folder / "Tést.elf"  # also checks names with accents
        cls.elf.write_bytes(elf)
        cls.image = disc({"PSP_GAME/PARAM.SFO": sfo(DISC_ID="TEST00001", TITLE="Headless test", DISC_VERSION="1.00", PSP_SYSTEM_VER="6.60"), "PSP_GAME/SYSDIR/EBOOT.BIN": elf, "UMD_DATA.BIN": b"TEST-00001|0000000000000000|0001|G"})
        cls.iso = folder / "Tést.iso"
        cls.iso.write_bytes(cls.image)

    def shown(self, out, frame):
        """The buttons and the stick that the game drew into the first two pixels."""
        width, height, rgb = png(out / f"{frame:06}.png")
        self.assertEqual((width, height), (480, 272))
        return rgb[0] | rgb[1] << 8, (rgb[3], rgb[4])

    def shared(self, out, frame):
        return struct.unpack_from("<12I", (out / f"{frame:06}.main.bin").read_bytes(), PROGRAMS + SHARED)

    def test_buttons_reach_the_game(self):
        names = ("UP", "RIGHT", "DOWN", "LEFT", "L", "R", "LEFT+R", "-")
        out = self.play(self.iso, 45, "".join(f"{5 + i * 5} {name}\n" for i, name in enumerate(names)), "--every", 1)
        want = [16, 32, 64, 128, 256, 512, 640, 0]
        self.assertEqual([int(row[1]) for row in self.trace(out)], [0] * 4 + [k for k in want for _ in range(5)] + [0])
        for n, keys in enumerate(want):  # the game draws them in the next frame
            self.assertEqual([self.shown(out, 5 + n * 5 + i)[0] for i in range(1, 6)], [keys] * 5)
        for name, bit in (("SELECT", 1), ("START", 8), ("TRIANGLE", 4096), ("CIRCLE", 8192), ("CROSS", 16384), ("SQUARE", 32768)):  # these do something in the game
            with self.subTest(name):
                self.assertEqual(int(self.trace(self.play(self.iso, 5, f"5 {name}\n", out=name))[4][1]), bit)

    def test_every_place_of_the_stick(self):
        script = "".join(f"{i + 5} STICK:{i},{255 - i}\n" for i in range(256))
        out = self.play(self.iso, 262, script + "261 L\n", "--every", 1)
        self.assertEqual([self.shown(out, i + 6)[1] for i in range(256)], [(i, 255 - i) for i in range(256)])
        self.assertEqual(self.shown(out, 262), (256, (128, 128)))
        self.assertEqual([row[2] for row in self.trace(out)][4::128], ["0,255", "128,127", "128,128"])

    def test_pictures(self):
        out = self.play(self.iso, 60, "10 L+UP\n20 L+RIGHT\n30 L+DOWN\n40 -\n", "--at", "15,25,35,60")
        for frame, colour in ((15, (165, 69, 16)), (25, (165, 140, 33)), (35, (68, 51, 34))):  # 0x1234 as 565, 5551 and 4444
            self.assertEqual(png(out / f"{frame:06}.png")[2], bytes(colour) * (480 * 272))
        rgb = png(out / "000060.png")[2]
        self.assertEqual(self.trace(out)[59][3], fnv(rgb))
        at = lambda x, y: rgb[(y * 480 + x) * 3:][:3]
        x = 100 + 59  # where the top of the triangle is
        self.assertEqual((at(20, 20), at(479, 271)), (b"\x40\x40\x40",) * 2)
        for place, strongest in (((x, 45), 0), ((x + 90, 197), 1), ((x - 70, 197), 2)):
            self.assertGreater(at(*place)[strongest], 200, place)

    def test_two_runs_are_the_same(self):
        script = "10 STICK:3,200\n20 SQUARE\n30 -\n60 CROSS\n62 -\n150 START\n152 -\n"  # with the console's own screens for saving
        run = lambda name: self.play(self.iso, 200, script, "--every", 50, "--ram", out=name)
        a, b = run("a"), run("b")
        names = [p.relative_to(a).as_posix() for p in sorted(a.rglob("*")) if p.is_file()]
        self.assertEqual(names, [p.relative_to(b).as_posix() for p in sorted(b.rglob("*")) if p.is_file()])
        for name in names:
            self.assertEqual((a / name).read_bytes(), (b / name).read_bytes(), name)
        self.assertIn("000100.sav/TEST00001SLOT/DATA.BIN", names)
        self.assertEqual(len([n for n in names if "/" not in n]), 4 * 4 + 3)

    def test_saves(self):
        out = self.play(self.iso, 60, "20 CIRCLE\n21 -\n", "--at", "15,60", "--ram")
        self.assertFalse((out / "000015.sav").exists())
        save = out / "end.sav"
        self.assertEqual([p.name for p in sorted((save / "TEST00001SLOT").iterdir())], ["DATA.BIN", "PARAM.SFO"])
        self.assertEqual((save / "TEST00001SLOT/DATA.BIN").read_bytes(), (out / "000060.sav/TEST00001SLOT/DATA.BIN").read_bytes())
        self.assertEqual(self.shared(out, 60)[3], 0)
        self.assertEqual([line.split("\t")[2] for line in (out / "log.txt").read_text().splitlines() if "\tgame\t" in line], ["saved"])
        before = {p: p.read_bytes() for p in save.rglob("*") if p.is_file()}
        again = self.play(self.iso, 60, "40 CIRCLE\n41 -\n", "--save", save, "--at", "30", "--ram", out="again")
        self.assertEqual(self.shared(again, 30)[1:3], (0x42, 0))
        self.assertEqual({p: p.read_bytes() for p in save.rglob("*") if p.is_file()}, before, "the given saves were changed")
        self.play(self.iso, 5, "", "--save", self.elf, code=1, out="wrong")
        self.assertIn("SAVEDATA", self.said)

    def test_results_of_an_earlier_run_do_not_stay(self):
        out = self.play(self.iso, 60, "20 CIRCLE\n21 -\n", "--at", "60")
        self.assertTrue((out / "end.sav").is_dir())
        self.play(self.iso, 60, "", "--at", "60")
        self.assertFalse((out / "end.sav").exists() or (out / "000060.sav").exists())

    def test_the_clock(self):
        for seconds, want in ((946684800, (2000, 1, 1, 0, 0, 0)), (1767323045, (2026, 1, 2, 3, 4, 5))):
            with self.subTest(seconds):
                out = self.play(self.elf, 30, "10 CROSS\n", "--clock", seconds, "--at", "30", "--ram", out=str(seconds))
                words = self.shared(out, 30)
                self.assertEqual(struct.unpack("<6H", struct.pack("<3I", *words[4:7])), want)
                self.assertEqual(struct.unpack("<6HI", struct.pack("<4I", *words[8:12])), (*want[:5], want[5] // 2 * 2, 0), "the date of a file")  # memory sticks have even seconds only

    def test_sound(self):
        out = self.play(self.iso, 180, "60 START\n")
        with wave.open(str(out / "sound.wav")) as w:
            self.assertEqual(w.getparams()[:3], (2, 2, 44100))
            n = w.getnframes()
            data = struct.unpack(f"<{n * 2}h", w.readframes(n))
        self.assertAlmostEqual(n / 44100, 180 * 1001 / 60000, delta=0.02)
        left, right = data[::2], data[1::2]
        self.assertEqual(set(left[:40000]), {0})
        part = left[-44100:]
        self.assertEqual((set(part), set(right[-44100:])), ({8000, -8000}, {4000, -4000}))
        self.assertAlmostEqual(sum(a < 0 < b for a, b in zip(part, part[1:])), 440, delta=1)
        self.assertFalse((self.play(self.iso, 5, "", "--no-sound", out="quiet") / "sound.wav").exists())

    def test_crash_and_exit(self):
        out = self.play(self.iso, 100, "20 TRIANGLE\n", code=3)
        self.assertIn("CRASHED", self.said)
        self.assertRegex((out / "log.txt").read_text(), r"\n21\tPPSSPP\t(Read|Write) Word: SIGSEGV at 00000010 ")
        self.assertEqual(len(self.trace(out)), 21)
        self.assertTrue((out / "000021.png").is_file())
        out = self.play(self.iso, 100, "20 SELECT\n", out="off")
        self.assertIn("ended itself", self.said)
        self.assertEqual(len(self.trace(out)), 21)

    def test_homebrew_works_on_a_copy(self):
        home = self.t / "Home"
        home.mkdir()
        elf = self.elf.read_bytes()
        (home / "EBOOT.PBP").write_bytes(struct.pack("<4sI8I", b"\0PBP", 0x10000, *[40] * 7, 40 + len(elf)) + elf)
        (home / "note.txt").write_text("old and longer")
        out = self.play(home / "EBOOT.PBP", 30, "10 CROSS\n", "--at", "30", "--ram")
        self.assertEqual(self.shared(out, 30)[8] & 0xFFFF, 2000, "the game could not write")
        self.assertEqual((sorted(p.name for p in home.iterdir()), (home / "note.txt").read_text()), (["EBOOT.PBP", "note.txt"], "old and longer"))

    def test_nothing_stays_in_the_temporary_folder(self):
        before = set(Path(tempfile.gettempdir()).glob("psp-headless-*"))
        self.play(self.elf, 5)
        self.play(self.elf, 5, "", "--save", self.elf, code=1)
        self.assertEqual(set(Path(tempfile.gettempdir()).glob("psp-headless-*")) - before, set())

    def test_compressed_disc(self):
        small = self.t / "small.cso"
        small.write_bytes(cso(self.image))
        self.assertLess(small.stat().st_size, len(self.image) / 2)
        a, b = (self.play(game, 60, "20 L\n", out=out) for game, out in ((self.iso, "iso"), (small, "cso")))
        self.assertEqual((a / "frames.tsv").read_bytes(), (b / "frames.tsv").read_bytes())

    def test_wrong_input_is_refused(self):
        for script in ("5 A\n", "5 STICK:256,0\n", "5 STICK:0\n", "5 TOUCH:1,1\n"):
            with self.subTest(script):
                self.play(self.iso, 10, script, code=1)
                self.assertIn("line", self.said)
        for name, data in (("wii.iso", bytes(0x9000)), ("ps2.iso", disc({"SYSTEM.CNF": b"BOOT2"}, b"PLAYSTATION")), ("text.elf", b"hello"), ("empty.pbp", b"")):
            with self.subTest(name):
                bad = self.t / name
                bad.write_bytes(data)
                self.play(bad, 10, code=1)
                self.assertIn("not a PSP game", self.said)
        self.play(self.iso, 10, "", "--bios", self.t, code=1)


if __name__ == "__main__":
    unittest.main()
