"""The runner with a made-up model: it must repair, give up, hand over, go on after a stop, and never let a model touch anything but its function."""
import json, os, re, shutil, subprocess, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards as s, history, runner as r

C = """int gOn;
int Plus(int a) { return a + gOn; }
int Twice(int a) { return Plus(a) * 2; }
unsigned char Low(unsigned short a) { return a >> 3; }
struct Box { unsigned char low[2], high[2]; } gBox;
int Peek(int n) { return gBox.low[n & 3]; }
"""
RIGHT = {"Plus": "{ a.wrapping_add(*gOn.get()) }", "Twice": "{ Plus(a).wrapping_mul(2) }", "Low": "{ (a >> 3) as u8 }",
         "Peek": "{ (*gBox.get()).low[(n & 3) as usize] as i32 }"}  # C reads high when n is 2: Rust would stop there


def answer(prompt, bodies):
    heads = {m[1]: m[0] for m in re.finditer(r'^pub unsafe extern "C-unwind" fn (\w+)\([^\n]*\{$', prompt, re.M)}
    asked = [n for n in heads if f"The C of {n}:" in prompt]
    return "Here it is:\n```rust\n" + "\n".join(heads[n][:-1] + bodies[n] for n in asked) + "\n```"


class Text(unittest.TestCase):
    STUB = 'use crate::x;\n\nconst A_B: i32 = 1;\n// The original, line 1:\n//   int F(int a) { return a; }\npub unsafe extern "C-unwind" fn F(a: i32) -> i32 {\n    todo!("port F")\n}\n\n// The original, line 2:\n//   void G(void) {}\npub unsafe extern "C-unwind" fn G() {\n    todo!("port G")\n}\n'

    def test_only_the_bodies_change(self):
        p = r.Port(self.STUB)
        self.assertEqual(p.text()[0], self.STUB)
        said = p.take('Sure.\n```rust\nuse std::ptr;\nconst A_B: i32 = 9;\nconst MINE: i32 = 2;\nfn helper(x: i32) -> i32 { x }\n#[inline]\npub unsafe extern "C" fn F(a: i64) -> i32 {\n    let s = "}"; let c = \'{\'; // }\n    helper(a)\n}\n```', ["F", "G"])
        self.assertIn("G", said)
        text, where = p.text()
        self.assertIn('fn F(a: i32) -> i32 {\n    let s = "}"; let c = \'{\'; // }\n    helper(a)\n}\n', text)
        self.assertIn('todo!("port G")', text)
        self.assertEqual(text.count("A_B"), 1)
        self.assertNotIn("std::ptr", text)
        self.assertIn("const MINE", text)
        a, b = where["F"]
        self.assertIn("helper(a)", "\n".join(text.split("\n")[a - 1:b - 1]))

    def test_a_broken_answer_is_an_answer_without_that_function(self):
        for bad in ("fn G() { let a: [u8; 3 = x; }", "fn G();", "fn G() { if x { }", "```rust\nfn G() {", "", "fn G) {{{ ]"):
            p = r.Port(self.STUB)
            self.assertIn("does not have G", p.take(bad, ["G"]), bad)

    def test_stars_in_front_of_a_global(self):
        p = r.Port(self.STUB.replace("const A_B", "//   gList.get(): *mut [Item; 24]\n//   gAt.get(): *mut *mut Item\n//   gOne.get(): *mut u16\nconst A_B"))
        for a, b in {"(*gList.get()).add(1)": "(gList.get() as *mut Item).add(1)", "(*gList.get() as *mut Item).add(2)": "(gList.get() as *mut Item).add(2)", "(**gAt.get()).add(3)": "(*gAt.get()).add(3)",
                     "x(**gOne.get() as u8)": "x(*gOne.get() as u8)", "(**gAt.get()).hp": "(**gAt.get()).hp", "(*gAt.get()).add(1)": "(*gAt.get()).add(1)", "(*gList.get())[2]": "(*gList.get())[2]", "**gElse.get()": "**gElse.get()"}.items():
            self.assertEqual(p.tidy(a), b)
        self.assertEqual(p.tidy("match x {\n    A as u8 | m::B as u8 => { 1 }\n    C => 2,\n    _ => y as u8,\n}"), "match x {\n    it if it == (A as u8) || it == (m::B as u8) => { 1 }\n    C => 2,\n    _ => y as u8,\n}")

    def test_the_question_shows_the_fields_that_are_used(self):
        types = Path(self.enterContext(tempfile.TemporaryDirectory())) / "c_types.rs"
        pad = "".join(f"    pub filler{i}: u32,\n" for i in range(30))
        types.write_text(f"// ITEM Pos\n#[repr(C)]\npub struct Pos {{\n    pub x: i16,\n    pub y: i16,\n    pub zed: i16,\n{pad}}}\n// END\n\n"
                         "// ITEM Show\npub struct Show(pub [u8; 36]);\nimpl Show {\n    pub const common: usize = 0;\n    /// u8\n    pub const common_kind: usize = 0;\n    /// u8\n    pub const common_old: usize = 1;\n    /// u16\n    pub const fan_club_top_score: usize = 4;\n"
                         + "".join(f"    pub const other{i}: usize = {i};\n" for i in range(20)) + "}\n// END\n", "utf-8")
        p = r.Port(self.STUB.replace("const A_B", "//   gPos.get(): *mut Pos\n//   gShow.get(): *mut Show\nconst A_B"))
        text = r.Guide(p, {"F": (1, "int F(int a) { gPos.x = 1; gShow->common.kind = 2; return gShow->fan_club.top.score; }")}, types).about(["F"])
        for word, there in (("pub x:", 1), ("pub y:", 0), ("zed", 0), ("common_kind", 1), ("common_old", 0), ("fan_club_top_score", 1), ("filler3:", 0), ("other3:", 0)):
            self.assertEqual(word in text, bool(there), word)

    def test_names_that_a_macro_glues_together(self):
        types = Path(self.enterContext(tempfile.TemporaryDirectory())) / "c_types.rs"
        types.write_text("", "utf-8")
        p = r.Port(self.STUB.replace("const A_B", "//   GetConfig_SPEED() -> u32\n//   GetConfig_SLOW() -> u32\n//   GetConfig(SPEED) => GetConfig_SPEED()\n//   GetConfig(SLOW) => GetConfig_SLOW()\n//   Fill(0, gMen(1), 8) => { Set(1 | 4); }\nconst A_B"))
        g = r.Guide(p, {"F": (1, "int F(int name) { return GetConfig(SPEED) + 1; Fill(0, gMen(1),\n 8); }")}, types)
        text = g.about(["F"])
        self.assertIn("//   Fill(0, gMen(1), 8) => { Set(1 | 4); }", text)
        self.assertNotIn("GetConfig(SLOW)", text)
        self.assertIn("//   GetConfig_SPEED() -> u32", text)
        self.assertNotIn("GetConfig_SLOW() -> u32", text)

    def test_a_list_is_read_past_its_end_as_in_c(self):
        for a, b in {"let x = @(**gBlock.get()).bag.id[mode as usize].as_ptr();": "let x = (*c_at(&raw const (**gBlock.get()).bag.id, (mode as usize) as usize)).as_ptr();",
                     "    @a[i][f(j, 1)].hp += 1;": "    (*c_at(&raw const (*c_at(&raw const a, (i) as usize)), (f(j, 1)) as usize)).hp += 1;",
                     "if @(*g.get())[k] == 2 {": "if (*c_at(&raw const (*g.get()), (k) as usize)) == 2 {", "@a[1..n].len()": "a[1..n].len()", "@go(1);": "go(1);"}.items():
            self.assertEqual(r._past_the_end(a.replace("@", ""), a.index("@")), b)

    def test_what_is_said_about_a_global(self):
        from pipeline import compare
        place = lambda c, t: compare._place("gX", f"/// C: {c}\npub static gX: Global<{t}> = Global::new();")
        self.assertEqual(place("u8", "u8"), "//   gX.get(): *mut u8")
        self.assertEqual(place("u8[4]", "[u8; 4]"), "//   gX.get(): *mut [u8; 4]")
        self.assertIn("[a][b] of the C is number a * 6 + b", place("struct Monster[4][6]", "[Monster; 24]"))
        self.assertIn("[a][b][c] of the C is number a * 6 + b * 3 + c", place("u8[4][2][3]", "[u8; 24]"))
        self.assertTrue(place("const u8[3], sColors of src/x.c", "[u8; 3]").endswith("// sColors in the C"))
        self.assertEqual(place("u8[][]", "[u8; 256]"), "//   gX.get(): *mut [u8; 256]")

    def test_the_question_has_what_a_macro_stands_for_and_the_new_names(self):
        types = Path(self.enterContext(tempfile.TemporaryDirectory())) / "c_types.rs"
        types.write_text("", "utf-8")
        p = r.Port(self.STUB.replace("const A_B", "//   sColors__x.get(): *mut [u8; 3]   // sColors in the C\n//   sOther__x.get(): *mut u8\n//   Make_(size: u32) -> u8\n//   Take(size: u32) -> u8\n//   #define Make(size) Make_(size, 1)\nconst A_B"))
        self.assertEqual(p.globals["sColors__x"], "[u8; 3]")
        text = r.Guide(p, {"F": (1, "int F(int a) { return Make(sColors[a]); }")}, types).about(["F"])
        self.assertIn("sColors__x.get()", text)
        self.assertIn("//   Make_(size", text)
        self.assertNotIn("sOther", text)
        self.assertNotIn("Take(", text)

    def test_dangerous_or_empty_code_never_gets_in(self):
        for bad in ("std::fs::remove_dir_all(x);", "std :: process::exit(0);", 'include!("x");', "todo!()", "asm!(\"x\")"):
            p = r.Port(self.STUB)
            self.assertIn("not allowed", p.take("```rust\nunsafe fn G() { " + bad + " }\n```", ["G"]), bad)
            self.assertEqual(p.bodies, {})

    def test_edits_of_a_long_function(self):
        p = r.Port(self.STUB)
        p.take("```rust\nunsafe fn G() {\n    one();\n    two();\n    one();\n}\n```", ["G"])
        self.assertEqual(p.edit("<<<<<<< OLD\n two();\n one();\n=======\n    three();\n>>>>>>> NEW", "G"), "")
        self.assertEqual(p.bodies["G"], "    one();\n    three();")
        self.assertIn("exactly once", p.edit("<<<<<<< OLD\nfour();\n=======\n>>>>>>> NEW", "G"))

    def test_a_long_function_is_cut_between_cases(self):
        c = "int F(int a)\n{\n    int b = 0;\n    switch (a)\n    {\n" + "".join(f"    case {i}:\n        if (b)\n        {{\n            b = '}}';\n            break;\n        }}\n        b = {i};\n        break;\n" for i in range(40)) + "    }\n    return b;\n}"
        parts = r.pieces(c, 1000)
        self.assertEqual("\n".join(parts), c)
        self.assertGreater(len(parts), 4)
        self.assertTrue(all(len(x) <= 1000 for x in parts))
        self.assertTrue(all(x.lstrip().startswith("case") for x in parts[1:-1]))


    def test_a_long_loop_is_cut_inside(self):
        c = "void F(void)\n{\n    for (;;)\n    {\n" + "".join(f"        int t{i}[] = {{\n            1,\n            2 }};\n        if (a)\n            b({i});\n        else\n            c(\n                {i});\n        do\n        {{\n            d();\n        }}\n        while (e);\n" for i in range(30)) + "    }\n}"
        parts = r.pieces(c, 900)
        self.assertEqual("\n".join(parts), c)
        self.assertGreater(len(parts), 4)
        self.assertLessEqual(max(map(len, parts)), 900)
        for x in parts[1:]:
            self.assertRegex(x.lstrip(), r"^(int t\d+|if|do\b|\})")


class Ask(unittest.TestCase):
    def ask(self, args, reply):
        sent = []

        def api(path, payload=None, **k):
            if payload is None:
                return {"data": [{"id": "M", "status": {"value": "loaded", "args": args}}]}
            sent.append(dict(payload))
            if isinstance(reply, Exception):
                raise reply
            return reply
        with mock.patch.object(r.translate, "_api", api), mock.patch.object(r.translate, "_refuse_if_busy"), mock.patch.object(r.time, "sleep"):
            return r.ask_local("M", "?", 500, 0.3), sent

    def test_a_model_that_thinks_gets_room_for_it(self):
        reply = {"choices": [{"message": {"content": "fn"}, "finish_reason": "stop"}]}
        got, sent = self.ask(["x", "--reasoning-budget", "4096", "--reasoning-effort", "high"], reply)
        self.assertEqual((got, sent[0]["max_tokens"], sent[0]["reasoning_effort"]), (("fn", False), 4696, "medium"))
        got, sent = self.ask(["x", "--reasoning-budget", "4096", "--reasoning", "off"], reply)
        self.assertEqual(sent[0]["max_tokens"], 500)
        self.assertNotIn("reasoning_effort", sent[0])

    def test_a_refusal_is_reported_at_once_and_a_crash_is_tried_again(self):
        import io
        from urllib.error import HTTPError
        no = lambda code, text: HTTPError("u", code, "x", {}, io.BytesIO(text.encode()))
        with self.assertRaisesRegex(r.Stop, "settings.*Unexpected reasoning effort"):
            self.ask([], no(500, "Jinja Exception: Unexpected reasoning effort high"))
        with self.assertRaisesRegex(r.Stop, "again and again"):
            self.ask([], no(503, "loading"))


class Reboot(unittest.TestCase):
    def test_the_startup_entry_only_starts_the_same_run(self):
        with tempfile.TemporaryDirectory() as t, mock.patch.dict(os.environ, {"APPDATA": t}):
            (Path(t) / "Microsoft/Windows/Start Menu/Programs/Startup").mkdir(parents=True)
            file = r._after_reboot(Path(t) / "My Game/cards", ["x", "C:/My Game/port", "--after-reboot"])
            text = file.read_text("utf-8")
            self.assertEqual(file.name, "rom2rust My-Game.cmd")
            self.assertIn(f'rom2rust.py" run "{Path(t) / "My Game/cards"}" "C:/My Game/port" --after-reboot', text)
            self.assertTrue((s.BASE / "rom2rust.py").is_file())


@mock.patch.object(r.Card, "draft", lambda self, say: False)
class Runner(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        cls.addClassCleanup(cls.t.cleanup)
        cls.first = Path(cls.t.name).resolve() / "first"
        (cls.first / "orig/src").mkdir(parents=True)
        (cls.first / "orig/src/rom.c").write_text(C, "utf-8")
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(cls.first / "toy")], check=True, capture_output=True)
        s.split(cls.first / "orig", cls.first / "cards")

    def project(self, name):
        root = self.first.parent / name
        shutil.copytree(self.first, root)
        cards = json.loads((root / "cards/.rom2rust/cards.json").read_text("utf-8"))
        cards["root"] = str(root / "orig")
        (root / "cards/.rom2rust/cards.json").write_text(json.dumps(cards), "utf-8")
        history.enable(root)
        return root

    def run_it(self, root, ask, *more):
        r.run([str(root / "cards"), str(root / "toy"), "--models", "Quick,Slow", *more], ask)
        return s._load(root / "cards")[1].get("src-rom-c-001", {}), (root / "cards/.rom2rust/run.log").read_text("utf-8")

    def test_it_repairs_and_finishes(self):
        root, asked = self.project("repair"), []

        def ask(model, prompt, limit, heat):
            asked.append(prompt)
            if len(asked) == 1:  # one that does not compile, one that is wrong
                return answer(prompt, RIGHT | {"Low": "{ nothing(a) }", "Plus": "{ a.wrapping_sub(*gOn.get()) }"}), False
            return answer(prompt, RIGHT), False
        status, log = self.run_it(root, ask)
        self.assertEqual(status["state"], "done", log)
        self.assertEqual(len(asked), 3, log)  # Twice only calls Plus: it is left alone until Plus is right, because it compiles
        self.assertTrue(any("does not compile" in x and "cannot find function" in x for x in asked[1:]))
        self.assertTrue(any("differs from the original" in x for x in asked[1:]))
        self.assertIn("Done: src-rom-c-001", history.show(root))
        rules = json.loads((root / "opencode.json").read_text("utf-8"))["permissions"]
        self.assertIn({"action": "edit", "resource": "orig/*", "effect": "deny"}, rules)
        self.assertIn({"action": "edit", "resource": "toy/tests/original_*", "effect": "deny"}, rules)

    def test_slips_that_c_allows_are_put_right_without_the_model(self):
        root, asked = self.project("slips"), []

        def ask(model, prompt, limit, heat):
            asked.append(prompt)
            return answer(prompt, RIGHT | {"Plus": "{\n    let é = a;\n    if gOn.get().is_null() as i32 { return true; }\n    é.wrapping_add(*gOn.get())\n}",
                                   "Twice": "{\n    a = a.wrapping_add(0);\n    let n = Plus(a);\n    n = n.wrapping_mul(2);\n    n\n}", "Low": "{\n    struct P { x: i32 }\n    let v = P { x: 5 };\n    let p = &raw const v;\n    let x: i32 = a;\n    if p.x != 5 { return 0; }\n    let l = [1u8, 2];\n    if l[x & 1] as i32 << 1 < 2 { return 0; }\n    if x as i32 < 0 { return 0; }\n    x >> 3\n}"}), False
        status, log = self.run_it(root, ask)
        self.assertEqual(status["state"], "done", log)
        self.assertEqual(len(asked), 1, log)

    def test_the_start_of_a_list_is_its_first_item(self):
        def say(code, text, at, label, message="mismatched types"):
            a = raw.index(at)
            return {"code": {"code": code}, "message": message, "children": [], "spans": [{"is_primary": True, "file_name": "src/x.rs", "expansion": None, "byte_start": a, "byte_end": a + len(at), "label": label}]}
        raw = b"Go(gMen.get().add(3)); Say(gName.get()); Old(gText.get().as_mut_ptr()); No(gMen.get().add(1)); Odd(p.add(1));"
        slips = [say("E0308", raw, b"gMen.get().add(3)", "expected `*mut Man`, found `*mut [Man; 16]`"),
                 say("E0308", raw, b"gName.get()", "expected `*const u8`, found `*mut [u8; 8]`"),
                 say("E0658", raw, b"as_mut_ptr", None, "use of unstable library feature `array_ptr_get`"),
                 say("E0308", raw, b"gMen.get().add(1)", "expected `*mut Dog`, found `*mut [Man; 16]`"),
                 say("E0308", raw, b"p.add(1)", "expected `*mut Man`, found `*mut [Man; 16]`")]
        new = raw
        for a, b, text in sorted(r._mend(slips, raw, "x.rs"), reverse=True):
            new = new[:a] + text + new[b:]
        self.assertEqual(new, b"Go(gMen.get().cast::<Man>().add(3)); Say(gName.get().cast::<u8>()); Old((*gText.get()).as_mut_ptr()); No(gMen.get().add(1)); Odd(p.add(1));")

    def test_one_group_and_one_model(self):
        root = self.project("group")
        with self.assertRaisesRegex(ValueError, "No group Nowhere. The groups are"):
            self.run_it(root, None, "--group", "Nowhere")
        data = s._load(root / "cards")[0]
        self.assertIsNone(s.pick(data, {}, "Nowhere"))
        name = s._area(data["cards"][0])
        self.assertEqual(s.pick(data, {}, name.upper())["id"], "src-rom-c-001")
        wrong = lambda m, p, l, h: (answer(p, RIGHT | {"Low": "{ 7 }"}), False)
        status, log = self.run_it(root, wrong, "--models", "Quick", "--group", name)
        self.assertEqual(status["reason"], r.WAITING, log)
        self.assertIn("0 done, 1 set aside", log)
        status, log = self.run_it(root, lambda m, p, l, h: (answer(p, RIGHT), False), "--group", name)
        self.assertEqual(status["state"], "done", log)

    def test_old_test_programs_are_cleared_and_made_again(self):
        root, said = self.project("space"), []
        old = root / "toy/target/debug/old-program.exe"
        old.parent.mkdir(parents=True, exist_ok=True)
        (root / "toy/target/CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n", "utf-8")
        old.write_bytes(b"x" * 1000)
        r._guard(root / "cards", root / "toy", said.append)
        self.assertTrue(old.is_file())
        with mock.patch.object(r, "BUILT", 500):
            r._guard(root / "cards", root / "toy", said.append)
        self.assertFalse(old.exists(), said)
        self.assertIn("Cleared", said[0])
        self.assertTrue((root / "toy/src/lib.rs").is_file())

    def test_the_second_model_gets_what_the_first_cannot_do(self):
        root, models = self.project("second"), []

        def ask(model, prompt, limit, heat):
            models.append(model)
            return answer(prompt, RIGHT if model == "Slow" else RIGHT | {"Low": "{ 7 }"}), False
        status, log = self.run_it(root, ask)
        self.assertEqual(status["state"], "done", log)
        self.assertEqual((models.count("Quick"), models.count("Slow")), (r.TRIES[0], 1), log)

    def test_a_card_nobody_can_do_is_set_aside_and_kept(self):
        root = self.project("never")
        status, log = self.run_it(root, lambda m, p, l, h: (answer(p, RIGHT | {"Low": "{ 7 }"}), False))
        self.assertEqual(status["state"], "blocked", log)
        self.assertFalse((root / "toy/src/port_src_rom_c_001.rs").exists())
        kept = json.loads((root / "cards/.rom2rust/run/src-rom-c-001.json").read_text("utf-8"))
        self.assertIn("wrapping_add", kept["bodies"]["Plus"])
        self.assertIn("0 done, 1 set aside", log)
        # When the questions tell more than they did then, the card gets another turn, and keeps what was right.
        file, asked = root / "cards/.rom2rust/status.json", []
        old = json.loads(file.read_text("utf-8"))
        self.assertIsNone(s.pick(*s._load(root / "cards")))
        old["src-rom-c-001"]["ask"] -= 1
        file.write_text(json.dumps(old), "utf-8")
        run = root / "cards/.rom2rust/run/src-rom-c-001.json"
        run.write_text(json.dumps(kept | {"ask": kept["ask"] - 1}), "utf-8")
        status, log = self.run_it(root, lambda m, p, l, h: (asked.append(p), (answer(p, RIGHT), False))[1])
        self.assertEqual(status["state"], "done", log)
        self.assertNotIn("Translate Plus", "".join(asked))

    def test_it_goes_on_after_a_stop_and_puts_the_source_back(self):
        root, n = self.project("stop"), []

        def first(model, prompt, limit, heat):
            n.append(1)
            if len(n) == 2:
                raise KeyboardInterrupt
            return answer(prompt, RIGHT | {"Low": "{ 7 }"}), False
        status, log = self.run_it(root, first)
        self.assertEqual(status, {}, log)
        (root / "orig/src/rom.c").write_text("int gOn;", "utf-8")
        asked = []

        def second(model, prompt, limit, heat):
            asked.append(prompt)
            return answer(prompt, RIGHT), False
        status, log = self.run_it(root, second)
        self.assertEqual(status["state"], "done", log)
        self.assertEqual(len(asked), 1)
        self.assertNotIn("The C of Plus", asked[0])
        self.assertEqual((root / "orig/src/rom.c").read_text("utf-8"), C)
        self.assertIn("changed the original source", log)


if __name__ == "__main__":
    unittest.main()
