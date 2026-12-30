"""python tests/test_headless.py: xbox-headless.exe with a stand-in for xbased.

It checks the options, the script, how a run starts and ends, and the files. It does not check xbased itself: that needs a game.
python tests/test_headless.py GAME.iso also plays ten seconds of that game, twice, and compares everything."""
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
        done = subprocess.run(self.line("--input", self.t / "keys.txt", *more), env=os.environ | {"XBASED_HLE_VISALL": "1"} | env, capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout + done.stderr

    def test_units(self):
        subprocess.run([BUILD / "unit.exe", "-q"], check=True, capture_output=True)

    def test_a_run_and_its_files(self):
        save = self.t / "save"
        (save / "UDATA").mkdir(parents=True)
        (save / "UDATA/old.txt").write_text("old")
        self.assertIn("60 frames", self.go("--at", "10,30,60", "--ram", "--save", save, "--clock", "1100000000"))
        self.assertEqual(sorted(p.name for p in self.out.iterdir()),
                         ["000010.main.bin", "000010.png", "000030.main.bin", "000030.png", "000060.main.bin", "000060.png", "end.sav", "frames.tsv", "log.txt", "sound.wav"])
        sound = (self.out / "sound.wav").read_bytes()
        self.assertEqual((sound[:4], struct.unpack("<HHIIHH", sound[20:36]), sound[40:]), (b"RIFF", (1, 2, 48000, 192000, 4, 16), b"\x08\0\0\0abcdefgh"))
        self.assertEqual(png(self.out / "000010.png"), (640, 480, bytes(640 * 480 * 3)))
        self.assertEqual(png(self.out / "000030.png"), (2, 1, bytes([3, 2, 1, 6, 5, 4])))
        rows = [r.split("\t") for r in (self.out / "frames.tsv").read_text().splitlines()]
        self.assertEqual((len(rows), rows[0]), (61, ["frame", "keys", "stick", "rstick", "picture"]))
        self.assertEqual([r[0] for r in rows if r[4] != "-"][1:], ["10", "30", "60"])
        self.assertEqual(rows[30][4], fnv(bytes([3, 2, 1, 6, 5, 4])))
        self.assertEqual((rows[1][1], rows[11][1], rows[12][1:4]), ("16", "16", ["256", "-32767,0", "0,0"]))
        self.assertEqual((self.out / "000060.main.bin").stat().st_size, 64 << 20)
        self.assertEqual(sorted(p.name for p in (self.out / "end.sav").rglob("*.txt")), ["new.txt", "old.txt"])
        self.assertEqual([p.name for p in save.rglob("*.txt")], ["old.txt"])
        orders = (self.home / "orders.txt").read_text().splitlines()
        self.assertEqual(orders[:4], ["pad 0 16 0 0 0 0 0 0 0 0 0 0 0 0", "pad 11 0 255 0 0 0 0 0 0 0 -32767 0 0 0", "shot 10", "ram 10"])
        args = (self.home / "args.txt").read_text(encoding="utf-8").splitlines()
        self.assertEqual(Path(args[0]), self.game)
        self.assertIn("clock=-500000000000", args)  # from xbased's own start of time
        self.assertIn("would write over", self.go("--save", self.out / "end.sav", code=1))
        self.assertEqual(list((self.home / "runs").iterdir()), [])

    def test_how_it_ends(self):
        for fake, code, said in (("over", 0, "40 frames in"), ("over", 0, "ended itself"), ("crash", 3, "CRASHED"), ("stopped", 3, "ON AN ERROR"), ("hang", 3, "30 frames in"), ("doubt", 0, "NOT SURE TO BE THE SAME NEXT TIME: 3 x count")):
            with self.subTest(fake):
                self.assertIn(said, self.go("--hang", "1", "--at", "30", "--ram", code=code, FAKE=fake))
                self.assertEqual((self.out / "log.txt").read_text(), "said by the game\n")
        self.assertIn("--limit", self.go("--limit", "2", "--hang", "1", "--no-sound", code=3, FAKE="slow"))

    def test_no_half_files(self):
        self.assertIn("HANGS", self.go("--hang", "1", "--at", "30", "--ram", "--no-sound", code=3, FAKE="hang"))
        self.assertFalse((self.out / "000030.main.bin").exists() or (self.out / "sound.wav").exists())

    def test_two_at_a_time(self):
        first = subprocess.Popen(self.line(), stdout=subprocess.PIPE, env=os.environ | {"FAKE": "wait"})
        while not list((self.home / "runs").glob("*/out/now")):
            time.sleep(0.02)
        left = self.home / "runs/left"  # by a run that was stopped from outside
        left.mkdir()
        self.assertEqual(self.go().count("60 frames"), 1)
        self.assertFalse(left.exists())
        self.assertIsNone(first.poll())
        self.assertIn(b"60 frames", first.communicate()[0])

    def test_refused(self):
        self.assertIn("line 1 of the button script", self.go(code=1, script="0 A\n"))
        self.assertIn("needs a folder", self.go("--save", self.game, code=1))
        (self.home / "xbased.exe").rename(self.home / "gone.exe")
        self.assertIn("build.py", self.go(code=1))
        self.game.write_bytes(bytes(0x20000))
        self.assertIn("not a disc image of an original Xbox game", self.go(code=1))
        self.assertFalse((self.home / "args.txt").exists())

    @unittest.skipUnless(GAME, "no game given")
    def test_a_real_game_twice(self):
        (self.t / "keys.txt").write_text("400 START\n410 -\n")
        outs = [self.out, self.t / "a longer name for the second run"]
        runs = [subprocess.Popen([HERE.parent / "xbox-headless.exe", GAME, "--out", o, "--frames", "600", "--at", "300,600", "--ram", "--input", self.t / "keys.txt"], stdout=subprocess.PIPE, text=True) for o in outs]
        for run in runs:
            said = run.communicate()[0]
            self.assertEqual((run.returncode, "NOT SURE" in said), (0, False), said)
        self.assertEqual(png(self.out / "000600.png")[:2], (640, 480))
        self.assertAlmostEqual((self.out / "sound.wav").stat().st_size / 192000, 10, delta=0.1)
        self.assertNotEqual((self.out / "000600.main.bin").read_bytes()[0x10000:0x10004], bytes(4))
        for name in ("frames.tsv", "sound.wav", "000300.png", "000600.png", "000300.main.bin", "000600.main.bin"):
            self.assertTrue((outs[0] / name).read_bytes() == (outs[1] / name).read_bytes(), name)


if __name__ == "__main__":
    unittest.main()
