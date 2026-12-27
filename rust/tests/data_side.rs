//! Tables that the pipeline carries over by itself, and values from the real game: the same as in the Python version, and a wrong byte is caught.
mod both;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use indexmap::IndexMap;
use rom2rust::real::{self, Real, Said};
use rom2rust::tables::{self, Card, Wrong};
use rom2rust::{common, leash};
use serde_json::{Value, json};

fn put(file: PathBuf, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// A file with the script, because "-c" cannot read all of this on Windows. The last line that it prints is its answer.
fn python(script: &str, given: &Value) -> Value {
    let folder = tempfile::tempdir().unwrap();
    put(folder.path().join("given.json"), &given.to_string());
    put(folder.path().join("ask.py"), &format!("import sys, json\nfrom pathlib import Path\nsys.path.insert(0, sys.argv[1])\ngiven = json.loads(Path(sys.argv[2]).read_text('utf-8'))\nfrom pipeline import cards, common, real, tables\n{script}"));
    let p = Command::new("python").args(["-X", "utf8"]).arg(folder.path().join("ask.py")).arg(both::repo()).arg(folder.path().join("given.json")).output().unwrap();
    let out = String::from_utf8(p.stdout).unwrap();
    serde_json::from_str(out.lines().last().unwrap_or_default()).unwrap_or_else(|_| panic!("{out}\n{}", String::from_utf8_lossy(&p.stderr)))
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

const MAKE: &str = r#"
from concurrent.futures import ThreadPoolExecutor
def one(x):
    try:
        r = tables.make(common.clang(), cards._flags(Path(given["root"]), given.get("flags", [])), Path(given["root"]), *x, given.get("prepare", ""), Path(given["keep"]), given["numbers"])
        r.pop("unit")
        return r
    except tables.Later as e: return {"later": str(e)}
    except RuntimeError as e: return {"wrong": str(e)}
with ThreadPoolExecutor(5) as pool: print(json.dumps(list(pool.map(one, given["units"]))))
"#;
const INSTALL: &str = r#"
lost = []
units = tables.install(Path(given["project"]), Path(given["keep"]), lost)
print(json.dumps([units, sorted(lost)]))
"#;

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
        let (new, old) = (top.join(format!("new{round}")), top.join(format!("old{round}")));
        let made = all(&root, &[], "", &new, &units, &numbers, 4);
        let python = python(MAKE, &json!({"root": root, "keep": old, "units": units, "numbers": numbers}));
        assert_eq!(json!(made), python, "Rust is left, Python is right");
        both::same_files(&new, &old);
        assert_eq!(made[0]["cards"]["potions-1"]["ok"], true, "{made:?}");
        assert_eq!(made[2]["cards"]["never-1"]["seen"], false);
        assert_eq!(made[5].get("later").is_some(), round == 0, "the number has a name in another file: {}", made[5]);
        numbers = made[4]["numbers"].as_object().unwrap().iter().map(|(n, v)| (n.clone(), v.as_u64().unwrap())).collect();
    }
    // the same files in the project
    let keep = top.join("new1");
    let (new, old) = (top.join("new/toy"), top.join("old/toy"));
    for ports in [false, true] {
        for p in [&new, &old] {
            if ports { with_ports(p) } else { new_crate(p) }
        }
        let mut lost = vec![];
        let units = tables::install(&new, &keep, &mut lost).unwrap();
        lost.sort();
        assert_eq!(json!([units, lost]), python(INSTALL, &json!({"project": old, "keep": keep})));
        both::same_files(&new, &old);
    }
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

/// Emerald's own tables, which the Python version made and proved: ROM2RUST_CARDS is the work folder of a project.
#[test]
fn tables_of_a_real_project() {
    let Some(work) = std::env::var_os("ROM2RUST_CARDS").map(PathBuf::from) else { return };
    let data: Value = serde_json::from_slice(&std::fs::read(work.join(".rom2rust/cards.json")).unwrap()).unwrap();
    let (root, kept, folder) = (PathBuf::from(data["root"].as_str().unwrap()), work.join(".rom2rust/data"), tempfile::tempdir().unwrap());
    let part = std::env::var("ROM2RUST_PART").unwrap_or("1/1".into());
    let (n, of) = part.split_once('/').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
    let mut units: Units = vec![];
    for f in rom2rust::sources::files(&root, &[".c", ".s"]) {
        let file = rom2rust::sources::below(&f, &root);
        if kept.join(tables::unit_name(&file) + ".bin").is_file() && !units.iter().any(|x| x.0 == file) {
            units.push((file, vec![]));
        }
    }
    units.sort_by(|a, b| a.0.cmp(&b.0));
    let units: Units = units.into_iter().enumerate().filter(|(i, _)| i % of == n - 1).map(|x| x.1).collect();
    let flags: Vec<String> = data["flags"].as_array().into_iter().flatten().map(|x| x.as_str().unwrap().into()).collect();
    let began = std::time::Instant::now();
    let made = all(&root, &flags, data["prepare"].as_str().unwrap_or(""), folder.path(), &units, &IndexMap::new(), 5);
    println!("{} files in {:.1?}", units.len(), began.elapsed());
    // Those that are not as they were kept: the program may have changed since. Then Python has to make them again.
    let ends = |unit: &str| [".bin", ".proof"].map(|end| tables::unit_name(unit) + end);
    let content = |folder: &Path, unit: &str| ends(unit).map(|n| std::fs::read(folder.join(n)).ok());
    let (other, said): (Units, Vec<Value>) = units.into_iter().zip(made).filter(|((unit, _), _)| content(folder.path(), unit) != content(&kept, unit)).unzip();
    let again = folder.path().join("again");
    let old = python(MAKE, &json!({"root": root, "flags": flags, "prepare": data["prepare"].as_str().unwrap_or(""), "keep": again, "units": other, "numbers": {}}));
    println!("{} of them were made again", other.len());
    assert_eq!(json!(said), old);
    let wrong: Vec<&String> = other.iter().map(|x| &x.0).filter(|unit| content(folder.path(), unit) != content(&again, unit)).collect();
    assert!(wrong.is_empty(), "these differ: {wrong:?}");
}

/// The project's Rust side again, on two copies of its port.
#[test]
fn install_in_a_real_project() {
    let Some(work) = std::env::var_os("ROM2RUST_CARDS").map(PathBuf::from) else { return };
    let (port, folder) = (work.parent().unwrap().join("port"), tempfile::tempdir().unwrap());
    let (new, old) = (folder.path().join("new"), folder.path().join("old"));
    for to in [&new, &old] {
        std::fs::create_dir_all(to.join("src")).unwrap();
        std::fs::copy(port.join("Cargo.toml"), to.join("Cargo.toml")).unwrap();
        for (name, data) in both::files(&port.join("src")).into_iter().filter(|x| x.0.extension().is_some_and(|e| e == "rs")) {
            std::fs::create_dir_all(to.join("src").join(&name).parent().unwrap()).unwrap();
            std::fs::write(to.join("src").join(&name), data).unwrap();
        }
    }
    let (keep, mut lost, began) = (work.join(".rom2rust/data"), vec![], std::time::Instant::now());
    let units = tables::install(&new, &keep, &mut lost).unwrap();
    println!("{} units in {:.1?}, {} names without an answer", units.len(), began.elapsed(), lost.len());
    lost.sort();
    assert_eq!(json!([units, lost]), python(INSTALL, &json!({"project": old, "keep": keep})));
    both::same_files(&new, &old);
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
    python("real._file(Path(given[0]), Path(given[1])); print(1)", &json!([top.path().join("play/000600"), top.path().join("old.elf")]));
    assert_eq!(std::fs::read(top.path().join("new.elf")).unwrap(), std::fs::read(top.path().join("old.elf")).unwrap());
    assert_eq!(real::of(&top.path().join("inputs/src/a.c").to_string_lossy()), None);
}

/// Some variables of the real game, at its moments.
#[test]
fn values_of_a_real_project() {
    let Some(work) = std::env::var_os("ROM2RUST_CARDS").map(PathBuf::from) else { return };
    let (inputs, folder) = (work.join("inputs/src/a.c"), tempfile::tempdir().unwrap());
    let Some(game) = real::of(&inputs.to_string_lossy()) else { return };
    let source: Value = serde_json::from_slice(&std::fs::read(work.join(".rom2rust/cards.json")).unwrap()).unwrap();
    let code = common::any_text(&Path::new(source["root"].as_str().unwrap()).join("src/task.c")).unwrap() + &common::any_text(&Path::new(source["root"].as_str().unwrap()).join("src/party_menu.c")).unwrap();
    let words: HashSet<String> = regex::Regex::new(r"\w+").unwrap().find_iter(&code).map(|x| x.as_str().to_owned()).collect();
    let names = IndexMap::from([("First".to_owned(), vec!["gTasks".to_owned(), "gMain".into()]), ("Second".into(), vec!["gSprites".into(), "gPartyMenu".into(), "gNope".into()]), ("Third".into(), vec!["gSaveBlock1Ptr".into(), "sPartyMenuInternal".into(), "sPartyMenuBoxes".into()]), ("None".into(), vec!["gNope".into()])]);
    let variables = HashMap::from([("gTasks".to_owned(), true), ("gSprites".into(), true), ("gMain".into(), false), ("gPartyMenu".into(), false)]);
    let functions = set(&["CB2_UpdatePartyMenu", "VBlankCB_PartyMenu", "SpriteCallbackDummy", "Task_HandleChooseMonInput"]);
    let given = json!({"game": game, "work": folder.path(), "functions": functions, "variables": variables, "words": words, "names": names});
    let old = python("r = real.Real(Path(given['game']), Path(given['work']), set(given['functions']), given['variables'], set(given['words']))\nt, d = r.functions_with(given['names'])\nprint(json.dumps([t, sorted(d)]))", &given);
    let began = std::time::Instant::now();
    let (text, done) = Real::new(&game, folder.path(), functions, variables, words).unwrap().functions_with(&names).unwrap();
    let mut done: Vec<String> = done.into_iter().collect();
    done.sort();
    println!("{} letters of C in {:.1?}, for {done:?}", text.len(), began.elapsed());
    for (new, old) in text.lines().zip(old[0].as_str().unwrap().lines()) {
        assert!(new == old, "new {}\nold {}", common::head(new, 900), common::head(old, 900));
    }
    assert_eq!(json!([text, done]), old);
    assert!(text.len() > 1000);
}

// ---- Programs ----

#[test]
fn an_error_is_said_in_words() {
    let here = std::env::temp_dir();
    assert!(leash::output(&rom2rust::cmd!["no-such-program-here"], &here, 5).is_err_and(|e| e.contains("was not found")));
    let p = leash::output(&rom2rust::cmd!["cmd", "/c", "echo one& echo an error 1>&2& exit 3"], &here, 20).unwrap();
    assert_eq!((p.code, p.errors().trim()), (3, "an error"));
    assert!(leash::output(&rom2rust::cmd!["ping", "-n", "9", "127.0.0.1"], &here, 1).is_err_and(|e| e.contains("more than 1 seconds")));
}
