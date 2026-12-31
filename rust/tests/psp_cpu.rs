//! The PSP's processor, in Rust and in PPSSPP. A program with thousands of random instructions runs in both: each one gets its own registers
//! and memory, and everything it leaves behind must be the same.
#![allow(dead_code)]
#[path = "../../rom_files/psp.rs"]
mod psp;

use psp::{Base, Cpu, End, Psp};
use std::sync::Arc;

const CODE: u32 = 0x0880_4000;
const DATA: u32 = 0x08A0_0000;
const CASES: usize = 6000;
/// For each case: what goes in (64 bytes), what comes out (64), memory to play with (64).
const CASE: usize = 192;

struct Chance(u64);
impl Chance {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
    fn below(&mut self, n: u32) -> u32 { self.next() % n }
    fn of(&mut self, all: &[u32]) -> u32 { all[self.below(all.len() as u32) as usize] }
    fn number(&mut self) -> u32 { let x = self.next(); match self.below(6) { 0 => x % 40, 1 => u32::MAX - x % 40, 2 => 0x8000_0000, 3 => [0, 0x7FFF_FFFF, 0xFFFF, 0x8000][x as usize % 4], _ => x } }
    fn float(&mut self) -> u32 {
        let x = self.next();
        match self.below(10) { 8 => ((x % 41) as f32 - 20.5).to_bits(), 9 => 0x7FC0_0000, 0 => 0f32.to_bits(), 1 => (-0f32).to_bits(), 2 => f32::INFINITY.to_bits(), 3 => ((x % 100) as f32 * 0.5 - 20.0).to_bits(), 4 => ((x as i32) as f32 * 2.0).to_bits(), _ => (((x % 200_000) as f32 - 100_000.0) / 7.0).to_bits() }
    }
}

fn i(op: u32, s: u32, t: u32, low: u32) -> u32 { op << 26 | s << 21 | t << 16 | low & 0xFFFF }
fn r(s: u32, t: u32, d: u32, k: u32, f: u32) -> u32 { s << 21 | t << 16 | d << 11 | k << 6 | f }

/// One case: some instructions with r8 to r13 (r17: the memory), f1 to f4, hi and lo.
fn case(c: &mut Chance) -> Vec<u32> {
    let (s, t, d) = (8 + c.below(6), 8 + c.below(6), 8 + c.below(6));
    let (x, y, z) = (1 + c.below(4), 1 + c.below(4), 1 + c.below(4));
    let k = c.below(32);
    let f = |kind: u32, t: u32, s: u32, d: u32, n: u32| 17 << 26 | kind << 21 | t << 16 | s << 11 | d << 6 | n;
    let count = i(9, 11, 11, 1);
    match c.below(9) {
        0 => vec![r(0, t, d, k, c.of(&[0, 2, 3]))],
        1 => vec![r(s, t, d, 0, c.of(&[4, 6, 7, 10, 11, 32, 33, 34, 35, 36, 37, 38, 39, 42, 43, 44, 45]) )],
        2 => vec![c.of(&[r(1, t, d, k, 2), r(s, t, d, 1, 6), r(s, 0, d, 0, 22), r(s, 0, d, 0, 23), r(0, 0, d, 0, 16), r(0, 0, d, 0, 18), r(s, 0, 0, 0, 17), r(s, 0, 0, 0, 19)])],
        3 => vec![r(s, t, 0, 0, c.of(&[24, 25, 26, 27, 28, 29, 46, 47]))],
        4 => { let n = c.next(); vec![c.of(&[i(9, s, t, n), i(10, s, t, n), i(11, s, t, n), i(12, s, t, n), i(13, s, t, n), i(14, s, t, n), i(15, 0, t, n)])] }
        5 => {
            let (pos, more) = (k, c.below(32));
            let size = more % (32 - pos);
            vec![31 << 26 | c.of(&[r(s, t, size, pos, 0), r(s, t, pos + size, pos, 4), r(0, t, d, 2, 32), r(0, t, d, 3, 32), r(0, t, d, 16, 32), r(0, t, d, 20, 32), r(0, t, d, 24, 32)])]
        }
        6 => {
            let at = c.below(60);
            vec![c.of(&[i(32, 17, t, at), i(33, 17, t, at & !1), i(34, 17, t, at), i(35, 17, t, at & !3), i(36, 17, t, at), i(37, 17, t, at & !1), i(38, 17, t, at),
                i(40, 17, t, at), i(41, 17, t, at & !1), i(42, 17, t, at), i(43, 17, t, at & !3), i(46, 17, t, at), i(49, 17, x, at & !3), i(57, 17, x, at & !3)])]
        }
        7 => {
            let n = c.of(&[0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 36]);
            match c.below(5) {
                0 => vec![c.of(&[f(0, t, x, 0, 0), f(4, t, x, 0, 0), f(20, 0, x, z, 32)])],
                1 => vec![f(16, y, x, 0, 48 + c.below(16)), 0, i(17, 8, c.below(4), 2), count, count], // the comparison, and a jump that looks at it
                _ => vec![f(16, if n < 4 { y } else { 0 }, x, z, n)],
            }
        }
        _ => {
            let jump = c.of(&[i(4, s, t, 2), i(5, s, t, 2), i(6, s, 0, 2), i(7, s, 0, 2), i(20, s, t, 2), i(21, s, t, 2), i(22, s, 0, 2), i(23, s, 0, 2), i(1, s, 0, 2), i(1, s, 1, 2), i(1, s, 2, 2), i(1, s, 3, 2)]);
            vec![jump, count, i(9, 12, 12, 1)]
        }
    }
}

/// Runs this code on this data in PPSSPP and in `Cpu`, and gives the data afterwards: ours and theirs. None without the emulator.
fn both(mut code: Vec<u32>, data: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let emulator = root.join("headless/psp/psp-headless.exe");
    if !emulator.is_file() {
        eprintln!("skipped: no {}", emulator.display());
        return None;
    }
    let end = CODE + code.len() as u32 * 4;
    code.extend([i(4, 0, 0, 0xFFFF), 0]); // stay here
    let mut image: Vec<u8> = code.iter().flat_map(|w| w.to_le_bytes()).collect();
    assert!(CODE as usize + image.len() < DATA as usize);
    let about = image.len(); // what the console wants to know of a program
    image.extend([0, 0, 1, 1]);
    image.extend([&b"PROCESSOR TEST"[..], &[0; 14 + 20]].concat());
    image.resize((DATA - CODE) as usize, 0);
    image.extend(data);

    let t = tempfile::tempdir().unwrap();
    let words = |x: &[u32]| x.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let elf = [b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x08\0".to_vec(), words(&[1, CODE, 52, 0, 0x10A2_3001]), vec![52, 0, 32, 0, 1, 0, 40, 0, 0, 0, 0, 0],
        words(&[1, 0x1000, CODE, 0x1000 + about as u32, image.len() as u32, image.len() as u32, 7, 0x1000]), vec![0; 0x1000 - 84], image.clone()].concat();
    std::fs::write(t.path().join("cpu.elf"), elf).unwrap();
    let done = std::process::Command::new(&emulator).arg(t.path().join("cpu.elf")).arg("--out").arg(t.path().join("out")).args(["--frames", "60", "--at", "60", "--ram"]).output().unwrap();
    assert!(done.status.success(), "{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    let theirs = std::fs::read(t.path().join("out/000060.main.bin")).unwrap();
    let theirs = &theirs[(DATA - psp::RAM) as usize..][..data.len()];

    let mut ram = vec![0; psp::RAM_SIZE as usize];
    ram[(CODE - psp::RAM) as usize..][..image.len()].copy_from_slice(&image);
    let mut m = Psp::new(Arc::new(Base { ram: ram.into(), ..Base::default() }), 0);
    let mut cpu = Cpu::new();
    cpu.r[0] = 0;
    cpu.pc = CODE;
    let ended = cpu.run(&mut m, code.len() as u32 + 10, &|_| false, &mut |_| {});
    assert_eq!((ended, cpu.pc & !7), (End::Endless, end & !7));
    let ours: Vec<u8> = (0..data.len() as u32 / 4).flat_map(|w| m.u32(DATA + w * 4).to_le_bytes()).collect();
    Some((ours, theirs.to_vec()))
}

#[test]
fn both_processors_do_the_same() {
    let mut c = Chance(0x1234_5678_9ABC);
    let (mut code, mut data, mut cases) = (vec![], vec![0u8; CASES * CASE], vec![]);
    for n in 0..CASES {
        let at = DATA + (n * CASE) as u32;
        for w in 0..6 { data[n * CASE + w * 4..][..4].copy_from_slice(&c.number().to_le_bytes()); }
        for w in 6..10 { data[n * CASE + w * 4..][..4].copy_from_slice(&c.float().to_le_bytes()); }
        for w in (10..12).chain(32..48) { data[n * CASE + w * 4..][..4].copy_from_slice(&c.number().to_le_bytes()); }
        code.extend([i(15, 0, 16, at >> 16), i(13, 16, 16, at), i(9, 16, 17, 128)]);
        code.extend([i(35, 16, 14, 40), r(14, 0, 0, 0, 17), i(35, 16, 14, 44), r(14, 0, 0, 0, 19)]);
        code.extend((0..6).map(|k| i(35, 16, 8 + k, k * 4)));
        code.extend((0..4).map(|k| i(49, 16, 1 + k, 24 + k * 4)));
        let this = case(&mut c);
        code.extend(&this);
        code.push(0);
        cases.push(this);
        code.extend((0..6).map(|k| i(43, 16, 8 + k, 64 + k * 4)));
        code.extend((0..4).map(|k| i(57, 16, 1 + k, 88 + k * 4)));
        code.extend([r(0, 0, 14, 0, 16), i(43, 16, 14, 104), r(0, 0, 14, 0, 18), i(43, 16, 14, 108)]);
    }
    let Some((ours, theirs)) = both(code, &data) else { return };
    let word = |x: &[u8], n: usize, w: usize| u32::from_le_bytes(x[n * CASE + w * 4..][..4].try_into().unwrap());
    let mut wrong = std::collections::BTreeMap::<String, (usize, String)>::new();
    for n in 0..CASES {
        for w in (16..28).chain(32..48).filter(|w| word(&ours, n, *w) != word(&theirs, n, *w)) {
            let (a, b) = (f32::from_bits(word(&ours, n, w)), f32::from_bits(word(&theirs, n, w)));
            if (22..26).contains(&w) && a.is_nan() && b.is_nan() { continue } // which "not a number" it is
            let first = cases[n][0];
            let kind = match first >> 26 { 0 => format!("special {}", first & 63), 17 => format!("float {} {}", first >> 21 & 31, first & 63), 31 => format!("special3 {} {}", first & 63, first >> 6 & 31), 1 => format!("regimm {}", first >> 16 & 31), x => format!("op {x}") };
            let into: Vec<u32> = (0..12).map(|w| word(&data, n, w)).collect();
            wrong.entry(kind).or_insert((0, format!("word {w}: ours {:08x}, PPSSPP {:08x}, code {:08x?}, in {into:08x?}", word(&ours, n, w), word(&theirs, n, w), cases[n]))).0 += 1;
        }
    }
    assert!(theirs.chunks(CASE).last().unwrap()[64..112] != [0; 48], "PPSSPP did not reach the last case");
    assert!(wrong.is_empty(), "{}", wrong.iter().map(|(k, (n, x))| format!("{k}: {n} times, such as {x}\n")).collect::<String>());
}

/// How exact the result must be: every bit, or only nearly, because PPSSPP has the PSP's own tables for these.
#[derive(Clone, Copy, PartialEq)]
enum Exact { Bits, Nearly }

/// Instructions of the vector processor: the word without its registers, for how many numbers, whether whole numbers go in, and how exact it is.
fn vector_kinds() -> Vec<(String, u32, Vec<u32>, bool, Exact)> {
    use Exact::*;
    let mut all = vec![];
    let mut add = |name: &str, w: u32, n: &[u32], whole: bool, exact: Exact| all.push((name.to_owned(), w, n.to_vec(), whole, exact));
    let (any, big) = (&[1, 2, 3, 4][..], &[2, 3, 4][..]);
    for (name, w) in [("vadd", 24 << 26), ("vsub", 24 << 26 | 1 << 23), ("vmul", 25 << 26), ("vmin", 27 << 26 | 2 << 23), ("vmax", 27 << 26 | 3 << 23), ("vscmp", 27 << 26 | 5 << 23), ("vsge", 27 << 26 | 6 << 23), ("vslt", 27 << 26 | 7 << 23)] { add(name, w, any, false, Bits) }
    add("vdiv", 24 << 26 | 7 << 23, any, false, Bits);
    for (name, k) in [("vdot", 1), ("vscl", 2), ("vhdp", 4)] { add(name, 25 << 26 | k << 23, big, false, Bits) }
    add("vcrs", 25 << 26 | 5 << 23, &[3], false, Bits);
    add("vdet", 25 << 26 | 6 << 23, &[2], false, Bits);
    let one = |a: u32, k: u32| 52 << 26 | a << 21 | k << 16;
    for (k, name) in ["vmov", "vabs", "vneg", "", "vsat0", "vsat1"].into_iter().enumerate().filter(|x| x.0 != 3) { add(name, one(0, k as u32), any, false, Bits) }
    for (k, name) in [(3, "vidt"), (6, "vzero"), (7, "vone")] { add(name, one(0, k), if k == 3 { big } else { any }, false, Bits) }
    for (k, name) in [(16, "vrcp"), (17, "vrsq"), (18, "vsin"), (19, "vcos"), (20, "vexp2"), (21, "vlog2"), (22, "vsqrt"), (23, "vasin"), (24, "vnrcp"), (26, "vnsin"), (28, "vrexp2")] { add(name, one(0, k), any, false, Nearly) }
    add("vf2h", one(1, 18), &[2, 4], false, Bits);
    add("vh2f", one(1, 19), &[1, 2], true, Bits);
    for (k, name, n) in [(24, "vuc2i", &[1][..]), (25, "vc2i", &[1]), (26, "vus2i", &[1, 2]), (27, "vs2i", &[1, 2]), (28, "vi2uc", &[4]), (29, "vi2c", &[4]), (30, "vi2us", &[2, 4]), (31, "vi2s", &[2, 4])] { add(name, one(1, k), n, true, Bits) }
    for (k, name, n) in [(0, "vsrt1", &[4][..]), (1, "vsrt2", &[4]), (2, "vbfy1", &[2, 4]), (3, "vbfy2", &[4]), (4, "vocp", any), (5, "vsocp", &[1, 2]), (6, "vfad", big), (7, "vavg", big), (8, "vsrt3", &[4]), (9, "vsrt4", &[4]), (10, "vsgn", any)] { add(name, one(2, k), n, false, Bits) }
    for (k, name) in [(25, "vt4444"), (26, "vt5551"), (27, "vt5650")] { add(name, one(2, k), &[4], true, Bits) }
    for k in 0..20 { add("vcst", one(3, k), any, false, Bits) }
    for (a, name) in [(16, "vf2in"), (17, "vf2iz"), (18, "vf2iu"), (19, "vf2id")] { for k in [0, 7, 16, 23, 31] { add(name, one(a, k), any, false, Bits) } }
    for k in [0, 7, 16, 31] { add("vi2f", one(20, k), any, true, Bits) }
    for k in 0..7 { add("vcmov", one(21, k), any, false, Bits); add("vcmov", one(21, k | 8), any, false, Bits) }
    for k in 0..16 { add("vcmp", 27 << 26 | k, any, false, Bits) }
    add("vmmul", 60 << 26, big, false, Bits);
    for k in 1..=3 { add("vtfm", 60 << 26 | k << 23, &[k, k + 1], false, Bits) }
    add("vmscl", 60 << 26 | 4 << 23, big, false, Bits);
    add("vcrsp/vqmul", 60 << 26 | 5 << 23, &[3, 4], false, Bits);
    for (k, name) in [(0, "vmmov"), (3, "vmidt"), (6, "vmzero"), (7, "vmone")] { add(name, 60 << 26 | 28 << 21 | k << 16, big, false, Bits) }
    for k in 0..32 { add("vrot", 60 << 26 | 29 << 21 | k << 16, big, false, Nearly) }
    add("viim", 55 << 26 | 6 << 23, &[1], false, Bits);
    add("vfim", 55 << 26 | 7 << 23, &[1], false, Bits);
    all
}

#[test]
fn both_vector_processors_do_the_same() {
    const SIZE: usize = 512; // what goes in: 32 numbers and the answers of a comparison. What comes out: 64 numbers behind. Memory to play with.
    let (mut c, kinds) = (Chance(0x9876_5432_1ABC), vector_kinds());
    let (mut code, mut data, mut cases) = (vec![], vec![0u8; CASES * SIZE], vec![]);
    let quad = |op: u32, base: u32, r: u32, low: u32| op << 26 | base << 21 | r << 16 | low;
    for n in 0..CASES {
        let at = DATA + (n * SIZE) as u32;
        let memory = n % 12 == 0;
        let (name, word, sizes, whole, exact) = kinds[n % kinds.len()].clone();
        let size = c.of(&sizes);
        for w in 0..32 {
            let v = if whole { c.number() } else if c.below(4) == 0 { c.float() } else { (((c.next() % 4001) as f32 - 2000.0) / [16.0, 1000.0, 7.0][c.below(3) as usize]).to_bits() };
            data[n * SIZE + w * 4..][..4].copy_from_slice(&v.to_le_bytes());
        }
        data[n * SIZE + 128..][..4].copy_from_slice(&c.below(64).to_le_bytes());
        for w in 96..112 { let v = c.number(); data[n * SIZE + w * 4..][..4].copy_from_slice(&v.to_le_bytes()); }
        code.extend([i(15, 0, 16, at >> 16), i(13, 16, 16, at)]);
        code.extend((0..8).map(|k| quad(54, 16, k, k * 16)));
        code.extend([i(35, 16, 8, 128), 18 << 26 | 7 << 21 | 8 << 16 | 131]);
        let mut place = |n: u32, whole: bool| { let r = c.below(128) & !0x18; if whole { r & if n == 3 { 0x65 } else { 0x26 | (n == 2) as u32 * 0x40 } & if n == 4 { !0x43 } else { !0 } } else { r } };
        let mut this = vec![];
        if memory {
            let r = place(4, false);
            let low = c.below(12) * 4;
            let op = c.of(&[50, 58, 53, 53 | 64, 54, 61, 61 | 64, 62]);
            let (low, r2) = match op { 50 | 58 => (low | r >> 5, r), 54 | 62 => (low & !15 | r >> 5 & 1, r), _ => (low | (op >> 6) << 1 | r >> 5 & 1, r) };
            this.push(quad(op & 63, 16, r2 & 31, 384 + low));
        } else {
            let matrix = word >> 26 == 60;
            let turn = word >> 21 == 60 << 5 | 29;
            let rows = if matrix && word >> 23 & 7 < 4 && word >> 23 & 7 > 0 { (word >> 23 & 7) + 1 } else { size };
            let cross = matrix && word >> 23 & 7 == 5;
            let (d, s, t) = if matrix && !turn && !cross {
                // Where the result lies in what goes in, the PSP itself has no answer.
                (if rows == size && word >> 23 & 7 != 0 || word >> 23 & 7 == 0 { place(rows, true) & !4 } else { place(rows, false) & !4 }, place(rows, true) | 4, if word >> 23 & 7 == 0 { place(rows, true) | 4 } else { place(rows, false) | 4 })
            } else if cross { (place(size, false) & !4, place(size, false) | 4, place(size, false) | 4) } else { (place(size, false), place(size, false), place(size, false)) };
            let d = if matches!(name.as_str(), "vcmp") { word & 15 } else { d };
            let shape = (size - 1 & 1) << 7 | (size - 1 >> 1) << 15;
            let full = if name == "viim" || name == "vfim" { word | d << 16 | c.next() & 0xFFFF } else { word | shape | d | s << 8 | if word >> 26 < 32 || matrix && word >> 23 & 7 < 7 { t << 16 } else { 0 } };
            // Changes for what goes in and for the result, where a compiler asks for them.
            if matches!(name.as_str(), "vadd" | "vsub" | "vmul" | "vmin" | "vmax" | "vmov" | "vsge" | "vslt" | "vcmp" | "vdot") && c.below(2) == 0 {
                let mut how = || (0..4).fold(c.next() & 0xF_FF00, |x, i| x | c.below(size) << i * 2);
                let (a, b) = (how(), how());
                this.push(0xDC00_0000 | a);
                if name != "vmov" { this.push(0xDD00_0000 | b) }
            }
            if matches!(name.as_str(), "vadd" | "vsub" | "vmul" | "vmov" | "vscl" | "vdot" | "vcst") && c.below(3) == 0 {
                let n = if name == "vdot" { 1 } else { size };
                this.push(0xDE00_0000 | (0..n).fold(0, |x, i| x | c.of(&[0, 1, 3]) << i * 2 | ((c.below(4) == 0) as u32) << 8 + i));
            }
            this.push(full);
        }
        code.extend(&this);
        code.extend((0..8).map(|k| quad(62, 16, k, 256 + k * 16)));
        code.extend([18 << 26 | 3 << 21 | 8 << 16 | 131, 0, i(43, 16, 8, 132)]);
        cases.push((if memory { "memory".to_owned() } else { format!("{name} {size}") }, this, exact == Exact::Nearly && !memory));
    }
    let Some((ours, theirs)) = both(code, &data) else { return };
    let word = |x: &[u8], n: usize, w: usize| u32::from_le_bytes(x[n * SIZE + w * 4..][..4].try_into().unwrap());
    let mut wrong = std::collections::BTreeMap::<String, (usize, String)>::new();
    let mut far = std::collections::BTreeMap::<String, (usize, usize, i64)>::new();
    for n in 0..CASES {
        let (name, this, nearly) = &cases[n];
        for w in (33..34).chain(64..112) {
            let (a, b) = (word(&ours, n, w), word(&theirs, n, w));
            if f32::from_bits(a).is_nan() && f32::from_bits(b).is_nan() { continue } // which "not a number" it is
            let away = (a as i32 as i64 - b as i32 as i64).abs();
            if *nearly { let x = far.entry(name[..name.find(' ').unwrap()].to_owned()).or_default(); x.0 += 1; x.1 += (away != 0) as usize; x.2 = x.2.max(away); }
            // One step of the PSP's tables.
            let step = if name.starts_with("vlog2") { 1.0 / 32768.0 } else { 1.0 / 4_000_000.0 };
            if a == b || *nearly && (away <= 4 || (f32::from_bits(a) - f32::from_bits(b)).abs() <= step) { continue }
            // PPSSPP's own calculation overflows there.
            if name.starts_with("vscmp") && (0..32).any(|w| f32::from_bits(word(&data, n, w)).is_nan()) { continue }
            let into: Vec<f32> = (0..32).map(|w| f32::from_bits(word(&data, n, w))).collect();
            let text = this.iter().map(|w| psp::vector(*w, None).unwrap_or_else(|| format!("{w:08x}"))).collect::<Vec<_>>().join("; ");
            wrong.entry(name.clone()).or_insert((0, format!("word {w}: ours {a:08x} {}, PPSSPP {b:08x} {}, {text}, in {into:?}", f32::from_bits(a), f32::from_bits(b)))).0 += 1;
        }
    }
    println!("nearly: {far:?}");
    assert!(theirs.chunks(SIZE).last().unwrap()[256..384] != [0; 128], "PPSSPP did not reach the last case");
    assert!(wrong.is_empty(), "{}", wrong.iter().map(|(k, (n, x))| format!("{k}: {n} times, such as {x}\n")).collect::<String>());
}
