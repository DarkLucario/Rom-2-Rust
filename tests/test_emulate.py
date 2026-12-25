"""The command passes everything on to the emulator. The emulator has its own tests, in its own folder."""
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import rom2rust
from pipeline import common, emulate

GBA = common.EMULATORS[".gba"]
sys.path.insert(0, str(common.HEADLESS / "common"))
import checks


@unittest.skipUnless(GBA.is_file() and checks.NDK, "gba-headless is not built, or no Android NDK")
class Emulate(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory()
        cls.addClassCleanup(t.cleanup)
        cls.rom = Path(t.name) / "test.gba"  # made here: there are no ROM files in the project
        cls.rom.write_bytes(checks.link(Path(t.name), GBA.parent / "tests/cartridge.c", 0x08000000, "--target=armv4t-none-eabi").ljust(0x100000, b"\0"))

    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.t = Path(t.name)

    def test_the_results_and_the_exit_code_come_back(self):
        (self.t / "keys.txt").write_text("5 A+UP\n")
        self.assertEqual(rom2rust.main("emulate", [str(self.rom), "--frames", "20", "--at", "20", "--input", str(self.t / "keys.txt"), "--out", str(self.t / "run")]), 0)
        rows = (self.t / "run/frames.tsv").read_text().splitlines()
        self.assertEqual((len(rows), rows[4].split("\t")[1], rows[5].split("\t")[1]), (21, "0", "65"))
        self.assertTrue((self.t / "run/000020.png").is_file())
        self.assertEqual(rom2rust.main("emulate", [str(self.t / "missing.gba"), "--frames", "5", "--out", str(self.t / "run")]), 1)

    def test_results_go_to_the_output_folder_by_default(self):
        with mock.patch.object(common, "OUTPUT", self.t / "output"):
            self.assertEqual(rom2rust.main("emulate", [str(self.rom), "--frames", "5"]), 0)
        self.assertTrue((self.t / "output/emulate/test/frames.tsv").is_file())

    def test_every_console_has_its_own_emulator(self):
        for name, program in (("a.GBA", "gba-headless.exe"), ("b.nds", "nds-headless.exe"), ("c.iso", "psp-headless.exe"), ("d.CSO", "psp-headless.exe"), ("EBOOT.PBP", "psp-headless.exe"),
                              ("e.3ds", "3ds-headless.exe"), ("f.CCI", "3ds-headless.exe"), ("g.CHD", "ps2-headless.exe")):
            with mock.patch("pipeline.leash.run") as run:
                rom2rust.main("emulate", [name, "--frames", "5", "--out", "x"])
            self.assertEqual((run.call_args[0][0][0].name, run.call_args[0][0][1:]), (program, [name, "--frames", "5", "--out", "x"]))
        with self.assertRaisesRegex(ValueError, r"\.gba \.nds \.iso"):
            rom2rust.main("emulate", ["game.sfc", "--frames", "5"])

    def test_the_disc_says_which_playstation(self):
        def cso(image):
            parts = [image[i:i + 2048] for i in range(0, len(image), 2048)]
            packed = [(c := zlib.compressobj(9, zlib.DEFLATED, -15)).compress(p) + c.flush() for p in parts]
            places = [24 + 4 * (len(parts) + 1)]
            for p in packed:
                places.append(places[-1] + len(p))
            return struct.pack("<4sIQIBBH", b"CISO", 24, len(image), 2048, 1, 0, 0) + struct.pack(f"<{len(places)}I", *places) + b"".join(packed)

        for system, program in ((b"PLAYSTATION", "ps2-headless.exe"), (b"PSP GAME", "psp-headless.exe")):
            image = checks.disc({"A.TXT": b"a"}, system)
            for name, data in (("a.iso", image), ("a.CSO", cso(image))):
                with self.subTest(system=system, name=name):
                    (self.t / name).write_bytes(data)
                    self.assertEqual(emulate.emulator_for(self.t / name).name, program)
        (self.t / "short.cso").write_bytes(b"CISO")
        self.assertEqual(emulate.emulator_for(self.t / "short.cso").name, "psp-headless.exe")

    def test_a_missing_emulator_says_how_to_make_it(self):
        with mock.patch.dict(common.EMULATORS, {".gba": self.t / "gone.exe"}), self.assertRaisesRegex(FileNotFoundError, "build.py"):
            rom2rust.main("emulate", [str(self.rom), "--frames", "5"])


if __name__ == "__main__":
    unittest.main()
