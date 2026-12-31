//! Configures a CMake source tree with Ninja and reads `compile_commands.json` into active translation units.
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::cmd;
use crate::common::{Res, cmake, ending, ninja, tail, visual_studio_env};
use crate::leash::{Out, Problem, Program};

const CPP_EXTS: [&str; 6] = [".cpp", ".cc", ".cxx", ".c++", ".mm", ".ixx"];
const AZAHAR_OFF: [&str; 13] = [
    "SDL2", "QT", "TESTS", "ROOM", "WEB_SERVICE", "SCRIPTING", "GDBSTUB",
    "CUBEB", "OPENAL", "LIBUSB", "OPENGL", "VULKAN", "BUILTIN_KEYBLOB",
];

#[derive(Debug, Clone)]
pub struct CompileUnit {
    /// Source path relative to `source_root`, normalized with `/`.
    pub file: String,
    pub directory: PathBuf,
    pub compiler: String,
    pub args: Vec<String>,
    pub defines: Vec<String>,
    pub includes: Vec<PathBuf>,
    pub std: Option<String>,
    pub is_cpp: bool,
}

#[derive(Debug, Clone)]
pub struct CmakeGraph {
    pub build_dir: PathBuf,
    pub compile_commands: PathBuf,
    pub units: Vec<CompileUnit>,
    /// Lowercased relative paths of active source files for case-insensitive matching on Windows.
    pub active_lower: HashSet<String>,
}

pub fn has_cmake(root: &Path) -> bool {
    root.join("CMakeLists.txt").is_file()
}

fn is_azahar(root: &Path, cmake_text: &str) -> bool {
    root.join("externals/open_source_archives").is_dir()
        && (cmake_text.contains("citra") || cmake_text.contains("azahar"))
}

/// Default headless configure flags for recognized emulator trees (no ROM paths or secrets).
pub fn default_flags_for(root: &Path) -> Vec<String> {
    let cmake_text = fs::read_to_string(root.join("CMakeLists.txt"))
        .unwrap_or_default()
        .to_lowercase();
    let mut flags = vec![
        "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_owned(),
        "-DCMAKE_BUILD_TYPE=Release".to_owned(),
        "-DCMAKE_POLICY_VERSION_MINIMUM=3.5".to_owned(),
        // Avoid mspdbsrv.exe (fatal error C1902) during compiler checks inside restricted job objects.
        "-DCMAKE_TRY_COMPILE_CONFIGURATION=Release".to_owned(),
        "-DCMAKE_MSVC_DEBUG_INFORMATION_FORMAT=Embedded".to_owned(),
    ];
    if is_azahar(root, &cmake_text) {
        flags.push("-DCLANG_FORMAT=none".to_owned());
        flags.push("-DCITRA_WARNINGS_AS_ERRORS=OFF".to_owned());
        for name in AZAHAR_OFF {
            flags.push(format!("-DENABLE_{name}=OFF"));
        }
    } else if cmake_text.contains("project(mgba") || (cmake_text.contains("mgba") && root.join("src/gba").is_dir()) {
        for flag in [
            "-DLIBMGBA_ONLY=ON",
            "-DBUILD_QT=OFF",
            "-DBUILD_SDL=OFF",
            "-DBUILD_GL=OFF",
            "-DBUILD_GLES2=OFF",
            "-DBUILD_GLES3=OFF",
            "-DBUILD_TEST=OFF",
            "-DBUILD_EXAMPLE=OFF",
            "-DBUILD_SUITE=OFF",
            "-DUSE_FFMPEG=OFF",
            "-DUSE_DISCORD_RPC=OFF",
            "-DUSE_LIBZIP=OFF",
            "-DUSE_MINIZIP=OFF",
            "-DUSE_SQLITE3=OFF",
            "-DUSE_PNG=OFF",
            "-DUSE_ZLIB=OFF",
            "-DUSE_LIBSWSCALE=OFF",
            "-DUSE_EDITLINE=OFF",
            "-DUSE_ELF=OFF",
            "-DM_CORE_GBA=ON",
            "-DM_CORE_GB=ON",
        ] {
            flags.push(flag.to_owned());
        }
    } else {
        flags.push("-DBUILD_TESTING=OFF".to_owned());
    }
    flags
}

/// Configures `source_root` into `build_dir` with Ninja and parses `compile_commands.json`.
pub fn configure(source_root: &Path, build_dir: &Path, extra_flags: &[String]) -> Res<CmakeGraph> {
    configure_for(source_root, build_dir, extra_flags, false)
}

pub fn android_project(root: &Path) -> bool {
    root.join("src/android/app/src/main/jni/CMakeLists.txt").is_file()
        && is_azahar(root, &fs::read_to_string(root.join("CMakeLists.txt")).unwrap_or_default().to_lowercase())
}

pub fn arm64_target(arg: &str) -> bool {
    arg.starts_with("--target=aarch64-") && arg.contains("linux-android")
}

pub fn configure_for(source_root: &Path, build_dir: &Path, extra_flags: &[String], android: bool) -> Res<CmakeGraph> {
    let cmake_exe = cmake()?;
    let ninja_exe = ninja()?;
    let env = if android { std::env::vars_os().collect() } else { visual_studio_env()? };
    fs::create_dir_all(build_dir).map_err(|e| format!("{}: {e}", build_dir.display()))?;

    let mut args: Vec<OsString> = cmd![
        "-S", source_root,
        "-B", build_dir,
        "-G", "Ninja",
        format!("-DCMAKE_MAKE_PROGRAM={}", ninja_exe.to_string_lossy().replace('\\', "/")),
    ];
    let mut flags = default_flags_for(source_root);
    if android {
        let clang = crate::common::clang_pp()?;
        let ndk = clang.ancestors().find(|p| p.join("build/cmake/android.toolchain.cmake").is_file())
            .ok_or("Android ARM64 requires a complete Android NDK with a CMake toolchain.")?;
        args.extend(cmd![
            format!("-DCMAKE_TOOLCHAIN_FILE={}/build/cmake/android.toolchain.cmake", ndk.to_string_lossy().replace('\\', "/")),
            "-DANDROID_ABI=arm64-v8a", "-DANDROID_PLATFORM=android-29", "-DANDROID_ARM_NEON=ON",
            "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON", "-DCITRA_USE_PRECOMPILED_HEADERS=OFF",
            "-Wno-dev", "-Wno-deprecated",
        ]);
        flags.retain(|f| !f.starts_with("-DCMAKE_MSVC_"));
        for name in ["CUBEB", "OPENGL", "VULKAN"] {
            flags.retain(|f| f != &format!("-DENABLE_{name}=OFF"));
            flags.push(format!("-DENABLE_{name}=ON"));
        }
    } else {
        args.extend(cmd!["-DCMAKE_C_COMPILER=cl", "-DCMAKE_CXX_COMPILER=cl"]);
    }
    for flag in flags {
        args.push(flag.into());
    }
    for flag in extra_flags {
        args.push(flag.into());
    }

    let done = Program::new(&cmake_exe)
        .args(args)
        .folder(source_root)
        .only_env(env)
        .out(Out::Together)
        .at_most(Duration::from_secs(600))
        .run()
        .map_err(|e| match e {
            Problem::TooSlow => "CMake configure took more than 10 minutes.".to_owned(),
            Problem::NotFound(name) => format!("{name} was not found."),
            Problem::Other(err) => format!("CMake configure failed to start: {err}"),
        })?;
    let text = String::from_utf8_lossy(&done.out).replace("\r\n", "\n");
    if done.code != 0 {
        return Err(format!("CMake configure failed (exit {}):\n{}", done.code, tail(text.trim(), 1600)));
    }
    let cc = build_dir.join("compile_commands.json");
    if !cc.is_file() {
        return Err(format!("CMake finished without writing {}.", cc.display()));
    }
    parse_compile_commands(&cc, build_dir, source_root)
}

/// Splits a shell-style `command` string from `compile_commands.json` into argv tokens.
/// Preserves Windows backslashes inside paths while handling `\"` and double-quoted segments.
pub fn split_command_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    let mut started = false;
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some('"') if ch == '\\' => {
                if let Some(&next) = chars.peek() {
                    if next == '"' || next == '\\' {
                        cur.push(chars.next().unwrap());
                    } else {
                        cur.push('\\');
                    }
                } else {
                    cur.push('\\');
                }
            }
            Some(_) => cur.push(ch),
            // `/flag:\"C:/a\"`: a quote that belongs to the argument.
            None if ch == '\\' && chars.peek() == Some(&'"') => {
                cur.extend(chars.next());
                started = true;
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(ch);
                started = true;
            }
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn rel_slash(path: &Path, root: &Path) -> String {
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let (p, r) = (norm(path), norm(root));
    let (pl, rl) = (p.to_lowercase(), r.to_lowercase());
    let prefix = if rl.ends_with('/') { rl } else { format!("{rl}/") };
    if pl.starts_with(&prefix) {
        p[prefix.len()..].to_owned()
    } else {
        p
    }
}

fn resolve_include(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw.trim().trim_matches('"'));
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

/// Parses a `compile_commands.json` file into structured `CompileUnit` records.
pub fn parse_compile_commands(cc_path: &Path, build_dir: &Path, source_root: &Path) -> Res<CmakeGraph> {
    let text = fs::read_to_string(cc_path).map_err(|e| format!("{}: {e}", cc_path.display()))?;
    let rows: Vec<Value> = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", cc_path.display()))?;
    let mut units = Vec::with_capacity(rows.len());
    let mut active_lower = HashSet::new();

    for row in rows {
        let Some(raw_file) = row.get("file").and_then(Value::as_str) else { continue };
        let directory = row
            .get("directory")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| build_dir.to_path_buf());
        let args: Vec<String> = if let Some(list) = row.get("arguments").and_then(Value::as_array) {
            list.iter().filter_map(Value::as_str).map(str::to_owned).collect()
        } else if let Some(line) = row.get("command").and_then(Value::as_str) {
            split_command_line(line)
        } else {
            Vec::new()
        };
        let compiler = args.first().cloned().unwrap_or_default();
        let (mut defines, mut includes, mut std) = (Vec::new(), Vec::new(), None);
        let mut i = 1;
        while i < args.len() {
            let arg = &args[i];
            if let Some(val) = arg.strip_prefix("-D").or_else(|| arg.strip_prefix("/D")) {
                if val.is_empty() {
                    if let Some(next) = args.get(i + 1) {
                        defines.push(next.clone());
                        i += 1;
                    }
                } else {
                    defines.push(val.to_owned());
                }
            } else if let Some(val) = arg.strip_prefix("-I").or_else(|| arg.strip_prefix("/I")) {
                if val.is_empty() {
                    if let Some(next) = args.get(i + 1) {
                        includes.push(resolve_include(&directory, next));
                        i += 1;
                    }
                } else {
                    includes.push(resolve_include(&directory, val));
                }
            } else if matches!(arg.as_str(), "-isystem" | "/imsvc" | "-external:I" | "/external:I") {
                if let Some(next) = args.get(i + 1) {
                    includes.push(resolve_include(&directory, next));
                    i += 1;
                }
            } else if let Some(val) = arg.strip_prefix("-external:I").or_else(|| arg.strip_prefix("/external:I")) {
                if !val.is_empty() {
                    includes.push(resolve_include(&directory, val));
                }
            } else if let Some(val) = arg.strip_prefix("-std=").or_else(|| arg.strip_prefix("/std:")) {
                std = Some(val.to_owned());
            }
            i += 1;
        }
        let abs_file = resolve_include(&directory, raw_file);
        let rel = rel_slash(&abs_file, source_root);
        let ext = ending(Path::new(&rel));
        let is_cpp = CPP_EXTS.contains(&ext.as_str());
        active_lower.insert(rel.to_lowercase());
        units.push(CompileUnit {
            file: rel,
            directory,
            compiler,
            args,
            defines,
            includes,
            std,
            is_cpp,
        });
    }

    Ok(CmakeGraph {
        build_dir: build_dir.to_path_buf(),
        compile_commands: cc_path.to_path_buf(),
        units,
        active_lower,
    })
}

impl CmakeGraph {
    /// Batch callers look up each source repeatedly. Keep the first command for duplicate targets.
    pub fn by_source(&self) -> std::collections::HashMap<String, &CompileUnit> {
        let mut index = std::collections::HashMap::with_capacity(self.units.len());
        for unit in &self.units {
            index.entry(unit.file.to_lowercase()).or_insert(unit);
        }
        index
    }

    pub fn require_arm64(&self) -> Res<()> {
        if self.units.is_empty() || self.units.iter().any(|u| {
            !u.args.iter().any(|a| arm64_target(a)) || !u.args.iter().any(|a| a.starts_with("--sysroot="))
        }) {
            return Err("Expected Android ARM64 compile commands with an NDK sysroot.".into());
        }
        Ok(())
    }

    /// Counts how many active translation units are C vs C++ and inside vs outside third-party dirs.
    pub fn summary(&self) -> (usize, usize) {
        let cpp = self.units.iter().filter(|u| u.is_cpp).count();
        (self.units.len() - cpp, cpp)
    }

    pub fn is_active_source(&self, rel: &str) -> bool {
        self.active_lower.contains(&rel.replace('\\', "/").to_lowercase())
    }

    /// Finds the `CompileUnit` matching `file` (relative to `source_root` or absolute path).
    pub fn find_unit_for_file(&self, file: &Path, source_root: &Path) -> Option<&CompileUnit> {
        let rel = rel_slash(file, source_root).to_lowercase();
        let norm_abs = file.to_string_lossy().replace('\\', "/").to_lowercase();
        self.units.iter().find(|u| {
            let uf = u.file.to_lowercase();
            uf == rel || norm_abs.ends_with(&format!("/{uf}")) || uf.ends_with(&format!("/{rel}"))
        })
    }
}

/// Loads `compile_commands.json` from an explicit path or nearby ancestor directory and matches `source_file`.
pub fn load_unit_for_source(source_file: &Path, explicit_cc: Option<&Path>, source_root: Option<&Path>) -> Option<(PathBuf, CompileUnit)> {
    let cc = if let Some(p) = explicit_cc {
        p.is_file().then(|| p.to_path_buf())?
    } else {
        let mut found = None;
        for anc in source_file.ancestors().skip(1) {
            for cand in [anc.join("compile_commands.json"), anc.join("cmake-build/compile_commands.json"), anc.join("build/compile_commands.json")] {
                if cand.is_file() {
                    found = Some(cand);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        found?
    };
    let build_dir = cc.parent().unwrap_or(Path::new(".")).to_path_buf();
    let root = source_root
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            let parent = build_dir.parent().unwrap_or(&build_dir);
            if parent.join("CMakeLists.txt").is_file() { parent.to_path_buf() } else { source_file.parent().unwrap_or(parent).to_path_buf() }
        });
    let graph = parse_compile_commands(&cc, &build_dir, &root).ok()?;
    let unit = graph.find_unit_for_file(source_file, &root)?.clone();
    Some((cc, unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_msvc_and_clang_command_lines() {
        let line = r#""C:\Program Files\Microsoft Visual Studio\cl.exe" /DWIN32 /I"C:\src\include" -external:I"C:\ext\boost" /std:c++20 -c "C:\src\core\main.cpp""#;
        let parts = split_command_line(line);
        assert_eq!(parts[0], r"C:\Program Files\Microsoft Visual Studio\cl.exe");
        assert!(parts.contains(&"/DWIN32".to_owned()));
        assert!(parts.contains(&r"/IC:\src\include".to_owned()));
        assert!(parts.contains(&"/std:c++20".to_owned()));
        assert_eq!(parts.last().unwrap(), r"C:\src\core\main.cpp");
    }

    #[test]
    fn a_quote_in_an_argument_does_not_take_in_the_rest() {
        assert_eq!(split_command_line(r#"cl "C:\a b\cl.exe" /trim:\"C:/x\" -DA=1 "-DB=\"two words\"" C:\f.cpp"#),
            ["cl", r"C:\a b\cl.exe", r#"/trim:"C:/x""#, "-DA=1", r#"-DB="two words""#, r"C:\f.cpp"]);
    }

    #[test]
    fn parses_compile_commands_msvc_and_gnu() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let build = tmp.path().join("build");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&build).unwrap();
        let cc = build.join("compile_commands.json");
        let payload = serde_json::json!([
            {
                "directory": build.to_string_lossy(),
                "command": format!(r#"cl.exe /DFOO=1 /I"{}\inc" /external:I "{}\ext" /std:c++20 -c "{}\a.cpp""#, src.display(), src.display(), src.display()),
                "file": format!(r"{}\a.cpp", src.display())
            },
            {
                "directory": build.to_string_lossy(),
                "arguments": ["clang", "-DBAR", "-I", format!("{}/inc", src.display()), "-std=c11", format!("{}/b.c", src.display())],
                "file": format!("{}/b.c", src.display())
            }
        ]);
        fs::write(&cc, payload.to_string()).unwrap();
        let graph = parse_compile_commands(&cc, &build, &src).unwrap();
        assert_eq!(graph.units.len(), 2);
        assert_eq!(graph.summary(), (1, 1));
        assert!(graph.units[0].is_cpp);
        assert_eq!(graph.units[0].file, "a.cpp");
        assert_eq!(graph.units[0].std.as_deref(), Some("c++20"));
        assert_eq!(graph.units[0].defines, vec!["FOO=1"]);
        assert_eq!(graph.units[0].includes.len(), 2);
        assert!(!graph.units[1].is_cpp);
        assert_eq!(graph.units[1].file, "b.c");
        assert_eq!(graph.units[1].std.as_deref(), Some("c11"));
        assert!(graph.is_active_source("A.CPP"));
    }

    #[test]
    fn android_arm64_flags_and_first_command_survive() {
        let dir = tempfile::tempdir().unwrap();
        let cc = dir.path().join("compile_commands.json");
        let row = serde_json::json!({"file":"src/a.cpp", "arguments":["clang++",
            "--target=aarch64-none-linux-android29", "--sysroot=ndk/sysroot", "-DANDROID",
            "-DENABLE_VULKAN", "-std=c++20", "-march=armv8-a"]});
        fs::write(&cc, serde_json::json!([row, row]).to_string()).unwrap();
        let mut graph = parse_compile_commands(&cc, dir.path(), dir.path()).unwrap();
        graph.require_arm64().unwrap();
        let index = graph.by_source();
        assert!(std::ptr::eq(index["src/a.cpp"], &graph.units[0]));
        let flags = crate::listing::cpp_flags_from_unit(&graph.units[0], Path::new("unused"));
        for flag in &graph.units[0].args[1..] {
            assert!(flags.contains(&OsString::from(flag)));
        }
        assert!(!flags.iter().any(|f| f == "-D_WIN64" || f == "-isystem"));
        graph.units[0].args.clear();
        assert!(graph.require_arm64().is_err());
    }

    #[test]
    fn detects_azahar_and_mgba_default_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let az = tmp.path().join("azahar");
        fs::create_dir_all(az.join("externals/open_source_archives")).unwrap();
        fs::write(az.join("CMakeLists.txt"), "project(citra)\n").unwrap();
        assert!(!android_project(&az));
        let jni = az.join("src/android/app/src/main/jni");
        fs::create_dir_all(&jni).unwrap();
        fs::write(jni.join("CMakeLists.txt"), "").unwrap();
        assert!(android_project(&az));
        let az_flags = default_flags_for(&az);
        assert!(az_flags.contains(&"-DENABLE_VULKAN=OFF".to_owned()));
        assert!(az_flags.contains(&"-DENABLE_QT=OFF".to_owned()));
        assert!(az_flags.contains(&"-DCLANG_FORMAT=none".to_owned()));

        let mg = tmp.path().join("mgba");
        fs::create_dir_all(mg.join("src/gba")).unwrap();
        fs::write(mg.join("CMakeLists.txt"), "project(mGBA C)\n").unwrap();
        let mg_flags = default_flags_for(&mg);
        assert!(mg_flags.contains(&"-DBUILD_QT=OFF".to_owned()));
        assert!(mg_flags.contains(&"-DM_CORE_GBA=ON".to_owned()));
    }
}
