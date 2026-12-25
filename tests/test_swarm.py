"""The search for crashes: a sound game comes through, and a planted mistake is found with its place."""
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import game, swarm


class Swarm(unittest.TestCase):
    def test_a_new_game_comes_through_and_planted_mistakes_are_found(self):
        with tempfile.TemporaryDirectory() as t:
            project = Path(t) / "Swarm Test"
            game.create(project)
            text, fine = swarm.look(project, 8, 6000, 1, 8)
            self.assertTrue(fine, text)
            self.assertIn("8 fine", text)
            code = project / "src/game.rs"
            old = code.read_text("utf-8")
            begin = re.search(r"    fn frame\(&mut self, (\w+): &mut Io\) \{\n", old)
            line = old[:begin.end()].count("\n") + 1
            for bad, sign in (("unsafe { *(0x7000_0000_0000 as *mut u8) = 1 }", "crash c0000005: writing"), ('panic!("planted")', "planted")):
                code.write_text(old[:begin.end()] + f"        if {begin[1]}.input.pressed & 1 != 0 {{ {bad} }}\n" + old[begin.end():], "utf-8")
                text, fine = swarm.look(project, 4, 6000, 1, 4)
                self.assertFalse(fine, text)
                self.assertIn(sign, text)
                self.assertIn(f"4 x game.rs:{line}", text)
                self.assertIn("4 games of 6000 frames: 4 crashed", text)


if __name__ == "__main__":
    unittest.main()
