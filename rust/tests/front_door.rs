//! The program without anything around it: where its files come from, and the help.
mod both;
use both::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Only what Windows itself has in PATH.
fn bare(exe: &Path, home: &Path, args: &[&str]) -> Output {
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    Command::new(exe).args(args).env_remove("ROM2RUST_ROOT").env("LOCALAPPDATA", home).env("PATH", format!("{};{}", windows.join("System32").display(), windows.display())).output().unwrap()
}

fn text(done: &Output) -> String {
    String::from_utf8(done.stdout.clone()).unwrap().replace("\r\n", "\n")
}

#[test]
fn an_unknown_command_shows_the_help() {
    for args in [&["help"][..], &["nonsense", "x"], &["split"], &["swarm", "a", "b", "c", "d", "e", "f", "g"]] {
        let done = exe().args(args).output().unwrap();
        let said = String::from_utf8(done.stderr).unwrap();
        assert!(done.status.code() == Some(1) && done.stdout.is_empty() && said.contains("rom2rust COMMAND") && said.contains("  widescreen "), "{args:?}: {said}");
    }
}

/// A copy of only the program, on a PC without Python and without this folder.
#[test]
fn the_program_alone_is_enough() {
    let t = tempfile::tempdir().unwrap();
    let (copy, home) = (t.path().join("rom2rust.exe"), t.path().join("home"));
    std::fs::copy(env!("CARGO_BIN_EXE_rom2rust"), &copy).unwrap();
    let said = bare(&copy, &home, &["platforms"]);
    assert!(said.status.success() && text(&said).contains("Game Boy Advance"), "{said:?}");
    let game = t.path().join("My Game");
    let said = bare(&copy, &home, &["game", game.to_str().unwrap()]);
    assert!(said.status.success() && game.join("src/gamepad.rs").is_file() && game.join("src/wide.rs").is_file(), "{said:?}");
    assert!(home.join("rom2rust/output/files").is_dir());
    let rom = t.path().join("a.gba");
    std::fs::write(&rom, [0; 512]).unwrap();
    let said = bare(&copy, &home, &["intake", rom.to_str().unwrap()]);
    assert!(said.status.success() && home.join("rom2rust/output/intake").is_dir(), "{said:?}");
    assert!(text(&bare(&copy, &home, &["emulate", rom.to_str().unwrap()])).contains("is missing"));
    assert!(text(&bare(&copy, &home, &["doctor"])).contains("INFO | python | Missing from PATH"));
}

#[test]
fn through_a_link_to_the_folder() {
    let t = tempfile::tempdir().unwrap();
    let link = t.path().join("link");
    assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(repo()).output().unwrap().status.success());
    let exe = Path::new(env!("CARGO_BIN_EXE_rom2rust")).strip_prefix(repo()).unwrap();
    let said = Command::new(link.join(exe)).arg("doctor").env_remove("ROM2RUST_ROOT").output().unwrap();
    std::fs::remove_dir(&link).unwrap(); // only the link
    let said = text(&said);
    let row = said.lines().find(|x| x.contains("GBA emulator")).unwrap();
    assert!(row.contains(r"headless\gba\gba-headless.exe") && !row.contains("AppData"), "{row}");
}
