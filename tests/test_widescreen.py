"""The widescreen command: the steps, the places it finds, and what it leaves alone."""
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards, intake, widescreen as w

C = """#define DISPLAY_WIDTH 240
// DISPLAY_WIDTH 240 in a comment
int edge(int x) {
    if (x > 240) return 1;
    return damage * 240;
}
const char *t = "x 240";
void far(void) { if (sprite->x >= 0xF0) hide(); }
"""


class Widescreen(unittest.TestCase):
    def setUp(self):
        self.t = tempfile.TemporaryDirectory()
        self.root = Path(self.t.name)
        self.port, self.src = self.root / "port", self.root / "src"
        (self.port / "src").mkdir(parents=True)
        (self.port / "Cargo.toml").write_text("[package]")
        (self.port / "src/lib.rs").write_text("pub mod a;\n")
        self.src.mkdir()

    def tearDown(self):
        self.t.cleanup()

    def test_every_platform_has_steps_and_a_sensible_shape(self):
        for pid, p in w.PLATFORMS.items():
            self.assertIn(p["wide"], w.STEPS, pid)
            if p["screen"]:
                self.assertTrue(1 < p["shape"] < 1.8 and all(n > 0 for n in p["screen"]), pid)
            text = w.guide(p, None)
            self.assertIn("WIDE-03", text)
            self.assertNotIn("None", text)

    def test_it_finds_the_right_lines(self):
        (self.src / "a.c").write_text(C)
        (self.src / "camera.c").write_text("int load_tiles(void) { return 32; }\n")
        (self.src / "none.c").write_text("int hp(void) { return 3; }\n")
        found = w.scan(self.src, w.PLATFORMS["gba"])
        self.assertEqual(found, [("a.c", [1], [4, 8]), ("camera.c", [], [])])

    def test_it_finds_3d_code_and_recovered_float_bits(self):
        (self.src / "r.c").write_text("void a(void) {\n  gluPerspective(45, 1.3333334f, 1, 9);\n  f(0x3faaaaab);\n  g(1.33);\n  h(16.0f / 9.0f);\n  k(14 / 3, 0.75);\n}\n")
        self.assertEqual(w.scan(self.src, w.PLATFORMS["n64"]), [("r.c", [2], [3, 4, 5])])

    def test_android_and_flash_sources(self):
        (self.src / "AndroidManifest.xml").write_text('<activity\n android:screenOrientation="portrait"/>\n')
        (self.src / "Main.as").write_text("stage.scaleMode = 'noScale';\n")
        self.assertEqual({f[0]: f[1] for f in w.scan(self.src, w.PLATFORMS["apk"])}, {"AndroidManifest.xml": [2], "Main.as": [1]})

    def test_the_command(self):
        (self.src / "a.c").write_text(C)
        with self.assertRaises(ValueError):
            w.prepare(self.port)
        with self.assertRaises(ValueError):
            w.prepare(self.port, "gameboy")
        before = {p: p.read_bytes() for p in self.src.iterdir()}
        out = w.prepare(self.port, str(self.src), "gba")
        self.assertIn("pub mod wide;", out)
        self.assertEqual((self.port / "src/wide.rs").read_bytes(), w.KIT.read_bytes())
        note = self.port / "WIDESCREEN.md"
        self.assertIn("a.c | sure: 1 | look: 4, 8", note.read_text("utf-8"))
        note.write_text("ticked")
        (self.port / "src/wide.rs").write_text("mine")
        self.assertIn("Kept", w.prepare(self.port, "gba"))
        self.assertEqual((note.read_text(), (self.port / "src/wide.rs").read_text()), ("ticked", "mine"))
        self.assertEqual(before, {p: p.read_bytes() for p in self.src.iterdir()})

    def test_a_work_folder_and_the_platform_from_port_toml(self):
        (self.src / "a.c").write_text(C)
        work = cards.split(self.src, self.root / "work")
        rom = self.root / "x.gba"
        rom.write_bytes(b"\0" * 0x200)
        made = intake.write_intake(rom, folder=self.root / "in")
        (self.port / "port.toml").write_text((made / "port.toml").read_text("utf-8"), "utf-8")
        import tomllib
        self.assertEqual(tomllib.loads((made / "port.toml").read_text("utf-8"))["widescreen"], {"original": [240, 160], "shape": 1.5, "method": "tiles"})
        self.assertIn("WIDE-02", (made / "parity.md").read_text("utf-8"))
        w.prepare(self.port, str(work))
        self.assertIn("a.c | sure: 1", (self.port / "WIDESCREEN.md").read_text("utf-8"))


if __name__ == "__main__":
    unittest.main()
