//! Small GBA, DS, 3DS, NES and Genesis ROMs whose functions are known: what the pipeline recovers from them with Ghidra.
mod both;
use both::roms::*;
use rom2rust::{lift, rom_calls, split};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::LazyLock;

const GAME: &str = include_str!("recovered/game.c");
const THUMB_CALL: &str = r#"
.thumb
.thumb_func
exercise:
 push {lr}
 bl clamp
 adds r0, #73
 bl tail
 bl dispatch
 pop {pc}
.thumb_func
tail:
 adds r0, #1
 b clamp
.thumb_func
clamp:
 cmp r0, #5
 ble 1f
 movs r0, #5
1: bx lr
.thumb_func
dispatch:
 push {lr}
 cmp r1, #0
 beq other
 cmp r0, #2
 bls in_range
 bl fallback
in_range:
 lsls r0, r0, #2
 adr r3, first_table
 ldr r3, [r3, r0]
 mov pc, r3
 .balign 4
first_table: .word a0, a1, a2
a0: movs r0, #11
 pop {pc}
a1: movs r0, #12
 pop {pc}
a2: movs r0, #13
 pop {pc}
other:
 cmp r0, #2
 bhi fallback
 lsls r0, r0, #2
 adr r3, second_table
 ldr r3, [r3, r0]
 mov pc, r3
 .balign 4
second_table: .word b0, b1, b2
b0: movs r0, #21
 pop {pc}
b1: movs r0, #22
 pop {pc}
b2: movs r0, #23
 pop {pc}
fallback: movs r0, #0
 pop {pc}
 .balign 4
.global picture
picture: .hword 0x0020, 0xfe28, 0x2101, 0x3344, 0x0912, 0x4770, 0, 0
.global picture_odd
.set picture_odd, picture + 1
"#;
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
    ctr: Names,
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
    let crt = CRT.replace(" ldr r1,=game_main", " ldr r1,=exercise\n mov lr,pc\n bx r1\n ldr r1,=game_main") + THUMB_CALL;
    let extra = r#"
struct Sample { unsigned char tag; signed short delta; u32 count; };
N u32 read_keys(void) { return *(volatile u16 *)0x04000130; }
N u32 read_line(void) { return *(volatile u16 *)0x04000006; }
N u32 fields(volatile struct Sample *p) { return p->tag + p->delta + p->count; }
extern const unsigned char picture_odd[];
const unsigned char *volatile shown;
N void show(const unsigned char *p) { shown = p; }
N u32 combine(u32 a,u32 b,u32 c,u32 d,u32 e) { return a+b+c+d+e; }
N u32 countdown(u32 n) { while (n) { asm volatile("" : "+r"(n)); --n; } return n; }
"#;
    let gba_source = GAME.replace("int game_main", &format!("{extra}int game_main"))
        .replace("relative();", "score = combine(score,state,read_keys(),read_line(),fields((void*)0x03000040)); score += countdown(state); show(picture_odd); relative();");
    let (cart, gba) = link(&at("gba"), 0x08000000, &[("crt.s", &crt), ("game.c", &gba_source)], GBA);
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
    // The 3DS keeps code, constants and variables apart. `only_named` is in a table of the variables and nowhere else.
    let (code, ctr) = link(&at("ctr"), 0x00100000, &[("crt.s", &CRT.replace("0x3007f00", "0x0ffffff0")), ("game.c", &format!("{GAME}\n__attribute__((target(\"arm\"))) unsigned only_named(unsigned a) {{ return a * 5 + 0x2468; }}"))], CTR);
    let used = code.len() as u32;
    let code = padded(code, 0x1000);
    let pages = code.len() as u32 / 0x1000;
    let next = 0x00100000 + code.len() as u32;
    let program = [code, fill(words(&[0x12345678]), 0x1000, 0), fill(words(&[ctr["only_named"], 7]), 0x1000, 0)].concat();
    // add r0,r0,#0x3300; ldr r3,=add_score; bx r3, where the address comes from the main program's list of names
    let turn = [0xE280_0C33, 0xE59F_3000, 0xE12F_FF13, 0];
    let battle = cro(&Cro { name: "Battle", segments: [&turn, &[], &[]], exports: &[("run_turn", tag(0, 0))], named: &[("add_score", &[tag(0, 12)])], ..Default::default() });
    let own = cro(&Cro { name: "|static|", at: Some([[0x00100000, used], [next, 4], [next + 0x1000, 8]]), exports: &[("add_score", tag(0, ctr["add_score"] - 0x00100000 + 1))], ..Default::default() });
    let ctr_card = ctr_rom(&pack(&program, 0x100), true, [[0x00100000, pages, used], [next, 1, 4], [next + 0x1000, 1, 8]], 0x100, &[("Battle.cro", &battle), ("static.crs", &own), ("a.bin", b"text")]);
    let files = [("card.cci", ctr_card), ("cart.gba", cart), ("card.nds", card), ("plain.nes", nes_rom(&nes_program(), 0)), ("banks.nes", nes_rom(&[nes_bank(), nes_bank(), nes_program()].concat(), 2)), ("cart.md", genesis_rom())];
    let done = rom2rust::compare::each(2, files.len(), |i| {
        let (name, data) = &files[i];
        std::fs::write(at(name), data).unwrap();
        let folder = split::decompile(&at(name), &at(&format!("out-{name}")), 10).unwrap();
        let text = std::fs::read_to_string(folder.join("recovered.c")).unwrap().replace("\r\n", "\n");
        let by = text.split("\n// address ").skip(1).map(|x| (x.split(',').next().unwrap().to_owned(), x.to_owned())).collect();
        (*name, Found { folder, text: text.clone(), by })
    });
    Some(All { gba, nds, ctr, overlays: [names1, names2], found: done.into_iter().collect(), _t: t })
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
fn thumb_leaf_called_and_branched_to_keeps_its_callers_continuation() {
    let Some(all) = &*ALL else { return };
    let code = std::fs::read_to_string(all.found["cart.gba"].folder.join("pcode.tsv")).unwrap();
    let start = format!("F\t{:08x}\t", all.gba["exercise"]);
    let body = code.split_once(&start).unwrap().1.split("\nF\t").next().unwrap();
    let call = format!("P\tCALL\t-\tm:{:x}:4", all.gba["clamp"]);
    let continuation = format!("I\t{:08x}\t", all.gba["exercise"] + 6);
    assert!(body.contains(&call) && body.contains(&continuation), "{body}");
}

#[test]
fn a_picture_at_an_odd_address_is_no_function() {
    let Some(all) = &*ALL else { return };
    let found = &all.found["cart.gba"];
    let picture = format!("{:08x}", all.gba["picture"]);
    assert!(!found.by.contains_key(&picture), "{}", found.by[&picture]);
    assert!(std::fs::read_to_string(found.folder.join("data-entries.tsv")).unwrap().contains(&picture), "the pointer to it does look like one to a function");
}

#[test]
fn both_thumb_switches_export_all_their_cases() {
    let Some(all) = &*ALL else { return };
    let code = std::fs::read_to_string(all.found["cart.gba"].folder.join("pcode.tsv")).unwrap();
    let start = format!("F\t{:08x}\t", all.gba["dispatch"]);
    let body = code.split_once(&start).unwrap().1.split("\nF\t").next().unwrap();
    assert!(body.contains(&format!("P\tBRANCH\t-\tm:{:x}:4", all.gba["fallback"])), "{body}");
    for labels in [["a0", "a1", "a2"], ["b0", "b1", "b2"]] {
        let targets = labels.map(|name| format!("{:08x}", all.gba[name]));
        assert!(body.lines().any(|line| line == format!("J\t{}", targets.join("\t"))), "{body}");
        for target in targets {
            assert!(body.contains(&format!("I\t{target}\t")), "{body}");
        }
    }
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
fn ctr() {
    let Some(all) = &*ALL else { return };
    all.arm("card.cci", &all.ctr);
    assert!(all.c("card.cci", &format!("{:08x}", all.ctr["only_named"])).contains("0x2468"), "only a table leads there");
    let text = &all.found["card.cci"].text;
    assert!(text.contains("was packed") && text.contains("1 modules (.cro) with 16 bytes of code") && !text.contains("INCOMPLETE"));
    assert!(all.c("card.cci", &format!("{:08x}", all.ctr["add_score"])).contains("add_score"), "its real name");
    let turn = all.c("card.cci", "02000000");
    assert!(turn.contains("run_turn") && turn.contains("0x3300") && turn.contains("add_score"), "the module calls the main program: {turn}");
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

#[test]
fn readable_fixture() {
    let Some(all) = &*ALL else { return };
    let folder = &all.found["cart.gba"].folder;
    let functions = rom_calls::functions(folder).unwrap();
    let mut program = lift::load(folder).unwrap();
    let known = rom_calls::for_lift(&functions);
    lift::answers(&mut program, &known).unwrap();
    let rom = all._t.path().join("cart.gba");
    let bytes = std::fs::read(&rom).unwrap();
    let samples = [
        ("read_keys", 0),
        ("read_line", 0),
        ("fields", 1),
        ("combine", 5),
        ("countdown", 1),
        ("clamp", 1),
        ("arm_mix", 2),
        ("next_random", 0),
        ("add_score", 1),
        ("add_byte", 1),
    ];
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let runtime = both::repo().join("rom_files/gba.rs");
    let mut source =
        format!("#![allow(warnings)]\n#[path={runtime:?}] mod gba; use gba::*;\nfn main() {{\n");
    for (name, count) in samples {
        let a = all.gba[name] as u64;
        let f = &functions[&a];
        assert_eq!(f.arguments.len(), count, "{name}");
        for (i, slots) in f.arguments.iter().enumerate() {
            assert_eq!(slots.len(), 1);
            let reg = ["r0:4", "r1:4", "r2:4", "r3:4", "s0:4"][i];
            assert_eq!(slots[0].trim_end_matches('*'), reg, "{name}");
        }
        let raw = lift::lift(
            &program,
            &known[&a],
            &known,
            &lift::reader(&bytes, 0x08000000),
        )
        .unwrap();
        let after = rom_calls::readable(f, &raw);
        match name {
            "fields" => {
                for field in [
                    "field_0: u8",
                    "gap_1: [u8; 1]",
                    "field_2: i16",
                    "field_4: u32",
                ] {
                    assert!(after.contains(field), "{after}");
                }
            }
            "read_keys" => assert!(after.contains("fn read_keys(")),
            "read_line" => assert!(after.contains("fn read_scanline(")),
            "countdown" | "clamp" => {
                assert!(
                    raw.contains("match at")
                        && !after.contains("match at")
                        && after.contains("if "),
                    "{after}"
                );
                assert_eq!(after.contains("loop {"), name == "countdown");
            }
            "arm_mix" => assert!(after.contains("match at")),
            _ => continue,
        }
        if name == "arm_mix" {
            continue;
        }
        let records =
            rom_calls::record(&rom, 0x08000000, &functions, &[a], dir, "", 128, &|| false).unwrap();
        let record = &records[&a];
        assert!(
            record.cases > 0 && record.reached == record.all,
            "{name} {record:?}"
        );
        let bytes = std::fs::read(dir.join(format!("{a:08x}.rec"))).unwrap();
        assert_eq!(&bytes[..4], b"ROM1");
        let file = dir.join(format!("{name}.rec"));
        std::fs::write(
            &file,
            [
                (a as u32).to_le_bytes().as_slice(),
                &(bytes.len() as u32).to_le_bytes(),
                &bytes,
            ]
            .concat(),
        )
        .unwrap();
        for (label, body) in [("before", raw), ("after", after)] {
            let params = (0..count)
                .map(|i| format!(", param_{}: u32", i + 1))
                .collect::<String>();
            let args = (0..count).map(|i| format!(", a[{i}]")).collect::<String>();
            source += &format!(
                "fn {label}_{name}(m: &mut Gba{params})->u32 {{\n{body}\n}}\nCheck::new({rom:?},0x08000000,{file:?},|_|None).run(\"{label}_{name}\",{a},{},|m,a| {label}_{name}(m{args}) as u64);\n",
                f.result
            );
        }
        println!("{name}: {} ROM1 cases", record.cases);
    }
    source += "}\n";
    std::fs::write(dir.join("compare.rs"), source).unwrap();
    let exe = dir.join("compare.exe");
    assert!(
        std::process::Command::new("rustc")
            .current_dir(dir)
            .args(["--edition=2024", "compare.rs", "-o"])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    assert!(std::process::Command::new(exe).status().unwrap().success());
}
