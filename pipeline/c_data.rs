//! The original's tables, written by the pipeline. Do not edit.
//! `find("gName")` gives the address of a table. Pointers inside the tables lead to the other tables.
//! Tables from assembly files keep the console's 32-bit pointers: `real` turns such a value into an address, `console` turns it back.
#![allow(clippy::all, dead_code, unused)]
use std::collections::HashMap;
use std::sync::OnceLock;

pub struct Chunk<'a> { pub align: usize, /** The game may write to it. */ pub writes: bool, pub links: Vec<(usize, u32, i64)>, pub bytes: &'a [u8] }
pub struct Name<'a> { pub chunk: u32, pub at: usize, pub local: bool, pub name: &'a str }
pub struct Unit<'a> { pub wide: usize, pub chunks: Vec<Chunk<'a>>, pub names: Vec<Name<'a>> }
pub const OUTSIDE: u32 = 0x8000_0000;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] { let (a, b) = self.0.split_at(n); self.0 = b; a }
    fn u32(&mut self) -> u32 { u32::from_le_bytes(self.take(4).try_into().unwrap()) }
}

impl<'a> Unit<'a> {
    pub fn read(raw: &'a [u8]) -> Self {
        let mut r = Reader(raw);
        assert_eq!(r.take(4), b"ARD1");
        let (wide, count) = (r.u32() as usize, r.u32());
        let mut chunks = Vec::new();
        let mut sizes = Vec::new();
        for _ in 0..count {
            let (align, size, links) = (r.u32() as usize, r.u32() as usize, r.u32());
            sizes.push(size);
            let links = (0..links).map(|_| (r.u32() as usize, r.u32(), i64::from_le_bytes(r.take(8).try_into().unwrap()))).collect();
            chunks.push(Chunk { align: (align & 0x7FFF_FFFF).max(1), writes: align >> 31 != 0, links, bytes: &[] });
        }
        let names = (0..r.u32()).map(|_| {
            let (chunk, at, local) = (r.u32(), r.u32() as usize, r.take(1)[0] != 0);
            let n = u16::from_le_bytes(r.take(2).try_into().unwrap()) as usize;
            Name { chunk, at, local, name: std::str::from_utf8(r.take(n)).unwrap() }
        }).collect();
        for (c, n) in chunks.iter_mut().zip(sizes) { c.bytes = r.take(n); }
        Self { wide, chunks, names }
    }

    /// Write one chunk with all its pointers filled in. `chunk` and `name` say where things are.
    pub fn fill(&self, which: usize, to: &mut [u8], chunk: &dyn Fn(usize) -> u64, name: &mut dyn FnMut(&str) -> Option<u64>) {
        let c = &self.chunks[which];
        to.copy_from_slice(c.bytes);
        for &(at, target, add) in &c.links {
            let base = if target & OUTSIDE != 0 { name(self.names[(target & !OUTSIDE) as usize].name) } else { Some(chunk(target as usize)) };
            let value = base.map_or(0, |b| b.wrapping_add(add as u64));
            to[at..at + self.wide].copy_from_slice(&value.to_le_bytes()[..self.wide]);
        }
    }
}

struct Loaded { units: Vec<Unit<'static>>, starts: Vec<Vec<usize>>, values: Vec<u64>, names: HashMap<&'static str, usize>, console: Vec<(u32, usize, usize)>, places: Vec<(usize, usize, u32)>, missing: Vec<&'static str> }

fn loaded() -> &'static Loaded {
    static ALL: OnceLock<Loaded> = OnceLock::new();
    ALL.get_or_init(|| {
        let units: Vec<Unit<'static>> = UNITS.iter().map(|(_, raw)| Unit::read(raw)).collect();
        let (mut names, mut console, mut next, mut starts) = (HashMap::new(), Vec::new(), 0x0800_0000u32, Vec::new());
        for ((unit, _), u) in UNITS.iter().zip(&units) {
            let mut at = Vec::new();
            for c in &u.chunks {
                // The tables live as long as the program.
                let real = crate::c_globals::room(c.bytes.len() + 16, 16, 1) as usize;
                at.push(real);
                console.push((next, real, c.bytes.len()));  // also for tables from C: scripts lead to those too
                next += (c.bytes.len() as u32 + 31) & !15;
            }
            for n in u.names.iter().filter(|n| n.chunk & OUTSIDE == 0) {
                let real = at[n.chunk as usize] + n.at;
                if n.local { names.entry(n.name).or_insert(real); names.insert(Box::leak(format!("{unit}:{}", n.name).into_boxed_str()), real); } else { names.insert(n.name, real); }
            }
            starts.push(at);
        }
        let mut all = Loaded { units: Vec::new(), starts: Vec::new(), values: Vec::new(), names, console, places: Vec::new(), missing: Vec::new() };
        next = CODE;
        // Scripts and tables from assembly also lead to functions and to variables of the port. Those get a number of their own.
        for ((unit, _), u) in UNITS.iter().zip(&units).filter(|x| x.1.wide == 4) {
            for n in u.names.iter().filter(|n| n.chunk & OUTSIDE != 0 && !all.names.contains_key(n.name)) {
                if let Some((real, size)) = code(unit, n.name) {
                    all.console.push((next, real, size));
                    next += (size as u32 + 31) & !15;
                }
            }
        }
        all.places = all.console.iter().map(|c| (c.1, c.2, c.0)).collect();
        all.places.sort();
        (all.units, all.starts) = (units, starts);
        // Safety: nobody else has these addresses yet.
        all.missing = unsafe { all.fill() }.into_iter().map(|x| &*Box::leak(x.into_boxed_str())).collect();
        // What every pointer became, so that `again` does not have to look for it.
        all.values = all.chunks().flat_map(|(c, at, wide)| c.links.iter().map(move |l| unsafe {
            let p = (at + l.0) as *const u8;
            if wide == 4 { p.cast::<u32>().read_unaligned() as u64 } else { p.cast::<u64>().read_unaligned() }
        })).collect();
        all
    })
}

fn long<T>(_: *mut T) -> usize { size_of::<T>() }

/// Is it written down which tables the game may write to? Not in projects packed before that: there any may have changed.
fn known() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| loaded().chunks().any(|c| c.0.writes))
}

/// The tables that are not as at the start any more: the number of each, where it is, and its length. `again` makes them so.
/// Only those the game may write to are looked at, unless `every`.
pub unsafe fn changed(every: bool, mut found: impl FnMut(usize, usize, usize)) {
    let all = loaded();
    let mut from_here = 0;
    let known = known() && !every;
    for (i, (c, at, wide)) in all.chunks().enumerate() {
        let mut values = all.values[from_here..].iter();
        from_here += c.links.len();
        if known && !c.writes { continue; }
        // Safety: this room was made in `loaded` for exactly this chunk.
        let now = unsafe { std::slice::from_raw_parts(at as *const u8, c.bytes.len()) };
        let (mut from, mut same) = (0, true);
        for l in &c.links {
            let v = values.next().unwrap().to_le_bytes();
            if same { same = l.0 >= from && now[from..l.0] == c.bytes[from..l.0] && now[l.0..l.0 + wide] == v[..wide]; from = l.0 + wide; }
        }
        if !(same && now[from..] == c.bytes[from..]) { found(i, at, now.len()); }
    }
}

/// Where every table is, and its length.
pub fn everything(mut tell: impl FnMut(usize, usize)) { for (c, at, _) in loaded().chunks() { tell(at, c.bytes.len()); } }

/// When the console restarts: what the game has changed in its tables is as at the start again. Nobody may read them meanwhile.
pub unsafe fn again() { unsafe { fresh(true) } }
/// Only the tables that the game may write to, unless `every`.
pub unsafe fn fresh(every: bool) {
    let all = loaded();
    let (mut from_here, known) = (0, known() && !every);
    for (c, at, wide) in all.chunks() {
        let mut values = all.values[from_here..].iter();
        from_here += c.links.len();
        if known && !c.writes { continue; }
        // Safety: this room was made in `loaded` for exactly this chunk.
        let to = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, c.bytes.len()) };
        to.copy_from_slice(c.bytes);
        for l in &c.links { to[l.0..l.0 + wide].copy_from_slice(&values.next().unwrap().to_le_bytes()[..wide]); }
    }
}

impl Loaded {
    /// Every table, where it is, and how long its pointers are.
    fn chunks(&self) -> impl Iterator<Item = (&Chunk<'static>, usize, usize)> { self.units.iter().zip(&self.starts).flat_map(|(u, at)| u.chunks.iter().zip(at).map(move |(c, at)| (c, *at, u.wide))) }

    /// Write every table with its first values. What some tables lead to and nobody has comes back.
    unsafe fn fill(&self) -> std::collections::BTreeSet<String> {
        let (all, mut missing) = (self, std::collections::BTreeSet::new());
        for (((unit, _), u), at) in UNITS.iter().zip(&self.units).zip(&self.starts) {
            for (i, c) in u.chunks.iter().enumerate() {
                // Safety: this room was made in `loaded` for exactly this chunk.
                let to = unsafe { std::slice::from_raw_parts_mut(at[i] as *mut u8, c.bytes.len()) };
                let short = |real: usize| if u.wide == 4 { all.console(real) as u64 } else { real as u64 };
                u.fill(i, to, &|k| short(at[k]), &mut |name| {
                    // A function first: a label that another file keeps to itself can have the same name.
                    let found = code(unit, name).map(|x| short(x.0));
                    let found = found.or_else(|| all.names.get(name).copied().map(|x| short(x)));
                    if found.is_none() { missing.insert(name.to_string()); }
                    found
                });
            }
        }
        missing
    }
    fn console(&self, real: usize) -> u32 {
        let i = self.places.partition_point(|c| c.0 <= real);
        self.places[..i].last().filter(|c| real <= c.0 + c.1).map_or(0, |c| c.2 + (real - c.0) as u32)
    }
}

/// The address of a table, or of one name inside a file: "src_money_c:sName".
pub fn find(name: &str) -> Option<*mut u8> { loaded().names.get(name).map(|x| *x as *mut u8) }

/// The address behind a 32-bit pointer that a script or an assembly table holds. Null when it is not one of ours.
pub fn real(at: u32) -> *mut u8 {
    let second = (CODE + MIRROR..CODE + 2 * MIRROR).contains(&at);
    let at = if second { at - MIRROR } else { at };
    let all = &loaded().console;
    let i = all.partition_point(|c| c.0 <= at);
    let found = match i.checked_sub(1).map(|i| all[i]) { Some(c) if (at - c.0) as usize <= c.2 => (c.1 + (at - c.0) as usize) as *mut u8, _ => std::ptr::null_mut() };
    if second && !found.is_null() { SECOND.write().unwrap().insert(found as usize); }
    found
}

/// A GBA shows its ROM again 32 MB further on. Some games mark a function by keeping its second address in a script or table.
/// Functions and variables have numbers from CODE on, so that the second number of one is never the first of something else.
const CODE: u32 = 0x0C00_0000;
const MIRROR: u32 = 0x0200_0000;
static SECOND: std::sync::RwLock<std::collections::BTreeSet<usize>> = std::sync::RwLock::new(std::collections::BTreeSet::new());
/// Was this function found by its second address, and is it therefore marked?
pub fn marked(function: usize) -> bool { SECOND.read().unwrap().contains(&function) }
/// For a function that stands in for a marked one, such as one that writes down which script commands run.
pub fn mark(function: usize) { SECOND.write().unwrap().insert(function); }
/// Is this the second number of something?
pub fn second(at: u32) -> bool { at >= CODE + MIRROR }

/// The 32-bit pointer that scripts use for this address. 0 when it is not in a table.
pub fn console(at: *const u8) -> u32 { loaded().console(at as usize) }

/// Names that the tables point to and that are not in the port yet. Those pointers are null for now.
pub fn missing() -> &'static [&'static str] { &loaded().missing }

pub fn unit(name: &str) -> Unit<'static> { Unit::read(UNITS.iter().find(|x| x.0 == name).expect("no such file").1) }
// ---- TEST ----
// Written by the pipeline. The packed tables, with every pointer filled in, must be the same bytes that the linker made from the original.
use CRATE::c_data::{self, OUTSIDE};
use std::collections::HashMap;

fn check(unit: &str, proof: &[u8]) {
    let u = c_data::unit(unit);
    let mut at = 0;
    let mut take = |n: usize| { at += n; &proof[at - n..at] };
    let number = |b: &[u8]| b.iter().rev().fold(0u64, |a, x| a << 8 | *x as u64);
    let count = number(take(4)) as usize;
    assert_eq!(count, u.chunks.len(), "{unit}: another number of tables");
    let original: Vec<(u64, &[u8])> = (0..count).map(|_| { let a = number(take(8)); let n = number(take(4)) as usize; (a, take(n)) }).collect();
    let names: HashMap<&str, u64> = (0..number(take(4))).map(|_| { let n = number(take(2)) as usize; let a = number(take(8)); (std::str::from_utf8(take(n)).unwrap(), a) }).collect();
    for (i, (_, bytes)) in original.iter().enumerate() {
        let mut ours = vec![0; u.chunks[i].bytes.len()];
        u.fill(i, &mut ours, &|k| original[k].0, &mut |n| Some(names[n]));
        assert_eq!(ours.len(), bytes.len(), "{unit}: another size");
        if let Some(k) = (0..ours.len()).find(|&k| ours[k] != bytes[k]) {
            let near = u.names.iter().filter(|n| n.chunk == i as u32 && n.at <= k).max_by_key(|n| n.at).map_or(("?", 0), |n| (n.name, n.at));
            panic!("{unit}: {} differs from the original at byte {}: {} instead of {}", near.0, k - near.1, ours[k], bytes[k]);
        }
    }
    // And the tables as the program gets them: every pointer leads to the table it names.
    for n in u.names.iter().filter(|n| n.chunk & OUTSIDE == 0) {
        let real = c_data::find(&format!("{unit}:{}", n.name)).or_else(|| c_data::find(n.name)).unwrap();
        assert!(!real.is_null());
        if u.wide == 4 { assert_eq!(c_data::real(c_data::console(real)), real, "{}", n.name); }
    }
}
