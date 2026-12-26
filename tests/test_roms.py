"""Builds small GBA, DS, NES and Genesis ROMs whose functions are known, and checks what the pipeline recovers. Needs Ghidra and the Android NDK."""
import concurrent.futures
import os
import random
import re
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards, lift, rom_calls, roms

CRT = """.syntax unified
.section .init,"ax"
.arm
.global _start
_start: b start
.space 0xbc
start: ldr sp,=0x3007f00
 ldr r1,=game_main
 mov lr,pc
 bx r1
 b start
.pool
.space 0x800
"""
GAME = """typedef unsigned short u16; typedef unsigned int u32;
#define N __attribute__((noinline))
u32 score, state;
N u32 next_random(void) { state = state * 1103515245u + 24691u; return state >> 16; }
N void add_score(u32 n) { score += n * 37; if (score > 99999) score = 99999; if ((*(volatile u16 *)0x04000006 & 0xff) - 0xa1 < 0x41u) score++; }
N __attribute__((target("arm"))) u32 arm_mix(u32 a, u32 b) { for (u32 i = 0; i < b; i++) a = (a ^ i) * 0x9E3779B1u; return a; }
N static void leaf_a(void) { score = 0x12345; }
N __attribute__((target("arm"))) static void leaf_b(void) { state ^= 0x5A5A5; }
void (*const table[])(void) = { leaf_a, leaf_b };
void (*volatile kept)(void);
N __attribute__((used)) static void leaf_c(void) { score ^= 0x54321; }
/* Its address stands nowhere: it is counted from the instruction that makes it. */
N void relative(void) { void (*f)(void); asm volatile("ldr %0,3f\\n2: add %0,pc\\n b 4f\\n .balign 4\\n3: .long leaf_c - 2b - 4\\n4:" : "=l"(f)); kept = f; kept(); }
/* A number, and then bytes that would be good code. The address of one of these is odd, like that of a Thumb function. */
const u16 numbers[] __attribute__((aligned(4))) = { 42, 0, 0x2000, 0x4770 };
N void add_byte(const volatile unsigned char *p) { score += *p; }
N void read_numbers(void) { const volatile unsigned char *p = (const unsigned char *)numbers; asm volatile("" : "+l"(p)); score += *(const volatile u32 *)p; add_byte(p + 5); }
int game_main(void) { for (;;) { relative(); read_numbers(); u32 r = next_random(); table[r & 1](); add_score(arm_mix(r, 5)); *(volatile u16 *)0x04000000 = 0x403; } }
"""


def tool(name):
    ndk = Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk/ndk"
    return max(ndk.glob(f"*/toolchains/llvm/prebuilt/windows-x86_64/bin/{name}.exe"), key=lambda p: [int(n) for n in p.relative_to(ndk).parts[0].split(".")])


def run(*command, cwd):
    return subprocess.run([str(c) for c in command], cwd=cwd, check=True, capture_output=True, text=True).stdout


def link(folder: Path, base: int, sources: dict, cpu="arm7tdmi", target="thumbv4t-none-eabi", first=""):
    """The program as bytes, and {name: address} of its functions."""
    folder.mkdir()
    for name, text in sources.items():
        (folder / name).write_text(text)
    run(tool("clang"), f"--target={target}", f"-mcpu={cpu}", "-mthumb", "-O2", "-ffreestanding", "-fno-inline", "-c", *sources, cwd=folder)
    (folder / "l.ld").write_text("MEMORY { r : ORIGIN = 0x%x, LENGTH = 1M  w : ORIGIN = 0x2200000, LENGTH = 1M }\nSECTIONS { .text : { *(.init) *(.text .text.*) *(.rodata .rodata.*) } > r .bss (NOLOAD) : { *(.bss .bss.* COMMON) } > w }" % base)
    run(tool("ld.lld"), "-T", "l.ld", "-e", hex(base), *(Path(s).stem + ".o" for s in sources), "-o", "a.elf", cwd=folder)
    run(tool("llvm-objcopy"), "-O", "binary", "-j", ".text", "a.elf", "a.bin", cwd=folder)
    rows = [r.split() for r in run(tool("llvm-nm"), "-S", "a.elf", cwd=folder).splitlines()]
    return (folder / "a.bin").read_bytes(), {r[3]: int(r[0], 16) & ~1 for r in rows if len(r) == 4 and r[2] in "tT"}


def pack(data: bytes, keep: int) -> bytes:
    """The DS's compression, for everything after the first `keep` bytes. Slow and simple: only for this test."""
    r, out, i = data[keep:][::-1], bytearray(), 0
    while i < len(r):
        flags, body = 0, bytearray()
        for bit in range(7, -1, -1):
            if i >= len(r):
                break
            best, far = 0, 0
            for d in range(3, min(i, 0x1002) + 1):
                n = 0
                while n < 18 and i + n < len(r) and r[i + n] == r[i + n - d]:
                    n += 1
                if n > best:
                    best, far = n, d
                    if n == 18:
                        break
            if best >= 3:
                pair = (best - 3) << 12 | far - 3
                flags |= 1 << bit
                body += bytes((pair >> 8, pair & 255))
                i += best
            else:
                body.append(r[i])
                i += 1
        out += bytes((flags,)) + body
    pad = -(keep + len(out)) % 4
    total = keep + len(out) + pad + 8
    return data[:keep] + bytes(out[::-1]) + b"\xff" * pad + struct.pack("<II", (8 + pad) << 24 | len(out) + pad + 8, len(data) - total)


def ds_rom(main: bytes, base: int, overlays, entry=None, at=0x4000) -> bytes:
    """`overlays` is [(address, unpacked size, stored bytes, packed)]."""
    rom = bytearray(at) + main
    rom += b"\0" * (-len(rom) % 512)
    files, table = [], b""
    for i, (to, size, body, packed) in enumerate(overlays):
        files.append((len(rom), len(rom) + len(body)))
        rom += body + b"\0" * (-len(body) % 512)
        table += struct.pack("<8I", i, to, size, 0, 0, 0, i, (1 << 24 | len(body)) if packed else 0)
    where = len(rom)
    rom += table
    fat = len(rom)
    for f in files:
        rom += struct.pack("<II", *f)
    rom[:12] = b"TESTGAME\0\0\0\0"
    rom[0x20:0x30] = struct.pack("<4I", at, entry or base, base, len(main))
    rom[0x48:0x58] = struct.pack("<4I", fat, 8 * len(files), where, len(table))
    return bytes(rom)


def nes_rom(prg: bytes, mapper: int) -> bytes:
    return b"NES\x1a" + bytes((len(prg) // 0x4000, 0, (mapper & 15) << 4, mapper & 0xF0)) + bytes(8) + prg


def nes_program():
    code = bytes.fromhex("A900 8D0020 2010C0 4C08C0".replace(" ", "")).ljust(15, b"\xea") + b"\x60"      # C000 reset
    code += bytes.fromhex("A510 18 6905 8510 60".replace(" ", "")).ljust(16, b"\xea") + bytes.fromhex("E61140")  # C010 add, C020 nmi
    return code.ljust(0x3FFA, b"\xff") + struct.pack("<3H", 0xC020, 0xC000, 0xC022)


def genesis_rom():
    rom = bytearray(0x400)
    rom[:8] = struct.pack(">II", 0xFFFFFE00, 0x200)
    rom[30 * 4:31 * 4] = struct.pack(">I", 0x240)
    rom[0x100:0x110] = b"SEGA MEGA DRIVE "
    reset = bytes.fromhex("31FC12340010 4EB900000220 60FE 4E75".replace(" ", ""))
    rom[0x200:0x200 + len(reset)] = reset
    rom[0x21E:0x220] = b"\x4e\x75"
    rom[0x220:0x226] = bytes.fromhex("5A7800104E75")
    rom[0x240:0x246] = bytes.fromhex("527800124E73")
    return bytes(rom) + bytes(0x4000 - len(rom))


def functions(text: str) -> dict:
    parts = re.split(r"^// address (\S+), \d+ bytes\n", text, flags=re.M)
    return dict(zip(parts[1::2], parts[2::2]))


class Reading(unittest.TestCase):
    """Without Ghidra."""
    def test_packed_programs(self):
        rng = random.Random(5)
        text = bytes(200) + b"".join(rng.choice((b"attack", b"defend", b"item", bytes((rng.randrange(256),)))) for _ in range(900))
        packed = pack(text, 64)
        self.assertLess(len(packed), len(text) * 0.8)
        self.assertEqual(roms.unpack(packed), text)
        self.assertEqual(roms.unpack(b"plain program" + bytes(8)), b"plain program" + bytes(8))
        for bad in (packed[:-8] + struct.pack("<II", 0xFFFFFFFF, 5), b"\xff" * 40 + struct.pack("<II", 8 << 24 | 48, 9000)):
            with self.assertRaises(ValueError):
                roms.unpack(bad)

    def test_encrypted_ds_programs_are_refused(self):
        noise = random.Random(1).randbytes(0x4000)
        with self.assertRaisesRegex(ValueError, "encrypted"):
            roms.nds(ds_rom(noise, 0x2000000, []))
        dsi = bytearray(ds_rom(bytes(0x4000), 0x2000000, []))
        dsi[0x12], dsi[0x1C] = 3, 3
        with self.assertRaisesRegex(ValueError, "encrypted"):
            roms.nds(bytes(dsi))

    def test_damaged_files(self):
        for read, data in ((roms.gba, b"x"), (roms.nds, bytes(0x300)), (roms.nes, b"NES\x1a"), (roms.nes, nes_rom(bytes(0x4000), 0)[:-9]),
                           (roms.genesis, bytes(0x400)), (roms.nds, ds_rom(bytes(0x4000), 0x2000000, [])[:0x5000])):
            with self.assertRaises(ValueError):
                read(data)

    def test_unknown_nes_mappers_say_so(self):
        with self.assertRaisesRegex(ValueError, "mapper 5"):
            roms.nes(nes_rom(bytes(0x10000), 5))

    def test_interleaved_genesis_files(self):
        rom = genesis_rom()
        self.assertEqual(roms.genesis(bytes(512) + rom[1::2] + rom[0::2], True).image, rom)

    def test_graphics_in_a_large_rom_are_not_taken_for_code(self):
        # 20 small functions that call each other, then 4 MB of noise. Junk starts in the noise once made Ghidra run out of memory.
        function = struct.pack("<HHHH", 0xB500, 0xF7FF, 0xFFFD, 0xBD00)  # push {lr}; bl to its own start; pop {pc}
        code = function * 20
        noise = random.Random(7).randbytes(4 << 20)
        found = roms.arm_functions([("-", 0x08000000, code + noise)], {"-": ["-"]})
        self.assertEqual({at for _, at, _ in found if at < 0x08000000 + len(code)}, {0x08000000 + 8 * i for i in range(20)})
        self.assertEqual([at for _, at, _ in found if at >= 0x08004000 + len(code)], [])

    def test_code_that_the_start_copies_to_ram(self):
        push, back = 0xE92D4010, 0xE12FFF1E
        block = struct.pack("<25I", push, 0xE3A00001, 0xE8BD4010, back, 0xE3A03640, back, 0x12345678, push, 0xE8BD8010, *[0] * 16)
        head = struct.pack("<48I", *[0] * 48) + struct.pack("<6I", back, 0x08001000, 0x03000000, len(block) + 3, 0x03000010, 0x0300001C)
        cart = lambda body, h=head: (h.ljust(0x1000, b"\0") + body + struct.pack("<I", 0x08000000) * 4)
        self.assertEqual(roms.copied(cart(block)), [(0x08001000, 0x03000000, 100)])
        rom = roms.gba(cart(block))
        self.assertEqual([(n, at, len(body)) for n, at, body, _ in rom.parts], [("iwram_code", 0x03000000, 100)])
        starts = {line.split("\t")[2] for line in rom.plan if line.startswith("code\tiwram_code")}
        self.assertEqual(starts, {"3000000", "3000010", "300001c"})  # the second one saves no registers
        self.assertEqual(roms.copied(cart(random.Random(3).randbytes(100))), [], "packed or only data")
        self.assertEqual(roms.copied(cart(block, head.replace(struct.pack("<I", 103), struct.pack("<I", 0x7FFFFFFF)))), [])

    def test_code_that_the_program_copies_later(self):
        code = struct.pack("<9I", 0xE3A03640, 0xE92D4010, 0xE3A00001, 0xE3A01002, 0xE3A02003, 0xE0800001, 0xE0800002, 0xE8BD4010, 0xE12FFF1E)
        data = b"\0" * 0x1000 + struct.pack("<I", 0x12345678) + code + struct.pack("<2I", 0x03000100, 0x03000200)
        ram = bytearray(0x8000)
        ram[0xFC:0x100] = struct.pack("<I", 0x12345678)  # the same as in the ROM by chance
        ram[0x100:0x100 + len(code)] = ram[0x300:0x300 + len(code)] = code  # the ROM never names the second place
        with tempfile.TemporaryDirectory() as t:
            Path(t, "7.iwram.bin").write_bytes(ram)
            self.assertEqual(roms.copied(data, str(Path(t, "7"))), [(0x08001004, 0x03000100, len(code))])
        self.assertEqual(roms.copied(data), [])

    def test_tables_that_hold_distances(self):
        # Two tables of virtual functions, one after the other, as some C++ compilers write them: each number counts from the start of its table.
        code = b"".join(struct.pack("<HHHH", 0xB500, 0xF7FF, 0xFFFD, 0xBD00) for _ in range(4))  # these call themselves, so they are found anyway
        first = 0x200 + len(code)
        code += b"".join(struct.pack("<HHHH", 0x2000 + n, 0x3001, 0x4770, 0) for n in range(8))  # nobody calls these: mov r0,#n; add r0,#1; bx lr
        at = [first + 8 * n for n in range(8)]
        one, two = 0x800, 0x810
        table = lambda own, to: b"".join(struct.pack("<I", (t + 1 - own) & 0xFFFFFFFF) for t in to)
        data = bytearray(0x1000)
        data[0x200:0x200 + len(code)] = code
        data[0x300:0x308] = struct.pack("<II", 0x08000000 + one, 0x08000000 + two)
        data[one:one + 32] = table(one, at[:4]) + table(two, at[4:])
        data[0x900:0x920] = struct.pack("<8I", 1, 3, 5, 7, 0x41, 0x43, 0x45, 0x47)  # only numbers
        called = roms.arm_functions([("-", 0x08000000, bytes(data))], {"-": ["-"]})
        self.assertEqual({x[1] for x in roms._offset_tables(bytes(data), 0x08000000, called)}, {0x08000000 + t for t in at})

    def test_a_table_with_one_function_beside_another_table(self):
        # Legacy of Goku II has nine of these. The same number alone somewhere else is no table.
        code = b"".join(struct.pack("<HHHH", 0xB500, 0xF7FF, 0xFFFD, 0xBD00) for _ in range(3)) + struct.pack("<HHHH", 0x4770, 0, 0x4770, 0)
        data = bytearray(0x1000)
        data[0x200:0x200 + len(code)] = code
        at, table = [0x200, 0x208, 0x210], lambda own, to: b"".join(struct.pack("<I", (t + 1 - own) & 0xFFFFFFFF) for t in to)
        data[0x300:0x314] = struct.pack("<5I", 0x08000800, 0x0800080C, 0x08000810, 0x08000900, 0x08000904)
        data[0x800:0x810] = table(0x800, at) + table(0x80C, [0x218])
        data[0x900:0x904] = table(0x900, [0x21C])
        found = {x[1] for x in roms._offset_tables(bytes(data), 0x08000000, {("-", 0x08000000 + t, "T") for t in at})}
        self.assertIn(0x08000218, found)
        self.assertNotIn(0x0800021C, found)

    def test_a_function_of_a_table_after_a_loop_and_a_filler(self):
        # Three known functions, and one that starts after `b` to its own start and two empty bytes. What stands far before it looks like the load of a constant there.
        code = b"".join(struct.pack("<HHHH", 0xB500, 0xF7FF, 0xFFFD, 0xBD00) for _ in range(3)) + struct.pack("<HHHH", 0x4801, 0x46C0, 0xE7FC, 0) + struct.pack("<HHHH", 0x6881, 0x3101, 0x4770, 0)
        data = bytearray(0x1000)
        data[0x200:0x200 + len(code)] = code
        at = [0x200, 0x208, 0x210, 0x220]
        data[0x300:0x304] = struct.pack("<I", 0x08000800)
        data[0x800:0x810] = b"".join(struct.pack("<I", (t + 1 - 0x800) & 0xFFFFFFFF) for t in at)
        self.assertIn(0x08000220, {x[1] for x in roms._offset_tables(bytes(data), 0x08000000, {("-", 0x08000000 + t, "T") for t in at[:3]})})

    def test_adapters_of_classes_with_several_parents(self):
        data = bytearray(0x400)
        data[0x100:0x114] = struct.pack("<5I", 0xE59FC008, 0xE2400008, 0xE08FC00C, 0xE12FFF1C, 0x200 + 1 - 0x110)
        self.assertEqual(roms._adapters(bytes(data), 0x08000000), {("-", 0x08000100, "A"), ("-", 0x08000200, "T")})

    def test_a_constant_is_no_function(self):
        # ldr r0,[pc]; bx lr; then the constant, and behind it the next function. A stray number in the data has the address of the constant.
        call = struct.pack("<HHHH", 0xB500, 0xF7FF, 0xFFFD, 0xBD00)
        code = call * 5 + struct.pack("<HHI", 0x4800, 0x4770, 0x03001B90) + struct.pack("<HHHH", 0x2001, 0x4770, 0x2002, 0x4770)
        data = bytearray(0x1000)
        data[0x200:0x200 + len(code)] = code
        data[0x800:0x808] = struct.pack("<II", 0x0800022D, 0x08000235)
        found = {x[1] for x in roms.arm_functions([("-", 0x08000000, bytes(data))], {"-": ["-"]})}
        self.assertNotIn(0x0800022C, found)
        self.assertIn(0x08000234, found)

    def test_a_link_cable_program_runs_from_ram(self):
        words = struct.pack("<64I", *[0x02000080] * 64)
        self.assertEqual(roms.gba(words).base, 0x02000000)
        self.assertEqual(roms.gba(struct.pack("<64I", *[0x08000080] * 64)).base, 0x08000000)


class Recovering(unittest.TestCase):
    """With Ghidra. All ROMs are recovered first, two at a time."""
    @classmethod
    def setUpClass(cls):
        cls.t = tempfile.TemporaryDirectory()
        t = Path(cls.t.name)
        gba, cls.gba_names = link(t / "gba", 0x08000000, {"crt.s": CRT, "game.c": GAME})
        base = 0x02000000
        module = CRT + ".section .init\n.word list, list_end, copied, 0, 0, 0xAAAAAAAA, 0, 0xDEC00621, 0x2106C0DE\nlist: .word 0x01FF8000, 12, 0\nlist_end:\n"
        module += "copied: .word 0xE0800100, 0xE2800007, 0xE12FFF1E\n.space 0x800\n"  # add r0,r0,r0,lsl #2; add r0,#7; bx lr
        module = module.replace("ldr r1,=game_main", "ldr r3,=0x01FF8000\n mov lr,pc\n bx r3\n ldr r1,=game_main")
        main, cls.nds_names = link(t / "nds", base, {"crt.s": module, "game.c": GAME}, "arm946e-s", "thumbv5te-none-eabi")
        # the marker table must stay readable, so nothing after `keep` may hide it: keep everything up to its end
        keep = main.index(b"\x21\x06\xc0\xde") + 8
        body = pack(main, keep)
        body = body.replace(struct.pack("<I", 0xAAAAAAAA), struct.pack("<I", base + len(body)))
        ov = "typedef unsigned u; extern u call(u); u pad[2]; __attribute__((noinline)) u call(u a) { return a * %d + pad[0]; } u entry(u a) { return call(a) + call(a + 1); } u (*const t[])(u) = { entry, call }; const char zero[600] = {0};"
        o1, cls.o1 = link(t / "o1", 0x02100000, {"o.c": ov % 1001}, "arm946e-s", "thumbv5te-none-eabi")
        o2, cls.o2 = link(t / "o2", 0x02100000, {"o.c": ov % 2003}, "arm946e-s", "thumbv5te-none-eabi")
        p2 = pack(o2, 64)
        bank = bytes.fromhex("200480 60 A207 8612 60".replace(" ", "")).ljust(0x4000, b"\xff")
        files = {"cart.gba": gba, "card.nds": ds_rom(body, base, [(0x02100000, len(o1), o1, False), (0x02100000, len(o2), p2, True)]),
                 "plain.nes": nes_rom(nes_program(), 0), "banks.nes": nes_rom(bank + bank + nes_program(), 2), "cart.md": genesis_rom()}
        cls.where = {}
        def recover(item):
            (t / item[0]).write_bytes(item[1])
            cls.where[item[0]] = cards.decompile(t / item[0], t / ("out-" + item[0]))
            return item[0], (cls.where[item[0]] / "recovered.c").read_text("utf-8")
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            cls.text = dict(pool.map(recover, files.items()))
        cls.found = {n: functions(x) for n, x in cls.text.items()}

    @classmethod
    def tearDownClass(cls):
        cls.t.cleanup()

    def arm(self, file, names):
        for name in ("next_random", "add_score", "arm_mix", "leaf_a", "leaf_b", "leaf_c", "game_main"):
            self.assertIn(f"{names[name]:08x}", self.found[file], name)
        f = self.found[file]
        self.assertNotIn(f"{names['numbers'] + 4:08x}", f, "data")
        self.assertIn("0x41c64e6d", f[f"{names['next_random']:08x}"], "a constant is shown as its value")
        self.assertIn("99999", f[f"{names['add_score']:08x}"].replace("0x1869f", "99999"))
        self.assertIn("0x12345", f[f"{names['leaf_a']:08x}"])

    def test_gba(self):
        self.arm("cart.gba", self.gba_names)
        self.assertIn("REG_DISPCNT", self.found["cart.gba"][f"{self.gba_names['game_main']:08x}"])

    def test_every_function_of_a_gba_rom_can_be_written_without_a_model(self):
        known, program = rom_calls.functions(self.where["cart.gba"]), lift.load(self.where["cart.gba"])
        self.assertGreaterEqual(set(program.functions), set(known), "the exact instructions of every function are there")
        lift.answers(program, known)
        for f in known.values():
            self.assertRegex(lift.lift(program, f, known, lambda *_: None), r"m\.gives|m\.reach|loop", f["name"])

    def test_signs_are_marked(self):
        self.assertRegex(self.found["cart.gba"][f"{self.gba_names['add_score']:08x}"], r"- 0xa1 </\*u32\*/ 0x41", "the C alone does not show that this is compared without a sign")

    def test_ds(self):
        self.arm("card.nds", self.nds_names)
        self.assertIn("* 5 + 7", self.found["card.nds"]["01ff8000"], "code that is copied elsewhere at the start")
        for number, names, value in ((0, self.o1, "0x3e9"), (1, self.o2, "0x7d3")):
            for name in ("call", "entry"):
                self.assertIn(f"ov{number:03}::{names[name]:08x}", self.found["card.nds"])
            self.assertIn(value, self.found["card.nds"][f"ov{number:03}::{names['call']:08x}"])
        self.assertIn("was packed", self.text["card.nds"])

    def test_nes(self):
        for file in ("plain.nes", "banks.nes"):
            f = self.found[file]
            self.assertIn("PPUCTRL", f["c000"])
            self.assertRegex(f["c010"], r"\+ '.x05'")
            self.assertIn("nmi", f["c020"])
        for bank in ("bank00", "bank01"):
            self.assertIn("7", self.found["banks.nes"][bank + "::8004"])

    def test_genesis(self):
        f = self.found["cart.md"]
        self.assertIn("reset", f["00000200"])
        self.assertIn("0x1234", f["00000200"])
        self.assertRegex(f["00000220"], r"\+ 5")
        self.assertIn("irq6_vblank", f["00000240"])

    def test_the_result_can_be_cut_into_cards(self):
        with tempfile.TemporaryDirectory() as t:
            Path(t, "recovered.c").write_text(self.text["card.nds"], "utf-8")
            made = cards.make_cards(Path(t), recovered=True)
            names = {n for c in made for n in c["defines"]}
            self.assertGreaterEqual(len(names), 10)
            self.assertEqual(len([n for n in names if "02100000" in n]), 2, names)


if __name__ == "__main__":
    unittest.main()
