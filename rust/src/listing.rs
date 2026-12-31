//! Makes a C file ready for the compiler of this PC, and gets clang's listing of it.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant, SystemTime};

use memchr::memmem;
use regex::Regex;
use regex::bytes::Regex as Bytes;
use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::cmd;
use crate::common::{Res, any_text, tail, which};
use crate::leash::{Out, Problem, Program, output};

/// The original is built with GCC's rules for structs and bit fields, like the old consoles, Linux and Android. Windows' own rules pack them differently.
/// The last four: GCC only warns about these.
pub const TARGET: [&str; 13] = ["--target=x86_64-pc-windows-gnu", "-mno-ms-bitfields", "-fms-extensions", "-fms-compatibility", "-fms-compatibility-version=19.40", "-D_M_X64=100", "-D_M_AMD64=100", "-D_WIN64", "-fno-auto-import",
    "-Wno-error=incompatible-function-pointer-types", "-Wno-error=int-conversion", "-Wno-error=implicit-function-declaration", "-Wno-error=implicit-int"];

/// Default target/ABI flags for Windows C++ TUs matched against MSVC-compiled emulators (e.g. Azahar).
pub const CPP_TARGET: [&str; 7] = [
    "--target=x86_64-pc-windows-msvc",
    "-fms-extensions",
    "-fms-compatibility",
    "-fms-compatibility-version=19.40",
    "-D_M_X64=100",
    "-D_WIN64",
    "-D_CRT_USE_BUILTIN_OFFSETOF",
];

/// Compat defines allowing NDK Clang 18/19 to parse VS 18 / MSVC 14.51 C++20 STL headers.
pub const CPP_CLANG_STL_COMPAT: [&str; 4] = [
    "-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH",
    "-D__is_layout_compatible(A,B)=false",
    "-D__is_pointer_interconvertible_base_of(A,B)=false",
    "-D__builtin_verbose_trap(A,B)=__builtin_trap()",
];

/// Returns `CPP_TARGET` plus STL compatibility defines only when `clang_pp` is older than Clang 20.
pub fn cpp_target_flags(clang_pp: &Path) -> Vec<OsString> {
    let mut out: Vec<OsString> = CPP_TARGET.iter().map(Into::into).collect();
    let old = output(&cmd![clang_pp, "--version"], clang_pp.parent().unwrap_or(clang_pp), 15)
        .ok()
        .and_then(|d| {
            static VER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"clang version (\d+)\.").unwrap());
            VER.captures(&d.text)?.get(1)?.as_str().parse::<u32>().ok()
        })
        .is_some_and(|major| major < 20);
    if old {
        out.extend(CPP_CLANG_STL_COMPAT.iter().map(Into::into));
    }
    out
}

/// Converts a CMake `CompileUnit`'s flags (MSVC `cl` or GNU/Clang) into `clang++`-compatible syntax flags.
pub fn cpp_flags_from_unit(unit: &crate::cmake_graph::CompileUnit, clang_pp: &Path) -> Vec<OsString> {
    let android = unit.args.iter().any(|a| crate::cmake_graph::arm64_target(a));
    let mut out: Vec<OsString> = if android {
        unit.args.iter().filter(|a| ["--target=", "--sysroot=", "-march=", "-mcpu=", "-stdlib=", "-mabi="]
            .iter().any(|prefix| a.starts_with(prefix)) || matches!(a.as_str(), "-fPIC" | "-fno-rtti" | "-pthread"))
            .map(Into::into).collect()
    } else {
        cpp_target_flags(clang_pp)
    };
    out.push("-w".into());
    if let Some(std) = &unit.std {
        let std_clean = std.trim_start_matches("c++");
        let mapped = match std_clean {
            "latest" => "c++23".to_owned(),
            _ if std.starts_with("c++") || std.starts_with("gnu++") => std.clone(),
            _ => format!("c++{std_clean}"),
        };
        out.push(format!("-std={mapped}").into());
    } else {
        out.push("-std=c++20".into());
    }
    for def in &unit.defines {
        out.push(format!("-D{def}").into());
    }
    for inc in &unit.includes {
        out.push("-isystem".into());
        out.push(inc.as_os_str().to_owned());
    }
    let mut i = 0;
    while i < unit.args.len() {
        let arg = &unit.args[i];
        if matches!(arg.as_str(), "/EHsc" | "-fexceptions" | "/EHa") {
            if !out.iter().any(|x| x == "-fexceptions") {
                out.push("-fexceptions".into());
            }
        } else if arg == "-fno-exceptions" {
            out.push("-fno-exceptions".into());
        } else if matches!(arg.as_str(), "/FI" | "-include") {
            if let Some(next) = unit.args.get(i + 1) {
                out.push("-include".into());
                out.push(next.into());
                i += 1;
            }
        } else if let Some(h) = arg.strip_prefix("/FI")
            && !h.is_empty()
        {
            out.push("-include".into());
            out.push(h.into());
        }
        i += 1;
    }
    if android {
        return out;
    }
    for sys in crate::common::c_headers() {
        if sys.ends_with("ucrt") && let Some(kit) = sys.parent() {
            for name in ["shared", "um", "winrt"] {
                let include = kit.join(name);
                if include.is_dir() {
                    out.extend(cmd!["-isystem", include]);
                }
            }
        }
        out.push("-isystem".into());
        out.push(sys.into_os_string());
    }
    // Pre-include <string> for project headers that rely on transitive includes (e.g. logging/backend.h).
    out.push("-include".into());
    out.push("string".into());
    out
}

/// Runs `clang++ -fsyntax-only -Xclang -ast-dump=json` on a C++ source file, streaming out huge array initializers via `lean`.
pub fn dump_cpp_ast(clang_pp: &Path, flags: &[OsString], source: &Path, root: &Path) -> Res<Vec<u8>> {
    let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
    cpp_listing(clang_pp, flags, source, root, scratch.path())
}

pub(crate) fn cpp_listing(clang_pp: &Path, flags: &[OsString], source: &Path, root: &Path, scratch: &Path) -> Res<Vec<u8>> {
    let mut cmd = cmd![clang_pp, "-x", "c++"];
    cmd.extend_from_slice(flags);
    cmd.extend(cmd!["-fsyntax-only", "-Xclang", "-ast-dump=json", source]);
    listing_inner(&cmd, root, scratch, true)
}

/// Runs the program's own prepare step: a Python script, or any other program that takes the same arguments.
pub fn prepare_step(prepare: &str, given: &[OsString], folder: &Path) -> Res<()> {
    let mut cmd = if prepare.to_lowercase().ends_with(".py") {
        cmd![which("python").ok_or("Python is missing from PATH. The prepare step of this program needs it.")?, "-B", "-I", prepare]
    } else {
        cmd![prepare]
    };
    cmd.extend_from_slice(given);
    let p = output(&cmd, folder, 600)?;
    if p.code != 0 { Err(format!("The prepare step failed: {}", tail(p.text.trim(), 400))) } else { Ok(()) }
}

// Keep the GNU layout used by the comparison harness. Only select MSVC header
// branches when ordinary preprocessing failed on a header from this SDK.
fn sdk_retry(base: &[OsString], error: &str) -> Option<Vec<OsString>> {
    let (_, diagnostic) = error.split_once("fatal error: '")?;
    let (header, _) = diagnostic.split_once("' file not found")?;
    if !base.iter().any(|arg| arg == TARGET[0])
        || !Path::new(header).components().all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let kit = base.windows(2)
        .filter(|pair| pair[0] == "-isystem")
        .map(|pair| Path::new(&pair[1]))
        .find(|path| path.ends_with("ucrt"))?
        .parent()?;
    let dirs = [kit.join("um"), kit.join("shared")];
    if !dirs.iter().any(|dir| dir.join(header).is_file()) {
        return None;
    }
    let mut flags = Vec::new();
    for dir in dirs {
        flags.extend(cmd!["-isystem", dir]);
    }
    // Match TARGET's MS compatibility version. Omit the legacy COM headers,
    // which require MSVC-specific declarations unsupported in GNU C mode.
    // GNU C cannot link the UCRT inline printf helpers' function-local
    // option storage against the MSVC engine. Use the SDK's out-of-line ABI.
    for (name, value) in [("_MSC_VER", "1940"), ("WIN32_LEAN_AND_MEAN", "1"), ("_NO_CRT_STDIO_INLINE", "1")] {
        let define = format!("-D{name}");
        let undef = format!("-U{name}");
        if !base.iter().any(|arg| {
            let arg = arg.to_string_lossy();
            arg == undef || arg.split('=').next() == Some(define.as_str())
        }) {
            flags.push(format!("-D{name}={value}").into());
        }
    }
    Some(flags)
}

/// Expands the file's macros and lets the program's own prepare step, if there is one, fill in graphics and text.
pub fn ready(base: &[OsString], source: &Path, out: &Path, root: &Path, prepare: &str) -> Res<()> {
    let mut raw = out.with_extension("raw.i");
    let preprocess = |flags: &[OsString]| output(&[base, flags, &cmd!["-E", source, "-o", &raw]].concat(), root, 120);
    let mut p = preprocess(&[])?;
    let mut legacy_stdio = false;
    if p.code != 0 && let Some(flags) = sdk_retry(base, &p.errors()) {
        legacy_stdio = flags.iter().any(|x| x == "-D_NO_CRT_STDIO_INLINE=1");
        p = preprocess(&flags)?;
    }
    if p.code != 0 {
        return Err(p.errors());
    }
    if !prepare.is_empty() {
        prepare_step(prepare, &cmd![raw, out], root)?;
        raw = out.into();
    }
    let mut code = no_machine_code(&any_text(&raw)?);
    if legacy_stdio {
        code.push_str("\n#pragma comment(lib, \"legacy_stdio_definitions.lib\")\n");
    }
    std::fs::write(out, code).map_err(|e| format!("{}: {e}", out.display()))
}

/// Assembly of the old processor cannot be compiled for this PC. A stop takes its place; functions with assembly are not compared anyway.
pub fn no_machine_code(text: &str) -> String {
    static ASM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:asm|__asm__|__asm)\b(?:\s*(?:volatile|__volatile__|__volatile|inline|goto)\b)*\s*\(").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w*\]]\s*\z").unwrap());
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(else|do)\s*\z").unwrap());
    let (raw, mut out, mut at) = (text.as_bytes(), String::with_capacity(text.len()), 0);
    for m in ASM.find_iter(text) {
        if m.start() < at {
            continue;
        }
        let (mut depth, mut k, mut quote) = (1, m.end(), false);
        while depth > 0 && k < raw.len() {
            match raw[k] {
                b'\\' => k += 1,
                b'"' => quote = !quote,
                b'(' if !quote => depth += 1,
                b')' if !quote => depth -= 1,
                _ => {}
            }
            k += 1;
        }
        while k < raw.len() && !text.is_char_boundary(k) {
            k += 1;
        }
        let k = k.min(raw.len());
        let before = tail(&text[..m.start()], 80);
        out += &text[at..m.start()];
        if !(NAME.is_match(before) && !WORD.is_match(before)) { // after a name it only says which register or symbol to use
            out += "__asm__(\"int3\")";
        }
        out.extend(std::iter::repeat_n('\n', memchr::memchr_iter(b'\n', &raw[m.start()..k]).count()));
        at = k;
    }
    out + &text[at..]
}

pub fn explain(error: &str) -> String {
    static SIZES: LazyLock<Regex> = LazyLock::new(|| Regex::new("negative size|static assertion failed|static_assert").unwrap());
    let more = "\nThis is a size check of the original that fails because pointers have 64 bits on Android. Do not remove it: make the room bigger where the original sets it (in the copy of the source).";
    format!("{error}{}", if SIZES.is_match(error) { more } else { "" })
}

// ---- Without the values of long tables ----

/// Bytes of clang's listing. The values of a longer table are left out.
pub const LONG_TABLE: usize = 10_000;
const PLACES: [&str; 4] = [r#""file": "#, r#""line": "#, r#""presumedFile": "#, r#""presumedLine": "#];
type Last = BTreeMap<usize, Vec<u8>>;

/// Clang names a file or a line only when it changes. A piece that is left out leaves its last ones behind, or everything after it would seem to be somewhere else.
fn last_places(cut: &[u8], said: &mut Last) {
    for (i, key) in PLACES.iter().enumerate() {
        let mut at = memmem::rfind(cut, key.as_bytes());
        while let Some(x) = at.filter(|x| i == 0 && cut[x.saturating_sub(80)..*x].trim_ascii_end().ends_with(b"\"includedFrom\": {")) {
            at = memmem::rfind(&cut[..x], key.as_bytes());
        }
        if let Some(x) = at {
            let line = &cut[x..x + memchr::memchr(b'\n', &cut[x..]).unwrap_or(cut.len() - x)];
            let mut line = line.trim_ascii_end();
            while let Some(shorter) = line.strip_suffix(b",") {
                line = shorter;
            }
            said.insert(i, line.into());
        }
    }
}

fn stand_in(said: &Last) -> Vec<u8> {
    let mut out = br#"{"id": "0x0", "kind": "LeftOut", "loc": {"offset": 0, "#.to_vec();
    said.values().for_each(|x| { out.extend_from_slice(x); out.extend_from_slice(b", "); });
    out.extend_from_slice(br#""tokLen": 0}}"#);
    out
}

/// Where the calculation behind the width of a bit field begins, from `from` on, and how far in its lines stand:
/// a constant expression with its result and, right after that, what it was made from.
fn width(part: &[u8], from: usize) -> Option<(usize, Vec<u8>)> {
    const KIND: &[u8] = br#""kind": "ConstantExpr","#;
    let mut at = from;
    while let Some(k) = memmem::find(&part[at..], KIND) {
        let k = at + k;
        at = k + 1;
        let spaces = part[from..k].iter().rev().take_while(|c| **c == b' ').count();
        if spaces == 0 || k - spaces <= from || part[k - spaces - 1] != b'\n' {
            continue;
        }
        let indent = &part[k - spaces - 1..k]; // with the end of the line before it
        let mut v = k + KIND.len();
        while let Some(x) = memmem::find(&part[v..], &[indent, br#""value": ""#].concat()) {
            v += x + indent.len() + 10;
            let rest = part[v..].strip_prefix(b"-").unwrap_or(&part[v..]);
            let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            let Some(rest) = rest[digits..].strip_prefix(b"\",").filter(|_| digits > 0) else { continue };
            let rest = rest.strip_prefix(b"\r").unwrap_or(rest);
            if let Some(rest) = rest.strip_prefix(indent).and_then(|r| r.strip_prefix(br#""inner": ["#)) {
                return Some((part.len() - rest.len(), indent.into()));
            }
        }
    }
    None
}

/// A struct without the calculations behind the widths of its bit fields: the result is in the line before.
fn widths(part: &[u8], out: &mut Vec<u8>) {
    let mut at = 0;
    while let Some((begins, indent)) = width(part, at) {
        let Some(end) = memmem::find(&part[begins..], &[&indent, &b"]"[..]].concat()).map(|x| begins + x) else { break };
        let mut said = Last::new();
        last_places(&part[begins..end + 1], &mut said);
        out.extend_from_slice(&part[at..begins]);
        out.extend(stand_in(&said));
        at = end;
    }
    out.extend_from_slice(&part[at..]);
}

fn has(text: &[u8], what: &str) -> bool {
    memmem::find(text, what.as_bytes()).is_some()
}

/// Where the values of this declaration begin, when it is a long table.
fn table(whole: &[u8], long: usize) -> Option<usize> {
    static LENGTH: LazyLock<Bytes> = LazyLock::new(|| Bytes::new(r#""qualType": "[^"{}]*\[(\d+)\]""#).unwrap());
    static TYPE: LazyLock<Bytes> = LazyLock::new(|| Bytes::new(r#"\n      "type": \{\s*"(?:desugaredQualType": "[^"]*",\s*")?qualType": "([^"]*)""#).unwrap());
    static ONE: LazyLock<Bytes> = LazyLock::new(|| Bytes::new(r"\A(?:(?:static|const|volatile|unsigned|signed|struct) )*\w+\z").unwrap());
    let head = &whole[..whole.len().min(8000)];
    let small = whole.len() < 40 * long;
    if small && LENGTH.captures(head).is_some_and(|m| std::str::from_utf8(&m[1]).is_ok_and(|n| n.parse::<u64>().is_ok_and(|n| n <= 40)) && !has(&m[0], "struct ")) { // a short table of functions: which ones they are matters
        return None;
    }
    if small && TYPE.captures(head).is_some_and(|m| !m[1].contains(&b'[') && ONE.is_match(&m[1])) { // one number: how long a table is, for example. Or one struct: it can name functions
        return None;
    }
    let inner = "\n      \"inner\": [";
    (has(&head[..head.len().min(400)], "\n      \"kind\": \"VarDecl\"") && has(head, "\n      \"init\": \"")).then(|| memmem::find(head, inner.as_bytes()).map(|x| x + inner.len()))?
}

/// Clang's listing, while clang writes it, without the values of long tables. Nothing here reads those: tables.rs carries them over from the compiled program.
/// They can be most of it. One file with the statistics of a game's creatures gave 4.8 GB, which took all the memory; 0.1 GB is left of it.
pub fn lean(block: impl FnMut() -> Res<Option<Vec<u8>>>, long: usize) -> Res<Vec<u8>> {
    lean_inner(block, long, false)
}

// Clang pretty-prints deeply nested templates. Discard indentation only after
// table detection, which relies on the original newlines and column offsets.
fn append_json(out: &mut Vec<u8>, part: &[u8], compact: bool) {
    if !compact {
        out.extend_from_slice(part);
        return;
    }
    let mut start = 0;
    for end in memchr::memchr_iter(b'\n', part) {
        out.extend_from_slice(part[start..=end].trim_ascii_start());
        start = end + 1;
    }
    out.extend_from_slice(part[start..].trim_ascii_start());
}

#[test]
fn compact_listing_preserves_strings_and_structure() {
    let json = b"{\n    \"inner\": [\n    {\n      \"name\": \"  a  b  \"\n    }\n  ]\n}";
    let mut chunks = json.chunks(7).map(|s| s.to_vec());
    let compact = lean_inner(|| Ok(chunks.next()), 5000, true).unwrap();
    assert!(compact.len() < json.len());
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&compact).unwrap(),
        serde_json::from_slice::<serde_json::Value>(json).unwrap());
}

fn lean_inner(mut block: impl FnMut() -> Res<Option<Vec<u8>>>, long: usize, compact: bool) -> Res<Vec<u8>> {
    let (mut buf, mut out): (Vec<u8>, Vec<u8>) = Default::default();
    let (mut at, mut seen) = (0, 0); // where the declaration that is being read begins, and how far it was searched
    let mut said: Option<Last> = None; // inside a table
    while let Some(more) = block()? {
        buf.drain(..at);
        buf.extend(more);
        (seen, at) = (seen - at, 0);
        loop {
            if let Some(places) = &mut said {
                let end = memmem::find(&buf[seen..], b"\n      ]").map(|x| seen + x);
                let stop = end.or_else(|| { // a line and the one before it must stay together
                    let mut stop = at + memchr::memrchr(b'\n', &buf[at..buf.len().saturating_sub(500).max(at)])?;
                    while stop > at && buf[stop - 1] == b'{' { // the name of a file belongs to the line before it
                        stop = at + memchr::memrchr(b'\n', &buf[at..stop])?;
                    }
                    Some(stop)
                }).filter(|s| *s > at);
                if let Some(stop) = stop {
                    last_places(&buf[at..stop + 1], places);
                    at = stop;
                }
                seen = at.max(buf.len().saturating_sub(20));
                let Some(end) = end else { break };
                out.extend(stand_in(places));
                (said, at, seen) = (None, end, end);
            }
            let from = seen.max(at + 1).min(buf.len());
            let next = memmem::find(&buf[from..], b"\n    {").map(|x| from + x);
            let z = next.unwrap_or(buf.len());
            if z - at > long && let Some(begins) = table(&buf[at..z], long) {
                let begins = at + begins;
                append_json(&mut out, &buf[at..begins], compact);
                (said, at, seen) = (Some(Last::new()), begins, begins);
                continue;
            }
            if next.is_none() {
                seen = (at + 1).max(buf.len().saturating_sub(20));
                break;
            }
            let part = &buf[at..z];
            if part.len() > long && has(&part[..400], "\n      \"kind\": \"RecordDecl\"") { widths(part, &mut out) } else { append_json(&mut out, part, compact) }
            (at, seen) = (z, z);
        }
    }
    append_json(&mut out, &buf[at..], compact);
    Ok(out)
}

/// What clang knows about a file. Clang writes it into a file, several times faster than into a pipe, and it is read at the same time.
pub fn listing(cmd: &[OsString], root: &Path, work: &Path) -> Res<Vec<u8>> {
    listing_inner(cmd, root, work, false)
}

fn listing_inner(cmd: &[OsString], root: &Path, work: &Path, compact: bool) -> Res<Vec<u8>> {
    let (file, errors, ended) = (work.join("ast.json"), work.join("listing.txt"), AtomicBool::new(false));
    let failed = |e: std::io::Error| format!("{}: {e}", file.display());
    let (out, err) = (std::fs::File::create(&file).map_err(failed)?, std::fs::File::create(&errors).map_err(failed)?);
    let mut reader = std::fs::File::open(&file).map_err(failed)?;
    let (done, text) = std::thread::scope(|s| {
        let clang = s.spawn(|| {
            let done = Program::new(&cmd[0]).args(&cmd[1..]).folder(root).out(Out::Files(out, err)).at_most(Duration::from_secs(180)).run();
            ended.store(true, SeqCst);
            done
        });
        let text = lean_inner(|| loop {
            let over = ended.load(SeqCst); // asked before reading: what was written until then is there now
            let mut block = Vec::with_capacity(1 << 22);
            (&mut reader).take(1 << 22).read_to_end(&mut block).map_err(failed)?;
            match (block.is_empty(), over) {
                (false, _) => return Ok(Some(block)),
                (_, true) => return Ok(None),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }, LONG_TABLE, compact);
        (clang.join().unwrap(), text)
    });
    drop(reader);
    let _ = std::fs::remove_file(&file);
    let done = done.map_err(|e| match e { Problem::TooSlow => "The compiler took more than 180 seconds to list this file.".to_owned(), e => format!("The compiler did not start: {e}") })?;
    if done.code != 0 {
        return Err(explain(&any_text(&errors)?.lines().filter(|x| x.contains("error")).take(4).collect::<Vec<_>>().join("\n")));
    }
    text
}

/// Bytes of listings that stay on disk, for all projects together.
const KEPT: u64 = 3 << 30;

/// The listing of this file, from disk when exactly the same text was read before with the same compiler and options. A big file has many cards,
/// and reading it takes half of the time of each.
pub fn kept_listing(cmd: &[OsString], source: &Path, root: &Path, work: &Path) -> Res<Vec<u8>> {
    let clang = std::fs::metadata(&cmd[0]).map_err(|e| format!("{}: {e}", cmd[0].display()))?;
    let mut sum = Sha256::new();
    sum.update(include_bytes!("listing.rs")); // another version of this file may keep other parts of a listing
    sum.update(format!("{} {:?} {}", clang.len(), clang.modified().ok(), root.display()));
    for x in cmd {
        sum.update(b"\0");
        sum.update(if Path::new(x) == source { "SOURCE".into() } else { x.to_string_lossy() }.as_bytes());
    }
    sum.update(std::fs::read(source).map_err(|e| format!("{}: {e}", source.display()))?);
    let folder = std::env::temp_dir().join("rom2rust-listings");
    let file = folder.join(hex(&sum.finalize()));
    let _ = std::fs::create_dir_all(&folder); // no room, or somebody clears the folder: it only costs time
    let _busy = Busy::take(&file);
    if let Ok(kept) = std::fs::read(&file) {
        let _ = std::fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(SystemTime::now()));
        if kept.len() > 64 && hex(&Sha256::digest(&kept[64..])).as_bytes() == &kept[..64] {
            return Ok(kept[64..].into());
        }
    }
    let text = listing(cmd, root, work)?;
    let half = file.with_extension(std::process::id().to_string());
    let _ = std::fs::File::create(&half).and_then(|mut f| { f.write_all(hex(&Sha256::digest(&text)).as_bytes())?; f.write_all(&text) }).and_then(|()| std::fs::rename(&half, &file));
    let mut all: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(&folder).into_iter().flatten().flatten().filter(|e| e.path().extension().is_none())
        .filter_map(|e| e.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len(), e.path())))).collect();
    all.sort_by_key(|x| std::cmp::Reverse(x.0));
    let mut room = KEPT;
    for (_, size, old) in all {
        match room.checked_sub(size) { Some(left) => room = left, None => { room = 0; let _ = std::fs::remove_file(old); } }
    }
    Ok(text)
}

/// Says to other processes that this one is reading a file. They wait for the listing.
struct Busy(Option<PathBuf>);

impl Busy {
    fn take(file: &Path) -> Busy {
        let (mark, mut until) = (file.with_extension("busy"), Instant::now() + Duration::from_secs(200));
        while !file.is_file() {
            match std::fs::File::create_new(&mark) {
                Ok(_) => return Busy(Some(mark)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let old = std::fs::metadata(&mark).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t.as_secs() > 200);
                    if old || Instant::now() > until {
                        let _ = std::fs::remove_file(&mark);
                        until = Instant::now() + Duration::from_secs(200);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => return Busy(None),
            }
        }
        Busy(None)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(mark) = &self.0 {
            let _ = std::fs::remove_file(mark);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sdk_retry_requires_a_missing_sdk_header_and_c_target() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path();
        std::fs::create_dir(kit.join("shared")).unwrap();
        std::fs::write(kit.join("shared/example.h"), "").unwrap();
        let error = "fatal error: 'example.h' file not found";
        let mut base = cmd!["clang", "-isystem", kit.join("ucrt"), "-D_MSC_VER=1930"];
        assert!(sdk_retry(&base, error).is_none());
        base.push(TARGET[0].into());
        assert!(sdk_retry(&base, "fatal error: 'other.h' file not found").is_none());
        assert!(sdk_retry(&base, "syntax error").is_none());
        let flags = sdk_retry(&base, error).unwrap();
        assert!(!flags.iter().any(|arg| arg.to_string_lossy().contains("_MSC_VER")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_sdk_c_source() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("socket.c");
        let out = root.join("socket.i");
        let mut base = cmd![crate::common::clang().unwrap()];
        base.extend(TARGET.iter().map(OsString::from));
        base.extend(crate::common::c_flags(root, &[]));
        std::fs::write(&source, "#include <winsock2.h>\n#ifndef _MSC_VER\n#include <strings.h>\n#endif\nSOCKET sock;\n").unwrap();
        ready(&base, &source, &out, root, "").unwrap();
        let result = output(&[base, cmd!["-fsyntax-only", out]].concat(), root, 30).unwrap();
        assert_eq!(result.code, 0, "{}", result.errors());
    }

    #[test]
    fn assembly_of_the_old_processor_is_taken_out() {
        assert_eq!(super::no_machine_code("int a(void) { asm volatile(\"mov r0, #1 @ )\\n\" : : \"r\"(1)); return 1; }\nextern int b asm(\"other\");\nint asmus(void);"),
            "int a(void) { __asm__(\"int3\"); return 1; }\nextern int b ;\nint asmus(void);");
    }

    #[test]
    fn errors_are_shown() {
        let t = tempfile::tempdir().unwrap();
        let bad = t.path().join("bad.c");
        std::fs::write(&bad, "int f(void) { return nothing; }\n").unwrap();
        let clang = crate::common::clang().unwrap();
        let said = super::listing(&crate::cmd![&clang, "-fsyntax-only", "-Xclang", "-ast-dump=json", &bad], t.path(), t.path()).unwrap_err();
        assert!(said.contains("undeclared identifier 'nothing'"), "{said}");
    }
}
