"""The comparison with the original C: a right port passes, and every wrong one is caught with a useful message."""
import re, shutil, subprocess, sys, tempfile, time, unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from pipeline import common, cards as s, compare, leash

CARD = "src-game-c-001"
WRONG = {  # name: (right text, wrong text, what the message must say)
    "struct field through a global": ("- by, 0, 200", "- by, 0, 201", "Global gActors"),
    "bit field": ("flags() & 1", "flags() & 2", "Hurt differs"),
    "enum value": ("mood = WILD", "mood = ANGRY", "Global gActors"),
    "argument of a call": ("Play(12, a)", "Play(13, a)", "original Play(0xc"),
    "missing call": ("Play(12, a);", "", "port no more calls"),
    "table from another file": ("offset(item as isize) as u32", "offset(item as isize + 1) as u32", "Buy differs"),
    "state kept in a static": ("24691", "24692", "Global sSeed"),
    "struct returned by value": ("a.y.wrapping_add(b.y) / 2", "a.y.wrapping_add(b.y) >> 1", "Return value"),
    "union bytes": ("p.add(3)", "p.add(2)", "Return value"),
    "float rounding": ("a + (b - a) * t", "a * (1.0 - t) + b * t", "Return value"),
    "private variable of a function": ("let n = Counter__n.get(); *n = (*n).wrapping_add(1)", "let n = Counter__n.get(); *n = (*n).wrapping_add(2)", "Counter__n"),
    "stored function": ("think = Next as", "think = Counter as", "Hook differs"),
    "call through a pointer": ("hp > 9", "hp > 8", "Think differs"),
    "local struct handed on": ("Pos { x: n, y: 3 }", "Pos { x: n, y: 4 }", "Send"),
    "text of a message": ("hp %d of %s", "hp %d of %S", "Print"),
    "text beside a table": ('c"toll"', 'c"tolL"', "Toll"),
    "text in a message": ('c"Boss"', 'c"boss"', "Print"),
    "number in a message": ("as _, n, c", "as _, n + 1, c", "Print"),
    "bit field across bytes": ("m.wide() + 3", "m.wide() + 2", "Pack differs"),
    "signed bit field": ("m.sign() - 1", "m.sign() + 1", "Pack differs"),
    "function that does nothing": ("fn Idle() {}", "fn Idle() { *gMoney.get() = 0; }", "The original never touches it"),
    "panic": ("while n != 1 {", "while n != 1 { if n == 2 { panic!(\"two\") }", "The port panicked"),
    "endless loop": ("while n != 1 {", "while n != 0 {", "The port never finishes"),
    "stray pointer": ("*p.add(3)\n", "{ *(8 as *mut u8) = 1; *p.add(3) }\n", "The port writes to memory it must not, at address 0x8: a null pointer plus the position of a field or item.\nIt happens at src/port_src_game_c_001.rs:"),
}


class Compare(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        root = Path(cls.t.name)
        cls.cards, cls.crate = root / "cards", root / "toy"
        shutil.copytree(HERE / "compare_sample", root / "orig", ignore=shutil.ignore_patterns("port.rs"))
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(cls.crate), "--name", "toy-game"], check=True, capture_output=True)
        s.split(root / "orig", cls.cards)
        (cls.crate / "original").mkdir()
        (cls.crate / "original/src_game_c.lib").write_bytes(b"old")  # left over from a try that ended with a test by hand
        (cls.crate / "build.rs").write_text('fn main() {\n    println!("cargo:rustc-link-arg-tests={}/original/{}", env!("CARGO_MANIFEST_DIR"), "src_game_c.lib");\n}\n', "utf-8")
        cls.said = s.original(cls.cards, CARD, cls.crate, [])
        cls.port = cls.crate / "src/port_src_game_c_001.rs"
        cls.stub = cls.port.read_text("utf-8")
        cls.right = (HERE / "compare_sample/port.rs").read_text("utf-8")

    @classmethod
    def tearDownClass(cls):
        cls.t.cleanup()

    def done(self, text):
        self.port.write_text(text, "utf-8")
        try:
            return s.work([str(self.cards), "done", CARD])
        except (RuntimeError, ValueError) as e:
            return str(e)

    def test_bit_fields_are_signed_ints_like_in_c(self):
        self.assertIn("pub fn flags(&self) -> i32", (self.crate / "src/c_types.rs").read_text("utf-8"))

    def test_what_is_and_is_not_compared(self):
        self.assertIn("27 function(s)", self.said)
        self.assertNotIn("cannot compare", self.said)
        self.assertIn("The static variable n inside Counter is Counter__n", self.stub)
        for name in ("Counter", "Hook", "Idle", "Hurt", "Buy", "Mid", "Next", "Top", "Mix", "Forever"):
            self.assertIn(f'todo!("port {name}")', self.stub)

    def test_the_stub_gives_real_constants_and_tables(self):  # a model that has to guess them guesses wrong
        self.assertIn("const START_HP: i32 = 77;", self.stub)
        self.assertIn("const SONG_WIN: i32 = 9;", self.stub)
        self.assertIn("const TILE_BigRoom_Wall: i32 = 858;", self.stub)
        self.assertIn("never make your own copy: Whisper__sHush, sBoss, sFees, sWords", self.stub)

    def test_a_comment_is_not_a_port(self):
        real = "(*a).think = Next as usize;"
        self.assertIn(real, self.right)
        self.assertIn("Hook differs", self.done(self.right.replace(real, "/* " + real + " */")))
        self.assertIn("still to write: Hook", self.done(self.right.replace(real, real + " todo!()")))

    def test_pointers_kept_in_32_bits_are_pointed_out(self):
        self.assertRegex(self.stub, r"32-BIT POINTERS: line \d+ of")

    def test_right_port_passes_and_wrong_ones_do_not(self):
        got = self.done(self.right)
        self.assertIn("Done:", got)
        self.assertIn("1/2 done", got)
        names = list(WRONG)
        with ThreadPoolExecutor(6) as pool:
            results = list(pool.map(self.wrong, range(6), [names[i::6] for i in range(6)]))
        for name, got in [x for r in results for x in r]:
            with self.subTest(name):
                self.assertIn("test failed", got)
                self.assertIn(WRONG[name][2], got)

    def wrong(self, i, names):
        """Each worker has its own copy of the Rust project."""
        crate, out = self.crate.with_name(f"toy{i}"), []
        shutil.copytree(self.crate, crate)
        for name in names:
            right, bad, _ = WRONG[name]
            self.assertEqual(self.right.count(right), 1)
            (crate / "src/port_src_game_c_001.rs").write_text(self.right.replace(right, bad), "utf-8")
            p = leash.run(["cargo", "test", "--offline", "--test", "original_src_game_c_001"], cwd=crate, capture_output=True, encoding="utf8", errors="replace")
            out.append((name, p.stdout + p.stderr))
        return out

    def test_editing_the_test_does_not_help(self):
        (self.crate / "tests/original_src_game_c_001.rs").write_text("#[test] fn fine() {}")
        self.assertIn("Not done", self.done(self.right.replace("24691", "1")))

    def test_the_file_that_knows_the_length_of_an_array_wins(self):
        unknown, known = ("/// C: struct Task%s\npub static gTasks: Global<[Task; %d]> = Global::new();" % x for x in (("[]", 256), ("[16]", 16)))
        for first, second in ((unknown, known), (known, unknown)):
            path = Path(tempfile.mkdtemp(dir=self.t.name)) / "c_globals.rs"
            for item in (first, second):
                compare.add_items(path, {"gTasks": item})
            self.assertEqual(path.read_text("utf-8").count("static gTasks"), 1)
            self.assertIn("Global<[Task; 16]>", path.read_text("utf-8"))

    def test_an_earlier_try_leaves_nothing_behind(self):
        self.assertEqual((self.crate / "build.rs").read_text("utf-8"), "fn main() {\n}\n")
        self.assertFalse((self.crate / "original/src_game_c.lib").exists())

    def test_the_stub_has_everything_that_is_needed(self):
        self.assertIn("// The original, line ", self.stub)
        self.assertIn("//   int Counter(void) { static int n; return ++n; }\npub unsafe extern", self.stub)
        self.assertRegex(self.stub, r"//   gMoney\.get\(\): \*mut \w+")
        self.assertRegex(self.stub, r"//   Roll\(\w+: \w+\) -> ")
        self.assertRegex(self.stub, r"//   #define SAME\(")
        self.assertIn("//   #ifdef FIXED   <- YES in this program", self.stub)

    def test_a_failed_check_shows_the_original_and_the_port(self):
        wrong = self.right.replace("- by, 0, 200", "- by, 0, 201").replace("hp > 9 ", "hp > 8 ") + "\nconst SONG_LOST: i32 = 12;\n"
        said = self.done(wrong)
        self.assertIn("25 of 27 functions match. These do not yet: Hurt, Think", said)
        self.assertIn("Take them out, do not guess: SONG_LOST.", said)
        self.assertIn("a->hp = clamp(a->hp - by, 0, 200);", said)
        self.assertIn("--- Think: the original C, line ", said)
        self.assertIn("--- Think: your port ---", said)

    def test_a_test_program_always_ends(self):
        """Random inputs can overwrite the C library's own lock. Its clean-up at the end then waited for ever, using a whole core, and Windows could not stop it."""
        dll = next((self.crate / "original").glob("*.dll"))
        spoil = """import ctypes,sys,struct
d=ctypes.CDLL(sys.argv[1]); at=d._handle; pe=at+ctypes.c_uint32.from_address(at+60).value
n,opt=ctypes.c_uint16.from_address(pe+6).value,ctypes.c_uint16.from_address(pe+20).value; k=0
for i in range(n):
    size,place,flags=struct.unpack("<8xII20xI",ctypes.string_at(pe+24+opt+40*i,40))
    if flags>>31: ctypes.memset(at+place,0x11,size); k+=1
print("spoiled",k,flush=True)"""
        p = leash.run([sys.executable, "-I", "-c", spoil, str(dll)], capture_output=True, encoding="utf8", timeout=10)
        self.assertRegex(p.stdout, "spoiled [1-9]")

    def test_a_card_that_could_never_be_done_is_set_aside(self):
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as t:
            root = Path(t)
            (root / "orig/src").mkdir(parents=True)
            (root / "orig/src/rom.c").write_text("int gOn;\nint Plus(int a) { return a + gOn; }\nvoid Halt(void) { __asm__(\"swi 2\"); }\n#define PAIR 2\nint Twice(int a) { return Plus(a) * PAIR; }\n#undef PAIR\n#define PAIR 3\n#undef PAIR\n", "utf-8")
            subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(root / "toy")], check=True, capture_output=True)
            s.split(root / "orig", root / "cards")
            said = s.original(root / "cards", "src-rom-c-001", root / "toy", [])
            self.assertIn("src-rom-c-001a, src-rom-c-001b, src-rom-c-001c", said)
            data, status = s._load(root / "cards")
            self.assertEqual([(c["id"], c["lines"]) for c in data["cards"]], [("src-rom-c-001a", [1, 2]), ("src-rom-c-001b", [3, 3]), ("src-rom-c-001c", [4, 8])])
            self.assertEqual({k: v["state"] for k, v in status.items()}, {"src-rom-c-001b": "blocked"})
            self.assertIn("Halt", status["src-rom-c-001b"]["reason"])
            self.assertEqual(list(data["generated"]), ["src-rom-c-001a"])  # the first part is ready to port
            self.assertEqual(sorted(x.name for x in (root / "toy").rglob("*rom_c_001*")), ["original_src_rom_c_001a.dll", "original_src_rom_c_001a.rs", "port_src_rom_c_001a.rs"])
            self.assertEqual(data["cards"][2]["needs"], ["src-rom-c-001a"])  # Twice calls Plus
            self.assertEqual(s.pick(data, status)["id"], "src-rom-c-001a")
            s.original(root / "cards", "src-rom-c-001c", root / "toy", [])
            self.assertIn("const PAIR: i32 = 2;", (root / "toy/src/port_src_rom_c_001c.rs").read_text("utf-8"))  # the file takes the name back later
            status["src-rom-c-001a"] = status["src-rom-c-001c"] = {"state": "done"}
            self.assertIsNone(s.pick(data, status))
            status["src-rom-c-001b"]["kit"] = 0  # set aside by an older pipeline: worth another try
            self.assertEqual(s.pick(data, status)["id"], "src-rom-c-001b")

    def test_names_that_the_file_takes_back_are_explained(self):
        with tempfile.TemporaryDirectory() as t:
            f = Path(t) / "a.c"
            f.write_text("#define tX data[0]\nvoid A(void) { tX = 1; }\n#undef tX\n#define  tX   data[7] // here\n#define tSet(a) \\\n    data[1] = a\nvoid B(void) { tX = 2; tSet(3); }\n#undef tX\n#undef tSet\n#define KEEP 1\n", "utf-8")
            self.assertEqual(compare._taken_back(f, [2, 2]), {"tX": "#define tX data[0]"})
            self.assertEqual(compare._taken_back(f, [7, 7]), {"tX": "#define tX data[7]", "tSet": "#define tSet(a) data[1] = a"})

    def test_macros_that_glue_names_are_written_out_by_the_compiler(self):
        clang = common.clang()
        with tempfile.TemporaryDirectory() as t:
            w = Path(t)
            (w / "constants_unit.h").write_text('#define SET_32BIT 0x4000000\n#define FILL(v, to, n, bit) do { _Static_assert(1, "no (way)"); FILL2(v, to, n, bit); } while (0)\n#define FILL2(v, to, n, bit) { vu##bit tmp = (v); Set(&tmp, to, SET_##bit##BIT | (n) / (bit / 8)); }\n#define Fill32(v, to, n) FILL(v, to, n, 32)\n#define ONE(x) (x + 1)\n#define Must(x, t) MUST2(x, t)\n#define MUST2(x, t) for (int go = !(x); go && (Say##_loud("%s: " t, __FILE__, __LINE__), 1); go = 0)\n', "utf-8")
            macros = [x.strip() for x in (w / "constants_unit.h").read_text("utf-8").split("\n") if x]
            got = compare._written_out([clang], w, w, w / "a.c", {"F": (30, "void F(void) {\n    Fill32(0, Go(a, b),\n        8); /* Fill32(1, 2, 3) */\n    ONE(2);\n    Must(a > 1, \"no\") {\n        return;\n    }\n}")}, macros)
            self.assertEqual(got, [("Fill32(0, Go(a, b), 8)", "{ vu32 tmp = (0); Set(&tmp, Go(a, b), 0x4000000 | (8) / (32 / 8)); }"),
                                   ('Must(a > 1, "no")', 'if (!(a > 1)) { Say_loud("%s: no", "a.c", 34); and then, also only in this case, the block that follows }')])

    def test_calls_in_a_macro_have_their_rust_name(self):
        kinds = {"Say": {"Say__ppi4": ([1, 2, 3], 0), "Say__ppi4i4": ([1, 2, 3, 4], 0), "Say__ppi4p": ([1, 2, 3, 4], 0), "Say__pi4": ([1, 2], 0)}}
        for c, rust in {'if (x) { Say(__builtin_return_address(0), "a, (\\"%d", f(1, 2)); Go(1); }': 'if (x) { Say__ppi4(std::ptr::null(), c"a, (\\"%d".as_ptr().cast::<i8>().cast_mut(), f(1, 2)); Go(1); }',
                        'Say(0, "a", 1, 2)': 'Say(0, "a", 1, 2)', 'Say(0, "%d %S", 1, "b")': 'Say__ppi4p(0, c"%d %S".as_ptr().cast::<i8>().cast_mut(), 1, c"b".as_ptr().cast::<i8>().cast_mut())',
                        "Say(p, n) + Say(p, m)": "Say__pi4(p, n) + Say__pi4(p, m)"}.items():
            self.assertEqual(compare._ready_calls(c, kinds), rust)

    def test_registers_and_video_memory_of_a_console_are_named_in_rust(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "orig/src").mkdir(parents=True)
            (root / "orig/include/gba").mkdir(parents=True)
            (root / "orig/include/gba/io_reg.h").write_text("#define REG_BASE 0x4000000\n#define REG_IME (*(volatile unsigned short *)(REG_BASE + 0x208))\n#define REG_DMA (*(volatile unsigned int *)(REG_BASE + 0xD4))\n"
                                                             "#define VRAM 0x6000000\n#define PLTT ((unsigned short *)0x5000000)\n#define TILES(n) (VRAM + 0x4000 * (n))\n", "utf-8")
            (root / "orig/src/hw.c").write_text('#include "../include/gba/io_reg.h"\nvoid Off(void) { REG_IME = 0; REG_DMA = 5; PLTT[2] = 7; *(unsigned short *)TILES(2) = 9; }\n', "utf-8")
            subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(root / "toy")], check=True, capture_output=True)
            s.split(root / "orig", root / "cards")
            s.original(root / "cards", "src-hw-c-001", root / "toy", [])
            port = root / "toy/src/port_src_hw_c_001.rs"
            stub = port.read_text("utf-8")
            found = dict(re.findall(r"^//   (\S+) of the C is (.*)$", stub, re.M))
            self.assertEqual(found["REG_IME"], "*(IO_REGS.get() as *mut u16).add(0x104)")
            self.assertEqual(found["REG_DMA"], "*(IO_REGS.get() as *mut u32).add(0x35)")
            self.assertEqual(found["PLTT"], "the address (PALETTE_RAM.get() as *mut u16).add(0x0)")
            self.assertIn("(VIDEO_RAM.get() as *mut u8).add(0x8000)", found["TILES(2)"])
            port.write_text(stub.replace('todo!("port Off")', f"{found['REG_IME']} = 0; {found['REG_DMA']} = 5; *{found['PLTT'].removeprefix('the address ')}.add(2) = 7; *(VIDEO_RAM.get() as *mut u8).add(0x8000).cast::<u16>() = 9;"), "utf-8")
            self.assertIn("Done:", s.finish(root / "cards", "src-hw-c-001", []))

    def test_the_card_sends_the_reader_to_the_stub(self):
        card = s.show(self.cards, CARD)
        self.assertIn("1. Read all of " + str(self.port), card)
        self.assertNotIn("fake", card)

    def test_functions_that_rust_merges_are_no_difference(self):  # Rust keeps EndA and EndB, the same code, only once
        self.assertIn("debug-assertions = false", (self.crate / "Cargo.toml").read_text("utf-8"))
        self.assertIn("all of it matches the original", self.done(self.right))

    def test_two_runs_on_one_project_take_turns(self):
        log = []

        @s._alone
        def step(dest, name):
            log.append(name)
            time.sleep(0.8)
            log.append(name)
        first = subprocess.Popen([sys.executable, "-B", "-c", "import sys, time; sys.path.insert(0, sys.argv[1]); from pathlib import Path; from pipeline import cards\n@cards._alone\ndef step(d):\n    print('in', flush=True); time.sleep(1.5)\nstep(Path(sys.argv[2]))",
                                  str(HERE.parent), str(self.cards)], stdout=subprocess.PIPE, text=True)
        first.stdout.readline()
        begun = time.monotonic()
        step(self.cards, "second")
        self.assertGreater(time.monotonic() - begun, 1.8)
        first.communicate()
        self.assertEqual(log, ["second", "second"])

    def test_functions_left_out_must_still_be_ported(self):
        said = self.done(self.right.replace("pub unsafe fn Hook", "pub unsafe fn Other"))
        self.assertIn("fill them in: Hook", said)
        self.assertIn('todo!("port Hook")', self.port.read_text("utf-8"))
        self.assertIn("Change the first line of Hook to: pub unsafe extern", self.done(self.right.replace("pub unsafe fn Hook", "unsafe fn Hook")))

    def test_text_that_only_fits_this_pc_is_refused(self):
        if not Path(subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True).stdout.strip(), "lib/rustlib/aarch64-linux-android").is_dir():
            self.skipTest("Rust for Android is not installed")
        got = self.done(self.right + '\npub fn text() -> *const i8 { c"a".as_ptr() }\n')
        self.assertIn("does not compile for Android", got)
        self.assertIn("mismatched types", got)

    def test_assembly_of_the_old_processor_is_taken_out(self):
        got = compare._no_machine_code('int a(void) { asm volatile("mov r0, #1 @ )\\n" : : "r"(1)); return 1; }\nextern int b asm("other");\nint asmus(void);')
        self.assertEqual(got, 'int a(void) { __asm__("int3"); return 1; }\nextern int b ;\nint asmus(void);')

    def test_constants_follow_the_original_but_keep_the_type_of_the_port(self):
        with tempfile.TemporaryDirectory() as t:
            port, stub = Path(t) / "port.rs", Path(t) / "stub.rs"
            head = "// Constants of the original, worked out by the compiler. Do not change them.\n"
            port.write_text(head + "const SIZE: u8 = 16;\nfn f() { SIZE + NEW }\n", "utf-8")
            stub.write_text(head + "const SIZE: i32 = 32;\nconst NEW: i32 = 4;\nconst UNUSED: i32 = 5;\n", "utf-8")
            self.assertEqual(s._fresh_constants(port, stub), head + "const NEW: i32 = 4;\nconst SIZE: u8 = 32;\nfn f() { SIZE + NEW }\n")


if __name__ == "__main__":
    unittest.main()
