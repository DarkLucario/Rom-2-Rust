//! Goals to reach, seen from the numbers the game itself keeps in its save. Nothing in the game changes, and what was reached stays reached, also after a
//! saved state or a new game. The app keeps them in the file "achievements", one name in each line.
use crate::{base::menu::{text, Row}, c_calls::*, c_globals::*, extras::{self, Choice}};
use std::{collections::BTreeSet, sync::{atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed}, Mutex}};

pub static QUIET: Choice = Choice::new("goals", "NOTICES", &["ON", "OFF"]).about("SAY IT WHEN ONE IS REACHED");
/// Its name in the file, its name for the player, what to do, and how much of what.
pub struct Goal { pub key: &'static str, name: &'static str, about: &'static str, count: u32, what: What }
#[derive(Clone, Copy)] enum What { Flag(u16), Flags(u16, u16), Stat(u8), Owned, Seen, Level, Party, Shiny, Money, Hours }
use What::*;
const fn g(key: &'static str, name: &'static str, about: &'static str, count: u32, what: What) -> Goal { Goal { key, name, about, count, what } }
const BADGE: u16 = 0x867;
const SYSTEM: u16 = 0x860;
pub static GOALS: [Goal; 44] = [
    g("badge1", "STONE BADGE", "BEAT ROXANNE IN RUSTBORO", 1, Flag(BADGE)), g("badge2", "KNUCKLE BADGE", "BEAT BRAWLY IN DEWFORD", 1, Flag(BADGE + 1)),
    g("badge3", "DYNAMO BADGE", "BEAT WATTSON IN MAUVILLE", 1, Flag(BADGE + 2)), g("badge4", "HEAT BADGE", "BEAT FLANNERY IN LAVARIDGE", 1, Flag(BADGE + 3)),
    g("badge5", "BALANCE BADGE", "BEAT NORMAN IN PETALBURG", 1, Flag(BADGE + 4)), g("badge6", "FEATHER BADGE", "BEAT WINONA IN FORTREE", 1, Flag(BADGE + 5)),
    g("badge7", "MIND BADGE", "BEAT TATE AND LIZA IN MOSSDEEP", 1, Flag(BADGE + 6)), g("badge8", "RAIN BADGE", "BEAT JUAN IN SOOTOPOLIS", 1, Flag(BADGE + 7)),
    g("champion", "CHAMPION", "ENTER THE HALL OF FAME", 1, Stat(10)), g("champion10", "TEN TIMES CHAMPION", "ENTER THE HALL OF FAME AGAIN AND AGAIN", 10, Stat(10)),
    g("catch1", "FIRST CATCH", "CATCH A WILD POKEMON", 1, Stat(11)), g("catch50", "COLLECTOR", "CATCH 50 POKEMON", 50, Stat(11)), g("catch300", "BOXES FULL", "CATCH 300 POKEMON", 300, Stat(11)),
    g("own25", "25 KINDS", "HAVE 25 KINDS IN THE POKEDEX", 25, Owned), g("own100", "100 KINDS", "HAVE 100 KINDS IN THE POKEDEX", 100, Owned), g("own200", "200 KINDS", "HAVE 200 KINDS IN THE POKEDEX", 200, Owned),
    g("own386", "386 KINDS", "HAVE 386 KINDS IN THE POKEDEX", 386, Owned), g("seen150", "SIGHTSEER", "SEE 150 KINDS", 150, Seen),
    g("shiny", "SHINY", "HAVE A SHINY POKEMON WITH YOU", 1, Shiny), g("six", "FULL TEAM", "HAVE SIX POKEMON WITH YOU", 6, Party),
    g("level30", "LEVEL 30", "RAISE A POKEMON TO LEVEL 30", 30, Level), g("level50", "LEVEL 50", "RAISE A POKEMON TO LEVEL 50", 50, Level), g("level100", "LEVEL 100", "RAISE A POKEMON TO LEVEL 100", 100, Level),
    g("evolve1", "IT CHANGED", "SEE A POKEMON EVOLVE", 1, Stat(14)), g("evolve20", "TWENTY CHANGES", "SEE 20 EVOLUTIONS", 20, Stat(14)),
    g("egg", "NEW LIFE", "HATCH AN EGG", 1, Stat(13)), g("egg30", "BREEDER", "HATCH 30 EGGS", 30, Stat(13)),
    g("trainers50", "RIVALS", "FIGHT 50 TRAINERS", 50, Stat(9)), g("trainers300", "VETERAN", "FIGHT 300 TRAINERS", 300, Stat(9)), g("wild500", "TALL GRASS", "MEET 500 WILD POKEMON", 500, Stat(8)),
    g("steps10000", "WALKER", "WALK 10000 STEPS", 10000, Stat(5)), g("steps100000", "HIKER", "WALK 100000 STEPS", 100000, Stat(5)), g("ledges", "JUMPER", "JUMP DOWN 50 LEDGES", 50, Stat(43)),
    g("fish", "ANGLER", "HOOK 25 POKEMON", 25, Stat(12)), g("berries", "GARDENER", "PLANT 30 BERRIES", 30, Stat(3)), g("rain", "WET", "GET RAINED ON", 1, Stat(40)), g("springs", "HOT SPRINGS", "BATHE IN LAVARIDGE", 1, Stat(49)),
    g("contest", "ON STAGE", "WIN A CONTEST", 1, Stat(41)), g("contest20", "STAR", "WIN 20 CONTESTS", 20, Stat(41)), g("jackpot", "JACKPOT", "HIT THE JACKPOT AT THE SLOTS", 1, Stat(28)),
    g("rich", "RICH", "HAVE 500000 IN YOUR WALLET", 500000, Money), g("hours", "TWENTY HOURS", "PLAY FOR 20 HOURS", 20, Hours),
    g("silver", "SILVER SYMBOLS", "ALL SEVEN SILVER SYMBOLS", 7, Flags(SYSTEM + 0x64, 7)), g("gold", "GOLD SYMBOLS", "ALL SEVEN GOLD SYMBOLS", 7, Flags(SYSTEM + 0x65, 7)),
];
static REACHED: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
static CHANGED: AtomicBool = AtomicBool::new(false);
static TURN: AtomicUsize = AtomicUsize::new(0);
static NEW: Mutex<Vec<&'static str>> = Mutex::new(vec![]);

impl Goal {
    pub unsafe fn now(&self) -> u32 {
        let party = || (0..6).map(|i| (gParties.get() as *mut crate::c_types::Pokemon).add(i)).filter(|m| GetMonData2(*m, 18) != 0 && GetMonData2(*m, 54) == 0);
        match self.what {
            Flag(f) => (FlagGet(f) != 0) as u32,
            Flags(f, n) => (0..n).filter(|i| FlagGet(f + i * 2) != 0).count() as u32,
            Stat(s) => GetGameStat(s),
            Owned => GetNationalPokedexCount(1) as u32, Seen => GetNationalPokedexCount(0) as u32,
            Level => party().map(|m| GetMonData2(m, 64) as u32).max().unwrap_or(0),
            Party => party().count() as u32,
            Shiny => party().any(|m| GetMonData2(m, 11) != 0) as u32,
            Money => GetMoney(&raw mut (**gSaveBlock1Ptr.get()).money),
            Hours => (**gSaveBlock2Ptr.get()).playTimeHours as u32,
        }
    }
}
/// After every frame of the game: one goal at a time, so that it costs nothing.
pub unsafe fn keep() {
    if !extras::in_the_world() || extras::not_the_own_party() { return }
    let i = TURN.fetch_add(1, Relaxed) % GOALS.len();
    let goal = &GOALS[i];
    if !REACHED.lock().unwrap().contains(goal.key) && goal.now() >= goal.count { REACHED.lock().unwrap().insert(goal.key); CHANGED.store(true, Relaxed); NEW.lock().unwrap().push(goal.name) }
    if i != GOALS.len() - 1 { return }
    let new = std::mem::take(&mut *NEW.lock().unwrap());
    if QUIET.on() { return }
    // An old save brings many at once.
    if new.len() > 3 { extras::tell(format!("{} ACHIEVEMENTS REACHED", new.len())) } else { for n in new { extras::tell(format!("ACHIEVEMENT: {n}")) } }
}
pub fn rows() -> Vec<Row> {
    let reached = REACHED.lock().unwrap();
    let mut rows = vec![Row::new(">goals", "ACHIEVEMENTS", &[], 0), Row::new("", text(&format!("{} OF {} REACHED", reached.len(), GOALS.len())), &[""], 0).on("goals"), QUIET.now().on("goals")];
    // SAFETY: the game's thread waits while the menu is asked for.
    let there = unsafe { !(*gSaveBlock1Ptr.get()).is_null() && !(*gSaveBlock2Ptr.get()).is_null() };
    for g in &GOALS {
        let how: &'static [&'static str] = if reached.contains(g.key) { &["DONE"] } else { one(text(&format!("{}/{}", if there { unsafe { g.now() } } else { 0 }.min(g.count), g.count))) };
        rows.push(Row::new("", g.name, how, 0).on("goals").about(g.about));
    }
    rows
}
/// A list with this one text, made once for each.
fn one(t: &'static str) -> &'static [&'static str] {
    static MADE: Mutex<std::collections::BTreeMap<&'static str, &'static [&'static str]>> = Mutex::new(std::collections::BTreeMap::new());
    MADE.lock().unwrap().entry(t).or_insert_with(|| Box::leak(Box::new([t])))
}
/// For the app's file, once after something was reached.
pub fn to_file() -> Option<String> { CHANGED.swap(false, Relaxed).then(|| REACHED.lock().unwrap().iter().map(|k| format!("{k}\n")).collect()) }
pub fn from_file(data: &[u8]) { let t = String::from_utf8_lossy(data).into_owned(); REACHED.lock().unwrap().extend(GOALS.iter().map(|g| g.key).filter(|k| t.lines().any(|l| l == *k))) }
