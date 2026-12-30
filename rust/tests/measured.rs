//! The start page, the measurements and emulate: what they say is known.
mod both;
use both::*;
use rom2rust::{emulate, flame};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;

/// A folder that stands in for the pipeline's own, so that nothing is written there.
fn root() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn at(t: &tempfile::TempDir) -> [(&str, &OsStr); 1] {
    [("ROM2RUST_ROOT", t.path().as_os_str())]
}

fn numbers(page: &str) -> Value {
    let mut v: Value = serde_json::from_str(page.trim().strip_prefix("flame(").unwrap().strip_suffix(')').unwrap()).unwrap();
    v["at"] = Value::Null;
    v
}

#[test]
fn what_was_measured() {
    let t = root();
    same(&["platforms".as_ref()], &at(&t));
    let store = t.path().join("output/flame");
    fs::write(store.join("disk.json"), r#"{"at": "x", "places": [], "sizes": [[["output", "a.rs"], 1500000], [["output", "b", "c.bin"], 700], [["target", "x.dll"], 90000000]]}"#).unwrap();
    let left = store.join("now-1-1");
    fs::create_dir(&left).unwrap();
    fs::write(left.join("sums.json"), r#"{"since":"2020-01-01","commands":3,"time":[[["rom2rust run","batch: kits","cargo test","rustc é"],2.5],[["rom2rust run","waiting"],1]],"moved":[[["rom2rust run","cargo build"],[5,1000000]]]}"#).unwrap();
    let new = numbers(&flame::show(&store));
    known("sizes", &new["disk"]);
    known("names of the numbers", &json!(new.as_object().unwrap().keys().collect::<Vec<_>>()));
    assert_eq!(new["commands"], 4);
    assert_eq!(new["since"], "2020-01-01");
    // what was left over is added to the total by the next command
    rust(&["platforms".as_ref()], &at(&t));
    let total: Value = serde_json::from_str(&fs::read_to_string(store.join("total.json")).unwrap()).unwrap();
    assert!(total["commands"] == 5 && !left.exists());
}

#[test]
fn the_start_page() {
    let t = root();
    for (name, label) in [("a b", "One <1>"), ("é#", "Two's")] {
        let folder = t.path().join("output/intake").join(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("reference.json"), format!("{{\"label\": \"{label}\", \"platform_name\": \"GBA & co\", \"strategy\": \"x\"}}")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let page = t.path().join("output/Start.html");
    let read = || {
        let text = fs::read_to_string(&page).unwrap();
        let at = text.find("{\"at\":\"").unwrap();
        let (a, b) = text.split_at(at);
        format!("{a}{}", &b[b.find("\"since\"").unwrap()..]) // without the time
    };
    rust(&["report".as_ref()], &at(&t));
    let new = read();
    assert!(new.find("Two&#x27;s").unwrap() < new.find("One &lt;1&gt;").unwrap(), "the newest first");
    assert!(new.contains("GBA &amp; co") && new.contains("/a%20b\"") && new.contains("<td>Ghidra</td>") && new.ends_with("</article></html>"));
    assert!(new.contains("Two&#x27;s") && new.contains("rom2rust COMMAND"));
}

#[test]
fn the_emulator_gets_everything() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("test.gba"); // made here: there are no ROM files in the project
    if !repo().join("headless/gba/gba-headless.exe").is_file() {
        return println!("gba-headless is not built");
    }
    fs::write(t.path().join("a.ld"), "SECTIONS { . = 0x8000000; .all : { *(.start) *(.text*) *(.rodata*) } /DISCARD/ : { *(.ARM*) *(.comment) } }").unwrap();
    roms::run("clang", &["-marm", "-O2", "-ffreestanding", "-fno-builtin", "--target=armv4t-none-eabi", "-c", repo().join("headless/gba/tests/cartridge.c").to_str().unwrap(), "-o", "a.o"], t.path());
    roms::run("ld.lld", &["-T", "a.ld", "-e", "start", "a.o", "-o", "a.elf"], t.path());
    roms::run("llvm-objcopy", &["-O", "binary", "a.elf", "a.bin"], t.path());
    fs::write(&rom, roms::fill(fs::read(t.path().join("a.bin")).unwrap(), 0x100000, 0)).unwrap();
    fs::write(t.path().join("keys.txt"), "5 A+UP\n").unwrap();
    let new = t.path().join("new");
    assert_eq!(same(&["emulate".as_ref(), rom.as_ref(), "--frames".as_ref(), "20".as_ref(), "--at".as_ref(), "20".as_ref(), "--input".as_ref(), t.path().join("keys.txt").as_ref(), "--out".as_ref(), new.as_ref()], &[]).code, 0);
    assert!(new.join("000020.png").is_file());
    let names: Vec<String> = files(&new).iter().map(|x| x.0.to_string_lossy().into_owned()).collect();
    known("what it writes", &json!(names));
    assert_eq!(same(&["emulate".as_ref(), "missing.gba".as_ref(), "--frames".as_ref(), "5".as_ref(), "--out".as_ref(), new.as_ref()], &[]).code, 1);
}

#[test]
fn games_that_no_emulator_knows() {
    assert!(same(&["emulate".as_ref(), "game.sfc".as_ref()], &[]).out.starts_with("Check failed: Give the ROM first."));
    let t = root();
    let said = same(&["emulate".as_ref(), "game.gba".as_ref(), "--out".as_ref(), "x".as_ref()], &at(&t));
    assert!(said.out.contains("is missing. Make it with: python "));
}

#[test]
fn the_disc_says_which_playstation() {
    let t = tempfile::tempdir().unwrap();
    let image = |system: &[u8]| {
        let mut x = vec![0u8; 0x9000];
        x[0x8001..0x8006].copy_from_slice(b"CD001");
        x[0x8008..0x8028].fill(b' ');
        x[0x8008..0x8008 + system.len()].copy_from_slice(system);
        x
    };
    let packed = |image: &[u8], plain: bool| {
        let parts: Vec<Vec<u8>> = image.chunks(2048).map(|p| if plain { p.to_vec() } else {
            let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::best());
            e.write_all(p).unwrap();
            e.finish().unwrap()
        }).collect();
        let mut out = b"CISO".to_vec();
        out.extend([24, 0, 0, 0]);
        out.extend((image.len() as u64).to_le_bytes());
        out.extend(2048u32.to_le_bytes());
        out.extend([1, 0, 0, 0]);
        let mut at = 24 + 4 * (parts.len() as u32 + 1);
        for p in &parts {
            out.extend((at | (plain as u32) << 31).to_le_bytes());
            at += p.len() as u32;
        }
        out.extend(at.to_le_bytes());
        parts.iter().for_each(|p| out.extend(p));
        out
    };
    let (ps2, psp) = (image(b"PLAYSTATION"), image(b"PSP GAME"));
    let files = [("a.iso", ps2.clone(), "ps2"), ("b.iso", psp.clone(), "psp"), ("c.cso", packed(&ps2, false), "ps2"), ("d.CSO", packed(&psp, true), "psp"), ("e.iso", vec![1; 10], "psp"), ("f.cso", b"CISO".to_vec(), "psp"), ("g.PBP", vec![], "psp"), ("h.zso", vec![], "ps2"), ("i.iso", [vec![0; 0x10000], b"MICROSOFT*XBOX*MEDIA".to_vec()].concat(), "xbox"), ("j.xiso", vec![], "xbox")];
    for (name, data, console) in files {
        let file = t.path().join(name);
        fs::write(&file, data).unwrap();
        let new = emulate::emulator_for(&repo(), &file).unwrap();
        assert!(new.ends_with(format!("{console}-headless.exe")), "{name}");
    }
}

/// Sums go on from command to command, an error stays an error, and what a closed command left still counts.
#[test]
fn sums_go_on() {
    let p = Project::free();
    p.write("game/a.c", "int One(void)\n{\n    return 1;\n}\n");
    assert_eq!(p.go(&["split", "@game", "@cards"]).code, 0);
    let page = || {
        let text = p.read("cards/.rom2rust/flame/flame.js");
        serde_json::from_str::<Value>(text.trim().strip_prefix("flame(").unwrap().trim_end_matches(';').strip_suffix(')').unwrap()).unwrap()
    };
    assert_eq!(p.go(&["work", "@cards", "map"]).code, 0);
    let before = page()["commands"].as_u64().unwrap();
    let said = p.go(&["work", "@cards", "show", "nothing"]);
    assert!(said.code == 1 && said.out.contains("nothing"), "{said:?}");
    assert_eq!(page()["commands"], before + 1);
    p.write("cards/.rom2rust/flame/now-1-1/0.log", "");
    p.write("cards/.rom2rust/flame/now-1-1/sums.json", r#"{"since": "2026-01-01", "commands": 1, "time": [[["rom2rust run"], 5]], "moved": []}"#);
    assert_eq!(p.go(&["work", "@cards", "map"]).code, 0);
    assert_eq!((&page()["commands"], &page()["since"]), (&(before + 3).into(), &"2026-01-01".into()));
    let total = p.json("cards/.rom2rust/flame/total.json");
    assert!(total["time"].as_array().unwrap().iter().any(|x| x[0] == serde_json::json!(["rom2rust run"]) && x[1].as_f64() >= Some(5.0)), "{total}");
    assert!(!p.at("cards/.rom2rust/flame/now-1-1").exists());
    // When measuring fails, the command still runs.
    std::fs::remove_dir_all(p.at("cards/.rom2rust/flame")).unwrap();
    p.write("cards/.rom2rust/flame", "a file in its place");
    assert_eq!(p.go(&["work", "@cards", "map"]).code, 0);
}
