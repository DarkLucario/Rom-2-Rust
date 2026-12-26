"""The data of a ROM: files for people and back, and a small game whose own unpacker has to be found. The last part needs the NDK and the GBA emulator."""
import math
import random
import struct
import sys
import tempfile
import subprocess
import unittest
from unittest.mock import patch
from types import SimpleNamespace
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))
from pipeline import common, rom_data
from test_roms import CRT, link


class Files(unittest.TestCase):
    def test_every_file_stands_for_the_same_bytes(self):
        r = random.Random(1)
        for kind in (*rom_data.GROUPS, "other"):
            for size in (1, 2, 4, 31, 32, 64, 96, 256, 512, 2048, 15424, 16384, 65348):
                for b in (r.randbytes(size), bytes(size), bytes(i // 9 & 15 for i in range(size)), (b"Hero: \\x41 100%\n\0" * size)[:size]):
                    ending, made = rom_data.export(kind, b)
                    self.assertEqual(rom_data.back(ending, made), b, (kind, size, ending))

    def test_tiles_become_a_picture(self):
        ending, made = rom_data.export("sprites", bytes([5] * 64 + [9] * 64 + [0] * 128))
        self.assertEqual((ending, made[:4]), (".256.png", b"\x89PNG"))
        w, h, pixels = rom_data._pixels(made)
        self.assertEqual((w, h, pixels[0], pixels[8]), (16, 16, 5, 9))


class Sorting(unittest.TestCase):
    """A ROM made by hand: 0x100 bytes of code, then data."""
    def rom(self, data: bytes, pcode: str) -> rom_data.Rom:
        self.t = tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)
        Path(self.t.name, "functions.tsv").write_text("FUN_08000000\t08000000\tT\t08000000-080000ef\t-\t0\n", "utf-8")
        Path(self.t.name, "pcode.tsv").write_text(pcode, "utf-8")
        return rom_data.Rom(Path(self.t.name), bytes(0xF0) + struct.pack("<4I", 0x08000100, 0, 0, 0) + data)

    def test_tables_lead_to_all_pieces_and_every_byte_has_a_card(self):
        noise = random.Random(2).randbytes(0x9000)
        at = [0x08000120 + i * 0x1200 for i in range(8)]
        r = self.rom(struct.pack("<8I", *at) + noise + b"\1", "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        pieces = rom_data.follow(r, {})
        self.assertLessEqual({0x08000100, *at}, set(pieces))
        self.assertLess(len(pieces), 14, "a number in the noise that looks like an address leads nowhere")
        kinds = rom_data.name(r, pieces, {}, [(at[0], at[0] + 0x1200, rom_data.READ | rom_data.SOUND, {0x08000010}), (at[1], at[1] + 0x1200, rom_data.READ, {0x08000010})])
        self.assertEqual(kinds[at[0]][0], "sound")
        self.assertIn("same instruction", kinds[at[1]][1])
        ranges = rom_data.cut(r, pieces, kinds, 0x08000100)
        self.assertEqual((ranges[0][0], ranges[-1][1]), (0x08000100, r.end))
        self.assertTrue(all(a[1] == b[0] for a, b in zip(ranges, ranges[1:])), "no hole and nothing twice")

    def test_notes_are_known_by_the_program_that_reads_them(self):
        # The mixer reads the samples, which reach the speaker. Only the mixer's caller also calls the one that reads the notes: so that is a part of the sound program.
        rand = random.Random(5)
        at = [0x08000120 + i * 0x400 for i in range(6)]
        r = self.rom(struct.pack("<8I", at[0], 1, at[1], at[2], at[3], 2, at[4], at[5]) + rand.randbytes(0x9000), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        code = lambda a, c: {"name": f"FUN_{a:08x}", "ranges": f"{a:08x}-{a + 15:08x}", "c": c}
        known = {a: code(a, c) for a, c in {0x08000010: "", 0x08000020: "", 0x08000030: "FUN_08000010(); FUN_08000020();", 0x08000040: ""}.items()}
        seen = [(at[0], at[0] + 0x400, rom_data.READ | rom_data.SOUND, {0x08000010}), (at[1], at[1] + 0x200, rom_data.READ, {0x08000020}), (at[4], at[4] + 0x200, rom_data.READ, {0x08000040})]
        kinds = rom_data.name(r, [0x08000100, *at], {}, seen, known)
        self.assertEqual([kinds[a][0] for a in at], ["sound", "sound", "sound", "sound", "table", "unknown"])

    def test_text_with_two_bytes_a_letter(self):
        text = "Bring the seven stones to the old master.".encode("utf-16-le") + bytes(2)
        self.assertTrue(rom_data._text(text))
        self.assertFalse(rom_data._text(struct.pack("<20H", *range(1, 21))))

    def test_scripts_are_known_by_their_habits(self):
        # One function was seen reading some short scripts, another one its records. The scripts that nobody ran use the same commands in another order. Noise stays unknown.
        rand = random.Random(8)
        script = lambda n: b"".join(rand.choice([b"\x1d\x02" + bytes([rand.randrange(4, 9)]) + b"\x02S", b"\x00\x1e\x02x", b"\x02\x1b\x13\x00\x06"]) for _ in range(n)) + b"\x11"
        record = lambda n: b"".join(struct.pack("<HBBf", rand.randrange(900), 77, 9, rand.random() * 1e9) for _ in range(n))
        parts = [script(8) for _ in range(12)] + [record(6) for _ in range(12)] + [script(40), rand.randbytes(200), record(30)]
        parts = [b.ljust(-(-len(b) // 4) * 4, b"\0") for b in parts]
        at, head = [], 0x08000100 + 4 * len(parts) + 4
        for b in parts:
            at.append(head)
            head += len(b)
        r = self.rom(struct.pack(f"<{len(at) + 1}I", *at, 0) + b"".join(parts), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        known = {a: {"name": f"FUN_{a:08x}", "ranges": f"{a:08x}-{a + 15:08x}", "c": ""} for a in (0x08000010, 0x08000040)}
        seen = [(a, a + len(b), rom_data.READ, {0x08000010 if i < 12 else 0x08000040}) for i, (a, b) in enumerate(zip(at[:24], parts))]
        with mock.patch.object(rom_data, "_behind", lambda r: at[0]):
            kinds = rom_data._Guess(r, at, {}, dict(zip(at, [*at[1:], r.end])), {a: ("values", "") if i < 24 else ("unknown", "") for i, a in enumerate(at)})
        kinds.out[at[23]] = "sprites", ""  # there has to be another kind to compare with
        for i in range(12, 24):
            kinds.out[at[i]] = "sprites", ""
        kinds.sure = at[:24]
        kinds.reads(rom_data._readers(seen, at, kinds.ends, {}, known))
        self.assertEqual([kinds.kind(a) for a in at[24:]], ["values", "unknown", "sprites"])

    def test_the_end_proves_a_packed_block_without_a_size(self):
        # Run lengths up to a zero, behind a count and a mark. One record hides a block, one piece has two blocks of which the second has no address, and one only looks packed.
        rand = random.Random(6)
        def block(mark, size):
            runs = []
            while size:
                runs.append((n := min(size, rand.randint(1, 60)), rand.randint(1, 255)))
                size -= n
            b = b"".join(map(bytes, runs)) + b"\0"
            return struct.pack("<HH", rand.randint(1, 90), mark) + b.ljust(-(-len(b) // 4) * 4, b"\0")
        def play(rom, calls):
            out = []
            for _, to, p, *_ in calls:
                i, data = p - 0x08000000, b""
                while i < len(r.rom) and r.rom[i] and len(data) < 0x4000:
                    data, i = data + r.rom[i + 1:i + 2] * r.rom[i], i + 2
                out.append({"ok": True, "read": (p, 0x08000000 + i + 1), "at": 0, "whole": True, "data": data})
            return out
        scripts, pictures = [block(4, rand.randint(300, 900)) for _ in range(30)], [block(0, 64 * rand.randint(10, 20)) for _ in range(30)]
        record, pair = struct.pack("<3I", 0x91827364, 0xE0F0D0C0, 0xA1B2C3D4) + block(4, 500), pictures[0] + bytes(4) + block(0, 640)
        looks = block(4, 500) + rand.randbytes(40)
        parts, at, where = [*scripts, *pictures[1:], record, pair, looks], [], 0x08000100 + 4 * 62
        for b in parts:
            at.append(where)
            where += len(b)
        r = self.rom(struct.pack("<62I", *at) + b"".join(parts), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        how, packed = [{"function": 0x08000011, "order": 0, "skip": 8, "size": 1, "shift": 0, "same": {0: 1}}], {}
        with mock.patch.object(rom_data, "call", play), mock.patch.object(rom_data, "_behind", lambda r: 0x08000100):
            rom_data.unsized(r, Path("none"), packed, how)
            sizes = {p: len(x["data"]) for p, x in packed.items()}
            self.assertEqual(rom_data.unpack(r, Path("none"), sorted(sizes), how, sizes), packed, "they are found again later")
        self.assertEqual(set(packed), {*at[:59], at[59] + 12, at[60], at[60] + len(pictures[0]) + 4})
        self.assertEqual({how[x["how"]]["skip"] for x in packed.values()}, {4})

    def test_one_place_in_a_record_is_for_one_kind(self):
        # 24 rooms: a map, a list of numbers with an odd length, and pictures of which most are known. All rooms name the same function table.
        rand, packed, words, out = random.Random(3), {}, [], {}
        shared, first = 0x08000110, 0x08002000
        for i in range(24):
            place = [first + (i * 3 + k) * 16 for k in range(3)]
            grid = struct.pack("<512H", *(rand.randrange(200) for _ in range(512)))
            odd = struct.pack("<51H", *(rand.randrange(200) for _ in range(51)))
            for p, data, guess in zip(place, (grid, odd, rand.randbytes(1024)), ("tiles", "sound", "sprites" if i % 4 else "unknown")):
                packed[p], out[p] = {"data": data, "end": p + 16, "how": 0}, (guess, "")
            words += [*place, shared, i]
        r = self.rom(bytes(16) + struct.pack(f"<{len(words)}I", *words) + bytes(0x3000), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        pieces = sorted([shared, *packed])
        with mock.patch.object(rom_data, "_behind", lambda r: shared):
            g = rom_data._Guess(r, pieces, packed, dict(zip(pieces, [*pieces[1:], r.end])), out | {shared: ("table", "")})
        g.slots()
        self.assertEqual([{g.kind(first + (i * 3 + k) * 16) for i in range(24)} for k in range(3)], [{"maps"}, {"maps"}, {"sprites"}])

    def test_packed_words_and_pictures(self):
        story = ("Do you really think you can win? " * 8).encode("utf-16-le")
        ring = bytes(6 if 9 < (x - 16) ** 2 + (y - 16) ** 2 < 200 and (x + y) % 9 else 0 for t in range(16) for y0 in [t // 4 * 8] for x0 in [t % 4 * 8] for y in range(y0, y0 + 8) for x in range(x0, x0 + 8))
        noise = random.Random(4).randbytes(1024)
        self.assertEqual([rom_data._story(b) for b in (story, ring, noise, b"@@AABBBA" * 40)], [True, False, False, False])
        self.assertEqual([rom_data._drawn(b) for b in (story, ring, noise)], [False, True, False])

    def test_what_follows_a_packed_block_leads_on(self):
        # A packed block, and behind it a list with the addresses of its own parts.
        a = 0x08000110
        r = self.rom(bytes(16) + bytes(range(1, 33)) + struct.pack("<8I", 1, 2, 3, 4, 5, 6, 7, 8) + struct.pack("<4I", a + 32, a + 40, a + 48, a + 56), f"P\tLOAD\tr:20:4\tc:{a:07x}:4\n")
        self.assertLessEqual({a + 32, a + 40, a + 48, a + 56}, set(rom_data.follow(r, {a: a + 32})))

    def test_a_block_of_a_library_is_cut(self):
        numbers = struct.pack("<10d", *(1 / i for i in range(1, 11)))
        words = b"Illegal address\0\0Out of heap memory\0\0Stack overflow\0Termination request\0\0"
        r = self.rom(bytes(range(200, 216)) + numbers + words, "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        a = 0x08000100
        self.assertEqual(rom_data.inside(r, a, r.end), {a + 16, a + 96})

    def test_tables_show_by_themselves(self):
        waves = struct.pack("<256h", *(round(math.sin(i / 128 * math.pi) * 4096) for i in range(256)))
        swap = bytes([*range(100), 7, 7, 9, *range(103, 256)])
        noise = random.Random(2).randbytes(256)
        at = [0x08000110, 0x08000310, 0x08000410, 0x08000510]
        rows = b"".join(struct.pack("<3I", 0xE0F0D0C0 + i, 0x91827364 - i, 0x08000110) for i in range(8))
        r = self.rom(struct.pack("<4I", *at) + waves + swap + noise + rows, "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        with mock.patch.object(rom_data, "_behind", lambda r: at[0]):
            g = rom_data._Guess(r, at, {}, dict(zip(at, [*at[1:], r.end])), {a: ("unknown", "") for a in at})
        g.numbers()
        self.assertEqual([g.kind(a) for a in at], ["table", "table", "unknown", "table"])

    def guess(self, r, at, packed=None, out=None):
        with mock.patch.object(rom_data, "_behind", lambda r: at[0]):
            return rom_data._Guess(r, at, packed or {}, dict(zip(at, [*at[1:], r.end])), {a: ("unknown", "") for a in at} | (out or {}))

    def test_a_line_of_speech_behind_a_short_head(self):
        line = b"GUARD: Halt!\x0bWho goes there?"
        self.assertEqual([rom_data._line(b) for b in (b"\5\0\1\x2d" + line + b"\0\0", b"\5\0\3\x2d\1\2\3\x08\2\x0c\x11\0" + line + b"\0", line, b"\5\0\1\x2d" + line + b"\xe2\xe3" + line + b"\0")], [True, True, False, False])

    def test_addresses_in_the_working_memory_are_no_dots(self):
        self.assertEqual([rom_data._memory(x) for x in (0x03001120, 0x0201C000, 0x02020202, 0x02000200, 0x03009000, 0x03001121)], [True, True, False, False, False, False])
        rest = random.Random(1).randbytes(64)
        for words, kind in ((struct.pack("<8I", 0x03001120, 0x0300389C, 0x02011000, 5, 0x03000E90, 0, 0x03002080, 1) * 3, "table"), (bytes([2] * 28 + [0x4C, 0x4B, 0x4C, 0x4B]) * 3, "unknown")):
            r = self.rom(struct.pack("<4I", 0x08000110, 0x08000170, 0, 0) + words + rest, "P\tLOAD\tr:20:4\tc:80000f0:4\n")
            self.assertEqual(rom_data.name(r, [0x08000100, 0x08000110, 0x08000170], {}, [])[0x08000110][0], kind)

    def test_a_table_says_how_long_a_sound_is(self):
        for wrong, kind in ((0, "sound"), (1, "unknown")):
            size, at = [1000, 700, 1300, 900], [0x08000100]
            at.append(0x08000100 + 48)
            for n in size[:-1]:
                at.append(at[-1] + n)
            rows = b"".join(struct.pack("<3I", a, 0, 16000 << 16 | n + wrong) for a, n in zip(at[1:], size))
            g = self.guess(r := self.rom(rows + random.Random(4).randbytes(sum(size)), "P\tLOAD\tr:20:4\tc:80000f0:4\n"), at)
            g.described()
            self.assertEqual({g.kind(a) for a in at[1:]}, {kind})
            self.assertEqual(g.kind(at[0]), "unknown")

    def test_a_record_has_the_size_of_its_picture(self):
        # 16 x 16 dots in two pieces, and a record whose width does not fit the shape that the console is told.
        at = [0x08000100, 0x08000118, 0x08000118 + 100, 0x08000118 + 256]
        rows = struct.pack("<4B2I", 8, 8, 16, 16, 0x40002000, at[1]) + struct.pack("<4B2I", 8, 8, 16, 32, 0x40002000, at[3])
        g = self.guess(self.rom(rows + random.Random(4).randbytes(768), "P\tLOAD\tr:20:4\tc:80000f0:4\n"), at, out={at[1]: ("sound", "looks like others that are known")})
        g.described()
        self.assertEqual([g.kind(a) for a in at], ["unknown", "sprites", "sprites", "unknown"])

    def test_lists_that_turn_each_byte_into_another(self):
        rand, at = random.Random(4), [0x08000100, *(0x08000110 + i * 256 for i in range(3))]
        for first, kind in ((0, "table"), (7, "unknown")):
            lists = b"".join(bytes([first, *(rand.randint(1, 255) for _ in range(255))]) for _ in range(3))
            g = self.guess(self.rom(struct.pack("<4I", *at[1:], 0) + lists, "P\tLOAD\tr:20:4\tc:80000f0:4\n"), at)
            g.described()
            self.assertEqual({g.kind(a) for a in at[1:]}, {kind})

    def test_a_row_of_small_packed_pictures(self):
        rand, at = random.Random(4), [0x08000100, *(0x08000114 + i * 8 for i in range(5))]
        r = self.rom(struct.pack("<5I", *at[1:]) + bytes(40), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        dots = lambda: bytes(rand.randint(10, 20) for _ in range(144))
        grid = lambda: bytes(x for _ in range(72) for x in (rand.randint(10, 20), rand.randint(0, 3)))
        for made, kind in ((dots, "tiles"), (grid, "unknown")):
            g = self.guess(r, at, {a: {"data": made(), "end": a + 8, "how": 0} for a in at[1:]})
            g.beside()
            self.assertEqual({g.kind(a) for a in at[1:]}, {kind})

    def test_speech_is_unpacked_whoever_speaks(self):
        # 40 lines of 40 speakers: too few of each to prove anything, but all can be read. One has an address before its text, as three others do, and one unpacks to noise.
        rand = random.Random(6)
        words = "the of and you will never find our seven golden stones before that monster wakes again my friend".split()
        said = lambda: (" ".join(rand.sample(words, 12)) + ".").encode()
        pack = lambda b: b"".join(bytes((1, c ^ 0x80)) for c in b) + b"\0"
        def play(rom, calls):
            out = []
            for _, to, p, *_ in calls:
                i, data = p - 0x08000000, b""
                while i + 1 < len(r.rom) and r.rom[i] and len(data) < 0x4000:
                    data, i = data + bytes([r.rom[i + 1] ^ 0x80]) * r.rom[i], i + 2
                out.append({"ok": True, "read": (p, 0x08000000 + i + 1), "at": 0, "whole": True, "data": data})
            return out
        pad = lambda b: b.ljust(-(-len(b) // 4) * 4, b"\0")
        plain = [pad(struct.pack("<HBB", i + 1, 2, i + 1) + pack(said())) for i in range(40)]
        far = [pad(struct.pack("<HBBI", i + 1, 4, i + 1, 0x08000100) + pack(said())) for i in range(4)]
        noise = pad(struct.pack("<HBB", 3, 2, 90) + pack(rand.randbytes(60)))
        parts, at, where = [*plain, *far, noise], [], 0x08000100 + 4 * 45
        for b in parts:
            at.append(where)
            where += len(b)
        r = self.rom(struct.pack("<45I", *at) + b"".join(parts), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        how, packed = [{"function": 0x08000011, "order": 0, "skip": 8, "size": 1, "shift": 0, "same": {0: 1}}], {}
        with mock.patch.object(rom_data, "call", play), mock.patch.object(rom_data, "_behind", lambda r: 0x08000100):
            rom_data.unsized(r, Path("none"), packed, how)
        self.assertEqual(set(packed), set(at[:44]))
        self.assertEqual({how[packed[p]["how"]]["skip"] for p in at[40:44]}, {8})

    def test_one_stray_mark_decides_nothing(self):
        r = self.rom(random.Random(3).randbytes(0x1000), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        self.assertEqual(rom_data.name(r, [0x08000100], {}, [(0x08000200, 0x08000204, rom_data.READ | rom_data.SOUND, {0x08000010})])[0x08000100][0], "unknown")


# The packing of this game is nobody's: pairs of (how often, value), and the size in front.
GAME = """typedef unsigned u; typedef unsigned char u8; typedef unsigned short u16;
#define N __attribute__((noinline))
extern const u *const list[]; extern const u16 colours[256];
N void grow(u8 *to, const u8 *from) { for (u n = *from++; n; n = *from++) { u v = *from++; while (n--) *to++ = v; } }
N void copy(u16 *to, const u16 *from, u n) { while (n--) *to++ = *from++; }
int game_main(void) {
  *(volatile u16 *)0x04000000 = 0x0100; *(volatile u16 *)0x04000008 = 31 << 8;
  copy((u16 *)0x05000000, colours, 256);
  for (u i = 0;; i = (i + 1) % 12) { const u *p = list[i]; grow((u8 *)0x02000000, (const u8 *)(p + 2)); copy((u16 *)0x06000000, (const u16 *)0x02000000, p[1] / 2); }
}
"""


@unittest.skipUnless(common.EMULATORS[".gba"].is_file(), "needs the GBA emulator")
class Watching(unittest.TestCase):
    def test_an_unpacker_is_believed_when_only_some_blocks_say_their_size(self):
        # Legacy of Goku II: 15 of 24 blocks begin with 1 and their size, the others are of a kind without a size.
        def found(sized):
            r = SimpleNamespace(end=0x08010000, word=lambda a: 1 if a % 0x100 == 0 else 100 + (a >> 8 & 255) if a % 0x100 == 4 and (a >> 8 & 255) < sized else 0xABCD0000 + a)
            answer = lambda c: {"ok": True, "read": (c[2], c[2] + 40), "at": 0, "whole": True, "data": bytes([c[2] >> 8 & 255]) * (100 + (c[2] >> 8 & 255))} if c[2] % 0x100 == 8 else {"ok": False, "read": (0, 0), "at": 0, "whole": False, "data": b""}
            pieces = [0x08000000 + i * 0x100 for i in range(24)]
            with patch.object(rom_data, "call", lambda _, calls: [answer(c) for c in calls]):
                return [(u["function"], u["skip"], u["size"], u["same"], u["worked"]) for u in rom_data.unpackers(r, None, pieces, [(p, p + 4, rom_data.MEMORY, {0x03000000}) for p in pieces], {0x03000000: {"thumb": False}})]
        self.assertEqual(found(15), [(0x03000000, 8, 1, {0: 1}, 15)])
        self.assertEqual(found(5), [], "a few can be chance")

    def test_a_function_that_stops_the_emulator_does_not_stop_the_search(self):
        def one(rom, calls, limit=300):
            if calls[0][0] == 2:
                raise subprocess.TimeoutExpired("gba-headless", limit)
            return [{"ok": True, "at": c[1]} for c in calls]
        with patch.object(rom_data, "_call", one):
            rows = rom_data.call(Path("x"), [(1, 5, 0, 0, 0, 9), (2, 6, 0, 0, 0, 9), (1, 7, 0, 0, 0, 9)])
        self.assertEqual([(x["ok"], x["at"]) for x in rows], [(True, 5), (False, 0), (True, 7)])

    def test_the_unpacker_of_an_unknown_game_is_found(self):
        r, blocks, text = random.Random(4), [], ""
        for i in range(12):
            runs = [(r.randint(4, 200), r.randint(0, 255)) for _ in range(40)]
            size = sum(n for n, _ in runs)
            runs.append((1 + (-size - 1) % 64, 7))
            blocks.append(b"".join(bytes([v]) * n for n, v in runs))
            packed = b"".join(map(bytes, runs)) + b"\0"
            words = struct.unpack(f"<{-(-len(packed) // 4)}I", packed.ljust(-(-len(packed) // 4) * 4, b"\0"))
            text += f"const u b{i}[] = {{ 77, {len(blocks[-1])}, {', '.join(f'{w}u' for w in words)} }};\n"
        text += "const u *const list[] = { " + ", ".join(f"b{i}" for i in range(12)) + " };\nconst u16 colours[256] = { " + ", ".join(str(i * 97 & 32767) for i in range(256)) + " };\n"
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            rom, names = link(t / "gba", 0x08000000, {"crt.s": CRT, "game.c": GAME + text}, first="")
            (t / "cart.gba").write_bytes(rom)
            end = max(names.values()) + 0x100
            (t / "functions.tsv").write_text("".join(f"FUN_{a:08x}\t{a:08x}\tT\t{a:08x}-{a + 0x1f:08x}\tr0:4,r1:4\t0\n" for a in sorted({*names.values()})), "utf-8")
            (t / "pcode.tsv").write_text("".join(f"P\tLOAD\tr:20:4\tc:{a:x}:4\n" for a in range(0x08000000, end, 4)), "utf-8")
            where = [struct.unpack_from("<I", rom, i)[0] for i in range(0, len(rom) - 3, 4)]
            starts = sorted({x for x in where if 0x08000000 <= x < 0x08000000 + len(rom) and x % 4 == 0 and struct.unpack_from("<I", rom, x - 0x08000000)[0] == 77})
            self.assertEqual(len(starts), 12)
            known = {a: {"thumb": True} for a in names.values()}
            m = rom_data.Rom(t, rom)
            pieces = sorted({*starts, 0x08000000, rom.index(struct.pack("<4H", 0, 97, 194, 291)) + 0x08000000})
            seen = rom_data.watch(t / "cart.gba", 1, 300)
            how = rom_data.unpackers(m, t / "cart.gba", pieces, seen, known)
            self.assertEqual([(u["function"] & ~1, u["order"], u["skip"], u["size"], u["same"]) for u in how[:1]], [(names["grow"], 0, 8, 1, {0: 77})])
            packed = rom_data.unpack(m, t / "cart.gba", pieces, how)
            self.assertEqual({p: x["data"] for p, x in packed.items()}, {p: next(b for b in blocks if len(b) == m.word(p + 4) and packed[p]["data"] == b) for p in starts})
            kinds = rom_data.name(m, pieces, packed, seen)
            self.assertEqual({kinds[p][0] for p in starts}, {"tiles"})
            self.assertEqual(kinds[pieces[-1] if pieces[-1] not in starts else next(p for p in pieces if p not in starts and p != 0x08000000)][0], "colours")


def _lz(b: bytes) -> bytes:
    """Packed for the BIOS, without looking for anything that comes twice but the byte before."""
    out, at = bytearray(struct.pack("<I", len(b) << 8 | 0x10)), 0
    while at < len(b):
        flags, body = 0, b""
        for i in range(7, -1, -1):
            n = 0
            while at and n < 18 and at + n < len(b) and b[at + n] == b[at - 1]:
                n += 1
            if n >= 3:
                flags, body, at = flags | 1 << i, body + bytes([n - 3 << 4, 0]), at + n
            elif at < len(b):
                body, at = body + b[at:at + 1], at + 1
        out += bytes([flags]) + body
    return bytes(out) + bytes(-len(out) % 4)


def _huffman(b: bytes) -> bytes:
    """Four bits at a time and a tree in which every number has four bits."""
    tree = bytearray([15])  # 32 bytes with this one: 15 knots and 16 leaves
    tree += bytes([0]) + bytes([0, 1]) + bytes([1, 2, 2, 3]) + bytes([0xC3, 0xC4, 0xC4, 0xC5, 0xC5, 0xC6, 0xC6, 0xC7]) + bytes(range(16))
    bits = "".join(f"{n:04b}" for c in b for n in (c & 15, c >> 4))
    bits += "0" * (-len(bits) % 32)
    return struct.pack("<I", len(b) << 8 | 0x24) + bytes(tree) + b"".join(struct.pack("<I", int(bits[i:i + 32], 2)) for i in range(0, len(bits), 32))


def _flic(frames: int) -> bytes:
    body = b"".join(struct.pack("<IH", 16 + i, 0xF1FA) + bytes(10 + i) for i in range(frames + 1))
    return struct.pack("<I4H", 128 + len(body), 0xAF11, frames, 120, 80).ljust(128, b"\0") + body


class Formats(unittest.TestCase):
    """What proves itself without a function of the game."""
    rom = Sorting.rom

    def test_the_bios_unpacks(self):
        b = random.Random(3).randbytes(200) + bytes(90) + b"abc" * 30
        for packed in (_lz(b), _huffman(b), _huffman(_lz(b))):
            data, end = rom_data._bios(packed + b"more")
            self.assertEqual(data[:len(b)], b)
            self.assertLessEqual(len(packed) - end, 3)
        self.assertEqual(rom_data._bios_once(struct.pack("<I", 32 << 8 | 0x30) + bytes([0x80 | 17, 7, 11]) + bytes(range(12)))[0], bytes([7] * 20) + bytes(range(12)))
        self.assertEqual(rom_data._bios_once(struct.pack("<I", 32 << 8 | 0x81) + bytes([1] * 32))[0], bytes(range(1, 33)))
        for cut in (5, 40, len(_lz(b)) - 40):
            self.assertIsNone(rom_data._bios(_lz(b)[:cut]))
        self.assertIsNone(rom_data._bios(struct.pack("<I", 32 << 8 | 0x81) + bytes(64)), "a difference alone proves nothing")

    def test_packed_blocks_and_animations_are_found_by_their_ends(self):
        rand, blocks = random.Random(4), []
        for i in range(9):
            blocks.append(_huffman(_lz(rand.randbytes(300 + 4 * i))))
        film = _flic(6)
        blocks.append(film + bytes(-len(film) % 4))
        at = [0x08000100 + 4 * 11]
        for b in blocks:
            at.append(at[-1] + len(b))
        r = self.rom(struct.pack("<11I", *at) + b"".join(blocks) + b"\1" * 40, "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        how = rom_data.formats(r)
        self.assertEqual({u["format"]: u["worked"] for u in how}, {"animation": 1, "bios": 9})
        packed = rom_data.unpack(r, Path("no.gba"), rom_data.follow(r, {}), how)
        self.assertEqual([(p, x["end"]) for p, x in sorted(packed.items())], list(zip(at, at[1:])))
        self.assertEqual(packed[at[9]]["data"], film)
        self.assertEqual(rom_data.name(r, rom_data._with(r, packed), packed, [])[at[9]][0], "animation")
        self.assertEqual(rom_data.export("animation", film), (".flc", film))
        self.assertEqual(rom_data._animation(film[:-1]), 0, "a frame is missing")

    def test_equal_pieces_end_to_end(self):
        size, count = 0x100, 20
        first = 0x08000100 + 4 * count
        wild = first + 5 * size + 34  # a number in the last piece that looks like an address
        cells = [struct.pack("<128H", *(random.Random(i).choices(range(60), k=128))) for i in range(count)]
        cells[-1] = cells[-1][:64] + struct.pack("<I", wild) + cells[-1][68:]
        r = self.rom(struct.pack(f"<{count}I", *(first + i * size for i in range(count))) + b"".join(cells) + random.Random(9).randbytes(0x9000), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        pieces = sorted({*rom_data.follow(r, {}), wild})
        self.assertEqual(rom_data._strays(r, set(pieces)), {wild})
        pieces.remove(wild)
        seen = [(first + i * size, first + (i + 1) * size, rom_data.READ | rom_data.MAP, {0x08000010}) for i in (2, 7)]
        kinds = rom_data.name(r, pieces, {}, seen)
        self.assertEqual({kinds[first + i * size][0] for i in range(count - 1)}, {"maps"})

    def test_a_picture_in_rows_and_one_of_tiles(self):
        dots = bytes((x // 9 + y // 7) % 23 * 5 + 1 for y in range(160) for x in range(240))
        tiles = b"".join(dots[(ty * 8 + y) * 240 + tx * 8:(ty * 8 + y) * 240 + tx * 8 + 8] for ty in range(20) for tx in range(30) for y in range(8))
        self.assertTrue(rom_data._screen(dots))
        self.assertFalse(rom_data._screen(tiles))
        ending, made = rom_data.export("bitmap", dots)
        self.assertEqual((ending, rom_data.back(ending, made), rom_data._pixels(made)[:2]), (".screen.png", dots, (240, 160)))
        packed = {0x08000100: {"end": 0x08000200, "data": tiles, "how": 0, "format": "bios"}}
        r = self.rom(random.Random(1).randbytes(0x200), "P\tLOAD\tr:20:4\tc:80000f0:4\n")
        self.assertEqual(rom_data.name(r, [0x08000100, 0x08000200], packed, [])[0x08000100][0], "tiles")



if __name__ == "__main__":
    unittest.main()
