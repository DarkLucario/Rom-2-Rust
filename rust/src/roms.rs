//! Cartridge ROMs for Ghidra: where the code goes in memory, and where functions start.
//!
//! Ghidra knows these processors but not these files. `prepare` returns what to import and a plan that
//! ghidra_scripts/PrepareRom.java carries out. Encrypted programs are refused, never decrypted.
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use crate::bytes::{cut, short, u16_at, u32_at, u32_be, u32s, words};
use crate::common::{Res, ending, write_text};

pub struct Part {
    pub name: String,
    pub at: u32,
    pub body: Vec<u8>,
    /// It takes turns with other parts at the same addresses.
    pub shared: bool,
    /// What the program may do there: r, rw, rx or rwx. Constants in memory without w are shown as values, and only x can hold functions.
    pub access: &'static str,
}

pub struct Rom {
    /// The main program, as it is in memory.
    pub image: Vec<u8>,
    pub base: u32,
    /// Ghidra's name for the processor.
    pub processor: &'static str,
    /// Lines for PrepareRom.java.
    pub plan: Vec<String>,
    /// What the reader of the result must know.
    pub notes: Vec<String>,
    pub parts: Vec<Part>,
    /// The program runs from RAM.
    pub writable: bool,
}

/// Part, address, and T for Thumb or A for ARM code.
pub type Start = (String, u32, char);
/// Name, address, bytes.
pub type View<'a> = (&'a str, u32, &'a [u8]);
/// The same with a number for the part, as there can be millions of calls.
type Starts = BTreeSet<(usize, u32, char)>;

impl Rom {
    pub(crate) fn new(image: Vec<u8>, base: u32, processor: &'static str, writable: bool) -> Rom {
        Rom { image, base, processor, plan: vec![], notes: vec![], parts: vec![], writable }
    }

    pub(crate) fn ram(&mut self, name: &str, start: u32, size: u32, kind: &str) {
        self.plan.push(format!("block\t{name}\t{start:x}\t{size:x}\t{kind}"));
    }

    /// Names for a row of 16-bit registers. An empty name is a gap.
    fn label(&mut self, start: u32, names: &str) {
        for (i, n) in names.split(' ').enumerate().filter(|(_, n)| !n.is_empty()) {
            self.plan.push(format!("label\t{:x}\t{n}", start + 2 * i as u32));
        }
    }

    pub(crate) fn code(&mut self, address: u32, mode: char, name: &str, part: &str) {
        self.plan.push(format!("code\t{part}\t{address:x}\t{mode}\t{name}"));
    }

    pub(crate) fn starts(&mut self, starts: BTreeSet<Start>) {
        starts.iter().for_each(|(part, address, mode)| self.code(*address, *mode, "-", part));
    }

    fn views(&self) -> Vec<View<'_>> {
        std::iter::once(("-", self.base, self.image.as_slice())).chain(self.parts.iter().map(|p| (p.name.as_str(), p.at, p.body.as_slice()))).collect()
    }
}

// ---------------------------------------------------------------- ARM (GBA and DS)

/// Is this a constant that Thumb code before it loads? Constants follow the end of a function, just as the next function does.
fn loaded(half: &[u16], at: usize) -> bool {
    let i = at >> 1;
    at.is_multiple_of(4) && (i.saturating_sub(514)..i.saturating_sub(1)).any(|k| half[k] & 0xF800 == 0x4800 && ((k * 2 + 4) & !3) + (half[k] & 0xFF) as usize * 4 == at)
}

/// bx, or pop {.., pc}
fn ends(h: u16) -> bool {
    h & 0xFF87 == 0x4700 || h & 0xFF00 == 0xBD00
}

/// The same in ARM code.
fn arm_ends(w: u32) -> bool {
    w == 0xE12FFF1E || w & 0xFFFF8000 == 0xE8BD8000
}

/// Function starts. A start is somewhere that is called or pointed to, and that saves the
/// return address first, or, when only pointed to, comes right after the end of another function.
/// Graphics and sound contain numbers that look like calls and pointers: see `close`.
/// `spaces`: the parts that each part may call.
pub fn arm_functions(parts: &[View], spaces: &dyn Fn(&str) -> Vec<String>) -> BTreeSet<Start> {
    arm_functions_among(parts, spaces, 0x01000000..0x0A000000)
}

/// The same, for a console with its programs somewhere else. `addresses`: which numbers may be pointers to code.
pub fn arm_functions_among(parts: &[View], spaces: &dyn Fn(&str) -> Vec<String>, addresses: std::ops::Range<u32>) -> BTreeSet<Start> {
    let mut views: IndexMap<&str, (i64, Vec<u16>, Vec<u32>)> = IndexMap::new();
    for (name, base, data) in parts {
        views.insert(name, (*base as i64, crate::bytes::code(data), words(data)));
    }
    let (mut found, mut pointed) = (Starts::new(), Starts::new());
    let after_end = |half: &[u16], i: usize| i > 1 && !loaded(half, i * 2) && (ends(half[i - 1]) || matches!(half[i - 1], 0 | 0x46C0) && ends(half[i - 2])) && half[i] != 0;
    for (name, (base, half, word)) in &views {
        let reach: Vec<usize> = spaces(name).iter().filter_map(|n| views.get_index_of(n.as_str())).collect();
        let mut add = |target: i64, thumb: bool, pointer: bool| {
            for n in &reach {
                let (base, half, word) = &views[*n];
                let at = target - base;
                if at < 0 || at >= half.len() as i64 * 2 {
                    continue;
                }
                let at = at as usize;
                let to = if pointer { &mut pointed } else { &mut found };
                if thumb && at.is_multiple_of(2) && (half[at >> 1] & 0xFF00 == 0xB500 || pointer && after_end(half, at >> 1)) {
                    to.insert((*n, target as u32, 'T'));
                } else if !thumb && at.is_multiple_of(4) && word[at >> 2] & 0xFFFF4000 == 0xE92D4000 {
                    to.insert((*n, target as u32, 'A'));
                }
            }
        };
        for (i, pair) in half.windows(2).enumerate().filter(|(_, p)| p[0] & 0xF800 == 0xF000 && p[1] & 0xE800 == 0xE800) {
            let (high, low) = (pair[0] as i64, pair[1] as i64);
            let off = ((high & 0x7FF) ^ 0x400) - 0x400;
            let target = base + i as i64 * 2 + 4 + (off << 12) + ((low & 0x7FF) << 1);
            if low & 0x1000 != 0 {
                add(target, true, false);
            } else if low & 1 == 0 {
                add(target & !3, false, false);
            }
        }
        for (i, w) in word.iter().enumerate() {
            let thumb = w >> 25 == 0x7D;
            if w >> 24 == 0xEB || thumb { // bl, and blx to Thumb
                let off = ((*w as i64 & 0xFFFFFF) ^ 0x800000) - 0x800000;
                add(base + i as i64 * 4 + 8 + off * 4 + if thumb && w >> 24 & 1 == 1 { 2 } else { 0 }, thumb, false);
            } else if addresses.contains(w) {
                add(*w as i64 & !1, w & 1 == 1, true);
            }
        }
    }
    // Random data has a call that seems to lead to a function about every 150 KB. Followed, each of those turns into thousands of
    // junk instructions. Real code is dense: other called functions are always close by.
    let by_part = |starts: &Starts| {
        let mut out = vec![vec![]; views.len()];
        starts.iter().for_each(|(n, at, _)| out[*n].push(*at as i64));
        out
    };
    let close = |starts: &[Vec<i64>], n: usize, at: u32| starts[n].partition_point(|x| *x < at as i64 + 0x4000) as i64 - starts[n].partition_point(|x| *x <= at as i64 - 0x4000) as i64;
    let large: Vec<bool> = views.values().map(|v| v.1.len() >= 0x20000).collect(); // 256 KB
    let called = by_part(&found);
    found.retain(|x| !large[x.0] || close(&called, x.0, x.1) > 4); // itself and four more
    let called = by_part(&found);
    found.extend(pointed.into_iter().filter(|x| !large[x.0] || close(&called, x.0, x.1) != 0));
    found.into_iter().map(|(n, at, mode)| (views.get_index(n).unwrap().0.to_string(), at, mode)).collect()
}

const GBA_IO: [(u32, &str); 6] = [
    (0x04000000, "REG_DISPCNT  REG_DISPSTAT REG_VCOUNT REG_BG0CNT REG_BG1CNT REG_BG2CNT REG_BG3CNT REG_BG0HOFS REG_BG0VOFS REG_BG1HOFS REG_BG1VOFS REG_BG2HOFS REG_BG2VOFS REG_BG3HOFS REG_BG3VOFS"),
    (0x04000040, "REG_WIN0H REG_WIN1H REG_WIN0V REG_WIN1V REG_WININ REG_WINOUT REG_MOSAIC  REG_BLDCNT REG_BLDALPHA REG_BLDY"),
    (0x040000B0, "REG_DMA0SAD  REG_DMA0DAD  REG_DMA0CNT  REG_DMA1SAD  REG_DMA1DAD  REG_DMA1CNT  REG_DMA2SAD  REG_DMA2DAD  REG_DMA2CNT  REG_DMA3SAD  REG_DMA3DAD  REG_DMA3CNT"),
    (0x04000100, "REG_TM0CNT_L REG_TM0CNT_H REG_TM1CNT_L REG_TM1CNT_H REG_TM2CNT_L REG_TM2CNT_H REG_TM3CNT_L REG_TM3CNT_H"),
    (0x04000130, "REG_KEYINPUT REG_KEYCNT"),
    (0x04000200, "REG_IE REG_IF REG_WAITCNT  REG_IME"),
];

/// Address in the ROM, address in RAM, bytes.
pub type Copy = (u32, u32, u32);

/// The same for code that the program itself copies, with whatever it has for that: what stands in the memory of the running game (`memory`: the files of the snapshot, without their
/// endings) just as in the ROM. There must be the start and the end of an ARM function in it, and the program must know the place.
fn copied_later(data: &[u8], memory: &str) -> Res<Vec<Copy>> {
    let known: HashSet<u32> = words(data).into_iter().collect();
    let mut out = vec![];
    for (name, base) in [("iwram", 0x03000000u32), ("ewram", 0x02000000)] {
        let file = PathBuf::from(format!("{memory}.{name}.bin"));
        if !file.is_file() {
            continue;
        }
        let ram = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut end = 0;
        for (i, w) in words(&ram).into_iter().enumerate() {
            let at = i * 4;
            if at < end || w >> 16 != 0xE92D {
                continue;
            }
            let Some(there) = memchr::memmem::find(data, cut(&ram, at, at + 32)).filter(|x| x.is_multiple_of(4)) else { continue };
            let (mut first, mut last) = (0, 0);
            while at + last + 4 <= ram.len() && ram[at + last..at + last + 4] == *cut(data, there + last, there + last + 4) {
                last += 4;
            }
            while at >= first + 4 + end && there >= first + 4 && ram[at - first - 4..at - first] == data[there - first - 4..there - first] {
                first += 4;
            }
            end = at + last;
            let knows = |first: usize| known.contains(&(base + (at - first) as u32));
            while first > 0 && !knows(first) { // what stands before the code is the same by chance
                first -= 4;
            }
            if knows(first) && words(&ram[at - first..end]).into_iter().any(arm_ends) {
                out.push((0x08000000 + (there - first) as u32, base + (at - first) as u32, (first + last) as u32));
            }
        }
    }
    Ok(out)
}

/// Code that the start of a GBA cartridge copies to RAM, where it runs faster.
/// The start-up code keeps the two addresses and the length side by side. Data is copied the same way, so there must be the start and the end of an ARM function in it.
pub fn copied(data: &[u8], memory: &str) -> Res<Vec<Copy>> {
    let mut out: Vec<Copy> = vec![];
    for row in words(cut(data, 0, 0x400)).windows(3) {
        let (source, target, size) = (row[0], row[1], row[2] & !3);
        let room = match target >> 24 { 2 => 0x40000, 3 => 0x8000, _ => 0 } - (target & 0xFFFFFF) as i64;
        let at = source as i64 - 0x08000000;
        if source % 4 != 0 || target % 4 != 0 || at <= 0 || at >= data.len() as i64 || size < 32 || size as i64 > room.min(data.len() as i64 - at) {
            continue;
        }
        let code = words(&data[at as usize..at as usize + size as usize]);
        if code.iter().any(|w| w >> 16 == 0xE92D) && code.into_iter().any(arm_ends) {
            out.push((source, target, size));
        }
    }
    for (source, target, size) in if memory.is_empty() { vec![] } else { copied_later(data, memory)? } {
        if !out.iter().any(|(_, to, n)| target < to + n && *to < target + size) {
            out.push((source, target, size));
        }
    }
    Ok(out)
}

/// The 4 KB pages with code that is called, and those beside them.
fn pages(called: &BTreeSet<Start>, only: impl Fn(u32) -> bool) -> HashSet<i64> {
    called.iter().filter(|x| only(x.1)).flat_map(|x| (-1..2).map(move |d| (x.1 >> 12) as i64 + d)).collect()
}

/// Functions in copied code that the ROM only points to. Many save no registers, so `arm_functions` does not see them. Such a pointer lies among the ROM's own code,
/// and before the function is the end of another one, or a number that is no instruction. One that saves registers right after the end of another needs no pointer: the ROM may calculate its place.
fn starts_in_ram(data: &[u8], parts: &[Part], called: &BTreeSet<Start>) -> BTreeSet<Start> {
    let pages = pages(called, |at| at >> 24 == 8);
    let mut found = BTreeSet::new();
    for p in parts {
        let code = words(&p.body);
        if code.iter().any(|&w| (w & 0x0FFF_0FFF) == 0x014F_0000) && code.iter().filter(|&&w| (w & 0x0FFF_FFF0) == 0x0129_F000).count() >= 2 {
            found.insert((p.name.clone(), p.at, 'A'));
        }
        for (i, w) in code.windows(2).enumerate() {
            if w[1] >> 16 == 0xE92D && arm_ends(w[0]) {
                found.insert((p.name.clone(), p.at + i as u32 * 4 + 4, 'A'));
            }
        }
    }
    for (i, w) in words(data).into_iter().enumerate() {
        if w % 4 != 0 || !(0x02000000..0x04000000).contains(&w) || !pages.contains(&((0x08000000 + i as i64 * 4) >> 12)) {
            continue;
        }
        for p in parts {
            let Some(at) = w.checked_sub(p.at).map(|x| x as usize) else { continue };
            let Some(here) = u32_at(&p.body, at) else { continue };
            let before = if at > 0 { u32_at(&p.body, at - 4).unwrap_or(0) } else { 0 };
            if here >> 28 == 0xE && (before >> 28 != 0xE || arm_ends(before) || before >> 24 == 0xEA) {
                found.insert((p.name.clone(), w, 'A'));
            }
        }
    }
    found
}

/// C++ with several parents: a few ARM instructions that move `this` and go on in the real function, whose distance follows them. Only class tables name them.
fn adapters(data: &[u8], base: u32) -> BTreeSet<Start> {
    let mut found = BTreeSet::new();
    for (i, w) in words(data).windows(5).enumerate() {
        // ldr r12,[pc,#8]; sub or add r0,r0,#n; add r12,pc,r12; bx r12
        if w[0] == 0xE59FC008 && matches!(w[1] & 0xFFFFF000, 0xE2400000 | 0xE2800000) && w[2] == 0xE08FC00C && w[3] == 0xE12FFF1C {
            let here = base + i as u32 * 4;
            found.insert(("-".into(), here, 'A'));
            let at = here.wrapping_add(16).wrapping_add(w[4]);
            if at & 1 == 1 && at >= base && (at as i64) < base as i64 + data.len() as i64 - 2 {
                found.insert(("-".into(), at - 1, 'T'));
            }
        }
    }
    found
}

/// Functions in tables that hold distances instead of addresses. Some C++ compilers write virtual functions so: the program adds the start of the table to the number.
/// Lists of start-up functions may count from the number's own place. Neither Ghidra nor `arm_functions` sees an address there.
fn offset_tables(data: &[u8], base: u32, called: &BTreeSet<Start>) -> BTreeSet<Start> {
    let pages = pages(called, |_| true);
    let (words, half, base) = (words(data), crate::bytes::code(data), base as i64);
    // Is this the first instruction of a function? The end of another one is before it, or a constant that the code before it loads.
    let begins = |at: usize, sure: bool| {
        let i = at >> 1;
        if !sure && loaded(&half, at) { // numbers can look like the instruction that loads a constant, so the other functions of a table count more
            return false;
        }
        half[i] & 0xFF00 == 0xB500
            || half[i - 1] & 0xF800 == 0xE000
            || ends(half[i - 1])
            || matches!(half[i - 1], 0 | 0x46C0) && (ends(half[i - 2]) || half[i - 2] & 0xF800 == 0xE000)
            || loaded(&half, at - 4)
    };
    // The place at this distance, when it is odd (Thumb code) and among the program's code.
    let target = |origin: i64, w: u32| {
        let far = w as i32 as i64;
        let at = origin + far - base;
        (at & 1 == 1 && far.abs() >= 0x40 && at >= 4 && at < half.len() as i64 * 2 && pages.contains(&((base + at) >> 12))).then(|| at as usize - 1)
    };
    let mut found: BTreeSet<Start> = BTreeSet::new();
    let start = |at: usize| ("-".to_owned(), (base + at as i64) as u32, 'T');
    // sure: the code points to this table. Then some of its functions may begin in a way that `begins` does not know.
    let take = |row: &[usize], sure: bool| {
        let good = row.iter().filter(|at| begins(**at, false)).count();
        if good < 2 || (good as f64) < if sure && row.len() > 3 { 0.5 } else { 0.8 } * row.len() as f64 {
            return vec![];
        }
        row.iter().filter(|at| begins(**at, true)).map(|at| start(*at)).collect::<Vec<_>>()
    };
    let end = base + words.len() as i64 * 4;
    let tables: BTreeSet<usize> = words.iter().enumerate().filter(|(i, w)| *w % 4 == 0 && (base..end).contains(&(**w as i64)) && pages.contains(&((base + *i as i64 * 4) >> 12))).map(|(_, w)| (*w as i64 - base) as usize >> 2).collect();
    let tables: Vec<usize> = tables.into_iter().chain([words.len()]).collect();
    // the first and last place of the tables that were believed, and the tables with a single function
    let (mut good, mut single): (HashSet<usize>, Vec<(usize, usize, usize)>) = Default::default();
    for t in tables.windows(2) {
        let (first, after) = (t[0], t[1]);
        // A table may begin with a number or two, and pure virtual functions leave gaps. The next one often follows directly.
        let (mut row, mut empty) = (vec![], 0);
        for w in &words[first..after.min(first + 256)] {
            if let Some(at) = target(base + first as i64 * 4, *w) {
                row.push(at);
                empty = 0;
            } else {
                empty += 1;
                if empty > 2 {
                    break;
                }
            }
        }
        let more = take(&row, true);
        if !more.is_empty() {
            good.extend([first, after]);
        } else if row.len() == 1 && after - first == 1 && begins(row[0], false) {
            single.push((first, after, row[0]));
        }
        found.extend(more);
    }
    found.extend(single.into_iter().filter(|(first, after, _)| good.contains(first) || good.contains(after)).map(|x| start(x.2))); // one number alone can be chance, but not directly beside a table
    let mut row = vec![];
    for (i, w) in words.iter().enumerate() {
        if let Some(at) = target(base + i as i64 * 4, *w) {
            row.push(at);
        } else if !row.is_empty() {
            if row.len() > 2 {
                found.extend(take(&row, false));
            }
            row.clear();
        }
    }
    found
}

/// Large non-code gaps between separate code islands (for example graphics, audio, or bundled data ahead of a late-ROM overlay).
fn data_gaps(starts: &BTreeSet<Start>, base: u32, size: usize) -> Vec<(u32, u32)> {
    const ROOM: u32 = 0x20000;
    const MIN_GAP: u32 = 0x40000;
    let addrs: Vec<u32> = starts.iter().filter(|x| x.0 == "-").map(|x| x.1).collect();
    let mut out = Vec::new();
    for pair in addrs.windows(2) {
        let start = (pair[0] - base + ROOM).next_multiple_of(0x10000);
        let end = (pair[1] - base).saturating_sub(ROOM) & !0xFFFF;
        if end > start && end - start >= MIN_GAP && (end as usize) < size {
            out.push((base + start, base + end));
        }
    }
    out
}

/// Where the graphics and sound of a cartridge begin: some room after the last function start that is known. Among megabytes of data, thousands of numbers
/// look like pointers to functions. Ghidra would follow them all, and each piece of data that it takes for code leads to more.
fn code_end(starts: &BTreeSet<Start>, base: u32, size: usize) -> Option<u32> {
    const ROOM: u32 = 0x20000;
    let last = starts.iter().filter(|x| x.0 == "-").map(|x| x.1).max()?;
    let end = (last - base + ROOM).next_multiple_of(0x10000);
    ((end as usize) < size).then_some(base + end)
}

pub fn gba(data: &[u8], memory: &str) -> Res<Rom> {
    if data.len() < 0xC4 {
        return Err("This file is too small for a GBA program.".into());
    }
    let empty = if data.ends_with(b"\xff") { 0xFF } else { 0 }; // empty space at the end of the cartridge
    let mut data = data[..data.iter().rposition(|b| *b != empty).map_or(0, |i| i + 1)].to_vec();
    data.resize(data.len().next_multiple_of(4), 0);
    // A program sent over the link cable runs from RAM. Its own addresses show which kind this is.
    let within = |base: u32| words(&data).into_iter().filter(|w| (base..base + data.len() as u32).contains(w)).count();
    let in_ram = data.len() <= 0x40000 && within(0x02000000) > within(0x08000000);
    let base = if in_ram { 0x02000000 } else { 0x08000000 };
    let mut rom = Rom::new(data.clone(), base, "ARM:LE:32:v4t", in_ram);
    if in_ram {
        rom.notes.push("This program runs from RAM (sent over the link cable).".into());
        if data.len() < 0x40000 {
            rom.ram("EWRAM", base + data.len() as u32, 0x40000 - data.len() as u32, "rwx");
        }
    } else {
        for (source, target, size) in copied(&data, memory)? {
            let number = if rom.parts.is_empty() { String::new() } else { rom.parts.len().to_string() };
            let at = (source - base) as usize;
            rom.parts.push(Part { name: format!("{}_code{number}", if target >> 24 == 2 { "ewram" } else { "iwram" }), at: target, body: data[at..at + size as usize].to_vec(), shared: false, access: "rwx" });
            rom.notes.push(format!("The program copies {size} bytes of code from 0x{source:08x} to 0x{target:08x}. Its functions are shown where they run."));
        }
        rom.ram("EWRAM", 0x02000000, 0x40000, "rwx");
    }
    rom.ram("IWRAM", 0x03000000, 0x8000, "rwx");
    rom.ram("IO", 0x04000000, 0x400, "rwv");
    rom.ram("PALETTE", 0x05000000, 0x400, "rw");
    rom.ram("VRAM", 0x06000000, 0x18000, "rw");
    rom.ram("OAM", 0x07000000, 0x400, "rw");
    rom.ram("SAVE", 0x0E000000, 0x10000, "rwv");
    GBA_IO.iter().for_each(|(start, names)| rom.label(*start, names));
    rom.code(base, 'A', "entry", "-");
    if in_ram {
        rom.code(base + 0xC0, 'A', "multiboot_entry", "-");
    }
    let names: Vec<String> = rom.views().iter().map(|v| v.0.to_owned()).collect();
    let mut starts = arm_functions(&rom.views(), &|_| names.clone());
    if !rom.parts.is_empty() {
        let more = starts_in_ram(&data, &rom.parts, &starts);
        starts.extend(more);
    }
    let own = starts.iter().filter(|x| x.0 == "-").cloned().collect();
    starts.extend(offset_tables(&data, base, &own));
    starts.extend(adapters(&data, base));
    if !in_ram {
        for (from, to) in data_gaps(&starts, base, data.len()) {
            rom.plan.push(format!("data\t{from:x}\t{to:x}"));
        }
        if let Some(end) = code_end(&starts, base, data.len()) {
            rom.plan.push(format!("data\t{end:x}"));
        }
    }
    rom.starts(starts);
    Ok(rom)
}

const DAMAGED: &str = "The packed program in this file is damaged.";

/// Undo the DS's own compression of programs, which works from the end. This is packing, not protection.
pub fn unpack(data: &[u8]) -> Res<Vec<u8>> {
    let Some([size, more]) = data.len().checked_sub(8).and_then(|at| u32s::<2>(data, at)) else { return Ok(data.to_vec()) };
    let (head, size, more) = ((size >> 24) as usize, (size & 0xFFFFFF) as usize, more as usize);
    if more == 0 {
        return Ok(data.to_vec());
    }
    if !(8 <= head && head <= size && size <= data.len()) || more > 0x1000000 {
        return Err(DAMAGED.into());
    }
    let mut out = data.to_vec();
    out.resize(data.len() + more, 0);
    let (mut source, mut to, stop) = (data.len() - head, out.len(), data.len() - size);
    while source > stop {
        source -= 1;
        let flags = out[source];
        for bit in (0..8).rev() {
            if source <= stop {
                break;
            }
            if flags >> bit & 1 == 1 {
                if source < stop + 2 {
                    return Err(DAMAGED.into());
                }
                source -= 2;
                let pair = (out[source + 1] as usize) << 8 | out[source] as usize;
                let far = (pair & 0xFFF) + 3;
                for _ in 0..(pair >> 12) + 3 {
                    if to <= stop || to - 1 + far >= out.len() {
                        return Err(DAMAGED.into());
                    }
                    to -= 1;
                    out[to] = out[to + far];
                }
            } else {
                source -= 1;
                if to <= source {
                    return Err(DAMAGED.into());
                }
                to -= 1;
                if to < source {
                    return Err(DAMAGED.into());
                }
                out[to] = out[source];
            }
        }
    }
    Ok(out)
}

pub fn entropy(data: &[u8]) -> f64 {
    let mut count = [0u32; 256];
    data.iter().for_each(|b| count[*b as usize] += 1);
    count.iter().filter(|n| **n > 0).map(|n| *n as f64 / data.len() as f64).map(|p| -p * p.log2()).sum()
}

pub fn nds(data: &[u8]) -> Res<Rom> {
    if data.len() < 0x200 {
        return Err("This file is too small for a DS program.".into());
    }
    let [offset, entry, base, size] = u32s::<4>(data, 0x20).unwrap_or_default();
    let [fat, fat_size, table, table_size] = u32s::<4>(data, 0x48).unwrap_or_default().map(|x| x as usize);
    let (from, to) = (offset as usize, offset as usize + size as usize);
    if size == 0 || to > data.len() || !(0x01FF8000..0x03000000).contains(&base) || entry < base || entry as u64 >= base as u64 + size as u64 {
        return Err("The DS header does not describe a program. The file may be damaged or cut off.".into());
    }
    if data[0x12] & 2 != 0 && data[0x1C] & 2 != 0 {
        return Err("There is nothing to split: this DSi program is encrypted. The pipeline does not decrypt it.".into());
    }
    // Nintendo fills the start with random numbers between the BIOS calls. An encrypted one looks the same, but does not begin with this mark.
    if offset == 0x4000 && !cut(data, 0x4000, 0x4800).starts_with(b"\xff\xde\xff\xe7\xff\xde\xff\xe7") && entropy(cut(data, 0x4000, 0x4800)) > 7.6 {
        return Err("There is nothing to split: the start of this DS program is encrypted. The pipeline does not decrypt it.".into());
    }
    let mut main = data[from..to].to_vec();
    let mut rom = Rom::new(vec![], base, "ARM:LE:32:v5t", true);
    // The table that Nintendo's start-up code uses: what is packed, and which parts it copies elsewhere.
    if let Some(mark) = memchr::memmem::find(&main, b"\x21\x06\xc0\xde\xde\xc0\x06\x21").filter(|m| *m >= 28 && m.is_multiple_of(4)) {
        let [first, last, start, _, _, packed] = u32s::<6>(&main, mark - 28).unwrap_or_default();
        if packed != 0 {
            if packed <= base || packed as u64 > base as u64 + size as u64 {
                return Err(DAMAGED.into());
            }
            main = unpack(&main[..(packed - base) as usize])?;
            rom.notes.push("The main program was packed. Addresses are those after unpacking.".into());
        }
        let place = |x: u32| x.checked_sub(base).map(|x| x as usize).filter(|x| *x <= main.len());
        if let (Some(first), Some(last), Some(mut at)) = (place(first), place(last), place(start))
            && first <= last
            && (last - first).is_multiple_of(12)
        {
            for (i, row) in words(&main[first..last]).chunks(3).enumerate() {
                let (to, length, clear) = (row[0], row[1] as usize, row[2]);
                if at + length > main.len() {
                    break;
                }
                if length > 0 {
                    rom.parts.push(Part { name: format!("copied{i}"), at: to, body: main[at..at + length].to_vec(), shared: false, access: "rwx" });
                }
                if clear > 0 {
                    rom.plan.push(format!("block\tcopied{i}_bss\t{:x}\t{clear:x}\trwx", to as u64 + length as u64));
                }
                at += length;
            }
        }
    }
    main.resize(main.len().next_multiple_of(4), 0);
    rom.image = main;
    let mut left_out = 0;
    for i in 0..if table > 0 && table + table_size <= data.len() { table_size / 32 } else { 0 } {
        let [number, to, length, _, _, _, file, flags] = u32s::<8>(data, table + i * 32).ok_or_else(|| short(32))?;
        let file = file as usize * 8;
        if file + 8 > fat_size {
            left_out += 1;
            continue;
        }
        let [a, b] = u32s::<2>(data, fat + file).ok_or_else(|| short(8))?;
        let mut body = cut(data, a as usize, (b as usize).max(a as usize)).to_vec();
        if flags >> 24 & 1 == 1 {
            body = unpack(cut(&body, 0, (flags & 0xFFFFFF) as usize))?;
        }
        if !body.is_empty() && length > 0 {
            body.truncate(length as usize);
            rom.parts.push(Part { name: format!("ov{number:03}"), at: to, body, shared: true, access: "rwx" });
        }
    }
    if left_out > 0 {
        rom.notes.push(format!("{left_out} overlays had no file and were left out."));
    }
    let overlays: HashSet<String> = rom.parts.iter().filter(|p| p.shared).map(|p| p.name.clone()).collect();
    let count = rom.parts.iter().filter(|p| p.shared).count();
    if count > 0 {
        rom.notes.push(format!("{count} overlays: code that takes turns at the same addresses. Their functions have the overlay's name in front."));
    }
    rom.notes.push("Only the main processor's program. The second one (ARM7: sound, touch, wireless) was left out: replace it, do not port it.".into());
    rom.ram("IO", 0x04000000, 0x2000, "rwv");
    rom.ram("PALETTE", 0x05000000, 0x800, "rw");
    rom.ram("VRAM", 0x06000000, 0x8A4000, "rw");
    rom.ram("OAM", 0x07000000, 0x800, "rw");
    rom.ram("MAIN_RAM", 0x02000000, 0x400000, "rwx");
    rom.label(0x04000000, "REG_DISPCNT  REG_DISPSTAT REG_VCOUNT");
    rom.label(0x04000130, "REG_KEYINPUT REG_KEYCNT");
    rom.label(0x04000208, "REG_IME    REG_IE  REG_IF");
    rom.code(entry & !1, if entry & 1 == 1 { 'T' } else { 'A' }, "entry", "-");
    let always: Vec<String> = std::iter::once("-".to_owned()).chain(rom.parts.iter().filter(|p| !p.shared).map(|p| p.name.clone())).collect();
    let starts = arm_functions(&rom.views(), &|n| always.iter().cloned().chain(overlays.get(n).cloned()).collect());
    rom.starts(starts);
    Ok(rom)
}

/// Overlays of a DS take turns at the same addresses. So that each of their functions is known by a number of its own, that number has the overlay in it:
/// 64 + overlay in the upper 10 bits, and below it the place in the 4 MB of main memory. No code of the console is at such an address. gba.rs has the same rule.
const FIRST_NUMBER: u64 = 0x1000_0000;
/// The fast memory for code is at the end of that range: overlays in the main memory do not reach that far.
const FAST: u64 = 0x3F_8000;

/// The number of an address in an overlay. None: the recorder has no room for such a part.
pub fn overlay_number(overlay: u32, at: u64) -> Option<u64> {
    (overlay < 950 && (0x01FF_8000..0x023F_0000).contains(&at)).then_some((64 + overlay as u64) << 22 | at & 0x3F_FFFF)
}

/// The overlay in such a number. None: it is an ordinary address.
pub fn overlay_of(number: u64) -> Option<u32> {
    (number >= FIRST_NUMBER).then(|| (number >> 22) as u32 - 64)
}

/// Where that is when the program runs.
pub fn overlay_place(number: u64) -> u64 {
    match number & 0x3F_FFFF {
        _ if number < FIRST_NUMBER => number,
        low if low >= FAST => 0x01C0_0000 | low,
        low => 0x0200_0000 | low,
    }
}

/// The overlay and the address in `ov005::021d0d80`, as Ghidra writes it.
pub fn overlay_address(text: &str) -> Option<(u32, u64)> {
    let (name, at) = text.split_once("::")?;
    Some((name.strip_prefix("ov")?.parse().ok()?, u64::from_str_radix(at, 16).ok()?))
}

// ---------------------------------------------------------------- 6502 (NES)

pub fn nes(data: &[u8]) -> Res<Rom> {
    if !data.starts_with(b"NES\x1a") || data.len() < 16 {
        return Err("This NES file has no iNES header, so its memory layout is unknown.".into());
    }
    let mapper = data[6] >> 4 | data[7] & 0xF0;
    let start = 16 + if data[6] & 4 != 0 { 512 } else { 0 };
    let size = data[4] as usize * 0x4000;
    let prg = cut(data, start, start + size);
    if prg.is_empty() || prg.len() != size {
        return Err("This NES file is shorter than its header says.".into());
    }
    let bank = match mapper { 1 | 2 | 71 => 0x4000, 4 | 206 => 0x2000, 7 | 11 | 34 | 66 => 0x8000, _ => 0 };
    let (fixed, banks) = if prg.len() <= 0x8000 { // no switching of code
        (prg, vec![])
    } else if bank > 0 {
        let (rest, fixed) = prg.split_at(prg.len() - if bank == 0x8000 { 0x8000 } else { 0x4000 });
        (fixed, rest.chunks(bank).collect::<Vec<_>>())
    } else {
        return Err(format!("This game switches its code with mapper {mapper}, which this pipeline does not know. Known: 0, 3, 1, 2, 4, 7, 11, 34, 66, 71, 206."));
    };
    let mut rom = Rom::new(fixed.to_vec(), 0x10000 - fixed.len() as u32, "6502:LE:16:default", false);
    rom.parts = banks.iter().enumerate().map(|(i, b)| Part { name: format!("bank{i:02}"), at: 0x8000, body: b.to_vec(), shared: true, access: "rwx" }).collect();
    rom.notes.push("NES games were written in assembly. Expect rough pseudo-C: compare every function with the running game.".into());
    if !banks.is_empty() {
        let more = if bank == 0x2000 { ", but some may run at A000 or C000. Their jumps then look wrong." } else { ". A call from one bank to another is not resolved." };
        rom.notes.push(format!("Mapper {mapper}: {} switched banks. All are shown at 8000{more}", banks.len()));
    }
    rom.ram("RAM", 0, 0x800, "rwx");
    rom.ram("PPU", 0x2000, 8, "rwv");
    rom.ram("APU_IO", 0x4000, 0x20, "rwv");
    rom.ram("SAVE", 0x6000, 0x2000, "rwx");
    for (i, n) in "PPUCTRL PPUMASK PPUSTATUS OAMADDR OAMDATA PPUSCROLL PPUADDR PPUDATA".split(' ').enumerate() {
        rom.plan.push(format!("label\t{:x}\t{n}", 0x2000 + i));
    }
    for (at, n) in [(0x4014, "OAMDMA"), (0x4015, "APU_STATUS"), (0x4016, "JOY1"), (0x4017, "JOY2")] {
        rom.plan.push(format!("label\t{at:x}\t{n}"));
    }
    let parts: Vec<(String, usize, &[u8])> = banks.iter().enumerate().map(|(i, b)| (format!("bank{i:02}"), 0x8000, *b)).collect();
    let main = ("-".to_owned(), 0x10000 - fixed.len(), fixed);
    let switched = if !banks.is_empty() && bank == 0x8000 { parts.as_slice() } else { &[] };
    for (part, _, body) in std::iter::once(&main).chain(switched) {
        for (i, name) in ["nmi", "reset", "irq"].iter().enumerate() {
            let at = u16_at(body, body.len() - 6 + i * 2).unwrap_or(0) as usize;
            if at >= 0x8000 && at >= 0x10000 - body.len() {
                rom.code(at as u32, '-', name, part);
            }
        }
    }
    for (part, at, body) in std::iter::once(&main).chain(&parts) {
        // Targets of JSR that come right after the end of another routine.
        let mut hits = BTreeSet::new();
        for x in body.windows(3).filter(|x| x[0] == 0x20) {
            let Some(to) = (u16_at(x, 1).unwrap_or(0) as usize).checked_sub(*at).filter(|to| (3..body.len()).contains(to)) else { continue };
            if matches!(body[to - 1], 0x60 | 0x40) || matches!(body[to - 3], 0x4C | 0x6C) {
                hits.insert(to + at);
            }
        }
        hits.into_iter().for_each(|h| rom.code(h as u32, '-', "-", part));
    }
    Ok(rom)
}

// ---------------------------------------------------------------- 68000 (Genesis / Mega Drive)

pub fn genesis(data: &[u8], interleaved: bool) -> Res<Rom> {
    let mut data = data.to_vec();
    if interleaved { // .smd: a 512-byte header, then blocks of 8 KB odd bytes and 8 KB even bytes
        data = cut(&data, 512, data.len()).as_chunks::<0x4000>().0.iter().flat_map(|b| (0..0x2000).flat_map(|i| [b[0x2000 + i], b[i]])).collect();
    }
    if data.len() < 0x202 || memchr::memmem::find(&data[0x100..0x110], b"SEGA").is_none() {
        return Err("This is not a Genesis ROM: there is no SEGA text at 0x100.".into());
    }
    data.truncate(0x400000);
    data.resize(data.len().next_multiple_of(2), 0);
    let long = data.len() as i64;
    let words: Vec<u16> = data.as_chunks::<2>().0.iter().map(|x| u16::from_be_bytes(*x)).collect();
    let vectors: Vec<u32> = (0..64).filter_map(|i| u32_be(&data, i * 4)).collect();
    let mut rom = Rom::new(data, 0, "68000:BE:32:default", false);
    rom.notes.push("The game's RAM shows up as ffff0000 to ffffffff, and sometimes as 00ff0000 to 00ffffff: both are the same memory.".into());
    rom.ram("RAM", 0xFFFF0000, 0x10000, "rwx");
    rom.ram("RAM_24BIT", 0xFF0000, 0x10000, "rwx");
    rom.ram("Z80_RAM", 0xA00000, 0x10000, "rwv");
    rom.ram("IO", 0xA10000, 0x2000, "rwv");
    rom.ram("VDP", 0xC00000, 0x20, "rwv");
    for (at, n) in [(0xC00000, "VDP_DATA"), (0xC00004, "VDP_CTRL"), (0xA10003, "JOY1_DATA"), (0xA10005, "JOY2_DATA"), (0xA11100, "Z80_BUSREQ"), (0xA11200, "Z80_RESET")] {
        rom.plan.push(format!("label\t{at:x}\t{n}"));
    }
    let names = [(1, "reset"), (2, "bus_error"), (3, "address_error"), (4, "illegal"), (26, "irq2_external"), (28, "irq4_hblank"), (30, "irq6_vblank")];
    let mut seen: HashSet<i64> = HashSet::new();
    for (i, name) in names.into_iter().chain((5..48).filter(|n| !names.iter().any(|x| x.0 == *n)).map(|n| (n, "-"))) {
        let at = vectors[i] as i64;
        if (0x200..long).contains(&at) && at % 2 == 0 && seen.insert(at) {
            rom.code(at as u32, '-', name, "-");
        }
    }
    let starts = |at: i64| { // right after the end of another routine, or it saves registers first
        if !(0x200..long).contains(&at) || at % 2 != 0 {
            return false;
        }
        let i = at as usize >> 1;
        matches!(words[i - 1], 0x4E75 | 0x4E73) || matches!(words[i - 2], 0x6000 | 0x4EFA) || words[i - 3] == 0x4EF9 || matches!(words[i], 0x48E7 | 0x4E56)
    };
    for i in 0x100..words.len().saturating_sub(2) {
        let (w, next) = (words[i], i as i64 * 2 + 2);
        let at = if w == 0x4EB9 {
            (words[i + 1] as i64) << 16 | words[i + 2] as i64
        } else if matches!(w, 0x4EBA | 0x6100) {
            next + words[i + 1] as i16 as i64
        } else if w >> 8 == 0x61 && w & 0xFF != 0xFF {
            next + w as u8 as i8 as i64
        } else {
            continue;
        };
        if !seen.contains(&at) && starts(at) {
            seen.insert(at);
            rom.code(at as u32, '-', "-", "-");
        }
    }
    Ok(rom)
}

/// What Ghidra needs to open this ROM, or None when Ghidra can open the file itself. `memory`: the running game, see `copied_later`.
pub fn prepare(path: &Path, platform: &str, memory: &str) -> Res<Option<Rom>> {
    if platform == "3ds" && ending(path) != ".3dsx" { // too large to read as a whole
        return crate::ctr::prepare(path).map(Some);
    }
    if !matches!(platform, "gba" | "nds" | "nes" | "genesis") {
        return Ok(None);
    }
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match platform {
        "gba" => gba(&data, memory),
        "nds" => nds(&data),
        "nes" => nes(&data),
        _ => genesis(&data, ending(path) == ".smd" && memchr::memmem::find(cut(&data, 0x100, 0x110), b"SEGA").is_none()),
    }
    .map(Some)
}

/// Write the files for PrepareRom.java. Returns the file to import, the import options and the scripts.
pub fn ghidra_arguments(rom: &Rom, name: &str, folder: &Path) -> Res<(PathBuf, Vec<String>, Vec<String>)> {
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || "_.-".contains(c) { c } else { '_' }).collect();
    let (image, plan) = (folder.join(name + ".rom"), folder.join("plan.txt"));
    let save = |file: &Path, data: &[u8]| fs::write(file, data).map_err(|e| format!("{}: {e}", file.display()));
    save(&image, &rom.image)?;
    let mut text = format!("main\t{}\n", if rom.writable { "ram" } else { "rom" });
    for p in &rom.parts {
        let file = folder.join(&p.name);
        save(&file, &p.body)?;
        text += &format!("part\t{}\t{:x}\t{}\t{}\t{}\n", p.name, p.at, file.display(), if p.shared { "shared" } else { "own" }, p.access);
    }
    text.extend(rom.plan.iter().flat_map(|line| [line, "\n"]));
    write_text(&plan, &text)?;
    let import = ["-loader", "BinaryLoader", "-loader-baseAddr", &format!("0x{:x}", rom.base), "-processor", rom.processor, "-preScript", "PrepareRom.java", &plan.to_string_lossy()].map(str::to_owned).to_vec();
    Ok((image, import, vec!["-postScript".into(), "FinishRom.java".into()]))
}

#[cfg(test)]
#[path = "roms_tests.rs"]
mod tests;
