"""The story scripts of the Webfoot engine: read, written, and moved between its two forms. Made-up bytes only."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import story
from pipeline.story import Op


def bits(text: str) -> bytes:
    """Bits as the packer stores them: words of 32, highest bit first, lowest byte first."""
    text = text.replace(" ", "")
    text += "0" * (-len(text) % 32)
    return b"".join(int(text[i:i + 32], 2).to_bytes(4, "little") for i in range(0, len(text), 32))


SEVEN = "001 0000 0 0 01000000 "  # a letter is 7 bits from here on, counted from 64
END = "000 0000000 00"


class Story(unittest.TestCase):
    def test_numbers(self):
        self.assertEqual(story.read_code(bytes([1, 6, 1, 7, 17]), story.SHORT)[0], [Op(1, (3,)), Op(1, (-3,)), Op(17)])

    def test_long_number(self):
        self.assertEqual(story.read_code(bytes([1, 0x81, 0x70, 17]), story.SHORT)[0], [Op(1, (120,)), Op(17)])
        self.assertEqual(story.write_code([Op(1, (-120,)), Op(17)], story.WIDE), bytes([1, 0x81, 0x71, 17]))

    def test_push_several(self):
        self.assertEqual(story.read_code(bytes([29, 2, 4, 6, 17]), story.WIDE)[0], [Op(29, (2, 3)), Op(17)])

    def test_code_goes_on_after_end_when_a_jump_leads_there(self):
        ops, used = story.read_code(bytes([0, 9, 19, 3, 0, 5, 17, 0, 1, 17]), story.SHORT)
        self.assertEqual((ops[1], used), (Op(19, (4,)), 10))

    def test_jump_changes_width(self):
        ops, _ = story.read_code(bytes([0, 9, 19, 3, 0, 5, 17, 0, 1, 17]), story.SHORT)
        wide = story.write_code(ops, story.WIDE)
        self.assertEqual(wide, bytes([0, 9, 19, 0, 5, 0, 5, 17, 0, 1, 17]))
        self.assertEqual(story.read_code(wide, story.WIDE)[0], ops)

    def test_loop_back_both_ways(self):
        ops = [Op(0, (3,)), Op(27), Op(0, (1,)), Op(28, (2,)), Op(17)]
        for d in (story.SHORT, story.WIDE):
            self.assertEqual(story.read_code(story.write_code(ops, d), d)[0], ops)

    def test_refuses(self):
        for bad in (bytes([30, 17]), bytes([0]), bytes([19, 1, 0, 5, 17])):
            with self.assertRaises(story.StoryError):
                story.read_code(bad, story.SHORT)
        with self.assertRaises(story.StoryError):
            story.write_code([Op(18, (300,))] + [Op(20)] * 299 + [Op(17)], story.SHORT)

    def test_unpacks_letters_and_a_repeat(self):
        # H, i, then two letters again from 2 back, then the end
        packed = bits(SEVEN + "1 0001000 1 0101001 000 0000010 00 " + END)
        self.assertEqual(story.unpack(packed + b"next"), (b"HiHi", len(packed)))

    def test_pack_and_unpack(self):
        for data in (b"", b"a", bytes(range(256)) * 2, b"ab" * 300 + bytes(500), bytes(7 * i * i % 251 for i in range(3000))):
            packed = story.pack(data)
            self.assertEqual(story.unpack(packed + b"next"), (data, len(packed)))
        self.assertLess(len(story.pack(bytes(5000))), 200)

    def test_unpack_refuses_cut_off_data(self):
        with self.assertRaises(story.StoryError):
            story.unpack(bits(SEVEN + "1 0001000"))


if __name__ == "__main__":
    unittest.main()
