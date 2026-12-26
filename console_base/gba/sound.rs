//! The GBA's sound: the four channels it has from the Game Boy, and the two that play samples. `Console::sound` makes what has to be heard since the last picture.
//!
//! The Game Boy channels are read from the registers (0x60 to 0x9F) once per picture, which is as often as Nintendo's music player writes them. A note starts when
//! the game sets the highest bit of a channel's last register; that bit and the lengths are taken out again here, so that the same note is not started twice.
//! The samples come from `play`: one block for each picture. `Voice::mix` is the inner part of Nintendo's music player (m4a, also called Sappy or MP2K),
//! which nearly every GBA game has in assembly. It gives the same bytes as the original.
//!
//! Everything is counted in cycles of the GBA's clock: a picture has 280896, and a sample for the loudspeaker (32768 in a second) exactly 512.
//! Not here: the second half of the wave memory (64 digits), and games that feed the sample channels themselves, without `play`.
use super::{io, MEMORY};
use std::collections::VecDeque;

const PICTURE: usize = 280_896;
const EACH: u32 = 512;

// ---- The Game Boy's channels

#[derive(Clone, Copy)]
struct Channel { on: bool, wait: u32, place: usize, length: u32, loud: i32, step: u32, freq: u32, noise: u32, sweep: u32 }
const OFF: Channel = Channel { on: false, wait: 0, place: 0, length: 0, loud: 0, step: 0, freq: 0, noise: 0x7FFF, sweep: 0 };
const DUTY: [[i32; 8]; 4] = [[0, 0, 0, 0, 0, 0, 0, 1], [1, 0, 0, 0, 0, 0, 0, 1], [1, 0, 0, 0, 0, 1, 1, 1], [0, 1, 1, 1, 1, 1, 1, 0]];

struct Sound { owed: usize, channels: [Channel; 4], tick: u32, beat: u32, blocks: VecDeque<(i8, i8)>, now: (i8, i8), wait: u32, each: u32, middle: [f32; 2] }
/// While the player has the game run faster: frames without sound. The music player does not go on in them, so music and sounds keep their pace.
pub static mut SKIP: bool = false;
/// The game's music player, once it has run: it makes the music for one picture. With it the sound can be made apart from the pictures, see `apart`.
pub static mut PLAYER: Option<unsafe fn()> = None;
/// The app sets this before each frame while the sound is made apart: so many pictures' worth of music was made since the last one.
pub static mut PASSED: u32 = 0;
/// `PASSED` since the last look at it by the app.
pub static mut MADE: u32 = 0;
/// For the game's own counters of how long a piece of music takes: how far to count in this frame. With the sound in step with the pictures 1, and 0 in a frame that nobody hears.
pub fn passed() -> u16 { unsafe { if SKIP { PASSED.min(999) as u16 } else { 1 } } }
/// Voices that are too loud together stop at the loudest value. Off: they come out at the other end as on the GBA, which crackles.
pub static mut LIMIT: bool = false;
/// So many samples were too loud.
pub static mut LOUD: u64 = 0;
/// For looking for faults: how often samples were missing, and how often there were too many.
pub static mut FAULTS: [u32; 2] = [0; 2];
/// For comparing with an emulator: only these channels are heard. 1 and 2 tones, 4 wave, 8 noise, 16 samples.
pub static mut HEAR: u8 = 31;
static mut SOUND: Sound = Sound { owed: 0, channels: [OFF; 4], tick: 0, beat: 0, blocks: VecDeque::new(), now: (0, 0), wait: 0, each: 1254, middle: [0.0; 2] };

#[inline(always)] unsafe fn reg(at: usize) -> *mut u8 { (io(0) as *mut u8).add(at) }
/// Where each channel has its length, its loudness, and the lower and upper half of its pitch.
const AT: [[usize; 4]; 4] = [[0x62, 0x63, 0x64, 0x65], [0x68, 0x69, 0x6C, 0x6D], [0x72, 0x73, 0x74, 0x75], [0x78, 0x79, 0x7C, 0x7D]];

/// When the game starts again.
pub(super) unsafe fn quiet() { SOUND.channels = [OFF; 4]; SOUND.blocks.clear(); SOUND.now = (0, 0); }

/// For a saved state: what the channels are doing. What is still to be heard is not kept.
type Kept = ([Channel; 4], u32, u32, (i8, i8), u32, u32, [f32; 2]);
pub unsafe fn keep() -> Vec<u8> {
    let s = &*core::ptr::addr_of!(SOUND);
    // All zeros first, so that the room between the parts is always the same.
    let mut k = core::mem::MaybeUninit::<Kept>::zeroed();
    let p = k.as_mut_ptr();
    ((*p).0, (*p).1, (*p).2, (*p).3, (*p).4, (*p).5, (*p).6) = (s.channels, s.tick, s.beat, s.now, s.wait, s.each, s.middle);
    std::slice::from_raw_parts(p.cast::<u8>(), size_of::<Kept>()).to_vec()
}
/// Only with what `keep` gave in the same build.
pub unsafe fn back(kept: &[u8]) {
    if kept.len() != size_of::<Kept>() { return; }
    let k = (kept.as_ptr() as *const Kept).read_unaligned();
    let s = &mut *core::ptr::addr_of_mut!(SOUND);
    (s.channels, s.tick, s.beat, s.now, s.wait, s.each, s.middle) = k;
    s.blocks.clear();
}

/// A block of samples for the time until the next picture, from the game's own mixer. On the GBA they lie in memory and the hardware fetches them.
pub unsafe fn play(right: &[i8], left: &[i8]) {
    if MEMORY[0] == 0 || right.is_empty() { return; }
    let s = &mut *core::ptr::addr_of_mut!(SOUND);
    if s.blocks.len() > right.len() * 3 { s.blocks.clear(); FAULTS[1] += 1; }  // nobody listens
    s.each = (PICTURE / right.len()).max(1) as u32;
    s.blocks.extend(right.iter().copied().zip(left.iter().copied()));
}

/// The next picture's worth of sound, without the game's frame: the music goes on by the clock of whoever calls this, however fast or slowly the pictures come.
/// Only while the game's thread waits, and with `SKIP` on in its frames.
pub(super) unsafe fn apart(out: &mut Vec<i16>) {
    if let Some(play) = PLAYER { let was = SKIP; SKIP = false; play(); SKIP = was; }
    MADE += 1;
    let s = &mut *core::ptr::addr_of_mut!(SOUND);
    s.owed += PICTURE;
    let count = s.owed / EACH as usize;
    s.owed %= EACH as usize;
    samples(count, out);
}

/// Adds up the voices with room to spare. The game's block holds 8 bits.
pub struct Sum { right: [i16; 0x630], left: [i16; 0x630] }
impl Sum {
    /// Takes over what the block holds, the echo, and leaves it empty for the first voice.
    pub fn new(right: &mut [i8], left: &mut [i8]) -> Self {
        let mut s = Self { right: [0; 0x630], left: [0; 0x630] };
        s.add(right, left);
        s
    }
    pub fn add(&mut self, right: &mut [i8], left: &mut [i8]) {
        for (all, one) in [(&mut self.right, right), (&mut self.left, left)] { for (a, b) in all.iter_mut().zip(one) { *a += *b as i16; *b = 0; } }
    }
    pub fn finish(&self, right: &mut [i8], left: &mut [i8]) {
        for (all, one) in [(&self.right, right), (&self.left, left)] { for (a, b) in all.iter().zip(one) {
            let most = (*a).clamp(-128, 127);
            // SAFETY: only the thread that makes the sound comes here.
            unsafe { if most != *a { LOUD += 1; } *b = if LIMIT { most } else { *a } as i8; }
        } }
    }
}

impl Sound {
    /// What the game has written since the last picture.
    unsafe fn look(&mut self) {
        for (i, c) in self.channels.iter_mut().enumerate() {
            let [length, loud, low, high] = AT[i];
            let whole = if i == 2 { 256 } else { 64 };
            let written = *reg(length) as u32 & (whole - 1);
            if written != 0 { c.length = whole - written; *reg(length) &= !(whole - 1) as u8; }
            c.freq = *reg(low) as u32 | (*reg(high) as u32 & 7) << 8;
            if if i == 2 { *reg(0x70) & 0x80 == 0 } else { *reg(loud) & 0xF8 == 0 } { c.on = false; }
            if *reg(high) & 0x80 == 0 { continue; }
            *reg(high) &= 0x7F;
            c.on = if i == 2 { *reg(0x70) & 0x80 != 0 } else { *reg(loud) & 0xF8 != 0 };
            if c.length == 0 { c.length = whole; }
            (c.loud, c.step) = (*reg(loud) as i32 >> 4, *reg(loud) as u32 & 7);
            match i {
                0 => { c.sweep = *reg(0x60) as u32 >> 4 & 7; if *reg(0x60) & 7 != 0 && swept(c.freq).is_none() { c.on = false; } }
                2 => (c.place, c.wait) = (0, 0),
                3 => (c.noise, c.wait) = (if *reg(0x7C) & 8 != 0 { 0x7F } else { 0x7FFF }, 0),
                _ => {}
            }
        }
    }

    /// 512 times a second: lengths, loudness and the sliding pitch go on.
    unsafe fn beat(&mut self) {
        self.beat = (self.beat + 1) & 7;
        for (i, c) in self.channels.iter_mut().enumerate() {
            if !c.on { continue; }
            if self.beat & 1 == 0 && *reg(AT[i][3]) & 0x40 != 0 { c.length -= 1; if c.length == 0 { c.on = false; } }
            if i == 0 && self.beat & 3 == 2 && c.sweep != 0 {
                c.sweep -= 1;
                if c.sweep == 0 {
                    c.sweep = *reg(0x60) as u32 >> 4 & 7;
                    match swept(c.freq) {
                        None => c.on = false,
                        // Into the registers as on the GBA, where the channel has no other place for it.
                        Some(f) => { c.freq = f; *reg(0x64) = f as u8; *reg(0x65) = *reg(0x65) & !7 | (f >> 8) as u8; if swept(f).is_none() { c.on = false; } }
                    }
                }
            }
            if i != 2 && self.beat == 7 && c.step != 0 {
                c.step -= 1;
                if c.step == 0 {
                    let how = *reg(AT[i][1]) as u32;
                    c.loud = (c.loud + if how & 8 != 0 { 1 } else { -1 }).clamp(0, 15);
                    if c.loud > 0 && c.loud < 15 { c.step = how & 7; }
                }
            }
        }
    }

    /// One sample for the loudspeaker: left and right.
    unsafe fn next(&mut self) -> [i16; 2] {
        if self.tick == 0 { self.beat(); }
        self.tick = (self.tick + 1) & 63;
        let (small, to, how) = (*io(0x80) as u32, *io(0x80) as u32 >> 8, *io(0x82) as u32);
        let mut sides = [0i32; 2];
        for (i, c) in self.channels.iter_mut().enumerate() {
            if !c.on { continue; }
            let heard = c.over(i);
            if HEAR >> i & 1 == 0 { continue; }
            for (side, sum) in sides.iter_mut().enumerate() { if to >> (4 - side * 4 + i) & 1 != 0 { *sum += heard; } }
        }
        sides[0] = sides[0] * 8 * (1 + (small >> 4 & 7) as i32) >> 4 - (how & 3);
        sides[1] = sides[1] * 8 * (1 + (small & 7) as i32) >> 4 - (how & 3);
        let (mut rest, mut a, mut b) = (EACH, 0, 0);
        while rest > 0 {
            if self.wait == 0 { self.wait = self.each; if let Some(new) = self.blocks.pop_front() { self.now = new; } else { FAULTS[0] += 1; } }
            let n = rest.min(self.wait);
            (a, b) = (a + self.now.0 as i32 * n as i32, b + self.now.1 as i32 * n as i32);
            (rest, self.wait) = (rest - n, self.wait - n);
        }
        if HEAR & 16 == 0 { (a, b) = (0, 0); }
        a = a * 2 << (how >> 2 & 1);
        b = b * 2 << (how >> 3 & 1);
        for side in 0..2 {
            if how >> (9 - side) & 1 != 0 { sides[side] += a; }
            if how >> (13 - side) & 1 != 0 { sides[side] += b; }
        }
        let on = *io(0x84) & 0x80 != 0;
        core::array::from_fn(|side| {
            let new = if on { (sides[side] as f32 / EACH as f32).clamp(-512.0, 511.0) * 48.0 } else { 0.0 };
            // A channel that stands still must not push the loudspeaker to one side: it would click when it stops.
            self.middle[side] += (new - self.middle[side]) / 512.0;
            (new - self.middle[side]) as i16
        })
    }
}

/// The next pitch when it slides, or nothing when it gets too high.
unsafe fn swept(freq: u32) -> Option<u32> {
    let how = *reg(0x60) as u32;
    let by = freq >> (how & 7);
    if how & 8 != 0 { Some(freq - by) } else { Some(freq + by).filter(|f| *f < 2048).map(|f| if how & 7 == 0 { freq } else { f }) }
}

impl Channel {
    /// The loudness over the time of one sample, 0 to 15 for each cycle. The hardware looks at a channel only 32768 to 262144 times a second (the game chooses) and
    /// leaves out what happens in between. That is heard: fast noise is louder than its average.
    unsafe fn over(&mut self, which: usize) -> i32 {
        let looks = 1 << (*reg(0x89) >> 6);
        let each = match which {
            0 | 1 => 16 * (2048 - self.freq),
            2 => 8 * (2048 - self.freq),
            _ => { let r = *reg(0x7C) as u32; (if r & 7 == 0 { 32 } else { 64 * (r & 7) }) << (r >> 4) }
        };
        let mut sum = 0;
        for _ in 0..looks {
            let mut rest = EACH / looks;
            while self.wait <= rest {
                rest -= self.wait;
                self.wait = each;
                if which == 3 {
                    let bit = self.noise & 1;
                    self.noise >>= 1;
                    if bit != 0 { self.noise ^= if *reg(0x7C) & 8 != 0 { 0x60 } else { 0x6000 }; }
                    self.place = bit as usize;
                } else { self.place = (self.place + 1) & 31; }
            }
            self.wait -= rest;
            sum += match which {
                0 | 1 => DUTY[(*reg(AT[which][0]) >> 6) as usize][self.place & 7] * self.loud,
                2 => {
                    let two = *reg(0x90 + self.place / 2) as i32;
                    let digit = if self.place & 1 == 0 { two >> 4 } else { two & 15 };
                    match *reg(0x73) >> 5 { 0 => 0, 1 => digit, 2 => digit >> 1, 3 => digit >> 2, _ => digit * 3 >> 2 }
                }
                _ => self.place as i32 * self.loud,
            };
        }
        sum * (EACH / looks) as i32
    }
}

pub(super) unsafe fn samples(count: usize, out: &mut Vec<i16>) {
    let s = &mut *core::ptr::addr_of_mut!(SOUND);
    s.look();
    for _ in 0..count { out.extend(s.next()); }
}

// ---- The mixer of Nintendo's music player

/// What a voice plays. `size` and `again` count samples; `again`: where it goes on after the end. `packed`: 64 samples in 33 bytes, as Pokemon does it.
#[derive(Clone, Copy)]
pub struct Wave { pub data: *const u8, pub size: u32, pub again: Option<u32>, pub packed: bool }

/// One of the voices. The fields have the values of the same fields in the original (`SoundChannel`).
/// `flags`: 0x80 starts, 0x40 stops, 0x20 its place was turned round, 0x10 repeats, 4 echo, 3 to 1 attack, decay, sustain. 0: free.
/// `kind`: 8 at its own speed, 0x10 backwards, 0x20 packed.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Voice {
    pub flags: u8, pub kind: u8, pub right: u8, pub left: u8, pub attack: u8, pub decay: u8, pub sustain: u8, pub release: u8,
    pub loud: u8, pub echo: u8, pub echo_time: u8, pub count: i32, pub place: i32, pub fine: u32, pub speed: u32,
}

struct Reader { wave: Wave, block: i32, open: [i8; 64] }
impl Reader {
    unsafe fn at(&mut self, i: i32) -> i8 {
        // The original also looks one sample behind the end, where the files have one more. Further than that nothing is played.
        if i < 0 || i as u32 > self.wave.size { return 0; }
        if !self.wave.packed { return *self.wave.data.add(i as usize) as i8; }
        if i as u32 == self.wave.size && i & 63 == 0 { return 0; }
        if i >> 6 != self.block {
            const STEP: [i8; 16] = [0, 1, 4, 9, 16, 25, 36, 49, -64, -49, -36, -25, -16, -9, -4, -1];
            self.block = i >> 6;
            let from = self.wave.data.add(self.block as usize * 33);
            let mut now = *from as i8;
            self.open[0] = now;
            let bytes = (self.wave.size as usize - self.block as usize * 64).min(64) / 2;
            for k in 1..64 {
                if k / 2 > bytes { break; }
                let two = *from.add(1 + k / 2);
                now = now.wrapping_add(STEP[(if k & 1 == 0 { two >> 4 } else { two & 15 }) as usize]);
                self.open[k] = now;
            }
        }
        self.open[(i & 63) as usize]
    }
}

impl Voice {
    /// How loud it is now. False: it is free again.
    fn envelope(&mut self) -> bool {
        let mut v = self.loud as u32;
        let echo = |s: &mut Self, v: &mut u32| { *v = s.echo as u32; s.flags |= 4; *v != 0 };
        let goes_on = if self.flags & 0x80 != 0 {
            unreachable!("`mix` has started it")
        } else if self.flags & 4 != 0 {
            let more = self.echo_time > 1;
            self.echo_time = self.echo_time.wrapping_sub(1);
            more
        } else if self.flags & 0x40 != 0 {
            v = v * self.release as u32 >> 8;
            v > self.echo as u32 || echo(self, &mut v)
        } else {
            match self.flags & 3 {
                2 => {
                    v = v * self.decay as u32 >> 8;
                    if v > self.sustain as u32 { true } else {
                        v = self.sustain as u32;
                        if v == 0 { echo(self, &mut v) } else { self.flags -= 1; true }
                    }
                }
                3 => { v += self.attack as u32; if v >= 255 { v = 255; self.flags -= 1; } true }
                _ => true,
            }
        };
        self.loud = v as u8;
        goes_on
    }

    /// Add this voice to the block. `master`: 0 to 15, `per`: the original's `divFreq`. Gives its loudness on the right and on the left.
    pub unsafe fn mix(&mut self, wave: Wave, master: u8, per: u32, right: &mut [i8], left: &mut [i8]) -> (u8, u8) {
        if self.flags & 0xC7 == 0 { return (0, 0); }
        if self.flags & 0x80 != 0 {
            if self.flags & 0x40 != 0 { self.flags = 0; return (0, 0); }
            self.flags = if wave.again.is_some() { 0x13 } else { 3 };
            (self.place, self.count) = (self.count, (wave.size as i32).wrapping_sub(self.count));
            (self.loud, self.fine) = (0, 0);
        }
        if !self.envelope() { self.flags = 0; return (0, 0); }
        let loud = (master as u32 + 1) * self.loud as u32 >> 4;
        let (r, l) = (self.right as u32 * loud >> 8, self.left as u32 * loud >> 8);
        let mut from = Reader { wave, block: -1, open: [0; 64] };
        let n = right.len().min(left.len());
        let mut add = |i: usize, v: i32| {
            right[i] = right[i].wrapping_add((v * r as i32 >> 8) as i8);
            left[i] = left[i].wrapping_add((v * l as i32 >> 8) as i8);
        };
        let round = wave.again.map(|a| (a as i32, wave.size.wrapping_sub(a) as i32)).filter(|a| a.1 > 0);
        let back = self.kind & 0x10 != 0;
        if self.kind & 0x30 == 0 && self.kind & 8 != 0 {
            for i in 0..n {
                add(i, from.at(self.place) as i32);
                (self.place, self.count) = (self.place + 1, self.count - 1);
                if self.count > 0 { continue; }
                let Some((a, long)) = round else { self.flags = 0; break };
                (self.place, self.count) = (a, long);
            }
            return (r as u8, l as u8);
        }
        if self.kind & 0x30 != 0 {
            if self.flags & 0x20 == 0 { self.flags |= 0x20; if back { self.place = wave.size as i32 - self.place; } }
            if !wave.packed && !back { return (r as u8, l as u8); }  // the original does nothing then
        }
        let speed = if self.kind & 8 != 0 { 0x80_0000 } else { per.wrapping_mul(self.speed) };
        let way = if back { -1 } else { 1 };
        // Backwards the place is one behind the sample that comes next.
        let mut at = if back { self.place - 1 } else { self.place };
        let mut now = from.at(at) as i32;
        let mut to = from.at(at + way) as i32 - now;
        for i in 0..n {
            add(i, now + ((self.fine as i32).wrapping_mul(to) >> 23));
            self.fine = self.fine.wrapping_add(speed);
            let steps = (self.fine >> 23) as i32;
            if steps == 0 { continue; }
            self.fine &= !0x3F80_0000;
            self.count -= steps;
            at += steps * way;
            if self.count <= 0 {
                let Some((a, long)) = round.filter(|_| !back) else { self.flags = 0; return (r as u8, l as u8) };
                let over = -self.count % long;
                at = a + over;
                self.count = long - over;
            }
            now = from.at(at) as i32;
            to = from.at(at + way) as i32 - now;
        }
        self.place = if back { at + 1 } else { at };
        (r as u8, l as u8)
    }
}

/// The echo of the whole sound, before the voices: what is in the block of last time and the one after it, softer. Without it (0) the block starts empty.
/// `right` and `left` are whole rings of blocks; `now` and `next` say where the two blocks start.
pub fn reverb(how: u8, right: &mut [i8], left: &mut [i8], now: usize, next: usize, count: usize) {
    for i in 0..count {
        let sum = if how == 0 { 0 } else { right[now + i] as i32 + left[now + i] as i32 + right[next + i] as i32 + left[next + i] as i32 };
        let new = sum * how as i32 >> 9;
        (right[now + i], left[now + i]) = ((new + (new >> 7 & 1)) as i8, (new + (new >> 7 & 1)) as i8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(count: i32, speed: u32) -> Voice { Voice { flags: 0x80, right: 255, left: 128, attack: 255, sustain: 255, count, speed, ..Default::default() } }
    fn run(v: &mut Voice, w: Wave) -> (Vec<i8>, Vec<i8>) {
        let (mut r, mut l) = (vec![0; 16], vec![0; 16]);
        unsafe { v.mix(w, 15, 1, &mut r, &mut l); }
        (r, l)
    }

    #[test] fn between_two_samples_it_goes_in_a_straight_line() {
        let data = [0u8, 64, 128, 0, 0];
        let (r, l) = run(&mut voice(0, 1 << 21), Wave { data: data.as_ptr(), size: 4, again: None, packed: false });
        assert_eq!(r, [0, 15, 31, 47, 63, 15, -32, -80, -127, -96, -64, -32, 0, 0, 0, 0]);
        assert_eq!(l[..5], [0, 7, 15, 23, 31]);
    }
    #[test] fn it_ends_or_goes_round() {
        let data = [10u8, 20, 30, 40, 40];
        let mut w = Wave { data: data.as_ptr(), size: 4, again: None, packed: false };
        let mut v = Voice { kind: 8, right: 255, ..voice(1, 0) };
        assert_eq!(run(&mut v, w).0[..5], [19, 29, 39, 0, 0]);
        assert_eq!(v.flags, 0);
        w.again = Some(2);
        let mut v = Voice { kind: 8, ..voice(0, 0) };
        assert_eq!(run(&mut v, w).0[..8], [9, 19, 29, 39, 29, 39, 29, 39]);
        let mut u = voice(0, 1 << 23);
        assert_eq!(run(&mut u, w).0[..8], [9, 19, 29, 39, 29, 39, 29, 39]);
        assert_eq!(v.flags, 0x12);
    }
    #[test] fn packed_and_backwards() {
        let mut data = vec![0u8; 66];
        (data[0], data[1], data[2], data[33]) = (100, 0x01, 0x2F, 50);
        let w = Wave { data: data.as_ptr(), size: 128, again: None, packed: true };
        assert_eq!(run(&mut Voice { kind: 0x20, ..voice(0, 1 << 23) }, w).0[..6], [99, 100, 104, 103, 103, 103]);
        let (r, _) = run(&mut Voice { kind: 0x30, ..voice(60, 1 << 23) }, w);
        assert_eq!(r[..5], [49, 49, 49, 49, 103]);
        let plain = [1u8, 2, 3, 4, 5];
        assert_eq!(run(&mut Voice { kind: 0x10, ..voice(0, 1 << 23) }, Wave { data: plain.as_ptr(), size: 4, again: None, packed: false }).0[..5], [3, 2, 1, 0, 0]);
    }
    #[test] fn it_fades() {
        let data = [100u8; 9];
        let w = Wave { data: data.as_ptr(), size: 8, again: Some(0), packed: false };
        let mut v = Voice { attack: 100, decay: 128, sustain: 60, release: 128, echo: 20, echo_time: 2, ..voice(0, 0) };
        let mut loud = vec![];
        for i in 0..12 { if i == 7 { v.flags |= 0x40; } run(&mut v, w); loud.push((v.loud, v.flags)); }
        assert_eq!(loud, [(100, 0x13), (200, 0x13), (255, 0x12), (127, 0x12), (63, 0x12), (60, 0x11), (60, 0x11), (30, 0x51), (20, 0x55), (20, 0x55), (20, 0), (20, 0)]);
    }
    #[test] fn an_echo_of_four_old_samples() {
        let (mut r, mut l) = ([100i8, 0, 60, 0], [100i8, 0, 60, 0]);
        reverb(128, &mut r, &mut l, 0, 2, 2);
        assert_eq!((r, l), ([80, 0, 60, 0], [80, 0, 60, 0]));
        reverb(0, &mut r, &mut l, 0, 2, 2);
        assert_eq!(r, [0, 0, 60, 0]);
    }
}
