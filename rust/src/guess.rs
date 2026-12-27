//! What each piece of the data of a ROM is: from what the emulator saw, and for the rest from what is known of others.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};

use crate::bytes::{halves, u16_at, u32_at};
use crate::chance::{Chance, Count, sum, sum_and};
use crate::rom_calls::Functions;
use crate::rom_data::{All, COPIED, HARDWARE, KINDS, Kinds, Rom, Seen, ends, nibbles, place, ranges, rows, screen};
use crate::source::re;

const SEEN: &str = "seen in the running game";

// ---- What the bytes look like ----

fn letters(all: impl Iterator<Item = u32>) -> usize {
    all.filter(|x| *x == 32 || char::from_u32(*x).is_some_and(char::is_alphabetic)).count()
}

fn shown(c: u8) -> bool {
    (32..127).contains(&c) || matches!(c, 9 | 10 | 11 | 13)
}

fn bare(b: &[u8]) -> &[u8] {
    &b[..b.iter().rposition(|c| *c != 0).map_or(0, |i| i + 1)]
}

/// Whether each letter has two bytes.
fn wide(b: &[u8]) -> bool {
    !b.iter().take(20).skip(1).step_by(2).any(|c| *c != 0)
}

pub fn text(b: &[u8]) -> bool {
    if b.len() >= 10 && wide(b) && b.iter().take(20).step_by(2).any(|c| *c != 0) {
        let c: Vec<u32> = halves(b).into_iter().map(u32::from).filter(|x| *x >= 32).collect(); // small numbers between the letters: colours and pauses
        let n = c.len() as f64;
        return c.len() >= 4 && c.len() * 5 >= b.iter().step_by(2).filter(|x| **x != 0).count() * 4 && c.iter().filter(|x| **x < 0x180).count() as f64 >= n * 0.97 && letters(c.iter().copied()) as f64 >= n * 0.6;
    }
    let b = bare(b);
    let n = b.len() as f64;
    b.len() >= 4 && b.iter().filter(|c| **c == 0 || shown(**c)).count() as f64 >= n * 0.97 && letters(b.iter().map(|c| *c as u32)) as f64 >= n * 0.6
}

/// Text in a packed block. Small pictures can have numbers that are letters too, but no words with spaces between them.
pub fn story(b: &[u8]) -> bool {
    if b.len() < 32 || !text(b) {
        return false;
    }
    let c: Vec<u16> = if wide(b) { halves(b) } else { b.iter().map(|x| *x as u16).collect() };
    let (n, spaces) = (c.len() as f64, c.iter().filter(|x| **x == 32).count() as f64);
    c.iter().collect::<HashSet<_>>().len() >= if b.len() >= 64 { 16 } else { 12 } && n * 0.06 <= spaces && spaces <= n * 0.35
}

/// A line of speech behind a short head, such as its number and who speaks: from there on it can all be read, up to the zero at the end.
fn line(b: &[u8]) -> bool {
    [4, 8, 12, 16].into_iter().any(|head| {
        let line = bare(b.get(head..).unwrap_or(&[]));
        line.len() >= 10 && b.len() > head + line.len() && line.contains(&32) && line.iter().all(|c| shown(*c)) && text(line)
    })
}

/// The size of a FLIC file, or 0. Its frames say how long they are, and lead exactly to its end.
pub fn animation(b: &[u8]) -> usize {
    if b.len() < 134 || b[5] != 0xAF || ![0x11, 0x12].contains(&b[4]) {
        return 0;
    }
    let number = |at| u16_at(b, at).unwrap_or(0) as usize;
    let (size, frames) = (u32_at(b, 0).unwrap_or(0) as usize, number(6));
    let (mut at, mut n) = (128, 0);
    while at + 6 <= size && size <= b.len() && number(8) != 0 && number(10) != 0 && b[at + 4..at + 6] == [0xFA, 0xF1] {
        let step = u32_at(b, at).unwrap_or(0) as usize;
        if step < 6 {
            break;
        }
        at += step;
        n += 1;
    }
    if at == size && n > 0 && (n == frames || n == frames + 1) { size } else { 0 } // one more leads back to the first
}

fn different(b: impl Iterator<Item = u8>) -> usize {
    let mut seen = [false; 256];
    b.for_each(|x| seen[x as usize] = true);
    seen.iter().filter(|x| **x).count()
}

/// Numbers that differ between pictures, maps and the like. The last two are whole.
fn likeness(b: &[u8]) -> [f64; 13] {
    let (size, b) = (b.len(), &b[..b.len().min(4096)]);
    let (n, c) = (b.len() as f64, Count::of(b.iter().copied()));
    let same = |d: usize| (2 * b.iter().zip(b.get(d..).unwrap_or(&[])).filter(|(x, y)| x == y).count()) as f64 / b.len().saturating_sub(d).max(1) as f64;
    let part = |f: &dyn Fn(u8) -> bool| 2.0 * c.0.iter().filter(|x| f(*x.0)).map(|x| x.1).sum::<f64>() / n;
    [(size as f64).log2() / 4.0, 2.0 * c.get(0) / n, -sum(c.0.values().map(|v| v / n * (v / n).log2())) / 3.0, same(1), same(2), same(4), same(8), same(32), part(&|x| x >> 4 == x & 15), part(&|x| x < 32),
        (different(b.iter().skip(1).step_by(2).copied()).max(1) as f64).log2() / 4.0, (size % 64 == 0) as u8 as f64, (size % 32 == 0) as u8 as f64]
}

/// Sound that was recorded: each number is close to the one before it.
fn wave(b: &[u8]) -> bool {
    let s: Vec<i64> = b.iter().take(8192).map(|x| *x as i8 as i64).collect();
    let mean = s.iter().sum::<i64>() as f64 / s.len() as f64;
    let s: Vec<f64> = s.into_iter().map(|x| x as f64 - mean).collect();
    let all = 0.75 * sum(s.iter().map(|x| x * x));
    s.len() >= 512 && sum(s.iter().zip(&s[1..]).map(|(x, y)| x * y)) > all && all > 0.0
}

/// A map: 16 bits for each place, and the upper half changes much less than the lower one. None: nearly empty, which shows nothing.
fn calm(b: &[u8]) -> Option<bool> {
    let b = &b[..b.len().min(0x2000)];
    let many = |from: usize| {
        let c = Count::of(b.iter().skip(from).step_by(2).copied());
        let n = (b.len() / 2) as f64;
        -sum(c.0.values().map(|v| v / n * (v / n).log2()))
    };
    if b.len() % 2 == 1 {
        return None;
    }
    let low = many(0);
    if low < 0.5 { None } else { Some(many(1) < 0.6 * low) }
}

/// An address in the working memory. Dots of colours 2 and 3 can look like one, but they repeat.
fn memory(x: u32) -> bool {
    ((0x0200_0000..0x0204_0000).contains(&x) || (0x0300_0000..0x0300_8000).contains(&x)) && x.is_multiple_of(4) && different(x.to_le_bytes().into_iter()) >= 3
}

/// One byte for each dot: the bytes at even and odd places are the same colours. In a map every second byte is of another sort.
fn bitmap(b: &[u8]) -> bool {
    let mut c = [[0usize; 256]; 2];
    b.iter().enumerate().for_each(|(i, x)| c[i % 2][*x as usize] += 1);
    different(b.iter().copied()) >= 4 && (0..256).map(|i| c[0][i].min(c[1][i])).sum::<usize>() * 4 >= b.len()
}

/// A picture: put together from tiles, what is not background goes on in the line below more often than by chance.
fn drawn(b: &[u8]) -> bool {
    let b = &b[..b.len().min(0x2000)];
    b.len() >= 256 && b.len().is_multiple_of(32) && [true, false].into_iter().any(|deep| {
        let a = if deep { b.to_vec() } else { nibbles(b) };
        let count = Count::of(a.iter().copied());
        let back = count.first().unwrap().0;
        let ink: Vec<usize> = (0..a.len() - 8).filter(|i| i % 64 < 56 && a[*i] != back).collect();
        ink.len() >= 32 && a.len() % 64 == 0 && ink.iter().filter(|i| a[**i] == a[**i + 8]).count() as f64 - ink.iter().map(|i| count.get(a[*i])).sum::<f64>() / a.len() as f64 >= 0.17 * ink.len() as f64
    })
}

// ---- Who reads it ----

type Readers = HashMap<u32, Count<u32>>;

/// For each piece, how many bytes of it each function read.
fn readers(seen: &[Seen], pieces: &[u32], ends: &HashMap<u32, u32>, packed: &All, known: &Functions) -> Readers {
    let mut spans: Vec<(u32, u32, u32)> = known.values().flat_map(|f| ranges(&f.ranges).unwrap_or_default().into_iter().map(|(a, b)| (a, b + 9, f.address as u32))).collect(); // the processor is up to 8 bytes ahead
    spans.sort();
    let low: Vec<u32> = spans.iter().map(|x| x.0).collect();
    let owner = |pc: u32| place(&low, pc).map(|k| spans[k]).filter(|x| pc < x.1).map(|x| x.2);
    let mut out = Readers::new();
    for x in seen {
        if let Some(p) = place(pieces, x.first).map(|i| pieces[i]).filter(|p| !packed.contains_key(p) && x.first < ends[p]) {
            for f in x.who.iter().filter_map(|pc| owner(*pc)).collect::<BTreeSet<_>>() {
                out.entry(p).or_default().add(f, (x.end - x.first) as f64);
            }
        }
    }
    out
}

/// The functions of the sound program: what mixes the samples, and what only works with that. One of them reads the notes, which never reach the speaker themselves.
fn sound_code(kind: impl Fn(u32) -> Option<&'static str>, reads: &Readers, known: &Functions) -> HashSet<u32> {
    re!(NAME, r"\bFUN_\w+");
    let names: HashMap<&str, u32> = known.values().map(|f| (f.name.as_str(), f.address as u32)).collect();
    let calls: Vec<(u32, HashSet<u32>)> = known.values().map(|f| (f.address as u32, NAME.find_iter(&f.c).filter_map(|m| names.get(m.as_str()).copied()).filter(|a| *a != f.address as u32).collect())).collect();
    let mut callers: HashMap<u32, HashSet<u32>> = HashMap::new();
    calls.iter().for_each(|(a, x)| x.iter().for_each(|b| { callers.entry(*b).or_default().insert(*a); }));
    let mut by: HashMap<u32, Count<Option<&str>>> = HashMap::new();
    for (p, c) in reads {
        c.0.iter().for_each(|(f, n)| by.entry(*f).or_default().add(kind(*p), *n));
    }
    let mut out: HashSet<u32> = by.into_iter().filter(|(_, c)| c.get(Some("sound")) > 256.0 && c.get(Some("sound")) * 2.0 > c.total()).map(|x| x.0).collect();
    for _ in 0..6 {
        let mut more = out.clone();
        more.extend(calls.iter().filter(|(_, x)| { let n = x.intersection(&out).count(); n > 0 && n * 3 >= x.len() }).map(|x| x.0));
        let up: Vec<u32> = callers.iter().filter(|(_, x)| x.is_subset(&more)).map(|x| *x.0).collect();
        more.extend(up);
        if more.len() == out.len() {
            break;
        }
        out = more;
    }
    out
}

/// How often one byte follows another in some data. Scripts, notes and records each have their own habits.
struct Habit { one: [f64; 256], two: Vec<u32>, all: f64, after: [f64; 256], kinds: [f64; 256] }

impl Habit {
    fn of(parts: &[Vec<u8>]) -> Habit {
        let mut h = Habit { one: [0.0; 256], two: vec![0; 65536], all: 0.0, after: [0.0; 256], kinds: [0.0; 256] };
        for b in parts {
            b.iter().for_each(|x| h.one[*x as usize] += 1.0);
            for w in b.windows(2) {
                let (x, two) = (w[0] as usize, &mut h.two[(w[0] as usize) << 8 | w[1] as usize]);
                h.kinds[x] += (*two == 0) as u8 as f64; // how many different bytes follow each byte
                *two += 1;
                h.after[x] += 1.0;
            }
            h.all += b.len() as f64;
        }
        h
    }

    /// What a byte of this costs for one who knows the habit: 8 when it tells nothing.
    fn bits(&self, b: &[u8]) -> f64 {
        let mut cost = 0.0;
        for w in b.windows(2) {
            let (x, y) = (w[0] as usize, w[1] as usize);
            let p = (self.one[y] + 4.0 / 256.0) / (self.all + 4.0);
            let q = if self.after[x] != 0.0 { (self.two[x << 8 | y] as f64 + self.kinds[x] * p) / (self.after[x] + self.kinds[x]) } else { p };
            cost -= (0.95 * q + 0.05 / 256.0).log2(); // what was never seen can still come
        }
        cost / b.len().saturating_sub(1).max(1) as f64
    }
}

type Kind = &'static str;
type Found = HashMap<u32, Kind>;

/// What nobody saw in use, from what is known of others. Every rule only fills in what is still open, and says why. "values" are what the program calculates with.
struct Guess<'a> {
    r: &'a Rom,
    pieces: Vec<u32>,
    packed: &'a All,
    ends: &'a HashMap<u32, u32>,
    out: Kinds,
    /// Where the address of each piece stands.
    at: HashMap<u32, Vec<usize>>,
    /// Which words are the address of a piece.
    is: Vec<bool>,
    /// What was seen in use, in order.
    sure: Vec<u32>,
}

fn open(k: Option<Kind>) -> bool {
    matches!(k, None | Some("unknown" | "table"))
}

impl<'a> Guess<'a> {
    fn new(r: &'a Rom, pieces: &[u32], packed: &'a All, ends: &'a HashMap<u32, u32>, out: Kinds) -> Guess<'a> {
        let (every, mut at): (HashSet<u32>, HashMap<u32, Vec<usize>>) = (pieces.iter().copied().collect(), HashMap::new());
        r.words.iter().enumerate().filter(|x| every.contains(x.1)).for_each(|(i, x)| at.entry(*x).or_default().push(i));
        Guess { r, pieces: pieces.iter().copied().filter(|p| *p >= r.behind).collect(), packed, ends, out, at, is: r.words.iter().map(|x| every.contains(x)).collect(), sure: vec![] }
    }

    fn kind(&self, p: u32) -> Option<Kind> {
        self.out.get(&p).map(|x| x.0)
    }

    fn unknown(&self, p: u32) -> bool {
        self.kind(p) == Some("unknown")
    }

    /// The first places where the address of this piece stands.
    fn places(&self, p: u32) -> &[usize] {
        self.at.get(&p).map_or(&[], |x| &x[..x.len().min(12)])
    }

    fn data(&self, p: u32) -> &[u8] {
        self.packed.get(&p).map_or(&[], |x| &x.data)
    }

    fn sure(&self, p: u32) -> bool {
        self.sure.binary_search(&p).is_ok()
    }

    /// The number at this distance.
    fn word(&self, i: usize, d: i64) -> Option<u32> {
        self.r.words.get(usize::try_from(i as i64 + d).ok()?).copied()
    }

    /// The address of a piece at this distance.
    fn piece(&self, i: usize, d: i64) -> Option<u32> {
        let j = usize::try_from(i as i64 + d).ok()?;
        self.is.get(j).filter(|x| **x).map(|_| self.r.words[j])
    }

    /// Where the data begins.
    fn first(&self) -> u32 {
        self.pieces.first().copied().unwrap_or(u32::MAX)
    }

    /// Sound lies together: the nearest pieces on both sides that were seen in use are sound too.
    fn among(&self, p: u32, any: bool) -> bool {
        let i = self.sure.partition_point(|x| *x < p);
        let near = &self.sure[i.saturating_sub(1)..(i + 1).min(self.sure.len())];
        let sound = |q: &u32| self.kind(*q) == Some("sound");
        if !near.is_empty() && if any { near.iter().any(sound) } else { near.iter().all(sound) } {
            return true;
        }
        let from: Vec<u32> = self.places(p).iter().filter_map(|i| place(&self.pieces, self.r.address(*i))).map(|i| self.pieces[i]).collect(); // at the edge of the sound: only sound leads there
        !from.is_empty() && from.iter().all(sound)
    }

    fn put(&mut self, found: Found, why: Kind, any: bool) -> usize {
        let good: Vec<(u32, Kind)> = found.into_iter().filter(|(p, k)| *k != "text" && self.fits(*p, k) && (*k != "sound" || self.among(*p, any))).collect(); // text shows by itself, not by its place
        let n = good.len();
        self.out.extend(good.into_iter().map(|(p, k)| (p, (k, why))));
        n
    }

    /// Pictures are whole tiles, and maps have two bytes for each place. Animations and pictures in rows show by themselves, never by their place.
    fn fits(&self, p: u32, kind: &str) -> bool {
        let size = self.data(p).len();
        match kind {
            "bitmap" | "animation" => false,
            "tiles" | "sprites" => size.is_multiple_of(32),
            "maps" | "colours" | "positions" => size.is_multiple_of(2),
            _ => true,
        }
    }

    /// Many pieces of the same size, end to end: what the game did with some of them, it does with all. That says more than their looks.
    fn grids(&mut self) {
        let raw: BTreeSet<u32> = self.pieces.iter().copied().filter(|p| !self.packed.contains_key(p)).collect();
        let was = |g: &Self, p: u32| g.out.get(&p).is_some_and(|x| x.1 == SEEN);
        let mut found = Found::new();
        for (first, end, _) in rows(&raw) {
            let row = &self.pieces[self.pieces.partition_point(|p| *p < first)..self.pieces.partition_point(|p| *p < end)];
            let seen = Count::of(row.iter().filter(|p| was(self, **p)).map(|p| self.out[p].0));
            if seen.total() >= 2.0 && seen.0.len() == 1 {
                let kind = seen.first().unwrap().0;
                found.extend(row.iter().filter(|p| !was(self, **p)).map(|p| (*p, kind)));
            }
        }
        self.out.extend(found.into_iter().map(|(p, k)| (p, (k, "lies in a row of equal pieces, of which some were seen"))));
    }

    /// Pictures of 256 colours that the BIOS unpacks: a dot is like the one below it in its tile, much more than in any other order.
    fn tiled(&mut self) {
        let fine = |b: &[u8]| {
            let other = |step: usize| {
                let n: Vec<bool> = (0..b.len() - 256).step_by(3).filter(|i| step != 8 || i % 64 < 56).map(|i| b[i] != b[i + step]).collect();
                n.iter().filter(|x| **x).count() as f64 / n.len() as f64
            };
            other(8) <= 0.8 && other(8) < 0.9 * [120, 128, 160, 240].map(other).into_iter().fold(f64::INFINITY, f64::min)
        };
        let found = self.packed.iter().filter(|(p, x)| self.kind(**p).is_none() && x.format == Some("bios") && x.data.len() >= 1024 && x.data.len() % 64 == 0 && different(x.data.iter().copied()) >= 16 && fine(&x.data)).map(|x| (*x.0, "tiles")).collect();
        self.put(found, "a dot is like the one below it, as in tiles", false);
    }

    /// The parts of a song lie end to end, and the song names them in that order.
    fn tracks(&mut self) {
        let next = |p: u32, i: usize| self.word(i, -1).is_some_and(|q| self.kind(q) == Some("sound") && self.ends.get(&q) == Some(&p)) && self.word(i, 1) == Some(self.ends[&p]);
        let found = self.pieces.iter().copied().filter(|p| self.unknown(*p) && !self.packed.contains_key(p) && self.places(*p).iter().any(|i| next(*p, *i))).map(|p| (p, "sound")).collect();
        self.put(found, "is the next part of a sound", true);
    }

    /// What the record around an address says about it: numbers that fit exactly are no chance. Goes before everything that is only a guess.
    fn described(&mut self) {
        if self.pieces.is_empty() {
            return;
        }
        let mut found = Kinds::new();
        let words = &self.r.words;
        let starts: HashSet<u32> = self.pieces.iter().copied().chain([self.r.end]).collect();
        let all_in = |a: u32, b: u32| self.pieces[self.pieces.partition_point(|p| *p < a)..self.pieces.partition_point(|p| *p < b)].iter().copied();
        let raw = || self.pieces.iter().copied().filter(|p| !self.packed.contains_key(p)).flat_map(|p| self.places(p).iter().map(move |i| (p, *i)));
        // Recorded sound: how long it is and how many times a second it changes, in one number. In a table of them the next one begins where this one ends.
        for d in 1..4 {
            let row: Vec<(usize, u32, u32)> = raw().filter_map(|(p, i)| {
                let x = self.word(i, d)?;
                let end = p + (x & 0xFFFF);
                ((4000..=48000).contains(&(x >> 16)) && x & 0xFFFF >= 64 && starts.contains(&end)).then_some((i, p, end))
            }).collect();
            let at: HashSet<i64> = row.iter().map(|x| x.0 as i64).collect();
            for (i, a, b) in row {
                let is = |d: i64| at.contains(&(i as i64 + d));
                if (2..9).any(|s| is(s) && is(2 * s) || is(-s) && is(s) || is(-s) && is(-2 * s)) {
                    found.extend(all_in(a, b).map(|p| (p, ("sound", "its table says how long it is and how fast it plays"))));
                }
            }
        }
        // A picture of an object: the middle, width and height in one byte each, then what the console wants to know. Both name the same size.
        let shape = |x: u32| Some(match x { 0 => (8, 8), 4 => (16, 16), 8 => (32, 32), 12 => (64, 64), 1 => (16, 8), 5 => (32, 8), 9 => (32, 16), 13 => (64, 32), 2 => (8, 16), 6 => (8, 32), 10 => (16, 32), 14 => (32, 64), _ => return None });
        for (p, i) in raw().filter(|x| x.1 >= 2) {
            let ([a, b, w, h], place) = (words[i - 2].to_le_bytes(), words[i - 1]);
            if a > 0 && b > 0 && a <= w && b <= h && place & 0x1FFF_1FFF == 0 && shape(place >> 28 & 12 | place >> 14 & 3) == Some((w, h)) {
                let size = (w as u32 * h as u32) >> (place & 0x2000 == 0) as u32;
                if starts.contains(&(p + size)) {
                    found.extend(all_in(p, p + size).filter(|q| !self.packed.contains_key(q)).map(|q| (q, ("sprites", "its record has the size of the picture"))));
                }
            }
        }
        // Lists of 256 numbers that turn each byte into another, such as the colours of an object that was hit. A picture has more empty places.
        let list = |i: usize| self.piece(i, 0).filter(|p| *p >= self.first() && !self.packed.contains_key(p) && self.ends[p] - p == 256).is_some_and(|p| { let b = self.r.bytes(p, p + 256); b.first() == Some(&0) && b.iter().filter(|x| **x == 0).count() <= 8 });
        let mut i = 0;
        while i < words.len() {
            let first = i;
            while i < words.len() && list(i) {
                i += 1;
            }
            let row: HashSet<u32> = words[first..i].iter().copied().collect();
            if row.len() >= 3 && row.iter().filter(|p| different(self.r.bytes(**p, **p + 256).iter().copied()) >= 24).count() * 2 >= row.len() {
                found.extend(row.into_iter().map(|p| (p, ("table", "turns each byte into another"))));
            }
            i += 1;
        }
        found.retain(|p, _| !self.out.get(p).is_some_and(|x| x.1.contains("seen")));
        self.out.extend(found);
    }

    /// What is still open among packed blocks: the record says how many tiles, several of one odd size stand in a row, or the one beside it has the same size and is known.
    fn beside(&mut self) {
        let (mut found, words, size) = (Kinds::new(), &self.r.words, |p: u32| self.data(p).len());
        for &p in self.pieces.iter().filter(|p| self.unknown(**p) && size(**p) > 0 && size(**p) % 64 == 0) {
            if drawn(self.data(p)) && self.places(p).iter().any(|i| self.word(*i, 1) == Some(size(p) as u32 / 64)) {
                found.insert(p, ("tiles", "its record says how many tiles it has"));
            }
        }
        let mut i = 0;
        while i < words.len() { // pictures that the program draws dot by dot need no whole tiles
            let (first, n) = (i, size(words[i]));
            while i < words.len() && n > 0 && size(words[i]) == n {
                i += 1;
            }
            let row: BTreeSet<u32> = words[first..i].iter().copied().collect();
            let count = |f: &dyn Fn(u32) -> bool| row.iter().filter(|p| f(**p)).count();
            if row.len() >= 4 && n % 32 != 0 && n >= 64 && count(&|p| self.unknown(p)) * 2 > row.len() && count(&|p| bitmap(self.data(p))) * 10 >= row.len() * 8 {
                found.extend(row.iter().filter(|p| !self.sure(**p) || self.unknown(**p) || self.out[p].1.contains("same place")).map(|p| (*p, ("tiles", "is one of a row of small pictures of the same size"))));
            }
            i += (i == first) as usize;
        }
        self.out.extend(found);
        let mut more = Kinds::new();
        for &p in self.pieces.iter().filter(|p| self.unknown(**p) && !self.data(**p).is_empty()) {
            let near: HashSet<Option<Kind>> = self.places(p).iter().flat_map(|i| [-1, 1].map(|d| self.word(*i, d))).flatten().filter(|q| self.data(*q).len() == self.data(p).len() && !self.unknown(*q)).map(|q| self.kind(q)).collect();
            if near.len() == 1 && let Some(k) = near.into_iter().next().unwrap() && self.fits(p, k) && !open(Some(k)) && k != "text" && k != "sound" {
                more.insert(p, (k, "stands beside one of the same size that is known"));
            }
        }
        self.out.extend(more);
    }

    /// Records of one sort share an address at the same place, such as that of a function. What has the same distance to it in all of them is of one kind.
    fn slots(&mut self) -> usize {
        let mut groups: IndexMap<(i64, u32), IndexSet<u32>> = IndexMap::new();
        for &p in self.pieces.iter().filter(|p| self.packed.contains_key(p)) {
            for &i in self.places(p) {
                for d in (-12..13).filter(|d| *d != 0) {
                    if let Some(x) = self.piece(i, d).filter(|x| *x != p) {
                        groups.entry((d, x)).or_default().insert(p);
                    }
                }
            }
        }
        let (mut found, mut tested): (Found, HashMap<u32, Option<bool>>) = Default::default();
        let mut groups: Vec<IndexSet<u32>> = groups.into_values().filter(|x| x.len() >= 20).collect();
        groups.sort_by_key(|x| std::cmp::Reverse(x.len()));
        for group in groups {
            let mine: Vec<u32> = group.iter().copied().filter(|p| !found.contains_key(p) && self.data(*p).len() >= 32).collect();
            if mine.is_empty() || mine.len() * 2 < group.len() {
                continue;
            }
            let top = |c: &Count<Kind>, share: f64| c.first().filter(|x| x.1 * 10.0 >= c.total() * share).map(|x| x.0);
            let seen = Count::of(group.iter().filter(|p| self.sure(**p) && !open(self.kind(**p))).filter_map(|p| self.kind(*p)));
            let kind = if seen.total() >= 3.0 {
                top(&seen, 9.0)
            } else {
                let shown: Vec<bool> = mine.iter().filter_map(|p| *tested.entry(*p).or_insert_with(|| calm(self.data(*p)))).collect();
                let yes = shown.iter().filter(|x| **x).count();
                if shown.len() < 8 {
                    None
                } else if yes * 10 >= shown.len() * 8 {
                    Some("maps")
                } else {
                    let votes = Count::of(group.iter().filter_map(|p| self.kind(*p)).filter(|k| ["tiles", "sprites"].contains(k)));
                    let whole = group.iter().all(|p| self.fits(*p, "tiles")) && yes * 10 <= shown.len();
                    top(&votes, 6.0).filter(|_| whole && votes.total() * 2.0 >= group.len() as f64)
                }
            };
            if let Some(kind) = kind {
                for p in group {
                    if !found.contains_key(&p) && !self.sure(p) && self.fits(p, kind) {
                        found.insert(p, kind);
                    }
                }
            }
        }
        found.retain(|p, k| self.kind(*p) != Some(k));
        let n = found.len();
        self.out.extend(found.into_iter().map(|(p, k)| (p, (k, "stands in the same place of a record as others"))));
        n
    }

    /// Records of the same sort often begin with the same four bytes.
    fn alike(&mut self) {
        let (mut groups, mut found): (HashMap<&[u8], Vec<u32>>, Found) = Default::default();
        for &p in self.pieces.iter().filter(|p| !self.packed.contains_key(p) && self.ends[p] - **p >= 8) {
            let head = self.r.bytes(p, p + 4);
            if different(head.iter().copied()) > 1 && head.iter().filter(|x| **x != 0).count() > 1 {
                groups.entry(head).or_default().push(p);
            }
        }
        for group in groups.into_values() {
            let c = Count::of(group.iter().filter_map(|p| self.kind(*p)).filter(|k| !open(Some(k))));
            if c.total() >= 2.0 && let Some((k, _)) = c.first().filter(|x| x.1 * 10.0 >= c.total() * 9.0) {
                found.extend(group.into_iter().filter(|p| matches!(self.kind(*p), None | Some("unknown"))).map(|p| (p, k)));
            }
        }
        self.put(found, "begins like others that are known", false);
    }

    /// Pointers side by side: when one leads to this kind and none surely to another, all do.
    fn rows(&mut self, kind: Kind, sure: &HashSet<u32>) {
        let (mut found, mut i, words) = (Found::new(), 0, &self.r.words);
        while i < words.len() {
            let first = i;
            while i < words.len() && self.is[i] && !self.packed.contains_key(&words[i]) {
                i += 1;
            }
            let row = &words[first..i];
            let good = |p: &u32| self.kind(*p) == Some(kind);
            if row.len() > 1 && row.iter().any(|p| sure.contains(p) && good(p)) && row.iter().all(|p| !sure.contains(p) || good(p)) {
                found.extend(row.iter().filter(|p| !sure.contains(p)).map(|p| (*p, kind)));
            }
            i += 1;
        }
        self.put(found, "stands in a row with others that were read", true);
    }

    /// Tables have rows of the same length: what is above and below a pointer is of its kind. weak: also when that is only known to be a table.
    fn columns(&mut self, weak: bool) -> usize {
        let mut found = Found::new();
        for &p in self.pieces.iter().filter(|p| self.unknown(**p)) {
            let (mut best, packed) = ((0.0, ""), self.packed.contains_key(&p));
            for &i in self.places(p) {
                for step in 1..25 {
                    let c = Count::of([-6, -5, -4, -3, -2, -1, 1, 2, 3, 4, 5, 6].into_iter().filter_map(|d| self.piece(i, d * step)).filter(|x| *x != p && self.packed.contains_key(x) == packed).filter_map(|x| self.kind(x))
                        .filter(|k| if weak { *k != "unknown" } else { !open(Some(k)) }));
                    let total = c.total();
                    if total >= 2.0 && let Some((k, n)) = c.first() && n >= if total < 4.0 { total } else { 0.8 * total } && n > best.0 {
                        best = (n, k);
                    }
                }
            }
            if !best.1.is_empty() {
                found.insert(p, best.1);
            }
        }
        self.put(found, "stands in the same column of a table as others that are known", false)
    }

    /// Unpacked blocks are whole pictures or maps, which can be told apart by their contents.
    fn looks(&mut self) {
        let (mut groups, mut chance): (IndexMap<Kind, Vec<u32>>, _) = (IndexMap::new(), Chance::new(1));
        for &p in self.pieces.iter().filter(|p| self.data(**p).len() >= 64) {
            if let Some(k) = self.kind(p).filter(|k| !open(Some(k)) && *k != "text" && *k != "copied") {
                groups.entry(k).or_default().push(p);
            }
        }
        let mut sizes: HashMap<usize, Count<Kind>> = HashMap::new();
        groups.iter().for_each(|(k, x)| x.iter().for_each(|p| sizes.entry(self.data(*p).len()).or_default().add(k, 1.0)));
        let known: Vec<([f64; 13], Kind)> = groups.iter().flat_map(|(k, x)| chance.some(x, x.len().min(150)).into_iter().map(|p| (likeness(self.data(p)), *k)).collect::<Vec<_>>()).collect();
        let mut found = Found::new();
        for &p in self.pieces.iter().filter(|p| known.len() >= 50 && self.unknown(**p) && self.data(**p).len() >= 64) {
            let mine = likeness(self.data(p));
            let mut near: Vec<(f64, Kind)> = known.iter().map(|(other, k)| { let d: Vec<f64> = mine.iter().zip(other).map(|(x, y)| (x - y) * (x - y)).collect(); (sum_and(d[..11].iter().copied(), &d[11..]), *k) }).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
            let (kind, n) = Count::of(near[..9].iter().map(|x| x.1)).first().unwrap();
            if n >= 8.0 && near[4].0 < 1.0 {
                found.insert(p, kind);
            }
        }
        for &p in self.pieces.iter().filter(|p| self.packed.contains_key(p) && self.unknown(**p)) {
            if let Some(c) = sizes.get(&self.data(p).len()).filter(|c| c.total() >= 50.0) && let Some((k, n)) = c.first() && n * 100.0 >= c.total() * 95.0 {
                found.entry(p).or_insert(k);
            }
        }
        self.put(found, "looks like others that are known", false);
    }

    /// Tables that show by themselves: addresses at even distances, numbers that only rise or fall, and lists that turn one byte into another.
    fn numbers(&mut self) {
        let rises = |x: Vec<i32>| {
            let way: Vec<i32> = x.windows(2).map(|w| (w[0] > w[1]) as i32 - (w[0] < w[1]) as i32).collect();
            x.iter().collect::<HashSet<_>>().len() >= 32 && way.windows(2).filter(|w| w[0] != w[1]).count() * 16 <= x.len()
        };
        let regular = |p: u32| {
            let (b, w) = (self.r.bytes(p, self.ends[&p]), self.r.numbers(p, self.ends[&p]).1);
            let known: Vec<usize> = w.iter().enumerate().filter(|(_, x)| self.r.inside(**x) && **x >= self.first()).map(|x| x.0).collect();
            let even = (2..9).any(|step| (0..step).any(|at| { let n = known.iter().filter(|i| *i % step == at).count(); n >= 3 && n * step * 10 >= w.len() * 8 }));
            // One entry for each byte: the code names a list of just that length, in which nothing stays nothing.
            let each = b.len() == 256 && b[0] == 0 && b.iter().enumerate().filter(|(i, x)| *i == **x as usize).count() >= 3 && self.at.get(&p).is_some_and(|x| x.iter().any(|i| self.r.address(*i) < self.first()));
            // Numbers with a fraction, 64 bits each: neither huge nor tiny.
            let parts: Vec<u32> = w.iter().skip(1).step_by(2).map(|x| x >> 20 & 0x7FF).collect();
            let broken = parts.len() >= 8 && parts.iter().filter(|x| (0x380..=0x440).contains(*x)).count() * 10 >= parts.len() * 9;
            let half: HashSet<i32> = halves(b).into_iter().map(i32::from).filter(|x| *x != 0).collect(); // tiles of an object, in order: nearly every number has the next one too
            let chain = half.len() >= 24 && half.iter().filter(|x| half.contains(&(*x - 1)) || half.contains(&(*x + 1))).count() * 10 >= half.len() * 8;
            even || rises(halves(b).into_iter().map(|x| x as i16 as i32).collect()) || rises(crate::bytes::words(b).into_iter().map(|x| x as i32).collect()) || each || broken || chain
                || b.len() >= 128 && b.iter().enumerate().filter(|(i, x)| i & 255 == **x as usize).count() * 2 >= b.len()
        };
        let found: Vec<u32> = self.pieces.iter().copied().filter(|p| !self.packed.contains_key(p) && self.unknown(*p) && self.ends[p] - p >= 32 && regular(*p)).collect();
        self.out.extend(found.into_iter().map(|p| (p, ("table", "is a regular table"))));
    }

    /// A function names the colours of the console and this piece side by side, and it can be colours: 15 bits each.
    fn colours(&mut self) {
        let words = &self.r.words;
        let named = |i: &usize| self.r.address(*i) < self.first() && words[i.saturating_sub(6)..words.len().min(i + 7)].iter().any(|x| (0x0500_0000..0x0500_0400).contains(x));
        let found = self.pieces.iter().copied().filter(|&p| {
            let size = self.ends[&p] - p;
            self.unknown(p) && !self.packed.contains_key(&p) && size.is_multiple_of(32) && size <= 1024 && halves(self.r.bytes(p, p + size)).iter().filter(|x| **x >= 0x8000).count() * 16 <= size as usize && self.at.get(&p).is_some_and(|x| x.iter().any(named))
        }).map(|p| (p, "colours")).collect();
        self.put(found, "goes to the colours of the console", false);
    }

    /// What is still open is compared by its habits with what was seen in use. Values are of many sorts: those that the same functions read are one sort.
    fn reads(&mut self, readers: &Readers) {
        let mut together: HashMap<(u32, u32), u32> = HashMap::new();
        for c in self.pieces.iter().filter_map(|p| readers.get(p)) {
            for a in c.0.keys() {
                c.0.keys().filter(|b| a < b).for_each(|b| *together.entry((*a, *b)).or_default() += 1);
            }
        }
        fn head(first: &HashMap<u32, u32>, mut f: u32) -> u32 {
            while let Some(x) = first.get(&f).filter(|x| **x != f) {
                f = *x;
            }
            f
        }
        let mut first = HashMap::new();
        for ((a, b), _) in together.into_iter().filter(|x| x.1 >= 5) {
            let (a, b) = (head(&first, a), head(&first, b));
            first.insert(a.max(b), a.min(b));
        }
        let mut parts: IndexMap<(Kind, u32), Vec<Vec<u8>>> = IndexMap::new();
        for &p in &self.pieces {
            let (c, size, k) = (readers.get(&p), self.ends[&p] - p, self.kind(p));
            let clear = k.filter(|k| !open(Some(k)) && *k != "values" && self.sure(p));
            let own = || self.r.bytes(p, self.ends[&p].min(p + 0x1000)).to_vec();
            if let Some(x) = self.packed.get(&p) { // these do not show who read them, but what they are for
                if let Some(k) = clear {
                    parts.entry((k, 1)).or_default().push(x.data[..x.data.len().min(0x1000)].to_vec());
                }
            } else if let Some(c) = c.filter(|c| size >= 4 && (k == Some("values") || c.total() * 2.0 >= size as f64 && open(k))) { // also short ones: many scripts are
                parts.entry(("values", head(&first, c.first().unwrap().0))).or_default().push(own());
            } else if size >= 16 && let Some(k) = clear {
                parts.entry((k, 0)).or_default().push(own());
            }
        }
        let mut chance = Chance::new(1);
        let mut sorts: IndexMap<(Kind, u32), Vec<Vec<u8>>> = parts.into_iter().filter(|(_, x)| x.len() >= 8 && x.iter().map(Vec::len).sum::<usize>() >= 192).map(|(key, x)| (key, chance.some(&x, x.len().min(200)))).collect();
        let mut left: BTreeMap<u32, Vec<u8>> = self.pieces.iter().copied().filter(|p| self.unknown(*p)).map(|p| (p, match self.packed.get(&p) {
            Some(x) => x.data[..x.data.len().min(0x800)].to_vec(),
            None => self.r.bytes(p, self.ends[&p].min(p + 0x800)).to_vec(),
        })).collect();
        if sorts.keys().map(|x| x.0).collect::<HashSet<_>>().len() < 2 {
            return;
        }
        for _ in 0..6 { // what was found teaches more of the habit
            let habits: Vec<((Kind, u32), Habit)> = sorts.iter().map(|(key, x)| (*key, Habit::of(x))).collect();
            let mut found = vec![];
            for (&p, b) in &left {
                let mut cost: Vec<(f64, (Kind, u32))> = habits.iter().map(|(key, habit)| (habit.bits(b), *key)).collect();
                cost.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let ((low, best), picture) = (cost[0], |k: Kind| k == "tiles" || k == "sprites"); // both are pictures: the closer one will do
                let other = cost.iter().find(|(_, key)| key.0 != best.0 && !(picture(key.0) && picture(best.0))).map_or(8.0, |x| x.0);
                if self.fits(p, best.0) && low < 6.5 && (other - low) * b.len() as f64 >= 32.0 && other - low >= 0.5 {
                    found.push((p, best));
                }
            }
            for (p, key) in &found {
                sorts[key].push(left.remove(p).unwrap());
            }
            if found.is_empty() {
                break;
            }
            self.out.extend(found.into_iter().filter(|x| x.1.0 != "text").map(|(p, (k, _))| (p, (k, "has the habits of others that are known"))));
        }
    }

    /// What is left and is drawn in tiles is of the kind of the pictures close to it.
    fn pictures(&mut self) {
        let known: Vec<u32> = self.pieces.iter().copied().filter(|p| self.packed.contains_key(p) && matches!(self.kind(*p), Some("tiles" | "sprites"))).collect();
        let mut found = Found::new();
        for &p in self.pieces.iter().filter(|p| self.packed.contains_key(p) && self.unknown(**p)) {
            if calm(self.data(p)) != Some(true) && drawn(self.data(p)) {
                let i = known.partition_point(|x| *x <= p);
                let mut close = known[i.saturating_sub(5)..known.len().min(i + 5)].to_vec();
                close.sort_by_key(|q| q.abs_diff(p));
                let near = Count::of(close.into_iter().take(5).filter(|q| q.abs_diff(p) < 0x1000).filter_map(|q| self.kind(q)));
                if let Some((k, _)) = near.first().filter(|x| x.1 * 10.0 >= near.total() * 6.0) {
                    found.insert(p, k);
                }
            }
        }
        self.put(found, "is a picture, and lies among others of this kind", false);
    }

    fn between(&mut self) {
        let big: Vec<u32> = self.pieces.iter().copied().filter(|p| self.kind(*p) != Some("table") || self.ends[p] - p >= 64).collect(); // a small table does not break up what it belongs to
        let found = big.windows(3).filter(|w| self.unknown(w[1]) && self.kind(w[0]) == self.kind(w[2])).filter_map(|w| Some((w[1], self.kind(w[0]).filter(|k| !open(Some(k)))?))).collect();
        self.put(found, "lies between two others of this kind", false);
    }
}

/// How the table looks around an address, and how big the unpacked piece is.
type Key = (String, Option<usize>);

/// What each piece is, and how it is known. known: the functions, to see which one reads a piece.
pub fn name(r: &Rom, pieces: &[u32], packed: &All, seen: &[Seen], known: &Functions) -> Kinds {
    let ends = ends(pieces, r.end);
    let size = |p: u32| ends[&p] - p;
    let (mut votes, mut who): (HashMap<u32, Count<Kind>>, HashMap<u32, Count<u32>>) = Default::default();
    for x in seen {
        let mut i = place(pieces, x.first).unwrap_or(pieces.len());
        while let Some(&p) = pieces.get(i).filter(|p| **p < x.end) {
            let part = x.end.min(ends[&p]) as f64 - x.first.max(p) as f64;
            if !packed.contains_key(&p) { // what one instruction reads is usually one kind of data
                x.who.iter().for_each(|pc| who.entry(p).or_default().add(*pc, part));
            }
            for (_, kind) in KINDS.iter().filter(|k| x.uses & k.0 != 0) {
                votes.entry(p).or_default().add(kind, part);
            }
            if x.uses & (HARDWARE | COPIED) == COPIED {
                votes.entry(p).or_default().add("copied", part / 2.0);
            }
            i += 1;
        }
    }
    let shape = |x: u32| if x == 0 { 'z' } else if packed.contains_key(&x) { 'P' } else if r.inside(x) { 'p' } else if x < 0x1000 { 's' } else { 'n' };
    let mut places: HashMap<u32, IndexSet<String>> = HashMap::new(); // how the table looks around each address of the piece
    for p in pieces.iter().filter(|p| !packed.contains_key(p)) {
        let w = r.numbers(*p, ends[p]).1;
        let row: Vec<char> = w.iter().map(|x| shape(*x)).collect();
        for i in (0..row.len()).filter(|i| matches!(row[*i], 'P' | 'p')) {
            let (before, after): (String, String) = (row[i.saturating_sub(4)..i].iter().collect(), row[i + 1..row.len().min(i + 3)].iter().collect());
            places.entry(w[i]).or_default().insert(format!("{before:.>4}{}{after:.<2}", row[i]));
        }
    }
    let mut out = Kinds::new();
    for &p in pieces { // stray marks are normal: it counts when much of the piece went one way
        let most = votes.get(&p).map_or(vec![], |x| x.most());
        if let Some((kind, n)) = most.first() && n * 8.0 >= size(p).min(2048) as f64 && *n >= 2.0 * most.get(1).map_or(0.0, |x| x.1) {
            out.insert(p, (kind, SEEN));
        }
    }
    // From the closest likeness to the loosest.
    let keys = |p: u32| -> Vec<Key> {
        let near: Vec<&String> = places.get(&p).into_iter().flatten().take(8).collect();
        let Some(n) = packed.get(&p).map(|x| x.data.len()) else { return near.into_iter().map(|s| (s.clone(), None)).collect() };
        let cut = |a: usize, b: usize| near.iter().map(move |s| (s[a..b].to_owned(), Some(n)));
        cut(0, 7).chain(cut(0, 5)).chain(cut(2, 5)).chain(near.iter().map(|s| (s.to_string(), None))).chain([(String::new(), Some(n))]).collect()
    };
    let reader = |pc: u32| -> Key { (String::new(), Some(pc as usize)) };
    let mut learned: HashMap<Key, Count<Kind>> = HashMap::new();
    let sure = |learned: &HashMap<Key, Count<Kind>>, k: &Key, enough: f64| learned.get(k).filter(|c| c.total() >= enough).and_then(|c| c.first().filter(|x| x.1 * 10.0 >= c.total() * 7.0)).map(|x| x.0);
    for p in pieces {
        if let (Some(votes), Some(who)) = (votes.get(p), who.get(p)) {
            for pc in who.0.keys() {
                votes.0.iter().for_each(|(kind, n)| learned.entry(reader(*pc)).or_default().add(kind, n.min(1024.0)));
            }
        }
    }
    for &p in pieces.iter().filter(|p| size(**p) >= 64) {
        if !out.contains_key(&p) && let Some(who) = who.get(&p).filter(|x| x.total() * 8.0 >= size(p).min(2048) as f64) && let Some(kind) = sure(&learned, &reader(who.first().unwrap().0), 256.0) {
            out.insert(p, (kind, "read by the same instruction as others that were seen"));
        }
    }
    // What never reaches the screen or the speaker itself can still have been read: by the sound program, or as values to calculate with.
    for &p in pieces {
        let free = out.get(&p).is_none_or(|x| x.0 != "text" && !x.1.contains("seen"));
        let reads = |b: &[u8]| text(b) || line(b);
        if free && match packed.get(&p) { None => size(p) >= 10 && reads(r.bytes(p, ends[&p])), Some(x) => story(&x.data) } {
            out.insert(p, ("text", "reads as text"));
        }
    }
    for (p, x) in packed {
        if animation(&x.data) == x.data.len() {
            out.insert(*p, ("animation", "is a whole animation file"));
        } else if screen(&x.data) {
            out.insert(*p, ("bitmap", "is a picture as big as the screen"));
        }
    }
    let mut g = Guess::new(r, pieces, packed, &ends, out);
    g.grids();
    g.tiled();
    g.described();
    let reads = readers(seen, pieces, &ends, packed, known);
    let sound = sound_code(|p| g.kind(p), &reads, known);
    for alone in [true, false] {
        for p in g.pieces.clone().into_iter().filter(|p| size(*p) >= 16) {
            if !g.out.contains_key(&p) && let Some(c) = reads.get(&p) {
                if alone && c.0.keys().all(|f| sound.contains(f)) {
                    g.out.insert(p, ("sound", "read by the sound program alone"));
                } else if !alone && c.total() * 8.0 >= size(p).min(256) as f64 {
                    g.out.insert(p, (if sound.contains(&c.first().unwrap().0) { "sound" } else { "values" }, "read by the program"));
                }
            }
        }
    }
    let mut heads: HashMap<u32, Vec<u32>> = HashMap::new(); // a function that looks through many records reads only the head of most
    for &p in g.pieces.iter().filter(|p| !g.out.contains_key(p) && !votes.contains_key(p) && size(**p) >= 16) {
        if let Some(c) = reads.get(&p).filter(|c| c.0.len() <= 3) {
            heads.entry(c.first().unwrap().0).or_default().push(p);
        }
    }
    for x in heads.into_iter().filter(|(f, x)| x.len() >= 10 && !sound.contains(f)).flat_map(|x| x.1) {
        g.out.insert(x, ("values", "its head is read by the program, as in others"));
    }
    g.sure = g.pieces.iter().copied().filter(|p| g.out.contains_key(p)).collect();
    let all = g.out.keys().copied().collect();
    g.rows("sound", &all);
    g.alike();
    for &p in pieces {
        let own = g.kind(p);
        if own.is_none() && !votes.contains_key(&p) || matches!(own, Some("values" | "text" | "table" | "bitmap" | "animation")) {
            continue;
        }
        for k in keys(p).into_iter().collect::<HashSet<_>>() {
            let c = learned.entry(k).or_default();
            match own {
                Some(kind) => c.add(kind, size(p).min(1024) as f64),
                None => votes[&p].0.iter().for_each(|(kind, n)| c.add(kind, n.min(1024.0))),
            }
        }
    }
    for &p in pieces {
        if g.out.contains_key(&p) {
            continue;
        }
        let near = if packed.contains_key(&p) || size(p) >= 64 { keys(p).iter().find_map(|k| sure(&learned, k, 64.0).filter(|k| *k != "sound" || g.among(p, false))) } else { None };
        g.out.insert(p, if let Some(kind) = near {
            (kind, "stands in the same place as others that were seen")
        } else {
            let (b, w) = (r.bytes(p, ends[&p]), r.numbers(p, ends[&p]).1);
            let many = w.iter().filter(|x| memory(**x)).count() * 4 >= w.len(); // few of them are dots of a picture
            if packed.contains_key(&p) {
                ("unknown", "unpacked, but nobody saw it in use")
            } else if text(b) {
                ("text", "reads as text")
            } else if b.len() < 64 || !w.is_empty() && w.iter().filter(|x| **x < 0x1000 || r.inside(**x) || **x >= 0xFFFF_F000 || many && memory(**x)).count() * 10 >= w.len() * 6 {
                ("table", "addresses and small numbers")
            } else {
                ("unknown", "nobody saw it in use")
            }
        });
    }
    // What is not packed has no clear end. An unknown rest between two parts of the same kind belongs to them.
    let raw: Vec<u32> = pieces.iter().copied().filter(|p| !packed.contains_key(p)).collect();
    for w in raw.windows(3) {
        if open(g.kind(w[1])) && g.kind(w[0]) == Some("sound") && g.kind(w[2]) == Some("sound") && ends[&w[0]] == w[1] && ends[&w[1]] == w[2] {
            g.out.insert(w[1], ("sound", "lies between parts of a sound"));
        }
    }
    let recorded = g.pieces.iter().copied().filter(|p| !packed.contains_key(p) && g.unknown(*p) && wave(r.bytes(*p, ends[p]))).map(|p| (p, "sound")).collect();
    g.put(recorded, "is a recorded sound", false);
    g.numbers();
    g.colours();
    for more in 0..3 {
        while g.columns(false) > 0 {}
        match more { 0 => g.looks(), 1 => g.alike(), _ => g.reads(&reads) }
    }
    while g.columns(false) > 0 {}
    while g.columns(true) > 0 {}
    g.between();
    while g.slots() > 0 {
        while g.columns(false) > 0 {}
    }
    g.pictures();
    g.beside();
    g.tracks();
    g.out.into_iter().map(|(p, (kind, why))| (p, (if kind == "values" { "table" } else { kind }, why))).collect()
}

#[cfg(test)]
#[path = "guess_tests.rs"]
mod tests;
