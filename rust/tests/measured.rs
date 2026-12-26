//! The start page, the measurements and emulate: the same as in Python, and each reads what the other wrote.
mod both;
use both::*;
use rom2rust::{emulate, flame};
use serde_json::Value;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

/// A folder that stands in for the pipeline's own, so that nothing is written there.
fn root() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    fs::copy(repo().join("platforms.json"), t.path().join("platforms.json")).unwrap();
    t
}

fn at(t: &tempfile::TempDir) -> [(&str, &OsStr); 1] {
    [("ROM2RUST_ROOT", t.path().as_os_str())]
}

fn ask(code: &str, args: &[&Path]) -> String {
    let done = Command::new("python").args(["-I", "-X", "utf8", "-c", &format!("import sys; sys.path[:0]=[{:?}, {:?}]\nfrom pathlib import Path\n{code}", repo(), repo().join("headless/common"))]).args(args).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap().replace("\r\n", "\n")
}

fn numbers(page: &str) -> Value {
    let mut v: Value = serde_json::from_str(page.trim().strip_prefix("flame(").unwrap().strip_suffix(')').unwrap()).unwrap();
    v["at"] = Value::Null;
    v
}

/// 1 and 1.0 are the same.
fn alike(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| alike(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, x)| y.get(k).is_some_and(|y| alike(x, y))),
        _ => a == b,
    }
}

#[test]
fn both_read_what_the_other_measured() {
    let t = root();
    same(&["platforms".as_ref()], &at(&t));
    let store = t.path().join("output/flame");
    fs::write(store.join("disk.json"), ask("from pipeline import flame; import json\nprint(json.dumps({'at': 'x', 'places': [], 'sizes': [[list(k), v] for k, v in flame.disk([Path(sys.argv[1])]).items()]}))", &[&repo().join("rust/src")])).unwrap();
    let left = store.join("now-1-1");
    fs::create_dir(&left).unwrap();
    fs::write(left.join("sums.json"), r#"{"since":"2020-01-01","commands":3,"time":[[["rom2rust run","batch: kits","cargo test","rustc é"],2.5],[["rom2rust run","waiting"],1]],"moved":[[["rom2rust run","cargo build"],[5,1000000]]]}"#).unwrap();
    let old = ask("from pipeline import flame\nprint(flame.show(Path(sys.argv[1])))", &[&store]);
    let (new, old) = (numbers(&flame::show(&store)), numbers(&old));
    assert!(alike(&new, &old), "{new}\n{old}");
    assert_eq!(new["commands"], 5);
    assert_eq!(new["since"], "2020-01-01");
    // what was left over is added to the total by the next command
    rust(&["platforms".as_ref()], &at(&t));
    let total: Value = serde_json::from_str(&fs::read_to_string(store.join("total.json")).unwrap()).unwrap();
    assert!(total["commands"] == 6 && !left.exists());
}

#[test]
fn the_same_files_on_the_drive() {
    let place = repo().join("rust/target/debug/build");
    let old: Value = serde_json::from_str(&ask("from pipeline import flame; import json\nprint(json.dumps(sorted([list(k), v] for k, v in flame.disk([Path(sys.argv[1])]).items())))", &[&place])).unwrap();
    let mut new: Vec<_> = flame::disk(&[place]).into_iter().collect();
    new.sort();
    assert_eq!(serde_json::to_value(&new).unwrap(), old);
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
    let steady = |text: String| { let i = text.find("<p>20").unwrap(); format!("{}{}", &text[..i], &text[i + 19..]) };
    let a = rust(&["report".as_ref()], &at(&t));
    let new = steady(read());
    let b = python(&["report".as_ref()], &at(&t));
    assert_eq!(a, b);
    assert!(new == steady(read()), "the pages differ");
    assert!(new.contains("Two&#x27;s") && new.contains("rom2rust COMMAND"));
}

#[test]
fn the_emulator_gets_everything() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("test.gba"); // made here: there are no ROM files in the project
    ask("import checks\nif checks.NDK: Path(sys.argv[1]).write_bytes(checks.link(Path(sys.argv[2]), Path(sys.argv[3]), 0x08000000, '--target=armv4t-none-eabi').ljust(0x100000, b'\\0'))", &[&rom, t.path(), &repo().join("headless/gba/tests/cartridge.c")]);
    if !rom.is_file() || !repo().join("headless/gba/gba-headless.exe").is_file() {
        return;
    }
    fs::write(t.path().join("keys.txt"), "5 A+UP\n").unwrap();
    let play = |out: &Path, run: fn(&[&OsStr], Env) -> Said| run(&["emulate".as_ref(), rom.as_ref(), "--frames".as_ref(), "20".as_ref(), "--at".as_ref(), "20".as_ref(), "--input".as_ref(), t.path().join("keys.txt").as_ref(), "--out".as_ref(), out.as_ref()], &[]);
    let (new, old) = (t.path().join("new"), t.path().join("old"));
    let (a, b) = (play(&new, rust), play(&old, python));
    assert!(!a.err.contains("passed on"));
    assert_eq!((a.code, a.out.replace("new", "old")), (0, b.out));
    same_files(&new, &old);
    assert!(new.join("000020.png").is_file());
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
    let files = [("a.iso", ps2.clone(), "ps2"), ("b.iso", psp.clone(), "psp"), ("c.cso", packed(&ps2, false), "ps2"), ("d.CSO", packed(&psp, true), "psp"), ("e.iso", vec![1; 10], "psp"), ("f.cso", b"CISO".to_vec(), "psp"), ("g.PBP", vec![], "psp"), ("h.zso", vec![], "ps2")];
    for (name, data, console) in files {
        let file = t.path().join(name);
        fs::write(&file, data).unwrap();
        let old = ask("from pipeline import emulate\nprint(emulate.emulator_for(Path(sys.argv[1])))", &[&file]);
        let new = emulate::emulator_for(&repo(), &file).unwrap();
        assert_eq!(new.to_str().unwrap(), old.trim(), "{name}");
        assert!(new.ends_with(format!("{console}-headless.exe")), "{name}");
    }
}
