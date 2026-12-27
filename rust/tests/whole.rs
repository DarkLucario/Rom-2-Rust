//! The looks at the whole program: random play, every event, and the last report. A made-up game does everything wrong that a game can do.
mod both;
use both::*;
use std::process::Command;

const PROFILE: &str = "\n[profile.play]\ninherits = \"release\"\nlto = \"off\"\nopt-level = 0\nstrip = false\ndebug = \"line-tables-only\"\n";
const LIB: &str = "#[inline(never)]
pub fn first(n: u32) -> u32 {
    std::hint::black_box(n) + 1
}

#[inline(never)]
pub fn second(n: u32) -> u32 {
    std::hint::black_box(n) + 2
}
";
const PLAY: &str = r#"
#[link(name = "kernel32")]
unsafe extern "system" { fn GetModuleHandleW(name: *const u16) -> usize; }
fn at(f: fn(u32) -> u32) -> String { format!("{:x}", f as usize - unsafe { GetModuleHandleW(std::ptr::null()) } + 1) }

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a.get(i).and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
    match a.first().map(|x| x.as_str()) {
        Some("roam") => roam(n(1), n(2)),
        Some("events") if a.len() == 2 => {
            for i in 0..60 { println!("{i} Event {i}{}", if i == 7 { " é" } else { "" }); }
            for i in 0..30 { println!("piece P{i}"); }
            if std::path::Path::new("missing.txt").exists() || LOST { println!("missing Lost_Piece\nmissing Known_Piece"); }
        }
        Some("events") => for e in n(3)..n(4) { event(n(2), e, n(3), a.len() > 5) },
        _ => {}
    }
    if a.first().is_some_and(|x| x == "events") && a.len() > 2 { println!("end"); }
}
const LOST: bool = false;

fn roam(seed: u32, frames: u32) {
    println!("{frames} frames");
    println!("12 to Town {}", std::env::var("FAST").unwrap_or("slow".into()));
    println!("null at {}", at(toy::second));
    match seed % 8 {
        1 | 2 => println!("30 battle with X\ncrash c0000005: writing\nat {} {}", at(toy::first), at(toy::second)),
        3 => { toy::second(1); panic!("planted") }
        4 => println!("stuck in a menu"),
        5 => println!("the game hangs in frame 5"),
        6 => println!("the game stopped\ncrash later"),
        _ => println!("{} to Sea", toy::first(seed)),
    }
}

fn event(round: u32, e: u32, from: u32, long: bool) {
    println!("event {e} Event {e}\nran P{} P{} X{e}", e % 20, round + 20);
    if e == 9 { println!("null at {}", at(toy::first)); }
    let quit = |x: &str| { println!("{x}"); std::process::exit(3) };
    match e {
        3 if round == 3 => quit(&format!("crash odd\nat {}", at(toy::second))),
        11 | 12 => quit(&format!("crash c0000005: reading\nat {} {}", at(toy::first), at(toy::second))),
        14 if from != 14 => quit("the game hangs after another"),
        20 => quit("bye"),
        30 => println!("stuck 30 waits for A"),
        31 if !long => println!("stuck 31"),
        32 if !long => println!("stuck 32"),
        32 => quit("crash after a long time"),
        40 => panic!("planted"),
        _ => {}
    }
}
"#;

fn game(play: &str) -> Pair {
    let p = Pair::new();
    for which in ["new", "old"] {
        let at = p.place(which);
        std::fs::create_dir_all(&at).unwrap();
        assert!(Command::new("cargo").args(["init", "--lib", "--vcs", "none", "--name", "toy"]).arg(&at).output().unwrap().status.success());
    }
    p.change("Cargo.toml", |x| x + PROFILE);
    p.write("src/lib.rs", LIB);
    p.write("examples/play.rs", play);
    p
}

#[test]
fn random_play() {
    let p = game(PLAY);
    let said = p.go(&["swarm", "@", "20", "500", "3", "6"]);
    assert_eq!(said.code, 1, "{said:?}");
    for part in ["4 x lib.rs:2", "< lib.rs:7", "after: 30 battle with X", "after: 12 to Town 10", "again: FAST=10 PLACE", "Null pointers used without harm: lib.rs:7", "x the game hangs in frame 5", "stuck", "planted"] {
        assert!(said.out.contains(part), "{part}: {}", said.out);
    }
    p.write("examples/play.rs", "fn main() { println!(\"5 frames\") }");
    assert_eq!(p.go(&["swarm", "@", "4"]).code, 0);
    p.write("examples/play.rs", "fn main() { nothing() }");
    assert!(p.go(&["swarm", "@"]).out.contains("The project does not build"));
    p.change("examples/play.rs", |_| String::new());
    for which in ["new", "old"] {
        std::fs::remove_file(p.place(which).join("examples/play.rs")).unwrap();
    }
    assert!(p.go(&["swarm", "@"]).out.contains("There is no examples/swarm.rs"));
}

#[test]
fn every_event() {
    let p = game(PLAY);
    let said = p.go(&["events", "@", "4", "2", "6"]);
    assert_eq!(said.code, 1);
    for part in ["(only with answers that the game may never give)", "(not by itself: something before it matters)", "1 events never ended, for example: Event 30", "it ended without a word", "crash after a long time, in event 32", "60 events, 4 rounds"] {
        assert!(said.out.contains(part), "{part}: {}", said.out);
    }
    let [new, old] = ["new", "old"].map(|w| p.plain(&std::fs::read_to_string(p.place(w).join("target/events.json")).unwrap(), w));
    assert_eq!(new, old);
}

#[test]
fn a_game_that_takes_too_long() {
    let said = rom2rust::swarm::play("python".as_ref(), &["-c".into(), "import time; print('12 to Town', flush=True); time.sleep(60)".into()], 2, false).unwrap();
    assert_eq!(said, "12 to Town\n\nout of time");
}

// ---- The last report ----

/// A game of its own for the emulator. It looks at the buttons once in a frame, but every tenth time it needs two frames.
const ROM: &str = r#"
typedef volatile unsigned short v16;
struct Party { int count; short keys; short pad; int late; } ;
struct Party gParty; struct Party *gPtr; unsigned gRandom; int gMade; void *gLong[2];
void game(void) {
    gParty.count = 0; gParty.keys = 0; gParty.pad = 0; gParty.late = 0; gPtr = &gParty; gRandom = 7; gMade = 0; gLong[0] = 0; gLong[1] = 0;
    *(v16 *)0x4000000 = 0;
    for (;;) {
        while (*(v16 *)0x4000006 >= 160) ;
        while (*(v16 *)0x4000006 < 160) ;
        gParty.keys = 0x3FF & ~*(v16 *)0x4000130;
        gParty.count++;
        gRandom = gRandom * 5 + 1;
        gMade = gRandom >> 3;
        *(v16 *)0x5000000 = gParty.count * 33 + gParty.keys;
        if (gParty.count % 10 == 0) { gParty.late++; while (*(v16 *)0x4000006 >= 160) ; while (*(v16 *)0x4000006 < 160) ; }
    }
}
__asm__(".section .head,\"ax\"\n.arm\nb start\n.space 0xBC\nstart: ldr sp, =0x03007F00\nbl game\n.ltorg\n");
"#;
const GLOBALS: &str = r#"pub mod c_globals {
    pub struct Global<T>(std::cell::UnsafeCell<T>);
    unsafe impl<T> Sync for Global<T> {}
    impl<T> Global<T> {
        pub const fn new(x: T) -> Self { Self(std::cell::UnsafeCell::new(x)) }
        pub const fn get(&self) -> *mut T { self.0.get() }
    }
    #[repr(C)]
    pub struct Party { pub count: i32, pub keys: i16, pub pad: i16, pub late: i32 }
    pub static gParty: Global<Party> = Global::new(Party { count: 0, keys: 0, pad: 0, late: 0 });
    pub static gPtr: Global<*mut Party> = Global::new(std::ptr::null_mut());
    pub static gRandom: Global<u32> = Global::new(99);
    pub static gMade: Global<i32> = Global::new(0);
    pub static gLong: Global<[*mut u8; 2]> = Global::new([std::ptr::null_mut(); 2]);
}
"#;
/// The port. Its pictures are the original's, but for the frames that WRONG names. Its buttons come from the file, its random numbers start elsewhere.
const PORT: &str = r#"
#[path = "parts/memory.rs"] mod memory;
use port::c_globals::*;
fn show(out: &std::path::Path, frames: u32, buttons: Option<&String>) {
    let table = std::fs::read_to_string(out.with_file_name("original").join("frames.tsv")).unwrap();
    let mut rows: Vec<Vec<&str>> = table.lines().map(|x| x.split('\t').collect()).collect();
    let names = rows.remove(0);
    let column = |x: &str| names.iter().position(|n| *n == x).unwrap();
    let steps: Vec<u32> = std::fs::read_to_string(std::env::var("STEPS").unwrap()).unwrap().split(' ').map(|x| x.parse().unwrap()).collect();
    let lag = rows.iter().find(|r| r[column("asked")] == "1").unwrap()[0].parse::<usize>().unwrap() - 1;
    let wrong: Vec<usize> = std::env::var("WRONG").unwrap_or_default().split(' ').filter_map(|x| x.parse().ok()).collect();
    let keys: Vec<(u32, String)> = buttons.map(|f| std::fs::read_to_string(f).unwrap()).unwrap_or_default().lines().filter(|x| !x.trim().is_empty() && !x.starts_with('#')).map(|x| { let mut x = x.split_whitespace(); (x.next().unwrap().parse().unwrap(), x.next().unwrap_or("-").into()) }).collect();
    std::fs::create_dir_all(out).unwrap();
    let mut text = String::from("frame\tkeys\tpicture\n");
    let mut follow = std::env::var("FOLLOW").is_ok().then(|| memory::Follow::new(out));
    for f in 1..=frames {
        unsafe {
            let p = &mut *gParty.get();
            *gPtr.get() = p;
            if steps.contains(&f) || f == 1 {
                p.count += 1;
                p.keys = keys.iter().rev().find(|x| x.0 <= f).map_or(0, |x| if x.1 == "a" || x.1 == "A" { 1 } else { 0 });
                *gRandom.get() = (*gRandom.get()).wrapping_mul(5).wrapping_add(1);
                *gMade.get() = (*gRandom.get() >> 3) as i32;
                if p.count % 10 == 0 { p.late += if p.count == 50 && std::env::var("LATE").is_ok() { 2 } else { 1 }; }
            }
        }
        if let Some(x) = &mut follow { x.frame(f); }
        text += &format!("{f}\t0\t{}\n", if wrong.contains(&(f as usize)) { "other" } else { rows[f as usize - 1 + lag][column("picture")] });
    }
    std::fs::write(out.join("frames.tsv"), text).unwrap();
}

"#;

fn rom(folder: &std::path::Path) -> bool {
    let tools = rom2rust::common::tools(&repo()).join("arm-gnu-16.2").join("bin");
    let tool = |name: &str, args: &[&str]| Command::new(tools.join(format!("arm-none-eabi-{name}.exe"))).args(args).current_dir(folder).output().is_ok_and(|x| { assert!(x.status.success(), "{}", String::from_utf8_lossy(&x.stderr)); true });
    std::fs::write(folder.join("game.c"), ROM).unwrap();
    std::fs::write(folder.join("game.ld"), "SECTIONS { . = 0x08000000; .text : { *(.head) *(.text*) *(.rodata*) } . = 0x03000000; .bss (NOLOAD) : { *(.bss*) *(COMMON) } /DISCARD/ : { *(.ARM*) } }").unwrap();
    tool("gcc", &["-g", "-O1", "-marm", "-mcpu=arm7tdmi", "-nostdlib", "-ffreestanding", "-T", "game.ld", "-Wl,--no-warn-rwx-segments", "game.c", "-o", "game.elf"]) && tool("objcopy", &["-O", "binary", "game.elf", "game.gba"])
}

#[test]
fn the_last_report() {
    let play = PLAY.replacen("fn main() {", &(PORT.to_owned() + "fn main() {"), 1).replacen("Some(\"roam\")", "Some(\"memory\") => memory::sizes(),\n        Some(\"roam\")", 1).replacen("_ => {}\n    }\n    if", "_ => show(a[0].as_ref(), n(1), a.get(3)),\n    }\n    if", 1).replacen("LOST: bool = false", "LOST: bool = true", 1);
    let p = game(&play);
    p.change("Cargo.toml", |x| x.replace("[dependencies]", "[dependencies]\nport = { path = \"port\" }"));
    for which in ["new", "old"] {
        std::fs::create_dir_all(p.place(which).join("examples/parts")).unwrap();
        assert!(Command::new("cargo").args(["new", "--lib", "--vcs", "none", "port"]).current_dir(p.place(which)).output().unwrap().status.success());
        std::fs::create_dir_all(p.place(which).join("rom")).unwrap();
        if !rom(&p.place(which).join("rom")) || !repo().join("headless/gba/gba-headless.exe").is_file() {
            return println!("the ARM compiler or the emulator is not on this PC");
        }
    }
    p.write("port/src/lib.rs", GLOBALS);
    p.write("buttons.txt", "# frame buttons\n10 A\n20\n\n40 A\n");
    let settings = |more: &str| p.write("qa.json", &("{\"rom\": \"rom/game.gba\", \"frames\": 120, \"buttons\": \"buttons.txt\", \"games\": 8, \"game_frames\": 100, \"rounds\": 2,
        \"memory\": {\"party\": \"gParty\", \"count\": \"gPtr->count\", \"late\": \"gParty.late\", \"all\": \"*gPtr\", \"random\": \"gRandom\", \"made\": \"gMade\", \"long\": \"gLong\", \"no\": \"gNone\"}, \"chance\": [\"random\"], \"with_chance\": [\"made\"]".to_owned() + more + "}"));
    // A name that the port does not have: it does not even build.
    settings("");
    assert!(p.go(&["qa", "@"]).out.contains("The project does not build"));
    p.change("qa.json", |x| x.replace(", \"no\": \"gNone\"", ""));
    let said = p.go(&["qa", "@"]);
    p.same_files("");
    let report = p.read("QA.md");
    assert_eq!(said.code, 1, "{said:?}\n{report}");
    for part in ["## Nothing is missing: NOT passed", "Lost_Piece, Known_Piece", "## Pictures: passed", "120 of 120 pictures are the same", "## Memory: NOT passed", "- party: the same in all", "- count: the same in all", "long: 8 bytes in the original and 16 in the port",
        "## Random play: NOT passed", "## Every event: NOT passed", "These never ended.", "- 30 Event 30: waits for A"] {
        assert!(report.contains(part), "{part}: {report}");
    }
    assert!(!report.contains("In 0 steps the port got"), "{report}");
    // What is known does not count, and what got worse does.
    p.change("qa.json", |x| x.replacen('{', "{\"settings\": {\"WRONG\": \"5 6 7 9\", \"LATE\": \"1\"}, \"known\": [{\"place\": \"Known_\", \"why\": \"never used\"}, {\"place\": \"lib.rs\", \"why\": \"known é\"}, {\"place\": \"Event 30\", \"why\": \"only waits\"}],", 1));
    p.go(&["qa", "@"]);
    p.same_files("");
    let report = p.read("QA.md");
    for part in ["116 of 120 pictures are the same. Different: 5-7, 9. It was 120 before: something got worse.", "something got worse", "x known é", "known kinds of crash", "1 more never ended and have an explanation"] {
        assert!(report.contains(part), "{part}: {report}");
    }
    assert!(!report.contains("Known_Piece"));
    // Less is there: no ROM, no list, and a program that leaves no pictures.
    p.write("qa.json", "{\"games\": 2, \"game_frames\": 10}");
    p.change("examples/play.rs", |x| x.replace("Some(\"events\") if a.len() == 2 =>", "Some(\"events\") if a.len() == 2 => {}\n        Some(\"list\") =>"));
    p.go(&["qa", "@"]);
    p.same_files("");
    assert!(p.read("QA.md").contains("## Every event: not done") && p.read("QA.md").contains("`qa.json` does not say where the original ROM is"));
    p.write("qa.json", "{\"games\": 2, \"game_frames\": 10, \"rom\": \"rom/none.gba\"}");
    p.go(&["qa", "@"]);
    p.same_files("");
}
