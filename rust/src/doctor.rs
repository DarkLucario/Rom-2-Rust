//! rom2rust doctor: is everything installed?
use std::path::{Path, PathBuf};

use crate::common::{Res, android_sdk, emulator, rust_anything, tools, which};

/// The newest version in a folder of the Android SDK that has this file. `needs` is the way to it.
fn newest(folder: PathBuf, needs: &[&str]) -> PathBuf {
    let way: PathBuf = needs.iter().collect();
    let version = |name: &str| -> Vec<u64> { name.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect() };
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let (number, file) = (version(&entry.file_name().to_string_lossy()), entry.path().join(&way));
        if file.is_file() && best.as_ref().is_none_or(|b| number > b.0) {
            best = Some((number, file));
        }
    }
    best.map_or_else(|| folder.join("*").join(way), |b| b.1)
}

/// Rows of state, name and detail. CHECK: something that the pipeline needs is missing. INFO: only some commands need it.
pub fn checks(root: &Path) -> Res<Vec<(String, String, String)>> {
    let (sdk, tools) = (android_sdk()?, tools(root));
    let console = |ending| emulator(root, ending).unwrap_or_default();
    let mut rows = vec![];
    for name in ["cargo", "rustup"] {
        rows.push(program(name, "CHECK", "Missing from PATH"));
    }
    for (state, name, path) in [
        ("CHECK", "Android compiler", newest(sdk.join("ndk"), &["toolchains", "llvm", "prebuilt", "windows-x86_64", "bin", "clang.exe"])),
        ("CHECK", "Ghidra", tools.join("ghidra").join("support").join("analyzeHeadless.bat")),
        ("CHECK", "GBA emulator", console(".gba")),
        ("CHECK", "DS emulator", console(".nds")),
        ("CHECK", "PSP emulator", console(".iso")),
        ("CHECK", "3DS emulator", console(".3ds")),
        ("CHECK", "PlayStation 2 emulator", console(".chd")),
        ("INFO", "Java platform", newest(sdk.join("platforms"), &["android.jar"])),
        ("INFO", "APK metadata", newest(sdk.join("build-tools"), &["aapt.exe"])),
        ("INFO", "ADB", sdk.join("platform-tools").join("adb.exe")),
        ("INFO", "JADX", tools.join("jadx").join("bin").join("jadx.bat")),
        ("INFO", "APKTool", tools.join("apktool").join("apktool.jar")),
        ("INFO", "Source folder analysis", rust_anything(root)),
        ("INFO", "Start of the local model server", tools.join("start-router.ps1")),
    ] {
        rows.push(match path.is_file() {
            true => ("OK".into(), name.into(), path.display().to_string()),
            false => (state.into(), name.into(), format!("Missing: {}", path.display())),
        });
    }
    rows.push(program("python", "INFO", "Missing from PATH. Only a project's own prepare script (.py) needs it, and building an emulator yourself"));
    rows.push(program("java", "INFO", "Missing from PATH. Ghidra and the Android app need it"));
    Ok(rows)
}

fn program(name: &str, state: &str, missing: &str) -> (String, String, String) {
    match which(name) {
        Some(exe) => ("OK".into(), name.into(), exe.display().to_string()),
        None => (state.into(), name.into(), missing.into()),
    }
}

/// The exit code: 1 when something is missing that the pipeline needs.
pub fn show(root: &Path) -> Res<u32> {
    let rows = checks(root)?;
    for (state, name, detail) in &rows {
        println!("{state} | {name} | {detail}");
    }
    Ok(rows.iter().any(|r| r.0 == "CHECK") as u32)
}
