"""The feature map: what the program can do, how far each feature is, and which features need each other."""
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards, features


def card(cid, file, kind="logic", needs=(), **more):
    return {"id": cid, "file": file, "kind": kind, "needs": list(needs), "defines": [], "tokens": 10} | more


class Features(unittest.TestCase):
    def named(self, cs, rules=""):
        made = features.find(cs, rules)
        return {c["id"]: made["list"][i]["name"] for c, i in zip(cs, made["of"])}

    def test_code_and_tables_of_one_feature_are_together(self):
        got = self.named([card("a", "src/battle_main.c"), card("b", "src/data/battle_moves.h", "data"), card("c", "src/save.c"), card("d", "src/data/maps/Town/scripts.inc", "data"),
                          card("e", "src/shop.c"), card("f", "src/agb_flash.c"), card("g", "src/battle_ai_main.c"), card("h", "src/SoundPlayer.cpp"), card("i", "src/fldeff_flash.c")])
        self.assertEqual(got, {"a": "Battles", "b": "Battles", "c": "Saving", "d": "Story and events", "e": "Items and shops", "f": "Saving", "g": "Computer opponents", "h": "Sound and music", "i": "World and maps"})

    def test_a_rom_without_names(self):
        got = self.named([card("a", "recovered.c", part="Sound"), card("b", "data/sound/data_08.c", "data"), card("c", "recovered.c", part="Game logic"), card("d", "data/unknown_data/data_09.c", "data"), card("e", "recovered.c", part="AreaEntry")])
        self.assertEqual(got, {"a": "Sound and music", "b": "Sound and music", "c": "Game logic", "d": "Not understood yet", "e": "World and maps"})

    def test_what_only_this_program_has_keeps_its_own_name(self):
        got = self.named([*(card(f"c{i}", f"src/contest_{i}.c") for i in range(3)), card("z", "src/zebra.c")])
        self.assertEqual((got["c0"], got["z"]), ("Contest", "Small parts"))
        got = self.named([card("a", "src/secret_base.c", tokens=9000), card("b", "src/data/secret_base/rooms.h", "data"), card("z", "src/zebra.c")])
        self.assertEqual(got, {"a": "Secret base", "b": "Secret base", "z": "Small parts"})

    def test_your_own_names_come_first(self):
        cs = [card("a", "recovered.c", part="Sound"), card("b", "recovered.c", defines=[]) | {"defines": ["FUN_0801"]}, card("c", "src/save.c")]
        rules = "# mine\nWhat you play / Flying: FUN_08* nothing\nnot a rule\nMemory card: src/sa*.c\n"
        self.assertEqual(self.named(cs, rules), {"a": "Sound and music", "b": "Flying", "c": "Memory card"})
        made = features.find(cs, rules)
        self.assertEqual({f["name"]: f["group"] for f in made["list"]}["Flying"], "What you play")

    def test_links_come_from_what_the_cards_need(self):
        made = features.find([card("a", "src/battle_main.c", needs=["s", "b", "gone"]), card("b", "src/battle_util.c", needs=["s"]), card("s", "src/save.c")])
        names = [f["name"] for f in made["list"]]
        self.assertEqual([(names[a], names[b], n) for a, b, n in made["links"]], [("Battles", "Saving", 2)])

    def test_every_project_gets_it_with_its_first_map(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (top / "game").mkdir()
        (top / "game/save.c").write_text("int Save(void)\n{\n    return 1;\n}\n", "utf-8")
        (top / "game/battle.c").write_text("int Save(void);\nint Fight(void)\n{\n    return Save();\n}\n", "utf-8")
        cards.split(top / "game", top / "cards")
        said = json.loads(re.fullmatch(r"show\((.*)\)\n", (top / "cards/.rom2rust/progress.js").read_text("utf-8"), re.S)[1])
        self.assertEqual({f["name"] for f in said["features"]["list"]}, {"Battles", "Saving"})
        self.assertEqual((len(said["features"]["of"]), len(said["features"]["links"])), (len(said["cards"]), 1))
        page = (top / "cards/PROGRESS.html").read_text("utf-8")
        self.assertIn('<section id="features"', page)
        self.assertNotIn("<!--FEATURES-->", page)
        (top / "cards/inputs").mkdir(exist_ok=True)
        (top / "cards/inputs/features.txt").write_text("Memory card: save.c\n", "utf-8")
        cards.draw_map(top / "cards")
        self.assertIn('"Memory card"', (top / "cards/.rom2rust/progress.js").read_text("utf-8"))


if __name__ == "__main__":
    unittest.main()
