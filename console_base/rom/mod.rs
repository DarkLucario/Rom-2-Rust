//! The GBA around a program that was ported from a ROM: time, interrupts, timers, copying, the save chip, and with `gba/` the picture and the sound.
//! `rom2rust console` puts this folder into the project. Do not edit it there: it is copied again each time.
//! The program itself keeps all memory at the original's addresses (`gba.rs`), so nothing has to be led here. Tests of single functions have no console.
#![allow(static_mut_refs, unsafe_op_in_unsafe_fn, clippy::all)]
pub mod armv4t;
pub mod backup;
pub mod cpu;
pub mod exec;
pub mod hostclock;
pub mod interp;
pub mod picture;
pub mod rtc;
pub mod screen;
pub mod sound;
use crate::gba::{Beside, Fallback, Gba};
use std::collections::VecDeque;
use std::panic::resume_unwind;

/// Registers, colours, video memory and sprites of the console that runs: for the picture and the sound, which look straight into them.
static mut MEMORY: [usize; 4] = [0; 4];
#[inline(always)] unsafe fn io(at: usize) -> *mut u16 { (MEMORY[0] + at) as *mut u16 }
#[inline(always)] unsafe fn colours() -> *mut u16 { MEMORY[1] as *mut u16 }
#[inline(always)] unsafe fn video() -> *mut u8 { MEMORY[2] as *mut u8 }
#[inline(always)] unsafe fn sprites_at() -> *mut u8 { MEMORY[3] as *mut u8 }

const LINE: u64 = 1232;
const DRAWN: u64 = 1008; // the part of a line in which it is drawn
const LINES: u64 = 228;
// The reference player skips the BIOS on scanline 126, 117 cycles before HBlank.
const START_CLOCK: u64 = 126 * LINE + DRAWN - 117;
const IO: u32 = 0x0400_0000;
/// An SRAM chip has 32 KB, and shows them twice.
const SRAM: usize = 0x8000;

#[derive(Clone, Copy, Default)]
struct Timer { on: bool, from: u64, value: u32 } // `value` is what it had at the time `from`
#[derive(Clone, Copy, Default)]
struct Copy { on: bool, from: u32, to: u32 }
/// Four words on their way to a sample channel. The processor stands still meanwhile.
#[derive(Clone, Copy)]
struct Feed { fifo: usize, copy: usize, words: u32, at: u64 }
/// The bits that the registers of the picture have.
const fn kept(r: u32) -> u32 {
    match r { 0 => 0xFFF7, 8 | 0xA => 0xDFFF, 0x10..=0x1E => 0x1FF, 0x48 | 0x4A => 0x3F3F, 0x50 => 0x3FFF, 0x52 => 0x1F1F, _ => 0xFFFF }
}
/// An interrupt comes this many cycles after its reason.
const DELAY: u64 = 7;

/// How wide the next picture is, by the same rule as `viewport` of the app (rust/texts/android_rom.rs). Only the console's own thread may ask for it, between two pictures.
pub fn viewport(width: usize, gba: &Gba) {
    use picture::{Around, Way};
    // A 256px text map has only 16 spare pixels. Wrapping those maps
    // duplicates text and sprites. Extend only active 512px tile layers.
    let display = gba.raw(0x0400_0000);
    let mode = display & 7;
    let mut ways = [Way::Empty; 4];
    for (bg, way) in ways.iter_mut().enumerate() {
        if (mode == 0 || mode == 1 && bg < 2) && display & (0x100 << bg) != 0
            && gba.raw(0x0400_0008 + bg as u32 * 2) & 0x4000 != 0 {
            *way = Way::MapOrWhite;
        }
    }
    let side = if ways == [Way::Empty; 4] { 0 } else { (width.clamp(240, picture::MOST) - 240) / 2 };
    unsafe {
        picture::SIDE = side;
        picture::AROUND = (side > 0).then_some(Around {
            ways,
            sprites: true, below: None, end: 160,
        });
    }
}

/// What the owner of the console sees after each picture. He gives the buttons for the next one (GBA bits, 1 is down), or None to stop.
pub type Each = Box<dyn FnMut(&mut Gba, &mut Seen) -> Option<u16> + Send>;
#[derive(Default)]
pub struct Seen {
    pub frame: u32,
    /// Has the program looked at the buttons since the last picture?
    pub asked: std::cell::Cell<bool>,
    pub save: Vec<u8>,
    pub saved: bool,
    mixer: sound::Sound,
}
impl Seen {
    /// 240 x 160, red in the low five bits.
    pub fn picture(&self) -> &'static [u16] { unsafe { &picture::FRAME[..picture::width() * 160] } }
    /// Add this many samples for the left and the right to `out`: what the last picture's time sounds like, 32768 in a second.
    pub fn sound(&mut self, count: usize, out: &mut Vec<i16>) { self.mixer.heard(count, out) }
    /// All of it since the last picture, exactly as the console mixes it. For comparing.
    pub fn raw_sound(&mut self, out: &mut Vec<i16>) { let n = self.mixer.waiting.len(); self.mixer.raw(n, out) }
}

struct Console {
    keys: u16,
    each: Each,
    seen: Seen,
    edge: u64, // when the line is drawn, or the next one starts
    line: u64,
    drawn: bool,
    raised: u16,
    looks_at: u64, // when the processor looks for interrupts, or never
    told: u64, // when it last did
    looks: bool, // that is now
    feeds: Vec<Feed>,
    serving: Vec<u16>,
    timers: [Timer; 4],
    copies: [Copy; 4],
    shown: bool, // a picture is ready, and nobody has seen it yet
    bits: VecDeque<u8>, // what the save chip answers
    backup_kind: backup::BackupKind,
    flash: Option<backup::Flash>,
    rtc: Option<rtc::Rtc>,
}
struct Quit;

/// Where a ROM's program starts: its first word jumps there.
pub fn start(rom: &[u8]) -> u32 {
    let jump = u32::from_le_bytes(rom[..4].try_into().unwrap());
    if jump >> 24 == 0xEA { 0x0800_0008u32.wrapping_add_signed(((jump << 8) as i32) >> 6) } else { 0x0800_0000 }
}

/// Run the program from its start-up code, until `each` says stop. The save is what an emulator has in its file.
pub fn run(m: &mut Gba, start: u32, save: &[u8], each: Each) {
    run_with_keys(m, start, save, 0, each)
}

pub fn run_with_keys(m: &mut Gba, start: u32, save: &[u8], keys: u16, each: Each) {
    let end = m.play(start, Box::new(Console::new(save, keys, each)));
    if !end.is::<Quit>() { resume_unwind(end); }
}

/// How many cycles one step of this timer takes. None: it counts how often the one before it is full.
fn step(m: &Gba, i: usize) -> Option<u64> {
    let how = m.raw(IO + 0x102 + i as u32 * 4);
    if how & 4 != 0 && i > 0 { None } else { Some([1, 64, 256, 1024][how as usize & 3]) }
}

impl Console {
    fn new(save: &[u8], keys: u16, each: Each) -> Console {
        // All of it: how much the chip keeps is only known when the program is looked at.
        let mut chip = save.to_vec();
        if chip.len() < 0x2000 { chip.resize(0x2000, 0xFF); }
        Console {
            keys,
            each, seen: Seen { save: chip, ..Seen::default() }, edge: 0, line: 0, drawn: false, raised: 0, looks_at: u64::MAX, looks: false, told: u64::MAX, feeds: Vec::new(), serving: Vec::new(), timers: Default::default(),
            copies: Default::default(), shown: false, bits: VecDeque::new(),
            backup_kind: backup::BackupKind::None, flash: None, rtc: None,
        }
    }
    fn raise(&mut self, m: &mut Gba, bit: usize, at: u64) {
        self.raised |= 1 << bit;
        m.set_raw(IO + 0x202, self.raised as u32);
        self.look(m, at + DELAY);
    }
    /// The processor will look for interrupts at this time, if there is one that the program wants.
    fn look(&mut self, m: &mut Gba, at: u64) {
        if self.waits(m) != 0 && self.looks_at == u64::MAX { self.looks_at = at; m.next = m.next.min(at); }
    }
    /// The program's function lets others in after it has noted its own one. Only the short ones of the screen are taken to do that.
    fn lets_in(&self, m: &Gba, which: u16) -> bool {
        which != 0 && m.raw(IO + 0x208) & 1 != 0 && !self.serving.last().is_some_and(|s| s & which != 0 || s & !7 != 0)
    }
    fn waits(&self, m: &Gba) -> u16 { self.raised & m.raw(IO + 0x200) as u16 }

    fn full_at(&self, m: &Gba, i: usize) -> u64 {
        let t = self.timers[i];
        match step(m, i) { Some(s) if t.on => t.from + (0x1_0000 - t.value as u64) * s, _ => u64::MAX }
    }
    fn full(&mut self, m: &mut Gba, i: usize, at: u64, later: u64) {
        let r = IO + 0x100 + i as u32 * 4;
        // It counts in whole steps, so only a quick one notices that.
        let whole = step(m, i).unwrap_or(1);
        (self.timers[i].from, self.timers[i].value) = (at + later / whole * whole, m.raw(r));
        if m.raw(r + 2) & 0x40 != 0 { self.raise(m, 3 + i, at + later); }
        if i < 2 { self.sample(m, i as u32, at, later); }
        if i < 3 && self.timers[i + 1].on && step(m, i + 1).is_none() {
            self.timers[i + 1].value += 1;
            if self.timers[i + 1].value > 0xFFFF { self.full(m, i + 1, at, later); }
        }
    }

    /// Timer 0 or 1 asks for the next sample.
    fn sample(&mut self, m: &mut Gba, timer: u32, at: u64, later: u64) {
        // An instruction ends first. A copy lets this one in at once.
        let now = later + m.comes(at);
        for (fifo, copy) in self.seen.mixer.sample(timer, now).into_iter().enumerate() {
            let Some(copy) = copy else { continue };
            if self.copies[copy].on && m.raw(IO + 0xBA + copy as u32 * 12) >> 12 & 3 == 3 { self.feeds.push(Feed { fifo, copy, words: 4, at: now }); }
        }
    }

    /// One word for a sample channel, or the end of such a copy.
    fn feed(&mut self, m: &mut Gba, later: u64) {
        let i = self.next_feed().unwrap().1;
        let Feed { fifo, copy: c, words, mut at } = self.feeds[i];
        let r = IO + 0xBA + c as u32 * 12;
        let how = m.raw(r);
        if words == 0 {
            self.feeds.remove(i);
            if !m.copying() { m.bus_free(); }
            if how & 0x200 == 0 { self.copies[c].on = false; m.set_raw(r, how & 0x7FFF); }
            // Beside another copy it ends after the word that this one is at.
            if how & 0x4000 != 0 { self.raise(m, 8 + c, at.max(if m.copying() { m.clock.get() } else { 0 })); }
            return;
        }
        if words == 4 { at = later + m.comes(at); }
        let from = self.copies[c].from;
        let v = m.quiet32(from);
        self.seen.mixer.push(m, fifo, v);
        self.copies[c].from = from.wrapping_add([4, 0u32.wrapping_sub(4), 0, 4][how as usize >> 7 & 3]);
        let time = m.bus(from, 4, words < 4) + m.bus(IO + 0xA0, 4, words < 4);
        at += time as u64;
        self.feeds[i].words -= 1;
        // Only one at a time. The next one does not wait for the last two cycles.
        for f in &mut self.feeds { f.at = f.at.max(at); }
        self.feeds[i].at = at + if words == 1 { 2 } else { 0 };
        if words == 1 && m.copying() { m.clock.set(at.max(m.clock.get())); }
    }
    /// When the next word is copied for the sound, and for which of `feeds`: the one with the lowest number if several can.
    fn next_feed(&self) -> Option<(u64, usize)> {
        self.feeds.iter().enumerate().min_by_key(|(_, f)| (f.at, f.copy)).map(|(i, f)| (f.at, i))
    }

    /// Copies that wait for the end of a line (2) or of the picture (1).
    fn copies(&mut self, m: &mut Gba, when: u32) {
        for c in 0..4 {
            let r = IO + 0xB0 + c as u32 * 12;
            let how = m.raw(r + 10);
            if !self.copies[c].on || how >> 12 & 3 != when { continue; }
            let n = match m.raw(r + 8) { 0 => if c == 3 { 0x1_0000 } else { 0x4000 }, n => n };
            let Copy { mut from, mut to, .. } = self.copies[c];
            m.copy(&mut from, &mut to, n, how);
            if how >> 5 & 3 == 3 { to = m.raw(r + 4) | m.raw(r + 6) << 16; }
            self.copies[c] = Copy { on: how & 0x200 != 0, from, to };
            if how & 0x200 == 0 { m.set_raw(r + 10, how & 0x7FFF); }
            if how & 0x4000 != 0 { self.raise(m, 8 + c, m.clock.get()); }
        }
    }

    /// The line is drawn, or the next one starts.
    fn screen(&mut self, m: &mut Gba, later: u64) {
        let (how, at) = (m.raw(IO + 4), self.edge + later);
        self.drawn = !self.drawn;
        if self.drawn {
            m.set_raw(IO + 4, how | 2);
            self.edge += LINE - DRAWN;
            if self.line < 160 {
                // The game runs between the lines here and may change the video memory at any time, so no line may be kept from the last picture.
                unsafe { picture::line(self.line as usize); picture::loose(); }
                self.copies(m, 2);
            }
            if how & 0x10 != 0 { self.raise(m, 1, at + 6); }
            return;
        }
        self.edge += DRAWN;
        self.line = (self.line + 1) % LINES;
        // Keep the backing register file in step with the live LCD. DMA
        // and snapshot readers also see these values without a CPU read.
        let equal = how >> 8 == self.line as u32;
        m.set_raw(IO + 6, self.line as u32);
        m.set_raw(IO + 4, (how & !7) | (160..227).contains(&self.line) as u32 | ((equal as u32) << 2));
        if how & 0x20 != 0 && equal { self.raise(m, 2, at); }
        if self.line != 160 { return; }
        if how & 8 != 0 { self.raise(m, 0, at); }
        self.shown = true;
    }

    /// The owner of the console looks at the picture. Copies that waited for its end come after that.
    fn show(&mut self, m: &mut Gba) {
        self.shown = false;
        self.seen.frame += 1;
        m.trace_frame = self.seen.frame + 1;
        let Some(keys) = (self.each)(m, &mut self.seen) else { resume_unwind(Box::new(Quit)) };
        self.keys = keys;
        self.seen.asked.set(false);
        m.set_raw(IO + 0x130, !keys as u32 & 0x3FF);
        unsafe { picture::next(); }
        self.copies(m, 1);
    }
}

impl Beside for Console {
    fn begin(&mut self, m: &mut Gba) {
        for (a, v) in [(0, 0x80), (0x20, 0x100), (0x26, 0x100), (0x30, 0x100), (0x36, 0x100), (0x88, 0x200), (0x130, 0x3FF), (0x134, 0x8000)] { m.set_raw(IO + a, v); }
        // mGBA stores the out-of-range EXWAITCNT pair in this unused slot.
        m.set_raw(IO + 0x210, 0x20);
        m.set_raw(IO + 0x212, 0x0d00);
        m.set_raw(IO + 0x130, !self.keys as u32 & 0x3ff);
        unsafe {
            picture::UNKNOWN = true;
            MEMORY = [IO, 0x0500_0000, 0x0600_0000, 0x0700_0000].map(|a| m.from(a) as usize);
            picture::next();
        }
        // The console's own ROM comes first. A program starts in this line, or in the one where it asked to start again.
        if m.clock.get() == 0 {
            self.backup_kind = backup::detect(m.rom_bytes());
            match self.backup_kind {
                backup::BackupKind::Flash64 | backup::BackupKind::Flash128 => {
                    let two = self.backup_kind == backup::BackupKind::Flash128;
                    let flash = backup::Flash::new(two, &self.seen.save);
                    self.seen.save = flash.data.clone();
                    self.flash = Some(flash);
                }
                backup::BackupKind::Sram => {
                    self.seen.save.resize(SRAM, 0xFF);
                }
                _ => self.seen.save.truncate(0x2000),
            }
            self.rtc = rtc::detect(m.rom_bytes()).then(rtc::Rtc::new);
            m.clock.set(START_CLOCK);
            self.seen.mixer = sound::Sound::new(START_CLOCK);
            self.line = START_CLOCK / LINE;
            m.set_raw(IO + 6, self.line as u32);
            self.edge = self.line * LINE + DRAWN;
            // BIOS skip starts partway through the first display. Earlier rows
            // were drawn under forced blank. Render the live row at HBlank.
            unsafe {
                for y in 0..self.line as usize { picture::line(y); picture::loose(); }
            }
            m.set_raw(IO + 0x300, 1); // POSTFLG after the boot ROM
        } else { self.seen.mixer.restart(); }
        (self.raised, self.timers, self.copies) = (0, Default::default(), Default::default());
        (self.looks_at, self.looks, self.told) = (u64::MAX, false, u64::MAX);
        self.feeds.clear();
        self.serving.clear();
        self.bits.clear();
    }

    fn read(&self, m: &Gba, a: u32) -> Option<u32> {
        // Under instruction-boundary timing, LCD status updates run in turn()
        // between instructions just like mGBA's processEvents; a load must not
        // observe its own fetch/data transfer advancing VCOUNT or DISPSTAT.
        if m.timed() && matches!(a - IO, 4 | 6) {
            return Some(m.raw(a));
        }
        let now = m.clock.get();
        let (line, within) = ((now / LINE % LINES) as u32, now % LINE);
        Some(match a - IO {
            4 => m.raw(a) & !7 | (160..227).contains(&line) as u32 | ((within >= DRAWN) as u32) << 1 | ((m.raw(a) >> 8 == line) as u32) << 2,
            6 => line,
            r @ (0x100 | 0x104 | 0x108 | 0x10C) => {
                let i = (r as usize - 0x100) / 4;
                let t = self.timers[i];
                // The number is on its way for two cycles.
                let now = if m.timed() { m.began() as i64 - 2 } else { now as i64 };
                match step(m, i) { Some(s) if t.on => t.value.wrapping_add((now - t.from as i64).div_euclid(s as i64) as u32) & 0xFFFF, _ => t.value }
            }
            0x130 => { self.seen.asked.set(true); return None; }
            r @ 0x90..=0x9F => self.seen.mixer.wave(r, m.began()),
            0x202 => self.raised as u32,
            _ => return None,
        })
    }

    fn written(&mut self, m: &mut Gba, a: u32, size: u32, v: u32) {
        let here = |r: u32| (a..a + size).contains(&(IO + r));
        if a < IO + 0x54 {
            for r in (a & !1..a + size).step_by(2) { if kept(r - IO) != 0xFFFF { m.set_raw(r, m.raw(r) & kept(r - IO)); } }
        }
        for i in 0..size { match a + i - IO {
            r @ (0x202 | 0x203) => self.raised &= !(((v >> (i * 8) & 0xFF) << (r - 0x202) * 8) as u16),
            _ => {}
        } }
        if here(0x202) || here(0x203) { m.set_raw(IO + 0x202, self.raised as u32); }
        if a + size > IO + 0x200 && a < IO + 0x20A { self.look(m, m.began() + DELAY - 1); }
        if a + size > IO + 0x60 && a < IO + 0xA8 { self.seen.mixer.written(m, a - IO, size, v, m.began()); }
        for c in 0..4 {
            let r = 0xB0 + c as u32 * 12;
            if !here(r + 11) { continue; }
            let word = |x: u32| m.raw(IO + r + x) | m.raw(IO + r + x + 2) << 16;
            let on = word(8) >> 31 != 0;
            if on && !self.copies[c].on {
                self.copies[c] = Copy { on, from: word(0), to: word(4) };
                let how = word(8) >> 16;
                if (c == 1 || c == 2) && how >> 12 & 3 == 3 {
                    // Such a copy always writes whole words to one place, whatever the program says. The register shows that.
                    self.seen.mixer.feeds(c, word(4));
                    m.set_raw(IO + r + 10, how & !0x60 | 0x440);
                }
            }
            self.copies[c].on = on;
            if v >> 16 == 1 && size == 2 && v & 0x4000 != 0 { self.raise(m, 8 + c, m.clock.get()); }  // a copy at once is over
        }
        for i in 0..4 {
            let r = 0x102 + i as u32 * 4;
            if !here(r) { continue; }
            let on = m.raw(IO + r) & 0x80 != 0;
            if on != self.timers[i].on {
                let value = if on { m.raw(IO + r - 2) } else { self.read(m, IO + r - 2).unwrap() };
                // A timer counts the steps of the console's clock, wherever it starts between two of them.
                let now = m.began() - START_CLOCK;
                self.timers[i] = Timer { on, from: START_CLOCK + now - now % step(m, i).unwrap_or(1), value };
                m.next = 0;
            }
        }
        // Nobody on the link cable: what is sent is gone at once.
        if here(0x128) { m.set_raw(IO + 0x128, m.raw(IO + 0x128) & !0x80); }
        // Something to send lies ready. The status says so, also after the program only clears it.
        if a + size > IO + 0x154 && a < IO + 0x158 { m.set_raw(IO + 0x158, m.raw(IO + 0x158) | 8); }
    }

    fn turn(&mut self, m: &mut Gba, halt: bool) {
        // One that is there already ends the wait too.
        if halt { let now = m.clock.get(); self.look(m, now); }
        // The way to the BIOS, for what comes in the same step after an interrupt has begun: it counts from there, as in mGBA.
        let mut later = 0;
        loop {
            let feed = self.next_feed().map_or(u64::MAX, |f| f.0);
            // This is also the order at the same time.
            let (at, what) = [self.looks_at, self.edge, self.seen.mixer.next()].into_iter().chain((0..4).map(|i| self.full_at(m, i))).chain([feed]).zip(0..).min().unwrap();
            m.next = at;
            // A copy of the program that waited for the sound does not wait for the last two cycles either.
            if let Some(end) = self.feeds.iter().map(|f| f.at - 2).max() && at > end && self.feeds.iter().all(|f| f.words == 0) && m.copy_waits(end) {
                m.clock.set(end.max(m.clock.get()));
                m.bus_free();
                return;
            }
            if at > m.clock.get() {
                // Another copy goes on while this one ends.
                if self.feeds.iter().any(|f| f.words > 0 || !m.copying()) { m.clock.set(at); later = 0; }
                else if self.shown { self.show(m); continue; }
                else if !halt || self.looks { return; }
                else { m.clock.set(at); later = 0; }
            }
            match what {
                0 => {
                    (self.looks_at, self.looks, self.told) = (u64::MAX, true, at);
                    if !m.bios_shut() && self.lets_in(m, self.waits(m)) { later = 2; }
                }
                1 => { self.screen(m, later); self.edge += later; }
                2 => self.seen.mixer.turn(m, later),
                7 => self.feed(m, later),
                t => self.full(m, t - 3, at, later),
            }
        }
    }

    fn interrupt(&mut self, m: &mut Gba) -> u16 {
        if !std::mem::take(&mut self.looks) { return 0; }
        let which = self.waits(m);
        if !self.lets_in(m, which) { return 0; }
        self.serving.push(which);
        which
    }
    fn served(&mut self, m: &mut Gba, _: u16) {
        self.serving.pop();
        self.open(m);
    }
    fn told(&self) -> u64 { self.told }
    fn comes_through(&self, m: &Gba) -> bool { self.lets_in(m, self.waits(m)) }
    fn open(&mut self, m: &mut Gba) {
        self.looks = false; // it came while no interrupt was let in
        self.look(m, m.began() + DELAY);
    }

    fn save_in(&mut self, bits: &[u8]) {
        let number = |b: &[u8]| b.iter().fold(0usize, |v, b| v << 1 | *b as usize);
        let wide = match bits.len() { 9 | 73 => 6, 17 | 81 => 14, _ => return };
        let at = number(&bits[2..2 + wide]) * 8 % self.seen.save.len();
        if bits.len() < 20 {
            self.bits = [0; 4].into_iter().chain(self.seen.save[at..at + 8].iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1))).collect();
        } else {
            for i in 0..8 { self.seen.save[at + i] = number(&bits[2 + wide + i * 8..][..8]) as u8; }
            self.seen.saved = true;
        }
    }
    fn save_out(&mut self) -> Option<u32> { self.bits.pop_front().map(u32::from) }
    fn save_read(&self, a: u32) -> Option<u32> {
        let v = match &self.flash {
            Some(f) => f.read(a),
            None if self.backup_kind == backup::BackupKind::Sram => self.seen.save[a as usize % SRAM],
            None => return None,
        };
        Some(v as u32 * 0x0101_0101)
    }
    fn save_write(&mut self, a: u32, v: u8) -> bool {
        if let Some(flash) = &mut self.flash {
            if flash.write(a, v) {
                self.seen.save.copy_from_slice(&flash.data);
                self.seen.saved = true;
            }
            return true;
        }
        if self.backup_kind == backup::BackupKind::Sram {
            self.seen.save[a as usize % SRAM] = v;
            self.seen.saved = true;
            return true;
        }
        false
    }
    fn ram_irq(&self) -> Option<fn(&mut Gba, u32, u32)> { Some(interp::ram_irq) }
    fn thumb_case(&self) -> Option<Fallback> { Some(interp::thumb_case) }
    fn fallback(&mut self, _entry: u32) -> Option<Fallback> {
        interp::is_enabled().then_some(interp::run)
    }
    fn gpio_read(&self, off: u32) -> Option<u8> {
        self.rtc.as_ref().map(|r| r.read(off))
    }
    fn gpio_write(&mut self, off: u32, v: u8) -> bool {
        if let Some(rtc) = &mut self.rtc {
            rtc.write(off, v);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::picture::tests::ONE;
    use std::sync::MutexGuard;

    fn console() -> (MutexGuard<'static, ()>, Gba, Console) {
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
        let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
        c.begin(&mut m);
        m.set_raw(IO + 0x208, 1);
        (one, m, c)
    }
    fn at(m: &mut Gba, c: &mut Console, clock: u64) { m.clock.set(clock); c.turn(m, false); }

    #[test]
    fn a_line_is_drawn_for_1008_cycles() {
        let (_one, mut m, mut c) = console();
        for (clock, line, over) in [(130 * LINE, 130, 0), (130 * LINE + 1007, 130, 0), (130 * LINE + 1008, 130, 2), (131 * LINE - 1, 130, 2), (131 * LINE, 131, 0)] {
            at(&mut m, &mut c, clock);
            assert_eq!((m.raw(IO + 6), m.raw(IO + 4) & 2), (line, over), "{clock}");
        }
    }

    #[test]
    fn a_register_of_the_picture_keeps_only_its_own_bits() {
        let (_one, mut m, mut c) = console();
        for (r, v) in [(0x10, 0x0203), (0x12, 0xFFFF), (0x4A, 0xFFFF), (0x20, 0xFFFF)] { m.set_raw(IO + r, v); }
        c.written(&mut m, IO + 0x10, 4, 0xFFFF_0203);
        c.written(&mut m, IO + 0x4B, 1, 0xFF);
        c.written(&mut m, IO + 0x20, 2, 0xFFFF);
        assert_eq!([0x10, 0x12, 0x4A, 0x20].map(|r| m.raw(IO + r)), [3, 0x1FF, 0x3F3F, 0xFFFF]);
    }

    #[test]
    fn an_interrupt_comes_seven_cycles_after_its_reason() {
        let (_one, mut m, mut c) = console();
        m.set_raw(IO + 4, 8);
        m.set_raw(IO + 0x200, 1);
        at(&mut m, &mut c, 160 * LINE + 6);
        assert_eq!((m.raw(IO + 0x202) & 1, c.interrupt(&mut m)), (1, 0));
        at(&mut m, &mut c, 160 * LINE + 7);
        assert_eq!(c.interrupt(&mut m), 1);
    }

    #[test]
    fn an_interrupt_during_a_copy_is_not_lost() {
        let (_one, mut m, mut c) = console();
        m.set_raw(IO + 4, 8);
        m.set_raw(IO + 0x200, 1);
        at(&mut m, &mut c, 160 * LINE + 7);
        // The copy asks again and again what happens beside it, before the processor goes on.
        at(&mut m, &mut c, 160 * LINE + 20);
        assert_eq!(c.told(), 160 * LINE + 7);
        assert_eq!(c.interrupt(&mut m), 1);
    }

    /// The processor goes to the BIOS while a copy still has the bus. Only what is left of those two cycles comes after the copy.
    #[test]
    fn an_interrupt_at_the_end_of_a_copy_has_begun_already() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static SEEN: AtomicU64 = AtomicU64::new(0);
        let after = |before_the_end: u64| {
            let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some((|m: &mut Gba, _: &[u32]| { SEEN.store(m.clock.get(), Relaxed); 0 }) as crate::gba::Ported));
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            m.beside = Some(Box::new(c));
            // One step, and a copy of four words inside the fast memory: 1 and 4 * 2 + 2 cycles.
            m.clock.set(160 * LINE + 7 + before_the_end - 11);
            m.arm7_step(0x0300_0000, true, 0x46C0, 0);
            m.copy(&mut 0x0300_0100, &mut 0x0300_0200, 4, 0x400);
            let end = m.clock.get();
            assert_eq!(end, 160 * LINE + 7 + before_the_end);
            m.arm7_step(0x0300_0002, true, 0x46C0, 0);
            drop(one);
            SEEN.load(Relaxed) - end
        };
        let least = after(6);
        assert_eq!([3, 2, 1, 0].map(|n| after(n) - least), [0, 0, 1, 2]);
    }

    /// What has its turn together with the beginning of an interrupt makes its next appointment from after the two cycles to the BIOS.
    /// mGBA does so, and from then on every sample of Metroid Fusion was 2 cycles off.
    #[test]
    fn an_interrupt_moves_what_happens_together_with_it() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let next = |allowed: u32, apart: u64| {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, allowed), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.clock.set(160 * LINE);
            c.turn(&mut m, false);
            let told = 160 * LINE + DELAY;
            assert_eq!(c.looks_at, told);
            (c.edge, c.seen.mixer.block, c.seen.mixer.beat_at) = (told + apart, (told + apart) as i64, (told + apart) as i64);
            m.clock.set(told);
            c.turn(&mut m, false);
            if apart > 0 { m.clock.set(told + apart); c.turn(&mut m, false); }
            let from = (told + apart) as i64;
            (c.edge as i64 - from - (LINE - DRAWN) as i64, c.seen.mixer.block - from - 1024, c.seen.mixer.beat_at - from - 0x8000)
        };
        assert_eq!(next(1, 0), (2, 2, 2));
        assert_eq!(next(0, 0), (0, 0, 0), "no interrupt is let in");
        assert_eq!(next(1, 1), (0, 0, 0), "it is on its way already");
    }

    /// A program that reads in the BIOS gets the last word that the processor had fetched there. Metroid Fusion plays a note without samples:
    /// its pitch comes from the BIOS, which can read itself. With 0 there the note ended at once.
    #[test]
    fn the_bios_shows_the_last_word_that_was_read_there() {
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
        static SEEN: AtomicU32 = AtomicU32::new(0);
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some((|m: &mut Gba, _: &[u32]| { SEEN.store(m.load32(0u32), Relaxed); 0 }) as crate::gba::Ported));
        let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
        c.begin(&mut m);
        for (r, v) in [(0x208, 1), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
        m.set32(0x0300_7FFCu32, 0x0800_0101u32);
        m.clock.set(159 * LINE);
        c.turn(&mut m, false);
        m.beside = Some(Box::new(c));
        m.arm7_step(0x0300_0000, true, 0x46C0, 0);
        assert_eq!(m.load32(0x100u32), 0xEA00_0066); // from the start of the console
        assert_eq!(m.bios(31u32, &[0, 180, 0, 0])[0], 0xEA00_0066u32 as f32 as u32);
        assert_eq!([m.load32(0u32), m.load16(0x3FFEu32), m.u8(1u32) as u32], [0xE3A0_2004, 0xE3A0, 0x20]);
        assert_eq!(m.load32(0x4000u32), 0);
        m.clock.set(160 * LINE + 100);
        m.arm7_step(0x0300_0000, true, 0x46C0, 0);
        m.arm7_step(0x0300_0002, true, 0x46C0, 0);
        assert_eq!([SEEN.load(Relaxed), m.load32(0u32)], [0xE25E_F004, 0xE55E_C002]); // in the function for interrupts, and after it
    }

    /// The two cycles to the BIOS hold up one word of a copy, and the words after it catch up.
    #[test]
    fn an_interrupt_in_a_copy_holds_up_one_word() {
        let times = |allowed: u32| {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, allowed), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            m.beside = Some(Box::new(c));
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = seen.clone();
            m.trace = Some(Box::new(move |_, _, _, _, _, at| log.lock().unwrap().push(at)));
            m.clock.set(160 * LINE + 7 - 4); // 1 for the step, and the interrupt 1 cycle before the third word
            m.arm7_step(0x0300_0000, true, 0x46C0, 0);
            m.copy(&mut 0x0300_0100, &mut 0x0300_0200, 5, 0x400);
            let v = seen.lock().unwrap().clone();
            v.iter().map(|x| x - v[0]).collect::<Vec<_>>()
        };
        assert_eq!(times(0), [0, 2, 4, 6, 8]);
        assert_eq!(times(1), [0, 2, 5, 6, 8]);
    }

    /// The way back from a wait shuts interrupts out with one instruction, `msr` at 0xB4. One that is due when that begins still comes in.
    #[test]
    fn an_interrupt_comes_in_until_the_bios_shuts_it_out() {
        use std::sync::Mutex;
        static SEEN: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let waits: Vec<u64> = (30..90).map(|later| {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some((|m: &mut Gba, _: &[u32]| {
                SEEN.lock().unwrap().push(m.clock.get());
                let which = m.raw(IO + 0x202);
                m.set16(IO + 0x202, which);
                m.set16(IO + if which & 8 != 0 { 0x102 } else { 0x106 }, 0);
                0
            }) as crate::gba::Ported));
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            m.beside = Some(Box::new(c));
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.set16(IO + 0x200, 0x18);
            m.set16(IO + 0x208, 1);
            m.arm7_step(0x0300_0000, true, 0x46C0, 0);
            let begin = m.clock.get();
            // Timer 0 ends the wait, and timer 1 comes a little after it.
            for (r, n) in [(0x100, 300), (0x104, 300 + later)] { m.set16(IO + r, 0x1_0000 - n as u32); m.set16(IO + r + 2, 0xC0); }
            SEEN.lock().unwrap().clear();
            m.arm7_step(0x0300_0002, true, 0xDF02, 0);
            m.bios(2, &[0; 4]);
            for i in 0..300 { m.arm7_step(0x0300_0004 + i * 2, true, 0x46C0, 0); }
            let seen = SEEN.lock().unwrap().clone();
            assert_eq!(seen.len(), 2, "{later}");
            seen[1] - begin - later
        }).collect();
        drop(one);
        // The longest: 1 cycle after `msr` begins. That one and the three after it take 10, and 7 more pass before the processor looks again.
        assert_eq!(waits.iter().max().unwrap() - waits.iter().min().unwrap(), 10 + 7 - 1, "{waits:?}");
    }

    #[test]
    fn a_timer_counts_the_steps_of_the_clock() {
        let (_one, mut m, mut c) = console();
        // It starts 10 cycles after a step of 64, so the first one is over 54 cycles later.
        m.clock.set(START_CLOCK + 640 + 10);
        m.set_raw(IO + 0x100, 0xFFFE);
        m.set_raw(IO + 0x102, 0x81);
        c.written(&mut m, IO + 0x102, 2, 0x81);
        assert_eq!(c.full_at(&m, 0), START_CLOCK + 640 + 128);
        m.clock.set(START_CLOCK + 640 + 63);
        assert_eq!(c.read(&m, IO + 0x100), Some(0xFFFE));
        m.clock.set(START_CLOCK + 640 + 64);
        assert_eq!(c.read(&m, IO + 0x100), Some(0xFFFF));
    }

    #[test]
    fn a_copy_for_the_sound_takes_the_time_of_the_processor() {
        let (_one, mut m, mut c) = console();
        for (r, v) in [(0x84, 0x80), (0x82, 0x0B04)] { m.set_raw(IO + r, v); c.written(&mut m, IO + r, 2, v); }
        // From the slow memory to the first channel, four words each time.
        for (r, v) in [(0xBC, 0), (0xBE, 0x0200), (0xC0, 0xA0), (0xC2, 0x0400), (0xC4, 4), (0xC6, 0xB640)] { m.set_raw(IO + r, v); c.written(&mut m, IO + r, 2, v); }
        m.set_raw(IO + 0x100, 0xFFFF);
        m.set_raw(IO + 0x102, 0x80);
        let start = m.clock.get();
        c.written(&mut m, IO + 0x102, 2, 0x80);
        let full = c.full_at(&m, 0);
        assert_eq!(full, start + 1);
        m.set_raw(IO + 0x100, 0); // it is full only once
        at(&mut m, &mut c, full);
        // Six cycles to read a word, one to write it. Two more at the end.
        assert_eq!(m.clock.get(), full + 4 * 7 + 2);
        assert_eq!(c.copies[1].from, 0x0200_0010);
    }

    /// A quick timer and a copy for the sound that have their turn together with the beginning of an interrupt go on from after the two cycles to the BIOS.
    #[test]
    fn an_interrupt_moves_a_timer_and_a_sound_copy() {
        let next = |allowed: u32, how: u32| {
            let (_one, mut m, mut c) = console();
            for (r, v) in [(0x208, allowed), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.clock.set(160 * LINE);
            c.turn(&mut m, false);
            let told = 160 * LINE + DELAY;
            m.set_raw(IO + 0x102, how);
            m.set_raw(IO + 0x100, 0xFF00);
            c.timers[0] = Timer { on: true, from: told - 256 * step(&m, 0).unwrap(), value: 0xFF00 };
            c.feeds.push(Feed { fifo: 0, copy: 1, words: 4, at: told });
            c.copies[1] = Copy { on: true, from: 0x0300_0000, to: 0x0400_00A0 };
            m.clock.set(told);
            c.turn(&mut m, false);
            (c.timers[0].from - told, m.clock.get() - told)
        };
        let still = next(0, 0x80);
        assert_eq!(still.0, 0);
        assert_eq!(next(1, 0x80), (2, still.1 + 2));
        assert_eq!(next(1, 0x81).0, 0, "one that counts every 64 cycles stays in step");
    }

    /// The way back from an interrupt fills the pipeline. What is due by then comes before the next instruction, not after it.
    #[test]
    fn what_comes_on_the_way_back_from_an_interrupt_is_not_late() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let run = |edge: Option<u64>| {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some((|m: &mut Gba, _: &[u32]| { m.set16(IO + 0x202, 1); 0 }) as crate::gba::Ported));
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            if let Some(at) = edge { c.timers[3] = Timer { on: true, from: at - 1, value: 0xFFFF }; m.set_raw(IO + 0x10E, 0x80); }
            m.beside = Some(Box::new(c));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(160 * LINE + 100);
            m.arm7_step(0x0800_0202, true, 0x46C0, 0); // the interrupt comes before this one
            (m.began(), m.next)
        };
        let (began, _) = run(None);
        // Due in the last cycle before the instruction: it has been seen when that begins.
        let (same, next) = run(Some(began));
        assert_eq!(same, began);
        assert!(next > began, "{next} {began}");
    }

    /// Code that was copied to the memory jumps to an address from its table, in the cartridge. An interrupt just before the jump loads other words.
    #[test]
    fn an_interrupt_before_a_jump_from_copied_code_changes_nothing() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        fn jumps(m: &mut Gba, a: &[u32]) -> u64 {
            m.arm7_step(0x0800_0300, true, 0x6800, 0);
            m.load32(0x0800_0320u32);
            if a[0] != 0 { m.clock.set(160 * LINE + 100); }
            m.arm7_step(0x0800_0302, true, 0x4687, 0);
            let at = m.began();
            m.arm7_step(0x0800_0340, true, 0x46C0, 0);
            m.began() - at
        }
        fn interrupt(m: &mut Gba, _: &[u32]) -> u64 { m.load32(0x0800_0010u32); m.set16(IO + 0x202, 1); m.set8(0x0300_0000u32, 1u32); 0 }
        let run = |interrupted: u32| {
            let mut rom = vec![0; 0x400];
            rom[0x320..0x324].copy_from_slice(&0x0800_0340u32.to_le_bytes());
            let mut m = Gba::new(rom, 0x0800_0000, |a| match a & !1 { 0x0800_0100 => Some(interrupt as crate::gba::Ported), 0x0800_0300 => Some(jumps as crate::gba::Ported), _ => None });
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (4, 8), (0x200, 1)] { m.set_raw(IO + r, v); }
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            m.beside = Some(Box::new(c));
            m.copy(&mut 0x0800_0300, &mut 0x0300_1000, 64, 0);
            let took = m.call(0x0300_1001u32, &[interrupted]);
            (took, m.u8(0x0300_0000u32))
        };
        let (still, served) = run(0);
        assert_eq!(served, 0);
        assert_eq!(run(1), (still, 1));
    }

    /// What was due before a copy comes when the instruction before it is over. Within the copy it comes on time.
    #[test]
    fn what_was_due_before_a_copy_comes_when_that_begins() {
        struct Notes(std::sync::Arc<std::sync::Mutex<Vec<(u64, u64)>>>, Vec<u64>);
        impl Beside for Notes {
            fn read(&self, _: &Gba, _: u32) -> Option<u32> { None }
            fn written(&mut self, _: &mut Gba, _: u32, _: u32, _: u32) {}
            fn turn(&mut self, m: &mut Gba, _: bool) {
                while self.1.first().is_some_and(|&at| at <= m.clock.get()) { let at = self.1.remove(0); self.0.lock().unwrap().push((at, m.comes(at))); }
                m.next = self.1.first().copied().unwrap_or(u64::MAX);
            }
            fn begin(&mut self, _: &mut Gba) {}
            fn interrupt(&mut self, _: &mut Gba) -> u16 { 0 }
            fn served(&mut self, _: &mut Gba, _: u16) {}
            fn save_in(&mut self, _: &[u8]) {}
            fn save_out(&mut self) -> Option<u32> { None }
        }
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
        m.beside = Some(Box::new(Notes(seen.clone(), vec![999, 1005])));
        m.next = u64::MAX;
        m.arm7_step(0x0800_0200, true, 0x46C0, 0);
        m.clock.set(1000);
        m.next = 999;
        m.copy(&mut 0x0300_0000, &mut 0x0200_0000, 8, 0);
        assert_eq!(*seen.lock().unwrap(), [(999, 1000), (1005, 1005)]);
    }

    /// Games write the next 8 bytes only when the chip says that it has kept the last ones.
    #[test]
    fn a_serial_save_chip_needs_its_time() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
        let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
        c.begin(&mut m);
        m.beside = Some(Box::new(c));
        m.next = u64::MAX;
        for (i, bit) in [1, 0].into_iter().chain([0; 6]).chain([1; 64]).chain([0]).enumerate() { m.set_raw(0x0200_0000 + i as u32 * 2, bit); }
        let ready = |m: &mut Gba, at: u64| { m.clock.set(at); m.arm7_step(0x0800_0200, true, 0x8800, 0); m.u16(0x0D00_0000u32) };
        assert_eq!(ready(&mut m, 1000), 1);
        m.clock.set(2000);
        m.copy(&mut 0x0200_0000, &mut 0x0D00_0000, 73, 0);
        let over = m.clock.get();
        assert_eq!(ready(&mut m, over), 0);
        assert_eq!(ready(&mut m, 2000 + crate::gba::KEEPING), 0, "the time begins with the last bit, not with the first");
        assert_eq!(ready(&mut m, over + crate::gba::KEEPING), 1);
        // Reading keeps it waiting for nothing.
        let now = m.clock.get();
        m.copy(&mut 0x0200_0000, &mut 0x0D00_0000, 9, 0);
        m.copy(&mut 0x0D00_0000, &mut 0x0300_0000, 68, 0);
        assert_eq!((m.u16(0x0300_0000u32), m.u16(0x0300_0000u32 + 67 * 2)), (0, 1), "at {now}");
    }

    #[test]
    fn a_copy_by_the_bios_from_the_cartridge_takes_its_time() {
        // As an original does it: 10 cycles for each word into the fast memory, with the cartridge at 4 and 2.
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let time = |words: u32| {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            m.beside = Some(Box::new(c));
            m.set_raw(IO + 0x204, 0x4014);
            m.arm7_step(0x0800_0200, true, 0xDF0B, 0);
            m.bios(11, &[0x0800_0100, 0x0300_0000, 0x0400_0000 | words]);
            m.clock.get()
        };
        assert_eq!(time(20) - time(4), 160);
    }

    #[test]
    fn something_to_send_shows_in_the_status_of_the_cable() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
        let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
        c.begin(&mut m);
        m.beside = Some(Box::new(c));
        m.set32(IO + 0x150, 0);
        assert_eq!(m.u16(IO + 0x158), 0);
        m.set32(IO + 0x154, 0);
        assert_eq!(m.u16(IO + 0x158), 8);
        // The BIOS clears the registers that it is asked to clear, and only those.
        m.set16(IO + 0x158, 0);
        m.set16(IO + 0x128, 0x2003);
        m.set16(IO + 8, 0x1F00);
        m.bios(1, &[0x20]);
        assert_eq!((m.u16(IO), m.u16(IO + 0x158), m.u16(IO + 0x128), m.u16(IO + 0x134), m.raw(IO + 8)), (0x80, 8, 0, 0x8000, 0x1F00));
        m.bios(1, &[0x80]);
        assert_eq!((m.raw(IO + 8), m.raw(IO + 0x20)), (0, 0x100));
    }

    /// An interrupt that is due no later than a copy goes first: the copy waits for the two cycles of its way.
    #[test]
    fn a_copy_waits_for_an_interrupt_that_is_due_as_early() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        fn interrupt(m: &mut Gba, _: &[u32]) -> u64 { let now = m.clock.get() as u32; m.set32(0x0300_0000u32, now); m.set16(IO + 0x202, 1); 0 }
        // The copy is due so many cycles before the interrupt. Gives when the interrupt came, seen from there.
        let run = |before: i64| -> (i64, i64) {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some(interrupt as crate::gba::Ported));
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (4, 8), (0x200, 1), (0xD4, 0x1000), (0xD6, 0x0300), (0xD8, 0), (0xDA, 0x0200), (0xDC, 64)] { m.set_raw(IO + r, v); }
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            m.beside = Some(Box::new(c));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            let due = (160 * LINE + DELAY).wrapping_add_signed(-before);
            m.clock.set(due - 3);
            m.arm7_step(0x0800_0202, true, 0x8018, 0); // it starts the copy
            let began = m.began();
            m.set16(IO + 0xDE, 0x8000);
            for i in 0..8 { m.arm7_step(0x0800_0204 + i * 2, true, 0x46C0, 0); }
            (before, m.u32(0x0300_0000u32) as i64 - began as i64 - 3)
        };
        let late = run(1).1;
        assert_eq!(run(4).1, late, "the copy has begun already");
        assert_eq!(run(0).1, late + 2);
        assert_eq!(run(-2).1, late + 2, "the copy begins when the instruction is over");
    }

    /// The same while the program's function for the screen runs, when that lets others in.
    #[test]
    fn a_copy_waits_for_an_interrupt_within_an_interrupt() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        const FULL: u64 = 160 * LINE + 2000;
        fn interrupt(m: &mut Gba, _: &[u32]) -> u64 {
            if m.u16(IO + 0x202) & 0x40 != 0 { let now = m.clock.get() as u32; m.set32(0x0300_0000u32, now); m.set16(IO + 0x202, 0x40); return 0; }
            m.set16(IO + 0x202, 1);
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(FULL + DELAY - m.u32(0x0300_0004u32) as u64 - 3);
            m.arm7_step(0x0800_0202, true, 0x8018, 0);
            m.set16(IO + 0xDE, 0x8000);
            for i in 0..8 { m.arm7_step(0x0800_0204 + i * 2, true, 0x46C0, 0); }
            0
        }
        let run = |before: u32| {
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |a| (a & !1 == 0x0800_0100).then_some(interrupt as crate::gba::Ported));
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (4, 8), (0x200, 0x41), (0xD4, 0x1000), (0xD6, 0x0300), (0xD8, 0), (0xDA, 0x0200), (0xDC, 64), (0x10C, 0), (0x10E, 0xC0)] { m.set_raw(IO + r, v); }
            m.set32(0x0300_7FFCu32, 0x0800_0101u32);
            m.set32(0x0300_0004u32, before);
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            c.timers[3] = Timer { on: true, from: FULL - 0x1_0000, value: 0 };
            m.beside = Some(Box::new(c));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(160 * LINE + 100);
            m.arm7_step(0x0800_0202, true, 0x46C0, 0);
            m.u32(0x0300_0000u32) as i64 + before as i64 - FULL as i64
        };
        assert!(run(1) > 0, "{}", run(1));
        assert_eq!(run(0), run(1) + 2);
    }

    /// A copy that the program has started waits for one for the sound. It begins with the last word of that, before the next instruction.
    #[test]
    fn a_copy_goes_on_at_once_after_one_for_the_sound() {
        let took = |sound: bool| {
            let (_one, mut m, mut c) = console();
            for (r, v) in [(0x208, 0), (0xD4, 0x1000), (0xD6, 0x0300), (0xD8, 0), (0xDA, 0x0200), (0xDC, 64)] { m.set_raw(IO + r, v); }
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            let at = 159 * LINE + 100;
            if sound {
                c.feeds.push(Feed { fifo: 0, copy: 1, words: 4, at: at + 2 });
                c.copies[1] = Copy { on: true, from: 0x0300_0000, to: 0x0400_00A0 };
            }
            m.next = at + 2;
            m.beside = Some(Box::new(c));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(at);
            m.arm7_step(0x0800_0202, true, 0x8018, 0);
            m.set16(IO + 0xDE, 0x8000);
            m.clock.set(at + 2);
            for i in 0..2 { m.arm7_step(0x0800_0204 + i * 2, true, 0x46C0, 0); }
            m.began() - at
        };
        assert_eq!(took(true), took(false) + 8, "four words of two cycles");
    }

    /// A copy and a sound copy both wait for the end of an instruction. The one that was due first does its first word, and the other one goes on beside that.
    #[test]
    fn a_copy_that_was_due_first_begins_before_one_for_the_sound() {
        // The timer is full so many cycles after the copy is due.
        let took = |after: i64| {
            let (_one, mut m, mut c) = console();
            for (r, v) in [(0x208, 0), (0xD4, 0x1000), (0xD6, 0x0800), (0xD8, 0), (0xDA, 0x0200), (0xDC, 64)] { m.set_raw(IO + r, v); }
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            let at = 159 * LINE + 100;
            c.feeds.push(Feed { fifo: 0, copy: 1, words: 4, at: (at + 3).wrapping_add_signed(after) });
            c.copies[1] = Copy { on: true, from: 0x0300_0000, to: 0x0400_00A0 };
            m.next = (at + 3).wrapping_add_signed(after);
            m.beside = Some(Box::new(c));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(at);
            m.arm7_step(0x0800_0202, true, 0x8018, 0);
            m.set16(IO + 0xDE, 0x8000);
            m.clock.set(at + 5); // the instruction ends two cycles after the copy is due
            m.arm7_step(0x0800_0204, true, 0x46C0, 0);
            (m.began() - at, m.bus(0x0800_0000, 2, false) as u64 + m.bus(0x0200_0000, 2, false) as u64)
        };
        let (first, word) = took(0);
        assert_eq!(took(1).0, first - word);
    }

    /// A sound copy that ends while another copy is at a word tells the processor after that word.
    #[test]
    fn a_sound_copy_beside_another_copy_ends_after_a_word() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        // Gives how long after the last word for the sound the interrupt is told. The words of the other copy come from the cartridge or the quick memory.
        let told = |from: u32| {
            let seen = std::sync::Arc::new(std::sync::Mutex::new((0, 0)));
            struct Told(Console, std::sync::Arc<std::sync::Mutex<(u64, u64)>>);
            impl Beside for Told {
                fn read(&self, m: &Gba, a: u32) -> Option<u32> { self.0.read(m, a) }
                fn written(&mut self, m: &mut Gba, a: u32, size: u32, v: u32) { self.0.written(m, a, size, v) }
                fn turn(&mut self, m: &mut Gba, halt: bool) {
                    self.0.turn(m, halt);
                    let mut seen = self.1.lock().unwrap();
                    if let Some(f) = self.0.feeds.first().filter(|f| f.words == 0) { seen.0 = f.at - 2; }
                    if seen.1 == 0 && self.0.told != u64::MAX { seen.1 = self.0.told - DELAY; }
                }
                fn begin(&mut self, m: &mut Gba) { self.0.begin(m) }
                fn interrupt(&mut self, _: &mut Gba) -> u16 { 0 }
                fn served(&mut self, _: &mut Gba, _: u16) {}
                fn save_in(&mut self, _: &[u8]) {}
                fn save_out(&mut self) -> Option<u32> { None }
            }
            let mut m = Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
            let mut c = Console::new(&[], 0, Box::new(|_, _| Some(0)));
            c.begin(&mut m);
            for (r, v) in [(0x208, 1), (0x200, 0x200), (0xC6, 0xF600)] { m.set_raw(IO + r, v); }
            m.clock.set(159 * LINE);
            c.turn(&mut m, false);
            let at = 159 * LINE + 100;
            c.feeds.push(Feed { fifo: 0, copy: 1, words: 4, at: at + 20 });
            c.copies[1] = Copy { on: true, from: 0x0300_0000, to: 0x0400_00A0 };
            m.next = at + 20;
            m.beside = Some(Box::new(Told(c, seen.clone())));
            m.arm7_step(0x0800_0200, true, 0x46C0, 0);
            m.clock.set(at);
            m.copy(&mut { from }, &mut 0x0200_0000, 64, 0);
            let seen = seen.lock().unwrap();
            let word = m.bus(from, 2, true) as u64 + m.bus(0x0200_0000, 2, true) as u64;
            (seen.1 - seen.0, word)
        };
        for from in [0x0800_0000, 0x0300_1000] { let (after, word) = told(from); assert_eq!(after, word, "{from:x}"); }
    }
}
