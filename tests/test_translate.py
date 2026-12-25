"""rom2rust translate, with a scripted stand-in for the model. Uses the real compilers. Run one class: python tests/test_translate.py Whole"""
import contextlib
import io
import json
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import translate as t

DOUBLE_PY = "import sys\nn = int(sys.argv[1]) if len(sys.argv) > 1 else 4\nprint(n * 2)\n"
RUST = "use std::env;\nfn main() {{\n    let n: i64 = env::args().nth(1).map(|x| x.parse().unwrap_or_else(|_| std::process::exit(1))).unwrap_or(4);\n    println!(\"{{}}\", n {});\n}}\n"
RIGHT, WRONG = RUST.format("* 2"), RUST.format("+ 4")
CASES = '```json\n[{"args":["7"]},{"args":["-3"]},{"args":["x"]}]\n```'
block = lambda code: f"```rust\n{code}```"


class Model:
    """Gives scripted answers to translation requests, and fixed ones to the other questions."""
    def __init__(self, *answers, cases=CASES, caller="", language="Python"):
        self.answers, self.cases, self.caller, self.language, self.prompts = list(answers), cases, caller, language, []

    def __call__(self, model, prompt, limit=0):
        if "Suggest 12 test runs" in prompt:
            if isinstance(self.cases, Exception):
                raise self.cases
            return self.cases
        if "prints nothing when it is run" in prompt:
            return self.caller
        if "Which programming language" in prompt:
            return self.language
        self.prompts.append(prompt)
        return self.answers.pop(0) if self.answers else "no idea"


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.dir = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def go(self, name, text, model, *extra):
        (self.dir / name).write_text(text, "utf8")
        shown = io.StringIO()
        with contextlib.redirect_stdout(shown):
            code = t.translate([str(self.dir / name), *(extra or ["--yes"])], model)
        return code, shown.getvalue()


class Parts(Base):
    def test_answer_needs_a_whole_program(self):
        for bad in ("sorry", "```rust\nfn helper() {}\n```"):
            with self.assertRaises(ValueError):
                t.read_answer(bad)

    def test_unknown_crates_are_refused(self):
        with self.assertRaisesRegex(ValueError, "reqwset"):
            t.read_answer(block("// deps: regex, reqwset\nfn main() {}\n"))
        self.assertEqual(t.read_answer(block("// deps: regex, serde_json\nfn main() {}\n"))[1], ["regex", "serde_json"])

    def test_names(self):
        for stem, name in (("My App-2", "my_app_2_rs"), ("regex", "regex_rs"), ("2048", "program_rs"), ("9lives", "lives_rs"), ("日本", "program_rs")):
            self.assertEqual(t.crate_name(stem), name)

    def test_existing_folders_are_kept(self):
        (self.dir / "a_rs").mkdir()
        (self.dir / "a_rs2").mkdir()
        self.assertEqual(t.new_folder(self.dir / "a_rs").name, "a_rs3")

    def test_difference_names_the_first_wrong_line(self):
        case = {"args": ["1"], "stdin": "", "expected": {"stdout": "a\nb\nc\n", "exit": 0, "stderr": ""}}
        text = t.difference(case, {"stdout": "a\nX\nc\n", "exit": 1, "stderr": "boom"})
        for part in ("output line 2", '"b"', '"X"', "original 0, Rust 1", "boom"):
            self.assertIn(part, text)

    def test_different_mistakes_are_shown_together(self):
        case = lambda out: {"args": [], "stdin": "", "expected": {"stdout": out, "exit": 0, "stderr": ""}}
        got = lambda out: {"stdout": out, "exit": 0, "stderr": ""}
        wrong = [(case("a\nb"), got("x\nb")), (case("a\nc"), got("y\nc")), (case("a\nb"), got("a\nz"))]
        self.assertEqual(len(t.distinct(wrong)), 2)

    def test_unrepeatable_and_endless_runs_are_left_out(self):
        self.assertEqual(t.record(t.prepare_original("import time\nprint(time.time_ns())\n", "Python", self.dir / "o"), [{"args": [], "stdin": ""}], self.dir), [])
        self.assertIsNone(t.run_case([sys.executable, "-c", "while True: pass"], {}, self.dir, 1))

    def test_empty_or_failing_runs_prove_nothing(self):
        ran = lambda out, code: [{"expected": {"stdout": out, "exit": code}}]
        self.assertFalse(t.useful(ran("", 0)))
        self.assertFalse(t.useful(ran("half", 1)))
        self.assertTrue(t.useful(ran("ok", 0)))

    def test_secrets_are_not_passed_on(self):
        with unittest.mock.patch.dict("os.environ", {"MY_API_TOKEN": "x"}):
            self.assertNotIn("MY_API_TOKEN", t._environment())

    def test_model_choice(self):
        m = lambda i, s="unloaded": {"id": i, "status": {"value": s}}
        self.assertEqual(t.choose_models([m("Swift-Other", "loaded"), m(t.SECOND), m(t.FIRST)], None), [t.FIRST, t.SECOND])
        self.assertEqual(t.choose_models([m(t.SECOND)], None), [t.SECOND])
        with self.assertRaises(t.Stop):
            t.choose_models([m(t.FIRST)], "nope")

    def test_a_rambling_list_of_inputs_is_still_used(self):
        cut = t.CutOff('```json\n[{"args":["7"],"stdin":"{"},{"args":["8"]},{"args":["9"]},{"args":["' + "a" * 9000)
        def ask(prompt):
            raise cut
        self.assertEqual([c["args"] for c in t.suggest_cases(ask, "x", "C")], [[], ["7"], ["8"], ["9"]])

    def test_nonsense_instead_of_inputs(self):
        self.assertEqual(t.suggest_cases(lambda prompt: "no { idea [", "x", "C"), [{"args": [], "stdin": ""}])

    def test_bad_input_is_explained(self):
        model = Model()
        (self.dir / "bin.py").write_bytes(b"\xff\xfe\x00\x01")
        for args, words in (([str(self.dir)], "rom2rust split"), ([str(self.dir / "none.py")], "No such file"), ([str(self.dir / "bin.py")], "rom2rust intake"), ([], "Use: rom2rust")):
            shown = io.StringIO()
            with contextlib.redirect_stdout(shown):
                self.assertEqual(t.translate(args, model), 1)
            self.assertIn(words, shown.getvalue())
        self.assertIn("rom2rust split", self.go("big.py", "x = 1\n" * 20000, model)[1])


class Whole(Base):
    def test_repairs_until_it_matches(self):
        model = Model(block(RIGHT.replace("i64", "i65")), block(WRONG), block(RIGHT))
        code, shown = self.go("double.py", DOUBLE_PY, model)
        self.assertEqual(code, 0, shown)
        self.assertIn("MATCHES", shown)
        self.assertIn("does not compile", model.prompts[1])
        self.assertIn("test runs differ", model.prompts[2])
        self.assertIn("Python compared with Rust", model.prompts[0])
        out = self.dir / "double_rs"
        self.assertEqual((self.dir / "double.py").read_text("utf8"), DOUBLE_PY)
        self.assertIn("4 of 4", (out / "REPORT.md").read_text("utf8"))
        self.assertEqual(len((out / "cases.jsonl").read_text("utf8").splitlines()), 4)

    def test_best_wrong_attempt_is_called_different(self):
        code, shown = self.go("double.py", DOUBLE_PY, Model(block(WRONG)))
        self.assertEqual(code, 3, shown)
        self.assertIn("DIFFERENT", shown)
        self.assertIn("What is still wrong", (self.dir / "double_rs/REPORT.md").read_text("utf8"))

    def test_without_running_it_only_claims_to_compile(self):
        for extra in (["--no-run"], ["--lang", "Python"]):  # the second: nobody there to agree
            code, shown = self.go("double.py", DOUBLE_PY, Model(block(RIGHT)), *extra)
            self.assertEqual(code, 2, shown)
            self.assertIn("COMPILES ONLY", shown)
            self.assertNotIn("Running the original", shown)

    def test_nothing_is_saved_when_nothing_compiles(self):
        code, shown = self.go("double.py", DOUBLE_PY, Model(block("fn main() { nope }\n")))
        self.assertEqual(code, 1)
        self.assertFalse((self.dir / "double_rs").exists())

    def test_a_cut_off_answer_costs_one_attempt(self):
        model = Model(block(RIGHT), cases=t.CutOff('[{"args":["5"]},'))
        code, shown = self.go("double.py", DOUBLE_PY, model)
        self.assertEqual(code, 0, shown)

    def test_starting_other_programs_is_refused(self):
        cheat = 'use std::process::Command;\nfn main() { Command::new("python").status().unwrap(); }\n'
        code, shown = self.go("double.py", DOUBLE_PY, Model(block(cheat), block(RIGHT)))
        self.assertEqual(code, 0, shown)
        self.assertIn("starts other programs", shown)


class Languages(Base):
    def test_a_lone_function_gets_a_caller(self):
        model = Model(block('fn add(a: i64, b: i64) -> i64 { a + b }\nfn main() { println!("{}", add(2, 3)); }\n'), caller="```python\nprint(add(2, 3))\n```")
        code, shown = self.go("lib.py", "def add(a, b):\n    return a + b\n", model)
        self.assertEqual(code, 0, shown)
        self.assertIn("small caller", (self.dir / "lib_rs/REPORT.md").read_text("utf8"))
        self.assertEqual((self.dir / "lib.py").read_text("utf8"), "def add(a, b):\n    return a + b\n")

    def test_originals_run(self):
        samples = {
            "JavaScript": "console.log('hi é ' + process.argv[2])", "TypeScript": "const a: string = process.argv[2];\nconsole.log('hi é ' + a)",
            "Java": 'public class Main { public static void main(String[] a) { System.out.println("hi é " + a[0]); } }',
            "C": '#include <stdio.h>\nint main(int c, char **v) { printf("hi \\xc3\\xa9 %s\\n", v[1]); return 0; }',
            "C++": '#include <iostream>\n#include <string>\n#include <vector>\nint main(int c, char **v) { std::vector<std::string> x{v[1]}; std::cout << "hi \\xc3\\xa9 " << x[0] << std::endl; }',
            "C#": 'Console.OutputEncoding = System.Text.Encoding.UTF8;\nConsole.WriteLine("hi é " + args[0]);',
            "PowerShell": 'param($a)\n[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\nWrite-Output "hi é $a"',
        }
        for language, code in samples.items():
            with self.subTest(language):
                folder = self.dir / language.replace("#", "s").replace("+", "p")
                got = t.run_case(t.prepare_original(code, language, folder), {"args": ["you"]}, folder, 60)
                self.assertEqual(got and (got["stdout"].lstrip("\ufeff"), got["exit"]), ("hi é you\n", 0), got)


if __name__ == "__main__":
    unittest.main()
