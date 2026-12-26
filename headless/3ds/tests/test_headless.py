"""Tests 3ds-headless.exe with a small program that is built here. Needs an Android NDK, for its ARM compiler."""
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import wave
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "common"))
import checks
from checks import NDK, fnv, png

LINKER = """SECTIONS { . = 0x100000; .text : { *(.start) *(.text*) } . = ALIGN(0x1000); .rodata : { *(.rodata*) }
. = ALIGN(0x1000); .data : { *(.data*) *(.bss*) *(COMMON) LONG(0) } /DISCARD/ : { *(.ARM*) *(.comment) } }"""


def build_program(folder):
    (folder / "program.ld").write_text(LINKER)
    tool = lambda name, *args: subprocess.run([NDK[-1] / name, *args], check=True, cwd=folder)
    tool("clang", "--target=armv6k-none-eabi", "-marm", "-mfloat-abi=soft", "-O2", "-ffreestanding", "-fno-builtin", "-Wall", "-Werror", "-c", HERE / "program.c", "-o", "program.o")
    tool("ld.lld", "-T", "program.ld", "-e", "start", "-z", "max-page-size=4096", "program.o", "-o", "program.elf")
    return (folder / "program.elf").read_bytes()


def as_3dsx(elf):
    """The same program in the format of homebrew. Its places are fixed already, so there is nothing to relocate."""
    parts = []
    for i in range(3):
        at, size, whole = (struct.unpack_from("<I", elf, 52 + 32 * i + n)[0] for n in (4, 16, 20))
        parts.append((elf[at:at + size], whole))
    code, rodata, data = (part.ljust(whole, b"\0") for part, whole in parts)
    return struct.pack("<4sHHIIIIII", b"3DSX", 32, 8, 0, 0, len(code), len(rodata), len(data), 0) + bytes(24) + code + rodata + data


def signed(v):
    return v - 0x10000 if v & 0x8000 else v


@unittest.skipUnless(NDK, "no Android NDK")
class Game(checks.Case):
    exe = HERE.parent / "3ds-headless.exe"

    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        cls.elf = Path(t.name) / "Tést.elf"  # also checks names with accents
        cls.elf.write_bytes(build_program(Path(t.name)))

    def shown(self, out, frame):
        """What the program drew into the first pixels."""
        width, height, rgb = png(out / f"{frame:06}.png")
        self.assertEqual((width, height), (400, 480))
        v = [int.from_bytes(rgb[i * 3:i * 3 + 3], "big") for i in range(10)]
        return {"keys": v[0] & 0xFFF | v[6], "stick": (signed(v[1]), signed(v[2])), "touch": (v[3], v[4]) if v[5] else None, "found": v[7], "time": v[8] | v[9] << 24}

    def test_buttons_reach_the_program(self):
        names = ("RIGHT", "LEFT", "UP", "DOWN", "R", "L", "LEFT+ZL", "ZR", "-")
        out = self.play(self.elf, 65, "".join(f"{20 + i * 5} {name}\n" for i, name in enumerate(names)), "--every", 1)
        want = [16, 32, 64, 128, 256, 512, 32 | 1 << 14, 1 << 15, 0]
        self.assertEqual([int(row[1]) for row in self.trace(out)], [0] * 19 + [k for k in want for _ in range(5)] + [0])
        for n, keys in enumerate(want):
            self.assertEqual([self.shown(out, 20 + n * 5 + i)["keys"] for i in range(2, 5)], [keys] * 3)
        for name, bit in (("A", 1), ("B", 2), ("SELECT", 4), ("START", 8), ("X", 1024), ("Y", 2048)):  # these do something in the program
            with self.subTest(name):
                self.assertEqual(int(self.trace(self.play(self.elf, 5, f"5 {name}\n", out=name, code=3 if name in "BX" else 0))[4][1]), bit)

    def test_stick_and_touch(self):
        spots = [(0, 0, 0, 0), (319, 239, 154, -154), (160, 7, -154, 154), (5, 120, -1, 77)]
        out = self.play(self.elf, 70, "".join(f"{20 + i * 10} TOUCH:{x},{y}+STICK:{a},{b}\n" for i, (x, y, a, b) in enumerate(spots)) + "60 -\n", "--every", 1)
        for i, (x, y, a, b) in enumerate(spots):
            shown = self.shown(out, 28 + i * 10)
            self.assertEqual((shown["touch"], shown["stick"]), ((x, y), (a, b)))
        self.assertEqual((self.shown(out, 68)["touch"], self.shown(out, 68)["stick"]), (None, (0, 0)))
        self.assertEqual([row[2:4] for row in self.trace(out)][28::10], [["0,0", "0,0"], ["319,239", "154,-154"], ["160,7", "-154,154"], ["5,120", "-1,77"], ["-", "0,0"]])

    def test_pictures(self):
        out = self.play(self.elf, 60, "40 Y\n", "--at", "35,60")
        rgb = png(out / "000035.png")[2]
        self.assertEqual(self.trace(out)[34][4], fnv(rgb))
        row = lambda data, y: data[y * 1200:(y + 1) * 1200]
        black = bytes(120)
        for y in range(1, 240):
            self.assertEqual(row(rgb, y), b"".join(bytes((x & 255, y, x >> 8)) for x in range(400)), y)
        for y in range(240):
            self.assertEqual(row(rgb, 240 + y), black + b"".join(bytes((x >> 1, y, 0x80)) for x in range(320)) + black, y)
        less = png(out / "000060.png")[2]
        for y in range(1, 240):  # 16 bits
            r, g = lambda v: v >> 3 << 3 | v >> 5, lambda v: v >> 2 << 2 | v >> 6
            self.assertEqual(row(less, y), b"".join(bytes((r(x & 255), g(y), r(x >> 8))) for x in range(400)), y)

    def test_two_runs_are_the_same(self):
        script = "20 STICK:3,100\n30 A\n31 -\n60 START\n70 TOUCH:9,9\n"
        with ThreadPoolExecutor() as pool:
            a, b = pool.map(lambda name: self.play(self.elf, 100, script, "--every", 50, "--ram", out=name), "ab")
        names = [p.relative_to(a).as_posix() for p in sorted(a.rglob("*")) if p.is_file()]
        self.assertEqual(names, [p.relative_to(b).as_posix() for p in sorted(b.rglob("*")) if p.is_file()])
        for name in names:
            self.assertTrue((a / name).read_bytes() == (b / name).read_bytes(), name)
        self.assertEqual(names, ["000050.dsp.bin", "000050.main.bin", "000050.png", "000050.sav/save.bin", "000050.vram.bin", "000100.dsp.bin", "000100.main.bin", "000100.png",
                                 "000100.sav/save.bin", "000100.vram.bin", "end.sav/save.bin", "frames.tsv", "log.txt", "sound.wav"])

    def test_saves(self):
        out = self.play(self.elf, 60, "30 A\n31 -\n", "--at", "25,60")
        self.assertFalse((out / "000025.sav").exists())
        save = out / "end.sav"
        self.assertEqual(((save / "save.bin").read_bytes(), (out / "000060.sav/save.bin").read_bytes()), (b"\x42", b"\x42"))  # though the program has it open
        self.assertEqual([line.split("\t")[2] for line in (out / "log.txt").read_text().splitlines() if "\tgame\t" in line], ["saved"])
        self.assertEqual(self.shown(out, 60)["found"], 0)
        (save / "save.bin").write_bytes(b"\x17")
        again = self.play(self.elf, 60, "30 A\n31 -\n", "--save", save, "--at", "25", out="again")
        self.assertEqual(self.shown(again, 25)["found"], 0x17)
        self.assertEqual(((save / "save.bin").read_bytes(), (again / "end.sav/save.bin").read_bytes()), (b"\x17", b"\x42"), "the given saves were changed")
        self.play(self.elf, 5, "", "--save", self.elf, code=1, out="wrong")
        self.assertIn("SD card", self.said)

    def test_a_long_place_for_the_results(self):
        deep = "/".join(["Nintendo 3DS", "0" * 32, "0" * 32, "title", "00040000", "001b5000", "data", "00000001"])  # where games have their saves
        card = self.t / "card"
        long = lambda p: Path("\\\\?\\" + str(p.absolute()))
        self.addCleanup(shutil.rmtree, long(self.t), True)  # the usual cleaning cannot do such names
        long(card / deep).mkdir(parents=True)
        long(card / deep / "main").write_bytes(b"save")
        out = self.play(self.elf, 5, "", "--save", card, out="o" * 100)
        self.assertEqual(long(out / "end.sav" / deep / "main").read_bytes(), b"save")

    def test_results_of_an_earlier_run_do_not_stay(self):
        out = self.play(self.elf, 60, "30 A\n31 -\n", "--at", "60")
        self.assertTrue((out / "end.sav").is_dir())
        self.play(self.elf, 60, "", "--at", "60")
        self.assertFalse((out / "end.sav").exists() or (out / "000060.sav").exists())

    def test_the_clock(self):
        for seconds in (946684800, 1767323045):
            with self.subTest(seconds):
                out = self.play(self.elf, 30, "", "--clock", seconds, "--at", "30", out=str(seconds))
                self.assertAlmostEqual(self.shown(out, 30)["time"] / 1000, seconds + 2208988800, delta=1)  # it counts from 1900

    def test_sound(self):
        out = self.play(self.elf, 180, "60 START\n")
        with wave.open(str(out / "sound.wav")) as w:
            self.assertEqual(w.getparams()[:3], (2, 2, 32728))
            n = w.getnframes()
            data = struct.unpack(f"<{n * 2}h", w.readframes(n))
        self.assertAlmostEqual(n / 32728, 180 * 4481136 / 268111856, delta=0.02)
        left, right = data[::2], data[1::2]
        self.assertEqual(set(left[:32000]), {0})
        part = left[-32728:]
        self.assertGreater(max(part), 1.9 * max(right[-32728:]))
        self.assertAlmostEqual(sum(a <= 0 < b for a, b in zip(part, part[1:])), 440, delta=2)
        self.assertFalse((self.play(self.elf, 5, "", "--no-sound", out="quiet") / "sound.wav").exists())

    def test_crash_and_exit(self):
        for button, word in (("B", "Unmapped Write"), ("X", "PANIC")):
            with self.subTest(button):
                out = self.play(self.elf, 100, f"30 {button}\n", code=3, out=button)
                self.assertIn("CRASHED", self.said)
                self.assertIn(word, (out / "log.txt").read_text())
                self.assertIn(len(self.trace(out)), (30, 31, 32))
                self.assertTrue((out / f"{len(self.trace(out)):06}.png").is_file())
        out = self.play(self.elf, 100, "30 SELECT\n", out="off")
        self.assertIn("ended itself", self.said)
        self.assertIn(len(self.trace(out)), (30, 31, 32))

    def test_homebrew_format(self):
        other = self.t / "program.3dsx"
        other.write_bytes(as_3dsx(self.elf.read_bytes()))
        out = self.play(other, 40, "30 LEFT\n", "--at", "40")
        self.assertEqual(self.shown(out, 40)["keys"], 32)

    def test_nothing_stays_in_the_temporary_folder(self):
        before = set(Path(tempfile.gettempdir()).glob("3ds-headless-*"))
        self.play(self.elf, 5)
        self.play(self.elf, 5, "", "--save", self.elf, code=1)
        self.play(self.elf, 50, "30 B\n", code=3)
        self.assertEqual(set(Path(tempfile.gettempdir()).glob("3ds-headless-*")) - before, set())

    def test_memory_can_be_followed_and_set(self):
        """The end of the page that the program begins in: nobody uses it."""
        out = self.play(self.elf, 20, "", "--follow", "own=00100FF0:2", "--follow", "gone=F0000000:2", "--always", "00100FF1:F0=50")
        rows = [x.split("\t") for x in (out / "memory.tsv").read_text().splitlines()]
        self.assertEqual(rows[0], ["frame", "name", "offset", "bytes"])
        self.assertEqual([r[3] for r in rows if r[1] == "own"][-1][-2:], "50")
        self.assertFalse([r for r in rows if r[1] == "gone"])  # there is no such memory
        for wrong in ("a", "a=1", "=1:1", "a=1:0", "a=x:1", "a b=1:1"):
            with self.subTest(wrong):
                self.play(self.elf, 1, "", "--follow", wrong, code=1)

    def test_wrong_input_is_refused(self):
        for script in ("5 CROSS\n", "5 STICK:155,0\n", "5 STICK:0\n", "5 TOUCH:320,1\n", "5 TOUCH:-1,1\n"):
            with self.subTest(script):
                self.play(self.elf, 10, script, code=1)
                self.assertIn("line", self.said)
        for name, data in (("zero.3ds", bytes(0x9000)), ("text.cci", b"hello"), ("short.cxi", bytes(0x100) + b"NCCH"), ("empty.elf", b"")):
            with self.subTest(name):
                bad = self.t / name
                bad.write_bytes(data)
                self.play(bad, 10, code=1)
                self.assertIn("not a 3DS game", self.said)
        self.play(self.elf, 10, "", "--bios", self.t, code=1)


if __name__ == "__main__":
    unittest.main()
