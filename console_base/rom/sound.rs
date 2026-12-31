// This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not
// distributed with this file, You can obtain one at http://mozilla.org/MPL/2.0/.
// The rules, with their order and their rounding, follow mGBA 0.10.5 (src/gb/audio.c, src/gba/audio.c), Copyright (c) 2013-2016 Jeffrey Pfau.
//! The sound of a console that runs a converted ROM, exact to the cycle: such a game writes to the sound registers whenever it likes, and its own timers feed the samples.
//! (A port from source has `console_base/gba/sound.rs`, which looks once per picture.)
//!
//! Two things happen by the clock: every 1,024 cycles a block of the mix is ready, and 512 times a second lengths, loudness and the sliding pitch go on.
//! `waiting` holds the mix as the console makes it, 32,768 pairs in a second. `heard` is that without the part that stands still.
use crate::gba::Gba;
use std::collections::VecDeque;

const IO: u32 = 0x0400_0000;
const BLOCK: i64 = 1024;
const BEAT: i64 = 32768;
const DUTY: [[i32; 8]; 4] = [[0, 0, 0, 0, 0, 0, 0, 1], [1, 0, 0, 0, 0, 0, 0, 1], [1, 0, 0, 0, 0, 1, 1, 1], [0, 1, 1, 1, 1, 1, 1, 0]];
/// The bits of each register that a program can read back.
const KEPT: [(u32, u32); 13] = [(0x60, 0x7F), (0x62, 0xFFC0), (0x64, 0x4000), (0x68, 0xFFC0), (0x6C, 0x4000), (0x70, 0xE0), (0x72, 0xE000), (0x74, 0x4000), (0x78, 0xFF00), (0x7C, 0x40FF), (0x80, 0xFF77), (0x82, 0x770F), (0x88, 0xC3FE)];

#[derive(Clone, Copy, Default, PartialEq)]
enum Moves { #[default] Yes, Stays, Silent }

/// The loudness of a channel, and how it changes.
#[derive(Clone, Copy, Default)]
struct Loud { first: i32, up: bool, every: i32, now: i32, left: i32, moves: Moves }
impl Loud {
    fn write(&mut self, v: u32) -> bool {
        (self.first, self.up, self.every) = (v as i32 >> 4 & 15, v & 8 != 0, v as i32 & 7);
        self.look();
        self.audible()
    }
    fn audible(&self) -> bool { self.first != 0 || self.up }
    fn look(&mut self) {
        if self.every == 0 { self.moves = if self.now != 0 { Moves::Stays } else { Moves::Silent }; }
        else if !self.up && self.now == 0 { self.moves = Moves::Silent; }
        else if self.up && self.now == 15 { self.moves = Moves::Stays; }
        else if self.moves != Moves::Yes { (self.left, self.moves) = (self.every, Moves::Yes); }
    }
    fn start(&mut self) -> bool {
        (self.now, self.left) = (self.first, self.every);
        self.look();
        self.audible()
    }
    /// True when the loudness has changed.
    fn beat(&mut self) -> bool {
        if self.moves != Moves::Yes { return false; }
        self.left -= 1;
        if self.left != 0 { return false; }
        self.now += if self.up { 1 } else { -1 };
        if self.now >= 15 { (self.now, self.moves) = (15, Moves::Stays); }
        else if self.now <= 0 { (self.now, self.moves) = (0, Moves::Silent); }
        else { self.left = self.every; }
        true
    }
}

/// How long a note lasts, if it ends by itself.
#[derive(Clone, Copy, Default)]
struct Length { left: u32, counts: bool }
impl Length {
    fn one_less(&mut self) -> bool { self.left -= 1; self.left == 0 }
    /// The last register of a channel was written. True: that ends the note.
    fn control(&mut self, counts: bool, beat: u32) -> bool {
        let begins = !self.counts && counts;
        self.counts = counts;
        begins && self.left != 0 && beat & 1 == 0 && self.one_less()
    }
    fn start(&mut self, whole: u32, beat: u32) {
        if self.left == 0 { self.left = whole - (self.counts && beat & 1 == 0) as u32; }
    }
    fn beat(&mut self) -> bool { self.left != 0 && self.counts && self.one_less() }
}

#[derive(Clone, Copy, Default)]
struct Tone { on: bool, freq: i32, duty: usize, place: usize, since: i64, out: i32, loud: Loud, length: Length }
impl Tone {
    fn shape(&mut self) { self.out = DUTY[self.duty][self.place] * self.loud.now; }
    fn run(&mut self, now: i64, always: bool) {
        if !always && (!self.on || self.loud.moves == Moves::Silent) { return; }
        let each = 16 * (2048 - self.freq) as i64;
        let steps = (now - self.since) / each;
        if now - self.since < each { return; }
        self.place = (self.place + steps as usize) & 7;
        self.since += steps * each;
        self.shape();
    }
}

#[derive(Clone, Copy)]
struct Sweep { by: u32, down: bool, every: u32, left: u32, on: bool, used: bool, freq: i32 }

/// The digits lie in a ring. The one that is heard was the first and is the last now.
#[derive(Clone, Copy)]
struct Wave { on: bool, power: bool, both: bool, bank: usize, loud: u32, freq: i32, next: i64, out: i32, length: Length, digits: [u8; 64] }
impl Wave {
    fn run(&mut self, now: i64) {
        if !self.on || now < self.next { return; }
        let each = 8 * (2048 - self.freq) as i64;
        let steps = (now - self.next) / each + 1;
        let part = if self.both { &mut self.digits[..] } else { &mut self.digits[self.bank * 32..][..32] };
        let turn = steps as usize % part.len();
        if turn != 0 {
            part.rotate_left(turn);
            self.out = part[part.len() - 1] as i32;
        }
        if self.loud > 3 { self.out *= 3; }
        self.out >>= [4, 0, 1, 2][self.loud.min(3) as usize];
        self.next += steps * each;
    }
    fn word(&self, at: usize) -> u32 { u32::from_le_bytes(std::array::from_fn(|i| self.digits[at * 8 + i * 2] << 4 | self.digits[at * 8 + i * 2 + 1])) }
}

#[derive(Clone, Copy, Default)]
struct Noise { on: bool, ratio: u32, shift: u32, short: bool, bits: u32, since: i64, out: i32, loud: Loud, length: Length }
impl Noise {
    fn run(&mut self, now: i64) {
        if !self.on { return; }
        let each = ((if self.ratio != 0 { 2 * self.ratio as i64 } else { 1 }) << self.shift) * 32;
        while now - self.since >= each {
            let bit = self.bits & 1;
            self.bits = self.bits >> 1 ^ bit * if self.short { 0x60 } else { 0x6000 };
            self.out = bit as i32 * self.loud.now;
            self.since += each;
        }
    }
}

/// One of the two channels that play samples: up to eight words wait, and the one that is open gives a byte each time.
#[derive(Clone, Copy)]
struct Fifo { words: [u32; 8], to: usize, from: usize, open: u32, left: u32, held: [i8; 8], copy: usize }
impl Fifo {
    /// Gives what the register shows afterwards.
    fn push(&mut self, v: u32) -> u32 {
        self.words[self.to] = v;
        self.to = (self.to + 1) & 7;
        self.words[self.to]
    }
    fn count(&self) -> usize { (self.to + 8 - self.from) & 7 }
}

pub struct Sound {
    pub(super) block: i64, // when the next one is ready
    pub(super) beat_at: i64,
    done: i64, // the start of the block that is being made
    index: usize,
    made: [[i32; 2]; 8],
    enabled: bool,
    beat: u32,
    tones: [Tone; 2],
    sweep: Sweep,
    wave: Wave,
    noise: Noise,
    fifos: [Fifo; 2],
    sides: u32, // the registers 0x80, 0x82 and 0x88 as the mix knows them
    how: u32,
    bias: u32,
    pub waiting: VecDeque<[i16; 2]>,
    last: [i16; 2],
    middle: [f32; 2],
}

impl Default for Sound { fn default() -> Sound { Sound::new(0) } }
impl Sound {
    /// `zero`: the clock when the program starts.
    pub fn new(zero: u64) -> Sound {
        let zero = zero as i64;
        let tone = Tone { since: zero, loud: Loud { moves: Moves::Silent, ..Default::default() }, ..Default::default() };
        let fifo = Fifo { words: [0; 8], to: 0, from: 0, open: 0, left: 0, held: [0; 8], copy: 1 };
        Sound {
            block: zero, beat_at: zero, done: zero, index: 0, made: [[0; 2]; 8], enabled: false, beat: 0, tones: [tone; 2],
            sweep: Sweep { by: 0, down: false, every: 8, left: 0, on: false, used: false, freq: 0 },
            wave: Wave { on: false, power: false, both: false, bank: 0, loud: 0, freq: 0, next: zero, out: 0, length: Length::default(), digits: [0; 64] },
            noise: Noise { loud: tone.loud, since: zero, ..Default::default() },
            fifos: [fifo, Fifo { copy: 2, ..fifo }], sides: 0, how: 0, bias: 0x200,
            // What the app asks for and what the clock gives differ by a few now and then.
            waiting: VecDeque::new(), last: [0; 2], middle: [0.0; 2],
        }
    }

    /// The program starts again. The clock goes on, and so does what is still to be heard.
    pub fn restart(&mut self) {
        let old = std::mem::replace(self, Sound::new(self.block as u64));
        (self.beat_at, self.waiting, self.last, self.middle) = (old.beat_at, old.waiting, old.last, old.middle);
    }

    /// When something happens here next.
    pub fn next(&self) -> u64 { self.block.min(self.beat_at) as u64 }

    /// Do that. `m.clock` can be a little later: the processor has finished its instruction. The next time comes `later` than usual.
    pub fn turn(&mut self, m: &mut Gba, later: u64) {
        let now = m.clock.get() as i64;
        if self.beat_at <= self.block {
            self.beat_at += BEAT + later as i64;
            self.mix(now);
            self.goes_on(now);
            self.show(m);
        } else {
            let at = self.block;
            self.mix(at);
            self.block += BLOCK + later as i64;
            let fine = self.fine();
            for f in &mut self.fifos { f.held = [f.held[(2 << fine) - 1]; 8]; }
            for pair in self.made[..2 << fine].chunks(1 << fine) {
                self.waiting.push_back(std::array::from_fn(|side| (pair.iter().map(|p| p[side]).sum::<i32>() >> fine) as i16));
            }
            if self.waiting.len() > 0x1000 { self.waiting.drain(..0x800); } // nobody listens
        }
    }

    /// The mix can be made once, twice, four or eight times as often: 0 to 3.
    fn fine(&self) -> u32 { self.bias >> 14 & 3 }

    fn run(&mut self, now: i64) {
        if !self.enabled { return; }
        self.tones.iter_mut().for_each(|t| t.run(now, false));
        self.wave.run(now);
    }

    /// Everything that is complete at this time.
    fn mix(&mut self, now: i64) {
        let (each, count) = (512 >> self.fine(), 2 << self.fine());
        while self.index < count && now - self.done - self.index as i64 * each >= each {
            let at = self.done + self.index as i64 * each;
            self.run(at);
            if self.enabled { self.noise.run(at); }
            let heard = [self.tones[0].out, self.tones[1].out, self.wave.out, self.noise.out];
            let middle = (self.bias & 0x3FF) as i32;
            // Left, then right.
            self.made[self.index] = std::array::from_fn(|side| {
                let (to, loud) = (self.sides >> (12 - side * 4), 1 + (self.sides >> (4 - side * 4) & 7) as i32);
                let old: i32 = heard.iter().enumerate().map(|(i, v)| if to >> i & 1 != 0 { *v } else { 0 }).sum();
                let mut sum = old * 8 * loud >> (4 - (self.how & 3));
                for (i, f) in self.fifos.iter().enumerate() {
                    if self.how >> (9 - side + i * 4) & 1 != 0 { sum += (f.held[self.index] as i32) << 2 >> (self.how >> (2 + i) & 1 ^ 1); }
                }
                ((sum + middle).clamp(0, 0x3FF) - middle) * 48
            });
            self.index += 1;
        }
        if self.index >= count { (self.done, self.index) = (self.done + BLOCK, 0); }
    }

    /// 512 times a second.
    fn goes_on(&mut self, now: i64) {
        if !self.enabled { return; }
        self.run(now);
        self.beat = (self.beat + 1) & 7;
        if self.beat & 3 == 2 && self.sweep.on {
            self.sweep.left = self.sweep.left.wrapping_sub(1);
            if self.sweep.left == 0 && !self.slide(false) { self.tones[0].on = false; }
        }
        if self.beat & 1 == 0 {
            for t in &mut self.tones { if t.length.beat() { t.on = false; } }
            if self.wave.length.beat() { self.wave.on = false; }
            if self.noise.length.beat() { self.noise.on = false; }
        }
        if self.beat == 7 {
            for t in &mut self.tones { if t.on && t.loud.beat() { t.shape(); } }
            let n = &mut self.noise;
            if n.on && n.loud.beat() { n.out = (n.out > 0) as i32 * n.loud.now; }
        }
    }

    /// The next pitch of the sliding tone. False: too high, the tone ends.
    fn slide(&mut self, first: bool) -> bool {
        let s = &mut self.sweep;
        if first || s.every != 8 {
            let by = s.freq >> s.by;
            let freq = if s.down { s.freq - by } else { s.freq + by };
            if freq >= 2048 { return false; }
            if !first && (if s.down { freq >= 0 } else { s.by != 0 }) {
                (self.tones[0].freq, s.freq) = (freq, freq);
                if !s.down && !self.slide(true) { return false; }
            }
            self.sweep.used = true;
        }
        self.sweep.left = self.sweep.every;
        true
    }

    /// The bits that say which channels play.
    fn show(&self, m: &mut Gba) {
        let on = [self.tones[0].on, self.tones[1].on, self.wave.on, self.noise.on];
        m.set_raw(IO + 0x84, (self.enabled as u32) << 7 | on.iter().enumerate().map(|(i, o)| (*o as u32) << i).sum::<u32>());
    }

    /// The program has written to 0x60 up to 0xA7. The memory has it already.
    pub fn written(&mut self, m: &mut Gba, at: u32, size: u32, v: u32, now: u64) {
        let now = now as i64;
        for i in 0..size {
            let (r, b) = (at + i, v >> (i * 8) & 0xFF);
            if (0x60..0x82).contains(&r) {
                if self.enabled { self.register(r, b, now); } else { m.set_raw(IO + (r & !1), 0); }
            } else if r == 0x84 {
                self.mix(now);
                let on = b & 0x80 != 0;
                if on && !self.enabled { self.beat = 7; }
                self.enabled = on;
                if !on {
                    // Everything goes to zero, and the notes end.
                    for r in (0x60..0x82).filter(|r| *r != 0x70) { self.register(r, 0, now); }
                    self.register(0x70, 0, now);
                    self.wave.out = 0;
                    for r in (0x60..0x82).step_by(2) { m.set_raw(IO + r, 0); }
                    self.how &= 0xFF00;
                    m.set_raw(IO + 0x82, self.how);
                }
            }
        }
        let touched = |r: u32| at < r + 2 && at + size > r;
        if touched(0x82) {
            let how = m.raw(IO + 0x82);
            for (i, f) in self.fifos.iter_mut().enumerate() { if how >> (11 + i * 4) & 1 != 0 { (f.to, f.from) = (0, 0); } }
            self.how = how & 0x770F;
        }
        if touched(0x88) {
            self.mix(now);
            let was = self.fine();
            self.bias = m.raw(IO + 0x88) & 0xC3FE;
            if self.fine() != was {
                let index = (now - self.done) >> (9 - self.fine());
                self.index = if (0..16).contains(&index) { index as usize } else { 0 };
            }
        }
        for word in 0..4 {
            if !(touched(0x90 + word * 4) || touched(0x92 + word * 4)) { continue; }
            if self.enabled { self.wave.run(now); }
            let a = IO + 0x90 + word * 4;
            let digits = (m.raw(a) | m.raw(a + 2) << 16).to_le_bytes();
            let to = (self.open_bank() * 4 + word as usize) * 8;
            for (i, b) in digits.into_iter().enumerate() { (self.wave.digits[to + i * 2], self.wave.digits[to + i * 2 + 1]) = (b >> 4, b & 15); }
        }
        for i in 0..2 {
            let a = 0xA0 + i as u32 * 4;
            if touched(a) || touched(a + 2) { let v = m.raw(IO + a) | m.raw(IO + a + 2) << 16; self.push(m, i, v); }
        }
        for (r, mask) in KEPT { if touched(r) { m.set_raw(IO + r, m.raw(IO + r) & mask); } }
        if at < 0x86 { self.show(m); }
    }

    /// The half of the wave memory that a program sees: the one that is not played.
    fn open_bank(&self) -> usize { if self.enabled { 1 - self.wave.bank } else { 1 } }
    /// 16 bits of the wave memory as they are now: the digits move on while they are played.
    pub fn wave(&self, r: u32, now: u64) -> u32 {
        let mut w = self.wave;
        if self.enabled { w.run(now as i64); }
        w.word(self.open_bank() * 4 + (r as usize - 0x90) / 4) >> (r & 2) * 8 & 0xFFFF
    }

    fn register(&mut self, r: u32, v: u32, now: i64) {
        self.mix(now);
        let (on, beat) = (self.enabled, self.beat);
        match r {
            0x60..=0x65 => if on { self.tones[0].run(now, true) },
            0x68..=0x6D => if on { self.tones[1].run(now, true) },
            0x70..=0x75 => if on { self.wave.run(now) },
            0x78..=0x7D => if on { self.noise.run(now) },
            0x80 | 0x81 => if on { self.run(now); self.noise.run(now); },
            _ => {}
        }
        match r {
            0x60 => {
                let s = &mut self.sweep;
                let was = s.down;
                (s.by, s.down, s.every) = (v & 7, v & 8 != 0, v >> 4 & 7);
                if s.used && was && !s.down { self.tones[0].on = false; }
                s.used = false;
                if s.every == 0 { s.every = 8; }
            }
            0x62 | 0x68 => { let t = &mut self.tones[(r == 0x68) as usize]; t.duty = v as usize >> 6; t.length.left = 64 - (v & 63); }
            0x63 | 0x69 => { let t = &mut self.tones[(r == 0x69) as usize]; if !t.loud.write(v) { t.on = false; } }
            0x64 | 0x6C => { let t = &mut self.tones[(r == 0x6C) as usize]; t.freq = t.freq & 0x700 | v as i32; }
            0x65 | 0x6D => {
                let which = (r == 0x6D) as usize;
                let t = &mut self.tones[which];
                t.freq = t.freq & 0xFF | (v as i32 & 7) << 8;
                if t.length.control(v & 0x40 != 0, beat) { t.on = false; }
                if v & 0x80 != 0 {
                    t.on = t.loud.start();
                    if which == 0 {
                        let s = &mut self.sweep;
                        (s.freq, s.left, s.on, s.used) = (t.freq, s.every, s.every != 8 || s.by != 0, false);
                        if t.on && s.by != 0 { let goes = self.slide(true); self.tones[0].on = goes; }
                    }
                    let t = &mut self.tones[which];
                    t.length.start(64, beat);
                    t.shape();
                }
            }
            0x70 => { let w = &mut self.wave; (w.both, w.bank, w.power) = (v & 0x20 != 0, v as usize >> 6 & 1, v & 0x80 != 0); if !w.power { w.on = false; } }
            0x72 => self.wave.length.left = 256 - v,
            0x73 => self.wave.loud = v >> 5,
            0x74 => self.wave.freq = self.wave.freq & 0x700 | v as i32,
            0x75 => {
                let w = &mut self.wave;
                w.freq = w.freq & 0xFF | (v as i32 & 7) << 8;
                if w.length.control(v & 0x40 != 0, beat) { w.on = false; }
                if v & 0x80 != 0 { w.on = w.power; w.length.start(256, beat); }
                if w.on { w.next = now + (6 + 2 * (2048 - w.freq) as i64) * 4; }
            }
            0x78 => self.noise.length.left = 64 - (v & 63),
            0x79 => if !self.noise.loud.write(v) { self.noise.on = false },
            0x7C => (self.noise.ratio, self.noise.short, self.noise.shift) = (v & 7, v & 8 != 0, v >> 4),
            0x7D => {
                let n = &mut self.noise;
                if n.length.control(v & 0x40 != 0, beat) { n.on = false; }
                if v & 0x80 != 0 {
                    n.on = n.loud.start();
                    n.bits = if n.short { 0x7F } else { 0x7FFF };
                    n.length.start(64, beat);
                    if n.on { n.since = now; }
                }
            }
            0x80 => self.sides = self.sides & 0xFF00 | v,
            0x81 => self.sides = self.sides & 0xFF | v << 8,
            _ => {}
        }
    }

    // ---- The samples

    /// This copying channel feeds the FIFO at this address from now on.
    pub fn feeds(&mut self, copy: usize, to: u32) {
        match to { 0x0400_00A0 => self.fifos[0].copy = copy, 0x0400_00A4 => self.fifos[1].copy = copy, _ => {} }
    }
    pub fn push(&mut self, m: &mut Gba, which: usize, v: u32) {
        let shown = self.fifos[which].push(v);
        let a = IO + 0xA0 + which as u32 * 4;
        m.set_raw(a, shown);
        m.set_raw(a + 2, shown >> 16);
    }
    /// Timer 0 or 1 is full: the next sample. Gives the copying channels that have to bring more, for each FIFO.
    pub fn sample(&mut self, timer: u32, now: u64) -> [Option<usize>; 2] {
        let mut wants = [None; 2];
        if !self.enabled { return wants; }
        let (fine, how) = (self.fine(), self.how);
        let bits = 9 - fine;
        // The places of this block that are still to be made.
        let rest = ((self.block - now as i64 - 1 + (1 << bits)) >> bits).clamp(0, 2 << fine) as usize;
        for (i, f) in self.fifos.iter_mut().enumerate() {
            if how >> (8 + i * 4) & 3 == 0 || how >> (10 + i * 4) & 1 != timer { continue; }
            let count = f.count();
            if count < 4 { wants[i] = Some(f.copy); }
            if f.left == 0 && count != 0 {
                (f.open, f.left) = (f.words[f.from], 4);
                f.from = (f.from + 1) & 7;
            }
            let all = 2 << fine;
            f.held[all - rest..all].fill(f.open as i8);
            if f.left != 0 { f.open >>= 8; f.left -= 1; }
        }
        wants
    }

    // ---- For the loudspeaker

    /// The next `count` pairs, exactly as the console mixes them.
    pub fn raw(&mut self, count: usize, out: &mut Vec<i16>) {
        for _ in 0..count { if let Some(v) = self.waiting.pop_front() { self.last = v; } out.extend(self.last); }
    }
    /// The same without what stands still: that would push the loudspeaker to one side, and click when it stops.
    pub fn heard(&mut self, count: usize, out: &mut Vec<i16>) {
        let from = out.len();
        self.raw(count, out);
        for pair in out[from..].chunks_exact_mut(2) {
            for (v, middle) in pair.iter_mut().zip(&mut self.middle) {
                *middle += (*v as f32 - *middle) / 512.0;
                *v = (*v as f32 - *middle) as i16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(s: &mut Sound, m: &mut Gba, r: u32, v: u32, now: u64) { m.set_raw(IO + r, v); s.written(m, r, 2, v, now); }
    fn on() -> (Gba, Sound) {
        let (mut m, mut s) = (Gba::new(vec![0; 0x400], 0x0800_0000, |_| None), Sound::new(0));
        write(&mut s, &mut m, 0x84, 0x80, 0);
        write(&mut s, &mut m, 0x88, 0x200, 0);
        (m, s)
    }
    fn until(s: &mut Sound, m: &mut Gba, end: u64) { while s.next() <= end { m.clock.set(s.next()); s.turn(m, 0); } }

    #[test]
    fn a_second_has_32768_pairs() {
        let (mut m, mut s) = on();
        until(&mut s, &mut m, 1 << 20);
        assert_eq!(s.waiting.len(), 2048 + 2);
        assert!(s.waiting.iter().all(|p| *p == [0, 0]));
    }

    #[test]
    fn a_sample_is_heard_from_its_cycle_on() {
        let (mut m, mut s) = on();
        // The first channel at full loudness to the left only, with timer 0.
        write(&mut s, &mut m, 0x82, 0x0204, 0);
        s.push(&mut m, 0, 0x0000_F010);
        until(&mut s, &mut m, 0);
        s.waiting.clear();
        // A block is two pairs of 512 cycles. The number comes in the second one.
        assert_eq!(s.sample(0, 600), [Some(1), None]);
        until(&mut s, &mut m, 1024);
        assert_eq!(s.waiting, [[0, 0], [0x10 * 4 * 48, 0]]);
        // The other timer does not move it. The own one goes on to the next byte.
        assert_eq!(s.sample(1, 1030), [None, None]);
        s.sample(0, 1030);
        s.waiting.clear();
        until(&mut s, &mut m, 2048);
        assert_eq!(s.waiting, [[-0x10 * 4 * 48, 0]; 2]);
    }

    #[test]
    fn a_note_ends_by_itself() {
        let (mut m, mut s) = on();
        write(&mut s, &mut m, 0x80, 0x1177, 0);
        write(&mut s, &mut m, 0x82, 2, 0);
        write(&mut s, &mut m, 0x68, 0xF000 | 0x80 | 62, 0); // two steps of 256 in a second are left
        write(&mut s, &mut m, 0x6C, 0xC000 | 1024, 0);
        assert_eq!(m.raw(IO + 0x84), 0x82);
        until(&mut s, &mut m, 32768 - 1);
        assert_eq!(m.raw(IO + 0x84), 0x82);
        until(&mut s, &mut m, 4 * 32768);
        assert_eq!(m.raw(IO + 0x84), 0x80);
    }

    /// The places for left and right were written: the channels go on until then, and what is made of the time before has their new values.
    /// mGBA does so, and one sample of Metroid Fusion was too loud without it.
    #[test]
    fn the_channels_go_on_when_their_places_are_written() {
        let pair = |r: u32| {
            let (mut m, mut s) = on();
            write(&mut s, &mut m, 0x80, 0x1177, 0);
            write(&mut s, &mut m, 0x82, 2, 0);
            write(&mut s, &mut m, 0x68, 0xF080, 0);
            write(&mut s, &mut m, 0x6C, 0x8000 | (2048 - 19), 0); // the first step comes after 304 cycles, the next ones as well
            until(&mut s, &mut m, 1024);
            s.waiting.clear();
            let steps = s.tones[1].place;
            write(&mut s, &mut m, r, 0x1177, 1024 + 500);
            s.tones[1].place != steps
        };
        assert!(pair(0x80));
        assert!(!pair(0x86), "no register of the sound");
    }
}
