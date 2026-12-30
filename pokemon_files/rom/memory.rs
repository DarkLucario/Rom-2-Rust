//! Reads a third generation game from the original's own memory: for ports that were made from the ROM alone, where everything is where it always was.
//! Tables in the ROM are found by what is in them, so a translation, another revision or a hack that kept the format works too. Only the few places in
//! work memory are known by the game's code. A Pokemon whose checksum is wrong is not shown: with a wrong place there is nothing, never nonsense.
use super::facts::*;
use crate::base::screen::from_555;
use std::{borrow::Cow, collections::HashMap, sync::Arc};

pub trait Memory { fn read(&self, at: u32, out: &mut [u8]); fn write(&mut self, at: u32, data: &[u8]); }

/// Where one family of games keeps things. `blocks` are pointers, except in Ruby and Sapphire.
struct Places { codes: &'static [&'static str], party: u32, count: u32, blocks: [u32; 2], pointers: bool, flags: u32, mons: u32, outcome: u32, main: u32, in_battle: u32, header: u32,
    money: u32, key: Option<u32>, pockets: [(&'static str, u32, u32); 5], game_flags: u32, vars: u32, badge: u32, repel: u32, poison: Option<u32>, mirage: Option<u32>, beep: Option<u32> }
const PLACES: [Places; 3] = [
    Places { codes: &["BPE"], party: 0x020244EC, count: 0x020244E9, blocks: [0x03005D8C, 0x03005D90], pointers: true, flags: 0x02022FEC, mons: 0x02024084, outcome: 0x0202433A, main: 0x030022C0, in_battle: 0x439, header: 0x02037318,
        money: 0x490, key: Some(0xAC), pockets: [("ITEMS", 0x560, 30), ("BALLS", 0x650, 16), ("TMS", 0x690, 64), ("BERRIES", 0x790, 46), ("KEY", 0x5D8, 30)], game_flags: 0x1270, vars: 0x139C, badge: 0x867, repel: 0x4021, poison: Some(0x402B), mirage: Some(0x4024), beep: Some(0x020244D0) },
    Places { codes: &["BPR", "BPG"], party: 0x02024284, count: 0x02024029, blocks: [0x03005008, 0x0300500C], pointers: true, flags: 0x02022B4C, mons: 0x02023BE4, outcome: 0x02023E8A, main: 0x030030F0, in_battle: 0x439, header: 0x02036DFC,
        money: 0x290, key: Some(0xF20), pockets: [("ITEMS", 0x310, 42), ("BALLS", 0x430, 13), ("TMS", 0x464, 58), ("BERRIES", 0x54C, 43), ("KEY", 0x3B8, 30)], game_flags: 0xEE0, vars: 0x1000, badge: 0x820, repel: 0x4020, poison: None, mirage: None, beep: None },
    Places { codes: &["AXV", "AXP"], party: 0x03004360, count: 0x03004350, blocks: [0x02025734, 0x02024EA4], pointers: false, flags: 0x020239F8, mons: 0x02024A80, outcome: 0x02024D26, main: 0x03001770, in_battle: 0x43D, header: 0x0202E828,
        money: 0x490, key: None, pockets: [("ITEMS", 0x560, 20), ("BALLS", 0x600, 16), ("TMS", 0x640, 64), ("BERRIES", 0x740, 46), ("KEY", 0x5B0, 20)], game_flags: 0x1220, vars: 0x1340, badge: 0x807, repel: 0x4021, poison: Some(0x402B), mirage: Some(0x4024), beep: None },
];
const LINK: u32 = 2; const TRAINER: u32 = 8;

/// Offsets in the ROM. 0: not found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tables { pub species: usize, pub stats: usize, pub moves: usize, pub move_names: usize, pub items: usize, pub dex: usize, pub icons: usize, pub places: usize, pub short_places: usize, pub wild: usize }

fn code(c: char) -> u8 { match c { 'A'..='Z' => c as u8 - b'A' + 0xBB, '0'..='9' => c as u8 - b'0' + 0xA1, ' ' => 0, _ => 0xAC } }
fn coded(t: &str) -> Vec<u8> { t.chars().map(code).chain([0xFF]).collect() }
/// The game's letters. Accents become plain ones, everything else that the app cannot draw is left out.
pub fn letters(data: &[u8]) -> String {
    data.iter().take_while(|c| **c != 0xFF).filter_map(|c| Some(match *c {
        0 => ' ', c @ 0xA1..=0xAA => (c - 0xA1 + b'0') as char, c @ 0xBB..=0xD4 => (c - 0xBB + b'A') as char, c @ 0xD5..=0xEE => (c - 0xD5 + b'A') as char, 0x06 | 0x1B => 'E', 0xAB => '!', 0xAC => '?', 0xAD => '.', 0xAE => '-', 0xB3 | 0xB4 => '\'', 0xB5 => '♂', 0xB6 => '♀', 0xB8 => ',', 0xBA => '/', _ => return None })).collect::<String>().trim().into()
}
fn find(rom: &[u8], what: &[u8], good: impl Fn(usize) -> bool) -> usize {
    let mut at = 0;
    while let Some(i) = rom[at..].iter().position(|b| *b == what[0]) { let p = at + i; if rom[p..].starts_with(what) && good(p) { return p } at = p + 1 }
    0
}
fn word(rom: &[u8], at: usize) -> u32 { rom.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())) }
fn half(rom: &[u8], at: usize) -> u16 { rom.get(at..at + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().unwrap())) }
fn inside(rom: &[u8], pointer: u32) -> bool { pointer >> 25 == 4 && ((pointer & 0x1FF_FFFF) as usize) < rom.len() }

impl Tables {
    pub fn find(rom: &[u8]) -> Self {
        let mut t = Self::default();
        // Names are in the language of the game, numbers are not: only the numbers must fit.
        t.stats = find(rom, &[45, 49, 49, 45, 65, 65, 12, 3, 45], |p| p >= 28 && rom.get(p + 28..p + 34) == Some(&[60, 62, 63, 60, 80, 80])).saturating_sub(28);
        t.moves = find(rom, &[0, 40, 0, 100, 35], |p| p >= 12 && rom.get(p + 13..p + 17) == Some(&[50, 1, 100, 25])).saturating_sub(12);
        for (a, b) in [("BULBASAUR", "IVYSAUR"), ("BULBIZARRE", "HERBIZARRE"), ("BISASAM", "BISAKNOSP")] {
            if t.species == 0 { t.species = find(rom, &coded(a), |p| p >= 11 && rom[p + 11..].starts_with(&coded(b))).saturating_sub(11) }
        }
        for (a, b) in [("POUND", "KARATE CHOP"), ("ECRAS-FACE", "POING-KARATE"), ("PFUND", "KARATESCHLAG"), ("DESTRUCTOR", "GOLPE KARATE"), ("BOTTA", "COLPOKARATE")] {
            if t.move_names == 0 { t.move_names = find(rom, &coded(a), |p| p >= 13 && rom[p + 13..].starts_with(&coded(b)[..5])).saturating_sub(13) }
        }
        // An item has its own number after its name: 1, 2, 3 in a row, 44 bytes apart, and each with a text.
        let aligned = |good: &dyn Fn(usize) -> bool| (0..rom.len().saturating_sub(0x1000) / 4).map(|i| i * 4).find(|p| good(*p)).unwrap_or(0);
        t.items = aligned(&|p| half(rom, p + 44 + 14) == 1 && (2..8).all(|n| half(rom, p + 44 * n + 14) == n as u16) && inside(rom, word(rom, p + 44 + 20)) && inside(rom, word(rom, p + 88 + 20)));
        t.dex = find(rom, &[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8, 0], |p| p % 2 == 0 && (0..251).all(|n| half(rom, p + n * 2) == n as u16 + 1) && (252..387).contains(&half(rom, p + 276 * 2)));
        // 440 pictures, then a byte for each, then the colours: places with the numbers 0xDAC0, 0xDAC1 and so on.
        t.icons = aligned(&|p| half(rom, p + 2204) == 0xDAC0 && half(rom, p + 2212) == 0xDAC1 && [0, 4, 1756, 2200, 2208].iter().all(|o| inside(rom, word(rom, p + o))) && rom[p + 1760..p + 2200].iter().all(|b| *b < 6));
        t.wild = aligned(&|p| (0..24).all(|n| { let q = p + n * 20; half(rom, q + 2) == 0 && (0..4).any(|i| word(rom, q + 4 + i * 4) != 0) && (0..4).all(|i| { let w = word(rom, q + 4 + i * 4); w == 0 || w & 3 == 0 && inside(rom, w) && rom[(w & 0x1FF_FFFF) as usize] <= 100 && half(rom, (w & 0x1FF_FFFF) as usize + 2) == 0 && inside(rom, word(rom, (w & 0x1FF_FFFF) as usize + 4)) }) }));
        let points = |p: usize, name: &str| { let w = word(rom, p); inside(rom, w) && rom[(w & 0x1FF_FFFF) as usize..].starts_with(&coded(name)) };
        t.places = aligned(&|p| points(p + 4, "LITTLEROOT TOWN") && points(p + 12, "OLDALE TOWN"));
        t.short_places = aligned(&|p| points(p, "PALLET TOWN") && points(p + 4, "VIRIDIAN CITY"));
        t
    }
}

pub struct Gen3<M> { pub memory: M, rom: Cow<'static, [u8]>, pub tables: Tables, places: &'static Places, chart: Arc<Chart>, icons: HashMap<u16, Icon>,
    /// What the game runs while the player walks: learned the first time a step changes the place.
    map: Option<u32>, stood: Option<(u32, u32)> }

const ORDERS: [[u8; 4]; 24] = [[0, 1, 2, 3], [0, 1, 3, 2], [0, 2, 1, 3], [0, 3, 1, 2], [0, 2, 3, 1], [0, 3, 2, 1], [1, 0, 2, 3], [1, 0, 3, 2], [2, 0, 1, 3], [3, 0, 1, 2], [2, 0, 3, 1], [3, 0, 2, 1],
    [1, 2, 0, 3], [1, 3, 0, 2], [2, 1, 0, 3], [3, 1, 0, 2], [2, 3, 0, 1], [3, 2, 0, 1], [1, 2, 3, 0], [1, 3, 2, 0], [2, 1, 3, 0], [3, 1, 2, 0], [2, 3, 1, 0], [3, 2, 1, 0]];
/// The 48 bytes that are mixed up in memory, in the order growth, attacks, effort, the rest. The same again puts them back.
pub fn open(raw: &[u8; 100]) -> Option<[u8; 48]> {
    let (id, key) = (word(raw, 0), word(raw, 0) ^ word(raw, 4));
    let mut plain = [0; 48];
    for i in 0..12 { plain[i * 4..i * 4 + 4].copy_from_slice(&(word(raw, 32 + i * 4) ^ key).to_le_bytes()) }
    let sum = plain.chunks(2).fold(0u16, |s, c| s.wrapping_add(u16::from_le_bytes([c[0], c[1]])));
    if sum != half(raw, 28) { return None }
    let mut out = [0; 48];
    for (part, at) in ORDERS[id as usize % 24].iter().enumerate() { out[part * 12..part * 12 + 12].copy_from_slice(&plain[*at as usize * 12..*at as usize * 12 + 12]) }
    Some(out)
}
pub fn close(raw: &mut [u8; 100], open: &[u8; 48]) {
    let (id, key) = (word(raw, 0), word(raw, 0) ^ word(raw, 4));
    let mut plain = [0; 48];
    for (part, at) in ORDERS[id as usize % 24].iter().enumerate() { plain[*at as usize * 12..*at as usize * 12 + 12].copy_from_slice(&open[part * 12..part * 12 + 12]) }
    let sum = plain.chunks(2).fold(0u16, |s, c| s.wrapping_add(u16::from_le_bytes([c[0], c[1]])));
    raw[28..30].copy_from_slice(&sum.to_le_bytes());
    for i in 0..12 { let w = word(&plain, i * 4) ^ key; raw[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes()) }
}

impl<M: Memory> Gen3<M> {
    /// None: not one of these games.
    pub fn new(memory: M, rom: impl Into<Cow<'static, [u8]>>) -> Option<Self> {
        let rom = rom.into();
        let name = std::str::from_utf8(rom.get(0xAC..0xAF)?).ok()?;
        let places = PLACES.iter().find(|p| p.codes.contains(&name))?;
        let tables = Tables::find(&rom);
        if tables.stats == 0 || tables.moves == 0 { return None }
        Some(Self { memory, rom, tables, places, chart: Arc::new(Chart::third()), icons: HashMap::new(), map: None, stood: None })
    }
    fn u8(&self, at: u32) -> u8 { let mut b = [0]; self.memory.read(at, &mut b); b[0] }
    fn u16(&self, at: u32) -> u16 { let mut b = [0; 2]; self.memory.read(at, &mut b); u16::from_le_bytes(b) }
    fn u32(&self, at: u32) -> u32 { let mut b = [0; 4]; self.memory.read(at, &mut b); u32::from_le_bytes(b) }
    fn block(&self, i: usize) -> Option<u32> { let at = self.places.blocks[i]; if !self.places.pointers { return Some(at) } let p = self.u32(at); (p >> 18 == 0x0200_0000 >> 18 && p & 3 == 0).then_some(p) }
    fn text(&self, at: usize, most: usize) -> String { self.rom.get(at..(at + most).min(self.rom.len())).map_or(String::new(), letters) }
    fn species(&self, n: u16) -> String { if self.tables.species == 0 { format!("NO. {n}") } else { self.text(self.tables.species + n as usize * 11, 11) } }
    fn item(&self, n: u16) -> String { if n == 0 { String::new() } else if self.tables.items == 0 { format!("ITEM {n}") } else { self.text(self.tables.items + n as usize * 44, 14) } }
    fn dex(&self, species: u16) -> u16 { if self.tables.dex == 0 || species == 0 { 0 } else { half(&self.rom, self.tables.dex + (species as usize - 1) * 2) } }
    fn attack(&self, id: u16, pp: u8, bonus: u8) -> Move {
        let at = self.tables.moves + id as usize * 12;
        let [power, kind, accuracy, base] = [1, 2, 3, 4].map(|i| self.rom.get(at + i).copied().unwrap_or(0));
        Move { id, name: if self.tables.move_names == 0 { format!("MOVE {id}") } else { self.text(self.tables.move_names + id as usize * 13, 13) }, kind, class: if power == 0 { Class::Status } else if kind < 9 { Class::Physical } else { Class::Special },
            power: power as u16, accuracy, pp, most: base + base / 5 * bonus }
    }
    fn icon(&mut self, species: u16) -> Option<Icon> {
        if self.tables.icons == 0 || species >= 440 { return None }
        if let Some(i) = self.icons.get(&species) { return Some(i.clone()) }
        let (rom, t) = (&self.rom, self.tables.icons);
        let at = |p: u32| inside(rom, p).then_some((p & 0x1FF_FFFF) as usize);
        let picture = at(word(rom, t + species as usize * 4))?;
        // After the pictures: which colours each has (a byte), and where those are (eight bytes for each).
        let colours = at(word(rom, t + 440 * 4 + 440 + *rom.get(t + 440 * 4 + species as usize)? as usize * 8))?;
        let data = rom.get(picture..picture + 512)?;
        let mut out = vec![0; 1024];
        for (i, b) in data.iter().enumerate() {
            let (tile, line, x) = (i / 32, i % 32 / 4, i % 4 * 2);
            for (k, c) in [b & 15, b >> 4].into_iter().enumerate() { if c != 0 { out[(tile / 4 * 8 + line) * 32 + tile % 4 * 8 + x + k] = from_555(half(rom, colours + c as usize * 2)) } }
        }
        let new = Arc::new(out);
        self.icons.insert(species, new.clone());
        Some(new)
    }
    fn flag(&self, one: u32, n: u32) -> bool { self.u8(one + self.places.game_flags + n / 8) >> (n % 8) & 1 != 0 }
    /// 0x10 bytes into the Pokedex: who was caught. 0x34 further: who was seen.
    fn known(&self, two: u32, species: u16) -> (bool, bool) { let n = self.dex(species); if n == 0 { return (false, false) } let n = n as u32 - 1; let bit = |at: u32| self.u8(two + at + n / 8) >> (n % 8) & 1 != 0; (bit(0x5C), bit(0x28)) }
    fn count(&self, at: u32) -> u16 { (0..49).map(|i| self.u8(at + i).count_ones() as u16).sum() }
    fn raw(&self, i: u32) -> [u8; 100] { let mut raw = [0; 100]; self.memory.read(self.places.party + i * 100, &mut raw); raw }
    fn party(&self) -> u32 { let n = self.u8(self.places.count) as u32; if n <= 6 { n } else { 0 } }
    fn mon(&mut self, i: u32) -> Option<Mon> {
        let raw = self.raw(i);
        let open = open(&raw)?;
        let species = half(&open, 0);
        if species == 0 || species >= 440 { return None }
        let (id, owner, genes) = (word(&raw, 0), word(&raw, 4), word(&open, 36 + 4));
        let stats = self.tables.stats + species as usize * 28;
        let kinds = [self.rom[stats + 6], self.rom[stats + 7]];
        Some(Mon { id, species, name: self.species(species), nick: letters(&raw[8..18]), level: raw[84], hp: half(&raw, 86), most: half(&raw, 88), status: Status::from_bits(word(&raw, 80)), kinds,
            moves: (0..4).filter(|m| half(&open, 12 + m * 2) != 0).map(|m| self.attack(half(&open, 12 + m * 2), open[20 + m], open[8] >> (m * 2) & 3)).collect(), item: self.item(half(&open, 2)),
            stats: [90, 92, 94, 96, 98].map(|o| half(&raw, o)), ivs: std::array::from_fn(|n| (genes >> (n * 5) & 31) as u8), evs: std::array::from_fn(|n| open[24 + n]), nature: (id % 25) as u8, friendship: open[9],
            shiny: shiny(id, owner), egg: genes >> 30 & 1 != 0, catch_rate: self.rom[stats + 8], caught: true, icon: self.icon(species) })
    }
    fn fighter(&mut self, i: u32, two: u32) -> Option<Mon> {
        let mut b = [0u8; 0x58];
        self.memory.read(self.places.mons + i * 0x58, &mut b);
        let species = half(&b, 0);
        if species == 0 || species >= 440 || b[0x2A] == 0 || b[0x2A] > 100 { return None }
        let (id, genes) = (word(&b, 0x48), word(&b, 0x14));
        Some(Mon { id, species, name: self.species(species), nick: letters(&b[0x30..0x3B]), level: b[0x2A], hp: half(&b, 0x28), most: half(&b, 0x2C), status: Status::from_bits(word(&b, 0x4C)), kinds: [b[0x21], b[0x22]],
            moves: (0..4).filter(|m| half(&b, 0xC + m * 2) != 0).map(|m| self.attack(half(&b, 0xC + m * 2), b[0x24 + m], b[0x3B] >> (m * 2) & 3)).collect(), item: self.item(half(&b, 0x2E)), stats: [2, 4, 6, 8, 10].map(|o| half(&b, o)),
            ivs: std::array::from_fn(|n| (genes >> (n * 5) & 31) as u8), evs: [0; 6], nature: (id % 25) as u8, friendship: b[0x2B], shiny: shiny(id, word(&b, 0x54)), egg: false, catch_rate: self.rom[self.tables.stats + species as usize * 28 + 8], caught: self.known(two, species).1, icon: self.icon(species) })
    }
    fn place(&self, section: u8) -> String {
        let at = if self.tables.places != 0 { self.tables.places + section as usize * 8 + 4 } else if self.tables.short_places != 0 && section >= 0x58 { self.tables.short_places + (section as usize - 0x58) * 4 } else { return String::new() };
        let p = word(&self.rom, at);
        if inside(&self.rom, p) { self.text((p & 0x1FF_FFFF) as usize, 24) } else { String::new() }
    }
    fn wild(&self, one: u32, two: u32) -> Vec<Wild> {
        const LAND: &[u8] = &[20, 20, 10, 10, 10, 10, 5, 5, 4, 4, 1, 1];
        const WATER: &[u8] = &[60, 30, 5, 4, 1];
        let mut out: Vec<Wild> = vec![];
        if self.tables.wild == 0 { return out }
        let (rom, here) = (&self.rom, self.u16(one + 4));
        // The list ends with a map 255.255.
        let Some(at) = (0..400).map(|n| self.tables.wild + n * 20).take_while(|p| half(rom, *p) != 0xFFFF).find(|p| half(rom, *p) == here) else { return out };
        for (list, (hows, chances)) in [(&[(How::Grass, 0, 12)][..], LAND), (&[(How::Surfing, 0, 5)], WATER), (&[(How::Rocks, 0, 5)], WATER), (&[(How::OldRod, 0, 2), (How::GoodRod, 2, 3), (How::SuperRod, 5, 5)], &[70, 30, 60, 20, 20, 40, 40, 15, 4, 1])].into_iter().enumerate() {
            let info = word(rom, at + 4 + list * 4);
            if !inside(rom, info) { continue }
            let mons = word(rom, (info & 0x1FF_FFFF) as usize + 4);
            if !inside(rom, mons) { continue }
            for (how, first, n) in hows {
                for i in *first..first + n {
                    let q = (mons & 0x1FF_FFFF) as usize + i * 4;
                    let (low, high, species) = (rom[q], rom[q + 1], half(rom, q + 2));
                    if let Some(w) = out.iter_mut().find(|w| w.how == *how && w.species == species) { w.percent += chances[i]; w.low = w.low.min(low); w.high = w.high.max(high) } else {
                        let (seen, caught) = self.known(two, species);
                        out.push(Wild { how: *how, species, name: self.species(species), low, high, percent: chances[i], seen, caught });
                    }
                }
            }
        }
        out.sort_by_key(|w| (w.how as u8, std::cmp::Reverse(w.percent)));
        out
    }
    fn set_var(&mut self, var: u32, value: u16) { if let Some(one) = self.block(0) { let at = one + self.places.vars + (var - 0x4000) * 2; if self.u16(at) != value { self.memory.write(at, &value.to_le_bytes()) } } }
    fn fighting(&self) -> bool { self.u8(self.places.main + self.places.in_battle) & 2 != 0 }
}
fn shiny(id: u32, owner: u32) -> bool { (id ^ id >> 16 ^ owner ^ owner >> 16) & 0xFFFF < 8 }

impl<M: Memory> Reader for Gen3<M> {
    fn look(&mut self) -> Facts {
        let mut f = Facts { chart: self.chart.clone(), ..Facts::default() };
        let (Some(one), Some(two), n) = (self.block(0), self.block(1), self.party()) else { return f };
        // A new game has a name before it has a Pokemon.
        let mut name = [0; 8]; self.memory.read(two, &mut name);
        if name[0] == 0 || name[0] == 0xFF || !name.contains(&0xFF) { return f }
        f.party = (0..n).filter_map(|i| self.mon(i)).collect();
        if f.party.len() != n as usize { f.party.clear(); return f }
        let p = self.places;
        let key = p.key.map_or(0, |k| self.u32(two + k));
        f.ready = true;
        f.player = letters(&name);
        f.number = self.u16(two + 0xA);
        (f.hours, f.minutes) = (self.u16(two + 0xE), self.u8(two + 0x10));
        f.money = self.u32(one + p.money) ^ key;
        if f.money > 999_999 { return Facts { chart: self.chart.clone(), ..Facts::default() } }  // in the middle of a change of the key
        (f.caught, f.seen) = (self.count(two + 0x28), self.count(two + 0x5C));
        f.badges = (0..8).filter(|b| self.flag(one, p.badge + b)).count() as u8;
        f.repel = self.u16(one + p.vars + (p.repel - 0x4000) * 2);
        f.place = self.place(self.u8(p.header + 0x14));
        f.bag = p.pockets.iter().map(|(name, at, n)| Pocket { name, items: (0..*n).filter_map(|i| { let item = self.u16(one + at + i * 4); (item != 0).then(|| (self.item(item), self.u16(one + at + i * 4 + 2) ^ key as u16)) }).collect() }).collect();
        f.wild = self.wild(one, two);
        let (now, here) = (self.u32(p.main + 4), self.u32(one));
        if self.fighting() {
            let flags = self.u32(p.flags);
            let at = |i| flags & 1 != 0 || i < 2;
            let all: Vec<_> = (0..4).map(|i| if at(i) { self.fighter(i, two) } else { None }).collect();
            let [a, b, c, d]: [Option<Mon>; 4] = all.try_into().unwrap();
            let outcome = match self.u8(p.outcome) & 0x7F { 0 => Outcome::Going, 1 => Outcome::Won, 2 => Outcome::Lost, _ => Outcome::Other };
            let (mine, foes): (Vec<_>, Vec<_>) = ([a, c].into_iter().flatten().collect(), [b, d].into_iter().flatten().collect());
            // Until both sides are out, the numbers are those of the battle before.
            if !foes.is_empty() && mine.iter().all(|m| f.party.iter().any(|q| q.id == m.id)) { f.battle = Some(Battle { trainer: flags & TRAINER != 0, link: flags & LINK != 0, foes, mine, outcome }) }
            self.stood = None;
        } else {
            if self.stood.is_some_and(|(place, runs)| runs == now && place != here && (place ^ here) & 0xFFFC_FFFC == 0) { self.map = Some(now) }
            self.stood = Some((here, now));
            f.walking = self.map == Some(now);
            f.spot = here;
        }
        f
    }
    fn can(&self, act: Act) -> bool { matches!(act, Act::Heal | Act::Hatch(_)) }
    fn act(&mut self, act: Act) -> Result<(), &'static str> {
        if self.fighting() { return Err("NOT IN A BATTLE") }
        if self.map.is_none() || self.map != Some(self.u32(self.places.main + 4)) { return Err("WALK A STEP FIRST") }
        let n = self.party();
        match act {
            Act::Heal => for i in 0..n {
                let mut raw = self.raw(i);
                let Some(mut o) = open(&raw) else { return Err("NOT NOW") };
                if word(&o, 40) >> 30 & 1 != 0 { continue }
                for m in 0..4 { let id = half(&o, 12 + m * 2); if id != 0 { o[20 + m] = self.attack(id, 0, o[8] >> (m * 2) & 3).most } }
                close(&mut raw, &o);
                raw[80..84].fill(0);
                raw.copy_within(88..90, 86);
                self.memory.write(self.places.party + i * 100, &raw);
            },
            Act::Hatch(i) => {
                let mut raw = self.raw(i as u32);
                let Some(mut o) = open(&raw).filter(|o| (i as u32) < n && word(o, 40) >> 30 & 1 != 0) else { return Err("NO EGG") };
                o[9] = 0;
                close(&mut raw, &o);
                self.memory.write(self.places.party + i as u32 * 100, &raw);
            }
            Act::Pc => return Err("NOT IN THIS GAME"),
        }
        Ok(())
    }
    fn keeps(&self) -> Keep { Keep { no_poison: self.places.poison.is_some(), no_beep: self.places.beep.is_some(), mirage: self.places.mirage.is_some() } }
    fn keep(&mut self, what: Keep) {
        if self.party() == 0 || self.u16(self.places.party + 28) == 0 { return }
        let p = self.places;
        // Poison hurts at every fourth step that is counted here.
        if let Some(v) = p.poison.filter(|_| what.no_poison) { self.set_var(v, 0) }
        // The island is there on a day whose number is that of a Pokemon in the party.
        if let Some(v) = p.mirage.filter(|_| what.mirage) { let id = self.u16(p.party); self.set_var(v, id) }
        // The game thinks that it beeps already.
        if let Some(b) = p.beep.filter(|_| what.no_beep && self.fighting()) {
            let all = self.u32(b); if all >> 24 != 2 { return }
            let each = self.u32(all); if each >> 24 != 2 { return }
            for i in [0, 2] { let x = self.u8(each + i * 4); if x & 2 == 0 { self.memory.write(each + i * 4, &[x | 2]) } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn a_pokemon_is_opened_and_closed_in_every_order() {
        for id in 0..48u32 {
            let mut raw = [0; 100];
            raw[..4].copy_from_slice(&(id * 7919 + id).to_le_bytes()); raw[4..8].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
            let plain: [u8; 48] = std::array::from_fn(|i| (i * 5 + 1) as u8);
            close(&mut raw, &plain);
            assert_eq!(open(&raw), Some(plain));
            raw[40] ^= 1; assert_eq!(open(&raw), None, "damaged");
        }
        for o in ORDERS { let mut s = o; s.sort(); assert_eq!(s, [0, 1, 2, 3]) }
    }
    #[test] fn letters_of_the_game() { assert_eq!((letters(&coded("ROUTE 101")), letters(&[0xCA, 0xC9, 0xC5, 0x1B, 0xFF, 1])), ("ROUTE 101".into(), "POKE".into())) }
    #[test] fn another_game_is_left_alone() {
        struct None_; impl Memory for None_ { fn read(&self, _: u32, _: &mut [u8]) {} fn write(&mut self, _: u32, _: &[u8]) {} }
        let mut rom = vec![0; 0x1000]; rom[0xAC..0xB0].copy_from_slice(b"BMXE");
        assert!(Gen3::new(None_, rom).is_none());
        assert!(Gen3::new(None_, vec![]).is_none());
    }
}
