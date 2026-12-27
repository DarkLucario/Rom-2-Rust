//! Tables that the pipeline carries over by itself, and values from the real game: all of it is known, and a wrong byte is caught.
mod both;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use indexmap::IndexMap;
use rom2rust::real::{self, Real, Said};
use rom2rust::tables::{self, Card, Wrong};
use rom2rust::common;
use serde_json::{Value, json};

fn put(file: PathBuf, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

const HEADER: &str = "struct Item { const char *name; unsigned short price; void (*use)(int); const unsigned char *icon; int kind:3; };\nextern const struct Item gItems[];\nextern int gCounter;\nvoid Heal(int amount);\n";
const ITEMS: &str = "#include \"items.h\"\nstatic const unsigned char sIcon[] = {1, 2, 3, 4};\nstatic const unsigned char sUnused[] = {9, 8, 7};\nint gCounter = 5;\nstatic int sRoom[4];\nint *const gInside = &sRoom[2];\nconst struct Item gItems[] = {\n#include \"data/potions.h\"\n};\n";
const POTIONS: &str = "    [0] = {\"Potion\", 300, Heal, &sIcon[1], -2},\n    [1] = {\"Elixir\", 1200, 0, sIcon, 3},\n    [2] = {.name = \"\"},\n";
const NEVER: &str = "#ifdef OTHER_GAME\nconst int gNever[] = {\n    [0] = 1,\n    [1] = 1,\n    [2] = 1,\n};\n#endif\n";
const HEAL: &str = "#include \"items.h\"\nstatic const int sRates[] = {1, 2};\nvoid Heal(int amount) { static const char *const sWords[] = {\"a\", \"b;{\"}; gCounter += amount * sRates[amount & 1] + sWords[amount & 1][0]; }\n";
/// The names of numbers in one, their use in the other. Between them is a piece from another file.
const NUMBERS: &str = "\t.set SPEED, 7\n\t.global SPEED\n\t.section .rodata\nSounds::\n\t.byte 1, 2\n";
const SCRIPT: &str = "\t.include \"macros.inc\"\n\t.section .rodata\n\t.global Script\nScript:\n# 1 \"data/piece.inc\"\n\t.byte SPEED\n\t.4byte Heal\n# 7 \"data/script.s\"\n\t.4byte Script + 4\n";

fn program(root: &Path) {
    for (name, text) in [("include/items.h", HEADER), ("include/gba/io_reg.h", ""), ("src/items.c", ITEMS), ("src/data/potions.h", POTIONS), ("src/data/never.h", NEVER), ("src/heal.c", HEAL),
        ("src/never.c", "#include \"data/never.h\"\nint Zero(void) { return 0; }\n"), ("src/other.c", "static const int sRates[] = {3, 4};\nint Rate(int i) { return sRates[i & 1]; }\n"),
        ("data/numbers.s", &NUMBERS.replace("Sounds::", "\t.global Sounds\nSounds:")), ("data/script.s", &SCRIPT.replace("\t.include \"macros.inc\"\n", "")), ("data/piece.inc", "\t.byte SPEED\n\t.4byte Heal\n")] {
        put(root.join(name), text);
    }
}

fn card(id: &str, file: &str, first: i64, last: i64) -> Value {
    json!({"id": id, "file": file, "lines": [first, last]})
}

/// Each file of a program with its cards.
type Units = Vec<(String, Vec<Value>)>;

/// What `make` says about each file, from the Rust version.
fn all(root: &Path, flags: &[String], prepare: &str, keep: &Path, units: &Units, numbers: &IndexMap<String, u64>, workers: usize) -> Vec<Value> {
    let (clang, flags, next) = (common::clang().unwrap(), common::c_flags(root, flags), AtomicUsize::new(0));
    let out: Vec<Mutex<Value>> = units.iter().map(|_| Mutex::default()).collect();
    std::thread::scope(|s| for _ in 0..workers {
        s.spawn(|| while let Some((i, (unit, cards))) = Some(next.fetch_add(1, SeqCst)).and_then(|i| Some((i, units.get(i)?))) {
            let cards: Vec<Card> = cards.iter().map(|c| Card::of(c).unwrap()).collect();
            *out[i].lock().unwrap() = match tables::make(&clang, &flags, root, unit, &cards, prepare, keep, numbers) {
                Ok(r) => json!({"cards": r.cards, "bytes": r.bytes, "links": r.links, "file": r.file, "outside": r.outside, "numbers": r.numbers}),
                Err(Wrong::Later(e)) => json!({"later": e}),
                Err(Wrong::Other(e)) => json!({"wrong": e}),
            };
        });
    });
    out.into_iter().map(|x| x.into_inner().unwrap()).collect()
}

fn new_crate(folder: &Path) {
    put(folder.join("Cargo.toml"), "[package]\nname = \"toy-game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    put(folder.join("src/lib.rs"), "//! A toy.\n#![allow(dead_code)]\n\npub fn one() -> i32 { 1 }\n");
}

/// The port of the sample, as far as the tables need it.
fn with_ports(folder: &Path) {
    new_crate(folder);
    let port = |line: &str| format!("// The original, line 3:\n//   {line}\n//   {{\n//   }}\npub unsafe extern \"C-unwind\" fn Heal(x: i32) {{}}\n// Heal as usize\npub fn at() -> usize {{ Heal as usize }}\n");
    put(folder.join("src/port_src_a_c_001.rs"), &port("static void Heal(int x)"));
    put(folder.join("src/port_src_heal_c_001.rs"), &port("void Heal(int x)"));
    put(folder.join("src/c_calls.rs"), "// ITEM Heal\npub unsafe extern \"C-unwind\" fn Heal(x: i32) {\n    if x == 7 {\n        return;\n    }\n    crate::port_src_heal_c_001::Heal(x)\n}\n");
    put(folder.join("src/c_globals.rs"), "// ITEM gCounter\n/// C: int\npub static gCounter: Global<i32> = Global::new();\n// ITEM sRoom\n/// C: int [4], sRoom of src/items.c\npub static sRoom_items: Global<[i32; 4]> = Global::new();\n// ITEM Heal__times\n/// C: int\npub static Heal__times: Global<i32> = Global::new();\n// ITEM sRoom2\n/// C: int [4]\npub static sRoom: Global<[i32; 4]> = Global::new();\n");
}

#[test]
fn tables_are_the_same_and_a_wrong_one_is_caught() {
    let folder = tempfile::tempdir().unwrap();
    let top = common::resolve(folder.path()).unwrap();
    let root = top.join("orig");
    program(&root);
    let units: Units = vec![
        ("src/items.c".into(), vec![card("items-1", "src/items.c", 2, 3), card("items-2", "src/items.c", 4, 9), card("potions-1", "src/data/potions.h", 1, 2), card("potions-2", "src/data/potions.h", 3, 3)]),
        ("src/heal.c".into(), vec![card("heal-1", "src/heal.c", 2, 2), card("heal-2", "src/heal.c", 3, 3)]),
        ("src/never.c".into(), vec![card("never-1", "src/data/never.h", 1, 7), card("never-2", "src/never.c", 2, 2)]),
        ("src/other.c".into(), vec![]),
        ("data/numbers.s".into(), vec![card("numbers", "data/numbers.s", 1, 6)]),
        ("data/script.s".into(), vec![card("piece", "data/piece.inc", 1, 2), card("script", "data/script.s", 7, 9)]),
    ];
    let mut numbers = IndexMap::new();
    for round in 0..2 {
        let new = top.join(format!("new{round}"));
        let made = all(&root, &[], "", &new, &units, &numbers, 4);
        both::known(&format!("round {round}"), &json!(made));
        both::known_files(&format!("files of round {round}"), &new, |_| true, both::steady);
        assert_eq!(made[0]["cards"]["potions-1"]["ok"], true, "{made:?}");
        assert_eq!(made[2]["cards"]["never-1"]["seen"], false);
        assert_eq!(made[5].get("later").is_some(), round == 0, "the number has a name in another file: {}", made[5]);
        numbers = made[4]["numbers"].as_object().unwrap().iter().map(|(n, v)| (n.clone(), v.as_u64().unwrap())).collect();
    }
    // the same files in the project
    let keep = top.join("new1");
    let new = top.join("new/toy");
    for ports in [false, true] {
        if ports { with_ports(&new) } else { new_crate(&new) }
        let mut lost = vec![];
        let units = tables::install(&new, &keep, &mut lost).unwrap();
        lost.sort();
        both::known(&format!("installed, ports {ports}"), &json!([units, lost]));
        both::known_files(&format!("the project, ports {ports}"), &new, |_| true, both::steady);
    }
    // a program that uses them
    let toy = top.join("use/toy");
    new_crate(&toy);
    tables::install(&toy, &keep, &mut vec![]).unwrap();
    put(toy.join("tests/use.rs"), include_str!("data_side/use.rs"));
    let ran = std::process::Command::new("cargo").args(["test", "--offline", "--test", "use"]).current_dir(&toy).output().unwrap();
    assert!(ran.status.success(), "{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
    assert!(rom2rust::sources::private_names(&root).unwrap().iter().eq(["sRates"]), "names that two files share stay apart");
    // the proof
    let toy = top.join("proof");
    new_crate(&toy);
    tables::install(&toy, &keep, &mut vec![]).unwrap();
    let said = tables::prove(&toy).unwrap();
    assert!(said.len() == 5 && said.values().all(|x| x.is_empty()), "{said:?}");
    let file = toy.join("src/data/src_items_c.bin");
    let good = std::fs::read(&file).unwrap();
    for (what, old, new) in [("byte", &300u16.to_le_bytes()[..], &301u16.to_le_bytes()[..]), ("text", b"Elixir", b"Elixer"), ("name", b"\x04\x00Heal", b"\x04\x00Hurt")] {
        let at: Vec<usize> = memchr::memmem::find_iter(&good, old).collect();
        assert_eq!(at.len(), 1, "{what}");
        std::fs::write(&file, [&good[..at[0]], new, &good[at[0] + old.len()..]].concat()).unwrap();
        let said = tables::prove(&toy).unwrap();
        assert!(!said["src_items_c"].is_empty() && said["src_heal_c"].is_empty(), "{what}: {said:?}");
    }
}

/// Item 255 ("none") of a list with 65: harmless in C on the console, so it must not reach another variable or crash here. A restart clears it too.
#[test]
fn variables_have_room_behind_them() {
    let t = tempfile::tempdir().unwrap();
    let globals = t.path().join("c_globals.rs");
    let items = [("LIST", "pub static LIST: Global<[[u64; 12]; 65]> = Global::new();"), ("ONE", "pub static ONE: Global<u8> = Global::new();")];
    rom2rust::stubs::add_items(&globals, &items.map(|(a, b)| (a.to_owned(), b.to_owned())).into_iter().collect()).unwrap();
    put(t.path().join("c_types.rs"), "pub type B = u8;\n");
    put(t.path().join("main.rs"), include_str!("data_side/room.rs"));
    let ran = std::process::Command::new("rustc").args(["--edition", "2024", "-Awarnings", "main.rs"]).current_dir(t.path()).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    let ran = std::process::Command::new(t.path().join("main.exe")).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
}

#[test]
fn a_function_has_one_address() {
    let folder = tempfile::tempdir().unwrap();
    let src = folder.path().join("src");
    put(src.join("c_calls.rs"), "pub unsafe extern \"C-unwind\" fn a__Step(x: u8) -> i32 {\n    if let Some(at) = stand_in(\"a__Step\") {\n        return 1;\n    }\n    crate::port_a_c_001::Step(x)\n}\n");
    let head = "pub unsafe extern \"C-unwind\" fn Step(x: u8) -> i32 { 0 }\npub unsafe extern \"C-unwind\" fn Own() {}\n";
    put(src.join("port_a_c_001.rs"), &format!("{head}// Step as usize\nlet a = Step as usize; let b = Own as usize; let c = Step as *const () as usize; let d = x.Step as usize; // Step as usize\n"));
    assert_eq!(tables::ways(folder.path()).unwrap(), HashMap::from([(("port_a_c_001".to_owned(), "Step".to_owned()), "a__Step".to_owned())]));
    assert_eq!([tables::one_address(folder.path()).unwrap(), tables::one_address(folder.path()).unwrap()], [1, 0]);
    let new = std::fs::read_to_string(src.join("port_a_c_001.rs")).unwrap();
    assert_eq!(new, format!("{head}// Step as usize\nlet a = crate::c_calls::a__Step as usize; let b = Own as usize; let c = crate::c_calls::a__Step as *const () as usize; let d = x.Step as usize; // Step as usize\n"));
}

// ---- Values from the real game ----

const SAID: &str = r#"{func = 0x8164b55 <Task_Wait>, active = 1 '\001', prev = -2 '\376', data = {1, -217}, name = "AB\000", kind = KIND_B, odd = (KIND_A | unknown: 0x8), {x = 5, y = {on = true}},
  next = 0x2001000, text = 0x86a0a3c <sText> "Hello, {you}", all = (void *) 0x0, back = 0x3000010 <gList+8>, call = (void (*)(int)) 0x8000101 <Known>}"#;

fn set(words: &[&str]) -> HashSet<String> {
    words.iter().map(|x| x.to_string()).collect()
}

#[test]
fn what_the_debugger_prints_becomes_c() {
    let Said::List(all) = real::tree(SAID).unwrap() else { panic!() };
    let get = |n: &str| &all.iter().find(|x| x.0.as_deref() == Some(n)).unwrap().1;
    assert_eq!(*get("func"), Said::At(0x8164B55, "Task_Wait".into()));
    assert_eq!(*get("data"), Said::List(vec![(None, Said::Text("1".into())), (None, Said::Text("-217".into()))]));
    assert_eq!(*get("back"), Said::At(0x3000010, "gList+8".into()));
    assert!(real::tree("No symbol \"gNope\" in current context.").is_err());
    let game = Real { functions: set(&["Known"]), variables: HashMap::from([("gList".into(), true)]), words: set(&["KIND_A", "KIND_B", "sText"]), ..Default::default() };
    let mut found = vec![];
    let text = game.value(&real::tree(SAID).unwrap(), "gTask", &mut found);
    assert!(text.contains(r#".func = 0, .active = 1, .prev = -2, .data = {1, -217}, .name = "AB\000", .kind = KIND_B, .odd = (KIND_A | 0x8), {.x = 5, .y = {.on = 1}}"#), "{text}");
    assert!(text.contains(".call = Known"));
    assert_eq!(found.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["gTask.func", "gTask.next", "gTask.text", "gTask.back"]);
}

#[test]
fn memory_as_a_program_file() {
    let top = tempfile::tempdir().unwrap();
    put(top.path().join("play/000600.ewram.bin"), &"wide".repeat(4));
    put(top.path().join("play/000600.iwram.bin"), "fastfas");
    assert_eq!(real::moments(top.path()), [top.path().join("play").join("000600")]);
    real::as_program(&top.path().join("play/000600"), &top.path().join("new.elf")).unwrap();
    let data = std::fs::read(top.path().join("new.elf")).unwrap();
    both::known("the program", &json!(rom2rust::bytes::hex(&data)));
    assert_eq!(real::of(&top.path().join("inputs/src/a.c").to_string_lossy()), None);
}
