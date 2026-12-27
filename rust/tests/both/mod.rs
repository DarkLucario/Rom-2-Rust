//! Runs a command with the Rust version and with the Python version, and compares what they say and write.
#![allow(dead_code)]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

#[derive(PartialEq, Debug)]
pub struct Said {
    pub code: u32,
    pub out: String,
    pub err: String,
}

pub type Env<'a> = &'a [(&'a str, &'a OsStr)];

/// The folder of the repository.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

pub fn exe() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rom2rust"));
    c.env_remove("ROM2RUST_PYTHON").env("ROM2RUST_TRACE", "1");
    c
}

fn said(mut c: Command, args: &[&OsStr], env: Env) -> Said {
    let done = c.args(args).envs(env.iter().copied()).stdin(Stdio::null()).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace("\r\n", "\n");
    Said { code: done.status.code().unwrap() as u32, out: text(done.stdout), err: text(done.stderr) }
}

pub fn rust(args: &[&OsStr], env: Env) -> Said {
    said(exe(), args, env)
}

pub fn python(args: &[&OsStr], env: Env) -> Said {
    let mut c = Command::new("python");
    c.args(["-I", "-X", "utf8"]).arg(repo().join("rom2rust.py"));
    said(c, args, env)
}

/// Both say the same, and the Rust version did the work itself.
pub fn same(args: &[&OsStr], env: Env) -> Said {
    let (new, old) = (rust(args, env), python(args, env));
    assert!(!new.err.contains("passed on"), "{args:?} was passed on to Python");
    assert_eq!(new, old, "{args:?}: Rust is left, Python is right");
    new
}

/// Every file below the folder, with its content.
pub fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut left) = (vec![], vec![folder.to_path_buf()]);
    while let Some(next) = left.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { left.push(path) } else { found.push((path.strip_prefix(folder).unwrap().to_path_buf(), std::fs::read(&path).unwrap())) }
        }
    }
    found.sort();
    found
}

pub fn same_files(a: &Path, b: &Path) {
    let (a, b) = (files(a), files(b));
    assert_eq!(a.iter().map(|x| &x.0).collect::<Vec<_>>(), b.iter().map(|x| &x.0).collect::<Vec<_>>());
    for (x, y) in a.iter().zip(&b) {
        assert!(x.1 == y.1, "{} differs", x.0.display());
    }
}

/// Whether a program with this number still runs.
pub fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let runs = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        runs
    }
}

/// Waits until this is so, at most so many seconds.
pub fn soon(seconds: u64, mut so: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while std::time::Instant::now() < end {
        if so() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    so()
}

/// The process numbers in a file, one in each line. Empty until all `count` are there.
pub fn numbers(file: &Path, count: usize) -> Vec<u32> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let found: Vec<u32> = if text.ends_with('\n') { text.lines().filter_map(|x| x.trim().parse().ok()).collect() } else { vec![] };
    if found.len() >= count { found } else { vec![] }
}

pub fn end(pid: u32) {
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

/// Says where two answers differ.
pub fn differs(at: &str, new: &Value, old: &Value) -> Option<String> {
    match (new, old) {
        (Value::Object(a), Value::Object(b)) => {
            if !a.keys().eq(b.keys()) {
                return Some(format!("{at}: names\n new {:?}\n old {:?}", a.keys().filter(|k| !b.contains_key(*k)).take(9).collect::<Vec<_>>(), b.keys().filter(|k| !a.contains_key(*k)).take(9).collect::<Vec<_>>()));
            }
            a.iter().find_map(|(k, v)| differs(&format!("{at}/{k}"), v, &b[k]))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().find_map(|(i, (a, b))| differs(&format!("{at}/{i}"), a, b)),
        (Value::String(a), Value::String(b)) if a != b && a.contains('\n') => a.lines().zip(b.lines()).find(|(a, b)| a != b).map(|(a, b)| format!("{at}\n new {a}\n old {b}")).or(Some(format!("{at}: length"))),
        _ => (new != old).then(|| format!("{at}\n new {}\n old {}", new.to_string().chars().take(1500).collect::<String>(), old.to_string().chars().take(1500).collect::<String>())),
    }
}

pub fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() { copy(&e.path(), &to.join(e.file_name())) } else { std::fs::copy(e.path(), to.join(e.file_name())).map(|_| ()).unwrap() }
    }
}
