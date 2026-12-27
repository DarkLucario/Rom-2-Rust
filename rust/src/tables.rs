//! Data cards of a C program: the pipeline carries the tables over itself, and proves every byte and every pointer. No model is needed.
//!
//! One original file (a unit) becomes one packed file, src/data/UNIT.bin. The test compares it with a copy that the linker, not this
//! module, put together from the original.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::{IndexMap, IndexSet};
use regex::{Captures, Regex};
use serde_json::{Value, json};

use crate::cmd;
use crate::common::{Res, any_text, file_name, head, stem, tail, write_plain};
use crate::leash::output;
use crate::listing;
use crate::source::re;

const EXTERNAL: u32 = 0x8000_0000;
const RUNTIME: &str = include_str!("../../pipeline/c_data.rs");
/// What assembly files are written for.
const CONSOLE_CPU: [(&str, &str); 1] = [("include/gba/io_reg.h", "armv4t-none-eabi")];

pub fn unit_name(file: &str) -> String {
    crate::types::plain_name(file)
}

/// Lines `first` to `last` of a file.
#[derive(Clone, Debug)]
pub struct Card {
    pub id: String,
    pub file: String,
    pub first: i64,
    pub last: i64,
}

impl Card {
    pub fn of(v: &Value) -> Option<Card> {
        Some(Card { id: v["id"].as_str()?.into(), file: v["file"].as_str()?.into(), first: v["lines"][0].as_i64()?, last: v["lines"][1].as_i64()? })
    }

    /// Its lines, without their ends.
    fn lines(&self, root: &Path) -> Res<Vec<String>> {
        let text = any_text(&root.join(&self.file))?;
        Ok(text.split('\n').skip(self.first.max(1) as usize - 1).take((self.last - self.first + 1).max(0) as usize).map(str::to_owned).collect())
    }
}

/// Why a file cannot be carried over.
#[derive(Debug)]
pub enum Wrong {
    /// This file uses numbers that another assembly file gives a name.
    Later(String),
    Other(String),
}

impl From<String> for Wrong {
    fn from(text: String) -> Self {
        Wrong::Other(text)
    }
}

// ---- Reading what the compiler made ----

#[derive(Clone)]
pub struct Section {
    pub name: String,
    pub kind: u32,
    pub flags: u64,
    pub at: u64,
    pub offset: usize,
    pub size: usize,
    pub link: usize,
    pub info: usize,
    pub align: u64,
    pub entry: usize,
}

#[derive(Clone)]
pub struct Symbol {
    pub name: String,
    pub section: usize,
    pub value: u64,
    pub size: u64,
    pub kind: u8,
    pub bind: u8,
}

/// An ELF file: sections, symbols, and the places that hold an address.
pub struct Object {
    raw: Vec<u8>,
    /// Bytes of an address.
    wide: usize,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
}

/// A number of so many bytes. Past the end of the file it is 0.
fn number(data: &[u8], at: usize, size: usize) -> u64 {
    data.get(at..at + size).unwrap_or(&[]).iter().rev().fold(0, |n, b| n << 8 | *b as u64)
}

fn text_at(data: &[u8], at: usize) -> String {
    let data = data.get(at..).unwrap_or(&[]);
    String::from_utf8_lossy(&data[..memchr::memchr(0, data).unwrap_or(data.len())]).into_owned()
}

impl Object {
    pub fn new(raw: Vec<u8>) -> Res<Object> {
        if raw.len() < 52 || !raw.starts_with(b"\x7fELF") {
            return Err("The compiler did not make a program file.".into());
        }
        let wide = if raw[4] == 2 { 8 } else { 4 };
        let big = wide == 8;
        let n = |at, size| number(&raw, at, size) as usize;
        let (table, count, names) = if big { (n(40, 8), n(60, 2), n(62, 2)) } else { (n(32, 4), n(48, 2), n(50, 2)) };
        let mut sections: Vec<Section> = (0..count).map(|i| {
            let at = table + i * if big { 64 } else { 40 };
            // name and kind, then four numbers as long as an address, two short ones, and two long ones again
            let long = |i: usize| number(&raw, at + 8 + if i < 4 { i * wide } else { 4 * wide + 8 + (i - 4) * wide }, wide);
            let short = |i: usize| n(at + 8 + 4 * wide + 4 * i, 4);
            Section { name: String::new(), kind: n(at + 4, 4) as u32, flags: long(0), at: long(1), offset: long(2) as usize, size: long(3) as usize, link: short(0), info: short(1), align: long(4), entry: long(5) as usize }
        }).collect();
        let strings = sections.get(names).cloned().ok_or("The program file has no names.")?;
        let strings = crate::bytes::cut(&raw, strings.offset, strings.offset + strings.size);
        for (i, s) in sections.iter_mut().enumerate() {
            s.name = text_at(strings, n(table + i * if big { 64 } else { 40 }, 4));
        }
        let mut made = Object { raw, wide, sections, symbols: vec![] };
        for i in 0..made.sections.len() {
            let s = &made.sections[i];
            if s.kind != 2 || s.entry == 0 {
                continue;
            }
            let (strings, data) = (made.body(s.link), made.body(i));
            let new: Vec<Symbol> = (0..data.len()).step_by(s.entry).map(|at| {
                let n = |k, size| number(data, at + k, size);
                let (info, section, value, size) = if big { (n(4, 1), n(6, 2), n(8, 8), n(16, 8)) } else { (n(12, 1), n(14, 2), n(4, 4), n(8, 4)) };
                Symbol { name: text_at(strings, n(0, 4) as usize), section: section as usize, value, size, kind: info as u8 & 15, bind: info as u8 >> 4 }
            }).collect();
            made.symbols.extend(new);
        }
        Ok(made)
    }

    pub fn body(&self, i: usize) -> &[u8] {
        let s = &self.sections[i];
        if s.kind == 8 { &[] } else { crate::bytes::cut(&self.raw, s.offset, s.offset + s.size) }
    }

    /// Where this section holds an address: the place, the kind, the symbol, and what is added to it.
    fn relocations(&self, section: usize) -> Vec<(usize, u32, usize, Option<i64>)> {
        let mut out = vec![];
        for (i, s) in self.sections.iter().enumerate().filter(|(_, s)| matches!(s.kind, 4 | 9) && s.info == section && s.entry > 0) {
            let data = self.body(i);
            for at in (0..data.len()).step_by(s.entry) {
                let n = |k, size| number(data, at + k, size);
                out.push(if self.wide == 8 { (n(0, 8) as usize, n(8, 4) as u32, n(12, 4) as usize, Some(n(16, 8) as i64)) } else { (n(0, 4) as usize, n(4, 1) as u32, (n(4, 4) >> 8) as usize, None) });
            }
        }
        out
    }
}

pub struct Packed {
    chunks: Vec<usize>,
    outside: Vec<String>,
    names: BTreeSet<String>,
    links: usize,
    bytes: usize,
}

fn row(out: &mut Vec<u8>, chunk: u32, at: u32, name: &str, local: bool) {
    out.extend(chunk.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.push(local as u8);
    out.extend((name.len() as u16).to_le_bytes());
    out.extend(name.as_bytes());
}

/// The tables of one file: its data sections, the names in them, and every pointer as (place, target).
pub fn pack(obj: &Object) -> Result<(Vec<u8>, Packed), Wrong> {
    let chunks: Vec<usize> = obj.sections.iter().enumerate().filter(|(_, s)| s.kind == 1 && s.flags & 2 != 0 && s.flags & 4 == 0 && s.size > 0 && ![".eh_frame", ".note", ".ARM"].iter().any(|x| s.name.starts_with(x))).map(|x| x.0).collect();
    let place: HashMap<usize, u32> = chunks.iter().enumerate().map(|(k, i)| (*i, k as u32)).collect();
    let names: Vec<&Symbol> = obj.symbols.iter().filter(|s| place.contains_key(&s.section) && !s.name.is_empty() && s.kind != 3 && !s.name.starts_with('$') && !s.name.starts_with("rom2rust_c")).collect();
    let (mut out, mut bodies, mut count, mut index) = (b"ARD1".to_vec(), vec![], 0, IndexSet::<String>::new());
    out.extend((obj.wide as u32).to_le_bytes());
    out.extend((chunks.len() as u32).to_le_bytes());
    for i in &chunks {
        let (section, mut body, mut links) = (&obj.sections[*i], obj.body(*i).to_vec(), vec![]);
        for (off, kind, symbol, add) in obj.relocations(*i) {
            let s = &obj.symbols[symbol];
            if obj.wide == 4 && s.section == 0 && matches!(kind, 5 | 8) { // too short for an address
                return Err(Wrong::Later(format!("nobody gives a number for {}", s.name)));
            }
            if kind != if obj.wide == 8 { 1 } else { 2 } {
                return Err(Wrong::Other(format!("{} holds an address of a kind ({kind}) that the pipeline does not know", section.name)));
            }
            let mut add = add.unwrap_or_else(|| number(&body, off, 4) as u32 as i32 as i64);
            body[off..off + obj.wide].fill(0);
            let target = if let Some(chunk) = place.get(&s.section) {
                add += s.value as i64;
                *chunk
            } else { // code, a variable, or something in another file: by name
                let mut name = &s.name;
                if s.section != 0 && name.is_empty() { // somewhere inside a variable
                    if let Some(v) = obj.symbols.iter().find(|v| v.section == s.section && v.value as i64 <= add && add < (v.value + v.size.max(1)) as i64 && !v.name.is_empty() && v.kind != 3) {
                        name = &v.name;
                        add -= v.value as i64;
                    }
                }
                if name.is_empty() {
                    return Err(Wrong::Other(format!("{}+{off:#x} points at something without a name", section.name)));
                }
                EXTERNAL | index.insert_full(name.clone()).0 as u32
            };
            links.push((off as u32, target, add));
        }
        count += links.len();
        // The highest bit: the game may write to it (a variable with a first value). Constants with pointers can look so too, but have a name of their own.
        let writes = section.flags & 1 != 0 && !section.name.starts_with(".data.rel.ro") && !section.name.starts_with(".rodata");
        out.extend((section.align as u32 | if writes { EXTERNAL } else { 0 }).to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend((links.len() as u32).to_le_bytes());
        for (off, target, add) in links {
            out.extend(off.to_le_bytes());
            out.extend(target.to_le_bytes());
            out.extend(add.to_le_bytes());
        }
        bodies.extend(body);
    }
    out.extend(((index.len() + names.len()) as u32).to_le_bytes());
    index.iter().for_each(|n| row(&mut out, EXTERNAL, 0, n, false));
    names.iter().for_each(|s| row(&mut out, place[&s.section], s.value as u32, &s.name, s.bind == 0));
    let info = Packed { outside: BTreeSet::from_iter(index).into_iter().collect(), names: names.iter().map(|s| s.name.clone()).collect(), links: count, bytes: bodies.len(), chunks };
    out.extend(bodies);
    Ok((out, info))
}

/// The same tables, put together by the linker: the address and the final bytes of every section, and the address given to every outside name.
fn linked(clang: &Path, file: &Path, obj: &Object, info: &Packed, work: &Path) -> Res<Vec<u8>> {
    let undefined: BTreeSet<&str> = obj.symbols.iter().filter(|s| !s.name.is_empty() && s.section == 0).map(|s| s.name.as_str()).collect();
    let given: HashMap<&str, u64> = undefined.iter().enumerate().map(|(i, n)| (*n, 0x1000_0000 + 16 * i as u64)).collect();
    let (list, map, made) = (work.join("link.txt"), work.join("map.txt"), work.join("linked.elf"));
    write_plain(&list, &undefined.iter().map(|n| format!("--defsym=\"{n}\"={:#x}", given[n])).collect::<Vec<_>>().join("\n"))?;
    let p = output(&cmd![clang.with_file_name("ld.lld.exe"), "-O0", "-static", "-e", "0", "--no-gc-sections", format!("-Map={}", map.display()), "-o", &made, format!("@{}", list.display()), file], work, 120)?;
    if p.code != 0 {
        return Err(format!("The original does not link: {}", head(&p.text, 400)));
    }
    let made = Object::new(std::fs::read(&made).map_err(|e| e.to_string())?)?;
    re!(PLACE, r"(?m)^\s*([0-9a-f]+)\s+[0-9a-f]+\s+([0-9a-f]+)\s+\d+\s+.*?:\((.+)\)$");
    let (map, mut places) = (any_text(&map)?, HashMap::<&str, Vec<(u64, u64)>>::new());
    for m in PLACE.captures_iter(&map) {
        let hex = |i| u64::from_str_radix(&m[i], 16).unwrap_or(0);
        places.entry(m.get(3).unwrap().as_str()).or_default().push((hex(1), hex(2)));
    }
    let known: HashMap<&str, u64> = made.symbols.iter().filter(|s| !s.name.is_empty()).map(|s| (s.name.as_str(), s.value)).collect();
    let mut out = (info.chunks.len() as u32).to_le_bytes().to_vec();
    for i in &info.chunks {
        let (name, size) = (obj.sections[*i].name.as_str(), obj.sections[*i].size as u64);
        let lost = || format!("The linker left out {name}");
        let spots = places.get_mut(name).ok_or_else(lost)?;
        let (at, _) = spots.remove(spots.iter().position(|x| x.1 == size).ok_or_else(lost)?);
        let s = made.sections.iter().position(|s| s.kind == 1 && s.at <= at && at + size <= s.at + s.size as u64).ok_or_else(lost)?;
        let start = (at - made.sections[s].at) as usize;
        out.extend(at.to_le_bytes());
        out.extend((size as u32).to_le_bytes());
        out.extend(&made.body(s)[start..start + size as usize]);
    }
    let rows: Vec<(&String, Option<u64>)> = info.outside.iter().map(|n| (n, given.get(n.as_str()).or(known.get(n.as_str())).copied())).collect();
    let lost: Vec<&str> = rows.iter().filter(|x| x.1.is_none()).map(|x| x.0.as_str()).take(5).collect();
    if !lost.is_empty() {
        return Err(format!("The linker does not know {}", lost.join(", ")));
    }
    out.extend((rows.len() as u32).to_le_bytes());
    for (n, at) in rows {
        out.extend((n.len() as u16).to_le_bytes());
        out.extend(at.unwrap_or(0).to_le_bytes());
        out.extend(n.as_bytes());
    }
    Ok(out)
}

// ---- Which bytes belong to which card ----

/// What a declaration is, and its text up to the value.
type Rows = Vec<(&'static str, String)>;

/// For each card, the top-level declarations that its lines are part of. Tables made of pieces in several files count for every piece.
/// Also the names of all files that the text comes from.
pub fn declarations(text: &str, cards: &[Card], root: &Path) -> Res<(HashMap<String, Rows>, HashSet<String>)> {
    re!(MARK, r#"\A#\s*(?:line\s+)?(\d+)\s+"([^"]*)"[ \d]*\z"#);
    re!(WORDS, r#""(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'"#);
    re!(ORIGIN, r#"\A\s*#\s*line\s+(\d+)(?:\s+"([^"]+)")?"#);
    re!(SLASHES, r"\\+");
    re!(CODE, r"\)\s*(__attribute__.*)?\z");
    re!(TYPE, r"\A(struct|union|enum)\b[^;=]*\z");
    re!(ONLY_NAME, r"\A(struct|union|enum) \w+\z");
    let mut want: HashMap<String, Vec<(i64, i64, usize)>> = HashMap::new();
    for (k, c) in cards.iter().enumerate() {
        want.entry(c.file.clone()).or_default().push((c.first, c.last, k));
        let lines = c.lines(root)?;
        let says: Vec<(usize, i64, Option<String>)> = lines.iter().enumerate().filter_map(|(i, x)| ORIGIN.captures(x).map(|m| (i, m[1].parse().unwrap_or(0), m.get(2).map(|x| x.as_str().to_owned())))).collect(); // a generated file can name another file as its origin
        let (mut name, mut spans) = (String::new(), IndexMap::<String, (i64, i64)>::new());
        for (n, (i, first, other)) in says.iter().enumerate() {
            let after = says.get(n + 1).map_or(lines.len(), |x| x.0);
            if let Some(other) = other {
                name = other.clone();
            }
            if !name.is_empty() {
                let span = spans.entry(name.clone()).or_insert((*first, *first));
                *span = (span.0.min(*first), span.1.max(first + (after - i) as i64));
            }
        }
        for (name, (low, high)) in spans {
            want.entry(name).or_default().push((low, high, k));
        }
    }

    #[derive(Default)]
    struct Now {
        head: String,
        hits: BTreeSet<usize>,
        filled: bool,
        body: bool,
        code: bool,
    }
    let mut out: Vec<Rows> = vec![vec![]; cards.len()];
    let close = |now: &mut Now, code: bool, out: &mut Vec<Rows>| {
        let now = std::mem::take(now);
        let clean = now.head.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() || now.hits.is_empty() {
            return;
        }
        let none = matches!(clean.split(' ').next(), Some("typedef" | "extern" | "_Static_assert" | "__extension__"))
            || !now.filled && (TYPE.is_match(&clean) && now.body || clean.contains('(') || ONLY_NAME.is_match(&clean));
        let kind = if code { "code" } else if none { "none" } else if now.filled { "table" } else { "variable" };
        now.hits.iter().for_each(|h| out[*h].push((kind, clean.clone())));
    };
    let (mut file, mut line, mut depth, mut now, mut names) = (None::<&Vec<(i64, i64, usize)>>, 0, 0i64, Now::default(), HashSet::new());
    let base = format!("{}/", root.to_string_lossy().replace('\\', "/"));
    for raw in text.split('\n') {
        if raw.starts_with('#') {
            if let Some(m) = MARK.captures(raw.trim()) {
                let name = SLASHES.replace_all(&m[2], "/");
                let name = name.strip_prefix(&base).unwrap_or(&name);
                let name = name.strip_prefix("./").unwrap_or(name);
                (line, file) = (m[1].parse::<i64>().unwrap_or(0) - 1, want.get(name));
                if !names.contains(name) {
                    names.insert(name.to_owned());
                }
            }
            continue;
        }
        line += 1;
        if raw.trim().is_empty() {
            continue;
        }
        let here = |now: &mut Now| now.hits.extend(file.into_iter().flatten().filter(|x| x.0 <= line && line <= x.1).map(|x| x.2));
        here(&mut now);
        let words = WORDS.replace_all(raw, "\"\"");
        let mut rest: &str = &words;
        while !rest.is_empty() {
            // up to the next of these signs, or that sign itself
            let n = rest.find(['{', '}', '(', ')', ';', '=']).map_or(rest.len(), |n| n.max(1));
            let part = &rest[..n];
            rest = &rest[n..];
            match part {
                "{" | "(" => {
                    if part == "{" && depth == 0 {
                        now.body = true;
                        now.code |= !now.filled && CODE.is_match(now.head.trim());
                    } else if part == "(" && !now.filled && !now.body {
                        now.head += " (";
                    }
                    depth += 1;
                }
                "}" | ")" => {
                    depth -= 1;
                    if part == ")" && !now.filled && !now.body {
                        now.head += ") ";
                    }
                    if part == "}" && depth == 0 && now.code {
                        close(&mut now, true, &mut out);
                    }
                }
                _ if depth != 0 => if !now.filled && !now.body { now.head += part },
                _ => {
                    match part {
                        ";" => close(&mut now, false, &mut out),
                        "=" => now.filled = true,
                        _ => if !now.filled { now.head += part },
                    }
                    if !now.head.trim().is_empty() && now.hits.is_empty() {
                        here(&mut now);
                    }
                }
            }
        }
    }
    Ok((cards.iter().map(|c| c.id.clone()).zip(out).collect(), names))
}

/// The labels at both ends of every stretch of each card.
type Spans = Vec<Vec<(String, String)>>;

/// An assembly file with a label at both ends of every stretch that comes from a card. Also the cards that give nothing but names.
pub fn marked(text: &str, cards: &[Card]) -> (String, Spans, HashSet<String>) {
    re!(LINE, r"\A[\w.]");
    re!(SET, r"\A\.(macro|set|equ)\b");
    re!(MACRO, r"\A\.macro\b");
    re!(ENDM, r"\A\.endm\b");
    re!(MARK, r#"#\s*(\d+)\s+"([^"]*)"[ \d]*\z"#);
    let mut want: HashMap<&str, Vec<(i64, i64, usize)>> = HashMap::new();
    for (k, c) in cards.iter().enumerate() {
        want.entry(&c.file).or_default().push((c.first, c.last, k));
    }
    let (mut spans, mut plain): (Spans, HashSet<usize>) = (vec![vec![]; cards.len()], HashSet::new());
    let (mut out, mut file, mut line, mut now, mut n, mut inside) = (String::new(), None::<&Vec<(i64, i64, usize)>>, 0, None::<usize>, 0, 0);
    for raw in text.split('\n') {
        let low = raw.trim();
        let here = if low.is_empty() { now } else { file.into_iter().flatten().find(|x| x.0 <= line && line <= x.1).map(|x| x.2) };
        if here != now && inside == 0 {
            n += 1;
            let label = format!("rom2rust_c{n}");
            out += &format!("{label}:\n");
            if let Some(now) = now {
                spans[now].last_mut().unwrap().1 = label.clone();
            }
            if let Some(here) = here {
                spans[here].push((label, String::new()));
            }
            now = here;
        }
        out += raw;
        out.push('\n');
        if let Some(here) = here && inside == 0 && LINE.is_match(low) && !SET.is_match(low) {
            plain.insert(here);
        }
        inside += MACRO.is_match(low) as i32 - ENDM.is_match(low) as i32;
        match MARK.captures(raw) {
            Some(m) => (line, file) = (m[1].parse().unwrap_or(0), want.get(m[2].strip_prefix("./").unwrap_or(&m[2]))),
            None => line += 1,
        }
    }
    if let Some(now) = now {
        out += &format!("rom2rust_c{}:\n", n + 1);
        spans[now].last_mut().unwrap().1 = format!("rom2rust_c{}", n + 1);
    }
    let bare = cards.iter().enumerate().filter(|(k, c)| text.contains(&c.file) && !plain.contains(k)).map(|(_, c)| c.id.clone()).collect();
    (out, spans, bare)
}

// ---- One file ----

pub struct Carried {
    /// What happened to each of its cards.
    pub cards: IndexMap<String, Value>,
    pub bytes: usize,
    pub links: usize,
    pub file: bool,
    pub outside: Vec<String>,
    /// The numbers to which an assembly file gives names.
    pub numbers: IndexMap<String, u64>,
}

/// Carry one original file over.
#[allow(clippy::too_many_arguments)]
pub fn make(clang: &Path, flags: &[std::ffi::OsString], root: &Path, unit: &str, cards: &[Card], prepare: &str, keep: &Path, numbers: &IndexMap<String, u64>) -> Result<Carried, Wrong> {
    let (main, folder) = (root.join(unit).components().collect::<PathBuf>(), tempfile::Builder::new().prefix("rom2rust-data-").tempdir().map_err(|e| e.to_string())?);
    let (work, assembly) = (folder.path(), unit.ends_with(".s"));
    let (obj, all) = (work.join("unit.o"), work.join(if unit.ends_with(".c") { "all.c" } else { "all.s" }));
    let (mut found, mut names, mut spans, mut bare) = Default::default();
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let p = if unit.ends_with(".c") {
        let mut base = cmd![clang, "--target=x86_64-pc-windows-gnu-elf"];
        base.extend(listing::TARGET[1..].iter().map(Into::into));
        base.extend(cmd!["-w", "-iquote", main.parent().unwrap_or(root)]);
        base.extend_from_slice(flags);
        base.extend(cmd!["-isystem", crate::common::root()?.join("compare_engine").join("compat")]);
        let source = work.join("unit.i");
        listing::ready(&base, &main, &source, root, prepare)?;
        (found, names) = declarations(&any_text(&source)?, cards, root)?;
        write_plain(&all, &format!("#include \"{}\"\n", source.to_string_lossy().replace('\\', "/")))?;
        base.extend(cmd!["-O0", "-fdata-sections", "-fno-jump-tables", "-fkeep-static-consts", "-Xclang", "-fkeep-persistent-storage-variables", "-fno-asynchronous-unwind-tables", "-c", &all, "-o", &obj]);
        output(&base, root, 120)?
    } else {
        let cpu = CONSOLE_CPU.iter().find(|x| root.join(x.0).is_file()).ok_or("The pipeline does not know which processor this assembly file is for.".to_owned())?.1;
        let mut source = main;
        if !prepare.is_empty() {
            let new = work.join("unit.s");
            listing::prepare_step(prepare, &cmd![source, &new, clang], root)?;
            source = new;
        }
        let text;
        (text, spans, bare) = marked(&any_text(&source)?, cards);
        write_plain(&all, &text)?;
        let build = cmd![clang, format!("--target={cpu}"), "-c", &all, "-o", &obj];
        let mut p = output(&build, root, 120)?;
        if p.code == 0 { // numbers that another assembly file gives a name: the original's linker fills them in
            let first = Object::new(read(&obj)?)?;
            let lost: HashSet<&str> = first.symbols.iter().filter(|s| s.section == 0).map(|s| s.name.as_str()).collect();
            let known: String = numbers.iter().filter(|(n, _)| lost.contains(n.as_str())).map(|(n, v)| format!(".set {n}, {v}\n")).collect();
            if !known.is_empty() {
                write_plain(&all, &(known + &text))?;
                p = output(&build, root, 120)?;
            }
        }
        p
    };
    if p.code != 0 {
        let errors = p.errors();
        return Err(listing::explain(if errors.is_empty() { head(&p.text, 400) } else { &errors }).into());
    }
    let made = Object::new(read(&obj)?)?;
    let (packed, info) = pack(&made)?;
    let proof = linked(clang, &obj, &made, &info, work)?;
    let place: HashMap<&str, (usize, u64)> = made.symbols.iter().filter(|s| !s.name.is_empty()).map(|s| (s.name.as_str(), (s.section, s.value))).collect();
    let data: HashSet<usize> = info.chunks.iter().copied().collect();
    let empty = |name: &str| place.get(name).is_some_and(|(s, _)| 0 < *s && *s < 0xFF00 && !data.contains(s) && made.sections[*s].kind == 8);
    let mut said = IndexMap::new();
    for (k, c) in cards.iter().enumerate() {
        let new = if assembly {
            let live: Vec<&(String, String)> = spans[k].iter().filter(|x| place.contains_key(x.0.as_str())).collect(); // a label is missing when a condition in the program leaves that part out
            let mut ends = vec![];
            for (a, b) in live {
                ends.push((place[a.as_str()], *place.get(b.as_str()).ok_or_else(|| format!("{}: its end is not clear", c.id))?));
            }
            let size: i64 = ends.iter().filter(|(a, b)| a.0 == b.0 && data.contains(&a.0)).map(|(a, b)| b.1 as i64 - a.1 as i64).sum();
            let code = ends.iter().any(|(a, b)| made.sections.get(a.0).is_some_and(|s| s.flags & 4 != 0) && b.1 > a.1);
            json!({"ok": !code, "bytes": size, "seen": !ends.is_empty() || bare.contains(&c.id), "why": if code { "it also holds machine code" } else { "" }})
        } else {
            about(c, &found[&c.id], &info, &made, &place, &empty, names.contains(&c.file), root)?
        };
        said.insert(c.id.clone(), new);
    }
    if !info.chunks.is_empty() {
        let put = |end: &str, data: &[u8]| std::fs::write(keep.join(format!("{}.{end}", unit_name(unit))), data);
        std::fs::create_dir_all(keep).and_then(|()| put("bin", &packed)).and_then(|()| put("proof", &proof)).map_err(|e| format!("{}: {e}", keep.display()))?;
    }
    let numbers = made.symbols.iter().filter(|s| assembly && s.section == 0xFFF1 && !s.name.is_empty()).map(|s| (s.name.clone(), s.value)).collect();
    Ok(Carried { cards: said, bytes: info.bytes, links: info.links, file: !info.chunks.is_empty(), outside: info.outside, numbers })
}

/// What happened to one card of a C file.
#[allow(clippy::too_many_arguments)]
fn about(c: &Card, rows: &Rows, info: &Packed, made: &Object, place: &HashMap<&str, (usize, u64)>, empty: &dyn Fn(&str) -> bool, read: bool, root: &Path) -> Res<Value> {
    re!(EXTRA, r"__attribute__\s*\(.*?\)\)|\[.*?\]");
    re!(NAME, r"[A-Za-z_]\w*");
    re!(WORD, r"\w+");
    re!(INSIDE, r"\A\w+\.\w+\z");
    re!(COMMENT, r"(?sm)/\*.*?\*/|//[^\n]*|^[ \t]*#(?:\\\n|[^\n])*");
    let raw = c.lines(root)?.join("\n");
    let functions = rows.iter().any(|x| x.0 == "code");
    let (mut tables, mut lost): (IndexSet<&str>, Vec<&str>) = Default::default();
    for (_, text) in rows.iter().filter(|x| !functions && matches!(x.0, "table" | "variable")) {
        let text_ = EXTRA.replace_all(text, " ");
        let words: Vec<&str> = NAME.find_iter(&text_).map(|m| m.as_str()).collect();
        match words.iter().rev().find_map(|w| info.names.get(*w)) {
            Some(hit) => { tables.insert(hit); }
            None => if !words.iter().any(|w| empty(w) || place.contains_key(w)) { lost.push(head(text, 80)) },
        }
    }
    let mut code = 0; // a data card has no functions of its own. When it stands inside one, its tables are that function's private ones.
    if functions {
        let inside: HashMap<&str, &str> = info.names.iter().filter(|n| INSIDE.is_match(n)).map(|n| (n.split_once('.').unwrap().1, n.as_str())).collect();
        tables = WORD.find_iter(&raw).filter_map(|w| inside.get(w.as_str()).copied()).collect();
        code = tables.is_empty() as i32;
    }
    let size: u64 = tables.iter().map(|t| made.symbols.iter().find(|s| s.name == *t).map_or(0, |s| s.size)).sum();
    let own = COMMENT.replace_all(&raw, " "); // what is left without comments and macros
    let why = if code != 0 { format!("it also holds {code} function(s)") } else if !lost.is_empty() { format!("not found in the compiled file: {}", lost[..lost.len().min(3)].join("; ")) } else { String::new() };
    Ok(json!({"ok": lost.is_empty() && code == 0, "bytes": size, "seen": !rows.is_empty() || own.trim().is_empty() && read, "tables": tables.iter().take(50).collect::<Vec<_>>(), "why": why}))
}

// ---- The Rust side ----

/// The names that a packed file needs from elsewhere, and those it gives to everybody.
pub fn outside(packed: &[u8]) -> (BTreeSet<String>, BTreeSet<String>) {
    let n = |at, size| number(packed, at, size) as usize;
    let (mut at, mut used) = (12, BTreeSet::new());
    for _ in 0..n(8, 4) {
        let links = n(at + 8, 4);
        used.extend((0..links).map(|i| n(at + 16 + 16 * i, 4)).filter(|t| t >> 31 != 0).map(|t| t & 0x7FFF_FFFF));
        at += 12 + 16 * links;
    }
    let count = n(at, 4);
    at += 4;
    let names: Vec<(String, bool, bool)> = (0..count).map(|_| {
        let size = n(at + 9, 2);
        let name = (String::from_utf8_lossy(&packed[at + 11..at + 11 + size]).into_owned(), n(at, 4) >> 31 != 0, n(at + 8, 1) != 0);
        at += 11 + size;
        name
    }).collect();
    (used.into_iter().map(|i| names[i].0.clone()).collect(), names.iter().filter(|x| !x.1 && !x.2).map(|x| x.0.clone()).collect())
}

/// The files right in this folder, in the order of their names.
fn files_in(folder: &Path, wanted: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| wanted(&file_name(p))).collect();
    all.sort_by_key(|p| file_name(p).to_lowercase());
    all
}

fn maybe(p: &Path) -> Res<String> {
    if p.is_file() { any_text(p) } else { Ok(String::new()) }
}

fn own_name(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

re!(FUNCTION, r#"(?m)^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\("#);

/// Where the tables' pointers to functions and variables lead in the port. Call this again when more functions have a port.
/// `lost` gets the names that nothing in the port answers to: the tables hold a null pointer there.
fn code(project: &Path, packed: &IndexMap<String, (BTreeSet<String>, BTreeSet<String>)>, variables: &HashSet<&str>, lost: &mut Vec<String>) -> Res<Vec<String>> {
    // Its first line in the original, from the comment above it: a private function is only for its own file.
    re!(FIRST, r"(?m)^// The original, line \d+:\n//\s+([^\n(]*?)(\w+)\(");
    re!(STATIC, r"\bstatic\b");
    re!(ITEM, r"(?m)^// ITEM (\w+)\npub unsafe extern");
    re!(BY_HAND, r#"(?m)^pub unsafe extern "C-unwind" fn (\w+)"#);
    let src = project.join("src");
    let mut ports: HashMap<String, Vec<(String, String, bool)>> = HashMap::new();
    for f in files_in(&src, |n| n.starts_with("port_") && n.ends_with(".rs")) {
        let text = any_text(&f)?;
        let private: HashSet<&str> = FIRST.captures_iter(&text).filter(|m| STATIC.is_match(&m[1])).map(|m| m.get(2).unwrap().as_str()).collect();
        for m in FUNCTION.captures_iter(&text) {
            ports.entry(own_name(&m[1]).into()).or_default().push((stem(&f), m[1].into(), private.contains(own_name(&m[1]))));
        }
    }
    let calls = maybe(&src.join("c_calls.rs"))?;
    let calls: HashSet<&str> = ITEM.captures_iter(&calls).map(|m| m.get(1).unwrap().as_str()).collect();
    // The project's own files, and the console from `rom2rust console`, come first.
    let mut by_hand = HashMap::new();
    let folders = files_in(&src, |_| true).into_iter().map(|p| p.join("mod.rs")).filter(|p| p.is_file());
    for f in folders.chain(files_in(&src, |n| n.ends_with(".rs") && !n.starts_with("port_") && !n.starts_with("c_"))) {
        let module = if stem(&f) == "mod" { file_name(f.parent().unwrap()) } else { stem(&f) };
        for m in BY_HAND.captures_iter(&any_text(&f)?) {
            by_hand.insert(m[1].to_owned(), module.clone());
        }
    }
    let way = ways(project)?;
    let given: HashSet<&String> = packed.values().flat_map(|x| &x.1).collect();
    let mut lines: BTreeMap<(bool, String, String), String> = BTreeMap::new();
    for (unit, (used, _)) in packed {
        let file = format!("port_{unit}_");
        for n in used.iter().filter(|n| !given.contains(n)) {
            let none = vec![];
            let all = ports.get(n).unwrap_or(&none);
            let own = all.iter().find(|x| x.0.strip_prefix(&file).is_some_and(|x| x.starts_with(|c: char| c.is_numeric())));
            let others: Vec<_> = if all.len() == 1 { all.iter().collect() } else { all.iter().filter(|x| !x.2).collect() };
            let port = own.or_else(|| (!calls.contains(n.as_str()) && others.len() == 1).then(|| others[0]));
            let at = if let Some(module) = by_hand.get(n) {
                format!("{module}::{n}")
            } else if let Some((file, name, _)) = port {
                way.get(&(file.clone(), name.clone())).map_or_else(|| format!("{file}::{name}"), |w| format!("c_calls::{w}"))
            } else if calls.contains(n.as_str()) {
                format!("c_calls::{n}")
            } else if variables.contains(n.as_str()) {
                lines.insert((true, "_".into(), n.clone()), format!("        (_, \"{n}\") => (crate::c_globals::{n}.get() as usize, long(crate::c_globals::{n}.get())),\n"));
                continue;
            } else {
                let which = if all.is_empty() { String::new() } else { format!(" (in {}: which one?)", all.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", ")) };
                lost.push(format!("{n}{which}"));
                continue;
            };
            let who = if own.is_some() && !by_hand.contains_key(n) { format!("\"{unit}\"") } else { "_".into() };
            lines.insert((who == "_", who.clone(), n.clone()), format!("        ({who}, \"{n}\") => (crate::{at} as *const () as usize, 0),\n"));
        }
    }
    Ok(lines.into_values().collect())
}

/// The name in c_calls.rs of each function that other files call: by the file and name of its port.
pub fn ways(project: &Path) -> Res<HashMap<(String, String), String>> {
    re!(HEAD, r#"(?m)^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\([^{]*\{\n"#);
    re!(PORT, r"\A    crate::(port_\w+)::((?:r#)?\w+)\(");
    let text = maybe(&project.join("src/c_calls.rs"))?;
    let mut out = HashMap::new();
    for m in HEAD.captures_iter(&text) {
        let mut lines = text[m.get(0).unwrap().end()..].split('\n').peekable();
        while let Some(line) = lines.next().filter(|x| !x.starts_with('}')) {
            if let Some(port) = PORT.captures(line) && lines.peek().is_some_and(|x| x.starts_with('}')) {
                out.insert((port[1].to_owned(), own_name(&port[2]).to_owned()), m[1].to_owned());
                break;
            }
        }
    }
    Ok(out)
}

/// A function has one address: that of the way to it in c_calls.rs. Other files and the tables use that one. If its own file gave its real
/// address, a program that looks for "the task that runs this function" would not find it. Returns how many files changed.
pub fn one_address(project: &Path) -> Res<usize> {
    re!(ADDRESS, r"(\w+)( as (?:\*const \(\) as )?usize\b)");
    let (way, mut files) = (ways(project)?, 0);
    for f in files_in(&project.join("src"), |n| n.starts_with("port_") && n.ends_with(".rs")) {
        let (text, file) = (any_text(&f)?, stem(&f));
        let own: HashMap<&str, &String> = FUNCTION.captures_iter(&text).filter_map(|m| { let n = own_name(m.get(1).unwrap().as_str()); Some((n, way.get(&(file.clone(), n.to_owned()))?)) }).collect();
        if own.is_empty() {
            continue;
        }
        let new = ADDRESS.replace_all(&text, |m: &Captures| {
            let before = &text[..m.get(0).unwrap().start()];
            let comment = before[before.rfind('\n').map_or(0, |x| x + 1)..].contains("//");
            match own.get(&m[1]) {
                Some(way) if !comment && !before.ends_with([':', '.', '#']) => format!("crate::c_calls::{way}{}", &m[2]),
                _ => m[0].to_owned(),
            }
        });
        if new != text {
            write_plain(&f, &new)?;
            files += 1;
        }
    }
    Ok(files)
}

fn copy_changed(from: &Path, to: &Path) -> Res<()> {
    let data = std::fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    if std::fs::read(to).is_ok_and(|x| x == data) { Ok(()) } else { std::fs::write(to, data).map_err(|e| format!("{}: {e}", to.display())) }
}

/// Put the packed files, the reader and the test in the Rust project.
pub fn install(project: &Path, keep: &Path, lost: &mut Vec<String>) -> Res<Vec<String>> {
    re!(CRATE, r#"(?m)^\s*name\s*=\s*"([^"]+)""#);
    re!(GLOBAL, r"(?m)^// ITEM \w+\n/// C: [^\n]*?(?:, (\w+) of ([\w/.-]+))?\npub static (\w+): Global<");
    re!(HEAD, r"\A(?:\s*(?://![^\n]*|#!\[[^\n]*\])\n)*");
    let mut units: Vec<String> = files_in(keep, |n| n.ends_with(".bin")).iter().map(|p| stem(p)).collect();
    units.sort();
    let name = CRATE.captures(&any_text(&project.join("Cargo.toml"))?).ok_or("Cargo.toml has no name.")?[1].replace('-', "_");
    for folder in ["src/data", "original", "tests"] {
        std::fs::create_dir_all(project.join(folder)).map_err(|e| format!("{folder}: {e}"))?;
    }
    let mut packed = IndexMap::new();
    for u in &units {
        copy_changed(&keep.join(format!("{u}.bin")), &project.join(format!("src/data/{u}.bin")))?;
        copy_changed(&keep.join(format!("{u}.proof")), &project.join(format!("original/{u}.proof")))?;
        packed.insert(u.clone(), outside(&std::fs::read(keep.join(format!("{u}.bin"))).map_err(|e| e.to_string())?));
    }
    let runtime = RUNTIME.replace("\r\n", "\n");
    let (common, test) = runtime.split_once("// ---- TEST ----\n").ok_or("The reader of tables has no test.")?;
    let globals = project.join("src/c_globals.rs");
    let known = maybe(&globals)?;
    let mut names: BTreeMap<&str, String> = BTreeMap::new();
    for m in GLOBAL.captures_iter(&known) { // a private variable whose name several files use says which file it is from
        let n = m.get(3).unwrap().as_str();
        let own = m.get(2).map_or(n.to_owned(), |file| format!("{}:{}", unit_name(file.as_str()), &m[1]));
        names.entry(n).and_modify(|x| if own > *x { *x = own.clone() }).or_insert(own);
    }
    one_address(project)?;
    let code = code(project, &packed, &names.keys().copied().collect(), lost)?.concat();
    let mut text = common.to_owned();
    if !globals.is_file() { // only tables so far, no variables. rom2rust console asks for them to be written again
        text = text.replace("crate::c_globals::room(c.bytes.len() + 16, 16, 1) as usize", "Box::leak(vec![0u128; c.bytes.len() / 16 + 1].into_boxed_slice()).as_mut_ptr() as usize");
    }
    text += "\nstatic UNITS: &[(&str, &[u8])] = &[\n";
    units.iter().for_each(|u| text += &format!("    (\"{u}\", include_bytes!(\"data/{u}.bin\")),\n"));
    text += "];\n\n/// Connect the variables of c_globals.rs to their starting values. Call this once, before the program starts.\npub fn connect() {\n";
    for (n, own) in &names {
        let own = if own == n { own.replacen("__", ".", 1) } else { own.clone() };
        text += &format!("    if let Some(at) = find(\"{own}\") {{ crate::c_globals::{n}.bind(at.cast()); }}\n");
    }
    text += "}\n\n/// A function or variable of the port that a table leads to, and how long it is. A private function belongs to its own file.\n#[allow(unreachable_patterns)]\nfn code(unit: &str, name: &str) -> Option<(usize, usize)> {\n    Some(match (unit, name) {\n";
    text += &code;
    text += "        _ => return None,\n    })\n}\n";
    write_plain(&project.join("src/c_data.rs"), &text)?;
    let mut test = test.replace("CRATE", &name);
    units.iter().for_each(|u| test += &format!("\n#[test]\nfn {u}() {{ check(\"{u}\", include_bytes!(\"../original/{u}.proof\")); }}\n"));
    write_plain(&project.join("tests/original_data.rs"), &test)?;
    let lib = project.join("src/lib.rs");
    let text = any_text(&lib)?;
    if !text.contains("pub mod c_data;") {
        let at = HEAD.find(&text).map_or(0, |m| m.end());
        write_plain(&lib, &format!("{}pub mod c_data;\n{}", &text[..at], &text[at..]))?;
    }
    Ok(units)
}

/// Run the test. The result of each unit: "" when it matches.
pub fn prove(project: &Path) -> Res<IndexMap<String, String>> {
    re!(RESULT, r"(?m)^test (\w+) \.\.\. (ok|FAILED)");
    re!(SAID, r"(?m)^---- (\w+) stdout ----\n");
    let p = output(&cmd!["cargo", "test", "--offline", "--test", "original_data"], project, 900)?.text;
    let mut found: IndexMap<String, String> = RESULT.captures_iter(&p).map(|m| (m[1].to_owned(), if &m[2] == "ok" { "" } else { "differs from the original" }.to_owned())).collect();
    if found.is_empty() {
        return Err(format!("The data test did not run:\n{}{}", p.lines().filter(|x| x.starts_with("error")).take(5).collect::<Vec<_>>().join("\n"), tail(&p, 600)));
    }
    for m in SAID.captures_iter(&p) {
        let text = &p[m.get(0).unwrap().end()..];
        if let Some(end) = [text.find("\n---- ").map(|x| x + 1), text.find("\nfailures:")].into_iter().flatten().min() {
            found.insert(m[1].into(), head(&text[..end].split_whitespace().collect::<Vec<_>>().join(" "), 400).into());
        }
    }
    Ok(found)
}
