"""Tests gba-headless.exe with mGBA's own reference pictures, and with a small cartridge that is built here (needs an Android NDK for clang)."""
import configparser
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
EXE = HERE.parent / "gba-headless.exe"
CINEMA = HERE.parent / "mgba/cinema/gba"

class Case(checks.Case):
    exe = EXE


@unittest.skipUnless(CINEMA.is_dir(), "mGBA's reference pictures are only in its own source archive: they come with ROM files")
class Reference(Case):
    """The picture and the frame numbers are those of mGBA itself."""

    def test_mgbas_own_pictures(self):
        names = "A B SELECT START RIGHT LEFT UP DOWN R L".split()
        for folder in ("blend/disabled-bg-semitrans-blend", "irq/keyirq", "obj/2d-wrap"):
            ini = configparser.ConfigParser()
            ini.read(CINEMA / folder / "config.ini")
            info = ini["testinfo"]
            skip, frames, script = int(info["skip"]), int(info["frames"]), ""
            for item in filter(None, info.get("input", "").split(",")):
                at, keys = item.split(":")
                script += f"{skip + 1 + int(at)} {'+'.join(n for i, n in enumerate(names) if int(keys, 16) >> i & 1) or '-'}\n"
            out = self.play(CINEMA / folder / "test.gba", skip + frames, script, "--every", 1, out=folder.replace("/", "-"))
            for i in range(frames):
                with self.subTest(folder, frame=i):
                    w, h, want = png(CINEMA / folder / f"baseline_{i:04}.png")
                    got = png(out / f"{skip + 1 + i:06}.png")
                    self.assertEqual(got[:2], (w, h))
                    # The reference has 8 bits for each colour, the console 5.
                    self.assertEqual([v >> 3 for v in got[2]], [v >> 3 for v in want])


@unittest.skipUnless(NDK, "no Android NDK")
class Cartridge(Case):
    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        folder = Path(t.name)
        cls.rom = folder / "Tést.gba"  # also checks names with accents
        cls.rom.write_bytes(checks.link(folder, HERE / "cartridge.c", 0x08000000, "--target=armv4t-none-eabi"))
        with cls.rom.open("r+b") as f:
            f.truncate(0x100000)

    def test_buttons_reach_the_game(self):
        script = "".join(f"{5 + i * 5} {name}\n" for i, name in enumerate(("A", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "A+UP+R", "-")))
        out = self.play(self.rom, 60, script, "--every", 5)
        want = [1, 4, 8, 16, 32, 64, 128, 256, 512, 321, 0]
        rows = self.trace(out)
        self.assertEqual([int(row[1]) for row in rows], [0] * 4 + [k for k in want for _ in range(5)] + [0])
        for n, keys in enumerate(want):
            r, g, b = png(out / f"{5 + n * 5:06}.png")[2][:3]  # the game reacts in the very frame that the script names
            self.assertEqual(r >> 3 | g >> 3 << 5 | b >> 3 << 10, keys)

    def test_the_picture_hash_is_what_the_readme_says(self):
        out = self.play(self.rom, 20, "3 A+R\n", "--at", "20")
        rgb = png(out / "000020.png")[2]
        c = [v >> 3 for v in rgb]
        data = b"".join(struct.pack("<H", r | g << 5 | b << 10) for r, g, b in zip(c[::3], c[1::3], c[2::3]))
        self.assertEqual(self.trace(out)[19][2], fnv(data))

    def test_two_runs_are_the_same(self):
        script = "10 A\n12 -\n20 START\n40 LEFT\n"
        a, b = (self.play(self.rom, 200, script, "--every", 50, "--ram", out=name) for name in "ab")
        self.assertEqual(len(self.same(a, b)), 4 * 8 + 4)

    def test_what_is_left_below_the_stack(self):
        out = self.play(self.rom, 30, "", "--at", "30", "--ram", "--watch")
        memory, left = ((out / f"000030.{name}.bin").read_bytes() for name in ("iwram", "leftover"))
        self.assertEqual(len(left), len(memory))
        kept = [i for i in range(len(left)) if left[i] == 1]
        self.assertTrue(0x7E00 < kept[0] and kept[-1] < 0x7F00, kept)
        at = memory.index(b"\xD0" * 16)
        self.assertEqual(left[at:at + 16], b"\1" * 16)
        self.assertFalse(any(left[0x100:0x208]))  # the game's own numbers
        out = self.play(self.rom, 30, "10 SELECT+START\n", "--at", "30", "--ram", "--watch")  # it stands still in the middle of a function
        memory, left = ((out / f"000030.{name}.bin").read_bytes() for name in ("iwram", "leftover"))
        at = memory.index(b"\x5A\0\0\0\xA7\0\0\0")
        self.assertEqual(left[at:at + 12], b"\0" * 4 + b"\2" * 8)  # its own number, and two registers
        self.assertFalse((self.play(self.rom, 5, "", "--at", "5", "--ram") / "000005.leftover.bin").exists())

    def test_saves_and_text_from_the_game(self):
        out = self.play(self.rom, 30, "10 A\n", "--at", "5,30", "--ram")
        self.assertEqual((out / "000005.sav").read_bytes(), b"\xFF" * 0x20000)
        saved = (out / "end.sav").read_bytes()
        self.assertEqual((len(saved), saved[7], saved.count(0xFF)), (0x20000, 0x42, 0x1FFFF))
        self.assertIn("\tsaved", (out / "log.txt").read_text())
        old = self.t / "old.sav"
        old.write_bytes(b"\xFF" * 7 + b"\x33" + b"\xFF" * 0x1FFF8)
        before = old.read_bytes()
        out = self.play(self.rom, 30, "10 A\n", "--save", old, "--at", "30", "--ram", out="again")
        self.assertEqual((out / "000030.iwram.bin").read_bytes()[0x204], 0x33)
        self.assertEqual((out / "end.sav").read_bytes()[7], 0x42)
        self.assertEqual(old.read_bytes(), before, "the given save was changed")

    def test_a_new_eeprom_is_empty_everywhere(self):
        """Without a file, mGBA itself has zeros behind the first 512 bytes. A real chip has not."""
        rom = self.t / "eeprom.gba"
        rom.write_bytes(checks.link(self.t, HERE / "cartridge.c", 0x08000000, "--target=armv4t-none-eabi", "-DEEPROM"))
        with rom.open("r+b") as f:
            f.truncate(0x100000)
        self.assertEqual((self.play(rom, 5) / "end.sav").read_bytes(), b"\xFF" * 520 + b"\x42" * 8 + b"\xFF" * (0x2000 - 528))

    def test_the_clock(self):
        for seconds, want in ((946684800, "00010106000000"), (1767323045, "26010205030405")):  # 2026-01-02 03:04:05, a Friday
            with self.subTest(seconds):
                out = self.play(self.rom, 5, "", "--clock", seconds, "--at", "5", "--ram", out=str(seconds))
                got = bytearray((out / "000005.iwram.bin").read_bytes()[0x100:0x107])
                got[4] &= 0x3F  # the chip marks the afternoon in the hour
                self.assertEqual(got.hex(), want)

    def test_a_clock_inside_a_save_changes_nothing(self):
        save = self.t / "clock.sav"
        save.write_bytes(b"\xFF" * 0x20000 + bytes.fromhex("20010100000000400000000000000000"))
        out = self.play(self.rom, 5, "", "--save", save, "--at", "5", "--ram")
        self.assertEqual((out / "000005.iwram.bin").read_bytes()[0x100:0x107].hex(), "00010106000000")

    def test_sound(self):
        out = self.play(self.rom, 180, "60 START\n")
        with wave.open(str(out / "sound.wav")) as w:
            self.assertEqual(w.getparams()[:3], (2, 2, 32768))
            n = w.getnframes()
            left = struct.unpack(f"<{n * 2}h", w.readframes(n))[::2]
        self.assertAlmostEqual(n / 32768, 180 / 59.7275, delta=0.02)
        self.assertEqual(max(left[:15000]) - min(left[:15000]), 0)
        part = left[-32768:]
        middle = sum(part) / len(part)
        rises = sum(a < middle <= b for a, b in zip(part, part[1:]))
        self.assertAlmostEqual(rises, 131072 / (2048 - 1750), delta=3)

    def test_a_crash_is_reported(self):
        out = self.play(self.rom, 100, "20 B\n", code=3)
        self.assertIn("CRASHED", self.said)
        self.assertIn("Jumped to invalid address: 01000000", (out / "log.txt").read_text())
        rows = self.trace(out)
        self.assertLess(len(rows), 25)
        self.assertTrue((out / f"{len(rows):06}.png").is_file())

    def test_values_that_stay(self):
        """The cartridge counts its frames at 0x03000200. Its pointer is the byte that we set there ourselves."""
        out = self.play(self.rom, 20, "", "--always", "03000300:FF=10", "--always", "03000303:FF=3", "--always", "03000300+5:7=3", "--at", "20", "--ram")
        memory = (out / "000020.iwram.bin").read_bytes()
        self.assertEqual((memory[0x300], memory[0x15] & 7), (0x10, 3))
        for wrong in ("0300:7", "xx:7=3", "03000300:7=9", "03000300:0=0"):
            with self.subTest(wrong):
                self.play(self.rom, 1, "", "--always", wrong, code=1)

    def test_memory_can_be_followed_and_set(self):
        """The cartridge counts its frames at 0x03000200. 0x03000400 holds the address of that when we set two bytes of it, and 4 after it is what the empty save has."""
        out = self.play(self.rom, 20, "", "--follow", "count=03000200:4", "--follow", "far=03000400+4:2", "--always", "03000401:FF=2", "--always", "03000403:FF=3")
        rows = [x.split("\t") for x in (out / "memory.tsv").read_text().splitlines()]
        self.assertEqual(rows[0], ["frame", "name", "offset", "bytes"])
        counted = [r for r in rows if r[1] == "count"]
        self.assertGreater(len(counted), 15)
        self.assertEqual([len(r[3]) for r in counted[:3]], [8, 2, 2])  # all of it once, then only what is new
        self.assertEqual([int(r[3][:2], 16) for r in counted[-3:]], [int(counted[-1][3], 16) - i for i in (2, 1, 0)])
        self.assertEqual([r[2:] for r in rows if r[1] == "far"][0], ["0", "ff00"])
        for wrong in ("a", "a=1", "=1:1", "a=1:0", "a=x:1", "a b=1:1"):
            with self.subTest(wrong):
                self.play(self.rom, 1, "", "--follow", wrong, code=1)

    def test_the_frames_in_which_the_game_looks_at_the_buttons(self):
        rows = self.trace(self.play(self.rom, 20))
        self.assertEqual({r[3] for r in rows[5:]}, {"1"})

    def test_wrong_input_is_refused(self):
        for script in ("5 X\n", "5\n", "0 A\n", "9 A\n5 B\n", "5 A B\n", "5 A+\n"):
            with self.subTest(script):
                self.play(self.rom, 10, script, code=1)
                self.assertIn("line", self.said)
        self.play(self.rom, 10, "# a remark\n\n5 a+down  # and another\n")
        self.play(HERE / "cartridge.c", 10, code=1)
        self.play(self.rom, 10, "", "--at", "11", code=1)
        self.play(self.rom, 10, "", "--wrong", "1", code=1)


if __name__ == "__main__":
    unittest.main()
