"""Data cards: the pipeline carries tables over by itself, and its proof must catch a wrong byte and a wrong pointer."""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import leash, cards, compare, sources, tables  # noqa: E402

TYPES = """struct Item { const char *name; unsigned short price; void (*use)(int); const unsigned char *icon; int kind:3; };
extern const struct Item gItems[];
extern int gCounter;
void Heal(int amount);
"""
ITEMS = """#include "items.h"
static const unsigned char sIcon[] = {1, 2, 3, 4};
static const unsigned char sUnused[] = {9, 8, 7};
int gCounter = 5;
static int sRoom[4];
int *const gInside = &sRoom[2];
const struct Item gItems[] = {
#include "data/potions.h"
};
"""
POTIONS = "    [0] = {\"Potion\", 300, Heal, &sIcon[1], -2},\n    [1] = {\"Elixir\", 1200, 0, sIcon, 3},\n    [2] = {.name = \"\"},\n"


def program(root: Path) -> None:
    for name, text in {"include/items.h": TYPES, "src/items.c": ITEMS, "src/data/potions.h": POTIONS,
                       "src/heal.c": "#include \"items.h\"\nstatic const int sRates[] = {1, 2};\nvoid Heal(int amount) { gCounter += amount * sRates[amount & 1]; }\n",
                       "src/other.c": "static const int sRates[] = {3, 4};\nint Rate(int i) { return sRates[i & 1]; }\n",
                       "src/data/never.h": "#ifdef OTHER_GAME\nconst int gNever[] = {\n    [0] = 1,\n    [1] = 1,\n    [2] = 1,\n};\n#endif\n",
                       "src/never.c": "#include \"data/never.h\"\nint Zero(void) { return 0; }\n",
                       "tool.py": "def helper():\n    return 1\n"}.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text, "utf-8")


class Tables(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        cls.root, cls.crate, cls.work = (Path(cls.t.name, n) for n in ("orig", "toy", "cards"))
        program(cls.root)
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(cls.crate), "--name", "toy-game"], check=True, capture_output=True)
        cards.split(cls.root, cls.work)
        cls.said = cards.carry(cls.work, cls.crate, [])
        cls.data, cls.status = cards._load(cls.work)

    @classmethod
    def tearDownClass(cls):
        cls.t.cleanup()

    def test_all_data_cards_are_settled(self):
        kinds = {c["id"]: c["kind"] for c in self.data["cards"]}
        self.assertEqual(kinds["src-data-potions-h-001"], "data")
        self.assertEqual(self.status["src-data-potions-h-001"]["state"], "done", self.said)
        self.assertEqual(self.status["src-data-never-h-001"]["state"], "unused", self.said)
        self.assertNotIn("tool-py-001", kinds)  # a build helper is not part of the program

    def test_a_card_with_functions_is_never_only_data(self):
        self.assertEqual(cards._kind("const int a[] = {\n" + "    [0] = 1,\n" * 50 + "};\nint F(int x)\n{\n return a[x];\n}\n", {"F"}, ".c"), "logic")

    def test_a_wrong_byte_and_a_wrong_pointer_are_caught(self):
        file = self.crate / "src/data/src_items_c.bin"
        good = file.read_bytes()
        for what, old, new in (("byte", (300).to_bytes(2, "little"), (301).to_bytes(2, "little")), ("text", b"Elixir", b"Elixer"), ("name", b"\x04\x00Heal", b"\x04\x00Hurt")):
            with self.subTest(what):
                self.assertEqual(good.count(old), 1)
                file.write_bytes(good.replace(old, new))
                self.assertTrue(tables.prove(self.crate)["src_items_c"])
        file.write_bytes(good)
        self.assertEqual(tables.prove(self.crate)["src_items_c"], "")

    def test_the_program_can_use_the_tables(self):
        (self.crate / "tests/use.rs").write_text('''use toy_game::c_data;
#[repr(C)] struct Item { name: *const u8, price: u16, call: usize, icon: *const u8, kind: i32 }
#[test] fn reads() { unsafe {
    let items = c_data::find("gItems").unwrap() as *const Item;
    assert_eq!((*items.add(1)).price, 1200);
    assert_eq!(std::slice::from_raw_parts((*items).name, 7), b"Potion\\0");
    assert_eq!(*(*items).icon, 2);
    assert_eq!(*c_data::find("sUnused").unwrap(), 9);
    assert_eq!(*(c_data::find("src_heal_c:sRates").unwrap() as *const i32), 1);
    assert_eq!(*(c_data::find("src_other_c:sRates").unwrap() as *const i32), 3);
    assert_eq!(c_data::missing(), ["Heal", "sRoom"]);
    // A restart of the console: what the program changed is as at the start, pointers too, at the same address.
    let (counter, items) = (c_data::find("gCounter").unwrap() as *mut i32, c_data::find("gItems").unwrap() as *mut Item);
    let was = (*items).name;
    (*counter, (*items).name, (*items).price) = (77, std::ptr::null(), 1);
    c_data::again();
    assert_eq!((*counter, (*items).name, (*items).price), (5, was, 300));
} }
''', "utf-8")
        p = leash.run(["cargo", "test", "--offline", "--test", "use"], cwd=self.crate, capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stdout[-1500:] + p.stderr[-1500:])

    def test_variables_have_room_behind_them(self):
        """Item 255 ("none") of a list with 65: harmless in C on the console, so it must not reach another variable or crash here. A restart clears it too."""
        with tempfile.TemporaryDirectory() as t:
            src = Path(t)
            (src / "c_types.rs").write_text("pub type B = u8;\n", "utf-8")
            (src / "c_globals.rs").write_text(compare.HEADS["c_globals.rs"] + "pub static LIST: Global<[[u64; 12]; 65]> = Global::new();\npub static ONE: Global<u8> = Global::new();\n", "utf-8")
            (src / "main.rs").write_text("""mod c_types; mod c_globals;
fn main() { unsafe {
    let list = c_globals::LIST.get() as *mut [u64; 12];
    let others: Vec<Box<[u8; 8192]>> = (0..64).map(|_| Box::new([7; 8192])).collect();
    assert_eq!(*list.add(255), [0; 12]);
    for i in 0..256 { *list.add(i) = [u64::MAX; 12]; }
    *c_globals::ONE.get() = 3;
    assert!(others.iter().all(|x| x.iter().all(|b| *b == 7)));
    c_globals::fresh();
    assert!((0..256).all(|i| *list.add(i) == [0; 12]) && *c_globals::ONE.get() == 0);
} }
""", "utf-8")
            p = leash.run(["rustc", "--edition", "2024", "-Awarnings", "main.rs"], cwd=src, capture_output=True, text=True)
            self.assertEqual(p.returncode, 0, p.stderr[-1500:])
            p = leash.run([str(next(x for x in src.iterdir() if x.name in ("main.exe", "main")))], capture_output=True, text=True)
            self.assertEqual(p.returncode, 0, p.stderr[-1500:])

    def test_a_function_has_one_address(self):
        with tempfile.TemporaryDirectory() as t:
            src = Path(t) / "src"
            src.mkdir()
            (src / "c_calls.rs").write_text('pub unsafe extern "C-unwind" fn a__Step(x: u8) -> i32 {\n    if let Some(at) = stand_in("a__Step") {\n        return 1;\n    }\n    crate::port_a_c_001::Step(x)\n}\n', "utf-8")
            port = src / "port_a_c_001.rs"
            head = 'pub unsafe extern "C-unwind" fn Step(x: u8) -> i32 { 0 }\npub unsafe extern "C-unwind" fn Own() {}\n'
            port.write_text(head + "// Step as usize\nlet a = Step as usize; let b = Own as usize; let c = Step as *const () as usize; // Step as usize\n", "utf-8")
            self.assertEqual(tables.ways(Path(t)), {("port_a_c_001", "Step"): "a__Step"})
            self.assertEqual([tables.one_address(Path(t)), tables.one_address(Path(t))], [1, 0])
            self.assertEqual(port.read_text("utf-8"), head + "// Step as usize\nlet a = crate::c_calls::a__Step as usize; let b = Own as usize; let c = crate::c_calls::a__Step as *const () as usize; // Step as usize\n")

    def test_the_public_function_answers_when_another_file_has_a_private_one(self):
        with tempfile.TemporaryDirectory() as t:
            src = Path(t) / "src"
            src.mkdir()
            for name, how in (("port_a_c_001", "static void Heal(int x)"), ("port_b_c_001", "void Heal(int x)")):
                (src / f"{name}.rs").write_text(f'// The original, line 3:\n//   {how}\n//   {{\n//   }}\npub unsafe extern "C-unwind" fn Heal(x: i32) {{}}\n', "utf-8")
            lost = []
            with mock.patch.object(tables, "_outside", lambda _: ({"Heal", "Gone"}, set())):
                (src / "data").mkdir()
                (src / "data/src_x_c.bin").write_bytes(b"")
                self.assertEqual("".join(tables._code(Path(t), ["src_x_c"], set(), lost)).strip(), '(_, "Heal") => (crate::port_b_c_001::Heal as *const () as usize, 0),')
            self.assertEqual(lost, ["Gone"])

    def test_names_that_two_files_share_stay_apart(self):
        self.assertEqual(sources.private_names(self.root.resolve()), {"sRates"})


if __name__ == "__main__":
    unittest.main()
