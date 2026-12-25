"""Values from the real game: what the debugger prints becomes C."""
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import real

SAID = r"""{func = 0x8164b55 <Task_Wait>, active = 1 '\001', prev = -2 '\376', data = {1, -217}, name = "AB\000", kind = KIND_B, odd = (KIND_A | unknown: 0x8), {x = 5, y = {on = true}},
  next = 0x2001000, text = 0x86a0a3c <sText> "Hello, {you}", all = (void *) 0x0, back = 0x3000010 <gList+8>, call = (void (*)(int)) 0x8000101 <Known>}"""


class Values(unittest.TestCase):
    def game(self) -> real.Real:
        game = object.__new__(real.Real)
        game.functions, game.variables, game.words = {"Known"}, {"gList": True}, {"KIND_A", "KIND_B", "sText"}
        return game

    def test_the_text_of_the_debugger(self):
        v = dict(real.tree(SAID))
        self.assertEqual(v["func"], ("at", 0x8164B55, "Task_Wait"))
        self.assertEqual((v["prev"], v["data"], v["all"], v["back"]), ("-2", [(None, "1"), (None, "-217")], ("at", 0, ""), ("at", 0x3000010, "gList+8")))
        self.assertRaises(ValueError, real.tree, "No symbol \"gNope\" in current context.")

    def test_as_c(self):
        found = []
        text = self.game()._value(real.tree(SAID), "gTask", found)
        self.assertIn(r'.func = 0, .active = 1, .prev = -2, .data = {1, -217}, .name = "AB\000", .kind = KIND_B, .odd = (KIND_A | 0x8), {.x = 5, .y = {.on = 1}}', text)
        self.assertIn(".call = Known", text)
        self.assertEqual([x[0] for x in found], ["gTask.func", "gTask.next", "gTask.text", "gTask.back"])

    def test_memory_as_a_program_file(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (top / "play").mkdir()
        (top / "play/000600.ewram.bin").write_bytes(b"wide" * 4)
        (top / "play/000600.iwram.bin").write_bytes(b"fast" * 2)
        self.assertEqual(real.moments(top), [top / "play/000600"])
        raw = real._file(top / "play/000600", top / "x.elf").read_bytes()
        rows = struct.unpack_from("<I", raw, 32)[0]
        got = [struct.unpack_from("<10I", raw, rows + 40 * i) for i in (1, 2)]
        self.assertEqual([(r[3], raw[r[4]:r[4] + r[5]]) for r in got], [(0x02000000, b"wide" * 4), (0x03000000, b"fast" * 2)])
        self.assertIsNone(real.of(str(top / "inputs/src/a.c")))


if __name__ == "__main__":
    unittest.main()
