//! What is going on in a Pokemon game, as plain values. A reader fills it in: `memory.rs` from the original's memory, `ported.rs` with the ported functions.
//! The pages, the advice and the alerts only see this, so they are the same for every game.
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status { #[default] Fine, Asleep, Poisoned, Burned, Frozen, Paralyzed, Toxic }
impl Status {
    /// From the number all games of the third generation use. Newer engines add frostbite in the bit after it.
    pub fn from_bits(s: u32) -> Self { if s & 7 != 0 { Self::Asleep } else if s & 0x80 != 0 { Self::Toxic } else if s & 8 != 0 { Self::Poisoned } else if s & 16 != 0 { Self::Burned } else if s & 0x1020 != 0 { Self::Frozen } else if s & 64 != 0 { Self::Paralyzed } else { Self::Fine } }
    pub fn short(self) -> &'static str { match self { Self::Fine => "", Self::Asleep => "SLP", Self::Poisoned => "PSN", Self::Burned => "BRN", Self::Frozen => "FRZ", Self::Paralyzed => "PAR", Self::Toxic => "TOX" } }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Class { #[default] Status, Physical, Special }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Move { pub id: u16, pub name: String, pub kind: u8, pub class: Class, pub power: u16, pub accuracy: u8, pub pp: u8, pub most: u8 }

/// 32 x 32 pixels as in `Screen`. 0 is see-through.
pub type Icon = Arc<Vec<u32>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mon {
    pub id: u32, pub species: u16, pub name: String, pub nick: String, pub level: u8, pub hp: u16, pub most: u16, pub status: Status,
    pub kinds: [u8; 2], pub moves: Vec<Move>, pub item: String,
    /// Attack, defence, speed, special attack, special defence.
    pub stats: [u16; 5],
    /// The same with the HP first.
    pub ivs: [u8; 6], pub evs: [u8; 6],
    pub nature: u8, pub friendship: u8, pub shiny: bool, pub egg: bool,
    /// How easily it is caught, 1 to 255. 0: not known.
    pub catch_rate: u8,
    /// Has the player caught one before?
    pub caught: bool,
    pub icon: Option<Icon>,
}
impl Mon {
    pub fn fainted(&self) -> bool { self.hp == 0 && !self.egg }
    pub fn called(&self) -> &str { if self.egg { "EGG" } else if self.nick.is_empty() { &self.name } else { &self.nick } }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pocket { pub name: &'static str, pub items: Vec<(String, u16)> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { Grass, Surfing, Rocks, OldRod, GoodRod, SuperRod }
impl How { pub fn name(self) -> &'static str { match self { Self::Grass => "GRASS / CAVE", Self::Surfing => "SURFING", Self::Rocks => "ROCK SMASH", Self::OldRod => "OLD ROD", Self::GoodRod => "GOOD ROD", Self::SuperRod => "SUPER ROD" } } }
#[derive(Clone, Debug, PartialEq)]
pub struct Wild { pub how: How, pub species: u16, pub name: String, pub low: u8, pub high: u8, pub percent: u8, pub seen: bool, pub caught: bool }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outcome { #[default] Going, Won, Lost, Other }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battle { pub trainer: bool, pub link: bool, pub foes: Vec<Mon>, pub mine: Vec<Mon>, pub outcome: Outcome }

/// How well a type does against another, in percent. The numbers of the types are those of the game.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart { pub names: &'static [&'static str], pub cells: Vec<u16> }
impl Chart {
    pub fn one(&self, attack: u8, defend: u8) -> u32 { self.cells.get(attack as usize * self.names.len() + defend as usize).map_or(100, |c| *c as u32) }
    /// Against both types of a Pokemon. One with a single type has it twice.
    pub fn against(&self, attack: u8, defend: [u8; 2]) -> u32 { let a = self.one(attack, defend[0]); if defend[0] == defend[1] { a } else { a * self.one(attack, defend[1]) / 100 } }
    pub fn name(&self, kind: u8) -> &'static str { self.names.get(kind as usize).copied().unwrap_or("?") }
    /// The chart of the third generation, with its numbers for the types. 9 is the one of no type.
    pub fn third() -> Self {
        const NAMES: &[&str] = &["NORMAL", "FIGHTING", "FLYING", "POISON", "GROUND", "ROCK", "BUG", "GHOST", "STEEL", "?", "FIRE", "WATER", "GRASS", "ELECTRIC", "PSYCHIC", "ICE", "DRAGON", "DARK"];
        // Attacker: twice, half, not at all.
        const RULES: [(u8, &[u8], &[u8], &[u8]); 17] = [
            (0, &[], &[5, 8], &[7]), (1, &[0, 5, 8, 15, 17], &[2, 3, 6, 14], &[7]), (2, &[1, 6, 12], &[5, 8, 13], &[]), (3, &[12], &[3, 4, 5, 7], &[8]),
            (4, &[3, 5, 8, 10, 13], &[6, 12], &[2]), (5, &[2, 6, 10, 15], &[1, 4, 8], &[]), (6, &[12, 14, 17], &[1, 2, 3, 7, 8, 10], &[]), (7, &[7, 14], &[8, 17], &[0]),
            (8, &[5, 15], &[8, 10, 11, 13], &[]), (10, &[6, 8, 12, 15], &[5, 10, 11, 16], &[]), (11, &[4, 5, 10], &[11, 12, 16], &[]), (12, &[4, 5, 11], &[2, 3, 6, 8, 10, 12, 16], &[]),
            (13, &[2, 11], &[12, 13, 16], &[4]), (14, &[1, 3], &[8, 14], &[17]), (15, &[2, 4, 12, 16], &[8, 10, 11, 15], &[]), (16, &[16], &[8], &[]), (17, &[7, 14], &[1, 8, 17], &[])];
        let mut cells = vec![100; NAMES.len() * NAMES.len()];
        for (a, twice, half, never) in RULES { for (list, value) in [(twice, 200), (half, 50), (never, 0)] { for d in list { cells[a as usize * NAMES.len() + *d as usize] = value } } }
        Self { names: NAMES, cells }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    /// A save is loaded. Before that all the rest is empty.
    pub ready: bool,
    /// The player walks around: no battle and no menu.
    pub walking: bool,
    /// Where the player stands: another number after every step.
    pub spot: u32,
    pub player: String, pub number: u16, pub place: String, pub money: u32, pub badges: u8, pub hours: u16, pub minutes: u8, pub seen: u16, pub caught: u16,
    pub party: Vec<Mon>, pub bag: Vec<Pocket>, pub wild: Vec<Wild>, pub battle: Option<Battle>, pub repel: u16, pub cap: Option<u8>,
    pub chart: Arc<Chart>,
}
impl Default for Facts {
    fn default() -> Self { Self { ready: false, walking: false, spot: 0, player: String::new(), number: 0, place: String::new(), money: 0, badges: 0, hours: 0, minutes: 0, seen: 0, caught: 0, party: vec![], bag: vec![], wild: vec![], battle: None, repel: 0, cap: None, chart: Arc::new(Chart::third()) } }
}

/// Something the player wants from a page or the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act { Heal, Pc, Hatch(u8) }

/// What stays on or off. The reader does it after every frame, as far as the game allows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keep { pub no_poison: bool, pub no_beep: bool, pub mirage: bool }

pub trait Reader {
    fn look(&mut self) -> Facts;
    /// Can this game do it at all? What it cannot do is not offered.
    fn can(&self, act: Act) -> bool;
    fn act(&mut self, act: Act) -> Result<(), &'static str>;
    fn keep(&mut self, what: Keep);
    /// Which switches of `Keep` work here.
    fn keeps(&self) -> Keep;
}

pub const NATURES: [&str; 25] = ["HARDY", "LONELY", "BRAVE", "ADAMANT", "NAUGHTY", "BOLD", "DOCILE", "RELAXED", "IMPISH", "LAX", "TIMID", "HASTY", "SERIOUS", "JOLLY", "NAIVE", "MODEST", "MILD", "QUIET", "BASHFUL", "RASH", "CALM", "GENTLE", "SASSY", "CAREFUL", "QUIRKY"];

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn the_chart_knows_the_rules() {
        let c = Chart::third();
        assert_eq!((c.against(11, [10, 10]), c.against(13, [11, 2]), c.against(4, [2, 13]), c.against(12, [10, 2]), c.against(0, [7, 7])), (200, 400, 0, 25, 0));
        assert_eq!(c.cells.iter().filter(|x| **x != 100).count(), 110);
    }
    #[test] fn status_bits() { for (b, s) in [(0, ""), (3, "SLP"), (8, "PSN"), (16, "BRN"), (32, "FRZ"), (64, "PAR"), (0x88, "TOX")] { assert_eq!(Status::from_bits(b).short(), s) } }
}
