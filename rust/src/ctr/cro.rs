//! Modules of a 3DS game (.cro): code that the game loads while it runs, much like a DLL. `static.crs` describes the main program in the same form.
//!
//! The console picks an address when it loads one. Here each segment gets an address of its own, so that all of them fit beside the main program
//! and every pointer between them leads to one place.
use crate::bytes::{cut, u32_at, u32s};

/// The first 0x80 bytes are checksums. The numbers of the header follow.
const HEAD: usize = 0x80;
const MOST: usize = 0x10_0000;

/// A place in a module: the number of its segment in the lowest four bits, then the distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tag(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Code,
    Constants,
    Variables,
    Empty,
}

#[derive(Debug)]
pub struct Segment {
    pub at: u32,
    pub size: u32,
    pub kind: Kind,
}

/// The address of something, to be written at `to`.
#[derive(Clone, Copy, Debug)]
pub struct Fix {
    pub to: Tag,
    pub how: u8,
    pub add: u32,
}

/// What a module needs from another one, and where that goes.
#[derive(Debug)]
pub enum Want {
    Named(String),
    Numbered(String, u32),
    Place(String, Tag),
}

#[derive(Debug)]
pub struct Module {
    pub name: String,
    /// Its segments are counted from here. 0 for the main program, whose segments hold whole addresses.
    pub base: u32,
    pub segments: Vec<Segment>,
    pub exports: Vec<(String, Tag)>,
    pub numbered: Vec<Tag>,
    pub wants: Vec<(Want, Vec<Fix>)>,
    /// Within the module: the segment that is pointed to.
    pub inside: Vec<(Fix, usize)>,
}

fn text(data: &[u8], at: u32) -> Option<String> {
    let rest = data.get(at as usize..)?;
    Some(String::from_utf8_lossy(&rest[..rest.iter().position(|b| *b == 0)?]).into_owned())
}

/// The rows of the table whose place and number of rows are at `field`.
fn rows<const N: usize>(data: &[u8], field: usize) -> Option<Vec<[u32; N]>> {
    let [at, count] = u32s::<2>(data, HEAD + field * 4)?;
    table(data, at, count)
}

fn table<const N: usize>(data: &[u8], at: u32, count: u32) -> Option<Vec<[u32; N]>> {
    if count as usize > MOST {
        return None;
    }
    (0..count as usize).map(|i| u32s::<N>(data, at as usize + i * N * 4)).collect()
}

impl Module {
    /// Nothing when this is no module, or a damaged one.
    pub fn read(data: &[u8]) -> Option<Module> {
        if cut(data, HEAD, HEAD + 4) != b"CRO0" {
            return None;
        }
        let segments = rows::<3>(data, 18)?.into_iter().map(|[at, size, kind]| {
            let kind = match kind { _ if size == 0 => Kind::Empty, 0 => Kind::Code, 1 => Kind::Constants, 2 => Kind::Variables, 3 => Kind::Empty, _ => return None };
            Some(Segment { at, size, kind })
        }).collect::<Option<Vec<_>>>()?;
        // All fixes for one thing follow each other. The last one is marked.
        let batch = |at: u32| {
            let mut out = vec![];
            for i in 0..MOST {
                let [to, how, add] = u32s::<3>(data, at as usize + i * 12)?;
                out.push(Fix { to: Tag(to), how: how as u8, add });
                if how >> 8 & 0xFF != 0 {
                    return Some(out);
                }
            }
            None
        };
        let mut wants = vec![];
        for [name, fixes] in rows::<2>(data, 32)? {
            wants.push((Want::Named(text(data, name)?), batch(fixes)?));
        }
        for [name, numbered, many, places, more] in rows::<5>(data, 28)? {
            let from = text(data, name)?;
            for [number, fixes] in table::<2>(data, numbered, many)? {
                wants.push((Want::Numbered(from.clone(), number), batch(fixes)?));
            }
            for [place, fixes] in table::<2>(data, places, more)? {
                wants.push((Want::Place(from.clone(), Tag(place)), batch(fixes)?));
            }
        }
        Some(Module {
            name: text(data, u32_at(data, HEAD + 16 * 4)?)?,
            base: 0,
            segments,
            exports: rows::<2>(data, 20)?.into_iter().map(|[name, to]| Some((text(data, name)?, Tag(to)))).collect::<Option<_>>()?,
            numbered: rows::<1>(data, 22)?.into_iter().map(|[to]| Tag(to)).collect(),
            wants,
            inside: rows::<3>(data, 42)?.into_iter().map(|[to, how, add]| (Fix { to: Tag(to), how: how as u8, add }, (how >> 8 & 0xFF) as usize)).collect(),
        })
    }

    /// Whether the file holds all that the module says. The main program's own description does not: its code is elsewhere.
    pub fn whole(&self, file: &[u8]) -> bool {
        self.segments.iter().all(|s| s.kind == Kind::Empty || s.at as u64 + s.size as u64 <= file.len() as u64)
    }

    /// Where a segment starts.
    pub fn start(&self, segment: usize) -> Option<u32> {
        self.segments.get(segment).and_then(|s| self.base.checked_add(s.at))
    }

    /// The end of a segment counts too: programs point there.
    pub fn address(&self, tag: Tag) -> Option<u32> {
        let (segment, far) = ((tag.0 & 15) as usize, tag.0 >> 4);
        self.start(segment).filter(|_| far <= self.segments[segment].size).and_then(|at| at.checked_add(far))
    }
}
