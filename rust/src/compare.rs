//! Compiles the original C of a card together with the comparison engine, and finds out which functions random inputs can compare.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use indexmap::{IndexMap, IndexSet};
use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::ast::{N, Node, walk, walk_all};
use crate::common::{Res, any_text, ending, file_name, head, stem, write_plain};
use crate::leash::{self, Out, Problem, Program, output};
use crate::source::{Fit, Fixed, Source, bare, re};
use crate::types::{Layout, Shape, T, Types, flat, plain_name};
use crate::wording::{Asked, Code, is_name, plain_code, slashed};
use crate::{cmd, real, sources};

pub const CASES: usize = 3000;
/// Raise this when a comparison made before must be made again.
pub const KIT: u32 = 35;
/// Raise this when the stubs tell more than before: what the local models could not do gets another turn.
pub const ASK: u32 = 39;
/// A chip behind a port answers something else at every read, so plain memory is no test. Every access stops the program for a moment.
const DEVICES: [&str; 1] = ["CART_PORT"];
const DEVICE_CASES: usize = 400;
/// Inputs the original must accept before a comparison means anything.
pub const ENOUGH: i64 = 60;
/// Of the processor's time, so that a busy PC gives the same answers.
const PROBE_SECONDS: u64 = 30;

// ---- What a function takes and gives back ----

#[derive(Clone, Debug)]
pub struct Sig<'a> {
    /// Name, type, and the type as C writes it.
    pub takes: Vec<(&'a str, T<'a>, &'a str)>,
    pub back: T<'a>,
    pub said: &'a str,
}

/// What a function with this type gives back: `u32 (*(void))(int)` is a function that gives a pointer to a function, `u32 (*)(int)`.
pub fn gives(text: &str) -> Fit<String> {
    re!(POINTER, r"\A[^()]*\(\*");
    let first = text.find('(').ok_or_else(|| format!("the type {text}"))?;
    if !POINTER.is_match(text) {
        return Ok(text[..first].trim().into());
    }
    let at = first + 1 + text[first + 1..].bytes().take_while(|c| matches!(c, b'*' | b' ')).count();
    let mut depth = 0;
    for (i, c) in text[at..].char_indices() { // its own arguments
        depth += (c == '(') as i32 - (c == ')') as i32;
        if depth == 0 {
            return Ok(format!("{}{}", &text[..at], &text[at + i + c.len_utf8()..]).trim().into());
        }
    }
    Err(format!("the type {text}"))
}

/// Whether this is a function, with its code, that takes any number of arguments.
pub fn any_number(node: N) -> bool {
    node.variadic && node.inner().iter().any(|x| x.kind == "CompoundStmt")
}

/// `more`: the types of all arguments of one call, for a function that takes any number of them.
pub fn signature<'a>(types: &mut Types<'a>, src: &mut Source<'a>, node: N<'a>, more: &[String]) -> Fit<Sig<'a>> {
    let mut takes = vec![];
    for (i, p) in node.inner().iter().filter(|x| x.kind == "ParmVarDecl").enumerate() {
        let t = types.resolve(src, p.qual)?;
        takes.push((if p.name().is_empty() { src.arena.alloc_str(&format!("arg{i}")) } else { p.name() }, t, p.qual));
    }
    if node.variadic && !takes.last().is_some_and(|p| matches!(&p.1, T::Ptr(to, _) if **to == T::Int(1, true))) {
        return Err("a changing number of arguments without a format text".into());
    }
    for (i, k) in more.iter().skip(takes.len()).enumerate() {
        let t = types.resolve(src, k)?;
        takes.push((src.arena.alloc_str(&format!("more{}", i + 1)), t, src.arena.alloc_str(k)));
    }
    if any_number(node) { // the function itself, not a call of it: where the other arguments stand, 8 bytes for each
        takes.push(("rom2rust_more", T::Ptr(T::Int(1, true).into(), false), "char *"));
    }
    let said: &'a str = src.arena.alloc_str(&gives(node.qual)?);
    let back = types.resolve(src, said)?;
    if matches!(back, T::Arr(..) | T::Opaque(_)) || takes.iter().any(|x| matches!(x.1, T::Void | T::Opaque(_))) {
        return Err(format!("the type {said}"));
    }
    Ok(Sig { takes, back, said })
}

/// Makes the types of all arguments known to the engine.
fn describe<'a>(types: &mut Types<'a>, sig: &Sig<'a>) -> Fit<()> {
    sig.takes.iter().try_for_each(|x| types.desc(flat(&x.1).0).map(|_| ()))
}

/// A parameter's type as C passes it: a table arrives as a pointer.
fn param(text: &str) -> String {
    re!(TABLE, r"\[\d*\]");
    if text.contains("(*") { text.into() } else { TABLE.replace(text, "*").into_owned() }
}

fn plain(text: &str) -> String {
    re!(CONST, r"\bconst\b");
    if text.contains('*') { text.into() } else { CONST.replace_all(text, "").trim().into() }
}

/// A list whose length this file does not know. `u16 (*)[][32]` is one pointer, not a list of them.
pub fn unsized_(text: &str) -> bool {
    re!(POINTER, r"\(\*(?: ?const)?\)(?:\[\d*\])+");
    POINTER.replace_all(text, "").contains("[]")
}

/// The arguments of `(int, int (*)(int, char))`, where one is a function itself.
pub fn apart(takes: &str) -> Vec<String> {
    let (mut parts, mut deep) = (vec![String::new()], 0);
    for ch in takes.chars() {
        deep += (ch == '(') as i32 - (ch == ')') as i32;
        if ch == ',' && deep == 0 { parts.push(String::new()) } else { parts.last_mut().unwrap().push(ch) }
    }
    parts
}

/// Functions that return `void *`, and the kind of struct that these callers use the answer as: `struct Menu *menu = GetPart(3);`.
/// -> {function: {None: type}}, or {function: {"3": type, "PART_LIST": type}} when that depends on a fixed first argument.
fn taken_for<'a>(src: &mut Source<'a>, names: &IndexSet<&'a str>, types: &mut Types<'a>) -> HashMap<&'a str, IndexMap<Option<&'a str>, T<'a>>> {
    let mut found: IndexMap<&str, IndexMap<&str, IndexSet<Option<T>>>> = IndexMap::new();
    for name in names {
        for x in walk_all(src.bodies[name].inner()) {
            if !matches!(x.kind, "ImplicitCastExpr" | "CStyleCastExpr") || x.cast != "BitCast" || x.inner().is_empty() {
                continue;
            }
            let y = bare(x.inner()[0]);
            if y.kind != "CallExpr" || !matches!(y.qual, "void *" | "const void *") {
                continue;
            }
            let to = walk(y.inner()[0]).filter(|z| z.kind == "DeclRefExpr").find_map(|z| z.refers()?.name).unwrap_or("");
            let t = types.resolve(src, x.qual).ok().filter(|t| matches!(t, T::Ptr(to, _) if matches!(**to, T::Rec(_))));
            let mut key = "";
            if let Some(first) = y.inner().get(1) {
                let mut first = *first;
                while matches!(first.kind, "ParenExpr" | "ImplicitCastExpr" | "ConstantExpr") && !first.inner().is_empty() {
                    first = first.inner()[0];
                }
                key = if first.kind == "IntegerLiteral" { first.value.unwrap_or("") } else { first.refers().filter(|r| r.kind == "EnumConstantDecl").map_or("", |r| r.name()) };
            }
            found.entry(to).or_default().entry(key).or_default().insert(t);
        }
    }
    let mut out = HashMap::new();
    for (f, by) in found {
        let every: IndexSet<&Option<T>> = by.values().flatten().collect();
        if every.len() == 1 && let Some(t) = every[0] {
            out.insert(f, IndexMap::from([(None, t.clone())]));
            continue;
        }
        let each: IndexMap<Option<&str>, T> = by.iter().filter(|(k, t)| !k.is_empty() && t.len() == 1).filter_map(|(k, t)| Some((Some(*k), t[0].clone()?))).collect();
        if !each.is_empty() {
            out.insert(f, each);
        }
    }
    out
}

// ---- What WORK_FOLDER/inputs says ----

/// `IDLE(FindBonus)`: the options of the program switch off all that this function does. It is still compared.
static IDLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^IDLE\((\w+)\)[ \t]*$").unwrap());
static ANSWER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?ms)^ANSWER\((\w+)\)\s*(\{[^\n]*\}[ \t]*$|\{.*?^\})").unwrap());

/// inputs/usual.c is for all cards.
pub fn usual(inputs: &str) -> Option<PathBuf> {
    Path::new(inputs).ancestors().skip(1).find(|x| x.file_name().is_some_and(|n| n == "inputs")).map(|x| x.join("usual.c"))
}

fn rules(inputs: &str) -> Res<String> {
    if !inputs.is_empty() && Path::new(inputs).is_file() { any_text(Path::new(inputs)) } else { Ok(String::new()) }
}

fn ends(m: &Captures) -> String {
    "\n".repeat(m[0].matches('\n').count())
}

/// Valid inputs for these functions, given with the globals they use: the C text, and the functions it is for.
/// `USUAL(gCount) { gCount = 1 + rom2rust_below(4); }` in inputs/usual.c is for every function that uses gCount, in all cards.
/// `real`: values from the real game, which come first (real.rs).
pub fn shapes(inputs: &str, names: &IndexMap<String, HashSet<String>>, real: (String, HashSet<String>)) -> Res<(String, HashSet<String>)> {
    re!(USUAL, r"(?ms)^USUAL\((\w+)\)\s*(\{[^\n]*\}[ \t]*$|\{.*?^\})");
    re!(OWN, r"(?m)^INPUT\((\w+)\)");
    re!(INPUT, r"(?ms)^INPUT\(([\w*]+)\)\s*(?:\{[^\n]*\}[ \t]*$|\{.*?^\})");
    re!(COMMENT, r"//[^\n]*");
    re!(ROWS, r"\s*\n\s*");
    if inputs.is_empty() {
        return Ok(Default::default());
    }
    let mut always: IndexMap<String, String> = IndexMap::new();
    if let Some(usual) = usual(inputs).filter(|x| x.is_file()) {
        always = USUAL.captures_iter(&any_text(&usual)?).map(|m| (m[1].to_owned(), m[2].to_owned())).collect();
        always.retain(|g, _| names.values().any(|used| used.contains(g)));
    }
    let text = ANSWER.replace_all(&rules(inputs)?, ends).into_owned();
    let text = IDLE.replace_all(&text, "").into_owned();
    let whole: HashSet<String> = OWN.captures_iter(&text).map(|m| m[1].to_owned()).collect();
    let mut given: HashSet<String> = HashSet::new();
    let text = INPUT.replace_all(&text, |m: &Captures| {
        let body = &m[0][m[0].find(')').unwrap() + 1..];
        if m[1].contains('*') { // INPUT(Step_*) is for every function with such a name that has no rule of its own
            let like = Regex::new(&format!(r"\A{}\z", m[1].replace('*', r"\w*"))).unwrap();
            let own: Vec<&String> = names.keys().filter(|n| !whole.contains(*n) && !given.contains(*n) && like.is_match(n)).collect();
            let body = COMMENT.replace_all(body, "").into_owned();
            let one = ROWS.replace_all(&body, " ");
            let out = own.iter().map(|n| format!("static void rom2rust_given_{n}(A_{n} *a){one}")).collect::<Vec<_>>().join(" ") + &ends(m);
            given.extend(own.into_iter().cloned().collect::<Vec<_>>());
            out
        } else if names.contains_key(&m[1]) {
            given.insert(m[1].to_owned());
            format!("static void rom2rust_given_{0}(A_{0} *a){body}", &m[1])
        } else {
            ends(m)
        }
    }).into_owned();
    let mut found = given.clone();
    found.extend(names.iter().filter(|(_, used)| always.keys().any(|g| used.contains(g))).map(|x| x.0.clone()));
    found.extend(real.1.iter().cloned());
    let mut out: String = always.iter().map(|(g, body)| format!("static void rom2rust_usual_{g}(void) {body}\n")).collect();
    out += &format!("#line 1 \"{}\"\n{text}\n#line 1 \"real.c\"\n{}", file_name(Path::new(inputs)), real.0);
    for f in found.iter().collect::<BTreeSet<_>>() {
        let first = if real.1.contains(f) { format!("rom2rust_real_{f}(); ") } else { String::new() };
        let some = always.keys().filter(|g| names[f].contains(*g)).map(|g| format!("rom2rust_usual_{g}();")).collect::<Vec<_>>().join(" ");
        out += &format!("INPUT({f}) {{ {first}{some}{} }}\n", if given.contains(f) { format!(" rom2rust_given_{f}(a);") } else { String::new() });
    }
    Ok((out, found))
}

/// The answers of functions outside a card: `ANSWER(FindEnd) { *r = p0 + 3; }`. For the C file of the card, or in usual.c for all.
fn answers(inputs: &str) -> Res<HashMap<String, String>> {
    let mut out = HashMap::new();
    if inputs.is_empty() {
        return Ok(out);
    }
    for file in [usual(inputs), Some(inputs.into())].into_iter().flatten().filter(|x| x.is_file()) {
        let text = any_text(&file)?;
        for m in ANSWER.captures_iter(&text) {
            let line = text[..m.get(2).unwrap().start()].matches('\n').count() + 1;
            out.insert(m[1].to_owned(), format!("\n#line {line} \"{}\"\n{}", file_name(&file), &m[2]));
        }
    }
    Ok(out)
}

// ---- Compiling and linking ----

/// The compiler's own headers plus the Windows ones, for the engine only.
pub fn windows(flags: &[String]) -> Vec<OsString> {
    let mut out = vec![];
    for x in flags.iter().filter(|x| x.contains("Windows Kits") || x.contains("Visual Studio")) {
        out.extend(cmd!["-isystem", x]);
        if let Some(kit) = x.strip_suffix("ucrt") {
            out.extend(cmd!["-isystem", format!("{kit}um"), "-isystem", format!("{kit}shared")]);
        }
    }
    out
}

/// Visual Studio's linker with its library folders. A plain `link` can be a different program.
pub fn linker(flags: &[String]) -> Res<Vec<OsString>> {
    let find = |end: &str, name: &str| flags.iter().find(|x| x.ends_with(end) && x.contains(name)).map(PathBuf::from).ok_or("Visual Studio's C++ tools or the Windows SDK are missing.");
    let (msvc, ucrt) = (find("include", "MSVC")?, find("ucrt", "Windows Kits")?);
    let msvc = msvc.parent().unwrap_or(&msvc);
    let version = ucrt.parent().unwrap_or(&ucrt); // .../10/Include/VERSION/ucrt
    let lib = version.ancestors().nth(2).unwrap_or(version).join("Lib").join(version.file_name().unwrap_or_default());
    let path = |p: PathBuf| format!("/LIBPATH:{}", p.components().collect::<PathBuf>().display());
    Ok(cmd![msvc.join("bin").join("Hostx64").join("x64").join("link.exe"), "/NOLOGO", "/DLL", "/INCREMENTAL:NO", "/BASE:0x12000000", "/DYNAMICBASE:NO", "/IGNORE:4281", "/NODEFAULTLIB:libclang_rt.ubsan_standalone-x86_64.a",
        path(msvc.join("lib/x64")), path(lib.join("ucrt/x64")), path(lib.join("um/x64")), "msvcrt.lib", "ucrt.lib", "vcruntime.lib", "kernel32.lib"])
}

/// Work for several threads: the answers, in the order of the work.
pub fn each<R: Send>(workers: usize, count: usize, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|s| {
        let work = || std::iter::from_fn(|| { let i = next.fetch_add(1, SeqCst); (i < count).then(|| (i, f(i))) }).collect::<Vec<_>>();
        let all: Vec<_> = (0..workers.clamp(1, count.max(1))).map(|_| s.spawn(work)).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    done.sort_by_key(|x| x.0);
    done.into_iter().map(|x| x.1).collect()
}

/// The sections of an object file: name, size, and where they stand in it.
pub(crate) fn sections(raw: &[u8]) -> Vec<(usize, [u8; 8], usize)> {
    let count = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    (0..count).map(|i| 20 + 40 * i).filter(|at| at + 40 <= raw.len()).map(|at| (at, raw[at..at + 8].try_into().unwrap(), u32::from_le_bytes(raw[at + 20..at + 24].try_into().unwrap()) as usize)).collect()
}

// ---- Trying it ----

/// What a try in a helper process gave.
#[derive(Default, Clone)]
struct Got {
    /// How many inputs were compared (below 0: a difference), how many of them made it do something, what it says, and the places that ran.
    said: Option<(i64, i64, String, Vec<i64>)>,
    /// Why there is none.
    fell: String,
    took: f64,
}

/// Runs in a helper process of its own, because random inputs can bring it down: what the library says about its types (which: -1) or about one function.
pub fn probe_here(args: &[OsString]) -> Res<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type Int = std::ffi::c_int;
    let wrong = || "This is a helper of rom2rust.".to_owned();
    let [dll, which, more] = args else { return Err(wrong()) };
    let which: Int = which.to_str().and_then(|x| x.parse().ok()).ok_or_else(wrong)?;
    let name: Vec<u16> = dll.encode_wide().chain([0]).collect();
    // Safety: the pipeline made this library just now, with exactly these functions.
    unsafe {
        let library = LoadLibraryW(name.as_ptr());
        if library.is_null() {
            return Err(format!("comparison DLL could not load: {}", std::io::Error::last_os_error()));
        }
        macro_rules! get {
            ($name:literal, $t:ty) => { std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(GetProcAddress(library, concat!($name, "\0").as_ptr()).ok_or(concat!($name, " is missing"))?) };
        }
        let one = |f: unsafe extern "C" fn(Int) -> Int, i: Int| f(i) as i64;
        // The helper ends itself too. Otherwise it would run on, and keep the file locked, when the pipeline is stopped early.
        get!("rom2rust_end_after", unsafe extern "C" fn(Int))(PROBE_SECONDS as Int);
        if which < 0 {
            let (size, align) = (get!("rom2rust_size", unsafe extern "C" fn(Int) -> Int), get!("rom2rust_align", unsafe extern "C" fn(Int) -> Int));
            let (offset, bit) = (get!("rom2rust_offset", unsafe extern "C" fn(Int, Int) -> Int), get!("rom2rust_bit", unsafe extern "C" fn(Int, Int) -> Int));
            let counts: Vec<Int> = serde_json::from_str(&more.to_string_lossy()).map_err(|e| e.to_string())?;
            let all: Vec<Value> = counts.iter().enumerate().map(|(k, n)| {
                let k = k as Int;
                json!([one(size, k), one(align, k), (0..*n).map(|j| offset(k, j)).collect::<Vec<_>>(), (0..*n).map(|j| bit(k, j)).collect::<Vec<_>>()])
            }).collect();
            println!("{}", json!(all));
            return Ok(());
        }
        let cases: Int = more.to_str().and_then(|x| x.parse().ok()).ok_or_else(wrong)?;
        let (mut report, mut moved, mut edges) = (vec![0u8; 3000], 0, vec![0u8; 1 << 22]);
        let n = get!("rom2rust_self", unsafe extern "C" fn(Int, Int, *mut u8, Int, *mut Int) -> Int)(which, cases, report.as_mut_ptr(), 3000, &mut moved);
        get!("rom2rust_edges", unsafe extern "C" fn(*mut u8, Int) -> Int)(edges.as_mut_ptr(), 1 << 22);
        let place = one(get!("rom2rust_place", unsafe extern "C" fn(Int) -> Int), which);
        let text = String::from_utf8_lossy(report.split(|c| *c == 0).next().unwrap_or(b"")).into_owned();
        let ran: Vec<i64> = memchr::memchr_iter(1, &edges).map(|x| x as i64 - place).collect();
        println!("{}", json!([n, moved, text, ran, own_time()]));
    }
    Ok(())
}

/// Seconds of the processor's time that this process has used.
fn own_time() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut t = [FILETIME::default(); 4];
    let [a, b, c, d] = &mut t;
    // Safety: four places for four times.
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, c, d) };
    t[2..].iter().map(|x| ((x.dwHighDateTime as u64) << 32 | x.dwLowDateTime as u64) as f64 / 1e7).sum()
}

fn probe(dll: &Path, work: &Path, which: i64, more: &str) -> (Got, Option<Value>) {
    let began = Instant::now();
    let slow = format!("the comparison took longer than {PROBE_SECONDS} seconds");
    let fail = |fell: String, took: f64| (Got { said: None, fell, took }, None);
    let p = Program::new(leash::own_exe()).args(cmd!["--probe", dll, which.to_string(), more]).folder(work).out(Out::Kept).at_most(Duration::from_secs(PROBE_SECONDS * 5)).run();
    let took = began.elapsed().as_secs_f64();
    let done = match p {
        Ok(p) if p.code == 3 => return fail(slow, PROBE_SECONDS as f64 + 1.0), // its own watchdog
        Ok(p) if which < 0 && p.code == 1 && !p.err.is_empty() => return fail(leash::lines(&p.err), took),
        Ok(p) if p.code != 0 => return fail(format!("the comparison itself fell over, error {:#x}", p.code), took),
        Ok(p) => p,
        Err(Problem::TooSlow) => return fail(slow, PROBE_SECONDS as f64 + 1.0),
        Err(e) => return fail(format!("the comparison itself did not start: {e}"), took),
    };
    match serde_json::from_slice::<Value>(&done.out) {
        Err(_) => fail("the comparison itself gave no answer".into(), took),
        Ok(all) if which < 0 => (Got::default(), Some(all)),
        Ok(v) => {
            let ran = v[3].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
            (Got { said: Some((v[0].as_i64().unwrap_or(0), v[1].as_i64().unwrap_or(0), v[2].as_str().unwrap_or("").into(), ran)), fell: String::new(), took: v[4].as_f64().unwrap_or(took) }, None)
        }
    }
}

/// Which line of the C stops most inputs. That says what valid inputs need, without looking for it by hand.
fn name_lines(found: &mut [Got], starts: &[i64], tool: &Path, compile: &[OsString], root: &Path, work: &Path) -> Res<()> {
    re!(PLACE, r"@(-?\d+)\z");
    re!(LINE, r"\A(.*):(\d+)");
    let told: Vec<(usize, i64)> = found.iter().enumerate().filter_map(|(i, got)| Some((i, PLACE.captures(&got.said.as_ref()?.2)?[1].parse().ok()?))).collect();
    if told.is_empty() {
        return Ok(());
    }
    let (thing, mut said) = (work.join("lines.obj"), vec![]);
    let again = [&compile[..compile.len() - 1], &cmd![&thing, "-gdwarf-4", "-gline-tables-only"]].concat(); // the same code, with the numbers of its lines
    if output(&again, root, 120)?.code == 0 {
        let mut ask = cmd![tool, format!("--obj={}", thing.display()), "--functions=none", "--no-inlines", "--output-style=GNU"];
        ask.extend(told.iter().map(|(i, at)| format!("{:#x}", (starts[*i] + at).max(0)).into()));
        said = output(&ask, root, 120)?.text.lines().map(str::to_owned).collect();
    }
    for (k, (i, _)) in told.iter().enumerate() {
        let mut place = String::new();
        if said.len() == told.len() && let Some(m) = LINE.captures(&said[k]) {
            let (file, n) = (root.join(&m[1]), m[2].parse::<usize>().unwrap_or(0));
            if n > 0 && file.is_file() && matches!(ending(&file).as_str(), ".c" | ".h" | ".inc") && file_name(&file) != "shim.c" && let Some(code) = any_text(&file)?.lines().nth(n - 1) {
                place = format!(", in {} line {n}: {}", file_name(&file), head(code.trim(), 120));
            }
        }
        let text = &mut found[*i].said.as_mut().unwrap().2;
        *text = PLACE.replace(text, regex::NoExpand(&place)).into_owned();
    }
    Ok(())
}

// ---- The whole comparison of a card ----

/// The C file, read by clang. Several cards can be made from one.
pub struct Unit<'a> {
    pub arena: &'a bumpalo::Bump,
    pub tree: N<'a>,
    /// The prepared text.
    pub text: &'a [u8],
}

pub struct Job<'x> {
    pub clang: &'x Path,
    pub flags: &'x [String],
    pub root: &'x Path,
    pub file: &'x str,
    pub lines: (i64, i64),
    pub work: &'x Path,
    pub dll: &'x Path,
    pub prepare: &'x str,
    /// For a header: the C file that it is compiled through.
    pub through: Option<PathBuf>,
    /// The text of c_calls.rs.
    pub calls: &'x str,
    pub inputs: &'x str,
}

/// The type of one item, how many, the C type, and whether this file defines it.
pub struct Global<'a> {
    pub one: T<'a>,
    pub count: i64,
    pub text: &'a str,
    pub defined: bool,
}

pub struct Plan<'a> {
    pub beside: Vec<String>,
    pub src: Source<'a>,
    pub types: Types<'a>,
    pub shape: Layout,
    pub code: Code,
    pub places: Vec<String>,
    pub macros: Vec<String>,
    pub written: Vec<(String, String)>,
    pub constants: Vec<(String, &'static str, i128)>,
    /// What can be compared: its number in the library, how many inputs, its name, and what it takes.
    pub auto: Vec<(usize, usize, &'a str, Sig<'a>)>,
    /// Private helpers that are compared through the functions that call them.
    pub inner: IndexMap<&'a str, String>,
    pub must: IndexMap<&'a str, Vec<String>>,
    pub globals: IndexMap<&'a str, Global<'a>>,
    pub rename: HashMap<&'a str, String>,
    pub unit: String,
    pub fakes: IndexMap<&'a str, Sig<'a>>,
    pub named: Vec<&'a str>,
    pub elsewhere: IndexMap<&'a str, Sig<'a>>,
    pub alias: HashMap<&'a str, String>,
    pub variants: IndexMap<&'a str, IndexMap<String, Sig<'a>>>,
    pub own: HashSet<&'a str>,
    pub words: Vec<&'a str>,
    pub all: Vec<&'a str>,
    pub exports: IndexMap<String, &'a str>,
    /// What the functions take that are not compared.
    pub heads: IndexMap<&'a str, Sig<'a>>,
    pub narrow: Vec<i64>,
    pub coverage: Option<i64>,
}

/// What cannot be compared and why, and the rest when there is any.
pub struct Built<'a> {
    pub manual: IndexMap<&'a str, String>,
    pub plan: Option<Plan<'a>>,
}

/// The compiler with all that this file needs.
pub fn base(job: &Job, unit: &Path) -> Res<Vec<OsString>> {
    let mut base = cmd![job.clang];
    base.extend(crate::listing::TARGET.iter().map(Into::into));
    base.extend(cmd!["-w", "-iquote", unit.parent().unwrap_or(unit)]);
    base.extend(job.flags.iter().map(Into::into));
    base.extend(cmd!["-isystem", engine()?.join("compat"), format!("-fmacro-prefix-map={}/=", slashed(job.root))]);
    Ok(base)
}

fn engine() -> Res<PathBuf> {
    Ok(crate::packed::folder(&crate::common::root()?)?.join("compare_engine"))
}

pub fn unit_of(job: &Job) -> PathBuf {
    job.root.join(job.through.as_deref().unwrap_or(Path::new(job.file))).components().collect()
}

/// Lets the compiler prepare and list the file.
pub fn read<'a>(job: &Job, arena: &'a bumpalo::Bump) -> Res<Unit<'a>> {
    let (unit, source) = (unit_of(job), job.work.join("unit.i"));
    let base = base(job, &unit)?;
    crate::listing::ready(&base, &unit, &source, job.root, job.prepare)?;
    let listing = crate::listing::kept_listing(&[&base[..], &cmd!["-fsyntax-only", "-Xclang", "-ast-dump=json", &source]].concat(), &source, job.root, job.work)?;
    let text = std::fs::read(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    let tree = crate::ast::read(arena.alloc_slice_copy(&listing), arena)?;
    Ok(Unit { arena, tree, text: arena.alloc_slice_copy(&text) })
}

fn global<'a>(types: &mut Types<'a>, src: &mut Source<'a>, decl: N<'a>, defined: bool) -> Fit<Global<'a>> {
    let text = types.named(src, decl.qual, decl.name(), &format!("{}_Type", decl.name()));
    let t = types.resolve(src, &text.replacen("[]", "[0]", 1))?;
    let (one, mut count) = flat(&t);
    if matches!(one, T::Void | T::Opaque(_)) {
        return Err(format!("the global variable {} of an unknown type", decl.name()));
    }
    types.desc(one)?;
    if unsized_(text) {
        count = 256 * if let T::Arr(of, _) = &t { flat(of).1.max(1) } else { 1 };
    }
    Ok(Global { one: one.clone(), count, text, defined })
}

/// Makes known every type that this function works with, so that the Rust project gets them all.
fn reach<'a>(types: &mut Types<'a>, src: &mut Source<'a>, name: &str) {
    for x in walk_all(src.bodies[name].inner()) {
        let parts = ["argType", "computeLHSType"].iter().filter_map(|k| x.part(k).first().copied());
        for t in std::iter::once(x).chain(parts).filter(|t| !t.qual.is_empty()) {
            for text in [Some(t.qual), t.desugared.filter(|d| *d != t.qual)].into_iter().flatten() {
                let mark = types.order.len();
                match types.resolve(src, text).and_then(|t| types.desc(flat(&t).0)) {
                    Ok(_) => break,
                    Err(_) => types.forget(mark),
                }
            }
        }
    }
}

/// A function that takes the place of one that is not part of this card: it writes down how it is called and gives an answer.
struct StandIn<'x, 'a> {
    number: usize,
    head: String,
    sig: &'x Sig<'a>,
    back: &'x T<'a>,
    more: bool,
    /// It shows an error and stays there.
    never: bool,
    /// Another struct for every fixed first argument.
    kinds: Vec<(&'a str, T<'a>)>,
    /// What the folder inputs says that a sensible answer is.
    tell: Option<(&'x str, &'x str)>,
}

fn stand_in<'a>(types: &mut Types<'a>, console: bool, shim: &mut Vec<String>, says: &mut Vec<String>, s: StandIn<'_, 'a>) -> Fit<String> {
    re!(WAITS, r"\b(?:VBlankIntrWait|IntrWait|Halt)\b"); // in the ROM of a GBA: wait for the next picture. A main loop does that forever
    let n = s.sig.takes.len();
    let takes: Vec<String> = s.sig.takes.iter().enumerate().map(|(i, x)| format!("__typeof__({}) p{i}", param(x.2))).collect();
    let kind = plain(s.sig.said);
    let mut answer = String::new();
    if s.never {
        answer = "rom2rust_stops();".into();
    } else if *s.back != T::Void {
        let mut which = String::new();
        let usual = types.desc(s.back)?;
        for (k, t) in &s.kinds {
            which += &format!("if (p0 == ({k})) rom2rust_answer(&r, {}); else ", types.desc(t)?);
        }
        answer = format!("__typeof__({kind}) r; {which}rom2rust_answer(&r, {usual}); return r;");
    }
    if let Some((f, rule)) = s.tell.filter(|_| !s.never) {
        let given: Vec<String> = std::iter::once(if answer.is_empty() { "(void *)0".into() } else { "&r".into() }).chain((0..n).map(|i| format!("p{i}"))).collect();
        let say = format!("rom2rust_say_{f}({});", given.join(", "));
        answer = if answer.is_empty() { say } else { answer.replace(" return r;", &format!(" {say} return r;")) };
        let first = format!("{} *r", if *s.back == T::Void { "void".into() } else { format!("__typeof__({kind})") });
        let head = format!("static void rom2rust_say_{f}({})", [&[first], &takes[..]].concat().join(", "));
        shim.push(format!("{head};"));
        says.push(format!("{head} {rule}"));
    }
    if console && WAITS.is_match(&s.head) {
        answer = format!("rom2rust_waits(); {answer}");
    }
    let kinds: Vec<String> = s.sig.takes.iter().map(|x| types.desc(flat(&x.1).0)).collect::<Fit<_>>()?;
    let or = |list: Vec<String>, none: &str| if list.is_empty() { none.to_owned() } else { list.join(", ") };
    let last = n.saturating_sub(1);
    Ok(format!("__attribute__((noinline)) {}({}) {{ {}rom2rust_called{}({}, {n}, (const void *const[]){{{}}}, (const int[]){{{}}}, (const Ty *const[]){{{}}}{}); {answer} }}",
        s.head, or(takes.iter().cloned().chain(s.more.then(|| "...".into())).collect(), "void"), if s.more { format!("__builtin_va_list v; __builtin_va_start(v, p{last}); ") } else { String::new() }, if s.more { "_more" } else { "" }, s.number,
        or((0..n).map(|i| format!("&p{i}")).collect(), "0"), or((0..n).map(|i| format!("sizeof p{i}")).collect(), "0"), or(kinds, "0"), if s.more { format!(", p{last}, v") } else { String::new() }))
}

/// A function that shows an error and stays there says so in its type or in a note.
fn never(node: N) -> bool {
    let says = |n: &Node| n.kind.contains("NoReturnAttr") || [n.qual, n.desugared.unwrap_or(""), n.name(), n.kind].iter().any(|x| x.contains("noreturn") || x.contains("_Noreturn"));
    says(&Node { kind: "", name: None, ..*node }) || walk_all(node.inner()).any(says)
}

/// Compiles the original with the engine and tries it. An error when the original does not compile.
/// `wanted`: functions that start from moments of the real game. `beside`: functions of other cards that are only reached through a table.
pub fn build<'a>(job: &Job, unit: &Unit<'a>, wanted: &HashSet<String>, beside: &[String]) -> Res<Built<'a>> {
    re!(STEPS, r"\(\*const\s*\[\d*\]\)\("); // the type of a constant list of functions
    let (root, work, began) = (job.root, job.work, Instant::now());
    let times = std::env::var_os("ROM2RUST_TIMES").is_some_and(|x| !x.is_empty());
    let tick = |what: &str| if times { println!("  {:6.1} s so far: {what}", began.elapsed().as_secs_f64()) };
    let main: PathBuf = root.join(job.file).components().collect();
    let unit_file = unit_of(job);
    let base = base(job, &unit_file)?;
    let source = work.join("unit.i");
    let mut src = Source::new(unit.arena, unit.tree, &main, root);
    (src.lines, src.text) = (job.lines, unit.text);
    let mut types = Types::default();
    let (mut manual, mut globals): (IndexMap<&str, String>, IndexMap<&str, Global>) = Default::default();
    let mut fakes: IndexMap<&str, Sig> = IndexMap::new();
    let (mut named, mut elsewhere, mut own, mut empty): (IndexSet<&str>, IndexMap<&str, Sig>, HashSet<&str>, HashSet<&str>) = Default::default();
    let mut chosen: Vec<(&str, Sig, crate::source::Found, Vec<i128>)> = vec![];
    let mine: Vec<&'a str> = src.bodies.keys().copied().filter(|n| src.here(n) && *n != "main").collect();
    for name in mine.iter().copied() {
        let node = src.bodies[name];
        let mut one = || -> Fit<()> {
            let mut used = src.uses(name, false)?;
            let sig = signature(&mut types, &mut src, node, &[])?;
            let mut more_globals = vec![];
            for (g, (decl, defined)) in used.globals.clone() {
                if globals.contains_key(g) {
                    continue;
                }
                match global(&mut types, &mut src, decl, defined) {
                    Ok(made) => more_globals.push((g, made)),
                    Err(e) if !src.tables.contains(g) || src.passed.contains(g) => return Err(e),
                    Err(_) => { // a table with a type that Rust cannot share: the port writes down the values it needs
                        used.globals.shift_remove(g);
                        used.own.shift_remove(g);
                    }
                }
            }
            let mut more_fakes = vec![];
            for (f, v) in used.calls.iter().filter(|x| !fakes.contains_key(*x.0)) {
                more_fakes.push((*f, signature(&mut types, &mut src, v, &[])?));
            }
            let mut others = vec![];
            for f in &used.elsewhere {
                let body = src.bodies[f];
                others.push((*f, signature(&mut types, &mut src, body, &[])?));
            }
            more_fakes.iter().chain(&others).map(|x| &x.1).chain([&sig]).try_for_each(|s| describe(&mut types, s))?;
            globals.extend(more_globals);
            fakes.extend(more_fakes);
            elsewhere.extend(others);
            named.extend(&used.named);
            own.extend(&used.own);
            let numbers: BTreeSet<i128> = walk_all(node.inner()).filter(|x| x.kind == "IntegerLiteral").filter_map(|x| x.number()).filter(|v| *v < 1 << 63).collect();
            chosen.push((name, sig, used, numbers.into_iter().take(200).collect()));
            if !node.inner().iter().any(|x| x.kind == "CompoundStmt" && !x.inner().is_empty()) {
                empty.insert(name);
            }
            Ok(())
        };
        if let Err(e) = one() {
            manual.insert(name, e);
        }
    }
    tick("chosen");
    for name in &mine {
        reach(&mut types, &mut src, name);
    }
    if chosen.is_empty() {
        return Ok(Built { manual, plan: None });
    }
    let mut must: IndexMap<&str, Vec<String>> = manual.keys().map(|n| (*n, src.names(n).iter().map(|x| x.to_string()).collect())).collect();
    for name in manual.keys() { // not compared, but the port still needs what the original uses
        let Ok(used) = src.uses(name, true) else { continue };
        let mut lost = |n: &str| must[name].retain(|x| x != n);
        for (n, (decl, defined)) in used.globals {
            if !globals.contains_key(n) {
                match global(&mut types, &mut src, decl, defined) { Ok(made) => { globals.insert(n, made); } Err(_) => { lost(n); continue; } }
            }
            own.insert(n);
        }
        for (n, decl) in used.calls {
            if !fakes.contains_key(n) {
                match signature(&mut types, &mut src, decl, &[]).and_then(|s| describe(&mut types, &s).map(|()| s)) { Ok(made) => { fakes.insert(n, made); } Err(_) => { lost(n); continue; } }
            }
            own.insert(n);
        }
    }
    for f in beside { // they are written down like the ones that are called by name
        let Some((f, decl)) = src.protos.get_key_value(f.as_str()).map(|x| (*x.0, *x.1)).filter(|(f, d)| !fakes.contains_key(f) && !src.bodies.contains_key(f) && !d.variadic) else { continue };
        if let Ok(made) = signature(&mut types, &mut src, decl, &[]).and_then(|s| describe(&mut types, &s).map(|()| s)) {
            fakes.insert(f, made);
        }
    }
    let known_fns: Vec<&str> = named.iter().chain(elsewhere.keys()).copied().collect::<IndexSet<_>>().into_iter().collect();
    let fixed: HashMap<&str, &Fixed> = src.fixed.iter().map(|x| (x.0, x)).collect();

    // The note on every variable stops the compiler from removing or shrinking the private ones, so they can be reached by name.
    let mut shim = vec!["#pragma clang attribute push(__attribute__((annotate(\"keep\"))), apply_to = variable(is_global))".to_owned(), format!("#include \"{}\"", slashed(&source)), "#pragma clang attribute pop".into()];
    shim.extend(src.near.iter().map(|(k, t)| format!("typedef __typeof__({t}) {k};")));
    shim.extend(globals.keys().filter_map(|g| Some(format!("extern __typeof__({}) {g};", src.hidden.get(g)?))));
    for g in globals.keys() {
        let Some((f, v, t)) = src.kept.get(g) else { continue };
        shim.push(match src.unmade.get(g) {
            None => format!("__asm__(\".globl {g}\\n.set {g}, {f}.{v}\");\nextern __typeof__({t}) {g};"),
            Some(y) => format!("extern __typeof__({t}) {g};\n__typeof__({t}) {g} = {};", src.written(y.begin, y.end)),
        });
    }
    shim.extend(["#undef offsetof\n#define offsetof __builtin_offsetof".into(), "#include \"engine.h\"".into()]);
    let tables = shim.len();
    shim.push(String::new());
    for (g, v) in globals.iter().filter(|x| !x.1.defined) {
        shim.push(if unsized_(v.text) { format!("__attribute__((weak)) __typeof__({g}[0]) {g}[256];") } else { format!("__attribute__((weak)) __typeof__({g}) {g};") });
    }
    let mut refs = String::new();
    for (g, v) in &globals {
        let at = fixed.get(g).map_or(format!("&{g}"), |x| format!("{:#x}", x.1));
        let count = if v.text.contains("[]") && !v.text.contains("(*") && v.defined { format!("(int)(sizeof {g} / sizeof {g}[0]) * {}", v.count / 256) } else { v.count.to_string() };
        refs += &format!("{{\"{g}\", (void *){at}, {}, {count}, {}}}, ", types.desc(&v.one)?, if STEPS.is_match(v.text) { 1 + v.defined as i32 } else { 0 });
    }
    shim.push(format!("const Ref rom2rust_globals[] = {{{refs}{{0}}}};"));

    let (told_answers, mut says) = (answers(job.inputs)?, vec![]);
    let console = !src.fixed.is_empty();
    let callers: IndexSet<&str> = chosen.iter().map(|x| x.0).chain(chosen.iter().flat_map(|x| x.2.seen.iter().copied()).filter(|f| src.bodies.get(f).is_some_and(|b| src.inside(b)))).collect();
    let seen_as = taken_for(&mut src, &callers, &mut types);
    for (k, (f, sig)) in fakes.iter().enumerate() {
        let (proto, seen) = (src.protos[f], seen_as.get(f));
        let any = matches!(&sig.back, T::Ptr(to, _) if **to == T::Void);
        let back = seen.filter(|_| any).and_then(|s| s.get(&None)).unwrap_or(&sig.back);
        let kinds = if any && matches!(back, T::Ptr(to, _) if **to == T::Void) { seen.into_iter().flatten().filter_map(|(k, t)| Some(((*k)?, t.clone()))).collect() } else { vec![] };
        let head = format!("__typeof__({}) ({f})", if matches!(back, T::Rec(_)) { sig.said.to_owned() } else { plain(sig.said) });
        let made = stand_in(&mut types, console, &mut shim, &mut says, StandIn { number: k, head, sig, back, more: proto.variadic, never: never(proto), kinds, tell: told_answers.get(*f).map(|x| (*f, x.as_str())) })?;
        shim.push(made);
    }
    let uses: IndexMap<String, HashSet<String>> = chosen.iter().map(|x| (x.0.to_owned(), x.2.globals.keys().map(|g| g.to_string()).collect())).collect();
    let mut from_game = Default::default();
    if !wanted.is_empty() && let Some(game) = real::of(job.inputs) {
        re!(WORD, r"\w+");
        let lists = src.named.iter().map(|(g, all)| (g.to_string(), all.last().unwrap().qual.contains('['))).collect();
        let known: HashSet<&str> = globals.iter().filter(|(g, v)| !v.text.contains("[]") && !src.tables.contains(*g)).map(|x| *x.0).collect();
        let words = WORD.find_iter(&String::from_utf8_lossy(src.text)).map(|m| m.as_str().to_owned()).collect();
        let game = real::Real::new(&game, work, src.bodies.keys().chain(src.protos.keys()).map(|x| x.to_string()).collect(), lists, words)?;
        from_game = game.functions_with(&uses.iter().filter(|x| wanted.contains(x.0)).map(|(f, used)| (f.clone(), used.iter().filter(|g| known.contains(g.as_str())).cloned().collect::<BTreeSet<_>>().into_iter().collect())).collect())?;
    }
    let (mut shaping, shaped) = shapes(job.inputs, &uses, from_game)?;
    shaping += &says.join("\n");
    let mut rows = vec![];
    for (name, sig, used, numbers) in &chosen {
        let fields: Vec<String> = sig.takes.iter().map(|x| format!("__typeof__({}) {};", param(x.2), x.0)).collect();
        shim.push(format!("typedef struct {{ {} }} A_{name};", if fields.is_empty() { "char none;".into() } else { fields.join(" ") }));
        let (fields, _) = types.fields(&sig.takes.iter().map(|x| (x.0, x.1.clone(), None)).collect::<Vec<_>>(), &format!("A_{name}"))?;
        let count = sig.takes.len();
        shim.push(format!("static const Fld AF_{name}[] = {{{}}};\nstatic const Ty AT_{name} = {{K_REC, sizeof(A_{name}), 0, 0, AF_{name}, {count}}};", if fields.is_empty() { "{0}" } else { &fields }));
        shim.push(format!("static __typeof__({name}) *volatile P_{name} = {name};")); // so that the compiler cannot work out the answer beforehand
        let given: Vec<String> = sig.takes.iter().map(|x| if x.0 == "rom2rust_more" { (0..8).map(|i| format!("((unsigned long long *)a->{})[{i}]", x.0)).collect::<Vec<_>>().join(", ") } else { format!("a->{}", x.0) }).collect();
        let call = format!("P_{name}({})", given.join(", "));
        let nothing = sig.back == T::Void;
        let keep = if nothing { format!("{call};") } else { format!("__typeof__({call}) v = {call}; __builtin_memcpy(ret, &v, sizeof v);") };
        shim.push(format!("static void C_{name}(void *args, void *ret) {{ A_{name} *a = args; {keep} }}"));
        let list = |all: Vec<String>| if all.is_empty() { "0".to_owned() } else { all.join(", ") };
        shim.push(format!("static const long long L_{name}[] = {{{}}};", list(numbers.iter().map(|x| format!("{x}ll")).collect())));
        let size = if nothing { "0".into() } else { format!("sizeof(__typeof__({}))", plain(sig.said)) };
        let at: Vec<String> = used.globals.keys().filter(|g| !src.tables.contains(*g)).map(|g| globals.get_index_of(g).unwrap_or(0).to_string()).collect();
        let shape = if shaped.contains(*name) { format!("(void (*)(void *))rom2rust_shape_{name}") } else { "0".into() };
        rows.push(format!("{{\"{name}\", C_{name}, &AT_{name}, {size}, L_{name}, {}, U_{name}, {}, {shape}}}", numbers.len(), at.len()));
        shim.push(format!("static const short U_{name}[] = {{{}}};", list(at)));
    }
    shim.push(shaping);
    let chip = globals.keys().filter(|g| DEVICES.contains(g)).find_map(|g| fixed.get(g));
    shim.push(format!("void *const rom2rust_device = (void *){};", chip.map_or("0".into(), |x| format!("{:#x}", x.1))));
    shim.push(format!("const Fn rom2rust_fns[] = {{{}}};\nconst int rom2rust_nfns = {};", rows.join(",\n"), rows.len()));
    shim.push(format!("const Ref rom2rust_named[] = {{{}{{0}}}};\nconst int rom2rust_nnamed = {};", known_fns.iter().map(|f| format!("{{\"{f}\", (void *){f}}}, ")).collect::<String>(), known_fns.len()));

    // Function pointers in the inputs point to stand-ins that write down how they are called. Describing one type can bring up more of them.
    let mut told: IndexMap<&str, Sig> = IndexMap::new();
    for f in chosen.iter().flat_map(|x| x.2.told.iter().copied()).collect::<IndexSet<_>>() {
        let proto = src.protos[f];
        if !proto.variadic && let Ok(sig) = signature(&mut types, &mut src, proto, &[]) {
            told.insert(f, sig);
        }
    }
    let kinds = |sig: &Sig<'a>| sig.takes.iter().map(|x| x.1.clone()).collect::<Vec<_>>();
    types.c_tables(&mut src)?;
    let (mut made, mut heads): (HashSet<&str>, Vec<String>) = Default::default();
    loop {
        re!(POINTER, r"\A(.*?)\(\*\)\((.*)\)\z");
        let todo: Vec<(&'a str, usize)> = types.fns.iter().filter(|x| !made.contains(*x.0)).map(|x| (*x.0, *x.1)).collect();
        if todo.is_empty() {
            break;
        }
        for (t, n) in todo {
            made.insert(t);
            let m = POINTER.captures(t).ok_or_else(|| format!("the type {t}"))?;
            let (back, takes) = (m[1].trim(), m[2].trim());
            let takes: Vec<String> = if matches!(takes, "void" | "") { vec![] } else { apart(&m[2]).iter().map(|x| x.trim().to_owned()).collect() };
            let mut one = || -> Fit<(Vec<String>, Vec<&str>)> {
                let special = || "a special function pointer".to_owned();
                if back.contains('(') || t.contains("...") {
                    return Err(special());
                }
                let mut sig = Sig { takes: vec![], back: T::Void, said: src.arena.alloc_str(back) };
                for x in &takes {
                    let kind = types.resolve(&mut src, x)?;
                    sig.takes.push(("", kind, src.arena.alloc_str(x)));
                }
                sig.back = types.resolve(&mut src, back)?;
                if matches!(sig.back, T::Opaque(_) | T::Arr(..)) || sig.takes.iter().any(|x| matches!(x.1, T::Opaque(_) | T::Void)) {
                    return Err(special());
                }
                let mut bodies = vec![];
                for j in 0..3 {
                    bodies.push(stand_in(&mut types, console, &mut shim, &mut says, StandIn { number: fakes.len() + 3 * n + j, head: format!("static {back} KF_{n}_{j}"), sig: &sig, back: &sig.back, more: false, never: false, kinds: vec![], tell: None })?);
                }
                let takes = kinds(&sig);
                Ok((bodies, told.iter().filter(|(_, s)| kinds(s) == takes && s.back == sig.back).map(|x| *x.0).take(40).collect()))
            };
            let real = match one() {
                Ok((bodies, real)) => {
                    heads.extend(bodies.iter().map(|x| format!("{};", &x[x.find("static").unwrap()..x.find(" { ").unwrap()])));
                    shim.extend(bodies);
                    real
                }
                Err(_) => {
                    heads.extend((0..3).map(|j| format!("static void KF_{n}_{j}(void);")));
                    shim.extend((0..3).map(|j| format!("void rom2rust_outside(void); extern const char *rom2rust_missing;\nstatic void KF_{n}_{j}(void) {{ rom2rust_missing = \"a function behind a pointer\"; rom2rust_outside(); }}")));
                    vec![]
                }
            };
            let list: Vec<String> = (0..3).map(|j| format!("(void *)KF_{n}_{j}")).chain(real.iter().map(|f| format!("(void *){f}"))).chain(["0".into()]).collect();
            heads.push(format!("static void *const KL_{n}[] = {{{}}};", list.join(", ")));
        }
        types.c_tables(&mut src)?;
    }
    let mut rows: Vec<String> = fakes.keys().map(|f| format!("{{\"{f}\", (void *){f}}}")).collect();
    rows.extend((0..types.fns.len()).flat_map(|n| (0..3).map(move |j| format!("{{\"function {}\", (void *)KF_{n}_{j}}}", j + 1))));
    let count = rows.len();
    rows.push("{0}".into());
    shim.push(format!("const Ref rom2rust_fakes[] = {{{}}};\nconst int rom2rust_nfakes = {count};", rows.join(", ")));
    shim[tables] = format!("{}\n{}", heads.join("\n"), types.c_tables(&mut src)?);
    let shim_c = work.join("shim.c");
    write_plain(&shim_c, &shim.join("\n"))?;

    // A variable without a first value starts as zero, as it usually does in Rust. Otherwise the original would not give the same result twice.
    // The last: a null pointer plus an index is an address like any other, for the port too.
    let checks = ["-fstack-protector-strong", "-ftrivial-auto-var-init=zero", "-fno-inline", "-fsanitize-coverage=trace-pc,trace-cmp", "-fsanitize=signed-integer-overflow,shift-exponent,integer-divide-by-zero,null,array-bounds", "-fsanitize-trap=all", "-fno-strict-aliasing", "-fno-finite-loops", "-fno-delete-null-pointer-checks"];
    let (engine, tool) = (engine()?, |name: &str| job.clang.with_file_name(name));
    let (shim_obj, engine_obj, stubs_c, stubs_obj) = (work.join("shim.obj"), work.join("engine.obj"), work.join("stubs.c"), work.join("stubs.obj"));
    let mut compile = [&base[..], &cmd!["-I", &engine]].concat();
    compile.extend(checks.iter().map(Into::into));
    compile.extend(cmd!["-O1", "-Dmain=rom2rust_original_main", "-c", &shim_c, "-o", &shim_obj]);
    let msvc = cmd![job.clang, "--target=x86_64-pc-windows-msvc", "-w"];
    let other = [&msvc[..], &windows(job.flags), &cmd!["-I", &engine, "-O2", "-c", engine.join("engine.c"), "-o", &engine_obj]].concat();
    let jobs = [&compile, &other];
    for said in each(2, 2, |i| output(jobs[i], root, 120)) {
        let said = said?;
        if said.code != 0 {
            return Err(said.errors());
        }
    }
    // The program's variables get a part of the library for themselves: when an input makes the original run off the end of one, the engine survives.
    let mut raw = std::fs::read(&shim_obj).map_err(|e| e.to_string())?;
    for (at, name, _) in sections(&raw) {
        match &name { b".data\0\0\0" => raw[at..at + 8].copy_from_slice(b".gdata\0\0"), b".bss\0\0\0\0" => raw[at..at + 8].copy_from_slice(b".gbss\0\0\0"), _ => {} }
    }
    std::fs::write(&shim_obj, &raw).map_err(|e| e.to_string())?;

    // Each branch of the original reports itself with a call: count them for every function.
    re!(MARK, r"(?m)^([0-9a-f]+) \S+\s+__sanitizer_cov_trace_pc\b");
    re!(START, r"(?m)^([0-9a-f]+) [tT] (\S+)");
    // Only plain C identifiers can be function stubs. A dotted data symbol
    // must never be truncated to the enclosing function's name.
    re!(LOST, r"unresolved external symbol (\w+)(?:\s|$)");
    let number = |x: &str| i64::from_str_radix(x, 16).unwrap_or(0);
    let text = sections(&raw).iter().find(|x| x.1.starts_with(b".text\0")).map(|x| x.2).ok_or("The compiled original has no code.")?;
    let mut marks: Vec<i64> = MARK.captures_iter(&output(&cmd![tool("llvm-objdump.exe"), "-r", &shim_obj], root, 120)?.text).map(|m| number(&m[1]) + 4).collect();
    marks.sort();
    marks.retain(|m| { // not the checks that end in a trap
        let next = raw.get(text + *m as usize..).unwrap_or_default();
        ![&b"\x0f\x0b"[..], b"\x0f\xb9", b"\x67\x0f\xb9"].iter().any(|x| next.starts_with(x))
    });
    let mut starts: Vec<(i64, String)> = START.captures_iter(&output(&cmd![tool("llvm-nm.exe"), &shim_obj], root, 120)?.text).map(|m| (number(&m[1]), m[2].to_owned())).collect();
    starts.sort();
    let begin: HashMap<&str, i64> = starts.iter().map(|(a, n)| (n.as_str(), *a)).collect();
    let of: HashMap<&str, HashSet<i64>> = mine.iter().map(|n| (*n, begin.get(n).map_or_else(HashSet::new, |from| {
        let stop = starts.iter().map(|x| x.0).find(|a| a > from).unwrap_or(1 << 40);
        marks.iter().copied().filter(|m| from < m && *m <= stop).collect()
    }))).collect();
    tick("compiled");

    // Things the file only mentions, in functions that are not compared here: stand-ins that stop the call.
    let wants: BTreeSet<String> = output(&cmd![tool("llvm-nm.exe"), "-u", &shim_obj], root, 120)?.text.lines().filter_map(|x| x.split_whitespace().last()).map(str::to_owned).collect();
    let stop = |x: &str| format!("void {x}(void) {{ rom2rust_missing = \"{x}\"; rom2rust_outside(); }}");
    let mut stubs = vec!["void rom2rust_outside(void); extern const char *rom2rust_missing;".to_owned()];
    let known: HashMap<&str, N> = src.globals.values().filter(|g| !g.name().is_empty()).map(|g| (g.name(), *g)).collect();
    for w in &wants {
        let w = w.as_str();
        if globals.contains_key(w) || fakes.contains_key(w) {
            continue;
        }
        match known.get(w) {
            Some(g) if src.inside(g) => stubs.push(format!("char {w}[65536];")),
            None if src.protos.get(w).is_some_and(|p| src.inside(p)) => stubs.push(stop(w)),
            _ => {}
        }
    }
    let mut stubs = stubs.join("\n");
    let mut said;
    let mut tries = 0;
    loop { // the second time with whatever the linker still missed
        write_plain(&stubs_c, &stubs)?;
        said = output(&[&msvc[..], &cmd!["-fno-builtin", "-c", &stubs_c, "-o", &stubs_obj]].concat(), root, 120)?;
        if said.code == 0 {
            let mut out = OsString::from("/OUT:");
            out.push(job.dll);
            said = output(&[linker(job.flags)?, cmd!["/ENTRY:rom2rust_start", out, &shim_obj, &engine_obj, &stubs_obj]].concat(), work, 120)?;
        }
        let lost: BTreeSet<&str> = LOST.captures_iter(&said.text).map(|m| m.get(1).unwrap().as_str()).collect();
        tries += 1;
        if said.code == 0 || lost.is_empty() || tries == 2 {
            break;
        }
        stubs.extend(lost.iter().map(|x| format!("\n{}", stop(x))));
    }
    if said.code != 0 {
        return Err(said.text.lines().filter(|x| x.contains("error") || x.contains("unresolved")).take(4).map(str::trim).collect::<Vec<_>>().join("\n"));
    }
    tick("built");

    let mut cases: Vec<usize> = chosen.iter().map(|x| if DEVICES.iter().any(|d| x.2.globals.contains_key(d)) { DEVICE_CASES } else { CASES }).collect();
    let processors = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = std::env::var("ROM2RUST_PROBES").ok().and_then(|x| x.parse().ok()).unwrap_or(4.max(processors / 3)); // batch.rs shares them out
    let counts: Vec<usize> = types.order.iter().map(|k| match &types.c[k] { Shape::Enum => 0, Shape::Fields(f) => f.len(), Shape::Bytes(s) => s.len() }).collect();
    let who: Vec<&str> = chosen.iter().map(|x| x.0).collect();
    let try_one = |i: usize, n: usize| {
        let got = probe(job.dll, work, i as i64, &n.to_string()).0;
        if times { println!("  {:.1} s {} {n}", got.took, who[i]) }
        got
    };
    let mut first = each(workers, who.len() + 1, |i| if i == 0 { probe(job.dll, work, -1, &json!(counts).to_string()) } else { (try_one(i - 1, cases[i - 1]), None) });
    let (report, layout) = first.remove(0);
    if layout.is_none() && !report.fell.is_empty() {
        return Err(format!("Cannot read C type layout: {}", report.fell.trim()));
    }
    let mut found: Vec<Got> = first.into_iter().map(|x| x.0).collect();
    let limit = PROBE_SECONDS as f64;
    let slow: Vec<usize> = (0..found.len()).filter(|i| found[*i].said.is_none() && found[*i].took > limit && cases[*i] > DEVICE_CASES).collect(); // it works on a lot of memory: fewer inputs also tell a lot
    for (i, got) in slow.iter().zip(each(workers, slow.len(), |k| try_one(slow[k], DEVICE_CASES))) {
        if got.said.is_some() {
            cases[*i] = DEVICE_CASES;
        }
        found[*i] = got;
    }
    let rare: Vec<usize> = (0..found.len()).filter(|i| found[*i].said.as_ref().is_some_and(|x| x.0 >= 0 && x.1 < ENOUGH) && cases[*i] == CASES && !empty.contains(chosen[*i].0) && found[*i].took < 2.0).collect(); // hard to reach: try many more inputs
    for (i, got) in rare.iter().zip(each(workers, rare.len(), |k| try_one(rare[k], CASES * 10))) {
        if got.said.as_ref().is_some_and(|x| x.1 > found[*i].said.as_ref().unwrap().1) {
            (found[*i], cases[*i]) = (got, CASES * 10);
        }
    }
    tick("tried");
    let at: Vec<i64> = chosen.iter().map(|x| begin.get(format!("C_{}", x.0).as_str()).copied().unwrap_or(0)).collect();
    name_lines(&mut found, &at, &tool("llvm-symbolizer.exe"), &compile, root, work)?;

    let idle: HashSet<String> = IDLE.captures_iter(&rules(job.inputs)?).map(|m| m[1].to_owned()).collect();
    let (mut auto, mut seen, mut inside): (Vec<_>, HashSet<i64>, HashSet<&str>) = Default::default();
    for (i, (name, sig, used, _)) in chosen.iter().enumerate() {
        let (name, marks) = (*name, &of[name]);
        let Some((good, moved, text, ran)) = &found[i].said else {
            manual.insert(name, format!("random inputs do not get through the original{}", if found[i].fell.is_empty() { String::new() } else { format!(": {}", found[i].fell) }));
            continue;
        };
        let ran: HashSet<i64> = ran.iter().map(|h| h + at[i]).collect();
        let reached = marks.intersection(&ran).count();
        if *good < 0 {
            manual.insert(name, "the original does not give the same result twice".into());
            if times { println!("  {text}") }
        } else if *good < ENOUGH {
            manual.insert(name, format!("random inputs do not get through the original{}", if text.is_empty() { String::new() } else { format!(": {text}") }));
        } else if text.contains("stops with its own error") && (reached as f64) < 0.9 * marks.len() as f64 { // hardly anything behind the error was compared
            manual.insert(name, format!("random inputs do not get through the original: {text}. Describe valid ones in the folder inputs, see the README"));
        } else if *moved == 0 && !empty.contains(name) && !idle.contains(name) && reached < marks.len() { // doing nothing is right when every branch was tried
            manual.insert(name, "random inputs never made the original do anything".into());
        } else {
            auto.push((i, cases[i], name, sig.clone()));
            inside.extend(&used.seen);
            seen.extend(ran);
        }
    }
    let mut inner: IndexMap<&str, String> = IndexMap::new();
    for name in manual.keys().copied().collect::<Vec<_>>() { // a private helper counts as compared when a compared function runs it
        if src.bodies[name].storage == "static" && inside.contains(name) && (of[name].is_empty() || !of[name].is_disjoint(&seen)) {
            inner.insert(name, manual.shift_remove(name).unwrap());
        }
    }
    let every: HashSet<i64> = of.values().flatten().copied().collect();
    let coverage = (!every.is_empty()).then(|| (100.0 * every.intersection(&seen).count() as f64 / every.len() as f64).round_ties_even() as i64);
    let must: IndexMap<&str, Vec<String>> = manual.keys().map(|n| (*n, must.get(n).cloned().unwrap_or_else(|| src.names(n).iter().map(|x| x.to_string()).collect()))).collect();

    let own_name = plain_name(&stem(Path::new(job.file)));
    let private = |f: &str| src.bodies[f].storage == "static";
    // The Rust name of each function that lives outside this card. Private ones of another card get the file's name in front: two files can use the same one.
    // A private function in a header belongs to the header.
    let alias = elsewhere.keys().map(|f| (*f, if private(f) { format!("{}__{f}", plain_name(&stem(Path::new(src.bodies[f].loc.file)))) } else { f.to_string() })).collect();
    let exports = mine.iter().map(|f| (if private(f) { format!("{own_name}__{f}") } else { f.to_string() }, *f)).collect();
    let variants = variants(&mut types, &mut src, &fakes, job.calls)?;
    let words: IndexSet<&str> = mine.iter().flat_map(|n| walk_all(src.bodies[n].inner())).filter(|x| x.kind == "StringLiteral").filter_map(|x| x.value).filter(|x| x.starts_with('"')).collect();
    let shared = sources::private_names(root)?;
    let rename: HashMap<&str, String> = globals.keys().filter(|g| src.private.contains(*g) && shared.contains(**g)).map(|g| (*g, format!("{g}__{own_name}"))).collect();
    let must = must.into_iter().map(|(f, names)| (f, names.into_iter().map(|n| rename.get(n.as_str()).cloned().unwrap_or(n)).collect())).collect();

    let asked = Asked { base: &base, root, work, prepare: job.prepare, main: &main, unit: &unit_file, lines: job.lines };
    let constants = asked.constants()?;
    let mut code = asked.code(&src, &mine)?;
    asked.switches(&mut code)?;
    let macros = asked.macros(&code.values().map(|x| x.1.as_str()).collect::<Vec<_>>().join("\n"), constants.iter().map(|x| x.0.as_str()).collect(), asked.taken_back()?)?;
    let written = asked.written_out(&code, &macros)?;
    let mut places = vec![];
    if src.fixed.iter().any(|x| own.contains(x.0)) {
        re!(DEFINE, r"\A#define (\w+) ");
        re!(NAME, r"\b[A-Za-z_]\w+\b");
        re!(CALL, r"\b[A-Z][A-Z0-9_]+\([A-Za-z0-9_ +*-]*\)");
        re!(SPACES, r"\s+");
        let said: Vec<String> = code.values().map(|x| plain_code(&x.1)).chain(macros.iter().map(|m| m.splitn(3, ' ').last().unwrap().to_owned())).collect();
        let said = said.join("\n");
        let mut plain: HashSet<String> = macros.iter().filter_map(|x| Some(DEFINE.captures(x)?[1].to_owned())).collect();
        plain.extend(constants.iter().map(|x| &x.0).filter(|w| is_name(w)).cloned());
        let mut names: Vec<String> = NAME.find_iter(&said).map(|m| m.as_str()).filter(|w| plain.contains(*w)).collect::<IndexSet<_>>().into_iter().map(str::to_owned).collect();
        let calls: IndexSet<String> = CALL.find_iter(said.split("#define").next().unwrap()).map(|m| SPACES.replace_all(m.as_str(), " ").into_owned()).collect();
        names.extend(calls.into_iter().filter(|w| macros.iter().any(|m| m.starts_with(&format!("#define {}(", w.split('(').next().unwrap())))));
        places = asked.places(&names, src.fixed)?;
    }
    let mut heads = IndexMap::new();
    for n in manual.keys().chain(inner.keys()) {
        let body = src.bodies[n];
        if let Ok(sig) = signature(&mut types, &mut src, body, &[]) {
            heads.insert(*n, sig);
        }
    }
    let narrow = asked.narrow(&source, console)?;
    let layout: Vec<(i64, i64, Vec<i64>, Vec<i64>)> = layout.and_then(|x| serde_json::from_value(x).ok()).filter(|x: &Vec<_>| x.len() == types.order.len()).ok_or("The comparison could not say how its types are laid out.")?;
    let mut shape = Layout::default();
    for (size, align, offset, bit) in layout {
        shape.size.push(size);
        shape.align.push(align);
        shape.offset.push(offset);
        shape.bit.push(bit);
    }
    let beside = wants.into_iter().filter(|w| !fakes.contains_key(w.as_str()) && src.protos.contains_key(w.as_str())).collect();
    let unit = slashed(unit_file.strip_prefix(root).unwrap_or(&unit_file));
    Ok(Built { manual, plan: Some(Plan { beside, src, types, shape, code, places, macros, written, constants, auto, inner, must, globals, rename, unit, fakes, named: known_fns, elsewhere, alias, variants, own, words: words.into_iter().collect(), all: mine, exports, heads, narrow, coverage }) })
}

/// A function that takes any number of arguments becomes one Rust function for each kind of call, such as Print__ppi4.
fn variants<'a>(types: &mut Types<'a>, src: &mut Source<'a>, fakes: &IndexMap<&'a str, Sig<'a>>, calls: &str) -> Fit<IndexMap<&'a str, IndexMap<String, Sig<'a>>>> {
    re!(MADE, r"(?m)^pub [^\n]*?\bfn (\w+__\w+)\(([^\n]*?)\)(?: ->[^\n]*)? \{$");
    re!(KIND, r": ([^:]+?)(?:, |\z)");
    let hide = |x: &str| x.replace("::", "\0");
    let mut out: IndexMap<&str, IndexMap<String, Sig>> = IndexMap::new();
    let mut used_as: HashMap<String, Vec<String>> = HashMap::new();
    let some: Vec<&str> = fakes.keys().copied().filter(|f| src.protos[f].variadic).collect();
    if !some.is_empty() {
        used_as = MADE.captures_iter(calls).map(|m| (m[1].to_owned(), KIND.captures_iter(&hide(&m[2])).map(|k| k[1].to_owned()).collect())).collect();
    }
    for f in some {
        let all = out.entry(f).or_default();
        for shape in src.shapes.get(f).cloned().unwrap_or_default() {
            let proto = src.protos[f];
            let sig = signature(types, src, proto, &shape)?;
            let takes: Vec<String> = sig.takes.iter().map(|x| hide(&Types::rust(&x.1, ""))).collect();
            let kinds: String = sig.takes.iter().map(|x| match &x.1 { T::Ptr(..) => "p".into(), T::Int(size, _) => format!("i{size}"), T::Enum(_) => "i4".into(), T::Float(_) => "f".into(), _ => "x".to_owned() }).collect();
            let mut name = String::new();
            for i in 1..99 { // *mut i8 and *const u8 are both a p: the second one gets a number. Other cards may have used the name already.
                name = format!("{f}__{kinds}{}", if i > 1 { format!("_{i}") } else { String::new() });
                if *used_as.entry(name.clone()).or_insert_with(|| takes.clone()) == takes {
                    break;
                }
            }
            all.insert(name, sig);
        }
    }
    Ok(out)
}

/// The functions that random inputs do not get through.
pub fn stuck(manual: &IndexMap<&str, String>) -> HashSet<String> {
    manual.iter().filter(|x| x.1.starts_with("random inputs")).map(|x| x.0.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_for_a_function_of_another_card() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("inputs").join("game.c");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "INPUT(Other) { a->x = 1; }\nINPUT(Mine) { a->x = 2; }\nINPUT(Third) {\n    a->x = 3;\n}\n").unwrap();
        let (text, found) = shapes(&file.to_string_lossy(), &[("Mine".to_owned(), HashSet::new())].into_iter().collect(), Default::default()).unwrap();
        assert_eq!(found, HashSet::from(["Mine".to_owned()]));
        assert!(text.contains("a->x = 2;") && !text.contains("a->x = 1;") && !text.contains("a->x = 3;"), "{text}");
    }
}
