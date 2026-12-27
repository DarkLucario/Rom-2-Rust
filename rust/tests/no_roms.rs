//! No ROM, disc, save or archive may be among the files that Git gets. Their content tells, so another name does not help.
use std::path::Path;

const ENDINGS: &str = " gba agb mb gb gbc nds srl dsi 3ds cci cxi cia 3dsx iso cso chd pbp gcm rvz wbfs nsp xci nro nes smc sfc gen smd n64 z64 v64 rom sav zip 7z rar elf zso ps2 nvm mec rom0 rom1 rom2 erom ";
/// How the picture at the start of every GBA and DS cartridge begins.
const LOGO: &[u8] = b"\x24\xff\xae\x51\x69\x9a\xa2\x21\x3d\x84\x82\x0a\x84\xe4\x09\xad";
const LOGO_GB: &[u8] = b"\xce\xed\x66\x66\xcc\x0d\x00\x0b\x03\x73\x00\x83\x00\x0c\x00\x0d";
const MARKS: [(usize, &[u8], &str); 20] = [(4, LOGO, "GBA"), (0xC0, LOGO, "DS"), (0x104, LOGO_GB, "Game Boy"), (0x100, b"NCSD", "3DS"), (0x100, b"NCCH", "3DS"), (0, b"3DSX", "3DS"), (0, b"NES\x1a", "NES"),
    (0x100, b"SEGA", "Genesis"), (0, b"\x80\x37\x12\x40", "N64"), (0, b"\x37\x80\x40\x12", "N64"), (0x8001, b"CD001", "disc"), (0, b"CISO", "disc"), (0, b"MComprHD", "disc"),
    (0, b"\0PBP", "PSP"), (0x1C, b"\xc2\x33\x9f\x3d", "GameCube"), (0x18, b"\x5d\x1c\x9e\xa3", "Wii"), (0, b"PK\x03\x04", "zip"), (0, b"7z\xbc\xaf", "7z"), (0, b"Rar!", "rar"), (0, b"\x1f\x8b", "gzip")];

/// The kind of game file, or nothing.
fn what(data: &[u8]) -> &'static str {
    let has = |x: &[u8]| memchr::memmem::find(data, x).is_some();
    let program = data.starts_with(b"MZ");
    if !program && has(b"RESET\0\0\0\0\0") && has(b"ROMDIR\0\0\0\0") {
        return "PlayStation 2 BIOS";
    }
    if data.len() >= 0x840000 && data.starts_with(b"Sony PS2 Memory Card Format") {
        return "memory card";
    }
    let mark = MARKS.iter().find(|(at, mark, _)| data.get(*at..at + mark.len()) == Some(*mark));
    mark.map_or(if !program && has(LOGO) { "GBA" } else { "" }, |x| x.2)
}

#[test]
fn none_goes_to_git() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let done = std::process::Command::new("git").args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).current_dir(root).output().unwrap();
    if !done.status.success() {
        return println!("not a Git repository");
    }
    let names = String::from_utf8(done.stdout).unwrap();
    let found: Vec<&str> = names.split_terminator('\0').filter(|name| {
        let path = root.join(name);
        let ending = path.extension().map_or(String::new(), |x| x.to_string_lossy().to_lowercase());
        path.is_file() && (!ending.is_empty() && ENDINGS.contains(&format!(" {ending} ")) || !what(&std::fs::read(&path).unwrap()).is_empty())
    }).collect();
    assert!(names.contains("rust/Cargo.toml"));
    assert_eq!(found, Vec::<&str>::new());
}

#[test]
fn it_knows_them() {
    let after = |n: usize, x: &[u8]| what(&[&vec![0; n], x].concat());
    assert_eq!([after(4, LOGO), after(0xC0, LOGO), after(0x104, LOGO_GB), after(0x100, b"NCSD"), after(0, b"a text"), after(64, b"RESET\0\0\0\0\0\0\0\0\0\0\0ROMDIR\0\0\0\0\0\0\0\0\0\0")],
        ["GBA", "DS", "Game Boy", "3DS", "", "PlayStation 2 BIOS"]);
    assert_eq!((after(999, LOGO), what(&[b"MZ", &[0; 999][..], LOGO].concat())), ("GBA", "")); // in the middle of a file, but not in a program that looks for it
}
