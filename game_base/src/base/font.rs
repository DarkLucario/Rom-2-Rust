//! A tiny 5 by 7 font for debug text and button labels. Capitals, digits and a few signs.

const CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789:.-/!+";
#[rustfmt::skip]
const ROWS: [[u8; 7]; 42] = [
    [14,17,17,31,17,17,17], [30,17,17,30,17,17,30], [14,17,16,16,16,17,14], [30,17,17,17,17,17,30], [31,16,16,30,16,16,31], [31,16,16,30,16,16,16],
    [14,17,16,23,17,17,15], [17,17,17,31,17,17,17], [14,4,4,4,4,4,14], [7,2,2,2,2,18,12], [17,18,20,24,20,18,17], [16,16,16,16,16,16,31],
    [17,27,21,21,17,17,17], [17,25,21,19,17,17,17], [14,17,17,17,17,17,14], [30,17,17,30,16,16,16], [14,17,17,17,21,18,13], [30,17,17,30,20,18,17],
    [15,16,16,14,1,1,30], [31,4,4,4,4,4,4], [17,17,17,17,17,17,14], [17,17,17,17,17,10,4], [17,17,17,21,21,27,17], [17,17,10,4,10,17,17],
    [17,17,10,4,4,4,4], [31,1,2,4,8,16,31],
    [14,17,19,21,25,17,14], [4,12,4,4,4,4,14], [14,17,1,6,8,16,31], [30,1,1,14,1,1,30], [2,6,10,18,31,2,2], [31,16,30,1,1,17,14],
    [6,8,16,30,17,17,14], [31,1,2,4,8,8,8], [14,17,17,14,17,17,14], [14,17,17,15,1,2,12],
    [0,4,0,0,0,4,0], [0,0,0,0,0,0,4], [0,0,0,14,0,0,0], [1,1,2,4,8,16,16], [4,4,4,4,4,0,4], [0,4,4,31,4,4,0],
];

/// Calls `dot` for every lit pixel. Characters are 6 pixels apart; unknown ones are blank.
pub fn draw(text: &str, mut dot: impl FnMut(i32, i32)) {
    for (i, c) in text.chars().enumerate() {
        let Some(n) = CHARS.find(c.to_ascii_uppercase()) else { continue };
        for (y, row) in ROWS[n].iter().enumerate() {
            for x in 0..5 { if row >> (4 - x) & 1 != 0 { dot(i as i32 * 6 + x, y as i32) } }
        }
    }
}
/// Width in pixels.
pub fn width(text: &str) -> i32 { (text.chars().count() as i32 * 6 - 1).max(0) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn every_character_is_drawn_and_different() {
        let shape = |c: char| { let mut v = vec![]; draw(&c.to_string(), |x, y| v.push((x, y))); v };
        let all: Vec<_> = CHARS.chars().map(shape).collect();
        for (i, a) in all.iter().enumerate() { assert!(!a.is_empty()); for b in &all[i + 1..] { assert_ne!(a, b) } }
        assert_eq!(shape('a'), shape('A'));
        assert!(shape(' ').is_empty());
        assert_eq!((width("AB"), width("")), (11, 0));
    }
}
