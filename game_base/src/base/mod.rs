//! What every converted game needs around it: picture, sound, input and saves.
//!
//! The game implements [`Game`] and sees only [`Io`]. Nothing in this file knows about Android, so the whole game can be
//! run and tested on the PC with [`Machine`]. The Android side is `android.rs`.

pub mod clock;
pub mod font;
pub mod menu;
pub mod saves;
pub mod screen;
pub mod sound;
pub mod touch;
#[cfg(target_os = "android")] pub mod android;
#[cfg(target_os = "android")] mod aaudio;
#[cfg(target_os = "android")] mod gl;

use crate::{gamepad::{Button, Gamepads, Profile}, wide};
use saves::Saves;
use screen::{Rect, Scale, Screen};

/// The original machine, as the game expects it.
pub struct Setup {
    pub width: usize, pub height: usize,
    /// Width divided by height as a player saw it. Not always `width / height`: a TV showed 256 x 224 as 4:3.
    pub shape: f32,
    /// The widest picture the game can draw. The same as `width` turns widescreen off.
    pub max_width: usize,
    /// Frames per second of the original: 59.7275 for GBA, 59.94 for PSP and most consoles.
    pub fps: f64,
    /// Sound samples per second the game makes.
    pub sample_rate: u32,
    /// The game's usual speed: one of `SPEEDS`. L2 goes back to it.
    pub speed: u32,
    pub scale: Scale,
    pub profile: Profile,
    pub touch: Vec<touch::Control>,
    /// The console's buttons: name and bit, for the player to choose from.
    pub buttons: &'static [(&'static str, u32)],
}
impl Setup {
    pub fn gba() -> Self { Self { width: 240, height: 160, shape: 1.5, max_width: 480, fps: 59.7275, sample_rate: 32768, speed: 1, scale: Scale::Fit, profile: Profile::gba(), touch: touch::gba(),
        buttons: &[("A", 0x1), ("B", 0x2), ("L", 0x200), ("R", 0x100), ("SELECT", 0x4), ("START", 0x8)] } }
    pub fn psp() -> Self { Self { width: 480, height: 272, shape: 480.0 / 272.0, max_width: 720, fps: 59.94, sample_rate: 44100, speed: 1, scale: Scale::Fit, profile: Profile::psp(), touch: touch::psp(),
        buttons: &[("CROSS", 0x4000), ("CIRCLE", 0x2000), ("SQUARE", 0x8000), ("TRIANGLE", 0x1000), ("L", 0x100), ("R", 0x200), ("SELECT", 0x1), ("START", 0x8)] } }
}

/// One frame of input, from a controller and the screen together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    /// The original console's own button bits, and those that went down in this frame.
    pub held: u32, pub pressed: u32,
    /// Left stick, -1 to 1. Down is positive.
    pub stick: [f32; 2],
    /// The game pixel being touched, for games with a touch screen.
    pub touch: Option<[u16; 2]>,
}

pub struct Io<'a> {
    pub input: Input,
    /// Starts as wide as the display. Menus that are not converted yet can ask for the original width with `set_width`.
    pub screen: &'a mut Screen,
    /// The display is fast enough for a picture between two frames. A game that can draw one, halfway from its last picture to this one, puts it
    /// in `between` (of any size: twice as fine shows half pixels) and sets `halfway`. It is shown before `screen`.
    pub smooth: bool, pub between: &'a mut Screen, pub halfway: &'a mut bool,
    /// The width that fills this display.
    pub wide: usize,
    /// The sound is made apart from the pictures, by `Game::music`: nothing of it is wanted here.
    pub apart: bool,
    /// Add this frame's sound here: left, right, left, right. Empty at the start of every frame.
    pub sound: &'a mut Vec<i16>,
    /// How many frames of the game to run for this one picture: more than 1 while the player has turned the speed up. Draw only the last one,
    /// and make sound only once, so that the music keeps its pace. At 2 with `smooth` both can be shown: the first one goes into `between`.
    pub speed: u32,
    /// The player holds L2 to go back in time. Only for a game that says it can, see `goes_back`.
    pub back: bool,
    /// Short news for the player. Each is shown for a while at the top of the picture, one after the other.
    pub news: &'a mut Vec<String>,
    /// Exactly how many stereo samples this frame should add.
    pub samples: usize,
    pub saves: &'a Saves,
}

pub trait Game {
    fn setup() -> Setup;
    fn new(saves: &Saves) -> Self;
    /// A game whose sound does not depend on its frames gives the function that makes the next piece of it. It is called on a thread of its own, just as often as
    /// the device has played a piece, so the pictures have no influence on the music. It must wait while `frame` runs.
    fn music() -> Option<fn(&mut Vec<i16>)> { None }
    /// Run one frame of the original game.
    fn frame(&mut self, io: &mut Io);
    /// The game's own rows in the quick menu, with what they are set to now.
    fn rows(&self) -> Vec<menu::Row> { vec![] }
    /// One of them was changed, or is to be done. A text says why that is not possible now, and the menu stays open.
    fn choose(&mut self, _key: &str, _value: usize, _saves: &Saves) -> Result<(), &'static str> { Ok(()) }
    /// Does it understand `Io::back` now?
    fn goes_back(&self) -> bool { false }
    /// The app is leaving the screen and Android may stop it. Save anything that must not be lost.
    fn pause(&mut self, _saves: &Saves) {}
}

/// The speeds that R2 goes through, one with each press. L2 goes back to `Setup::speed`.
pub const SPEEDS: [u32; 5] = [1, 2, 3, 5, 10];

/// Runs a game. Used by the Android app and by tests on the PC.
pub struct Machine<G> {
    pub game: G, pub setup: Setup, pub screen: Screen, pub saves: Saves,
    pub pads: Gamepads, pub touch: touch::Touch,
    /// The sound of the last frame.
    pub sound: Vec<i16>,
    /// A [`sound::Player`] makes the sound, and this is what it has to know.
    pub apart: bool, pub say: std::sync::Arc<sound::Say>,
    /// See [`Io`]: whether a picture in between can be shown, that picture, and whether the last frame drew it.
    pub smooth: bool, pub between: Screen, pub halfway: bool,
    /// Which of `SPEEDS` is on.
    pub fast: usize, triggers: u32,
    pub place: Rect, display: [f32; 2], wide: usize, last: u32, owed: f64,
    pub menu: menu::Menu, clicks: u32,
    /// The game's last picture, while the menu lies over it.
    behind: Vec<u32>,
    /// How loud, in tenths.
    pub volume: usize,
    /// Which of `FILTERS`.
    pub filter: usize,
    /// How long L2 is down already, and the choices for a button.
    slow: u32, names: &'static [&'static str],
    /// News that waits, and how long the first one has been shown.
    news: Vec<String>, shown: u32,
}
/// Frames for which one piece of news is shown.
const NEWS: u32 = 170;
/// How the pixels are drawn: as they are, soft, as on an old television, as on a handheld.
const FILTERS: [&str; 4] = ["SHARP", "SOFT", "LINES", "GRID"];
/// The buttons that can be given another meaning. Where they are, because the letters differ.
const KEYS: [(Button, &str, &str); 8] = [(Button::South, "pad-south", "LOWER BUTTON"), (Button::East, "pad-east", "RIGHT BUTTON"), (Button::West, "pad-west", "LEFT BUTTON"), (Button::North, "pad-north", "UPPER BUTTON"),
    (Button::L1, "pad-l1", "L1"), (Button::R1, "pad-r1", "R1"), (Button::Select, "pad-select", "SELECT"), (Button::Start, "pad-start", "START")];
/// Frames that L2 is held before time runs back.
const HOLD: u32 = 15;
const VOLUMES: [&str; 11] = ["0", "10", "20", "30", "40", "50", "60", "70", "80", "90", "100"];
impl<G: Game> Machine<G> {
    pub fn new(saves: Saves) -> Self {
        let setup = G::setup();
        let names: Vec<&'static str> = ["NOTHING"].into_iter().chain(setup.buttons.iter().map(|b| b.0)).collect();
        let mut m = Self { news: vec![], shown: 0, filter: 0, slow: 0, names: Vec::leak(names), game: G::new(&saves), screen: Screen::new(setup.width, setup.height), pads: Gamepads::default(), touch: touch::Touch::new(setup.touch.clone()),
            sound: vec![], apart: false, say: Default::default(), smooth: false, between: Screen::new(1, 1), halfway: false, fast: SPEEDS.iter().position(|s| *s == setup.speed).unwrap_or(0), triggers: 0, place: Rect::default(), display: [1.0, 1.0], wide: setup.width, last: 0, owed: 0.0, menu: menu::Menu::default(), clicks: 0, behind: vec![], volume: 10, setup, saves };
        if let Some(text) = m.saves.read("settings") { for (key, value) in menu::read(&String::from_utf8_lossy(&text), &m.rows()) { let _ = m.choose(key, value); } }
        m
    }
    pub fn rows(&self) -> Vec<menu::Row> {
        let mut rows = self.game.rows();
        rows.extend([menu::Row::new("volume", "VOLUME", &VOLUMES, self.volume), menu::Row::new("filter", "PICTURE", &FILTERS, self.filter), menu::Row::new(">buttons", "BUTTONS", &[], 0)]);
        rows.extend(KEYS.map(|(b, key, label)| { let bits = self.setup.profile.bound(b); menu::Row::new(key, label, self.names, self.setup.buttons.iter().position(|x| x.1 == bits).map_or(0, |i| i + 1)).on("buttons") }));
        rows
    }
    pub fn choose(&mut self, key: &str, value: usize) -> Result<(), &'static str> {
        if let Some(k) = KEYS.iter().find(|k| k.1 == key) { self.setup.profile.bind(k.0, value.checked_sub(1).and_then(|i| self.setup.buttons.get(i)).map_or(0, |b| b.1)); return Ok(()) }
        match key {
            "volume" => self.volume = value.min(10),
            "filter" => self.filter = value.min(FILTERS.len() - 1),
            _ => return self.game.choose(key, value, &self.saves),
        }
        Ok(())
    }
    fn page(&self) -> Vec<menu::Row> { let mut r = self.rows(); r.retain(|r| r.page == self.menu.page); r }
    /// The quick menu, in place of a frame of the game.
    fn choosing(&mut self, held: u32) {
        let rows = self.page();
        match self.menu.step(held, &rows) {
            menu::Event::Changed(i, value) => if let Err(why) = self.choose(rows[i].key, value) { self.menu.say(why) },
            menu::Event::Do(i) => match self.choose(rows[i].key, 0) { Ok(()) => self.menu.open = false, Err(why) => self.menu.say(why) },
            _ => {}
        }
        if self.menu.open { let rows = self.page(); self.screen.pixels.clone_from(&self.behind); self.menu.draw(&mut self.screen, &rows) } else {
            self.screen.pixels.clone_from(&self.behind);
            if let Err(e) = self.saves.write("settings", menu::write(&self.rows()).as_bytes()) { eprintln!("Could not save the settings: {e}") }
        }
    }
    pub fn resize(&mut self, display: [f32; 2]) {
        self.touch.resize(display);
        let wide = wide::width(self.setup.width, self.setup.shape, display, self.setup.max_width);
        if self.screen.width == self.wide { self.screen.set_width(wide) } // a game that chose another width keeps it
        (self.display, self.wide) = (display, wide);
        self.put();
    }
    /// The picture's width can change in any frame, so its place on the display can too.
    fn put(&mut self) {
        let height = self.setup.height as f32;
        let shown = [height * self.setup.shape * self.screen.width as f32 / self.setup.width as f32, height];
        self.place = screen::place(self.display, shown, self.setup.scale);
    }
    pub fn frame(&mut self) {
        let (pad, touch) = (self.pads.poll(), self.touch.poll());
        if pad.held != 0 || pad.left != [0.0; 2] || pad.right != [0.0; 2] { self.touch.visible = false }
        // L2 and R2 are free in the consoles without them. A game that uses them has bound them.
        let free = |b: Button| if self.setup.profile.bound(b) == 0 { pad.held & b.bit() } else { 0 };
        let triggers = free(Button::L2) | free(Button::R2);
        let new = triggers & !self.triggers;
        self.triggers = triggers;
        if new & Button::L2.bit() != 0 { self.fast = SPEEDS.iter().position(|s| *s == self.setup.speed).unwrap_or(0) } else if new != 0 { self.fast = (self.fast + 1) % SPEEDS.len() }
        self.slow = if triggers & Button::L2.bit() != 0 && self.game.goes_back() { self.slow + 1 } else { 0 };
        let back = self.slow > HOLD;
        let speed = SPEEDS[self.fast];
        let held = self.setup.profile.buttons(&pad) | touch.bits & !touch::MENU;
        let clicks = free(Button::L3) | free(Button::R3) | touch.bits & touch::MENU;
        let click = clicks & !self.clicks != 0;
        self.clicks = clicks;
        // The same buttons as in the game, so that also the stick and the screen move the choice.
        let on = |b: Button, k: u32| if pad.held & b.bit() != 0 || held & self.setup.profile.bound(b) != 0 { k } else { 0 };
        let keys = on(Button::Up, menu::UP) | on(Button::Down, menu::DOWN) | on(Button::Left, menu::LEFT) | on(Button::Right, menu::RIGHT) | on(Button::South, menu::YES) | on(Button::East, menu::NO);
        self.say.volume.store(self.volume as u32, std::sync::atomic::Ordering::Relaxed);
        self.say.hush.store(self.menu.open || click, std::sync::atomic::Ordering::Relaxed);
        if self.menu.open || click {
            if !self.menu.open { self.menu.show(keys); self.behind.clone_from(&self.screen.pixels) }
            else if click { while self.menu.open { self.choosing(0); self.choosing(menu::NO) } } else { self.choosing(keys) }
            if self.menu.open && click { let rows = self.page(); self.menu.draw(&mut self.screen, &rows) }
            self.sound.clear();
            self.owed += self.setup.sample_rate as f64 / self.setup.fps;
            self.sound.resize(self.owed as usize * 2, 0);
            self.owed -= self.owed.floor();
            (self.halfway, self.last) = (false, u32::MAX);  // what closed the menu is not a new press in the game
            self.put();
            return
        }
        let input = Input { held, pressed: held & !self.last, stick: if touch.stick != [0.0; 2] { touch.stick } else { pad.left },
            touch: touch.game.and_then(|at| screen::to_game(at, self.place, [self.screen.width as f32, self.screen.height as f32])) };
        self.last = held;
        self.owed += self.setup.sample_rate as f64 / self.setup.fps;
        let samples = self.owed as usize;
        self.owed -= samples as f64;
        self.sound.clear();
        self.halfway = false;
        self.game.frame(&mut Io { input, screen: &mut self.screen, smooth: self.smooth, between: &mut self.between, halfway: &mut self.halfway, wide: self.wide, speed, apart: self.apart, back, news: &mut self.news, sound: &mut self.sound, samples, saves: &self.saves });
        if self.volume < 10 { for s in self.sound.iter_mut() { *s = (*s as i32 * self.volume as i32 / 10) as i16 } }
        if let Some(text) = self.news.first() {
            let say = |s: &mut Screen, size: usize| s.label(text, size, s.width.saturating_sub((font::width(text) as usize + 4) * size) / 2, 2 * size);
            say(&mut self.screen, 1);
            if self.halfway { let size = (self.between.height / self.setup.height).max(1); say(&mut self.between, size) }
            self.shown += 1;
            // More are waiting: a bit quicker.
            if self.shown > if self.news.len() > 1 { NEWS / 2 } else { NEWS } { self.shown = 0; self.news.remove(0); }
        }
        if speed != self.setup.speed && !back {
            let text = format!("x{speed}");
            self.screen.tag(&text, 1);
            if self.halfway { let size = (self.between.height / self.setup.height).max(1); self.between.tag(&text, size) }
        }
        self.put();
    }
    /// The picture to show now. `part` is how much of the time until the next frame has passed, 0 to 1.
    pub fn picture(&self, part: f64) -> &Screen { if self.halfway && part < 0.45 { &self.between } else { &self.screen } }
    pub fn release_all(&mut self) { self.pads.release_all(); self.touch.release_all() }
    pub fn pause(&mut self) { self.release_all(); self.game.pause(&self.saves) }
}
