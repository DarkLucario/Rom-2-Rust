//! A small demo that uses every part of the base. Replace it with your game.
//!
//! Collect the coins. START turns the music on or off. SELECT changes between widescreen and the original width. The best score and the number of starts are saved.

use crate::{base::{saves::Saves, screen::rgb, Game, Io, Setup}, wide::{self, Hud}};

/// GBA button bits, with the names shown on screen.
const BUTTONS: [(u32, &str); 10] = [(1, "A"), (2, "B"), (4, "SELECT"), (8, "START"), (16, "RIGHT"), (32, "LEFT"), (64, "UP"), (128, "DOWN"), (256, "R"), (512, "L")];
const START: u32 = 8;
const SELECT: u32 = 4;
/// The width of the original screen.
const WIDTH: usize = 240;
/// A tune in Hz, one note every 12 frames. 0 is a rest.
const TUNE: [u32; 16] = [262, 330, 392, 523, 392, 330, 262, 0, 294, 349, 440, 587, 440, 349, 294, 0];

pub struct MyGame { x: i32, y: i32, coin: (i32, i32), random: u32, frame: u32, music: bool, original: bool, beep: u32, phase: [u32; 2], pub score: u32, pub best: u32, pub starts: u32 }

impl MyGame {
    fn next_coin(&mut self) {
        self.random = self.random.wrapping_mul(1664525).wrapping_add(1013904223);
        self.coin = (8 + (self.random >> 8) as i32 % 220, 40 + (self.random >> 18) as i32 % 100);
    }
    fn save(&self, saves: &Saves) {
        let data = [self.best.to_le_bytes(), self.starts.to_le_bytes()].concat();
        if let Err(problem) = saves.write("demo", &data) { eprintln!("Could not save: {problem}") }
    }
}

impl Game for MyGame {
    fn setup() -> Setup { Setup::gba() }

    fn new(saves: &Saves) -> Self {
        let old = saves.read("demo").unwrap_or_default();
        let number = |i: usize| old.get(i * 4..i * 4 + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        let mut game = Self { x: 116, y: 90, coin: (0, 0), random: 7, frame: 0, music: true, original: false, beep: 0, phase: [0; 2], score: 0, best: number(0), starts: number(1) + 1 };
        game.next_coin();
        game.save(saves);
        game
    }

    fn frame(&mut self, io: &mut Io) {
        if io.input.pressed & SELECT != 0 { self.original = !self.original }
        io.screen.set_width(if self.original { WIDTH } else { io.wide });
        // From here on the original's numbers get `+ wide::extra()` where they mean the right edge of the screen.
        wide::set(io.screen.width, WIDTH);
        let right = WIDTH as i32 + wide::extra();

        let on = |bits: u32| (io.input.held & bits != 0) as i32;
        self.x = (self.x + (on(16) - on(32)) * 2).clamp(0, right - 8);
        self.y = (self.y + (on(128) - on(64)) * 2).clamp(32, 152);
        if let Some([x, y]) = io.input.touch { (self.x, self.y) = ((x as i32 - 4).clamp(0, right - 8), (y as i32 - 4).clamp(32, 152)) }
        if io.input.pressed & START != 0 { self.music = !self.music }
        if (self.x - self.coin.0).abs() < 8 && (self.y - self.coin.1).abs() < 8 {
            self.score += 1;
            self.beep = 8;
            self.next_coin();
            if self.score > self.best { self.best = self.score; self.save(io.saves) }
        }

        let s = &mut *io.screen;
        s.clear(rgb(24, 28, 48));
        s.rect(0, 31, right, 1, rgb(80, 90, 130));
        s.text(4, 4, &format!("SCORE {}  BEST {}  START {}", self.score, self.best, self.starts), rgb(255, 255, 255));
        s.text(wide::hud(218, Hud::Right), 4, &right.to_string(), rgb(160, 170, 200)); // stays in the right corner
        let names: Vec<_> = BUTTONS.iter().filter(|b| io.input.held & b.0 != 0).map(|b| b.1).collect();
        s.text(4, 18, &names.join(" "), rgb(120, 220, 255));
        s.rect(self.coin.0, self.coin.1, 8, 8, rgb(255, 210, 60));
        s.rect(self.x, self.y, 8, 8, if io.input.held & 3 != 0 { rgb(255, 90, 90) } else { rgb(90, 230, 120) });
        s.rect((self.frame % right as u32) as i32, 158, 8, 2, rgb(200, 200, 220)); // moves one pixel per frame: shows stutter

        let note = if self.music { TUNE[(self.frame / 12) as usize % TUNE.len()] } else { 0 };
        let beep = if self.beep > 0 { 1047 } else { 0 };
        for _ in 0..io.samples {
            let mut out = 0i32;
            for (i, (hz, volume)) in [(note, 1500), (beep, 2500)].into_iter().enumerate() {
                self.phase[i] = self.phase[i].wrapping_add(((hz as u64) << 32).div_euclid(32768) as u32);
                if hz > 0 { out += if self.phase[i] >> 31 == 0 { volume } else { -volume } }
            }
            io.sound.extend([out as i16; 2]);
        }
        self.beep = self.beep.saturating_sub(1);
        self.frame += 1;
    }

    fn pause(&mut self, saves: &Saves) { self.save(saves) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{touch::Kind, Machine};
    fn machine(name: &str, fresh: bool) -> Machine<MyGame> {
        let p = std::env::temp_dir().join(format!("rom2rust-demo-{name}-{}", std::process::id()));
        if fresh { let _ = std::fs::remove_dir_all(&p); }
        let mut m = Machine::new(Saves::new(p));
        m.resize([1920.0, 1080.0]);
        m
    }
    #[test] fn a_controller_moves_the_player() {
        let mut m = machine("pad", true);
        let x = m.game.x;
        m.pads.key(1, 22, true);
        for _ in 0..10 { m.frame() }
        assert_eq!(m.game.x, x + 20);
        assert!(!m.touch.visible, "the on-screen buttons should hide");
        m.pads.key(1, 22, false); m.frame();
        assert_eq!(m.game.x, x + 20);
    }
    #[test] fn the_on_screen_dpad_moves_the_player() {
        let mut m = machine("touch", true);
        let c = *m.touch.controls.iter().find(|c| matches!(c.kind, Kind::Dpad { .. })).unwrap();
        let (at, r) = m.touch.circle(&c);
        let x = m.game.x;
        m.touch.down(5, [at[0] - r * 0.8, at[1]]);
        for _ in 0..10 { m.frame() }
        assert_eq!(m.game.x, x - 20);
        assert!(m.touch.visible);
    }
    #[test] fn the_picture_is_as_wide_as_the_display() {
        let mut m = machine("wide", true);
        m.frame();
        assert_eq!((m.screen.width, m.place.x, m.place.w), (284, 0.0, 1920.0));
        m.pads.key(1, 22, true);
        for _ in 0..200 { m.frame() }
        assert_eq!(m.game.x, 284 - 8, "the player can use the extra room");
        m.pads.key(1, 22, false);
        m.pads.key(1, 109, true); m.frame();
        assert_eq!((m.screen.width, m.place.x, m.place.w, m.game.x), (240, 150.0, 1620.0, 232));
        m.resize([2400.0, 1080.0]); m.frame();
        assert_eq!(m.screen.width, 240, "the game's own choice is kept");
        m.pads.key(1, 109, false); m.frame(); m.pads.key(1, 109, true); m.frame();
        assert_eq!((m.screen.width, m.place.w), (356, 2400.0));
    }
    #[test] fn sound_is_the_right_length() {
        let mut m = machine("sound", true);
        let n: usize = (0..5973).map(|_| { m.frame(); m.sound.len() / 2 }).sum();
        assert!((n as i64 - (5973.0f64 / 59.7275 * 32768.0) as i64).abs() <= 1, "{n}");
    }
    #[test] fn the_best_score_is_there_after_a_restart() {
        let mut m = machine("save", true);
        (m.game.x, m.game.y) = m.game.coin;
        m.frame(); m.pause();
        assert_eq!((m.game.best, m.game.starts), (1, 1));
        let m = machine("save", false);
        assert_eq!((m.game.best, m.game.starts, m.game.score), (1, 2, 0));
    }
}
