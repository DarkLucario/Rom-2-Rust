"""Several cards at once must end exactly as one after the other: nothing gets easier to pass, and one bad card does not harm the others."""
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import batch, cards, compare, history, leash, runner

HEAD = "typedef unsigned char u8; typedef unsigned short u16; void Print(const char *text, ...);\nextern int gOn; extern u8 gList[8];\nint Plus(int a); int Twice(int a);\n"
FILES = {
    "one.c": '#include "all.h"\nint gOn; u8 gList[8];\nint Plus(int a) { return a + gOn; }\nvoid Say(u8 *p) { Print("%s", p); }\n',
    "two.c": '#include "all.h"\nint Twice(int a) { return Plus(a) * 2; }\nvoid Tell(const u16 *p) { if (p != 0) Print("%s", p); }\n',  # the same kind of call with another type, made at the same moment
    "wrong.c": '#include "all.h"\nint Wrong(int a) { return Twice(a) + 1; }\nint Right(int a) { return a ^ 5; }\n',
    "broken.c": '#include "all.h"\nint Broken(int a) { gList[a & 7] = a; return a >> 1; }\n',
    "half.c": '#include "all.h"\n#include "macros.h"\nint Known(int a) { return a * 3; }\nint Choice(int a) { return _Generic(a, int: a + 1, default: 0); }\n',
    "macros.h": "#define WHEN(x) if (x) { gOn++; }\n#define LOOP(n) for (int i = 0; i < (n); i++) { gOn += i; }\n",
}
real = batch.kits


def spoiled(*a, **k):
    """As if the writer had made two mistakes."""
    made = real(*a, **k)
    for got in made.values():
        words = got.get("drafts", {}).get("written", {})
        if "Wrong" in words:
            words["Wrong"] = words["Wrong"].replace("1", "2")
        if "Broken" in words:
            words["Broken"] = "    nothing_like_this(a)"
    return made


class Batch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.top = Path(cls.enterClassContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()

    def project(self, name, files=FILES):
        root = self.top / name
        (root / "game").mkdir(parents=True)
        (root / "game/all.h").write_text(HEAD, "utf-8")
        for file, text in files.items():
            (root / "game" / file).write_text(text, "utf-8")
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(root / "port")], check=True, capture_output=True)
        cards.split(root / "game", root / "work")
        history.enable(root)
        return root

    def test_a_mistake_between_cards_harms_only_the_guilty_one(self):
        files = {k: FILES[k] for k in ("one.c", "two.c")} | {"level.c": '#include "all.h"\nu8 Level(int a) { return a + gOn; }\n',
                                                            "uses.c": '#include "all.h"\nsigned char Level(int a);\nint Uses(int a) { return Level(a) * 2; }\n'}
        root, builds, build = self.project("between", files), [], batch._build

        def seen(project, tests):
            builds.append(len(tests))
            return ({}, {"": "nobody is named"}) if len(tests) > 2 and nameless else build(project, tests)
        nameless = False
        with mock.patch.object(compare, "NUMBERS", set()), mock.patch.object(batch, "_build", seen), mock.patch.object(batch, "free_memory", lambda: 8.0):
            state, log = self.go(root, "--at-once", "4")
        self.assertEqual({k: state[k] for k in ("one.c", "two.c", "uses.c")}, {"one.c": "done", "two.c": "done", "uses.c": "done"}, log)
        self.assertEqual(builds, [4, 3], log)  # the other three together
        self.assertRegex(log, r"level-c-001 gets a turn of its own: error.*mismatched types")  # and the log says why

        other, nameless = self.project("nameless", files), True
        builds.clear()
        with mock.patch.object(batch, "_build", seen), mock.patch.object(batch, "free_memory", lambda: 8.0):
            state, log = self.go(other, "--at-once", "4")
        self.assertEqual(set(state.values()), {"done"}, log)  # also: one file says `signed char Level`, the function is a u8
        self.assertEqual(builds, [4, 2, 2], log)

    def test_finished_ports_import_only_what_they_use(self):
        root = self.top / "narrow"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(root)], check=True, capture_output=True)
        src = root / "src"
        (src / "c_types.rs").write_text("pub type Kind = u32;\npub const BIG: Kind = 7;\n#[derive(Clone, Copy)]\npub struct Item { pub a: i32 }\npub const Spare: i32 = 1;\n", "utf-8")
        (src / "c_globals.rs").write_text("pub static mut gOn: i32 = 4;\npub static mut gOff: i32 = 5;\n", "utf-8")
        (src / "c_calls.rs").write_text("use crate::c_types::*;\npub unsafe extern \"C-unwind\" fn Pick(k: Kind) -> Kind { k }\npub unsafe extern \"C-unwind\" fn Own() {}\n", "utf-8")
        port = "#![allow(non_snake_case, unused)]\n" + batch.WIDE + "\n// Spare is only mentioned\npub unsafe extern \"C-unwind\" fn Own(i: Item) -> Kind { Pick(BIG) + (i.a + gOn) as Kind }\n"
        for name in ("one", "two"):
            (src / f"port_{name}.rs").write_text(port, "utf-8")
        (src / "port_open.rs").write_text(batch.WIDE + '\npub fn Later() { todo!("port Later") }\n', "utf-8")
        (src / "lib.rs").write_text("#![allow(static_mut_refs)]\npub mod c_types; pub mod c_globals; pub mod c_calls; pub mod port_one; pub mod port_two; pub mod port_open;\n", "utf-8")
        was = batch.narrow(root, {"port_two.rs"})
        self.assertEqual(set(was), {"port_one.rs"})
        self.assertIn("use crate::{c_calls::{Pick}, c_globals::{gOn}, c_types::{BIG, Item, Kind}};", (src / "port_one.rs").read_text("utf-8"))
        self.assertEqual(subprocess.run(["cargo", "check", "--offline"], cwd=root, capture_output=True).returncode, 0)
        self.assertFalse(batch.widen(root, {"port_two.rs": "error"}, was, {"port_two.rs"}))
        self.assertTrue(batch.widen(root, {"port_one.rs": "error"}, {}, set()))
        self.assertEqual((src / "port_one.rs").read_text("utf-8"), port)

    def test_a_card_that_the_pipeline_can_repair_goes_into_the_next_build(self):
        """C reads past the end of a list, Rust stops there: that is put right without a turn alone, and the comparison is the same as ever."""
        root = self.project("again", {"one.c": FILES["one.c"], "past.c": '#include "all.h"\nint gRow[4] = {1, 2, 3, 4};\nint Past(int a) { int own[4] = {5, 6, 7, 8}; return a == 77 ? own[a & 3] : a; }\n',
                                      "two.c": FILES["two.c"], "wrong.c": FILES["wrong.c"]})
        ends, tried = runner.Card._ends, []

        def repaired(card, broken, differs):  # the planted mistake is taken for one that the pipeline can put right
            tried.append((card.cid, sorted(differs)))
            if card.cid == "wrong-c-001" and "Wrong" in differs and len(tried) == 1:
                card.port.bodies["Wrong"] = card.port.bodies["Wrong"].replace("2", "1")
                return True
            return ends(card, broken, differs)
        with mock.patch.object(batch, "kits", spoiled), mock.patch.object(runner.Card, "_ends", repaired), mock.patch.object(batch, "free_memory", lambda: 8.0):
            state, log = self.go(root, "--at-once", "4")
        self.assertEqual(set(state.values()), {"done"}, log)
        self.assertEqual(tried, [("wrong-c-001", ["Wrong"])], log)
        self.assertIn("It goes into the next build", log)
        self.assertNotIn("  wrong-c-001\n", log)  # no turn alone

    def test_what_the_compiler_can_mend_stays_in_the_batch(self):
        """`a + b as i32 < 3` reads as the start of a type's arguments. The compiler says so, and how to write it."""
        root, builds, build = self.project("mended", {"one.c": FILES["one.c"], "two.c": FILES["two.c"], "less.c": '#include "all.h"\nint Less(u8 a, u8 b) { return a + b < 200 ? 1 : 7; }\n'}), [], batch._build

        def seen(project, tests):
            builds.append(len(tests))
            return build(project, tests)
        from pipeline import draft
        with mock.patch.object(draft, "_closed", lambda x: x), mock.patch.object(batch, "WORKER", batch.WORKER.replace("batch.work(", "from pipeline import draft; draft._closed = lambda x: x; batch.work(", 1)), \
                mock.patch.object(batch, "_build", seen), mock.patch.object(batch, "free_memory", lambda: 8.0):
            state, log = self.go(root, "--at-once", "3")
        self.assertEqual((set(state.values()), builds), ({"done"}, [3, 3]), log)
        self.assertNotIn("a turn of its own", log)

    def test_the_next_cards_are_prepared_meanwhile(self):
        files = {f"f{i}.c": f'#include "all.h"\nint Own{i}(int a) {{ return a * {i + 3}; }}\n' for i in range(9)}
        root, steps, build = self.project("ahead", files), [], batch._build

        def kits(dest, data, chosen, *a, **k):
            steps.append(("kits", tuple(chosen)))
            return real(dest, data, chosen, *a, **k)

        def built(project, tests):
            steps.append(("build", len(tests)))
            return build(project, tests)
        with mock.patch.object(batch, "kits", kits), mock.patch.object(batch, "_build", built), mock.patch.object(batch, "free_memory", lambda: 20.0), mock.patch.object(batch, "ROUND", 3), mock.patch.object(batch, "MOST", 1):
            state, log = self.go(root)
        self.assertEqual(set(state.values()), {"done"}, log)
        written = [x for what, given in steps if what == "kits" for x in given]
        self.assertEqual(sorted(written), sorted(set(written)), steps)  # nothing is written twice
        self.assertEqual([n for what, n in steps if what == "build"], [3, 3, 3], log)

    def go(self, root, *more):
        runner.run([str(root / "work"), str(root / "port"), "--models", "none", *more], ask=None)
        data, status = cards._load(root / "work")
        where = {c["id"]: c["file"] for c in data["cards"]}
        return {where[k]: v["state"] for k, v in status.items()}, (root / "work/.rom2rust/run.log").read_text("utf-8")

    def test_the_same_result_as_one_after_the_other(self):
        root = self.project("many")
        with mock.patch.object(batch, "kits", spoiled), mock.patch.object(batch, "free_memory", lambda: 8.0):
            state, log = self.go(root, "--at-once", "4")
        self.assertEqual(state, {"one.c": "done", "two.c": "done", "wrong.c": "blocked", "broken.c": "blocked", "half.c": "blocked"}, log)
        self.assertIn("cards at once", log)
        port = root / "port"
        self.assertEqual(sorted(x.name for x in (port / "src").glob("port_*.rs")), ["port_one_c_001.rs", "port_two_c_001.rs"])  # what is not finished may not stop the others
        names = re.findall(r"fn (Print__\w+)", (port / "src/c_calls.rs").read_text("utf-8"))
        self.assertEqual(sorted(names), ["Print__pp", "Print__pp_2"], log)
        ran = leash.run(["cargo", "test", "--offline"], cwd=port, capture_output=True, encoding="utf8")
        self.assertEqual(ran.returncode, 0, ran.stdout[-1500:])
        last = subprocess.run(["git", "log", "--format=%B"], cwd=root, capture_output=True, text=True).stdout
        self.assertIn("Done: one-c-001", last)
        self.assertFalse(subprocess.run(["git", "status", "--porcelain", "port", "work/.rom2rust/status.json"], cwd=root, capture_output=True, text=True).stdout)

        other = self.project("single")
        states, said = self.go(other, "--at-once", "1")
        self.assertNotIn("at once:", said)
        self.assertEqual(states, state | {"wrong.c": "done", "broken.c": "done"}, said)  # without the planted mistakes

    def test_a_proof_is_only_good_for_the_port_that_was_compared(self):
        root = self.project("proof")
        with mock.patch.object(batch, "free_memory", lambda: 8.0):
            self.go(root, "--cards", "1", "--at-once", "1")
            work, port = root / "work", root / "port"
            cid = "two-c-001"
            cards.original(work, cid, port, [])
            card = runner.Card(work, cid, port)
            card.port.bodies = dict(card.drafts)
            right, alone = batch.compare(work, [card], port)
        self.assertEqual((list(right), alone), ([cid], []))
        text = card.file.read_text("utf-8")
        card.file.write_text(text.replace("Plus(a)", "Plus(a + 1)"), "utf-8", newline="\n")
        with self.assertRaisesRegex(ValueError, "not the port that was compared"):
            cards.finish(work, cid, [], proof=right[cid])
        card.file.write_text(text, "utf-8", newline="\n")
        with self.assertRaisesRegex(ValueError, "not the port that was compared"):
            cards.finish(work, cid, [], proof={"port": text, "results": {k: (False, v[1]) for k, v in right[cid]["results"].items()}})
        self.assertIn("Done", cards.finish(work, cid, [], proof=right[cid]))

    def test_memory_decides(self):
        with mock.patch.object(batch, "free_memory", lambda: batch.ROOM + 2.5 * batch.EACH), mock.patch.object(batch.os, "cpu_count", lambda: 32):
            self.assertEqual(batch.workers(), 2)
            self.assertEqual(batch.workers(1), 1)
        said = []
        with mock.patch.object(batch, "free_memory", lambda: 1.0):
            self.assertEqual(batch.workers(), 1)
            self.assertFalse(batch.wait_for_memory(said.append, lambda: False, limit=0))
            self.assertFalse(batch.wait_for_memory(said.append, lambda: True))
        with mock.patch.object(batch, "free_memory", lambda: 9.0):
            self.assertTrue(batch.wait_for_memory(said.append, lambda: False))


if __name__ == "__main__":
    unittest.main()
