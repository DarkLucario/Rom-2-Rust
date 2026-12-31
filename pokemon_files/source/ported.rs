//! Reads the game with its own ported functions: for ports of pokeemerald-expansion. Everything here runs between two frames, while the game waits.
use super::{facts::{Move, Pocket, *}, layer::{Layer, Want}};
use crate::{base::{menu::Row, screen::{from_555, Screen}}, gba::states::{self, State}, c_calls::*, c_globals::*, c_types::*, extras, nuzlocke::{area_name, letters}};
use std::{collections::HashMap, sync::Arc};

// Numbers of `GetMonData`, in the order of the original's list.
const ID: i32 = 0; const STATUS: i32 = 1; const HP: i32 = 10; const NICKNAME: i32 = 16; const SPECIES: i32 = 18; const ITEM: i32 = 19; const MOVE: i32 = 20; const PP: i32 = 24; const PP_UPS: i32 = 28;
const EVS: i32 = 33; const FRIENDSHIP: i32 = 39; const IVS: i32 = 48; const IS_EGG: i32 = 54; const LEVEL: i32 = 64; const MAX_HP: i32 = 65; const STATS: i32 = 66;
const SEEN: u8 = 0; const CAUGHT: u8 = 1;
const LINK: u32 = 1 << 1; const TRAINER: u32 = 1 << 3;
const VAR_REPEL: u16 = 0x4021; const VAR_MIRAGE: u16 = 0x4024;
const FLAG_BADGE01_GET: u16 = 0x867;
const NAMES: &[&str] = &["?", "NORMAL", "FIGHTING", "FLYING", "POISON", "GROUND", "ROCK", "BUG", "GHOST", "STEEL", "?", "FIRE", "WATER", "GRASS", "ELECTRIC", "PSYCHIC", "ICE", "DRAGON", "DARK", "FAIRY", "STELLAR"];
const LAND: &[u8] = &[20, 20, 10, 10, 10, 10, 5, 5, 4, 4, 1, 1];
const WATER: &[u8] = &[60, 30, 5, 4, 1];
const FISHING: &[u8] = &[70, 30, 60, 20, 20, 40, 40, 15, 4, 1];

#[derive(Default)]
pub struct Ported { chart: Option<Arc<Chart>>, icons: HashMap<u16, Icon> }

unsafe fn party(i: usize) -> *mut Pokemon { (gParties.get() as *mut Pokemon).add(i) }
unsafe fn info(species: u16) -> &'static SpeciesInfo { &*(gSpeciesInfo.get() as *const SpeciesInfo).add(species as usize) }
unsafe fn dex(species: u16, what: u8) -> bool { let n = SpeciesToNationalPokedexNum(species); n != 0 && GetSetPokedexFlag(n, what) != 0 }
unsafe fn item(n: u16) -> String { if n == 0 { String::new() } else { letters(GetItemName(n)) } }
unsafe fn attack(id: u16, pp: u8, bonus: u8, slot: usize) -> Move {
    let m = (gMovesInfo.get() as *const MoveInfo).add(id as usize);
    Move { id, name: letters(*((m as *const u8).add(MoveInfo::name) as *const *const u8)), kind: MoveInfo::r#type.get(m) as u8, class: match MoveInfo::category.get(m) { 1 => Class::Physical, 2 => Class::Special, _ => Class::Status },
        power: MoveInfo::power.get(m) as u16, accuracy: MoveInfo::accuracy.get(m) as u8, pp, most: CalculatePPWithBonus(id, bonus, slot as u8) }
}

impl Ported {
    /// Attacker first, in the game's own numbers: 4096 is once.
    unsafe fn chart(&mut self) -> Arc<Chart> {
        self.chart.get_or_insert_with(|| {
            let all = gTypeEffectivenessTable.get() as *const u32;
            Arc::new(Chart { names: NAMES, cells: (0..NAMES.len() * NAMES.len()).map(|i| (*all.add(i) * 100 / 4096) as u16).collect() })
        }).clone()
    }
    unsafe fn icon(&mut self, species: u16, id: u32) -> Option<Icon> {
        if let Some(i) = self.icons.get(&species) { return Some(i.clone()) }
        let (picture, colours) = (GetMonIconTiles(species, id), (gMonIconPalettes.get() as *const u16).add(info(species).iconPalIndex() as usize * 16));
        if picture.is_null() { return None }
        // This engine packs them, in a way of their own. The first of the two pictures is enough.
        if GetRlFastUncompSize(picture) != 512 { return None }
        let mut open = [0u32; 256];
        RlFastUncomp(picture, open.as_mut_ptr().cast(), 0, 512);
        let picture = open.as_ptr() as *const u8;
        let mut out = vec![0; 1024];
        for i in 0..512 {
            let (tile, line, x, b) = (i / 32, i % 32 / 4, i % 4 * 2, *picture.add(i));
            for (k, c) in [b & 15, b >> 4].into_iter().enumerate() { if c != 0 { out[(tile / 4 * 8 + line) * 32 + tile % 4 * 8 + x + k] = from_555(*colours.add(c as usize)) } }
        }
        let new = Arc::new(out);
        self.icons.insert(species, new.clone());
        Some(new)
    }
    unsafe fn mon(&mut self, m: *mut Pokemon) -> Option<Mon> {
        let get = |what| GetMonData2(m, what);
        let (species, id) = (get(SPECIES) as u16, get(ID));
        if species == 0 { return None }
        let mut nick = [0xFFu8; 32];
        GetMonData3(m, NICKNAME, nick.as_mut_ptr());
        Some(Mon { id, species, name: letters(GetSpeciesName(species)), nick: letters(nick.as_ptr()), level: get(LEVEL) as u8, hp: get(HP) as u16, most: get(MAX_HP) as u16, status: Status::from_bits(get(STATUS)), kinds: info(species).types,
            moves: (0..4).filter(|i| get(MOVE + i) != 0).map(|i| attack(get(MOVE + i) as u16, get(PP + i) as u8, get(PP_UPS) as u8, i as usize)).collect(), item: item(get(ITEM) as u16),
            stats: std::array::from_fn(|i| get(STATS + i as i32) as u16), ivs: std::array::from_fn(|i| get(IVS + i as i32) as u8), evs: std::array::from_fn(|i| get(EVS + i as i32) as u8), nature: GetNature(m), friendship: get(FRIENDSHIP) as u8,
            shiny: IsMonShiny(m) != 0, egg: get(IS_EGG) != 0, catch_rate: info(species).catchRate, caught: dex(species, CAUGHT), icon: self.icon(species, id) })
    }
    /// The one that fights now: as in the party, with what the battle has changed.
    unsafe fn fighter(&mut self, i: usize) -> Option<Mon> {
        let b = &*(gBattleMons.get() as *const BattlePokemon).add(i);
        if b.species == 0 || b.level == 0 { return None }
        // Its own Pokemon has what the battle's copy does not: the effort, and whether it is shiny. The enemy's party comes after the player's.
        let own = (0..24).map(|n| party(n)).find(|m| GetMonData2(*m, SPECIES) != 0 && GetMonData2(*m, ID) == b.personality)?;
        let mut m = self.mon(own)?;
        (m.species, m.level, m.hp, m.most, m.status, m.kinds) = (b.species, b.level, b.hp, b.maxHP, Status::from_bits(b.status1), [b.types[0], b.types[1]]);
        (m.name, m.icon, m.stats) = (letters(GetSpeciesName(b.species)), self.icon(b.species, b.personality), [b.attack, b.defense, b.speed, b.spAttack, b.spDefense]);
        m.moves = (0..4).filter(|n| b.moves[*n] != 0).map(|n| attack(b.moves[n], b.pp[n], b.ppBonuses, n)).collect();
        Some(m)
    }
    unsafe fn wild(&self) -> Vec<Wild> {
        let mut out: Vec<Wild> = vec![];
        let header = GetCurrentMapWildMonHeaderId();
        if header == 0xFFFF { return out }
        let all = &*(gWildMonHeaders.get() as *const WildPokemonHeader).add(header as usize);
        for (area, hows, chances) in [(WILD_AREA_LAND, &[(How::Grass, 0, 12)][..], LAND), (WILD_AREA_WATER, &[(How::Surfing, 0, 5)], WATER), (WILD_AREA_ROCKS, &[(How::Rocks, 0, 5)], WATER), (WILD_AREA_FISHING, &[(How::OldRod, 0, 2), (How::GoodRod, 2, 3), (How::SuperRod, 5, 5)], FISHING)] {
            let now = &all.encounterTypes[(GetTimeOfDayForEncounters(header as u32, area) as usize).min(3)];
            let list = match area { WILD_AREA_LAND => now.landMonsInfo, WILD_AREA_WATER => now.waterMonsInfo, WILD_AREA_ROCKS => now.rockSmashMonsInfo, _ => now.fishingMonsInfo };
            if list.is_null() || (*list).wildPokemon.is_null() { continue }
            for (how, first, n) in hows {
                for i in *first..first + n {
                    let w = &*(*list).wildPokemon.add(i);
                    if w.species == 0 { continue }
                    if let Some(o) = out.iter_mut().find(|o| o.how == *how && o.species == w.species) { o.percent += chances[i]; o.low = o.low.min(w.minLevel); o.high = o.high.max(w.maxLevel) }
                    else { out.push(Wild { how: *how, species: w.species, name: letters(GetSpeciesName(w.species)), low: w.minLevel, high: w.maxLevel, percent: chances[i], seen: dex(w.species, SEEN), caught: dex(w.species, CAUGHT) }) }
                }
            }
        }
        out.sort_by_key(|w| (w.how as u8, std::cmp::Reverse(w.percent)));
        out
    }
    unsafe fn all(&mut self) -> Facts {
        let mut f = Facts { chart: self.chart(), ..Facts::default() };
        let (one, two) = (*gSaveBlock1Ptr.get(), *gSaveBlock2Ptr.get());
        let fighting = (*gMain.get()).inBattle() != 0;
        // On the title and in the menu before it the save is not there yet, or not yet the player's.
        if one.is_null() || two.is_null() || (*two).playerName[0] == 0xFF || (*two).playerName[0] == 0 || (*gMain.get()).callback1 == 0 && !fighting { return f }
        f.ready = true;
        f.party = (0..6).filter_map(|i| self.mon(party(i))).collect();
        f.player = letters((*two).playerName.as_ptr());
        f.number = u16::from_le_bytes([(*two).playerTrainerId[0], (*two).playerTrainerId[1]]);
        (f.hours, f.minutes) = ((*two).playTimeHours, (*two).playTimeMinutes);
        f.money = GetMoney(&raw mut (*one).money);
        (f.seen, f.caught) = (GetNationalPokedexCount(SEEN), GetNationalPokedexCount(CAUGHT));
        f.badges = (0..8).filter(|b| FlagGet(FLAG_BADGE01_GET + b) != 0).count() as u8;
        // Its high bit says that a Lure is used.
        f.repel = VarGet(VAR_REPEL); if f.repel & 0x8000 != 0 { f.repel = 0 }
        f.place = area_name((*gMapHeader.get()).regionMapSectionId as u8);
        let cap = GetCurrentLevelCap(); f.cap = (cap < 100).then_some(cap as u8);
        f.bag = [("ITEMS", POCKET_ITEMS), ("BALLS", POCKET_POKE_BALLS), ("TMS", POCKET_TM_HM), ("BERRIES", POCKET_BERRIES), ("KEY", POCKET_KEY_ITEMS)].into_iter().map(|(name, pocket)| {
            let many = (*(gBagPockets.get() as *const BagPocket).add(pocket as usize)).capacity() as u32;
            Pocket { name, items: (0..many).map(|i| item__GetBagItemIdAndQuantity(pocket, i)).filter(|s| s.itemId != 0).map(|s| (item(s.itemId), s.quantity)).collect() }
        }).collect();
        f.wild = self.wild();
        if fighting {
            let (flags, n) = (*gBattleTypeFlags.get(), (*gBattlersCount.get() as usize).min(4));
            let all: Vec<Option<Mon>> = (0..n).map(|i| self.fighter(i)).collect();
            let side = |s: usize| all.iter().skip(s).step_by(2).flatten().cloned().collect::<Vec<_>>();
            let outcome = match *gBattleOutcome.get() & 0x7F { 0 => Outcome::Going, 1 => Outcome::Won, 2 => Outcome::Lost, _ => Outcome::Other };
            if !side(1).is_empty() { f.battle = Some(Battle { trainer: flags & TRAINER != 0, link: flags & LINK != 0, foes: side(1), mine: side(0), outcome }) }
        } else {
            f.walking = extras::in_the_world();
            f.spot = (*one).pos.x as u16 as u32 | ((*one).pos.y as u16 as u32) << 16;
        }
        f
    }
}

impl Reader for Ported {
    // SAFETY, for all of these: the game waits between two frames, and its functions are called as it does it itself.
    fn look(&mut self) -> Facts { unsafe { self.all() } }
    fn can(&self, _: Act) -> bool { true }
    fn act(&mut self, act: Act) -> Result<(), &'static str> {
        unsafe {
            if act == Act::Pc { return extras::choose("pc", 0) }
            if !extras::in_the_world() { return Err("NOT NOW") }
            if extras::not_the_own_party() { return Err("NOT HERE") }
            match act {
                Act::Heal => {
                    // Whoever is lost in a Nuzlocke run stays lost: `nuzlocke::keep` sees to it in the strict one.
                    HealPlayerParty();
                }
                Act::Hatch(i) => {
                    let m = party(i as usize % 6);
                    if GetMonData2(m, IS_EGG) == 0 { return Err("NO EGG") }
                    let none = 0u8;
                    SetMonData(m, FRIENDSHIP, (&raw const none).cast());
                }
                Act::Pc => {}
            }
            Ok(())
        }
    }
    // The expansion has no poison damage on the map already.
    fn keeps(&self) -> Keep { Keep { no_poison: false, no_beep: true, mirage: true } }
    fn keep(&mut self, what: Keep) {
        unsafe {
            if (*gSaveBlock1Ptr.get()).is_null() { return }
            if what.mirage && GetMonData2(party(0), SPECIES) != 0 { VarSet(VAR_MIRAGE, GetMonData2(party(0), ID) as u16); }
            let sprites = *gBattleSpritesDataPtr.get();
            if what.no_beep && (*gMain.get()).inBattle() != 0 && !sprites.is_null() && !(*sprites).battlerData.is_null() { for i in [0, 2] { (*(*sprites).battlerData.add(i)).set_lowHpSong(1) } }
        }
    }
}

/// What `game.rs` calls. `source/STEPS.md` says where.
pub struct Companion { pub layer: Layer, reader: Ported, pub calm: bool, keep: bool, begin: Option<State>, lost: bool }
impl Default for Companion { fn default() -> Self { Self { layer: Layer::new(true), reader: Ported::default(), calm: false, keep: false, begin: None, lost: false } } }
impl Companion {
    /// The buttons for the game, or None: it stands still, because the companion lies over it.
    pub fn before(&mut self, keys: u16) -> Option<u16> { self.layer.before(keys) }
    /// After every frame of the game. When it stands still, once for every picture.
    pub fn after(&mut self, news: &mut Vec<String>) {
        // This thread calls functions of the game too: a null pointer is as harmless as in the game itself.
        crate::gba::nowhere::guard();
        let wants = self.layer.after(&mut self.reader, news);
        self.calm = wants.contains(&Want::Calm);
        self.keep |= wants.contains(&Want::Keep);
        if wants.contains(&Want::Offer) && self.begin.is_some() { self.lost = true }
    }
    /// A trainer battle has begun: keep this moment, as soon as the game is where that is possible.
    /// # Safety
    /// The game waits between two frames.
    pub unsafe fn moment(&mut self) {
        if !self.keep || !states::ready() { return }
        let mut now = State::default();
        states::take(&mut now);
        (self.begin, self.keep, self.lost) = (Some(now), false, false);
    }
    /// Also into the picture that is shown in between, if there is one: otherwise it flickers. That one may be twice as fine.
    pub fn draw(&mut self, screen: &mut Screen, between: Option<&mut Screen>) {
        let plain = between.is_some().then(|| screen.pixels.clone());
        self.layer.draw(screen);
        let (Some(between), Some(plain)) = (between, plain) else { return };
        let by = between.width / screen.width.max(1);
        if by == 0 || (between.width, between.height) != (screen.width * by, screen.height * by) { return }
        for (i, p) in screen.pixels.iter().enumerate().filter(|(i, p)| plain[*i] != **p) {
            let (x, y) = (i % screen.width * by, i / screen.width * by);
            for line in y..y + by { let at = line * between.width + x; between.pixels[at..at + by].fill(*p) }
        }
    }
    pub fn rows(&self) -> Vec<Row> { let mut rows = self.layer.rows(); if self.lost { rows.insert(0, Row::new("again", "RETRY THE BATTLE", &[], 0).about("BACK TO ITS BEGINNING")) } rows }
    /// None: not one of its rows.
    pub fn choose(&mut self, key: &str, value: usize) -> Option<Result<(), &'static str>> { if key == "again" { None } else { self.layer.choose(key, value) } }
    /// Where RETRY THE BATTLE goes back to.
    pub fn beginning(&self) -> Option<&State> { self.begin.as_ref() }
}
