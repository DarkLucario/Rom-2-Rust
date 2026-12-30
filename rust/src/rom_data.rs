//! The data of a GBA ROM: pictures, maps, colours, sound, text and tables. No model and no knowledge of the game.
//!
//! 1. follow: from the code through all tables to every piece of data that is used.
//! 2. watch: the emulator plays by itself and notes what the game does with each piece.
//! 3. unpack: functions of the game that read pieces are tried on them. One that turns them into bigger, complete blocks is the game's unpacker, and then it unpacks all others.
//! 4. name (guess.rs): pieces nobody saw in use get the kind of those that stand in the same place of the same sort of table, begin the same or look the same. What a function only reads
//!    gets its kind from that function: the notes of the music never reach the speaker, but the sound program reads them.
//! 5. cards: the whole ROM behind the code is cut into ranges. A range that nobody understands is a card too: "unknown".
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::bytes::halves;
use crate::chance::{Chance, Count, sum};
use crate::common::{Res, any_text, commas, file_name, head, plain, tail, write_text};
use crate::guess::{animation, name, story, text};
use crate::leash::{Out, Problem, Program};
use crate::rom_calls::Functions;
use crate::source::re;
use crate::{cmd, common, compare, json as python, rom_calls};

pub const TILES: u32 = 1 << 1;
pub const MEMORY: u32 = 1 << 8;
pub const COPIED: u32 = 1 << 9;
pub const HARDWARE: u32 = 1 << 7;
/// What the emulator saw, as in headless/gba/watch.h.
pub const KINDS: [(u32, &str); 6] = [(TILES, "tiles"), (1 << 2, "maps"), (1 << 3, "sprites"), (1 << 4, "colours"), (1 << 5, "sound"), (1 << 6, "positions")];

fn group(kind: &str) -> &'static str {
    match kind {
        "tiles" | "bitmap" | "maps" => "Backgrounds",
        "animation" => "Animations",
        "sprites" => "Sprites",
        "colours" => "Colours",
        "sound" => "Sound",
        "positions" => "Positions",
        "text" => "Text",
        "table" => "Tables",
        "copied" => "Code in fast memory",
        _ => "Unknown data",
    }
}

/// How often the emulator plays, and how long: 4 minutes of the game each.
const RUNS: u32 = 6;
const FRAMES: usize = 14400;
/// Instructions that a trial call gets. A wrong guess often never ends.
const STEPS: u32 = 3_000_000;
/// Bytes of the ROM in one card, unless one piece alone is bigger.
const CARD: u32 = 0x4000;

fn up(a: u32) -> u32 {
    (a + 3) & !3
}

pub struct Rom {
    pub rom: Vec<u8>,
    pub base: u32,
    folder: PathBuf,
    /// What follows is empty.
    pub end: u32,
    pub words: Vec<u32>,
    code: Vec<(u32, u32)>,
    /// Where the code ends: the first long part without any function. Constants between functions belong to the code.
    pub behind: u32,
    formats: [OnceLock<BTreeMap<u32, (u32, Vec<u8>)>>; 2],
}

/// A packed block: where it ends, what is in it, and which of the ways unpacks it.
#[derive(Clone)]
pub struct Packed {
    pub end: u32,
    pub data: Rc<Vec<u8>>,
    pub how: usize,
    pub format: Option<&'static str>,
}

pub type All = BTreeMap<u32, Packed>;

/// Data that was in use: from where to where, for what, and which instructions read it.
#[derive(Clone, PartialEq, Debug)]
pub struct Seen {
    pub first: u32,
    pub end: u32,
    pub uses: u32,
    pub who: BTreeSet<u32>,
}

fn hex(x: &str) -> Res<u32> {
    u32::from_str_radix(x.rsplit(':').next().unwrap_or(x), 16).map_err(|_| format!("{x} is not an address"))
}

pub fn ranges(x: &str) -> Res<Vec<(u32, u32)>> {
    x.split(',').map(|r| r.split_once('-').ok_or_else(|| format!("{r} is not a range")).and_then(|(a, b)| Ok((hex(a)?, hex(b)?)))).collect()
}

/// The number of the piece in which this address lies.
pub fn place(pieces: &[u32], a: u32) -> Option<usize> {
    pieces.partition_point(|x| *x <= a).checked_sub(1)
}

/// Each piece with the start of the next one.
pub fn ends(pieces: &[u32], end: u32) -> HashMap<u32, u32> {
    pairs(pieces, end).collect()
}

fn pairs(pieces: &[u32], end: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
    pieces.iter().copied().zip(pieces.iter().copied().skip(1).chain([end]))
}

impl Rom {
    pub fn new(folder: &Path, rom: Vec<u8>) -> Res<Rom> {
        let base = 0x0800_0000;
        let last = rom.last().copied().filter(|x| [0, 255].contains(x));
        let full = last.map_or(rom.len(), |x| rom.iter().rposition(|b| *b != x).map_or(0, |i| i + 1));
        let mut own = rom[..full].to_vec();
        own.extend(&rom[full..rom.len().min(full.next_multiple_of(4))]);
        own.resize(full.next_multiple_of(4), 0);
        let mut code = vec![];
        for row in any_text(&folder.join("functions.tsv"))?.lines() {
            code.extend(ranges(row.split('\t').nth(3).unwrap_or(""))?.into_iter().filter(|x| x.0 >= base).map(|(a, b)| (a, b + 1)));
        }
        code.sort();
        let end = base + own.len() as u32;
        let behind = code.iter().zip(code.iter().skip(1).map(|x| x.0).chain([end])).find(|((_, a), b)| *b as i64 - *a as i64 > 0x8000).map_or(end, |((_, a), _)| up(*a));
        Ok(Rom { words: crate::bytes::words(&own), rom, base, folder: folder.into(), end, code, behind, formats: Default::default() })
    }

    pub fn word(&self, a: u32) -> u32 {
        self.words.get((a.wrapping_sub(self.base) >> 2) as usize).copied().unwrap_or(0)
    }

    pub fn inside(&self, a: u32) -> bool {
        self.base <= a && a < self.end
    }

    pub fn is_code(&self, a: u32) -> bool {
        self.code.partition_point(|x| x.0 <= a).checked_sub(1).is_some_and(|i| a < self.code[i].1)
    }

    pub fn bytes(&self, a: u32, b: u32) -> &[u8] {
        let at = |x: u32| ((x - self.base) as usize).min(self.rom.len());
        &self.rom[at(a)..at(b).max(at(a))]
    }

    /// The whole words between these addresses, and the number of the first one.
    pub fn numbers(&self, a: u32, b: u32) -> (usize, &[u32]) {
        let (low, high) = (((up(a) - self.base) >> 2) as usize, ((b - self.base) >> 2) as usize);
        (low, self.words.get(low..high.min(self.words.len())).unwrap_or(&[]))
    }

    pub fn address(&self, i: usize) -> u32 {
        self.base + 4 * i as u32
    }

    /// All blocks of this format that an address leads to. They prove themselves, so it does not matter where the address stands.
    fn known_format(&self, bios: bool) -> &BTreeMap<u32, (u32, Vec<u8>)> {
        self.formats[bios as usize].get_or_init(|| {
            let named: BTreeSet<u32> = self.words.iter().copied().chain([self.end]).collect();
            let mut out = BTreeMap::new();
            for &p in named.iter().filter(|p| **p % 4 == 0 && self.inside(**p) && !self.is_code(**p)) {
                if !bios {
                    let b = self.bytes(p, self.end);
                    let n = animation(b);
                    if n > 0 {
                        out.insert(p, (up(p + n as u32).min(self.end), b[..n].to_vec()));
                    }
                } else if let Some((data, size)) = unpack_bios(self.bytes(p, self.end.min(p + 0x40000))) {
                    let end = up(p + size as u32).min(self.end);
                    let at = ((end - self.base) as usize).min(self.rom.len());
                    if named.contains(&end) || unpack_bios(&self.rom[at..self.rom.len().min(at + 0x40000)]).is_some() {
                        out.insert(p, (end, data));
                    }
                }
            }
            out
        })
    }
}

/// The first address of every piece. `packed`: what looks like an address in there is none.
fn follow(r: &Rom, packed: &All) -> Res<Vec<u32>> {
    re!(NUMBER, r"\b[cm]:(\w+):4\b");
    let file = r.folder.join("pcode.tsv");
    let whole = common::read_text(&file)?;
    let named: BTreeSet<u32> = NUMBER.captures_iter(&whole).filter(|m| m[1].len() == 7).filter_map(|m| u32::from_str_radix(&m[1], 16).ok()).collect();
    let pool: BTreeSet<u32> = named.into_iter().filter(|a| r.inside(*a) && !r.is_code(*a)).collect();
    let hidden = |a: u32| packed.range(..=a).next_back().is_some_and(|(p, x)| *p < a && a < x.end);
    let mut known: BTreeSet<u32> = pool.iter().copied().filter(|a| a % 4 == 0).map(|a| r.word(a)).filter(|x| r.inside(*x) && !r.is_code(x & !1)).collect();
    known.extend(&pool);
    known.extend(packed.keys());
    known.extend(packed.values().map(|x| x.end).filter(|b| *b < r.end && !r.is_code(*b))); // what follows a packed block can hold addresses too
    known.retain(|a| !hidden(*a));
    let mut todo = known.clone();
    while !todo.is_empty() {
        let mut new = BTreeSet::new();
        for &a in todo.iter().filter(|a| !packed.contains_key(a)) {
            let next = known.range(a + 1..).next().copied().unwrap_or(r.end);
            let values = if up(a) < next { r.numbers(a, next).1 } else { &[] };
            let at: Vec<bool> = values.iter().map(|x| r.inside(*x) && !r.is_code(x & !1)).collect();
            let (is, many) = (|k: usize, d: i64| usize::try_from(k as i64 + d).is_ok_and(|k| at.get(k) == Some(&true)), at.iter().filter(|x| **x).count() * 6 >= values.len());
            for k in (0..at.len()).filter(|k| at[*k]) { // in pictures and sound, one number of 500 looks like an address: believe it only in a table
                if (many || (1..17).any(|d| is(k, d) && (is(k, 2 * d) || is(k, -d)) || is(k, -d) && is(k, -2 * d))) && !known.contains(&values[k]) && !hidden(values[k]) {
                    new.insert(values[k]);
                }
            }
        }
        known.extend(&new);
        todo = new;
    }
    Ok(known.into_iter().collect())
}

// ---- With the emulator ----

/// Why a game was not played.
enum Bad { TooSlow, Other(String) }

impl From<String> for Bad {
    fn from(x: String) -> Bad {
        Bad::Other(x)
    }
}

impl From<Bad> for String {
    fn from(x: Bad) -> String {
        match x { Bad::TooSlow => "the emulator took too long".into(), Bad::Other(x) => x }
    }
}

fn emulator() -> Res<PathBuf> {
    Ok(common::emulator(&common::root()?, ".gba").unwrap_or_default())
}

/// Somebody who does not know the game: through the menus first, then around.
fn buttons(seed: u32) -> String {
    const KEYS: [&str; 17] = ["LEFT", "RIGHT", "UP", "DOWN", "LEFT", "RIGHT", "UP", "DOWN", "A", "A", "B", "L", "R", "A+RIGHT", "B+LEFT", "-", "START"];
    let (mut r, mut rows, mut at) = (Chance::new(seed), vec![], 0);
    for t in (300..2400 + 600 * seed as usize).step_by(60) {
        rows.extend([format!("{t} {}", ["START", "A"][t / 60 % 2]), format!("{} -", t + 6)]);
        at = t;
    }
    loop {
        at += r.from_to(8, 70);
        if at >= FRAMES {
            return rows.join("\n");
        }
        rows.push(format!("{at} {}", r.one(&KEYS)));
    }
}

fn play(rom: &Path, out: &Path, frames: usize, more: &[std::ffi::OsString], limit: f64) -> Result<(), Bad> {
    let mut args = cmd![rom, "--out", out, "--frames", frames.to_string(), "--no-sound"];
    args.extend_from_slice(more);
    let done = Program::new(emulator()?).args(args).out(Out::Together).at_most(Duration::from_secs_f64(limit)).run().map_err(|e| match e {
        Problem::TooSlow => Bad::TooSlow,
        e => Bad::Other(format!("The emulator does not start: {e}")),
    })?;
    if ![0, 3].contains(&done.code) { // 3: the game crashed, which still shows something
        return Err(Bad::Other(format!("The emulator cannot play this ROM: {}", tail(&String::from_utf8_lossy(&done.out).replace("\r\n", "\n"), 300))));
    }
    Ok(())
}

fn folder(name: &str) -> Res<tempfile::TempDir> {
    tempfile::Builder::new().prefix(name).tempdir().map_err(|e| e.to_string())
}

/// What several games that are played at the same time do with the data.
fn watch(rom: &Path, dest: &Path, runs: u32, frames: usize) -> Res<Vec<Seen>> {
    let tmp = folder("rom2rust-watch-")?;
    let route = dest.join(crate::cards::DATA).join("analysis-route.json");
    let route = if route.exists() { Some(crate::cards::read_json(&route)?) } else { None };
    let one = |seed: usize| -> Res<String> {
        let (keys, out) = (tmp.path().join(format!("{seed}.txt")), tmp.path().join(seed.to_string()));
        let (script, frames) = match &route {
            Some(r) if seed == 0 => (crate::cards::text(r,"keys").to_owned(), r["frames"].as_u64().ok_or("Missing analysis route length")? as usize),
            _ => (buttons((seed - usize::from(route.is_some())) as u32), frames),
        };
        write_text(&keys, &script)?;
        play(rom, &out, frames, &cmd!["--input", &keys, "--watch"], 300.0)?;
        any_text(&out.join("watch.tsv"))
    };
    let mut uses: BTreeMap<u32, (u32, BTreeSet<u32>)> = BTreeMap::new();
    let runs = runs + u32::from(route.is_some());
    for rows in compare::each(3, runs as usize, one) {
        for row in rows?.lines() {
            let [a, b, now, reader] = row.split('\t').map(hex).collect::<Res<Vec<_>>>()?[..] else { return Err("The emulator wrote something odd.".into()) };
            for w in (a..b).step_by(4) {
                let x = uses.entry(w).or_default();
                x.0 |= now;
                x.1.insert(reader);
            }
        }
    }
    let prefix = rom_calls::snapshot_of(dest);
    if !prefix.is_empty() {
        let evidence=dest.join(crate::cards::DATA);
        let entry=evidence.join("entry.bin");
        if entry.is_file(){std::fs::copy(entry,format!("{prefix}.entry.bin")).map_err(|e|e.to_string())?;}
        let samples = std::fs::read_to_string(evidence.join("probe.tsv")).unwrap_or_default() + &(0..runs).filter_map(|i| std::fs::read_to_string(tmp.path().join(i.to_string()).join("entries.tsv")).ok()).collect::<String>();
        if !samples.is_empty() { write_text(Path::new(&format!("{prefix}.entries.tsv")), &samples)?; }
    }
    let mut out: Vec<Seen> = vec![];
    for (a, (now, who)) in uses {
        match out.last_mut() {
            Some(x) if x.end == a && x.uses == now && x.who == who => x.end = a + 4,
            _ => out.push(Seen { first: a, end: a + 4, uses: now, who }),
        }
    }
    Ok(out)
}

/// The memory of the game after two minutes, in which somebody presses START and A in turns. The recorder starts functions from there: with empty memory many end at once or go astray. One that is there stays.
fn snapshot(rom: &Path, to: &Path) -> Res<()> {
    let files = |p: &Path, end: &str| -> Vec<PathBuf> { std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| file_name(p).ends_with(end)).collect() };
    if !files(to, ".ewram.bin").is_empty() {
        return Ok(());
    }
    let tmp = folder("rom2rust-snapshot-")?;
    let (keys, out) = (tmp.path().join("keys.txt"), tmp.path().join("out"));
    write_text(&keys, &(300..7200).step_by(60).map(|f| format!("{f} {}\n{} -\n", if f / 60 % 2 == 0 { "A" } else { "START" }, f + 6)).collect::<String>())?;
    play(rom, &out, 7201, &cmd!["--input", &keys, "--ram", "--at", "7200"], 300.0)?;
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for file in files(&out, ".bin") {
        std::fs::copy(&file, to.join(file_name(&file))).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// What a function of the game did with chosen arguments.
#[derive(Clone, Default)]
struct Tried {
    ok: bool,
    read: (u32, u32),
    at: u32,
    whole: bool,
    data: Vec<u8>,
}

/// What functions of the game do with chosen arguments, after the game has started. A call: the function, four arguments, and how many instructions it gets.
fn call(rom: &Path, calls: &[Vec<u32>]) -> Res<Vec<Tried>> {
    #[cfg(test)]
    if let Some(answers) = tests::made_up(calls) {
        return Ok(answers);
    }
    call_each(calls, &|calls, limit| call_once(rom, calls, limit))
}

fn call_each(calls: &[Vec<u32>], once: &(dyn Fn(&[Vec<u32>], f64) -> Result<Vec<Tried>, Bad> + Sync)) -> Res<Vec<Tried>> {
    let mut by: IndexMap<u32, Vec<Vec<u32>>> = IndexMap::new();
    calls.iter().for_each(|c| by.entry(c[0]).or_default().push(c.clone()));
    if by.len() > 1 { // a function with senseless arguments can stop the emulator itself, for example by what it writes to the hardware. Then only that function is out
        let alone = |i: usize| {
            let own = &by[i];
            match once(own, 30.0 + own.iter().map(|c| c[5] as u64).sum::<u64>() as f64 / 1_000_000.0) {
                Err(Bad::TooSlow) => Ok(vec![Tried::default(); own.len()]),
                x => x.map_err(String::from),
            }
        };
        let mut done: HashMap<u32, std::vec::IntoIter<Tried>> = HashMap::new();
        for (f, rows) in by.keys().zip(compare::each(3, by.len(), alone)) {
            done.insert(*f, rows?.into_iter());
        }
        return calls.iter().map(|c| done.get_mut(&c[0]).and_then(|x| x.next()).ok_or_else(|| "The emulator left out some calls.".into())).collect();
    }
    if calls.len() > 200 { // three emulators at the same time
        let parts: Vec<&[Vec<u32>]> = calls.chunks(calls.len().div_ceil(3)).collect();
        return Ok(compare::each(3, parts.len(), |i| once(parts[i], 300.0).map_err(String::from)).into_iter().collect::<Res<Vec<_>>>()?.concat());
    }
    if calls.is_empty() { Ok(vec![]) } else { Ok(once(calls, 300.0)?) }
}

fn call_once(rom: &Path, calls: &[Vec<u32>], limit: f64) -> Result<Vec<Tried>, Bad> {
    let tmp = folder("rom2rust-try-")?;
    let (list, out) = (tmp.path().join("calls.txt"), tmp.path().join("out"));
    write_text(&list, &calls.iter().map(|c| c.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n"))?;
    play(rom, &out, 300, &cmd!["--try", &list], limit)?;
    let data = std::fs::read(out.join("tries.bin")).map_err(|e| Bad::Other(e.to_string()))?;
    let (mut at, mut all) = (0, vec![]);
    for row in any_text(&out.join("tries.tsv"))?.lines() {
        let (state, rest) = row.split_once('\t').unwrap_or((row, ""));
        let [_, low, high, start, end, count, _] = rest.split('\t').map(hex).collect::<Res<Vec<_>>>()?[..] else { return Err(Bad::Other("The emulator wrote something odd.".into())) };
        let size = end.wrapping_sub(start) as usize;
        all.push(Tried { ok: state == "ok", read: (low, high), at: start, whole: count as usize == size, data: crate::bytes::cut(&data, at, at + size).to_vec() });
        at += size;
    }
    if all.len() < calls.len() {
        return Err(Bad::Other("The emulator left out some calls.".into()));
    }
    Ok(all)
}

/// One way in which this game packs its data: the function that unpacks, how it is called, and how a packed piece begins.
#[derive(Clone, Debug, Default)]
pub struct Way {
    function: u32,
    order: u32,
    skip: u32,
    /// Where the unpacked size stands. None when the head does not say it.
    size: Option<usize>,
    shift: u32,
    /// Numbers that are the same in all of them.
    same: IndexMap<usize, u32>,
    format: Option<&'static str>,
    worked: usize,
}

impl Way {
    fn to_json(&self) -> Value {
        let mut out = json!({"function": self.function, "order": self.order, "skip": self.skip, "size": self.size, "shift": self.shift, "same": self.same.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>()});
        if let Some(x) = self.format {
            out["format"] = x.into();
        }
        out["worked"] = self.worked.into();
        out
    }

    fn of(v: &Value) -> Way {
        let n = |k: &str| v[k].as_u64().unwrap_or(0) as u32;
        Way { function: n("function"), order: n("order"), skip: n("skip"), size: v["size"].as_u64().map(|x| x as usize), shift: n("shift"), worked: n("worked") as usize,
            same: v["same"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_u64()? as u32))).collect(),
            format: v["format"].as_str().map(|x| if x == "bios" { "bios" } else { "animation" }) }
    }

    fn call(&self, p: u32, skip: u32) -> Vec<u32> {
        let from = p + skip;
        let [a, b] = if self.order == 0 { [0x0200_0000, from] } else { [from, 0x0200_0000] };
        vec![self.function, a, b, 0, 0]
    }

    /// How big this is when it is unpacked, or 0: it does not begin like something packed.
    fn packed_size(&self, r: &Rom, p: u32) -> u32 {
        let Some(size) = self.size else { return 0 };
        if !p.is_multiple_of(4) || p + self.skip + 4 > r.end {
            return 0;
        }
        let head = |i: usize| r.word(p + 4 * i as u32);
        if self.same.iter().any(|(i, v)| (if self.shift != 0 && *i == size { head(*i) & 255 } else { head(*i) }) != *v) {
            return 0;
        }
        head(size) >> self.shift
    }
}

/// Which functions unpack, how they are called, and how a packed piece begins.
fn unpackers(r: &Rom, rom: &Path, pieces: &[u32], seen: &[Seen], known: &Functions) -> Res<Vec<Way>> {
    let size = ends(pieces, r.end);
    let mut by: IndexMap<u32, BTreeSet<u32>> = IndexMap::new();
    for x in seen.iter().filter(|x| x.uses & (MEMORY | TILES) != 0) {
        let Some(p) = place(pieces, x.first).map(|i| pieces[i]).filter(|p| size[p] - p >= 12) else { continue };
        for &pc in &x.who {
            if let Some((&f, _)) = known.range(..=pc as u64).next_back() && pc as u64 - f < 0x800 {
                by.entry(f as u32).or_default().insert(p);
            }
        }
    }
    let odd = |f: u32| f | known[&(f as u64)].thumb as u32;
    let mut some: IndexMap<u32, Vec<u32>> = IndexMap::new();
    for (f, read) in by {
        let read: Vec<u32> = read.into_iter().filter(|p| p % 4 == 0).collect();
        if read.len() >= 3 {
            some.insert(f, Chance::new(1).some(&read, read.len().min(24)));
        }
    }
    type Rows = Vec<(u32, Option<Tried>)>;
    let attempt = |ways: &[(u32, u32, u32)], most: usize, steps: u32| -> Res<IndexMap<(u32, u32, u32), Rows>> {
        let tries: Vec<((u32, u32, u32), u32)> = ways.iter().flat_map(|w| some[&w.0].iter().take(most).map(|p| (*w, *p))).collect();
        let calls: Vec<Vec<u32>> = tries.iter().map(|((f, order, skip), p)| { let mut c = Way { function: odd(*f), order: *order, ..Default::default() }.call(*p, *skip); c.push(steps); c }).collect();
        let mut good: IndexMap<_, Rows> = IndexMap::new();
        for ((way, p), x) in tries.into_iter().zip(call(rom, &calls)?) {
            let from = p + way.2;
            let fine = x.ok && x.whole && x.at == 0 && (from..from + 4).contains(&x.read.0) && x.data.len() as i64 > x.read.1 as i64 - p as i64 && x.data.len() >= 32;
            good.entry(way).or_default().push((p, fine.then_some(x)));
        }
        Ok(good)
    };
    let ways: Vec<_> = some.keys().flat_map(|f| [0, 1].into_iter().flat_map(move |order| [0, 4, 8, 12].map(|skip| (*f, order, skip)))).collect();
    let first: Vec<_> = attempt(&ways, 4, STEPS / 6)?.into_iter().filter(|(_, rows)| rows.iter().filter(|x| x.1.is_some()).count() >= 2).map(|x| x.0).collect();
    let mut found = vec![];
    for ((f, order, skip), rows) in attempt(&first, 24, STEPS)? {
        let ok: Vec<(u32, &Tried)> = rows.iter().filter_map(|(p, x)| Some((*p, x.as_ref()?))).collect();
        if ok.len() < 3 || ok.len() * 10 < rows.len() * 6 || ok.iter().map(|x| &x.1.data).collect::<HashSet<_>>().len() * 2 < ok.len() { // the same result for everything is no unpacking
            continue;
        }
        let heads: Vec<(Vec<u32>, usize)> = ok.iter().map(|(p, x)| ((0..skip.max(4)).step_by(4).map(|i| r.word(p + i)).collect(), x.data.len())).collect();
        let (mut size, mut shift, mut best): (_, _, Vec<&Vec<u32>>) = (0, 0, vec![]);
        for i in 0..heads[0].0.len() {
            for by in [0, 8] {
                let fits: Vec<&Vec<u32>> = heads.iter().filter(|(h, n)| (h[i] >> by) as usize == *n).map(|x| &x.0).collect();
                if fits.len() > best.len() {
                    (size, shift, best) = (i, by, fits);
                }
            }
        }
        // A few pieces of something else can unpack to nonsense. Without the size, a wrong place cannot be told from a right one.
        // A game can also have a second kind of packed block, without a size (`unsized`): then many different sizes that are all exact are proof enough.
        let exact = best.len() >= 8 && best.iter().map(|h| h[size] >> shift).collect::<HashSet<_>>().len() >= 5 && best.len() * 3 >= ok.len();
        if best.len() < 3 || best.len() * 10 < ok.len() * 7 && !exact {
            continue;
        }
        let mut same: IndexMap<usize, u32> = (0..best[0].len()).filter(|i| *i != size && best.iter().all(|h| h[*i] == best[0][*i])).map(|i| (i, best[0][i])).collect();
        if shift != 0 {
            same.insert(size, best[0][size] & 255);
        }
        found.push(Way { function: odd(f), order, skip, size: Some(size), shift, same, format: None, worked: best.len() });
    }
    found.sort_by_key(|u| std::cmp::Reverse(u.worked));
    Ok(found)
}

/// The pieces when these are packed. What follows a packed block is a piece of its own.
fn with(r: &Rom, packed: &All) -> Res<Vec<u32>> {
    let mut pieces: BTreeSet<u32> = follow(r, packed)?.into_iter().collect();
    pieces.extend(packed.values().map(|x| x.end).filter(|b| *b < r.end));
    let raw = pieces.iter().copied().filter(|p| !packed.contains_key(p)).collect();
    let strays = strays(r, &raw);
    Ok(pieces.into_iter().filter(|p| !strays.contains(p)).collect())
}

/// Where many pieces of the same size lie end to end: (first, end, size). A few of them may be cut by another address.
pub fn rows(pieces: &BTreeSet<u32>) -> Vec<(u32, u32, u32)> {
    const LEAST: u32 = 12;
    let order: Vec<u32> = pieces.iter().copied().collect();
    let next = || order.iter().copied().zip(order.iter().copied().skip(1));
    let sizes: Vec<u32> = Count::of(next().map(|(a, b)| b - a)).most().into_iter().take(16).filter(|(n, k)| *n >= 64 && *k >= LEAST as f64).map(|x| x.0).collect();
    let (mut out, mut done) = (vec![], 0);
    for (a, b) in next() {
        if a >= done && sizes.contains(&(b - a)) {
            let mut end = a;
            while pieces.contains(&end) {
                end += b - a;
            }
            if (end - a) / (b - a) > LEAST {
                done = end - (b - a); // what begins at the last address can have any size
                out.push((a, done, b - a));
            }
        }
    }
    out
}

/// In a row of equal pieces, an address in the middle of one is a number that only looks like it: when it stands alone, not in a table, and the code does not name it.
fn strays(r: &Rom, pieces: &BTreeSet<u32>) -> HashSet<u32> {
    let (mut out, mut at): (_, Option<HashMap<u32, Vec<usize>>>) = (HashSet::new(), None);
    let near = |i: usize| (i.saturating_sub(4)..r.words.len().min(i + 5)).any(|j| j != i && pieces.contains(&r.words[j]));
    for (first, end, size) in rows(pieces) {
        let inner: Vec<u32> = pieces.range(first..end).copied().filter(|p| (p - first) % size != 0).collect();
        if inner.is_empty() || inner.len() as u32 * 4 > (end - first) / size {
            continue;
        }
        let at = at.get_or_insert_with(|| {
            let mut at: HashMap<u32, Vec<usize>> = HashMap::new();
            r.words.iter().enumerate().filter(|x| pieces.contains(x.1)).for_each(|(i, x)| at.entry(*x).or_default().push(i));
            at
        });
        out.extend(inner.into_iter().filter(|p| at.get(p).is_some_and(|x| !x.iter().any(|&i| r.address(i) < r.behind || near(i)))));
    }
    out
}

// ---- What needs no function of the game: the formats that the BIOS unpacks ----

fn huffman(b: &[u8], bits: u32, size: usize) -> Option<(Vec<u8>, usize)> {
    let root = 5;
    let mut at = 4 + (b[4] as usize + 1) * 2;
    let (tree, mut pos, mut out, mut word, mut n) = (at, root, vec![], 0u32, 0);
    while out.len() < size {
        let row = crate::bytes::u32_at(b, at)?;
        at += 4;
        for i in (0..32).rev() {
            let bit = row >> i & 1;
            let to = (pos & !1) + (*b.get(pos)? as usize & 63) * 2 + 2 + bit as usize;
            if to >= tree {
                return None;
            }
            if b[pos] & (if bit == 1 { 0x40 } else { 0x80 }) == 0 {
                pos = to;
                continue;
            }
            let x = *b.get(to)? as u32;
            if bits == 0 || x.checked_shr(bits).unwrap_or(0) != 0 {
                return None;
            }
            word |= x.checked_shl(n).unwrap_or(0);
            n += bits;
            pos = root;
            if n == 32 {
                out.extend(word.to_le_bytes());
                (word, n) = (0, 0);
                if out.len() >= size {
                    break;
                }
            }
        }
    }
    out.truncate(size);
    Some((out, at))
}

/// One step of the BIOS: what comes out, and how many bytes were read. None when this is no such block.
fn bios_once(b: &[u8]) -> Option<(Vec<u8>, usize)> {
    if b.len() < 8 || ![0x10, 0x24, 0x28, 0x30, 0x81].contains(&b[0]) {
        return None;
    }
    let size = b[1] as usize | (b[2] as usize) << 8 | (b[3] as usize) << 16;
    if !(32..=0x40000).contains(&size) {
        return None;
    }
    if b[0] >> 4 == 2 {
        return huffman(b, b[0] as u32 & 15, size);
    }
    if b[0] == 0x81 { // each byte is the difference from the one before
        let mut last = 0u8;
        return Some((b.get(4..4 + size)?.iter().map(|c| { last = last.wrapping_add(*c); last }).collect(), 4 + size));
    }
    let (mut at, mut out) = (4, Vec::with_capacity(size + 130));
    while out.len() < size {
        let flags = *b.get(at)?;
        at += 1;
        if b[0] == 0x30 {
            let n = (flags & 127) as usize + if flags & 128 != 0 { 3 } else { 1 };
            if flags & 128 != 0 {
                out.extend(b.get(at).into_iter().flat_map(|x| std::iter::repeat_n(*x, n)));
                at += 1;
            } else {
                out.extend(&b[at.min(b.len())..(at + n).min(b.len())]);
                at += n;
            }
            continue;
        }
        for i in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if flags >> i & 1 == 1 {
                let (x, y) = (*b.get(at)? as usize, *b.get(at + 1)? as usize);
                at += 2;
                let back = ((x & 15) << 8 | y) + 1;
                for _ in 0..(x >> 4) + 3 {
                    out.push(out[out.len().checked_sub(back)?]);
                }
            } else {
                out.push(*b.get(at)?);
                at += 1;
            }
        }
    }
    if at > b.len() || b[0] != 0x10 && out.len() != size {
        return None;
    }
    out.truncate(size);
    Some((out, at))
}

/// Everything the BIOS can unpack here. Games pack twice or more: what comes out is a block again, and it is whole.
fn unpack_bios(b: &[u8]) -> Option<(Vec<u8>, usize)> {
    if b.first() == Some(&0x81) { // a difference alone proves nothing, any bytes have one
        return None;
    }
    let (mut data, end) = bios_once(b)?;
    while let Some((more, read)) = bios_once(&data).filter(|x| x.1 <= data.len() && data.len() - x.1 < 4) {
        let _ = read;
        data = more;
    }
    Some((data, end))
}

/// Which of these formats the game has, in the form of `unpackers`. A few blocks can be chance, many that end where the next address leads are not.
fn formats(r: &Rom) -> Vec<Way> {
    [("animation", 1), ("bios", 8)].into_iter().map(|(kind, least)| (kind, least, r.known_format(kind == "bios").len())).filter(|x| x.2 >= x.1)
        .map(|(kind, _, worked)| Way { format: Some(kind), worked, ..Default::default() }).collect()
}

/// The addresses that the code calculates, such as a place behind the start of a record. As a number they stand nowhere.
fn named(r: &Rom) -> HashSet<u32> {
    re!(PLACE, r"\A(?:\w+::?)?[0-9a-f]{8}\z");
    any_text(&r.folder.join("memory.tsv")).unwrap_or_default().lines().filter_map(|row| row.split('\t').nth(2)).filter(|x| PLACE.is_match(x)).filter_map(|x| hex(x).ok()).collect()
}

/// A block inside another one is chance.
fn apart(all: &mut All) {
    let mut last = 0;
    all.retain(|p, x| {
        let good = *p >= last;
        if good {
            last = x.end;
        }
        good
    });
}

/// All packed blocks. Those that are known show where other pieces begin, and some of these are packed too.
fn unpack_all(r: &Rom, rom: &Path, pieces: &[u32], how: &[Way]) -> Res<All> {
    let (mut out, mut tried, named) = (unpack(r, rom, pieces, how, None)?, pieces.iter().copied().collect::<HashSet<u32>>(), named(r));
    for _ in 0..if out.is_empty() { 0 } else { 12 } {
        let pieces = with(r, &out)?;
        let new: Vec<u32> = pieces.iter().copied().filter(|p| tried.insert(*p)).collect();
        // A block can stand behind a header, and nothing points to the block itself. It begins like the others, has a size that they have, and ends where something else begins.
        let sizes: HashSet<usize> = Count::of(out.values().map(|x| x.data.len())).0.into_iter().filter(|x| x.1 > 2.0).map(|x| x.0).collect();
        let begins = |p: u32| how.iter().any(|u| { let n = u.packed_size(r, p); sizes.contains(&(n as usize)) || n != 0 && named.contains(&p) });
        let inner: Vec<u32> = pairs(&pieces, r.end).filter(|(a, _)| *a >= r.behind && !out.contains_key(a)).flat_map(|(a, b)| (up(a) + 4..b.saturating_sub(12).max(up(a) + 4)).step_by(4)).filter(|p| !tried.contains(p) && begins(*p)).collect();
        tried.extend(&inner);
        let (mut found, behind) = (unpack(r, rom, &new, how, None)?, unpack(r, rom, &inner, how, None)?);
        let begin: HashSet<u32> = pieces.iter().chain(found.keys()).chain(behind.keys()).copied().collect();
        found.extend(behind.into_iter().filter(|(p, x)| begin.contains(&x.end) || x.end == r.end || named.contains(p)));
        if found.is_empty() {
            break;
        }
        out.extend(found);
        apart(&mut out);
    }
    Ok(out)
}

struct Unsized<'a> { r: &'a Rom, rom: &'a Path, u: Way }

/// The end and the contents of a block.
type Block = (u32, Rc<Vec<u8>>);
type Blocks = BTreeMap<u32, Block>;

impl Unsized<'_> {
    fn attempt(&self, places: &[u32], skip: u32) -> Res<Blocks> {
        let calls: Vec<Vec<u32>> = places.iter().map(|p| { let mut c = self.u.call(*p, skip); c.push(STEPS / 10); c }).collect();
        Ok(places.iter().zip(call(self.rom, &calls)?).filter(|(p, x)| x.ok && x.whole && x.at == 0 && x.data.len() >= 16 && (**p + skip..**p + skip + 4).contains(&x.read.0)).map(|(p, x)| (*p, (up(x.read.1), Rc::new(x.data)))).collect())
    }

    fn add(&self, how: &mut Vec<Way>, packed: &mut All, found: Blocks, skip: u32) {
        if found.is_empty() {
            return;
        }
        let k = how.iter().position(|h| h.size.is_none() && h.function == self.u.function && h.skip == skip).unwrap_or_else(|| {
            how.push(Way { function: self.u.function, order: self.u.order, skip, ..Default::default() });
            how.len() - 1
        });
        how[k].worked += found.len();
        packed.extend(found.into_iter().map(|(p, (end, data))| (p, Packed { end, data, how: k, format: None })));
    }

    /// The first two bytes when they can be a count.
    fn count(&self, p: u32) -> bool {
        (1..0x400).contains(&(self.r.word(p) & 0xFFFF))
    }
}

/// Adds packed blocks whose head does not say how big they are: their end proves them, it is where the next piece begins. One alone can be chance, so all that begin the same way are looked at together.
/// The heads: a count in 16 bits and 16 bits that are the same for all of them, or no head at all. Adds to both.
fn unsized_(r: &Rom, rom: &Path, packed: &mut All, how: &mut Vec<Way>) -> Res<()> {
    let tiles = |x: &Block| x.1.len().is_multiple_of(32);
    let (begin, high) = (r.behind, |p: u32| r.word(p) >> 16);
    for u in how.iter().filter(|u| u.size.is_some()).take(2).cloned().collect::<Vec<_>>() {
        let u = Unsized { r, rom, u };
        let (mut some, mut tried, mut sorts, mut speech): (Blocks, BTreeSet<u32>, BTreeSet<(u32, bool)>, HashSet<u32>) = Default::default();
        let mut far: BTreeMap<u32, Option<Block>> = BTreeMap::new();
        for _ in 0..6 { // what lies in a packed block is no address any more, which moves the ends of others
            let pieces = with(r, packed)?;
            let ends = ends(&pieces, r.end);
            let new: Vec<u32> = pieces.iter().copied().filter(|p| *p >= begin && p % 4 == 0 && !packed.contains_key(p) && ends[p] - p >= 24 && u.count(*p) && !tried.contains(p)).collect();
            tried.extend(&new);
            some.extend(u.attempt(&new, 4)?);
            let (mut groups, mut found): (IndexMap<u32, Vec<u32>>, Blocks) = Default::default();
            for &p in tried.iter().filter(|p| ends.contains_key(p) && !packed.contains_key(p)) {
                groups.entry(high(p)).or_default().push(p);
            }
            let whole = |p: &u32| some.get(p).filter(|x| x.0 == ends[p]);
            // Lines of speech: a number, how it is packed, and who speaks. Few have the same speaker, so the third byte alone tells the sort, and that they can be read is the proof.
            for kind in groups.keys().map(|sort| sort & 255).collect::<BTreeSet<_>>() {
                let all: Vec<u32> = groups.iter().filter(|(sort, _)| *sort & 255 == kind).flat_map(|x| x.1).copied().collect();
                let spoken: Blocks = all.iter().filter_map(|p| Some((*p, whole(p).filter(|x| story(&x.1))?.clone()))).collect();
                if spoken.len() >= 20 && spoken.len() * 10 >= all.len() * 7 {
                    found.extend(spoken);
                    speech.insert(kind);
                }
            }
            for (sort, all) in &groups {
                let good: Vec<(u32, &Block)> = all.iter().filter_map(|p| Some((*p, whole(p)?))).collect();
                let even = good.iter().filter(|x| tiles(x.1)).count();
                if good.len() >= 20 && good.len() * 10 >= all.len() * 9 {
                    sorts.insert((*sort, false));
                } else if even >= 20 && (good.len() - even) * 4 <= even * 3 { // small tables begin with a small number too, but only one of 16 or so ends up as whole tiles by chance: that is less than 5 of 100
                    sorts.insert((*sort, true));
                }
                found.extend(good.into_iter().filter(|(_, x)| sorts.contains(&(*sort, false)) || sorts.contains(&(*sort, true)) && tiles(x)).map(|(p, x)| (p, x.clone())));
            }
            // Some lines have an address between their head and the text.
            let open = |p: &u32| ends.contains_key(p) && !packed.contains_key(p) && !found.contains_key(p);
            let behind: Vec<u32> = tried.iter().copied().filter(|p| !speech.is_empty() && open(p) && !far.contains_key(p) && r.inside(r.word(p + 4))).collect();
            far.extend(behind.iter().map(|p| (*p, None)));
            far.extend(u.attempt(&behind, 8)?.into_iter().map(|(p, x)| (p, Some(x))));
            let spoken: Blocks = far.iter().filter(|x| open(x.0)).filter_map(|(p, x)| Some((*p, x.as_ref().filter(|x| x.0 == ends[p] && story(&x.1))?.clone()))).collect();
            let none = found.is_empty() && spoken.is_empty();
            u.add(how, packed, if spoken.len() >= 3 { spoken } else { Blocks::new() }, 8);
            if none {
                break;
            }
            u.add(how, packed, found, 4);
        }
        let sort = |p: u32| sorts.iter().find(|x| x.0 == high(p) && r.word(p) & 0xFFFF != 0).map(|x| x.1);
        // Several in a row, of which only the first has an address: their heads are alike, and the last one ends with the piece, but for a few bytes.
        let pieces = with(r, packed)?;
        let end_of = ends(&pieces, r.end);
        let mut rows: BTreeMap<u32, u32> = pieces.iter().copied().filter(|p| *p >= begin && p % 4 == 0 && !packed.contains_key(p) && end_of[p] - p >= 48 && sort(*p).is_some()).map(|p| (p, p)).collect(); // the last block of each
        let (mut parts, mut going): (BTreeMap<u32, Blocks>, BTreeSet<u32>) = (BTreeMap::new(), rows.keys().copied().collect());
        for _ in 0..200 {
            if going.is_empty() {
                break;
            }
            let mut got = u.attempt(&going.iter().map(|p| rows[p]).collect::<Vec<_>>(), 4)?;
            for p in std::mem::take(&mut going) {
                let (at, end) = (rows[&p], end_of[&p]);
                match got.remove(&at) {
                    Some(x) if x.0 <= end && (tiles(&x) || sort(p) != Some(true)) => {
                        let from = x.0;
                        parts.entry(p).or_default().insert(at, x);
                        if let Some(after) = (from..(from + 12).min(end - 12)).step_by(4).find(|a| high(*a) == high(p) && u.count(*a)) {
                            rows.insert(p, after);
                            going.insert(p);
                        } else if end - from > 24 {
                            parts.remove(&p);
                        }
                    }
                    _ => { parts.remove(&p); }
                }
            }
        }
        u.add(how, packed, parts.into_values().flatten().collect(), 4);
        // Inside records: only of a sort that is nearly always packed.
        let inner = |packed: &All, pieces: &[u32], fits: &dyn Fn(u32) -> bool| -> BTreeMap<u32, u32> {
            pairs(pieces, r.end).filter(|(a, _)| *a >= begin && !packed.contains_key(a)).flat_map(|(a, b)| (up(a) + 4..b.saturating_sub(12).max(up(a) + 4)).step_by(4).map(move |p| (p, b))).filter(|(p, _)| u.count(*p) && fits(*p)).collect()
        };
        let pieces = with(r, packed)?;
        let some = inner(packed, &pieces, &|p| sort(p) == Some(false));
        let mut got = u.attempt(&some.keys().copied().collect::<Vec<_>>(), 4)?;
        got.retain(|p, x| x.0 <= some[p]);
        let starts: HashSet<u32> = pieces.iter().chain(got.keys()).copied().chain([r.end]).collect();
        got.retain(|_, x| starts.contains(&x.0));
        u.add(how, packed, got, 4);
        // A line of speech behind a script.
        let pieces = with(r, packed)?;
        let starts: HashSet<u32> = pieces.iter().copied().chain([r.end]).collect();
        let some = inner(packed, &pieces, &|p| speech.contains(&(high(p) & 255)));
        let mut got = u.attempt(&some.keys().copied().collect::<Vec<_>>(), 4)?;
        got.retain(|_, x| starts.contains(&x.0) && story(&x.1));
        u.add(how, packed, got, 4);
        // Without any head: whole tiles, much smaller when packed, and an exact end.
        let pieces = with(r, packed)?;
        let end_of = ends(&pieces, r.end);
        let some: Vec<u32> = pieces.iter().copied().filter(|p| *p >= begin && p % 4 == 0 && !packed.contains_key(p) && end_of[p] - p >= 64 && !addresses(r, *p, end_of[p]) && !text(r.bytes(*p, end_of[p]))).collect();
        let mut got = u.attempt(&some, 0)?;
        got.retain(|p, x| x.0 == end_of[p] && tiles(x) && x.1.len() as u32 >= 2 * (end_of[p] - p));
        u.add(how, packed, got, 0);
        let mut at: IndexMap<u32, Vec<usize>> = IndexMap::new();
        for (i, x) in r.words.iter().enumerate().filter(|x| !speech.is_empty() && packed.contains_key(x.1) && high(*x.1) & 255 == 0) {
            at.entry(*x).or_default().push(i);
        }
        let mut spoken: HashMap<u32, bool> = HashMap::new();
        for (p, places) in at { // among lines of speech, what is no speech is a script that unpacks by chance
            let near: Vec<u32> = places.iter().flat_map(|&i| &r.words[i.saturating_sub(8)..r.words.len().min(i + 9)]).copied().filter(|x| *x != p && packed.contains_key(x)).collect();
            let mut said = |x: &u32| *spoken.entry(*x).or_insert_with(|| story(&packed[x].data));
            if how[packed[&p].how].size.is_none() && !said(&p) && near.len() >= 3 && near.iter().all(said) {
                packed.remove(&p);
            }
        }
        apart(packed);
    }
    Ok(())
}

/// Is this mostly a list of addresses? It can unpack to something by chance.
fn addresses(r: &Rom, a: u32, b: u32) -> bool {
    let w = r.numbers(a, b).1;
    w.iter().filter(|x| r.inside(**x)).count() * 2 >= w.len().max(1)
}

/// Every piece that begins like a packed one and really unpacks. sizes: of those whose head does not say it.
fn unpack(r: &Rom, rom: &Path, pieces: &[u32], how: &[Way], sizes: Option<&BTreeMap<u32, u32>>) -> Res<All> {
    let (mut out, sizes) = (All::new(), sizes.filter(|x| !x.is_empty()));
    for (n, u) in how.iter().enumerate() {
        if let Some(format) = u.format {
            if sizes.is_none() {
                for (p, (end, data)) in r.known_format(format == "bios") {
                    out.entry(*p).or_insert_with(|| Packed { end: *end, data: Rc::new(data.clone()), how: n, format: Some(format) });
                }
            }
            continue;
        }
        let begins = |p: u32| if u.size.is_some() { u.packed_size(r, p) } else { sizes.and_then(|x| x.get(&p)).copied().unwrap_or(0) };
        let some: Vec<u32> = pieces.iter().copied().filter(|p| !out.contains_key(p) && (1..=0x3FF00).contains(&begins(*p))).collect();
        let calls: Vec<Vec<u32>> = some.iter().map(|p| u.call(*p, u.skip)).collect();
        for (p, x) in some.into_iter().zip(call(rom, &calls)?) {
            if x.ok && x.whole && x.at == 0 && x.data.len() == begins(p) as usize && (p + u.skip..p + u.skip + 4).contains(&x.read.0) {
                out.insert(p, Packed { end: up(x.read.1).min(r.end), data: Rc::new(x.data), how: n, format: None });
            }
        }
    }
    apart(&mut out);
    Ok(out)
}

/// Where texts and numbers with a fraction begin and end in a piece that nobody knows: libraries keep them in one block, and nothing points to each.
fn inside(r: &Rom, a: u32, b: u32) -> BTreeSet<u32> {
    static TEXTS: LazyLock<regex::bytes::Regex> = LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)(?:[\x20-\x7e]{6,}\x00+){3,}").unwrap());
    let (mut out, mut at, mut last) = (BTreeSet::new(), up(a), a);
    while at + 64 <= b {
        let mut n = 0;
        while at + 8 * n + 8 <= b && (0x380..=0x440).contains(&(r.word(at + 8 * n + 4) >> 20 & 0x7FF)) {
            n += 1;
        }
        if n >= 8 {
            last = at + 8 * n;
            out.extend([at, last]);
        }
        at += if n >= 8 { 8 * n } else { 4 };
    }
    for m in TEXTS.find_iter(r.bytes(last, b)).filter(|m| m.len() >= 64) {
        out.extend([last + m.start() as u32, last + m.end() as u32]);
    }
    out.retain(|x| a < *x && *x < b);
    out
}

pub type Kinds = HashMap<u32, (&'static str, &'static str)>;

/// The ROM from `start` on in ranges of about one card: (first, end, kind). Pieces of the same table stay together: a table stands behind what it points to, or before it.
fn cut(r: &Rom, pieces: &[u32], kinds: &Kinds, start: u32) -> Vec<(u32, u32, &'static str)> {
    let pieces: Vec<u32> = pieces.iter().copied().filter(|p| *p >= start).collect();
    let ends = ends(&pieces, r.end);
    let mut rows: Vec<(u32, u32, &str)> = vec![]; // small tables do not break up what they belong to
    for &p in &pieces {
        let (kind, end) = (group(kinds[&p].0), ends[&p]);
        match rows.last_mut() {
            Some(x) if x.2 == kind || kind == "Tables" && end - p < 0x400 && x.2 != "Text" => x.1 = end,
            Some(x) if x.2 == "Tables" && x.1 - x.0 < 0x400 => (x.1, x.2) = (end, kind),
            _ => rows.push((p, end, kind)),
        }
    }
    if let Some(first) = rows.first().filter(|x| x.0 > start) {
        rows.insert(0, (start, first.0, "Unknown data"));
    }
    let mut i = 1;
    while i < rows.len() { // a few bytes of another kind get no card of their own
        if rows[i].2 == rows[i - 1].2 || rows[i].1 - rows[i].0 < 0x200 {
            rows[i - 1].1 = rows.remove(i).1;
        } else {
            i += 1;
        }
    }
    let (mut out, mut tied) = (vec![], vec![0; pieces.len() + 1]);
    for (i, &p) in pieces.iter().enumerate().filter(|(_, p)| kinds[p].0 == "table" && ends[p] - **p < 0x400) { // do not cut between a table and what it points to
        for x in r.numbers(p, ends[&p]).1.iter().filter(|x| r.inside(**x)) {
            if let Ok(k) = pieces.binary_search(x) && k.abs_diff(i) < 200 {
                tied[i.min(k)..i.max(k)].iter_mut().for_each(|n| *n += 1);
            }
        }
    }
    for (mut a, b, kind) in rows {
        while b - a > CARD {
            let (first, last) = (pieces.partition_point(|x| *x <= a + CARD / 2), pieces.partition_point(|x| *x <= a + CARD));
            let here = (first..last).min_by_key(|&k| (tied[k.checked_sub(1).unwrap_or(pieces.len())], std::cmp::Reverse(pieces[k]))).unwrap_or(0);
            let c = if here > 0 && pieces[here] < b { pieces[here] } else { b.min(pieces.get(last).copied().unwrap_or(b)) };
            out.push((a, c, kind));
            a = c;
        }
        if b > a {
            out.push((a, b, kind));
        }
    }
    out
}

// ---- Files that a person can open, and back ----

fn png(w: usize, h: usize, pixels: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut part = |t: &[u8], b: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(t);
        crc.update(b);
        out.extend((b.len() as u32).to_be_bytes());
        out.extend(t.iter().chain(b));
        out.extend(crc.sum().to_be_bytes());
    };
    part(b"IHDR", &[&(w as u32).to_be_bytes()[..], &(h as u32).to_be_bytes(), &[8, 3, 0, 0, 0]].concat());
    part(b"PLTE", &(0..=255).flat_map(|i| [i, i, i]).collect::<Vec<u8>>());
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::new(6));
    pixels.chunks(w.max(1)).for_each(|row| { let _ = z.write_all(&[0]).and_then(|()| z.write_all(row)); });
    part(b"IDAT", &z.finish().unwrap_or_default());
    part(b"IEND", b"");
    out
}

fn pixels(png: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let number = |at: usize| crate::bytes::u32_be(png, at).map(|x| x as usize);
    let (w, h, mut at, mut body) = (number(16)?, number(20)?, 8, vec![]);
    while at < png.len() {
        let n = number(at)?;
        if png.get(at + 4..at + 8)? == b"IDAT" {
            body.extend(png.get(at + 8..at + 8 + n)?);
        }
        at += n + 12;
    }
    let mut flat = vec![];
    flate2::read::ZlibDecoder::new(&body[..]).read_to_end(&mut flat).ok()?;
    Some((w, h, flat.chunks(w + 1).take(h).flat_map(|row| &row[1..]).copied().collect()))
}

/// 240 x 160 dots of one byte, in rows: then a dot is like the one below it, more than in tiles.
pub fn screen(b: &[u8]) -> bool {
    if b.len() != 38400 {
        return false;
    }
    let same = |i: &usize, d: usize| b[*i] == b[i + d];
    let rows = (0..38160).step_by(7).filter(|i| same(i, 240)).count();
    rows * 4 > 38160 / 7 && rows as f64 > ((0..38160).step_by(7).filter(|i| i % 64 < 56 && same(i, 8)).count() * 8) as f64 / 7.0
}

/// Both halves of each byte: 16 colours.
pub fn nibbles(b: &[u8]) -> Vec<u8> {
    b.iter().flat_map(|c| [c & 15, c >> 4]).collect()
}

/// Tiles with 256 colours, not 16: read the wrong way, neighbours differ more.
fn deep(b: &[u8]) -> bool {
    let a = &b[..b.len().min(8192)];
    let like = |a: &[u8]| (1..a.len()).filter(|i| i % 8 != 0 && a[*i] == a[i - 1]).count() as f64 / ((a.len() * 7) as f64 / 8.0).max(1.0);
    like(a) >= like(&nibbles(a)) || a.iter().max().is_none_or(|x| *x < 16)
}

/// The ending and the bytes of a file for this piece.
fn export(kind: &str, b: &[u8]) -> (&'static str, Vec<u8>) {
    let pairs = || halves(b).into_iter().map(u32::from);
    match kind {
        "tiles" | "sprites" if b.len() >= 32 && b.len().is_multiple_of(32) => {
            let deep = b.len().is_multiple_of(64) && deep(b);
            let a = if deep { b.to_vec() } else { nibbles(b) };
            let count = a.len() / 64;
            let wide = [32, 30, 25, 20, 16, 8, 4, 2, 1].into_iter().find(|w| count % w == 0 && w * w <= count * 2).unwrap_or(1);
            let mut rows = Vec::with_capacity(a.len());
            for (t, y) in (0..count / wide).flat_map(|t| (0..8).map(move |y| (t, y))) {
                (0..wide).map(|x| (t * wide + x) * 64 + y * 8).for_each(|at| rows.extend(&a[at..at + 8]));
            }
            (if deep { ".256.png" } else { ".16.png" }, png(wide * 8, count / wide * 8, &rows))
        }
        "bitmap" if b.len() == 38400 => (".screen.png", png(240, 160, b)),
        "animation" if animation(b) == b.len() => (".flc", b.to_vec()),
        "sound" if b.len() >= 256 => {
            let n = b.len() as u32;
            let mut out = [&b"RIFF"[..], &(36 + n).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &[1, 0, 1, 0], &16000u32.to_le_bytes(), &16000u32.to_le_bytes(), &[1, 0, 8, 0], b"data", &n.to_le_bytes()].concat();
            out.extend(b.iter().map(|c| c ^ 128));
            (".wav", out)
        }
        "colours" if b.len().is_multiple_of(2) => (".colours.txt", pairs().map(|v| format!("{v:04x} #{:02x}{:02x}{:02x}\n", (v & 31) * 255 / 31, (v >> 5 & 31) * 255 / 31, (v >> 10 & 31) * 255 / 31)).collect::<String>().into_bytes()),
        "maps" if b.len().is_multiple_of(2) => (".map.csv", pairs().map(|x| format!("{x:04x}")).collect::<Vec<_>>().chunks(32).map(|x| x.join(",") + "\n").collect::<String>().into_bytes()),
        "text" => (".txt", b.iter().map(|&c| if (32..127).contains(&c) && c != 92 { (c as char).to_string() } else { format!("\\x{c:02x}{}", if c == 0 || c == 10 { "\n" } else { "" }) }).collect::<String>().into_bytes()),
        "table" if b.len().is_multiple_of(4) => (".words.txt", crate::bytes::words(b).iter().map(|x| format!("{x:08x}\n")).collect::<String>().into_bytes()),
        _ => (".bin", b.to_vec()),
    }
}

/// The bytes that a file of `export` stands for.
fn back(ending: &str, f: &[u8]) -> Option<Vec<u8>> {
    let numbers = |text: &str| text.split([',', '\n']).filter(|x| !x.is_empty()).map(|x| u16::from_str_radix(x.split(' ').next().unwrap_or(""), 16).ok().map(u16::to_le_bytes)).collect::<Option<Vec<_>>>().map(|x| x.concat());
    let said = || std::str::from_utf8(f).ok();
    match ending {
        ".screen.png" => pixels(f).map(|x| x.2),
        ".256.png" | ".16.png" => {
            let (w, h, p) = pixels(f)?;
            let mut a = Vec::with_capacity(p.len());
            for (ty, x) in (0..h / 8).flat_map(|ty| (0..w).step_by(8).map(move |x| (ty, x))) {
                (0..8).map(|y| (ty * 8 + y) * w + x).for_each(|at| a.extend(&p[at..at + 8]));
            }
            Some(if ending == ".256.png" { a } else { a.chunks(2).map(|x| x[0] | x[1] << 4).collect() })
        }
        ".wav" => Some(f.get(44..)?.iter().map(|c| c ^ 128).collect()),
        ".colours.txt" | ".map.csv" => numbers(said()?),
        ".txt" => {
            let (text, mut out) = (f.iter().copied().filter(|c| *c != b'\n').collect::<Vec<_>>(), vec![]);
            let mut i = 0;
            while i < text.len() {
                if text[i] == b'\\' && text.get(i + 1) == Some(&b'x') {
                    out.push(u8::from_str_radix(std::str::from_utf8(text.get(i + 2..i + 4)?).ok()?, 16).ok()?);
                    i += 4;
                } else {
                    out.push(text[i]);
                    i += 1;
                }
            }
            Some(out)
        }
        ".words.txt" => said()?.split_whitespace().map(|x| u32::from_str_radix(x, 16).ok().map(u32::to_le_bytes)).collect::<Option<Vec<_>>>().map(|x| x.concat()),
        _ => Some(f.to_vec()),
    }
}

// ---- The step in the pipeline ----

/// The snapshot beside the recovered program, made now when there is none: its files without their endings. Empty when the game cannot be played.
pub fn memory(rom: &Path, folder: &Path) -> Res<String> {
    let dest = folder.parent().unwrap_or(folder);
    if (file_name(folder) == "recovered" || file_name(folder).starts_with("analysis-")) && emulator()?.is_file() {
        let _ = snapshot(rom, &dest.join("snapshot")); // `scan` says it
    }
    Ok(rom_calls::snapshot_of(dest))
}

/// Writes data/GROUP/data_ADDRESS.c for each card, pieces.tsv and unpackers.json into the folder of the recovered program.
pub fn scan(folder: &Path, rom: &Path, say: &dyn Fn(&str)) -> Res<Vec<(u32, u32, &'static str)>> {
    let r = Rom::new(folder, std::fs::read(rom).map_err(|e| format!("{}: {e}", rom.display()))?)?;
    let known = rom_calls::functions(folder)?;
    let (mut pieces, mut seen, mut how, mut packed) = (follow(&r, &All::new())?, vec![], vec![], All::new());
    if emulator()?.is_file() {
        let mut look = || -> Res<()> {
            if file_name(folder) == "recovered" || file_name(folder).starts_with("analysis-") { // the work folder of `split`
                snapshot(rom, &folder.parent().unwrap_or(folder).join("snapshot"))?;
            }
            seen = watch(rom, folder.parent().unwrap_or(folder), RUNS, FRAMES)?;
            how = unpackers(&r, rom, &pieces, &seen, &known)?;
            how.extend(formats(&r));
            packed = unpack_all(&r, rom, &pieces, &how)?;
            unsized_(&r, rom, &mut packed, &mut how)
        };
        if let Err(e) = look() {
            say(&format!("The game could not be watched, so its data is only sorted by its looks: {}", head(&e, 300)));
        }
        pieces = with(&r, &packed)?;
    } else {
        say("The GBA emulator is missing, so nobody can see what the data is for.");
    }
    let start = r.behind; // the data begins there, also when nothing leads to it
    let sorted = |a: &[u32], more: &mut dyn Iterator<Item = u32>| a.iter().copied().chain(more).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    pieces = sorted(&pieces, &mut [start].into_iter().filter(|a| r.inside(*a)));
    let mut kinds = name(&r, &pieces, &packed, &seen, &known);
    let more: BTreeSet<u32> = pairs(&pieces, r.end).filter(|(p, _)| *p >= start && !packed.contains_key(p) && kinds[p].0 == "unknown").flat_map(|(p, end)| inside(&r, p, end)).collect();
    if !more.is_empty() {
        pieces = sorted(&pieces, &mut more.into_iter());
        kinds = name(&r, &pieces, &packed, &seen, &known);
    }
    let (ranges, ends) = (cut(&r, &pieces, &kinds, start), ends(&pieces, r.end));
    write_text(&folder.join("pieces.tsv"), &pieces.iter().map(|p| {
        let (x, (kind, why)) = (packed.get(p), kinds[p]);
        format!("{p:08x}\t{:08x}\t{kind}\t{}\t{}\t{why}\n", ends[p], x.map_or(0, |x| x.data.len()), x.map_or("-".into(), |x| x.how.to_string()))
    }).collect::<String>())?;
    write_text(&folder.join("unpackers.json"), &python::indented(&how.iter().map(Way::to_json).collect::<Vec<_>>().into(), 1, true))?;
    write_text(&folder.join("watch.tsv"), &seen.iter().map(|x| format!("{:08x}\t{:08x}\t{:x}\t{}\n", x.first, x.end, x.uses, x.who.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(","))).collect::<String>())?;
    let _ = std::fs::remove_dir_all(folder.join("data")); // of an earlier split
    let mut count = Count::default();
    for &(a, b, group) in &ranges {
        let to = folder.join("data").join(group.to_lowercase().replace(' ', "_"));
        std::fs::create_dir_all(&to).map_err(|e| format!("{}: {e}", to.display()))?;
        let rows = &pieces[pieces.partition_point(|p| *p < a)..pieces.partition_point(|p| *p < b)];
        let mut text = format!("// {group}: ROM {a:08x} to {b:08x}, {} bytes, {} pieces. Written by the pipeline, which also does this card.\nconst unsigned char data_{a:08x}[{}] = {{\n", commas((b - a) as usize), rows.len(), b - a);
        for p in rows {
            text += &format!("  [0x{:x}] = {{ {}, {}{} }},\n", p - a, kinds[p].0, ends[p] - p, packed.get(p).map_or(String::new(), |x| format!(", unpacked {}", x.data.len())));
        }
        write_text(&to.join(format!("data_{a:08x}.c")), &(text + "};\n"))?;
        count.add(group, (b - a) as f64);
    }
    say(&format!("Data: {} pieces, {} of them packed ({} bytes, {} unpacked). {} bytes.", commas(pieces.len()), commas(packed.len()), commas(packed.iter().map(|(p, x)| (x.end - p) as usize).sum()), commas(packed.values().map(|x| x.data.len()).sum()),
        count.most().iter().map(|(k, v)| format!("{k} {}", commas(*v as usize))).collect::<Vec<_>>().join(", ")));
    Ok(ranges)
}

pub fn from_rom(data: &Value) -> bool {
    Path::new(crate::cards::text(data, "root")).join("pieces.tsv").is_file()
}

/// The data trace misses instructions that are fetched but never read as data.
/// Only count instruction bytes present in both exports, leaving gaps untouched.
fn instruction_ranges(r: &Rom) -> Res<Vec<(u32, u32)>> {
    let file = r.folder.join("pcode.tsv");
    if !file.is_file() { return Ok(vec![]) }
    let mut modes = HashMap::new();
    for line in any_text(&r.folder.join("functions.tsv"))?.lines() {
        let mut fields = line.split('\t').skip(1);
        if let (Some(address), Some(mode @ ("T" | "A"))) = (fields.next(), fields.next()) {
            modes.insert(hex(address)?, mode == "T");
        }
    }
    let mut thumb = None;
    let mut spans = vec![];
    for line in any_text(&file)?.lines() {
        if let Some(row) = line.strip_prefix("F\t") {
            thumb = modes.get(&hex(row.split('\t').next().unwrap())?).copied();
        }
        let (Some(short), Some(row)) = (thumb, line.strip_prefix("I\t")) else { continue };
        let at = hex(row.split('\t').next().unwrap())?;
        if !r.inside(at) || !r.is_code(at) { continue }
        let width = if short && r.bytes(at, at + 2).get(1).is_none_or(|b| b & 0xf8 != 0xf0) { 2 } else { 4 };
        if at + width <= r.end && r.is_code(at + width - 1) { spans.push((at, at + width)); }
    }
    spans.sort_unstable();
    let mut merged: Vec<(u32, u32)> = vec![];
    for (start, end) in spans {
        if let Some(last) = merged.last_mut().filter(|last| last.1 >= start) {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Ok(merged)
}

// Validate a BIOS LZ10 block, including every back-reference and the
// declared output boundary. No allocation based on untrusted lengths.
fn lz10_span(input: &[u8]) -> Option<usize> {
    let header = u32::from_le_bytes(input.get(..4)?.try_into().ok()?);
    let size = (header >> 8) as usize;
    if header & 255 != 0x10 || !(32..=0x40000).contains(&size) { return None; }
    let (mut at, mut decoded, mut references) = (4, 0usize, 0);
    while decoded < size {
        let flags = *input.get(at)?;
        at += 1;
        for bit in (0..8).rev() {
            if flags >> bit & 1 == 0 {
                input.get(at)?;
                decoded += 1;
                at += 1;
            } else {
                let pair = u16::from_be_bytes(input.get(at..at+2)?.try_into().ok()?);
                if (pair & 0xfff) as usize >= decoded { return None; }
                decoded += 3 + (pair >> 12) as usize;
                references += 1;
                at += 2;
            }
            if decoded >= size {
                return (decoded == size && references >= 2).then_some(at);
            }
        }
    }
    None
}

// Validate one or more contiguous, 4-byte-aligned BIOS LZ10 blocks filling
// an input span. Between blocks only 0x00/0xFF alignment bytes are accepted.
fn lz10_sequence(input: &[u8]) -> Option<usize> {
    let (mut at, mut count) = (0usize, 0usize);
    while at < input.len() {
        let used = lz10_span(&input[at..])?;
        let end = at + used;
        let next = (end + 3) & !3;
        let pad = &input[end..next.min(input.len())];
        if !pad.iter().all(|&x| x == 0 || x == 255) { return None; }
        count += 1;
        if next >= input.len() || input[next..].iter().all(|&x| x == 255) {
            return Some(if count == 1 { end } else { next.min(input.len()) });
        }
        at = next;
    }
    None
}

// Follow short, straight-line Thumb setups (including a shared tail) that
// explicitly initialise DMA3 source, destination and count. Giving up on
// any unknown instruction prevents stale register values becoming evidence.
fn palette_dma(image: &[u8], base: u32, mut pc: u32) -> Option<(u32,u32)> {
    let mut regs = [None; 8];
    let mut source = None;
    let mut dest = None;
    for _ in 0..16 {
        let at = pc.checked_sub(base)? as usize;
        let op = u16::from_le_bytes(image.get(at..at+2)?.try_into().ok()?);
        let rd = (op & 7) as usize;
        let rn = ((op >> 3) & 7) as usize;
        let rt = ((op >> 8) & 7) as usize;
        match op & 0xf800 {
            0x4800 => {
                let pool = ((pc + 4) & !3) + u32::from(op & 255)*4;
                let start = pool.checked_sub(base)? as usize;
                regs[rt] = Some(u32::from_le_bytes(image.get(start..start+4)?.try_into().ok()?));
            }
            0x2000 => regs[rt] = Some(u32::from(op & 255)),
            0 => regs[rd] = Some(regs[rn]? << ((op >> 6) & 31)),
            0xe000 => {
                pc = (pc+4).wrapping_add_signed(((op as i16) << 5 >> 4) as i32);
                continue;
            }
            0x6000 => {
                let value = regs[rd]?;
                match regs[rn]?.checked_add(u32::from((op >> 6) & 31)*4)? {
                    0x040000d4 => source = Some(value),
                    0x040000d8 => dest = Some(value),
                    0x040000dc if value & 0xfbff0000 == 0x80000000 => {
                        let width = if value & (1<<26) == 0 {2} else {4};
                        let len = (value & 0xffff)*width;
                        let (lo,to) = (source?, dest?);
                        if len == 0 || lo%width != 0 || to%width != 0 || to < 0x05000000 ||
                            to.checked_add(len)? > 0x05000400 || lo < base ||
                            lo.checked_add(len)? - base > image.len() as u32 { return None; }
                        return Some((lo,lo+len));
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        pc += 2;
    }
    None
}

// A pointer-like pattern in the middle of a 16-bit colour is not a
// record boundary. Require a known palette start and whole 256-colour
// banks, ending at the first bank that is not entirely BGR555.
fn palette_banks(bytes: &[u8]) -> usize {
    bytes.chunks_exact(512).take(16).take_while(|bank| {
        bank.chunks_exact(2).all(|v| v[1] < 128)
            && bank.chunks_exact(2).collect::<HashSet<_>>().len() >= 16
    }).count() * 512
}

// Validate ordered, bounded track spans from a multi-track sound header.
// The first command and terminator of each independent track must agree.
fn sound_spans(image: &[u8], base: u32, at: usize) -> Option<Vec<(u32,u32)>> {
    let count = *image.get(at)? as usize;
    let rev = *image.get(at+3)?;
    if !(2..=16).contains(&count) || !matches!(rev, 0x00 | 0x80) { return None; }
    let offset = |i| {
        let ptr = u32::from_le_bytes(image.get(i..i+4)?.try_into().ok()?);
        Some(ptr.checked_sub(base)? as usize)
    };
    let bank = offset(at+4)?;
    if bank%4 != 0 || bank >= at { return None; }
    // A nonzero second byte occurs in extended headers. Validate
    // these with at least four independently bounded track pointers.
    if *image.get(at+1)? != 0 && count < 4 { return None; }
    let mut limits = (0..count).map(|i|offset(at+8+4*i)).collect::<Option<Vec<_>>>()?;
    limits.push(at);
    let mut spans = vec![];
    for pair in limits.windows(2) {
        let (a,b) = (pair[0], pair[1]);
        let track = image.get(a..b)?;
        if track.len()<4 || !track.starts_with(&[0xbc,0]) ||
            track.iter().rev().skip_while(|&&v| v==0).next() != Some(&0xb1) { return None; }
        spans.push((base+a as u32,base+b as u32));
    }
    Some(spans)
}

// Detect an embedded GBA ROM / multiboot header using the main ROM's exact
// 156-byte Nintendo logo, fixed byte 0x96, ARM branch vector, and header complement checksum.
fn embedded_gba_header(r: &Rom, at: u32) -> bool {
    if at < r.base + 0x100 || at % 4 != 0 || at + 0xc0 > r.end { return false; }
    let hdr = r.bytes(at, at + 0xc0);
    if hdr.len() < 0xc0 || hdr[3] != 0xea || hdr[0xb2] != 0x96 { return false; }
    if &hdr[4..0xa0] != r.bytes(r.base + 4, r.base + 0xa0) { return false; }
    let sum = hdr[0xa0..0xbd].iter().fold(0x19u8, |a, &b| a.wrapping_add(b));
    0u8.wrapping_sub(sum) == hdr[0xbd]
}

// Validate a small, smooth signed 16-bit curve ending at a 0x7fff sentinel
// (with an optional trailing 0x0000 alignment halfword at the end of a piece).
fn sentinel_i16_curve(input: &[u8]) -> Option<usize> {
    if input.len() < 34 || input.len() % 2 != 0 { return None; }
    let mut prev: Option<i16> = None;
    let mut count = 0usize;
    for (i, pair) in input.chunks_exact(2).enumerate() {
        let v = i16::from_le_bytes([pair[0], pair[1]]);
        if v == 0x7fff {
            if count < 16 { return None; }
            let end = (i + 1) * 2;
            return (end == input.len() || input[end..] == [0, 0]).then_some(input.len());
        }
        if v.abs() > 64 { return None; }
        if let Some(p) = prev && (v as i32 - p as i32).abs() > 8 { return None; }
        prev = Some(v);
        count += 1;
    }
    None
}

// Validate a null-terminated table of (ROM data pointer, small count) 8-byte pairs.
fn ptr_count_table(r: &Rom, start: u32, end: u32) -> Option<usize> {
    if start % 4 != 0 || end < start + 40 { return None; }
    let mut cur = start;
    let mut count = 0usize;
    while cur + 8 <= end {
        let (ptr, n) = (r.word(cur), r.word(cur + 4));
        if ptr == 0 && n == 0 {
            return (count >= 4).then_some((cur + 8 - start) as usize);
        }
        if !r.inside(ptr) || ptr % 4 != 0 || r.is_code(ptr) || n > 0xff { return None; }
        cur += 8;
        count += 1;
    }
    None
}

// Follow a Thumb `mov rCount,#N; ...; ldr rTbl,[pc,#imm]; ...; lsl rOff,rCount,#shift`
// loop to prove the exact byte span (N + 1) * (1 << shift) of a record table.
fn bounded_thumb_table(r: &Rom, a: u32, b: u32) -> Vec<(u32, u32, u32)> {
    let mut out = vec![];
    if a < r.base || b > r.end || b < a + 10 { return out; }
    let mut movs: [(u32, usize); 8] = [(0, 0); 8];
    let mut has_mov = [false; 8];
    for pc in (a..b.saturating_sub(2)).step_by(2) {
        let op = u16::from_le_bytes(r.bytes(pc, pc + 2).try_into().unwrap());
        if op & 0xf800 == 0x2000 {
            let rd = ((op >> 8) & 7) as usize;
            let val = (op & 0xff) as usize;
            if val >= 4 { movs[rd] = (pc, val); has_mov[rd] = true; }
            else { has_mov[rd] = false; }
        } else if op & 0xf800 == 0x4800 {
            let pool = ((pc + 4) & !3) + u32::from(op & 255) * 4;
            let tbl = r.word(pool);
            if !r.inside(tbl) || tbl % 4 != 0 || r.is_code(tbl) { continue; }
            // Look ahead up to 16 bytes for `lsl rOff, rCount, #shift` where mov rCount,#N was recent.
            for off in (2..=16).step_by(2) {
                if pc + off + 2 > b { break; }
                let next = u16::from_le_bytes(r.bytes(pc + off, pc + off + 2).try_into().unwrap());
                let shift = (next >> 6) & 31;
                if next & 0xf800 != 0 || !(1..=4).contains(&shift) { continue; }
                let rcnt = ((next >> 3) & 7) as usize;
                if !has_mov[rcnt] || pc.saturating_sub(movs[rcnt].0) > 16 { continue; }
                let stride = 1u32 << shift;
                let len = (movs[rcnt].1 as u32 + 1) * stride;
                if tbl.checked_add(len).is_some_and(|hi| hi <= r.end && !r.code.iter().any(|&(x, y)| x < hi && y > tbl)) {
                    out.push((tbl, tbl + len, pc));
                    break;
                }
            }
        }
    }
    out
}

/// A bounded record can span several pieces, even several cards. Retain the
/// source of both boundaries so that the classification can be audited.
fn bounded_records(r: &Rom) -> BTreeMap<u32, (u32, &'static str, u32)> {
    let mut records = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for &(a, b) in &r.code {
        // Thumb: ldr base,[pc,#imm]; lsl r0,r0,#2; ldr r0,[base,r0]; bx lr.
        // Require a real indexed lookup, not a coincidental pair of pointers.
        if b < a + 8 || b > r.end { continue }
        let first = u16::from_le_bytes(r.bytes(a,a+2).try_into().unwrap());
        let reg = (first >> 8) & 7;
        if first & 0xf800 != 0x4800 || reg == 0
            || r.bytes(a+2,a+4) != 0x0080u16.to_le_bytes()
            || r.bytes(a+4,a+6) != (0x5800u16 | reg << 3).to_le_bytes()
            || r.bytes(a+6,a+8) != 0x4770u16.to_le_bytes() { continue }
        let table = r.word(((a+4)&!3) + u32::from(first & 255)*4);
        if !r.inside(table) || table % 4 != 0 || !seen.insert(table) { continue }
        let (_, words) = r.numbers(table, r.end);
        let n = words.iter().take_while(|&&v| r.inside(v) && v % 4 == 0).count();
        let mut i = 0;
        while i < n {
            let first = i;
            while i+1 < n && words[i] < words[i+1] { i += 1; }
            if i-first >= 16 && words[first] >= table + n as u32*4 {
                for j in first..i {
                    let (lo, hi) = (words[j], words[j+1]);
                    if hi-lo <= 0x20000 && !r.code.iter().any(|&(x,y)| x < hi && y > lo) {
                        records.insert(lo, (hi, "indexed", table + j as u32*4));
                    }
                }
            }
            i += 1;
        }
    }
    for &(a,b) in &r.code {
        if a < r.base || b > r.end { continue; }
        for pc in (a..b).step_by(2) {
            if r.bytes(pc,pc+2).get(1).is_some_and(|op| op & 0xf8 == 0x48)
                && let Some((lo,hi)) = palette_dma(&r.rom,r.base,pc)
                && !r.code.iter().any(|&(x,y)| x < hi && y > lo) {
                records.insert(lo,(hi,"palette DMA",pc));
            }
        }
    }
    for (index, &header) in r.words.iter().enumerate() {
        if !matches!(header & 0xff000000, 0x00000000 | 0x80000000) { continue; }
        if let Some(spans) = sound_spans(&r.rom,r.base,index*4) {
            for (lo,hi) in spans {
                if !r.code.iter().any(|&(x,y)| x < hi && y > lo) {
                    records.insert(lo,(hi,"sound track",r.address(index)));
                }
            }
        }
    }
    // DirectSound voice descriptor pointing at a PCM header with a valid loop and size.
    for (i, voice) in r.words.windows(3).enumerate() {
        let [kind, ptr, envelope] = [voice[0],voice[1],voice[2]];
        // Bit 3 selects fixed-rate DirectSound. It has the same wave header.
        if !matches!(kind & 0xff, 0 | 8) || (kind >> 8 & 255) > 127 || envelope == 0 ||
            !r.inside(ptr) || ptr % 4 != 0 || ptr+16 > r.end { continue }
        let (flags, rate, repeat, size) = (r.word(ptr),r.word(ptr+4),r.word(ptr+8),r.word(ptr+12));
        if !matches!(flags, 0 | 0x40000000) || !(1024*1000..=1024*96000).contains(&rate)
            || repeat >= size || (flags == 0 && repeat != 0) || size < 16 || size > r.end-ptr-16 { continue }
        let end = ptr+16+size;
        if !r.code.iter().any(|&(x,y)| x < end && y > ptr) {
            records.insert(ptr, (end, "pcm", r.address(i)));
        }
    }
    // Embedded GBA ROM / multiboot images bounded by an adjacent literal-pool {start, end} pair
    // (or the next embedded header in the same pool), capped at the 256 KB EWRAM multiboot limit.
    let headers: Vec<u32> = (0..r.words.len()).map(|i| r.address(i)).filter(|&a| embedded_gba_header(r, a)).collect();
    if !headers.is_empty() {
        let header_set: HashSet<u32> = headers.iter().copied().collect();
        for &a in &headers {
            let mut best: Option<(u32, u32)> = None;
            for (i, &w) in r.words.iter().enumerate() {
                if w != a { continue; }
                let lo = i.saturating_sub(4);
                let hi = (i + 5).min(r.words.len());
                for &other in &r.words[lo..hi] {
                    if other > a + 0xc0 && other <= r.end && other % 4 == 0 && other - a <= 0x40000
                        && (header_set.contains(&other) || (i > 0 && other == r.words[i - 1]) || (i + 1 < r.words.len() && other == r.words[i + 1]))
                        && best.is_none_or(|(b, _)| other < b) {
                        best = Some((other, r.address(i)));
                    }
                }
            }
            if let Some((end, src)) = best {
                records.insert(a, (end, "embedded GBA ROM", src));
            }
        }
    }
    for &(a, b) in &r.code {
        for (lo, hi, pc) in bounded_thumb_table(r, a, b) {
            // Only keep if lo is a known ROM pointer boundary and not already classified.
            if !records.contains_key(&lo) {
                records.insert(lo, (hi, "bounded table", pc));
            }
        }
    }
    records
}

/// Does all data cards of a ROM: a file for every piece in assets/, and proof that each stands for exactly the bytes of the game. Returns the state of each card.
pub fn carry(data: &Value, project: &Path) -> Res<IndexMap<String, Value>> {
    re!(FILE, r"\Adata/(\w+)/data_(\w{8})\.c\z");
    re!(SPAN, r"ROM (\w+) to (\w+),");
    let (folder, rom) = (Path::new(crate::cards::text(data, "root")), Path::new(crate::cards::text(data, "source")));
    let r = Rom::new(folder, std::fs::read(rom).map_err(|e| format!("{}: {e}", rom.display()))?)?;
    let how: Vec<Way> = crate::cards::read_json(&folder.join("unpackers.json"))?.as_array().into_iter().flatten().map(Way::of).collect();
    let instructions = instruction_ranges(&r)?;
    let mut records = bounded_records(&r);
    let (mut pieces, mut open): (Vec<(u32, u32, String, u32)>, BTreeMap<u32, u32>) = Default::default();
    for row in any_text(&folder.join("pieces.tsv"))?.lines() {
        let [a, b, kind, n, way, _] = row.split('\t').collect::<Vec<_>>()[..] else { return Err("pieces.tsv is not complete.".into()) };
        let n = n.parse().map_err(|_| "pieces.tsv is not complete.")?;
        if way.parse::<usize>().ok().and_then(|i| how.get(i)).is_some_and(|u| u.size.is_none() && u.format.is_none()) {
            open.insert(hex(a)?, n);
        }
        let (mut start, end) = (hex(a)?, hex(b)?);
        if matches!(kind, "colours" | "unknown") && start%4 == 0 && (kind == "colours" && end%2 != 0 || kind == "unknown" && end-start >= 512 && (end-start)%512 == 0) {
            let span = if kind == "colours" { r.bytes(start, r.end) } else { r.bytes(start, end) };
            let len = palette_banks(span) as u32;
            let valid = if kind == "colours" {
                len >= 512 && start+len > end
            } else {
                len == end-start && span.chunks_exact(512).all(|b| b[0] == 0 && b[1] == 0)
            };
            if valid && !r.code.iter().any(|&(x,y)| x < start+len && y > start) {
                records.insert(start,(start+len,"BGR555 banks",start));
            }
        }
        if kind == "unknown" {
            if start % 4 == 0 && !instructions.iter().any(|&(lo,hi)| lo < end && hi > start) {
                let input = r.bytes(start,end);
                if let Some(used) = lz10_sequence(input) {
                    records.insert(start, (start + used as u32, "lz10", start));
                }
            }
            if !records.range(..=start).next_back().is_some_and(|(_,v)| v.0 >= end) {
                let mut cur = start;
                if let Some(used) = ptr_count_table(&r, cur, end) {
                    records.insert(cur, (cur + used as u32, "pointer-count table", cur));
                    cur += used as u32;
                }
                if cur % 2 == 0 && cur < end && let Some(used) = sentinel_i16_curve(r.bytes(cur, end)) {
                    records.insert(cur, (cur + used as u32, "i16 curve", cur));
                } else if cur < end && cur % 2 == 0 {
                    // Check if a 0x7fff-terminated i16 curve occupies a prefix of the remaining unknown span.
                    let slice = r.bytes(cur, end);
                    if let Some(pos) = slice.chunks_exact(2).position(|p| p == [0xff, 0x7f]) {
                        let cend = (pos + 1) * 2;
                        if sentinel_i16_curve(&slice[..cend]).is_some() {
                            records.insert(cur, (cur + cend as u32, "i16 curve", cur));
                        }
                    }
                }
            }
            if n == 0 {
                for &(lo, hi) in &instructions[instructions.partition_point(|x| x.1 <= start)..] {
                    if lo >= end { break }
                    if start < lo { pieces.push((start, lo, kind.into(), 0)); }
                    pieces.push((start.max(lo), hi.min(end), "code".into(), 0));
                    start = hi.min(end);
                }
            }
        }
        if start < end { pieces.push((start, end, kind.into(), n)); }
    }
    let known: Vec<u32> = pieces.iter().filter(|x| x.3 > 0 && !open.contains_key(&x.0)).map(|x| x.0).collect();
    let mut packed = unpack(&r, rom, &known, &how, None)?;
    packed.extend(unpack(&r, rom, &open.keys().copied().collect::<Vec<_>>(), &how, Some(&open))?);
    let mut out = IndexMap::new();
    for c in crate::cards::cards(data).iter().filter(|c| c["kind"] == "data" && c["recovered"] == true) {
        let Some(m) = FILE.captures(crate::cards::file(c)) else { continue };
        let written = any_text(&folder.join(crate::cards::file(c)))?;
        let Some(span) = SPAN.captures(&written) else { continue };
        let (a, b, place) = (hex(&span[1])?, hex(&span[2])?, format!("assets/{}/{}", &m[1], &m[2]));
        let to = plain(&project.join(&place));
        let said = |e: std::io::Error| format!("{}: {e}", to.display());
        std::fs::create_dir_all(&to).map_err(said)?;
        let (mut wrong, mut unknown, mut files, mut at) = (vec![], 0, 0, a);
        let mut whole: Vec<(u32, u32, &str, u32)> = vec![];
        for (p, end, kind, size) in &pieces[pieces.partition_point(|x| x.0 < a)..pieces.partition_point(|x| x.0 < b)] { // small raw pieces side by side share a file
            match whole.last_mut() {
                Some(x) if *size == 0 && x.3 == 0 && kind == x.2 && *p == x.1 && kind != "tiles" && kind != "sprites" => x.1 = *end,
                _ => whole.push((*p, *end, kind, *size)),
            }
        }
        let mut evidence = vec![];
        for (p, end, kind, size) in whole {
            if p != at {
                wrong.push(format!("{at:08x} to {p:08x} is in no piece"));
            }
            at = end;
            let block = packed.get(&p);
            if size > 0 && block.is_none() {
                wrong.push(format!("{p:08x} does not unpack any more"));
                continue;
            }
            let want = block.filter(|_| size > 0).map_or(r.bytes(p, end), |x| &x.data);
            let (ending, made) = export(kind, want);
            let file = to.join(format!("{p:08x}{ending}"));
            std::fs::write(&file, made).map_err(said)?;
            files += 1;
            if back(ending, &std::fs::read(&file).map_err(said)?).as_deref() != Some(want) {
                wrong.push(format!("{} is not the same as the ROM", file_name(&file)));
            }
            if kind == "unknown" {
                let mut cursor = p;
                while cursor < end {
                    let Some((&lo,&(hi,format,source))) = records.range(..=cursor).next_back().filter(|(_,v)| v.0 > cursor) else {
                        let next = records.range(cursor+1..).next().map_or(end, |(&a,_)| a.min(end));
                        unknown += next-cursor;
                        cursor = next;
                        continue;
                    };
                    let stop = hi.min(end);
                    evidence.push(format!("{cursor:08x}-{stop:08x} {format} record {lo:08x}-{hi:08x} from {source:08x}"));
                    cursor = stop;
                }
            }
        }
        if at != b {
            wrong.push(format!("{at:08x} to {b:08x} is in no piece"));
        }
        if !evidence.is_empty() {
            std::fs::write(to.join("records.txt"), evidence.join("\n") + "\n").map_err(said)?;
        }
        let bytes = commas((b - a) as usize);
        out.insert(crate::cards::id(c).to_owned(), if !wrong.is_empty() {
            json!({"state": "partial", "part": head(&wrong.join("; "), 600)})
        } else if unknown * 10 > b - a {
            json!({"state": "partial", "part": format!("Nobody knows yet what {} of the {bytes} bytes are: no game that the pipeline played used them. The bytes themselves are in {place}.", commas(unknown as usize))})
        } else {
            json!({"state": "done", "proven": true, "check": "every file was read back and compared with the ROM", "cwd": project.to_string_lossy(), "passed": files, "note": format!("{bytes} bytes in {files} files: {place}")})
        });
    }
    Ok(out)
}

// ---- What the code is for ----

const HARDWARE_PARTS: [(u32, u32, &str); 7] = [(0x000, 0x058, "Graphics"), (0x060, 0x0A8, "Sound"), (0x100, 0x110, "Timing"), (0x120, 0x130, "Link cable"), (0x130, 0x134, "Buttons"), (0x134, 0x160, "Link cable"), (0x200, 0x20C, "Timing")];

fn data_part(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "tiles" | "bitmap" | "maps" => "Backgrounds",
        "animation" | "colours" => "Graphics",
        "sprites" | "positions" => "Sprites",
        "sound" => "Sound",
        "text" => "Text",
        _ => return None,
    })
}

/// The part of the game that each code card belongs to, for the map: by names of source files left in the ROM, the hardware it uses, the data it uses, and what it calls.
pub fn parts(folder: &Path, rom: &Path, cards: &mut [Value]) -> Res<()> {
    static SOURCE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)\A(?:[\w .:-]+[\\/])+([\w-]+)\.(?:c|cc|cpp|cxx|h|hpp)\x00").unwrap());
    re!(CALLED, r"m:(\w+):4");
    re!(NUMBER, r"\b[cm]:(\w{7,8}):4\b");
    if !folder.join("pieces.tsv").is_file() {
        return Ok(());
    }
    let r = Rom::new(folder, std::fs::read(rom).map_err(|e| format!("{}: {e}", rom.display()))?)?;
    let (mut first, mut kind) = (vec![], vec![]);
    for row in any_text(&folder.join("pieces.tsv"))?.lines() {
        let x: Vec<&str> = row.split('\t').collect();
        first.push(hex(x[0])?);
        kind.push(x.get(2).unwrap_or(&"").to_string());
    }
    let (mut names, mut spans): (IndexMap<u32, String>, Vec<(u32, u32, String)>) = Default::default();
    for row in any_text(&folder.join("functions.tsv"))?.lines() {
        let x: Vec<&str> = row.split('\t').collect();
        let [n, at, _, place, ..] = x[..] else { continue };
        names.insert(hex(at)?, n.into());
        spans.extend(ranges(place)?.into_iter().map(|(a, b)| (a, b + 1, n.to_owned())));
    }
    spans.sort();
    let (mut points, mut calls): (IndexMap<String, Count<&str>>, HashMap<String, BTreeSet<String>>) = Default::default();
    let mut now = String::new();
    let whole = common::read_text(&folder.join("pcode.tsv"))?;
    for line in whole.lines() {
        let mut x = line.split('\t');
        match x.next() {
            Some("F") => now = names.get(&hex(x.next().unwrap_or(""))?).cloned().unwrap_or_default(),
            Some("P") => {
                if matches!(x.next(), Some("CALL" | "BRANCH")) && let Some(n) = CALLED.captures(line).and_then(|m| names.get(&hex(&m[1]).ok()?)) && *n != now {
                    calls.entry(now.clone()).or_default().insert(n.clone());
                }
                for a in NUMBER.captures_iter(line).filter_map(|m| hex(&m[1]).ok()) {
                    for v in [a, if a % 4 == 0 && r.inside(a) && !r.is_code(a) { r.word(a) } else { 0 }] {
                        if v >> 24 == 4 {
                            let own = points.entry(now.clone()).or_default();
                            HARDWARE_PARTS.iter().for_each(|(a, b, part)| own.add(part, if (*a..*b).contains(&(v & 0xFFFFFF)) { 3.0 } else { 0.0 }));
                        } else if [0x0D, 0x0E].contains(&(v >> 24)) {
                            points.entry(now.clone()).or_default().add("Saving", 3.0);
                        } else if r.inside(v) && !r.is_code(v & !1) && first.first().is_some_and(|x| v >= *x) {
                            if let Some(m) = SOURCE.captures(&r.rom[(v - r.base) as usize..]) {
                                points.entry(now.clone()).or_default().add(std::str::from_utf8(m.get(1).unwrap().as_bytes()).unwrap_or(""), 50.0);
                            } else if let Some(part) = place(&first, v).and_then(|i| data_part(&kind[i])) {
                                points.entry(now.clone()).or_default().add(part, 2.0);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let starts: Vec<u32> = spans.iter().map(|x| x.0).collect();
    for row in any_text(&folder.join("watch.tsv"))?.lines() {
        let x: Vec<&str> = row.split('\t').collect();
        let Some(part) = place(&first, hex(x[0])?).and_then(|i| data_part(&kind[i])) else { continue };
        for pc in x.get(3).unwrap_or(&"").split(',').filter_map(|x| hex(x).ok()) {
            if let Some(f) = place(&starts, pc).map(|k| &spans[k]).filter(|f| pc < f.1 + 8) {
                let own = points.entry(f.2.clone()).or_default();
                if own.get(part) < 6.0 {
                    own.add(part, 1.0);
                }
            }
        }
    }
    let mut weight: HashMap<String, Count<&str>> = points.into_iter().map(|(f, mut c)| { c.0.retain(|_, v| *v != 0.0); (f, c) }).collect();
    for _ in 0..2 { // what a function calls says something about it, but less
        let mut new = HashMap::new();
        for f in names.values() {
            let mut c = weight.get(f).cloned().unwrap_or_default();
            if let Some(calls) = calls.get(f) {
                for near in calls.iter().filter_map(|g| weight.get(g)) {
                    near.0.iter().for_each(|(k, v)| c.add(k, v.min(3.0) / (2 * calls.len()) as f64));
                }
            }
            new.insert(f.clone(), c);
        }
        weight = new;
    }
    let usual: HashSet<&str> = ["Backgrounds", "Graphics", "Sprites", "Sound", "Text", "Saving"].into_iter().chain(HARDWARE_PARTS.map(|x| x.2)).collect();
    for c in cards.iter_mut().filter(|c| c["kind"] != "data" && c["recovered"] == true) {
        let (mut total, names) = (Count::default(), crate::cards::strs(c, "defines"));
        for (k, v) in names.iter().filter_map(|n| weight.get(n)).flat_map(|x| &x.0) {
            total.add(*k, v.min(if usual.contains(k) { 6.0 } else { 50.0 })); // a file name that the programmers left behind is worth more
        }
        let best = total.first().filter(|(_, n)| n * 4.0 >= names.len() as f64 && n * 10.0 >= sum(total.0.values().copied()) * 4.0);
        c["part"] = best.map_or("Game logic", |x| x.0).into();
    }
    Ok(())
}

#[cfg(test)]
#[path = "rom_data_tests.rs"]
pub(crate) mod tests;
