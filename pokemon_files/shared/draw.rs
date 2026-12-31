//! Boxes, bars and letters for the pages. The app's own font has capitals only; the signs that names and numbers need are added here.
use crate::base::{font, screen::{rgb, Screen}};

pub const BACK: u32 = rgb(22, 27, 40); pub const PANEL: u32 = rgb(38, 46, 66); pub const EDGE: u32 = rgb(74, 88, 120); pub const TEXT: u32 = rgb(240, 243, 250); pub const DIM: u32 = rgb(150, 162, 188);
pub const GOLD: u32 = rgb(255, 208, 92); pub const GREEN: u32 = rgb(88, 208, 120); pub const YELLOW: u32 = rgb(240, 200, 64); pub const RED: u32 = rgb(236, 92, 84); pub const BLUE: u32 = rgb(92, 158, 248);

#[rustfmt::skip]
const MORE: [(char, [u8; 7]); 9] = [('%', [24,25,2,4,8,19,3]), (',', [0,0,0,0,4,4,8]), ('\'', [4,4,8,0,0,0,0]), ('?', [14,17,1,2,4,0,4]), ('(', [2,4,8,8,8,4,2]), (')', [8,4,2,2,2,4,8]), ('>', [8,4,2,1,2,4,8]), ('*', [0,21,14,31,14,21,0]), ('$', [30,17,30,16,30,16,16])];
pub fn text(s: &mut Screen, x: i32, y: i32, t: &str, color: u32) {
    for (i, c) in t.chars().enumerate() {
        let left = x + i as i32 * 6;
        let c = match c { 'é' | 'É' | 'è' => 'E', '’' => '\'', '♀' => 'F', '♂' => 'M', c => c };
        match MORE.iter().find(|m| m.0 == c) {
            Some((_, rows)) => for (dy, row) in rows.iter().enumerate() { for dx in 0..5 { if row >> (4 - dx) & 1 != 0 { s.set(left + dx, y + dy as i32, color) } } },
            None => s.text(left, y, c.encode_utf8(&mut [0; 4]), color),
        }
    }
}
/// Not longer than `room` pixels.
pub fn fit(t: &str, room: i32) -> String { t.chars().take(((room + 1) / 6).max(0) as usize).collect() }
pub fn right(s: &mut Screen, x: i32, y: i32, t: &str, color: u32) { text(s, x - font::width(t), y, t, color) }
pub fn middle(s: &mut Screen, x: i32, w: i32, y: i32, t: &str, color: u32) { text(s, x + (w - font::width(t)) / 2, y, t, color) }
pub fn panel(s: &mut Screen, x: i32, y: i32, w: i32, h: i32, fill: u32) {
    s.rect(x + 1, y, w - 2, h, EDGE); s.rect(x, y + 1, w, h - 2, EDGE); s.rect(x + 1, y + 1, w - 2, h - 2, fill);
}
pub fn hp_color(hp: u16, most: u16) -> u32 { if hp as u32 * 2 > most as u32 { GREEN } else if hp as u32 * 5 > most as u32 { YELLOW } else { RED } }
pub fn bar(s: &mut Screen, x: i32, y: i32, w: i32, h: i32, hp: u16, most: u16) {
    s.rect(x, y, w, h, rgb(12, 15, 24));
    let full = if hp == 0 || most == 0 { 0 } else { ((w - 2) as i64 * hp.min(most) as i64 / most as i64).max(1) as i32 };
    s.rect(x + 1, y + 1, full, h - 2, hp_color(hp, most));
}
pub fn icon(s: &mut Screen, x: i32, y: i32, pixels: &[u32], faded: bool) {
    for (i, p) in pixels.iter().enumerate().take(1024) { if *p != 0 { s.set(x + i as i32 % 32, y + i as i32 / 32, if faded { 0xFF00_0000 | (*p >> 1 & 0x7F_7F7F) } else { *p }) } }
}
/// A colour for each type, by its name: engines number them differently.
pub fn type_color(name: &str) -> u32 {
    match name { "FIRE" => rgb(224, 108, 52), "WATER" => rgb(78, 128, 226), "GRASS" => rgb(92, 170, 72), "ELECTRIC" => rgb(206, 164, 30), "PSYCHIC" => rgb(226, 82, 128), "ICE" => rgb(86, 172, 186), "DRAGON" => rgb(104, 66, 224), "DARK" => rgb(92, 74, 62), "FAIRY" => rgb(214, 118, 160),
        "FIGHTING" => rgb(176, 52, 44), "FLYING" => rgb(136, 118, 210), "POISON" => rgb(148, 62, 148), "GROUND" => rgb(184, 146, 78), "ROCK" => rgb(156, 138, 56), "BUG" => rgb(142, 156, 34), "GHOST" => rgb(98, 78, 134), "STEEL" => rgb(128, 128, 158), _ => rgb(128, 126, 104) }
}
pub fn kind(s: &mut Screen, x: i32, y: i32, name: &str) -> i32 { let w = 51; s.rect(x, y, w, 9, type_color(name)); middle(s, x, w, y + 1, name, TEXT); w + 2 }
