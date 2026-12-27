//! The original's global variables, written by the pipeline. Do not edit.
//! `gName.get()` points to the value. It starts as zeros here; a test connects it to the original's own memory.
#![allow(non_snake_case, non_upper_case_globals, unused)]
use crate::c_types::*;
use std::sync::atomic::{AtomicPtr, Ordering};
/// Every variable that exists: where it is, its room, and its `Global`.
static MADE: std::sync::Mutex<Vec<(usize, usize, usize)>> = std::sync::Mutex::new(Vec::new());
/// When the console restarts: these variables are zeros again. Nobody may use one meanwhile.
pub unsafe fn fresh() { for (at, size, _) in MADE.lock().unwrap().iter() { unsafe { std::ptr::write_bytes(*at as *mut u8, 0, *size); } } }

/// Variables (0) and the original's tables (1) lie at these places, so that a saved state of the game also fits when the program runs again.
pub const PLACES: [usize; 2] = [0x10_0000_0000, 0x10_4000_0000];
const MOST: usize = 0x1000_0000;
const STEP: usize = 1 << 20;
/// Where it is (1: somewhere else was free, not here), how much is used, and how much is open for use.
static ROOMS: std::sync::Mutex<[(usize, usize, usize); 2]> = std::sync::Mutex::new([(0, 0, 0); 2]);
#[cfg(windows)]
unsafe fn hold(at: usize, open: usize) -> bool {
    unsafe extern "system" { fn VirtualAlloc(at: usize, size: usize, how: u32, access: u32) -> usize; }
    unsafe { if open == 0 { VirtualAlloc(at, MOST, 0x2000, 1) == at } else { VirtualAlloc(at, open, 0x1000, 4) != 0 } }
}
#[cfg(not(windows))]
unsafe fn hold(at: usize, open: usize) -> bool {
    unsafe extern "C" { fn mmap(at: usize, size: usize, access: i32, how: i32, file: i32, from: i64) -> usize; fn munmap(at: usize, size: usize) -> i32; }
    if open != 0 { return true; }
    // New memory that costs nothing until it is used, only if nothing is there.
    let got = unsafe { mmap(at, MOST, 3, 0x10_4022, -1, 0) };
    if got != at && got != usize::MAX { unsafe { munmap(got, MOST); } }
    got == at
}
/// New room, all zeros, that is never given back.
pub fn room(size: usize, align: usize, which: usize) -> *mut u8 {
    let mut all = ROOMS.lock().unwrap();
    let r = &mut all[which];
    if r.0 == 0 { r.0 = if unsafe { hold(PLACES[which], 0) } { PLACES[which] } else { 1 }; }
    let to = r.1 + (size.max(1) + 15 & !15);
    if r.0 > 1 && align <= 16 && to <= MOST && opened(r, to) {
        let at = r.0 + r.1;
        r.1 = to;
        return at as *mut u8;
    }
    r.0 = 1;
    drop(all);
    let layout = std::alloc::Layout::from_size_align(size.max(1), align.max(16)).unwrap();
    // Safety: the size is not 0.
    let new = unsafe { std::alloc::alloc_zeroed(layout) };
    if new.is_null() { std::alloc::handle_alloc_error(layout) }
    new
}
fn opened(r: &mut (usize, usize, usize), to: usize) -> bool {
    if to <= r.2 { return true; }
    let end = to.next_multiple_of(STEP);
    if !unsafe { hold(r.0 + r.2, end - r.2) } { return false; }
    r.2 = end;
    true
}
/// How much of the two places is used. None: one of them was taken, so nothing has a fixed place.
pub fn used() -> Option<[usize; 2]> { let r = ROOMS.lock().unwrap(); (r[0].0 > 1 && r[1].0 != 1).then_some([r[0].1, r[1].1]) }
/// Which variables exist, for a saved state.
pub fn made() -> Vec<(usize, usize, usize)> { MADE.lock().unwrap().clone() }
/// From now on only these variables exist, in the first `used` bytes. The others are made anew when they are asked for. Nobody may use one meanwhile.
pub unsafe fn remade(list: Vec<(usize, usize, usize)>, used: usize) -> bool {
    let mut rooms = ROOMS.lock().unwrap();
    if rooms[0].0 <= 1 || used > MOST || !opened(&mut rooms[0], used) { return false; }
    let before = std::mem::replace(&mut rooms[0].1, used);
    let mut now = MADE.lock().unwrap();
    // Safety: each of these is a `Global`, which is only a pointer, and the memory behind the used part is ours.
    unsafe {
        if before > used { std::ptr::write_bytes((rooms[0].0 + used) as *mut u8, 0, before - used); }
        for m in now.iter() { (*(m.2 as *const AtomicPtr<u8>)).store(std::ptr::null_mut(), Ordering::Release); }
        for m in &list { (*(m.2 as *const AtomicPtr<u8>)).store(m.0 as *mut u8, Ordering::Release); }
    }
    *now = list;
    true
}
/// Where this program itself is in memory: its beginning and its length. That is another place each time it runs.
pub fn program() -> (usize, usize) {
    static IT: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    *IT.get_or_init(|| unsafe {
        #[cfg(windows)]
        {
            unsafe extern "system" { fn GetModuleHandleW(name: *const u16) -> usize; }
            let at = GetModuleHandleW(std::ptr::null());
            let head = at + *((at + 0x3C) as *const u32) as usize;
            (at, *((head + 0x50) as *const u32) as usize)
        }
        #[cfg(not(windows))]
        {
            #[repr(C)] struct Found { file: *const i8, at: usize, name: *const i8, there: usize }
            unsafe extern "C" { fn dladdr(at: usize, to: *mut Found) -> i32; }
            let mut f = Found { file: std::ptr::null(), at: 0, name: std::ptr::null(), there: 0 };
            if dladdr(program as *const () as usize, &mut f) == 0 { return (0, 0); }
            let parts = f.at + *((f.at + 0x20) as *const u64) as usize;
            let (each, count) = (*((f.at + 0x36) as *const u16) as usize, *((f.at + 0x38) as *const u16) as usize);
            let end = (0..count).map(|i| parts + i * each).filter(|p| *(*p as *const u32) == 1).map(|p| (*((p + 0x10) as *const u64) + *((p + 0x28) as *const u64)) as usize).max();
            (f.at, end.unwrap_or(0))
        }
    })
}

#[repr(transparent)]
pub struct Global<T>(AtomicPtr<T>);
impl<T> Global<T> {
    /// C programs read and write past the end of their lists, like item 255 for "none" of a list with 64. On the console that reached other memory without harm.
    /// Here larger variables have room of their own behind them for that.
    const ROOM: usize = { let n = size_of::<T>(); if n < 256 { n } else if n < 0x8000 { 4 * n } else { n + 0x18000 } };
    pub const fn new() -> Self { Self(AtomicPtr::new(std::ptr::null_mut())) }
    pub fn bind(&self, at: *mut T) { self.0.store(at, Ordering::Release) }
    pub fn get(&self) -> *mut T {
        let at = self.0.load(Ordering::Acquire);
        if !at.is_null() { return at; }
        // These are plain C values, for which all zeros is what C starts with.
        let new = room(Self::ROOM, align_of::<T>(), 0).cast::<T>();
        match self.0.compare_exchange(std::ptr::null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => { MADE.lock().unwrap().push((new as usize, Self::ROOM, self as *const Self as usize)); new }
            Err(other) => other,
        }
    }
}
