//! rom2rust identify: which ROM is this, and which known one is it made from?
//!
//! Two ROMs of one family share functions, even when every one of them has moved. So each function gets a fingerprint of its code without the
//! places that it calls, and the ROMs are compared by these. When the relative has names (its .elf, .map or .sym is next to it), the functions
//! that are the same here get them too, in names.tsv.
//!
//! What was seen before is kept in output/known: only fingerprints and names, nothing of the game itself.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use blake2::Blake2b;
use blake2::digest::consts::U8;
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::bytes::{cut, hex, short, u16_at, u32_at, u32s, words};
use crate::common::{self, Res, commas, ending, file_name, stem};
use crate::{flame, intake, json, record, roms};

/// Of the fingerprints. Older ones are made again when their ROM is given.
const VERSION: u32 = 3;
const KINDS: [&str; 4] = [".gba", ".nds", ".gb", ".gbc"];

/// SHA-1 of the unchanged games that hacks are usually made from, as pret's disassemblies name them.
const ORIGINAL: [(&str, &str); 19] = [
    ("f3ae088181bf583e55daf962a92bb46f4f1d07b7", "Pokemon Emerald (USA, Europe)"),
    ("41cb23d8dccc8ebd7c649cd8fbb58eeace6e2fdc", "Pokemon FireRed (USA)"),
    ("dd5945db9b930750cb39d00c84da8571feebf417", "Pokemon FireRed (USA, Europe) Rev 1"),
    ("574fa542ffebb14be69902d1d36f1ec0a4afd71e", "Pokemon LeafGreen (USA)"),
    ("7862c67bdecbe21d1d69ce082ce34327e1c6ed5e", "Pokemon LeafGreen (USA, Europe) Rev 1"),
    ("f28b6ffc97847e94a6c21a63cacf633ee5c8df1e", "Pokemon Ruby (USA, Europe)"),
    ("610b96a9c9a7d03d2bafb655e7560ccff1a6d894", "Pokemon Ruby (USA, Europe) Rev 1"),
    ("5b64eacf892920518db4ec664e62a086dd5f5bc8", "Pokemon Ruby (USA, Europe) Rev 2"),
    ("3ccbbd45f8553c36463f13b938e833f652b793e4", "Pokemon Sapphire (USA, Europe)"),
    ("4722efb8cd45772ca32555b98fd3b9719f8e60a9", "Pokemon Sapphire (USA, Europe) Rev 1"),
    ("89b45fb172e6b55d51fc0e61989775187f6fe63c", "Pokemon Sapphire (USA, Europe) Rev 2"),
    ("ea9bcae617fdf159b045185467ae58b2e4a48b9a", "Pokemon Red (USA, Europe)"),
    ("d7037c83e1ae5b39bde3c30787637ba1d4c48ce2", "Pokemon Blue (USA, Europe)"),
    ("cc7d03262ebfaf2f06772c1a480c7d9d5f4a38e1", "Pokemon Yellow (USA, Europe)"),
    ("d8b8a3600a465308c9953dfa04f0081c05bdcb94", "Pokemon Gold (USA, Europe)"),
    ("49b163f7e57702bc939d642a18f591de55d92dae", "Pokemon Silver (USA, Europe)"),
    ("f4cd194bdee0d04ca4eac29e09b8e4e9d818c133", "Pokemon Crystal (USA, Europe)"),
    ("f2f52230b536214ef7c9924f483392993e226cfb", "Pokemon Crystal (USA, Europe) Rev 1"),
    ("0862ec35b24de5c7e2dcb88c9eea0873110d755c", "Pokemon Platinum (USA)"),
];

/// (address, fingerprint, name or "", bytes)
type Function = (u64, String, String, usize);

/// What is known about a ROM.
#[derive(Serialize, Deserialize, Clone)]
pub struct Known {
    version: u32,
    pub sha1: String,
    file: String,
    platform: String,
    title: String,
    code: String,
    revision: u8,
    bytes: usize,
    symbols: Option<(String, u64)>,
    pieces: Vec<String>,
    pub functions: Vec<Function>,
}

pub fn known(root: &Path) -> PathBuf {
    flame::output(root).join("known")
}

fn mark(data: &[u8]) -> String {
    hex(&Blake2b::<U8>::digest(data))
}

/// The fingerprint of the code up to its first return, and how many bytes that is. Its calls are blanked, as these change when code moves.
fn function(data: &[u8], thumb: bool) -> Option<(String, usize)> {
    let mut body: Vec<u8> = vec![];
    let done = |body: &[u8], size: usize| (body.len() >= 16).then(|| (mark(body), size)); // the smallest ones are the same everywhere
    if !thumb {
        for (i, h) in words(data).into_iter().enumerate() {
            let call = h & 0x0F000000 == 0x0B000000 || h & 0xFE000000 == 0xFA000000;
            body.extend(if call { h & 0xFF000000 } else { h }.to_le_bytes());
            if h & 0xFFFF8000 == 0xE8BD8000 || h & 0xFFFFFFF0 == 0xE12FFF10 { // ldmfd sp!, {.., pc}, or bx
                return done(&body, (i + 1) * 4);
            }
        }
        return None;
    }
    let (code, mut i) = (crate::bytes::code(data), 0);
    while i < code.len() {
        let h = code[i];
        i += 1;
        if h & 0xF800 == 0xF000 && code.get(i).is_some_and(|x| x & 0xE800 == 0xE800) { // a call: two halves
            body.extend([0x00, 0xF0, 0x00, 0xF8]);
            i += 1;
            continue;
        }
        body.extend(h.to_le_bytes());
        if h & 0xFF00 == 0xBD00 || h & 0xFF87 == 0x4700 { // pop {.., pc}, or bx
            return done(&body, i * 2);
        }
    }
    None
}

/// Samples of pictures, text and the like. Where they start depends on the content, so they are found again when everything has moved.
fn pieces(data: &[u8]) -> Vec<String> {
    let mut found: Vec<String> = memchr::memchr_iter(0xA7, data).filter(|i| i % 4 == 0).map(|i| cut(data, i, i + 48)).filter(|x| x.iter().collect::<HashSet<_>>().len() >= 12).map(mark).collect();
    found.sort();
    found.dedup();
    found
}

/// {address: (fingerprint, bytes)}
type Marks = BTreeMap<u64, (String, usize)>;

/// Pieces between two returns, with the places of calls and jumps blanked. The address is the place in the file.
fn game_boy(data: &[u8]) -> Marks {
    let (mut found, mut start) = (Marks::new(), 0);
    for end in memchr::memchr_iter(0xC9, data).map(|i| i + 1) {
        let body = &data[start..end];
        if (12..=2048).contains(&body.len()) {
            let (mut plain, mut i) = (vec![], 0);
            while i < body.len() {
                plain.push(body[i]);
                i += if matches!(body[i], 0xCD | 0xC3 | 0xC4 | 0xCC | 0xD4 | 0xDC) && i + 2 < body.len() { 3 } else { 1 };
            }
            found.insert(start as u64, (mark(&plain), body.len()));
        }
        start = end;
    }
    found
}

pub fn fingerprints(data: &[u8], platform: &str) -> Res<Marks> {
    let _step = record::step("relatives: fingerprints");
    if platform == "gbc" {
        return Ok(game_boy(data));
    }
    let rom = if platform == "gba" {
        roms::gba(data, "")?
    } else if cut(data, 0x20, 0x24) == b"\0\x40\0\0" && roms::entropy(cut(data, 0x4000, 0x4800)) > 7.6 {
        let mut data = data.to_vec();
        let end = data.len().clamp(0x4000, 0x4800);
        data[0x4000..end].fill(0); // the encrypted start of the program. It is left out, not decrypted
        roms::nds(&data)?
    } else {
        roms::nds(data)?
    };
    let mut parts: HashMap<&str, (u32, &[u8])> = HashMap::from([("-", (rom.base, rom.image.as_slice()))]);
    rom.parts.iter().for_each(|p| { parts.insert(&p.name, (p.at, &p.body)); });
    let mut found = Marks::new();
    for line in &rom.plan {
        let ["code", part, address, mode, _] = line.split('\t').collect::<Vec<_>>()[..] else { continue };
        let (base, body) = parts[part];
        let mut place = u64::from_str_radix(address, 16).unwrap_or(0);
        let at = (place as usize).wrapping_sub(base as usize);
        if let Some(mark) = function(cut(body, at, at.saturating_add(4096)), mode == "T") {
            while found.get(&place).is_some_and(|x| *x != mark) { // parts of a DS game can share their addresses: the first one keeps it, the others only count
                place += 1 << 32;
            }
            found.insert(place, mark);
        }
    }
    Ok(found)
}

/// {name: (address, bytes, "function", "object" or "")} of a 32-bit .elf, of a .sym file as pret publishes them, or of a linker's .map (without sizes).
pub fn symbols(path: &Path) -> Res<IndexMap<String, (u64, u32, &'static str)>> {
    static SYM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^([0-9a-f]{8}) [gl] ([0-9a-f]{8}) (\w+)$").unwrap());
    static MAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^ +0x0*([0-9a-f]{7,8}) +([A-Za-z_]\w*)$").unwrap());
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = IndexMap::new();
    if data.starts_with(b"\x7fELF\x01") {
        let (table, size, count) = (u32_at(&data, 0x20).ok_or_else(|| short(4))? as usize, u16_at(&data, 0x2E).ok_or_else(|| short(4))? as usize, u16_at(&data, 0x30).ok_or_else(|| short(4))? as usize);
        let parts = (0..count).map(|i| u32s::<10>(&data, table + i * size).ok_or_else(|| short(40))).collect::<Res<Vec<_>>>()?;
        for p in parts.iter().filter(|p| p[1] == 2) { // a table of symbols
            let names = parts.get(p[6] as usize).ok_or("list index out of range")?[4] as usize;
            for s in cut(&data, p[4] as usize, p[4] as usize + p[5] as usize).as_chunks::<16>().0 {
                let [name, at, length] = u32s::<3>(s, 0).unwrap_or_default();
                let (info, section) = (s[12] & 15, u16_at(s, 14).unwrap_or(0));
                if name == 0 || section == 0 || section >= 0xFF00 || info >= 3 {
                    continue;
                }
                let text: String = data.iter().skip(names + name as usize).take_while(|b| **b != 0).map(|b| if b.is_ascii() { *b as char } else { '\u{fffd}' }).collect();
                if !text.is_empty() && !text.starts_with(['$', '.']) {
                    out.entry(text).or_insert((if info == 2 { at & !1 } else { at } as u64, length, ["", "object", "function"][info as usize]));
                }
            }
        }
        return Ok(out);
    }
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
    let number = |x: &str| u32::from_str_radix(x, 16).unwrap_or(0);
    for m in SYM.captures_iter(&text) {
        out.entry(m[3].to_owned()).or_insert((number(&m[1]) as u64, number(&m[2]), ""));
    }
    for m in MAP.captures_iter(&text) {
        out.entry(m[2].to_owned()).or_insert((number(&m[1]) as u64, 0, ""));
    }
    Ok(out)
}

pub fn symbols_of(rom: &Path) -> Option<PathBuf> {
    ["elf", "sym", "map"].iter().map(|e| rom.with_extension(e)).find(|p| p.is_file())
}

/// The ROM's name, content and platform. It may be the only ROM in a .zip.
pub(crate) fn open(path: &Path) -> Res<(String, Vec<u8>, &'static str)> {
    let failed = |e: String| format!("{}: {e}", path.display());
    let (mut name, mut data) = (file_name(path), None);
    if ending(path) == ".zip" {
        let mut zip = zip::ZipArchive::new(fs::File::open(path).map_err(|e| failed(e.to_string()))?).map_err(|_| "File is not a zip file")?;
        let inside: Vec<String> = zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| KINDS.contains(&ending(Path::new(n)).as_str())).collect();
        let [one] = inside.as_slice() else { return Err(format!("{name} has {} ROMs in it. Give one ROM.", inside.len())) };
        let mut file = zip.by_name(one).map_err(|e| failed(e.to_string()))?;
        if file.size() > 1 << 29 {
            return Err(format!("{one} is too big for a ROM of this kind."));
        }
        let mut content = vec![];
        file.read_to_end(&mut content).map_err(|e| failed(e.to_string()))?;
        (name, data) = (file_name(Path::new(one)), Some(content));
    }
    let platform = match ending(Path::new(&name)).as_str() {
        ".gba" => "gba",
        ".nds" => "nds",
        ".gb" | ".gbc" => "gbc",
        _ => return Err(format!("Only these can be compared: {}, also in a .zip. For other files use `rom2rust intake`.", KINDS.join(" "))),
    };
    let data = match data { Some(d) => d, None => fs::read(path).map_err(|e| failed(e.to_string()))? };
    Ok((name, data, platform))
}

/// Read a file of `known`, whatever version wrote it.
fn read_known(file: &Path) -> Res<Known> {
    serde_json::from_slice(&fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?).map_err(|e| format!("{}: {e}", file.display()))
}

/// What is known about this ROM. It is worked out once, and again when names have come next to it.
pub fn study(root: &Path, path: &Path) -> Res<Known> {
    let _step = record::step("relatives: study");
    let (name, data, platform) = open(path)?;
    let sha = hex(&Sha1::digest(&data));
    let stamp = symbols_of(path).and_then(|s| Some((file_name(&s), fs::metadata(&s).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64)));
    let folder = known(root);
    let file = folder.join(format!("{sha}.json"));
    if file.is_file() {
        match read_known(&file) {
            Ok(old) if old.version == VERSION && (stamp.is_none() || old.symbols == stamp) => return Ok(old),
            _ => {} // of an older version, or damaged
        }
    }
    let (t, c, r) = match platform { "gba" => (0xA0, 0xAC, 0xBC), "nds" => (0, 0xC, 0x1E), _ => (0x134, 0x13F, 0x14C) };
    let marks = fingerprints(&data, platform)?;
    let mut names: HashMap<u64, String> = HashMap::new();
    if stamp.is_some() && let Some(sym) = symbols_of(path) {
        for (text, (at, _, kind)) in symbols(&sym)? {
            if kind != "object" && marks.contains_key(&at) {
                names.entry(at).or_insert(text);
            }
        }
    }
    let new = Known {
        version: VERSION, sha1: sha, file: name, platform: platform.into(), title: intake::ascii(cut(&data, t, c)), code: intake::ascii(cut(&data, c, c + 4)), revision: data.get(r).copied().unwrap_or(0),
        bytes: data.len(), symbols: stamp, pieces: pieces(&data), functions: marks.into_iter().map(|(at, (mark, size))| (at, mark, names.remove(&at).unwrap_or_default(), size)).collect(),
    };
    let text = json::compact(&serde_json::to_value(&new).map_err(|e| e.to_string())?);
    fs::create_dir_all(&folder).and_then(|()| fs::write(&file, text)).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(new)
}

/// Which of these go up, as many as possible. Two short functions can be the same by chance, but then they do not stand between the same neighbours.
fn in_order(places: &[usize]) -> Vec<usize> {
    let (mut ends, mut last, mut before): (Vec<usize>, Vec<usize>, Vec<Option<usize>>) = Default::default();
    for (i, x) in places.iter().enumerate() {
        let n = ends.partition_point(|e| e < x);
        if n < ends.len() { (ends[n], last[n]) = (*x, i) } else { ends.push(*x); last.push(i) }
        before.push(n.checked_sub(1).map(|n| last[n]));
    }
    let (mut out, mut at) = (vec![], last.last().copied());
    while let Some(i) = at {
        out.push(i);
        at = before[i];
    }
    out.reverse();
    out
}

/// Which part of this ROM's functions the other has, which part of its pictures, text and other data, and names for this one.
pub fn compare(this: &Known, other: &Known) -> (f64, f64, BTreeMap<u64, String>) {
    fn count(k: &Known) -> HashMap<&str, usize> {
        let mut out = HashMap::new();
        k.functions.iter().for_each(|f| *out.entry(f.1.as_str()).or_default() += 1);
        out
    }
    let (a, b) = (count(this), count(other));
    let there: HashMap<&str, usize> = other.functions.iter().enumerate().map(|(i, f)| (f.1.as_str(), i)).filter(|(m, _)| b[m] == 1 && a.get(m) == Some(&1)).collect();
    let pairs: Vec<(usize, usize)> = this.functions.iter().enumerate().filter_map(|(i, f)| Some((i, *there.get(f.1.as_str())?))).collect();
    let pairs: Vec<(usize, usize)> = in_order(&pairs.iter().map(|x| x.1).collect::<Vec<_>>()).into_iter().map(|i| pairs[i]).collect();
    // A short one also needs a neighbour that is the same: by itself it can be the same by chance.
    let both: HashSet<(usize, usize)> = pairs.iter().copied().collect();
    let sure = pairs.iter().filter(|(i, j)| this.functions[*i].3 >= 48 || *i > 0 && *j > 0 && both.contains(&(i - 1, j - 1)) || both.contains(&(i + 1, j + 1)));
    let names = sure.map(|(i, j)| (this.functions[*i].0, other.functions[*j].2.clone())).filter(|x| !x.1.is_empty()).collect();
    let (data, theirs): (HashSet<&String>, HashSet<&String>) = (this.pieces.iter().collect(), other.pieces.iter().collect());
    let part = |n: usize, of: usize| n as f64 / of.max(1) as f64;
    (part(a.keys().filter(|m| b.contains_key(*m)).count(), a.len()), part(data.intersection(&theirs).count(), data.len()), names)
}

/// Names for this ROM's functions: from its own symbols, or else from the known ROM that has the most of them.
pub fn names(root: &Path, path: &Path) -> Res<BTreeMap<u64, String>> {
    let this = study(root, path)?;
    let own: BTreeMap<u64, String> = this.functions.into_iter().filter(|f| !f.2.is_empty()).map(|f| (f.0, f.2)).collect();
    let file = known(root).join(format!("{}.names.tsv", this.sha1));
    if !own.is_empty() || !file.is_file() {
        return Ok(own);
    }
    Ok(common::any_text(&file)?.lines().filter_map(|x| x.split_once('\t')).filter_map(|(at, name)| Some((u64::from_str_radix(at, 16).ok()?, name.to_owned()))).collect())
}

/// `places` are other ROMs, or folders with ROMs, to compare with as well.
pub fn identify(root: &Path, path: &Path, places: &[PathBuf]) -> Res<String> {
    let _step = record::step("relatives: identify");
    let (this, mut said) = (study(root, &common::resolve(path).map_err(|e| format!("{}: {e}", path.display()))?)?, vec![]);
    for place in places {
        for p in if place.is_dir() { common::all_below(&common::plain(place)) } else { vec![place.clone()] } {
            if p.is_file() && (KINDS.contains(&ending(&p).as_str()) || ending(&p) == ".zip") {
                match common::resolve(&p).map_err(|e| format!("{}: {e}", p.display())).and_then(|full| study(root, &full)) {
                    Err(e) if p == *place => return Err(e),
                    Err(e) => said.push(format!("Left out {}: {e}", file_name(&p))),
                    Ok(_) => {}
                }
            }
        }
    }
    let folder = known(root);
    let mut near = vec![];
    for e in fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| ending(p) == ".json" && stem(p) != this.sha1) {
        let Ok(other) = read_known(&e) else { continue }; // of an older version
        if other.platform == this.platform && other.version == VERSION {
            near.push((compare(&this, &other), other));
        }
    }
    near.sort_by(|((a, b, _), _), ((c, d, _), _)| (-a - b).total_cmp(&(-c - d)));
    let original = ORIGINAL.iter().find(|x| x.0 == this.sha1);
    let named = this.functions.iter().filter(|f| !f.2.is_empty()).count();
    let mut out = vec![
        format!("{} ({}, revision {}), {:.1} MB, SHA-1 {}", this.title, this.code, this.revision, this.bytes as f64 / (1 << 20) as f64, this.sha1),
        original.map_or("Not one of the unchanged games in the list.".into(), |x| format!("This is the unchanged {}.", x.1)),
        format!("{} functions have a fingerprint{}", commas(this.functions.len()), if this.symbols.is_some() { format!(", {} of them a name from its own symbols.", commas(named)) } else { ".".into() }),
        String::new(),
    ];
    near.retain(|((code, data, _), _)| code.max(*data) >= 0.02);
    out.push(if near.is_empty() { "No known ROM shares more than 2% of its code or data. Give more of them: rom2rust identify ROM FOLDER" } else { "Closest known ROMs:" }.into());
    for ((code, data, names), k) in near.iter().take(5) {
        let names = if names.is_empty() { String::new() } else { format!(". It names {}", commas(names.len())) };
        out.push(format!("  {}: has {:.0}% of this ROM's functions, and {:.0}% of its pictures, text and other data{names}", k.file, code * 100.0, data * 100.0));
    }
    if near.first().is_some_and(|((code, data, _), _)| *data > 0.2 && 0.2 > *code) {
        out.push("  Much of the data is the same, but not the code: one of them was built again from source, with another compiler or many changes.".into());
    }
    if let Some(((_, _, names), k)) = near.iter().rev().max_by_key(|x| x.0.2.len()).filter(|x| !x.0.2.is_empty()) {
        let to = folder.join(format!("{}.names.tsv", this.sha1));
        fs::write(&to, names.iter().map(|(at, name)| format!("{at:x}\t{name}\n")).collect::<String>()).map_err(|e| format!("{}: {e}", to.display()))?;
        out.push(format!("Names from {}: {}", k.file, to.display()));
    }
    out.extend(said);
    Ok(out.join("\n"))
}
