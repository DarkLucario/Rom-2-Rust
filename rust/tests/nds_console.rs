//! The DS in Rust (`console_base/nds`) beside melonDS: the same cartridges, buttons and touches must give the same pictures, the same save and the same memory.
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
#[path = "../../console_base/nds/mod.rs"]
mod nds;

use nds::Console;
use std::path::{Path, PathBuf};
use std::process::Command;

const SAVE: usize = 0x8_0000;
const CLOCK: u64 = 1_767_323_045; // 2026-01-02 03:04:05

fn repo() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("..") }
fn melon() -> PathBuf { repo().join("headless/nds/nds-headless.exe") }

/// The two programs in one cartridge.
fn cartridge(arm9: &[u8], arm7: &[u8]) -> Vec<u8> {
    let mut rom = vec![0xFFu8; 0x10_0000];
    rom[..0x4000].fill(0);
    rom[..16].copy_from_slice(b"HEADLESS\0\0\0\0CPUE");
    for (at, v) in [0x8000, 0x0200_0000, 0x0200_0000, arm9.len() as u32, 0x4_0000, 0x0238_0000, 0x0238_0000, arm7.len() as u32].into_iter().enumerate() {
        rom[0x20 + at * 4..0x24 + at * 4].copy_from_slice(&v.to_le_bytes());
    }
    rom[0x84..0x88].copy_from_slice(&0x4000u32.to_le_bytes());
    let mut crc = 0xFFFFu16;
    for b in &rom[..0x15E] {
        crc ^= *b as u16;
        (0..8).for_each(|_| crc = crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 });
    }
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom[0x8000..0x8000 + arm9.len()].copy_from_slice(arm9);
    rom[0x4_0000..0x4_0000 + arm7.len()].copy_from_slice(arm7);
    rom
}

/// Compiles and links one program for a place in memory.
fn build(folder: &Path, name: &str, source: &str, base: u32, cpu: &str) -> Vec<u8> {
    let clang = rom2rust::common::clang().unwrap();
    let (c, o, elf, bin) = (folder.join(format!("{name}.c")), folder.join(format!("{name}.o")), folder.join(format!("{name}.elf")), folder.join(format!("{name}.bin")));
    std::fs::write(&c, source).unwrap();
    std::fs::copy(repo().join("headless/nds/tests/both.h"), folder.join("both.h")).unwrap();
    let go = |c: &mut Command| { let said = c.output().unwrap(); assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr)); };
    let tool = |n: &str| Path::new(&clang).with_file_name(n);
    go(Command::new(&clang).args([&format!("--target={cpu}-none-eabi"), "-marm", "-Os", "-ffreestanding", "-fno-builtin", "-c"]).arg(&c).arg("-o").arg(&o));
    std::fs::write(folder.join("place.ld"), format!("SECTIONS {{ . = {base:#x}; .all : {{ *(.start) *(.text*) *(.rodata*) *(.data*) *(.bss*) *(COMMON) }} /DISCARD/ : {{ *(.ARM*) }} }}")).unwrap();
    go(Command::new(tool("ld.lld.exe")).arg("-T").arg(folder.join("place.ld")).arg(&o).arg("-o").arg(&elf));
    go(Command::new(tool("llvm-objcopy.exe")).args(["-O", "binary", "--set-section-flags", ".all=alloc,load,contents"]).arg(&elf).arg(&bin));
    std::fs::read(bin).unwrap()
}

const NAMES: [&str; 12] = ["A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y"];

/// Buttons and touch from a frame on, in the emulator's own form of script.
fn script(text: &str, frame: u32) -> (u16, Option<(u8, u8)>) {
    let (mut keys, mut touch) = (0, None);
    for line in text.lines() {
        let (from, what) = line.split_once(' ').unwrap();
        if from.parse::<u32>().unwrap() > frame { break }
        (keys, touch) = (0, None);
        for w in what.split('+') {
            if let Some(p) = w.strip_prefix("TOUCH:") { let (x, y) = p.split_once(',').unwrap(); touch = Some((x.parse().unwrap(), y.parse().unwrap())) }
            else if let Some(i) = NAMES.iter().position(|n| *n == w) { keys |= 1 << i }
        }
    }
    (keys, touch)
}

/// The colours as the emulator writes them: 6 bits spread over 8.
fn hash(screen: &[u32]) -> String {
    let h = screen.iter().flat_map(|p| [p & 63, p >> 6 & 63, p >> 12 & 63]).fold(0xCBF2_9CE4_8422_2325u64, |h, c| (h ^ (c << 2 | c >> 4) as u64).wrapping_mul(0x100_0000_01B3));
    format!("{h:016x}")
}

struct Theirs { rows: Vec<[String; 2]>, out: PathBuf }
fn theirs(folder: &Path, rom: &[u8], keys: &str, frames: u32, more: &[&str]) -> Theirs {
    let (file, input, out) = (folder.join("game.nds"), folder.join("keys.txt"), folder.join("out"));
    std::fs::write(&file, rom).unwrap();
    std::fs::write(&input, keys).unwrap();
    let said = Command::new(melon()).arg(&file).arg("--out").arg(&out).arg("--input").arg(&input).args(["--frames", &frames.to_string(), "--clock", &CLOCK.to_string(), "--no-sound"]).args(more).output().unwrap();
    assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
    let rows = std::fs::read_to_string(out.join("frames.tsv")).unwrap().lines().skip(1).map(|l| { let c: Vec<&str> = l.split('\t').collect(); [c[3].to_owned(), c[4].to_owned()] }).collect();
    Theirs { rows, out }
}

fn ready() -> bool {
    let ok = melon().is_file() && rom2rust::common::clang().is_ok();
    if !ok { eprintln!("SKIPPED: headless/nds is not built, or the Android NDK is not installed") }
    ok
}

/// Buttons, touch screen, clock and save chip, with the cartridge that tests the emulator: both processors work together.
#[test]
fn the_small_cartridge_plays_as_in_melonds() {
    if !ready() { return }
    let t = tempfile::tempdir().unwrap();
    let source = |n: &str| std::fs::read_to_string(repo().join("headless/nds/tests").join(n)).unwrap();
    let rom = cartridge(&build(t.path(), "arm9", &source("arm9.c"), 0x0200_0000, "armv5te"), &build(t.path(), "arm7", &source("arm7.c"), 0x0238_0000, "armv4t"));
    let keys = "3 RIGHT\n8 UP+L\n12 X\n15 Y+TOUCH:80,160\n20 TOUCH:255,0\n25 TOUCH:3,191\n30 A\n33 -\n36 START\n";
    let want = theirs(t.path(), &rom, keys, 45, &["--at", "45", "--ram"]);
    let mut c = Console::new(rom.clone(), None, SAVE, CLOCK).unwrap();
    for frame in 1..=45 {
        (c.nds.keys, c.nds.touch) = script(keys, frame);
        assert!(c.frame(), "frame {frame}: {:?}", c.nds.stopped);
        let got = [hash(&c.nds.video.screens[0]), hash(&c.nds.video.screens[1])];
        assert_eq!(got, want.rows[frame as usize - 1], "frame {frame}; first pixels {:x} {:x}", c.nds.video.screens[0][0], c.nds.video.screens[1][0]);
    }
    assert_eq!(c.nds.text, ["saved"]);
    assert!(c.nds.save.bytes == std::fs::read(want.out.join("end.sav")).unwrap(), "the save is another one");
    let shared = 0x30_0000..0x30_001B;
    assert_eq!(c.nds.ram[shared.clone()], std::fs::read(want.out.join("000045.main.bin")).unwrap()[shared], "touch, buttons and clock");

    let mut c = Console::new(rom, None, SAVE, CLOCK).unwrap();
    c.nds.keys = 4;
    assert!((0..10).any(|_| !c.frame()) && c.nds.stopped.as_deref() == Some("switched off"));
}

/// Programs write their network settings into the console's own flash chip and read them back until they are there.
#[test]
fn the_settings_memory_can_be_written() {
    let mut c = Console::new(cartridge(&[0; 4], &[0; 4]), None, SAVE, CLOCK).unwrap();
    let mut talk = |bytes: &[u8]| -> Vec<u8> {
        let out = bytes.iter().map(|b| {
            c.nds.write(1, 0x0400_01C0, 2, 0x8900);
            c.nds.write(1, 0x0400_01C2, 2, *b as u32);
            c.nds.read(1, 0x0400_01C2, 1) as u8
        }).collect();
        c.nds.write(1, 0x0400_01C0, 2, 0);
        out
    };
    talk(&[0x0A, 3, 0xFA, 0, 1, 2, 3]);
    assert_eq!(talk(&[3, 3, 0xFA, 0, 0, 0, 0])[4..], [0xFF; 3], "it is not open for writing yet");
    talk(&[6]);
    assert_eq!(talk(&[5, 0])[1] & 3, 2);
    talk(&[0x0A, 3, 0xFA, 0, 1, 2, 3]);
    assert_eq!(talk(&[3, 3, 0xFA, 0, 0, 0, 0])[4..], [1, 2, 3]);
    assert_eq!(talk(&[5, 0])[1] & 3, 0, "it closes by itself");
    assert_eq!(talk(&[0x9F, 0, 0, 0])[1..], [0x20, 0x40, 0x12]);
}

/// The 3D queue reports by interrupt that it has room. The report cannot be cleared for as long as that is true and wanted.
#[test]
fn the_3d_queue_says_that_it_has_room() {
    const ROOM: u32 = 1 << 21;
    let mut c = Console::new(cartridge(&[0; 4], &[0; 4]), None, SAVE, CLOCK).unwrap();
    let raised = |c: &mut Console| c.nds.read(0, 0x0400_0214, 4) & ROOM != 0;
    assert!(!raised(&mut c));
    for when in [1 << 30, 2u32 << 30] { // less than half full, empty
        c.nds.write(0, 0x0400_0600, 4, when);
        assert!(raised(&mut c));
        assert_eq!(c.nds.read(0, 0x0400_0600, 4), when | 0x0600_0000);
        c.nds.write(0, 0x0400_0214, 4, ROOM);
        assert!(raised(&mut c));
        c.nds.write(0, 0x0400_0600, 4, 0);
        c.nds.write(0, 0x0400_0214, 4, ROOM);
        assert!(!raised(&mut c));
    }
}

/// Reading the cartridge by copying one word for each word that comes, over and over.
#[test]
fn a_repeated_copy_takes_every_word_of_the_cartridge() {
    let program: Vec<u8> = [0xEAFF_FFFEu32; 1].into_iter().chain((1..0x80).map(|i| i * 0x0101_0101)).flat_map(u32::to_le_bytes).collect();
    let mut c = Console::new(cartridge(&program, &[0xFE, 0xFF, 0xFF, 0xEA]), None, SAVE, CLOCK).unwrap();
    for (a, v) in [(0x0400_00B0, 0x0410_0010), (0x0400_00B4, 0x0210_0000), (0x0400_00B8, 0xAF00_0001)] { c.nds.write(0, a, 4, v) }
    for (i, b) in [0xB7, 0, 0, 0x80, 0, 0, 0, 0].into_iter().enumerate() { c.nds.write(0, 0x0400_01A8 + i as u32, 1, b) }
    c.nds.write(0, 0x0400_01A4, 4, 0xA100_0000);
    assert!(c.frame());
    assert_eq!(c.nds.read(0, 0x0400_01A4, 4) >> 31, 0, "it still waits");
    assert!(c.nds.ram[0x10_0000..0x10_0200] == program[..]);
}

/// Shows one random picture after the other, six frames each. What is in it goes by the kind of the scene.
const PICTURES: &str = r#"
#include "both.h"
__attribute__((naked, section(".start"))) void start(void) { __asm__("ldr sp, =0x02200000\n b play\n .ltorg\n"); }
static u32 seed = SEED;
static u32 rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }
static u32 below(u32 n) { return (rnd() >> 8 & 0xFFFF) * n >> 16; }
static u32 frames;
static void next(void) { while (R16(0x04000006) >= 192); while (R16(0x04000006) < 192); ++frames; }
static void until(u32 n) { while (frames < n) next(); }
static void banks(const u8* b) { for (int i = 0; i < 7; ++i) R8(0x04000240 + i) = b[i]; R8(0x04000248) = b[7]; R8(0x04000249) = b[8]; }
/* A..I. In all of them each part of the picture has some memory. */
static const u8 USES[4][9] = {
	{ 0x81, 0x82, 0x84, 0x84, 0x84, 0x8D, 0x80, 0x82, 0x83 },
	{ 0x81, 0x89, 0x91, 0x84, 0x82, 0x84, 0x8D, 0x81, 0x81 },
	{ 0x80, 0x81, 0x89, 0x99, 0x82, 0x84, 0x85, 0x81, 0x82 },
	{ 0x82, 0x8A, 0x84, 0x80, 0x81, 0x91, 0x99, 0x82, 0x82 },
};
/* The four large ones can be written by a capture. */
static const u8 OPEN[9] = { 0x80, 0x80, 0x80, 0x80, 0x81, 0x82, 0x8A, 0x81, 0x82 };
static u32 turn(void) { return below(3) ? (u16) (below(0x400) - 0x200) : (u16) (below(2) * 0x100); }
static void engine(u32 at, int kind, int main) {
	static const u8 MODES[] = { 0, 1, 3, 6, 0, 0, 1, 2, 4, 5, 5, 0 };
	u32 mode = MODES[kind], show = 0x10000 | mode;
	if (kind == 2) mode = 3 + below(3), show = 0x10000 | mode;
	if (kind == 3 && !main) mode = 5, show = 0x10000 | mode;
	if (kind >= 10) mode = below(main ? 7 : 6), show = 0x10000 | mode;
	if (kind < 4 || kind > 5) show |= below(16) << 8 | below(8) << 24 | below(8) << 27 | (rnd() & 0x40000000);
	if (kind >= 4) show |= 0x1000 | (rnd() & 0x80700070 & ~0x20);
	if (kind == 5) show = (show & ~0x60) | (below(3) << 5);
	if (kind >= 6) show |= (rnd() & 0xE000);
	for (int i = 0; i < 4; ++i) R16(at + 8 + i * 2) = (rnd() & 0xFFBF) | (kind >= 9 ? rnd() & 0x40 : 0);
	for (int i = 0; i < 8; ++i) R16(at + 0x10 + i * 2) = rnd();
	for (int n = 0; n < 2; ++n) {
		for (int i = 0; i < 4; ++i) R16(at + 0x20 + n * 16 + i * 2) = turn();
		R32(at + 0x28 + n * 16) = below(0x20000) - 0x8000;
		R32(at + 0x2C + n * 16) = below(0x20000) - 0x8000;
	}
	for (int i = 0; i < 4; ++i) R16(at + 0x40 + i * 2) = i < 2 ? rnd() : below(192) << 8 | below(193);
	R16(at + 0x48) = rnd() & 0x3F3F; R16(at + 0x4A) = rnd() & 0x3F3F;
	R16(at + 0x4C) = kind >= 9 ? rnd() : 0;
	u32 mix = kind >= 7 ? rnd() & 0x3FFF : 0;
	/* Not the ground as the upper colour: with nothing under it melonDS mixes in what the other screen left there. */
	if ((mix >> 6 & 3) == 1) mix &= ~0x20;
	R16(at + 0x50) = mix;
	R16(at + 0x52) = rnd() & 0x1F1F; R16(at + 0x54) = below(32);
	R16(at + 0x6C) = kind >= 8 && below(3) == 0 ? below(4) << 14 | below(32) : 0;
	if (kind == 8 && main && below(2)) show = (show & ~0x30000) | 0x20000 | below(4) << 18;
	if (kind == 11 && main) show |= below(4) << 18;
	R32(at) = show;
}
void play(void) {
	R16(0x04000304) = 0x8203;
	R32(0x04000000) = R32(0x04001000) = 0;
	static const u8 ALL[9] = { 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80 };
	banks(ALL);
	for (u32 i = 0; i < 0xA4000; i += 4) {
		if (!(i & 0xFFF) && R16(0x04000006) >= 192) { while (R16(0x04000006) >= 192); ++frames; }
		u32 v = rnd();
		R32(0x06800000 + i) = v & 0x300 ? v : 0;
	}
	/* Both consoles count frames from the same moment on. */
	SHARED->order = 1;
	while (SHARED->extra < FIRST) ;
	frames = SHARED->extra;
	for (u32 scene = 0;; ++scene) {
		until(FIRST + scene * 6 + 1);
		int kind = scene % 12;
		SHARED->found = kind;
		R32(0x04000064) = 0;
		banks(kind == 11 ? OPEN : USES[below(4)]);
		for (int i = 0; i < 0x800; i += 4) R32(0x05000000 + i) = rnd();
		for (int i = 0; i < 0x800; i += 8) {
			u32 a = rnd(), b = rnd(), way = kind == 5 ? 3 : kind == 4 ? 0 : below(4);
			if (way == 2 && kind < 6) way = 0;
			a = (a & ~0x1C00) | way << 10 | (kind >= 9 ? rnd() & 0x1000 : 0);
			if ((a >> 14 & 3) == 3) a &= ~0x8000;
			R32(0x07000000 + i) = a;
			R32(0x07000004 + i) = (b & 0xFFFF) | turn() << 16;
		}
		R16(0x04000304) = 0x203 | (rnd() & 0x8000);
		engine(0x04000000, kind, 1);
		engine(0x04001000, kind, 0);
		/* A frame later: until then a window can still be open from the scene before. */
		until(FIRST + scene * 6 + 2);
		if (kind == 10 && below(2)) R32(0x04000064) = (rnd() & 0x6C3F1F1F) | 0x80000000;
		if (kind == 11) {
			/* What was kept, as a picture. Without its sources 3D and main memory. */
			u32 keep = (rnd() & 0x6C3F1F1F) | 0x80000000;
			R32(0x04000064) = keep;
			until(FIRST + scene * 6 + 4);
			R32(0x04000000) = 0x20000 | (keep >> 16 & 3) << 18;
			R16(0x0400006C) = 0;
		}
	}
}
"#;
/// Counts the frames for the first processor.
const COUNTS: &str = r#"
#include "both.h"
__attribute__((naked, section(".start"))) void start(void) { __asm__("ldr sp, =0x0380FD80\n b play\n .ltorg\n"); }
void play(void) { for (u32 n = 0;;) { while (R16(0x04000006) >= 192); while (R16(0x04000006) < 191); SHARED->extra = ++n; while (R16(0x04000006) < 192); } }
"#;
const FIRST: u32 = 60;

#[test]
fn random_pictures_are_as_in_melonds() {
    if !ready() { return }
    let seeds = std::env::var("ROM2RUST_SEED").map_or((1u32..=6).collect(), |s| vec![s.parse().unwrap()]);
    let scenes = std::env::var("ROM2RUST_SCENES").ok().and_then(|s| s.parse().ok()).unwrap_or(36);
    let kinds = ["text", "turned", "more", "large", "sprites", "picture sprites", "windows", "blending", "brightness", "mosaic", "all", "captured"];
    let results: Vec<(u32, u32, usize, usize)> = std::thread::scope(|s| seeds.iter().map(|&seed| s.spawn(move || {
        let t = tempfile::tempdir().unwrap();
        let main = PICTURES.replace("SEED", &format!("{}u", seed.wrapping_mul(0x9E37_79B9) | 1)).replace("FIRST", &FIRST.to_string());
        let rom = cartridge(&build(t.path(), "arm9", &main, 0x0200_0000, "armv5te"), &build(t.path(), "arm7", COUNTS, 0x0238_0000, "armv4t"));
        let frames = FIRST + scenes * 6;
        let shown: Vec<String> = (0..scenes).map(|i| (FIRST + i * 6 + 5).to_string()).collect();
        let want = theirs(t.path(), &rom, "1 -\n", frames, &["--at", &shown.join(",")]);
        let mut c = Console::new(rom, None, SAVE, CLOCK).unwrap();
        let mut wrong = vec![];
        for frame in 1..=frames {
            assert!(c.frame(), "{:?}", c.nds.stopped);
            if frame <= FIRST || (frame - FIRST) % 6 != 5 { continue }
            let scene = (frame - FIRST) / 6;
            for n in 0..2 {
                if hash(&c.nds.video.screens[n]) != want.rows[frame as usize - 1][n] {
                    wrong.push((seed, scene, n, c.nds.ram[0x30_0010] as usize));
                    if let Some(to) = std::env::var_os("ROM2RUST_KEEP") {
                        let to = PathBuf::from(to);
                        std::fs::create_dir_all(&to).unwrap();
                        let name = format!("{seed}-{scene:03}-{:02}-{n}", c.nds.ram[0x30_0010]);
                        std::fs::copy(want.out.join(format!("{frame:06}.png")), to.join(format!("{name}.png"))).unwrap();
                        let rgb: Vec<u8> = c.nds.video.screens[n].iter().flat_map(|p| [p & 63, p >> 6 & 63, p >> 12 & 63]).map(|c| (c << 2 | c >> 4) as u8).collect();
                        std::fs::write(to.join(format!("{name}.rgb")), rgb).unwrap();
                        let io: Vec<u8> = (0..0x70).map(|i| c.nds.io_byte(n as u32, i)).chain(c.nds.video.banks).chain(c.nds.video.sprites.iter().copied()).collect();
                        std::fs::write(to.join(format!("{name}.regs")), io).unwrap();
                    }
                }
            }
        }
        wrong
    })).collect::<Vec<_>>().into_iter().flat_map(|x| x.join().unwrap()).collect());
    let total = seeds.len() * scenes as usize * 2;
    let by: Vec<String> = kinds.iter().enumerate().map(|(k, name)| format!("{name} {}", results.iter().filter(|r| r.3 == k).count())).collect();
    println!("{} of {total} pictures differ: {}", results.len(), by.join(", "));
    assert!(results.is_empty(), "{} of {total} pictures differ: {}\nseed, scene, screen: {:?}", results.len(), by.join(", "), &results[..results.len().min(30)]);
}

/// A game of your own beside melonDS: `ROM2RUST_GAME=game.nds`, and if you like `ROM2RUST_FRAMES`, `ROM2RUST_INPUT=keys.txt` and `ROM2RUST_KEEP=FOLDER`.
/// Says which pictures melonDS does not show too, and what the game asked for that the console does not have. It fails only when the console stops by itself.
#[test]
fn a_game_beside_melonds() {
    let Some(game) = std::env::var_os("ROM2RUST_GAME") else { return };
    if !ready() { return }
    let t = tempfile::tempdir().unwrap();
    let number = |n: &str, or: u32| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let (frames, every) = (number("ROM2RUST_FRAMES", 600), number("ROM2RUST_EVERY", 60));
    let keys = std::env::var_os("ROM2RUST_INPUT").map_or("1 -\n".into(), |f| std::fs::read_to_string(f).unwrap());
    let rom = std::fs::read(game).unwrap();
    let shown: Vec<String> = (1..=frames / every).map(|i| (i * every).to_string()).collect();
    let keep = std::env::var_os("ROM2RUST_KEEP").map(PathBuf::from);
    let mut c = Console::new(rom.clone(), None, SAVE, CLOCK).unwrap();
    let (want, began) = (theirs(t.path(), &rom, &keys, frames, &["--at", &shown.join(",")]), std::time::Instant::now());
    let (mut same, mut said) = ([0; 2], 0);
    // A game is not in step to the frame: does a picture come up in melonDS at any time?
    let known: [std::collections::HashSet<&String>; 2] = std::array::from_fn(|n| want.rows.iter().map(|r| &r[n]).collect());
    let mut seen: [std::collections::BTreeMap<String, u32>; 2] = Default::default();
    let mut runs: Vec<(u32, u32, [bool; 2])> = vec![];
    for frame in 1..=frames {
        (c.nds.keys, c.nds.touch) = script(&keys, frame);
        let went = c.frame();
        let equal: [bool; 2] = std::array::from_fn(|n| {
            let h = hash(&c.nds.video.screens[n]);
            let yes = known[n].contains(&h);
            seen[n].entry(h).or_insert(frame);
            yes
        });
        (0..2).for_each(|n| same[n] += equal[n] as u32);
        match runs.last_mut() { Some(r) if r.2 == equal => r.1 = frame, _ => runs.push((frame, frame, equal)) }
        for what in c.nds.missing.iter().skip(if c.nds.missing.len() > said { 0 } else { usize::MAX }) { println!("frame {frame}: asked so far for {what}") }
        said = c.nds.missing.len();
        if frame % every == 0 {
            println!("frame {frame}: main processor {:08x}, second {:08x}", c.cpu[0].regs[15], c.cpu[1].regs[15]);
            if let Some(to) = &keep {
                std::fs::create_dir_all(to).unwrap();
                std::fs::copy(want.out.join(format!("{frame:06}.png")), to.join(format!("{frame:06}.png"))).unwrap();
                let rgb: Vec<u8> = c.nds.video.screens.iter().flatten().flat_map(|p| [p & 63, p >> 6 & 63, p >> 12 & 63]).map(|c| (c << 2 | c >> 4) as u8).collect();
                std::fs::write(to.join(format!("{frame:06}.rgb")), rgb).unwrap();
            }
        }
        if !went { for l in &c.nds.text { println!("{l}") } panic!("frame {frame}: stopped: {:?}, main processor {:08x}, second {:08x}", c.nds.stopped, c.cpu[0].regs[15], c.cpu[1].regs[15]) }
    }
    for (a, b, e) in &runs { println!("frames {a} to {b}: upper screen {}, lower {}", ["not in melonDS", "known"][e[0] as usize], ["not in melonDS", "known"][e[1] as usize]) }
    for n in 0..2 { println!("{} screen: {} of {frames} frames and {} of {} different pictures are also in melonDS", ["upper", "lower"][n], same[n], seen[n].keys().filter(|h| known[n].contains(h)).count(), seen[n].len()) }
    println!("{:?} for {frames} frames", began.elapsed());
}
