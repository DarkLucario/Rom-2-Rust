//! Saved states: the whole memory of the game at one moment, and back to it. Also the steps for going back in time.
//!
//! The game's thread is not part of it. So a state is only taken and put back while the thread waits in the main loop, where nothing of the game lies on its
//! stack: the main loop says so with `resting`. A game whose main loop does not say it has no states.
//! Variables and tables have fixed places (`c_globals::room`), so the pointers in a state stay right when the program runs again. Only those to the program
//! itself, its functions, are moved. A state belongs to one build of the program: another build has other functions and variables.
use super::{sound, COPIES, MEMORY, SAVE};
use crate::{c_calls, c_data, c_globals, gba_links as links};
use std::sync::atomic::Ordering::Relaxed;

static mut RESTS: bool = false;
/// So many variables were made before the game began.
pub(super) static FIRST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The main loop calls this before (true) and after (false) it waits for the next picture.
#[inline(always)] pub unsafe fn resting(yes: bool) { RESTS = yes; HAS |= yes; }
/// Can a state be taken or put back right now, between two frames?
pub fn ready() -> bool { (unsafe { RESTS }) && super::RUNNING.load(Relaxed) && c_globals::used().is_some() }

/// Does this game have states at all? Known once its main loop has waited for a picture.
pub fn possible() -> bool { (unsafe { HAS }) && c_globals::used().is_some() }
static mut HAS: bool = false;
const MARK: u64 = u64::from_le_bytes(*b"R2RSTAT1");
/// Registers, colours, video memory and sprites: only what the console has of each.
const SIZES: [usize; 4] = [0x400, 0x400, 0x1_8000, 0x400];

/// Everything outside the variables that changes, in a fixed order.
unsafe fn parts() -> Vec<(*mut u8, usize)> {
    let mut all: Vec<(*mut u8, usize)> = (0..4).map(|i| (MEMORY[i] as *mut u8, SIZES[i])).collect();
    all.push((core::ptr::addr_of_mut!(COPIES).cast(), size_of_val(&*core::ptr::addr_of!(COPIES))));
    all.extend(links::more());
    all.push((core::ptr::addr_of_mut!(SAVE).cast(), SAVE.len()));
    all
}

/// One moment. `head` holds what the parts are, `body` the memory itself.
#[derive(Clone, Default, PartialEq)]
pub struct State { head: Vec<u64>, body: Vec<u8> }

/// Only while `ready`.
pub unsafe fn take(to: &mut State) {
    let used = c_globals::used().expect("ready")[0];
    let (program, long) = c_globals::program();
    let kept = sound::keep();
    to.head.clear();
    to.body.clear();
    to.head.extend([MARK, build(), program as u64, long as u64, used as u64, kept.len() as u64]);
    to.head.extend(c_calls::places().iter().map(|p| p.load(Relaxed) as u64));
    let made = c_globals::made();
    to.head.push(made.len() as u64);
    for m in made { to.head.extend([(m.0 - c_globals::PLACES[0]) as u64, m.1 as u64, (m.2 - program) as u64]); }
    to.body.extend_from_slice(std::slice::from_raw_parts(c_globals::PLACES[0] as *const u8, used));
    for (at, size) in parts() { to.body.extend_from_slice(std::slice::from_raw_parts(at, size)); }
    to.body.extend_from_slice(&kept);
    let (head, body) = (&mut to.head, &mut to.body);
    c_data::changed(false, |which, at, size| { head.extend([which as u64, at as u64, size as u64]); body.extend_from_slice(std::slice::from_raw_parts(at as *const u8, size)); });
}

/// Only while `ready`. False: it does not belong to this program, and nothing has changed.
pub unsafe fn put(from: &State) -> bool {
    let h = &from.head;
    let Some(&[MARK, build_, program_then, long, used, kept, ..]) = h.get(..6).map(|h| <&[u64; 6]>::try_from(h).unwrap()) else { return false };
    let (program, long_now) = c_globals::program();
    let (used, kept) = (used as usize, kept as usize);
    if build_ != build() || long as usize != long_now || h.len() < 263 { return false; }
    let count = h[262] as usize;
    let Some(tables) = h.get(263..).and_then(|h| h.get(count.checked_mul(3)?..)) else { return false };
    let made: Vec<(usize, usize, usize)> = h[263..263 + count * 3].chunks(3).map(|m| (m[0] as usize + c_globals::PLACES[0], m[1] as usize, m[2] as usize + program)).collect();
    // What the tables lead to was made before the game began, always in the same order.
    let now = c_globals::made();
    let first = FIRST.load(Relaxed).min(count).min(now.len());
    if now[..first] != made[..first] { return false; }
    let parts = parts();
    let whole = used + parts.iter().map(|p| p.1).sum::<usize>() + kept + tables.chunks(3).map(|t| t[2] as usize).sum::<usize>();
    if whole != from.body.len() || tables.len() % 3 != 0 || used > 1 << 28 { return false; }
    let moved;
    let body = if program_then == program as u64 { &from.body } else {
        let mut b = from.body.clone();
        // Variables lie at even places. The tables follow each other without gaps, so there it can be any.
        // The save chip is the last of the parts: it holds no pointers.
        let end = used + parts[..parts.len() - 1].iter().map(|p| p.1).sum::<usize>();
        let old = program_then as usize..program_then as usize + long_now;
        let after = whole - tables.chunks(3).map(|t| t[2] as usize).sum::<usize>();
        for i in (0..end.saturating_sub(7)).step_by(2).chain(after..whole.saturating_sub(7)) {
            let v = usize::from_le_bytes(b[i..i + 8].try_into().unwrap());
            if old.contains(&v) { b[i..i + 8].copy_from_slice(&(v - old.start + program).to_le_bytes()); }
        }
        moved = b;
        &moved
    };
    if !c_globals::remade(made, used) { return false; }
    core::ptr::copy_nonoverlapping(body.as_ptr(), c_globals::PLACES[0] as *mut u8, used);
    let mut at = used;
    for (to, size) in parts { core::ptr::copy_nonoverlapping(body[at..].as_ptr(), to, size); at += size; }
    sound::back(&body[at..at + kept]);
    at += kept;
    // Tables that were changed since then, and those that had been changed by then.
    c_data::fresh(false);
    for t in tables.chunks(3) { core::ptr::copy_nonoverlapping(body[at..].as_ptr(), t[1] as *mut u8, t[2] as usize); at += t[2] as usize; }
    for (p, v) in c_calls::places().iter().zip(&h[6..]) { p.store(*v as usize, Relaxed); }
    // The file with the save stays as it is until the game itself saves again.
    (super::SAVED, super::SEEN) = (false, SAVE);
    links::again(program.wrapping_sub(program_then as usize));
    true
}

/// Two builds never have the same number.
pub fn build() -> u64 {
    static IT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *IT.get_or_init(|| {
        let sum = |b: &[u8]| b.chunks(8).fold(0xcbf2_9ce4_8422_2325u64, |h, c| { let mut w = [0; 8]; w[..c.len()].copy_from_slice(c); (h ^ u64::from_le_bytes(w)).wrapping_mul(0x100_0000_01b3).rotate_left(29) });
        #[cfg(windows)]
        { std::env::current_exe().and_then(std::fs::read).map_or(0, |f| sum(&f)) }
        #[cfg(not(windows))]
        unsafe {
            // The program's code: it is the same wherever it lies.
            let (at, _) = c_globals::program();
            let parts = at + *((at + 0x20) as *const u64) as usize;
            let (each, count) = (*((at + 0x36) as *const u16) as usize, *((at + 0x38) as *const u16) as usize);
            (0..count).map(|i| parts + i * each).filter(|p| *(*p as *const u32) == 1 && *((p + 4) as *const u32) & 1 != 0)
                .fold(0, |h, p| h ^ sum(std::slice::from_raw_parts((at + *((p + 0x10) as *const u64) as usize) as *const u8, *((p + 0x20) as *const u64) as usize)))
        }
    })
}

// ---- Small enough to keep: most of the memory is zero, and most of what is not is the same as a moment before.

/// Runs of zeros are only counted: how many zero words, how many others, and then these.
fn pack(words: impl Iterator<Item = u64>, to: &mut Vec<u8>) {
    let (mut zeros, mut start, mut count) = (0u32, usize::MAX, 0u32);
    let close = |to: &mut Vec<u8>, start: usize, count: u32| if start != usize::MAX { to[start..start + 4].copy_from_slice(&count.to_le_bytes()) };
    for w in words {
        if w == 0 { zeros += 1; continue; }
        if zeros > 0 || start == usize::MAX {
            close(to, start, count);
            to.extend_from_slice(&zeros.to_le_bytes());
            (start, count, zeros) = (to.len(), 0, 0);
            to.extend_from_slice(&[0; 4]);
        }
        to.extend_from_slice(&w.to_le_bytes());
        count += 1;
    }
    close(to, start, count);
}
fn unpack(mut from: &[u8], words: usize) -> Option<Vec<u64>> {
    let mut out = Vec::with_capacity(words);
    while !from.is_empty() {
        let (head, rest) = from.split_at_checked(8)?;
        let (zeros, count) = (u32::from_le_bytes(head[..4].try_into().unwrap()) as usize, u32::from_le_bytes(head[4..].try_into().unwrap()) as usize);
        let (these, rest) = rest.split_at_checked(count.checked_mul(8)?)?;
        if out.len() + zeros + count > words { return None; }
        out.resize(out.len() + zeros, 0);
        out.extend(these.chunks(8).map(|w| u64::from_le_bytes(w.try_into().unwrap())));
        from = rest;
    }
    out.resize(words, 0);
    Some(out)
}
fn words(b: &[u8]) -> impl Iterator<Item = u64> + '_ {
    let whole = b.chunks_exact(8);
    let rest = whole.remainder();
    whole.map(|w| u64::from_le_bytes(w.try_into().unwrap())).chain((!rest.is_empty()).then(|| { let mut w = [0; 8]; w[..rest.len()].copy_from_slice(rest); u64::from_le_bytes(w) }))
}

impl State {
    pub fn to_file(&self) -> Vec<u8> {
        let mut out: Vec<u8> = [self.head.len() as u64, self.body.len() as u64].iter().chain(&self.head).flat_map(|w| w.to_le_bytes()).collect();
        pack(words(&self.body), &mut out);
        out
    }
    pub fn from_file(file: &[u8]) -> Option<Self> {
        let word = |i: usize| Some(u64::from_le_bytes(file.get(i * 8..i * 8 + 8)?.try_into().unwrap()) as usize);
        let (head, size) = (word(0)?, word(1)?);
        if size > 1 << 28 || head > file.len() { return None; }
        let begin = (2 + head) * 8;
        let mut body: Vec<u8> = unpack(file.get(begin..)?, size.div_ceil(8))?.into_iter().flat_map(|w| w.to_le_bytes()).collect();
        body.truncate(size);
        Some(Self { head: words(&file[16..begin]).collect(), body })
    }
}

/// The way back: a moment every so often, the newest in full and each older one only as far as it differs from the next.
pub struct Past { now: Option<State>, next: State, before: std::collections::VecDeque<(Vec<u64>, usize, Vec<u8>)>, size: usize, most: usize }
impl Past {
    /// `most` bytes are used for it.
    pub const fn new(most: usize) -> Self { Self { now: None, next: State { head: Vec::new(), body: Vec::new() }, before: std::collections::VecDeque::new(), size: 0, most } }
    pub fn clear(&mut self) { *self = Self::new(self.most) }
    pub fn len(&self) -> usize { self.before.len() + self.now.is_some() as usize }
    /// The bytes that the older moments take.
    pub fn size(&self) -> usize { self.size }
    /// Only while `ready`.
    pub unsafe fn remember(&mut self) {
        take(&mut self.next);
        if let Some(old) = &mut self.now {
            let mut small = Vec::new();
            pack(difference(&old.body, &self.next.body), &mut small);
            self.size += small.len() + old.head.len() * 8;
            self.before.push_back((std::mem::take(&mut old.head), old.body.len(), small));
            while self.size > self.most { let Some(x) = self.before.pop_front() else { break }; self.size -= x.2.len() + x.0.len() * 8; }
            std::mem::swap(old, &mut self.next);
        } else { self.now = Some(std::mem::take(&mut self.next)); }
    }
    /// Only while `ready`: to the newest moment, which is then forgotten. False: there is none.
    pub unsafe fn back(&mut self) -> bool {
        let Some(now) = self.now.take() else { return false };
        if let Some((head, size, small)) = self.before.pop_back() {
            self.size -= small.len() + head.len() * 8;
            let longest = size.max(now.body.len());
            if let Some(d) = unpack(&small, longest.div_ceil(8)) {
                let mut body = Vec::with_capacity(longest + 8);
                body.extend(words(&now.body).chain(std::iter::repeat(0)).zip(d).flat_map(|(a, b)| (a ^ b).to_le_bytes()));
                body.truncate(size);
                self.now = Some(State { head, body });
            }
        }
        put(&now)
    }
}
fn difference<'a>(a: &'a [u8], b: &'a [u8]) -> impl Iterator<Item = u64> + 'a {
    let n = a.len().max(b.len()).div_ceil(8);
    words(a).chain(std::iter::repeat(0)).zip(words(b).chain(std::iter::repeat(0))).take(n).map(|(a, b)| a ^ b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn what_is_packed_comes_out_again() {
        let mut seed = 7u64;
        for size in [0usize, 1, 7, 8, 9, 800, 4001] {
            let body: Vec<u8> = (0..size).map(|i| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); if i / 60 % 3 == 0 { (seed >> 40) as u8 } else { 0 } }).collect();
            let s = State { head: vec![1, 2, 3], body };
            let file = s.to_file();
            assert!(State::from_file(&file).unwrap() == s, "{size}");
            for cut in [0, 5, 16, 30, file.len().saturating_sub(3)] { if let Some(x) = State::from_file(&file[..cut.min(file.len())]) { assert!(x.body.len() == size); } }
        }
    }
}
