//! The test of a finished app, on a made-up game: no game files. With ROM2RUST_TEST_EMULATOR=1 also in a real emulator, with a crash and a wrong picture.
use rom2rust::{android_test, console, game};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Every picture is another one. START saves, and with that save the game looks different. L and R together crash.
const PROBE: &str = r#"
use crate::gba::{Gba, Ported};
pub fn ported(a: u32) -> Option<Ported> { match a { 0x08000000 => Some(probe), 0x08000004 => Some(|_, _| 0), _ => None } }
pub fn thumb(_: u32) -> Option<bool> { None }
fn probe(m: &mut Gba, _: &[u32]) -> u64 {
    m.set_raw(0x04000000, 0x100);
    // A tone, on both sides, the left one louder.
    for (a, v) in [(0x84, 0x80), (0x80, 0x1173), (0x82, 2), (0x60, 0), (0x62, 0xF080), (0x64, 0x8600)] { m.set16(0x04000000u32 + a, v); }
    // The save chip talks in single bits. Ask for its first page: only an unused one has no zeros.
    let bits = |m: &mut Gba, ones: &[u32], n: u32| {
        for i in 0..n { m.set_raw(0x02000000 + i * 2, ones.contains(&i) as u32); }
        let (mut from, mut to) = (0x02000000, 0x0d000000);
        m.copy(&mut from, &mut to, n, 0);
    };
    bits(m, &[0, 1], 9);
    let (mut from, mut to) = (0x0d000000, 0x02000100);
    m.copy(&mut from, &mut to, 68, 0);
    let loaded = m.raw(0x0200010a) & 1 == 0;
    let mut saved = false;
    let (mut n, mut below) = (0u32, false);
    loop {
        let keys = !m.raw(0x04000130);
        if keys & 8 != 0 && !saved { bits(m, &[0, 8], 73); saved = true; }
        if keys & 0x300 == 0x300 { panic!("the probe crashes"); }
        let now = m.raw(0x04000006) >= 160;
        if now && !below { n += 1; }
        below = now;
        m.set_raw(0x05000000, n & 0x3FF | if keys & 1 != 0 { 0x4000 } else { 0 } | if loaded { 0x2000 } else { 0 });
        m.call(0x08000004, &[]); // time passes
    }
}
"#;

fn make(root: &Path) -> (PathBuf, PathBuf) {
    let project = root.join("Probe conversion");
    let port = project.join("port");
    fs::create_dir_all(port.join("src")).unwrap();
    fs::create_dir(project.join("rom")).unwrap();
    fs::write(project.join("rom/probe.gba"), [0u8; 256]).unwrap();
    fs::write(port.join("Cargo.toml"), "[package]\nname=\"probe-port\"\nversion=\"0.1.0\"\nedition=\"2024\"\n").unwrap();
    fs::write(port.join("src/lib.rs"), "pub mod gba;\npub mod rom_calls;\n").unwrap();
    fs::write(port.join("src/rom_calls.rs"), PROBE).unwrap();
    console::install(root, &port).unwrap();
    let app = project.join("android").join("Emulator Probe");
    game::android(root, &project, &app).unwrap();
    (project, app)
}

/// A console that is not a GBA: two screens in one picture, a stick, a touched screen, colours of 24 bits, another rate of sound. The same rules run in the
/// app and in the PC's player.
const RULES: &str = r#"
pub const SIZE: [usize; 2] = [400, 480];
pub const START: u32 = 8;
#[derive(Default)]
pub struct State { pub n: u32, pub saved: u8, pub heard: u32 }
impl State {
    pub fn pixel(&self, x: usize, y: usize, held: u32, stick: [f32; 2], touch: Option<[u16; 2]>) -> [u8; 3] {
        let at = |cx: f32, cy: f32| (x as f32 - cx).abs() < 6.0 && (y as f32 - cy).abs() < 6.0;
        if at(200.0 + stick[0] * 100.0, 120.0 + stick[1] * 100.0) { return [255, 3, 7] }
        if touch.is_some_and(|t| at(t[0] as f32, t[1] as f32)) { return [9, 255, 1] }
        [(x as u32 + self.n) as u8, (y as u32 ^ held) as u8, self.saved.wrapping_mul(50).wrapping_add((self.n >> 3) as u8)]
    }
    pub fn sound(&mut self, count: usize, out: &mut Vec<i16>) {
        for _ in 0..count { let k = self.heard; self.heard += 1; out.extend([(k * 7919 % 20011) as i16 - 9000, (k % 90) as i16]); }
    }
}
"#;
const OTHER_GAME: &str = r#"
use crate::{base::{saves::Saves, screen::{rgb, Scale}, touch, Game, Io, Setup}, gamepad::Profile, rules::*};
pub struct MyGame { state: State }
impl Game for MyGame {
    fn setup() -> Setup { Setup { width: SIZE[0], height: SIZE[1], shape: SIZE[0] as f32 / SIZE[1] as f32, max_width: SIZE[0], fps: 59.83, sample_rate: 32728, speed: 1, scale: Scale::Fit, profile: Profile::psp(), touch: touch::psp(), buttons: &[("A", 0x2000), ("B", 0x4000), ("START", 8)] } }
    fn new(saves: &Saves) -> Self { Self { state: State { saved: saves.read("card").map_or(0, |d| d[0]), ..State::default() } } }
    fn frame(&mut self, io: &mut Io) {
        self.state.n += 1;
        if io.input.pressed & START != 0 { self.state.saved += 1; let _ = io.saves.write("card", &[self.state.saved; 64]); }
        for y in 0..SIZE[1] { for x in 0..SIZE[0] { let [r, g, b] = self.state.pixel(x, y, io.input.held & 0xF, io.input.stick, io.input.touch); io.screen.pixels[y * SIZE[0] + x] = rgb(r, g, b); } }
        self.state.sound(io.samples, io.sound);
    }
}
"#;
const OTHER_PLAYER: &str = r#"
#[path = "../rules.rs"] mod rules;
use rules::*;
use std::{fs, io::Write};
fn png(rgb: &[u8]) -> Vec<u8> {
    let raw: Vec<u8> = rgb.chunks(SIZE[0] * 3).flat_map(|l| std::iter::once(0).chain(l.iter().copied())).collect();
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw { a = (a + *x as u32) % 65521; b = (b + a) % 65521; }
    let (mut z, n) = (vec![0x78, 1], raw.chunks(0xFFFF).count());
    for (i, c) in raw.chunks(0xFFFF).enumerate() { z.push((i + 1 == n) as u8); z.extend((c.len() as u16).to_le_bytes()); z.extend((!(c.len() as u16)).to_le_bytes()); z.extend(c); }
    z.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [(SIZE[0] as u32).to_be_bytes().as_slice(), &(SIZE[1] as u32).to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    for (kind, data) in [(b"IHDR", &head), (b"IDAT", &z), (b"IEND", &vec![])] { out.extend((data.len() as u32).to_be_bytes()); out.extend(kind); out.extend(data); out.extend([0; 4]); }
    out
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |name: &str| args.iter().position(|a| a == name).map(|i| args[i + 1].clone());
    let (out, frames) = (get("--out").unwrap(), get("--frames").unwrap().parse::<u32>().unwrap());
    let at: Vec<u32> = get("--at").unwrap().split(',').map(|n| n.parse().unwrap()).collect();
    let script: Vec<(u32, String)> = fs::read_to_string(get("--input").unwrap()).unwrap().lines().filter_map(|l| l.split_once(' ')).map(|(n, b)| (n.parse().unwrap(), b.into())).collect();
    fs::create_dir_all(&out).unwrap();
    let mut state = State { saved: get("--save").map_or(0, |f| fs::read(f).unwrap()[0]), ..State::default() };
    let (mut list, mut wave, mut before) = (String::from("frame\tkeys\tpicture\n"), vec![], 0);
    for n in 1..=frames {
        let now = script.iter().rfind(|s| s.0 <= n).map_or("-", |s| &s.1);
        let (mut held, mut stick, mut touch) = (0u32, [0f32; 2], None);
        for part in now.split('+') {
            // In this console's own terms: the stick goes to 154 and up is positive, and the touched screen has its own corner.
            let pair = |t: &str| { let (x, y) = t.split_once(',').unwrap(); [x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap()] };
            match part { "A" => held |= 0x2000, "B" => held |= 0x4000, "START" => held |= START, "LEFT" => held |= 0x80, "-" => {}
                p if p.starts_with("STICK:") => { let [x, y] = pair(&p[6..]); stick = [x / 154.0, y / -154.0] }
                p => { let [x, y] = pair(p.strip_prefix("TOUCH:").unwrap()); touch = Some([x as u16 + 40, y as u16 + 240]) } }
        }
        state.n += 1;
        if held & START != 0 && before & START == 0 { state.saved += 1; }
        before = held;
        let rgb: Vec<u8> = (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| (x, y))).flat_map(|(x, y)| state.pixel(x, y, held & 0xF, stick, touch)).collect();
        let hash = rgb.iter().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01B3));
        list += &format!("{n}\t{held}\t{hash:016x}\n");
        state.sound(547, &mut wave);
        if at.contains(&n) { fs::write(format!("{out}/{n:06}.png"), png(&rgb)).unwrap(); fs::write(format!("{out}/{n:06}.sav"), [state.saved; 64]).unwrap(); }
    }
    fs::write(format!("{out}/frames.tsv"), list).unwrap();
    state.sound(600, &mut wave); // the app asks for a few more
    let data: Vec<u8> = wave.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut file = fs::File::create(format!("{out}/sound.wav")).unwrap();
    file.write_all(&[b"RIFF".as_slice(), &(data.len() as u32 + 36).to_le_bytes(), b"WAVEfmt ", &[16, 0, 0, 0, 1, 0, 2, 0], &32728u32.to_le_bytes(), &130912u32.to_le_bytes(), &[4, 0, 16, 0], b"data", &(data.len() as u32).to_le_bytes(), &data].concat()).unwrap();
}
"#;

/// A project of that console, as a pipeline for it would leave it: rom, port with its player, and an app from game_base.
fn make_other(root: &Path) -> PathBuf {
    let project = root.join("Other conversion");
    let port = project.join("port");
    fs::create_dir_all(port.join("src/bin")).unwrap();
    fs::create_dir(project.join("rom")).unwrap();
    fs::write(project.join("rom/probe.3ds"), [0u8; 256]).unwrap();
    fs::write(port.join("Cargo.toml"), "[package]\nname=\"other-port\"\nversion=\"0.1.0\"\nedition=\"2024\"\n").unwrap();
    fs::write(port.join("src/rules.rs"), RULES).unwrap();
    fs::write(port.join("src/bin/headless.rs"), OTHER_PLAYER).unwrap();
    let app = project.join("android").join("Other Probe");
    game::create(root, &app).unwrap();
    fs::write(app.join("src/rules.rs"), RULES).unwrap();
    fs::write(app.join("src/game.rs"), OTHER_GAME).unwrap();
    let lib = fs::read_to_string(app.join("src/lib.rs")).unwrap();
    fs::write(app.join("src/lib.rs"), lib.replace("pub mod game;", "pub mod game;\npub mod rules;")).unwrap();
    project
}

fn all(folder: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    for e in fs::read_dir(folder).unwrap().flatten() {
        if e.path().is_dir() { all(&e.path(), out) } else { out.push((e.path(), fs::read(e.path()).unwrap())) }
    }
}

fn cargo(folder: &Path, args: &[&str]) {
    let done = Command::new("cargo").current_dir(folder).args(args).output().unwrap();
    assert!(done.status.success(), "{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
}

/// The harness on the PC: the script goes by frames, the numbers are those of the headless player, and without orders nothing changes.
#[test]
fn the_test_build_plays_by_frames_and_leaves_the_app_alone() {
    let temp = tempfile::tempdir().unwrap();
    let (project, app) = make(temp.path());
    let (mut before, mut after) = (vec![], vec![]);
    all(&app, &mut before);
    let copy = project.join("android-test/app");
    android_test::stage(&app, &copy, "x86_64").unwrap();
    all(&app, &mut after);
    assert!(before == after, "the app for players was changed");
    let read = |name: &str| fs::read_to_string(copy.join(name)).unwrap();
    let script = read("build.ps1");
    assert!(script.contains("cargo ndk -t x86_64 ") && script.contains("target\\x86_64-linux-android\\release") && script.contains("link --debug-mode") && !script.contains("arm64") && !script.contains("aarch64"));
    assert!(read("src/lib.rs").contains("Tested<game::MyGame>") && read(".cargo/config.toml").contains("[target.x86_64-linux-android]") && !read("android/AndroidManifest.xml").contains("debuggable"));
    let limit = |folder: &Path, seconds: &str| fs::read_to_string(folder.join("src/game.rs")).unwrap().contains(&format!("Duration::from_secs({seconds}))"));
    assert!(limit(&app, "2") && limit(&copy, "45") && !limit(&copy, "2"), "a slow emulator must not stop the game");
    fs::write(copy.join("src/old.rs"), "old").unwrap();
    android_test::stage(&app, &copy, "arm64-v8a").unwrap();
    assert!(!copy.join("src/old.rs").exists() && read("build.ps1").contains("-t arm64-v8a "));
    // Only the emulator's own kind of build is a quicker one, and by the environment, so that the settings of the app stay in its copy.
    assert!(android_test::lighter("x86_64").contains(&("CARGO_PROFILE_RELEASE_LTO", "off")) && android_test::lighter("arm64-v8a").is_empty());
    let release = |folder: &Path| fs::read_to_string(folder.join("Cargo.toml")).unwrap().split("[profile.release]").nth(1).unwrap().split("\n[").next().unwrap().to_owned();
    assert!(release(&app) == release(&copy) && release(&app).contains("lto = true"));
    // An app that starts in another way is refused.
    let lib = fs::read_to_string(app.join("src/lib.rs")).unwrap();
    fs::write(app.join("src/lib.rs"), lib.replace("base::android::run", "mine::run")).unwrap();
    assert!(android_test::stage(&app, &project.join("other"), "x86_64").unwrap_err().contains("NOT TESTED"));

    fs::write(project.join("keys.txt"), "3 A\n5 -\n7 B+UP\n").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| cargo(&project.join("port"), &["run", "--offline", "--bin", "headless", "--", "../rom/probe.gba", "--out", "../pc", "--frames", "12", "--at", "4,12", "--input", "../keys.txt"]));
        fs::create_dir_all(copy.join("tests")).unwrap();
        fs::write(copy.join("tests/script.rs"), r#"
use emulator_probe::{base::{Machine, saves::Saves}, emulator_test::{begin, Tested}, game::MyGame};
use std::{fs, path::PathBuf};
#[test]
fn plays_by_frames() {
    let folder = PathBuf::from("emulator-test");
    begin(Some(PathBuf::new()));
    let new = || { let mut m = Machine::<Tested<MyGame>>::new(Saves::new("test-saves")); m.resize([1920., 1080.]); m };
    { let mut m = new(); assert!(m.pads.key(1, 96, true)); m.frame(); m.frame(); } // no orders: it plays as always
    assert!(!folder.exists());
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("run.txt"), "frames 12\nat 4,12\n3 A\n5 -\n7 B+UP\n").unwrap();
    {
        let mut m = new();
        assert!(m.pads.key(1, 99, true)); // a real button does not disturb the script
        for i in 0..20 { if i == 6 { m.pause(); } m.frame(); }
    }
    let events = fs::read_to_string(folder.join("events.tsv")).unwrap();
    assert!(events.contains("pause\t6\n") && events.contains("done\t12\t") && events.contains("control\tA\tbutton\t1\t"), "{events}");
    let list = fs::read(folder.join("frames.tsv")).unwrap();
    { let mut m = new(); m.frame(); } // Android starts it again: that is told, and nothing is lost
    assert_eq!(fs::read(folder.join("frames.tsv")).unwrap(), list);
    assert!(fs::read_to_string(folder.join("events.tsv")).unwrap().ends_with("started\n"));
    fs::remove_file(folder.join("events.tsv")).unwrap();
    fs::write(folder.join("run.txt"), "frames 12\n3 NOTHING\n").unwrap();
    { let mut m = new(); m.frame(); }
    assert!(fs::read_to_string(folder.join("events.tsv")).unwrap().contains("refused\tthis app has no button NOTHING"));
    fs::write(folder.join("frames.tsv"), list).unwrap();
}
"#).unwrap();
        cargo(&copy, &["test", "--offline", "--test", "script"]);
    });
    let rows = |file: PathBuf| fs::read_to_string(&file).unwrap().lines().skip(1).map(|l| l.split('\t').take(3).map(str::to_owned).collect::<Vec<_>>()).collect::<Vec<_>>();
    let (pc, own) = (rows(project.join("pc/frames.tsv")), rows(copy.join("emulator-test/frames.tsv")));
    assert_eq!((pc.len(), &pc), (12, &own));
    assert_eq!(pc.iter().map(|r| r[1].as_str()).collect::<Vec<_>>(), ["0", "0", "1", "1", "0", "0", "66", "66", "66", "66", "66", "66"]);
    assert_eq!(pc.iter().map(|r| &r[2]).collect::<std::collections::HashSet<_>>().len(), 12, "every picture is another one");
    let (pc, own) = (android_test::wav(&project.join("pc/sound.wav")).unwrap(), android_test::pairs(&fs::read(copy.join("emulator-test/sound.raw")).unwrap()));
    let heard = android_test::listen(&own, &pc);
    assert!(heard.different == 0 && heard.same > 5500 && heard.again < 600 && pc.iter().any(|p| p[0] > p[1] && p[1] > 0), "{heard:?}");
    // 1920 x 1080 shows more at the sides, or as much as the original.
    let raw = fs::read(copy.join("emulator-test/000004.raw")).unwrap();
    let width = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    assert!(width >= 240 && raw.len() == 8 + width * 160 * 4);
}

/// Plays 420 frames with a script, in a real emulator. What it gives: the exit code, result.json, and the folder of the run.
fn test(root: &Path, project: &Path, more: Vec<std::ffi::OsString>) -> (u32, String, PathBuf) {
    let mut args = vec![project.as_os_str().to_owned(), "--frames".into(), "420".into()];
    args.extend(more);
    let code = android_test::start(root, &args).unwrap();
    let mut runs: Vec<PathBuf> = fs::read_dir(project.join("android-test")).unwrap().flatten().map(|e| e.path()).filter(|p| p.join("result.json").is_file()).collect();
    runs.sort();
    let last = runs.pop().unwrap();
    (code, fs::read_to_string(last.join("result.json")).unwrap(), last)
}
fn keys(project: &Path, name: &str, text: &str) -> std::ffi::OsString { let p = project.join(name); fs::write(&p, text).unwrap(); p.into_os_string() }
fn state(json: &str, name: &str) -> String {
    let all: serde_json::Value = serde_json::from_str(json).unwrap();
    all["checks"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().contains(name)).unwrap_or_else(|| panic!("no {name} in {json}"))["state"].as_str().unwrap().to_owned()
}
const GOOD: [&str; 13] = ["Pictures: app and PC", "Sound: app and PC", "Save", "After a restart with the save", "Sound after a restart", "Loading shows", "Home button and back", "Pictures after home", "Sound after home", "Touch buttons", "Crashes, script", "Crashes, restart", "Crashes, touch"];
fn wanted() -> bool { std::env::var_os("ROM2RUST_TEST_EMULATOR").is_some() }

/// Minutes, and it needs a virtual device: only when asked for.
#[test]
fn in_a_real_emulator() {
    if !wanted() { return }
    let temp = tempfile::tempdir().unwrap();
    let (project, _) = make(temp.path());
    // The made-up game is no real cartridge, so the original's emulator is left out.
    let good = keys(&project, "good.txt", "20 A\n40 -\n60 START\n64 -\n200 LEFT\n");
    let (_, json, folder) = test(temp.path(), &project, vec!["--input".into(), good.clone()]);
    for name in GOOD { assert_eq!(state(&json, name), "passed", "{name}: {json}") }

    // One picture and one sample that are not the app's. The app takes out what stands still, so its sound is a little off for a while after such a sample.
    let wrong = project.join("wrong");
    fs::create_dir(&wrong).unwrap();
    for e in fs::read_dir(folder.join("pc")).unwrap().flatten() { fs::copy(e.path(), wrong.join(e.file_name())).unwrap(); }
    fs::copy(wrong.join("000245.png"), wrong.join("000210.png")).unwrap();
    let mut wave = fs::read(wrong.join("sound.wav")).unwrap();
    let place = 44 + 4 * 100_000;
    wave[place + 1] ^= 0x10;
    fs::write(wrong.join("sound.wav"), wave).unwrap();
    let (code, json, _) = test(temp.path(), &project, vec!["--input".into(), good, "--pc".into(), wrong.into_os_string()]);
    assert_eq!((code, state(&json, "Pictures: app and PC").as_str(), state(&json, "Sound: app and PC").as_str()), (1, "FAILED", "FAILED"));
    assert!(json.contains("Frame 210: 38400 of 38400 pixels differ") && !json.contains("Frame 245"), "{json}");
    assert!(json.contains("different, the first one in frame 184."), "{json}");

    // A crash in the game.
    let (code, json, _) = test(temp.path(), &project, vec!["--input".into(), keys(&project, "crash.txt", "300 L+R\n"), "--pc".into(), folder.join("pc").into_os_string()]);
    assert_eq!((code, state(&json, "Crashes, script").as_str()), (1, "FAILED"));
    assert!(json.contains("the probe crashes"), "{json}");
}

/// The same for a console that is no GBA. Nothing of the test knows which one it is, except the places in its button scripts.
#[test]
fn another_console_in_a_real_emulator() {
    let temp = tempfile::tempdir().unwrap();
    let project = make_other(temp.path());
    // On the PC in any case: its player and its app are sound.
    let script = keys(&project, "keys.txt", "20 A\n40 -\n60 START\n64 -\n100 STICK:154,-77\n150 TOUCH:20,30+LEFT\n200 -\n");
    cargo(&project.join("port"), &["run", "--offline", "--bin", "headless", "--", "x", "--out", "../try", "--frames", "4", "--at", "4", "--input", script.to_str().unwrap()]);
    let copy = project.join("android-test/app");
    android_test::stage(&project.join("android/Other Probe"), &copy, "x86_64").unwrap();
    cargo(&copy, &["check", "--offline", "--lib"]);
    if !wanted() { return }
    // Also with a save that the app did not make.
    fs::write(project.join("late.sav"), [77u8; 64]).unwrap();
    let (_, json, _) = test(temp.path(), &project, vec!["--input".into(), script, "--late".into(), project.join("late.sav").into(), "--input-late".into(), keys(&project, "late.txt", "50 STICK:-154,154\n90 A\n")]);
    for name in ["With a late save: app and PC", "With a late save, sound", "With a late save: loading shows"] { assert_eq!(state(&json, name), "passed", "{name}: {json}") }
    assert!(json.contains("Nintendo 3DS"));
    for name in GOOD { assert_eq!(state(&json, name), "passed", "{name}: {json}") }
    assert!(json.contains("only while touched") && json.contains("stick"), "{json}");
}
