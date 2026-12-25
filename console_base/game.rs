//! The converted game inside the app: controller in, picture out, and its save chip kept in a file.
//! The buttons are the GBA's: the base has mapped the controller and the touch screen to them already (`Setup::gba`, `base/touch.rs`).

use crate::{base::{saves::Saves, screen::rgb, Game, Io, Setup}, gba::{self, Console}};
use std::{sync::Mutex, time::{SystemTime, UNIX_EPOCH}};

const NAME: &str = env!("CARGO_PKG_NAME");
const WIDTH: usize = 240;
/// Frames without writing after which a save is complete. The game writes one over several frames.
const QUIET: u32 = 30;

/// Android can throw the app's window away and start it anew in the same process. The game goes on where it was.
static CONSOLE: Mutex<Option<Console>> = Mutex::new(None);

pub struct MyGame { alive: bool, frame: u32, waits: u32, nulls: usize }

/// Seconds since 1970 on the clock at the wall here, as the cartridge's clock has it.
fn now() -> u64 { (SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs()) as i64 + zone()).max(0) as u64 }

#[cfg(target_os = "android")]
fn zone() -> i64 {
    use std::ffi::{c_char, c_int, c_long};
    #[repr(C)] struct Tm { numbers: [c_int; 9], from_utc: c_long, name: *const c_char }
    extern "C" { fn time(at: *mut i64) -> i64; fn localtime_r(at: *const i64, out: *mut Tm) -> *mut Tm; }
    let mut t = Tm { numbers: [0; 9], from_utc: 0, name: std::ptr::null() };
    // SAFETY: both pointers are to values that live here, in Android's own 64-bit layout.
    unsafe { let at = time(std::ptr::null_mut()); if localtime_r(&at, &mut t).is_null() { return 0 } }
    t.from_utc as i64
}
#[cfg(not(target_os = "android"))]
fn zone() -> i64 { 0 }

#[cfg(target_os = "android")]
fn note(text: &str) { crate::base::android::log(text) }
#[cfg(not(target_os = "android"))]
fn note(text: &str) { eprintln!("{text}") }

impl MyGame {
    fn save(&mut self, saves: &Saves) {
        self.waits = 0;
        if let Err(problem) = saves.write(NAME, gba::save()) { note(&format!("Could not save: {problem}")) }
    }
}

impl Game for MyGame {
    fn setup() -> Setup { Setup { max_width: WIDTH, /* wider once `gba_links.rs` draws the sides: see `gba::picture::Beside` */ ..Setup::gba() } }

    fn new(saves: &Saves) -> Self {
        CONSOLE.lock().unwrap().get_or_insert_with(|| Console::start(now(), saves.read(NAME).as_deref()));
        gba::nowhere::FORGIVE.store(true, std::sync::atomic::Ordering::Relaxed);
        Self { alive: true, frame: 0, waits: 0, nulls: 0 }
    }

    fn frame(&mut self, io: &mut Io) {
        let mut console = CONSOLE.lock().unwrap();
        let console = console.as_mut().unwrap();
        if self.frame % 60 == 0 { gba::set_clock(now()) }  // the app may have been away for hours
        self.frame = self.frame.wrapping_add(1);
        if self.frame % 600 == 0 {
            // For the crash log: where the game used a null pointer. Harmless, as on the GBA.
            for at in gba::nowhere::places().iter().skip(self.nulls) { note(&format!("null pointer used at {at:#x}")); self.nulls += 1; }
        }
        console.smooth(io.smooth);
        // Between two frames the game waits, so nothing reads this now.
        // SAFETY: the game's thread is stopped until `frame` below.
        unsafe { gba::picture::SIDE = (io.wide - WIDTH) / 2; }
        let wide = gba::picture::width();
        if self.alive { self.alive = console.frame(io.input.held as u16 & 0x3FF); }
        if self.alive { console.sound(io.samples, io.sound) } else { io.sound.resize(io.samples * 2, 0) }
        io.screen.copy_555(console.picture(), wide);
        if io.smooth && self.alive { io.between.copy_fine_555(console.between(), wide * 2, 320); *io.halfway = true; }
        if !self.alive {
            io.screen.rect(0, 0, wide as i32, 14, rgb(120, 0, 0));
            io.screen.text(4, 3, "THE GAME STOPPED. SEE THE LOG.", rgb(255, 255, 255));
            return;
        }
        if gba::saved() { self.waits = QUIET } else if self.waits > 0 { self.waits -= 1; if self.waits == 0 { self.save(io.saves) } }
    }

    fn pause(&mut self, saves: &Saves) { if self.waits > 0 { self.save(saves) } }
}
