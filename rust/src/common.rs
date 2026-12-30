//! Where things are on this PC, and small helpers.
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::leash::{Out, Problem, Program};

/// The error is the text after "Check failed: ".
pub type Res<T> = Result<T, String>;

/// The pipeline's folder, for its emulators and for what it writes. A copy of only the program has one of its own in the user's folder.
pub fn root() -> Res<PathBuf> {
    if let Some(given) = setting("ROM2RUST_ROOT") {
        return Ok(plain(&given));
    }
    let exe = std::env::current_exe().and_then(|exe| resolve(&exe)).map_err(|e| e.to_string())?; // it may have been started through a link
    if let Some(found) = exe.ancestors().find(|p| p.join("platforms.json").is_file() && p.join("headless").is_dir()) {
        return Ok(found.to_path_buf());
    }
    let own = plain(&setting("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set.")?).join("rom2rust");
    std::fs::create_dir_all(&own).map_err(|e| format!("{}: {e}", own.display()))?;
    Ok(own)
}

/// An environment variable that is there and not empty.
fn setting(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The folder with Ghidra, JADX and apktool.
pub fn tools(root: &Path) -> PathBuf {
    match setting("ROM2RUST_TOOLS") {
        Some(given) => plain(&given),
        None => {
            let exe = std::env::current_exe().unwrap_or_default(); // a copy of only the program may lie next to them
            root.ancestors().chain(exe.ancestors()).find(|p| p.join("tools").join("ghidra").is_dir()).unwrap_or(root).join("tools")
        }
    }
}

pub fn android_sdk() -> Res<PathBuf> {
    if let Some(given) = setting("ANDROID_HOME") {
        return Ok(plain(&given));
    }
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set.")?;
    Ok(plain(Path::new(&local)).join("Android").join("Sdk"))
}

/// The newest version in a folder of the Android SDK that has this file. `needs` is the way to it.
pub fn newest_sdk_tool(folder: PathBuf, needs: &[&str]) -> PathBuf {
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

/// Only `intake` of a source folder needs it.
pub fn rust_anything(root: &Path) -> PathBuf {
    if let Some(found) = setting("RUST_ANYTHING").or_else(|| which("rust-anything")) {
        return plain(&found);
    }
    let tools = tools(root);
    let own = tools.join("rust-anything").join("rust-anything.exe");
    let beside = tools.parent().unwrap_or(&tools).join("MCPs").join("rust-anything").join("rust-anything.exe");
    if !own.is_file() && beside.is_file() { beside } else { own }
}

/// A text from a .toml file: `key = "..."` below [section].
pub fn toml_text(text: &str, section: &str, key: &str) -> Option<String> {
    let mut here = false;
    text.lines().map(str::trim).find_map(|line| {
        if line.starts_with('[') {
            here = line.split('#').next()?.trim() == format!("[{section}]");
        }
        let value = line.strip_prefix(key).filter(|_| here)?.trim_start().strip_prefix('=')?.trim_start();
        let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        Some(value[1..].split(quote).next()?.to_owned())
    })
}

/// The program that plays a game with this ending without a window.
pub fn emulator(root: &Path, ending: &str) -> Option<PathBuf> {
    let console = match ending.to_lowercase().as_str() {
        ".gba" => "gba",
        ".nds" => "nds",
        ".iso" | ".cso" | ".pbp" => "psp",
        ".3ds" | ".cci" | ".cxi" | ".3dsx" => "3ds",
        ".chd" | ".zso" => "ps2",
        ".xiso" => "xbox",
        _ => return None,
    };
    Some(root.join("headless").join(console).join(format!("{console}-headless.exe")))
}

/// A program on PATH, with its ending as PATHEXT writes it. Unlike Python this never looks in the current folder: a file that somebody put there must not run.
pub fn which(name: &str) -> Option<PathBuf> {
    let endings = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| endings.split(';').filter(|e| !e.is_empty()).map(|e| folder.join(format!("{name}{e}"))).collect::<Vec<_>>())
        .find(|p| p.is_file())
}

/// As Python writes a path: only "\\", no last one, and no ".".
pub fn plain(p: &Path) -> PathBuf {
    let text = p.to_str().map(|t| t.replace('/', "\\"));
    let p = text.as_deref().map_or(p, Path::new); // the start of "//server/share" would stay as it is
    let whole: PathBuf = p.components().filter(|c| *c != Component::CurDir).collect();
    if whole.as_os_str().is_empty() { ".".into() } else { whole }
}

/// The full path of something that exists, without the "\\\\?\\" that Windows puts before it.
pub fn resolve(p: &Path) -> io::Result<PathBuf> {
    let full = p.canonicalize()?;
    Ok(match full.to_str() {
        Some(text) if text.starts_with(r"\\?\UNC\") => PathBuf::from(format!(r"\\{}", &text[8..])),
        Some(text) if text.starts_with(r"\\?\") => PathBuf::from(&text[4..]),
        _ => full,
    })
}

/// The full path of something that may not exist yet.
pub fn resolve_new(p: &Path) -> io::Result<PathBuf> {
    let full = std::path::absolute(p)?;
    for above in full.ancestors() {
        if let (Ok(known), Ok(rest)) = (resolve(above), full.strip_prefix(above)) {
            return Ok(if rest.as_os_str().is_empty() { known } else { known.join(rest) });
        }
    }
    Ok(full)
}

/// A text in UTF-8. A mark at its start is dropped.
pub fn read_text(p: &Path) -> Res<String> {
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

/// A text as Python's write_text does it on Windows: each line ends with "\r\n".
pub fn write_text(p: &Path, text: &str) -> Res<()> {
    std::fs::write(p, text.replace('\n', "\r\n")).map_err(|e| format!("{}: {e}", p.display()))
}

/// A text as it is, for files that git or a compiler reads.
pub fn write_plain(p: &Path, text: &str) -> Res<()> {
    std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

/// A text of somebody else: what is no UTF-8 becomes a question mark, and each line ends with "\n".
pub fn any_text(p: &Path) -> Res<String> {
    let data = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let text = String::from_utf8_lossy(&data);
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.into_owned() })
}

/// ".gba", in small letters. Empty when the name has none.
pub fn ending(p: &Path) -> String {
    p.extension().filter(|e| !e.is_empty()).map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
}

/// The name without its ending.
pub fn stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Everything below a folder, sorted as Python sorts paths: part by part, without a difference between large and small letters.
pub fn all_below(folder: &Path) -> Vec<PathBuf> {
    let (mut found, mut left) = (vec![], vec![folder.to_path_buf()]);
    while let Some(next) = left.pop() {
        for e in std::fs::read_dir(next).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                left.push(e.path());
            }
            found.push(e.path());
        }
    }
    found.sort_by_cached_key(|p| p.to_string_lossy().to_lowercase().split('\\').map(str::to_owned).collect::<Vec<_>>());
    found
}

/// 1234567 as "1,234,567".
pub fn commas(n: usize) -> String {
    let digits = n.to_string();
    let first = digits.len() % 3;
    let mut out = digits[..first].to_owned();
    for i in (first..digits.len()).step_by(3) {
        out += if out.is_empty() { "" } else { "," };
        out += &digits[i..i + 3];
    }
    out
}

/// The first letter large and the others small.
pub fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or(String::new(), |c| c.to_uppercase().collect::<String>() + &letters.as_str().to_lowercase())
}

/// Whether a path is that folder or something in it. Large and small letters are the same.
pub fn inside(p: &Path, folder: &Path) -> bool {
    let parts = |p: &Path| p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    parts(p).starts_with(&parts(folder))
}

/// The last so many letters.
pub fn tail(text: &str, count: usize) -> &str {
    let skip = text.chars().count().saturating_sub(count);
    text.char_indices().nth(skip).map_or("", |(i, _)| &text[i..])
}

/// The first `count` letters.
pub fn head(text: &str, count: usize) -> &str {
    text.char_indices().nth(count).map_or(text, |(at, _)| &text[..at])
}

/// Runs a command for 65 seconds at most and returns what it says. Any other code than 0 is an error.
pub fn run<S: AsRef<OsStr>>(cmd: impl IntoIterator<Item = S>, folder: &Path) -> Res<String> {
    let mut cmd = cmd.into_iter();
    let exe = cmd.next().map(|x| x.as_ref().to_owned()).unwrap_or_default();
    let done = Program::new(&exe).args(cmd).folder(folder).out(Out::Together).at_most(Duration::from_secs(65)).run().map_err(|e| match e {
        Problem::TooSlow => format!("{} took more than 65 seconds.", exe.display()),
        Problem::NotFound(name) => format!("{name} was not found."),
        Problem::Other(e) => format!("{}: {e}", exe.display()),
    })?;
    let text = String::from_utf8_lossy(&done.out).replace("\r\n", "\n");
    match (done.code, tail(&text, 1100)) {
        (0, _) => Ok(text.trim().to_owned()),
        (code, "") => Err(format!("Command failed {code}")),
        (_, said) => Err(said.to_owned()),
    }
}

/// The folder, when it is a Rust project.
pub fn rust_project(p: &Path) -> Res<PathBuf> {
    let p = resolve(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !p.join("Cargo.toml").is_file() || !p.join("src").is_dir() {
        return Err(format!("{} is not a Rust project (no Cargo.toml and src).", p.display()));
    }
    Ok(p)
}

fn below_all(folder: PathBuf) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path())
}

/// The newest C compiler of the Android NDK.
pub fn clang() -> Res<PathBuf> {
    let numbers = |p: &Path| file_name(p).split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect::<Vec<u64>>();
    let mut found: Vec<PathBuf> = below_all(android_sdk()?.join("ndk")).filter(|p| p.join("toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe").is_file()).collect();
    found.sort_by_key(|p| numbers(p));
    Ok(found.pop().ok_or("No Android NDK clang was found on this PC.")?.join("toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe"))
}

/// The newest C++ compiler (`clang++.exe`) of the Android NDK.
pub fn clang_pp() -> Res<PathBuf> {
    let exe = clang()?.with_file_name("clang++.exe");
    if exe.is_file() {
        Ok(exe)
    } else {
        Err(format!("clang++.exe was not found next to {}.", exe.display()))
    }
}

/// Visual Studio installation root via `vswhere.exe`, with a filesystem fallback for sandboxed shells.
pub fn visual_studio_dir() -> Res<PathBuf> {
    if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
        let vswhere = PathBuf::from(pf86).join("Microsoft Visual Studio/Installer/vswhere.exe");
        if vswhere.is_file()
            && let Ok(done) = Program::new(&vswhere)
                .args([
                    "-latest", "-products", "*",
                    "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                    "-property", "installationPath",
                ])
                .out(Out::Kept)
                .at_most(Duration::from_secs(30))
                .run()
        {
            let path = String::from_utf8_lossy(&done.out).trim().to_owned();
            if done.code == 0 && !path.is_empty() {
                return Ok(PathBuf::from(path));
            }
        }
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let base = PathBuf::from(pf).join("Microsoft Visual Studio");
        let mut candidates = Vec::new();
        for year in below_all(base) {
            for edition in below_all(year) {
                if edition.join("VC/Auxiliary/Build/vcvars64.bat").is_file() {
                    candidates.push(edition);
                }
            }
        }
        candidates.sort();
        if let Some(found) = candidates.pop() {
            return Ok(found);
        }
    }
    Err("Visual Studio C++ tools were not found.".into())
}

/// CMake executable from PATH or Visual Studio's bundled CMake.
pub fn cmake() -> Res<PathBuf> {
    if let Some(exe) = which("cmake") {
        return Ok(exe);
    }
    let bundled = visual_studio_dir()?.join("Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe");
    if bundled.is_file() {
        Ok(bundled)
    } else {
        Err("CMake was not found on PATH or inside Visual Studio.".into())
    }
}

/// Ninja executable from PATH or Visual Studio's bundled Ninja.
pub fn ninja() -> Res<PathBuf> {
    if let Some(exe) = which("ninja") {
        return Ok(exe);
    }
    let bundled = visual_studio_dir()?.join("Common7/IDE/CommonExtensions/Microsoft/CMake/Ninja/ninja.exe");
    if bundled.is_file() {
        Ok(bundled)
    } else {
        Err("Ninja was not found on PATH or inside Visual Studio.".into())
    }
}

/// Environment variables from Visual Studio's `vcvars64.bat`.
pub fn visual_studio_env() -> Res<Vec<(OsString, OsString)>> {
    if which("cl").is_some() && std::env::var_os("INCLUDE").is_some() && std::env::var_os("LIB").is_some() {
        return Ok(std::env::vars_os().collect());
    }
    let vcvars = visual_studio_dir()?.join("VC/Auxiliary/Build/vcvars64.bat");
    if !vcvars.is_file() {
        return Err(format!("{} was not found.", vcvars.display()));
    }
    let cmd_exe = which("cmd").unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    let dir = tempfile::Builder::new().prefix("rom2rust-vs-").tempdir().map_err(|e| e.to_string())?;
    let bat = dir.path().join("env.cmd");
    let body = format!("@echo off\r\ncall \"{}\" >nul || exit /b 1\r\nset\r\n", vcvars.display());
    std::fs::write(&bat, body).map_err(|e| format!("{}: {e}", bat.display()))?;
    let done = Program::new(&cmd_exe)
        .args([OsString::from("/d"), OsString::from("/c"), bat.into_os_string()])
        .out(Out::Kept)
        .at_most(Duration::from_secs(60))
        .run()
        .map_err(|e| format!("Failed to load vcvars64.bat: {e:?}"))?;
    if done.code != 0 {
        let err = String::from_utf8_lossy(&done.err).trim().to_owned();
        let detail = if err.is_empty() { String::new() } else { format!(" {err}") };
        return Err(format!("vcvars64.bat failed (exit {}).{detail}", done.code));
    }
    let mut env = Vec::new();
    for line in String::from_utf8_lossy(&done.out).lines() {
        // Skip drive-relative hidden vars like `=C:=...`.
        if let Some((k, v)) = line.split_once('=')
            && !k.is_empty()
        {
            env.push((OsString::from(k), OsString::from(v)));
        }
    }
    Ok(env)
}

/// The folders with the headers of C on Windows.
pub fn c_headers() -> Vec<PathBuf> {
    let deeper = |all: Vec<PathBuf>, more: &str| -> Vec<PathBuf> { all.into_iter().map(|p| p.join(more)).filter(|p| p.is_dir()).collect() };
    let all = |folders: Vec<PathBuf>| -> Vec<PathBuf> { folders.into_iter().flat_map(below_all).collect() };
    let msvc = deeper(all(deeper(all(all(vec!["C:/Program Files/Microsoft Visual Studio".into()])), "VC/Tools/MSVC")), "include");
    let kits = deeper(all(vec!["C:/Program Files (x86)/Windows Kits/10/Include".into()]), "ucrt");
    [msvc, kits].into_iter().filter_map(|x| x.into_iter().max_by_key(|p| p.to_string_lossy().to_lowercase().replace('/', "\\").split('\\').map(str::to_owned).collect::<Vec<_>>())).map(|p| p.components().collect()).collect() // with "\\" everywhere: these names end up in the prepared text
}

/// The compiler's options for a program's own files.
pub fn c_flags(root: &Path, extra: &[String]) -> Vec<OsString> {
    let include = root.join("include");
    let mut out = crate::cmd!["-iquote", &include, "-I", &include, "-I", root];
    // Keep project-local header search paths. Target-specific flags and libraries
    // from the original build are not suitable for the host comparison compiler.
    if let Ok(flags) = std::fs::read_to_string(root.join("compile_flags.txt")) {
        let mut seen = vec![include, root.to_owned()];
        for line in flags.lines() {
            let Some(name) = line.trim().strip_prefix("-I") else { continue };
            let path = Path::new(name.trim().trim_matches('"'));
            if !path.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) { continue; }
            let path = root.join(path);
            if path.is_dir() && !seen.contains(&path) {
                out.extend(crate::cmd!["-I", &path]);
                seen.push(path);
            }
        }
    }
    for p in c_headers() {
        out.extend(crate::cmd!["-isystem", p]);
    }
    out.extend(extra.iter().map(OsString::from));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn project_header_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("gflib")).unwrap();
        fs::write(root.join("compile_flags.txt"), "-Iinclude\n-Igflib\n-I gflib\n-I../\n-Imissing\n-undef\n").unwrap();
        let args = c_flags(root, &[]);
        assert_eq!(args.iter().filter(|a| **a == root.join("gflib").as_os_str()).count(), 1);
        assert!(!args.iter().any(|a| a == "-undef" || a == root.join("..").as_os_str() || a == root.join("missing").as_os_str()));
    }

    #[test]
    fn paths_print_as_in_python() {
        for (given, printed) in [("a/b/./c/", r"a\b\c"), ("./a", "a"), ("", "."), (".", "."), ("C:/", r"C:\"), ("C:/x//y/", r"C:\x\y"), ("../a", r"..\a"), ("//server/share/x/", r"\\server\share\x")] {
            assert_eq!(plain(Path::new(given)).to_str().unwrap(), printed, "{given}");
        }
    }

    #[test]
    fn a_full_path_has_no_long_start() {
        let t = tempfile::tempdir().unwrap();
        let full = resolve(t.path()).unwrap();
        assert!(!full.to_str().unwrap().starts_with(r"\\?\"));
        assert_eq!(resolve_new(&t.path().join("new/x")).unwrap(), full.join("new").join("x"));
        assert_eq!(resolve_new(t.path()).unwrap(), full);
        assert!(resolve(&t.path().join("new")).is_err());
    }

    #[test]
    fn a_mark_at_the_start_of_a_text_is_dropped() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), b"\xef\xbb\xbftext").unwrap();
        assert_eq!(read_text(&t.path().join("a")).unwrap(), "text");
    }

    #[test]
    fn a_rust_project_has_a_manifest_and_sources() {
        let t = tempfile::tempdir().unwrap();
        let full = resolve(t.path()).unwrap();
        assert_eq!(rust_project(t.path()).unwrap_err(), format!("{} is not a Rust project (no Cargo.toml and src).", full.display()));
        fs::write(t.path().join("Cargo.toml"), "").unwrap();
        fs::create_dir(t.path().join("src")).unwrap();
        assert_eq!(rust_project(t.path()).unwrap(), full);
    }

    #[test]
    fn programs_and_folders_are_found() {
        assert_eq!(which("cargo").unwrap().file_stem().unwrap(), "cargo");
        assert_eq!(which("no-such-program-here"), None);
        let root = root().unwrap();
        assert!(root.join("platforms.json").is_file());
        assert_eq!(emulator(&root, ".gba"), Some(root.join("headless").join("gba").join("gba-headless.exe")));
        assert_eq!(emulator(&root, ".CHD"), emulator(&root, ".zso"));
        assert_eq!(emulator(&root, ".xiso"), Some(root.join("headless").join("xbox").join("xbox-headless.exe")));
        assert_eq!(emulator(&root, ".sfc"), None);
    }

    #[test]
    fn tools_are_in_the_nearest_folder_that_has_ghidra() {
        let t = tempfile::tempdir().unwrap();
        let inside = t.path().join("a").join("b");
        fs::create_dir_all(&inside).unwrap();
        fs::create_dir_all(t.path().join("tools").join("ghidra")).unwrap();
        if std::env::var_os("ROM2RUST_TOOLS").is_none() {
            assert_eq!(tools(&inside), t.path().join("tools"));
        }
    }
}

pub(crate) fn copy_tree(a: &Path, b: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(a)?;
    if meta.is_symlink() {
        return Err(std::io::Error::other("Cannot copy symbolic links"));
    }
    if meta.is_dir() {
        std::fs::create_dir_all(b)?;
        for e in std::fs::read_dir(a)? {
            let e = e?;
            copy_tree(&e.path(), &b.join(e.file_name()))?
        }
    } else {
        std::fs::create_dir_all(b.parent().unwrap())?;
        std::fs::copy(a, b)?;
    }
    Ok(())
}
