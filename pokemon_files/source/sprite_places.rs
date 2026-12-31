//! Where each Pokemon stands in battle, set by the player in the game's own sprite tool ("Sprite Coords"). The original only shows other heights there and
//! forgets them. Here there are also two lines for left and right, everything is kept in the file "sprites", and battles use it.
use crate::{base::saves::Saves, c_calls::*, c_globals::*, c_types::{PokemonSpriteVisualizer, SpeciesInfo}, extras};
use std::{collections::BTreeMap, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Mutex}};

/// The lines of the page, from top to bottom.
pub const ROWS: u8 = 5;
const BACK_X: usize = 0; const BACK_Y: usize = 1; const FRONT_X: usize = 2; const FRONT_Y: usize = 3; const FRONT_HIGH: usize = 4;
/// Pixels from one line to the next: five have to fit where the original has four of 12.
const LINE: u8 = 9;
/// So far from the original's value, as in the original.
const FAR: i32 = 20;

/// How far from the original's place, by species.
static MOVED: Mutex<BTreeMap<u16, [i32; 5]>> = Mutex::new(BTreeMap::new());
/// The heights in the original's table, of every species that was ever moved.
static FIRST: Mutex<BTreeMap<u16, [i32; 5]>> = Mutex::new(BTreeMap::new());
static CHANGED: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool { extras::CENTERED.load(Relaxed) }

unsafe fn info(species: u16) -> *mut SpeciesInfo { (gSpeciesInfo.get() as *mut SpeciesInfo).add(species as usize) }
unsafe fn first(species: u16) -> [i32; 5] {
    *FIRST.lock().unwrap().entry(species).or_insert_with(|| { let i = &*info(species); [0, i.backPicYOffset as i32, 0, i.frontPicYOffset as i32, i.enemyMonElevation as i32] })
}
fn moved(species: u16) -> [i32; 5] { MOVED.lock().unwrap().get(&species).copied().unwrap_or_default() }
/// How far to the right it stands, in front of the player (`back`) or opposite.
pub fn aside(species: u16, back: bool) -> i32 { moved(species)[if back { BACK_X } else { FRONT_X }] }
/// The smallest and the largest value of a line.
fn ends(row: usize, first: i32) -> (i32, i32) { if row == BACK_X || row == FRONT_X { (-FAR, FAR) } else { (0, first + FAR) } }

/// The game reads the heights in many places, all of them from its table. So they are written there.
pub unsafe fn set(species: u16, by: [i32; 5]) {
    let first = first(species);
    let mut now = [0; 5];
    for row in 0..5 { let (low, high) = ends(row, first[row]); now[row] = first[row].saturating_add(by[row]).clamp(low, high); }
    let i = info(species);
    ((*i).backPicYOffset, (*i).frontPicYOffset, (*i).enemyMonElevation) = (now[BACK_Y] as u8, now[FRONT_Y] as u8, now[FRONT_HIGH] as u8);
    let by: [i32; 5] = std::array::from_fn(|row| now[row] - first[row]);
    let mut all = MOVED.lock().unwrap();
    if by == [0; 5] { all.remove(&species); } else { all.insert(species, by); }
}

pub fn save(saves: &Saves) {
    if !CHANGED.swap(false, Relaxed) { return }
    let text: String = MOVED.lock().unwrap().iter().map(|(s, m)| format!("{s} {} {} {} {} {}\n", m[0], m[1], m[2], m[3], m[4])).collect();
    if saves.write("sprites", text.as_bytes()).is_err() { CHANGED.store(true, Relaxed) }
}
/// Lines that cannot be read are left out.
pub unsafe fn load(saves: &Saves) {
    let Some(file) = saves.read("sprites") else { return };
    for line in String::from_utf8_lossy(&file).lines() {
        let Ok(n) = line.split_whitespace().map(str::parse::<i32>).collect::<Result<Vec<_>, _>>() else { continue };
        if n.len() == 6 && n[0] > 0 && (n[0] as usize) < (*gSpeciesInfo.get()).len() { set(n[0] as u16, [n[1], n[2], n[3], n[4], n[5]]) }
    }
}

// ---- The page in the sprite tool.

unsafe fn species(data: *mut PokemonSpriteVisualizer) -> u16 { if IsSpeciesEnabled((*data).currentmonId) != 0 { SanitizeSpeciesId((*data).currentmonId) } else { 0 } }

/// Both pictures stand as in a battle: in the middle of their ground, and then as far aside as was chosen.
pub unsafe fn place(data: *mut PokemonSpriteVisualizer) {
    if !on() { return }
    let species = species(data);
    let i = &*info(species);
    let hers = (*data).isFemale != 0;
    let picture = |his: *const u32, her: *const u32| if hers && !her.is_null() { her } else { his };
    let sprites = &mut *gSprites.get();
    sprites[(*data).backspriteId as usize].x = (64 - extras::middle(picture(i.backPic, i.backPicFemale)) + aside(species, true)) as i16;
    sprites[(*data).frontspriteId as usize].x = ((*sBattlerCoords.get())[1].x as i32 - extras::middle(picture(i.frontPic, i.frontPicFemale)) + aside(species, false)) as i16;
}
/// The arrow stands at its line. The page about the shadow uses the same arrow and has three lines.
pub unsafe fn arrow(data: *mut PokemonSpriteVisualizer) {
    if !on() { return }
    let here = (*data).currentSubmenu == 2;
    // The original shows the one that walks behind the player again when the colours change, on top of the values.
    if (*data).currentSubmenu >= 2 && (*data).followerspriteId != 0 { (*gSprites.get())[(*data).followerspriteId as usize].set_invisible(1); }
    if !here && (*data).submenuYpos[2] > 2 { (*data).submenuYpos[2] = 0; }
    let row = (*data).submenuYpos[2];
    (*data).yPosModifyArrows.currentDigit = row;
    (*gSprites.get())[(*data).yPosModifyArrows.arrowSpriteId[0] as usize].y = 119 + (row * if here { LINE } else { 12 }) as i16;
}
/// Left or right in the chosen line. After one end comes the other.
pub unsafe fn change(data: *mut PokemonSpriteVisualizer, more: bool) {
    let (species, row) = (species(data), (*data).submenuYpos[2] as usize);
    if species == 0 || row >= 5 { return }
    let (first, mut by) = (first(species), moved(species));
    let (low, high) = ends(row, first[row]);
    let now = first[row] + by[row] + if more { 1 } else { -1 };
    by[row] = if now > high { low } else if now < low { high } else { now } - first[row];
    set(species, by);
    CHANGED.store(true, Relaxed);
    place(data);
    pokemon_sprite_visualizer__ApplyOffsetSpriteValues(data);
    values(data);
}

/// In the game's letters.
fn letters(text: &str) -> Vec<u8> {
    text.bytes().map(|c| match c { b'0'..=b'9' => c - b'0' + 0xA1, b'A'..=b'Z' => c - b'A' + 0xBB, b'a'..=b'z' => c - b'a' + 0xD5, b':' => 0xF0, b'-' => 0xAE, _ => 0 }).chain([0xFF]).collect()
}
unsafe fn write(window: u8, x: u8, row: usize, text: &str) {
    const FONT_SMALL: u8 = 0;
    let colours = [0u8, 2, 3];  // nothing behind the letters: the lines are closer than the letters are high
    AddTextPrinterParameterized4(window, FONT_SMALL, x, row as u8 * LINE, 0, 0, colours.as_ptr(), 0, letters(text).as_ptr());
}
pub unsafe fn names() { for (row, name) in ["Back X:", "Back Y:", "Front X:", "Front Y:", "F elev:"].iter().enumerate() { write(2, 0, row, name) } }
pub unsafe fn values(data: *mut PokemonSpriteVisualizer) {
    let species = species(data);
    let (first, by) = (first(species), moved(species));
    FillWindowPixelBuffer(3, 0);
    for row in 0..5 {
        write(3, 0, row, "const val:");
        write(3, 50, row, &first[row].to_string());
        write(3, 70, row, "new val:");
        write(3, 110, row, &(first[row] + by[row]).to_string());
    }
}
