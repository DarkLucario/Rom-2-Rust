"""A changed copy of a game: the moved functions are found again and get their names, and the changed one gets none. Needs the Android NDK."""
import random
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from pipeline import cards, relatives, roms
from test_roms import CRT, ds_rom, link

NAMES = ["walk", "heal", "shop", "fight", "save", "talk"]


def game(numbers, before="", twins=False) -> str:
    """Every function does another sum with its number, and calls the one before it."""
    text = "typedef unsigned int u32; #define N __attribute__((noinline))\n".replace("; #", ";\n#") + "volatile u32 score;\nN u32 first(u32 a) { score += a; return score * 3; }\n" + before
    last = "first"
    for name, n in zip(NAMES, numbers):
        ops = "".join(f" a = (a << {1 + (n >> i) % 7}) ^ (a >> {1 + (n >> i + 2) % 5}) ^ {3 + (n >> i) % 200};" for i in range(6))
        text += f"N u32 {name}(u32 a) {{{ops} return {last}(a) + {n % 90}; }}\n"
        last = name
    if twins:  # two that differ only in where their data is: no way to tell them apart
        text += "volatile u32 x, y; N void twin_a(void) { first(x); x++; first(x); } N void twin_b(void) { first(y); y++; first(y); }\n"
        last = "(twin_a(), twin_b(), talk)"
    return text + f"int game_main(void) {{ for (;;) {last}(score); }}\n"


class Relatives(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        self.at = Path(t.name)
        self.enterContext(mock.patch.object(relatives, "KNOWN", self.at / "known"))

    def rom(self, name, source, data=b"", symbols=False):
        code, places = link(self.at / name, 0x08000000, {"crt.s": CRT, "game.c": source})
        file = self.at / f"{name}.gba"
        file.write_bytes(code.ljust(0x4000, b"\0") + data)
        if symbols:
            shutil.copy(self.at / name / "a.elf", file.with_suffix(".elf"))
        return file, places

    def test_a_changed_copy(self):
        rng = random.Random(3)
        numbers, data = [rng.randrange(1 << 20) for _ in NAMES], rng.randbytes(40000)
        old, _ = self.rom("old", game(numbers, twins=True), data, symbols=True)
        more = "N u32 added(u32 a) { return first(a ^ 77) * 5 + first(a); }\n"
        numbers[2] += 12345  # shop is another one now
        new, places = self.rom("new", game(numbers, more, twins=True).replace("first(a) +", "added(a) +"), rng.randbytes(64) + data)
        other, _ = self.rom("other", game([rng.randrange(1 << 20) for _ in NAMES]), rng.randbytes(40000))
        said = relatives.identify(new, [old, other])
        self.assertIn("old.gba", said.split("Closest known ROMs:")[1].split("\n")[1])
        self.assertIn("Not one of the unchanged games", said)
        names = relatives.names(new)
        wrong = {name for at, name in names.items() if places.get(name) != at}
        self.assertEqual(wrong, set(), "a wrong name is worse than none")
        self.assertLessEqual({"heal", "fight", "save", "talk"}, set(names.values()))
        self.assertFalse({"shop", "twin_a", "twin_b"} & set(names.values()))
        this, relative = relatives.study(new), relatives.study(old)
        self.assertGreater(relatives.compare(this, relative)[1], 0.9, "the pictures moved by 64 bytes and are still found")
        at = places["heal"]
        self.assertEqual(cards._named(f"code\t-\t{at:x}\tT\t-", names), f"code\t-\t{at:x}\tT\theal")
        self.assertEqual(cards._named(f"code\tov001\t{at:x}\tT\t-", names), f"code\tov001\t{at:x}\tT\t-")
        # Names that come later, and those of the ROM itself, count too.
        self.assertEqual({relatives.names(old)[places_] for places_ in relatives.names(old)} & {"walk", "talk"}, {"walk", "talk"})

    def test_a_ds_game_with_an_encrypted_start(self):
        code, _ = link(self.at / "ds", 0x02000800, {"game.c": game([7 ** i + 999 for i in range(6)])}, cpu="arm946e-s", target="thumbv5te-none-eabi")
        rom = ds_rom(random.Random(1).randbytes(0x800) + code, 0x02000000, [], entry=0x02000800)
        with self.assertRaisesRegex(ValueError, "encrypted"):
            roms.nds(rom)
        self.assertGreaterEqual(len(relatives.fingerprints(rom, "nds")), 5)

    def test_symbol_files(self):
        (self.at / "a.sym").write_text("08000204 g 00000010 Main\n03001234 l 00000000 gCount\n")
        (self.at / "a.map").write_text(" .text          0x08000200      0x100 main.o\n                0x08000204                Main\n                0x0800020c                . = 1\n")
        self.assertEqual(relatives.symbols(self.at / "a.sym"), {"Main": (0x8000204, 0x10, ""), "gCount": (0x3001234, 0, "")})
        self.assertEqual(relatives.symbols(self.at / "a.map"), {"Main": (0x8000204, 0, "")})


if __name__ == "__main__":
    unittest.main()
