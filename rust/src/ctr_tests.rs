//! 3DS cartridges that are made here: what is read from them, and what is refused.
use super::*;
use crate::made::{Cro, cro, ctr_rom, fill, pack, put, tag, words};

const BASE: u32 = 0x0010_0000;
const PARTS: [[u32; 3]; 3] = [[BASE, 1, 0x40], [BASE + 0x1000, 1, 8], [BASE + 0x2000, 1, 12]];

/// bl to 20; pop {pc}; mov r0,#1; bx lr; a constant; add r0,#2; bx lr ... push {lr}; pop {pc}
fn program() -> Vec<u8> {
    let code = [0xE92D_4000, 0xEB00_0006, 0xE8BD_8000, 0xE3A0_0001, 0xE12F_FF1E, 0x1234_5678, 0xE280_0002, 0xE12F_FF1E, 0, 0xE92D_4000, 0xE8BD_8000];
    let values = [BASE + 0xC, BASE + 0x18, BASE + 0x10];
    [fill(words(&code), 0x1000, 0), fill(words(&[0xAABB_CCDD, 0x55]), 0x1000, 0), fill(words(&values), 0x1000, 0)].concat()
}

fn read(data: &[u8]) -> Res<Rom> {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("game.cci");
    std::fs::write(&file, data).unwrap();
    prepare(&file)
}

fn refused(data: &[u8]) -> String {
    read(data).err().expect("this must be refused")
}

#[test]
fn a_program_with_code_constants_and_variables() {
    let plain = ctr_rom(&program(), false, PARTS, 0x20, &[("Bag.cro", b"CRO?"), ("Title.CRO", b"no module"), ("text.bin", b"text")]);
    let packed = ctr_rom(&pack(&program(), 0x20), true, PARTS, 0x20, &[]);
    for (data, was_packed) in [(plain, false), (packed, true)] {
        let rom = read(&data).unwrap();
        assert_eq!((rom.base, rom.processor, rom.writable), (BASE, "ARM:LE:32:v6", false));
        assert_eq!(rom.image, program()[..0x40]);
        assert_eq!(rom.parts.iter().map(|p| (p.at, p.body.clone(), p.access)).collect::<Vec<_>>(), [(BASE + 0x1000, program()[0x1000..0x1008].to_vec(), "r"), (BASE + 0x2000, program()[0x2000..0x200C].to_vec(), "rw")]);
        let has = |line: &str| rom.plan.iter().any(|x| x == line);
        assert!(has("block\tBSS\t10200c\t20\trw") && has("code\t-\t100000\tA\tentry"), "{:?}", rom.plan);
        assert!(has("code\t-\t10000c\tA\t-") && has("code\t-\t100018\tA\t-"), "tables lead to them: {:?}", rom.plan);
        assert!(!has("code\t-\t100010\tA\t-"), "this is the middle of a function");
        assert_eq!(rom.notes.iter().any(|n| n.contains("was packed")), was_packed);
        assert_eq!(rom.notes.iter().any(|n| n.contains("INCOMPLETE: 2 modules could not be read and were left out: Bag.cro, Title.CRO")), !was_packed);
    }
}

/// bx lr; add r0,#4; bx lr; Thumb: push {lr}; pop {pc}; then a place for an address
const CODE: [u32; 6] = [0xE12F_FF1E, 0xE280_0004, 0xE12F_FF1E, 0xBD00_B500, 0, 0];

fn with_modules(named: &str) -> Rom {
    // The main program keeps its third variable for a function of the module.
    let own = cro(&Cro { name: "|static|", at: Some([[BASE, 0x40], [BASE + 0x1000, 8], [BASE + 0x2000, 0x2C]]), bss: 0, exports: &[("add_two", tag(0, 0x18)), ("gScore", tag(2, 4)), ("shared", tag(0, 0xC))],
        places: &[("Battle", tag(0, 4), &[tag(2, 8)])], ..Default::default() });
    let battle = cro(&Cro { name: "Battle", segments: [&CODE, &[7], &[0, 0, 0]], bss: 0x30, exports: &[("run_turn", tag(0, 0xD)), ("shared", tag(2, 0))],
        named: &[(named, &[tag(0, 0x10), tag(2, 0)])], places: &[("|static|", tag(0, 0xC), &[tag(2, 4)])], inside: &[(tag(2, 8), 3, 0x10), (tag(0, 0x14), 0, 0xD)], ..Default::default() });
    let other = cro(&Cro { name: "Battle", segments: [&CODE, &[], &[]], exports: &[("shared", tag(0, 0))], ..Default::default() });
    read(&ctr_rom(&program(), false, PARTS, 0x20, &[("Battle.cro", &battle), ("static.crs", &own), ("Battle2.cro", &other)])).unwrap()
}

#[test]
fn modules_and_the_main_program_point_to_each_other() {
    let rom = with_modules("add_two");
    let part = |name: &str| rom.parts.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{:?}", rom.parts.iter().map(|p| &p.name).collect::<Vec<_>>()));
    let (code, constants, data) = (part("MODULES_CODE"), part("MODULES_CONSTANTS"), part("MODULES_DATA"));
    assert_eq!((code.at, code.access, constants.access, data.access), (0x0200_0000, "rx", "r", "rw"));
    assert_eq!((constants.at, data.at), (code.at + 0x2000, code.at + 0x3000), "the code of both modules comes first");
    assert_eq!(rom.parts.len(), 5, "however many modules there are: Ghidra is slow with many pieces");
    let bss = data.at + 0x1000;
    assert_eq!(crate::bytes::words(&code.body)[4..6], [BASE + 0x18, code.at + 0xD], "a name from the main program, and its own function");
    assert_eq!(crate::bytes::words(&code.body)[0x400..0x406], CODE, "the second module, in the next page");
    assert_eq!(crate::bytes::words(&data.body)[..3], [BASE + 0x18, BASE + 0xC, bss + 0x10]);
    assert_eq!(crate::bytes::words(&part("DATA_RW").body)[2], code.at + 4, "the main program points into the module");

    let has = |line: String| assert!(rom.plan.contains(&line), "{line}: {:?}", rom.plan);
    has(format!("block\tMODULES_BSS\t{bss:x}\t1000\trw"));
    has("code\t-\t100018\tA\tadd_two".into());
    has("label\t102004\tgScore".into());
    has(format!("code\t-\t{:x}\tT\trun_turn", code.at + 0xC));
    has(format!("code\t-\t{:x}\tA\t-", code.at + 4));
    has("code\t-\t10000c\tA\tshared".into()); // three have this name: only the main program's stays as it is
    has(format!("label\t{:x}\tBattle_shared", data.at));
    has(format!("code\t-\t{:x}\tA\tBattle_shared", code.at + 0x1000));
    assert!(rom.notes.iter().any(|n| n.contains("Battle 02000000, Battle 02001000")), "{:?}", rom.notes);
    assert!(!rom.notes.iter().any(|n| n.contains("INCOMPLETE")), "{:?}", rom.notes);
}

#[test]
fn an_address_that_nobody_has_is_counted() {
    assert!(with_modules("gone").notes.iter().any(|n| n.contains("INCOMPLETE: 2 addresses")));
}

#[test]
fn a_damaged_module_is_no_module() {
    let good = cro(&Cro { name: "Battle", segments: [&CODE, &[], &[]], exports: &[("a", tag(0, 0))], named: &[("b", &[tag(0, 0x10)])], ..Default::default() });
    assert!(Module::read(&good).is_some());
    for at in [16, 18, 19, 20, 21, 32, 33] { // the numbers in the head that lead somewhere
        let mut bad = good.clone();
        put(&mut bad, 0x80 + 4 * at, &words(&[0x7FFF_FFF0]));
        assert!(Module::read(&bad).is_none(), "{at}");
    }
    assert!(Module::read(&good).unwrap().whole(&good));
    assert!(!Module::read(&good).unwrap().whole(&good[..0x100]), "its code is cut off");
}

#[test]
fn a_program_without_a_cartridge_around_it() {
    assert!(read(&ctr_rom(&program(), false, PARTS, 0, &[])[0x4000..]).is_ok());
}

#[test]
fn what_cannot_be_split_says_why() {
    let good = ctr_rom(&program(), false, PARTS, 0, &[]);
    let with = |at: usize, what: &[u8]| {
        let mut data = good.clone();
        put(&mut data, at, what);
        refused(&data)
    };
    assert!(with(0x418F, &[0]).contains("encrypted"));
    assert!(with(0x418D, &[1]).contains("only data"));
    assert!(with(0x4A00, b".none").contains("no .code"));
    assert!(with(0x100, b"ABCD").contains(".cia"));
    assert!(with(0x4210, &words(&[BASE, 900, 0x40])).contains("damaged"), "the pieces overlap");
    assert!(with(0x4218, &words(&[0x1001])).contains("damaged"), "more bytes than pages");
    assert!(refused(&good[..0x5000]).contains("damaged"));
    assert!(refused(&good[..0x150]).contains("damaged"));
}
