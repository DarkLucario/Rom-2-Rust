//! The program of a decrypted 3DS game (.cci, .3ds, .cxi, .app) with the modules that it loads while it runs, for Ghidra.
//!
//! Only the program and the list of files are read, never the whole cartridge: it can be 4 GB. Encrypted games are refused, never decrypted.
pub mod cro;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::bytes::{cut, u32_at, u32s, words};
use crate::common::Res;
use crate::intake::read_at;
use crate::roms::{Part, Rom, Start, arm_functions_among, unpack};
use cro::{Kind, Module, Want};

const PAGE: usize = 0x1000;
/// The program's memory ends here: the heap follows.
const PROGRAM_END: u64 = 0x0400_0000;
const LARGEST: u64 = 0x0400_0000;
/// Modules are put from here on, up to the heap. No game uses this memory.
const MODULES: u32 = 0x0200_0000;
const HEAP: u32 = 0x0800_0000;
const DAMAGED: &str = "The 3DS header does not describe a program. The file may be damaged or cut off.";

/// A piece of the program in memory: address, whole pages, bytes that are used.
struct Segment {
    at: u32,
    pages: usize,
    used: usize,
}

impl Segment {
    fn read(head: &[u8], at: usize) -> Option<Segment> {
        let [at, pages, used] = u32s::<3>(head, at)?;
        let s = Segment { at, pages: (pages as usize).checked_mul(PAGE)?, used: used as usize };
        (at as usize % PAGE == 0 && s.used <= s.pages && at as u64 + s.pages as u64 <= PROGRAM_END).then_some(s)
    }

    fn end(&self) -> u32 {
        self.at + self.pages as u32
    }
}

/// Exactly this many bytes, or the file is cut off.
fn exact(path: &Path, at: u64, size: u64) -> Res<Vec<u8>> {
    let data = if size <= LARGEST { read_at(path, at, size)? } else { vec![] };
    if data.len() as u64 == size && size > 0 { Ok(data) } else { Err(DAMAGED.into()) }
}

/// Where the game itself starts in the file, and its header.
fn game(path: &Path) -> Res<(u64, Vec<u8>)> {
    let head = exact(path, 0, 0x200)?;
    let at = match cut(&head, 0x100, 0x104) {
        b"NCCH" => return Ok((0, head)),
        b"NCSD" => (u32_at(&head, 0x120).unwrap_or(0) as u64) << (9 + (head[0x18E] & 7)),
        _ => return Err("This 3DS file is not a cartridge (.cci, .3ds) or a program (.cxi, .app). Installable .cia files cannot be read yet: use one of those.".into()),
    };
    let head = exact(path, at, 0x200)?;
    if at == 0 || cut(&head, 0x100, 0x104) != b"NCCH" { Err(DAMAGED.into()) } else { Ok((at, head)) }
}

/// Names, places and sizes of the files of the game. Nothing when it has none.
fn files(path: &Path, at: u64) -> Res<Vec<(String, u64, u64)>> {
    if read_at(path, at, 4)? != b"IVFC" {
        return Ok(vec![]);
    }
    // the third level holds the files. It follows the checksums of the first, which fill one page in every known game.
    let level = at + PAGE as u64;
    let head = exact(path, level, 0x28)?;
    let [size, _, _, _, _, _, _, list, length, first] = u32s::<10>(&head, 0).ok_or(DAMAGED)?;
    if size != 0x28 {
        return Err("The list of files in this 3DS game cannot be read.".into());
    }
    let table = if length == 0 { vec![] } else { exact(path, level + list as u64, length as u64)? };
    let (mut out, mut i) = (vec![], 0);
    let long = |low: u32, high: u32| (high as u64) << 32 | low as u64;
    while let Some([from, from_high, low, high, _, name]) = u32s::<6>(&table, i + 8) {
        let text: Vec<u16> = crate::bytes::halves(cut(&table, i + 0x20, i + 0x20 + name as usize));
        out.push((String::from_utf16_lossy(&text), (level + first as u64).saturating_add(long(from, from_high)), long(low, high)));
        i += 0x20 + (name as usize).next_multiple_of(4);
    }
    Ok(out)
}

/// ARM instruction that never goes on with the next one: bx lr, pop {.., pc}, ldr pc, b.
fn leaves(w: u32) -> bool {
    w == 0xE12F_FF1E || w & 0xFFFF_8000 == 0xE8BD_8000 || w & 0xFFFF_F000 == 0xE49D_F000 || w >> 24 == 0xEA
}

/// A piece of memory with bytes in it.
struct Piece {
    name: String,
    at: u32,
    body: Vec<u8>,
    access: &'static str,
}

impl Piece {
    fn holds(&self, address: u32) -> bool {
        address >= self.at && ((address - self.at) as usize) < self.body.len()
    }
}

/// The piece at an address. They are in order and never overlap.
fn piece(all: &[Piece], address: u32) -> Option<usize> {
    all.partition_point(|p| p.at <= address).checked_sub(1).filter(|i| all[*i].holds(address))
}

/// Functions that only a pointer leads to, such as the virtual ones of C++. Many save no registers, so `arm_functions` leaves them out.
/// Here code and data are apart, so an address of code is a function when the one before it has ended there.
/// `sure`: numbers that are known to be addresses, as the game's own linker lists them. Any other odd number must lead to a Thumb function that saves its return address.
fn pointed(all: &[Piece], sure: &BTreeSet<u32>) -> BTreeSet<Start> {
    let begins = |w: u32, sure: bool| {
        let p = &all[piece(all, w)?];
        if !p.access.contains('x') {
            return None;
        }
        let at = (w - p.at) as usize & !1;
        if w & 1 == 1 {
            let half = |at: usize| crate::bytes::u16_at(&p.body, at);
            let first = half(at)?;
            let ended = || at < 2 || half(at - 2).is_some_and(|h| h & 0xFF87 == 0x4700 || h & 0xFF00 == 0xBD00 || h & 0xF800 == 0xE000 || h == 0 || h == 0x46C0);
            return (first & 0xFF00 == 0xB500 || sure && (first & 0xFF00 == 0xB400 || ended())).then_some((w - 1, 'T'));
        }
        let word = |at: usize| u32_at(&p.body, at);
        let ended = || at < 4 || word(at - 4).is_some_and(|b| leaves(b) || b >> 28 != 0xE); // after a function that ends, or after a constant
        (w % 4 == 0 && word(at)? >> 28 == 0xE && ended()).then_some((w, 'A'))
    };
    let known = sure.iter().filter_map(|w| begins(*w, true));
    // modules list all their addresses, so only the main program has to be searched
    let main = all.iter().filter(|p| p.at < MODULES).flat_map(|p| words(&p.body)).filter_map(|w| begins(w, false));
    known.chain(main).map(|(at, mode)| ("-".to_owned(), at, mode)).collect()
}

/// Letters, digits and _ only: for the name of a file and of a piece of memory.
fn plain(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(60).collect()
}

/// Gives every segment of the modules a place of its own: first the code of all modules, then their constants, variables and empty memory.
/// Each kind is one piece. Ghidra 12.2 goes through the whole list of pieces for every address that it looks at, so hundreds of them take it hours.
/// A segment can be moved away from the others of its module, because the game's own linker lists every address that leads from one to another.
/// Returns the pieces, and the address and size of the empty memory.
fn lay_out(modules: &mut [(Module, Vec<u8>)]) -> Res<(Vec<Piece>, Option<(u32, u32)>)> {
    let (mut next, mut pieces, mut empty) = (MODULES as u64, vec![], None);
    for (kind, name, access) in [(Kind::Code, "MODULES_CODE", "rx"), (Kind::Constants, "MODULES_CONSTANTS", "r"), (Kind::Variables, "MODULES_DATA", "rw"), (Kind::Empty, "MODULES_BSS", "rw")] {
        let (from, mut body) = (next, vec![]);
        for (m, file) in modules.iter_mut() {
            m.base = MODULES;
            for s in m.segments.iter_mut().filter(|s| s.kind == kind) {
                if kind != Kind::Empty {
                    body.extend_from_slice(cut(file, s.at as usize, s.at as usize + s.size as usize));
                    body.resize(body.len().next_multiple_of(PAGE), 0);
                }
                s.at = (next - MODULES as u64) as u32;
                next += (s.size as u64).next_multiple_of(PAGE as u64);
                if next > HEAP as u64 {
                    return Err("The modules of this 3DS game are too large to be shown beside each other.".into());
                }
            }
        }
        if kind == Kind::Empty {
            empty = (next > from).then_some((from as u32, (next - from) as u32));
        } else if !body.is_empty() {
            pieces.push(Piece { name: name.into(), at: from as u32, body, access });
        }
    }
    Ok((pieces, empty))
}

/// Writes the addresses that the modules and the main program (`own`) want from each other. Returns those addresses, and how many could not be written.
fn connect(modules: &[&Module], pieces: &mut [Piece]) -> (BTreeSet<u32>, usize) {
    let by_name: HashMap<&str, &Module> = modules.iter().rev().map(|m| (m.name.as_str(), *m)).collect();
    // The console looks through the modules in the order in which they were loaded: the main program first.
    let mut exports: HashMap<&str, u32> = HashMap::new();
    for m in modules {
        for (name, tag) in &m.exports {
            if let Some(at) = m.address(*tag) {
                exports.entry(name).or_insert(at);
            }
        }
    }
    let (mut sure, mut failed) = (BTreeSet::new(), 0);
    let mut write = |m: &Module, fix: &cro::Fix, target: Option<u32>| {
        let done = (|| {
            let to = m.address(fix.to)?;
            let value = target?.wrapping_add(fix.add);
            let p = &mut pieces[piece(pieces, to)?];
            let at = (to - p.at) as usize;
            let place = p.body.get_mut(at..at + 4)?;
            let number = match fix.how { 2 | 38 => value, 3 => value.wrapping_sub(to), _ => return None };
            place.copy_from_slice(&number.to_le_bytes());
            sure.insert(value);
            Some(())
        })();
        failed += done.is_none() as usize;
    };
    for m in modules {
        m.inside.iter().filter(|x| x.0.how != 0).for_each(|(fix, segment)| write(m, fix, m.start(*segment)));
        for (want, fixes) in &m.wants {
            let target = match want {
                Want::Named(name) => exports.get(name.as_str()).copied(),
                Want::Numbered(from, i) => by_name.get(from.as_str()).and_then(|m| m.address(*m.numbered.get(*i as usize)?)),
                Want::Place(from, tag) => by_name.get(from.as_str()).and_then(|m| m.address(*tag)),
            };
            fixes.iter().filter(|x| x.how != 0).for_each(|fix| write(m, fix, target));
        }
    }
    (sure, failed)
}

/// The names that the makers of the game gave to things that others use. One that several modules have gets the module's name in front.
fn names(modules: &[&Module]) -> BTreeMap<u32, String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    modules.iter().flat_map(|m| &m.exports).for_each(|x| *count.entry(x.0.as_str()).or_default() += 1);
    let mut out = BTreeMap::new();
    for m in modules {
        for (name, tag) in m.exports.iter().filter(|x| !x.0.is_empty() && x.0.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
            if let Some(at) = m.address(*tag) {
                out.entry(at).or_insert_with(|| if count[name.as_str()] > 1 && m.base != 0 { format!("{}_{name}", plain(&m.name)) } else { name.clone() });
            }
        }
    }
    out
}

pub fn prepare(path: &Path) -> Res<Rom> {
    let (at, head) = game(path)?;
    let unit = 9 + (head[0x18E] & 7);
    let place = |field: usize| (u32_at(&head, field).unwrap_or(0) as u64) << unit;
    if head[0x18F] & 4 == 0 {
        return Err("There is nothing to split: this 3DS game is encrypted. The pipeline does not decrypt it.".into());
    }
    if head[0x18D] & 2 == 0 || u32_at(&head, 0x180) == Some(0) || place(0x1A0) == 0 {
        return Err("There is nothing to split: this part of a 3DS game holds only data, no program.".into());
    }
    let about = exact(path, at + 0x200, 0x400)?;
    let part = |field| Segment::read(&about, field).ok_or(DAMAGED);
    let (text, fixed, data) = (part(0x10)?, part(0x20)?, part(0x30)?);
    let bss = u32_at(&about, 0x3C).unwrap_or(0);
    if text.used == 0 || text.end() > fixed.at || fixed.end() > data.at || data.at as u64 + data.used as u64 + bss as u64 > PROGRAM_END {
        return Err(DAMAGED.into());
    }

    let folder = at + place(0x1A0);
    let list = exact(path, folder, 0x200)?;
    let row = list[..0xA0].as_chunks::<16>().0.iter().find(|r| r.starts_with(b".code\0\0\0")).ok_or("There is nothing to split: this 3DS game has no .code file.")?;
    let [from, size] = u32s::<2>(row, 8).unwrap_or_default();
    let mut code = exact(path, folder + 0x200 + from as u64, size as u64)?;
    let packed = about[0xD] & 1 == 1;
    if packed {
        code = unpack(&code)?;
    }
    // The three pieces stand in the file one after another, each in whole pages. Only the last may stop earlier.
    if code.len() < text.pages + fixed.pages + data.used {
        return Err(DAMAGED.into());
    }
    let (run, rest) = code.split_at(text.pages);
    let (constants, rest) = rest.split_at(fixed.pages);
    let (run, constants, values) = (&run[..text.used & !3], &constants[..fixed.used], &rest[..data.used]);

    let mut pieces = vec![Piece { name: "PROGRAM".into(), at: text.at, body: run.to_vec(), access: "rx" }];
    for (name, at, body, access) in [("CONSTANTS", fixed.at, constants, "r"), ("DATA_RW", data.at, values, "rw")] {
        if !body.is_empty() {
            pieces.push(Piece { name: name.into(), at, body: body.to_vec(), access });
        }
    }
    let files = if place(0x1B0) == 0 { vec![] } else { files(path, at + place(0x1B0))? };
    let ending = |end: &'static str| files.iter().filter(move |f| f.0.to_lowercase().ends_with(end));
    let (mut modules, mut unread) = (vec![], vec![]);
    for (name, from, size) in ending(".cro") {
        let file = exact(path, *from, *size).unwrap_or_default();
        match Module::read(&file) {
            Some(m) if m.whole(&file) => modules.push((m, file)),
            _ => unread.push(name.as_str()),
        }
    }
    // The main program in the form of a module: which of its places have names, and what it wants from the modules.
    let own = ending(".crs").next().and_then(|(_, from, size)| Module::read(&exact(path, *from, *size).ok()?));
    if !modules.is_empty() && data.at as u64 + data.used as u64 + bss as u64 > MODULES as u64 {
        return Err("The main program of this 3DS game is so large that its modules find no place beside it.".into());
    }
    let (more, empty) = lay_out(&mut modules)?;
    pieces.extend(more);
    let linked: Vec<&Module> = own.iter().chain(modules.iter().map(|m| &m.0)).collect();
    let (sure, failed) = connect(&linked, &mut pieces);
    let known = names(&linked);

    let mut starts = pointed(&pieces, &sure);
    for p in pieces.iter().filter(|p| p.access.contains('x')) {
        let here = arm_functions_among(&[("-", p.at, &p.body[..p.body.len() & !3])], &|_| vec!["-".into()], p.at..p.at + p.body.len() as u32);
        starts.extend(here);
    }

    // Ghidra gets the main program's code as the program itself, and everything else as parts.
    let main = pieces.remove(0);
    let mut rom = Rom::new(main.body, text.at, "ARM:LE:32:v6", false);
    rom.plan.push("constants".into()); // Ghidra's own search for them did not end in an hour in a real game
    if packed {
        rom.notes.push("The main program was packed. Addresses are those after unpacking.".into());
    }
    let name = |s: &[u8]| s.iter().take_while(|b| b.is_ascii_graphic()).map(|b| *b as char).collect::<String>();
    rom.notes.push(format!("3DS game {} ({}): {} bytes of code, {} of constants, {} of variables.", name(cut(&head, 0x150, 0x160)), name(cut(&about, 0, 8)), run.len(), constants.len(), data.used as u64 + bss as u64));
    if !modules.is_empty() {
        let code: u32 = modules.iter().flat_map(|m| &m.0.segments).filter(|s| s.kind == Kind::Code).map(|s| s.size).sum();
        rom.notes.push(format!("{} modules (.cro) with {code} bytes of code, which the game loads while it runs. Their addresses, from 0x{MODULES:08x} on, were chosen here: the game puts them somewhere else.", modules.len()));
        let place = |m: &Module| m.segments.iter().position(|s| s.kind == Kind::Code).and_then(|i| m.start(i)).map_or("no code".into(), |at| format!("{at:08x}"));
        rom.notes.push(format!("Where the code of each module is: {}.", modules.iter().map(|(m, _)| format!("{} {}", plain(&m.name), place(m))).collect::<Vec<_>>().join(", ")));
    }
    if !known.is_empty() {
        rom.notes.push(format!("{} names come from the game's own lists of what its modules share.", known.len()));
    }
    if !unread.is_empty() {
        rom.notes.push(format!("INCOMPLETE: {} modules could not be read and were left out: {}.", unread.len(), unread.join(", ")));
    }
    if failed > 0 {
        rom.notes.push(format!("INCOMPLETE: {failed} addresses between the modules could not be filled in."));
    }

    if bss > 0 {
        rom.ram("BSS", data.at + data.used as u32, bss, "rw");
    }
    if let Some((at, size)) = empty {
        rom.ram("MODULES_BSS", at, size, "rw");
    }
    rom.ram("HEAP", HEAP, 0x0800_0000, "rw");
    rom.ram("SHARED", 0x1000_0000, 0x0400_0000, "rwv");
    rom.ram("LINEAR", 0x1400_0000, 0x0800_0000, "rw");
    rom.ram("VRAM", 0x1F00_0000, 0x60_0000, "rwv");
    rom.ram("DSP", 0x1FF0_0000, 0x8_0000, "rwv");
    rom.ram("CONFIG", 0x1FF8_0000, 0x1000, "rv");
    rom.ram("SHARED_PAGE", 0x1FF8_1000, 0x1000, "rv");
    rom.code(text.at, 'A', "entry", "-");
    // Exported code is a function when it is Thumb code, or when it looks like ARM code. The rest are variables.
    let within = |at: u32| text.at <= at && at < text.at + run.len() as u32 || piece(&pieces, at).is_some_and(|i| pieces[i].access == "rx");
    for (at, name) in &known {
        if !within(*at) {
            rom.plan.push(format!("label\t{at:x}\t{name}"));
        } else if at & !1 != text.at && (at & 1 == 1 || at % 4 == 0) {
            let start = ("-".to_owned(), at & !1, if at & 1 == 1 { 'T' } else { 'A' });
            starts.remove(&start);
            rom.code(start.1, start.2, name, "-");
        }
    }
    rom.starts(starts);
    rom.parts = pieces.into_iter().map(|p| Part { name: p.name, at: p.at, body: p.body, shared: false, access: p.access }).collect();
    Ok(rom)
}

#[cfg(test)]
#[path = "ctr_tests.rs"]
mod tests;
