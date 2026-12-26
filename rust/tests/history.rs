//! Snapshots of a project folder: the same history as in Python, and never in a repository of somebody else.
mod both;
use both::*;
use rom2rust::history;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

fn git(folder: &Path, args: &[&str]) -> String {
    let done = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@localhost"]).args(args).current_dir(folder).output().unwrap();
    String::from_utf8(done.stdout).unwrap()
}

fn project(t: &tempfile::TempDir, name: &str) -> PathBuf {
    let folder = rom2rust::common::resolve(t.path()).unwrap().join(name).join("game");
    fs::create_dir_all(folder.join("src")).unwrap();
    fs::write(folder.join("src/lib.rs"), "// é\r\n").unwrap();
    fs::write(folder.join(".gitignore"), "\u{feff}mine\r\n").unwrap();
    fs::write(folder.join("theirs"), "x").unwrap();
    folder
}

fn on(folder: &Path) -> [&OsStr; 3] {
    ["history".as_ref(), folder.as_os_str(), "on".as_ref()]
}

/// Without what differs each time: snapshot numbers, dates, sizes and the folder.
fn steady(text: &str, folder: &Path) -> String {
    let text = text.replace(folder.to_str().unwrap(), "PLACE");
    let mut out = String::new();
    for line in text.lines() {
        let cut = line.len() > 9 && line.as_bytes()[..7].iter().all(u8::is_ascii_hexdigit) && &line[7..9] == "  ";
        for c in if cut { &line[7..] } else { line }.chars() {
            let c = if c.is_ascii_digit() { '#' } else { c };
            if c != '#' || !out.ends_with('#') {
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

#[test]
fn on_and_show() {
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (project(&t, "new"), project(&t, "old"));
    let (x, y) = (rust(&on(&a), &[]), python(&on(&b), &[]));
    assert!(!x.err.contains("passed on"));
    assert_eq!((x.code, steady(&x.out, &a)), (y.code, steady(&y.out, &b)));
    assert!(x.code == 0 && x.out.contains("has a history now. It stays on this PC.") && x.out.contains("Start of the history"), "{x:?}");
    for args in [&["config", "--local", "--list"][..], &["ls-tree", "-r", "HEAD"], &["log", "--format=%an %ae %s"], &["status", "--porcelain"], &["remote"]] {
        assert_eq!(git(&a, args), git(&b, args), "{args:?}");
    }
    assert_eq!(fs::read(a.join(".gitignore")).unwrap(), fs::read(b.join(".gitignore")).unwrap());
    // each reads what the other made
    for folder in [&a, &b] {
        assert_eq!(same(&["history".as_ref(), folder.as_os_str()], &[]).code, 0);
        assert_eq!(same(&["history".as_ref(), folder.join("src").as_os_str()], &[]).code, 0);
    }
}

#[test]
fn twice() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    rust(&on(&a), &[]);
    fs::write(a.join("more"), "x").unwrap();
    assert!(same(&on(&a), &[]).out.contains(" has a history already.\n"));
    assert_eq!(git(&a, &["log", "--format=%s"]).lines().count(), 1);
}

#[test]
fn kept_tries_are_listed() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    rust(&on(&a), &[]);
    git(&a, &["update-ref", "refs/tries/card-1/1", "HEAD"]);
    assert!(same(&["history".as_ref(), a.as_os_str()], &[]).out.contains("Tries that were taken back, still here:\nrefs/tries/card-1/1  Start of the history\n"));
}

#[test]
fn somebody_elses_repository() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    git(&a, &["init", "-q"]);
    git(&a, &["add", "src"]);
    git(&a, &["commit", "-qm", "mine"]);
    let before = (git(&a, &["log", "--format=%H"]), git(&a, &["status", "--porcelain"]), files(&a.join("src")));
    for folder in [&a, &a.join("src")] {
        let said = same(&on(folder), &[]);
        assert_eq!(said.code, 1);
        assert!(said.out.contains("is a Git repository of your own. The pipeline does not make commits in it."));
    }
    assert_eq!(before, (git(&a, &["log", "--format=%H"]), git(&a, &["status", "--porcelain"]), files(&a.join("src"))));
    assert_eq!(history::snapshot(&a, "x"), Ok(None));
}

#[test]
fn no_history() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    assert!(same(&["history".as_ref(), a.as_os_str()], &[]).out.contains(" has no history. Start one with: rom2rust history \""));
    let gone = a.join("gone");
    let said = rust(&["history".as_ref(), gone.as_os_str()], &[]);
    assert!(said.code == 1 && said.out.starts_with("Check failed: ") && !said.err.contains("passed on"));
}

#[test]
fn snapshots() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    history::enable(&a).unwrap();
    assert_eq!(history::snapshot(&a, "nothing new"), Ok(None));
    fs::write(a.join("src/lib.rs"), "// 2").unwrap();
    let number = history::snapshot(&a.join("src"), "Card é \"1\"").unwrap().unwrap();
    assert_eq!(git(&a, &["log", "-1", "--format=%h %s"]).trim(), format!("{number} Card é \"1\""));
}

#[test]
fn an_old_lock_is_left_over_and_a_new_one_is_not() {
    let t = tempfile::tempdir().unwrap();
    let a = project(&t, "new");
    history::enable(&a).unwrap();
    fs::write(a.join("src/lib.rs"), "// 2").unwrap();
    let lock = a.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    assert!(history::snapshot(&a, "x").unwrap_err().starts_with("Git: "));
    assert!(lock.is_file());
    fs::File::options().write(true).open(&lock).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3000)).unwrap();
    assert!(history::snapshot(&a, "x").unwrap().is_some());
}
