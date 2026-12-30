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
const DRAWN: u64 = 1006; // the part of a line in which it is drawn
const LINES: u64 = 228;
// The reference player skips the BIOS on scanline 126, 117 cycles before HBlank.
const START_CLOCK: u64 = 126 * LINE + DRAWN - 117;

/// The reference mixer runs at cycle zero and every 1,024 cycles, releasing
/// complete blocks of four stereo samples. The first picture is a partial frame.
pub fn samples_through(frame: u32) -> u64 {
    if frame == 0 { return 0; }
    let elapsed = (160 + (frame as u64 - 1) * LINES) * LINE - START_CLOCK;
    (elapsed / 1024 + 1) / 2 * 4
}
const IO: u32 = 0x0400_0000;

#[derive(Clone, Copy, Default)]
struct Timer { on: bool, from: u64, value: u32 } // `value` is what it had at the time `from`
#[derive(Clone, Copy, Default)]
struct Copy { on: bool, from: u32, to: u32 }

/// What the owner of the console sees after each picture. He gives the buttons for the next one (GBA bits, 1 is down), or None to stop.
pub type Each = Box<dyn FnMut(&mut Gba, &mut Seen) -> Option<u16> + Send>;
#[derive(Default)]
pub struct Seen {
    pub frame: u32,
    /// Has the program looked at the buttons since the last picture?
    pub asked: std::cell::Cell<bool>,
    pub save: Vec<u8>,
    pub saved: bool,
    samples: [Vec<i8>; 2],
}
impl Seen {
    /// 240 x 160, red in the low five bits.
    pub fn picture(&self) -> &'static [u16] { unsafe { &picture::FRAME[..picture::width() * 160] } }
    /// Add this many samples for the left and the right to `out`: what the last picture's time sounds like, 32768 in a second.
    pub fn sound(&mut self, count: usize, out: &mut Vec<i16>) {
        let n = self.samples[0].len().min(self.samples[1].len());
        unsafe { sound::play(&self.samples[0][..n], &self.samples[1][..n]); sound::samples(count, out); }
        self.samples.iter_mut().for_each(|s| { s.drain(..n); });
    }
}

struct Console {
    keys: u16,
    each: Each,
    seen: Seen,
    edge: u64, // when the line is drawn, or the next one starts
    line: u64,
    drawn: bool,
    raised: u16,
    serving: Vec<u16>,
    timers: [Timer; 4],
    copies: [Copy; 4],
    queue: [VecDeque<i8>; 2],
    now: [i8; 2],
    bits: VecDeque<u8>, // what the save chip answers
    backup_kind: backup::BackupKind,
    flash: Option<backup::Flash>,
    rtc: Option<rtc::Rtc>,
}
struct Quit;

/// Count complete words before shifting out this tick's byte. The trailing
/// one to three bytes of the open word live in the playback shifter.
fn fifo_tick(queue: &mut VecDeque<i8>) -> (i8, bool) {
    let refill = queue.len() / 4 < 4;
    (queue.pop_front().unwrap_or(0), refill)
}

#[cfg(test)]
#[test]
fn fifo_refill_is_requested_before_consuming_the_next_word() {
    let mut queue = VecDeque::new();
    let mut requests = vec![];
    for tick in 1..=51 {
        let (_, refill) = fifo_tick(&mut queue);
        if refill {
            requests.push(tick);
            queue.extend([1; 16]);
        }
    }
    assert_eq!(requests, [1, 3, 19, 35, 51]);
}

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
    let mut chip = vec![0xFF; 0x2000];
    let n = save.len().min(chip.len());
    chip[..n].copy_from_slice(&save[..n]);
    let console = Console {
        keys,
        each, seen: Seen { save: chip, ..Seen::default() }, edge: 0, line: 0, drawn: false, raised: 0, serving: Vec::new(), timers: Default::default(),
        copies: Default::default(), queue: Default::default(), now: [0; 2], bits: VecDeque::new(),
        backup_kind: backup::BackupKind::None, flash: None, rtc: None,
    };
    let end = m.play(start, Box::new(console));
    if !end.is::<Quit>() { resume_unwind(end); }
}

/// How many cycles one step of this timer takes. None: it counts how often the one before it is full.
fn step(m: &Gba, i: usize) -> Option<u64> {
    let how = m.raw(IO + 0x102 + i as u32 * 4);
    if how & 4 != 0 && i > 0 { None } else { Some([1, 64, 256, 1024][how as usize & 3]) }
}

impl Console {
    fn raise(&mut self, bit: usize) { self.raised |= 1 << bit; }
    fn waits(&self, m: &Gba) -> u16 { self.raised & m.raw(IO + 0x200) as u16 }

    fn full_at(&self, m: &Gba, i: usize) -> u64 {
        let t = self.timers[i];
        match step(m, i) { Some(s) if t.on => t.from + (0x1_0000 - t.value as u64) * s, _ => u64::MAX }
    }
    fn full(&mut self, m: &mut Gba, i: usize, at: u64) {
        let r = IO + 0x100 + i as u32 * 4;
        (self.timers[i].from, self.timers[i].value) = (at, m.raw(r));
        if m.raw(r + 2) & 0x40 != 0 { self.raise(3 + i); }
        if i < 2 { self.sample(m, i as u32); }
        if i < 3 && self.timers[i + 1].on && step(m, i + 1).is_none() {
            self.timers[i + 1].value += 1;
            if self.timers[i + 1].value > 0xFFFF { self.full(m, i + 1, at); }
        }
    }

    /// Timer 0 or 1 asks for the next sample.
    fn sample(&mut self, m: &mut Gba, timer: u32) {
        let how = m.raw(IO + 0x82);
        if m.raw(IO + 0x84) & 0x80 == 0 { return; }
        for c in 0..2 {
            if how >> (10 + c * 4) & 1 != timer { continue; }
            let (value, refill) = fifo_tick(&mut self.queue[c]);
            self.now[c] = value;
            if self.seen.samples[c].len() < 0x1000 { self.seen.samples[c].push(self.now[c]); }
            let copy = m.raw(IO + 0xC6 + c as u32 * 12);
            if !refill || !self.copies[c + 1].on || copy >> 12 & 3 != 3 { continue; }
            for _ in 0..4 {
                let v = m.u32(self.copies[c + 1].from);
                self.queue[c].extend(v.to_le_bytes().map(|b| b as i8));
                self.copies[c + 1].from += 4;
            }
            if copy & 0x4000 != 0 { self.raise(9 + c); }
        }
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
            if how & 0x4000 != 0 { self.raise(8 + c); }
        }
    }

    /// The line is drawn, or the next one starts.
    fn screen(&mut self, m: &mut Gba) {
        let how = m.raw(IO + 4);
        self.drawn = !self.drawn;
        if self.drawn {
            m.set_raw(IO + 4, how | 2);
            self.edge += LINE - DRAWN;
            if self.line < 160 {
                // The game runs between the lines here and may change the video memory at any time, so no line may be kept from the last picture.
                unsafe { picture::line(self.line as usize); picture::loose(); }
                self.copies(m, 2);
            }
            if how & 0x10 != 0 { self.raise(1); }
            return;
        }
        self.edge += DRAWN;
        self.line = (self.line + 1) % LINES;
        // Keep the backing register file in step with the live LCD. DMA
        // and snapshot readers also see these values without a CPU read.
        let equal = how >> 8 == self.line as u32;
        m.set_raw(IO + 6, self.line as u32);
        m.set_raw(IO + 4, (how & !7) | (160..227).contains(&self.line) as u32 | ((equal as u32) << 2));
        if how & 0x20 != 0 && equal { self.raise(2); }
        if self.line != 160 { return; }
        if how & 8 != 0 { self.raise(0); }
        self.copies(m, 1);
        self.seen.frame += 1;
        m.trace_frame = self.seen.frame + 1;
        let Some(keys) = (self.each)(m, &mut self.seen) else { resume_unwind(Box::new(Quit)) };
        self.keys = keys;
        self.seen.asked.set(false);
        m.set_raw(IO + 0x130, !keys as u32 & 0x3FF);
        unsafe { picture::next(); }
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
            MEMORY = [IO, 0x0500_0000, 0x0600_0000, 0x0700_0000].map(|a| m.from(a) as usize);
            sound::quiet();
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
                    self.seen.save.resize(0x1_0000, 0xFF);
                }
                _ => {}
            }
            self.rtc = rtc::detect(m.rom_bytes()).then(rtc::Rtc::new);
            m.clock.set(START_CLOCK);
            self.line = START_CLOCK / LINE;
            m.set_raw(IO + 6, self.line as u32);
            self.edge = self.line * LINE + DRAWN;
            // BIOS skip starts partway through the first display. Earlier rows
            // were drawn under forced blank. Render the live row at HBlank.
            unsafe {
                for y in 0..self.line as usize { picture::line(y); picture::loose(); }
            }
            m.set_raw(IO + 0x300, 1); // POSTFLG after the boot ROM
        }
        (self.raised, self.timers, self.copies, self.queue) = (0, Default::default(), Default::default(), Default::default());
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
                match step(m, i) { Some(s) if t.on => t.value + ((now - t.from) / s) as u32 & 0xFFFF, _ => t.value }
            }
            0x130 => { self.seen.asked.set(true); return None; }
            0x202 => self.raised as u32,
            _ => return None,
        })
    }

    fn written(&mut self, m: &mut Gba, a: u32, size: u32, v: u32) {
        let here = |r: u32| (a..a + size).contains(&(IO + r));
        for i in 0..size { match a + i - IO {
            r @ 0xA0..=0xA7 => self.queue[(r as usize - 0xA0) / 4].push_back((v >> (i * 8)) as i8),
            r @ (0x202 | 0x203) => self.raised &= !(((v >> (i * 8) & 0xFF) << (r - 0x202) * 8) as u16),
            _ => {}
        } }
        if here(0x83) {
            let how = m.raw(IO + 0x82);
            for c in 0..2 { if how >> (11 + c * 4) & 1 != 0 { self.queue[c].clear(); } }
            m.set_raw(IO + 0x82, how & 0x77FF);
        }
        for c in 0..4 {
            let r = 0xB0 + c as u32 * 12;
            if !here(r + 11) { continue; }
            let word = |x: u32| m.raw(IO + r + x) | m.raw(IO + r + x + 2) << 16;
            let on = word(8) >> 31 != 0;
            if on && !self.copies[c].on { self.copies[c] = Copy { on, from: word(0), to: word(4) }; }
            self.copies[c].on = on;
            if v >> 16 == 1 && size == 2 && v & 0x4000 != 0 { self.raise(8 + c); }  // a copy at once is over
        }
        for i in 0..4 {
            let r = 0x102 + i as u32 * 4;
            if !here(r) { continue; }
            let on = m.raw(IO + r) & 0x80 != 0;
            if on != self.timers[i].on {
                let value = if on { m.raw(IO + r - 2) } else { self.read(m, IO + r - 2).unwrap() };
                self.timers[i] = Timer { on, from: m.clock.get(), value };
                m.next = 0;
            }
        }
        // Nobody on the link cable: what is sent is gone at once.
        if here(0x128) { m.set_raw(IO + 0x128, m.raw(IO + 0x128) & !0x80); }
    }

    fn turn(&mut self, m: &mut Gba, halt: bool) {
        loop {
            let (at, what) = (0..4).map(|i| (self.full_at(m, i), i)).chain([(self.edge, 4)]).min().unwrap();
            m.next = at;
            if at > m.clock.get() {
                if !halt || self.waits(m) != 0 { return; }
                m.clock.set(at);
            }
            if what == 4 { self.screen(m) } else { self.full(m, what, at) }
        }
    }

    fn interrupt(&mut self, m: &mut Gba) -> u16 {
        let which = self.waits(m);
        // The program's function lets others in after it has noted its own one. Only the short ones of the screen are taken to do that.
        if m.raw(IO + 0x208) & 1 == 0 || self.serving.last().is_some_and(|s| s & which != 0 || s & !7 != 0) { return 0; }
        if which != 0 { self.serving.push(which); }
        which
    }
    fn served(&mut self, _: &mut Gba, _: u16) { self.serving.pop(); }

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
    fn save_out(&mut self) -> u32 { self.bits.pop_front().unwrap_or(1) as u32 }
    fn save_read(&self, a: u32) -> Option<u32> {
        self.flash.as_ref().map(|f| f.read(a) as u32 * 0x0101_0101)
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
            let off = (a & 0xFFFF) as usize;
            if off < self.seen.save.len() {
                self.seen.save[off] = v;
                self.seen.saved = true;
            }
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
