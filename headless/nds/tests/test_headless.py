"""Tests nds-headless.exe with a small cartridge that is built here (needs an Android NDK for clang)."""
import struct
import sys
import tempfile
import unittest
import wave
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "common"))
import checks
from checks import NDK, fnv, png

HERE = Path(__file__).resolve().parent
SHARED = 0x300000  # struct Shared in both.h, counted from the start of the main memory
SAVE = 0x80000


def crc16(data):
    c = 0xFFFF
    for b in data:
        c ^= b
        for _ in range(8):
            c = c >> 1 ^ (0xA001 if c & 1 else 0)
    return c


def cartridge(arm9, arm7):
    rom = bytearray(b"\xFF" * 0x100000)
    rom[:0x4000] = bytes(0x4000)
    rom[0:0x10] = b"HEADLESS\0\0\0\0CPUE"
    rom[0x20:0x40] = struct.pack("<8I", 0x8000, 0x02000000, 0x02000000, len(arm9), 0x40000, 0x02380000, 0x02380000, len(arm7))
    rom[0x84:0x88] = struct.pack("<I", 0x4000)
    rom[0x15E:0x160] = struct.pack("<H", crc16(rom[:0x15E]))
    rom[0x8000:0x8000 + len(arm9)] = arm9
    rom[0x40000:0x40000 + len(arm7)] = arm7
    return rom


@unittest.skipUnless(NDK, "no Android NDK")
class Cartridge(checks.Case):
    exe = HERE.parent / "nds-headless.exe"

    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        folder = Path(t.name)
        arm9 = checks.link(folder, HERE / "arm9.c", 0x02000000, "--target=armv5te-none-eabi")
        arm7 = checks.link(folder, HERE / "arm7.c", 0x02380000, "--target=armv4t-none-eabi")
        cls.rom = folder / "Tést.nds"  # also checks names with accents
        cls.rom.write_bytes(cartridge(arm9, arm7))

    def colour(self, out, frame, bottom=False):
        """The console's 15-bit number for the first pixel of a screen."""
        width, height, rgb = png(out / f"{frame:06}.png")
        self.assertEqual((width, height), (256, 384))
        r, g, b = rgb[len(rgb) // 2 * bottom:][:3]
        return r >> 3 | g >> 3 << 5 | b >> 3 << 10

    def test_buttons_reach_the_game(self):
        script = "".join(f"{5 + i * 5} {name}\n" for i, name in enumerate(("RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y", "X+UP+R", "-")))
        out = self.play(self.rom, 55, script, "--every", 1)
        want = [16, 32, 64, 128, 256, 512, 1024, 2048, 1344, 0]
        rows = self.trace(out)
        self.assertEqual([int(row[1]) for row in rows], [0] * 4 + [k for k in want for _ in range(5)] + [0])
        for n, keys in enumerate(want):  # the cartridge reads the buttons after drawing, so the next picture shows them
            self.assertEqual([self.colour(out, 5 + n * 5 + i) for i in range(1, 5)], [keys] * 4)

    def test_touch_and_both_screens(self):
        out = self.play(self.rom, 40, "10 TOUCH:80,160\n20 X+TOUCH:255,0\n30 -\n", "--at", "9,19,29,39", "--ram")
        self.assertEqual([self.colour(out, n, True) for n in (9, 19, 29, 39)], [0, 10 | 20 << 5 | 1 << 10, 31 | 1 << 10, 0])
        self.assertEqual([self.colour(out, n) for n in (9, 19, 29, 39)], [0, 0, 1024, 0])
        self.assertEqual(struct.unpack("<2I", (out / "000019.main.bin").read_bytes()[SHARED + 4:SHARED + 12]), (80 * 16, 160 * 16))
        self.assertEqual([row[2] for row in self.trace(out)][8:30:10], ["-", "80,160", "255,0"])

    def test_the_picture_hash_is_what_the_readme_says(self):
        out = self.play(self.rom, 20, "3 R+TOUCH:9,99\n", "--at", "20")
        rgb = png(out / "000020.png")[2]
        self.assertEqual(self.trace(out)[19][3:5], [fnv(rgb[:256 * 192 * 3]), fnv(rgb[256 * 192 * 3:])])

    def test_two_runs_are_the_same(self):
        script = "10 A\n12 -\n20 START\n40 LEFT\n50 TOUCH:3,4\n"
        a, b = (self.play(self.rom, 200, script, "--every", 100, "--ram", out=name) for name in "ab")
        self.assertEqual(len(self.same(a, b)), 2 * 10 + 4)

    def test_saves_and_text_from_the_game(self):
        out = self.play(self.rom, 30, "10 A\n", "--at", "5,30")
        self.assertEqual((out / "000005.sav").read_bytes(), b"\xFF" * SAVE)
        saved = (out / "end.sav").read_bytes()
        self.assertEqual((len(saved), saved[7], saved.count(0xFF)), (SAVE, 0x42, SAVE - 1))
        self.assertIn("\tgame\tsaved", (out / "log.txt").read_text())
        old = self.t / "old.sav"
        old.write_bytes(b"\xFF" * 7 + b"\x33" + b"\xFF" * (SAVE - 8))
        before = old.read_bytes()
        out = self.play(self.rom, 30, "10 A\n", "--save", old, "--at", "30", "--ram", out="again")
        self.assertEqual((out / "000030.main.bin").read_bytes()[SHARED + 16], 0x33)
        self.assertEqual((out / "end.sav").read_bytes()[7], 0x42)
        self.assertEqual(old.read_bytes(), before, "the given save was changed")

    def test_the_clock(self):
        for seconds, want in ((946684800, "000101"), (1767323045, "260102")):  # 2026-01-02 03:04:05
            with self.subTest(seconds):
                out = self.play(self.rom, 5, "", "--clock", seconds, "--at", "5", "--ram", out=str(seconds))
                got = (out / "000005.main.bin").read_bytes()[SHARED + 20:SHARED + 27].hex()
                self.assertEqual((got[:6], got[8:]), (want, "030405" if want[0] == "2" else "000000"))  # the byte between them is the day of the week

    def test_sound(self):
        out = self.play(self.rom, 180, "60 START\n")
        with wave.open(str(out / "sound.wav")) as w:
            self.assertEqual(w.getparams()[:3], (2, 2, 32768))
            n = w.getnframes()
            left = struct.unpack(f"<{n * 2}h", w.readframes(n))[::2]
        self.assertAlmostEqual(n / 32768, 180 / 59.8261, delta=0.02)
        self.assertLess(max(left[10000:30000]) - min(left[10000:30000]), 10)
        part = left[-32768:]
        middle = (max(part) + min(part)) / 2
        self.assertGreater(max(part) - min(part), 1000)
        self.assertAlmostEqual(sum(a < middle <= b for a, b in zip(part, part[1:])), 440, delta=2)

    def test_crash_and_power_off(self):
        out = self.play(self.rom, 100, "20 B\n", code=3)
        self.assertIn("CRASHED", self.said)
        self.assertIn("ARM9: prefetch abort (0800000", (out / "log.txt").read_text())
        self.assertLess(len(self.trace(out)), 25)
        out = self.play(self.rom, 100, "20 SELECT\n", out="off")
        self.assertIn("switched the console off", self.said)
        rows = self.trace(out)
        self.assertLess(len(rows), 25)
        self.assertTrue((out / f"{len(rows):06}.png").is_file())

    def test_memory_can_be_followed_and_set(self):
        """What the touch screen's processor writes, and a byte that nobody else uses."""
        out = self.play(self.rom, 20, "", "--follow", f"touch={0x02000000 + SHARED + 4:x}:8", "--follow", "own=02100000:2", "--always", "02100001:F0=50")
        rows = [x.split("\t") for x in (out / "memory.tsv").read_text().splitlines()]
        self.assertEqual(rows[0], ["frame", "name", "offset", "bytes"])
        self.assertEqual([r[3] for r in rows if r[1] == "own"][-1][-2:], "50")
        self.assertTrue([r for r in rows if r[1] == "touch"])
        for wrong in ("a", "a=1", "=1:1", "a=1:0", "a=x:1", "a b=1:1"):
            with self.subTest(wrong):
                self.play(self.rom, 1, "", "--follow", wrong, code=1)

    def test_wrong_input_is_refused(self):
        for script in ("5 Z\n", "5 TOUCH:256,0\n", "5 TOUCH:0,192\n", "5 TOUCH:1\n", "5 TOUCH:1,2,3\n"):
            with self.subTest(script):
                self.play(self.rom, 10, script, code=1)
                self.assertIn("line", self.said)
        good = self.rom.read_bytes()
        bad = self.t / "bad.nds"
        for data in (good[:0x100], b"no" + good[2:], good[:0x40000]):
            bad.write_bytes(data)
            self.play(bad, 10, code=1)
            self.assertIn("ROM", self.said)


if __name__ == "__main__":
    unittest.main()
