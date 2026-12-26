//! The converted game inside the app: controller in, picture out, and its save chip kept in a file.
//! The buttons are the GBA's: the base has mapped the controller and the touch screen to them already (`Setup::gba`, `base/touch.rs`).

use crate::{base::{menu::Row, saves::Saves, screen::rgb, Game, Io, Setup}, gba::{self, states::{self, Past, State}, Console}};
use std::{sync::{atomic::{AtomicBool, Ordering::Relaxed}, Mutex}, time::{SystemTime, UNIX_EPOCH}};

const NAME: &str = env!("CARGO_PKG_NAME");
const WIDTH: usize = 240;
/// Frames without writing after which a save is complete. The game writes one over several frames.
const QUIET: u32 = 30;

/// Android can throw the app's window away and start it anew in the same process. The game goes on where it was.
static CONSOLE: Mutex<Option<Console>> = Mutex::new(None);

/// While time runs back, and after the game has stopped.
static SILENT: AtomicBool = AtomicBool::new(false);
/// The next piece of music, on the sound's own thread. It waits while a frame runs, and a frame waits for it.
fn music(out: &mut Vec<i16>) {
    let mut console = CONSOLE.lock().unwrap();
    let Some(console) = console.as_mut().filter(|_| !SILENT.load(Relaxed)) else { return };
    gba::nowhere::guard();
    console.apart(out);
}

/// Moments to go back to: one every 12 frames, as many as fit in so many bytes. The slots for states, and the one before the last was loaded.
const EACH: u32 = 12;
static PAST: Mutex<Past> = Mutex::new(Past::new(96 << 20));
static BEFORE: Mutex<Option<State>> = Mutex::new(None);
const SLOTS: &[&str] = &["1", "2", "3", "4", "5"];

/// To the next moment in which a state is possible: usually this one, at most a few frames later. False: not now.
unsafe fn settle(console: &mut Console) -> bool {
    let was = (gba::picture::DRAW, gba::sound::SKIP);
    (gba::picture::DRAW, gba::sound::SKIP) = (false, true);
    let ok = (0..240).any(|_| states::ready() || !console.frame(0)) && states::ready();
    (gba::picture::DRAW, gba::sound::SKIP) = was;
    ok
}

pub struct MyGame { alive: bool, frame: u32, waits: u32, nulls: usize, slot: usize, rewind: bool, since: u32, backwards: u32, plugged: bool }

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
    fn setup() -> Setup { Setup { max_width: WIDTH, /* wider once `gba_links.rs` draws the sides: see `gba::picture::Beside` */ /* `speed: 2` makes that the usual one */ ..Setup::gba() } }
    fn music() -> Option<fn(&mut Vec<i16>)> { Some(music) }

    fn new(saves: &Saves) -> Self {
        CONSOLE.lock().unwrap().get_or_insert_with(|| Console::start(now(), saves.read(NAME).as_deref()));
        gba::nowhere::FORGIVE.store(true, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: only the sound's own mixer reads it.
        unsafe { gba::sound::LIMIT = true; }
        Self { alive: true, frame: 0, waits: 0, nulls: 0, slot: 0, rewind: true, since: 0, backwards: 0, plugged: false }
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
        SILENT.store(io.back || !self.alive, Relaxed);
        if io.back && self.alive {
            // Every fourth picture one moment back, with one frame played to draw it. At the oldest one the game stands still.
            if self.backwards == 0 && self.waits > 0 { self.save(io.saves) }
            self.backwards += 1;
            // SAFETY: the game's thread waits.
            unsafe {
                if self.backwards % 4 == 1 && settle(console) && PAST.lock().unwrap().back() {
                    (gba::picture::DRAW, gba::sound::SKIP) = (true, true);
                    self.alive = console.frame(0);
                }
            }
            io.sound.resize(io.samples * 2, 0);
            io.screen.copy_555(console.picture(), gba::picture::width());
            io.screen.tag("BACK", 1);
            return
        }
        self.backwards = 0;
        // Between two frames the game waits, so nothing reads this now.
        // SAFETY: the game's thread is stopped until `frame` below.
        unsafe { gba::picture::SIDE = (io.wide - WIDTH) / 2; }
        let wide = gba::picture::width();
        // Faster: more frames of the game for one picture, and only the last one is drawn and heard.
        // Two linked games stay side by side, so both run at their own speed.
        let speed = if gba::cable::busy() { 1 } else { io.speed };
        // Twice as fast on a display with twice the pictures: every frame of the game is shown, so nothing has to be drawn in between.
        let both = io.smooth && speed == 2;
        console.smooth(io.smooth && !both);
        // With the sound apart no frame of the game makes any. It only hears how much music there was since the last one.
        // SAFETY: as above.
        let (apart, made) = unsafe { (io.apart && gba::sound::PLAYER.is_some(), std::mem::take(&mut gba::sound::MADE)) };
        for i in 1..=speed {
            if !self.alive { break }
            // SAFETY: as above.
            unsafe { (gba::picture::DRAW, gba::sound::SKIP, gba::sound::PASSED) = (i == speed || both, apart || i != speed, if apart && i == 1 { made } else { 0 }); }
            self.alive = console.frame(io.input.held as u16 & 0x3FF);
            if !self.alive { break }
            if both && i == 1 { io.between.copy_fine_555(console.picture(), wide, 160); *io.halfway = true; }
            if gba::saved() { self.waits = QUIET } else if self.waits > 0 { self.waits -= 1; if self.waits == 0 { self.save(io.saves) } }
        }
        self.since += 1;
        let plugged = gba::cable::plugged();
        if plugged != self.plugged { self.plugged = plugged; io.news.push(if plugged { "LINK CABLE PLUGGED IN" } else { "LINK CABLE PULLED OUT" }.into()) }
        if gba::cable::OTHER_BUILD.swap(false, std::sync::atomic::Ordering::Relaxed) && self.frame % 8 == 0 { io.news.push("THE OTHER DEVICE HAS ANOTHER VERSION".into()) }
        // SAFETY: the game's thread waits.
        if self.rewind && self.alive && self.since >= EACH && !gba::cable::busy() && states::ready() { self.since = 0; unsafe { PAST.lock().unwrap().remember() } }
        if io.apart {} else if self.alive { console.sound(io.samples, io.sound) } else { io.sound.resize(io.samples * 2, 0) }
        io.screen.copy_555(console.picture(), wide);
        if io.smooth && !both && self.alive { io.between.copy_fine_555(console.between(), wide * 2, 320); *io.halfway = true; }
        if !self.alive {
            io.screen.rect(0, 0, wide as i32, 14, rgb(120, 0, 0));
            io.screen.text(4, 3, "THE GAME STOPPED. SEE THE LOG.", rgb(255, 255, 255));
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = vec![];
        if gba::states::possible() { rows.extend([Row::new("keep", "SAVE STATE", &[], 0), Row::new("fetch", "LOAD STATE", &[], 0), Row::new("slot", "SLOT", SLOTS, self.slot), Row::new("undo", "UNDO LOADING", &[], 0), Row::new("rewind", "HOLD L2 TO GO BACK", &["OFF", "ON"], self.rewind as usize)]) }
        // SAFETY: the game's thread waits. Only a game that listens to the cable has a function for its words.
        if self.alive && unsafe { crate::gba_links::interrupt(0x80) } != 0 {
            rows.push(Row::new(".cable", "LINK CABLE", &["OFF", "LOOKING", "PLUGGED IN"], if gba::cable::plugged() { 2 } else { gba::cable::looking() as usize }).about("FINDS THIS APP ON ANOTHER DEVICE HERE"));
        }
        rows
    }
    fn goes_back(&self) -> bool { !gba::cable::busy() && self.rewind && self.alive && gba::states::possible() }
    /// Between two frames the game's thread waits.
    fn choose(&mut self, key: &str, value: usize, saves: &Saves) -> Result<(), &'static str> {
        match key {
            "slot" => { self.slot = value.min(SLOTS.len() - 1); return Ok(()) }
            "rewind" => { self.rewind = value != 0; if !self.rewind { PAST.lock().unwrap().clear() } return Ok(()) }
            ".cable" => { if gba::cable::looking() { gba::cable::unplug() } else { gba::cable::look(NAME, states::build()) } return Ok(()) }
            "keep" | "fetch" | "undo" => {}
            _ => return Ok(()),
        }
        if !self.alive { return Err("THE GAME STOPPED") }
        if gba::cable::busy() { return Err("NOT WHILE LINKED") }
        let name = format!("state{}", self.slot + 1);
        let new = match key {
            "fetch" => Some(State::from_file(&saves.read(&name).ok_or("THIS SLOT IS EMPTY")?).ok_or("THIS STATE IS DAMAGED")?),
            "undo" => Some(BEFORE.lock().unwrap().take().ok_or("NOTHING WAS LOADED")?),
            _ => None,
        };
        let mut console = CONSOLE.lock().unwrap();
        // SAFETY: the game's thread waits.
        unsafe {
            if !settle(console.as_mut().unwrap()) { return Err("NOT NOW") }
            let mut now = State::default();
            states::take(&mut now);
            let Some(new) = new else { return saves.write(&name, &now.to_file()).map_err(|_| "COULD NOT WRITE IT") };
            if self.waits > 0 { self.save(saves) }
            if !states::put(&new) { return Err("FROM ANOTHER VERSION OF THE APP") }
            *BEFORE.lock().unwrap() = Some(now);
        }
        Ok(())
    }
    fn pause(&mut self, saves: &Saves) { if self.waits > 0 { self.save(saves) } }
}
