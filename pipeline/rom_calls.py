"""Compare the port of a program that only exists as a GBA ROM with the ROM itself, function by function.

`rom_engine/record.c` runs each function of the ROM with many inputs and writes down what it does. The test replays that on the Rust port, which keeps
every value at the address where the original has it: `rom_files/gba.rs`."""
import functools
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import common, leash, lift, roms

ENGINE = common.ROOT / "rom_engine"
PIECE = 12  # functions that one recorder does, one after the other
RUNS = 4000  # sets of inputs that are tried for each function. The useful ones are kept.
BIOS = {0: "SoftReset", 1: "RegisterRamReset", 2: "Halt", 3: "Stop", 4: "IntrWait", 5: "VBlankIntrWait", 6: "Div", 7: "DivArm", 8: "Sqrt", 9: "ArcTan", 10: "ArcTan2", 11: "CpuSet",
        12: "CpuFastSet", 14: "BgAffineSet", 15: "ObjAffineSet", 16: "BitUnPack", 17: "LZ77UnCompWram", 18: "LZ77UnCompVram", 19: "HuffUnComp", 20: "RLUnCompWram", 21: "RLUnCompVram"}

SYSTEM = """You translate functions of a GBA game to Rust. There is no source code: the C comes from a decompiler. Each Rust function is then run next to the ROM with many inputs, and every byte must be the same.

How the Rust project works:
- `m` is the console. Its memory has the same addresses as the original, and an address is a plain u32. There are no pointers, no structs and no unsafe code.
- Read with m.u8(a), m.i8(a), m.u16(a), m.i16(a), m.u32(a), m.i32(a). Write with m.set8(a, v), m.set16(a, v), m.set32(a, v). They take any whole number as address and as value.
- The type in the C says how many bytes: char, byte, bool, undefined1 are 1. short, ushort, undefined2 are 2. int, uint, undefined4 and every pointer are 4.
- DAT_03001234 is the value AT the address 0x03001234: read m.u32(0x03001234), or u8 or u16 when the C uses it as such. &DAT_03001234 is the number 0x03001234.
- The comment "Memory" above the C has the address and the size of each name. Take them from there: for a DAT_ of 2 bytes, DAT_ is m.u16(address) and (&DAT_)[n] is m.u16(address + n * 2).
- PTR_DAT_08001234 is the value at 0x08001234, which is an address: m.u32(0x08001234). _DAT_ and UNK_ are the same as DAT_.
- A text in the C is its address: FUN_08000a10("abc") is m.FUN_08000a10(0x0800a5e4) when Memory says that "abc" is 0x0800a5e4.
- Adding to a pointer in C moves it by whole items. With `ushort *p`, p + 3 and p[3] are at the address p + 6. With `int *p`, p[3] is at p + 12. After a cast to int, (int)p + 3 is p + 3.
- A cast comes after the addition and does not change the step: *(short *)(&DAT_03000040 + n), where DAT_03000040 has 1 byte, is m.i16(0x03000040 + n), without n * 2.
- A signed value from memory needs m.i8 or m.i16: (int)*(short *)(p + 4) is m.i16(p + 4) as i32.
- Call the other functions on m, as listed: m.FUN_08001234(a, b). Their arguments are u32: write x as u32. Put a call that is inside other arguments in a variable first: let t = m.FUN_a(1); m.FUN_b(t);
- (*(code *)p)(a, b) calls the function at an address: m.call(p, &[a, b]) as u32. The address of a function is its number: 0x08001235 for FUN_08001234, one more when it is Thumb code, and as the C shows it.
- func_0x08001234(a, b) is a function that the decompiler did not recognise: m.call(0x08001234u32, &[a, b]) as u32.
- software_interrupt(11) calls the console's BIOS: m.bios(11, &[param_1, param_2, param_3]). It gives the registers r0, r1, r3 as a list: let r = m.bios(6, &[a, b])[0];
- A local variable whose address is taken (&local_10), or a local list, needs an address: let local_10 = m.local(4); with its size in bytes. Then use m.u32(local_10) and m.set32(local_10, v). All other local variables are normal Rust variables.
- Locals that lie side by side and are used as one block (&local_20 with 12 bytes) are one m.local(12): local_1c is then at local_20 + 4.

What C does and Rust does not:
- +, - and * wrap here without an error, on every type. Shifts do not: write shl(v, n), lsr(v, n) (unsigned) or asr(v, n) (signed) when n is a variable.
- `>>` on an int keeps the sign: (x as i32) >> 3. On a uint it does not.
- char, short and byte become int BEFORE any calculation or comparison: (m.u8(a) as i32) - 5 can be negative. When one side is uint, both are.
- A mark after <, >, <=, >=, >>, / or % says how the console takes both sides: a - 5 < /*u32*/ 9 is (a - 5) as u32 < 9 also when the C types say something else, and /*i32*/ is with `as i32`.
- (short)x cuts and then extends the sign: x as i16 as i32. (uint)(ushort)x is x as u16 as u32. (uint)(byte)x is x as u8 as u32.
- The decompiler often guesses the sign of an argument in a call wrongly: when a test shows 0xfffd where you give 0xfffffffd for (short)x, write x as u16 as u32.
- Both sides of an operator need the same type in Rust. Use u32 for most variables and cast to i32 only for signed comparisons, divisions and shifts.
- CONCAT44(a, b) is concat44(a, b), and so on for concat22 and concat11. x._0_2_ is x & 0xFFFF, x._2_2_ is x >> 16.
- in_lr is a constant: the return address. Use it by this name.
- An argument cannot be changed in Rust. Begin with `let mut param_1 = param_1;` when the C changes it.
- p++ gives the OLD p and then moves it. A Rust match never falls through to the next case. An `if` always needs { }. There is no ++, no goto: use loop, break, continue and labels ('a: loop).
- `do { ... } while (x);` is loop { ...; if !(x) { break; } }
- `if (x)` for a number is if x != 0.

An example. The C:
/* Memory:
   &DAT_03000010 is 0x03000010. DAT_03000010 is a char: 1 byte, (&DAT_03000010)[n] and &DAT_03000010 + n are at 0x03000010 + n
   &PTR_FUN_08009000 is 0x08009000. PTR_FUN_08009000 is a pointer: 4 bytes, (&PTR_FUN_08009000)[n] and &PTR_FUN_08009000 + n are at 0x08009000 + n * 4
   &_DAT_03000014 is 0x03000014. _DAT_03000014 is a undefined4: 4 bytes, (&_DAT_03000014)[n] and &_DAT_03000014 + n are at 0x03000014 + n * 4 */
int FUN_08000f00(int param_1,ushort *param_2,undefined4 param_3)
{
  short sVar1;
  uint uVar2;
  undefined4 local_10;

  local_10 = param_3;
  if (DAT_03000010 == '\\0') {
    return -1;
  }
  uVar2 = 0;
  do {
    sVar1 = *(short *)(param_1 + uVar2 * 2);
    if (sVar1 < 0) {
      param_2[uVar2] = param_2[uVar2] + 1;
    }
    uVar2 = uVar2 + 1;
  } while (uVar2 < 4);
  FUN_08000a10(&local_10,uVar2 & 0xff);
  (*(code *)PTR_FUN_08009000)(param_2 + 4);
  _DAT_03000014 = local_10;
  return (int)sVar1;
}
The Rust:
pub fn FUN_08000f00(m: &mut Gba, param_1: u32, param_2: u32, param_3: u32) -> u32 {
    let mut sVar1: i16;
    let mut uVar2: u32;
    let local_10 = m.local(4);
    m.set32(local_10, param_3);
    if m.u8(0x03000010) == 0 {
        return -1i32 as u32;
    }
    uVar2 = 0;
    loop {
        sVar1 = m.i16(param_1 + uVar2 * 2);
        if sVar1 < 0 {
            m.set16(param_2 + uVar2 * 2, m.u16(param_2 + uVar2 * 2) + 1);
        }
        uVar2 = uVar2 + 1;
        if !(uVar2 < 4) {
            break;
        }
    }
    m.FUN_08000a10(local_10, uVar2 & 0xff);
    m.call(m.u32(0x08009000), &[param_2 + 8]);
    m.set32(0x03000014, m.u32(local_10));
    sVar1 as i32 as u32
}

Rules for the answer:
- Translate exactly the C you see, line by line, in the same order. Every read, write and call must stay, also writes that look useless.
- Keep the first line of each function exactly as given.
- Never copy a number from a test message: the inputs are random.
- Answer with one ```rust block with the complete functions you were asked for, and nothing else. No `use` lines, no explanation, no tests."""


def engine() -> Path:
    """The recorder, compiled for this PC. It is made again only when its source changes."""
    from pipeline import cards, compare
    processor = common.HEADLESS / "gba/mgba"
    code = [ENGINE / "record.c", *(processor / "src/arm" / n for n in ("arm.c", "isa-arm.c", "isa-thumb.c"))]
    if missing := [x for x in code if not x.is_file()]:
        raise ValueError(f"{missing[0]} is missing. The recorder needs the source of the GBA emulator in {processor.parent}: python {processor.parent / 'build.py'}")
    program = common.OUTPUT / "engines" / f"record-{hashlib.sha256(b''.join(x.read_bytes() for x in code)).hexdigest()[:12]}.exe"
    if not program.is_file():
        program.parent.mkdir(parents=True, exist_ok=True)
        clang, headers = common.clang(), cards._c_headers()
        half = program.with_suffix(f".{os.getpid()}.tmp.exe")
        with tempfile.TemporaryDirectory(prefix="rom2rust-engine-") as tmp:
            build = [clang, "--target=x86_64-pc-windows-msvc", "-O2", "-w", "-D_CRT_SECURE_NO_WARNINGS", "-DNOMINMAX", "-DWIN32_LEAN_AND_MEAN", "-DM_CORE_GBA",
                     "-I", processor / "include", "-I", processor / "src", *compare._windows(headers), "-c", *code]
            link = [x for x in compare._linker(headers) if x != "/DLL"]
            for cmd in (build, [*link, *(Path(tmp, x.stem + ".o") for x in code), "libcmt.lib", "/SUBSYSTEM:CONSOLE", f"/OUT:{half}"]):
                done = leash.output(cmd, tmp, 300)
                if done.returncode:
                    raise RuntimeError("The recorder for GBA functions does not compile:\n" + done.stdout[-1500:])
        try:
            os.replace(half, program)
        except PermissionError:  # another run made it at the same time, and uses it already
            if not program.is_file():
                raise
            half.unlink(missing_ok=True)
        for old in program.parent.glob("record-*.exe"):
            try:  # another run may be tidying up as well
                if old != program and time.time() - old.stat().st_mtime > 600:
                    old.unlink()
            except OSError:
                pass
    return program


_TOKEN = re.compile(r"""/\*.*?\*/|\s+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])+'|<<=|>>=|<<|>>|&&|\|\||->|\+\+|--|[-+*/%&|^<>=!]=|\w+|.""", re.S)
_TIES = {"*": 1, "/": 1, "%": 1, "+": 2, "-": 2, "<<": 3, ">>": 3, "&": 4, "^": 5, "|": 6}  # which operation goes first


def brackets(c: str) -> str:
    """Brackets around a calculation inside a shift, &, ^ or |. The C is right without them, but a + b >> 3 is easily read as a + (b >> 3)."""
    start = c.find("{")
    t = _TOKEN.findall(c[start:]) if start >= 0 else []
    space = lambda x: x.isspace() or x.startswith("/*")
    # The operations between two values. A * or & or - in front of a value is something else.
    ties, before = [0] * len(t), ""
    for i, x in enumerate(t):
        if space(x):
            continue
        if x in _TIES and (before in (")", "]") or before[:1].isalnum() or before[:1] in ("_", "'", '"')) and before not in ("return", "case") and not _cast(t, i, before):
            ties[i] = _TIES[x]
        before = x
    opened, closed = [0] * len(t), [0] * len(t)
    for i, tie in enumerate(ties):
        if tie < 3:
            continue
        for step in (-1, 1):
            k, depth, inner, last = i + step, 0, False, i
            while 0 <= k < len(t):
                x = t[k]
                if x in "([{" if step > 0 else x in ")]}":
                    depth += 1
                elif x in ")]}" if step > 0 else x in "([{":
                    if not depth:
                        break
                    depth -= 1
                elif not depth and (ties[k] >= tie or not ties[k] and (x in (",", ";", "?", ":", "=", "<", ">", "&&", "||", "return") or len(x) > 1 and x[-1] == "=" and x[0] in "<>=!+-*/%&|^")):
                    break
                elif not depth and ties[k] > 1:
                    inner = True
                if not space(x):
                    last = k
                k += step
            if inner:
                a, b = (last, _last(t, i, -1, space)) if step < 0 else (_last(t, i, 1, space), last)
                opened[a] += 1
                closed[b] += 1
    return c[:start] + "".join("(" * a + x + ")" * b for a, x, b in zip(opened, t, closed)) if t else c


def _last(t: list[str], i: int, step: int, space) -> int:
    """The next word on this side."""
    i += step
    while space(t[i]):
        i += step
    return i


def _cast(t: list[str], i: int, before: str) -> bool:
    """Is the bracket in front of this * & or - only a type, as in (short *)&x or (int)-x?"""
    if before != ")":
        return False
    k = i - 1
    while t[k] != ")":
        k -= 1
    words = []
    while k > 0 and t[k - 1] != "(":
        k -= 1
        if t[k] in ")]":
            return False
        words.append(t[k])
    text = "".join(reversed(words)).strip()
    return bool(re.fullmatch(r"(?:u?(?:int|short|long|char)|byte|bool|undefined\d?|code|longlong|ulonglong|sbyte|word|dword|float|double)(?:\s*\*)*", text))


def tidy(c: str, result: int) -> tuple[str, int]:
    """GBA functions return with pop {r1}; bx r1. Ghidra takes the return address in that register for a part of the result. Returns the corrected C and the size of the result."""
    if not re.search(r"\bin_lr\b", c):
        return c, result
    gives = [re.sub(r"\s+", "", x) for x in re.findall(r"\breturn\b([^;]*);", re.sub(r"/\*.*?\*/", "", c, flags=re.S))]
    if gives and all(x == "in_lr" for x in gives):
        c, result = re.sub(r"\breturn\s+in_lr;", "return;", re.sub(r"^\w+(?:\s*\*)?(?=\s*\w+\s*\()", "void", c, count=1, flags=re.M)), 0
    elif result == 8 and gives and all(x.startswith("CONCAT44(in_lr,") for x in gives):
        c, result = re.sub(r"\breturn\s+CONCAT44\(in_lr,(.*?)\);", r"return \1;", re.sub(r"^\w+(?=\s*\w+\s*\()", "undefined4", c, count=1, flags=re.M), flags=re.S), 4
    if len(re.findall(r"\bin_lr\b", c)) == 1:  # only its declaration is left
        c = re.sub(r"^\s*\w+ in_lr;\n", "", c, flags=re.M)
    return c, result


def recovered(text: str) -> dict[int, str]:
    """The pseudo-C of each function, by address."""
    parts = re.split(r"^// address (?:\w+:+)?([0-9a-f]+), \d+ bytes\n", text, flags=re.M)
    return {int(a, 16): c.strip() for a, c in zip(parts[1::2], parts[2::2])}


def functions(folder: Path) -> dict[int, dict]:
    """What is known of every function of the ROM, by address. `folder` has the files that Ghidra wrote."""
    read = _functions(folder, tuple((folder / x).stat().st_mtime_ns for x in ("recovered.c", "functions.tsv", "memory.tsv")))
    return {a: f | {"arguments": list(f["arguments"])} for a, f in read.items()}  # _reveal adds to them


@functools.lru_cache(2)
def _functions(folder: Path, changed: tuple) -> dict[int, dict]:
    """Reading these files takes seconds, and every card asks for them several times."""
    c, out = recovered((folder / "recovered.c").read_text("utf-8")), {}
    for row in (folder / "functions.tsv").read_text("utf-8").splitlines():
        name, at, mode, ranges, arguments, result = row.split("\t")
        address = int(at.split(":")[-1], 16)
        text, size = tidy(re.sub(r"\bthunk_(?=\w)", "", c.get(address, "")), int(result))  # a bridge between Thumb and ARM code is no function of its own
        # An argument of 8 bytes is in two registers. The lower number has the lower half.
        parts = [sorted((x for x in p.split("+") if x), key=lambda x: (x[0] == "s", int(re.match(r"[rs](\d+)", x)[1]) if re.match(r"[rs]\d+:", x) else 99)) for p in arguments.split(",")] if arguments != "-" else []
        out[address] = {"name": name, "address": address, "thumb": mode == "T", "ranges": ranges, "arguments": parts, "result": size, "c": brackets(text), "memory": []}
    for row in (folder / "memory.tsv").read_text("utf-8").splitlines():
        at, name, place, size, kind = row.split("\t")
        if (f := out.get(int(at.split(":")[-1], 16))) and (name in f["c"] if name[0] == '"' else re.search(rf"\b{re.escape(name)}\b", f["c"])):
            f["memory"].append((name, int(place.split(":")[-1], 16), int(size), kind))
    # The decompiler takes a function for void when it only passes on what another one returned. Its callers know better.
    used = {x for f in out.values() for x in re.findall(r"(?:[=(),+\-*/%&|^<>!~?]|\breturn)\s*(\w+)\(", re.sub(r"/\*.*?\*/", "", f["c"], flags=re.S))}
    for f in out.values():
        if not f["result"] and f["name"] in used and (m := re.search(r"^void(?=\s+\w+\s*\()", f["c"], re.M)):
            f["result"] = 4
            f["c"] = "/* The decompiler takes it for void, but callers use its result: what register r0 has at the end. Usually that is what a function called here has returned. */\n" + f["c"][:m.start()] + "undefined4" + f["c"][m.end():]
    return dict(sorted(out.items()))


def _odd(f: dict) -> str:
    """Why this function cannot be called by itself, or nothing."""
    slots = [x for p in f["arguments"] for x in p]
    if any(not re.match(r"(r([0-9]|1[0-2])|s\d+):[1-4]\*?$", x) for x in slots) or len(slots) > 20 or any(int(x[1:x.index(":")]) > 60 for x in slots if x[0] == "s"):
        return "it takes its arguments in a way that the recorder does not know"
    return ""


RECORDER = 5  # raise this when record.c can run functions that it could not run before: the ROM cards that were set aside for that get another turn


def _line(f: dict, wanted: bool) -> str:
    slots = [x for p in f["arguments"] for x in p] if not _odd(f) else []
    return f"{f['address']:08x}\t{'T' if f['thumb'] else 'A'}\t{int(wanted)}\t{re.sub(r'[^0-9a-f,-]', '', f['ranges'])}\t{','.join(slots) or '-'}\t{f['result']}\t{_bits(f.get('gives', ())):x}\t{_bits(f.get('takes', ())):x}\n"


def _bits(names) -> int:
    return sum(1 << int(x[1:]) for x in names if x[0] == "r")


def record(rom: Path, base: int, known: dict[int, dict], wanted: list[int], out: Path, snapshot: str = "", runs: int = RUNS, over=lambda: False) -> dict[int, dict]:
    """Run these functions and write a file of records for each. Several at a time, in their own processes."""
    program = engine()
    pieces = [wanted[k::-(-len(wanted) // PIECE)] for k in range(-(-len(wanted) // PIECE))]  # small ones: a few slow functions must not hold up a whole round
    if len(wanted) < PIECE * 8:
        pieces = [x for k in range(8) if (x := wanted[k::8])]
    copies = [f"{a:x},{b:x},{n:x}" for a, b, n in roms.copied(rom.read_bytes(), snapshot)] if base == 0x08000000 else []

    def attempt(mine: list[int], name: str) -> list[str]:
        """When the recorder itself crashes, only the function that did it is lost."""
        some, listed = set(mine), out / f"functions{name}.tsv"
        listed.write_text("".join(_line(f, a in some) for a, f in known.items()), "utf-8")
        try:  # each function stops by itself after 4 + 3 seconds a turn, and most need a fraction of one
            p = leash.run([str(program), str(rom), f"{base:08x}", str(listed), str(out), str(runs), *([snapshot or "-", *copies] if snapshot or copies else [])], stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf8", errors="replace", timeout=60 + 8 * len(mine))
        except subprocess.TimeoutExpired:  # it hangs: just as with a crash, only one function pays for that
            p = subprocess.CompletedProcess([], 0xC0000000, "", "")
        if not p.returncode:
            return p.stdout.splitlines()
        if p.returncode & 0xFFFFFFFF < 0xC0000000:  # it said why, and that counts for all of them
            raise RuntimeError(f"The recorder stopped ({p.returncode}): {p.stderr.strip()[-600:]}")
        if len(mine) == 1:
            return [f"{mine[0]:08x}\t0\t0\t0\t0\t0,0,0,0,0,1\t0\t0\t\t00000000 00000000"]
        half = len(mine) // 2
        return attempt(mine[:half], name + "a") + attempt(mine[half:], name + "b")

    def part(k: int) -> list[str]:
        return [] if over() else attempt(pieces[k], str(k))
    with ThreadPoolExecutor(max(1, min(len(pieces), (os.cpu_count() or 4) // 2))) as pool:
        rows = [x.split("\t") for some in pool.map(part, range(len(pieces))) for x in some]
    names = ("fine", "fault", "endless", "lost", "big", "crash")
    return {int(x[0], 16): {"cases": int(x[1]), "reached": int(x[2]), "all": int(x[3]), "ends": dict(zip(names, map(int, x[5].split(",")))), "unstable": int(x[6]), "why": int(x[7], 16), "left": x[8], "stuck": x[9], "full": x[10] if len(x) > 10 else ""} for x in rows}


def _failed(f: dict, r: dict) -> str:
    """Why there are no records of a function."""
    ends, (at, fault) = r["ends"], r["stuck"].split(" ")
    if r["unstable"]:
        return "it reads registers or stack that nobody gave it, so it belongs to another function or was written in assembly"
    if ends.get("crash"):
        return "the recorder itself stopped while it ran this function"
    worst = max(("fault", "endless", "lost", "big"), key=ends.get)
    return {"fault": f"no input was found that it can run with: at {at} it uses the address 0x{fault}, where there is no memory", "endless": "it never ends by itself: it waits for something, or runs the whole program",
            "lost": f"it jumps out of its own code near {at}", "big": f"it needs more than the recorder has room for: {r.get('full') or 'memory'}"}[worst]


def _signature(f: dict) -> tuple[str, str]:
    """The arguments with their types, and the result."""
    return "".join(f", param_{i}: {'u64' if len(p) == 2 else 'u32'}" for i, p in enumerate(f["arguments"], 1)), "" if not f["result"] else " -> u64" if f["result"] > 4 else " -> u32"


def _words(f: dict) -> str:
    return ", ".join(f"param_{i} as u32, (param_{i} >> 32) as u32" if len(p) == 2 else f"param_{i}" for i, p in enumerate(f["arguments"], 1))


def calls_file(known: dict[int, dict], ported: dict[int, str]) -> str:
    """rom_calls.rs: a method of Gba for each function of the ROM, and where the finished ports are."""
    out = ["//! Every function of the ROM. Written by the pipeline, do not change it.", "#![allow(non_snake_case, unused, clippy::all)]", "use crate::gba::{Gba, Ported};", "", "impl Gba {"]
    for f in known.values():
        if not _odd(f):
            given, gives = _signature(f)
            end = "" if gives.endswith("u64") else " as u32" if gives else ";"
            out.append(f"    pub fn {f['name']}(&mut self{given}){gives} {{ self.call(0x{f['address']:08x}u32, &[{_words(f)}]){end} }}")
    out += ["}", "", "/// The port of the function at this address.", "pub fn ported(address: u32) -> Option<Ported> {", "    Some(match address {"]
    for a, module in sorted(ported.items()):
        out.append(f"        0x{a:08x} => |m, a| {_run(known[a], module)},")
    out += ["        _ => return None,", "    })", "}", "", "/// The arguments of the function at this address: on the stack or in a register, which one, how many bytes.", "pub fn takes(address: u32) -> &'static [(bool, u8, u8)] {", "    match address {"]
    lists = {}
    for f in known.values():
        if not _odd(f):
            slots = [re.match(r"([rs])(\d+):(\d)", x) for p in f["arguments"] for x in p]
            lists.setdefault(", ".join(f"({str(x[1] == 's').lower()}, {x[2]}, {x[3]})" for x in slots), []).append(f"0x{f['address']:08x}")
    usual = "(false, 0, 4), (false, 1, 4), (false, 2, 4), (false, 3, 4)"
    out += [f"        {' | '.join(at)} => &[{x}]," for x, at in lists.items() if x != usual]
    return "\n".join([*out, f"        _ => &[{usual}],", "    }", "}", ""])


def _run(f: dict, module: str, test: bool = False) -> str:
    """Call the port with its arguments from a list of 32-bit values."""
    k, given = 0, []
    for p in f["arguments"]:
        given.append(f"a[{k}] as u64 | (a[{k + 1}] as u64) << 32" if len(p) == 2 else f"a[{k}]")
        k += len(p)
    call = f"crate::{module}::{f['name']}(m{''.join(', ' + x for x in given)})"
    kept = "".join(f"m.kept[{x[1:]}] = a[{k + i}]; " for i, x in enumerate(_takes(f))) if test else ""
    return f"{{ {kept}{call} as u64 }}" if f["result"] and kept else f"{call} as u64" if f["result"] else f"{{ {kept}{call}; 0 }}"


def _takes(f: dict) -> list[str]:
    """Registers from r4 on that this function takes something in: only code that was written by hand does. In the order of the recorder."""
    return sorted(f.get("takes", ()), key=lambda x: int(x[1:]))[:20 - sum(map(len, f["arguments"]))]


def _memory(f: dict) -> str:
    """The addresses and sizes behind the names in the pseudo-C."""
    name = lambda x: x[0] if x[0][0] == '"' else "&" + x[0]
    rows = [f"   {name(x)} is 0x{x[1]:08x}" + ("" if x[0][0] == '"' else f". {x[0]} is a {x[3]}: {x[2]} byte{'s' * (x[2] > 1)}, (&{x[0]})[n] and &{x[0]} + n are at 0x{x[1]:08x} + n{f' * {x[2]}' if x[2] > 1 else ''}") for x in f["memory"]]
    return "/* Memory:\n" + "\n".join(rows) + " */\n" if rows else ""


def stub(cid: str, mine: list[dict], known: dict[int, dict]) -> str:
    """The file that is to be filled in: the functions of this card with their pseudo-C, and what they call."""
    text = "\n".join(f["c"] for f in mine)
    names = {f["name"]: f for f in known.values()}
    used = [names[w] for w in dict.fromkeys(re.findall(r"\b\w+\b", text)) if w in names and not _odd(names[w])]
    rows = [f"//! {cid}: ported from the ROM. Fill in the functions, nothing else. The guide is in GUIDE.md.",
            "#![allow(non_snake_case, non_upper_case_globals, unused, clippy::all)]", "use crate::gba::*;", "// Functions of the ROM. Call them on m:"]
    for f in used:
        given, gives = _signature(f)
        rows.append(f"//   {f['name']} is m.{f['name']}({given[2:]}){gives}")
    for f in mine:
        given, gives = _signature(f)
        f = f | {"c": _memory(f) + f["c"]}
        rows += ["", f"// address {f['address']:08x}", *("// " + x if x else "//" for x in f["c"].split("\n")), f"pub fn {f['name']}(m: &mut Gba{given}){gives} {{", f'    todo!("port {f["name"]}")', "}"]
    return "\n".join(rows) + "\n"


def rust_test(name: str, crate: str, module: str, rom: Path, base: int, mine: list[dict], done: dict[int, dict]) -> str:
    rows = ["// Compares the ports of this card with what the ROM did. Written by the pipeline, do not change it.", "#![allow(non_snake_case)]", f"use ::{crate}::{{gba::Check, {module} as this_card, rom_calls::ported}};", "",
            "fn check() -> Check {", f'    Check::new({json.dumps(rom.as_posix(), ensure_ascii=False)}, 0x{base:08x}, concat!(env!("CARGO_MANIFEST_DIR"), "/original/{name}.rec"), ported)', "}"]
    for f in mine:
        r = done[f["address"]]
        rows += ["", f"/// {r['cases']} sets of inputs reach {100 * r['reached'] // max(1, r['all'])}% of it.", "#[test]", f"fn {f['name']}() {{",
                 f"    check().run(\"{f['name']}\", 0x{f['address']:08x}, {f['result']}, |m, a| {_run(f, 'this_card', True).replace('crate::', '')});", "}"]
    return "\n".join(rows) + "\n"


def from_rom(data: dict, c: dict) -> bool:
    """Cards of a GBA ROM can be compared with the ROM itself."""
    return bool(c.get("recovered")) and Path(data["source"]).suffix.lower() in (".gba", ".agb") and Path(data["root"], "memory.tsv").is_file()


def _whole(dest: Path, data: dict) -> tuple:
    """What all cards of a ROM share: (its functions, the ROM, where it lies in memory, the snapshot, the exact instructions)."""
    known = functions(Path(data["root"]))
    rom, base = Path(data["source"]).resolve(strict=True), roms.gba(Path(data["source"]).read_bytes()).base
    snapshots = sorted((dest / "snapshot").glob("*.ewram.bin"))
    snapshot = str(snapshots[-1])[:-10] if snapshots else ""
    program = _exact(Path(data["root"]))
    if "hidden" not in data:
        found = {str(a): bits for a, bits in lift.overlooked(program, known).items()} if program else {}
        for a, bits in found.items():
            _reveal(known[int(a)], bits)
        for a, bits in _survey(rom, base, known, snapshot).items():
            found[a] = found.get(a, 0) | bits
        data["hidden"] = found
    for a, bits in data["hidden"].items():
        _reveal(known[int(a)], bits)
    if program:
        if "answers" not in data:
            data["answers"] = {str(a): x for a, x in lift.answers(program, known).items()}
        program.tells = {int(a): set(x) for a, x in data["answers"].items()}
        for a, x in program.tells.items():
            known[a]["gives"] = sorted(x)
        for a, x in program.leaves.items():  # also when it left them as they were: a caller that is written by hand looks at them
            if a in known:
                known[a]["gives"] = sorted({*known[a].get("gives", ()), *x})
        for a, x in program.wants.items():
            if a in known and not any(s[0] == "s" for p in known[a]["arguments"] for s in p):
                known[a]["takes"] = sorted(x)
    return known, rom, base, snapshot, program


def build(dest: Path, data: dict, c: dict, project: Path, kept: Path, name: str, module: str) -> dict:
    """Make the records, the test and the stub of one card in `kept`. Returns {"compared", "not_compared", ...}."""
    whole = known, rom, base, snapshot, _ = _whole(dest, data)
    with tempfile.TemporaryDirectory(prefix="rom2rust-records-") as tmp:
        todo = [f["address"] for f in known.values() if f["name"] in set(c["defines"]) and not _odd(f)]
        return _write(c, project, kept, name, module, whole, record(rom, base, known, todo, Path(tmp), snapshot) if todo else {}, Path(tmp))


def several(dest: Path, data: dict, todo: list[dict], project: Path, over=lambda: False) -> dict[str, dict]:
    """The same for many cards: the recorders get the functions of all of them at once, so the processor is never idle between two cards. Nothing in the project changes."""
    from pipeline import cards
    whole = known, rom, base, snapshot, _ = _whole(dest, data)
    names, made = {n for c in todo for n in c["defines"]}, {}
    with tempfile.TemporaryDirectory(prefix="rom2rust-records-") as tmp:
        done = record(rom, base, known, [a for a, f in known.items() if f["name"] in names and not _odd(f)], Path(tmp), snapshot, over=over)
        for c in todo:
            if over():
                break
            kept, name = dest.resolve() / cards.DATA / "compare" / c["id"], cards._test_name(c["id"])
            kept.mkdir(parents=True, exist_ok=True)
            try:
                made[c["id"]] = _write(c, project, kept, name, "port_" + re.sub(r"\W", "_", c["id"]), whole, done, Path(tmp)) | {"whole": {x: data[x] for x in ("hidden", "answers") if x in data}}
            except (RuntimeError, OSError, KeyError) as e:  # on its own it says what is wrong
                print(f"{c['id']}: {type(e).__name__}: {e}", file=sys.stderr)
    return made


def _write(c: dict, project: Path, kept: Path, name: str, module: str, whole: tuple, done: dict[int, dict], records: Path) -> dict:
    """The files of one card, from the records of its functions."""
    from pipeline import compare
    known, rom, base, _, program = whole
    mine = [f for f in known.values() if f["name"] in set(c["defines"])]
    apart = {f["name"]: odd for f in mine if (odd := _odd(f))}
    good = [f for f in mine if f["name"] not in apart and done[f["address"]]["cases"]]
    apart |= {f["name"]: _failed(f, done[f["address"]]) for f in mine if f["name"] not in apart and f not in good}
    body = b"".join(struct.pack("<II", f["address"], len(x)) + x for f in good for x in [(records / f"{f['address']:08x}.rec").read_bytes()])
    if good:
        crate = re.search(r'^\s*name\s*=\s*"([^"]+)"', (project / "Cargo.toml").read_text("utf-8"), re.M)[1].replace("-", "_")
        (kept / (name + ".rec")).write_bytes(body)
        (kept / (name + ".rs")).write_text(rust_test(name, crate, module, rom, base, good, done), "utf-8", newline="\n")
        (kept / "stub.rs").write_text(stub(c["id"], mine, known), "utf-8", newline="\n")
        (kept / "code.json").write_text(json.dumps({f["name"]: [f["address"], _memory(f) + f["c"], "rom"] for f in mine}), "utf-8")
        (kept / "drafts.json").write_text(json.dumps(drafts(program, mine, known, lift.reader(rom.read_bytes(), base)), indent=1), "utf-8")
    reached = [done[f["address"]] for f in good]
    return {"compared": [f["name"] for f in good], "not_compared": apart, "must": {}, "exports": {f["name"]: f["name"] for f in good}, "kit": compare.KIT, "ask": compare.ASK, "rom": True, "addresses": [f["address"] for f in good],
            "coverage": 100 * sum(r["reached"] for r in reached) // max(1, sum(r["all"] for r in reached)) if good else None,
            "low": {f["name"]: 100 * done[f["address"]]["reached"] // max(1, done[f["address"]]["all"]) for f in good if done[f["address"]]["reached"] < .9 * done[f["address"]]["all"]}}


@functools.lru_cache(1)
def _loaded(folder: Path, changed: float) -> "lift.Program | None":
    try:
        return lift.load(folder)
    except lift.Unsupported as e:  # a processor that the writer does not know: a model writes the ports
        print(f"No code can be written without a model: {e}", file=sys.stderr)
        return None


def _exact(folder: Path) -> "lift.Program | None":
    """The exact meaning of every instruction. A split by an older pipeline has none."""
    file = folder / "pcode.tsv"
    return _loaded(folder, file.stat().st_mtime) if file.is_file() else None


def drafts(program, mine: list[dict], known: dict[int, dict], constants) -> dict:
    """The Rust that the pipeline writes itself, for the runner, and why it cannot write the others."""
    written, why = {}, {}
    for f in mine if program else []:
        try:
            written[f["name"]] = lift.lift(program, f, known, constants)
        except lift.Unsupported as e:
            why[f["name"]] = str(e)
    return {"written": written, "why": why}


def shared_files(project: Path) -> None:
    """The console's memory, and the same guide as the local models get, for whoever ports a card by hand. Only what changed is written: cargo goes by the time of a file."""
    guide = "# How to port a function of the ROM\n\n" + SYSTEM[SYSTEM.index("How the Rust project works:"):SYSTEM.index("\n- Answer with one")] + "\n"
    for file, text in ((project / "src/gba.rs", (common.ROOT / "rom_files/gba.rs").read_bytes()), (project / "src/GUIDE.md", guide.encode())):
        if not file.is_file() or file.read_bytes() != text:
            file.write_bytes(text)


def _survey(rom: Path, base: int, known: dict[int, dict], snapshot: str) -> dict[str, int]:
    """Registers that functions read although the pseudo-C does not say so. r0 to r3 are arguments that the decompiler overlooked.
    This is done once, for the whole ROM and before the first card: other cards call these functions, so their arguments must not change later."""
    found, todo = {}, [a for a, f in known.items() if not _odd(f)]
    with tempfile.TemporaryDirectory(prefix="rom2rust-records-") as tmp:
        for _ in range(3):
            got = record(rom, base, known, todo, Path(tmp), snapshot, 300) if todo else {}
            todo = [a for a, r in got.items() if not r["cases"] and r["unstable"] and r["why"] and not r["why"] & ~15]
            for a in todo:
                found[str(a)] = found.get(str(a), 0) | got[a]["why"]
                _reveal(known[a], got[a]["why"])
    return found


def _reveal(f: dict, bits: int) -> None:
    """Arguments in registers that Ghidra did not find."""
    have = {x.split(":")[0] for p in f["arguments"] for x in p}
    new = [f"r{i}" for i in range(4) if bits >> i & 1 and f"r{i}" not in have]
    if not new:
        return
    if [x for x in have if x[0] == "s"]:
        return  # it would change the numbers of the others
    f["arguments"] += [[x + ":4"] for x in new]
    n = len(f["arguments"]) - len(new)
    f["c"] = "\n".join(f"/* It also takes param_{n + i}, in register {x}. The decompiler did not see that: a value without a source, or a missing argument in a call, is this one. */" for i, x in enumerate(new, 1)) + "\n" + f["c"]


def write_calls(data: dict, project: Path) -> None:
    known = functions(Path(data["root"]))
    for a, n in data.get("hidden", {}).items():
        _reveal(known[int(a)], n)
    ported = {a: "port_" + re.sub(r"\W", "_", cid) for cid, v in data["generated"].items() if v.get("rom") and v["project"] == str(project) for a in v["addresses"]}
    text, file = calls_file(known, ported), project / "src/rom_calls.rs"
    if not file.is_file() or file.read_text("utf-8") != text:
        file.write_text(text, "utf-8", newline="\n")
