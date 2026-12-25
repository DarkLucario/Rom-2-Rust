//! What every converted game needs around it: picture, sound, input and saves.
//!
//! The game implements [`Game`] and sees only [`Io`]. Nothing in this file knows about Android, so the whole game can be
//! run and tested on the PC with [`Machine`]. The Android side is `android.rs`.

pub mod clock;
pub mod font;
pub mod saves;
pub mod screen;
pub mod sound;
pub mod touch;
#[cfg(target_os = "android")] pub mod android;
#[cfg(target_os = "android")] mod aaudio;
#[cfg(target_os = "android")] mod gl;

use crate::{gamepad::{Gamepads, Profile}, wide};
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
    pub scale: Scale,
    pub profile: Profile,
    pub touch: Vec<touch::Control>,
}
impl Setup {
    pub fn gba() -> Self { Self { width: 240, height: 160, shape: 1.5, max_width: 480, fps: 59.7275, sample_rate: 32768, scale: Scale::Fit, profile: Profile::gba(), touch: touch::gba() } }
    pub fn psp() -> Self { Self { width: 480, height: 272, shape: 480.0 / 272.0, max_width: 720, fps: 59.94, sample_rate: 44100, scale: Scale::Fit, profile: Profile::psp(), touch: touch::psp() } }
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
    /// Add this frame's sound here: left, right, left, right. Empty at the start of every frame.
    pub sound: &'a mut Vec<i16>,
    /// Exactly how many stereo samples this frame should add.
    pub samples: usize,
    pub saves: &'a Saves,
}

pub trait Game {
    fn setup() -> Setup;
    fn new(saves: &Saves) -> Self;
    /// Run one frame of the original game.
    fn frame(&mut self, io: &mut Io);
    /// The app is leaving the screen and Android may stop it. Save anything that must not be lost.
    fn pause(&mut self, _saves: &Saves) {}
}

/// Runs a game. Used by the Android app and by tests on the PC.
pub struct Machine<G> {
    pub game: G, pub setup: Setup, pub screen: Screen, pub saves: Saves,
    pub pads: Gamepads, pub touch: touch::Touch,
    /// The sound of the last frame.
    pub sound: Vec<i16>,
    /// See [`Io`]: whether a picture in between can be shown, that picture, and whether the last frame drew it.
    pub smooth: bool, pub between: Screen, pub halfway: bool,
    pub place: Rect, display: [f32; 2], wide: usize, last: u32, owed: f64,
}
impl<G: Game> Machine<G> {
    pub fn new(saves: Saves) -> Self {
        let setup = G::setup();
        Self { game: G::new(&saves), screen: Screen::new(setup.width, setup.height), pads: Gamepads::default(), touch: touch::Touch::new(setup.touch.clone()),
            sound: vec![], smooth: false, between: Screen::new(1, 1), halfway: false, place: Rect::default(), display: [1.0, 1.0], wide: setup.width, last: 0, owed: 0.0, setup, saves }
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
        let held = self.setup.profile.buttons(&pad) | touch.bits;
        let input = Input { held, pressed: held & !self.last, stick: if touch.stick != [0.0; 2] { touch.stick } else { pad.left },
            touch: touch.game.and_then(|at| screen::to_game(at, self.place, [self.screen.width as f32, self.screen.height as f32])) };
        self.last = held;
        self.owed += self.setup.sample_rate as f64 / self.setup.fps;
        let samples = self.owed as usize;
        self.owed -= samples as f64;
        self.sound.clear();
        self.halfway = false;
        self.game.frame(&mut Io { input, screen: &mut self.screen, smooth: self.smooth, between: &mut self.between, halfway: &mut self.halfway, wide: self.wide, sound: &mut self.sound, samples, saves: &self.saves });
        self.put();
    }
    /// The picture to show now. `part` is how much of the time until the next frame has passed, 0 to 1.
    pub fn picture(&self, part: f64) -> &Screen { if self.halfway && part < 0.45 { &self.between } else { &self.screen } }
    pub fn release_all(&mut self) { self.pads.release_all(); self.touch.release_all() }
    pub fn pause(&mut self) { self.release_all(); self.game.pause(&self.saves) }
}
