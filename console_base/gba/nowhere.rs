//! On the GBA the memory at address 0 is there, so a game that uses a null pointer goes on: a read gives some number, a write does nothing.
//! Here such an access would end the program. This makes a read give 0 and a write do nothing, only in the game's thread and only for low addresses.
//! Every place in the program that does it is remembered once: `places()`. A null function is still a crash.
#![allow(static_mut_refs)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

const END: usize = 0x10_0000;
/// For the app: any address that does not exist gives 0 too, as a GBA never stops for one. Off when looking for mistakes, so that they are found. Android only.
pub static FORGIVE: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);
static SEEN: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];
static BASE: AtomicUsize = AtomicUsize::new(0);
thread_local! { static GAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

fn remember(at: usize) {
    for s in &SEEN { if s.load(Relaxed) == at { return } if s.compare_exchange(0, at, Relaxed, Relaxed).is_ok() || s.load(Relaxed) == at { return } }
}
/// Offsets in the program or library, for llvm-symbolizer.
pub fn places() -> Vec<usize> { SEEN.iter().map(|s| s.load(Relaxed)).take_while(|s| *s != 0).map(|s| s.wrapping_sub(BASE.load(Relaxed))).collect() }

/// Call this in the game's thread.
pub fn guard() {
    GAME.with(|g| g.set(true));
    if !READY.swap(true, Relaxed) { unsafe { system::install() } }
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod system {
    use super::*;
    use std::cell::Cell;
    extern "system" { fn AddVectoredExceptionHandler(first: u32, f: unsafe extern "system" fn(*const Both) -> i32) -> usize; fn GetModuleHandleW(n: usize) -> usize; }
    #[repr(C)] struct Both { record: *const Record, context: *mut u8 }
    #[repr(C)] struct Record { code: u32, flags: u32, next: usize, at: usize, n: u32, info: [usize; 15] }
    /// The access is done here instead. Empty again after each one.
    static mut SPARE: [u64; (UNDER + END) / 8 + 8] = [0; (UNDER + END) / 8 + 8];
    /// A register can also hold a little less than 0, with the rest in the instruction.
    const UNDER: usize = 0x1_0000;
    unsafe fn spare() -> usize { SPARE.as_ptr() as usize + UNDER }
    thread_local! { static STEP: Cell<(usize, u64, usize)> = const { Cell::new((0, 0, 0)) }; }
    pub unsafe fn install() { BASE.store(GetModuleHandleW(0), Relaxed); AddVectoredExceptionHandler(1, handle); }

    /// The register an instruction counts its address from, or None.
    unsafe fn base(mut p: *const u8) -> Option<usize> {
        let mut next = || { let b = *p; p = p.add(1); b };
        let (mut b, mut high) = (next(), 0);
        while matches!(b, 0x66 | 0xF2 | 0xF3 | 0xF0) { b = next(); }
        if b & 0xF0 == 0x40 { high = (b & 1) as usize; b = next(); }
        match b {
            0x0F => { b = next(); if b == 0x38 || b == 0x3A { next(); } }
            0xC5 => { next(); next(); }
            0xC4 => { high = (next() >> 5 & 1 ^ 1) as usize; next(); next(); }
            _ => {}
        }
        let m = next();
        let (kind, mut r) = (m >> 6, m & 7);
        if kind == 3 { return None; }
        if r == 4 { r = next() & 7; }
        if kind == 0 && r == 5 { return None; }
        Some(r as usize + high * 8)
    }
    unsafe extern "system" fn handle(e: *const Both) -> i32 {
        let (r, c) = (&*(*e).record, (*e).context);
        let flags = c.add(0x44) as *mut u32;
        if r.code == 0x8000_0004 {
            let (reg, old, at) = STEP.with(|s| s.replace((0, 0, 0)));
            if reg == 0 { return 0; }
            let slot = c.add(reg) as *mut u64;
            if *slot == old.wrapping_add(spare() as u64) { *slot = old; }  // unless the instruction has put its result there
            core::ptr::write_bytes((spare() + at) as *mut u8, 0, 64);
            *flags &= !0x100;
            return -1;
        }
        if r.code != 0xC000_0005 || r.info[0] > 1 || r.info[1] >= END || !GAME.with(|g| g.get()) { return 0; }
        let Some(reg) = base(r.at as *const u8) else { return 0 };
        let reg = 0x78 + reg * 8;
        let slot = c.add(reg) as *mut u64;
        if (*slot).wrapping_add(UNDER as u64) >= (UNDER + END) as u64 { return 0; }
        remember(r.at);
        STEP.with(|s| s.set((reg, *slot, r.info[1])));
        *slot = (*slot).wrapping_add(spare() as u64);
        *flags |= 0x100;  // stop again after this one instruction
        -1
    }
}

#[cfg(all(target_os = "android", target_arch = "aarch64"))]
mod system {
    use super::*;
    use std::ffi::{c_char, c_int, c_void};
    #[repr(C)] #[derive(Clone, Copy)] struct Action { flags: c_int, handler: usize, mask: u64, restorer: usize }
    #[repr(C)] struct Info { name: *const c_char, base: usize, symbol: *const c_char, at: usize }
    extern "C" { fn sigaction(signal: c_int, new: *const Action, old: *mut Action) -> c_int; fn dladdr(at: *const c_void, out: *mut Info) -> c_int; }
    static mut OLD: Action = Action { flags: 0, handler: 0, mask: 0, restorer: 0 };
    pub unsafe fn install() {
        let mut i = Info { name: core::ptr::null(), base: 0, symbol: core::ptr::null(), at: 0 };
        dladdr(install as *const c_void, &mut i);
        BASE.store(i.base, Relaxed);
        sigaction(11, &Action { flags: 0x0800_0004, handler: handle as usize, mask: 0, restorer: 0 }, &mut OLD);  // on its own stack, with details
    }
    unsafe extern "C" fn handle(signal: c_int, info: *const u8, context: *mut u8) {
        let at = *(info.add(16) as *const usize);
        let (pc, sp) = (*(context.add(176 + 264) as *const usize), *(context.add(176 + 256) as *const usize));
        // Not for a jump to nowhere, and not when the stack is full.
        let any = FORGIVE.load(Relaxed) && pc != at && at.abs_diff(sp) > 0x1_0000;
        if (at < END || any) && GAME.with(|g| g.get()) && skip(context.add(176)) { return; }
        // Somebody else's: do what would have happened without us.
        if OLD.handler > 1 { core::mem::transmute::<usize, unsafe extern "C" fn(c_int, *const u8, *mut u8)>(OLD.handler)(signal, info, context); } else { sigaction(11, &OLD, core::ptr::null_mut()); }
    }
    unsafe fn skip(m: *mut u8) -> bool {
        let regs = m.add(8) as *mut u64;
        let pc = m.add(264) as *mut u64;
        if *pc < END as u64 { return false; }  // a null function
        let op = *(*pc as *const u32);
        let (rt, rt2, rn, vector) = ((op & 31) as usize, (op >> 10 & 31) as usize, (op >> 5 & 31) as usize, op >> 26 & 1 != 0);
        let empty = |r: usize| {
            if !vector { if r < 31 { *regs.add(r) = 0; } return; }
            let mut p = m.add(288);
            while *(p as *const u32) != 0 {
                if *(p as *const u32) == 0x4650_8001 { core::ptr::write_bytes(p.add(16 + r * 16), 0, 16); return; }
                p = p.add(*(p.add(4) as *const u32) as usize);
            }
        };
        let mut step = 0i64;
        match op >> 27 & 7 {
            5 => {  // two registers
                if op >> 22 & 1 != 0 { empty(rt); empty(rt2); }
                if op >> 23 & 1 != 0 && op >> 25 & 1 == 0 { let size = if vector { 4 << (op >> 30) } else { 4 << (op >> 31) }; step = (((op << 10) as i32 >> 25) * size) as i64; }
            }
            7 => {  // one register
                let kind = op >> 22 & 3;
                if if vector { kind & 1 != 0 } else { kind != 0 } { empty(rt); }
                if op >> 24 & 1 == 0 && op >> 21 & 1 == 0 && op >> 10 & 1 == 1 { step = ((op << 11) as i32 >> 23) as i64; }
            }
            1 if op >> 24 & 0x3F == 8 => if op >> 22 & 1 != 0 { empty(rt); },
            1 if vector && op >> 23 & 1 == 0 => if op >> 22 & 1 != 0 { empty(rt); },  // one vector from the plain address
            _ => return false,
        }
        if step != 0 && rn < 31 { *regs.add(rn) = (*regs.add(rn)).wrapping_add(step as u64); }
        remember(*pc as usize);
        *pc += 4;
        true
    }
}

#[cfg(not(any(all(windows, target_arch = "x86_64"), all(target_os = "android", target_arch = "aarch64"))))]
mod system { pub unsafe fn install() {} }

#[cfg(test)]
mod tests {
    #[test] fn a_null_pointer_reads_as_zero() {
        super::guard();
        let null = |at: usize| std::hint::black_box(at);
        unsafe {
            for at in [0x1E22, 4, 0x4000] {
                let (b, h, w, d) = (null(at) as *mut u8, null(at) as *mut u16, null(at) as *mut u32, null(at) as *mut [u64; 4]);
                h.write_unaligned(7); w.write_unaligned(9); d.write_unaligned([1; 4]); *b += 1;
                assert_eq!((b.read_volatile(), h.read_unaligned() as i32, w.read_unaligned(), d.read_unaligned()), (0, 0, 0, [0; 4]), "{at:x}");
            }
        }
        assert!(!super::places().is_empty());
    }
}
