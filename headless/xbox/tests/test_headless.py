"""python tests/test_headless.py: xbox-headless.exe with a stand-in for xbased.

It checks the options, the script, how a run starts and ends, and the files. It does not check xbased itself: that needs a game.
python tests/test_headless.py GAME.iso also plays that game for ten seconds."""
import os
import shutil
import struct
import subprocess
import sys
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "common"))
from checks import Case, fnv, png  # noqa: E402

BUILD = HERE.parent / "build"
GAME = Path(sys.argv.pop()).resolve() if len(sys.argv) > 1 and Path(sys.argv[-1]).is_file() else None


class Xbox(Case):
    @classmethod
    def setUpClass(cls):
        BUILD.mkdir(exist_ok=True)
        subprocess.run(["rustc", "--edition", "2024", HERE / "fake_xbased.rs", "-o", BUILD / "fake_xbased.exe"], check=True)
        subprocess.run(["rustc", "--edition", "2024", "--test", HERE.parent / "xbox-headless.rs", "-o", BUILD / "unit.exe"], check=True)

    def setUp(self):
        super().setUp()
        self.exe = self.t / "xbox-headless.exe"
        shutil.copy2(HERE.parent / "xbox-headless.exe", self.exe)
        self.home = self.t / "xbased"
        self.home.mkdir()
        shutil.copy2(BUILD / "fake_xbased.exe", self.home / "xbased.exe")
        self.game = self.t / "it's a gäme.iso"
        self.game.write_bytes(bytes(0x10000) + b"MICROSOFT*XBOX*MEDIA" + bytes(3000))
        self.out = self.t / "out"

    def line(self, *more):
        return [self.exe, self.game, "--out", self.out, "--frames", "60", *more]

    def go(self, *more, code=0, script="1 START\n12 A+STICK:0,128\n", **env):
        (self.t / "keys.txt").write_text(script)
        done = subprocess.run(self.line("--input", self.t / "keys.txt", *more), env=os.environ | {"XBOX_HEADLESS_START": "2"} | env, capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout + done.stderr

    def starts(self):
        return len((self.home / "starts.txt").read_text())

    def test_units(self):
        subprocess.run([BUILD / "unit.exe", "-q"], check=True, capture_output=True)

    def test_a_run_and_its_files(self):
        save = self.t / "save"
        (save / "UDATA").mkdir(parents=True)
        (save / "UDATA/old.txt").write_text("old")
        self.assertIn("60 frames", self.go("--at", "30,60", "--ram", "--save", save, "--clock", "1100000000"))
        self.assertEqual(sorted(p.name for p in self.out.iterdir()), ["000030.main.bin", "000030.png", "000060.main.bin", "000060.png", "end.sav", "frames.tsv", "log.txt", "sound.wav"])
        sound = (self.out / "sound.wav").read_bytes()
        self.assertEqual((sound[:4], struct.unpack("<HHIIHH", sound[20:36]), sound[40:]), (b"RIFF", (1, 2, 48000, 192000, 4, 16), b"\x08\0\0\0abcdefgh"))
        self.assertEqual(png(self.out / "000030.png"), (2, 1, bytes([3, 2, 1, 6, 5, 4])))
        rows = [r.split("\t") for r in (self.out / "frames.tsv").read_text().splitlines()]
        self.assertEqual((len(rows), rows[0]), (61, ["frame", "keys", "stick", "rstick", "picture"]))
        self.assertEqual([r[0] for r in rows if r[4] != "-"][1:], ["30", "60"])
        self.assertEqual(rows[30][4], fnv(bytes([3, 2, 1, 6, 5, 4])))
        self.assertEqual((rows[10][1], rows[40][1:4]), ("16", ["256", "-32767,0", "0,0"]))
        ram = (self.out / "000060.main.bin").read_bytes()
        self.assertEqual(len(ram), 64 << 20)
        self.assertGreaterEqual(int.from_bytes(ram[0x14700:0x14704], "little"), 1000)
        self.assertEqual(sorted(p.name for p in (self.out / "end.sav").rglob("*.txt")), ["new.txt", "old.txt"])
        self.assertEqual([p.name for p in save.rglob("*.txt")], ["old.txt"])
        log = (self.out / "log.txt").read_text().splitlines()
        self.assertEqual([x[6:] for x in log if x.startswith("order") and "shot" not in x], ["START*9999999", "START*0", "A*9999999", "sticks -32767 0 0 0", "quit"])
        args = (self.home / "args.txt").read_text(encoding="utf-8").splitlines()
        self.assertEqual(Path(args[0]), self.game)
        clock = next(int(a[6:]) for a in args if a.startswith("clock="))
        self.assertAlmostEqual(time.time() + clock / 1000, 1100000000, delta=20)
        self.assertIn("would write over", self.go("--save", self.out / "end.sav", code=1))

    def test_a_start_that_stands_still(self):
        self.assertIn("try 2 went well", self.go("--no-sound", FAKE="second"))
        self.assertFalse((self.out / "sound.wav").exists())
        self.assertEqual(self.starts(), 2)

    def test_it_never_starts(self):
        self.assertIn("DID NOT START in 6 tries", self.go(code=1, FAKE="never", XBOX_HEADLESS_START="0"))
        self.assertEqual((self.out / "log.txt").read_text().strip(), "said by the game")

    def test_how_it_ends(self):
        for fake, code, said in (("over", 0, "ended itself"), ("crash", 3, "CRASHED"), ("hang", 3, "HANGS"), ("stopped", 3, "ON AN ERROR")):
            with self.subTest(fake):
                self.assertIn(said, self.go("--hang", "1", "--frames", "200", code=code, FAKE=fake))
        self.assertIn("--limit", self.go("--limit", "1", "--frames", "200", code=3))

    def test_a_clock_that_starts_again(self):
        begin = time.monotonic()
        self.assertIn("90 frames", self.go("--frames", "90", FAKE="again"))
        self.assertLess(time.monotonic() - begin, 4)

    def test_one_at_a_time(self):
        first = subprocess.Popen(self.line(), stdout=subprocess.PIPE)
        while not (self.home / "starts.txt").exists():
            time.sleep(0.02)
        self.assertIn("waiting for it", self.go())
        first.communicate()
        self.assertEqual((first.returncode, self.starts()), (0, 2))

    def test_refused(self):
        self.assertIn("line 1 of the button script", self.go(code=1, script="0 A\n"))
        self.assertIn("needs a folder", self.go("--save", self.game, code=1))
        (self.home / "xbased.exe").rename(self.home / "gone.exe")
        self.assertIn("build.py", self.go(code=1))
        self.game.write_bytes(bytes(0x20000))
        self.assertIn("not a disc image of an original Xbox game", self.go(code=1))
        self.assertFalse((self.home / "starts.txt").exists())

    @unittest.skipUnless(GAME, "no game given")
    def test_a_real_game(self):
        done = subprocess.run([HERE.parent / "xbox-headless.exe", GAME, "--out", self.out, "--frames", "600", "--at", "600", "--ram"], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(png(self.out / "000600.png")[:2], (640, 480))
        self.assertAlmostEqual((self.out / "sound.wav").stat().st_size / 192000, 10, delta=2)
        self.assertEqual((self.out / "000600.main.bin").read_bytes()[0x10000:0x10004] == bytes(4), False)


if __name__ == "__main__":
    unittest.main()
