//! The comparison of a port with a PSP program, the whole way: a program that is assembled here, the pipeline's own Rust for it, the comparison,
//! and mistakes that must be noticed.
use rom2rust::psp_calls;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

const V0: u32 = 2;
const V1: u32 = 3;
const A0: u32 = 4;
const A1: u32 = 5;
const T0: u32 = 8;
const T1: u32 = 9;
const S0: u32 = 16;
const SP: u32 = 29;
const RA: u32 = 31;

fn i(op: u32, s: u32, t: u32, low: i32) -> u32 { op << 26 | s << 21 | t << 16 | low as u32 & 0xFFFF }
fn r(s: u32, t: u32, d: u32, k: u32, f: u32) -> u32 { s << 21 | t << 16 | d << 11 | k << 6 | f }
fn float(kind: u32, t: u32, s: u32, d: u32, f: u32) -> u32 { 17 << 26 | kind << 21 | t << 16 | s << 11 | d << 6 | f }

/// The program as the PSP has it on its discs: made for address 0, with a list of what depends on the address.
fn program() -> Vec<u8> {
    let back = r(RA, 0, 0, 0, 8);
    let code = [
        // 0: adds up to 7 numbers and keeps the sum in a variable
        i(12, A1, T1, 7), i(4, T1, 0, 6), r(0, 0, V0, 0, 33),
        i(35, A0, T0, 0), r(V0, T0, V0, 0, 33), i(9, T1, T1, -1), i(5, T1, 0, -4), i(9, A0, A0, 4),
        i(15, 0, 1, 0), back, i(43, 1, V0, 0),
        // 11: gives it a place on its own stack, and works with floating point numbers
        i(9, SP, SP, -32), i(43, SP, S0, 16), i(43, SP, RA, 20), r(A0, 0, S0, 0, 33), i(57, SP, 12, 4), i(9, SP, A0, 4), 3 << 26, i(9, 0, A1, 3),
        float(4, V0, 0, 0, 0), float(20, 0, 0, 0, 32), i(49, S0, 1, 8), i(35, SP, RA, 20), i(35, SP, S0, 16), float(16, 1, 0, 0, 2), back, i(9, SP, SP, 32),
        // 27: a switch with three cases. The last goes on in the first function.
        i(11, A0, V0, 3), i(4, V0, 0, 9), r(0, A0, V1, 2, 0), i(15, 0, V0, 0), i(9, V0, V0, 0xC0), r(V1, V0, V1, 0, 33), i(35, V1, V1, 0), r(V1, 0, 0, 0, 8), 0,
        back, i(9, 0, V0, 11), back, i(9, 0, V0, -1), back, i(9, 0, V0, 22), 2 << 26, r(A0, 0, A1, 0, 33),
    ];
    let table = [36u32 * 4, 40 * 4, 42 * 4];
    let words = |x: &[u32]| x.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let mut text = words(&code);
    text.resize(0xC0, 0);
    text.extend(words(&table));
    text.resize(0xD0, 0);
    // 0xD0: the difference of two vectors, kept, and its length
    text.extend(words(&[i(54, A0, 0, 0), i(54, A0, 1, 16), 24 << 26 | 1 << 23 | 1 << 16 | 0x8080 | 2, 25 << 26 | 1 << 23 | 2 << 16 | 2 << 8 | 0x8080 | 3,
        52 << 26 | 22 << 16 | 3 << 8 | 3, i(54 + 8, A0, 2, 0), 18 << 26 | 3 << 21 | V0 << 16 | 3, back, 0]));
    text.resize(0x100, 0);
    // Where, and which kind: 2 a word, 4 a jump, 5 and 6 the two halves. The variable is in the second part.
    let list = [(17 * 4, 4), (42 * 4, 4), (8 * 4, 5 | 1 << 16), (10 * 4, 6 | 1 << 16), (30 * 4, 5), (31 * 4, 6), (0xC0, 2), (0xC4, 2), (0xC8, 2)];
    let rows: Vec<u8> = list.iter().flat_map(|x| words(&[x.0, x.1])).collect();
    let part = |kind: u32, at: u32, to: u32, size: u32, room: u32| words(&[kind, at, to, 0, size, room, 7, 16]);
    let mut elf = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\xA0\xFF\x08\0".to_vec();
    elf.extend(words(&[1, 0, 52, 0, 0x10A2_3001]));
    elf.extend([52, 0, 32, 0, 3, 0, 40, 0, 0, 0, 0, 0]);
    elf.extend([part(1, 0x100, 0, 0x100, 0x100), part(1, 0x200, 0x100, 16, 64), part(0x7000_00A0, 0x210, 0, rows.len() as u32, 0)].concat());
    elf.resize(0x100, 0);
    [elf, text, vec![0; 16], rows].concat()
}

const C: &str = "// address 08804000, 44 bytes\nint FUN_08804000(int *param_1,uint param_2)\n\n{\n  return 0;\n}\n// address 0880402c, 64 bytes\nfloat FUN_0880402c(int param_1,undefined4 param_2)\n\n{\n  FUN_08804000(&local_1c,3);\n}\n// address 0880406c, 68 bytes\nint FUN_0880406c(uint param_1)\n\n{\n  return 0;\n}\n// address 088040d0, 36 bytes\nint FUN_088040d0(int param_1)\n\n{\n  return 0;\n}\n";

/// Runs `cargo test` on the ports of several projects' worth of modules, and says which passed.
fn outcome(project: &Path) -> String {
    let done = Command::new("cargo").args(["test", "--offline", "--no-fail-fast"]).current_dir(project).output().unwrap();
    String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr)
}

fn port(stub: &str, bodies: &Value) -> String {
    let mut text = stub.to_owned();
    for (name, body) in bodies.as_object().unwrap() {
        let empty = format!("    todo!(\"port {name}\")");
        assert!(text.contains(&empty), "{text}");
        text = text.replace(&empty, body.as_str().unwrap());
    }
    text
}

#[test]
fn the_whole_way_with_mistakes_that_must_be_noticed() {
    let t = tempfile::tempdir().unwrap();
    let (root, kept, project) = (t.path().join("recovered"), t.path().join("kept"), t.path().join("port"));
    for x in [&root, &kept, &project.join("src"), &project.join("tests"), &project.join("original")] { std::fs::create_dir_all(x).unwrap(); }
    let elf = program();
    let mut pbp = vec![0; 0x28];
    pbp[..4].copy_from_slice(b"\0PBP");
    pbp[0x20..0x24].copy_from_slice(&0x28u32.to_le_bytes());
    pbp[0x24..0x28].copy_from_slice(&(0x28 + elf.len() as u32).to_le_bytes());
    pbp.extend(&elf);
    std::fs::write(t.path().join("EBOOT.PBP"), pbp).unwrap();
    std::fs::write(root.join("EBOOT.c"), C).unwrap();
    std::fs::write(root.join("programs.tsv"), "program\taddress\n").unwrap();
    std::fs::write(root.join("shared.tsv"), "program\taddress\tsame as in\taddress\n").unwrap();
    std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"port\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[profile.test]\nopt-level = 1\noverflow-checks = false\n").unwrap();

    let image = psp_calls::image(&elf, true).unwrap();
    let word = |n: u32| image.word(0x0880_4000 + n).unwrap();
    assert_eq!([word(17 * 4), word(8 * 4) & 0xFFFF, word(10 * 4) & 0xFFFF, word(0xC4)], [3 << 26 | 0x0880_4000 >> 2, 0x0880, 0x4100, 0x0880_4000 + 160], "the addresses are wrong");

    let names = ["FUN_08804000", "FUN_0880402c", "FUN_0880406c", "FUN_088040d0"];
    let data = json!({"root": root, "source": t.path().join("EBOOT.PBP")});
    let card = json!({"id": "EBOOT-c-001", "file": "EBOOT.c", "defines": names, "recovered": true});
    assert!(rom2rust::rom_calls::from_rom(&data, &card));
    let made = rom2rust::rom_calls::build(t.path(), &mut data.clone(), &card, &project, &kept).unwrap();
    assert_eq!((&made["compared"], &made["not_compared"], &made["coverage"]), (&json!(names), &json!({}), &json!(100)));
    let read = |x: &str| std::fs::read_to_string(kept.join(x)).unwrap();
    let (stub, drafts) = (read("stub.rs"), serde_json::from_str::<Value>(&read("drafts.json")).unwrap());
    assert_eq!(drafts["why"], json!({}));
    for line in ["pub fn FUN_08804000(m: &mut Psp, a0: u32, a1: u32) -> u32 {", "pub fn FUN_0880402c(m: &mut Psp, a0: u32, f12: f32) -> f32 {", "pub fn FUN_0880406c(m: &mut Psp, a0: u32) -> u32 {", "//   FUN_08804000: m.call(0x08804000, &[a0, a1], &[]).v0"] {
        assert!(stub.contains(line), "{line} is not in\n{stub}");
    }

    psp_calls::shared_files(&project).unwrap();
    let right = &drafts["written"];
    let mistakes = [
        (names[0], "a1 & 7", "a1 & 3"), // one input more or less
        (names[0], "m.set32(0x8804100, v0);", ""), // a variable that is not written
        (names[0], "v0.wrapping_add(t0)", "v0.wrapping_add(t0 & 0xffffff)"),
        (names[1], "0x08804000, &[a0, 3]", "0x08804000, &[a0, 2]"), // another argument
        (names[1], "m.set_f32(sp.wrapping_add(4), f12)", "m.set_f32(sp.wrapping_add(4), f12 + 1.0)"), // what is on the stack for the other function
        (names[1], "f0 * f1", "f0 + f1"),
        (names[2], "v0 = 0x16;", "v0 = 0x17;"),
        (names[2], "0x08804000", "0x08804004"), // another function
        (names[3], "m.v.vsub(4, C(020), C(000), C(010))", "m.v.vsub(4, C(020), C(010), C(000))"),
        (names[3], "m.v.vdot(4,", "m.v.vdot(3,"),
        (names[3], "m.v.vsqrt(1, S(030), S(030));", ""),
        (names[3], "m.sv_q(C(020), a0)", "m.sv_q(C(010), a0)"),
    ];
    let test = read("original_EBOOT_c_001.rs");
    let mut lib = String::from("pub mod psp;\n");
    std::fs::copy(kept.join("original_EBOOT_c_001.rec"), project.join("original/original_EBOOT_c_001.rec")).unwrap();
    for n in 0..=mistakes.len() {
        let mut bodies = right.clone();
        if let Some((name, from, to)) = n.checked_sub(1).map(|n| mistakes[n]) {
            let body = bodies[name].as_str().unwrap();
            assert!(body.contains(from), "{name} has no {from}:\n{body}");
            bodies[name] = body.replacen(from, to, 1).into();
        }
        let module = rom2rust::cards::module("EBOOT-c-001");
        lib += &format!("pub mod m{n};\n");
        std::fs::write(project.join(format!("src/m{n}.rs")), port(&stub, &bodies)).unwrap();
        std::fs::write(project.join(format!("tests/t{n:02}.rs")), test.replace(&module, &format!("m{n}"))).unwrap();
    }
    std::fs::write(project.join("src/lib.rs"), lib).unwrap();
    let said = outcome(&project);
    let runs: Vec<&str> = said.split("\nrunning ").skip(1).collect();
    assert!(!said.contains("error["), "{said}");
    let results: Vec<Vec<&str>> = runs.iter().map(|x| x.lines().filter(|l| l.starts_with("test FUN_") && l.ends_with("FAILED")).map(|l| &l[5..17]).collect()).collect();
    let with_tests: Vec<&Vec<&str>> = runs.iter().zip(&results).filter(|x| x.0.starts_with("4 tests")).map(|x| x.1).collect();
    let want: Vec<Vec<&str>> = std::iter::once(vec![]).chain(mistakes.iter().map(|m| vec![m.0])).collect();
    assert_eq!(with_tests, want.iter().collect::<Vec<_>>(), "{said}");
}

/// Models must not change the PSP that the port runs on.
#[test]
fn psp_rs_is_protected_in_a_psp_project_only() {
    for psp in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let at = |x: &str| t.path().join(x);
        for x in ["orig", "cards/.rom2rust", "port"] { std::fs::create_dir_all(at(x)).unwrap(); }
        std::fs::write(at("orig").join(if psp { "programs.tsv" } else { "a.c" }), "").unwrap();
        std::fs::write(at("cards/.rom2rust/cards.json"), json!({"root": at("orig"), "cards": [], "generated": {}}).to_string()).unwrap();
        rom2rust::history::enable(t.path()).unwrap();
        rom2rust::finish::protect(&at("cards"), &at("port")).unwrap();
        let rules = std::fs::read_to_string(at("opencode.json")).unwrap();
        assert_eq!(rules.contains("port/src/psp.rs"), psp, "{rules}");
        assert!(rules.contains("port/src/gba.rs"), "{rules}");
    }
}
