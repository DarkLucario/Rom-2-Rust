//! The quick menu over a running game: the app's own rows, and those of the game. It opens with a click on a stick, or MENU on the screen.
//! While it is open the game stands still. What was chosen is kept in the file "settings".

use super::{font, screen::{rgb, Screen}};

/// One line of the menu. Without values it is something to do, otherwise left and right go through the values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row { pub key: &'static str, pub label: &'static str, pub values: &'static [&'static str], pub value: usize,
    /// The page it is on: "" is the first one. A row whose key is `>name`, without values, leads to the page `name`.
    pub page: &'static str,
    /// What it does, in one line. It is shown while the row is chosen.
    pub about: &'static str }
impl Row { pub const fn new(key: &'static str, label: &'static str, values: &'static [&'static str], value: usize) -> Self { Self { key, label, values, value, page: "", about: "" } }
    pub const fn on(self, page: &'static str) -> Self { Self { page, ..self } }
    pub const fn about(self, about: &'static str) -> Self { Self { about, ..self } }
    /// Rows with the key "" are only there to be read. Those that begin with a dot can be changed, but are no settings.
    fn setting(&self) -> bool { !self.values.is_empty() && !self.key.is_empty() && !self.key.starts_with('.') }
}

/// A text that is made while the program runs, for a row. Each one is kept once.
pub fn text(t: &str) -> &'static str {
    static KEPT: std::sync::Mutex<std::collections::BTreeSet<&'static str>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut kept = KEPT.lock().unwrap();
    if let Some(k) = kept.get(t) { return k }
    let new: &'static str = Box::leak(t.to_owned().into_boxed_str());
    kept.insert(new);
    new
}

pub const UP: u32 = 1; pub const DOWN: u32 = 2; pub const LEFT: u32 = 4; pub const RIGHT: u32 = 8; pub const YES: u32 = 16; pub const NO: u32 = 32;
/// Frames until a held direction repeats, and between two repeats.
const WAIT: u32 = 20;
const AGAIN: u32 = 4;
const LINE: i32 = 11;

#[derive(Default)]
pub struct Menu { pub open: bool, pub page: &'static str, pub at: usize, first: usize, held: u32, time: u32, said: Option<&'static str> }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event { None, Close, Changed(usize, usize), Do(usize) }

impl Menu {
    /// `held` are the buttons that are down now: those that opened the menu do not count in it.
    pub fn show(&mut self, held: u32) { self.turn(""); (self.open, self.held, self.time, self.said) = (true, held, 0, None) }
    fn turn(&mut self, page: &'static str) { if page.is_empty() { if !self.page.is_empty() { self.at = self.first } } else { (self.first, self.at) = (self.at, 0) } self.page = page }
    /// The answer to something that could not be done.
    pub fn say(&mut self, text: &'static str) { self.said = Some(text) }
    pub fn step(&mut self, held: u32, rows: &[Row]) -> Event {
        let new = held & !self.held;
        self.time = if held == self.held { self.time + 1 } else { 0 };
        self.held = held;
        let turn = if self.time >= WAIT && (self.time - WAIT) % AGAIN == 0 { held & (UP | DOWN | LEFT | RIGHT) } else { new };
        if turn != 0 { self.said = None }
        if new & NO != 0 && !self.page.is_empty() { self.turn(""); return Event::None }
        if new & NO != 0 || rows.is_empty() { self.open = false; return Event::Close }
        self.at = self.at.min(rows.len() - 1);
        if turn & UP != 0 { self.at = (self.at + rows.len() - 1) % rows.len(); return Event::None }
        if turn & DOWN != 0 { self.at = (self.at + 1) % rows.len(); return Event::None }
        let (row, n) = (&rows[self.at], rows[self.at].values.len());
        if let Some(page) = row.key.strip_prefix('>') { if (new & YES | turn & RIGHT) != 0 { self.turn(page) } return Event::None }
        if row.key.is_empty() { return Event::None }
        if n == 0 { return if new & YES != 0 { Event::Do(self.at) } else { Event::None } }
        if turn & LEFT != 0 { Event::Changed(self.at, (row.value + n - 1) % n) } else if turn & RIGHT != 0 || new & YES != 0 { Event::Changed(self.at, (row.value + 1) % n) } else { Event::None }
    }
    /// Over `picture`, the last one of the game.
    pub fn draw(&self, picture: &mut Screen, rows: &[Row]) {
        for p in &mut picture.pixels { *p = 0xFF00_0000 | (*p >> 2 & 0x3F_3F3F) }
        let (white, grey, gold) = (rgb(255, 255, 255), rgb(150, 160, 175), rgb(255, 210, 90));
        let width = 216.min(picture.width as i32 - 8);
        let left = (picture.width as i32 - width) / 2;
        let fit = ((picture.height as i32 - 30) / LINE).max(1) as usize;
        let first = self.at.saturating_sub(fit / 2).min(rows.len().saturating_sub(fit));
        picture.text(left, 5, "MENU", gold);
        for (i, row) in rows.iter().enumerate().skip(first).take(fit) {
            let y = 18 + (i - first) as i32 * LINE;
            if i == self.at { picture.rect(left - 3, y - 2, width + 6, LINE, rgb(45, 70, 110)) }
            picture.text(left, y, row.label, if i == self.at { white } else { grey });
            if row.key.starts_with('>') { picture.text(left + width - font::width("..."), y, "...", grey) }
            if let Some(v) = row.values.get(row.value) { picture.text(left + width - font::width(v), y, v, if row.values.len() < 10 && row.value != 0 { gold } else if i == self.at { white } else { grey }) }
        }
        // How far down the list this is.
        if rows.len() > fit { let h = fit as i32 * LINE; picture.rect(left + width + 5, 16 + h * first as i32 / rows.len() as i32, 1, h * fit as i32 / rows.len() as i32, grey) }
        picture.text(left, picture.height as i32 - 10, self.said.unwrap_or(match rows.get(self.at) { Some(r) if !r.about.is_empty() => r.about, _ => "A CHOOSE   B BACK" }), if self.said.is_some() { gold } else { grey });
    }
}

/// "key=2" for every row with values. Unknown keys and values, from a newer or older version of the app, are passed over.
pub fn write(rows: &[Row]) -> String { rows.iter().filter(|r| r.setting()).map(|r| format!("{}={}\n", r.key, r.value)).collect() }
pub fn read(text: &str, rows: &[Row]) -> Vec<(&'static str, usize)> {
    text.lines().filter_map(|l| { let (key, v) = l.split_once('=')?; let v = v.parse().ok()?; rows.iter().find(|r| r.setting() && r.key == key && v < r.values.len()).map(|r| (r.key, v)) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn a_page_and_back() {
        let r = [Row::new("a", "A", &[], 0), Row::new(">more", "MORE", &[], 0)];
        let mut m = Menu::default(); m.show(0);
        for k in [DOWN, 0, YES, 0] { assert_eq!(m.step(k, &r), Event::None); }
        assert_eq!((m.page, m.at), ("more", 0));
        assert_eq!((m.step(NO, &r), m.page, m.at, m.open), (Event::None, "", 1, true));
        m.step(0, &r);
        assert_eq!(m.step(NO, &r), Event::Close);
    }
    fn rows() -> Vec<Row> { vec![Row::new("a", "FIRST", &["OFF", "ON"], 0), Row::new("b", "DO IT", &[], 0), Row::new("c", "LAST", &["0", "1", "2"], 2)] }

    #[test] fn buttons_move_and_choose() {
        let (mut m, r) = (Menu::default(), rows());
        m.show(NO | YES);
        assert_eq!(m.step(NO | YES, &r), Event::None, "the buttons that were down already");
        m.step(0, &r);
        assert_eq!(m.step(YES, &r), Event::Changed(0, 1));
        m.step(0, &r); m.step(DOWN, &r); m.step(0, &r);
        assert_eq!((m.step(RIGHT, &r), m.step(0, &r), m.step(YES, &r)), (Event::None, Event::None, Event::Do(1)));
        m.step(0, &r); m.step(DOWN, &r); m.step(0, &r);
        assert_eq!((m.step(LEFT, &r), m.step(0, &r), m.step(RIGHT, &r)), (Event::Changed(2, 1), Event::None, Event::Changed(2, 0)));
        m.step(0, &r); m.step(DOWN, &r); assert_eq!(m.at, 0); m.step(0, &r); m.step(UP, &r); assert_eq!(m.at, 2);
        m.step(0, &r);
        assert_eq!((m.step(NO, &r), m.open), (Event::Close, false));
    }
    #[test] fn a_held_direction_repeats() {
        let (mut m, r) = (Menu::default(), rows());
        m.show(0);
        let turns = (0..WAIT + 3 * AGAIN + 1).filter(|_| { let was = m.at; m.step(DOWN, &r); m.at != was }).count();
        assert_eq!(turns, 5);
    }
    #[test] fn settings_are_read_back() {
        let r = rows();
        assert_eq!(write(&r), "a=0\nc=2\n");
        assert_eq!(read("a=1\nc=3\nold=1\nb=0\nc\n", &r), [("a", 1)]);
    }
    #[test] fn lines_to_read_and_changes_that_are_no_settings() {
        let r = [Row::new("", "READ", &["7"], 0), Row::new(text(".x"), "CHANGE", &["0", "1"], 0)];
        let mut m = Menu::default(); m.show(0);
        assert_eq!((m.step(YES, &r), write(&r), read(".x=1\n=0", &r)), (Event::None, String::new(), vec![]));
        m.step(0, &r); m.step(DOWN, &r); m.step(0, &r);
        assert_eq!(m.step(YES, &r), Event::Changed(1, 1));
        assert_eq!(text("a b").as_ptr(), text(&"a b".to_string()).as_ptr());
    }
    #[test] fn it_fits_on_a_small_picture() {
        let mut m = Menu::default(); m.show(0);
        for size in [(240, 160), (384, 160), (160, 144), (480, 272)] {
            let mut s = Screen::new(size.0, size.1); s.clear(rgb(255, 255, 255));
            let many: Vec<Row> = (0..30).map(|_| rows()[0]).collect();
            for _ in 0..30 { m.draw(&mut s, &many); m.step(DOWN, &many); m.step(0, &many); }
        }
    }
}
