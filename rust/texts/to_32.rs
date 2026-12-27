/// The original keeps some pointers in 32 bits. Here they have 64. Every 16 MB of our memory that such a pointer leads to gets a number of its own, 0x10 to 0xFF,
/// which takes the place of the upper bits, so two places never look the same. In a test the original only cuts them off, so there these two only convert.
static PLACES: [std::sync::atomic::AtomicUsize; 256] = [const { std::sync::atomic::AtomicUsize::new(0) }; 256];
pub fn testing() -> bool { !STAND_INS.read().unwrap().is_empty() }
const OWN: usize = 0xE000_0000;
/// For a saved state.
pub fn places() -> &'static [std::sync::atomic::AtomicUsize; 256] { &PLACES }
pub fn to_32<T>(p: *const T) -> u32 {
    use std::sync::atomic::Ordering::*;
    let at = p as usize;
    if at <= u32::MAX as usize || testing() { return at as u32; }
    // The program itself is at another place each time it runs, so a number that is in a saved state counts from its beginning.
    let (begin, long) = crate::c_globals::program();
    if at.wrapping_sub(begin) < long && long < OWN { return (OWN + at - begin) as u32; }
    let place = at >> 24;
    let mut i = 0x10;
    while i < OWN >> 24 {
        let there = PLACES[i].load(Acquire);
        if there == place { return (i << 24 | at & 0xFF_FFFF) as u32; }
        if there == 0 {
            // The next one too, because the program may go on from here.
            if PLACES[i].compare_exchange(0, place, AcqRel, Acquire).is_ok() { let _ = PLACES[i + 1].compare_exchange(0, place + 1, AcqRel, Acquire); }
            continue;
        }
        i += 1;
    }
    panic!("too many places in memory for 32-bit addresses")
}
pub fn from_32<T>(v: usize) -> *mut T {
    let low = v as u32 as usize;
    if low >> 12 == 0 || testing() { return v as *mut T; }
    if low >= OWN { let (begin, long) = crate::c_globals::program(); if low - OWN < long { return (begin + low - OWN) as *mut T; } }
    match PLACES[low >> 24].load(std::sync::atomic::Ordering::Acquire) { 0 => v as *mut T, place => (place << 24 | low & 0xFF_FFFF) as *mut T }
}