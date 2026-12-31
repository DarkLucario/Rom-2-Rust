//! A small copy of a port from a ROM, with only the cards that are compiled and compared now. No port from a ROM uses another one: the recording
//! answers its calls. So the finished ones, thousands of files, do not have to be compiled again for every build. The whole project is checked once, at the end.
use crate::common::{Res, any_text, file_name, write_plain};
use crate::cards::module as module_of;
use crate::finish;
use crate::source::re;
use crate::cmd;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Where the small copy is.
pub fn folder(project: &Path) -> PathBuf { project.join("target").join("rom2rust-round") }

/// It is there while builds of a small copy have added cards, and nobody has checked the whole project since.
fn mark(project: &Path) -> PathBuf { project.join("target").join("rom2rust-whole-is-unchecked.txt") }

fn put(file: &Path, text: &str) -> Res<()> {
    if any_text(file).ok().as_deref() != Some(text) { write_plain(file, text)?; } // cargo goes by the time of a file
    Ok(())
}

/// The name and the settings of the compiler. A port from a ROM needs no other packages. Nothing is optimised: that takes minutes, and saves seconds of comparing.
fn settings(whole: &str) -> String {
    re!(KEEP, r"^\s*(?:name|version|edition)\s*=");
    let (mut out, mut part) = (String::new(), "");
    for line in whole.lines() {
        if line.starts_with('[') { part = line.trim_end(); }
        if part == "[package]" && (line.starts_with('[') || KEEP.is_match(line)) || part.starts_with("[profile.") || part.starts_with("[lints") {
            out += if part == "[profile.test]" && line.starts_with("opt-level") { "opt-level = 0" } else { line };
            out.push('\n');
        }
    }
    out + "\n[workspace]\n"
}

/// rom_calls.rs for these modules. A port that is left out still counts as one that is there: the comparison is stricter with those.
fn calls(whole: &str, modules: &HashSet<String>, used: &HashSet<&str>) -> String {
    re!(METHOD, r"^    pub fn (?:r#)?(\w+)\(&mut self");
    re!(PORT, r"^        (0x[0-9a-f]+) => \|m, a\| .*?crate::(port_\w+)::");
    let (mut out, mut others) = (String::new(), vec![]);
    for line in whole.lines() {
        if METHOD.captures(line).is_some_and(|m| !used.contains(m.get(1).unwrap().as_str())) { continue; }
        if let Some(m) = PORT.captures(line) && !modules.contains(&m[2]) {
            others.push(m.get(1).unwrap().as_str());
            continue;
        }
        if line == "        _ => return None," && !others.is_empty() {
            out += &format!("        {} => |_, _| panic!(\"This port is not in the small copy.\"),\n", std::mem::take(&mut others).join(" | "));
        }
        out += line;
        out.push('\n');
    }
    out
}

/// Makes the small copy anew from the project, for these cards and their comparisons.
pub fn make(dest: &Path, project: &Path, cards: &[String]) -> Res<PathBuf> {
    let small = with(project, cards)?;
    for cid in cards { finish::restore(dest, cid, &small)?; }
    write_plain(&mark(project), "Cards were compiled in a small copy. The run checks the whole project at its end.\n")?;
    Ok(small)
}

fn with(project: &Path, cards: &[String]) -> Res<PathBuf> {
    re!(WORD, r"\w+");
    let (small, from) = (folder(project), project.join("src"));
    let to = small.join("src");
    let modules: Vec<String> = cards.iter().map(|x| module_of(x)).collect();
    let mine: HashSet<String> = modules.iter().cloned().collect();
    // A PSP port has its own console, and calls by address: there is no rom_calls.rs.
    let shared: &[&str] = if from.join("psp.rs").is_file() { &["psp"] } else { &["gba", "rom_calls"] };
    for (part, keep) in [("src", mine.iter().map(|m| format!("{m}.rs")).chain(shared.iter().map(|x| format!("{x}.rs"))).chain(["lib.rs".to_owned()]).collect::<HashSet<_>>()), ("tests", HashSet::new()), ("original", HashSet::new())] {
        let place = small.join(part);
        std::fs::create_dir_all(&place).map_err(|e| format!("{}: {e}", place.display()))?;
        for e in std::fs::read_dir(&place).map_err(|e| e.to_string())?.flatten() {
            if !keep.contains(&file_name(&e.path())) { let _ = std::fs::remove_file(e.path()); }
        }
    }
    put(&small.join("Cargo.toml"), &settings(&any_text(&project.join("Cargo.toml"))?))?;
    let own = any_text(&from.join("lib.rs"))?;
    let first: String = own.lines().filter(|x| x.starts_with("#![")).map(|x| format!("{x}\n")).collect();
    put(&to.join("lib.rs"), &(first + &shared.iter().copied().chain(modules.iter().map(String::as_str)).map(|m| format!("pub mod {m};\n")).collect::<String>()))?;
    let console = format!("{}.rs", shared[0]);
    put(&to.join(&console), &any_text(&from.join(&console))?)?;
    let whole = if shared.contains(&"rom_calls") { any_text(&from.join("rom_calls.rs"))? } else { String::new() };
    let mut texts = vec![whole.split_once("\nmod alt_entries {").map_or(String::new(), |x| x.1.to_owned())];
    for m in &modules {
        let text = any_text(&from.join(format!("{m}.rs")))?;
        put(&to.join(format!("{m}.rs")), &text)?;
        texts.push(text);
    }
    let used: HashSet<&str> = texts.iter().flat_map(|t| WORD.find_iter(t)).map(|m| m.as_str()).collect();
    if !whole.is_empty() { put(&to.join("rom_calls.rs"), &calls(&whole, &mine, &used))?; }
    Ok(small)
}

/// Compiles the whole project once, when small copies were used since the last time. What is wrong, or nothing.
pub fn check_whole(project: &Path, say: &dyn Fn(&str)) -> Res<String> {
    if !mark(project).is_file() { return Ok(String::new()); }
    say("Checking the whole project once.");
    let p = crate::leash::apart(&cmd!["cargo", "check", "--offline", "--lib"], project, 7200)?;
    if p.code != 0 { return Ok(crate::leash::lines(&p.err)); }
    let said = finish::android(project)?; // one after the other: each needs gigabytes
    if said.is_empty() { let _ = std::fs::remove_file(mark(project)); }
    Ok(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_copy_has_only_its_own_cards() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("whole");
        std::fs::create_dir_all(p.join("src")).unwrap();
        let file = |name: &str, text: &str| std::fs::write(p.join(name), text).unwrap();
        file("Cargo.toml", "[package]\nname = \"whole\"\nversion = \"0.1.0\"\nedition = \"2024\"\nbuild = \"build.rs\"\n\n[dependencies]\nnowhere = \"9\"\n\n[profile.test]\nopt-level = 1\n");
        file("src/lib.rs", "#![allow(non_snake_case)]\npub mod gba;\npub mod rom_calls;\npub mod port_one;\npub mod port_two;\npub mod game;\n");
        file("src/gba.rs", "pub struct Gba;\npub type Ported = fn(&mut Gba, &[u32]) -> u64;\nimpl Gba { pub fn call(&mut self, _: u32, _: &[u32]) -> u64 { 5 } }\n");
        file("src/port_one.rs", "use crate::gba::*;\npub fn One(m: &mut Gba) -> u32 { m.Two() }\n");
        file("src/port_two.rs", "this is not Rust\n");
        file("src/rom_calls.rs", "use crate::gba::{Gba, Ported};\n\nimpl Gba {\n    pub fn One(&mut self) -> u32 { self.call(0x00000010u32, &[]) as u32 }\n    pub fn Two(&mut self) -> u32 { self.call(0x00000020u32, &[]) as u32 }\n    pub fn Three(&mut self) { self.call(0x00000030u32, &[]); }\n}\n\npub fn ported(address: u32) -> Option<Ported> {\n    Some(match address {\n        0x00000010 => |m, a| crate::port_one::One(m) as u64,\n        0x00000020 => |m, a| crate::port_two::Two(m) as u64,\n        _ => return None,\n    })\n}\n");
        let small = with(&p, &["one".to_owned()]).unwrap();
        let made = any_text(&small.join("src/rom_calls.rs")).unwrap();
        assert!(made.contains("fn Two(") && !made.contains("fn Three("), "{made}"); // only what the cards call
        std::fs::write(small.join("tests/all.rs"), "#[test]\nfn it_knows_every_port() {\n    let there = |a| whole::rom_calls::ported(a);\n    assert_eq!(there(16).unwrap()(&mut whole::gba::Gba, &[]), 5);\n    assert!(there(32).is_some() && there(48).is_none());\n}\n").unwrap();
        assert!(any_text(&small.join("Cargo.toml")).unwrap().contains("[profile.test]\nopt-level = 0\n"));
        let run = || std::process::Command::new("cargo").args(["test", "--offline"]).current_dir(&small).output().unwrap();
        let said = run();
        assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
        file("src/port_two.rs", "use crate::gba::*;\npub fn Two(m: &mut Gba) -> u32 { m.One() }\n");
        with(&p, &["two".to_owned()]).unwrap(); // the next round: nothing of the last one stays
        assert!(!small.join("src/port_one.rs").exists() && !small.join("tests/all.rs").exists());
        assert!(any_text(&small.join("src/rom_calls.rs")).unwrap().contains("crate::port_two::Two(m)"));
        assert!(run().status.success());
    }

    #[test]
    fn a_port_of_a_psp_program_has_no_gba_in_it() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("src")).unwrap();
        let file = |name: &str, text: &str| std::fs::write(t.path().join(name), text).unwrap();
        file("Cargo.toml", "[package]\nname = \"whole\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        file("src/lib.rs", "pub mod psp;\npub mod port_one;\npub mod port_two;\n");
        file("src/psp.rs", "pub struct Psp;\n");
        file("src/port_one.rs", "use crate::psp::*;\npub fn One(_: &mut Psp) {}\n");
        file("src/port_two.rs", "this is not Rust\n");
        let small = with(t.path(), &["one".to_owned()]).unwrap();
        assert_eq!(any_text(&small.join("src/lib.rs")).unwrap(), "pub mod psp;\npub mod port_one;\n");
        assert!(small.join("src/psp.rs").is_file() && !small.join("src/gba.rs").exists() && !small.join("src/port_two.rs").exists());
        with(t.path(), &["one".to_owned()]).unwrap();
        assert!(small.join("src/psp.rs").is_file());
    }

    /// How long a round takes on a real port, and whether its finished cards still match: ROM2RUST_WORK=folder ROM2RUST_PORT=folder cargo test --lib a_round_of_a_real_port -- --ignored --nocapture
    #[test]
    #[ignore]
    fn a_round_of_a_real_port() {
        let folder = |x: &str| PathBuf::from(std::env::var(x).unwrap());
        let (dest, project) = (folder("ROM2RUST_WORK"), folder("ROM2RUST_PORT"));
        let status = crate::cards::load(&dest).unwrap().1;
        let done: Vec<String> = status.as_object().unwrap().iter().filter(|x| x.1["state"] == "done").map(|x| x.0.clone()).collect();
        let back: usize = std::env::var("ROM2RUST_BACK").map_or(0, |x| x.parse().unwrap()); // rounds before the last
        let end = done.len() - back * crate::batch::ROUND;
        let cards = &done[end.saturating_sub(crate::batch::ROUND)..end];
        let was = mark(&project).is_file();
        let t = std::time::Instant::now();
        let small = make(&dest, &project, cards).unwrap();
        if !was { std::fs::remove_file(mark(&project)).unwrap(); } // these are in the project already
        println!("copy {:?}", t.elapsed());
        let tests: Vec<String> = cards.iter().map(|x| crate::cards::test_name(x)).collect();
        let programs = std::thread::scope(|s| {
            let phone = s.spawn(|| { let t = std::time::Instant::now(); (finish::android(&small), t.elapsed()) });
            let programs = crate::batch::build(&small, &tests).unwrap().unwrap_or_else(|_| panic!("it does not compile"));
            println!("build {:?}", t.elapsed());
            let (said, took) = phone.join().unwrap();
            assert_eq!(said.unwrap(), "");
            println!("Android {took:?}");
            programs
        });
        let got = finish::compare_all(&programs, &small, false).unwrap();
        let all: Vec<_> = got.values().flat_map(|x| x.iter()).collect();
        let wrong: Vec<_> = all.iter().filter(|x| !x.1.0).map(|x| x.0).collect();
        println!("{} cards, {} functions, {} differ, {:?} in all, {} GB", cards.len(), all.len(), wrong.len(), t.elapsed(), any_text(&small.join("target/rom2rust-memory-of-a-build.txt")).unwrap());
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
