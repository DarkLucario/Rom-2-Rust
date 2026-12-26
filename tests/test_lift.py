"""The writer that turns machine instructions into Rust without a model."""
import json
import random
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))
from pipeline import cards, lift
from test_roms import CRT, link

HEAD = ["E\tlittle\tARM:LE:32:v4t"] + [f"R\t{0x20 + 4 * i:x}\t4\t{n}" for i, n in enumerate([*(f"r{i}" for i in range(13)), "sp", "lr", "pc"])] + [f"R\t{0x60 + i:x}\t1\t{n}" for i, n in enumerate(("NG", "ZR", "CY", "OV"))]
R0, R1, R3, R6, LR, PC, CY = "r:20:4", "r:24:4", "r:2c:4", "r:38:4", "r:58:4", "r:5c:4", "r:62:1"
BACK = [f"P\tINT_AND\t{PC}\t{LR}\tc:fffffffe:4", f"P\tRETURN\t-\t{PC}"]


def program(rows: list[str]) -> lift.Program:
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "pcode.tsv").write_text("\n".join(HEAD + rows) + "\n", "utf-8")
        return lift.load(Path(tmp))


def functions(p: lift.Program, **more) -> dict:
    return {a: {"address": a, "name": f"FUN_{a:08x}", "arguments": [["r0:4"]], "result": 4} | more for a in p.functions}


class Writing(unittest.TestCase):
    def write(self, rows: list[str], at=0x08000100, tell=False) -> str:
        p = program(rows)
        known = functions(p)
        if tell:
            lift.answers(p, known)
        return lift.lift(p, known[at], known, lambda *_: None)

    def test_flags_that_nobody_reads_are_left_out(self):
        text = self.write(["F\t08000100\tf", "I\t08000100\t08000102\tadd r0,#1", f"P\tINT_CARRY\t{CY}\t{R0}\tc:1:4", f"P\tINT_ADD\t{R0}\t{R0}\tc:1:4", "I\t08000102\t-\tbx lr", *BACK])
        self.assertIn("r0.wrapping_add(1u32)", text)
        self.assertNotIn("cy", text)

    def test_a_jump_and_an_instruction_that_does_nothing(self):
        text = self.write(["F\t08000100\tf", "I\t08000100\t08000102\tbeq", f"P\tINT_EQUAL\tu:0:1\t{R0}\tc:0:4", "P\tCBRANCH\t-\tm:8000104:4\tu:0:1", "I\t08000102\t08000104\tmov r0,#7", f"P\tCOPY\t{R0}\tc:7:4",
                           "I\t08000104\t08000106\tnop", "I\t08000106\t-\tbx lr", *BACK])
        self.assertIn("if r0 == 0u32 { at = 2; continue; }", text)
        self.assertIn("r0 = 7u32;", text)

    def test_a_half_with_its_sign(self):
        text = self.write(["F\t08000100\tf", "I\t08000100\t08000102\tldrsh r0,[r0]", f"P\tLOAD\tu:0:2\tc:1a1:8\t{R0}", f"P\tINT_SEXT\t{R0}\tu:0:2", "I\t08000102\t-\tbx lr", *BACK])
        self.assertIn("m.load16s(r0)", text)

    def test_calls_go_through_bridges(self):
        text = self.write(["F\t08000100\tf", "I\t08000100\t08000104\tbl 0x08000200", f"P\tCOPY\t{LR}\tc:8000105:4", "P\tCALL\t-\tm:8000200:4", "I\t08000104\t-\tbx lr", *BACK, "T\t08000200\t08000300"])
        self.assertIn("m.reach(sp, 0x08000300,", text)

    def test_a_call_that_ghidra_takes_for_a_jump(self):
        text = self.write(["F\t08000100\tf", "I\t08000100\t-\tbl 0x08000200", "P\tBRANCH\t-\tm:8000200:4", "I\t08000104\t08000106\tmov r0,#7", f"P\tCOPY\t{R0}\tc:7:4", "I\t08000106\t-\tbx lr", *BACK])
        self.assertIn("m.gives(7u32", text)

    def test_start_up_code_says_where_the_next_function_returns_to(self):
        rows = ["F\t08000100\tf", "I\t08000100\t08000104\tldr lr,[0x8000200]", f"P\tLOAD\t{LR}\tc:1a1:8\tc:8000200:4", "I\t08000104\t-\tb 0x08000300", "P\tBRANCH\t-\tm:8000300:4", "F\t08000300\tg", "I\t08000300\t-\tbx lr", *BACK]
        text = self.write(rows)
        self.assertLess(text.index("m.reach(sp, 0x08000300,"), text.index("m.reach(sp, next,"))
        self.assertNotIn("next", self.write(rows, 0x08000300))

    def test_arguments_that_ghidra_overlooked(self):
        # g only hands r0 on, to a function of the console that takes it. f hands r1 on to g. `push {r3, lr}` is no argument.
        push = [f"P\tCOPY\tr:80:4\tr:54:4", "P\tINT_SUB\tr:80:4\tr:80:4\tc:4:4", "P\tSTORE\t-\tc:1a1:8\tr:80:4\t" + R3, "P\tCOPY\tr:54:4\tr:80:4"]
        p = program(["R\t80\t4\tmult_addr", "F\t08000100\tf", "I\t08000100\t08000102\tpush {r3,lr}", *push, "I\t08000102\t08000104\tmov r0,r1", f"P\tCOPY\t{R0}\t{R1}", "I\t08000104\t08000108\tbl 0x08000200",
                     "P\tCALL\t-\tm:8000200:4", "I\t08000108\t-\tbx lr", *BACK, "F\t08000200\tg", "I\t08000200\t08000202\tswi 0x8", "P\tCALLOTHER software_interrupt\t-\tc:1:4\tc:8:4", "I\t08000202\t-\tbx lr", *BACK])
        self.assertEqual(lift.overlooked(p, functions(p, arguments=[], result=0)), {0x08000100: 2, 0x08000200: 1})

    ANSWER = ["F\t08000100\tf", "I\t08000100\t08000104\tbl 0x08000200", "P\tCALL\t-\tm:8000200:4", "I\t08000104\t08000106\tadc", f"P\tINT_ZEXT\t{R0}\t{CY}", f"P\tINT_ADD\t{R0}\t{R0}\t{R3}", "I\t08000106\t-\tbx lr", *BACK,
              "F\t08000200\tg", "I\t08000200\t08000202\tcmp", f"P\tINT_LESSEQUAL\t{CY}\tc:5:4\t{R0}", f"P\tCOPY\t{R3}\t{R1}", "I\t08000202\t-\tbx lr", *BACK]

    def test_a_helper_that_answers_with_a_flag_and_a_free_register(self):
        caller, helper = self.write(self.ANSWER, tell=True), self.write(self.ANSWER, 0x08000200, tell=True)
        self.assertIn("m.flags >> 1 & 1", caller)
        self.assertIn("m.kept[3]", caller)
        self.assertRegex(helper, r"m\.flags = \(.*5u32 <= r0.*\) << 1;")
        self.assertIn("m.kept[3] = ", helper)

    def test_what_a_helper_never_changes_stays_with_the_caller(self):
        rows = [r for r in self.ANSWER if not r.startswith(f"P\tCOPY\t{R3}")]
        self.assertNotIn("m.kept[3]", self.write(rows, tell=True))

    def test_a_register_that_is_only_written_under_a_condition(self):
        # ldreq r6,[r1]; add r0,r6,#1: without the condition, r6 is still the caller's.
        rows = ["F\t08000100\tf", "I\t08000100\t08000104\tldreq r6,[r1]", "P\tCBRANCH\t-\tm:8000104:4\tr:61:1", f"P\tLOAD\t{R6}\tc:1a1:8\t{R1}", "I\t08000104\t08000108\tadd r0,r6,#1", f"P\tINT_ADD\t{R0}\t{R6}\tc:1:4", "I\t08000108\t-\tbx lr", *BACK]
        self.assertIn("r6", program(rows).wants.get(0x08000100, ()))

    def test_the_mode_of_the_processor(self):
        self.assertIn("0x1fu32", self.write(["F\t08000100\tf", "I\t08000100\t08000104\tmrs r0,cpsr", f"P\tINT_LEFT\t{R0}\t{R1}\tc:1b:4", "I\t08000104\t-\tbx lr", *BACK]))

    def test_a_helper_with_its_own_rules(self):
        rows = ["F\t08000100\tf", "I\t08000100\t08000104\tbl 0x08000200", "P\tCALL\t-\tm:8000200:4", "I\t08000104\t08000106\tmov r0,r6", f"P\tCOPY\t{R0}\t{R6}", "I\t08000106\t-\tbx lr", *BACK,
                "F\t08000200\tg", "I\t08000200\t08000202\tmov r6,#9", f"P\tCOPY\t{R6}\tc:9:4", "I\t08000202\t-\tbx lr", *BACK]
        self.assertIn("m.kept[6]", self.write(rows))
        self.assertIn("m.kept[6] = 9u32;", self.write(rows, 0x08000200))

    def test_what_it_does_not_know_is_said(self):
        with self.assertRaisesRegex(lift.Unsupported, "coprocessor"):
            self.write(["F\t08000100\tf", "I\t08000100\t08000104\tmcr", "P\tCALLOTHER coprocessor\t-\tc:1:4", "I\t08000104\t-\tbx lr", *BACK])

    def test_another_processor_is_said(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaisesRegex(lift.Unsupported, "Z80"):
            Path(tmp, "pcode.tsv").write_text("E\tlittle\tZ80:LE:16:default\n", "utf-8")
            lift.load(Path(tmp))


@unittest.skipUnless(shutil.which("rustc"), "needs rustc")
class Numbers(unittest.TestCase):
    def test_every_operation_calculates_what_the_processor_does(self):
        """The Rust of each operation, with variables, against the same calculation in Python."""
        two = ["INT_ADD", "INT_SUB", "INT_MULT", "INT_AND", "INT_OR", "INT_XOR", "INT_LEFT", "INT_RIGHT", "INT_SRIGHT", "INT_EQUAL", "INT_NOTEQUAL", "INT_LESS", "INT_LESSEQUAL", "INT_SLESS", "INT_SLESSEQUAL"]
        r, rows, want, limit = random.Random(1), [], [], {n: (1 << 8 * n) - 1 for n in (1, 2, 4, 8)}
        def number(n):
            return r.choice([0, 1, limit[n], limit[n] >> 1, (limit[n] >> 1) + 1, r.randint(0, limit[n])])
        def add(name, out, a):
            rows.append("{ " + " ".join(f"let {'ab'[i]}: {'u64' if n == 8 else 'u32'} = std::hint::black_box({v});" for i, (v, n) in enumerate(a))
                        + f" println!(\"{{}}\", ({lift.calculate(name, out, [lift.E('ab'[i], n) for i, (_, n) in enumerate(a)]).number()}) as u64); }}")
            want.append(lift._fold(name, out, [lift.constant(v, n) for v, n in a]) & limit[out])
        for n in (1, 2, 4, 8):
            for _ in range(25):
                for name in two:
                    shift = name in ("INT_LEFT", "INT_RIGHT", "INT_SRIGHT")
                    add(name, n if two.index(name) < 9 else 1, [(number(n), n), (r.choice([0, 1, 8 * n - 1, 8 * n, 40, 255]) if shift else number(n), n)])
                for name in ("INT_NEGATE", "INT_2COMP"):
                    add(name, n, [(number(n), n)])
                for wide in (x for x in (2, 4, 8) if x > n):
                    add("INT_ZEXT", wide, [(number(n), n)])
                    add("INT_SEXT", wide, [(number(n), n)])
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "a.rs").write_text("#![allow(warnings)]\n#![allow(arithmetic_overflow)]\nfn main() {\n" + "\n".join(rows) + "\n}\n", "utf-8")
            done = subprocess.run(["rustc", "--edition=2021", "a.rs"], cwd=tmp, capture_output=True, text=True, encoding="utf8")
            self.assertFalse(done.returncode, done.stderr[:3000])
            got = [int(x) for x in subprocess.run([str(next(p for p in Path(tmp).iterdir() if p.suffix == ".exe" or p.name == "a"))], capture_output=True, text=True).stdout.split()]
        wrong = [(row, g, w) for row, g, w in zip(rows, got, want) if g != w]
        self.assertEqual((len(got), wrong[:5]), (len(want), []))


GAME = """typedef unsigned u; typedef unsigned short u16;
#define N __attribute__((noinline))
#define KEPT (*(volatile u *)0x03000010)
N u mixed(u a, u n) { return a << (n & 63) ^ (u) ((int) a >> 3); }
N int pick(u n, int a) { switch (n) { case 0: KEPT = 4; return a + 1; case 1: return a * 3; case 2: KEPT = a; return a ^ 77; case 3: return -a; case 4: KEPT += 9; return a << 4; case 5: return KEPT; case 6: return a / 2; } return 9; }
N u many(u a, u b, u c, u d, u e, u f) { KEPT += e; return a + b * c - d + (e ^ f); }
__attribute__((noinline, target("arm"))) unsigned long long wide(u a, u b) { return (unsigned long long) a * b + KEPT; }
N void fill(u16 *to, u n) { for (u i = 0; i < (n & 31); ++i) to[i] = i * KEPT; }
N int through(int (*f)(int, int), int a) { return f(a, 3) + 1; }
N u deep(u a) { volatile u list[700]; for (int i = 0; i < 700; ++i) list[i] = a * i; return list[a & 511] + list[699]; }
N void blocks(u *to, const u *from, int bytes) { do { to[0] = from[0]; to[1] = from[1]; to += 2; from += 2; bytes -= 8; } while (bytes != 0); }
N void forever(u16 *p, u n) { fill(p, n); KEPT = n; fill(p + 1, n); for (;;) __asm__ volatile(""); }
N int text(const char *s) { int n = 0; while (*s) n = n * 31 + *s++; return n; }
int game_main(u a, u16 *p) { fill(p, a); blocks((u *) p, (u *) p + 64, (a & 7) * 8 + 8); if (a == 77) forever(p, a); return deep(a) + mixed(a, a) + pick(a, 3) + many(a, 1, 2, 3, 4, 5) + (u) wide(a, a) + through((void *) pick, a) + text("lift"); }
"""


class WholeRun(unittest.TestCase):
    """A small ROM from the file to finished cards. Needs Ghidra, the Android NDK, MSVC and cargo."""
    def test_a_rom_becomes_rust_without_a_model(self):
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tmp:
            t = Path(tmp)
            rom, names = link(t / "gba", 0x08000000, {"crt.s": CRT, "game.c": GAME})
            (t / "cart.gba").write_bytes(rom)
            (t / "port/src").mkdir(parents=True)
            (t / "port/src/lib.rs").touch()
            (t / "port/Cargo.toml").write_text('[package]\nname = "port"\nversion = "0.1.0"\nedition = "2021"\n[profile.test]\noverflow-checks = false\ndebug-assertions = false\n', "utf-8")
            def rom2rust(*a):
                done = subprocess.run([sys.executable, str(ROOT / "rom2rust.py"), *map(str, a)], capture_output=True, text=True, encoding="utf8", timeout=280)
                self.assertFalse(done.returncode, done.stdout[-2000:] + done.stderr[-2000:])
                return done.stdout
            rom2rust("split", t / "cart.gba", t / "work")
            said = rom2rust("run", t / "work", t / "port", "--models", "none")
            ports = "".join(f.read_text("utf-8") for f in (t / "port/src").glob("port_*.rs"))
            state = json.loads((t / "work/.rom2rust/status.json").read_text("utf-8"))
            data = json.loads((t / "work/.rom2rust/cards.json").read_text("utf-8"))
            done = {n for c in data["cards"] if state.get(c["id"], {}).get("state") == "done" for n in c["defines"]}
            for name in ("mixed", "pick", "many", "wide", "fill", "through", "text", "deep", "blocks", "forever"):
                self.assertIn(f"FUN_{names[name]:08x}", done, said[-3000:])
                self.assertIn(f"pub fn FUN_{names[name]:08x}", ports)
            self.assertNotIn("todo!", ports)
            # A card that an older recorder could not run gets another turn. One that this recorder could not run does not.
            card = next(c["id"] for c in data["cards"] if c["kind"] == "logic")
            cards._blocked(state, card, cards.BETTER + ": no input was found")
            self.assertIsNone(cards.pick(data | {"cards": [c for c in data["cards"] if c["kind"] == "logic"]}, state))
            state[card]["recorder"] -= 1
            self.assertEqual(cards.pick(data, state)["id"], card)


if __name__ == "__main__":
    unittest.main()
