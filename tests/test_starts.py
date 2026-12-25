"""A test program that Windows cannot start is an error, never "nothing is wrong"."""
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards

BUSY = subprocess.CompletedProcess([], 0xC0000142, "")
GOOD = subprocess.CompletedProcess([], 0, "Low: test\nHigh: test\n\n2 tests, 0 benchmarks\n")


class Starts(unittest.TestCase):
    def test_it_tries_again(self):
        with mock.patch.object(cards.time, "sleep"), mock.patch.object(cards.leash, "run", side_effect=[BUSY, GOOD]):
            self.assertEqual(cards._names_in("x.exe", Path(".")), ["Low", "High"])

    def test_no_start_is_no_match(self):
        with mock.patch.object(cards.time, "sleep"), mock.patch.object(cards.leash, "run", return_value=BUSY), self.assertRaises(RuntimeError):
            cards._compare_all({"t": "x.exe"}, Path("."))


if __name__ == "__main__":
    unittest.main()
