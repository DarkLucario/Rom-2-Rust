"""Tests ps2-headless.exe with a small game that is built here. It takes the place of the BIOS, so nothing of Sony is needed.
Needs a Rust nightly with its source: rustup component add rust-src --toolchain nightly"""
import os
import struct
import sys
import tempfile
import unittest
import wave
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "common"))
import checks
from checks import disc, fnv, png

SHARED = 0x200000  # in the main memory, see game.rs
RUST = checks.rust()
BITS = {name: 1 << i for i, name in enumerate(("SELECT", "L3", "R3", "START", "UP", "RIGHT", "DOWN", "LEFT", "L2", "R2", "L1", "R1", "TRIANGLE", "CIRCLE", "CROSS", "SQUARE"))}  # as games see them
CARD = 8650752


def bios(program):
    """PROGRAM as a BIOS file: with the list of parts that PCSX2 looks for."""
    program += bytes(-len(program) % 16)
    version = b"0200AC20040614\n\0"
    entry = lambda name, size: struct.pack("<10sHI", name, 0, size)
    parts = entry(b"RESET", len(program)) + entry(b"ROMDIR", 64) + entry(b"ROMVER", 16) + bytes(16)
    return (program + parts + version).ljust(0x400000, b"\0")


@unittest.skipUnless(RUST, "no Rust nightly with rust-src")
class Game(checks.Case):
    exe = HERE.parent / "ps2-headless.exe"

    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        folder = Path(t.name)
        elf = checks.rust_game(RUST, HERE.parent / "build/test-game", "mipsel-sony-psx", HERE / "game.rs", HERE / "game.ld", folder)
        at, size = struct.unpack_from("<I", elf, 28)[0], None
        for i in range(struct.unpack_from("<H", elf, 44)[0]):
            kind, offset, address, _, size = struct.unpack_from("<5I", elf, at + i * 32)
            if kind == 1 and address <= 0xBFC00000 < address + size:
                program = elf[offset + 0xBFC00000 - address:offset + size]
        cls.bios = folder / "Tést.bin"  # also checks names with accents
        cls.bios.write_bytes(bios(program))
        cls.iso = folder / "Tést.iso"
        cls.iso.write_bytes(disc({"SYSTEM.CNF": b"BOOT2 = cdrom0:\\TEST_000.01;1\r\nVER = 1.00\r\nVMODE = NTSC\r\n", "TEST_000.01": elf}, b"PLAYSTATION"))

    def play(self, rom, frames, script="", *more, **how):
        return super().play(rom, frames, script, *(() if "--bios" in more else ("--bios", self.bios)), *more, **how)

    def shown(self, out, frame):
        """The buttons and both sticks, which the game drew as three bands."""
        width, height, rgb = png(out / f"{frame:06}.png")
        self.assertEqual(width, 640)
        band = lambda n: rgb[(height * (n * 2 + 1) // 6 * width + 320) * 3:][:3]
        keys, left, right = band(0), band(1), band(2)
        return keys[0] | keys[1] << 8, tuple(left[:2]), tuple(right[:2])

    def shared(self, out, frame):
        return struct.unpack_from("<6I", (out / f"{frame:06}.main.bin").read_bytes(), SHARED)

    def test_buttons_reach_the_game(self):
        names = [n for n in BITS if n not in ("TRIANGLE", "L3")] + ["LEFT+R1", "-"]  # those two do something else
        out = self.play(self.iso, 100, "".join(f"{10 + i * 5} {name}\n" for i, name in enumerate(names)), "--every", 1)
        for i, name in enumerate(names):
            want = sum(BITS.get(n, 0) for n in name.split("+"))
            for frame in range(12 + i * 5, 15 + i * 5):
                self.assertEqual(self.shown(out, frame)[0], want, (name, frame))
        rows = self.trace(out)
        self.assertEqual([row[1] for row in rows][:9], ["0"] * 9)
        self.assertEqual(rows[-1][:4], ["100", "0", "127,127", "127,127"])

    def test_every_place_of_the_sticks(self):
        script = "".join(f"{i + 10} STICK:{i},{255 - i}+RSTICK:{255 - i},{i}\n" for i in range(256))
        out = self.play(self.iso, 270, script + "266 L1\n", "--every", 1)
        seen = [self.shown(out, i)[1:] for i in range(10, 271)]
        late = seen.index(((0, 255), (255, 0)))
        self.assertIn(late, (0, 1))
        self.assertEqual(seen[late:late + 256], [((i, 255 - i), (255 - i, i)) for i in range(256)])
        self.assertEqual(self.shown(out, 270), (BITS["L1"], (127, 127), (127, 127)))
        self.assertEqual(self.trace(out)[9][2:4], ["0,255", "255,0"])

    def test_picture_and_its_hash(self):
        out = self.play(self.iso, 30, "10 L1+UP\n", "--at", "30")
        self.assertEqual(self.trace(out)[29][4], fnv(png(out / "000030.png")[2]))
        self.assertEqual(len(self.trace(out)), 30)

    def test_two_runs_are_the_same(self):
        script = "10 STICK:3,200\n20 CIRCLE\n30 -\n40 CROSS\n42 -\n60 L3\n"
        a, b = (self.play(self.iso, 120, script, "--every", 40, "--ram", out=name) for name in "ab")
        files = self.same(a, b)
        self.assertEqual(len(files), 3 * 6 + 4)

    def test_memory_card(self):
        out = self.play(self.iso, 60, "20 CIRCLE\n21 -\n", "--at", "15,60")
        self.assertFalse((out / "000015.ps2").exists(), "the card had not changed yet")
        card = (out / "end.ps2").read_bytes()
        at = 0x1000 * 528
        self.assertEqual((len(card), card[at:at + 128], set(card[at + 128:])), (CARD, bytes(range(0x40, 0xC0)), {255}))
        self.assertTrue(card.startswith(b"Sony PS2 Memory Card Format 1.2.0.0"), "an empty card is formatted")
        self.assertEqual(card[41 * 2 * 528 + 0x40:][:2] + card[41 * 2 * 528 + 528 + 0x40:][:3], b".\0..\0", "with a top folder")
        self.assertEqual((out / "000060.ps2").read_bytes(), card)
        again = self.play(self.iso, 60, "20 SQUARE\n", "--save", out / "end.ps2", "--at", "10,60", "--ram", out="again")
        self.assertEqual((self.shared(again, 10)[5], self.shared(again, 60)[5]), (0, 0x43424140))
        self.assertEqual((out / "end.ps2").read_bytes(), card, "the given card was changed")
        self.assertFalse((again / "end.ps2").exists())
        self.play(self.iso, 5, "", "--save", self.bios, code=1, out="wrong")
        self.assertIn("memory card", self.said)

    def test_results_of_an_earlier_run_do_not_stay(self):
        out = self.play(self.iso, 60, "20 CIRCLE\n21 -\n", "--at", "60")
        self.assertTrue((out / "end.ps2").is_file())
        self.play(self.iso, 60, "", "--at", "60")
        self.assertFalse((out / "end.ps2").exists() or (out / "000060.ps2").exists())

    def test_the_clock(self):
        for seconds, want in ((946684800, "00000900010100"), (1767323045, "05041202010126")):  # it runs on the time of Japan: 9 hours later
            with self.subTest(seconds):
                out = self.play(self.iso, 20, "", "--clock", seconds, "--at", "20", "--ram", out=str(seconds))
                got = struct.pack("<2I", *self.shared(out, 20)[3:5])
                self.assertEqual((got[1:4] + got[5:8]).hex(), {"00000900010100": "000009010100", "05041202010126": "050412020126"}[want])

    def test_sound(self):
        out = self.play(self.iso, 180, "60 CROSS\n")
        with wave.open(str(out / "sound.wav")) as w:
            self.assertEqual(w.getparams()[:3], (2, 2, 48000))
            n = w.getnframes()
            data = struct.unpack(f"<{n * 2}h", w.readframes(n))
        self.assertAlmostEqual(n / 48000, 180 / 59.94, delta=0.03)
        left, right = data[::2], data[1::2]
        self.assertEqual(set(left[:40000]), {0})
        part = left[-48000:]
        self.assertAlmostEqual(sum(a < 0 <= b for a, b in zip(part, part[1:])), 48000 / 28, delta=2)
        self.assertGreater(max(part), 5000)
        self.assertAlmostEqual(max(part) / max(right[-48000:]), 2, delta=0.1)
        self.assertFalse((self.play(self.iso, 5, "", "--no-sound", out="quiet") / "sound.wav").exists())

    def test_what_the_game_prints(self):
        out = self.play(self.iso, 40, "20 L3\n")
        self.assertEqual([line.split("\t")[1:] for line in (out / "log.txt").read_text().splitlines() if "\tgame\t" in line], [["game", "hello from the game"]])

    def test_crash(self):
        out = self.play(self.iso, 100, "20 TRIANGLE\n", code=3)
        self.assertIn("CRASHED", self.said)
        self.assertRegex((out / "log.txt").read_text(), r"\n2[01]\tPCSX2\t.*(TLB Miss|Bus Error), .*addr=0x50000000 \[load\]")
        self.assertIn(len(self.trace(out)), (20, 21))
        self.assertTrue((out / f"{len(self.trace(out)):06}.png").is_file())

    def test_nothing_stays_in_the_temporary_folder(self):
        with mock.patch.dict(os.environ, {"TEMP": str(self.t / "temp"), "TMP": str(self.t / "temp")}):
            (self.t / "temp").mkdir()
            self.play(self.iso, 5)
            self.play(self.iso, 5, "", "--save", self.bios, code=1)
        self.assertEqual(list((self.t / "temp").iterdir()), [])

    def test_wrong_input_is_refused(self):
        for script in ("5 A\n", "5 STICK:256,0\n", "5 RSTICK:0\n", "5 TOUCH:1,1\n"):
            with self.subTest(script):
                self.play(self.iso, 10, script, code=1)
                self.assertIn("line", self.said)
        for name, data in (("wii.iso", bytes(0x90000)), ("psp.iso", disc({"UMD_DATA.BIN": b"TEST"})), ("text.elf", b"hello")):
            with self.subTest(name):
                bad = self.t / name
                bad.write_bytes(data)
                self.play(bad, 10, code=1)
                self.assertIn("not a PlayStation 2 game", self.said)
        self.play(self.iso, 10, "", "--bios", self.iso, code=1)
        self.assertIn("BIOS", self.said)


if __name__ == "__main__":
    unittest.main()
