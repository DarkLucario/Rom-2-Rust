//! bench, platforms and doctor say the same as in Python.
mod both;
use both::*;
use std::ffi::OsStr;
use std::fs;

fn bench(a: &str, b: &str) -> (tempfile::TempDir, Said) {
    let t = tempfile::tempdir().unwrap();
    let (x, y) = (t.path().join("a.json"), t.path().join("b.json"));
    fs::write(&x, a).unwrap();
    fs::write(&y, b).unwrap();
    let said = same(&["bench".as_ref(), x.as_os_str(), y.as_os_str()], &[]);
    (t, said)
}

#[test]
fn platforms() {
    assert_eq!(same(&["platforms".as_ref()], &[]).code, 0);
}

#[test]
fn bench_faster_slower_skipped() {
    let (_t, said) = bench(r#"{"startup_ms": 100, "fps_avg": 60, "size": 0, "only": 1, "x": "1.5"}"#, r#"{"startup_ms": 50, "fps_avg": 30, "size": 5, "x": 1.51}"#);
    assert_eq!(said.code, 1);
    for (name, status) in [("startup_ms", "FASTER"), ("fps_avg", "SLOWER"), ("size", "SKIP"), ("x", "EQUAL")] {
        assert!(said.out.lines().any(|l| l.starts_with(&format!("{name} ")) && l.ends_with(status)), "{name}: {}", said.out);
    }
}

#[test]
fn bench_nothing_worse() {
    assert_eq!(bench(r#"{"b": 2, "a": 1.005, "é": 3e3}"#, r#"{"a": 1.005, "é": 1, "b": 1}"#).1.code, 0);
}

#[test]
fn bench_nothing_shared() {
    assert_eq!(bench(r#"{"a": 1}"#, r#"{"b": 1}"#).1.code, 1);
}

#[test]
fn bench_no_file() {
    let args: [&OsStr; 3] = ["bench".as_ref(), "missing-1.json".as_ref(), "missing-2.json".as_ref()];
    for said in [rust(&args, &[]), python(&args, &[])] {
        assert_eq!(said.code, 1);
        assert!(said.out.starts_with("Check failed: "));
        assert!(!said.err.contains("passed on"));
    }
}

#[test]
fn doctor_here() {
    assert!(same(&["doctor".as_ref()], &[]).out.contains(" | cargo | "));
}

#[test]
fn doctor_empty_pc() {
    let t = tempfile::tempdir().unwrap();
    let said = same(&["doctor".as_ref()], &[("ANDROID_HOME", t.path().as_os_str()), ("ROM2RUST_TOOLS", t.path().as_os_str())]);
    assert_eq!(said.code, 1);
    assert!(said.out.contains("CHECK | Ghidra | Missing: "));
    assert!(said.out.contains(r"\*\"));
}

#[test]
fn doctor_newest() {
    let t = tempfile::tempdir().unwrap();
    for version in ["9.0.0", "36.0.0", "no-number", "40.0.0"] {
        fs::create_dir_all(t.path().join("build-tools").join(version)).unwrap();
        if version != "40.0.0" {
            fs::write(t.path().join("build-tools").join(version).join("aapt.exe"), "").unwrap();
        }
    }
    let said = same(&["doctor".as_ref()], &[("ANDROID_HOME", t.path().as_os_str())]);
    assert!(said.out.contains(r"\build-tools\36.0.0\aapt.exe"));
}

#[test]
fn a_wrong_number_of_arguments_shows_the_help() {
    assert!(rust(&["bench".as_ref(), "one".as_ref()], &[]).err.contains("rom2rust COMMAND"));
}

/// Python's own json writes NaN and Infinity.
#[test]
fn bench_odd_numbers() {
    let (_t, said) = bench(r#"{"a": NaN, "b": Infinity, "c": -Infinity, "d": true, "e NaN": 2}"#, r#"{"a": 1, "b": 2, "c": 3, "d": 1, "e NaN": 1}"#);
    assert_eq!(said.code, 1);
}
