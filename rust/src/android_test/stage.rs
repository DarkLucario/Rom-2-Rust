//! The test build: a copy of the app's sources with the harness between the app and its game, for one kind of processor. The app itself stays as it is.
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::common::{Res, any_text, file_name, toml_text};
use crate::leash::{Problem, Program};
use crate::source::re;

/// Goes into the copy as src/emulator_test.rs.
pub const HARNESS: &str = include_str!("../../texts/emulator_test.rs");

/// The names that Rust has for Android's kinds of processors.
pub fn triple(abi: &str) -> Option<&'static str> {
    match abi { "x86_64" => Some("x86_64-linux-android"), "arm64-v8a" => Some("aarch64-linux-android"), _ => None }
}

pub struct Built { pub apk: PathBuf, pub package: String, pub activity: String }

/// Only what is new, so that a second build is quick.
fn put(path: &Path, data: &[u8]) -> Res<()> {
    if fs::read(path).is_ok_and(|old| old == data) { return Ok(()) }
    fs::create_dir_all(path.parent().unwrap()).and_then(|()| fs::write(path, data)).map_err(|e| format!("{}: {e}", path.display()))
}

fn files(folder: &Path, below: &Path, skip: &[&str], out: &mut Vec<PathBuf>) -> Res<()> {
    for e in fs::read_dir(folder.join(below)).map_err(|e| format!("{}: {e}", folder.display()))?.flatten() {
        let name = below.join(e.file_name());
        if below.as_os_str().is_empty() && skip.iter().any(|s| e.file_name() == *s) { continue }
        if e.path().is_dir() { files(folder, &name, skip, out)? } else { out.push(name) }
    }
    Ok(())
}

/// An app gives its game this long for a frame, then it shows PORT STOPPED. In the copy it is PATIENCE, because a slow emulator must not change the result.
fn patient(source: &str) -> String {
    re!(LIMIT, r"recv_timeout\((?:std::time::)?Duration::from_secs\(\d+\)\)");
    LIMIT.replace_all(source, format!("recv_timeout(std::time::Duration::from_secs({PATIENCE}))")).into_owned()
}
const PATIENCE: u64 = 45;

/// Copies the app's sources to `to` and changes the start, the build, and how long the app waits for a frame.
pub fn stage(app: &Path, to: &Path, abi: &str) -> Res<()> {
    re!(RUN, r"base::android::run::<([\w:]+)>\(app\)");
    re!(PATHS, r#"(?m)^(.*\bpath\s*=\s*)"([^"\n]+)""#);
    let processor = triple(abi).ok_or("Unknown kind of processor")?;
    let mut all = vec![];
    files(app, Path::new(""), &["target", "out", "android-test", ".git"], &mut all)?;
    let changed = |name: &str| any_text(&app.join(name));

    let lib = changed("src/lib.rs")?;
    if RUN.find_iter(&lib).count() != 1 { return Err("NOT TESTED: this app starts in its own way. The test needs `base::android::run::<GAME>(app)` once in src/lib.rs.".into()) }
    let lib = RUN.replace(&lib, "{ emulator_test::begin(app.internal_data_path()); base::android::run::<emulator_test::Tested<$1>>(app) }").into_owned() + "\npub mod emulator_test;\n";
    let script = changed("build.ps1")?;
    if !script.contains("arm64-v8a") || !script.contains("aarch64-linux-android") || script.matches(" link -I ").count() != 1 { return Err("NOT TESTED: the app's build.ps1 is not the one of game_base.".into()) }
    // The first mark lets adb read the app's own files. Only the copy has it.
    let script = script.replace(" link -I ", " link --debug-mode -I ").replace("arm64-v8a", abi).replace("aarch64-linux-android", processor);
    let config = any_text(&app.join(".cargo/config.toml")).unwrap_or_default();
    let config = if config.contains(&format!("[target.{processor}]")) { config } else { format!("{}\n[target.{processor}]\nrustflags = [\"-C\", \"link-arg=-Wl,-z,max-page-size=16384\"]\n", config.trim_end()) };
    // The copy is in another folder.
    let cargo = PATHS.replace_all(&changed("Cargo.toml")?, |m: &regex::Captures| {
        let path = Path::new(&m[2]);
        if path.is_absolute() || !app.join(path).join("Cargo.toml").is_file() { m[0].to_owned() } else { format!("{}'{}'", &m[1], app.join(path).display()) }
    }).into_owned();

    let own: [(&str, String); 5] = [("src/lib.rs", lib), ("src/emulator_test.rs", HARNESS.into()), ("build.ps1", script), (".cargo/config.toml", config), ("Cargo.toml", cargo)];
    let names: HashSet<PathBuf> = own.iter().map(|o| PathBuf::from(o.0)).collect();
    for name in all.iter().filter(|n| !names.contains(*n)) {
        let data = fs::read(app.join(name)).map_err(|e| format!("{}: {e}", name.display()))?;
        let data = match std::str::from_utf8(&data) { Ok(text) if name.starts_with("src") && name.extension().is_some_and(|x| x == "rs") => patient(text).into_bytes(), _ => data };
        put(&to.join(name), &data)?
    }
    for (name, text) in &own { put(&to.join(name), text.as_bytes())? }
    // What the app does not have any more.
    let mut there = vec![];
    files(to, Path::new(""), &["target", "out"], &mut there)?;
    let wanted: HashSet<&PathBuf> = all.iter().chain(&names).collect();
    for old in there.iter().filter(|n| !wanted.contains(n) && file_name(n) != "Cargo.lock") { fs::remove_file(to.join(old)).map_err(|e| format!("{}: {e}", old.display()))? }
    Ok(())
}

/// How Cargo builds the copy. The app for players gets the slowest and most thorough build, which is most of the time of this test. The emulator
/// does not need that: Rust promises the same results with less. With `--abi arm64-v8a` the settings stay those of the app, to test exactly these.
pub fn lighter(abi: &str) -> &'static [(&'static str, &'static str)] {
    match abi { "x86_64" => &[("CARGO_PROFILE_RELEASE_LTO", "off"), ("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "64"), ("CARGO_PROFILE_RELEASE_OPT_LEVEL", "2")], _ => &[] }
}

pub fn build(app: &Path, work: &Path, abi: &str) -> Res<Built> {
    re!(PACKAGE, r#"<manifest[^>]*\bpackage="([^"]+)""#);
    re!(ACTIVITY, r#"<activity[^>]*\bandroid:name="([^"]+)""#);
    let processor = triple(abi).ok_or("Unknown kind of processor")?;
    if let Ok(done) = crate::leash::output(&crate::cmd!["rustc", "--print", "sysroot"], app, 60)
        && done.code == 0 && !Path::new(done.text.trim()).join("lib/rustlib").join(processor).is_dir()
    {
        return Err(format!("NOT TESTED: Rust cannot build for this processor yet. Once: rustup target add {processor}"));
    }
    let copy = work.join("app");
    stage(app, &copy, abi)?;
    let manifest = any_text(&copy.join("android/AndroidManifest.xml"))?;
    let find = |r: &regex::Regex, what: &str| r.captures(&manifest).map(|m| m[1].to_owned()).ok_or_else(|| format!("The app's manifest names no {what}."));
    let (package, activity) = (find(&PACKAGE, "package")?, find(&ACTIVITY, "activity")?);
    let name = toml_text(&any_text(&copy.join("Cargo.toml"))?, "package", "name").ok_or("The app has no name in its Cargo.toml.")?.replace('-', "_");
    let made = copy.join("out").join(format!("{name}.apk"));
    let _ = fs::remove_file(&made);
    // Many builds at once have run this PC out of memory.
    let jobs = std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "3".into());
    let mut build = Program::new("powershell").args(["-NoProfile", "-File", "build.ps1"]).folder(&copy).env("CARGO_BUILD_JOBS", jobs);
    for (name, value) in lighter(abi) { build = build.env(name, value) }
    let done = build.at_most(Duration::from_secs(3 * 3600)).run().map_err(|e| match e { Problem::TooSlow => "The test build took more than three hours.".into(), e => format!("The test build: {e}") })?;
    if done.code != 0 || !made.is_file() { return Err(format!("The test build failed. For the processor's Rust: rustup target add {}", triple(abi).unwrap_or_default())) }
    let apk = work.join(format!("{name}-{abi}-test.apk"));
    fs::copy(&made, &apk).map_err(|e| format!("{}: {e}", apk.display()))?;
    Ok(Built { apk, package, activity })
}
