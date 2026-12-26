"""The comparison of a port with a GBA ROM, function by function. A small ROM is built from C, but the pipeline only sees the ROM and what Ghidra would say about it
(written here by hand, so that Ghidra is not needed: test_roms.py runs it). Right ports must pass, and every mistake must be noticed. Needs the Android NDK and MSVC."""
import json
import re
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from pipeline import leash, cards, rom_calls, runner
from test_roms import CRT, link

GAME = """typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32; typedef short s16;
#define N __attribute__((noinline))
#define TOTAL (*(volatile u32 *)0x03000010)
#define LEVEL ((volatile u16 *)0x03000020)
N u32 Add(u32 a, u32 b) { TOTAL += a; return TOTAL ^ b; }
N void Fill(u8 *to, u32 v, u32 n) { for (u32 i = 0; i < n; i++) to[i] = v + i; }
N int Local(s16 *p, int n) { u8 list[8]; Fill(list, n, 8); return p[1] < 0 ? list[2] : list[n & 7] + p[0]; }
N void Screen(u32 v) { *(volatile u16 *)0x04000000 = v | 0x40; if (LEVEL[3] == 0x1234) *(volatile u16 *)0x04000002 = v; }
N u32 Through(u32 (*f)(u32, u32), u32 a) { return a == 77 ? 5 : f(a, 3) + a; }
N int Divide(int a, int b) { register int x asm("r0") = a; register int y asm("r1") = b; asm volatile("swi 6" : "+r"(x), "+r"(y) :: "r3"); return x + y; }
N u16 *Never(void) { u32 x = 1; while (x) asm volatile("" : "+r"(x)); return (u16 *)x; }
/* Two bytes at a time from any address: the decompiler shows one 16-bit number. */
N u32 Pair(u32 n) { u8 *p = (u8 *)0x03000040 + (n & 63); u32 v = p[0] | p[1] << 8; p[2] = v + 1; p[3] = (v + 1) >> 8; return v; }
/* The order of its call and its write depends on a register that nobody gives it. That once made the recorder crash. */
N u32 Shift(u32 a) { register u32 x asm("r4"); asm volatile("" : "=r"(x)); u32 odd = x & 1; volatile u32 *io = (volatile u32 *)0x040000A0; if (odd) *io = 0x7FFFFFF0; a = Add(a, 1); if (!odd) *io = 0x7FFFFFF0; return a; }
int game_main(void) { u8 b[4]; s16 s[2] = {1, 2}; Fill(b, 1, 4); Screen(Local(s, 3) + Through(Add, 4) + Divide(9, 2) + Pair(5) + (u32)Never() + Shift(2)); return b[1]; }
"""
# name: arguments, result bytes, what a decompiler shows, the port
F = {
    "Add": ("r0:4,r1:4", 4, "uint Add(uint param_1,uint param_2)", "{ m.set32(0x03000010, m.u32(0x03000010) + param_1); m.u32(0x03000010) ^ param_2 }"),
    "Fill": ("r0:4*,r1:4,r2:4", 0, "void Fill(char *param_1,int param_2,uint param_3)", "{ for i in 0..param_3 { m.set8(param_1 + i, param_2 + i); } }"),
    "Local": ("r0:4*,r1:4", 4, "int Local(short *param_1,uint param_2)", "{ let list = m.local(8); m.FUN_Fill(list, param_2, 8);\n    if m.i16(param_1 + 2) < 0 { m.u8(list + 2) as u32 } else { (m.u8(list + (param_2 & 7)) as i32 + m.i16(param_1) as i32) as u32 } }"),
    "Screen": ("r0:4", 0, "void Screen(uint param_1)", "{ m.set16(0x04000000, param_1 | 0x40); if m.u16(0x03000020 + 6) == 0x1234 { m.set16(0x04000002, param_1); } }"),
    # The second argument is missing here, as when Ghidra overlooks one. And it says void, but game_main uses the result.
    "Through": ("r0:4*", 0, "void Through(code *param_1)", "{ if param_2 == 77 { return 5; } m.call(param_1, &[param_2, 3]) as u32 + param_2 }"),
    "Divide": ("r0:4,r1:4", 4, "int Divide(int param_1,int param_2)", "{ let r = m.bios(6, &[param_1, param_2]); r[0] + r[1] }"),
    "Pair": ("r0:4", 4, "uint Pair(uint param_1)", "{ let p = 0x03000040 + (param_1 & 63); let v = m.u16(p) as u32; m.set16(p + 2, v + 1); v }"),
    "Never": ("-", 4, "int Never(void)", "{ 0 }"),
}
RIGHT = {n: v[3] for n, v in F.items()}
WRONG = {"Add": ("^ param_2", "^ param_2 & 0x7fffffff", "Return value"), "Fill": ("0..param_3", "0..param_3 + 1", "the original does not"), "Local": ("m.i16(param_1) as i32", "m.u16(param_1) as i32", "Return value"),
         "Screen": ("0x1234", "0x1235", "0x04000002"), "Through": ("77", "78", "where the original"), "Divide": ("r[0] + r[1]", "r[0]", "Return value"), "Pair": ("v + 1", "v + 2", "The memory at")}
BIOS = """
#[test]
fn bios() {
    let mut m = Gba::new(vec![], 0x0800_0000, |_| None);
    let bytes = |m: &Gba, a: u32, n: u32| (0..n).map(|i| m.u8(a + i)).collect::<Vec<_>>();
    assert_eq!(m.bios(6, &[-7i32 as u32, 2]), [-3i32 as u32, -1i32 as u32, 3]);
    assert_eq!(m.bios(7, &[2, 9])[0], 4);
    assert_eq!(m.bios(8, &[99])[0], 9);
    for (i, b) in [0x10u8, 10, 0, 0, 0b0010_0000, b'a', b'b', 0x40, 0x01, b'!', 0].iter().enumerate() { m.set8(0x0200_0000 + i as u32, *b); }
    m.bios(17, &[0x0200_0000, 0x0200_0100]);
    assert_eq!(bytes(&m, 0x0200_0100, 11), b"ababababa!\\0");
    m.bios(18, &[0x0200_0000, 0x0600_0000]);
    assert_eq!(bytes(&m, 0x0600_0000, 10), b"ababababa!");
    for (i, b) in [0x30u8, 6, 0, 0, 0x81, 7, 1, 8, 9].iter().enumerate() { m.set8(0x0200_0000 + i as u32, *b); }
    m.bios(20, &[0x0200_0000, 0x0200_0200]);
    assert_eq!(bytes(&m, 0x0200_0200, 7), [7, 7, 7, 7, 8, 9, 0]);
    m.bios(11, &[0x0200_0200, 0x0200_0300, 3]);
    assert_eq!(bytes(&m, 0x0200_0300, 7), [7, 7, 7, 7, 8, 9, 0]);
    m.bios(12, &[0x0200_0200, 0x0200_0400, 1 << 24 | 8]);
    assert_eq!(bytes(&m, 0x0200_0400, 33), [[7u8; 32].to_vec(), vec![0]].concat());
    // An own size and no turn: the numbers of the matrix are the size itself.
    for (i, v) in [0x100u32, 0x80, 0].iter().enumerate() { m.set16(0x0200_0500 + i as u32 * 2, *v); }
    m.bios(15, &[0x0200_0500, 0x0700_0006, 1, 8]);
    assert_eq!([6, 14, 22, 30].map(|a| m.u16(0x0700_0000 + a)), [0x100, 0, 0, 0x80]);
    // A copy that starts at once, numbers at an odd address (byte by byte), and memory that shows up twice.
    m.set32(0x0400_00D4, 0x0200_0200); m.set32(0x0400_00D8, 0x0300_0000); m.set32(0x0400_00DC, 0x8400_0001u32);
    assert_eq!((m.u32(0x0300_0000), m.u16(0x0400_00DE)), (0x0707_0707, 0x0400));
    m.set32(0x0300_0004, 0x4433_2211);
    assert_eq!((m.u32(0x0300_0005), m.u32(0x0300_8004), shl(1, 32), asr(-8, 40)), (0x0044_3322, 0x4433_2211, 0, -1));
    m.set16(0x0300_0005, 0xAABB);
    assert_eq!((m.u32(0x0300_0004), m.i16(0x0300_0005)), (0x44AA_BB11, 0xAABBu16 as i16));
    for (i, b) in [0x81u8, 4, 0, 0, 5, 1, 0xFF, 2].iter().enumerate() { m.set8(0x0200_0640 + i as u32, *b); }
    m.bios(22, &[0x0200_0640, 0x0200_0740]); m.bios(23, &[0x0200_0640, 0x0600_0100]);
    assert_eq!((bytes(&m, 0x0200_0740, 5), bytes(&m, 0x0600_0100, 4)), (vec![5, 6, 5, 7, 0], vec![5, 6, 5, 7]));
    m.bios(24, &[0x0200_0640, 0x0200_0750]);
    assert_eq!((m.u16(0x0200_0750), m.u16(0x0200_0752)), (0x0105, 0x0404));
    // Huffman with 8 bits: 0 is 'a', 10 is 'b', 11 is 'c'. The tree: its size, the root (left ends), 'a', a node (both end), 'b', 'c'.
    for (i, b) in [0x28u8, 8, 0, 0, 3, 0x80, b'a', 0xC0, b'b', b'c', 0, 0].iter().enumerate() { m.set8(0x0200_0600 + i as u32, *b); }
    m.set32(0x0200_060C, 0b0_10_11_0_11_10_0_10u32 << 19);
    m.bios(19, &[0x0200_0600, 0x0200_0700]);
    assert_eq!(bytes(&m, 0x0200_0700, 9), b"abcacbab\0");
    assert_eq!((m.load32(0x0300_0004), m.load32(0x0300_0005), m.load32(0x0300_0007)), (0x44AA_BB11, 0x1144_AABB, 0xAABB_1144));
    assert_eq!((m.load16(0x0300_0004), m.load16(0x0300_0005), m.load16s(0x0300_0004), m.load16s(0x0300_0005)), (0xBB11, 0x1100_00BB, 0xFFFF_BB11, 0xFFFF_FFBB));
    m.store32(0x0300_000B, 0x1234_5678); m.store16(0x0300_000B, 0xAABB);
    assert_eq!(m.u32(0x0300_0008), 0xAABB_5678);
    m.bios(18, &[0x16, 0x0300_0008]);
    assert_eq!(m.u32(0x0300_0008), 0xAABB_5678);
}
"""


def answer(prompt, bodies):
    heads = {m[1]: m[0] for m in re.finditer(r"^pub fn FUN_(\w+)\([^\n]*\{$", prompt, re.M)}
    return "```rust\n" + "\n".join(heads[n][:-1] + bodies[n] for n in heads if f"The C of FUN_{n}:" in prompt) + "\n```"


class RomCalls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        cls.addClassCleanup(t.cleanup)
        cls.top = Path(t.name).resolve()
        code, at = link(cls.top / "build", 0x08000000, {"crt.s": CRT, "game.c": GAME})
        rom = bytearray(code)
        rom[4:0xA0], rom[0xB2] = bytes(156), 0x96
        rom[0xA0:0xB2] = b"TEST        TEST01"
        rom[0xBD] = (-sum(rom[0xA0:0xBD]) - 0x19) & 0xFF
        cls.rom = cls.top / "test.gba"
        cls.rom.write_bytes(rom)
        cls.at = at
        found = cls.top / "found"
        found.mkdir()
        ends = sorted(at.values()) + [0x08000000 + len(code)]
        rows, c = [], []
        for n, (arguments, size, head, _) in sorted(F.items(), key=lambda x: at[x[0]]):
            last = ends[ends.index(at[n]) + 1] - 1
            rows.append(f"FUN_{n}\t{at[n]:08x}\tT\t{at[n]:08x}-{last:08x}\t{arguments}\t{size}")
            c.append(f"// address {at[n]:08x}, {last - at[n] + 1} bytes\n{re.sub(rf'{n}(?=[(])', 'FUN_' + n, head)}\n\n{{\n  DAT_03000010 = DAT_03000010;{' iVar1 = FUN_Through(FUN_Add);' if n == 'Never' else ''}\n}}\n")
        (found / "recovered.c").write_text("\n".join(c), "utf-8", newline="\n")
        (found / "functions.tsv").write_text("\n".join(rows) + "\n", "utf-8")
        (found / "memory.tsv").write_text(f"{at['Add']:08x}\tDAT_03000010\t03000010\t4\tuint\n", "utf-8")
        cls.port, cls.work = cls.top / "port", cls.top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(cls.port)], check=True, capture_output=True)
        with mock.patch.object(cards, "decompile", lambda source, folder: found):
            cards.split(cls.rom, cls.work)
        cls.said = cards.original(cls.work, "recovered-c-001", cls.port, [])
        cls.data = json.loads((cls.work / ".rom2rust/cards.json").read_text("utf-8"))
        cls.ids = [k for k in cls.data.get("generated", {})] or [c["id"] for c in cls.data["cards"] if c["kind"] == "logic"]

    def write(self, bodies):
        stub = (self.work / ".rom2rust/compare" / self.cid / "stub.rs").read_text("utf-8")
        for n, b in bodies.items():
            stub = re.sub(r'(?<=\{\n)    todo!\("port FUN_%s"\)' % n, lambda _: "    " + b, stub)
        (self.port / "src" / f"port_{self.cid.replace('-', '_')}.rs").write_text(stub, "utf-8", newline="\n")

    def test_all(self):
        # A function that waits for ever and does nothing cannot be compared. It is set apart, and the rest goes on.
        self.assertIn("cannot compare FUN_Never", self.said)
        self.assertEqual({int(a): n for a, n in self.data["hidden"].items()}, {self.at["Through"]: 2})
        logic = {c["id"]: c["defines"] for c in self.data["cards"]}
        self.assertEqual(sorted(sum(logic.values(), [])), sorted("FUN_" + n for n in F))
        for self.cid in [k for k, v in logic.items() if v != ["FUN_Never"]]:
            self.assertIn("The comparison with the ROM is ready", cards.original(self.work, self.cid, self.port, []))
            names = [n[4:] for n in logic[self.cid]]
            text = (self.port / "src" / f"port_{self.cid.replace('-', '_')}.rs").read_text("utf-8")
            if "Through" in names:
                self.assertIn("fn FUN_Through(m: &mut Gba, param_1: u32, param_2: u32) -> u32", text)
            if "Add" in names:
                self.assertIn("DAT_03000010 is a uint: 4 bytes", text)
            self.write({n: RIGHT[n].replace(*WRONG[n][:2]) for n in names})
            with self.assertRaisesRegex(RuntimeError, rf"0 of {len(names)} functions match"):
                cards.finish(self.work, self.cid, [])
            tests = leash.run(["cargo", "test", "--offline", "--no-fail-fast", "--test", "original_" + self.cid.replace("-", "_")], cwd=self.port, capture_output=True, text=True, encoding="utf8").stdout
            for n in names:
                self.assertRegex(tests, rf"FUN_{n} differs from the original on test input[^\n]*\n[^\n]*{WRONG[n][2]}", n)
            # The runner: a first answer with a mistake, a call in the wrong form and a shift that only the real build refuses (cargo check does not), then the right one.
            self.write({})
            asked = []

            def ask(model, prompt, limit, heat, system=""):
                self.assertIn("functions of a GBA game", system)
                asked.append(prompt)
                return answer(prompt, {n: b.replace("m.FUN_Fill(", "FUN_Fill(m, ").replace("77", "78" if len(asked) == 1 else "77").replace("v + 1)", "(v + 1) >> 448u32)" if len(asked) == 1 else "v + 1)") for n, b in RIGHT.items()}), False
            lines = []
            self.assertEqual(runner._do(self.work, self.cid, self.port, "Model", ask, 3, 5, lines.append), "done", lines)
            self.assertLessEqual(len(asked), 3)
        self.assertEqual({k for k, v in cards._load(self.work)[1].items() if v["state"] == "done"}, {k for k, v in logic.items() if v != ["FUN_Never"]})
        # A card that cannot be recorded at all is set aside with the reason. The runner does not take that for a broken PC.
        never = next(k for k, v in logic.items() if v == ["FUN_Never"])
        self.assertEqual(runner._do(self.work, never, self.port, runner.NONE, None, 0, 5, [].append), "blocked")
        self.assertIn("FUN_Never: ", cards._load(self.work)[1][never]["reason"])
        with (self.port / "src/gba.rs").open("a", encoding="utf-8") as f:
            f.write(BIOS)
        p = leash.run(["cargo", "test", "--offline", "--lib"], cwd=self.port, capture_output=True, text=True, encoding="utf8")
        self.assertEqual(p.returncode, 0, p.stdout[-2000:] + p.stderr[-2000:])

    def one(self, at, last, mode="T", arguments=(["r0:4"],), result=4):
        return {"name": f"FUN_{at:08x}", "address": at, "thumb": mode == "T", "ranges": f"{at:08x}-{last:08x}", "arguments": list(arguments), "result": result, "c": "", "memory": []}

    def test_calls_at_other_places_in_the_record(self):
        at = self.at["Shift"]
        known = {at: self.one(at, min(x for x in self.at.values() if x > at) - 1)}
        with tempfile.TemporaryDirectory() as t:
            got = rom_calls.record(self.rom, 0x08000000, known, [at], Path(t))
            self.assertEqual(Path(t, f"{at:08x}.rec").read_bytes()[:4], b"ROM2")  # every strict case showed that r4 decides, so only the weaker comparison is left
        self.assertGreater(got[at]["cases"], 0)

    def test_a_crash_costs_one_function(self):
        known, ran = {a: self.one(a, a + 7) for a in range(0x08000100, 0x08000200, 16)}, []

        def run(cmd, **kw):
            mine = [int(x.split("\t")[0], 16) for x in Path(cmd[3]).read_text().splitlines() if x.split("\t")[2] == "1"]
            ran.append(mine)
            bad = 0x08000130 in mine
            return subprocess.CompletedProcess(cmd, 3221225477 if bad else 0, "" if bad else "".join(f"{a:08x}\t1\t1\t1\t1\t1,0,0,0,0\t0\t0\t\t00000000 00000000\n" for a in mine), "")
        with tempfile.TemporaryDirectory() as t, mock.patch.object(leash, "run", run):
            got = rom_calls.record(self.rom, 0x08000000, known, list(known), Path(t))
        self.assertEqual({a for a, r in got.items() if not r["cases"]}, {0x08000130})
        self.assertEqual(set(got), set(known))
        self.assertIn("recorder itself stopped", rom_calls._failed(known[0x08000130], got[0x08000130]))

    def test_code_that_was_copied_to_ram(self):
        code = struct.pack("<4I", 0xE0800001, 0xE2800007, 0xE12FFF1E, 0)  # add r0,r0,r1; add r0,#7; bx lr
        rom = self.top / "ram.gba"
        rom.write_bytes(self.rom.read_bytes().ljust(0x4000, b"\0") + code)
        known = {0x03000100: self.one(0x03000100, 0x0300010B, "A", (["r0:4"], ["r1:4"]))}
        with tempfile.TemporaryDirectory() as t, mock.patch.object(rom_calls.roms, "copied", lambda data, memory="": [(0x08004000, 0x03000100, 16)]):
            got = rom_calls.record(rom, 0x08000000, known, [0x03000100], Path(t))[0x03000100]
        self.assertGreater(got["cases"], 0)
        self.assertEqual(got["reached"], got["all"])

    def small(self, code: bytes, known: list[dict]) -> dict:
        """What the recorder says about functions that lie at 0x08004000."""
        rom = self.top / "small.gba"
        rom.write_bytes(self.rom.read_bytes().ljust(0x4000, b"\0") + code)
        with tempfile.TemporaryDirectory() as t:
            got = rom_calls.record(rom, 0x08000000, {f["address"]: f for f in known}, [known[0]["address"]], Path(t))[known[0]["address"]]
            return got | {"mark": Path(t, f"{known[0]['address']:08x}.rec").read_bytes()[:4]}

    def test_the_function_before_does_not_count(self):
        # Both call a loop. The first one lets it run for ages, so the recorder skips it there. For the second one it is quick.
        code = struct.pack("<14I", 0xE2500001, 0x1AFFFFFD, 0xE12FFF1E, 0xE52DE004, 0xE3E00102, 0xEBFFFFF9, 0xE49DE004, 0xE12FFF1E, 0xE52DE004, 0xE2000003, 0xE2800001, 0xEBFFFFF3, 0xE49DE004, 0xE12FFF1E)
        rom = self.top / "order.gba"
        rom.write_bytes(self.rom.read_bytes().ljust(0x4000, b"\0") + code)
        known = {f["address"]: f for f in (self.one(0x08004000, 0x0800400B, "A"), self.one(0x0800400C, 0x0800401F, "A", ()), self.one(0x08004020, 0x08004037, "A"))}
        made = []
        for wanted in ([0x08004020], [0x0800400C, 0x08004020]):
            with tempfile.TemporaryDirectory() as t:  # one process for both
                Path(t, "functions.tsv").write_text("".join(rom_calls._line(f, x in wanted) for x, f in known.items()), "utf-8")
                subprocess.run([rom_calls.engine(), rom, "08000000", Path(t, "functions.tsv"), t, "4000"], check=True, capture_output=True)
                made.append(Path(t, "08004020.rec").read_bytes())
        self.assertGreater(len(made[0]), 100)
        self.assertEqual(*made)

    def test_start_up_code(self):
        # It gives the interrupts a stack, then the program one, and leaves for a function whose end is the beginning of the program.
        code = struct.pack("<20I", 0xE3A00092, 0xE121F000, 0xE59FD020, 0xE3A0001F, 0xE121F000, 0xE59FD018, 0xE3A00000, 0xE92D0001, 0xE28DD004, 0xE59FE00C, 0xE59FF00C, 0, 0x03007FA0, 0x03007E00, 0x08004048, 0x08004044,
                           0, 0xE12FFF1E, 0xEAFFFFFE, 0)
        start = self.one(0x08004000, 0x0800402B, "A", (), 0)
        got = self.small(code, [start, self.one(0x08004044, 0x08004047, "A", (), 0), self.one(0x08004048, 0x0800404B, "A", (), 0)])
        self.assertGreater(got["cases"], 0, got)
        self.assertEqual(got["reached"], got["all"])

    def test_code_written_by_hand_takes_values_in_other_registers(self):
        f = self.one(0x08004000, 0x08004007, "A")  # add r0,r0,r4; bx lr
        code = struct.pack("<2I", 0xE0800004, 0xE12FFF1E)
        self.assertEqual(self.small(code, [f])["mark"], b"ROM2")  # nobody said where r4 comes from: only good with what was left there
        got = self.small(code, [f | {"takes": ["r4"]}])
        self.assertEqual((got["mark"], got["unstable"], got["reached"]), (b"ROM1", 0, got["all"]))

    def test_a_jump_to_itself_ends(self):
        # push {lr}; ldr r1,[pc,#4]; bl helper; pop {pc}. helper: bx r1, with its own address in r1
        code = struct.pack("<HHHHHHI", 0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0, 0)[:12] + struct.pack("<I", 0x08004011) + struct.pack("<HH", 0x4708, 0x46C0)
        self.assertEqual(self.small(code, [self.one(0x08004000, 0x08004009), self.one(0x08004010, 0x08004011)])["cases"], 0)

    def test_a_result_that_a_failed_call_should_have_left(self):
        # It calls something that never ends and should fill in a number on the stack. The number is made up, so the rest can be compared.
        # push {lr}; sub sp,#4; mov r0,sp; bl endless; ldr r0,[sp]; add r0,#1; add sp,#4; pop {pc}. endless: b endless
        code = struct.pack("<10H", 0xB500, 0xB081, 0x4668, 0xF000, 0xF804, 0x9800, 0x3001, 0xB001, 0xBD00, 0x46C0)[:18] + struct.pack("<H", 0xE7FE) * 2
        got = self.small(code, [self.one(0x08004000, 0x08004011, arguments=()), self.one(0x08004012, 0x08004013), ])
        self.assertGreater(got["cases"], 0, got)

    def test_a_whole_buffer_that_a_failed_call_should_have_filled(self):
        # The same with 256 bytes, which the hardware then copies to the screen's memory: far too many to make them up one number at a time.
        # push {lr}; sub sp,#256; mov r0,sp; bl endless; ldr r1,=0x040000D4; mov r0,sp; str r0,[r1]; mov r0,#6; lsl r0,#24; str r0,[r1,#4]; ldr r0,=0x84000040; str r0,[r1,#8]; add sp,#256; pop {pc}
        code = struct.pack("<16H2I", 0xB500, 0xB0C0, 0x4668, 0xF000, 0xF80A, 0x4905, 0x4668, 0x6008, 0x2006, 0x0600, 0x6048, 0x4803, 0x6088, 0xB040, 0xBD00, 0xE7FE, 0x040000D4, 0x84000040)
        got = self.small(code, [self.one(0x08004000, 0x0800401D, arguments=(), result=0), self.one(0x0800401E, 0x0800401F)])
        self.assertGreater(got["cases"], 0, got)
        self.assertEqual((got["mark"], got["reached"]), (b"ROM1", got["all"]))

    def test_a_known_function_in_the_wrong_mode(self):
        # push {lr}; ldr r1,[pc,#8]; bl helper; pop {pc}. helper: bx r1. The address of a Thumb function without its lowest bit would run it as ARM code.
        for lowest in (1, 0):
            code = struct.pack("<6HI4H", 0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0, 0x08004014 + lowest, 0x4708, 0x46C0, 0x4770, 0x46C0)
            got = self.small(code, [self.one(0x08004000, 0x08004009), self.one(0x08004010, 0x08004011), self.one(0x08004014, 0x08004015)])
            self.assertEqual(got["cases"] > 0, bool(lowest), got)

    def test_a_failed_call_that_never_got_the_place(self):
        # The same, but the call gets the number 1 and not the place on the stack. What is read there is a mistake of the program, and no result of the call.
        code = struct.pack("<10H", 0xB500, 0xB081, 0x2001, 0xF000, 0xF804, 0x9800, 0x3001, 0xB001, 0xBD00, 0x46C0)[:18] + struct.pack("<H", 0xE7FE) * 2
        got = self.small(code, [self.one(0x08004000, 0x08004011, arguments=()), self.one(0x08004012, 0x08004013)])
        self.assertTrue(not got["cases"] or got["mark"] == b"ROM2", got)

    def test_it_waits_for_an_interrupt(self):
        # mov r1,#0; strh r1,[r0]; again: swi 2; ldrh r1,[r0]; cmp r1,#0; beq again; bx lr. Only an interrupt can end this.
        got = self.small(struct.pack("<8H", 0x2100, 0x8001, 0xDF02, 0x8801, 0x2900, 0xD0FB, 0x4770, 0x46C0), [self.one(0x08004000, 0x0800400D, arguments=(["r0:4*"],), result=0)])
        self.assertGreater(got["cases"], 0, got)
        self.assertEqual((got["mark"], got["reached"]), (b"ROM1", got["all"]))

    def test_one_register_comes_back_from_the_stack(self):
        # str lr,[sp,#-4]!; add r0,r0,#1; ldr lr,[sp],#4; bx lr
        got = self.small(struct.pack("<4I", 0xE52DE004, 0xE2800001, 0xE49DE004, 0xE12FFF1E), [self.one(0x08004000, 0x0800400F, "A")])
        self.assertEqual((got["mark"], got["unstable"], got["reached"]), (b"ROM1", 0, got["all"]))

    def test_numbers_at_odd_addresses(self):
        # ldr r1,=0x03000013; str r0,[r1]; ldrh r0,[r1]; bx lr. The console writes to 0x03000010, and turns the bytes that it reads.
        got = self.small(struct.pack("<4HI", 0x4901, 0x6008, 0x8808, 0x4770, 0x03000013), [self.one(0x08004000, 0x08004007)])
        self.assertGreater(got["cases"], 0, got)
        self.assertEqual((got["mark"], got["reached"]), (b"ROM1", got["all"]))

    def test_the_bios_does_not_unpack_itself(self):
        # mov r0,#0x16; swi 0x120000; bx lr
        got = self.small(struct.pack("<3I", 0xE3A00016, 0xEF120000, 0xE12FFF1E), [self.one(0x08004000, 0x0800400B, "A", result=0)])
        self.assertGreater(got["cases"], 0, got)

    def test_it_asks_the_bios_and_then_waits_for_ever(self):
        got = self.small(struct.pack("<2H", 0xDFAB, 0xE7FE), [self.one(0x08004000, 0x08004003, arguments=(), result=0)])  # swi 171; again: b again
        self.assertGreater(got["cases"], 0, got)

    def test_garbage_that_agrees_by_chance(self):
        # lsl r0,r4,#1; lsr r0,#31; bx lr: a bit of r4 that both kinds of garbage have. The port has 0 there.
        self.assertNotEqual(self.small(struct.pack("<4H", 0x0060, 0x0FC0, 0x4770, 0x46C0), [self.one(0x08004000, 0x08004005)])["mark"], b"ROM1")

    def test_brackets(self):
        for before, after in (("x = a + (b & 7) >>/*u32*/ 3;", "x = (a + (b & 7)) >>/*u32*/ 3;"), ("v = b + (short)*p >> 2 & 1;", "v = ((b + (short)*p) >> 2) & 1;"), ("y = (int)-x << 3;", "y = (int)-x << 3;"),
                              ("f(a + 1,*(short *)&D | c);", "f(a + 1,*(short *)&D | c);"), ("if (a & 1 && b * 2 + 1 & 3) return a ^ b + 1;", "if (a & 1 && (b * 2 + 1) & 3) return a ^ (b + 1);"), ('p("a + b >> 3", \'|\');', 'p("a + b >> 3", \'|\');')):
            self.assertEqual(rom_calls.brackets("int f(void)\n{ " + before + " }"), "int f(void)\n{ " + after + " }")

    def test_the_return_address_is_no_result(self):
        void = "int F(void)\n{\n  int in_lr;\n  G(); /* it does not return */\n  return in_lr;\n}"
        self.assertEqual(rom_calls.tidy(void, 4), ("void F(void)\n{\n  G(); /* it does not return */\n  return;\n}", 0))
        self.assertEqual(rom_calls.tidy("undefined8 F(void)\n{\n  int in_lr;\n  return CONCAT44(in_lr,x);\n}", 8), ("undefined4 F(void)\n{\n  return x;\n}", 4))


if __name__ == "__main__":
    unittest.main()
