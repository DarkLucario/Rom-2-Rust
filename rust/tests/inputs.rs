//! Reading what comes in: cartridges, headers, relatives, story scripts and C sources. All examples are made here.
mod both;
use both::roms::*;
use both::*;
use rom2rust::chance::Chance;
use rom2rust::roms::{self, Rom};
use rom2rust::story::{self, Op, SHORT, WIDE};
use rom2rust::{bytes, intake, relatives, sources, split};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn sha(b: &[u8]) -> String {
    bytes::hex(&Sha1::digest(b))
}

fn about(made: Result<Option<Rom>, String>) -> Value {
    let r = match made {
        Err(e) => return json!(format!("ERROR {e}")),
        Ok(None) => return Value::Null,
        Ok(Some(r)) => r,
    };
    let yes = |x: bool| if x { "True" } else { "False" };
    let mut out = vec![format!("{:x} {} {} {}", r.base, r.processor, yes(r.writable), sha(&r.image))];
    out.extend(r.notes);
    out.extend(r.parts.iter().map(|p| format!("{} {:x} {} {}", p.name, p.at, yes(p.shared), sha(&p.body))));
    out.extend(r.plan);
    json!(out.join("\n"))
}

/// Nonsense that looks like code for Thumb.
fn thumb(r: &mut Chance) -> Vec<u8> {
    halves(&(0..6000).flat_map(|_| match r.below(10) {
        0 => vec![0xB500], 1 => vec![0xBD00], 2 => vec![0x4770], 3 => vec![0x46C0], 4 => vec![0], 5 => vec![0xF000 | r.below(8) as u16, 0xF800 | r.below(2048) as u16], 6 => vec![0xF7FF, 0xE800 | r.below(2048) as u16],
        7 => vec![0x4800 | r.below(40) as u16], 8 => vec![0xE7FE], _ => vec![r.below(65536) as u16],
    }).collect::<Vec<_>>())
}

/// And for ARM.
fn arm(r: &mut Chance, base: u32) -> Vec<u8> {
    words(&(0..3000u32).flat_map(|i| match r.below(10) {
        0 => vec![base + r.below(0x9000) as u32], 1 => vec![0xE92D4010], 2 => vec![0xE12FFF1E], 3 => vec![0xE8BD8010], 4 => vec![0xEB000000 | r.below(4000) as u32], 5 => vec![0xFA000000 | r.below(1 << 25) as u32],
        6 => vec![(r.below(0x8000) as u32 * 2 + 1).wrapping_sub(i * 4)], 7 => vec![0x03000000 + r.below(400) as u32 * 4], _ => vec![0xE59FC008, 0xE2400008, 0xE08FC00C, 0xE12FFF1C, r.below(4000) as u32],
    }).collect::<Vec<_>>())
}

fn distances(r: &mut Chance) -> Vec<u8> {
    words(&(0..200).map(|_| if r.below(2) == 0 { 0 } else { (r.below(0x4000) as u32 * 2 + 1).wrapping_sub(0x9000) }).collect::<Vec<_>>())
}

/// Cartridges of every kind, whole, cut off and damaged.
fn examples() -> Vec<(String, Vec<u8>)> {
    let (mut r, mut all) = (Chance::new(4), vec![]);
    for (mapper, count) in [(0, 0), (2, 2), (4, 5), (5, 3), (7, 3), (66, 7), (206, 1)] {
        let banks: Vec<u8> = (0..count).flat_map(|_| [nes_bank()[..0x2000].to_vec(), noise(&mut r, 0x2000)].concat()).collect();
        all.push((format!("{mapper}.nes"), nes_rom(&[banks, nes_program()].concat(), mapper)));
    }
    let g = genesis_rom();
    all.push(("b.smd".into(), interleaved(&g)));
    let some: [&[u8]; 7] = [b"\x4e\xb9\0\0", b"\x61\x10", b"\x4e\x75", b"\x48\xe7", b"\x61\0\xff\xf0", b"\x4e\xba\x01\0", b"\x12\x34"];
    all.push(("c.md".into(), [g[..0x300].to_vec(), (0..9000).flat_map(|_| r.one(&some).to_vec()).collect()].concat()));
    all.push(("a.md".into(), g));
    for i in 0..20u32 {
        let head = [vec![0; 0xC0], words(&[0, 0x08005000 + i * 4, 0x03000000, 0x400])].concat();
        all.push((format!("r{i}.gba"), [head, thumb(&mut r), arm(&mut r, 0x08000000), distances(&mut r), distances(&mut r)].concat()));
        let main = [thumb(&mut r), arm(&mut r, 0x02000000)].concat();
        let (one, two) = (arm(&mut r, 0x02080000)[..0x5000].to_vec(), thumb(&mut r));
        all.push((format!("r{i}.nds"), ds_rom(&main, 0x02000000, &[(0x02080000, 0x5000, one, false), (0x02080000, 0x5000, two, false)], 0x02000000)));
    }
    for (name, data) in all.clone() {
        for i in 0..2 {
            let mut data = data.clone();
            for _ in 0..1 + r.below(39) {
                let at = if r.below(2) == 0 { r.below(data.len()) } else { r.below(data.len().min(0x200)) };
                data[at] = r.below(256) as u8;
            }
            if i == 0 {
                data.truncate(r.below(data.len()));
            }
            all.push((format!("x{i}{name}"), data));
        }
    }
    all
}

#[test]
fn cartridges() {
    let t = tempfile::tempdir().unwrap();
    let all = examples();
    let mut ram = noise(&mut Chance::new(9), 0x8000);
    put(&mut ram, 0x100, &all.iter().find(|x| x.0 == "r1.gba").unwrap().1[0x7000..0x7400]);
    fs::write(t.path().join("m.iwram.bin"), ram).unwrap();
    let (mut said, mut good) = (serde_json::Map::new(), 0);
    for (name, data) in &all {
        let p = t.path().join(name);
        fs::write(&p, data).unwrap();
        let kind = match p.extension().unwrap().to_str().unwrap() { "md" | "smd" => "genesis", x => x };
        for (memory, what) in [("", ""), (t.path().join("m").to_str().unwrap(), ", with memory")] {
            let x = about(roms::prepare(&p, kind, memory));
            good += !x.as_str().unwrap().starts_with("ERROR") as usize;
            let short = if x.as_str().unwrap().starts_with("ERROR") { x } else { json!(sha(x.as_str().unwrap().as_bytes())[..12]) };
            if memory.is_empty() || kind == "gba" { said.insert(format!("{name}{what}"), short); }
        }
    }
    assert!(good > 200, "{good}");
    said.iter().collect::<Vec<_>>().chunks(40).for_each(|x| known("cartridges", &x.iter().map(|(k, v)| format!("{k} {v}")).collect()));
    // what Ghidra gets
    let rom = roms::prepare(&t.path().join("r1.nds"), "nds", "").unwrap().unwrap();
    let a = t.path().join("new");
    fs::create_dir(&a).unwrap();
    let (image, import, scripts) = roms::ghidra_arguments(&rom, "é b!(1).nds", &a).unwrap();
    known("Ghidra", &json!([steady(&image.to_string_lossy()), import.iter().map(|x| steady(x)).collect::<Vec<_>>(), scripts.iter().map(|x| steady(x)).collect::<Vec<_>>()]));
    known_files("files for Ghidra", &a, |_| true, steady);
}

fn error<T>(made: Result<T, String>) -> String {
    made.err().expect("this has to be refused")
}

#[test]
fn packed_programs() {
    let mut r = Chance::new(5);
    let text = [vec![0; 200], (0..900).flat_map(|_| match r.below(4) { 0 => b"attack".to_vec(), 1 => b"defend".to_vec(), 2 => b"item".to_vec(), _ => vec![r.below(256) as u8] }).collect()].concat();
    let packed = pack(&text, 64);
    assert!(packed.len() * 10 < text.len() * 8);
    assert_eq!(roms::unpack(&packed).unwrap(), text);
    let plain = [b"plain program".to_vec(), vec![0; 8]].concat();
    assert_eq!(roms::unpack(&plain).unwrap(), plain);
    error(roms::unpack(&[&packed[..packed.len() - 8], &words(&[0xFFFFFFFF, 5])].concat()));
    error(roms::unpack(&[vec![0xFF; 40], words(&[8 << 24 | 48, 9000])].concat()));
}

#[test]
fn what_is_refused() {
    assert!(error(roms::nds(&ds_rom(&noise(&mut Chance::new(1), 0x4000), 0x2000000, &[], 0x2000000))).contains("encrypted"));
    let mut dsi = ds_rom(&[0; 0x4000], 0x2000000, &[], 0x2000000);
    let cut = dsi[..0x5000].to_vec();
    (dsi[0x12], dsi[0x1C]) = (3, 3);
    assert!(error(roms::nds(&dsi)).contains("encrypted"));
    error(roms::nds(&cut));
    error(roms::nds(&[0; 0x300]));
    error(roms::gba(b"x", ""));
    error(roms::nes(b"NES\x1a"));
    let nes = nes_rom(&[0; 0x4000], 0);
    error(roms::nes(&nes[..nes.len() - 9]));
    error(roms::genesis(&[0; 0x400], false));
    assert!(error(roms::nes(&nes_rom(&[0; 0x10000], 5))).contains("mapper 5"));
}

#[test]
fn interleaved_genesis_files() {
    assert_eq!(roms::genesis(&interleaved(&genesis_rom()), true).unwrap().image, genesis_rom());
}

/// push {lr}; bl to its own start; pop {pc}
const CALLS_ITSELF: [u16; 4] = [0xB500, 0xF7FF, 0xFFFD, 0xBD00];

fn starts(data: &[u8]) -> BTreeSet<u32> {
    roms::arm_functions(&[("-", 0x08000000, data)], &|_| vec!["-".into()]).into_iter().map(|x| x.1).collect()
}

/// 20 small functions, then 4 MB of noise. Junk starts in the noise once made Ghidra run out of memory.
#[test]
fn graphics_in_a_large_rom_are_not_taken_for_code() {
    let found = starts(&[halves(&CALLS_ITSELF.repeat(20)), noise(&mut Chance::new(7), 4 << 20)].concat());
    assert_eq!(found.iter().copied().filter(|a| *a < 0x080000A0).collect::<Vec<_>>(), (0..20).map(|i| 0x08000000 + 8 * i).collect::<Vec<_>>());
    assert!(!found.iter().any(|a| *a >= 0x080040A0));
}

/// ldr r0,[pc]; bx lr; then the constant, and behind it the next function. A stray number in the data has the address of the constant.
#[test]
fn a_constant_is_no_function() {
    let mut data = vec![0; 0x1000];
    put(&mut data, 0x200, &[halves(&CALLS_ITSELF.repeat(5)), halves(&[0x4800, 0x4770]), words(&[0x03001B90]), halves(&[0x2001, 0x4770, 0x2002, 0x4770])].concat());
    put(&mut data, 0x800, &words(&[0x0800022D, 0x08000235]));
    let found = starts(&data);
    assert!(!found.contains(&0x0800022C) && found.contains(&0x08000234), "{found:x?}");
}

#[test]
fn a_link_cable_program_runs_from_ram() {
    assert_eq!([0x02000080, 0x08000080].map(|x| roms::gba(&words(&[x; 64]), "").unwrap().base), [0x02000000, 0x08000000]);
}

#[test]
fn code_that_the_start_copies_to_ram() {
    let (push, back) = (0xE92D4010, 0xE12FFF1E);
    let block = words(&[&[push, 0xE3A00001, 0xE8BD4010, back, 0xE3A03640, back, 0x12345678, push, 0xE8BD8010][..], &[0; 16]].concat());
    let cart = |size: u32, body: &[u8]| [fill([vec![0; 192], words(&[back, 0x08001000, 0x03000000, size, 0x03000010, 0x0300001C])].concat(), 0x1000, 0), body.to_vec(), words(&[0x08000000; 4])].concat();
    let whole = cart(103, &block);
    let places = |data: &[u8]| roms::copied(data, "").unwrap().into_iter().map(|x| (x.0, x.1, x.2)).collect::<Vec<_>>();
    assert_eq!(places(&whole), [(0x08001000, 0x03000000, 100)]);
    let rom = roms::gba(&whole, "").unwrap();
    assert_eq!(rom.parts.iter().map(|p| (p.name.as_str(), p.at, p.body.len())).collect::<Vec<_>>(), [("iwram_code", 0x03000000, 100)]);
    let starts: BTreeSet<&str> = rom.plan.iter().filter(|x| x.starts_with("code\tiwram_code")).map(|x| x.split('\t').nth(2).unwrap()).collect();
    assert_eq!(starts, BTreeSet::from(["3000000", "3000010", "300001c"])); // the second one saves no registers
    assert!(places(&cart(103, &noise(&mut Chance::new(3), 100))).is_empty(), "packed or only data");
    assert!(places(&cart(0x7FFFFFFF, &block)).is_empty());
}

#[test]
fn code_that_the_program_copies_later() {
    let code = words(&[0xE3A03640, 0xE92D4010, 0xE3A00001, 0xE3A01002, 0xE3A02003, 0xE0800001, 0xE0800002, 0xE8BD4010, 0xE12FFF1E]);
    let data = [vec![0; 0x1000], words(&[0x12345678]), code.clone(), words(&[0x03000100, 0x03000200])].concat();
    let mut ram = vec![0; 0x8000];
    put(&mut ram, 0xFC, &words(&[0x12345678])); // the same as in the ROM by chance
    put(&mut ram, 0x100, &code);
    put(&mut ram, 0x300, &code); // the ROM never names the second place
    let t = tempfile::tempdir().unwrap();
    fs::write(t.path().join("7.iwram.bin"), ram).unwrap();
    let found = roms::copied(&data, t.path().join("7").to_str().unwrap()).unwrap();
    assert_eq!(found.iter().map(|x| (x.0, x.1, x.2 as usize)).collect::<Vec<_>>(), [(0x08001004, 0x03000100, code.len())]);
    assert!(roms::copied(&data, "").unwrap().is_empty());
}

/// A disc with these files, of which some may be in one folder.
fn iso(files: &[(&str, Vec<u8>)], system: &[u8]) -> Vec<u8> {
    let record = |name: &str, at: usize, n: usize, folder: bool| {
        let mut b = vec![0; 33 + name.len() + (name.len() + 1) % 2];
        b[0] = b.len() as u8;
        put(&mut b, 2, &(at as u32).to_le_bytes());
        put(&mut b, 10, &(n as u32).to_le_bytes());
        (b[25], b[32]) = (folder as u8 * 2, name.len() as u8);
        put(&mut b, 33, name.as_bytes());
        b
    };
    let mut out = vec![0; 0x20 * 2048];
    put(&mut out, 0x8001, b"CD001");
    put(&mut out, 0x8008, &fill(system.to_vec(), 8, b' '));
    put(&mut out, 0x8028, b"VOLUME ONE");
    let (mut root, mut sub, mut folder) = (vec![], vec![], "");
    for (name, data) in files {
        let (up, last) = name.rsplit_once('/').unwrap_or(("", name));
        let r = record(&format!("{last};1"), out.len() / 2048, data.len(), false);
        if up.is_empty() { root.extend(r) } else { (sub.extend(r), folder = up).0 }
        out = padded([out, data.clone()].concat(), 2048);
    }
    if !sub.is_empty() {
        root.extend(record(folder, 19, 2048, true));
        put(&mut out, 19 * 2048, &sub);
    }
    put(&mut out, 18 * 2048, &root);
    put(&mut out, 16 * 2048 + 156, &record("\0", 18, 2048, true)[..34]);
    out
}

fn at(before: usize, mark: &[u8]) -> Vec<u8> {
    [vec![0; before], mark.to_vec()].concat()
}

#[test]
fn what_a_file_is() {
    let mut r = Chance::new(4);
    let elf = |e: u8, machine: u16, flags: u32, seven: u8| {
        let two = |x: u16| if e == 1 { x.to_le_bytes() } else { x.to_be_bytes() };
        let four = |x: u32| if e == 1 { x.to_le_bytes() } else { x.to_be_bytes() };
        [&b"\x7fELF"[..], &[1, e, 1, seven], &[0; 10], &two(machine), &[0; 16], &four(flags), &[0; 20]].concat()
    };
    let mut all: Vec<(String, Vec<u8>)> = [
        ("psp.iso", iso(&[("SYSDIR/EBOOT.BIN", [b"~PSP".to_vec(), vec![0; 99]].concat()), ("SYSDIR/BOOT.BIN", vec![0; 99]), ("SYSDIR/A.PRX", [b"\x7fELF".to_vec(), vec![0; 3000]].concat()), ("SYSDIR/B.PRX", b"~SCE".to_vec())], b"PSP GAME")),
        ("ps3.iso", iso(&[("PS3_GAME/X", b"x".to_vec())], b"")), ("ps2.iso", iso(&[("SYSTEM.CNF", b"BOOT2 = x".to_vec())], b"")), ("ps1.bin", iso(&[("system.cnf", b"BOOT = x".to_vec())], b"")), ("none.iso", iso(&[("A", b"x".to_vec())], b"")),
        ("box.iso", fill(at(0x10000, b"MICROSOFT*XBOX*MEDIA"), 0x11000, 0)), ("a.gba", fill([vec![0; 0xA0], b"TESTGAME".to_vec()].concat(), 0x400, 0)),
        ("a.nds", ds_rom(&[1; 700], 0x02000000, &[], 0x02000000)), ("a.nes", nes_rom(&nes_program(), 4)), ("a.md", genesis_rom()),
    ].map(|(n, d)| (n.to_owned(), d)).into();
    let windows = [&b"MZ"[..], &[0; 58], &64u32.to_le_bytes(), b"PE\0\0\x64\x86", &[0; 30]].concat();
    let heads: [Vec<u8>; 29] = [b"FWS\x09".to_vec(), b"CWS".to_vec(), b"\0asm\x01\0\0\0".to_vec(), b"\0asm".to_vec(), windows, [&b"MZ"[..], &[0; 70]].concat(), b"PS-X EXE".to_vec(), b"~PSP".to_vec(), b"SCE\0".to_vec(), b"\xca\xfe\xba\xbe".to_vec(), b"WBFS".to_vec(), b"RVZ\x01".to_vec(),
        b"PFS0".to_vec(), b"CISO".to_vec(), b"\0PBP".to_vec(), [b"\x37\x80\x40\x12".to_vec(), b"N64 game title here ".repeat(4)].concat(), [&b"XEX2"[..], &[0; 16], &[0, 0, 0, 1, 0, 0, 3, 0xFF, 0, 0, 0, 0x40], &[0; 36], &[0, 1, 0, 1]].concat(), [&b"XEX2"[..], &[0; 60]].concat(),
        [at(0x1C, b"\xc2\x33\x9f\x3d"), b"Cube".repeat(30)].concat(), [at(0x18, b"\x5d\x1c\x9e\xa3"), b"Wii ".repeat(30)].concat(), at(0x100, b"NCSD"), at(0x100, b"HEAD"), vec![], b"x".to_vec(),
        elf(1, 8, 0x00A20000, 0), elf(1, 8, 0x00920000, 0), elf(2, 0x15, 0, 0x66), elf(1, 0x28, 0, 0), elf(1, 99, 0, 0)];
    all.extend(heads.into_iter().enumerate().map(|(i, h)| (format!("h{i}.bin2"), h)));
    for (i, e) in "apk aab ipa dol wbfs rvz nro nso nsp xci xex xiso 3ds cia iso cso pbp dsi gbc gb z64 sfc smc md cdi gdi saturn cue chd bin txt GBA NDS".split(' ').enumerate() {
        all.push((format!("e{i}.{e}"), noise(&mut r, 0x900 + 512 * (i % 2))));
        all.push((format!("s{i}.{e}"), b"ab".to_vec()));
    }
    let t = tempfile::tempdir().unwrap();
    let mut found = BTreeSet::new();
    for (name, data) in all {
        let file = t.path().join(&name);
        fs::write(&file, data).unwrap();
        let said = intake::detect_platform(&file).map_or_else(|e| json!(steady(&e)), |(id, facts)| { found.insert(id); json!([id, facts]) });
        known(&name, &said);
    }
    assert!(found.len() >= 25, "{found:?}");

    // the whole command, in a folder of its own
    let root = tempfile::tempdir().unwrap();
    for name in ["a.gba", "psp.iso", "h0.bin2", "h22.bin2"] {
        let file = t.path().join(name);
        same(&["intake".as_ref(), file.as_ref()], &[("ROM2RUST_ROOT", root.path().as_os_str())]);
        let out = root.path().join("output/intake");
        assert_eq!(files(&out).len(), 4);
        known_files(&format!("intake of {name}"), &out, |_| true, steady);
        fs::remove_dir_all(&out).unwrap();
    }
    let said = rust(&["intake".as_ref(), t.path().join("no").as_ref()], &[("ROM2RUST_ROOT", root.path().as_os_str())]);
    assert!(said.code == 1 && said.out.starts_with("Check failed: "));
}

const NAMES: [&str; 6] = ["walk", "heal", "shop", "fight", "save", "talk"];

/// Every function does another sum with its number, and calls the one before it.
fn game(numbers: &[u32], before: &str, twins: bool) -> String {
    let mut text = format!("typedef unsigned int u32;\n#define N __attribute__((noinline))\nvolatile u32 score;\nN u32 first(u32 a) {{ score += a; return score * 3; }}\n{before}");
    let mut last = if before.is_empty() { "first" } else { "added" };
    for (name, n) in NAMES.iter().zip(numbers) {
        let sums: String = (0..6).map(|i| format!(" a = (a << {}) ^ (a >> {}) ^ {};", 1 + (n >> i) % 7, 1 + (n >> (i + 2)) % 5, 3 + (n >> i) % 200)).collect();
        text += &format!("N u32 {name}(u32 a) {{{sums} return {last}(a) + {}; }}\n", n % 90);
        last = name;
    }
    if twins { // two that differ only in where their data is: no way to tell them apart
        text += "volatile u32 x, y; N void twin_a(void) { first(x); x++; first(x); } N void twin_b(void) { first(y); y++; first(y); }\n";
        last = "(twin_a(), twin_b(), talk)";
    }
    text + &format!("int game_main(void) {{ for (;;) {last}(score); }}\n")
}

/// A changed copy of a game: the moved functions are found again and get their names, and the changed one gets none.
#[test]
fn a_changed_copy() {
    let t = tempfile::tempdir().unwrap();
    let (root, mut r) = (t.path().join("root"), Chance::new(3));
    let rom = |name: &str, source: &str, data: &[u8], symbols: bool| {
        let (code, places) = link(&t.path().join(name), 0x08000000, &[("crt.s", CRT), ("game.c", source)], GBA);
        let file = t.path().join(format!("{name}.gba"));
        fs::write(&file, [fill(code, 0x4000, 0), data.to_vec()].concat()).unwrap();
        if symbols { fs::copy(t.path().join(name).join("a.elf"), file.with_extension("elf")).unwrap(); }
        (file, places)
    };
    let mut some = || (0..6).map(|_| r.below(1 << 20) as u32).collect::<Vec<_>>();
    let (mut numbers, others) = (some(), some());
    let (data, more, far) = (noise(&mut r, 40000), noise(&mut r, 64), noise(&mut r, 40000));
    let (old, _) = rom("old", &game(&numbers, "", true), &data, true);
    numbers[2] += 12345; // shop is another one now
    let (new, places) = rom("new", &game(&numbers, "N u32 added(u32 a) { return first(a ^ 77) * 5 + first(a); }\n", true), &[more, data].concat(), false);
    let (other, _) = rom("other", &game(&others, "", false), &far, false);
    let said = relatives::identify(&root, &new, &[old.clone(), other]).unwrap();
    assert!(said.split("Closest known ROMs:").nth(1).unwrap().lines().nth(1).unwrap().contains("old.gba"), "{said}");
    assert!(said.contains("Not one of the unchanged games") && said.contains("Names from old.gba"), "{said}");
    let names = relatives::names(&root, &new).unwrap();
    assert!(names.iter().all(|(at, name)| places.get(name).is_some_and(|x| *x as u64 == *at)), "a wrong name is worse than none: {names:?}");
    let all: BTreeSet<&str> = names.values().map(|x| x.as_str()).collect();
    assert!(["heal", "fight", "save", "talk"].iter().all(|x| all.contains(x)) && !["shop", "twin_a", "twin_b"].iter().any(|x| all.contains(x)), "{all:?}");
    let (this, relative) = (relatives::study(&root, &new).unwrap(), relatives::study(&root, &old).unwrap());
    assert!(relatives::compare(&this, &relative).1 > 0.9, "the pictures moved by 64 bytes and are still found");
    let heal = places["heal"];
    assert_eq!(split::named(&format!("code\t-\t{heal:x}\tT\t-"), &names), format!("code\t-\t{heal:x}\tT\theal"));
    assert_eq!(split::named(&format!("code\tov001\t{heal:x}\tT\t-"), &names), format!("code\tov001\t{heal:x}\tT\t-"));
    let own = relatives::names(&root, &old).unwrap();
    assert!(["walk", "talk"].iter().all(|x| own.values().any(|y| x == y)), "those of the ROM itself count too");
}

#[test]
fn a_ds_game_with_an_encrypted_start() {
    let t = tempfile::tempdir().unwrap();
    let numbers: Vec<u32> = (0..6).map(|i| 7u32.pow(i) + 999).collect();
    let (code, _) = link(&t.path().join("ds"), 0x02000800, &[("game.c", &game(&numbers, "", false))], DS);
    let rom = ds_rom(&[noise(&mut Chance::new(1), 0x800), code].concat(), 0x02000000, &[], 0x02000800);
    assert!(error(roms::nds(&rom)).contains("encrypted"));
    assert!(relatives::fingerprints(&rom, "nds").unwrap().len() >= 5);
    let mut readable = rom.clone(); // random numbers between the BIOS calls, with the mark of a start that is not encrypted
    readable[0x4000..0x4008].copy_from_slice(&words(&[0xE7FF_DEFF; 2]));
    assert!(roms::nds(&readable).is_ok());
}

#[test]
fn games_in_archives_and_of_the_game_boy() {
    use std::io::Write;
    let (t, mut r) = (tempfile::tempdir().unwrap(), Chance::new(3));
    let (root, games) = (t.path().join("root"), t.path().join("games"));
    fs::create_dir(&games).unwrap();
    let boy: Vec<u8> = (0..9000).flat_map(|_| match r.below(4) { 0 => vec![0xCD, 0x12, 0x34], 1 => vec![0xC9], 2 => vec![0xC3], _ => vec![r.below(256) as u8] }).collect();
    let mut other = boy[..5000].to_vec();
    other.extend([0xCD, 0x44, 0x55]);
    other.extend(&boy[5003..]);
    fs::write(games.join("b.gbc"), &boy).unwrap();
    fs::write(games.join("c.gb"), other).unwrap();
    let zip = |name: &str, all: &[(&str, &[u8])]| {
        let mut z = zip::ZipWriter::new(fs::File::create(games.join(name)).unwrap());
        for (name, data) in all {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    };
    zip("z.zip", &[("in/Zipped.GBC", &boy), ("read.txt", b"x")]);
    zip("two.zip", &[("a.gba", b"x"), ("b.nds", b"x")]);
    fs::write(games.join("bad.zip"), "no zip").unwrap();
    fs::write(games.join("short.gba"), "x").unwrap();
    let said = relatives::identify(&root, &games.join("c.gb"), std::slice::from_ref(&games)).unwrap();
    assert!(said.contains("Left out two.zip: two.zip has 2 ROMs in it.") && said.contains("b.gbc"), "{said}");
    known("c.gb", &json!(steady(&said)));
    known("z.zip", &json!(steady(&relatives::identify(&root, &games.join("z.zip"), &[]).unwrap())));
}

#[test]
fn symbol_files() {
    let t = tempfile::tempdir().unwrap();
    let (sym, map) = (t.path().join("a.sym"), t.path().join("a.map"));
    fs::write(&sym, "08000204 g 00000010 Main\n03001234 l 00000000 gCount\n").unwrap();
    fs::write(&map, " .text          0x08000200      0x100 main.o\n                0x08000204                Main\n                0x0800020c                . = 1\n").unwrap();
    let all = |p: &Path| relatives::symbols(p).unwrap().into_iter().collect::<Vec<_>>();
    assert_eq!(all(&sym), [("Main".to_owned(), (0x8000204, 0x10, "")), ("gCount".to_owned(), (0x3001234, 0, ""))]);
    assert_eq!(all(&map), [("Main".to_owned(), (0x8000204, 0, ""))]);
}

// ---- The story scripts of the Webfoot engine: read, written, and moved between its two forms. Made-up bytes only. ----

fn op(code: u8, args: &[i128]) -> Op {
    Op { code, args: args.to_vec() }
}

fn read(data: &[u8], d: &story::Dialect) -> Vec<Op> {
    story::read_code(data, d).unwrap().0
}

#[test]
fn numbers_in_a_script() {
    assert_eq!(read(&[1, 6, 1, 7, 17], &SHORT), [op(1, &[3]), op(1, &[-3]), op(17, &[])]);
    assert_eq!(read(&[1, 0x81, 0x70, 17], &SHORT), [op(1, &[120]), op(17, &[])]);
    assert_eq!(story::write_code(&[op(1, &[-120]), op(17, &[])], &WIDE).unwrap(), [1, 0x81, 0x71, 17]);
    assert_eq!(read(&[29, 2, 4, 6, 17], &WIDE), [op(29, &[2, 3]), op(17, &[])]);
}

#[test]
fn jumps_in_a_script() {
    let short = [0, 9, 19, 3, 0, 5, 17, 0, 1, 17]; // it goes on after the first end, because a jump leads there
    let (ops, used) = story::read_code(&short, &SHORT).unwrap();
    assert_eq!((&ops[1], used), (&op(19, &[4]), 10));
    let wide = story::write_code(&ops, &WIDE).unwrap();
    assert_eq!(wide, [0, 9, 19, 0, 5, 0, 5, 17, 0, 1, 17]);
    assert_eq!(read(&wide, &WIDE), ops);
    let back = [op(0, &[3]), op(27, &[]), op(0, &[1]), op(28, &[2]), op(17, &[])];
    for d in [SHORT, WIDE] {
        assert_eq!(read(&story::write_code(&back, &d).unwrap(), &d), back);
    }
}

#[test]
fn a_wrong_script_is_refused() {
    for bad in [&[30, 17][..], &[0], &[19, 1, 0, 5, 17]] {
        assert!(story::read_code(bad, &SHORT).is_err(), "{bad:?}");
    }
    let far = [vec![op(18, &[300])], vec![op(20, &[]); 299], vec![op(17, &[])]].concat();
    assert!(story::write_code(&far, &SHORT).is_err());
}

/// Bits as the packer stores them: words of 32, highest bit first, lowest byte first.
fn bits(text: &str) -> Vec<u8> {
    let all: Vec<u8> = text.bytes().filter(|b| *b != b' ').map(|b| b - b'0').collect();
    all.chunks(32).flat_map(|x| x.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (31 - i)).to_le_bytes()).collect()
}

#[test]
fn packed_story() {
    const SEVEN: &str = "001 0000 0 0 01000000 "; // a letter is 7 bits from here on, counted from 64
    // H, i, then two letters again from 2 back, then the end
    let packed = bits(&format!("{SEVEN}1 0001000 1 0101001 000 0000010 00 000 0000000 00"));
    assert_eq!(story::unpack(&[&packed[..], b"next"].concat()).unwrap(), (b"HiHi".to_vec(), packed.len()));
    assert!(story::unpack(&bits(&format!("{SEVEN}1 0001000"))).is_err());
    let odd: Vec<u8> = (0..3000u64).map(|i| (7 * i * i % 251) as u8).collect();
    for data in [vec![], b"a".to_vec(), (0..512).map(|i| i as u8).collect(), [b"ab".repeat(300), vec![0; 500]].concat(), odd] {
        let packed = story::pack(&data);
        assert_eq!(story::unpack(&[&packed[..], b"next"].concat()).unwrap(), (data, packed.len()));
    }
    assert!(story::pack(&[0; 5000]).len() < 200);
}

/// Nonsense: what can be read is written again as it was, and all of it gives known answers.
#[test]
fn odd_scripts() {
    let (mut r, mut said, mut good) = (Chance::new(8), vec![], 0);
    for i in 0..1500 {
        let d = if i % 2 == 0 { SHORT } else { WIDE };
        let mut data: Vec<u8> = (0..1 + r.below(39)).map(|_| if r.below(10) < 7 { r.one(&[0, 1, 2, 5, 17, 18, 19, 20, 27, 28, 29, 30, 31]) } else { r.below(6) as u8 }).collect();
        data.push(17);
        let made = story::read_code(&data, &d);
        if let Ok((ops, _)) = &made {
            good += 1;
            assert_eq!(read(&story::write_code(ops, &d).unwrap(), &d), *ops, "{data:?}");
        }
        said.push(made.map_or_else(|e| e, |(ops, used)| format!("{:?} {used}", ops.iter().map(|o| (o.code, &o.args)).collect::<Vec<_>>())));
    }
    assert!(good > 200, "{good}");
    said.chunks(100).for_each(|x| known("scripts", &json!(sha(x.join("\n").as_bytes()))));
    let packs: Vec<String> = (0..250).map(|_| {
        let data: Vec<u8> = (0..r.below(60)).flat_map(|_| match r.below(4) { 0 => b"attack".to_vec(), 1 => b"item".to_vec(), 2 => { let n = r.below(6); noise(&mut r, n) } _ => vec![0; r.below(20)] }).collect();
        let mut bad = story::pack(&data);
        let good = bytes::hex(&bad);
        let at = r.below(bad.len());
        bad[at] ^= 1 << r.below(8);
        format!("{good} {:?}", story::unpack(&bad))
    }).collect();
    packs.chunks(50).for_each(|x| known("packs", &json!(sha(x.join("\n").as_bytes()))));
}

/// A small project with odd includes.
#[test]
fn c_sources() {
    let t = tempfile::tempdir().unwrap();
    for (name, text) in [("src/a.c", "#include \"b.h\"\r\n  # include \"../include/deep/c.h\"\nstatic int x = 1;\nEWRAM_DATA static u8 *sBuf[4] = {0};\n"), ("src/b.h", "#include \"deep/c.h\"\n#include \"gone.h\"\nstatic const char x[] = \"\";\n"), ("include/deep/c.h", "static int sBuf;\rstatic int f(void);\n"),
                         ("asm/m.s", ".include \"asm/n.inc\"\n"), ("asm/n.inc", "\t.include \"./o.inc\"\n"), ("asm/o.inc", ""), ("data/x.inc", "é"), ("data/y.s", "  .include \"data/x.inc\"\n.include \"o.inc\""), ("tools/no.c", "static int x = 1;"), ("Z/x.C", ""), ("z.c", "#include \"src/b.h\"\n")] {
        let file = t.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let root = t.path();
    let files: Vec<String> = sources::files(root, &[".c", ".h", ".s", ".inc"]).iter().map(|p| sources::below(p, root)).collect();
    let mut names: Vec<_> = sources::private_names(root).unwrap().iter().cloned().collect();
    names.sort();
    known("files", &json!(files));
    known("assembly", &json!(sources::assembly(root)));
    known("private names", &json!(names));
    for f in &files {
        known(f, &json!(sources::users(root, f).unwrap().to_vec()));
    }
}
