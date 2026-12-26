//! The GBA around a converted game: its own ROM's functions, copying (DMA), interrupts, the save chip, the clock and the picture.
//! `rom2rust console` puts this folder here and leads the calls in `c_calls.rs` to it. Do not edit it here: it is copied again each time. What belongs to
//! this game is in `gba_links.rs`. While cards are compared nothing here does anything: `RUNNING` is off.
//! Not here: the timers, a link cable, and save chips of the kind EEPROM.
#![allow(non_snake_case, static_mut_refs, unsafe_op_in_unsafe_fn, clippy::all)]
pub mod nowhere;
pub mod picture;
pub mod sound;
pub mod cable;
pub mod states;
use crate::{c_calls::from_32, gba_links as links};
use core::ffi::c_void;
use std::panic::{catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// The registers, colours, video memory and sprites, at the same addresses as on the GBA, because some code and tables have these as numbers.
const FIXED: [(usize, usize); 4] = [(0x0400_0000, 0x1_0000), (0x0500_0000, 0x1_0000), (0x0600_0000, 0x2_0000), (0x0700_0000, 0x1_0000)];
static mut MEMORY: [usize; 4] = [0; 4];
unsafe fn settle() {
    for (i, (at, size)) in FIXED.into_iter().enumerate() {
        if MEMORY[i] != 0 { continue; }
        MEMORY[i] = if memory_at(at, size) { at } else {
            eprintln!("The console's own address {at:#x} is taken. Code that uses it as a number will not work.");
            Box::leak(vec![0u64; size / 8].into_boxed_slice()).as_mut_ptr() as usize
        };
    }
    links::bind(io(0).cast(), colours().cast(), video(), sprites_at(), SAVE.as_mut_ptr());
}
#[inline(always)] pub unsafe fn colours() -> *mut u16 { MEMORY[1] as *mut u16 }
#[inline(always)] pub unsafe fn video() -> *mut u8 { MEMORY[2] as *mut u8 }
#[inline(always)] pub unsafe fn sprites_at() -> *mut u8 { MEMORY[3] as *mut u8 }
/// Is this one of the console's own addresses?
pub fn fixed(at: usize) -> bool { FIXED.iter().any(|f| (f.0..f.0 + f.1).contains(&at)) }
#[cfg(windows)]
unsafe fn memory_at(at: usize, size: usize) -> bool {
    extern "system" { fn VirtualAlloc(at: usize, size: usize, how: u32, access: u32) -> usize; }
    VirtualAlloc(at, size, 0x3000, 4) == at
}
#[cfg(not(windows))]
unsafe fn memory_at(at: usize, size: usize) -> bool {
    extern "C" { fn mmap(at: usize, size: usize, access: i32, how: i32, file: i32, from: i64) -> usize; fn munmap(at: usize, size: usize) -> i32; }
    let got = mmap(at, size, 3, 0x10_0022, -1, 0);  // new memory, only if nothing is there
    if got != at && got != usize::MAX { munmap(got, size); }
    got == at
}
#[inline(always)] pub unsafe fn io(at: usize) -> *mut u16 { (MEMORY[0] + at) as *mut u16 }

// ---- The game runs in a thread of its own, one frame for each `frame`.

struct Reset;
struct Wires { done: SyncSender<()>, go: Receiver<u16> }
static mut WIRES: Option<Wires> = None;
static mut CLOCK: (u64, u64) = (0, 0); // seconds since 1970 at the start, frames since then
pub static mut SAVE: [u8; 0x20000] = [0xFF; 0x20000];
pub static mut SAVED: bool = false;
/// The save chip as it was last seen: some games write to it as to any memory.
static mut SEEN: [u8; 0x20000] = [0xFF; 0x20000];

pub struct Console { go: Option<SyncSender<u16>>, done: Receiver<()>, pub thread: Option<std::thread::JoinHandle<()>> }

impl Console {
    /// Only one can run at a time: the game keeps its variables in one place, as in the original.
    pub fn start(clock: u64, save: Option<&[u8]>) -> Self {
        assert!(!RUNNING.swap(true, Relaxed), "the game runs already");
        unsafe { settle(); }
        unsafe { links::prepare(); }
        states::FIRST.store(crate::c_globals::made().len(), Relaxed);
        let (go, wait) = sync_channel(0);
        let (tell, done) = sync_channel(0);
        // Safety: the thread that uses these starts below.
        unsafe {
            WIRES = Some(Wires { done: tell, go: wait });
            CLOCK = (clock, 0);
            if let Some(s) = save { let n = s.len().min(SAVE.len()); SAVE[..n].copy_from_slice(&s[..n]); }
            SEEN = SAVE;
            *io(0x130) = 0x3FF;
            *io(0) = 0x80;  // the screen is off when a game starts
        }
        let thread = std::thread::Builder::new().name("game".into()).stack_size(64 << 20).spawn(|| {
            unsafe { WIRES.as_ref().unwrap().go.recv().unwrap(); }
            // After a restart the game goes on in the same frame: whoever called `frame` waits for that one.
            while let Err(e) = catch_unwind(|| unsafe { nowhere::guard(); links::main() }) {
                if !e.is::<Reset>() { break; }
                unsafe { restart(); }
            }
            unsafe { WIRES = None; }  // so that `frame` hears of it
        }).unwrap();
        Self { go: Some(go), done, thread: Some(thread) }
    }

    /// Play one frame with these buttons (GBA bits, 1 is down). False: the game has stopped.
    pub fn frame(&mut self, keys: u16) -> bool { self.go.as_ref().unwrap().send(keys).is_ok() && self.done.recv().is_ok() }
    /// `picture::width()` x 160, red in the low five bits.
    pub fn picture(&self) -> &[u16] { unsafe { &picture::FRAME[..picture::width() * 160] } }
    /// Twice as fine: halfway from the last picture to this one. Only after `smooth(true)`.
    pub fn between(&self) -> &[u16] { unsafe { &picture::BETWEEN[..picture::width() * 160 * 4] } }
    /// Add this many samples for the left and the right to `out`: what the last frame sounds like, 32768 in a second. Call it once after each `frame`.
    pub fn sound(&mut self, samples: usize, out: &mut Vec<i16>) { unsafe { sound::samples(samples, out) } }
    /// The same for a thread that makes the sound by itself: one picture's worth, however long ago the last `frame` was. See `sound::apart`.
    pub fn apart(&mut self, out: &mut Vec<i16>) { unsafe { sound::apart(out) } }
    pub fn smooth(&mut self, on: bool) { unsafe { picture::SMOOTH = on; } }
}

// These are for the thread that calls `frame`. Between two frames the game's own thread waits, so nothing changes meanwhile.
/// The time now, in seconds since 1970. Small differences stay, so that the clock never jumps back while playing.
pub fn set_clock(now: u64) { unsafe { let t = CLOCK.0 + CLOCK.1 * 280_896 / 16_777_216; if t.abs_diff(now) > 3 { CLOCK.0 = (CLOCK.0 + now).saturating_sub(t); } } }
/// How many pictures there have been since the console was turned on.
pub fn frames() -> u64 { unsafe { CLOCK.1 } }
/// Has the game written to its save chip since the last call?
pub fn saved() -> bool {
    unsafe {
        let new = std::mem::take(&mut SAVED) || CLOCK.1 % 16 == 0 && SEEN != SAVE;
        if new { SEEN = SAVE; }
        new
    }
}
pub fn save() -> &'static [u8] { unsafe { &SAVE } }

/// What the GBA does before a game starts again: all memory is as it was when the power came on. Only the save chip and the clock stay.
unsafe fn restart() {
    static mut LAST: u64 = u64::MAX;
    // The buttons for it are still down, and the game would start again for ever without any time going by.
    if LAST == CLOCK.1 { *io(0x208) = 0; frame(); }
    LAST = CLOCK.1;
    crate::c_globals::fresh();
    crate::c_data::again();
    let keys = *io(0x130);
    io(0).write_bytes(0, 0x200);
    (*io(0x130), *io(0)) = (keys, 0x80);
    RegisterRamReset(28);
    sound::quiet();
    states::resting(false);
    COPIES = [Copy { on: false, from: core::ptr::null_mut(), to: core::ptr::null_mut(), count: 0, done: 0 }; 4];
}

unsafe fn interrupt(bit: u16) {
    if *io(0x208) & 1 != 0 && *io(0x200) & bit != 0 {
        let at = links::interrupt(bit);
        if at != 0 { core::mem::transmute::<usize, unsafe extern "C-unwind" fn()>(at)(); }
    }
}

static mut ASKED: u32 = 0;
/// The game asks whether something is finished that happens between two pictures. When it asks again and again in one frame, it waits in a loop: let time pass.
pub fn waiting() {
    if !RUNNING.load(Relaxed) { return; }
    unsafe { ASKED += 1; if ASKED > 200 { frame(); } }
}

/// In a loop that only looks at the console until something changes: one more line of the screen has passed.
pub fn line_passes() {
    if !RUNNING.load(Relaxed) { return; }
    unsafe {
        let y = *io(6) + 1;
        if y < 228 { *io(6) = y; } else { frame(); *io(6) = 160; }
    }
}

/// Everything that happens on the GBA until the next time the screen has been drawn.
pub unsafe fn frame() {
    if MEMORY[0] == 0 { return; }  // a function is tested by itself, without a console: no time passes
    ASKED = 0;
    one();
}

/// Only for comparing: the frames in which the original looked at the buttons, in rising order. The console was often late with its work, the PC never is.
/// So that both do the same work with the same buttons, the port's third look waits for the frame of the original's third look, and so on.
pub static mut STEPS: std::collections::VecDeque<u32> = std::collections::VecDeque::new();

/// The game is about to look at the buttons, for its next round of work. The function that reads them for the whole game calls this first.
pub fn asked() {
    if !RUNNING.load(Relaxed) { return; }
    unsafe { if let Some(frame) = (*core::ptr::addr_of_mut!(STEPS)).pop_front() { while (CLOCK.1 as u32) + 1 < frame { one(); } } }
}

unsafe fn one() {
    for y in 0..160u16 {
        *io(6) = y;
        *io(4) &= !7;
        if *io(4) >> 8 == y { *io(4) |= 4; if *io(4) & 0x20 != 0 { interrupt(4); picture::interrupted(); } }
        picture::line(y as usize);
        *io(4) |= 2;
        timed(2);
        if *io(4) & 0x10 != 0 { interrupt(2); if *io(0x200) & 2 != 0 { picture::loose(); } }
        else if COPIES.iter().any(|c| c.on && !(io(0) as usize..io(0) as usize + 0x400).contains(&(c.to as usize))) { picture::loose(); }
    }
    *io(6) = 160;
    *io(4) = *io(4) & !7 | 1;
    let w = WIRES.as_ref().unwrap();
    if w.done.send(()).is_err() { resume_unwind(Box::new(())); }
    match w.go.recv() { Ok(keys) => *io(0x130) = !keys & 0x3FF, Err(_) => resume_unwind(Box::new(())) }
    CLOCK.1 += 1;
    picture::next();
    timed(1);
    if *io(4) & 8 != 0 { interrupt(1); }
    cable::frame();
    links::after_picture();
    *io(6) = 200;  // the interrupt is over before the screen starts again, so what the game changes now is for this picture
}

// ---- Copying

#[derive(Clone, Copy)]
struct Copy { on: bool, from: *mut u8, to: *mut u8, count: usize, done: usize }
static mut COPIES: [Copy; 4] = [Copy { on: false, from: core::ptr::null_mut(), to: core::ptr::null_mut(), count: 0, done: 0 }; 4];

/// The game has written to the registers of the copying hardware.
pub fn dma() {
    if !RUNNING.load(Relaxed) { return; }
    for c in 0..4 {
        // Safety: only the game's thread comes here, with addresses it wants to use itself.
        unsafe {
            let at = 0xB0 + c * 12;
            let how = *io(at + 10);
            if how & 0x8000 == 0 { COPIES[c].on = false; continue; }
            if COPIES[c].on { continue; }
            let (from, to) = ((io(at) as *mut u32).read_unaligned(), (io(at + 4) as *mut u32).read_unaligned());
            COPIES[c] = Copy { on: true, from: there(from), to: there(to), count: length(c), done: 0 };
            if how >> 12 & 3 == 0 { copy(c); COPIES[c].on = false; *io(at + 10) &= 0x7FFF; }
        }
    }
}

/// An address in a register of the copying hardware: one of the console's own (some code writes these as numbers), or the lower half of one of ours.
unsafe fn there(v: u32) -> *mut u8 {
    match v {
        0x0400_0000..=0x0400_03FF => io(v as usize & 0x3FF).cast(),
        0x0500_0000..=0x0500_03FF => colours().cast::<u8>().add(v as usize & 0x3FF),
        0x0600_0000..=0x0601_7FFF => video().add(v as usize & 0x1_FFFF),
        0x0700_0000..=0x0700_03FF => sprites_at().add(v as usize & 0x3FF),
        _ => from_32(v as usize),
    }
}

unsafe fn length(c: usize) -> usize { match *io(0xB8 + c * 12) as usize { 0 => if c == 3 { 0x10000 } else { 0x4000 }, n => n } }

unsafe fn copy(c: usize) {
    let how = *io(0xBA + c * 12);
    let (mut from, mut to, size) = (COPIES[c].from, COPIES[c].to, if how & 0x400 != 0 { 4isize } else { 2 });
    let go = |x: u16| match x & 3 { 1 => -size, 2 => 0, _ => size };
    let (by_from, by_to) = (go(how >> 7), go(how >> 5));
    for _ in 0..COPIES[c].count {
        if size == 4 { (to as *mut u32).write_unaligned((from as *mut u32).read_unaligned()) } else { (to as *mut u16).write_unaligned((from as *mut u16).read_unaligned()) }
        (from, to) = (from.wrapping_offset(by_from), to.wrapping_offset(by_to));
    }
    (COPIES[c].from, COPIES[c].to) = (from, to);
}

/// Copies that wait for the end of a line (2) or of the picture (1).
unsafe fn timed(when: u16) {
    for c in 0..4 {
        let at = 0xB0 + c * 12;
        let how = *io(at + 10);
        if !COPIES[c].on || how >> 12 & 3 != when { continue; }
        // A copy per line that the game forgets to start again goes on through the memory behind its table. A GBA lets it.
        COPIES[c].done += COPIES[c].count * if how & 0x400 != 0 { 4 } else { 2 };
        if COPIES[c].done > 0x780 && how >> 7 & 3 < 2 { continue; }
        copy(c);
        if how & 0x200 == 0 { COPIES[c].on = false; *io(at + 10) &= 0x7FFF; continue; }
        COPIES[c].count = length(c);
        if how >> 5 & 3 == 3 { COPIES[c].to = there((io(at + 4) as *mut u32).read_unaligned()); }
    }
}

// ---- Functions in the GBA's own ROM

pub unsafe extern "C-unwind" fn VBlankIntrWait() { frame() }

pub unsafe extern "C-unwind" fn CpuSet(src: *const c_void, dest: *mut c_void, control: u32) {
    let (n, still) = ((control & 0x1F_FFFF) as usize, control & 1 << 24 != 0);
    if control & 1 << 26 != 0 {
        let (s, d) = (src as *const u32, dest as *mut u32);
        for i in 0..n { d.add(i).write_unaligned(s.add(if still { 0 } else { i }).read_unaligned()); }
    } else {
        let (s, d) = (src as *const u16, dest as *mut u16);
        for i in 0..n { d.add(i).write_unaligned(s.add(if still { 0 } else { i }).read_unaligned()); }
    }
}

pub unsafe extern "C-unwind" fn CpuFastSet(src: *const c_void, dest: *mut c_void, control: u32) {
    CpuSet(src, dest, control & 1 << 24 | 1 << 26 | ((control & 0x1F_FFFF) + 7 & !7));
}

pub unsafe extern "C-unwind" fn LZ77UnCompWram(src: *const u32, dest: *mut c_void) {
    let (mut s, d) = (src as *const u8, dest as *mut u8);
    let (size, mut at) = ((src.read_unaligned() >> 8) as usize, 0);
    s = s.add(4);
    while at < size {
        let kinds = *s;
        s = s.add(1);
        for bit in (0..8).rev() {
            if at >= size { break; }
            if kinds >> bit & 1 == 0 { *d.add(at) = *s; s = s.add(1); at += 1; continue; }
            let (a, b) = (*s as usize, *s.add(1) as usize);
            s = s.add(2);
            let back = ((a & 15) << 8 | b) + 1;
            for _ in 0..(a >> 4) + 3 { if at < size { *d.add(at) = *d.add(at).wrapping_sub(back); at += 1; } }
        }
    }
}
pub unsafe extern "C-unwind" fn LZ77UnCompVram(src: *const u32, dest: *mut c_void) { LZ77UnCompWram(src, dest) }


/// The same byte many times, or bytes as they are.
pub unsafe extern "C-unwind" fn RLUnCompWram(src: *const u32, dest: *mut c_void) {
    let (mut s, d) = ((src as *const u8).add(4), dest as *mut u8);
    let (size, mut at) = ((src.read_unaligned() >> 8) as usize, 0);
    while at < size {
        let kind = *s;
        s = s.add(1);
        let same = kind & 0x80 != 0;
        let n = (kind & 0x7F) as usize + if same { 3 } else { 1 };
        for i in 0..n { if at < size { *d.add(at) = *s.add(if same { 0 } else { i }); at += 1; } }
        s = s.add(if same { 1 } else { n });
    }
}
pub unsafe extern "C-unwind" fn RLUnCompVram(src: *const u32, dest: *mut c_void) { RLUnCompWram(src, dest) }

/// Huffman: a tree says which bits stand for which number of 4 or 8 bits.
pub unsafe extern "C-unwind" fn HuffUnComp(src: *const u32, dest: *mut c_void) {
    let (head, bytes, d) = (src.read_unaligned(), src as *const u8, dest as *mut u32);
    let (bits, words) = (head & 15, (head >> 8).div_ceil(4) as usize);
    let (root, mut s) = (5usize, bytes.add(4 + (*bytes.add(4) as usize + 1) * 2) as *const u32);
    let (mut node, mut out, mut have, mut done) = (root, 0u32, 0, 0);
    while done < words {
        let word = s.read_unaligned();
        s = s.add(1);
        for i in (0..32).rev() {
            let (side, now) = ((word >> i & 1) as usize, *bytes.add(node));
            node = (node & !1) + (now as usize & 0x3F) * 2 + 2 + side;
            if now & if side == 0 { 0x80 } else { 0x40 } == 0 { continue; }
            out |= (*bytes.add(node) as u32 & (1u32 << bits) - 1) << have;
            node = root;
            have += bits;
            if have == 32 { d.add(done).write_unaligned(out); (out, have, done) = (0, 0, done + 1); if done == words { break; } }
        }
    }
}

/// `how`: bytes in all, bits of each number before and after, and what is added.
pub unsafe extern "C-unwind" fn BitUnPack(src: *const c_void, dest: *mut c_void, how: *const c_void) {
    let (s, mut d, how) = (src as *const u8, dest as *mut u32, how as *const u8);
    let (size, from, to) = ((how as *const u16).read_unaligned() as usize, *how.add(2) as u32, *how.add(3) as u32);
    let more = (how.add(4) as *const u32).read_unaligned();
    let (mut word, mut at) = (0u32, 0);
    for i in 0..size {
        for k in (0..8).step_by(from as usize) {
            let mut x = *s.add(i) as u32 >> k & (1 << from) - 1;
            if x != 0 || more >> 31 != 0 { x += more & 0x7FFF_FFFF; }
            word |= x << at;
            at += to;
            if at >= 32 { d.write_unaligned(word); d = d.add(1); (word, at) = (0, 0); }
        }
    }
}

pub unsafe extern "C-unwind" fn Div(num: i32, denom: i32) -> i32 { if denom == 0 { num.signum() } else { num.wrapping_div(denom) } }
pub unsafe extern "C-unwind" fn Mod(num: i32, denom: i32) -> i32 { if denom == 0 { num } else { num.wrapping_rem(denom) } }
pub unsafe extern "C-unwind" fn Sqrt(num: u32) -> u16 { num.isqrt() as u16 }

fn arc_tan(i: i32) -> i32 {
    let a = -((i.wrapping_mul(i)) >> 14);
    let b = [0x390, 0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9].iter().fold(0xA9i32, |b, x| (b.wrapping_mul(a) >> 14) + x);
    i.wrapping_mul(b) >> 16
}
pub unsafe extern "C-unwind" fn ArcTan(tan: i16) -> i16 { arc_tan(tan as i32) as i16 }
pub unsafe extern "C-unwind" fn ArcTan2(x: i16, y: i16) -> u16 {
    let (x, y) = (x as i32, y as i32);
    if y == 0 { return if x >= 0 { 0 } else { 0x8000 }; }
    if x == 0 { return if y >= 0 { 0x4000 } else { 0xC000 }; }
    let (flat, steep) = (|| arc_tan((y << 14) / x), || arc_tan((x << 14) / y));
    (if y >= 0 { if x >= 0 && x >= y { flat() } else if x < 0 && -x >= y { flat() + 0x8000 } else { 0x4000 - steep() } }
     else if x <= 0 && -x > -y { flat() + 0x8000 } else if x > 0 && x >= -y { flat() + 0x10000 } else { 0xC000 - steep() }) as u16
}

fn turn(angle: u16, sx: f32, sy: f32) -> [f32; 4] {
    let t = ((angle >> 8) as f32 / 128.0) as f64 * std::f64::consts::PI;
    let (s, c) = ((t as f32).sin(), (t as f32).cos());
    [c * sx, s * -sx, s * sy, c * sy]
}

/// Each source: how much wider and higher (i16, 256 is 1), the angle (u16), and 2 bytes of nothing.
pub unsafe extern "C-unwind" fn ObjAffineSet(src: *const c_void, dest: *mut c_void, count: i32, offset: i32) {
    for i in 0..count as usize {
        let [sx, sy, angle] = [0, 1, 2].map(|k| (src as *const i16).add(i * 4 + k).read_unaligned());
        for (k, x) in turn(angle as u16, sx as f32 / 256.0, sy as f32 / 256.0).into_iter().enumerate() {
            ((dest as *mut u8).add((i * 4 + k) * offset as usize) as *mut i16).write_unaligned((x * 256.0) as i32 as i16);
        }
    }
}

/// Each source, 20 bytes: the middle in the background (2 i32), on the screen (2 i16), how much wider and higher, the angle. Each result, 16 bytes: pa to pd, and the start.
pub unsafe extern "C-unwind" fn BgAffineSet(src: *const c_void, dest: *mut c_void, count: i32) {
    for i in 0..count as usize {
        let (s, o) = ((src as *const u8).add(i * 20), (dest as *mut u8).add(i * 16));
        let ([u, v], [x, y, sx, sy, angle]) = ([0, 4].map(|k| (s.add(k) as *const i32).read_unaligned() as f32 / 256.0), [8, 10, 12, 14, 16].map(|k| (s.add(k) as *const i16).read_unaligned()));
        let [a, b, c, d] = turn(angle as u16, sx as f32 / 256.0, sy as f32 / 256.0);
        let (x, y) = (x as f32, y as f32);
        for (k, z) in [a, b, c, d].into_iter().enumerate() { (o as *mut i16).add(k).write_unaligned((z * 256.0) as i32 as i16); }
        (o as *mut i32).add(2).write_unaligned(((u - (a * x + b * y)) * 256.0) as i32);
        (o as *mut i32).add(3).write_unaligned(((v - (c * x + d * y)) * 256.0) as i32);
    }
}

pub unsafe extern "C-unwind" fn RegisterRamReset(which: u32) {
    if which & 4 != 0 { colours().write_bytes(0, 0x200); }
    if which & 8 != 0 { video().write_bytes(0, 0x18000); }
    if which & 16 != 0 { sprites_at().write_bytes(0, 0x400); }
}
pub unsafe extern "C-unwind" fn SoftReset(_: u32) { resume_unwind(Box::new(Reset)) }
pub unsafe extern "C-unwind" fn MultiBoot(_: *mut c_void) -> i32 { 1 }  // nobody on the link cable
/// Waits for one of these interrupts. Without a link cable or timers those of the screen are the ones that come.
pub unsafe extern "C-unwind" fn IntrWait(_: u32, _: u32) { frame() }
pub unsafe extern "C-unwind" fn Halt() { frame() }

// ---- The save chip: 32 sectors of 4 KB

pub unsafe extern "C-unwind" fn ReadFlashId() -> u16 { 0x09C2 }
pub unsafe extern "C-unwind" fn ReadFlash(sector: u16, offset: u32, dest: *mut u8, size: u32) {
    for i in 0..size as usize { *dest.add(i) = SAVE[(sector as usize * 0x1000 + offset as usize + i) % SAVE.len()]; }
}
pub unsafe extern "C-unwind" fn EraseFlashChip_MX() -> u16 { SAVE.fill(0xFF); SAVED = true; 0 }
pub unsafe extern "C-unwind" fn EraseFlashSector_MX(sector: u16) -> u16 {
    if sector >= 32 { return 0x80FF; }
    SAVE[sector as usize * 0x1000..][..0x1000].fill(0xFF);
    SAVED = true;
    0
}
pub unsafe extern "C-unwind" fn ProgramFlashByte_MX(sector: u16, offset: u32, data: u8) -> u16 {
    if sector >= 32 || offset >= 0x1000 { return 0x8000; }
    SAVE[sector as usize * 0x1000 + offset as usize] &= data;
    SAVED = true;
    0
}
pub unsafe extern "C-unwind" fn ProgramFlashSector_MX(sector: u16, src: *mut u8) -> u16 {
    if sector >= 32 { return 0x80FF; }
    for i in 0..0x1000 { SAVE[sector as usize * 0x1000 + i] = *src.add(i); }
    SAVED = true;
    0
}
pub unsafe extern "C-unwind" fn VerifyFlashSector(sector: u16, src: *mut u8) -> u32 { VerifyFlashSectorNBytes(sector, src, 0x1000) }
pub unsafe extern "C-unwind" fn VerifyFlashSectorNBytes(sector: u16, src: *mut u8, n: u32) -> u32 {
    (0..n as usize).find(|&i| SAVE[sector as usize * 0x1000 + i] != *src.add(i)).map_or(0, |i| 0x0E00_0000 + (sector as u32 % 16) * 0x1000 + i as u32)
}

// A smaller kind of save chip (SRAM), which the game reads and writes as memory at 0x0E000000.
unsafe fn sram(at: *const u8) -> *mut u8 {
    let v = at as usize;
    if (0x0E00_0000..0x0E02_0000).contains(&v) { SAVE.as_mut_ptr().add(v & 0x1_FFFF) } else { at as *mut u8 }
}
pub unsafe extern "C-unwind" fn ReadSram(src: *const u8, dest: *mut u8, size: u32) { core::ptr::copy(sram(src), dest, size as usize) }
pub unsafe extern "C-unwind" fn WriteSram(src: *const u8, dest: *mut u8, size: u32) { core::ptr::copy(src, sram(dest), size as usize) }
pub unsafe extern "C-unwind" fn VerifySram(src: *const u8, dest: *mut u8, size: u32) -> u32 { (0..size as usize).find(|i| *src.add(*i) != *sram(dest).add(*i)).map_or(0, |i| dest as u32 + i as u32) }
pub unsafe extern "C-unwind" fn WriteSramEx(src: *const u8, dest: *mut u8, size: u32) -> u32 { WriteSram(src, dest, size); VerifySram(src, dest, size) }

// ---- The clock

pub fn bcd(x: u64) -> u8 { (x / 10 << 4 | x % 10) as u8 }
/// Year since 2000, month, day, day of the week, hour, minute, second.
pub unsafe fn now() -> [u64; 7] {
    let t = CLOCK.0 + CLOCK.1 * 280_896 / 16_777_216;
    let (days, s) = (t / 86400, t % 86400);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as u64;
    [year.saturating_sub(2000), month, doy - (153 * mp + 2) / 5 + 1, (days + 4) % 7, s / 3600, s / 60 % 60, s % 60]
}
/// The cartridge's clock as Nintendo's own code (`siirtc.c`) keeps it: year, month, day, day of the week, hour, minute, second, status.
pub unsafe extern "C-unwind" fn SiiRtcGetStatus(rtc: *mut c_void) -> u8 { *(rtc as *mut u8).add(7) = 0x40; 1 }
pub unsafe extern "C-unwind" fn SiiRtcSetStatus(_: *mut c_void) -> u8 { 1 }
pub unsafe extern "C-unwind" fn SiiRtcReset() -> u8 { 1 }
pub unsafe extern "C-unwind" fn SiiRtcGetTime(rtc: *mut c_void) -> u8 { for i in 4..7 { *(rtc as *mut u8).add(i) = bcd(now()[i]); } 1 }
pub unsafe extern "C-unwind" fn SiiRtcGetDateTime(rtc: *mut c_void) -> u8 { for i in 0..7 { *(rtc as *mut u8).add(i) = bcd(now()[i]); } 1 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn packed_data_comes_out() { unsafe {
        let mut out = [0u8; 8];
        RLUnCompWram([0x30u8, 8, 0, 0, 0x82, 7, 2, 1, 2, 3].as_ptr().cast(), out.as_mut_ptr().cast());
        assert_eq!(out, [7, 7, 7, 7, 7, 1, 2, 3]);
        // The tree: 0 is 5, 10 is 6, 11 is 7. Numbers of 4 bits: 5 6 7 5 5 5 6 5, so the bits 0 10 11 0 0 0 10 0.
        #[repr(align(4))] struct A([u8; 16]);
        let packed = A([0x24, 4, 0, 0, 3, 0x80, 5, 0xC0, 6, 7, 0, 0, 0, 0, 0x80, 0b0101_1000]);
        HuffUnComp(packed.0.as_ptr().cast(), out.as_mut_ptr().cast());
        assert_eq!(out[..4], [0x65, 0x57, 0x55, 0x56]);
        LZ77UnCompWram([0x10u8, 8, 0, 0, 0x20, 1, 2, 0x20, 1, 9].as_ptr().cast(), out.as_mut_ptr().cast());
        assert_eq!(out, [1, 2, 1, 2, 1, 2, 1, 9]);
        BitUnPack([0b10u8].as_ptr().cast(), out.as_mut_ptr().cast(), [1u8, 0, 1, 4, 5, 0, 0, 0].as_ptr().cast());
        assert_eq!(out[..4], [0x60, 0, 0, 0]);
    } }
}
