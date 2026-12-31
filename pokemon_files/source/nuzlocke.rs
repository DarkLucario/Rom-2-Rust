//! Keeps the score of a Nuzlocke run: one catch per area, and a Pokemon that faints is gone for good.
//!
//! It only looks at the game, once a frame, and never changes the save. The score is a table of its own. It goes along with saved states and back in time
//! (`gba_links::more`), and the app writes it to the file "nuzlocke" whenever the game has saved. In a strict run no ball can be thrown in an area that
//! is used up, and nothing brings back a fallen Pokemon.
use crate::{base::menu::{text, Row}, c_calls::*, c_globals::*, c_types::{Pokemon, SaveBlock2}, extras::{self, Choice}};
use std::sync::Mutex;

pub static MODE: Choice = Choice::new("nuzlocke", "NUZLOCKE", &["OFF", "KEEP SCORE", "STRICT"]).about("ONE CATCH PER AREA, FAINTED IS GONE");
pub static DUPES: Choice = Choice::new("dupes", "SKIP KINDS YOU HAVE", &["OFF", "ON"]).about("A KIND YOU CAUGHT DOES NOT USE AN AREA");

const AREAS: usize = 256;
const MOST: usize = 600;
/// No area: a Pokemon from before the run, the first one, one from the PC, or an egg.
const NOWHERE: u8 = 255;
#[derive(Clone, Copy, PartialEq)] #[repr(C)]
pub struct Mon { pub id: u32, pub species: u16, pub area: u8, pub level: u8, pub fallen: u8, pub there: u8, rest: [u8; 2] }
const FREE: u8 = 0; const MISSED: u8 = 1; const CAUGHT: u8 = 2; const NOW: u8 = 3;
const STATES: &[&str] = &["NOT USED", "MISSED", "CAUGHT"];
#[derive(Clone, Copy)] #[repr(C)]
pub struct Run {
    trainer: u32, begun: u32,
    /// The clock of the save, in seconds, when this was last looked at.
    time: u32,
    /// The battle: 0 none, 1 this area's encounter, 2 does not count, 3 the area is used up.
    battle: u32,
    /// Whoever is new in the party comes from the PC, not from here.
    pc: u32,
    /// The player has had a ball. Before that no area is used up.
    balls: u32,
    over: u32, turn: u32, count: u32,
    pub areas: [u8; AREAS], pub who: [u16; AREAS], when: [u16; AREAS], pub mons: [Mon; MOST],
}
pub const EMPTY: Run = Run { trainer: 0, begun: 0, time: 0, battle: 0, pc: 0, balls: 0, over: 0, turn: 0, count: 0, areas: [0; AREAS], who: [0; AREAS], when: [0; AREAS],
    mons: [Mon { id: 0, species: 0, area: 0, level: 0, fallen: 0, there: 0, rest: [0; 2] }; MOST] };
pub static mut RUN: Run = EMPTY;
/// As it was when the game last saved: that is where the player goes on after a restart.
static SAVED: Mutex<Run> = Mutex::new(EMPTY);

const DATA_ID: i32 = 0; const DATA_HP: i32 = 10; const DATA_SPECIES: i32 = 18; const DATA_IS_EGG: i32 = 54; const DATA_LEVEL: i32 = 64; const DATA_MAX_HP: i32 = 65;
/// Trainers, other players, the battle with the professor's bag, the lesson in catching, the Battle Frontier, recordings.
const NOT_WILD: u32 = 1 << 1 | 1 << 3 | 1 << 4 | 1 << 8 | 1 << 9 | 0x3F << 16 | 3 << 24 | 1 << 26 | 1 << 27 | 1 << 28 | 1 << 29;
const OUTCOME_CAUGHT: u8 = 7;
const CAUGHT_IN_POKEDEX: u8 = 1;

/// The game's letters as the app's font has them.
pub unsafe fn letters(mut p: *const u8) -> String {
    let mut s = String::new();
    while !p.is_null() && *p != 0xFF && s.len() < 40 {
        match *p { c @ 0xBB..=0xD4 => s.push((c - 0xBB + b'A') as char), c @ 0xD5..=0xEE => s.push((c - 0xD5 + b'A') as char), c @ 0xA1..=0xAA => s.push((c - 0xA1 + b'0') as char),
            0 | 0xFE => s.push(' '), 0x06 | 0x1B => s.push('E'), 0xAD => s.push('.'), 0xAE => s.push('-'), 0xB4 => s.push('\''), _ => {} }
        p = p.add(1);
    }
    s
}
pub unsafe fn area_name(area: u8) -> String { if area == NOWHERE { return String::new() } let mut to = [0xFFu8; 64]; GetMapName(to.as_mut_ptr(), area as u16, 0); letters(to.as_ptr()) }
unsafe fn kind(species: u16) -> String { letters(GetSpeciesName(species as _) as *const u8) }
unsafe fn party(i: usize) -> *mut Pokemon { (gParties.get() as *mut Pokemon).add(i) }
unsafe fn get(mon: *mut Pokemon, what: i32) -> u32 { GetMonData2(mon, what) as u32 }
unsafe fn seconds(two: *const SaveBlock2) -> u32 { (*two).playTimeHours as u32 * 3600 + (*two).playTimeMinutes as u32 * 60 + (*two).playTimeSeconds as u32 }

impl Run {
    fn known(&mut self, id: u32) -> Option<&mut Mon> { self.mons[..(self.count as usize).min(MOST)].iter_mut().find(|m| m.id == id) }
    unsafe fn add(&mut self, mon: *mut Pokemon, area: u8) {
        if self.count as usize >= MOST { return }
        self.mons[self.count as usize] = Mon { id: get(mon, DATA_ID), species: get(mon, DATA_SPECIES) as u16, area, level: get(mon, DATA_LEVEL) as u8, fallen: 0, there: NOWHERE, rest: [0; 2] };
        self.count += 1;
    }
    fn use_up(&mut self, area: u8, state: u8, species: u16) { self.turn += 1; let a = area as usize; (self.areas[a], self.who[a], self.when[a]) = (state, species, self.turn as u16) }
    pub fn standing(&self) -> usize { self.mons[..self.count as usize].iter().filter(|m| m.fallen == 0).count() }
    pub fn fallen(&self) -> usize { self.count as usize - self.standing() }
}
#[allow(clippy::mut_from_ref)]
unsafe fn run() -> &'static mut Run { &mut *core::ptr::addr_of_mut!(RUN) }

/// Forget everything: the party of now begins the new run.
pub unsafe fn begin() {
    let two = *gSaveBlock2Ptr.get();
    let r = run();
    *r = EMPTY;
    (r.trainer, r.begun, r.time) = (u32::from_le_bytes((*two).playerTrainerId), 1, seconds(two));
    for i in 0..6 { let mon = party(i); if get(mon, DATA_SPECIES) != 0 { r.add(mon, NOWHERE); if get(mon, DATA_HP) == 0 && get(mon, DATA_IS_EGG) == 0 { r.mons[r.count as usize - 1].fallen = 1 } } }
}

/// After every frame of the game.
pub unsafe fn keep() {
    let r = run();
    if !MODE.on() { r.pc = 1; r.battle = 0; return }
    let two = *gSaveBlock2Ptr.get();
    if two.is_null() { return }
    if (*gMain.get()).callback2 == crate::port_src_pokemon_storage_system_c_004::CB2_PokeStorage as *const () as usize { r.pc = 1 }
    let world = extras::in_the_world();
    if world {
        let (me, time) = (u32::from_le_bytes((*two).playerTrainerId), seconds(two));
        if r.begun == 0 || r.trainer != me || time < r.time {
            // Another game, or an older save of this one.
            let saved = *SAVED.lock().unwrap();
            if saved.begun != 0 && saved.trainer == me && saved.time <= time { *r = saved } else { begin() }
        }
        r.time = time;
    }
    if r.begun == 0 { return }
    let here = (*gMapHeader.get()).regionMapSectionId as u8;
    let fighting = (*gMain.get()).inBattle() != 0;
    let kind_of_battle = *gBattleTypeFlags.get();
    let enemy = party(6);
    if fighting && r.battle == 0 {
        let species = get(enemy, DATA_SPECIES) as u16;
        if species == 0 { return }
        if r.balls == 0 && (1..=30).any(|i| extras::is_a_ball(i) && CheckBagHasItem(i, 1) != 0) { r.balls = 1 }
        r.battle = if kind_of_battle & NOT_WILD != 0 || r.balls == 0 { 2 }
            else if r.areas[here as usize] != FREE { extras::tell(format!("{} IS USED UP", area_name(here))); 3 }
            else if DUPES.on() && GetSetPokedexFlag(SpeciesToNationalPokedexNum(species as _), CAUGHT_IN_POKEDEX) != 0 { extras::tell("YOU HAVE ONE: DOES NOT COUNT".into()); 3 }
            else { r.use_up(here, NOW, species); extras::tell(format!("{}: FIRST ENCOUNTER", area_name(here))); 1 };
    }
    if fighting && matches!(r.battle, 1 | 3) && *gBattleOutcome.get() == OUTCOME_CAUGHT {
        if r.battle == 1 { r.areas[here as usize] = CAUGHT }
        if r.known(get(enemy, DATA_ID)).is_none() { r.add(enemy, here) }
        r.battle = 2;
    }
    if !fighting && r.battle != 0 {
        if r.battle == 1 { if let Some(a) = r.areas.iter_mut().find(|a| **a == NOW) { *a = MISSED } }
        r.battle = 0;
    }
    if extras::not_the_own_party() { return }
    let (mut standing, mut revived) = (0, 0u8);
    for i in 0..6 {
        let mon = party(i);
        let id = get(mon, DATA_ID);
        if get(mon, DATA_SPECIES) == 0 { continue }
        let egg = get(mon, DATA_IS_EGG) != 0;
        let hp = get(mon, DATA_HP);
        if let Some(m) = r.known(id) {
            m.species = get(mon, DATA_SPECIES) as u16;
            if hp == 0 && !egg && m.fallen == 0 && get(mon, DATA_MAX_HP) != 0 {
                (m.fallen, m.there, m.level) = (1, here, get(mon, DATA_LEVEL) as u8);
                extras::tell(format!("{} HAS FALLEN", kind(m.species)));
            }
            if m.fallen == 0 { standing += !egg as u32 } else if hp != 0 { revived |= 1 << i }
        } else if world {
            // The first one, whoever was in the PC, and an egg use up nothing. A gift does.
            let gift = r.count != 0 && r.pc == 0 && !egg && r.areas[here as usize] == FREE;
            if gift { r.use_up(here, CAUGHT, get(mon, DATA_SPECIES) as u16) }
            r.add(mon, if gift { here } else { NOWHERE });
            standing += !egg as u32;
        }
    }
    if !world { return }
    r.pc = 0;
    if standing > 0 {
        r.over = 0;
        if MODE.value() == 2 { for i in 0..6 { if revived >> i & 1 != 0 { let none = 0u16; SetMonData(party(i), DATA_HP, (&raw const none).cast()) } } }
    } else if r.over == 0 && r.count != 0 && r.fallen() != 0 { r.over = 1; extras::tell("THE RUN IS OVER".into()) }
}
/// No ball can be thrown in this battle.
pub unsafe fn no_balls() -> bool { MODE.value() == 2 && run().battle == 3 }

const PAGE: &str = "nuzlocke";
const COUNTS: [&str; 1] = [""];
pub fn rows() -> Vec<Row> {
    let mut rows = vec![Row::new(">nuzlocke", "NUZLOCKE", &[], 0), MODE.now().on(PAGE), DUPES.now().on(PAGE)];
    // SAFETY: the game's thread waits while the menu is asked for.
    let r = unsafe { &*core::ptr::addr_of!(RUN) };
    if !MODE.on() || r.begun == 0 { return rows }
    let line = |t: String| Row::new("", text(&t), &COUNTS, 0).on(PAGE);
    unsafe {
        let here = (*gMapHeader.get()).regionMapSectionId as u8;
        rows.push(line(format!("HERE: {} IS {}", area_name(here), if r.areas[here as usize] == FREE { "FREE" } else { "USED UP" })));
        rows.push(line(format!("{} STANDING, {} FALLEN", r.standing(), r.fallen())));
        let mut areas: Vec<usize> = (0..AREAS).filter(|a| r.when[*a] != 0).collect();
        areas.sort_by_key(|a| std::cmp::Reverse(r.when[*a]));
        for a in areas { rows.push(Row::new(text(&format!(".area{a}")), text(&format!("{}: {}", area_name(a as u8), kind(r.who[a]))), STATES, if r.areas[a] == NOW { 1 } else { r.areas[a] as usize }).on(PAGE)); }
        for (i, m) in r.mons[..r.count as usize].iter().enumerate().rev() {
            let place = if m.fallen != 0 { area_name(m.there) } else { area_name(m.area) };
            rows.push(Row::new(text(&format!(".mon{i}")), text(format!("{} LV{} {place}", kind(m.species), m.level).trim_end()), &["STANDING", "FALLEN"], m.fallen as usize).on(PAGE));
        }
    }
    rows.push(Row::new("newrun", "NEW RUN", &[], 0).on(PAGE));
    rows
}
static SURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// None: not one of these.
pub unsafe fn choose(key: &str, value: usize) -> Option<Result<(), &'static str>> {
    let sure = SURE.swap(false, std::sync::atomic::Ordering::Relaxed);
    let r = run();
    if key == MODE.row.key { MODE.set(value) } else if key == DUPES.row.key { DUPES.set(value) }
    else if key == "newrun" {
        if !sure { SURE.store(true, std::sync::atomic::Ordering::Relaxed); return Some(Err("THIS FORGETS THE RUN. A: DO IT")) }
        begin();
    } else if let Some(a) = key.strip_prefix(".area").and_then(|a| a.parse::<usize>().ok()) { r.areas[a.min(AREAS - 1)] = value.min(2) as u8 }
    else if let Some(m) = key.strip_prefix(".mon").and_then(|a| a.parse::<usize>().ok()) { r.mons[m.min(MOST - 1)].fallen = (value != 0) as u8 }
    else { return None }
    Some(Ok(()))
}

const VERSION: &[u8; 8] = b"NUZLOCK1";
/// For the app's file: the run as it is while the game saves. None: there is none.
pub fn to_file() -> Option<Vec<u8>> {
    // SAFETY: the game's thread waits, and `Run` is numbers without gaps.
    let r = unsafe { *core::ptr::addr_of!(RUN) };
    if r.begun == 0 { return None }
    *SAVED.lock().unwrap() = r;
    Some([&VERSION[..], unsafe { std::slice::from_raw_parts((&raw const r).cast(), size_of::<Run>()) }].concat())
}
/// Before the game starts.
pub fn from_file(data: &[u8]) {
    let Some(d) = data.strip_prefix(VERSION).filter(|d| d.len() == size_of::<Run>()) else { return };
    // SAFETY: as long as a `Run`, in which every number is allowed. `count` is checked.
    let r: Run = unsafe { std::ptr::read_unaligned(d.as_ptr().cast()) };
    if r.count as usize <= MOST { *SAVED.lock().unwrap() = r; unsafe { RUN = r } }
}
