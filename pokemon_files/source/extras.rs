//! Choices that the original game does not offer. They are off until the app or a test turns them on, so the converted code can still be compared with the original.
use crate::{c_calls::*, c_globals::*, port_src_option_menu_c_001::DrawOptionMenuChoice};
use crate::base::menu::Row;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// "INSTANT" as a fourth text speed in the options. The game itself knows it as speed 3, its menu does not show it.
pub static INSTANT_TEXT: AtomicBool = AtomicBool::new(false);
pub fn instant_text() -> bool { INSTANT_TEXT.load(Relaxed) }

/// Leaving the naming screen with nothing or only spaces does not make a blank name.
pub static NO_BLANK_NAMES: AtomicBool = AtomicBool::new(false);

/// What the app has.
pub fn all_on() { for x in [&INSTANT_TEXT, &NO_BLANK_NAMES, &CENTERED] { x.store(true, Relaxed); } }

/// The naming screen is about to store its text. True: it was blank, and this has done what belongs there instead.
pub unsafe fn blank_name() -> bool {
    let s = &mut **sNamingScreen.get();
    if !NO_BLANK_NAMES.load(Relaxed) || s.textBuffer.iter().take_while(|c| **c != 0xFF).any(|c| *c != 0) { return false; }
    match s.templateNum {
        // A Pokemon without a nickname has the name of its species.
        CAUGHT_MON | NICKNAME => { StringCopyN(s.destBuffer, GetSpeciesName(s.monSpecies), (*s.template).maxChars + 1); true }
        PLAYER | BOX | RIVAL => true,  // the name from before
        _ => false,  // Walda's phrase and codes: there blank is an answer
    }
}
/// Pokemon in the party that got a blank name before this was fixed have the name of their species again. Call between two frames.
pub unsafe fn name_the_nameless() {
    const NAME: i32 = 16;  // MON_DATA_NICKNAME, MON_DATA_SPECIES
    const SPECIES: i32 = 18;
    for i in 0..6 {
        let mon = (gParties.get() as *mut crate::c_types::Pokemon).add(i);
        let (species, mut name) = (GetMonData2(mon, SPECIES), [0xFFu8; 32]);
        if species == 0 { continue; }
        GetMonData3(mon, NAME, name.as_mut_ptr());
        if name.iter().take_while(|c| **c != 0xFF).any(|c| *c != 0) { continue; }
        name.fill(0xFF);
        StringCopyN(name.as_mut_ptr(), GetSpeciesName(species as _), 13);
        SetMonData(mon, NAME, name.as_ptr().cast());
    }
}
const PLAYER: u8 = 0;
const BOX: u8 = 1;
const CAUGHT_MON: u8 = 2;
const NICKNAME: u8 = 3;
const RIVAL: u8 = 6;

/// Every Pokemon in a battle stands in the middle of the ground below it.
pub static CENTERED: AtomicBool = AtomicBool::new(false);
/// How far the middle of all the dots that can be seen in a picture is from the middle of its 64 x 64 pixels, by the picture's address.
static MIDDLES: std::sync::Mutex<std::collections::BTreeMap<usize, i32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

pub(crate) unsafe fn middle(picture: *const u32) -> i32 {
    if picture.is_null() { return 0; }
    if let Some(x) = MIDDLES.lock().unwrap().get(&(picture as usize)) { return *x; }
    let mut dots = vec![0u32; (GetDecompressedDataSize(picture) as usize).max(2048) / 4 + 1];
    DecompressDataWithHeaderWram(picture, dots.as_mut_ptr().cast());
    // 8 x 8 tiles of 8 x 8 dots. A u32 is one line of a tile, its lowest 4 bits are the dot on the left. 0 is nothing.
    // Not half way between its ends: a thin tail or a bone would push the body aside.
    let (mut many, mut sum) = (0, 0);
    for y in 0..64 { for x in 0..64 { if dots[y / 8 * 64 + x / 8 * 8 + y % 8] >> (x % 8 * 4) & 15 != 0 { many += 1; sum += x as i32 * 2 + 1 - 64; } } }
    let x = if many == 0 { 0 } else { (sum as f32 / many as f32 / 2.0).round() as i32 };
    MIDDLES.lock().unwrap().insert(picture as usize, x);
    x
}

/// Where the game puts a battler, `x` in the original. Its attacks ask for the same place.
pub unsafe fn centered(battler: u8, x: u8) -> u8 {
    if !CENTERED.load(Relaxed) || IsContest() != 0 || battler >= 4 || (*gBattleSpritesDataPtr.get()).is_null() { return x; }
    let position = battle__GetBattlerPosition(battler as _) as usize;
    let players = position & 1 == 0;
    // Alone, the player's Pokemon stands at 72. The middle of the ground is 64, as with two of them: 32 and 90 are on both sides of it.
    let ground = if position == 0 && GetBattlerCoordsIndex(battler as _) as i32 == 0 { x as i32 - 8 } else { x as i32 };
    let mut mon = GetBattlerMon(battler as _);
    let other = GetIllusionMonPtr(battler as _);
    if !other.is_null() { mon = other; }
    if mon.is_null() { return ground as u8; }
    let turned = (*(**gBattleSpritesDataPtr.get()).battlerData.add(battler as usize)).transformSpecies;
    let mut species = SanitizeSpeciesId(if turned != 0 { turned } else { GetMonData2(mon, 18) as _ });
    if species == UNOWN { species = GetUnownSpeciesId(if turned != 0 { (*gTransformedPersonalities.get())[battler as usize] } else { GetMonData2(mon, 0) }); }
    let info = &*(gSpeciesInfo.get() as *const crate::c_types::SpeciesInfo).add(species as usize);
    let (picture, hers) = if players { (info.backPic, info.backPicFemale) } else { (info.frontPic, info.frontPicFemale) };
    let picture = if !hers.is_null() && GetMonGender(mon) == 0xFE { hers } else { picture };
    (ground - middle(picture) + crate::sprite_places::aside(species, players)).clamp(0, 255) as u8
}

const UNOWN: u16 = 201;
const FONT_NORMAL: u8 = 1;
/// The choices stand between these columns of the window. The original's begin at 104, which is too narrow for four.
const FROM: i32 = 80;
const TO: i32 = 198;

/// For tests, between two frames: this text speed (0 to 3) from now on. A new game sets its own, so call it before every frame.
pub unsafe fn set_text_speed(speed: i32) {
    let two = *gSaveBlock2Ptr.get();
    if !two.is_null() { (*two).set_optionsTextSpeed(speed); }
}

/// Left or right in the line "TEXT SPEED".
pub unsafe fn choose_text_speed(selection: u8) -> u8 {
    let keys = (*gMain.get()).newKeys;
    let turn = if keys & 16 != 0 { 1 } else if keys & 32 != 0 { 3 } else { return selection };
    *sArrowPressed.get() = 1;
    (selection + turn) % 4
}

pub unsafe fn draw_text_speeds(selection: u8) {
    let fast = gText_TextSpeedFast.get() as *const u8;
    // Its first six bytes are the colours, as in the other choices. After them: INSTANT and the end of the text, in the game's own letters.
    let mut instant = [0xC3, 0xC8, 0xCD, 0xCE, 0xBB, 0xC8, 0xCE, 0xFF].iter().fold(Vec::from(std::slice::from_raw_parts(fast, 6)), |mut t, c| { t.push(*c); t });
    let texts = [gText_TextSpeedSlow.get() as *const u8, gText_TextSpeedMid.get() as *const u8, fast, instant.as_mut_ptr() as *const u8];
    let widths = texts.map(|t| GetStringWidth(FONT_NORMAL, t, 0));
    let free = TO - FROM - widths.iter().sum::<i32>();
    let mut x = FROM;
    for (i, text) in texts.into_iter().enumerate() {
        DrawOptionMenuChoice(text, (x + free * i as i32 / 3) as u8, 0, (i == selection as usize) as u8);
        x += widths[i];
    }
}

// ---- What the player can choose in the quick menu. All of it is off at first, and none of it changes how the game saves.

/// One choice: 0 is how the original plays.
pub struct Choice { pub row: Row, now: AtomicUsize }
impl Choice {
    pub(crate) const fn new(key: &'static str, label: &'static str, values: &'static [&'static str]) -> Self { Self { row: Row::new(key, label, values, 0), now: AtomicUsize::new(0) } }
    pub(crate) const fn about(self, about: &'static str) -> Self { Self { row: self.row.about(about), now: self.now } }
    pub fn value(&self) -> usize { self.now.load(Relaxed) }
    /// Its row in the menu, with the value it has now.
    pub fn now(&self) -> Row { Row { value: self.value(), ..self.row } }
    pub fn on(&self) -> bool { self.now.load(Relaxed) != 0 }
    pub fn set(&self, value: usize) { self.now.store(value.min(self.row.values.len() - 1), Relaxed) }
}
const SWITCH: &[&str] = &["OFF", "ON"];
/// The first Pokemon that can fight walks behind the player.
pub static FOLLOW: Choice = Choice::new("follow", "POKEMON FOLLOWS", SWITCH).about("THE FIRST IN YOUR PARTY WALKS BEHIND");
pub static RUN: Choice = Choice::new("run", "ALWAYS RUN", SWITCH).about("B WALKS");
pub static NO_ENCOUNTERS: Choice = Choice::new("encounters", "WILD POKEMON", &["ON", "OFF"]);
pub static REPEL: Choice = Choice::new("repel", "NEXT REPEL BY ITSELF", SWITCH).about("USES ONE FROM THE BAG WHEN IT ENDS");
/// The badge and the HM in the bag are enough: nobody has to learn the move.
pub static NO_HMS: Choice = Choice::new("hms", "HM WITHOUT LEARNING", SWITCH).about("THE BADGE AND THE HM ARE ENOUGH");
pub static TMS: Choice = Choice::new("tms", "TMS STAY", SWITCH).about("A TM IS NOT USED UP");
pub static EXP_ALL: Choice = Choice::new("exp", "EXP. FOR ALL", SWITCH).about("THE WHOLE PARTY LEARNS");
/// No experience above the level of the next Gym Leader's best Pokemon.
pub static LEVEL_CAP: Choice = Choice::new("cap", "LEVEL CAP", SWITCH).about("NO HIGHER THAN THE NEXT GYM LEADER");
pub static DEXNAV: Choice = Choice::new("dexnav", "DEXNAV", SWITCH).about("FIND HIDDEN POKEMON: START MENU");
/// While the player has turned the speed up, menus and choices in battle keep the usual one.
pub static CALM_MENUS: Choice = Choice::new("calm", "FAST IN MENUS TOO", SWITCH).about("SPEED STAYS UP WHILE YOU CHOOSE");
pub static CHOICES: [&Choice; 10] = [&RUN, &FOLLOW, &NO_ENCOUNTERS, &REPEL, &NO_HMS, &DEXNAV, &TMS, &EXP_ALL, &LEVEL_CAP, &CALM_MENUS];

pub fn rows() -> Vec<Row> {
    let mut rows = vec![Row::new("pc", "OPEN THE PC", &[], 0), crate::flight::row(), Row::new(">game", "GAME CHOICES", &[], 0)];
    rows.extend(CHOICES.iter().map(|c| c.now().on("game")));
    rows.extend(crate::nuzlocke::rows());
    rows.extend(crate::achievements::rows());
    rows
}
/// Between two frames.
pub unsafe fn choose(key: &str, value: usize) -> Result<(), &'static str> {
    if key == "pc" { return open_pc() }
    if key == "fly" { return crate::flight::choose() }
    if key == crate::achievements::QUIET.row.key { crate::achievements::QUIET.set(value); return Ok(()) }
    if let Some(done) = crate::nuzlocke::choose(key, value) { return done }
    let Some(c) = CHOICES.iter().find(|c| c.row.key == key) else { return Ok(()) };
    c.set(value);
    if key == "dexnav" { DEXNAV_WAS_ON.fetch_or(DEXNAV.on(), Relaxed); }
    // The follower comes and goes where the player stands.
    if key == "follow" && in_the_world() && (*gPlayerAvatar.get()).tileTransitionState != 1 { UpdateFollowingPokemon(); }
    Ok(())
}
/// After every frame of the game, for what stays set as long as a choice is on.
pub unsafe fn keep() {
    if DEXNAV.on() && in_the_world() && FlagGet(detector()) == 0 { FlagSet(detector()); }
    crate::flight::keep();
    crate::nuzlocke::keep();
    crate::achievements::keep();
}

/// Short news for the player. The app takes them after the frame.
pub static NEWS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);
pub fn tell(text: String) { let mut n = NEWS.lock().unwrap(); if n.len() < 20 { n.push(text) } }

/// The map is on the screen.
pub unsafe fn on_the_map() -> bool {
    let now = (*gMain.get()).callback2;
    now == CB2_Overworld as *const () as usize || now == crate::port_src_overworld_c_004::CB2_Overworld as *const () as usize
}
/// The player can walk now: no script, menu or change of the map.
pub unsafe fn in_the_world() -> bool {
    on_the_map() && !(*gSaveBlock1Ptr.get()).is_null() && ArePlayerFieldControlsLocked() == 0 && (*gPaletteFade.get()).active() == 0
}

unsafe fn open_pc() -> Result<(), &'static str> {
    if !in_the_world() || (*gPlayerAvatar.get()).tileTransitionState == 1 || crate::flight::flying() { return Err("NOT NOW") }
    // In the Battle Frontier the party is not the player's own for a while.
    if not_the_own_party() || InUnionRoom() != 0 { return Err("NOT HERE") }
    ScriptContext_SetupScript(EventScript_PC.get() as *const u8);
    Ok(())
}
const MAPSEC_BATTLE_FRONTIER: i32 = 58;
/// In the Battle Frontier the party can be a borrowed one, and nobody is lost there.
pub unsafe fn not_the_own_party() -> bool { (*gMapHeader.get()).regionMapSectionId as i32 == MAPSEC_BATTLE_FRONTIER || InBattlePike() != 0 || CurrentBattlePyramidLocation() != 0 }
/// Something that is thrown at a wild Pokemon.
pub unsafe fn is_a_ball(item: u16) -> bool { (*(gItemsInfo.get() as *const crate::c_types::ItemInfo).add(item as usize)).pocket() == POCKET_POKE_BALLS }
const POCKET_POKE_BALLS: i32 = 1;

pub unsafe fn reusable(item: u16) -> bool { TMS.on() && (*(gItemsInfo.get() as *const crate::c_types::ItemInfo).add(crate::port_src_item_c_002c::SanitizeItemId(item) as usize)).pocket() == POCKET_TM_HM }
const POCKET_TM_HM: i32 = 2;

/// The last Repel has worn off. True: another one from the bag works now, the strongest first.
pub unsafe fn next_repel() -> bool {
    if !REPEL.on() { return false }
    let Some(item) = [MAX_REPEL, SUPER_REPEL, REPEL_ITEM].into_iter().find(|i| CheckBagHasItem(*i, 1) != 0) else { return false };
    RemoveBagItem(item, 1);
    VarSet(0x4021, GetItemHoldEffectParam(item) as u16);
    PlaySE(47);
    true
}
const REPEL_ITEM: u16 = 114;
const SUPER_REPEL: u16 = 115;
const MAX_REPEL: u16 = 116;

/// Which HM teaches this move, and which badge it needs: the flag of the badge.
const HMS: [(u16, u16, u16); 8] = [(15, 682, 1), (19, 683, 6), (57, 684, 5), (70, 685, 4), (148, 686, 2), (249, 687, 3), (127, 688, 8), (291, 689, 7)];
const FLAG_BADGE01_GET: u16 = 0x867;

/// Who uses this field move although nobody knows it: the first Pokemon in the party, and its species.
pub unsafe fn helper(move_: u16) -> Option<(u16, u16)> {
    if !NO_HMS.on() { return None }
    let hm = HMS.iter().find(|h| h.0 == move_)?;
    if CheckBagHasItem(hm.1, 1) == 0 || FlagGet(FLAG_BADGE01_GET + hm.2 - 1) == 0 { return None }
    (0..6).find_map(|i| {
        let mon = (gParties.get() as *mut crate::c_types::Pokemon).add(i);
        let species = GetMonData2(mon, 18) as u16;
        (species != 0 && GetMonData2(mon, MON_DATA_IS_EGG) == 0).then_some((i as u16, species))
    })
}

/// Fly and Flash are used from the party's menu. It has room for eight lines, and three more come after these.
pub unsafe fn more_field_moves(mons: *mut crate::c_types::Pokemon, slot: u8) {
    if !NO_HMS.on() { return }
    let menu = &mut **sPartyMenuInternal.get();
    for (move_, line) in [(19u16, MENU_FIELD_MOVES + 5), (148, MENU_FIELD_MOVES + 1)] {
        let knows = (0..menu.numActions as usize).any(|i| menu.actions[i] == line);
        if !knows && menu.numActions < 5 && GetMonData2(mons.add(slot as usize), MON_DATA_IS_EGG) == 0 && helper(move_).is_some() {
            menu.actions[menu.numActions as usize] = line;
            menu.numActions += 1;
        }
    }
}
const MENU_FIELD_MOVES: u8 = 28;
const MON_DATA_IS_EGG: i32 = 54;

// The DexNav keeps two flags and two variables that nothing else in the game uses. Without it the original asks for number 0, which is never set.
static DEXNAV_WAS_ON: AtomicBool = AtomicBool::new(false);
fn dexnav(place: u16) -> u16 { if DEXNAV_WAS_ON.load(Relaxed) { place } else { 0 } }
pub fn searching() -> u16 { dexnav(0x20) }
pub fn detector() -> u16 { dexnav(0x21) }
pub fn wanted() -> u16 { dexnav(0x404E) }
pub fn steps() -> u16 { dexnav(0x4083) }

/// The player is choosing something: in a menu, a shop, the PC, or what to do in a battle.
pub unsafe fn in_a_menu() -> bool {
    let now = (*gMain.get()).callback2;
    macro_rules! is { ($($f:path),*) => { false $(|| now == $f as *const () as usize)* } }
    if (*gMain.get()).inBattle() != 0 && (*gBattlersCount.get()) > 0 {
        let doing = *(gBattlerControllerFuncs.get() as *const usize);
        let third = *(gBattlerControllerFuncs.get() as *const usize).add(2);
        return [doing, third].iter().any(|d| [crate::port_src_battle_controller_player_c_002::HandleInputChooseAction as *const () as usize, crate::port_src_battle_controller_player_c_002::HandleInputChooseTarget as *const () as usize,
            crate::port_src_battle_controller_player_c_003::HandleInputChooseMove as *const () as usize, HandleInputChooseTarget as *const () as usize, HandleInputChooseMove as *const () as usize].contains(d))
            || is!(crate::port_src_item_menu_c_002::CB2_Bag, crate::port_src_party_menu_c_002::CB2_UpdatePartyMenu, crate::port_src_pokemon_summary_screen_c_003::MainCB2);
    }
    is!(crate::port_src_item_menu_c_002::CB2_Bag, crate::port_src_party_menu_c_002::CB2_UpdatePartyMenu, crate::port_src_pokemon_summary_screen_c_003::MainCB2, crate::port_src_option_menu_c_001::MainCB2,
        crate::port_src_naming_screen_c_004::CB2_NamingScreen, crate::port_src_pokedex_c_003::CB2_Pokedex, crate::port_src_pokemon_storage_system_c_004::CB2_PokeStorage, crate::port_src_pokenav_c_001::CB2_Pokenav,
        crate::port_src_region_map_c_007::CB2_FlyMap, crate::port_src_shop_c_001::CB2_BuyMenu, crate::port_src_trainer_card_c_001::CB2_TrainerCard, crate::port_src_move_relearner_c_001::CB2_MoveRelearnerMain)
        || FuncIsActiveTask(Task_ShowStartMenu as *const () as usize) != 0 || FuncIsActiveTask(crate::port_src_start_menu_c_002::Task_ShowStartMenu as *const () as usize) != 0
}
pub const MENU_ACTION_DEXNAV: u8 = 14;
