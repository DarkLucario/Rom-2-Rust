"""Memory of the original and the port: what changes is read back, the first difference is found, and chance and a late console do not hide a real one."""
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import memory, relatives

HEAD = "frame\tname\toffset\tbytes\n"


class Memory(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.t = Path(t.name)

    def history(self, text):
        (self.t / "memory.tsv").write_text(HEAD + text, "ascii")
        return memory.history(self.t / "memory.tsv")

    def test_changes_are_put_together_again(self):
        h = self.history("1\ta\t0\t00000000\n3\ta\t0\t01\n3\ta\t2\t0203\n5\ta\t-\t\n6\ta\t0\tffffffff\n")
        self.assertEqual(h, {"a": [(1, bytes(4)), (3, bytes((1, 0, 2, 3))), (5, None), (6, b"\xff" * 4)]})

    def test_the_first_difference_is_found(self):
        one = self.history("3\ta\t0\t0000000000\n5\ta\t4\t07\n3\tb\t0\t11\n")
        two = self.history("1\ta\t0\t0000000000\n3\ta\t4\t08\n1\tb\t0\t11\n")
        fine, said, best = memory.compare(one, two, [3, 4, 5, 6], 2, {})
        self.assertFalse(fine)
        self.assertIn("b: the same in all 4 steps", said)
        self.assertIn("a: the same in 2 of 4 steps. The first other one is frame 5 (port: 3): 1 bytes from 4. At 4 it has 07, the port 08", said)
        self.assertEqual(best, {"a": 2, "b": 4})
        self.assertTrue(memory.compare(one, two, [3, 4, 5, 6], 2, best)[0])  # known now
        fine, said, _ = memory.compare(one, two, [3, 4, 5, 6], 2, {"a": 3, "b": 4})
        self.assertFalse(fine)
        self.assertIn("something got worse", said)
        self.assertFalse(memory.compare({"b": one["b"]}, two, [3], 2, {"a": 1})[0])  # one that nobody looks at any more
        self.assertFalse(memory.compare(one, one, [], 0, {})[0])  # nothing compared is not passed

    def test_work_in_the_middle_of_a_step_is_no_difference(self):
        """The console was late in frame 4: what it did there counts when it is done with it."""
        one, two = self.history("1\ta\t0\t00\n4\ta\t0\t01\n5\ta\t0\t02\n"), self.history("1\ta\t0\t00\n3\ta\t0\t02\n")
        self.assertTrue(memory.compare(one, two, [2, 5], 0, {})[0])

    def test_steps(self):
        for text, want in (("frame\tkeys\tpicture\tasked\n1\t0\tab\t0\n2\t0\tab\t1\n3\t0\tab\t0\n4\t0\tab\t1\n", [2, 4]), ("frame\tkeys\tpicture\n1\t0\tab\n", [])):
            (self.t / "frames.tsv").write_text(text, "utf-8")
            self.assertEqual(memory.steps(self.t / "frames.tsv"), want)

    def test_names(self):
        self.assertEqual(memory._parts("a", "*gA"), (True, "gA", "", ""))
        self.assertEqual(memory._parts("a", "gA->b.c"), (False, "gA", "->", "b.c"))
        for name, what in (("a b", "gA"), ("a", "gA[2]"), ("a", "*gA->b"), ("a", "gA; panic!()")):
            with self.subTest(what), self.assertRaises(ValueError):
                memory._parts(name, what)

    def test_a_known_game_without_symbols(self):
        wants = {"party": "gPlayerParty", "money": "gSaveBlock1Ptr->money", "odd": "gOdd", "gone": "gMain"}
        with mock.patch.object(relatives, "symbols_of", lambda rom: None), mock.patch.object(relatives, "study", lambda rom: {"sha1": "f3ae088181bf583e55daf962a92bb46f4f1d07b7"}):
            found, told = memory.places(self.t / "x.gba", wants)
        self.assertEqual((found["money"], told), (("03005D8C+490", 0), "rom_files/places.json"))
        options, lost = memory.arguments(wants, found, {"party": 600, "money": 4, "odd": 1})
        self.assertEqual(options, ["--follow", "party=020244EC:258", "--follow", "money=03005D8C+490:4"])
        self.assertEqual(len(lost), 2)
        _, lost = memory.arguments({"a": "gA"}, {"a": ("1", 8)}, {"a": 16})
        self.assertIn("8 bytes in the original and 16 in the port", lost[0])


if __name__ == "__main__":
    unittest.main()
