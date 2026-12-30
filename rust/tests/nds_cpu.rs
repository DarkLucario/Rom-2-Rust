//! The DS's main processor, in Rust and in melonDS. A cartridge with thousands of random instructions runs in both:
//! each one gets its own registers, flags and memory, and everything it leaves behind must be the same.
//! Left out, because melonDS differs there and compilers never write them: block transfers of no registers at all, and PC as an operand
//! beside a shift by a register, which ARM calls unpredictable.
#![allow(dead_code, unused_imports)]
#[path = "../../console_base/rom/armv4t/mod.rs"]
mod armv4t;
#[path = "../../console_base/rom/armv5te.rs"]
mod armv5te;
#[path = "../../console_base/rom/cpu.rs"]
mod cpu;
#[path = "../../console_base/rom/exec.rs"]
mod exec;
#[path = "../../rom_files/gba.rs"]
mod gba;
#[path = "../../console_base/rom/interp.rs"]
mod interp;

use armv5te::Bus9;
use interp::Bus;
use std::path::Path;

const BASE: u32 = 0x0200_0000;
const ARM7: u32 = 0x0238_0000;
const CASES: usize = 5000;
/// Where the cases begin, and for each: 64 bytes of room, what goes in (64), what comes out (64), memory to play with (256), code (128).
const FIRST: usize = 0x1000;
const CASE: usize = 576;
const IN: usize = 64;
const OUT: usize = 128;
const FIELD: usize = 192;
const CODE: usize = 448;

struct Ram {
    ram: Vec<u8>,
    control: u32,
}

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> u8 { self.ram[a.wrapping_sub(BASE) as usize] }
    fn write8(&mut self, a: u32, v: u8) { self.ram[a.wrapping_sub(BASE) as usize] = v }
}

impl Bus9 for Ram {
    fn cp15_read(&mut self, crn: u8, crm: u8, op2: u8) -> Option<u32> { ((crn, crm, op2) == (1, 0, 0)).then_some(self.control) }
    fn cp15_write(&mut self, crn: u8, crm: u8, op2: u8, v: u32) -> bool {
        self.control = v;
        (crn, crm, op2) == (1, 0, 0)
    }
}

struct Chance(u64);
impl Chance {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
    fn below(&mut self, n: u32) -> u32 { self.next() % n }
    /// Values at the edges come up often.
    fn value(&mut self) -> u32 {
        match self.below(6) {
            0 => [0, 1, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF, 0x8000_8000, 0x7FFF_7FFF, 0x4000_0000][self.below(8) as usize],
            1 => self.below(70),
            _ => self.next(),
        }
    }
    /// Any register but SP and PC, and none of `not`.
    fn reg(&mut self, not: &[u32]) -> u32 {
        loop {
            let r = self.below(15);
            if r != 13 && !not.contains(&r) {
                return r;
            }
        }
    }
    fn low(&mut self, not: &[u32]) -> u32 {
        loop {
            let r = self.below(8);
            if !not.contains(&r) {
                return r;
            }
        }
    }
}

struct Case {
    what: String,
    regs: [u32; 15],
    field: Vec<u32>,
    code: Vec<u32>, // what stands between the loading and the storing of the registers
}

fn case(c: &mut Chance, at: u32) -> Case {
    let mut regs = [0u32; 15];
    regs.iter_mut().for_each(|r| *r = c.value());
    let mut field: Vec<u32> = (0..64).map(|_| c.next()).collect();
    let middle = at + FIELD as u32 + 128;
    let entry = at + CODE as u32 + 16;
    let kind = c.below(18);
    let (r, s) = (c.reg(&[]), c.below(2) << 20);
    let (m, n, d) = (c.reg(&[]), c.reg(&[]), c.reg(&[]));
    let cond = if c.below(4) == 0 { c.below(15) << 28 } else { 0xE << 28 };
    let arm = |w: u32, what: &str| (format!("{what} {w:08x}"), vec![w]);
    let thumb = |a: u32, b: u32, what: &str| (format!("Thumb {what} {a:04x} {b:04x}"), vec![0xFAFF_FFFF, a | b << 16, 0x46C0_4778]);
    let (what, code) = match kind {
        0..=2 => {
            let op = c.below(16);
            let s = if (8..12).contains(&op) { 1 << 20 } else { s };
            let d = if (8..12).contains(&op) { 0 } else { d };
            let n = if kind < 2 && c.below(12) == 0 { 15 } else { n };
            let op2 = match kind {
                0 => 1 << 25 | c.below(4096),
                1 => c.below(32) << 7 | c.below(4) << 5 | if c.below(12) == 0 { 15 } else { m },
                _ => {
                    if c.below(3) > 0 { regs[r as usize] = c.below(40); }
                    r << 8 | c.below(4) << 5 | 1 << 4 | m
                }
            };
            arm(cond | op << 21 | s | n << 16 | d << 12 | op2, "ALU")
        }
        3 => {
            let hi = c.reg(&[m]);
            let lo = c.reg(&[m, hi]);
            if c.below(2) == 0 { arm(cond | c.below(2) << 21 | s | hi << 16 | n << 12 | r << 8 | 0x90 | m, "MUL") }
            else { arm(cond | 1 << 23 | c.below(4) << 21 | s | hi << 16 | lo << 12 | r << 8 | 0x90 | m, "MUL LONG") }
        }
        4 => arm(cond | 0x016F_0F10 | d << 12 | m, "CLZ"),
        5 => arm(cond | 0x0100_0050 | c.below(4) << 21 | n << 16 | d << 12 | m, "QADD"),
        6 | 7 => {
            let lo = c.reg(&[d]);
            arm(cond | 0x0100_0080 | c.below(4) << 21 | d << 16 | lo << 12 | r << 8 | c.below(4) << 5 | m, "SMLA")
        }
        8 | 9 => { // words and bytes
            let d = c.reg(&[n]);
            regs[n as usize] = middle + c.below(17) - 8;
            let op2 = if kind == 8 { c.below(64) } else {
                let m = c.reg(&[n, d]);
                regs[m as usize] = c.below(32);
                1 << 25 | c.below(2) << 7 | m
            };
            arm(cond | 1 << 26 | c.below(2) << 24 | c.below(4) << 22 | c.below(2) << 20 | n << 16 | d << 12 | op2, "LDR/STR")
        }
        10 | 11 => { // halfwords, signed ones, doubles
            let sh = 1 + c.below(3);
            let load = c.below(2);
            let double = load == 0 && sh > 1;
            let d = if double { loop { let d = c.below(6) * 2; if d != n && d + 1 != n { break d; } } } else { c.reg(&[n]) };
            regs[n as usize] = middle + if double { c.below(3) * 8 } else { c.below(17) };
            let off = if double { c.below(8) * 8 } else { c.below(64) };
            let op2 = if c.below(2) == 0 { 1 << 22 | off >> 4 << 8 | off & 15 } else {
                let m = c.reg(&[n, d, d + 1]);
                regs[m as usize] = off;
                m
            };
            let pre = c.below(2);
            arm(cond | pre << 24 | c.below(2) << 23 | (pre & c.below(2)) << 21 | load << 20 | n << 16 | d << 12 | 0x90 | sh << 5 | op2, if double { "LDRD/STRD" } else { "LDRH/STRH" })
        }
        12 | 13 => {
            regs[n as usize] = middle;
            let mut list = c.next() & 0x5FFF;
            match c.below(8) { 0 => list = 1 << n, 1 | 2 => list |= 1 << n, _ => {} }
            if list == 0 { list = 1; }
            arm(cond | 1 << 27 | c.below(4) << 23 | c.below(4) << 20 | n << 16 | list, "LDM/STM")
        }
        14 => {
            regs[n as usize] = middle + c.below(4);
            let (d, m) = (c.reg(&[n]), c.reg(&[n]));
            arm(cond | 0x0100_0090 | c.below(2) << 22 | n << 16 | d << 12 | m, "SWP")
        }
        15 => { // jumps: the two landing places leave a different number in r3
            let t = c.below(2);
            let to = entry + if t == 1 { 12 } else { 4 } + t;
            let n = c.reg(&[3]);
            let w = match c.below(3) {
                0 => { regs[n as usize] = to; 0xE12F_FF30 | n }
                1 => { regs[n as usize] = middle; field[32] = to; 0xE590_F000 | n << 16 }
                _ => { regs[n as usize] = middle; field[32] = 5; field[33] = to; 0xE890_8000 | n << 16 | if n == 0 { 2 } else { 1 } }
            };
            // ARM: r3 = 1, on to the end. Thumb: r3 = 2, back to ARM.
            (format!("JUMP {w:08x} to {to:08x}"), vec![w, 0xE3A0_3001, 0xEA00_0001, 0x46C0_2302, 0x46C0_4778])
        }
        _ => {
            let (n, m) = (c.low(&[]), c.low(&[]));
            match c.below(9) {
                0 | 1 => { let a = c.below(0x4400); if a & 0xFF00 == 0x4300 || a >= 0x4000 { regs[n as usize] = c.below(40); } thumb(a, 0x46C0, "ALU") }
                2 => { // ADD, CMP and MOV with high registers
                    let (d, m) = (c.reg(&[]), c.reg(&[]));
                    let op = c.below(3);
                    if d < 8 && m < 8 { thumb(0x46C0, 0x46C0, "nothing") } else { thumb(0x4400 | op << 8 | (d >> 3) << 7 | m << 3 | d & 7, 0x46C0, "high registers") }
                }
                3 => {
                    let m = c.low(&[n]);
                    let d = c.low(&[n, m]);
                    regs[n as usize] = middle - 32 + c.below(9);
                    regs[m as usize] = c.below(32);
                    thumb(0x5000 | c.below(8) << 9 | m << 6 | n << 3 | d, 0x46C0, "load, register")
                }
                4 => {
                    regs[n as usize] = middle - 124 + c.below(5);
                    let d = c.low(&[n]);
                    thumb([0x6000, 0x7000, 0x8000][c.below(3) as usize] | c.below(2) << 11 | c.below(32) << 6 | n << 3 | d, 0x46C0, "load, number")
                }
                5 => thumb(0xA000 | c.below(2) << 11 | m << 8 | c.below(256), 0x46C0, "address"),
                6 => { let list = c.below(255) + 1; thumb(0xB400 | list, 0xBC00 | list, "PUSH, POP") }
                7 => { regs[n as usize] = middle; thumb(0xC000 | c.below(2) << 11 | n << 8 | c.below(255) + 1, 0x46C0, "LDMIA/STMIA") }
                _ => { // BLX to the ARM code after it: 0xF000, 0xE800 + words
                    (String::from("Thumb BLX"), vec![0xFAFF_FFFF, 0xE800_F000 | 1 << 17, 0x46C0_4778])
                }
            }
        }
    };
    Case { what, regs, field, code }
}

fn put(to: &mut [u8], at: usize, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        to[at + i * 4..at + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
}

fn word(from: &[u8], at: usize) -> u32 { u32::from_le_bytes(from[at..at + 4].try_into().unwrap()) }

/// The program of the main processor, what each case is, and where the program stays when it is done.
fn program(seed: u64) -> (Vec<u8>, Vec<String>, u32) {
    let mut c = Chance(seed);
    let mut out = vec![0u8; FIRST + CASES * CASE + 16];
    // msr cpsr_c, #0xDF: System mode without interrupts. Then to the first case.
    put(&mut out, 0, &[0xE321_F0DF, 0xE59F_F000, 0, BASE + (FIRST + CODE) as u32]);
    let mut names = vec![];
    for i in 0..CASES {
        let at = FIRST + i * CASE;
        let k = case(&mut c, BASE + at as u32);
        put(&mut out, at + IN, &k.regs[..13]);
        put(&mut out, at + IN + 52, &[k.regs[14], c.below(32) << 27 | 0xDF]);
        put(&mut out, at + FIELD, &k.field);
        // ldr sp, =IN; ldr r0, [sp, #56]; msr cpsr_f, r0; ldmia sp, {r0-r12, lr}; the case;
        let mut code = vec![0, 0xE59D_0038, 0xE128_F000, 0xE89D_5FFF];
        code.extend(&k.code);
        // add sp, sp, #64; stmia sp, {r0-r12, lr}; mrs r0, cpsr; str r0, [sp, #56]; b the next case
        code.extend([0xE28D_D040, 0xE88D_5FFF, 0xE10F_0000, 0xE58D_0038]);
        let here = code.len() * 4;
        code.push(0xEA00_0000 | ((CASE - here - 8) as u32 / 4) & 0xFF_FFFF);
        code[0] = 0xE59F_D000 | (here as u32 + 4 - 8);
        code.push(BASE + (at + IN) as u32);
        assert!(code.len() * 4 <= CASE - CODE);
        put(&mut out, at + CODE, &code);
        names.push(k.what);
    }
    let end = FIRST + CASES * CASE + CODE;
    out.resize(end + 4, 0);
    put(&mut out, end, &[0xEAFF_FFFE]);
    (out, names, BASE + end as u32)
}

fn cartridge(arm9: &[u8]) -> Vec<u8> {
    let after = (0x8000 + arm9.len()).next_multiple_of(0x4000);
    let mut rom = vec![0u8; (after + 0x4000).next_power_of_two()];
    rom[..16].copy_from_slice(b"HEADLESS\0\0\0\0CPUE");
    put(&mut rom, 0x20, &[0x8000, BASE, BASE, arm9.len() as u32, after as u32, ARM7, ARM7, 4]);
    put(&mut rom, 0x84, &[0x4000]);
    let mut crc = 0xFFFFu16;
    for b in &rom[..0x15E] {
        crc ^= *b as u16;
        (0..8).for_each(|_| crc = crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 });
    }
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom[0x8000..0x8000 + arm9.len()].copy_from_slice(arm9);
    put(&mut rom, after, &[0xEAFF_FFFE]);
    rom
}

#[test]
fn random_instructions_leave_the_same_as_in_melonds() {
    let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../headless/nds/nds-headless.exe");
    if !exe.is_file() {
        eprintln!("SKIPPED: build headless/nds first");
        return;
    }
    let seed = std::env::var("ROM2RUST_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let (code, names, end) = program(seed);
    let dir = tempfile::tempdir().unwrap();
    let rom = dir.path().join("cpu.nds");
    std::fs::write(&rom, cartridge(&code)).unwrap();
    let out = dir.path().join("out");
    let said = std::process::Command::new(exe).arg(&rom).arg("--out").arg(&out).args(["--frames", "8", "--at", "8", "--ram", "--no-sound"]).output().unwrap();
    assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
    let theirs = std::fs::read(out.join("000008.main.bin")).unwrap();

    let mut bus = Ram { ram: vec![0; 0x40_0000], control: 0 };
    bus.ram[..code.len()].copy_from_slice(&code);
    let mut cpu = cpu::Cpu::new();
    cpu.regs[15] = BASE;
    let mut steps = 0;
    while cpu.regs[15] != end {
        armv5te::step(&mut cpu, &mut bus);
        steps += 1;
        assert!(steps < 100 * CASES, "lost at {:08x}", cpu.regs[15]);
    }
    let mut wrong = vec![];
    for (i, name) in names.iter().enumerate() {
        let at = FIRST + i * CASE;
        assert_ne!(word(&theirs, at + OUT + 56), 0, "melonDS did not reach case {i}: {name}");
        let first = (0..CODE / 4).map(|k| at + k * 4).find(|&k| word(&theirs, k) != word(&bus.ram, k));
        if let Some(k) = first {
            let regs: Vec<String> = (0..15).map(|r| format!("{:x}", word(&code, at + IN + r * 4))).collect();
            wrong.push(format!("case {i} {name}: at +{} melonDS {:08x}, here {:08x}; in: {}", k - at, word(&theirs, k), word(&bus.ram, k), regs.join(" ")));
        }
    }
    println!("{} cases, {steps} instructions, {} differ", names.len(), wrong.len());
    assert!(wrong.is_empty(), "{} of {CASES} differ:\n{}", wrong.len(), wrong.iter().take(25).cloned().collect::<Vec<_>>().join("\n"));
}

fn run(words: &[u32], steps: usize) -> (cpu::Cpu, Ram) {
    let mut bus = Ram { ram: vec![0; 0x1000], control: 0x78 };
    put(&mut bus.ram, 0, words);
    let mut cpu = cpu::Cpu::new();
    cpu.regs[15] = BASE;
    (0..steps).for_each(|_| { armv5te::step(&mut cpu, &mut bus); });
    (cpu, bus)
}

#[test]
fn control_registers_and_exceptions() {
    // mrc p15, 0, r0, c1, c0, 0; orr r0, r0, #1; mcr p15, 0, r0, c1, c0, 0
    let (cpu, bus) = run(&[0xEE11_0F10, 0xE380_0001, 0xEE01_0F10], 3);
    assert_eq!((cpu.regs[0], bus.control), (0x79, 0x79));
    // A coprocessor register that is not there, an unknown instruction in the space without a condition, and swi
    for (w, vector) in [(0xEE1F_0F10u32, 0xFFFF_0004u32), (0xF7FF_FFFF, 0xFFFF_0004), (0xEF00_0000, 0xFFFF_0008)] {
        assert_eq!(run(&[w], 1).0.regs[15], vector, "{w:08x}");
    }
    // ldmia r0!, {} and stmdb r0!, {} move only the base. From descriptions of the hardware: melonDS leaves the base alone.
    assert_eq!(run(&[0xE8B0_0000], 1).0.regs[0], 64);
    assert_eq!(run(&[0xE920_0000], 1).0.regs[0], 64u32.wrapping_neg());
    // pld [r0] does nothing
    assert_eq!(run(&[0xF5D0_F000], 1).0.regs[15], BASE + 4);
}
