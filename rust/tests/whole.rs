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
