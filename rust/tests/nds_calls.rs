//! The comparison of a port with a DS ROM, function by function. The cartridges are made here.
//! One test checks the recorder's processor, the other goes the whole way: Ghidra, the pipeline's own Rust, the comparison, and mistakes that must be noticed.
#![allow(dead_code, unused_imports)]
#[path = "../../console_base/rom/armv4t/mod.rs"]
mod armv4t;
#[path = "../../console_base/rom/armv5te.rs"]
mod armv5te;
mod both;
#[path = "../../console_base/rom/cpu.rs"]
mod cpu;
#[path = "../../console_base/rom/exec.rs"]
mod exec;
#[path = "../../rom_files/gba.rs"]
mod gba;
#[path = "../../console_base/rom/interp.rs"]
mod interp;

use both::roms::{DS, ds_rom, link, words};
use both::*;
use rom2rust::rom_calls::{self, Function, Functions};
use std::collections::{BTreeMap, HashMap};
use std::process::Command;

const BASE: u32 = 0x0200_0000;

// ---------------------------------------------------------------- The recorder's processor

struct Chance(u64);
impl Chance {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
    fn below(&mut self, n: u32) -> u32 { self.next() % n }
}

/// An instruction that only ARMv5TE has, or that works otherwise there. r0 to r3 hold numbers, r12 is an address.
fn instruction(c: &mut Chance) -> (u32, &'static str) {
    let r = |c: &mut Chance| c.below(4);
    let (d, n, m, s) = (r(c), r(c), r(c), r(c));
    let cond = if c.below(4) == 0 { c.below(14) << 28 } else { 14 << 28 };
    match c.below(9) {
        0 => (cond | 0x016F_0F10 | d << 12 | m, "CLZ"),
        1 => (cond | 0x0100_0050 | c.below(4) << 21 | n << 16 | d << 12 | m, "QADD"),
        2 | 3 => (cond | 0x0100_0080 | c.below(4) << 21 | n << 16 | d << 12 | s << 8 | c.below(4) << 5 | m, "SMLAxy"),
        // ldrd, strd: r0 or r2 with r12, a number as offset, with and without writing back
        4 | 5 => {
            let (pre, back) = [(1, 0), (1, 1), (0, 0)][c.below(3) as usize];
            (cond | 0x0040_00D0 | c.below(2) << 5 | pre << 24 | c.below(2) << 23 | back << 21 | 12 << 16 | (d & 2) << 12 | [0, 8, 0x100, 0x108][c.below(4) as usize], "LDRD")
        }
        6 => (0xF5DC_F000 | c.below(64), "PLD"),
        7 => (cond | 0x0E07_0F10 | r(c) << 12 | 5 << 0 | c.below(3) << 5, "MCR for the caches"),
        // ldrh, ldrsh, and a block that loads several
        _ => if c.below(2) == 0 { (cond | 0x01DC_00B0 | c.below(2) << 6 | d << 12 | c.below(8) * 2, "LDRH") } else { (cond | 0x089C_0000 | (1 + c.below(15)), "LDM") },
    }
}

/// Memory as the recorder wrote it down, and behind it the program.
struct Seen<'a>(HashMap<u32, u8>, &'a [u8]);
/// The same memory is at several addresses. The recorder writes down the first one.
fn first(a: u32) -> u32 { match a >> 24 { 1 => 0x01FF_8000 | a & 0x7FFF, 2 => a & 0xFF3F_FFFF, 3 => a & 0xFF00_7FFF, 5 | 7 => a & 0xFF00_07FF, _ => a } }
impl interp::Bus for Seen<'_> {
    fn read8(&mut self, a: u32) -> u8 { *self.0.get(&first(a)).or_else(|| self.1.get(first(a).wrapping_sub(BASE) as usize)).unwrap_or_else(|| panic!("0x{a:08x} was never read by the recorder")) }
    fn write8(&mut self, a: u32, v: u8) { self.0.insert(first(a), v); }
}
impl armv5te::Bus9 for Seen<'_> {
    fn cp15_write(&mut self, crn: u8, _: u8, _: u8, _: u32) -> bool { crn == 7 }
}

struct Words<'a>(&'a [u8], usize);
impl Words<'_> {
    fn next(&mut self) -> u32 { self.1 += 4; u32::from_le_bytes(self.0[self.1 - 4..self.1].try_into().unwrap()) }
    fn ranges(&mut self) -> Vec<(u32, u8)> {
        let mut out = vec![];
        for _ in 0..self.next() {
            let (a, n) = (self.next(), self.next() as usize);
            out.extend((0..n).map(|i| (a + i as u32, self.0[self.1 + i])));
            self.1 += n.next_multiple_of(4);
        }
        out
    }
}

/// Each function has two of these instructions between arithmetic that makes every register and the flags count in its result.
#[test]
fn the_recorder_runs_what_armv5te_added() {
    let seed = std::env::var("ROM2RUST_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1u64);
    let mut c = Chance(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    const EACH: usize = 20;
    let (mut code, mut names, mut known) = (vec![], vec![], Functions::new());
    for i in 0..400 {
        let ((a, x), (b, y)) = (instruction(&mut c), instruction(&mut c));
        let mut body = vec![
            0xE92D_4010, // push {r4, lr}
            0xE1A0_C003, // mov r12, r3: the last argument is the address
            0xE152_0001, // cmp r2, r1
            a, b,
            0xE10F_4000, // mrs r4, cpsr
            0xE204_44F8, // and r4, r4, #0xF8000000
            0xE020_03E1, // eor r0, r0, r1, ror #7
            0xE020_06E2, // eor r0, r0, r2, ror #13
            0xE020_0AE3, // eor r0, r0, r3, ror #21
            0xE020_0004, // eor r0, r0, r4
            0xE020_01EC, // eor r0, r0, r12, ror #3
            if i % 2 == 0 { 0xE8BD_8010 } else { 0xE8BD_4010 }, // pop {r4, pc}, or pop {r4, lr}
        ];
        if i % 2 != 0 { body.push(0xE12F_FF1E) } // bx lr
        let (at, end) = (BASE + (i * EACH * 4) as u32, body.len() as u32 * 4);
        body.resize(EACH, 0xE1A0_0000);
        code.extend(body);
        names.push(format!("{x} {a:08x}, {y} {b:08x}"));
        let arguments = ["r0:4", "r1:4", "r2:4", "r3:4*"].map(|x| vec![x.to_owned()]).to_vec();
        known.insert(at as u64, Function { name: format!("FUN_{at:08x}"), address: at as u64, ranges: format!("{at:08x}-{:08x}", at + end - 1), arguments, result: 4, ..Default::default() });
    }
    let folder = tempfile::tempdir().unwrap();
    let image = words(&code);
    let file = folder.path().join("program.arm9");
    std::fs::write(&file, [words(&[BASE, image.len() as u32]), image.clone()].concat()).unwrap();
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    let wanted: Vec<u64> = known.keys().copied().collect();
    let done = rom_calls::record(&file, BASE, &known, &wanted, folder.path(), "", 200, &|| false).unwrap();
    let (mut cases, mut wrong, mut none) = (0, vec![], vec![]);
    for ((a, r), name) in done.iter().collect::<BTreeMap<_, _>>().into_iter().zip(&names) {
        if r.cases == 0 {
            none.push(format!("{name}: {r:?}"));
            continue;
        }
        let data = std::fs::read(folder.path().join(format!("{a:08x}.rec"))).unwrap();
        let mut w = Words(&data, 8);
        for _ in 0..r.cases {
            let end = { let n = w.next() as usize; w.1 + n };
            let (_, _lowest, count) = (w.next(), w.next(), w.next());
            let arguments: Vec<u32> = (0..count).map(|_| w.next()).collect();
            let mut bus = Seen(w.ranges().into_iter().collect(), &image);
            if arguments[3] >> 24 == 4 { // hardware registers: they are written down one by one, and change by themselves
                w.1 = end;
                continue;
            }
            assert_eq!(w.next(), 3, "{name}");
            let (r0, _r1, written) = (w.next(), w.next(), w.ranges());
            assert_eq!(w.1, end);
            let mut m = cpu::Cpu::new();
            m.regs[..4].copy_from_slice(&arguments);
            (m.regs[13], m.regs[14], m.regs[15]) = (0x0300_7F00, 0xFF0, *a as u32);
            m.cpsr = m.cpsr & 0xFF & !0x20 | 0x1F;
            // The recorder says what was there before. The stack is nobody's business.
            for i in 0..16 { bus.0.entry(0x0300_7EF0 + i).or_insert(0); }
            let mut steps = 0;
            while m.regs[15] != 0xFF0 {
                armv5te::step(&mut m, &mut bus);
                steps += 1;
                assert!(steps < 50, "{name} is lost at {:08x}", m.regs[15]);
            }
            cases += 1;
            if m.regs[0] != r0 || written.iter().any(|(a, v)| bus.0.get(a) != Some(v)) {
                wrong.push(format!("{name}: {arguments:x?} the recorder {r0:08x}, here {:08x}", m.regs[0]));
                break;
            }
        }
    }
    println!("{cases} cases of {} functions, {} differ, {} without a case", names.len(), wrong.len(), none.len());
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(none.is_empty() && cases > 4000, "{cases}\n{}", none.join("\n"));
}

#[test]
fn texts_without_a_length() {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(folder.path().join(name), text).unwrap();
    write("recovered.c", "// address 02000000, 8 bytes\nvoid Load(void)\n\n{\n  Open(s_a_02000100,u_b_02000200);\n}\n");
    write("functions.tsv", "Load\t02000000\tT\t02000000-02000007\t-\t0\n");
    write("memory.tsv", "02000000\ts_a_02000100\t02000100\t-1\tstring\n02000000\tu_b_02000200\t02000200\t-1\tunicode\n");
    let all = rom_calls::functions(folder.path()).unwrap();
    assert_eq!(all[&0x0200_0000].memory.iter().map(|x| x.2 as u32).collect::<Vec<_>>(), [1, 2]);
}

// ---------------------------------------------------------------- The whole way

/// The start of a DS program: the table with what is copied elsewhere, and a routine that is copied to the fast memory: r0 * 5 + 7.
const START: &str = r#".syntax unified
.section .init,"ax"
.arm
.global _start
_start: ldr sp,=0x027E3F00
 bl first
 ldr r3,=0x01FF8000
 blx r3
 ldr r3,=game_main
 blx r3
 b _start
.pool
first: mcr p15,0,r0,c7,c5,0
 mcr p15,0,r0,c7,c10,4
 bx lr
.word list, list_end, copied, 0, 0, 0, 0, 0xDEC00621, 0x2106C0DE
list: .word 0x01FF8000, 12, 0
list_end:
copied: .word 0xE0800100, 0xE2800007, 0xE12FFF1E
.space 0x800
"#;

const GAME: &str = r#"
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32; typedef short s16; typedef long long s64;
#define N __attribute__((noinline))
#define A N __attribute__((target("arm")))
#define TOTAL (*(volatile u32 *)0x02180010)
#define TABLE ((volatile u16 *)0x02180020)
struct Point { int x, y; s64 far; };
N u32 Add(u32 a, u32 b) { TOTAL += a; return TOTAL ^ b; }
N void Fill(u8 *to, u32 v, u32 n) { for (u32 i = 0; i < n; i++) to[i] = v + i; }
A u32 Zeros(u32 a) { return a ? __builtin_clz(a) : 99; }
A int Halves(s16 *p, int n) { int sum = 0; for (int i = 0; i < (n & 7); i++) sum += p[i] * p[i + 8]; return sum; }
A s64 Wide(int a, int b, s64 c) { return (s64) a * b + c; }
A void Move(struct Point *to, struct Point *from) { to->far = from->far; to->x = from->y; to->y = from->x + (int) Add(from->x, 3); }
N int Local(s16 *p, int n) { u8 list[8]; Fill(list, n, 8); return p[1] < 0 ? list[2] : list[n & 7] + p[0]; }
N u32 Mixed(u32 a) { return Zeros(a) * 3 + Zeros(a >> 5); }
N void Screen(u32 v) { *(volatile u32 *)0x04000000 = v | 0x10000; if (TABLE[3] == 0x1234) *(volatile u16 *)0x04001000 = v; *(volatile u16 *)0x06200000 = v; }
N int Divide(int a, int b) { register int x asm("r0") = a; register int y asm("r1") = b; asm volatile("swi 9" : "+r"(x), "+r"(y) :: "r3"); return x + y; }
N u32 Root(u32 a) { register u32 x asm("r0") = a; asm volatile("swi 13" : "+r"(x) :: "r1", "r3"); return x + 1; }
N u32 Check(const u16 *p, u32 n) { register u32 a asm("r0") = 0xFFFF; register u32 b asm("r1") = (u32) p; register u32 c asm("r2") = (n & 15) * 2; asm volatile("swi 14" : "+r"(a), "+r"(b), "+r"(c) :: "r3"); return a ^ n; }
N void Clear(u32 *to, u32 v) { *(volatile u32 *)0x040000E0 = v; *(volatile u32 *)0x040000B0 = 0x040000E0; *(volatile u32 *)0x040000B4 = (u32) to; *(volatile u32 *)0x040000B8 = 0x85000000 | 40; TOTAL = to[39]; }
A void Flush(u32 *p) { p[1] = p[0] + 1; asm volatile("mcr p15,0,%0,c7,c14,1\n mcr p15,0,%0,c7,c10,4" :: "r"(p)); p[2] = p[1] ^ 5; }
N u32 Through(u32 (*f)(u32, u32), u32 a) { return a == 77 ? 5 : f(a, 3) + a; }
N u32 Fast(u32 a) { return ((u32 (*)(u32)) 0x01FF8000)(a + 1) ^ a; }
N u32 Choose(u32 a, u32 b) { switch (a) { case 0: return b + 1; case 1: return b * 3; case 2: return Add(b, 2); case 3: return b ^ 0x55; case 4: return b >> 3; case 5: return Zeros(b); default: return 0; } }
N u32 Later(u32 a) { return ((u32 (*)(u32)) 0x02100001)(a) + 1; }
N u32 Last(u32 a) { return ((u32 (*)(u32)) 0x02110001)(a) ^ a; }
int game_main(void) {
    u8 b[4]; s16 s[16] = { 1, 2 }; struct Point p[2] = { { 1, 2, 3 } }; u32 w[40]; u32 (*volatile f)(u32, u32) = Add;
    Fill(b, 1, 4); Move(&p[1], &p[0]); Clear(w, 4); Flush(w);
    Screen(Local(s, 3) + Through(f, 4) + Divide(9, 2) + Halves(s, 5) + (u32) Wide(3, 4, p[1].far) + Mixed(w[3]) + Root(99) + Check((u16 *) s, 4) + Fast(b[2]) + Choose(b[1], 9) + Later(b[0]) + Last(b[2]));
    return b[1];
}
"#;
const OVERLAY: &str = "typedef unsigned u; extern u inner(u); u entry(u a) { return inner(a) + inner(a + 1); } __attribute__((noinline)) u inner(u a) { return a * 1001 + 3; }";

/// It takes turns with the first one. `extra` is also called by the third, which is somewhere else.
const OTHER: &str = "typedef unsigned u; extern u inner(u); extern u extra(u, u, u); u entry(u a) { return inner(a) ^ extra(a, 1, 2); } __attribute__((noinline)) u inner(u a) { return a ? inner(a >> 1) ^ 77 : 5; } __attribute__((noinline)) u extra(u a, u b, u c) { return a * b - (c ^ 9); }";
/// A direct call, as the linker of a game writes it.
const THIRD: &str = "typedef unsigned u; extern u Extra(u, u, u); u last(u a) { return Extra(a, 5, a ^ 1) + 1; }";

/// A mistake in the Rust of a function: what is replaced (the first that is there), and by what.
const WRONG: [(&str, &[(&str, &str)]); 12] = [
    ("Zeros", &[("leading_zeros()", "trailing_zeros()")]),
    ("Halves", &[("wrapping_mul", "wrapping_add")]),
    ("Wide", &[("wrapping_mul", "wrapping_add")]),
    ("Move", &[("r1.wrapping_add(4u32)", "r1.wrapping_add(8u32)")]),
    ("Screen", &[("0x1234", "0x1235")]),
    ("Divide", &[("m.bios(9,", "m.bios(13,")]),
    ("Clear", &[("0x85000028", "0x85000027")]),
    ("Flush", &[("wrapping_add(1u32)", "wrapping_add(2u32)")]),
    ("Fast", &[("wrapping_add(1u32)", "wrapping_add(2u32)")]),
    ("ov000 inner", &[("wrapping_add(3u32)", "wrapping_add(4u32)")]),
    ("ov001 extra", &[("0x9u32", "0x8u32"), ("9u32", "8u32")]),
    ("ov002 last", &[("5u32", "6u32")]),
];

#[test]
fn a_port_of_a_ds_rom() {
    if !rom2rust::common::tools(&repo()).join("ghidra/support/analyzeHeadless.bat").is_file() || rom2rust::common::clang().is_err() {
        return println!("SKIPPED: Ghidra or the Android NDK is not installed");
    }
    let p = Project::free();
    let (main, at) = link(&p.at("build"), BASE, &[("crt.s", START), ("game.c", GAME)], DS);
    let (overlay, at0) = link(&p.at("later"), 0x0210_0000, &[("o.c", OVERLAY)], DS);
    let (other, at1) = link(&p.at("other"), 0x0210_0000, &[("o.c", OTHER)], DS);
    let (third, at2) = link(&p.at("third"), 0x0211_0000, &[("o.c", THIRD), ("x.s", &format!(".globl Extra\n.set Extra, 0x{:x}\n", at1["extra"]))], DS);
    std::fs::write(p.at("test.nds"), ds_rom(&main, BASE, &[(0x0210_0000, overlay.len(), overlay.clone(), false), (0x0210_0000, other.len(), other.clone(), false), (0x0211_0000, third.len(), third.clone(), false)], BASE)).unwrap();
    p.crate_at("port");
    let go = |args: &[&str]| {
        let args: Vec<std::ffi::OsString> = args.iter().map(|a| a.strip_prefix('@').map_or((*a).into(), |x| p.at(x).into())).collect();
        rust(&args.iter().map(|x| x.as_os_str()).collect::<Vec<_>>(), &[])
    };
    let said = go(&["split", "@test.nds", "@work"]);
    assert_eq!(said.code, 0, "{said:?}");
    let said = go(&["run", "@work", "@port", "--models", "none"]);

    if let Some(to) = std::env::var_os("ROM2RUST_KEEP") { copy(&p.place(), to.as_ref()) }
    let (status, data) = (p.json("work/.rom2rust/status.json"), p.json("work/.rom2rust/cards.json"));
    let name = |f: &str| match f.split_once(' ') {
        Some((o, f)) => format!("FUN_{o}__{:08x}", [&at0, &at1, &at2][o[2..].parse::<usize>().unwrap()][f]),
        None => format!("FUN_{:08x}", at[f]),
    };
    let mut compared: Vec<String> = vec![];
    for c in data["cards"].as_array().unwrap().iter().filter(|c| c["kind"] == "logic") {
        let (id, names) = (c["id"].as_str().unwrap(), c["defines"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()));
        let one = &status[id];
        if one["state"] == "done" { compared.extend(names.map(str::to_owned)) } else {
            println!("{id} {:?}: {one}", names.collect::<Vec<_>>());
        }
    }
    let missing: Vec<&String> = at.keys().filter(|f| !["_start", "game_main", "first", "copied", "list", "list_end"].contains(&f.as_str()) && !f.starts_with('$') && !compared.contains(&name(f))).collect();
    assert!(missing.is_empty(), "not compared: {missing:?}\n{}\n{}", said.out, p.read("work/.rom2rust/run.log"));
    assert!(compared.contains(&"FUN_01ff8000".to_owned()), "the routine in the fast memory: {compared:?}");
    for f in ["ov000 entry", "ov000 inner", "ov001 entry", "ov001 inner", "ov001 extra", "ov002 last"] {
        assert!(compared.contains(&name(f)), "{f} is not compared: {compared:?}\n{}", p.read("work/.rom2rust/run.log"));
    }

    // Every mistake must be noticed.
    let sources: Vec<_> = files(&p.at("port/src")).into_iter().filter(|(f, _)| f.file_name().unwrap().to_string_lossy().starts_with("port_")).collect();
    for (f, wrong) in WRONG {
        let head = format!("pub fn {}(", name(f));
        let (file, text) = sources.iter().find_map(|(file, _)| { let text = std::fs::read_to_string(p.at("port/src").join(file)).unwrap(); text.contains(&head).then_some((p.at("port/src").join(file), text)) }).unwrap();
        let start = text.find(&head).unwrap();
        let end = text[start..].find("\n}\n").map_or(text.len(), |n| start + n);
        let body = &text[start..end];
        let (old, new) = wrong.iter().find(|x| body.contains(x.0)).unwrap_or_else(|| panic!("{f} has none of {wrong:?}:\n{body}"));
        std::fs::write(&file, format!("{}{}{}", &text[..start], body.replacen(old, new, 1), &text[end..])).unwrap();
    }
    let ran = Command::new("cargo").args(["test", "--offline", "--no-fail-fast"]).current_dir(p.at("port")).output().unwrap();
    let ran = String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n");
    let failed: Vec<&str> = ran.lines().filter_map(|x| x.strip_prefix("test ")?.strip_suffix(" ... FAILED")).collect();
    for (f, _) in WRONG {
        assert!(failed.contains(&name(f).as_str()), "the mistake in {f} was not noticed: {failed:?}\n{ran}");
    }
    assert_eq!(failed.len(), WRONG.len(), "others fail too: {failed:?}\n{ran}");
}
