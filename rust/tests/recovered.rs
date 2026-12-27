//! Small GBA, DS, NES and Genesis ROMs whose functions are known: what the pipeline recovers from them with Ghidra.
mod both;
use both::roms::*;
use rom2rust::{lift, rom_calls, split};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::LazyLock;

const GAME: &str = include_str!("recovered/game.c");
const DS: [&str; 2] = ["arm946e-s", "thumbv5te-none-eabi"];
const BASE: u32 = 0x02000000;
/// add r0,r0,r0,lsl #2; add r0,#7; bx lr. The start copies this to another place.
const MODULE: &str = ".section .init\n.word list, list_end, copied, 0, 0, 0xAAAAAAAA, 0, 0xDEC00621, 0x2106C0DE\nlist: .word 0x01FF8000, 12, 0\nlist_end:\ncopied: .word 0xE0800100, 0xE2800007, 0xE12FFF1E\n.space 0x800\n";
const OVERLAY: &str = "typedef unsigned u; extern u call(u); u pad[2]; __attribute__((noinline)) u call(u a) { return a * NUMBER + pad[0]; } u entry(u a) { return call(a) + call(a + 1); } u (*const t[])(u) = { entry, call }; const char zero[600] = {0};";

type Names = BTreeMap<String, u32>;

struct Found {
    folder: PathBuf,
    text: String,
    /// Address -> its C.
    by: HashMap<String, String>,
}

struct All {
    _t: tempfile::TempDir,
    gba: Names,
    nds: Names,
    overlays: [Names; 2],
    found: HashMap<&'static str, Found>,
}

/// All ROMs are recovered first, two at a time. Nothing if Ghidra or the Android NDK is not installed.
static ALL: LazyLock<Option<All>> = LazyLock::new(|| {
    if !rom2rust::common::tools(&both::repo()).join("ghidra/support/analyzeHeadless.bat").is_file() || rom2rust::common::clang().is_err() {
        println!("Ghidra or the Android NDK is not installed");
        return None;
    }
    rom2rust::leash::OWN.get_or_init(|| env!("CARGO_BIN_EXE_rom2rust").into());
    let t = tempfile::tempdir().unwrap();
    let at = |x: &str| t.path().join(x);
    let (cart, gba) = link(&at("gba"), 0x08000000, &[("crt.s", CRT), ("game.c", GAME)], GBA);
    let module = (CRT.to_owned() + MODULE).replace("ldr r1,=game_main", "ldr r3,=0x01FF8000\n mov lr,pc\n bx r3\n ldr r1,=game_main");
    let (main, nds) = link(&at("nds"), BASE, &[("crt.s", &module), ("game.c", GAME)], DS);
    // The table with this mark must stay readable, so everything up to its end is kept.
    let keep = memchr::memmem::find(&main, b"\x21\x06\xc0\xde").unwrap() + 8;
    let mut body = pack(&main, keep);
    let mark = memchr::memmem::find(&body, &words(&[0xAAAAAAAA])).unwrap();
    let end = BASE + body.len() as u32;
    put(&mut body, mark, &words(&[end]));
    let (o1, names1) = link(&at("o1"), 0x02100000, &[("o.c", &OVERLAY.replace("NUMBER", "1001"))], DS);
    let (o2, names2) = link(&at("o2"), 0x02100000, &[("o.c", &OVERLAY.replace("NUMBER", "2003"))], DS);
    let card = ds_rom(&body, BASE, &[(0x02100000, o1.len(), o1.clone(), false), (0x02100000, o2.len(), pack(&o2, 64), true)], BASE);
    let files = [("cart.gba", cart), ("card.nds", card), ("plain.nes", nes_rom(&nes_program(), 0)), ("banks.nes", nes_rom(&[nes_bank(), nes_bank(), nes_program()].concat(), 2)), ("cart.md", genesis_rom())];
    let done = rom2rust::compare::each(2, files.len(), |i| {
        let (name, data) = &files[i];
        std::fs::write(at(name), data).unwrap();
        let folder = split::decompile(&at(name), &at(&format!("out-{name}")), 10).unwrap();
        let text = std::fs::read_to_string(folder.join("recovered.c")).unwrap().replace("\r\n", "\n");
        let by = text.split("\n// address ").skip(1).map(|x| (x.split(',').next().unwrap().to_owned(), x.to_owned())).collect();
        (*name, Found { folder, text: text.clone(), by })
    });
    Some(All { gba, nds, overlays: [names1, names2], found: done.into_iter().collect(), _t: t })
});

impl All {
    /// The C of the function that starts here.
    fn c(&self, file: &str, at: &str) -> &str {
        let f = &self.found[file];
        f.by.get(at).unwrap_or_else(|| panic!("{file} has no function at {at}, only {:?}", f.by.keys()))
    }

    fn arm(&self, file: &str, names: &Names) {
        let c = |name: &str| self.c(file, &format!("{:08x}", names[name]));
        ["next_random", "add_score", "arm_mix", "leaf_a", "leaf_b", "leaf_c", "game_main"].iter().for_each(|x| { c(x); });
        assert!(!self.found[file].by.contains_key(&format!("{:08x}", names["numbers"] + 4)), "data");
        assert!(c("next_random").contains("0x41c64e6d"), "a constant is shown as its value");
        assert!(c("add_score").contains("99999") || c("add_score").contains("0x1869f"));
        assert!(c("leaf_a").contains("0x12345"));
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    regex::Regex::new(pattern).unwrap().is_match(text)
}

#[test]
fn gba() {
    let Some(all) = &*ALL else { return };
    all.arm("cart.gba", &all.gba);
    let c = |name: &str| all.c("cart.gba", &format!("{:08x}", all.gba[name]));
    assert!(c("game_main").contains("REG_DISPCNT"));
    assert!(matches(r"- 0xa1 </\*u32\*/ 0x41", c("add_score")), "the C alone does not show that this is compared without a sign");
}

#[test]
fn every_function_of_a_gba_rom_can_be_written_without_a_model() {
    let Some(all) = &*ALL else { return };
    let folder = &all.found["cart.gba"].folder;
    let (functions, mut program) = (rom_calls::functions(folder).unwrap(), lift::load(folder).unwrap());
    assert!(functions.len() > 8 && functions.keys().all(|a| program.functions.contains_key(a)), "the exact instructions of every function are there");
    let known = rom_calls::for_lift(&functions);
    lift::answers(&mut program, &known).unwrap();
    for f in known.values() {
        let text = lift::lift(&program, f, &known, &|_, _| None).unwrap();
        assert!(matches(r"m\.gives|m\.reach|loop", &text), "{:x}: {text}", f.address);
    }
}

#[test]
fn ds() {
    let Some(all) = &*ALL else { return };
    all.arm("card.nds", &all.nds);
    assert!(all.c("card.nds", "01ff8000").contains("* 5 + 7"), "code that is copied elsewhere at the start");
    for (i, value) in ["0x3e9", "0x7d3"].iter().enumerate() {
        let c = |name: &str| all.c("card.nds", &format!("ov{i:03}::{:08x}", all.overlays[i][name]));
        c("entry");
        assert!(c("call").contains(value));
    }
    assert!(all.found["card.nds"].text.contains("was packed"));
}

#[test]
fn nes() {
    let Some(all) = &*ALL else { return };
    for file in ["plain.nes", "banks.nes"] {
        assert!(all.c(file, "c000").contains("PPUCTRL") && matches(r"\+ '.x05'", all.c(file, "c010")) && all.c(file, "c020").contains("nmi"), "{file}");
    }
    for bank in ["bank00", "bank01"] {
        assert!(all.c("banks.nes", &format!("{bank}::8004")).contains('7'));
    }
}

#[test]
fn genesis() {
    let Some(all) = &*ALL else { return };
    let c = |at: &str| all.c("cart.md", at);
    assert!(c("00000200").contains("reset") && c("00000200").contains("0x1234") && matches(r"\+ 5", c("00000220")) && c("00000240").contains("irq6_vblank"));
}

#[test]
fn the_result_can_be_cut_into_cards() {
    let Some(all) = &*ALL else { return };
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("recovered.c"), &all.found["card.nds"].text).unwrap();
    let cards = split::make_cards(t.path(), split::BUDGET, true).unwrap();
    let names: std::collections::BTreeSet<&str> = cards.iter().flat_map(|c| c["defines"].as_array().unwrap()).map(|x| x.as_str().unwrap()).collect();
    assert!(names.len() >= 10 && names.iter().filter(|n| n.contains("02100000")).count() == 2, "{names:?}");
}
