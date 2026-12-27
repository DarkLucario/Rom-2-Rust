//! Small GBA, DS, NES and Genesis ROMs whose functions are known. They are made here, because no ROM may be in this repository.
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use rom2rust::chance::Chance;

pub const CRT: &str = r#".syntax unified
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
"#;

pub fn noise(r: &mut Chance, n: usize) -> Vec<u8> {
    (0..n).map(|_| r.below(256) as u8).collect()
}

pub fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn halves(all: &[u16]) -> Vec<u8> {
    all.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn put(to: &mut [u8], at: usize, what: &[u8]) {
    to[at..at + what.len()].copy_from_slice(what);
}

pub fn fill(mut b: Vec<u8>, size: usize, with: u8) -> Vec<u8> {
    b.resize(b.len().max(size), with);
    b
}

/// Up to a multiple of this.
pub fn padded(b: Vec<u8>, to: usize) -> Vec<u8> {
    let size = b.len().next_multiple_of(to);
    fill(b, size, 0)
}

pub fn run(tool: &str, args: &[&str], folder: &Path) -> String {
    let done = Command::new(rom2rust::common::clang().unwrap().with_file_name(format!("{tool}.exe"))).args(args).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "{tool}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap()
}

/// The processor and the form of its programs, for clang.
pub const GBA: [&str; 2] = ["arm7tdmi", "thumbv4t-none-eabi"];
pub const DS: [&str; 2] = ["arm946e-s", "thumbv5te-none-eabi"];

/// The program as bytes, and the addresses of its functions. `a.elf` stays in the folder.
pub fn link(folder: &Path, base: u32, sources: &[(&str, &str)], [cpu, target]: [&str; 2]) -> (Vec<u8>, BTreeMap<String, u32>) {
    std::fs::create_dir_all(folder).unwrap();
    sources.iter().for_each(|(name, text)| std::fs::write(folder.join(name), text).unwrap());
    let (target, cpu) = (format!("--target={target}"), format!("-mcpu={cpu}"));
    let mut args = vec![target.as_str(), &cpu, "-mthumb", "-O2", "-ffreestanding", "-fno-inline", "-c"];
    args.extend(sources.iter().map(|x| x.0));
    run("clang", &args, folder);
    std::fs::write(folder.join("l.ld"), format!("MEMORY {{ r : ORIGIN = {base:#x}, LENGTH = 1M  w : ORIGIN = 0x2200000, LENGTH = 1M }}\nSECTIONS {{ .text : {{ *(.init) *(.text .text.*) *(.rodata .rodata.*) }} > r .bss (NOLOAD) : {{ *(.bss .bss.* COMMON) }} > w }}")).unwrap();
    let (objects, start): (Vec<String>, _) = (sources.iter().map(|x| format!("{}.o", x.0.split('.').next().unwrap())).collect(), format!("{base:#x}"));
    let mut args = vec!["-T", "l.ld", "-e", &start];
    args.extend(objects.iter().map(|x| x.as_str()));
    args.extend(["-o", "a.elf"]);
    run("ld.lld", &args, folder);
    run("llvm-objcopy", &["-O", "binary", "-j", ".text", "a.elf", "a.bin"], folder);
    let names = run("llvm-nm", &["-S", "a.elf"], folder).lines().filter_map(|row| match row.split_whitespace().collect::<Vec<_>>()[..] {
        [at, _, "t" | "T", name] => Some((name.to_owned(), u32::from_str_radix(at, 16).unwrap() & !1)),
        _ => None,
    }).collect();
    (std::fs::read(folder.join("a.bin")).unwrap(), names)
}

/// The DS's compression, for everything after the first `keep` bytes. Slow and simple.
pub fn pack(data: &[u8], keep: usize) -> Vec<u8> {
    let r: Vec<u8> = data[keep..].iter().rev().copied().collect();
    let (mut out, mut i) = (vec![], 0);
    while i < r.len() {
        let (mut flags, mut body) = (0u8, vec![]);
        for bit in (0..8).rev() {
            if i >= r.len() {
                break;
            }
            let (mut best, mut far) = (0, 0);
            for d in 3..=i.min(0x1002) {
                let n = (0..18).take_while(|n| i + n < r.len() && r[i + n] == r[i + n - d]).count();
                if n > best {
                    (best, far) = (n, d);
                }
                if n == 18 {
                    break;
                }
            }
            if best >= 3 {
                let pair = (best - 3) << 12 | (far - 3);
                flags |= 1 << bit;
                body.extend([(pair >> 8) as u8, pair as u8]);
                i += best;
            } else {
                body.push(r[i]);
                i += 1;
            }
        }
        out.push(flags);
        out.extend(body);
    }
    let pad = (keep + out.len()).next_multiple_of(4) - keep - out.len();
    let total = keep + out.len() + pad + 8;
    let mut all = data[..keep].to_vec();
    all.extend(out.iter().rev());
    all.extend(vec![0xFF; pad]);
    all.extend(words(&[((8 + pad) << 24 | (out.len() + pad + 8)) as u32, (data.len() - total) as u32]));
    all
}

/// A part that is loaded later: its address, its size unpacked, its bytes, and whether they are packed.
pub type Overlay = (u32, usize, Vec<u8>, bool);

pub fn ds_rom(main: &[u8], base: u32, overlays: &[Overlay], entry: u32) -> Vec<u8> {
    let mut rom = padded([vec![0; 0x4000], main.to_vec()].concat(), 512);
    let (mut files, mut table) = (vec![], vec![]);
    for (i, (to, size, body, packed)) in overlays.iter().enumerate() {
        files.extend([rom.len() as u32, (rom.len() + body.len()) as u32]);
        rom = padded([rom, body.clone()].concat(), 512);
        table.extend([i as u32, *to, *size as u32, 0, 0, 0, i as u32, if *packed { 1 << 24 | body.len() as u32 } else { 0 }]);
    }
    let place = rom.len() as u32;
    rom.extend(words(&table));
    let list = rom.len() as u32;
    rom.extend(words(&files));
    put(&mut rom, 0, b"TESTGAME\0\0\0\0");
    put(&mut rom, 0x20, &words(&[0x4000, entry, base, main.len() as u32]));
    put(&mut rom, 0x48, &words(&[list, 4 * files.len() as u32, place, 4 * table.len() as u32]));
    rom
}

pub fn nes_rom(prg: &[u8], mapper: u8) -> Vec<u8> {
    [b"NES\x1a".to_vec(), vec![(prg.len() / 0x4000) as u8, 0, (mapper & 15) << 4, mapper & 0xF0], vec![0; 8], prg.to_vec()].concat()
}

pub fn nes_program() -> Vec<u8> {
    let mut code = fill(vec![0xA9, 0, 0x8D, 0, 0x20, 0x20, 0x10, 0xC0, 0x4C, 0x08, 0xC0], 15, 0xEA); // C000 reset
    code.push(0x60);
    code.extend([0xA5, 0x10, 0x18, 0x69, 0x05, 0x85, 0x10, 0x60]); // C010 add
    code = fill(code, 32, 0xEA);
    code.extend([0xE6, 0x11, 0x40]); // C020 nmi
    [fill(code, 0x3FFA, 0xFF), halves(&[0xC020, 0xC000, 0xC022])].concat()
}

/// A bank with one function at 8004.
pub fn nes_bank() -> Vec<u8> {
    fill(vec![0x20, 0x04, 0x80, 0x60, 0xA2, 0x07, 0x86, 0x12, 0x60], 0x4000, 0xFF)
}

pub fn genesis_rom() -> Vec<u8> {
    let mut rom = vec![0; 0x4000];
    put(&mut rom, 0, &[0xFF, 0xFF, 0xFE, 0, 0, 0, 2, 0]);
    put(&mut rom, 120, &[0, 0, 2, 0x40]);
    put(&mut rom, 0x100, &[&b"SEGA"[..], b" MEGA DRIVE "].concat());
    put(&mut rom, 0x200, &[0x31, 0xFC, 0x12, 0x34, 0, 0x10, 0x4E, 0xB9, 0, 0, 2, 0x20, 0x60, 0xFE, 0x4E, 0x75]);
    put(&mut rom, 0x21E, &[0x4E, 0x75]);
    put(&mut rom, 0x220, &[0x5A, 0x78, 0, 0x10, 0x4E, 0x75]);
    put(&mut rom, 0x240, &[0x52, 0x78, 0, 0x10, 0x4E, 0x73]);
    rom
}

/// The other way in which Genesis games are stored: a head, and in each block first the odd bytes.
pub fn interleaved(rom: &[u8]) -> Vec<u8> {
    let every = |b: &[u8], from: usize| b.iter().skip(from).step_by(2).copied().collect::<Vec<u8>>();
    [vec![0; 512], rom.chunks(0x4000).flat_map(|b| [every(b, 1), every(b, 0)].concat()).collect()].concat()
}
