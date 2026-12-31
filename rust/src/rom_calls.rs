//! Compares the port of a program that only exists as a GBA or DS ROM with the ROM itself, function by function.
//!
//! `rom_engine/record.c` runs each function of the ROM with many inputs and writes down what it does. The test replays that on the Rust port, which keeps
//! every value at the address where the original has it: `rom_files/gba.rs`.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::cards::{DATA, id, module as module_of, part, strs, test_name, text};
use crate::common::{Res, any_text, ending, plain, stem, tail, write_plain, write_text};
use crate::leash::{Out, Problem, Program as Run};
use crate::lift::{self, Known, Program};
use crate::source::re;
use crate::{cmd, common, compare, json as python, leash, packed, psp_calls, roms};

/// Functions that one recorder does, one after the other.
const PIECE: usize = 12;
/// Sets of inputs that are tried for each function. The useful ones are kept.
const RUNS: u32 = 4000;
pub const BIOS: [(u32, &str); 23] = [(0, "SoftReset"), (1, "RegisterRamReset"), (2, "Halt"), (3, "Stop"), (4, "IntrWait"), (5, "VBlankIntrWait"), (6, "Div"), (7, "DivArm"), (8, "Sqrt"), (9, "ArcTan"), (10, "ArcTan2"), (11, "CpuSet"),
    (12, "CpuFastSet"), (14, "BgAffineSet"), (15, "ObjAffineSet"), (16, "BitUnPack"), (17, "LZ77UnCompWram"), (18, "LZ77UnCompVram"), (19, "HuffUnComp"), (20, "RLUnCompWram"), (21, "RLUnCompVram"), (25, "SoundBias"), (31, "MidiKey2Freq")];
pub const SYSTEM: &str = include_str!("../texts/rom_system.txt");
/// Raise this after every repair that can help ROM cards that were set aside (record.c, gba.rs, lift.rs, the Ghidra scripts): they get another turn by themselves.
/// Finished cards stay as they are.
pub const RECORDER: u32 = 66;
pub const TIMING: u32 = 1;
/// Goes up when the lifter finds out something that finished cards can lack without a test showing it (`outgrown`).
pub const LIFTED: u32 = 3;

/// The number that counts for the cards of this program.
pub fn recorder(data: &Value) -> u32 {
    if psp_calls::is_psp(data) { psp_calls::RECORDER } else { RECORDER }
}

/// What is known of one function of the ROM.
#[derive(Clone, Debug, Default)]
pub struct Function {
    pub name: String,
    pub address: u64,
    pub thumb: bool,
    pub ranges: String,
    pub arguments: Vec<Vec<String>>,
    pub result: i64,
    pub c: String,
    /// Name, address, size and kind of what the pseudo-C names.
    pub memory: Vec<(String, u64, u64, String)>,
    pub gives: Vec<String>,
    pub takes: Vec<String>,
    /// The overlay of a DS that it is in, and those that must be there with it. `address` is then a number (`roms::overlay_number`).
    pub overlays: Vec<u32>,
}

pub type Functions = BTreeMap<u64, Function>;

/// Runs the recorder's own text of an error.
fn said(p: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

/// The file with a DS program as it is in memory after the start: address, length and bytes of each part, filled up to 4. The recorder and the test read it instead of the cartridge.
const IMAGE: &str = ".arm9";

/// The program of a DS's main processor. Overlays are not in it: they take turns at the same addresses, so each has a file of its own next to it.
fn image(rom: &roms::Rom) -> Vec<u8> {
    let parts = std::iter::once((rom.base, &rom.image)).chain(rom.parts.iter().filter(|p| !p.shared).map(|p| (p.at, &p.body)));
    parts.flat_map(|(at, body)| [&at.to_le_bytes()[..], &(body.len() as u32).to_le_bytes(), body, &[0; 3][..body.len().next_multiple_of(4) - body.len()]].concat()).collect()
}

/// The number of an overlay and its file, for those that the recorder has room for.
fn overlay_files(rom: &roms::Rom) -> Vec<(u32, &roms::Part, Vec<u8>)> {
    rom.parts.iter().filter(|p| p.shared).filter_map(|p| {
        let (n, last) = (p.name.strip_prefix("ov")?.parse().ok()?, p.at as u64 + p.body.len() as u64 - 1);
        (roms::overlay_number(n, p.at as u64)? <= roms::overlay_number(n, last)?).then(|| (n, p, [&p.at.to_le_bytes()[..], &(p.body.len() as u32).to_le_bytes(), &p.body, &[0; 3][..p.body.len().next_multiple_of(4) - p.body.len()]].concat()))
    }).collect()
}

/// gba.rs looks for the same name.
fn overlay_file(rom: &Path, n: u32) -> PathBuf {
    rom.with_file_name(format!("ov{n:03}{IMAGE}"))
}

/// The parts of such a file.
fn parts(image: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let (mut out, mut from) = (vec![], 0);
    let word = |at: usize| Some(u32::from_le_bytes(image.get(at..at + 4)?.try_into().ok()?));
    while let (Some(at), Some(n)) = (word(from), word(from + 4)) {
        let Some(body) = image.get(from + 8..from + 8 + n as usize) else { break };
        out.push((at, body.to_vec()));
        from += 8 + (n as usize).next_multiple_of(4);
    }
    out
}

fn is_nds(file: &Path) -> bool {
    [".nds", IMAGE].contains(&ending(file).as_str())
}

/// Whether the cards are those of a DS game.
pub fn of_nds(data: &Value) -> bool {
    is_nds(Path::new(text(data, "source")))
}

/// What a model must know to port functions of this console.
pub fn system(nds: bool) -> String {
    if !nds { return SYSTEM.into() }
    SYSTEM.replacen("a GBA game", "a Nintendo DS game", 1)
}

/// The recorder for the GBA, compiled for this PC. It is made again only when its source changes.
pub fn engine() -> Res<PathBuf> {
    engine_for(false)
}

pub fn engine_for(nds: bool) -> Res<PathBuf> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let root = common::root()?;
    let processor = root.join("headless").join("gba").join("mgba");
    let code: Vec<PathBuf> = std::iter::once(packed::folder(&root)?.join("rom_engine").join("record.c")).chain(["arm.c", "isa-arm.c", "isa-thumb.c"].map(|n| processor.join("src").join("arm").join(n))).collect();
    if let Some(missing) = code.iter().find(|x| !x.is_file()) {
        let place = processor.parent().unwrap();
        return Err(format!("{} is missing. The recorder needs the source of the GBA emulator in {}: python {}", missing.display(), place.display(), place.join("build.py").display()));
    }
    let all = code.iter().map(|x| std::fs::read(x).map_err(said(x))).collect::<Res<Vec<_>>>()?.concat();
    let folder = root.join("output").join("engines");
    let name = if nds { "record9-" } else { "record-" };
    let program = folder.join(format!("{name}{}.exe", &hex(&Sha256::digest(all))[..12]));
    if program.is_file() {
        return Ok(program);
    }
    std::fs::create_dir_all(&folder).map_err(said(&folder))?;
    let headers: Vec<String> = common::c_headers().iter().map(|x| x.to_string_lossy().into_owned()).collect();
    let half = folder.join(format!("{}.{}.tmp.exe", stem(&program), std::process::id()));
    let tmp = tempfile::Builder::new().prefix("rom2rust-engine-").tempdir().map_err(|e| e.to_string())?;
    let mut build: Vec<OsString> = cmd![common::clang()?, "--target=x86_64-pc-windows-msvc", "-O2", "-w", "-D_CRT_SECURE_NO_WARNINGS", "-DNOMINMAX", "-DWIN32_LEAN_AND_MEAN", "-DM_CORE_GBA", "-I", processor.join("include"), "-I", processor.join("src")];
    if nds {
        build.push("-DNDS".into());
    }
    build.extend(compare::windows(&headers));
    build.push("-c".into());
    build.extend(code.iter().map(OsString::from));
    let mut link: Vec<OsString> = compare::linker(&headers)?.into_iter().filter(|x| x != "/DLL" && x != "/DYNAMICBASE:NO" && !x.to_string_lossy().starts_with("/BASE:")).collect();
    link.extend(code.iter().map(|x| tmp.path().join(stem(x) + ".o").into()));
    link.extend(cmd!["libcmt.lib", "/SUBSYSTEM:CONSOLE", format!("/OUT:{}", half.display())]);
    for cmd in [build, link] {
        let done = leash::output(&cmd, tmp.path(), 300)?;
        if done.code != 0 {
            return Err(format!("The recorder does not compile:\n{}", tail(&done.text, 1500)));
        }
    }
    if let Err(e) = std::fs::rename(&half, &program) { // another run made it at the same time, and uses it already
        if !program.is_file() {
            return Err(said(&program)(e));
        }
        let _ = std::fs::remove_file(&half);
    }
    for old in std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path()) {
        let file = common::file_name(&old);
        let age = std::fs::metadata(&old).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if file.starts_with(name) && file.ends_with(".exe") && old != program && age.is_some_and(|a| a.as_secs() > 600) {
            let _ = std::fs::remove_file(old); // another run may be tidying up as well
        }
    }
    Ok(program)
}

// ---- The pseudo-C ----

re!(TOKEN, r#"(?s)/\*.*?\*/|\s+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])+'|<<=|>>=|<<|>>|&&|\|\||->|\+\+|--|[-+*/%&|^<>=!]=|\w+|."#);
re!(COMMENT, r"(?s)/\*.*?\*/");

/// Which operation goes first.
fn tie(x: &str) -> u8 {
    match x { "*" | "/" | "%" => 1, "+" | "-" => 2, "<<" | ">>" => 3, "&" => 4, "^" => 5, "|" => 6, _ => 0 }
}

fn space(x: &str) -> bool {
    x.starts_with("/*") || !x.is_empty() && x.chars().all(char::is_whitespace)
}

fn opens(x: &str) -> bool {
    matches!(x, "(" | "[" | "{")
}

fn closes(x: &str) -> bool {
    matches!(x, ")" | "]" | "}")
}

/// Brackets around a calculation inside a shift, &, ^ or |. The C is right without them, but a + b >> 3 is easily read as a + (b >> 3).
pub fn brackets(c: &str) -> String {
    let Some(start) = c.find('{') else { return c.into() };
    let t: Vec<&str> = TOKEN.find_iter(&c[start..]).map(|m| m.as_str()).collect();
    // The operations between two values. A * or & or - in front of a value is something else.
    let (mut ties, mut before) = (vec![0; t.len()], "");
    for (i, x) in t.iter().enumerate() {
        if space(x) {
            continue;
        }
        let value = matches!(before, ")" | "]") || before.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '"'));
        if tie(x) > 0 && value && !matches!(before, "return" | "case") && !cast(&t, i, before) {
            ties[i] = tie(x);
        }
        before = x;
    }
    let (mut opened, mut closed) = (vec![0; t.len()], vec![0; t.len()]);
    let next = |mut i: usize, right: bool| loop {
        i = if right { i + 1 } else { i.wrapping_sub(1) };
        if t.get(i).is_none_or(|x| !space(x)) {
            break i;
        }
    };
    let ends = |x: &str| matches!(x, "," | ";" | "?" | ":" | "=" | "<" | ">" | "&&" | "||" | "return") || x.len() > 1 && x.ends_with('=') && x.starts_with(['<', '>', '=', '!', '+', '-', '*', '/', '%', '&', '|', '^']);
    for i in (0..t.len()).filter(|i| ties[*i] >= 3) {
        for right in [false, true] {
            let (mut k, mut depth, mut inner, mut last) = (i, 0, false, i);
            loop {
                k = if right { k + 1 } else { k.wrapping_sub(1) };
                let Some(x) = t.get(k) else { break };
                if if right { opens(x) } else { closes(x) } {
                    depth += 1;
                } else if if right { closes(x) } else { opens(x) } {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if depth == 0 && (ties[k] >= ties[i] || ties[k] == 0 && ends(x)) {
                    break;
                } else if depth == 0 && ties[k] > 1 {
                    inner = true;
                }
                if !space(x) {
                    last = k;
                }
            }
            if inner {
                let (a, b) = if right { (next(i, true), last) } else { (last, next(i, false)) };
                opened[a] += 1;
                closed[b] += 1;
            }
        }
    }
    let mut out = c[..start].to_owned();
    for ((a, x), b) in opened.iter().zip(&t).zip(&closed) {
        out.extend(std::iter::repeat_n('(', *a));
        out += x;
        out.extend(std::iter::repeat_n(')', *b));
    }
    out
}

/// Is the bracket in front of this * & or - only a type, as in (short *)&x or (int)-x?
fn cast(t: &[&str], i: usize, before: &str) -> bool {
    re!(TYPE, r"\A(?:(?:u?(?:int|short|long|char)|byte|bool|undefined\d?|code|longlong|ulonglong|sbyte|word|dword|float|double)(?:\s*\*)*)\z");
    if before != ")" {
        return false;
    }
    let mut k = (0..i).rev().find(|k| t[*k] == ")").unwrap_or(0);
    let end = k;
    while k > 0 && t[k - 1] != "(" {
        k -= 1;
        if matches!(t[k], ")" | "]") {
            return false;
        }
    }
    TYPE.is_match(t[k..end].concat().trim())
}

/// GBA functions return with pop {r1}; bx r1. Ghidra takes the return address in that register for a part of the result. Returns the corrected C and the size of the result.
pub fn tidy(c: &str, result: i64) -> (String, i64) {
    re!(LINK, r"\bin_lr\b");
    re!(RETURN, r"\breturn\b([^;]*);");
    re!(SPACE, r"\s+");
    re!(FIRST, r"(?m)^\w+(?:\s*\*)?(\s*\w+\s*\()");
    re!(PLAIN_FIRST, r"(?m)^\w+(\s*\w+\s*\()");
    re!(BARE, r"\breturn\s+in_lr;");
    re!(BOTH, r"(?s)\breturn\s+CONCAT44\(in_lr,(.*?)\);");
    re!(DECLARED, r"(?m)^\s*\w+ in_lr;\n");
    if !LINK.is_match(c) {
        return (c.into(), result);
    }
    let (mut c, mut result) = (c.to_owned(), result);
    let bare = COMMENT.replace_all(&c, "").into_owned();
    let gives: Vec<String> = RETURN.captures_iter(&bare).map(|m| SPACE.replace_all(&m[1], "").into_owned()).collect();
    if !gives.is_empty() && gives.iter().all(|x| x == "in_lr") {
        c = BARE.replace_all(&FIRST.replace(&c, "void$1"), "return;").into_owned();
        result = 0;
    } else if result == 8 && !gives.is_empty() && gives.iter().all(|x| x.starts_with("CONCAT44(in_lr,")) {
        c = BOTH.replace_all(&PLAIN_FIRST.replace(&c, "undefined4$1"), "return $1;").into_owned();
        result = 4;
    }
    if LINK.find_iter(&c).count() == 1 { // only its declaration is left
        c = DECLARED.replace_all(&c, "").into_owned();
    }
    (c, result)
}

fn address(x: &str) -> Res<u64> {
    let last = x.rsplit(':').next().unwrap_or("");
    u64::from_str_radix(last.trim_start_matches("0x"), 16).map_err(|_| format!("{x} is not an address"))
}

/// The pseudo-C of each function, by address or by its number in an overlay.
pub fn recovered(text: &str) -> HashMap<u64, String> {
    re!(HEAD, r"(?m)^// address ((?:\w+:+)?[0-9a-f]+), \d+ bytes\n");
    let heads: Vec<_> = HEAD.captures_iter(text).map(|m| (m.get(0).unwrap().range(), m[1].to_owned())).collect();
    let ends = heads.iter().skip(1).map(|x| x.0.start).chain([text.len()]);
    heads.iter().zip(ends).filter_map(|((at, a), end)| Some((match roms::overlay_address(a) { Some((n, at)) => roms::overlay_number(n, at)?, None => address(a).ok()? }, text[at.end..end].trim().to_owned()))).collect()
}

/// Whether this name stands in the text as a word of its own.
fn has_word(text: &str, name: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let edge = |a: Option<char>, b: Option<char>| word(a) != word(b);
    text.match_indices(name).any(|(at, _)| edge(text[..at].chars().next_back(), name.chars().next()) && edge(name.chars().next_back(), text[at + name.len()..].chars().next()))
}

type Read = (PathBuf, Vec<SystemTime>, Arc<Functions>);
/// Reading these files takes long, and every card asks for them several times.
static READ: Mutex<Vec<Read>> = Mutex::new(vec![]);

/// What is known of every function of the ROM, by address. `folder` has the files that Ghidra wrote.
pub fn functions(folder: &Path) -> Res<Functions> {
    let files = ["recovered.c", "functions.tsv", "memory.tsv"].map(|x| folder.join(x));
    let overlays = lift::overlays(folder);
    let changed = files.iter().chain((!overlays.is_empty()).then_some(&folder.join(lift::OVERLAYS))).map(|p| std::fs::metadata(p).and_then(|m| m.modified()).map_err(said(p))).collect::<Res<Vec<_>>>()?;
    let mut kept = READ.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = kept.iter().find(|x| x.0 == folder && x.1 == changed) {
        return Ok((*found.2).clone());
    }
    let all = read_functions(&files, &overlays)?;
    if kept.len() > 1 {
        kept.remove(0);
    }
    kept.push((folder.into(), changed, Arc::new(all.clone())));
    Ok(all)
}

fn read_functions(files: &[PathBuf; 3], overlays: &lift::Overlays) -> Res<Functions> {
    re!(THUNK, r"\bthunk_(\w)");
    re!(OVERLAY, r"\w+::");
    re!(PLACE, r"\A[rs](\d+):");
    re!(USED, r"(?:[=(),+\-*/%&|^<>!~?]|\breturn)\s*(\w+)\(");
    re!(VOID, r"(?m)^void(\s+\w+\s*\()");
    let (c, mut out) = (recovered(&any_text(&files[0])?), Functions::new());
    let short = |row: &str| format!("a line of the split is not complete: {}", common::head(row, 80));
    for row in any_text(&files[1])?.lines() {
        let [name, at, mode, ranges, arguments, result] = row.split('\t').collect::<Vec<_>>()[..] else { return Err(short(row)) };
        let Some(address) = lift::spot(at, overlays)? else { continue }; // in an overlay that is not known
        let (text, size) = tidy(&THUNK.replace_all(c.get(&address).map_or("", |x| x), "${1}"), result.parse().map_err(|_| short(row))?); // a bridge between Thumb and ARM code is no function of its own
        // An argument of 8 bytes is in two registers. The lower number has the lower half.
        let parts = |p: &str| {
            let mut some: Vec<String> = p.split('+').filter(|x| !x.is_empty()).map(Into::into).collect();
            some.sort_by_key(|x| (x.starts_with('s'), PLACE.captures(x).and_then(|m| m[1].parse().ok()).unwrap_or(99)));
            some
        };
        let arguments = if arguments == "-" { vec![] } else { arguments.split(',').map(parts).collect() };
        out.insert(address, Function { name: name.replace("::", "__"), address, // `switchdataD_ov021::021d0e58` is no name in Rust
            thumb: mode == "T", ranges: OVERLAY.replace_all(ranges, "").into(), arguments, result: size, c: brackets(&if name.contains("::") { text.replace(name, &name.replace("::", "__")) } else { text }), overlays: roms::overlay_of(address).into_iter().collect(), ..Default::default() });
    }
    for row in any_text(&files[2])?.lines() {
        let [at, name, place, size, kind] = row.split('\t').collect::<Vec<_>>()[..] else { return Err(short(row)) };
        let Some(at) = lift::spot(at, overlays)? else { continue };
        if let Some(f) = out.get_mut(&at) && if name.starts_with('"') { f.c.contains(name) } else { has_word(&f.c, name) } {
            let size = if size == "-1" { if kind.starts_with("unicode") { "2" } else { "1" } } else { size }; // Ghidra knows no length for a text: one item is a letter
            f.memory.push((name.into(), address(place)?, size.parse().map_err(|_| short(row))?, kind.into()));
        }
    }
    // The decompiler takes a function for void when it only passes on what another one returned. Its callers know better.
    let used: HashSet<String> = out.values().flat_map(|f| { let bare = COMMENT.replace_all(&f.c, "").into_owned(); USED.captures_iter(&bare).map(|m| m[1].to_owned()).collect::<Vec<_>>() }).collect();
    for f in out.values_mut().filter(|f| f.result == 0 && used.contains(&f.name)) {
        if let Some(at) = VOID.find(&f.c).map(|m| m.start()) {
            f.result = 4;
            f.c = format!("/* The decompiler takes it for void, but callers use its result: what register r0 has at the end. Usually that is what a function called here has returned. */\n{}undefined4{}", &f.c[..at], &f.c[at + 4..]);
        }
    }
    Ok(out)
}

impl Function {
    fn slots(&self) -> impl Iterator<Item = &String> {
        self.arguments.iter().flatten()
    }

    /// Where it is when the program runs.
    pub fn at(&self) -> u64 {
        if self.overlays.is_empty() { self.address } else { roms::overlay_place(self.address) }
    }

    /// Why this function cannot be called by itself, or nothing.
    pub fn odd(&self) -> Option<&'static str> {
        re!(SLOT, r"\A(?:r(?:[0-9]|1[0-2])|s(\d+)):[1-4]\*?\z");
        let known = |x: &String| SLOT.captures(x).is_some_and(|m| m.get(1).is_none_or(|n| n.as_str().parse::<u32>().is_ok_and(|n| n <= 60)));
        (self.slots().count() > 20 || !self.slots().all(known)).then_some("it takes its arguments in a way that the recorder does not know")
    }

    fn line(&self, wanted: bool) -> String {
        let slots: Vec<&str> = if self.odd().is_none() { self.slots().map(|x| x.as_str()).collect() } else { vec![] };
        let ranges: String = self.ranges.chars().filter(|c| matches!(c, '0'..='9' | 'a'..='f' | ',' | '-')).collect();
        format!("{:08x}\t{}\t{}\t{ranges}\t{}\t{}\t{:x}\t{:x}\n", self.at(), if self.thumb { "T" } else { "A" }, wanted as u8, if slots.is_empty() { "-".into() } else { slots.join(",") }, self.result, bits(&self.gives), bits(&self.takes))
    }

    /// The arguments with their types, and the result.
    fn signature(&self) -> (String, &'static str) {
        let given = self.arguments.iter().enumerate().map(|(i, p)| format!(", param_{}: {}", i + 1, if p.len() == 2 { "u64" } else { "u32" })).collect();
        (given, if self.result == 0 { "" } else if self.result > 4 { " -> u64" } else { " -> u32" })
    }

    fn words(&self) -> String {
        self.arguments.iter().enumerate().map(|(i, p)| (i + 1, p.len())).map(|(i, n)| if n == 2 { format!("param_{i} as u32, (param_{i} >> 32) as u32") } else { format!("param_{i}") }).collect::<Vec<_>>().join(", ")
    }

    /// Registers from r4 on that this function takes something in: only code that was written by hand does. In the order of the recorder.
    fn takes(&self) -> Vec<&str> {
        let mut all: Vec<&str> = self.takes.iter().map(|x| x.as_str()).collect();
        all.sort_by_key(|x| x[1..].parse::<u32>().unwrap_or(0));
        all.truncate(20usize.saturating_sub(self.slots().count()));
        all
    }

    /// Calls the port with its arguments from a list of 32-bit values.
    fn run(&self, module: &str, test: bool) -> String {
        let (mut k, mut given) = (0, String::new());
        for p in &self.arguments {
            given += &if p.len() == 2 { format!(", a[{k}] as u64 | (a[{}] as u64) << 32", k + 1) } else { format!(", a[{k}]") };
            k += p.len();
        }
        let call = format!("crate::{module}::{}(m{given})", self.name);
        let kept: String = if test { self.takes().iter().enumerate().map(|(i, x)| format!("m.kept[{}] = a[{}]; ", &x[1..], k + i)).collect() } else { String::new() };
        match (self.result != 0, kept.is_empty()) {
            (true, false) => format!("{{ {kept}{call} as u64 }}"),
            (true, true) => format!("{call} as u64"),
            _ => format!("{{ {kept}{call}; 0 }}"),
        }
    }

    /// The addresses and sizes behind the names in the pseudo-C.
    fn memory(&self) -> String {
        let rows: Vec<String> = self.memory.iter().map(|(name, at, size, kind)| if name.starts_with('"') {
            format!("   {name} is 0x{at:08x}")
        } else {
            let (many, times) = if *size > 1 { ("s", format!(" * {size}")) } else { ("", String::new()) };
            format!("   &{name} is 0x{at:08x}. {name} is a {kind}: {size} byte{many}, (&{name})[n] and &{name} + n are at 0x{at:08x} + n{times}")
        }).collect();
        if rows.is_empty() { String::new() } else { format!("/* Memory:\n{} */\n", rows.join("\n")) }
    }

    /// Arguments in registers that Ghidra did not find.
    fn reveal(&mut self, bits: u32) {
        let have: Vec<&str> = self.slots().map(|x| x.split(':').next().unwrap_or("")).collect();
        let new: Vec<String> = (0..4).filter(|i| bits >> i & 1 == 1).map(|i| format!("r{i}")).filter(|x| !have.contains(&x.as_str())).collect();
        if new.is_empty() || have.iter().any(|x| x.starts_with('s')) { // it would change the numbers of the others
            return;
        }
        let n = self.arguments.len();
        let says: Vec<String> = new.iter().enumerate().map(|(i, x)| format!("/* It also takes param_{}, in register {x}. The decompiler did not see that: a value without a source, or a missing argument in a call, is this one. */", n + i + 1)).collect();
        self.arguments.extend(new.iter().map(|x| vec![format!("{x}:4")]));
        self.c = format!("{}\n{}", says.join("\n"), self.c);
    }

    pub fn known(&self) -> Known {
        Known { address: self.address, arguments: self.arguments.clone(), result: self.result }
    }
}

fn bits(names: &[String]) -> u32 {
    names.iter().filter_map(|x| x.strip_prefix('r')?.parse::<u32>().ok()).fold(0, |all, n| all | 1 << n)
}

pub fn for_lift(known: &Functions) -> BTreeMap<u64, Known> {
    known.iter().map(|(a, f)| (*a, f.known())).collect()
}

// ---- What the ROM does ----

/// What the recorder says about a function.
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub cases: u64,
    pub reached: u64,
    pub all: u64,
    /// How often it was fine, used a wrong address, did not end, got lost, was too big, or brought the recorder down.
    pub ends: Vec<u64>,
    pub unstable: u64,
    pub why: u32,
    stuck: String,
    full: String,
}

/// Runs these functions and writes a file of records for each. Several at a time, in their own processes.
#[allow(clippy::too_many_arguments)]
pub fn record(rom: &Path, base: u32, known: &Functions, wanted: &[u64], out: &Path, snapshot: &str, runs: u32, over: &(dyn Fn() -> bool + Sync)) -> Res<IndexMap<u64, Record>> {
    let program = engine_for(is_nds(rom))?;
    let mut together: BTreeMap<&[u32], Vec<u64>> = BTreeMap::new(); // what is in memory at the same time
    for a in wanted {
        together.entry(known.get(a).map_or(&[], |f| &f.overlays)).or_default().push(*a);
    }
    let copies: Vec<String> = if base == 0x0800_0000 { roms::copied(&std::fs::read(rom).map_err(said(rom))?, snapshot)?.iter().map(|x| format!("{:x},{:x},{:x}", x.0, x.1, x.2)).collect() } else { vec![] };
    let (mut places, mut pieces) = (vec![], vec![]);
    for (overlays, wanted) in &together {
        let (mut image, mut to) = (rom.to_owned(), out.to_owned());
        if !overlays.is_empty() {
            to = out.join(format!("with{}", places.len()));
            std::fs::create_dir_all(&to).map_err(said(&to))?;
            image = to.join(format!("program{IMAGE}"));
            let files = std::iter::once(rom.to_owned()).chain(overlays.iter().map(|n| overlay_file(rom, *n)));
            let whole = files.map(|x| std::fs::read(&x).map_err(said(&x))).collect::<Res<Vec<_>>>()?.concat();
            std::fs::write(&image, whole).map_err(said(&image))?;
        }
        let count = if wanted.len() < PIECE * 8 { 8 } else { wanted.len().div_ceil(PIECE) }; // small ones: a few slow functions must not hold up a whole round
        pieces.extend((0..count).map(|k| (places.len(), wanted.iter().skip(k).step_by(count).copied().collect::<Vec<_>>())).filter(|x| !x.1.is_empty()));
        places.push((image, to));
    }
    let runs_of: Vec<Recorder> = places.iter().map(|(rom, out)| Recorder { program: program.clone(), rom, base, known, out, snapshot, runs, copies: copies.clone() }).collect();
    let done = compare::each((crate::cards::threads() / 2).clamp(1, pieces.len().max(1)), pieces.len(), |k| if over() { Ok(vec![]) } else { runs_of[pieces[k].0].attempt(&pieces[k].1, k.to_string()) });
    let mut all = IndexMap::new();
    for (rows, (k, asked)) in done.into_iter().zip(&pieces) {
        for row in rows? {
            let x: Vec<&str> = row.split('\t').collect();
            if x.len() < 10 {
                return Err(format!("The recorder said something odd: {}", common::head(&row, 200)));
            }
            let number = |i: usize| x[i].parse::<u64>().map_err(|_| format!("The recorder said something odd: {}", common::head(&row, 200)));
            let place = address(x[0])?;
            let which = asked.iter().copied().find(|a| known.get(a).is_some_and(|f| f.at() == place)).unwrap_or(place);
            if which != place && number(1)? > 0 {
                let from = runs_of[*k].out.join(format!("{place:08x}.rec"));
                std::fs::rename(&from, out.join(format!("{which:08x}.rec"))).map_err(said(&from))?;
            }
            all.insert(which, Record { cases: number(1)?, reached: number(2)?, all: number(3)?, ends: x[5].split(',').filter_map(|n| n.parse().ok()).collect(), unstable: number(6)?, why: address(x[7])? as u32,
                stuck: x[9].into(), full: x.get(10).map_or(String::new(), |x| x.to_string()) });
        }
    }
    Ok(all)
}

struct Recorder<'a> { program: PathBuf, rom: &'a Path, base: u32, known: &'a Functions, out: &'a Path, snapshot: &'a str, runs: u32, copies: Vec<String> }

impl Recorder<'_> {
    /// When the recorder itself crashes, only the function that did it is lost.
    fn attempt(&self, mine: &[u64], name: String) -> Res<Vec<String>> {
        let (some, listed) = (mine.iter().collect::<HashSet<_>>(), self.out.join(format!("functions{name}.tsv")));
        let overlays = mine.first().and_then(|a| self.known.get(a)).map_or(&[][..], |f| &f.overlays);
        let mut there: Vec<&Function> = self.known.values().filter(|f| f.overlays.first().is_none_or(|n| overlays.contains(n))).collect(); // what can be in memory with them
        there.sort_by_key(|f| f.at());
        write_text(&listed, &there.iter().map(|f| f.line(some.contains(&f.address))).collect::<String>())?;
        let mut args = cmd![self.rom, format!("{:08x}", self.base), &listed, self.out, self.runs.to_string()];
        if !self.snapshot.is_empty() || !self.copies.is_empty() {
            args.push(if self.snapshot.is_empty() { "-".into() } else { self.snapshot.into() });
            args.extend(self.copies.iter().map(OsString::from));
        }
        // Each function stops by itself after 4 + 3 seconds a turn, and most need a fraction of one.
        let (code, out, err) = match Run::new(&self.program).args(args).out(Out::Kept).at_most(Duration::from_secs(60 + 8 * mine.len() as u64)).run() {
            Ok(done) => (done.code, done.out, done.err),
            Err(Problem::TooSlow) => (0xC000_0000, vec![], vec![]), // it hangs: just as with a crash, only one function pays for that
            Err(e) => return Err(format!("The recorder does not start: {e}")),
        };
        if code == 0 {
            return Ok(String::from_utf8_lossy(&out).lines().map(Into::into).collect());
        }
        if code < 0xC000_0000 { // it said why, and that counts for all of them
            return Err(format!("The recorder stopped ({code}): {}", tail(String::from_utf8_lossy(&err).trim(), 600)));
        }
        if mine.len() == 1 {
            return Ok(vec![format!("{:08x}\t0\t0\t0\t0\t0,0,0,0,0,1\t0\t0\t\t00000000 00000000", roms::overlay_place(mine[0]))]);
        }
        let (a, b) = mine.split_at(mine.len() / 2);
        let mut all = self.attempt(a, format!("{name}a"))?;
        all.extend(self.attempt(b, format!("{name}b"))?);
        Ok(all)
    }
}

/// Why there are no records of a function.
fn failed(r: &Record) -> String {
    let end = |i: usize| r.ends.get(i).copied().unwrap_or(0);
    if r.unstable > 0 {
        return "it reads registers or stack that nobody gave it, so it belongs to another function or was written in assembly".into();
    }
    if end(5) > 0 {
        return "the recorder itself stopped while it ran this function".into();
    }
    let (at, fault) = r.stuck.split_once(' ').unwrap_or((&r.stuck, ""));
    match crate::source::first_max(&[1, 2, 3, 4], end) {
        1 => format!("no input was found that it can run with: at {at} it uses the address 0x{fault}, where there is no memory"),
        2 => "it never ends by itself: it waits for something, or runs the whole program".into(),
        3 => format!("the recorder lost execution or stack state near {at}"),
        _ => format!("it needs more than the recorder has room for: {}", if r.full.is_empty() { "memory" } else { &r.full }),
    }
}

// ---- The files ----

/// rom_calls.rs: a method of Gba for each function of the ROM, and where the finished ports are.
pub fn calls_file(known: &Functions, ported: &BTreeMap<u64, String>) -> String {
    calls_file_with_alt(known, ported, &[])
}

/// Parses the actual `pub fn <name>(m: &mut Gba, ...)` signature from an existing preserved module file
/// so `rom_calls.rs` still compiles when Ghidra re-infers a different arity for an untouched `done` card.
fn existing_call(src: &str, name: &str, module: &str) -> Option<String> {
    re!(DEF, r"(?m)^pub fn ([A-Za-z0-9_]+)\(([^)]*)\)(?:\s*->\s*(u32|u64))?\s*\{");
    for cap in DEF.captures_iter(src) {
        if &cap[1] != name { continue; }
        let (mut k, mut given) = (0usize, String::new());
        for part in cap[2].split(',').skip(1) {
            let part = part.trim();
            if part.is_empty() { continue; }
            if part.ends_with("u64") {
                given += &format!(", a.get({k}).copied().unwrap_or(0) as u64 | (a.get({}).copied().unwrap_or(0) as u64) << 32", k + 1);
                k += 2;
            } else {
                given += &format!(", a.get({k}).copied().unwrap_or(0)");
                k += 1;
            }
        }
        let call = format!("crate::{module}::{name}(m{given})");
        return Some(match cap.get(3).map(|m| m.as_str()) {
            None => format!("{{ {call}; 0 }}"),
            Some("u64") => call,
            Some(_) => format!("{call} as u64"),
        });
    }
    None
}

pub fn calls_file_with_alt(known: &Functions, ported: &BTreeMap<u64, String>, alt: &[(u64, usize, i64, String)]) -> String {
    calls_file_with_existing(known, ported, alt, &BTreeMap::new())
}

fn calls_file_with_existing(known: &Functions, ported: &BTreeMap<u64, String>, alt: &[(u64, usize, i64, String)], existing: &BTreeMap<u64, String>) -> String {
    let mut out: Vec<String> = ["//! Every function of the ROM. Written by the pipeline, do not change it.", "#![allow(non_snake_case, unused, clippy::all)]", "use crate::gba::{Gba, Ported};", "", "impl Gba {"].map(Into::into).into();
    let mut lists: IndexMap<String, Vec<String>> = IndexMap::new();
    for f in known.values().filter(|f| f.odd().is_none()) {
        let (given, gives) = f.signature();
        let end = if gives.ends_with("u64") { "" } else if gives.is_empty() { ";" } else { " as u32" };
        out.push(format!("    pub fn {}(&mut self{given}){gives} {{ self.call(0x{:08x}u32, &[{}]){end} }}", f.name, f.at(), f.words()));
        let slot = |x: &String| { let (a, b) = x.split_once(':').unwrap_or((x, "")); format!("({}, {}, {})", a.starts_with('s'), &a[1..], &b[..1]) };
        lists.entry(f.slots().map(slot).collect::<Vec<_>>().join(", ")).or_default().push(format!("0x{:08x}", f.address));
    }
    out.extend(["}", "", "/// The port of the function at this address.", "pub fn ported(address: u32) -> Option<Ported> {", "    Some(match address {"].map(Into::into));
    out.extend(ported.iter().filter_map(|(a, module)| {
        let call = existing.get(a).cloned().or_else(|| Some(known.get(a)?.run(module, false)))?;
        Some(format!("        0x{a:08x} => |m, a| {call},"))
    }));
    for &(entry, argc, result, _) in alt {
        let args = (0..argc).map(|i| format!("a[{i}]")).collect::<Vec<_>>().join(", ");
        let sep = if argc > 0 { ", " } else { "" };
        let call = format!("alt_entries::alt_{entry:08x}(m{sep}{args})");
        let wrap = if result == 0 { format!("{{ {call}; 0 }}") } else { format!("{call} as u64") };
        out.push(format!("        0x{entry:08x} => |m, a| {wrap},"));
    }
    out.extend(["        _ => return None,", "    })", "}", "", "/// The arguments of the function at this address: on the stack or in a register, which one, how many bytes.", "pub fn takes(address: u32) -> &'static [(bool, u8, u8)] {", "    match address {"].map(Into::into));
    let usual = "(false, 0, 4), (false, 1, 4), (false, 2, 4), (false, 3, 4)";
    out.extend(lists.iter().filter(|(x, _)| *x != usual).map(|(x, at)| format!("        {} => &[{x}],", at.join(" | "))));
    out.extend([format!("        _ => &[{usual}],"), "    }".into(), "}".into()].map(Into::into));
    let of = |thumb: bool| known.values().filter(|f| f.thumb == thumb).map(|f| format!("0x{:08x}", f.address)).collect::<Vec<_>>().join(" | ");
    out.extend(["", "/// Whether the function at this address is Thumb code. None: no function is known there.", "pub fn thumb(address: u32) -> Option<bool> {", "    match address {"].map(Into::into));
    out.extend([true, false].iter().map(|t| (t, of(*t))).filter(|(_, at)| !at.is_empty()).map(|(t, at)| format!("        {at} => Some({t}),")));
    out.extend(["        _ => None,", "    }", "}"].map(Into::into));
    if !alt.is_empty() {
        out.extend([String::new(), "#[allow(non_snake_case, non_upper_case_globals, unused, clippy::all)]".into(), "mod alt_entries {".into(), "    use crate::gba::*;".into()]);
        for (entry, argc, result, body) in alt {
            let params = (1..=*argc).map(|i| format!("param_{i}: u32")).collect::<Vec<_>>().join(", ");
            let sep = if *argc > 0 { ", " } else { "" };
            let ret = if *result == 0 { "" } else if *result > 4 { " -> u64" } else { " -> u32" };
            out.push(format!("    pub fn alt_{entry:08x}(m: &mut Gba{sep}{params}){ret} {{"));
            out.extend(body.lines().map(|l| format!("    {l}")));
            out.push("    }".into());
        }
        out.push("}".into());
    }
    out.push(String::new());
    out.join("\n")
}

/// The file that is to be filled in: the functions of this card with their pseudo-C, and what they call.
pub fn stub(cid: &str, mine: &[&Function], known: &Functions) -> String {
    re!(WORD, r"\b\w+\b");
    let names: HashMap<&str, &Function> = known.values().map(|f| (f.name.as_str(), f)).collect();
    let words: IndexSet<&str> = mine.iter().flat_map(|f| WORD.find_iter(&f.c).map(|m| m.as_str())).collect();
    let mut rows = vec![format!("//! {cid}: ported from the ROM. Fill in the functions, nothing else. The guide is in GUIDE.md."),
        "#![allow(non_snake_case, non_upper_case_globals, unused, clippy::all)]".into(), "use crate::gba::*;".into(), "// Functions of the ROM. Call them on m:".into()];
    for f in words.iter().filter_map(|w| names.get(w)).filter(|f| f.odd().is_none()) {
        let (given, gives) = f.signature();
        rows.push(format!("//   {0} is m.{0}({1}){gives}", f.name, given.strip_prefix(", ").unwrap_or("")));
    }
    for f in mine {
        let (given, gives) = f.signature();
        rows.extend([String::new(), format!("// address {:08x}", f.at())]);
        rows.extend((f.memory() + &f.c).split('\n').map(|x| if x.is_empty() { "//".into() } else { format!("// {x}") }));
        rows.extend([format!("pub fn {}(m: &mut Gba{given}){gives} {{", f.name), format!("    todo!(\"port {}\")", f.name), "}".into()]);
    }
    rows.join("\n") + "\n"
}

fn percent(r: &Record) -> u64 {
    100 * r.reached / r.all.max(1)
}

#[allow(clippy::too_many_arguments)]
fn rust_test(name: &str, krate: &str, module: &str, rom: &Path, base: u32, mine: &[&Function], done: &IndexMap<u64, Record>) -> String {
    let rom = python::readable(&rom.to_string_lossy().replace('\\', "/").into());
    let mut rows = vec!["// Compares the ports of this card with what the ROM did. Written by the pipeline, do not change it.".into(), "#![allow(non_snake_case)]".into(), format!("use ::{krate}::{{gba::Check, {module} as this_card, rom_calls::ported}};"), String::new(),
        "fn check() -> Check {".into(), format!("    Check::new({rom}, 0x{base:08x}, concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/original/{name}.rec\"), ported)"), "}".into()];
    for f in mine {
        let r = &done[&f.address];
        let there = if f.overlays.is_empty() { String::new() } else { format!(".overlays(&{:?})", f.overlays) };
        rows.extend([String::new(), format!("/// {} sets of inputs reach {}% of it.", r.cases, percent(r)), "#[test]".into(), format!("fn {}() {{", f.name),
            format!("    check(){there}.run(\"{}\", 0x{:08x}, {}, |m, a| {});", f.name, f.address, f.result, f.run("this_card", true).replace("crate::", "")), "}".into()]);
    }
    rows.join("\n") + "\n"
}

/// Cards of a GBA or DS ROM can be compared with the ROM itself.
pub fn from_rom(data: &Value, c: &Value) -> bool {
    if c["recovered"] == true && psp_calls::is_psp(data) { return true }
    c["recovered"] == true && [".gba", ".agb", ".nds"].contains(&ending(Path::new(text(data, "source"))).as_str()) && Path::new(text(data, "root")).join("memory.tsv").is_file()
}

/// What all cards of a ROM share.
pub struct Whole {
    pub known: Functions,
    pub rom: PathBuf,
    pub bytes: Vec<u8>,
    /// The overlays of a DS: the number of the first address (`roms::overlay_number`), and what is there.
    overlays: BTreeMap<u32, (u32, Vec<u8>)>,
    pub base: u32,
    pub snapshot: String,
    /// The exact instructions.
    program: Exact,
}

/// The names of the functions that throw a part of the stack away, and of those where the program goes on after that.
pub fn jumpers(data: &Value) -> Res<HashSet<String>> {
    let folder = PathBuf::from(text(data, "root"));
    let mut program = Exact::of(&folder)?;
    let found = program.0.take().map(|x| x.2.jumpers()).unwrap_or_default(); // taken: `whole` reads it again, when it has written down which overlays there are
    if found.is_empty() { return Ok(HashSet::new()) }
    Ok(functions(&folder)?.into_values().filter(|f| found.contains(&f.address)).map(|f| f.name).collect())
}

/// The names of ported functions that take more than their Rust does, now that more is known of the ROM, and of those that call them.
/// Also those whose Rust leaves out the time of a `bx rN` that it shares with another function, or was written without the instructions in the memory,
/// and those that would be written in another way now: the tests cannot show that a caller needs a register that nobody knew of then.
pub fn outgrown(dest: &Path, data: &mut Value) -> Res<HashSet<String>> {
    let mut whole = whole(dest, data)?;
    let mut files: HashMap<PathBuf, String> = HashMap::new();
    let (mut found, mut late) = (HashSet::new(), HashSet::new());
    let passes = whole.program.get().filter(|p| !p.nds).map(|p| p.passes()).unwrap_or_default();
    for (cid, v) in data["generated"].as_object().into_iter().flatten().filter(|(_, v)| v["rom"] == true) {
        let file = Path::new(text(v, "project")).join("src").join(format!("{}.rs", crate::cards::module(cid)));
        let src = files.entry(file.clone()).or_insert_with(|| any_text(&file).unwrap_or_default());
        let mine: Vec<&Function> = crate::cards::list(v, "addresses").iter().filter_map(|a| whole.known.get(&a.as_u64()?)).collect();
        let now = drafts(&whole, &mine);
        for f in mine {
            let a = f.address;
            if slots_of(src, &f.name).is_some_and(|n| n < f.slots().count()) { found.insert(a); }
            if let (Some(old), Some(new)) = (body_of(src, &f.name), now["written"][&f.name].as_str())
                && does(old) != does(new) { late.insert(a); }
            if passes.iter().any(|(at, from, to)| *at == a && skips(src, *from, *to)) || matches!(a >> 24, 2 | 3) && unknown(src) { late.insert(a); }
        }
    }
    if let Some(p) = whole.program.get().filter(|_| !found.is_empty()) { found.extend(p.callers(&found)); }
    found.extend(late);
    Ok(whole.known.values().filter(|f| found.contains(&f.address)).map(|f| f.name.clone()).collect())
}

/// Whether this Rust has the time of the instruction at `from`, but not that of the jump at `to` right behind it.
fn skips(src: &str, from: u64, to: u64) -> bool {
    let (step, next) = (format!("m.arm7_step(0x{from:08x}, "), format!("0x{to:08x}, "));
    src.split(&step).skip(1).any(|x| x.split_once("m.arm7_step(").is_none_or(|(_, x)| !x.starts_with(&next)))
}

/// Whether it has steps of code in the memory without their instructions.
fn unknown(src: &str) -> bool {
    re!(STEP, r"m\.arm7_step\(0x0[23][0-9a-f]{6}, (?:true|false), 0x0, 0\);");
    STEP.is_match(src)
}

/// What stands between the first line and the last bracket of this function.
fn body_of<'a>(src: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = src.split_once(&format!("pub fn {name}("))?;
    let (_, rest) = rest.split_once('\n')?;
    Some(rest.split_once("\n}").map_or(rest, |x| x.0))
}

/// The lines that do something. The time of the instructions has its own test, see `skips`.
fn does(body: &str) -> Vec<&str> {
    body.lines().map(str::trim).filter(|x| !x.is_empty() && !x.starts_with("//") && !x.starts_with("m.arm7_step(")).collect()
}

/// How many registers and places on the stack the Rust of this function takes. None: it is not there.
fn slots_of(src: &str, name: &str) -> Option<usize> {
    let (_, rest) = src.split_once(&format!("pub fn {name}("))?;
    Some(rest.split_once(')')?.0.split(',').skip(1).filter(|x| !x.trim().is_empty()).map(|x| if x.trim().ends_with("u64") { 2 } else { 1 }).sum())
}

/// Finds out what is not known yet, and writes that in `data`.
pub fn whole(dest: &Path, data: &mut Value) -> Res<Whole> {
    let folder = PathBuf::from(text(data, "root"));
    let source = Path::new(text(data, "source"));
    let mut rom = common::resolve(source).map_err(said(source))?;
    let mut bytes = std::fs::read(&rom).map_err(said(&rom))?;
    let nds = is_nds(&rom);
    let mut overlays = BTreeMap::new();
    let base = if nds {
        let program = roms::nds(&bytes)?;
        bytes = image(&program);
        let data = common::resolve(dest).map_err(said(dest))?.join(DATA);
        std::fs::create_dir_all(&data).map_err(said(&data))?;
        rom = data.join("program".to_owned() + IMAGE);
        let keep = |file: &Path, bytes: &[u8]| if std::fs::read(file).ok().as_deref() == Some(bytes) { Ok(()) } else { std::fs::write(file, bytes).map_err(said(file)) };
        keep(&rom, &bytes)?;
        let files = overlay_files(&program);
        for (n, _, body) in &files {
            keep(&overlay_file(&rom, *n), body)?;
        }
        if !files.is_empty() {
            keep(&folder.join(lift::OVERLAYS), files.iter().map(|(n, p, _)| format!("{n}\t{:08x}\t{:08x}\n", p.at, p.at as usize + p.body.len())).collect::<String>().as_bytes())?;
        }
        overlays = files.into_iter().filter_map(|(n, p, _)| Some((n, (roms::overlay_number(n, p.at as u64)? as u32, p.body.clone())))).collect();
        program.base
    } else { roms::gba(&bytes, "")?.base };
    let mut known = functions(&folder)?;
    let snapshot = snapshot_of(dest);
    let mut program = Exact::of(&folder)?;
    if let Some(p) = program.get() {
        for f in known.values_mut() {
            if let Some(x) = f.overlays.first().and_then(|n| p.overlays.get(n)) { f.overlays.extend(&x.beside); }
        }
        if !nds { p.arm7_modes = known.iter().map(|(&a,f)| (a,f.thumb)).collect(); } // the time that each instruction takes is only known for the GBA
        p.recover_ram(&snapshot);
        for (&start, &end) in &p.transfer_ends {
            if let Some(f) = known.get_mut(&start).filter(|f| !f.thumb) {
                f.ranges = format!("{start:08x}-{end:08x}");
            }
        }
        for &(caller, entry) in &p.shared_ends {
            if let Some(tail) = known.get(&entry).map(|f| f.ranges.clone())
                && let Some(f) = known.get_mut(&caller) {
                let mut spans = crate::rom_data::ranges(&f.ranges)?;
                spans.extend(crate::rom_data::ranges(&tail)?);
                spans.sort_unstable();
                let mut merged: Vec<(u32, u32)> = vec![];
                for (start, end) in spans {
                    if let Some(last) = merged.last_mut().filter(|last| start <= last.1.saturating_add(1)) {
                        last.1 = last.1.max(end);
                    } else {
                        merged.push((start, end));
                    }
                }
                f.ranges = merged.iter().map(|(a,b)| format!("{a:08x}-{b:08x}")).collect::<Vec<_>>().join(",");
            }
        }
    }
    let reveal = |known: &mut Functions, all: &Value| all.as_object().into_iter().flatten().for_each(|(a, bits)| {
        if let (Some(f), Some(bits)) = (a.parse().ok().and_then(|a: u64| known.get_mut(&a)), bits.as_u64()) {
            f.reveal(bits as u32);
        }
    });
    // A project from before overlays were compared knows this only of the main program, and that must stay as it is.
    let (first, more) = (data.get("hidden").is_none(), known.values().any(|f| !f.overlays.is_empty()));
    if first || more && data["overlays"] != true {
        let mut found: IndexMap<String, u32> = data["hidden"].as_object().into_iter().flatten().filter_map(|(a, bits)| Some((a.clone(), bits.as_u64()? as u32))).collect();
        reveal(&mut known, &json!(found));
        let new = |a: &u64| first || roms::overlay_of(*a).is_some();
        if let Some(p) = program.get() {
            found.extend(lift::overlooked(p, &for_lift(&known))?.into_iter().filter(|x| new(&x.0)).map(|(a, bits)| (a.to_string(), bits)));
        }
        reveal(&mut known, &json!(found));
        for (a, bits) in survey(&rom, base, &mut known, &snapshot, new)? {
            *found.entry(a.to_string()).or_default() |= bits;
        }
        data["hidden"] = json!(found);
        if more { data["overlays"] = json!(true); }
    }
    reveal(&mut known, &data["hidden"]);
    if let Some(p) = program.get() {
        if data.get("answers").is_none() || data["answers_recorder"].as_u64() != Some(RECORDER as u64) {
            p.tells.borrow_mut().clear();
            data["answers"] = lift::answers(p, &for_lift(&known))?.into_iter().map(|(a, x)| (a.to_string(), json!(x))).collect::<serde_json::Map<_, _>>().into();
            data["answers_recorder"] = json!(RECORDER);
        }
        let answers: IndexMap<u64, Vec<String>> = data["answers"].as_object().into_iter().flatten().filter_map(|(a, x)| Some((a.parse().ok()?, x.as_array()?.iter().filter_map(|x| x.as_str()).map(Into::into).collect()))).collect();
        *p.tells.borrow_mut() = answers.iter().map(|(a, x)| (*a, p.set_of(x))).collect();
        let sorted = |x: Vec<String>| x.into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        for (a, x) in answers {
            known.entry(a).and_modify(|f| f.gives = sorted(x));
        }
        for (a, x) in &p.leaves { // also when it left them as they were: a caller that is written by hand looks at them
            known.entry(*a).and_modify(|f| f.gives = sorted(f.gives.iter().cloned().chain(p.names_of(x)).collect()));
        }
        for a in p.steady() {
            known.entry(*a).and_modify(|f| f.gives = sorted(f.gives.iter().cloned().chain(["r1".to_owned()]).collect()));
        }
        for (a, x) in &p.wants {
            // The recorder appends nonstandard registers after all normal slots, including stack slots.
            if let Some(f) = known.get_mut(a) {
                f.takes = sorted(p.names_of(x));
            }
        }
    }
    Ok(Whole { known, rom, bytes, overlays, base, snapshot, program })
}

/// The start of the names of the newest snapshot of the console's memory. Empty when there is none.
pub fn snapshot_of(dest: &Path) -> String {
    let mut all: Vec<String> = std::fs::read_dir(dest.join("snapshot")).into_iter().flatten().flatten().map(|e| plain(&e.path()).to_string_lossy().into_owned()).filter(|x| x.ends_with(".ewram.bin")).collect();
    all.sort_by_key(|x| x.to_lowercase());
    all.pop().map_or(String::new(), |x| x[..x.len() - 10].into())
}

fn records() -> Res<tempfile::TempDir> {
    tempfile::Builder::new().prefix("rom2rust-records-").tempdir().map_err(|e| e.to_string())
}

/// Makes the records, the test and the stub of one card in `kept`. Returns {"compared", "not_compared", ...}.
pub fn build(dest: &Path, data: &mut Value, c: &Value, project: &Path, kept: &Path) -> Res<Value> {
    if psp_calls::is_psp(data) { return psp_calls::build(data, c, project, kept) }
    let (whole, tmp, names) = (whole(dest, data)?, records()?, strs(c, "defines"));
    let todo: Vec<u64> = whole.known.values().filter(|f| names.contains(&f.name) && f.odd().is_none()).map(|f| f.address).collect();
    let done = if todo.is_empty() { IndexMap::new() } else { record(&whole.rom, whole.base, &whole.known, &todo, tmp.path(), &whole.snapshot, RUNS, &|| false)? };
    write(c, project, kept, &whole, &done, tmp.path())
}

/// The same for many cards: the recorders get the functions of all of them at once, so the processor is never idle between two cards. Nothing in the project changes.
pub fn several(dest: &Path, data: &mut Value, todo: &[Value], project: &Path, over: &(dyn Fn() -> bool + Sync)) -> Res<IndexMap<String, Value>> {
    if psp_calls::is_psp(data) { return psp_calls::several(dest, data, todo, project, over) }
    let (whole, tmp) = (whole(dest, data)?, records()?);
    let names: HashSet<String> = todo.iter().flat_map(|c| strs(c, "defines")).collect();
    let wanted: Vec<u64> = whole.known.values().filter(|f| names.contains(&f.name) && f.odd().is_none()).map(|f| f.address).collect();
    let done = record(&whole.rom, whole.base, &whole.known, &wanted, tmp.path(), &whole.snapshot, RUNS, over)?;
    let (mut made, dest) = (IndexMap::new(), common::resolve(dest).map_err(said(dest))?);
    let shared: serde_json::Map<String, Value> = ["hidden", "answers", "answers_recorder", "overlays"].into_iter().filter_map(|x| Some((x.to_owned(), data.get(x)?.clone()))).collect();
    for c in todo {
        if over() {
            break;
        }
        let kept = dest.join(DATA).join("compare").join(id(c));
        std::fs::create_dir_all(&kept).map_err(said(&kept))?;
        match write(c, project, &kept, &whole, &done, tmp.path()) {
            Ok(mut one) => {
                one["whole"] = shared.clone().into();
                made.insert(id(c).to_owned(), one);
            }
            Err(e) => eprintln!("{}: {e}", id(c)), // on its own it says what is wrong
        }
    }
    Ok(made)
}

/// The name of the library in a Rust project.
pub fn crate_name(project: &Path) -> Res<String> {
    re!(NAME, r#"(?m)^\s*name\s*=\s*"([^"]+)""#);
    let settings = any_text(&project.join("Cargo.toml"))?;
    Ok(NAME.captures(&settings).ok_or_else(|| format!("{} has no name in its Cargo.toml.", project.display()))?[1].replace('-', "_"))
}

/// The files of one card, from the records of its functions.
fn write(c: &Value, project: &Path, kept: &Path, whole: &Whole, done: &IndexMap<u64, Record>, records: &Path) -> Res<Value> {
    let (names, known) = (strs(c, "defines"), &whole.known);
    let mine: Vec<&Function> = known.values().filter(|f| names.contains(&f.name)).collect();
    let mut apart: IndexMap<&str, String> = mine.iter().filter_map(|f| Some((f.name.as_str(), f.odd()?.to_owned()))).collect();
    let rest: Vec<&Function> = mine.iter().filter(|f| f.odd().is_none()).copied().collect();
    if is_nds(&whole.rom) {
        re!(NO_FUNCTION, r"\A(?:default|(?:S?CARRY|SBORROW|CONCAT|SUB|ZEXT|SEXT)\d+)\z"); // words of Ghidra's C that look like the start of one
        apart.extend(names.iter().filter(|n| !NO_FUNCTION.is_match(n) && !mine.iter().any(|f| f.name == **n)).map(|n| (n.as_str(), "it is in an overlay in a place that the recorder has no room for".to_owned())));
    }
    let of = |f: &Function| done.get(&f.address).ok_or_else(|| format!("The recorder said nothing about {}.", f.name));
    let mut good = vec![];
    for f in rest {
        let r = of(f)?;
        if r.cases > 0 { good.push(f) } else { apart.insert(&f.name, failed(r)); }
    }
    if !good.is_empty() {
        let mut body = vec![];
        for f in &good {
            let file = records.join(format!("{:08x}.rec", f.address));
            let x = std::fs::read(&file).map_err(said(&file))?;
            body.extend((f.address as u32).to_le_bytes());
            body.extend((x.len() as u32).to_le_bytes());
            body.extend(x);
        }
        let (name, code) = (test_name(id(c)), mine.iter().map(|f| (f.name.clone(), json!([f.at(), f.memory() + &f.c, "rom"]))).collect::<serde_json::Map<_, _>>());
        let rec = kept.join(format!("{name}.rec"));
        std::fs::write(&rec, body).map_err(said(&rec))?;
        write_plain(&kept.join(format!("{name}.rs")), &rust_test(&name, &crate_name(project)?, &module_of(id(c)), &whole.rom, whole.base, &good, done))?;
        write_plain(&kept.join("stub.rs"), &stub(id(c), &mine, known))?;
        write_text(&kept.join("code.json"), &python::dumps(&code.into()))?;
        write_text(&kept.join("drafts.json"), &python::indented(&drafts(whole, &mine), 1, true))?;
    }
    let reached: Vec<&Record> = good.iter().map(|f| of(f)).collect::<Res<_>>()?;
    let low: IndexMap<&str, u64> = good.iter().zip(&reached).filter(|(_, r)| (r.reached as f64) < 0.9 * r.all as f64).map(|(f, r)| (f.name.as_str(), percent(r))).collect();
    let coverage = (!good.is_empty()).then(|| 100 * reached.iter().map(|r| r.reached).sum::<u64>() / reached.iter().map(|r| r.all).sum::<u64>().max(1));
    let compared: Vec<&str> = good.iter().map(|f| f.name.as_str()).collect();
    Ok(json!({"compared": compared, "not_compared": apart, "must": {}, "exports": compared.iter().map(|n| (*n, *n)).collect::<IndexMap<_, _>>(), "kit": compare::KIT, "ask": compare::ASK, "rom": true,
        "recorder": RECORDER, "timing": TIMING, "addresses": good.iter().map(|f| f.address).collect::<Vec<_>>(), "coverage": coverage, "low": low}))
}

type Kept = (PathBuf, SystemTime, Program);
static LOADED: Mutex<Option<Kept>> = Mutex::new(None);

/// The exact meaning of every instruction. A split by an older pipeline has none. It is read once, and handed from one card to the next.
struct Exact(Option<Kept>);

impl Exact {
    fn of(folder: &Path) -> Res<Exact> {
        let file = folder.join("pcode.tsv");
        if !file.is_file() {
            return Ok(Exact(None));
        }
        let changed = std::fs::metadata(&file).and_then(|m| m.modified()).map_err(said(&file))?;
        if let Some(kept) = LOADED.lock().unwrap_or_else(|e| e.into_inner()).take_if(|x| x.0 == folder && x.1 == changed) {
            return Ok(Exact(Some(kept)));
        }
        Ok(Exact(match lift::load(folder) {
            Ok(p) => Some((folder.into(), changed, p)),
            Err(e) => { // a processor that the writer does not know: a model writes the ports
                eprintln!("No code can be written without a model: {e}");
                None
            }
        }))
    }

    fn get(&mut self) -> Option<&mut Program> {
        self.0.as_mut().map(|x| &mut x.2)
    }
}

impl Drop for Exact {
    fn drop(&mut self) {
        if let Some(kept) = self.0.take() {
            *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = Some(kept);
        }
    }
}

/// Give hardware literals a name without changing their width or value.
#[path = "readable.rs"]
mod readability;
pub(crate) use readability::structured;

pub fn readable(f: &Function, body: &str) -> String {
    let structured = readability::structured(body);
    let body = structured.as_deref().unwrap_or(body);
    re!(IO_LITERAL, r"\b0x4[0-9a-f]{6}u32\b");
    let mut names = BTreeMap::new();
    let code = IO_LITERAL.replace_all(body, |cap: &regex::Captures<'_>| {
        let word = &cap[0];
        let name = match word {
            "0x4000000u32" => "GBA_DISPCNT", "0x4000004u32" => "GBA_DISPSTAT",
            "0x4000006u32" => "GBA_VCOUNT", "0x4000130u32" => "GBA_KEYINPUT",
            "0x4000132u32" => "GBA_KEYCNT", "0x4000200u32" => "GBA_IE",
            "0x4000202u32" => "GBA_IF", "0x4000208u32" => "GBA_IME",
            _ => return word.to_owned(),
        };
        names.insert(name, word.to_owned());
        name.to_owned()
    });
    let mut result = format!("    // {} entry 0x{:08x}\n", if f.thumb { "Thumb" } else { "ARM" }, f.at());
    for (i, slots) in f.arguments.iter().enumerate() {
        result += &format!("    // param_{} from {}\n", i + 1, slots.join(" + "));
    }
    for (name, word) in names { result += &format!("    const {name}: u32 = {word};\n"); }
    let code = readability::layout(f, &code).unwrap_or_else(|| code.into_owned());
    result + &readability::named(f, code)
}

/// The Rust that the pipeline writes itself, for the runner, and why it cannot write the others.
/// The names of the DS. Its functions in ARM code often keep the address they go back to where others can see it, and it says there which code called: record.c calls them from ARM code.
fn of_ds(f: &Function, text: String) -> String {
    let text = text.replace("GBA_", "NDS_");
    if f.thumb { text } else { text.replacen("let mut lr: u32 = in_lr;", "let mut lr: u32 = in_lr & !1;", 1) }
}

fn drafts(whole: &Whole, mine: &[&Function]) -> Value {
    let (mut written, mut why) = (serde_json::Map::new(), serde_json::Map::new());
    if let Some((_, _, program)) = &whole.program.0 {
        let (known, nds) = (for_lift(&whole.known), is_nds(&whole.rom));
        let rom: Box<dyn Fn(u64, u64) -> Option<u64>> = if nds { {
            let there: std::collections::BTreeSet<u32> = mine.iter().flat_map(|f| f.overlays.iter().copied()).collect();
            Box::new(lift::reader_of(parts(&whole.bytes).into_iter().chain(there.iter().filter_map(|n| whole.overlays.get(n).cloned())).collect()))
        } } else { Box::new(lift::reader(&whole.bytes, whole.base as u64)) };
        for f in mine {
            match lift::lift(program, &known[&f.address], &known, &*rom) {
                Ok(text) => written.insert(f.name.clone(), if nds { of_ds(f, readable(f, &text)) } else { readable(f, &text) }.into()),
                Err(e) => why.insert(f.name.clone(), e.into()),
            };
        }
    }
    json!({"written": written, "why": why})
}

/// The console's memory, and the same guide as the local models get, for whoever ports a card by hand. Only what changed is written: cargo goes by the time of a file.
pub fn shared_files(project: &Path, nds: bool) -> Res<()> {
    let guide = &SYSTEM[SYSTEM.find("How the Rust project works:").unwrap()..SYSTEM.find("\n- Answer with one").unwrap()];
    let gba = packed::folder(&common::root()?)?.join("rom_files").join("gba.rs");
    let mut memory = std::fs::read_to_string(&gba).map_err(said(&gba))?;
    if nds {
        memory = memory.replacen("pub const NDS: bool = false;", "pub const NDS: bool = true;", 1);
    }
    for (file, text) in [("gba.rs", memory.into_bytes()), ("GUIDE.md", format!("# How to port a function of the ROM\n\n{guide}\n").into_bytes())] {
        let file = project.join("src").join(file);
        if std::fs::read(&file).ok().as_ref() != Some(&text) {
            std::fs::write(&file, text).map_err(said(&file))?;
        }
    }
    Ok(())
}

/// Registers that functions read although the pseudo-C does not say so. r0 to r3 are arguments that the decompiler overlooked.
/// This is done once, for the whole ROM and before the first card: other cards call these functions, so their arguments must not change later.
fn survey(rom: &Path, base: u32, known: &mut Functions, snapshot: &str, which: impl Fn(&u64) -> bool) -> Res<IndexMap<u64, u32>> {
    let (mut found, tmp) = (IndexMap::new(), records()?);
    let mut todo: Vec<u64> = known.values().filter(|f| f.odd().is_none() && which(&f.address)).map(|f| f.address).collect();
    for _ in 0..3 {
        let got = if todo.is_empty() { IndexMap::new() } else { record(rom, base, known, &todo, tmp.path(), snapshot, 300, &|| false)? };
        todo.clear();
        for (a, r) in got.iter().filter(|(_, r)| r.cases == 0 && r.unstable > 0 && r.why > 0 && r.why & !15 == 0) {
            todo.push(*a);
            *found.entry(*a).or_default() |= r.why;
            known.entry(*a).and_modify(|f| f.reveal(r.why));
        }
    }
    Ok(found)
}

pub fn write_calls(data: &Value, project: &Path) -> Res<()> {
    if psp_calls::is_psp(data) { return Ok(()) } // those ports call by address, through m
    let folder = PathBuf::from(text(data, "root"));
    let mut known = functions(&folder)?;
    for (a, bits) in data["hidden"].as_object().into_iter().flatten() {
        if let (Some(f), Some(bits)) = (a.parse().ok().and_then(|a: u64| known.get_mut(&a)), bits.as_u64()) {
            f.reveal(bits as u32);
        }
    }
    let mine = data["generated"].as_object().into_iter().flatten().filter(|(_, v)| v["rom"] == true && Path::new(text(v, "project")) == project);
    let ported: BTreeMap<u64, String> = mine.flat_map(|(cid, v)| crate::cards::list(v, "addresses").iter().filter_map(|a| Some((a.as_u64()?, module_of(cid))))).collect();
    let alt = (|| {
        let source = Path::new(text(data, "source"));
        if is_nds(source) { // what `whole` has read and written is used again: a DS game has hundreds of MB of it
            let program = common::resolve(folder.parent()?).ok()?.join(DATA).join("program".to_owned() + IMAGE);
            let mut there = parts(&std::fs::read(&program).ok()?);
            for n in lift::overlays(&folder).into_keys() {
                there.extend(parts(&std::fs::read(overlay_file(&program, n)).ok()?).into_iter().filter_map(|(at, body)| Some((roms::overlay_number(n, at as u64)? as u32, body))));
            }
            let mut exact = Exact::of(&folder).ok()?;
            return Some(lift::alternate_entries(exact.get()?, &for_lift(&known), &ported, &lift::reader_of(there)));
        }
        let rom = common::resolve(source).ok()?;
        let bytes = std::fs::read(&rom).ok()?;
        let base = roms::gba(&bytes, "").ok()?.base;
        let mut program = lift::load(&folder).ok()?;
        let snapshot = snapshot_of(folder.parent().unwrap_or(&folder));
        program.arm7_modes = known.iter().map(|(&a,f)| (a,f.thumb)).collect();
        program.recover_ram(&snapshot);
        let reader = lift::reader(&bytes, base as u64);
        Some(lift::alternate_entries(&program, &for_lift(&known), &ported, &reader))
    })().unwrap_or_default();
    let mut existing = BTreeMap::new();
    let mut files: HashMap<String, String> = HashMap::new();
    for (a, module) in &ported {
        let Some(f) = known.get(a) else { continue };
        let src = files.entry(module.clone()).or_insert_with(|| any_text(&project.join("src").join(format!("{module}.rs"))).unwrap_or_default());
        if let Some(call) = existing_call(src, &f.name, module) {
            existing.insert(*a, call);
        }
    }
    let (text, file) = (calls_file_with_existing(&known, &ported, &alt, &existing), project.join("src").join("rom_calls.rs"));
    if any_text(&file).ok().as_ref() != Some(&text) {
        write_plain(&file, &text)?;
    }
    Ok(())
}

/// Keeps what was found out once for the whole ROM.
pub fn keep_whole(data: &mut Value, made: &mut Value) {
    if let Some(Value::Object(all)) = crate::cards::remove(made, "whole") {
        all.into_iter().for_each(|(k, v)| data[k] = v);
    }
    part(data, "why_manual");
}

#[cfg(test)]
#[path = "rom_calls_tests.rs"]
mod tests;
