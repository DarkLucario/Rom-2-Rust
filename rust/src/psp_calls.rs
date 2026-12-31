//! Compares the ports of PSP functions with the original machine code. Everything here comes from the program itself: which arguments a function
//! takes, a first port of it, and inputs that reach all of its code. `rom_files/psp.rs` runs the original.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};

use crate::cards::{DATA, id, module as module_of, strs, test_name, text};
use crate::common::{Res, any_text, stem, write_plain, write_text};
use crate::source::re;
use crate::split::psp::{MAIN, MODULE};
use crate::{common, compare, json as python, packed};
use machine::{Base, End, Plan, Plans, RAM};

#[path = "../../rom_files/psp.rs"]
pub mod machine;

pub const SYSTEM: &str = include_str!("../texts/psp_system.txt");
/// So many sets of inputs are tried for each function, and so many of the good ones are kept.
const RUNS: u64 = 4000;
const KEPT: usize = 300;
/// Raise this when a repair can help PSP cards that were set aside: they get another turn then.
pub const RECORDER: u32 = 63;

/// What a module has to know about a function of the main program.
struct Outside { takes: (u8, u8), gives: machine::Gives, vectors: (u128, u128, u128) }

// ---- The program in memory ----

pub struct Image {
    /// The console's memory from its start to the end of the program.
    pub ram: Vec<u8>,
    pub start: u32,
    /// Its variables: these are not constant.
    pub variables: Vec<(u32, u32)>,
}

impl Image {
    pub fn word(&self, a: u32) -> Option<u32> { crate::bytes::u32_at(&self.ram, a.checked_sub(RAM)? as usize) }
    /// A module works with the variables of the main program too, which lies before it.
    fn beside(&mut self, main: &Image) {
        let (from, to) = ((main.start - RAM) as usize, main.ram.len());
        if to > (self.start - RAM) as usize { return }
        self.ram[from..to].copy_from_slice(&main.ram[from..]);
        self.variables.extend(&main.variables);
    }
    fn ours(&self, a: u32) -> bool { a % 4 == 0 && a >= self.start && ((a - RAM) as usize) < self.ram.len() }
}

/// Puts a program where the console would have it, with all its addresses made right for that place.
pub fn image(data: &[u8], main: bool) -> Res<Image> {
    let bad = || "This PSP program is damaged.".to_owned();
    let word = |at: usize| crate::bytes::u32_at(data, at).ok_or_else(bad);
    let half = |at: usize| Ok::<_, String>(word(at)? & 0xFFFF);
    let base = if data.get(16..18) == Some(&[0xA0, 0xFF]) { u32::from_str_radix(if main { MAIN } else { MODULE }, 16).unwrap() } else { 0 };
    let (ph, sh, phs, shs) = (word(28)? as usize, word(32)? as usize, half(44)? as usize, half(48)? as usize);
    let row = |at: usize| (0..8).map(|i| word(at + i * 4)).collect::<Res<Vec<u32>>>();
    let parts: Vec<Vec<u32>> = (0..phs).map(|i| row(ph + i * 32)).collect::<Res<_>>()?;
    let load: Vec<&Vec<u32>> = parts.iter().filter(|p| p[0] == 1 && p[5] > 0).collect();
    let end = load.iter().filter_map(|p| base.checked_add(p[2])?.checked_add(p[5])).max().ok_or_else(bad)?;
    let start = load.iter().map(|p| base.wrapping_add(p[2])).min().unwrap();
    if start < RAM || end > RAM + machine::RAM_SIZE { return Err("This PSP program does not lie in the main memory.".into()) }
    let mut ram = vec![0; (end - RAM) as usize];
    for p in &load {
        let from = data.get(p[1] as usize..).and_then(|x| x.get(..p[4] as usize)).ok_or_else(bad)?;
        let at = (base + p[2] - RAM) as usize;
        ram.get_mut(at..at + from.len()).ok_or_else(bad)?.copy_from_slice(from);
    }
    let sections: Vec<Vec<u32>> = (0..shs).map(|i| row(sh + i * 40)).collect::<Res<_>>()?;
    if base != 0 {
        // Some programs lost their list of sections. The part of this kind has the same relocations.
        let mut lists: Vec<(u32, u32)> = sections.iter().filter(|s| s[1] == 0x7000_00A0).map(|s| (s[4], s[5])).collect();
        if lists.is_empty() { lists = parts.iter().filter(|p| p[0] == 0x7000_00A0).map(|p| (p[1], p[4])).collect(); }
        if parts.iter().any(|p| p[0] == 0x7000_00A1) { return Err("This PSP program has packed relocations, which the pipeline cannot read yet.".into()) }
        for (at, size) in lists {
            let rows: Vec<(u32, u32)> = data.get(at as usize..).and_then(|x| x.get(..size as usize)).ok_or_else(bad)?.as_chunks::<8>().0.iter()
                .map(|x| (u32::from_le_bytes(x[..4].try_into().unwrap()), u32::from_le_bytes(x[4..].try_into().unwrap()))).collect();
            let part = |i: u32| Some(base.wrapping_add(parts.get(i as usize)?[2]));
            relocate(&mut ram, &rows, &|i, a| Some(part(i)?.wrapping_add(a).checked_sub(RAM)? as usize), &part).ok_or_else(bad)?;
        }
    }
    let changing: Vec<&Vec<u32>> = sections.iter().filter(|s| s[2] & 3 == 3 && s[2] & 4 == 0 && s[5] > 0 && name_of(data, &sections, half(50).unwrap_or(0), s[0]).is_some_and(|n| n.starts_with(".data") || n.starts_with(".bss") || n.starts_with(".sdata") || n.starts_with(".sbss"))).collect();
    let variables = match (changing.iter().map(|s| base + s[3]).min(), changing.iter().map(|s| base + s[3] + s[5]).max()) {
        (Some(a), Some(b)) => (a, b.min(end)),
        _ => load.iter().skip(1).last().map_or((0, 0), |p| (base + p[2], base + p[2] + p[5])),
    };
    Ok(Image { ram, start, variables: vec![variables] })
}

fn name_of<'a>(data: &'a [u8], sections: &[Vec<u32>], names: u32, at: u32) -> Option<&'a str> {
    let from = data.get((sections.get(names as usize)?[4] + at) as usize..)?;
    std::str::from_utf8(&from[..from.iter().position(|x| *x == 0)?]).ok()
}

/// `at`: where a place in this part of the program is in `ram`. `part`: the address of a part that is meant.
fn relocate(ram: &mut [u8], rows: &[(u32, u32)], at: &dyn Fn(u32, u32) -> Option<usize>, part: &dyn Fn(u32) -> Option<u32>) -> Option<()> {
    let place = |r: &(u32, u32)| at(r.1 >> 8 & 255, r.0);
    let old: Vec<u32> = rows.iter().map(|r| crate::bytes::u32_at(ram, place(r)?)).collect::<Option<_>>()?;
    // The lower half that belongs to each upper one: the next one in the list.
    let mut low = vec![0u32; rows.len()];
    let mut last = 0;
    for i in (0..rows.len()).rev() {
        if rows[i].1 & 255 == 6 { last = old[i] as i16 as u32 }
        low[i] = last;
    }
    for (i, r) in rows.iter().enumerate() {
        let (to, w) = (part(r.1 >> 16 & 255)?, old[i]);
        let new = match r.1 & 255 {
            0 => continue,
            2 => w.wrapping_add(to),
            4 => w & 0xFC00_0000 | (w & 0x03FF_FFFF).wrapping_add(to >> 2) & 0x03FF_FFFF,
            5 => {
                let whole = (w << 16).wrapping_add(low[i]).wrapping_add(to);
                w & 0xFFFF_0000 | (whole.wrapping_add(0x8000) >> 16)
            }
            1 | 6 => w & 0xFFFF_0000 | w.wrapping_add(to) & 0xFFFF,
            _ => return None,
        };
        let at = place(r)?;
        ram[at..at + 4].copy_from_slice(&new.to_le_bytes());
    }
    Some(())
}

/// The parts of a program that are loaded: where they are in the file, their address and their size there.
fn loaded(data: &[u8]) -> Option<Vec<(usize, u32, u32)>> {
    let word = |at: usize| crate::bytes::u32_at(data, at);
    let (ph, n) = (word(28)? as usize, word(44)? as usize & 0xFFFF);
    (0..n).map(|i| ph + i * 32).filter(|p| word(*p) == Some(1)).map(|p| Some((word(p + 4)? as usize, word(p + 8)?, word(p + 16)?))).collect()
}

/// A module can be made for one main program: it then calls its functions and uses its variables, as if that one began at 0. The module's own list
/// of addresses does not name those places. The game keeps a second list in the same form in a file beside the module, plain or packed, and adds
/// where the main program is. This does the same. False: there are no such places, or there is no list that names every one of them.
pub(crate) fn join(data: &mut [u8], main: &[u8], beside: &mut dyn Iterator<Item = Vec<u8>>) -> bool {
    let relocatable = |x: &[u8]| x.get(16..18) == Some(&[0xA0, 0xFF]);
    let (Some(parts), Some(other)) = (loaded(data), loaded(main)) else { return false };
    if !relocatable(data) || !relocatable(main) || parts.is_empty() { return false }
    let word = |at: usize| crate::bytes::u32_at(data, at);
    let place = |i: u32, a: u32| { let p = parts.get(i as usize)?; (a.checked_add(4)? <= p.2).then_some(p.0 + a as usize) };
    let (Some(sh), Some(count)) = (word(32), word(48)) else { return false };
    let sections: Vec<[u32; 6]> = (0..count as usize & 0xFFFF).filter_map(|i| { let at = sh as usize + i * 40; Some([word(at)?, word(at + 4)?, word(at + 8)?, word(at + 12)?, word(at + 16)?, word(at + 20)?]) }).collect();
    let pairs = |x: &[u8]| -> Vec<(u32, u32)> { x.as_chunks::<8>().0.iter().map(|x| (u32::from_le_bytes(x[..4].try_into().unwrap()), u32::from_le_bytes(x[4..].try_into().unwrap()))).collect() };
    let named: HashSet<usize> = sections.iter().filter(|s| s[1] == 0x7000_00A0).filter_map(|s| data.get(s[4] as usize..)?.get(..s[5] as usize)).flat_map(pairs).filter_map(|r| place(r.1 >> 8 & 255, r.0)).collect();
    let jumps: HashSet<usize> = sections.iter().filter(|s| s[1] == 1 && s[2] & 4 != 0).flat_map(|s| (s[4]..s[4].saturating_add(s[5])).step_by(4)).map(|a| a as usize)
        .filter(|a| word(*a).is_some_and(|w| w >> 26 == 3) && !named.contains(a)).collect();
    if jumps.is_empty() { return false }
    // A row of the list: the kind of address fits what is in that place.
    let fits = |r: &(u32, u32)| r.0 % 4 == 0 && r.1 >> 24 == 0 && other.len() > (r.1 >> 16) as usize && place(r.1 >> 8 & 255, r.0).is_some_and(|at| !named.contains(&at) && match (r.1 & 255, word(at).unwrap_or(0) >> 26) {
        (2, _) | (4, 2 | 3) | (5, 15) => true,
        (6, op) => op >= 8 && op != 15,
        _ => false,
    });
    let list = beside.flat_map(unpacked).find_map(|x| (0..8).find_map(|from| {
        let rows = pairs(x.get(from..)?);
        rows.split(|r| !fits(r)).find(|run| run.len() >= jumps.len() && {
            let there: HashSet<usize> = run.iter().filter_map(|r| place(r.1 >> 8 & 255, r.0)).collect();
            jumps.is_subset(&there)
        }).map(<[_]>::to_vec)
    }));
    let Some(list) = list else { return false };
    let base = u32::from_str_radix(MAIN, 16).unwrap();
    let parts = parts.clone();
    relocate(data, &list, &|i, a| Some(parts.get(i as usize)?.0 + a as usize), &|i| Some(base + other.get(i as usize)?.1)).is_some()
}

/// A file as it is, and what is packed in it when that begins near its start.
fn unpacked(x: Vec<u8>) -> Vec<Vec<u8>> {
    use std::io::Read;
    let mut all: Vec<Vec<u8>> = (0..16).filter(|i| x.get(*i..i + 2).is_some_and(|h| h[0] & 15 == 8 && u16::from_be_bytes([h[0], h[1]]) % 31 == 0)).filter_map(|i| {
        let mut out = vec![];
        let _ = flate2::read::ZlibDecoder::new(&x[i..]).take(64 << 20).read_to_end(&mut out); // what came before an error counts too
        (out.len() > 64).then_some(out)
    }).collect();
    all.push(x);
    all
}

// ---- What the instructions do ----

/// Registers as bits: 0 to 31 the numbers, 32 to 63 the floating point ones.
type Set = u128;
const HI: u32 = 64;
const LO: u32 = 65;
const YES: u32 = 66;
const V0: Set = 1 << 2;
const V1: Set = 1 << 3;
const F0: Set = 1 << 32;
const NUMBERS: Set = 0xFF << 4;
const FLOATS: Set = 0xFF << 44;
/// A call may change these. at to t7, t8, t9, ra, f0 to f19, hi, lo and the condition.
const LOST: Set = 0x8300_FFFE | 0xF_FFFF << 32 | 7 << 64;

fn bit(n: u32) -> Set { 1 << n }

const NAMES: [&str; 32] = ["zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra"];

fn name(n: u32) -> String {
    match n { 0..=31 => NAMES[n as usize].into(), HI => "hi".into(), LO => "lo".into(), YES => "yes".into(), _ => format!("f{}", n - 32) }
}

fn is_float(n: u32) -> bool { (32..64).contains(&n) }

/// Known numbers in registers.
type Known = HashMap<u32, u32>;

fn number(v: u32) -> String { if v < 10 || v > 0xFFFF_FFF0 { if v < 10 { v.to_string() } else { format!("{}u32.wrapping_neg()", v.wrapping_neg()) } } else { format!("0x{v:x}") } }

/// One thing that an instruction does: a register gets a value, or something is written.
#[derive(Clone, Debug)]
struct Act { to: Option<u32>, text: String, reads: Set, value: Option<u32> }

struct Reader<'a> { known: &'a Known, reads: Set }

impl Reader<'_> {
    fn r(&mut self, n: u32) -> String {
        if n == 0 { return "0".into() }
        if let Some(v) = self.known.get(&n) { return number(*v) }
        self.reads |= bit(n);
        name(n)
    }
    /// With a method behind it. A plain number needs its type for that.
    fn m(&mut self, n: u32) -> String { let t = self.r(n); if t.as_bytes()[0].is_ascii_digit() && !t.contains('(') { t + "u32" } else { t } }
    fn f(&mut self, n: u32) -> String { self.reads |= bit(32 + n); name(32 + n) }
    fn at(&mut self, w: u32) -> String {
        let (s, i) = (w >> 21 & 31, w as i16 as i32);
        if let Some(v) = if s == 0 { Some(&0) } else { self.known.get(&s) } { return number(v.wrapping_add(i as u32)) }
        let s = self.r(s);
        match i { 0 => s, 1.. => format!("{s}.wrapping_add({})", number(i as u32)), _ => format!("{s}.wrapping_sub({})", number(i.unsigned_abs())) }
    }
}

/// The Rust for an instruction that does not jump. None: it is unknown here.
fn acts(w: u32, known: &Known) -> Option<Vec<Act>> {
    let (s, t, d, k) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w >> 6 & 31);
    let (low, i) = (w & 0xFFFF, w as i16 as u32);
    let mut x = Reader { known, reads: 0 };
    let value = |n: u32| if n == 0 { Some(0) } else { known.get(&n).copied() };
    let mut fixed = None;
    let set = |x: &Reader, to: u32, text: String, fixed: Option<u32>| Some(if to == 0 { vec![] } else { vec![Act { to: Some(to), text, reads: x.reads, value: fixed }] });
    macro_rules! say { ($($a:tt)*) => { format!($($a)*) } }
    match w >> 26 {
        0 => {
            if w == 0 || w & 63 == 15 { return Some(vec![]) }
            if w & 63 == 13 { return Some(vec![Act { to: None, text: "unreachable!(\"the program stops itself here\")".into(), reads: 0, value: None }]) } // a division by 0
            let text = match w & 63 {
                0 => { fixed = value(t).map(|v| v << k); say!("{} << {k}", x.m(t)) }
                2 if s == 1 => say!("rotr({}, {k})", x.r(t)),
                2 if s == 0 => say!("{} >> {k}", x.m(t)),
                3 => say!("sra({}, {k})", x.r(t)),
                4 => say!("{} << ({} & 31)", x.m(t), x.m(s)),
                6 if k == 1 => say!("rotr({}, {})", x.r(t), x.r(s)),
                6 if k == 0 => say!("{} >> ({} & 31)", x.m(t), x.m(s)),
                7 => say!("sra({}, {})", x.r(t), x.r(s)),
                10 | 11 if s == d => return Some(vec![]),
                10 | 11 => { let (a, b, c) = (x.r(t), x.r(s), x.r(d)); say!("if {a} {} 0 {{ {b} }} else {{ {c} }}", if w & 63 == 10 { "==" } else { "!=" }) }
                16 => { x.reads |= bit(HI); "hi".into() }
                17 => { let a = x.r(s); return set(&x, HI, a, None) }
                18 => { x.reads |= bit(LO); "lo".into() }
                19 => { let a = x.r(s); return set(&x, LO, a, None) }
                22 => say!("{}.leading_zeros()", x.m(s)),
                23 => say!("{}.leading_ones()", x.m(s)),
                n @ (24..=29 | 46 | 47) => {
                    let (a, b) = (x.r(s), x.r(t));
                    let work = match n { 24 | 28 | 46 => say!("mult({a}, {b})"), 25 | 29 | 47 => say!("multu({a}, {b})"), 26 => say!("div({a}, {b})"), _ => say!("divu({a}, {b})") };
                    if matches!(n, 28 | 29 | 46 | 47) {
                        // Both halves need the old ones, so the first goes through a helper.
                        x.reads |= bit(HI) | bit(LO);
                        let both = Act { to: Some(HI), text: String::new(), reads: x.reads, value: None };
                        return Some(vec![Act { text: say!("(lo as u64 | (hi as u64) << 32).wrapping_{}({work})", if n < 30 { "add" } else { "sub" }), ..both }]);
                    }
                    let act = |to, text| Act { to: Some(to), text, reads: x.reads, value: None };
                    return Some(vec![act(LO, say!("{work} as u32")), act(HI, say!("({work} >> 32) as u32"))]);
                }
                32 | 33 | 37 if t == 0 || s == 0 => { let from = if t == 0 { s } else { t }; fixed = value(from); x.r(from) }
                32 | 33 => { fixed = value(s).zip(value(t)).map(|v| v.0.wrapping_add(v.1)); say!("{}.wrapping_add({})", x.m(s), x.r(t)) }
                34 | 35 => say!("{}.wrapping_sub({})", x.m(s), x.r(t)),
                36 => say!("{} & {}", x.r(s), x.r(t)),
                37 => say!("{} | {}", x.r(s), x.r(t)),
                38 => say!("{} ^ {}", x.r(s), x.r(t)),
                39 if t == 0 => say!("!{}", x.m(s)),
                39 => say!("!({} | {})", x.m(s), x.r(t)),
                42 => say!("(({} as i32) < {} as i32) as u32", x.m(s), x.m(t)),
                43 => say!("({} < {}) as u32", x.m(s), x.m(t)),
                44 => say!("({} as i32).max({} as i32) as u32", x.m(s), x.m(t)),
                45 => say!("({} as i32).min({} as i32) as u32", x.m(s), x.m(t)),
                _ => return None,
            };
            set(&x, d, text, fixed)
        }
        8 | 9 => { fixed = value(s).map(|v| v.wrapping_add(i)); let a = x.at(w); set(&x, t, a, fixed) }
        10 => { let a = say!("(({} as i32) < {}) as u32", x.m(s), i as i32); set(&x, t, a, None) }
        11 => { let a = say!("({} < {}) as u32", x.m(s), number(i)); set(&x, t, a, None) }
        12 => { let a = say!("{} & {}", x.r(s), number(low)); set(&x, t, a, None) }
        13 => { fixed = value(s).map(|v| v | low); let a = say!("{} | {}", x.r(s), number(low)); set(&x, t, a, fixed) }
        14 => { let a = say!("{} ^ {}", x.r(s), number(low)); set(&x, t, a, None) }
        15 => set(&x, t, number(low << 16), Some(low << 16)),
        31 => {
            let text = match (w & 63, k) {
                (0, _) if d + k < 32 => say!("ext({}, {k}, {})", x.r(s), d + 1),
                (4, _) if d >= k => say!("ins({}, {}, {k}, {})", x.r(t), x.r(s), d - k + 1),
                (32, 2) => say!("wsbh({})", x.r(t)),
                (32, 3) => say!("{}.swap_bytes()", x.m(t)),
                (32, 16) => say!("seb({})", x.r(t)),
                (32, 20) => say!("{}.reverse_bits()", x.m(t)),
                (32, 24) => say!("seh({})", x.r(t)),
                _ => return None,
            };
            set(&x, if w & 63 == 32 { d } else { t }, text, None)
        }
        n @ (32..=38) => {
            let at = x.at(w);
            let text = match n {
                32 => say!("m.i8({at}) as u32"),
                33 => say!("m.i16({at}) as u32"),
                35 => say!("m.u32({at})"),
                36 => say!("m.u8({at}) as u32"),
                37 => say!("m.u16({at}) as u32"),
                _ => say!("m.load_{}({at}, {})", if n == 34 { "left" } else { "right" }, x.r(t)),
            };
            set(&x, t, text, None)
        }
        n @ (40..=43 | 46) => {
            let (at, v) = (x.at(w), x.r(t));
            let how = match n { 40 => "set8", 41 => "set16", 42 => "store_left", 43 => "set32", _ => "store_right" };
            Some(vec![Act { to: None, text: say!("m.{how}({at}, {v})"), reads: x.reads, value: None }])
        }
        47 => Some(vec![]),
        49 => { let at = x.at(w); set(&x, 32 + t, say!("m.f32({at})"), None) }
        57 => { let (at, v) = (x.at(w), x.f(t)); Some(vec![Act { to: None, text: say!("m.set_f32({at}, {v})"), reads: x.reads, value: None }]) }
        17 => {
            let (kind, ft, fs, fd) = (s, t, d, k);
            let (to, text) = match (kind, w & 63) {
                (0, _) => (t, say!("{}.to_bits()", x.f(fs))),
                (4, _) => (32 + fs, say!("fl({})", x.r(t))),
                (16, n @ 48..) => (YES, say!("compare({}, {}, {})", n & 15, x.f(fs), x.f(ft))),
                (16, n @ 0..=3) => (32 + fd, say!("{} {} {}", x.f(fs), ["+", "-", "*", "/"][n as usize], x.f(ft))),
                (16, 4) => (32 + fd, say!("{}.sqrt()", x.f(fs))),
                (16, 5) => (32 + fd, say!("{}.abs()", x.f(fs))),
                (16, 6) => (32 + fd, x.f(fs)),
                (16, 7) => (32 + fd, say!("-{}", x.f(fs))),
                (16, n @ (12..=15 | 36)) => (32 + fd, say!("fl({}_w({}))", match n { 13 => "trunc", 14 => "ceil", 15 => "floor", _ => "round" }, x.f(fs))),
                (20, 32) => (32 + fd, say!("{}.to_bits() as i32 as f32", x.f(fs))),
                _ => return None,
            };
            set(&x, to, text, None)
        }
        18 => match (s, w & 0xFF) {
            (3, r @ 0..=127) => set(&x, t, say!("m.v.get({})", machine::vector_register(1, r)), None),
            (3, r @ 128..=131) => set(&x, t, say!("m.v.control({})", r - 128), None),
            (7, r @ 0..=127) => { let v = x.r(t); Some(vec![Act { to: None, text: say!("m.v.put1({}, {v})", machine::vector_register(1, r)), reads: x.reads, value: None }]) }
            (7, r @ 128..=131) => { let v = x.r(t); Some(vec![Act { to: None, text: say!("m.v.set_control({}, {v})", r - 128), reads: x.reads, value: None }]) }
            _ => None,
        },
        _ => {
            if let Some((name, r, n, _)) = machine::vector_memory(w) {
                let at = x.at(w & !3);
                return Some(vec![Act { to: None, text: say!("m.{name}({}, {at})", machine::vector_register(n, r)), reads: x.reads, value: None }]);
            }
            let text = machine::vector(w, None)?;
            Some(if text.is_empty() { vec![] } else { vec![Act { to: None, text, reads: 0, value: None }] })
        }
    }
}

/// How an instruction goes on elsewhere.
#[derive(Clone, Debug, PartialEq)]
enum Goes {
    /// Only when the condition holds. likely: otherwise the instruction beside it is left out.
    If { to: u32, likely: bool },
    To(u32),
    Register(u32),
    Call { to: u32, link: u32 },
    CallRegister { reg: u32, link: u32 },
}

fn goes(w: u32, pc: u32) -> Option<Goes> {
    let near = pc.wrapping_add(4).wrapping_add((w as i16 as u32) << 2);
    let far = pc & 0xF000_0000 | (w & 0x03FF_FFFF) << 2;
    let (s, t) = (w >> 21 & 31, w >> 16 & 31);
    Some(match (w >> 26, t, w & 63) {
        (0, _, 8) => Goes::Register(s),
        (0, _, 9) => Goes::CallRegister { reg: s, link: w >> 11 & 31 },
        (1, 1, _) | (4, ..) if s == 0 && t == (w >> 26 == 1) as u32 => Goes::To(near),
        (1, 17, _) if s == 0 => Goes::Call { to: near, link: 31 },
        (1, 0..=3, _) => Goes::If { to: near, likely: t > 1 },
        (2, ..) => Goes::To(far),
        (3, ..) => Goes::Call { to: far, link: 31 },
        (4..=7, ..) => Goes::If { to: near, likely: false },
        (20..=23, ..) => Goes::If { to: near, likely: true },
        (17, 0..=3, _) if s == 8 => Goes::If { to: near, likely: t > 1 },
        (18, ..) if s == 8 => Goes::If { to: near, likely: t & 2 != 0 },
        _ => return None,
    })
}

fn condition(w: u32, known: &Known) -> (String, Set) {
    let (s, t) = (w >> 21 & 31, w >> 16 & 31);
    let mut x = Reader { known, reads: 0 };
    if w >> 26 == 18 { return (format!("{}m.v.flag({})", if t & 1 == 1 { "" } else { "!" }, t >> 2), 0) }
    let text = match (w >> 26 & 15, t) {
        (1, k) if w >> 26 == 17 => { x.reads |= bit(YES); if k & 1 == 1 { "yes".into() } else { "!yes".into() } }
        (1, k) => format!("({} as i32) {} 0", x.m(s), if k & 1 == 1 { ">=" } else { "<" }),
        (4, _) => format!("{} == {}", x.m(s), x.r(t)),
        (5, _) => format!("{} != {}", x.m(s), x.r(t)),
        (6, _) => format!("({} as i32) <= 0", x.m(s)),
        _ => format!("({} as i32) > 0", x.m(s)),
    };
    (text, x.reads)
}

fn vector(w: u32) -> bool { matches!(w >> 26, 18 | 24..=27 | 50 | 52..=55 | 58 | 60..=63) }

/// The registers of the vector processor that an instruction reads and sets. `before`: the ones that change what it does.
fn vector_touch(w: u32, before: &[u32]) -> (u128, u128) {
    let mut v = machine::Vector::new();
    if let Some((_, r, n, stores)) = machine::vector_memory(w) {
        let all = if n == 1 { 1 << r } else { let _ = machine::vector(0xD000_0000 | r << 8 | 0x8080, Some(&mut v)); v.read };
        let whole = matches!(w >> 26, 50 | 54); // the others load a part, so that the rest still counts
        return if stores { (all, 0) } else { (if whole { 0 } else { all }, all) };
    }
    if w >> 26 == 18 {
        return match (w >> 21 & 31, w & 0xFF) { (3, r @ 0..=127) => (1 << r, 0), (7, r @ 0..=127) => (0, 1 << r), _ => (0, 0) };
    }
    for w in before.iter().chain([&w]) { machine::vector(*w, Some(&mut v)); }
    (v.read, v.set)
}

// ---- One function ----

#[derive(Debug, Clone)]
struct Step { w: u32, goes: Option<Goes>, beside: u32, next: Vec<u32>, away: Option<u32>, table: bool }

/// The instructions of a function, by address. The one beside a jump belongs to the jump.
#[derive(Debug, Clone, Default)]
struct Code { steps: BTreeMap<u32, Step>, trouble: Option<String>, vector: bool, unknown: Option<String> }

fn code(p: &Image, start: u32, starts: &BTreeSet<u32>) -> Code {
    let mut c = Code::default();
    let mut todo = vec![start];
    let elsewhere = |a: u32| a != start && starts.contains(&a);
    let own = (start, starts.range(start + 1..).next().copied().unwrap_or(u32::MAX));
    while let Some(pc) = todo.pop() {
        if c.steps.contains_key(&pc) { continue }
        let Some(w) = p.word(pc).filter(|_| p.ours(pc) && c.steps.len() < 40_000) else { c.trouble.get_or_insert(format!("it goes on at 0x{pc:08x}, where there is no code")); continue };
        let mut step = Step { w, goes: goes(w, pc), beside: p.word(pc + 4).unwrap_or(0), next: vec![pc + 4], away: None, table: false };
        for (w, pc) in [(w, pc), (step.beside, pc + 4)].into_iter().take(1 + step.goes.is_some() as usize).filter(|x| vector(x.0)) {
            c.vector = true;
            if goes(w, pc).is_none() && acts(w, &Known::new()).is_none() { c.unknown.get_or_insert(format!("{VECTOR} (the instruction {w:08x} at 0x{pc:08x})")); }
        }
        if let Some(goes) = &step.goes {
            if self::goes(step.beside, pc + 4).is_some() { c.trouble.get_or_insert(format!("a jump stands beside a jump at 0x{pc:08x}")); }
            step.next = match *goes {
                Goes::If { to, .. } => vec![pc + 8, to],
                Goes::To(to) => vec![to],
                Goes::Register(31) => vec![],
                Goes::Register(r) => match table(p, pc, r, own) {
                    Some(all) => { step.table = true; all }
                    None => vec![], // a jump to a function that nobody knows: it goes back to where this one would
                },
                Goes::Call { .. } | Goes::CallRegister { .. } => vec![pc + 8],
            };
            if let Some(&to) = step.next.iter().find(|a| elsewhere(**a)) && !step.table && matches!(goes, Goes::If { .. } | Goes::To(_)) {
                step.away = Some(to);
                step.next.retain(|a| *a != to);
            }
        }
        if step.goes.is_none() && elsewhere(pc + 4) { step.away = Some(pc + 4); step.next.clear(); } // it runs on into the next function
        todo.extend(&step.next);
        c.steps.insert(pc, step);
    }
    c
}

/// The places in the table of a `switch`: the compiler checks the number, takes a word from a table and jumps there.
/// Without a check of that same number the table ends where a place is no longer in this function, which goes from `own.0` to `own.1`.
fn table(p: &Image, pc: u32, register: u32, own: (u32, u32)) -> Option<Vec<u32>> {
    let (mut known, mut checks, mut times4) = (Known::new(), HashMap::<u32, u32>::new(), HashMap::<u32, u32>::new());
    let mut added = HashMap::<u32, (u32, Option<u32>)>::new(); // a known number, and the register with the number of the case
    let mut found = None;
    for a in (own.0.max(pc.saturating_sub(80))..pc + 8).step_by(4).filter(|a| *a != pc) {
        let w = p.word(a)?;
        let (s, t, d, i) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w as i16 as u32);
        let sum = known.get(&s).map(|v| (*v, times4.get(&t).copied())).or(known.get(&t).map(|v| (*v, times4.get(&s).copied())));
        let base = added.get(&s).copied().or(known.get(&s).map(|v| (*v, None)));
        let (number, four) = (known.get(&s).copied(), if w >> 26 == 0 && w & 63 == 0 && w >> 6 & 31 == 2 { Some(t) } else { None });
        let to = touch(w).1;
        for r in (1..32).filter(|r| to & bit(*r) != 0) { known.remove(&r); times4.remove(&r); added.remove(&r); if w >> 26 != 11 { checks.remove(&r); } }
        match w >> 26 {
            11 => { checks.insert(s, i); }
            15 => { known.insert(t, w << 16); }
            9 => if let Some(v) = number { known.insert(t, v.wrapping_add(i)); }
            0 if w & 63 == 33 => if let Some(x) = sum { added.insert(d, x); }
            0 => if let Some(x) = four { times4.insert(d, x); }
            35 if t == register && a < pc => found = base.map(|(v, n)| (v.wrapping_add(i), n.and_then(|n| checks.get(&n).copied()))),
            _ => {}
        }
    }
    let (from, count) = found?;
    let place = |n: u32| p.word(from + n * 4).filter(|a| p.ours(*a));
    match count.filter(|n| (1..=2000).contains(n)) {
        Some(n) => (0..n).map(place).collect(),
        None => Some((0..2000).map_while(|n| place(n).filter(|a| (own.0..own.1).contains(a))).collect::<Vec<_>>()).filter(|x| !x.is_empty()),
    }
}

/// Only what an instruction reads and sets, without its text. An unknown one reads its address at most.
fn touch(w: u32) -> (Set, Set) {
    match acts(w, &Known::new()) {
        Some(all) => all.iter().fold((0, 0), |(r, s), a| (r | a.reads, s | a.to.map_or(0, |t| if a.text.starts_with("(lo as u64") { bit(HI) | bit(LO) } else { bit(t) }))),
        None => (0, 0),
    }
}

// ---- All functions together ----

pub struct Program {
    pub image: Image,
    /// Where functions begin.
    pub starts: BTreeSet<u32>,
    /// Functions of the main program that a module calls.
    outside: HashMap<u32, Outside>,
    code: HashMap<u32, Code>,
    /// What each reads of its arguments, and what others or Ghidra want back from it.
    reads: HashMap<u32, Set>,
    gives: HashMap<u32, Set>,
    /// The registers of the vector processor that functions read from their caller, change, and give back to somebody who reads them.
    vectors: HashMap<u32, (u128, u128, u128)>,
    /// Functions of the console: the program has only an empty place for each.
    system: HashSet<u32>,
}

fn many(s: Set) -> (u8, u8) {
    let highest = |x: u32| (32 - x.leading_zeros()) as u8;
    (highest((s >> 4) as u32 & 0xFF), highest((s >> 44) as u32 & 0xFF))
}

fn all_of(n: (u8, u8)) -> Set { ((1 << n.0) - 1) << 4 | ((1 << n.1) - 1) << 44 }

impl Program {
    /// `types`: what Ghidra says that functions give back.
    pub fn new(image: Image, starts: BTreeSet<u32>, types: &HashMap<u32, String>, main: Option<&Program>) -> Program {
        let known: BTreeSet<u32> = starts.iter().chain(main.iter().flat_map(|m| &m.starts)).copied().collect();
        let system = starts.iter().copied().filter(|a| image.word(*a) == Some(0x03E0_0008) && image.word(a + 4) == Some(0)).collect();
        let list: Vec<u32> = starts.iter().copied().collect();
        let codes = compare::each(8, list.len(), |i| code(&image, list[i], &known));
        let called = codes.iter().flat_map(|c| c.steps.values()).flat_map(|s| s.away.into_iter().chain(match s.goes { Some(Goes::Call { to, .. }) => Some(to), _ => None }));
        let outside: HashMap<u32, Outside> = main.map_or_else(HashMap::new, |m| called.filter(|a| m.starts.contains(a)).map(|a| (a, Outside { takes: m.takes(a), gives: m.what(a), vectors: m.vectors.get(&a).copied().unwrap_or_default() })).collect());
        let gives = types.iter().map(|(a, t)| (*a, match t.trim() { "void" => 0, "float" => F0, t if t.contains("8") && !t.contains('*') || t.contains("longlong") => V0 | V1, _ => V0 })).collect();
        let mut p = Program { image, code: list.iter().copied().zip(codes).collect(), starts, reads: HashMap::new(), gives, vectors: outside.iter().filter(|x| x.1.vectors.0 | x.1.vectors.1 != 0).map(|(a, x)| (*a, (x.vectors.0, x.vectors.1, 0))).collect(), outside, system };
        p.settle(&list);
        p.settle_vectors();
        p
    }

    /// Which arguments a function takes depends on those that it calls, and what it gives on those that call it: this goes round until nothing changes.
    fn settle(&mut self, list: &[u32]) {
        let mut near: HashMap<u32, Vec<u32>> = HashMap::new(); // everybody who wants to know when this one changes
        for (a, c) in &self.code {
            for to in c.steps.values().flat_map(|s| s.away.into_iter().chain(match s.goes { Some(Goes::Call { to, .. }) => Some(to), _ => None })) {
                near.entry(to).or_default().push(*a);
            }
        }
        let mut todo: BTreeSet<u32> = list.iter().copied().collect();
        while !todo.is_empty() {
            for a in std::mem::take(&mut todo) {
                let live = self.live(a);
                let c = &self.code[&a];
                let reads = live.get(&a).copied().unwrap_or(0) & (NUMBERS | FLOATS);
                let mut wanted = vec![];
                for (pc, s) in &c.steps {
                    if let Some(Goes::Call { to, .. }) = s.goes { wanted.push((to, live.get(&(pc + 8)).copied().unwrap_or(0) & (V0 | V1 | F0))) }
                    if let Some(to) = s.away { wanted.push((to, self.given(a))) }
                }
                if self.reads.get(&a).copied().unwrap_or(0) != reads {
                    self.reads.insert(a, reads);
                    todo.extend(near.get(&a).into_iter().flatten());
                }
                for (to, x) in wanted {
                    let old = self.given(to);
                    if old | x != old && self.starts.contains(&to) { self.gives.insert(to, old | x); todo.insert(to); }
                }
            }
        }
    }

    /// The same for the registers of the vector processor. Few functions share these.
    fn settle_vectors(&mut self) {
        type Row = (u32, u128, u128); // the address, what it reads and what it sets
        let row = |c: &Code, pc: u32, w: u32| -> Row {
            let before: Vec<u32> = (1..4).map_while(|i| c.steps.get(&(pc - i * 4)).filter(|s| s.w >> 26 == 55 && s.w >> 23 & 7 < 6).map(|s| s.w)).collect();
            let (r, s) = if vector(w) { vector_touch(w, &before) } else { (0, 0) };
            (pc, r, s)
        };
        let calls = |c: &Code| -> Vec<u32> { c.steps.values().flat_map(|s| s.away.into_iter().chain(match s.goes { Some(Goes::Call { to, .. }) => Some(to), _ => None })).collect() };
        // First who changes what, also through others.
        let mut list: Vec<u32> = self.code.keys().copied().collect();
        list.sort();
        let near: HashMap<u32, Vec<u32>> = list.iter().map(|a| (*a, calls(&self.code[a]))).collect();
        let own: HashMap<u32, HashMap<u32, Row>> = list.iter().filter(|a| self.code[a].vector).map(|a| {
            let c = &self.code[a];
            (*a, c.steps.iter().flat_map(|(pc, s)| std::iter::once(row(c, *pc, s.w)).chain(s.goes.is_some().then(|| row(c, pc + 4, s.beside)))).filter(|x| x.1 | x.2 != 0).map(|x| (x.0, x)).collect())
        }).collect();
        for (a, x) in &own { self.vectors.insert(*a, (0, x.values().fold(0, |s, x| s | x.2), 0)); }
        loop {
            let mut again = false;
            for a in &list {
                let old = self.vectors.get(a).copied().unwrap_or_default();
                let new = near[a].iter().fold(old.1, |s, to| s | self.vectors.get(to).map_or(0, |v| v.1));
                if new != old.1 { self.vectors.insert(*a, (0, new, 0)); again = true; }
            }
            if !again { break }
        }
        // Then what counts before each step.
        fn of(all: &HashMap<u32, (u128, u128, u128)>, a: u32) -> (u128, u128, u128) { all.get(&a).copied().unwrap_or_default() }
        let mine: Vec<u32> = list.iter().copied().filter(|a| self.vectors.contains_key(a) || near[a].iter().any(|to| self.vectors.contains_key(to))).collect();
        loop {
            let mut again = false;
            for a in &mine {
                let (c, none) = (&self.code[a], HashMap::new());
                let own = own.get(a).unwrap_or(&none);
                let through = |out: u128, pc: u32| own.get(&pc).map_or(out, |x| out & !x.2 | x.1);
                let back = of(&self.vectors, *a).2;
                let (mut live, mut wanted) = (HashMap::<u32, u128>::new(), HashMap::<u32, u128>::new());
                loop {
                    let mut changed = false;
                    for (pc, s) in c.steps.iter().rev() {
                        let mut out = s.next.iter().fold(0, |x, n| x | live.get(n).copied().unwrap_or(0));
                        if let Some(to) = s.away { *wanted.entry(to).or_default() |= back; out |= of(&self.vectors, to).0 | back & !of(&self.vectors, to).1; }
                        if s.goes == Some(Goes::Register(31)) { out |= back }
                        if let Some(Goes::Call { to, .. }) = s.goes { *wanted.entry(to).or_default() |= out; out = out & !of(&self.vectors, to).1 | of(&self.vectors, to).0; }
                        let now = if s.goes.is_some() { through(out, pc + 4) } else { through(out, *pc) };
                        if live.insert(*pc, now) != Some(now) { changed = true }
                    }
                    if !changed { break }
                }
                let mut new = of(&self.vectors, *a);
                new.0 |= live.get(a).copied().unwrap_or(0);
                if new != of(&self.vectors, *a) { self.vectors.insert(*a, new); again = true; }
                for (to, x) in wanted {
                    let mut v = of(&self.vectors, to);
                    let more = v.2 | x & v.1; // only what it changes
                    if more != v.2 && self.starts.contains(&to) { v.2 = more; self.vectors.insert(to, v); again = true; }
                }
            }
            if !again { break }
        }
    }

    fn shared_vectors(&self) -> machine::Vectors { self.vectors.iter().filter(|x| x.1.0 | x.1.1 != 0).map(|(a, v)| (*a, (v.0, v.1))).collect() }

    fn knows(&self, a: u32) -> bool { self.starts.contains(&a) || self.outside.contains_key(&a) }
    fn all_takes(&self) -> machine::Takes { self.starts.iter().chain(self.outside.keys()).map(|a| (*a, self.takes(*a))).collect() }

    fn given(&self, a: u32) -> Set { self.gives.get(&a).copied().unwrap_or(0) }

    /// How many arguments go into a call. Nobody knows what the console's own functions and unknown ones take, so for these it is all of them.
    pub fn takes(&self, to: u32) -> (u8, u8) {
        if let Some(x) = self.outside.get(&to) { return x.takes }
        if self.system.contains(&to) { return (8, 0) }
        if !self.starts.contains(&to) { return (8, 8) }
        many(self.reads.get(&to).copied().unwrap_or(0))
    }

    fn after(&self, a: u32, s: &Step, live: &HashMap<u32, Set>) -> Vec<Set> {
        let back = self.given(a);
        let mut all: Vec<Set> = s.next.iter().map(|n| live.get(n).copied().unwrap_or(0)).collect();
        if let Some(to) = s.away {
            let there = all_of(self.takes(to)) | bit(29);
            if matches!(s.goes, Some(Goes::If { to: t, .. }) if t != to) { all.insert(0, there) } else { all.push(there) }
        } else if matches!(s.goes, Some(Goes::Register(_))) && !s.table {
            all.push(if s.goes == Some(Goes::Register(31)) { back } else { NUMBERS | FLOATS | bit(29) });
        }
        all
    }

    /// The registers that count before each step.
    fn live(&self, a: u32) -> HashMap<u32, Set> {
        let c = &self.code[&a];
        let mut live: HashMap<u32, Set> = HashMap::with_capacity(c.steps.len());
        loop {
            let mut changed = false;
            for (pc, s) in c.steps.iter().rev() {
                let all = self.after(a, s, &live);
                let every = all.iter().fold(0, |x, y| x | y);
                let through = |out: Set, w: u32| { let (r, set) = touch(w); out & !set | r };
                let now = match s.goes {
                    None => through(every, s.w),
                    Some(Goes::If { likely: true, .. }) => condition(s.w, &Known::new()).1 | all[0] | through(all.get(1).copied().unwrap_or(0), s.beside),
                    Some(Goes::If { .. }) => condition(s.w, &Known::new()).1 | through(every, s.beside),
                    Some(Goes::To(_)) => through(every, s.beside),
                    Some(Goes::Register(r)) => (bit(r) & !bit(31)) | through(every, s.beside),
                    Some(Goes::Call { to, .. }) => through(every & !LOST | all_of(self.takes(to)) | bit(29), s.beside),
                    Some(Goes::CallRegister { reg, .. }) => bit(reg) | through(every & !LOST | NUMBERS | FLOATS | bit(29), s.beside),
                } & !1;
                if live.get(pc) != Some(&now) { live.insert(*pc, now); changed = true; }
            }
            if !changed { return live }
        }
    }

    // ---- The first port ----

    pub fn signature(&self, a: u32) -> (Vec<String>, &'static str) {
        let n = self.takes(a);
        let given = (0..n.0 as u32).map(|i| format!("{}: u32", name(4 + i))).chain((0..n.1 as u32).map(|i| format!("f{}: f32", 12 + i))).collect();
        (given, match self.what(a) { (false, false, false, _) => "", (true, false, false, _) => " -> u32", (true, true, false, _) => " -> u64", (false, false, true, _) => " -> f32", _ => " -> Answer" })
    }

    /// Which parts of an answer count: v0, v1, f0.
    pub fn what(&self, a: u32) -> machine::Gives {
        if let Some(x) = self.outside.get(&a) { return x.gives }
        let g = self.given(a);
        (g & V0 != 0 || g & V1 != 0 && g & F0 == 0, g & V1 != 0, g & F0 != 0, self.vectors.get(&a).map_or(0, |v| v.2))
    }

    fn back(&self, a: u32) -> &'static str {
        match self.signature(a).1 { "" => "return;", " -> u32" => "return v0;", " -> u64" => "return v0 as u64 | (v1 as u64) << 32;", " -> f32" => "return f0;", _ => "return Answer { v0, v1, f0: f0.to_bits() };" }
    }

    /// The body of a port, straight from the instructions.
    pub fn draft(&self, a: u32) -> Res<String> {
        let c = self.code.get(&a).ok_or("Ghidra did not find it")?;
        if let Some(why) = c.trouble.as_ref().or(c.unknown.as_ref()) { return Err(why.clone()) }
        if c.steps.values().any(|s| s.next.len() > 1 && s.table && s.next.iter().any(|x| !c.steps.contains_key(x))) { return Err("a table leads out of it".into()) }
        // Blocks: they begin where something jumps to.
        let mut heads = BTreeSet::from([a]);
        for (pc, s) in &c.steps {
            if s.goes.is_some() { heads.extend(&s.next); }
            if s.next.first() != Some(&(pc + 4)) { heads.extend(&s.next); }
        }
        // What follows a call only belongs to the same block when nothing else jumps there.
        let jumped: HashSet<u32> = c.steps.values().filter(|s| !matches!(s.goes, None | Some(Goes::Call { .. } | Goes::CallRegister { .. }))).flat_map(|s| s.next.iter().copied()).chain([a]).collect();
        for (pc, s) in &c.steps {
            if matches!(s.goes, Some(Goes::Call { .. } | Goes::CallRegister { .. })) && !jumped.contains(&(pc + 8)) { heads.remove(&(pc + 8)); }
        }
        let order: Vec<u32> = std::iter::once(a).chain(heads.iter().copied().filter(|x| *x != a)).collect();
        let place: HashMap<u32, usize> = order.iter().enumerate().map(|(i, x)| (*x, i)).collect();
        let live = self.live(a);
        // Registers of the caller: they are kept on the stack at the start and come back at the end. A port has variables of its own.
        let mut saved: HashSet<u32> = HashSet::new();
        let (mut pc, mut set) = (a, 0);
        while let Some(s) = c.steps.get(&pc) {
            for w in [Some(s.w).filter(|_| s.goes.is_none()), s.goes.as_ref().map(|_| s.beside)].into_iter().flatten() {
                let (r, own) = (w >> 16 & 31, 0xFF << 16 | bit(30) | bit(31) | bit(28));
                let which = match w >> 26 { 43 if bit(r) & own != 0 => bit(r), 57 if r >= 20 => bit(32 + r), _ => 0 };
                if which != 0 && w >> 21 & 31 == 29 && set & which == 0 { saved.insert(if s.goes.is_some() { pc + 4 } else { pc }); }
                set |= touch(w).1;
            }
            if s.goes.is_some() { break }
            pc += 4;
        }
        let mut used: Set = 0;
        let mut blocks = vec![];
        let single = order.len() == 1 && !c.steps.values().any(|s| s.next.contains(&a));
        for &head in &order {
            let mut run = vec![];
            let mut pc = head;
            loop {
                let s = c.steps.get(&pc).ok_or("its code has a hole")?;
                run.push((pc, s));
                let next = match s.goes { None => pc + 4, Some(Goes::Call { .. } | Goes::CallRegister { .. }) => pc + 8, _ => break };
                if s.next.is_empty() || heads.contains(&next) { break }
                pc = next;
            }
            blocks.push(self.block(a, &run, &live, &saved, &place, &mut used)?);
        }
        let n = self.takes(a);
        let mut out = String::new();
        let start = live[&a];
        for r in (1..67).filter(|r| used & bit(*r) != 0) {
            let v = name(r);
            if all_of(n) & bit(r) != 0 { out += &format!("    let mut {v} = {v};\n") }
            else if r == 29 { out += "    let mut sp = m.sp;\n    let top = sp;\n" }
            else if r == 26 { out += "    let mut k0 = m.k0;\n" }
            else if r == YES { out += "    let mut yes = false;\n" }
            else {
                let first = if start & bit(r) != 0 || self.given(a) & bit(r) != 0 || r == 2 && self.what(a).0 { "LEFT" } else { "0" };
                out += &if is_float(r) { format!("    let mut {v} = fl({first});\n") } else { format!("    let mut {v}: u32 = {first};\n") };
            }
        }
        // The compiler wants v0 and the like to exist where they are given back.
        let whole = self.signature(a).1 == " -> Answer";
        for r in [2, 3, 32].into_iter().filter(|r| (whole || self.given(a) & bit(*r) != 0 || *r == 2 && self.what(a).0) && used & bit(*r) == 0) {
            out += &if r == 32 { "    let f0 = fl(LEFT);\n".to_owned() } else { format!("    let {}: u32 = LEFT;\n", name(r)) };
        }
        let mut body = if single {
            let indent = |b: &str| b.lines().map(|x| format!("    {x}\n")).collect::<String>();
            out + indent(&blocks[0]).trim_end()
        } else {
            out += "    let mut at = 0;\n    loop {\n        match at {\n";
            for (i, b) in blocks.iter().enumerate() {
                out += &format!("            {i} => {{\n{}            }}\n", b.lines().map(|x| format!("                {x}\n")).collect::<String>());
            }
            out + "            _ => unreachable!(),\n        }\n    }"
        };
        if used & bit(29) == 0 { body = body.replace("m.sp = top; ", ""); }
        if let Some(better) = crate::rom_calls::structured(&body) { body = better }
        for end in ["\n    return;"] { if let Some(x) = body.strip_suffix(end) { body = x.to_owned() } }
        Ok(body)
    }

    fn block(&self, a: u32, run: &[(u32, &Step)], live: &HashMap<u32, Set>, saved: &HashSet<u32>, place: &HashMap<u32, usize>, used: &mut Set) -> Res<String> {
        // First with the numbers that are known here, then from the end backwards what is of any use.
        enum Line { Act(Act, bool), Call { to: String, takes: Set, own: Set }, Raw(String, Set), Fork(Set) }
        let (mut lines, mut known): (Vec<Line>, Known) = (vec![], Known::new());
        let add = |lines: &mut Vec<Line>, known: &mut Known, w: u32, pc: u32| -> Res<()> {
            if saved.contains(&pc) { return Ok(()) }
            for act in acts(w, known).ok_or_else(|| format!("the instruction {w:08x} at 0x{pc:08x}"))? {
                if let Some(t) = act.to { match act.value { Some(v) => known.insert(t, v), None => known.remove(&t) }; }
                let both = act.text.starts_with("(lo as u64");
                lines.push(Line::Act(act, both));
            }
            Ok(())
        };
        let (last_pc, last) = *run.last().unwrap();
        let go = |to: u32| -> Res<String> {
            if let Some(i) = place.get(&to) { return Ok(format!("at = {i}; continue;")) }
            Err(format!("it goes on at 0x{to:08x} in the middle of a block"))
        };
        let gone = |to: String, takes: Set, known: &Known| -> (String, Set) { // a jump to another function, whose answer is ours
            let (list, reads) = given(takes, known);
            let answer = match self.signature(a).1 { "" => format!("m.sp = sp; m.call({to}, {list}); m.sp = top; return;"), kind => format!("m.sp = sp; let r = m.call({to}, {list}); m.sp = top; return {};", match kind { " -> u32" => "r.v0", " -> u64" => "r.long()", " -> f32" => "r.float()", _ => "r" }) };
            (answer, reads | bit(29))
        };
        let back = || (format!("m.sp = top; {}", self.back(a)), self.given(a) | if self.what(a).0 { V0 } else { 0 });
        for &(pc, s) in run {
            match &s.goes {
                None => add(&mut lines, &mut known, s.w, pc)?,
                Some(Goes::Call { link, .. } | Goes::CallRegister { link, .. }) => {
                    let (to, takes, own) = match s.goes {
                        Some(Goes::Call { to, .. }) => (format!("0x{to:08x}"), all_of(self.takes(to)), 0),
                        Some(Goes::CallRegister { reg, .. }) => {
                            if let Some(v) = known.get(&reg) { (format!("0x{v:08x}"), all_of(self.takes(*v)), 0) } else {
                                // The instruction beside it may change the register that says where to.
                                let touched = touch(s.beside).1 & bit(reg) != 0;
                                if touched { lines.push(Line::Raw(format!("let to = {};", name(reg)), bit(reg))); }
                                (if touched { "to".into() } else { name(reg) }, NUMBERS | FLOATS, if touched { 0 } else { bit(reg) })
                            }
                        }
                        _ => unreachable!(),
                    };
                    if *link != 31 { return Err("a call that keeps its way back in an unusual place".into()) }
                    add(&mut lines, &mut known, s.beside, pc + 4)?;
                    let (list, reads) = given(takes, &known);
                    lines.push(Line::Call { to: format!("m.call({to}, {list})"), takes: reads | own | bit(29), own: live.get(&(pc + 8)).copied().unwrap_or(0) & LOST });
                    known.retain(|r, _| bit(*r) & LOST == 0);
                }
                _ => {}
            }
        }
        match &last.goes {
            None | Some(Goes::Call { .. } | Goes::CallRegister { .. }) => {
                if let Some(to) = last.away { let (t, r) = gone(format!("0x{to:08x}"), all_of(self.takes(to)), &known); lines.push(Line::Raw(t, r)) }
                else if let Some(to) = last.next.first() { lines.push(Line::Raw(go(*to)?, 0)) }
                else { lines.push(Line::Raw("unreachable!();".into(), 0)) }
            }
            Some(Goes::To(to)) => {
                add(&mut lines, &mut known, last.beside, last_pc + 4)?;
                if last.away.is_some() { let (t, r) = gone(format!("0x{to:08x}"), all_of(self.takes(*to)), &known); lines.push(Line::Raw(t, r)) } else { lines.push(Line::Raw(go(*to)?, 0)) }
            }
            Some(Goes::Register(31)) => {
                add(&mut lines, &mut known, last.beside, last_pc + 4)?;
                // Numbers that are known have no variable any more unless somebody gives them one.
                let (t, r) = back();
                lines.push(Line::Raw(t, r));
            }
            Some(Goes::Register(r)) => {
                let where_to = name(*r);
                lines.push(Line::Raw(format!("let to = {where_to};"), bit(*r)));
                add(&mut lines, &mut known, last.beside, last_pc + 4)?;
                if last.table {
                    let all: BTreeSet<u32> = last.next.iter().copied().collect();
                    let rows = all.iter().map(|x| Ok(format!("0x{x:08x} => {{ {} }}", go(*x)?))).collect::<Res<Vec<_>>>()?;
                    lines.push(Line::Raw(format!("match to {{\n    {}\n    _ => unreachable!(),\n}}", rows.join("\n    ")), 0));
                } else {
                    let (t, r) = gone("to".into(), NUMBERS | FLOATS, &known);
                    lines.push(Line::Raw(t, r));
                }
            }
            Some(Goes::If { to, likely }) => {
                let (cond, reads) = condition(last.w, &known);
                let jump = |known: &Known| -> Res<(String, Set)> { if last.away == Some(*to) { Ok(gone(format!("0x{to:08x}"), all_of(self.takes(*to)), known)) } else { Ok((go(*to)?, 0)) } };
                let other = |known: &Known| -> Res<(String, Set)> { if last.away == Some(last_pc + 8) && *to != last_pc + 8 { Ok(gone(format!("0x{:08x}", last_pc + 8), all_of(self.takes(last_pc + 8)), known)) } else { Ok((go(last_pc + 8)?, 0)) } };
                if *likely {
                    let mut inner = vec![];
                    let before = known.clone();
                    add(&mut inner, &mut known, last.beside, last_pc + 4)?;
                    let (t, r) = jump(&known)?;
                    let mut text = String::new();
                    let mut all = reads | r;
                    for l in inner { if let Line::Act(act, both) = l { text += &(said(&act, both, !0) + " "); all |= act.reads; *used |= act.to.map_or(0, bit) | if both { bit(LO) } else { 0 }; } }
                    lines.push(Line::Fork(live.get(to).copied().unwrap_or(0)));
                    lines.push(Line::Raw(format!("if {cond} {{ {text}{t} }}"), all));
                    let (t, r) = other(&before)?;
                    lines.push(Line::Raw(t, r));
                } else {
                    let changed = touch(last.beside).1 & reads != 0 || last.w >> 26 == 18 && vector(last.beside); // a comparison of vectors, for example
                    if changed { lines.push(Line::Raw(format!("let go = {cond};"), reads)); }
                    add(&mut lines, &mut known, last.beside, last_pc + 4)?;
                    let (t, r) = jump(&known)?;
                    lines.push(Line::Fork(live.get(to).copied().unwrap_or(0)));
                    lines.push(Line::Raw(format!("if {} {{ {t} }}", if changed { "go".into() } else { cond }), r | if changed { 0 } else { reads }));
                    let (t, r) = other(&known)?;
                    lines.push(Line::Raw(t, r));
                }
            }
        }
        // Backwards: leave out what nobody reads.
        let mut need: Set = last.next.iter().fold(0, |x, n| x | live.get(n).copied().unwrap_or(0));
        let mut out: Vec<String> = vec![];
        for l in lines.iter().rev() {
            match l {
                Line::Fork(more) => need |= more,
                Line::Raw(t, reads) => { need |= reads; *used |= reads; out.push(t.clone()) }
                Line::Act(act, both) => {
                    let sets = act.to.map_or(0, bit) | if *both { bit(LO) } else { 0 };
                    if act.to.is_some() && need & sets == 0 { continue }
                    out.push(said(act, *both, need));
                    need = need & !sets | act.reads;
                    *used |= sets | act.reads;
                }
                Line::Call { to, takes, own } => {
                    let wanted = need & LOST & own;
                    let mut t = vec!["m.sp = sp;".to_owned()];
                    t.push(if wanted & (V0 | V1 | F0) != 0 { format!("let r = {to};") } else { format!("{to};") });
                    for (reg, from) in [(2, "r.v0"), (3, "r.v1"), (32, "r.float()")] { if wanted & bit(reg) != 0 { t.push(format!("{} = {from};", name(reg))) } }
                    for reg in (1..67).filter(|r| wanted & !(V0 | V1 | F0) & bit(*r) != 0) {
                        t.push(match reg { YES => continue, 32..=63 => format!("{} = fl(LEFT);", name(reg)), _ => format!("{} = LEFT;", name(reg)) });
                    }
                    out.push(t.join("\n"));
                    *used |= wanted | takes;
                    need = need & !LOST | takes;
                }
            }
        }
        out.reverse();
        Ok(out.join("\n") + "\n")
    }
}

const VECTOR: &str = "it uses something of the vector processor that the comparison does not know yet";

fn said(act: &Act, both: bool, need: Set) -> String {
    if both { return format!("let both = {}; lo = both as u32; hi = (both >> 32) as u32;", act.text) }
    let _ = need;
    act.to.map_or_else(|| format!("{};", act.text), |t| format!("{} = {};", name(t), act.text))
}

/// The arguments of a call as text, and the registers in it.
fn given(takes: Set, known: &Known) -> (String, Set) {
    let mut x = Reader { known, reads: 0 };
    let n = many(takes);
    let a: Vec<String> = (0..n.0 as u32).map(|i| x.r(4 + i)).collect();
    let f: Vec<String> = (0..n.1 as u32).map(|i| x.f(12 + i)).collect();
    (format!("&[{}], &[{}]", a.join(", "), f.join(", ")), x.reads)
}

// ---- Inputs ----

pub struct Tried { pub plan: Plan, pub reached: usize, pub all: usize, pub why: Option<String> }

impl Program {
    /// Finds inputs with which the original runs to its end, so that they reach as much of it as possible.
    pub fn inputs(&self, a: u32, ram: &Arc<Vec<u8>>) -> Tried {
        let c = &self.code[&a];
        let mut numbers = BTreeSet::new();
        for w in c.steps.values().flat_map(|s| [s.w, s.beside]) {
            let i = w as i16 as u32;
            match w >> 26 { 10 | 11 => { numbers.insert(i); } 9 | 13 if w >> 21 & 31 == 0 => { numbers.insert(if w >> 26 == 13 { w & 0xFFFF } else { i }); } _ => {} }
        }
        let mut plan = Plan { address: a, takes: self.takes(a), gives: self.what(a), numbers: numbers.into_iter().take(200).collect(), seeds: vec![] };
        let all = c.steps.len();
        let no = |plan: Plan, why: String| Tried { plan, reached: 0, all, why: Some(why) };
        if let Some(why) = &c.unknown { return no(plan, why.clone()) } // also when only one way through it does: that way would never be compared
        let takes = self.all_takes();
        let base = Arc::new(Base { ram: ram.clone(), variables: self.image.variables.clone(), numbers: plan.numbers.clone(), takes, vectors: self.shared_vectors() });
        let (mut seen, mut pairs) = (HashSet::new(), HashSet::new());
        let (mut bad, mut endless, until) = (BTreeMap::<String, usize>::new(), 0, Instant::now() + Duration::from_secs(4));
        let mut others = vec![];
        for seed in 0..RUNS {
            let (mut path, mut last) = (vec![], 0);
            match machine::original(&base, a, plan.takes, plan.gives, seed, &|x| x != a && self.knows(x), &mut |pc| { path.push((last, pc)); last = pc; }) {
                // Past the end of a table, for example, because a function that checks the number got an invented answer.
                Ok(_) if c.steps.get(&last).is_none_or(|s| s.table) || path.iter().any(|x| !c.steps.contains_key(&x.1)) => *bad.entry("it jumps out of its own code".into()).or_default() += 1,
                Ok(_) => {
                    let before = pairs.len();
                    pairs.extend(path.iter().copied());
                    seen.extend(path.iter().map(|x| x.1));
                    if pairs.len() > before { plan.seeds.push(seed) } else if others.len() < KEPT { others.push(seed) }
                }
                Err(e) => {
                    endless += (e == End::Endless) as usize;
                    *bad.entry(match e {
                        End::Fault(_) => "no input was found with which it runs to its end: it uses addresses where nothing is".into(),
                        End::Unknown(pc, w) if vector(w) => format!("{VECTOR} (the instruction {w:08x} at 0x{pc:08x})"),
                        End::Unknown(pc, 0) if pc == a => "it does not put the registers of its caller back".into(),
                        End::Unknown(pc, w) => format!("the instruction {w:08x} at 0x{pc:08x} is not known"),
                        End::Vague => "no input was found with which it calculates with real numbers".into(),
                        End::Private(_) => "it reads what it put away for its caller".into(),
                        _ => "no input was found with which it comes to an end".into(),
                    }).or_default() += 1;
                }
            }
            if endless > 20 && plan.seeds.is_empty() || seed > 200 && Instant::now() > until { break }
        }
        plan.seeds.extend(others.into_iter().take(KEPT.saturating_sub(plan.seeds.len())));
        if plan.seeds.is_empty() { return no(plan, bad.into_iter().max_by_key(|x| x.1).map_or("nothing ran".into(), |x| x.0)) }
        Tried { plan, reached: seen.iter().filter(|x| c.steps.contains_key(x)).count(), all, why: None }
    }
}

// ---- The cards ----

struct Function { name: String, address: u32, c: String }

/// One program of the game with all that is known about it.
struct Whole { functions: Vec<Function>, program: Program, ram: PathBuf, bytes: Arc<Vec<u8>> }

/// Cards of a PSP game that was split into programs can be compared with its machine code.
pub fn is_psp(data: &Value) -> bool { Path::new(text(data, "root")).join("programs.tsv").is_file() }

fn functions(c: &str) -> Vec<Function> {
    re!(PLACE, r"(?m)^// address ([0-9a-f]{8}), \d+ bytes\n");
    re!(NAME, r"(?m)^(?:[^/\s][^\n(]*?\b)?(\w+)\("); // with many arguments the type has a line of its own
    let found: Vec<_> = PLACE.captures_iter(c).map(|m| (m.get(0).unwrap(), u32::from_str_radix(&m[1], 16).unwrap())).collect();
    let ends = found.iter().skip(1).map(|x| x.0.start()).chain([c.len()]);
    found.iter().zip(ends).filter_map(|((m, address), end)| {
        let body = c[m.end()..end].trim();
        Some(Function { name: NAME.captures(body)?[1].into(), address: *address, c: body.into() })
    }).collect()
}

/// What Ghidra says that a function gives back.
fn kind(f: &Function) -> Option<String> {
    let before = f.c[..f.c.find(&format!("{}(", f.name))?].trim_end();
    Some(before.rsplit('\n').next()?.trim().into())
}

static FOUND: Mutex<Vec<(PathBuf, Arc<crate::split::psp::Found>)>> = Mutex::new(vec![]);
static LOADED: Mutex<Vec<((PathBuf, String), Arc<Whole>)>> = Mutex::new(vec![]);

fn whole(data: &Value, wanted: &str) -> Res<Arc<Whole>> { load(&mut LOADED.lock().unwrap_or_else(|e| e.into_inner()), data, wanted) }

/// All programs of the disc. Taking them off it takes a while.
fn found(source: &Path) -> Res<Arc<crate::split::psp::Found>> {
    let mut kept = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = kept.iter().find(|x| x.0 == source) { return Ok(x.1.clone()) }
    let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
    let new = Arc::new(crate::split::psp::programs(source, folder.path())?);
    *kept = vec![(source.into(), new.clone())];
    Ok(new)
}

fn load(kept: &mut Vec<((PathBuf, String), Arc<Whole>)>, data: &Value, wanted: &str) -> Res<Arc<Whole>> {
    let root = PathBuf::from(text(data, "root"));
    let key = (root.clone(), wanted.to_owned());
    if let Some(x) = kept.iter().find(|x| x.0 == key) { return Ok(x.1.clone()) }
    let source = common::resolve(Path::new(text(data, "source"))).map_err(|e| format!("{}: {e}", text(data, "source")))?;
    let found = found(&source)?;
    let one = found.programs.iter().find(|p| p.name == wanted).ok_or_else(|| format!("The program {wanted} is not on this disc any more."))?;
    let mut image = image(&one.data, one.main)?;
    let first = found.programs.iter().find(|p| p.main).map(|p| p.name.as_str());
    let main = match first { Some(name) if one.joined => load(kept, data, name).ok(), _ => None };
    if let Some(m) = &main { image.beside(&m.program.image); }
    let functions = functions(&any_text(&root.join(format!("{wanted}.c")))?);
    let mut starts: BTreeSet<u32> = functions.iter().map(|f| f.address).collect();
    starts.extend(any_text(&root.join("shared.tsv"))?.lines().filter_map(|x| { let mut x = x.split('\t'); (x.next()? == wanted).then(|| u32::from_str_radix(x.next()?, 16).ok())? }));
    let ram = root.join(".programs").join(format!("{wanted}.ram"));
    let said = |e: std::io::Error| format!("{}: {e}", ram.display());
    std::fs::create_dir_all(ram.parent().unwrap()).map_err(said)?;
    if std::fs::read(&ram).ok().as_ref() != Some(&image.ram) { std::fs::write(&ram, &image.ram).map_err(said)?; }
    let types = functions.iter().filter_map(|f| Some((f.address, kind(f)?))).collect();
    let bytes = Arc::new(image.ram.clone());
    let whole = Arc::new(Whole { program: Program::new(image, starts, &types, main.as_ref().map(|m| &m.program)), functions, ram, bytes });
    if kept.len() > 3 && let Some(i) = kept.iter().position(|x| Some(x.0.1.as_str()) != first) { kept.remove(i); } // a program with its memory is large
    kept.push((key, whole.clone()));
    Ok(whole)
}

fn mine<'a>(whole: &'a Whole, c: &Value) -> Vec<&'a Function> {
    let names = strs(c, "defines");
    whole.functions.iter().filter(|f| names.contains(&f.name)).collect()
}

fn program_of(c: &Value) -> String { stem(Path::new(text(c, "file"))) }

pub fn build(data: &Value, c: &Value, project: &Path, kept: &Path) -> Res<Value> {
    let whole = whole(data, &program_of(c))?;
    let mine = mine(&whole, c);
    let tried = compare::each(workers(), mine.len(), |i| whole.program.inputs(mine[i].address, &whole.bytes));
    write(c, project, kept, &whole, &mine, tried)
}

/// One core stays free for the rest of the PC.
fn workers() -> usize { std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(1).max(1)) }

/// The same for many cards at once. All functions of a program share the cores, so that a slow one holds up nobody.
pub fn several(dest: &Path, data: &Value, todo: &[Value], project: &Path, over: &(dyn Fn() -> bool + Sync)) -> Res<IndexMap<String, Value>> {
    let (mut made, dest) = (IndexMap::new(), common::resolve(dest).map_err(|e| format!("{}: {e}", dest.display()))?);
    let mut groups: IndexMap<String, Vec<&Value>> = IndexMap::new();
    for c in todo { groups.entry(program_of(c)).or_default().push(c); }
    for (name, cards) in groups {
        if over() { break }
        let whole = match whole(data, &name) { Ok(x) => x, Err(e) => { eprintln!("{name}: {e}"); continue } }; // on its own a card says what is wrong
        let all: Vec<(&Value, Vec<&Function>)> = cards.iter().map(|c| (*c, mine(&whole, c))).collect();
        let list: Vec<u32> = all.iter().flat_map(|x| x.1.iter().map(|f| f.address)).collect();
        let mut tried = compare::each(workers(), list.len(), |i| (!over()).then(|| whole.program.inputs(list[i], &whole.bytes))).into_iter();
        for (c, mine) in all {
            let Some(own) = tried.by_ref().take(mine.len()).collect::<Option<Vec<_>>>() else { continue }; // the time was up
            let kept = dest.join(DATA).join("compare").join(id(c));
            std::fs::create_dir_all(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;
            match write(c, project, &kept, &whole, &mine, own) {
                Ok(one) => { made.insert(id(c).to_owned(), one); }
                Err(e) => eprintln!("{}: {e}", id(c)),
            }
        }
    }
    Ok(made)
}

fn write(c: &Value, project: &Path, kept: &Path, whole: &Whole, mine: &[&Function], tried: Vec<Tried>) -> Res<Value> {
    let p = &whole.program;
    let mut apart: IndexMap<&str, String> = IndexMap::new();
    let mut good = vec![];
    for (f, t) in mine.iter().zip(tried) {
        match &t.why { Some(why) => { apart.insert(&f.name, why.clone()); } None => good.push((*f, t)) }
    }
    if !good.is_empty() {
        let name = test_name(id(c));
        let near = p.all_takes();
        let plans = Plans { ram: whole.ram.to_string_lossy().replace('\\', "/"), variables: p.image.variables.clone(), takes: near, vectors: p.shared_vectors(), plans: good.iter().map(|x| x.1.plan.clone()).collect() };
        write_plain(&kept.join(format!("{name}.rec")), &plans.text())?;
        write_plain(&kept.join(format!("{name}.rs")), &rust_test(&name, &crate::rom_calls::crate_name(project)?, &module_of(id(c)), p, &good))?;
        write_plain(&kept.join("stub.rs"), &stub(id(c), mine, whole))?;
        let code: serde_json::Map<String, Value> = mine.iter().map(|f| (f.name.clone(), json!([f.address, f.c, "rom"]))).collect();
        write_text(&kept.join("code.json"), &python::dumps(&code.into()))?;
        let (mut written, mut why) = (serde_json::Map::new(), serde_json::Map::new());
        for f in mine {
            match p.draft(f.address) { Ok(x) => written.insert(f.name.clone(), x.into()), Err(e) => why.insert(f.name.clone(), e.into()) };
        }
        write_text(&kept.join("drafts.json"), &python::indented(&json!({"written": written, "why": why}), 1, true))?;
    }
    let percent = |t: &Tried| 100 * t.reached / t.all.max(1);
    let low: IndexMap<&str, usize> = good.iter().filter(|x| percent(&x.1) < 90).map(|x| (x.0.name.as_str(), percent(&x.1))).collect();
    let coverage = (!good.is_empty()).then(|| 100 * good.iter().map(|x| x.1.reached).sum::<usize>() / good.iter().map(|x| x.1.all).sum::<usize>().max(1));
    let compared: Vec<&str> = good.iter().map(|x| x.0.name.as_str()).collect();
    Ok(json!({"compared": compared, "not_compared": apart, "must": {}, "exports": compared.iter().map(|n| (*n, *n)).collect::<IndexMap<_, _>>(), "kit": compare::KIT, "ask": compare::ASK, "rom": true,
        "timing": crate::rom_calls::TIMING, "addresses": good.iter().map(|x| x.0.address).collect::<Vec<_>>(), "coverage": coverage, "low": low}))
}

fn rust_test(name: &str, krate: &str, module: &str, p: &Program, good: &[(&Function, Tried)]) -> String {
    let mut out = format!("// Compares the ports of this card with the machine code of the PSP program. Written by the pipeline, do not change it.\n#![allow(non_snake_case)]\nuse ::{krate}::{{psp::*, {module} as this_card}};\n\nfn check(address: u32) -> Check {{\n    Check::new(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/original/{name}.rec\"), address)\n}}\n");
    for (f, t) in good {
        let n = p.takes(f.address);
        let given: String = (0..n.0).map(|i| format!(", a[{i}]")).chain((0..n.1).map(|i| format!(", f[{i}]"))).collect();
        let call = format!("this_card::{}(m{given})", f.name);
        let answer = match p.signature(f.address).1 {
            "" => format!("{{ {call}; Answer::default() }}"),
            " -> u32" => format!("Answer {{ v0: {call}, ..Answer::default() }}"),
            " -> u64" => format!("{{ let x = {call}; Answer {{ v0: x as u32, v1: (x >> 32) as u32, f0: 0 }} }}"),
            " -> f32" => format!("Answer {{ f0: {call}.to_bits(), ..Answer::default() }}"),
            _ => call,
        };
        out += &format!("\n/// {} sets of inputs reach {} of its {} steps.\n#[test]\nfn {}() {{\n    check(0x{:08x}).run(\"{}\", |m, a, f| {answer});\n}}\n", t.plan.seeds.len(), t.reached, t.all, f.name, f.address, f.name);
    }
    out
}

fn stub(cid: &str, mine: &[&Function], whole: &Whole) -> String {
    re!(WORD, r"\b\w+_([0-9a-f]{8})\b");
    let p = &whole.program;
    let head = |a: u32| { let (given, gives) = p.signature(a); (given.join(", "), gives) };
    let mut rows = vec![format!("//! {cid}: ported from the PSP program {}. Fill in the functions, nothing else. The guide is in GUIDE.md.", stem(&whole.ram)),
        "#![allow(non_snake_case, unused, clippy::all)]".into(), "use crate::psp::*;".into(), "// Other functions, called by their address:".into()];
    let called: IndexSet<u32> = mine.iter().flat_map(|f| WORD.captures_iter(&f.c).filter_map(|m| u32::from_str_radix(&m[1], 16).ok()).filter(|a| *a != f.address)).filter(|a| p.knows(*a)).collect();
    for a in called {
        let (n, (_, gives)) = (p.takes(a), head(a));
        let list = |from: u32, n: u8| (0..n as u32).map(|i| name(from + i)).collect::<Vec<_>>().join(", ");
        let floats = (0..n.1).map(|i| format!("f{}", 12 + i)).collect::<Vec<_>>().join(", ");
        rows.push(format!("//   FUN_{a:08x}: m.call(0x{a:08x}, &[{}], &[{floats}]){}", list(4, n.0), match gives { "" => "", " -> u32" => ".v0", " -> u64" => ".long()", " -> f32" => ".float()", _ => "  gives v0, v1 and float()" }));
    }
    for f in mine {
        let (given, gives) = head(f.address);
        rows.extend([String::new(), format!("// address {:08x}", f.address)]);
        rows.extend(f.c.lines().map(|x| if x.is_empty() { "//".into() } else { format!("// {x}") }));
        rows.extend([format!("pub fn {}(m: &mut Psp{}{given}){gives} {{", f.name, if given.is_empty() { "" } else { ", " }), format!("    todo!(\"port {}\")", f.name), "}".into()]);
    }
    rows.join("\n") + "\n"
}

/// The console and the guide for the Rust project.
pub fn shared_files(project: &Path) -> Res<()> {
    let guide = &SYSTEM[SYSTEM.find("How the Rust project works:").unwrap()..SYSTEM.find("\nRules for the answer:").unwrap()];
    let console = any_text(&packed::folder(&common::root()?)?.join("rom_files").join("psp.rs"))?;
    for (file, text) in [("psp.rs", console), ("GUIDE.md", format!("# How to port a function of a PSP program\n\n{guide}\n"))] {
        let file = project.join("src").join(file);
        if any_text(&file).ok().as_ref() != Some(&text) { write_plain(&file, &text)?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u32 = RAM + 0x1000;
    const BACK: u32 = 0x03E0_0008; // jr ra

    fn i(op: u32, s: u32, t: u32, low: i32) -> u32 { op << 26 | s << 21 | t << 16 | low as u32 & 0xFFFF }

    fn program(code: &[u32], starts: &[u32], types: &[(u32, &str)]) -> Program {
        let mut ram = vec![0; 0x1000];
        ram.extend(code.iter().flat_map(|w| w.to_le_bytes()));
        let at = |n: u32| START + n * 4;
        Program::new(Image { ram, start: START, variables: vec![] }, starts.iter().map(|n| at(*n)).collect(), &types.iter().map(|x| (at(x.0), x.1.to_owned())).collect(), None)
    }

    fn tried(p: &Program, n: u32) -> Tried { p.inputs(START + n * 4, &Arc::new(p.image.ram.clone())) }

    #[test]
    fn what_a_function_keeps_for_its_caller_is_no_input() {
        let (room, keep, load, free) = (i(9, 29, 29, -16), i(43, 29, 16, 8), i(35, 29, 16, 8), i(9, 29, 29, 16));
        let p = program(&[room, keep, load, BACK, free, room, keep, i(35, 29, 2, 8), load, BACK, free], &[0, 5], &[(5, "int")]);
        assert_eq!((tried(&p, 0).why, tried(&p, 5).why.as_deref()), (None, Some("it reads what it put away for its caller")));
    }

    #[test]
    fn what_it_keeps_for_its_caller_is_nothing_that_it_hands_on() {
        // It gives the place where s0 is to another function, and a place where it wrote a number itself.
        let p = program(&[i(9, 29, 29, -16), i(43, 29, 16, 8), i(43, 29, 31, 12), i(43, 29, 0, 4), i(9, 29, 5, 4), 3 << 26 | (START + 48) >> 2, i(9, 29, 4, 8), i(35, 29, 31, 12), i(35, 29, 16, 8), BACK, i(9, 29, 29, 16), 0, BACK, 0], &[0, 12], &[]);
        let base = Arc::new(Base { ram: Arc::new(p.image.ram.clone()), ..Base::default() });
        let left = machine::original(&base, START, (0, 0), (false, false, false, 0), 0, &|_| false, &mut |_| {}).unwrap();
        let first: Vec<_> = left.calls[0].stack.iter().map(|x| x[0]).collect();
        assert_eq!(first, [None, Some(0)]);
    }

    #[test]
    fn inputs_that_are_not_numbers_are_left_out() {
        // f12 / f12 is no number for 0. All other inputs stay.
        let p = program(&[BACK, 17 << 26 | 16 << 21 | 12 << 16 | 12 << 11 | 3], &[0], &[(0, "float")]);
        let base = Arc::new(Base { ram: Arc::new(p.image.ram.clone()), ..Base::default() });
        let t = tried(&p, 0);
        assert!(t.why.is_none() && t.plan.seeds.iter().all(|s| machine::arguments(&base, *s).1[0] << 1 != 0));
    }

    #[test]
    fn a_table_is_as_long_as_the_check_of_its_own_number_says() {
        // A check of another number stands closer. The table has three places, and behind it stands that of the next function.
        let table = START + 20 * 4;
        let start = |check: u32| [check, i(11, 5, 3, 2), 4 << 16 | 3 << 11 | 2 << 6, i(15, 0, 2, (table >> 16) as i32), i(9, 2, 2, table as i32), 2 << 21 | 3 << 16 | 3 << 11 | 33, i(35, 3, 3, 0), 3 << 21 | 8, 0, BACK, i(9, 0, 2, 1), BACK, i(9, 0, 2, 2), BACK, i(9, 0, 2, 3), 0, BACK, 0, 0, 0,
            START + 36, START + 44, START + 52, START + 64];
        for check in [i(11, 4, 2, 3), 0] {
            let p = program(&start(check), &[0, 16], &[(0, "int")]);
            assert_eq!(p.code[&START].steps[&(START + 28)].next, [START + 36, START + 44, START + 52], "{check:x}");
            // The fourth place is code too, but only of another function.
            let t = tried(&p, 0);
            let place = |s: &u64| machine::arguments(&Base { numbers: t.plan.numbers.clone(), ..Base::default() }, *s).0[0] << 2; // as the original counts: it can wrap
            assert!(t.why.is_none() && t.plan.seeds.iter().all(|s| place(s) < 12), "{check:x}");
        }
    }

    #[test]
    fn a_type_on_its_own_line_is_found() {
        let all = functions("// address 08804000, 8 bytes\n/* WARNING: something (ram,0x08804004) */\n\nundefined8\nFUN_08804000(int param_1,\n            int param_2)\n\n{\n}\n// address 08804008, 8 bytes\nfloat FUN_08804008(void)\n\n{\n}\n");
        assert_eq!(all.iter().map(|f| (f.name.as_str(), kind(f).unwrap())).collect::<Vec<_>>(), [("FUN_08804000", "undefined8".into()), ("FUN_08804008", "float".into())]);
    }

    #[test]
    fn the_data_of_the_thread_can_be_read() {
        let p = program(&[BACK, i(35, 26, 2, 4)], &[0], &[(0, "int")]);
        assert_eq!(tried(&p, 0).why, None);
        assert!(p.draft(START).unwrap().contains("let mut k0 = m.k0;"));
    }

    #[test]
    fn all_parts_of_an_answer_exist() {
        // The second one uses v0 and f0 of the first, which sets only v0.
        let keep = [i(9, 29, 29, -16), i(43, 29, 31, 0), 3 << 26 | START >> 2, 0, i(43, 0, 2, 0x100), i(57, 0, 0, 0x104), i(35, 29, 31, 0), BACK, i(9, 29, 29, 16)];
        let p = program(&[&[BACK, i(9, 0, 2, 5)], &keep[..]].concat(), &[0, 2], &[]);
        assert_eq!(p.signature(START).1, " -> Answer");
        let draft = p.draft(START).unwrap();
        assert!(["let mut v0", "let v1: u32 = LEFT;", "f0 = fl(LEFT);"].iter().all(|x| draft.contains(x)), "{draft}");
    }

    #[test]
    fn unknown_vector_instructions_are_named() {
        // 0x6e000000 does not exist. The second one gets there only for some inputs.
        let p = program(&[0x6E00_0000, BACK, 0, i(4, 4, 0, 2), 0, 0x6E00_0000, BACK, 0], &[0, 3], &[]);
        assert!([tried(&p, 0).why.unwrap(), tried(&p, 3).why.unwrap(), p.draft(START).unwrap_err()].iter().all(|x| x.starts_with(VECTOR) && x.contains("6e000000")));
    }

    #[test]
    fn registers_of_the_vector_processor_between_functions_count() {
        // The first loads C000 and calls the second, which adds it to itself and leaves the sum in C010. The first stores that.
        let quad = |op: u32, r: u32, low: i32| op << 26 | 4 << 21 | r << 16 | low as u32 & 0xFFFF;
        let p = program(&[i(9, 29, 29, -16), i(43, 29, 31, 0), i(43, 29, 16, 4), quad(54, 0, 0), 3 << 26 | (START + 48) >> 2, 4 << 21 | 16 << 11 | 37, 0xFA01_0010, i(35, 29, 31, 0), i(35, 29, 16, 4), BACK, i(9, 29, 29, 16), 0,
            BACK, 24 << 26 | 0x8080 | 1], &[0, 12], &[]);
        let (c0, c1) = (1 | 1 << 32 | 1 << 64 | 1 << 96, 2 | 2 << 32 | 2 << 64 | 2 << 96u32);
        assert_eq!((p.vectors[&START], p.vectors[&(START + 48)]), ((0, c0 | c1, 0), (c0, c1, c1)));
        let base = Arc::new(Base { ram: Arc::new(p.image.ram.clone()), vectors: p.shared_vectors(), ..Base::default() });
        let left = machine::original(&base, START, (1, 0), p.what(START), tried(&p, 0).plan.seeds[0], &|_| false, &mut |_| {}).unwrap();
        assert_eq!((left.calls[0].v.len(), left.vectors.len()), (4, 0));
        assert!(p.draft(START).unwrap().contains("m.sv_q(C(010), s0.wrapping_add(0x10));"), "{}", p.draft(START).unwrap());
        assert!(p.draft(START + 48).unwrap().contains("m.v.vadd(4, C(010), C(000), C(000));"));
    }

    /// A program for address 0 with one part for code and one for data, and its list of addresses.
    fn module(code: &[u32], list: &[(u32, u32)]) -> Vec<u8> {
        let words = |x: &[u32]| x.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
        let (size, rows) = (code.len() as u32 * 4, words(&list.iter().flat_map(|r| [r.0, r.1]).collect::<Vec<_>>()));
        let mut elf = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\xA0\xFF\x08\0".to_vec();
        elf.extend(words(&[1, 0, 52, 116, 0, 52 | 32 << 16, 2 | 40 << 16, 2]));
        elf.extend(words(&[1, 0x100, 0, 0, size, size, 5, 16, 1, 0x100 + size, 0x9000, 0, 0, 64, 6, 16]));
        elf.extend(words(&[0, 1, 6, 0, 0x100, size, 0, 0, 0, 0, 0, 0x7000_00A0, 0, 0, 0x100 + size, rows.len() as u32, 0, 0, 0, 0]));
        elf.resize(0x100, 0);
        [elf, words(code), rows].concat()
    }

    #[test]
    fn a_module_gets_the_addresses_of_the_main_program_from_the_list_beside_it() {
        use std::io::Write;
        let main = module(&[BACK, 0], &[]);
        // Calls itself, the main program's function 4, and reads its variable 8010.
        let code = [3 << 26 | 2, 0, 3 << 26 | 1, 0, i(15, 0, 2, 1), i(35, 2, 2, -0x7FF0), BACK, 0];
        let own = module(&code, &[(0, 4)]);
        let list: Vec<u8> = [(8u32, 4u32), (16, 5 | 1 << 16), (20, 6 | 1 << 16)].iter().flat_map(|r| [r.0.to_le_bytes(), r.1.to_le_bytes()].concat()).collect();
        let pack = |x: &[u8]| { let mut z = flate2::write::ZlibEncoder::new(vec![1, 2, 3, 4], Default::default()); z.write_all(&[&[7; 100][..], x, &[9; 5]].concat()).unwrap(); z.finish().unwrap() };
        for file in [list.clone(), pack(&list)] {
            let mut data = own.clone();
            assert!(join(&mut data, &main, &mut [vec![5; 50], file].into_iter()));
            let p = image(&data, false).unwrap();
            // 0x08804000 + 4, and 0x08804000 + 0x9000 + 0x8010
            assert_eq!([0, 8, 16, 20].map(|n| p.word(0x0900_0000 + n).unwrap()), [3 << 26 | 0x0900_0008 >> 2, 3 << 26 | 0x0880_4004 >> 2, i(15, 0, 2, 0x0881), i(35, 2, 2, 0x5010)]);
        }
        // A list that leaves a call out is another one. Without a list nothing changes.
        let mut data = own.clone();
        assert!(!join(&mut data, &main, &mut [list[8..].to_vec()].into_iter()) && !join(&mut data, &main, &mut std::iter::empty()) && data == own);
    }

    #[test]
    fn an_argument_that_is_only_handed_on_counts() {
        // j to the second, which reads a1: the first reads it too.
        let p = program(&[2 << 26 | (START + 8) >> 2, 0, BACK, i(35, 5, 2, 0)], &[0, 2], &[(0, "int"), (2, "int")]);
        assert_eq!((p.takes(START), p.takes(START + 8)), ((2, 0), (2, 0)));
    }
}
