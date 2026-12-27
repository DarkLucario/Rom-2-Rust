//! A small GBA game goes the whole way: ported without a model, the console put around it, played in the app's frame loop. Its pictures must be those of the original in the emulator.
mod both;
use both::*;
use std::path::Path;
use std::process::Command;

const HEAD: &str = include_str!("around/io_reg.h");
const GAME: &str = include_str!("around/game.c");
/// From this frame on, these buttons are held.
const KEYS: [(i32, u32); 8] = [(20, 16), (60, 0), (70, 128 | 16), (110, 2), (130, 1), (150, 32), (200, 64 | 1), (240, 0)];
const PICTURES: &str = r#"use small_game::{base::{saves::Saves, Machine}, game::MyGame, gba};
#[test] fn pictures() {
    let folder = std::env::temp_dir().join(format!("rom2rust-console-{}", std::process::id()));
    let mut m = Machine::<MyGame>::new(Saves::new(&folder)); m.resize([1920.0, 1080.0]);
    // The controller's own numbers on Android, in the order of the GBA's bits: A B SELECT START right left up down
    let codes = [96, 97, 109, 108, 22, 21, 19, 20];
    let keys = KEYS;
    let (mut out, mut sound) = (String::new(), Vec::new());
    for f in 1..=400 {
        if let Some((_, held)) = keys.iter().find(|k| k.0 == f) { for (i, c) in codes.iter().enumerate() { m.pads.key(1, *c, held >> i & 1 != 0); } }
        m.frame();
        assert_eq!(m.screen.pixels.len(), 240 * 160);
        sound.extend(m.sound.iter().flat_map(|s| s.to_le_bytes()));
        let now = unsafe { &gba::picture::FRAME[..240 * 160] };
        let hash = now.iter().flat_map(|p| p.to_le_bytes()).fold(0xCBF29CE484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001B3));
        out += &format!("{hash:016x}\n");
    }
    std::fs::write("pictures.txt", out).unwrap();
    std::fs::write("sound.raw", sound).unwrap();
}
"#;

fn tool(name: &str, args: &[&str], folder: &Path) {
    let done = Command::new(rom2rust::common::clang().unwrap().with_file_name(format!("{name}.exe"))).args(args).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "{name}: {}", String::from_utf8_lossy(&done.stderr));
}

/// The game as a ROM, built by the C compiler.
fn rom(folder: &Path) -> std::path::PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    for (name, text) in [("crt.s", include_str!("around/crt.s")), ("divide.c", include_str!("around/divide.c")), ("game.c", &GAME.replace("#include \"include/gba/io_reg.h\"\n", HEAD)),
        ("l.ld", "MEMORY { r : ORIGIN = 0x08000000, LENGTH = 1M  w : ORIGIN = 0x2200000, LENGTH = 1M }\nSECTIONS { .text : { *(.init) *(.text .text.*) *(.rodata .rodata.*) } > r .bss (NOLOAD) : { *(.bss .bss.* COMMON) } > w }")] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    tool("clang", &["--target=thumbv4t-none-eabi", "-mcpu=arm7tdmi", "-mthumb", "-O2", "-ffreestanding", "-fno-inline", "-c", "crt.s", "divide.c", "game.c"], folder);
    tool("ld.lld", &["-T", "l.ld", "-e", "0x8000000", "crt.o", "divide.o", "game.o", "-o", "a.elf"], folder);
    tool("llvm-objcopy", &["-O", "binary", "-j", ".text", "a.elf", "a.bin"], folder);
    let mut data = std::fs::read(folder.join("a.bin")).unwrap();
    data.resize(data.len().max(0x8000), 0);
    std::fs::write(folder.join("game.gba"), data).unwrap();
    folder.join("game.gba")
}

fn keys(moved: i32) -> String {
    let names = [(1, "A"), (2, "B"), (16, "RIGHT"), (32, "LEFT"), (64, "UP"), (128, "DOWN")];
    KEYS.iter().map(|(f, held)| {
        let all: Vec<&str> = names.iter().filter(|x| held & x.0 != 0).map(|x| x.1).collect();
        format!("{} {}\n", f + 1 + moved, if all.is_empty() { "-".into() } else { all.join("+") })
    }).collect()
}

/// The pictures of a run, from its frames.tsv.
fn hashes(run: &Path) -> Vec<String> {
    std::fs::read_to_string(run.join("frames.tsv")).unwrap().lines().skip(1).map(|x| x.split('\t').nth(2).unwrap().to_owned()).collect()
}

fn original(folder: &Path, frames: &str) -> Vec<String> {
    std::fs::write(folder.join("keys.txt"), keys(0)).unwrap();
    let done = Command::new(repo().join("headless/gba/gba-headless.exe")).args(["game.gba", "--frames", frames, "--input", "keys.txt", "--out", "run"]).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "{done:?}");
    hashes(&folder.join("run"))
}

fn cargo(folder: &Path, args: &[&str]) {
    let done = Command::new("cargo").args(args).current_dir(folder).output().unwrap();
    assert!(done.status.success(), "{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
}

fn different(all: &[String]) -> usize {
    all.iter().collect::<std::collections::HashSet<_>>().len()
}

fn samples(raw: &[u8]) -> Vec<f64> {
    raw.as_chunks::<4>().0.iter().map(|x| i16::from_le_bytes([x[0], x[1]]) as f64).collect()
}

/// The commands change nothing when they run a second time.
fn twice(p: &Pair, port: &str) {
    let before = files(&p.at(port).join("src"));
    assert_eq!(p.go(&["console", &format!("@{port}")]).code, 0);
    assert!(before == files(&p.at(port).join("src")), "a second time changes something");
}

#[test]
fn from_c() {
    if !repo().join("headless/gba/gba-headless.exe").is_file() {
        return println!("gba-headless is not built");
    }
    let p = Pair::new();
    p.write("game/include/gba/io_reg.h", HEAD);
    p.write("game/game.c", GAME);
    for args in [&["game", "@Small Game"][..], &["split", "@game", "@work"]] {
        assert_eq!(p.go(args).code, 0);
    }
    assert!(p.go(&["console", "@Small Game"]).out.contains("src/c_calls.rs is missing"));
    let said = p.go(&["run", "@work", "@Small Game", "--models", "none"]);
    for (id, state) in p.json("work/.rom2rust/status.json").as_object().unwrap().iter().filter(|x| x.0.starts_with("game-c")) {
        assert_eq!(state["state"], "done", "{id}: {said:?}");
    }
    assert!(p.go(&["console", "@Small Game"]).out.contains("are not in the project yet"));
    p.go(&["work", "@work", "data", "@Small Game"]);
    assert_eq!(p.go(&["console", "@Small Game"]).code, 0);
    p.same_files("Small Game");
    twice(&p, "Small Game");
    let port = p.at("Small Game");
    std::fs::write(port.join("tests/pictures.rs"), PICTURES.replace("KEYS", &format!("{KEYS:?}"))).unwrap();
    cargo(&port, &["test", "--offline", "--test", "pictures"]);
    let ours: Vec<String> = std::fs::read_to_string(port.join("pictures.txt")).unwrap().lines().map(str::to_owned).collect();
    let folder = p.at("rom");
    rom(&folder);
    let theirs = original(&folder, "410");
    assert!(different(&ours) > 150, "the picture hardly moves");
    // The console needs one frame before the game's first one, so its buttons come one later too. 260: the restart itself, for which the GBA needs part of a picture.
    let differ: Vec<usize> = (10..400).filter(|i| ours[*i] != theirs[i + 1] && *i != 260).collect();
    assert!(differ.is_empty(), "{differ:?}");
    // The sound, in pieces of a tenth of a second: as loud, and as high (how often it changes sides). Not sample by sample: the emulator smooths it.
    let wave = std::fs::read(folder.join("run/sound.wav")).unwrap();
    let start = wave.windows(4).position(|x| x == b"data").unwrap() + 8;
    let (ours, theirs) = (samples(&std::fs::read(port.join("sound.raw")).unwrap()), samples(&wave[start..]));
    let loud = |a: &[f64], i: usize| (a[i..i + 3277].iter().map(|x| x * x).sum::<f64>() / 3277.0).sqrt();
    let high = |a: &[f64], i: usize| a[i..i + 3278].windows(2).filter(|x| (x[0] < 0.0) != (x[1] < 0.0)).count();
    for at in [16000, 32768, 52000, 66000, 80000, 180000] {
        let (mine, original) = (loud(&ours, at), loud(&theirs, at + 549));
        assert!(original > 1000.0, "silent at {at}");
        assert!((mine / original - 1.0).abs() <= 0.15, "loudness at {at}: {mine} and {original}");
        if at < 50000 || at == 180000 {
            assert!(high(&ours, at).abs_diff(high(&theirs, at + 549)) <= 2, "pitch at {at}");
        }
    }
}

#[test]
fn from_a_rom_without_source() {
    if !repo().join("headless/gba/gba-headless.exe").is_file() {
        return println!("gba-headless is not built");
    }
    let p = Pair::new();
    let folder = p.at("");
    rom(&folder);
    std::fs::create_dir_all(p.place("old")).unwrap();
    std::fs::copy(folder.join("game.gba"), p.place("old").join("game.gba")).unwrap();
    p.write("port/src/lib.rs", "");
    p.write("port/Cargo.toml", "[package]\nname = \"small-game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    assert_eq!(p.go(&["split", "@game.gba", "@work"]).code, 0);
    p.go(&["run", "@work", "@port", "--models", "none"]);
    assert!(p.go(&["console", "@port"]).out.contains("src/console/"));
    p.same_files("port/src");
    twice(&p, "port");
    let (theirs, port) = (original(&folder, "400"), p.at("port"));
    // The port may be one picture ahead or behind, because the time that its start takes is an estimate. With the buttons moved as much, all must be the same.
    let least = [-1i32, 0, 1].map(|s| {
        std::fs::write(folder.join("moved.txt"), keys(-s)).unwrap();
        cargo(&port, &["run", "--offline", "--release", "--bin", "headless", "--", "../game.gba", "--frames", "400", "--input", "../moved.txt", "--out", "../ours"]);
        let ours = hashes(&folder.join("ours"));
        assert!(different(&ours) > 150, "the picture hardly moves");
        (5..390).filter(|i| ours[*i] != theirs[(*i as i32 + s) as usize] && i.abs_diff(260) > 2).collect::<Vec<_>>() // 260: the restart itself
    }).into_iter().min_by_key(Vec::len).unwrap();
    assert!(least.is_empty(), "{least:?}");
}

const C: &str = "#define DISPLAY_WIDTH 240
// DISPLAY_WIDTH 240 in a comment
int edge(int x) {
    if (x > 240) return 1;
    return damage * 240;
}
const char *t = \"x 240\";
void far(void) { if (sprite->x >= 0xF0) hide(); }
";

#[test]
fn places_for_widescreen() {
    let p = Pair::new();
    p.write("port/Cargo.toml", "[package]\nname = \"port\"\nversion = \"0.1.0\"");
    p.write("port/src/lib.rs", "pub mod a;\n");
    p.write("src/a.c", C);
    p.write("src/camera.c", "int load_tiles(void) { return 32; }\n");
    p.write("src/none.c", "int hp(void) { return 3; }\n");
    p.write("src/deep/r.c", "void a(void) {\n  gluPerspective(45, 1.3333334f, 1, 9);\n  f(0x3faaaaab);\n  g(1.33);\n  h(16.0f / 9.0f);\n  k(14 / 3, 0.75);\n}\n// é İ\nint SCREEN_WIDTH;\n");
    p.write("src/AndroidManifest.xml", "<activity\n android:screenOrientation=\"portrait\"/>\n");
    p.write("src/Main.as", "stage.scaleMode = 'noScale';\n");
    p.write("src/tools/skipped.as", "stage.scaleMode = 1;\n");
    for wrong in [&["widescreen", "@port"][..], &["widescreen", "@port", "gameboy"], &["widescreen", "@port", "gba", "psp"]] {
        assert_eq!(p.go(wrong).code, 1);
    }
    let note = |args: &[&str]| {
        for which in ["new", "old"] {
            let _ = std::fs::remove_file(p.place(which).join("port/WIDESCREEN.md"));
        }
        assert_eq!(p.go(args).code, 0);
        p.same_files("");
        p.read("port/WIDESCREEN.md")
    };
    assert!(p.go(&["widescreen", "@port", "gba"]).out.contains("pub mod wide;"));
    let text = note(&["widescreen", "@port", "@src", "gba"]);
    assert!(text.contains("a.c | sure: 1 | look: 4, 8") && text.contains("or pixels: camera.c") | text.contains("pixels: camera.c") && !text.contains("none.c") && !text.contains("skipped"), "{text}");
    let text = note(&["widescreen", "@port", "@src", "n64"]);
    assert!(text.contains("deep/r.c | sure: 2, 9 | look: 3, 4, 5"), "{text}");
    let text = note(&["widescreen", "@port", "apk", "@src"]);
    assert!(text.contains("AndroidManifest.xml | sure: 2") && text.contains("Main.as | sure: 1"), "{text}");
    for id in ["gba", "nds", "psp", "swf", "ps1", "windows"] {
        p.go(&["widescreen", "@port", id]); // it keeps the note, or does not know the platform
    }
    // The platform from port.toml, the source from a work folder, and what is the project's own stays.
    p.write("port/port.toml", "[other]\nplatform = \"x\"\n[project] # the first\nname = \"a\"\nplatform = \"gba\"\n");
    assert_eq!(p.go(&["split", "@src", "@work"]).code, 0);
    assert!(note(&["widescreen", "@port", "@work"]).contains("a.c | sure: 1"));
    p.write("port/WIDESCREEN.md", "ticked");
    p.write("port/src/wide.rs", "mine");
    assert!(p.go(&["widescreen", "@port"]).out.contains("Kept"));
    assert_eq!((p.read("port/WIDESCREEN.md").as_str(), p.read("port/src/wide.rs").as_str()), ("ticked", "mine"));
    p.same_files("");
}
