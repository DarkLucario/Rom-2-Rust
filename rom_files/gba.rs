//! The memory of the GBA, or of the DS's main processor, for programs that were ported from a ROM. Copied into the project by the pipeline: do not change it there.
//!
//! The port keeps every value at the address where the original has it, so each function can be compared with the ROM.
//! `Check` does that: it replays what `rom_engine/record.c` wrote down.
#![allow(clippy::all)]
use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// The console is a DS. The pipeline sets this when it copies the file into the project of a DS game.
pub const NDS: bool = false;
const EWRAM: usize = if NDS { 0x40_0000 } else { 0x40000 };
/// Only the DS: fast memory for code.
const ITCM: usize = EWRAM + 0x8000;
const IO: usize = ITCM + if NDS { 0x8000 } else { 0 };
const PALETTE: usize = IO + if NDS { 0x2020 } else { 0x400 };
const VRAM: usize = PALETTE + if NDS { 0x800 } else { 0x400 };
const OAM: usize = VRAM + if NDS { 0x1A_4000 } else { 0x18000 };
const SAVE: usize = OAM + if NDS { 0x800 } else { 0x400 };
const ALL: usize = SAVE + if NDS { 0 } else { 0x10000 };
/// The DS's video memory as its main processor sees it: address, size, place. record.c has the same.
const VIDEO: [(u32, u32, usize); 5] = [(0x0600_0000, 0x80000, 0), (0x0620_0000, 0x20000, 0x80000), (0x0640_0000, 0x40000, 0xA0000), (0x0660_0000, 0x20000, 0xE0000), (0x0680_0000, 0xA4000, 0x100000)];
/// What one look at the memory takes on average, with the instructions around it, and one call.
const LOOK: u64 = 9;
const CALL: u64 = 20;
const STACK: u32 = 0x0300_7F00;
/// The pseudo-C calls the return address so. Games only put it into error messages.
#[allow(non_upper_case_globals)]
pub const in_lr: u32 = 0x0FF1;

/// Any whole number, so that addresses and values need no casts.
pub trait Word: Copy {
    fn word(self) -> u32;
}
macro_rules! word { ($($t:ty)*) => { $(impl Word for $t { #[inline] fn word(self) -> u32 { self as u32 } })* } }
word!(u8 i8 u16 i16 u32 i32 u64 i64 usize isize bool);

/// Shifts as the console does them: 32 or more gives 0, or only the sign for `asr`.
pub fn shl(v: impl Word, n: impl Word) -> u32 { v.word().checked_shl(n.word() & 255).unwrap_or(0) }
pub fn lsr(v: impl Word, n: impl Word) -> u32 { v.word().checked_shr(n.word() & 255).unwrap_or(0) }
pub fn asr(v: impl Word, n: impl Word) -> i32 { v.word() as i32 >> (n.word() & 255).min(31) }
/// Two values side by side, as in the pseudo-C: the first one is the upper half.
pub fn concat44(high: impl Word, low: impl Word) -> u64 { (high.word() as u64) << 32 | low.word() as u64 }
pub fn concat22(high: impl Word, low: impl Word) -> u32 { high.word() << 16 | low.word() & 0xFFFF }
pub fn concat11(high: impl Word, low: impl Word) -> u16 { ((high.word() & 0xFF) << 8 | low.word() & 0xFF) as u16 }

/// A ported function: its arguments are the registers and then the stack.
pub type Ported = fn(&mut Gba, &[u32]) -> u64;
/// An interpreter fallback invoked for unported guest targets (bit 0 = Thumb).
pub type Fallback = fn(&mut Gba, u32, &[u32]) -> u64;

/// What goes on beside the program: screen, timers, sound, save chip, interrupts. `rom2rust console` writes one, src/console/. A test has none.
pub trait Beside: Send {
    fn ram_irq(&self) -> Option<fn(&mut Gba, u32, u32)> { None }
    /// A register that changes with time: its 16 bits now. None: it is as in the memory.
    fn read(&self, m: &Gba, a: u32) -> Option<u32>;
    /// The program has written to a register.
    fn written(&mut self, m: &mut Gba, a: u32, size: u32, v: u32);
    /// Everything until `m.clock` happens, and `m.next` becomes the time of what comes next. `halt`: time goes on until there is an interrupt.
    fn turn(&mut self, m: &mut Gba, halt: bool);
    /// The program starts, or starts again: the registers are as the BIOS leaves them.
    fn begin(&mut self, m: &mut Gba);
    /// The interrupts to serve now, or 0. The console asks again after each one.
    fn interrupt(&mut self, m: &mut Gba) -> u16;
    fn served(&mut self, m: &mut Gba, which: u16);
    /// A save chip of the kind EEPROM: bits go in all at once, and come out one by one.
    fn save_in(&mut self, bits: &[u8]);
    fn save_out(&mut self) -> u32;
    /// A save chip in the 0x0E/0x0F region (SRAM or Flash). None/false keeps default memory access.
    fn save_read(&self, _a: u32) -> Option<u32> { None }
    fn save_write(&mut self, _a: u32, _v: u8) -> bool { false }
    /// Continue an in-function Thumb switch, keeping the already pushed return address.
    fn thumb_case(&self) -> Option<Fallback> { None }
    /// Optional ARM7TDMI interpreter fallback for unported targets (bit 0 = Thumb).
    /// Returns `Some(fn)` to run with `m.beside` attached, or `None` to panic as usual.
    fn fallback(&mut self, _entry: u32) -> Option<Fallback> { None }
    /// Optional cartridge GPIO/RTC port at 0x0800_00C4..=0x0800_00C9 (byte offset `0xC4..=0xC9`).
    fn gpio_read(&self, _off: u32) -> Option<u8> { None }
    fn gpio_write(&mut self, _off: u32, _v: u8) -> bool { false }
}

/// What the program panics with when it starts again (SoftReset).
pub struct Reset;

/// Per-instruction bus state. Addresses are guest addresses, never host pointers.
#[derive(Default)]
struct Arm7 {
    pc: u32, next_pc: u32, width: u32,
    origin: u64, began: u64, op: u32, stack: u32,
    data: Cell<u32>,
    prefetched: Cell<u32>,
    dma: Cell<bool>,
    /// Active `(rom_src, rom_end, ram_dst)` mapping while executing a RAM-copied ROM function.
    exec_map: Cell<(u32, u32, u32)>,
}

pub struct Gba {
    arm7: Arm7,
    pub beside: Option<Box<dyn Beside>>,
    /// The time, in cycles of the console's clock. Lifted code advances this at instruction and bus boundaries.
    pub clock: Cell<u64>,
    /// When something happens beside the program.
    pub next: u64,
    /// Where the function for interrupts is, while it runs.
    serving: u32,
    /// The save chip is an EEPROM, so nothing is where other chips would be.
    serial: bool,
    pointed: Cell<bool>,
    rom: Vec<u8>,
    /// Only the DS: the parts of the program, with their addresses. They are in `memory` too, where they can change.
    parts: Vec<(u32, Vec<u8>)>,
    /// Only the DS: the overlays that are there now, code that takes turns at the same addresses. Address, length and number.
    overlays: Vec<(u32, u32, u32)>,
    memory: Vec<u8>,
    /// The end of the free stack. `local` takes space from it.
    pub sp: u32,
    back: Option<u64>,
    /// The processor's flags N Z C V (bits 3 to 0) after a call. A few functions answer with them.
    pub flags: u32,
    /// r0 to r12, for the few functions, written by hand, that take or give something in registers that are not meant for it.
    pub kept: [u32; 13],
    /// Finds the port of the function at an address: `rom_calls::ported`.
    pub ported: fn(u32) -> Option<Ported>,
    /// Whether the function at an address is Thumb code: `rom_calls::thumb`. Only the interpreter fallback asks, as a direct call names no mode.
    pub thumb: fn(u32) -> Option<bool>,
    /// Runtime DMA copies from ROM into RAM (`(dst, end, src)`), so dynamically loaded ARM code dispatches to its ported ROM address.
    cpu_copies: std::cell::RefCell<Vec<(usize, [u8; 32], Option<(Ported, u32)>)>>,
    copied_code: Vec<(u32, u32, u32)>,
    // A bounded execution history for replay diagnostics. No allocation on the call path.
    pub trace: Option<Box<dyn FnMut(u32,u32,u32,u32,u32,u64) + Send>>,
    pub trace_frame: u32,
    trace_function: u32,
    recent: [u32; 16],
    cursor: usize,
    /// Told of every write to a hardware register or the save chip: address, size, value.
    pub hardware: Option<Box<dyn FnMut(u32, u32, u32) + Send>>,
    test: Option<Box<Replay>>,
}

fn place(a: u32) -> Option<usize> {
    let at = a as usize;
    if NDS {
        return Some(match a >> 24 {
            1 => ITCM + (at & 0x7FFF),
            2 => at & (EWRAM - 1),
            3 => EWRAM + (at & 0x7FFF),
            4 if at & 0xFF_FFFF < 0x2000 => IO + (at & 0x1FFF),
            4 if at & 0xFF_FFE0 == 0x10_0000 => IO + 0x2000 + (at & 0x1F),
            5 => PALETTE + (at & 0x7FF),
            6 => VIDEO.iter().find(|v| a.wrapping_sub(v.0) < v.1).map(|v| VRAM + v.2 + (a - v.0) as usize)?,
            7 => OAM + (at & 0x7FF),
            _ => return None,
        });
    }
    Some(match a >> 24 {
        2 => at & (EWRAM - 1),
        3 => EWRAM + (at & 0x7FFF),
        4 if at & 0xFF_FFFF < 0x400 => IO + (at & 0x3FF),
        5 => PALETTE + (at & 0x3FF),
        6 => VRAM + if at & 0x1FFFF >= 0x18000 { (at & 0x1FFFF) - 0x8000 } else { at & 0x1FFFF },
        7 => OAM + (at & 0x3FF),
        14 | 15 => SAVE + (at & 0xFFFF),
        _ => return None,
    })
}

fn address(p: usize) -> u32 {
    if NDS {
        return match p {
            p if p < EWRAM => 0x0200_0000 + p as u32,
            p if p < ITCM => 0x0300_0000 + (p - EWRAM) as u32,
            p if p < IO => 0x01FF_8000 + (p - ITCM) as u32,
            p if p < IO + 0x2000 => 0x0400_0000 + (p - IO) as u32,
            p if p < PALETTE => 0x0410_0000 + (p - IO - 0x2000) as u32,
            p if p < VRAM => 0x0500_0000 + (p - PALETTE) as u32,
            p if p < OAM => { let v = VIDEO.iter().rev().find(|v| p - VRAM >= v.2).unwrap(); v.0 + (p - VRAM - v.2) as u32 }
            p => 0x0700_0000 + (p - OAM) as u32,
        };
    }
    (match p {
        p if p < EWRAM => 0x0200_0000 + p,
        p if p < IO => 0x0300_0000 + p - EWRAM,
        p if p < PALETTE => 0x0400_0000 + p - IO,
        p if p < VRAM => 0x0500_0000 + p - PALETTE,
        p if p < OAM => 0x0600_0000 + p - VRAM,
        p if p < SAVE => 0x0700_0000 + p - OAM,
        p => 0x0E00_0000 + p - SAVE,
    }) as u32
}

fn is_hardware(p: usize) -> bool { (IO..PALETTE).contains(&p) || p >= SAVE }

impl Gba {
    /// `rom` is the whole file. A program for the link cable (`base` 0x02000000) is in RAM, a cartridge (0x08000000) is not.
    /// For the DS it is the memory after the start, which the pipeline writes: address, length and bytes of each part, filled up to 4.
    pub fn new(rom: Vec<u8>, base: u32, ported: fn(u32) -> Option<Ported>) -> Gba {
        let mut memory = vec![0; ALL];
        let in_ram = NDS || base == 0x0200_0000;
        let mut parts = Vec::new();
        if NDS {
            let word = |at: usize| rom.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
            let mut from = 0;
            while let (Some(a), Some(n)) = (word(from), word(from + 4)) {
                let (n, p) = (n as usize, place(a).expect("a part of the program is where no memory is"));
                let bytes = &rom[from + 8..from + 8 + n];
                memory[p..p + n].copy_from_slice(bytes);
                parts.push((a, bytes.to_vec()));
                from += 8 + n.next_multiple_of(4);
            }
        } else if in_ram {
            let n = rom.len().min(EWRAM);
            memory[..n].copy_from_slice(&rom[..n]);
        }
        Gba { arm7: Arm7::default(), trace: None, trace_frame: 1, trace_function: 0, recent: [0; 16], cursor: 0, beside: None, clock: Cell::new(0), next: u64::MAX, serving: 0, serial: false, pointed: Cell::new(false), rom: if in_ram { Vec::new() } else { rom }, parts, overlays: Vec::new(), memory, sp: STACK, back: None, flags: 0, kept: [0; 13], ported, thumb: |_| None, cpu_copies: Default::default(), copied_code: Vec::new(), hardware: None, test: None }
    }

    // Total bus cycles, including the transfer itself. A 32-bit Game Pak
    // access always has a sequential second halfword.
    fn bus(&self, a: u32, size: u32, seq: bool) -> u32 {
        let region = a >> 24;
        let halves = if size == 4 { 2 } else { 1 };
        match region {
            2 => (16 - ((self.raw(0x0400_0212) >> 8) & 15)) * halves,
            5 | 6 => halves,
            8..=13 => {
                let control = self.raw(0x0400_0204);
                let bank = (region - 8) / 2;
                let shift = [2, 5, 8][bank as usize];
                let n = [5,4,3,9][((control >> shift) & 3) as usize];
                let s = if control & (4 << shift) != 0 { 2 } else { (2 << bank) + 1 };
                (if seq { s } else { n }) + (halves - 1) * s
            }
            14 | 15 => [5,4,3,9][(self.raw(0x0400_0204) & 3) as usize],
            _ => 1,
        }
    }

    fn idle_bus(&self, cycles: u32) {
        if (8..=13).contains(&(self.arm7.pc >> 24)) && self.raw(0x0400_0204) & 0x4000 != 0 {
            let capacity = 8 * self.bus(self.arm7.pc,2,true);
            self.arm7.prefetched.set((self.arm7.prefetched.get() + cycles).min(capacity));
        }
    }

    /// True once lifted instruction-boundary timing is active.
    pub fn timed(&self) -> bool { self.arm7.width != 0 }
    /// The loaded cartridge ROM bytes (empty for RAM-loaded link-cable images).
    pub fn rom_bytes(&self) -> &[u8] { &self.rom }

    /// Enter the next executed guest instruction, including instructions whose
    /// arithmetic the Rust generator folded away. An actual redirect refills
    /// both pipeline slots in the destination instruction set.
    #[inline]
    fn exec_pc(&self, pc: u32) -> u32 {
        let (s, e, d) = self.arm7.exec_map.get();
        if s != 0 && pc >= s && pc < e { d.wrapping_add(pc - s) } else { pc }
    }

    pub fn arm7_step(&mut self, pc: u32, thumb: bool, op: u32, rs: u32) {
        if self.beside.is_none() { return; }
        let pc = self.exec_pc(pc);
        // The optimiser can fold literal pool values or discard restores of
        // dead registers. Complete the corresponding guest bus transfers.
        let prev = self.arm7.op;
        if self.arm7.width == 2 && prev & 0xf800 == 0x4800 && self.arm7.data.get() == 0 {
            let pool = (self.arm7.pc.wrapping_add(4) & !3).wrapping_add((prev & 255) * 4);
            self.arm7_data(pool, 4, true);
        }
        if self.arm7.width == 2 && prev & 0xfe00 == 0xbc00 {
            for i in self.arm7.data.get()..(prev & 0x1ff).count_ones() {
                self.arm7_data(self.arm7.stack.wrapping_add(i * 4), 4, true);
            }
        }
        let width = if thumb { 2 } else { 4 };
        let seq = self.bus(pc,width,true);
        let nonseq = self.bus(pc,width,false);
        let mut elapsed = 0;
        if self.arm7.width != 0 && (self.arm7.next_pc != pc || self.arm7.width != width) {
            elapsed += nonseq + seq;
            self.arm7.prefetched.set(0);
        }
        self.clock.set(self.clock.get() + elapsed as u64);
        if self.clock.get() >= self.next { self.turn(false); }
        let pair = thumb && op & 0xf800 == 0xf000;
        self.arm7.began = self.clock.get().saturating_sub(self.arm7.origin);
        self.arm7.op = op;
        self.arm7.stack = self.sp;
        self.arm7.pc = pc;
        self.arm7.width = width;
        self.arm7.next_pc = pc.wrapping_add(if pair { 4 } else { width });
        self.arm7.data.set(0);
        let fetch = if pair { 2*seq } else { seq };
        let credit = self.arm7.prefetched.get().min(fetch.saturating_sub(1));
        self.arm7.prefetched.set(self.arm7.prefetched.get() - credit);
        let mul = if thumb { op & 0xffc0 == 0x4340 } else { op & 0x0fc0_00f0 == 0x90 || op & 0x0f80_00f0 == 0x0080_0090 };
        let mut cost = fetch - credit;
        if mul {
            let long = !thumb && op & (1 << 23) != 0;
            let signed = !long || op & (1 << 22) != 0;
            let bits = if signed { rs.leading_zeros().max(rs.leading_ones()) } else { rs.leading_zeros() };
            let internal = 4 - (bits / 8).min(3) + long as u32 + (!thumb && op & (1 << 21) != 0) as u32;
            cost = nonseq + internal;
            self.idle_bus(internal);
        } else if (thumb && matches!(op >> 6, 0x102..=0x104 | 0x107)) ||
            (!thumb && op & 0x0e00_0090 == 0x10 && op & 0x0fff_fff0 != 0x012f_ff10) {
            cost += 1; // register-specified shift
            self.idle_bus(1);
        }
        self.clock.set(self.clock.get() + cost as u64);
    }

    pub fn arm7_data(&self, address: u32, width: u32, read: bool) {
        let t = &self.arm7;
        if t.dma.get() { return; }
        let address = self.exec_pc(address);
        if t.width == 0 {
            self.clock.set(self.clock.get() + LOOK);
            return;
        }
        let first = t.data.get() == 0;
        t.data.set(t.data.get()+1);
        let cycles = self.bus(address,width,!first) + (read && first) as u32;
        let mut now = self.clock.get() + cycles as u64;
        if first {
            now = now + self.bus(t.pc,t.width,false) as u64 - self.bus(t.pc,t.width,true) as u64;
        }
        if address >> 24 >= 8 { t.prefetched.set(0); } else { self.idle_bus(cycles); }
        self.clock.set(now);
    }

    fn load(&self, a: u32, size: u32) -> u32 {
        let a = a & !(size - 1);
        self.arm7_data(a,size,true);
        if let Some(b) = &self.beside {
            if a >> 24 == 13 {
                return 1; // the save chip is ready
            }
            if a >> 24 >= 14 {
                if self.serial {
                    return u32::MAX >> (32 - size * 8); // nothing is there when the save chip is an EEPROM. Some games look, to notice a copied cartridge
                }
                if let Some(v) = b.save_read(a) {
                    return if size == 4 { v } else { v & ((1 << (size * 8)) - 1) };
                }
            }
            if a >> 24 == 4 {
                let part = |a: u32| match a {
                    0x0400_0800 | 0x0400_0802 => self.raw(0x0400_0210 + (a & 2)),
                    0x0400_0210 | 0x0400_0212 => 0,
                    _ => b.read(self, a).unwrap_or_else(|| self.peek(a, 2)),
                };
                return if size == 4 { part(a) | part(a + 2) << 16 } else { part(a & !1) >> ((a & 1) * 8) & ((1 << (size * 8)) - 1) };
            }
        }
        if !NDS && (0x0800_0000..0x0E00_0000).contains(&a) {
            if (0x0800_00C4..=0x0800_00C9).contains(&a) {
                if let Some(b) = &self.beside {
                    if let Some(first) = b.gpio_read(a - 0x0800_0000) {
                        let mut v = first as u32;
                        for i in 1..size {
                            let off = a + i - 0x0800_0000;
                            let byte = if (0xC4..=0xC9).contains(&off) { b.gpio_read(off).unwrap_or(0) } else { 0 };
                            v |= (byte as u32) << (i * 8);
                        }
                        return v;
                    }
                }
            }
            let at = (a & 0x1FF_FFFF) as usize;
            return self.rom.get(at..at + size as usize).map_or(0, |b| b.iter().rev().fold(0, |v, b| v << 8 | *b as u32));
        }
        let Some(p) = place(a) else {
            if self.test.as_ref().is_some_and(|t| !t.loose) {
                self.wrong(format!("The port reads at 0x{a:08x}. There is no memory."));
            }
            return 0;
        };
        let wide = if p >= SAVE { 1 } else { size as usize }; // the save chip has 8 wires
        let mut v = (p..p + wide).rev().fold(0, |v, q| v << 8 | self.byte(q) as u32);
        if p >= SAVE {
            v *= 0x0101_0101;
        }
        if let Some(t) = &self.test {
            let mut look = t.look.borrow_mut();
            look.used += 1;
            if look.used > 40_000_000 {
                drop(look);
                self.wrong("The port never ends: it reads memory over and over.".into());
            }
            if is_hardware(p) && !(NDS && a & !15 == 0x0400_00E0) { // the DS has room there for numbers to fill memory with: nothing changes it
                let n = look.polled.entry(a).or_insert(0);
                *n += 1;
                if *n > 32 {
                    v = mix(a, *n);
                }
            }
            for q in p..p + wide {
                if !t.known[q] && !(self.sp..STACK).contains(&address(q)) && look.strange.len() < 4 {
                    look.strange.push(address(q));
                }
            }
        }
        if size == 4 { v } else { v & ((1 << (size * 8)) - 1) }
    }

    /// In a test, what the original never looked at has a value that is easy to notice. The free stack holds the same garbage as the original's.
    fn byte(&self, p: usize) -> u8 {
        match &self.test {
            Some(t) if !t.known[p] => match address(p).wrapping_sub(STACK - 0x600) as i32 {
                // The recorder gives more room to functions with big lists on the stack. The count goes below 0 there.
                at if at < 0x600 && (at >= 0 || (t.lowest..STACK).contains(&address(p))) => (mix(t.number, (at >> 2) as u32) >> (at & 3) * 8) as u8,
                _ => mix(p as u32, 77) as u8,
            },
            _ => self.memory[p],
        }
    }

    fn put(&mut self, p: usize, v: u8) {
        if let Some(t) = &mut self.test {
            t.before.entry(p).or_insert(if t.known[p] { Some(self.memory[p]) } else { None });
            if !t.known[p] {
                t.known[p] = true;
                t.touched.push(p);
            }
        }
        self.memory[p] = v;
    }

    fn store(&mut self, a: u32, v: u32, mut size: u32) {
        let a = a & !(size - 1);
        if let Some(trace) = &mut self.trace {
            if (2..=7).contains(&(a>>24)) {
                trace(self.trace_frame,self.trace_function,a,size,v & (u32::MAX >> (32-size*8)),self.arm7.began);
            }
        }
        self.arm7_data(a,size,false);
        if self.beside.is_some() {
            if (0x0400_0210..0x0400_0214).contains(&a) { return; }
            if (0x0400_0800..0x0400_0804).contains(&a) {
                if a + size == 0x0400_0804 {
                    self.set_raw(0x0400_0212, (v >> ((size-1)*8) & 0xff) << 8);
                }
                return;
            }
        }
        if (0x0800_00C4..=0x0800_00C9).contains(&a) && self.beside.is_some() {
            let mut handled = false;
            if let Some(mut b) = self.beside.take() {
                for i in 0..size {
                    let off = a + i - 0x0800_0000;
                    if (0xC4..=0xC9).contains(&off) {
                        handled |= b.gpio_write(off, (v >> (i * 8)) as u8);
                    }
                }
                self.beside = Some(b);
            }
            if handled {
                if let Some(told) = &mut self.hardware {
                    told(a, size, v);
                }
                return;
            }
        }
        let Some(mut p) = place(a) else {
            if self.test.is_some() {
                self.wrong(format!("The port writes 0x{v:x} to 0x{a:08x}. Nothing can be written there."));
            }
            return;
        };
        if is_hardware(p) {
            if p >= SAVE && self.serial {
                return;
            }
            if p >= SAVE {
                size = 1;
                if let Some(mut b) = self.beside.take() {
                    let handled = b.save_write(a, v as u8);
                    self.beside = Some(b);
                    if handled {
                        if let Some(told) = &mut self.hardware {
                            told(a, 1, v & 0xFF);
                        }
                        return;
                    }
                }
            }
            let v = if size == 4 { v } else { v & ((1 << (size * 8)) - 1) };
            // DMA starts only on a rising enable bit. A sound driver can
            // clear repeat/timing while still enabled before disabling DMA.
            // Replaying that write as a new copy injects 16 bytes into a FIFO.
            let enabled = self.beside.is_some() && (IO + 0xB0..IO + 0xE0).contains(&p)
                && (p + size as usize - IO - 0xB0) % 12 == 0
                && self.memory[p + size as usize - 1] & 0x80 != 0;
            if self.test.is_some() {
                self.check_hardware(a, size, v);
            }
            for i in 0..size as usize {
                let mut byte = (v >> (i * 8)) as u8;
                let reg = p + i;
                // DMAxCNT_H low byte (0xBA/0xC6/0xD2/0xDE): bits 0..4 do not exist on GBA and read as zero.
                if !NDS && (IO + 0xBA..=IO + 0xDE).contains(&reg) && (reg - (IO + 0xBA)) % 12 == 0 {
                    byte &= 0xE0;
                }
                self.memory[reg] = byte;
                if let Some(t) = &mut self.test {
                    if !t.known[reg] {
                        t.known[reg] = true;
                        t.touched.push(reg);
                    }
                }
            }
            if let Some(told) = &mut self.hardware {
                told(a, size, v);
            }
            if let Some(mut b) = self.beside.take() {
                b.turn(self, false);
                b.written(self, a, size, v);
                self.beside = Some(b);
            }
            for c in 0..4 {
                if !enabled && p < PALETTE && (p..p + size as usize).contains(&(IO + 0xB0 + c * 12 + 11)) {
                    self.dma(c);
                }
            }
            if self.beside.is_some() && a & 0xFFF_FFF0 == 0x400_0200 {
                self.serve();
            }
            return;
        }
        let mut v = v;
        if size == 1 && p >= PALETTE {
            if NDS || p >= VRAM + 0x10000 {
                return; // sprites and their pictures have no single bytes
            }
            p &= !1;
            v = (v & 0xFF) * 0x101;
            size = 2;
        }
        for i in 0..size as usize {
            self.put(p + i, (v >> (i * 8)) as u8);
        }
    }

    /// A copy that starts at once. The other kinds wait for the screen or the sound: `hardware` hears of them.
    fn dma(&mut self, channel: usize) {
        let r = IO + 0xB0 + channel * 12;
        let word = |m: &Gba, p: usize| u32::from_le_bytes(m.memory[p..p + 4].try_into().unwrap());
        let (mut from, mut to, count, control) = (word(self, r), word(self, r + 4), word(self, r + 8) & 0xFFFF, word(self, r + 8) >> 16);
        if control & 0x8000 == 0 || control & if NDS { 0x3800 } else { 0x3000 } != 0 {
            return;
        }
        let n = match (channel, count) { _ if NDS => match count | (control & 0x1F) << 16 { 0 => 0x20_0000, n => n }, (3, 0) => 0x10000, (3, n) => n, (_, n) if n & 0x3FFF != 0 => n & 0x3FFF, _ => 0x4000 };
        self.copy(&mut from, &mut to, n, control);
        self.memory[r + 11] &= 0x7F;
        if let Some(mut b) = self.beside.take() {
            b.written(self, 0x0400_00BA + channel as u32 * 12, 2, control & 0x7FFF | 0x1_0000);
            self.beside = Some(b);
        }
    }

    /// The copying hardware at work. Both addresses move on.
    pub fn copy(&mut self, from: &mut u32, to: &mut u32, n: u32, control: u32) {
        let size = if control & 0x400 != 0 { 4 } else { 2 };
        let step = |how: u32| match how & 3 { 1 => 0u32.wrapping_sub(size), 2 => 0, _ => size };
        let (src0, dst0, step_from, step_to) = (*from, *to, control >> 7 & 3, control >> 5 & 3);
        let start = self.clock.get();
        let chip = self.beside.is_some();
        let mut bits = Vec::new();
        let timed = chip && self.arm7.width != 0;
        let began = self.arm7.began;
        let data = self.arm7.data.get();
        let sequential = (self.bus(src0,size,true) + self.bus(dst0,size,true)) as u64;
        // The first transfer starts at the bus handoff. The two internal
        // cycles delay CPU resumption, not the first visible write.
        let mut beat = start;
        for index in 0..n {
            if timed {
                self.clock.set(beat);
                if beat >= self.next {
                    // Timers and LCD advance while the CPU is stalled. IRQ
                    // delivery waits until the transfer releases the bus.
                    let mut b = self.beside.take().unwrap();
                    b.turn(self, false);
                    self.beside = Some(b);
                    beat = self.clock.get().max(beat);
                }
                self.arm7.began = beat.saturating_sub(self.arm7.origin);
                beat += if index == 0 {
                    (self.bus(src0,size,false) + self.bus(dst0,size,false)) as u64
                } else { sequential };
            }
            let was_dma = if timed { self.arm7.dma.replace(true) } else { false };
            let v = if chip && *from >> 24 == 13 { self.beside.as_mut().unwrap().save_out() } else { self.load(*from, size) };
            if chip && *to >> 24 == 13 { bits.push(v as u8 & 1) } else { self.store(*to, v, size) }
            if timed { self.arm7.dma.set(was_dma); }
            *from = from.wrapping_add(step(control >> 7));
            *to = to.wrapping_add(step(control >> 5));
        }
        if !bits.is_empty() {
            self.beside.as_mut().unwrap().save_in(&bits);
        }
        if chip && matches!(dst0 >> 24, 2 | 3) && n > 0 {
            let (dst_a, dst_end) = (dst0 & !(size - 1), (dst0 & !(size - 1)).wrapping_add(n * size));
            if step_to == 0 || step_to == 3 {
                self.copied_code.retain(|&(d, e, _)| e <= dst_a || d >= dst_end);
                if (0x0800_0000..0x0E00_0000).contains(&src0) && step_from == 0 {
                    self.copied_code.push((dst_a, dst_end, src0 & !(size - 1)));
                }
            }
        }
        let duration = if self.arm7.width != 0 && n > 0 {
            self.arm7.prefetched.set(0);
            2 + (self.bus(src0,size,false) + self.bus(dst0,size,false)) as u64
              + (n-1) as u64 * (self.bus(src0,size,true) + self.bus(dst0,size,true)) as u64
        } else { n as u64 * size as u64 };
        if timed && n > 0 {
            self.arm7.began = began;
            self.arm7.data.set(data);
            self.clock.set(beat + 2);
        } else { self.clock.set(start + duration); }
    }

    // ---- Time, when there is a console around the program

    /// Something beside the program may be due.
    #[inline]
    fn pass(&mut self) {
        if self.arm7.width == 0 { self.clock.set(self.clock.get() + CALL); }
        if self.clock.get() >= self.next {
            self.turn(false);
        }
    }

    fn turn(&mut self, halt: bool) {
        if let Some(mut b) = self.beside.take() {
            b.turn(self, halt);
            self.beside = Some(b);
            self.serve();
        }
    }

    /// Run the program's function for interrupts, as the BIOS does: its address is in the last word of the memory.
    fn is_ram_irq(&self, entry: u32) -> bool {
        if entry & 3 != 0 || !(0x0300_0000..=0x0300_7e00).contains(&entry) { return false; }
        let mut saved = false;
        let mut switches = 0;
        for offset in (0..512).step_by(4) {
            let op = self.peek(entry + offset, 4);
            saved |= offset < 64 && op & 0x0fff_0fff == 0x014f_0000;
            if op & 0x0fff_fff0 == 0x0129_f000 { switches += 1; }
            if op == 0xe12f_ff1e { return saved && switches >= 2; }
        }
        false
    }

    fn serve(&mut self) {
        while let Some(mut b) = self.beside.take() {
            let which = b.interrupt(self);
            self.beside = Some(b);
            if which == 0 {
                return;
            }
            let (sp, kept, flags, back) = (self.sp, self.kept, self.flags, self.back.take());
            // Such a function puts these back at its end. Some do it in code that only an address in a register leads to, which nobody finds.
            let (allowed, all) = (self.peek(0x0400_0200, 2), self.peek(0x0400_0208, 2));
            let function = self.real(self.peek(0x0300_7FFC, 4));
            self.pointed.set(false);
            let target = function & !1;
            let f = self.mapped(target);
            self.sp = (sp - 64) & !7;
            let outer = std::mem::replace(&mut self.serving, target);
            let was_dma = self.arm7.dma.replace(false);
            if let Some(f) = f {
                f(self, &[]);
            } else if let Some(dispatch) = self.beside.as_ref().and_then(|b| b.ram_irq())
                .filter(|_| self.is_ram_irq(function)) {
                dispatch(self, function, sp);
            } else if self.try_fallback(function, &[], self.sp).is_none() {
                panic!("The function for interrupts at 0x{function:08x} is not ported yet.");
            }
            self.arm7.dma.set(was_dma);
            self.serving = outer;
            (self.sp, self.kept, self.flags, self.back) = (sp, kept, flags, back);
            self.set_raw(0x0400_0200, allowed);
            self.set_raw(0x0400_0208, all);
            let mut b = self.beside.take().unwrap();
            b.served(self, which);
            self.beside = Some(b);
        }
    }

    /// Run the program from its start-up code with this console around it, until the console stops it by a panic of its own. That one is the result.
    pub fn play(&mut self, start: u32, beside: Box<dyn Beside>) -> Box<dyn std::any::Any + Send> {
        self.beside = Some(beside);
        self.serial = self.rom.windows(8).any(|w| w == b"EEPROM_V");
        self.memory.fill(0);
        loop {
            (self.sp, self.next, self.back, self.serving) = (STACK, 0, None, 0);
            let mut b = self.beside.take().unwrap();
            self.arm7 = Arm7::default();
            b.begin(self);
            self.arm7.origin = self.clock.get();
            self.beside = Some(b);
            match catch_unwind(AssertUnwindSafe(|| { self.call(start, &[]); })) {
                Ok(()) => return Box::new("the program is over"),
                Err(e) if !e.is::<Reset>() => return e,
                _ => self.memory[IO - 0x200..PALETTE].fill(0), // a restart leaves the rest to the program
            }
        }
    }

    /// 16 bits as they are in the memory, and without anyone hearing of it.
    pub fn raw(&self, a: u32) -> u32 { self.peek(a, 2) }
    pub fn set_raw(&mut self, a: u32, v: u32) {
        let p = place(a).unwrap();
        self.memory[p..p + 2].copy_from_slice(&(v as u16).to_le_bytes());
    }
    /// The memory from this address on. It stays where it is as long as this `Gba` lives.
    pub fn from(&mut self, a: u32) -> *mut u8 { let p = place(a).unwrap(); &mut self.memory[p] }

    /// Programs read a number at an address that does not fit its size byte by byte. The decompiler shows that as one read.
    fn read(&self, a: u32, size: u32) -> u32 { if a % size == 0 { self.load(a, size) } else { (0..size).map(|i| self.load(a + i, 1) << (i * 8)).sum() } }
    fn write(&mut self, a: u32, v: u32, size: u32) {
        if a % size == 0 {
            self.store(a, v, size);
        } else {
            (0..size).for_each(|i| self.store(a + i, v >> (i * 8) & 0xFF, 1));
        }
    }

    /// What the processor's own instructions do at an address that does not fit the size: they turn the bytes of the number around, or write to the place before it.
    /// `lift.rs` writes these. Some games count on it, one to find out whether it runs from a copied cartridge.
    /// The DS's main processor only turns whole words. For halves the lowest bit of the address does not count.
    pub fn load16(&self, a: impl Word) -> u32 { let a = a.word(); if NDS { return self.load(a, 2) } self.load(a, 2).rotate_right((a & 1) * 8) }
    pub fn load16s(&self, a: impl Word) -> u32 { let a = a.word(); if NDS || a & 1 == 0 { self.load(a, 2) as u16 as i16 as u32 } else { self.load(a, 1) as u8 as i8 as u32 } }
    pub fn load32(&self, a: impl Word) -> u32 { let a = a.word(); self.load(a, 4).rotate_right((a & 3) * 8) }
    pub fn store16(&mut self, a: impl Word, v: impl Word) { self.store(a.word(), v.word(), 2) }
    pub fn store32(&mut self, a: impl Word, v: impl Word) { self.store(a.word(), v.word(), 4) }

    pub fn u8(&self, a: impl Word) -> u8 { self.load(a.word(), 1) as u8 }
    pub fn i8(&self, a: impl Word) -> i8 { self.load(a.word(), 1) as i8 }
    pub fn u16(&self, a: impl Word) -> u16 { self.read(a.word(), 2) as u16 }
    pub fn i16(&self, a: impl Word) -> i16 { self.read(a.word(), 2) as i16 }
    pub fn u32(&self, a: impl Word) -> u32 { self.read(a.word(), 4) }
    pub fn i32(&self, a: impl Word) -> i32 { self.u32(a) as i32 }
    pub fn set8(&mut self, a: impl Word, v: impl Word) { self.store(a.word(), v.word(), 1) }
    pub fn set16(&mut self, a: impl Word, v: impl Word) { self.write(a.word(), v.word(), 2) }
    pub fn set32(&mut self, a: impl Word, v: impl Word) { self.write(a.word(), v.word(), 4) }

    /// Room for a local variable or list that needs an address. It is free again when the function returns.
    pub fn local(&mut self, bytes: impl Word) -> u32 {
        self.sp -= (bytes.word() + 3) & !3;
        self.sp
    }

    /// Call the function at this address: a function pointer, or one of `rom_calls`. The result has r0 in its lower half and r1 in the upper one.
    pub fn recent_calls(&self) -> impl Iterator<Item = u32> + '_ {
        let (head, tail) = self.recent.split_at(self.cursor);
        tail.iter().chain(head).copied().filter(|a| *a != 0)
    }

    /// Puts an overlay of a DS into memory, in the place of those that are there. `file` has its address, its length and its bytes.
    pub fn overlay(&mut self, number: u32, file: &[u8]) {
        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let (a, n) = (word(0), word(4));
        let (p, bytes) = (place(a).expect("the overlay is where no memory is"), &file[8..8 + n as usize]);
        self.memory[p..p + n as usize].copy_from_slice(bytes);
        let parts = &mut self.parts;
        self.overlays.retain(|x| {
            let stays = x.0 + x.1 <= a || a + n <= x.0;
            if !stays { parts.retain(|p| p.0 != x.0); }
            stays
        });
        self.overlays.push((a, n, number));
        self.parts.push((a, bytes.to_vec()));
    }

    /// The lists in rom_calls know a function of an overlay by a number of its own. This is that number, by the overlays that are there now. The pipeline's roms.rs has the same rule.
    #[inline]
    fn number(&self, a: u32) -> u32 {
        self.overlays.iter().find(|x| a.wrapping_sub(x.0) < x.1).map_or(a, |x| (64 + x.2) << 22 | a & 0x3F_FFFF)
    }

    #[inline]
    fn mapped_with_origin(&self, a: u32) -> Option<(Ported, (u32, u32, u32))> {
        if let Some(f) = (self.ported)(self.number(a)) {
            return Some((f, (0, 0, 0)));
        }
        if self.beside.is_none() || !matches!(a >> 24, 2 | 3) {
            return None;
        }
        if let Some((f, map)) = self.copied_code.iter().rev().find(|&&(d, e, _)| a >= d && a < e)
            .and_then(|&(d, e, s)| (self.ported)(s + (a - d)).map(|f| (f, (s, s + (e - d), d)))) {
            return Some((f, map));
        }
        self.mapped_cpu_copy(a).map(|(f, s)| (f, (s, s.saturating_add(0x1000), a)))
    }

    #[inline]
    fn mapped(&self, a: u32) -> Option<Ported> {
        self.mapped_with_origin(a).map(|(f, _)| f)
    }

    /// Resolve a CPU-copied ROM function residing in EWRAM/IWRAM (e.g. stack-copied waitstate/SRAM helpers).
    /// Only fires when `self.ported` and DMA `copied_code` both miss during full-game replay, and requires a unique 32-byte match in ROM.
    fn mapped_cpu_copy(&self, a: u32) -> Option<(Ported, u32)> {
        if self.rom.len() < 32 {
            return None;
        }
        let p = place(a)?;
        let probe = self.memory.get(p..p + 32)?;
        if probe.iter().all(|&b| b == probe[0]) {
            return None;
        }
        // Cache misses too: an IRQ dispatcher may live only in RAM. Check
        // the full signature on every hit because RAM overlays can change.
        if let Some(&(_, _, result)) = self.cpu_copies.borrow().iter()
            .find(|(ram, bytes, _)| *ram == p && bytes == probe) {
            return result;
        }
        let result = self.find_cpu_copy(probe);
        let mut cache = self.cpu_copies.borrow_mut();
        cache.retain(|&(ram, _, _)| ram != p);
        if cache.len() == 64 { cache.remove(0); }
        cache.push((p, probe.try_into().unwrap(), result));
        result
    }

    fn find_cpu_copy(&self, probe: &[u8]) -> Option<(Ported, u32)> {
        let first = &probe[..4];
        let mut matched: Option<(Ported, u32)> = None;
        let mut i = 0;
        while i + 32 <= self.rom.len() {
            if &self.rom[i..i + 4] == first && &self.rom[i..i + 32] == probe {
                if let Some(addr) = 0x0800_0000u32.checked_add(i as u32)
                    && let Some(f) = (self.ported)(addr)
                {
                    if matched.is_some() {
                        // Two distinct ported functions share these 32 bytes; refuse to guess.
                        return None;
                    }
                    matched = Some((f, addr));
                }
            }
            i += 2;
        }
        matched
    }

    /// Look up a ported function (including DMA-copied RAM code) for interpreter bridging.
    pub fn lookup_ported(&self, a: u32) -> Option<Ported> {
        self.mapped(a)
    }

    /// The address with bit 0 set when the function is known to be Thumb code, also where the program copied it to.
    fn with_mode(&self, raw: u32) -> u32 {
        let a = raw & !1;
        let known = (self.thumb)(self.number(a)).or_else(|| {
            let &(d, _, s) = self.copied_code.iter().rev().find(|&&(d, e, _)| a >= d && a < e)?;
            (self.thumb)(s + (a - d))
        });
        raw | (known == Some(true)) as u32
    }

    fn try_fallback(&mut self, raw: u32, arguments: &[u32], sp: u32) -> Option<u64> {
        let raw = self.with_mode(raw);
        let fb = {
            let mut b = self.beside.take()?;
            let fb = b.fallback(raw);
            self.beside = Some(b);
            fb
        }?;
        let a = raw & !1;
        self.recent[self.cursor] = a;
        self.cursor = (self.cursor + 1) & 15;
        let old_sp = std::mem::replace(&mut self.sp, sp);
        let parent = std::mem::replace(&mut self.trace_function, a);
        let r = fb(self, raw, arguments);
        self.trace_function = parent;
        self.sp = old_sp;
        Some(r)
    }

    #[inline]
    fn dispatch(&mut self, a: u32, f: Option<Ported>) -> Ported {
        self.recent[self.cursor] = a;
        self.cursor = (self.cursor + 1) & 15;
        f.unwrap_or_else(|| panic!("The function at 0x{a:08x} is not ported yet. Recent calls: {:08x?}", self.recent_calls().collect::<Vec<_>>()))
    }

    pub fn call(&mut self, function: impl Word, arguments: &[u32]) -> u64 {
        let raw = function.word();
        let a = raw & !1;
        if self.test.is_some() {
            return self.check_call(a, arguments, false);
        }
        self.pass();
        let found = self.mapped_with_origin(a);
        if found.is_none() {
            if let Some(r) = self.try_fallback(raw, arguments, self.sp) {
                return r;
            }
        }
        let (f, map) = (found.map(|x| x.0), found.map_or((0, 0, 0), |x| x.1));
        let f = self.dispatch(a, f);
        let sp = self.sp;
        let old_map = self.arm7.exec_map.replace(map);
        let parent = std::mem::replace(&mut self.trace_function, a);
        let r = f(self, arguments);
        self.trace_function = parent;
        self.arm7.exec_map.set(old_map);
        self.sp = sp;
        r
    }

    // ---- For ports that the pipeline writes by itself (lift.rs). They use the stack as the original does.

    /// What a register holds that nobody gave anything in. Some functions save it, and a few use it by mistake. A test has the original's garbage.
    pub fn left_over(&self, register: u32) -> u32 { self.test.as_ref().map_or(self.kept[register as usize & 15], |t| mix(t.number, register + 5000) | 0x4000_0000) }

    /// The stack is used down to here.
    pub fn lowest(&mut self, sp: u32) { self.sp = self.sp.min(sp); }

    /// An argument on the stack. Another lifted function has put it there already, a port that was written by hand has not.
    pub fn argument(&mut self, offset: u32, value: u32) {
        if self.test.is_none() {
            self.set32(self.sp + offset, value);
        }
    }

    /// Enter a lifted callee from the instruction interpreter. The callee
    /// may return both registers via gives() even when its Rust type is void.
    pub fn from_cpu(&mut self, f: Ported, registers: &[u32]) -> u64 {
        let saved = (self.sp, self.kept, self.back.take());
        self.sp = registers[13];
        self.kept.copy_from_slice(&registers[..13]);
        let mut args = [0u32; 20];
        args[..4].copy_from_slice(&registers[..4]);
        for (i, slot) in args[4..].iter_mut().enumerate() {
            *slot = self.peek(self.sp.wrapping_add(i as u32 * 4), 4);
        }
        let r = f(self, &args);
        let result = self.back.take().unwrap_or(r);
        (self.sp, self.kept, self.back) = saved;
        result
    }

    /// The end of a function: r0 and r1. Both are kept, as the pseudo-C does not know of every result.
    pub fn gives(&mut self, r0: u32, r1: u32) -> u64 {
        self.back = Some((r1 as u64) << 32 | r0 as u64);
        (r1 as u64) << 32 | r0 as u64
    }

    /// A pointer to one of these bridges in RAM means the function 4 bytes on.
    pub fn over(&self, function: u32, bridges: &[u32]) -> u32 { if bridges.contains(&(function & !1)) { (function & !1) + 4 } else { function } }

    /// The bytes of the DS program as they are in the cartridge.
    fn part(&self, a: u32, size: usize) -> Option<u32> {
        let (from, bytes) = self.parts.iter().find(|x| (a.wrapping_sub(x.0) as usize) < x.1.len())?;
        let at = (a - from) as usize;
        Some(bytes.get(at..at + size)?.iter().rev().fold(0, |v, b| v << 8 | *b as u32))
    }

    /// Where a function pointer leads: some point to code that only jumps on.
    pub fn real(&self, mut function: u32) -> u32 {
        self.pointed.set(true);
        // Resolving a target inspects the image. These are host lookups,
        // not data bus accesses executed by the guest.
        let inspect = |a: u32, size: usize| {
            if NDS {
                return self.part(a, size).unwrap_or(0);
            }
            let at = (a & 0x01ff_ffff) as usize;
            self.rom.get(at..at+size).map_or(0,|b|b.iter().rev().fold(0,|v,b|v<<8 | *b as u32))
        };
        for _ in 0..4 {
            let a = function & !3;
            if if NDS { self.part(a, 4).is_none() } else { !(0x0800_0000..0x0E00_0000).contains(&a) } {
                break;
            }
            let (one, two) = (inspect(a, 4), inspect(a + 4, 4));
            function = match one {
                _ if function & 3 == 1 && one & 0xFFFF == 0x4778 => a + 4,                       // bx pc
                _ if function & 1 != 0 => {                                                       // ldr r4,[constant]; bx r4
                    let at = function & !1;
                    let (load, jump) = (inspect(at, 2), inspect(at + 2, 2));
                    if load & 0xF800 != 0x4800 || jump != 0x4700 | (load >> 8 & 7) << 3 {
                        break;
                    }
                    inspect((at + 4 & !3) + (load & 0xFF) * 4, 4)
                }
                _ if function & 3 != 0 => break,
                0x0200_4778 => a + 4, // ARM entry to the same Thumb bx pc bridge
                _ if one >> 24 == 0xEA => a.wrapping_add(8).wrapping_add((one << 8) as i32 as u32 >> 6 | if one >> 23 & 1 != 0 { 0xFC00_0000 } else { 0 }), // b
                0xE51F_F004 => two,                                                               // ldr pc
                0xE59F_C000 if two == 0xE12F_FF1C => inspect(a + 8, 4),                          // ldr r12; bx r12
                _ if one & 0xFFFF_0000 == 0xE59F_0000 && two == 0xE12F_FF10 | (one >> 12 & 15) => inspect(a + 8 + (one & 0xFFF), 4), // ldr rN,[pc,#imm]; bx rN
                _ => break,
            };
        }
        function
    }

    /// Call a function with all registers. `takes` (from rom_calls) tells which of them, and what on the stack, are its arguments.
    pub fn reach<const N: usize>(&mut self, sp: u32, function: u32, registers: [u32; N], takes: fn(u32) -> &'static [(bool, u8, u8)]) -> u64 {
        let a = function & !1;
        let pointed = self.pointed.take(); // before an interrupt can come
        // LDR Rd,[Rn,#imm]; MOV pc,Rd preserves Thumb even for an even address.
        // Capture this before pass() can dispatch an interrupt and change the last opcode.
        let case = pointed && self.arm7.width == 2 && self.arm7.op & 0xffc7 == 0x4687
            && (0x0800_0002..0x0e00_0000).contains(&self.arm7.pc)
            && self.rom.get(((self.arm7.pc - 2) & 0x1ff_ffff) as usize..)
                .is_some_and(|b| b.len() >= 2 && u16::from_le_bytes([b[0], b[1]]) & 0xf807
                    == (0x6800 | (self.arm7.op as u16 >> 3 & 7)))
            && a.abs_diff(self.arm7.pc) < 0x10000
            && (0x0800_0000..0x0e00_0000).contains(&a);
        let mut arguments = [0; 20];
        let list = takes(self.number(a));
        for (to, &(stack, at, size)) in arguments.iter_mut().zip(list) {
            let v = if stack { self.peek(sp + at as u32, 4) } else { registers.get(at as usize).copied().unwrap_or(0) };
            *to = if size < 4 { v & ((1 << (size * 8)) - 1) } else { v };
        }
        let arguments = &arguments[..list.len().min(20)];
        self.lowest(sp);
        // Through a pointer all registers are given. Any other call names only those that the function is known to take, and `kept` has the rest.
        // Save the caller's `kept` slots so an indirect call inside a callee cannot clobber outer callee-saved registers (e.g. r4..r11).
        let outer_kept = self.kept;
        if pointed {
            self.kept.iter_mut().zip(registers).for_each(|(to, v)| *to = v);
        }
        if self.test.is_some() {
            return self.check_call(a, arguments, pointed);
        }
        self.pass();
        // The end of the function for interrupts, which `serve` does itself. What it calls comes back there through a register.
        let found = self.mapped_with_origin(a);
        let target = found.map(|x| x.0);
        let map = found.map_or((0, 0, 0), |x| x.1);
        if self.serving != 0 && a.wrapping_sub(self.serving) < 0x400 && target.is_none() {
            return (registers[1] as u64) << 32 | registers[0] as u64;
        }
        if target.is_none() {
            let old_kept = self.kept;
            self.kept.iter_mut().zip(registers).for_each(|(to, v)| *to = v);
            let reg_args = &registers[..registers.len().min(4)];
            if let Some(resume) = self.beside.as_ref().filter(|_| case).and_then(|b| b.thumb_case()) {
                let caller = std::mem::replace(&mut self.sp, sp);
                self.back = None;
                let result = resume(self, a | 1, reg_args);
                self.back = None;
                self.sp = caller;
                self.kept = outer_kept;
                return result;
            }
            // A direct call (bl) cannot change the mode, so a function that recovery missed has its caller's. A pointer has it in bit 0.
            let unknown = !pointed && (self.thumb)(self.number(a)).is_none();
            let function = function | (unknown && (self.thumb)(self.number(self.trace_function)) == Some(true)) as u32;
            if let Some(r) = self.try_fallback(function, reg_args, sp) {
                self.kept = old_kept;
                return self.back.take().unwrap_or(r);
            }
            self.kept = old_kept;
        }
        let f = self.dispatch(a, target);
        let before = std::mem::replace(&mut self.sp, sp);
        self.back = None;
        let old_map = self.arm7.exec_map.replace(map);
        let parent = std::mem::replace(&mut self.trace_function, a);
        let r = f(self, arguments);
        self.trace_function = parent;
        self.arm7.exec_map.set(old_map);
        self.sp = before;
        if pointed {
            self.kept = outer_kept;
        }
        self.back.take().unwrap_or(r)
    }

    /// A function of the console's BIOS (swi). Returns the registers r0, r1 and r3.
    pub fn bios(&mut self, number: impl Word, arguments: &[u32]) -> [u32; 3] {
        let n = number.word();
        if self.test.is_some() {
            let r = self.check_call(n, arguments, false);
            return [r as u32, (r >> 32) as u32, self.test.as_ref().unwrap().r3];
        }
        let a = |i: usize| arguments.get(i).copied().unwrap_or(0);
        let mut out = [0; 3];
        self.pass();
        // The DS has other numbers for the same functions. Below are those of the GBA. record.c has the same list.
        let n = if !NDS { n } else {
            match n {
                3 => return out, // waits for so many turns of a loop
                4 | 5 | 11 | 12 | 16 | 17 | 20 | 22 | 24 => n,
                6 => 2,
                9 => 6,
                13 => 8,
                14 => {
                    let sum = (0..a(2)).fold(a(0) & 0xFFFF, |sum, i| (0..8).fold(sum ^ self.load(a(1) + i, 1), |v, _| if v & 1 != 0 { v >> 1 ^ 0xA001 } else { v >> 1 }));
                    return [sum, 0, 0];
                }
                _ => panic!("The BIOS function 0x{n:x} of the DS is not there yet."),
            }
        };
        match n {
            0 if self.beside.is_some() => resume_unwind(Box::new(Reset)),
            // Clear memory: one bit for each part. The stack's end stays.
            1 if self.beside.is_some() => {
                for (bit, from, to) in [(0, 0, EWRAM), (1, EWRAM, IO - 0x200), (2, PALETTE, VRAM), (3, VRAM, OAM), (4, OAM, SAVE)] {
                    if a(0) >> bit & 1 != 0 { self.memory[from..to].fill(0); }
                }
                self.store(0x0400_0000, 0x80, 2); // the picture is off
            }
            2 | 3 if self.beside.is_some() => {
                // Halt/Stop do not return a value. The interrupted loop can
                // keep its event mask in r3 across the software interrupt.
                self.turn(true);
                out = [a(0), a(1), a(3)];
            }
            4 | 5 if self.beside.is_some() => {
                // Waits until one of these has come. The program's function for interrupts notes them at this address.
                let (which, old) = if n == 5 { (1, true) } else { (a(1), a(0) != 0) };
                const NOTED: u32 = 0x0300_7FF8;
                if old {
                    self.set_raw(NOTED, self.raw(NOTED) & !which);
                }
                self.set_raw(0x0400_0208, 1);
                while self.raw(NOTED) & which == 0 {
                    self.turn(true);
                }
                self.set_raw(NOTED, self.raw(NOTED) & !which);
            }
            171 => {} // a message for the developers' machine
            6 | 7 => {
                out = [a(0), a(1), 0];
                let (x, y) = if n == 6 { (a(0) as i32, a(1) as i32) } else { (a(1) as i32, a(0) as i32) };
                if y != 0 {
                    out = [x.wrapping_div(y) as u32, x.wrapping_rem(y) as u32, x.wrapping_div(y).unsigned_abs()];
                }
            }
            8 => out[0] = a(0).isqrt(),
            11 | 12 => {
                let size = if n == 12 || a(2) & 0x400_0000 != 0 { 4 } else { 2 };
                let count = if n == 12 { ((a(2) & 0x1F_FFFF) + 7) & !7 } else { a(2) & 0x1F_FFFF };
                let fill = a(2) >> 24 & 1 != 0;
                for i in 0..count {
                    let v = self.load(if fill { a(0) } else { a(0).wrapping_add(i * size) }, size);
                    self.store(a(1).wrapping_add(i * size), v, size);
                }
            }
            14 | 15 => self.turn_and_stretch(n == 14, a(0), a(1), a(2), a(3)),
            17..=24 if a(0) & 0x0E00_0000 == 0 => {} // the BIOS does not unpack itself
            // Each number is the difference to the one before it: bytes, bytes written in pairs, or 16 bits.
            22..=24 => {
                let (from, size) = (a(0) & !3, if n == 24 { 2 } else { 1 });
                let (mut sum, mut held) = (0u32, 0);
                for i in (0..self.load(from, 4) >> 8).step_by(size as usize) {
                    sum = sum.wrapping_add(self.load(from + 4 + i, size));
                    if n != 23 { self.store(a(1) + i, sum, size) } else if i & 1 != 0 { self.store(a(1) + i - 1, held | (sum & 0xFF) << 8, 2) } else { held = sum & 0xFF }
                }
            }
            19 => self.unpack_huffman(a(0) & !3, a(1)),
            17 | 18 | 20 | 21 => {
                let was_dma = self.arm7.dma.replace(true);
                let head = self.load(a(0), 4);
                let (data, stall) = if n < 20 {
                    self.unpack_lz_timed(a(0) + 4, a(1), (head >> 8) as usize, if n == 17 { 1 } else { 2 }, a(0))
                } else {
                    (self.unpack_runs(a(0) + 4, (head >> 8) as usize), 0)
                };
                if n == 17 || n == 20 {
                    data.iter().enumerate().for_each(|(i, b)| self.set8(a(1) + i as u32, *b));
                } else {
                    data.chunks_exact(2).enumerate().for_each(|(i, b)| self.set16(a(1) + i as u32 * 2, b[0] as u32 | (b[1] as u32) << 8));
                }
                self.arm7.dma.set(was_dma);
                if self.beside.is_some() && stall > 0 {
                    let mut remaining = stall as u64;
                    while remaining > 0 {
                        let before = self.clock.get();
                        let step = (before + remaining).min(self.next.max(before));
                        self.clock.set(step);
                        remaining -= step - before;
                        if self.clock.get() >= self.next {
                            self.turn(false);
                        }
                    }
                }
            }
            25 => {} // SoundBias: no-op in mGBA
            31 => {
                // MidiKey2Freq: matches mGBA's _MidiKey2Freq in bios.c
                let key = self.load(a(0).wrapping_add(4), 4) as f32;
                let exp = (180.0f32 - a(1) as f32 - a(2) as f32 / 256.0f32) / 12.0f32;
                out[0] = (key / exp.exp2()) as u32;
            }
            _ => panic!("The BIOS function {n} is not written yet: add it to gba.rs of the pipeline. Sleep and sound belong to the platform part."),
        }
        out
    }

    fn turn_and_stretch(&mut self, background: bool, mut from: u32, mut to: u32, count: u32, step: u32) {
        for _ in 0..count {
            let (mut o, mut c) = ((0.0, 0.0), (0.0, 0.0));
            if background {
                o = (self.i32(from) as f64 / 256.0, self.i32(from + 4) as f64 / 256.0);
                c = (self.i16(from + 8) as f64, self.i16(from + 10) as f64);
                from += 12;
            }
            let (sx, sy) = (self.i16(from) as f64 / 256.0, self.i16(from + 2) as f64 / 256.0);
            let angle = (self.u16(from + 4) >> 8) as f64 / 128.0 * std::f64::consts::PI;
            let m = [angle.cos() * sx, -angle.sin() * sx, angle.sin() * sy, angle.cos() * sy];
            let step = if background { 2 } else { step };
            for (i, v) in m.iter().enumerate() {
                self.set16(to + step * i as u32, (v * 256.0) as i32);
            }
            from += 8;
            to += if background {
                self.set32(to + 8, ((o.0 - (m[0] * c.0 + m[1] * c.1)) * 256.0) as i32);
                self.set32(to + 12, ((o.1 - (m[2] * c.0 + m[3] * c.1)) * 256.0) as i32);
                16
            } else {
                step * 4
            };
        }
    }

    /// A tree of bytes, then bits that lead through it. The numbers at its ends have 4 or 8 bits.
    fn unpack_huffman(&mut self, from: u32, to: u32) {
        let head = self.load(from, 4);
        let (size, bits, tree) = (head >> 8, head & 15, from + 5);
        assert!(head >> 4 & 15 == 2 && (bits == 4 || bits == 8), "There is no Huffman block at 0x{from:08x}.");
        let (mut from, mut at, mut word, mut seen, mut n) = (tree + self.u8(from + 4) as u32 * 2 + 1, tree, 0, 0, 0);
        while n < size {
            let mut way = self.load(from, 4);
            from += 4;
            for _ in 0..32 {
                let (node, right) = (self.u8(at) as u32, way >> 31);
                way <<= 1;
                at = (at & !1) + (node & 63) * 2 + 2 + right;
                if node & if right != 0 { 0x40 } else { 0x80 } == 0 {
                    continue;
                }
                word |= (self.u8(at) as u32 & ((1 << bits) - 1)) << seen;
                (at, seen) = (tree, seen + bits);
                if seen == 32 {
                    self.store(to + n, word, 4);
                    (word, seen, n) = (0, 0, n + 4);
                    if n >= size {
                        break;
                    }
                }
            }
        }
    }

    fn unpack_lz_timed(&mut self, mut from: u32, mut dest: u32, size: usize, width: u32, header_addr: u32) -> (Vec<u8>, u32) {
        let mut out = Vec::with_capacity(size);
        let pc = self.arm7.pc;
        let prefetch = pc >> 24 >= 8 && self.raw(0x0400_0204) & 0x4000 != 0;
        let n16 = self.bus(pc, 2, false).saturating_sub(1) as i32;
        let s16 = self.bus(pc, 2, true).saturating_sub(1) as i32;
        let mut last_prefetched_pc = 0u32;
        let mut stall_mem = |a: u32, mut wait: i32| {
            if a >= 0x0800_0000 || !prefetch {
                return wait;
            }
            let dist = last_prefetched_pc.wrapping_sub(pc);
            let (prev_loads, max_loads) = if dist < 16 {
                let p = (dist >> 1) as i32;
                (p, 8 - p)
            } else {
                (0, 8)
            };
            let n2s = n16 - s16 + 1;
            let mut stall = s16 + 1;
            let mut loads = 1i32;
            while stall < wait && loads < max_loads {
                stall += s16;
                loads += 1;
            }
            last_prefetched_pc = pc.wrapping_add(2 * (loads + prev_loads - 1) as u32);
            if stall > wait {
                wait = stall;
            }
            wait - n2s - (stall - 1)
        };
        let load_cost = |m: &Gba, a: u32, sz: u32| m.bus(a, sz, false).saturating_sub(1) as i32 + 2;
        let store_cost = |m: &Gba, a: u32, sz: u32| m.bus(a, sz, false).saturating_sub(1) as i32 + 1;
        let mut cycles = 20i32 + stall_mem(header_addr, load_cost(self, header_addr, 4));
        let mut next = |m: &Gba, c: &mut i32, sm: &mut dyn FnMut(u32, i32) -> i32| {
            let a = from;
            from += 1;
            *c += sm(a, load_cost(m, a, 1));
            m.u8(a) as usize
        };
        while out.len() < size {
            cycles += 14;
            let flags = next(self, &mut cycles, &mut stall_mem);
            for bit in (0..8).rev() {
                if out.len() >= size {
                    break;
                }
                cycles += 14 + 18;
                if flags >> bit & 1 == 0 {
                    let b = next(self, &mut cycles, &mut stall_mem) as u8;
                    if width == 2 {
                        if dest & 1 != 0 {
                            let target = dest ^ 1;
                            cycles += stall_mem(target, store_cost(self, target, 2));
                        }
                    } else {
                        cycles += stall_mem(dest, store_cost(self, dest, 1));
                    }
                    out.push(b);
                    dest = dest.wrapping_add(1);
                    continue;
                }
                let (a, b) = (
                    next(self, &mut cycles, &mut stall_mem),
                    next(self, &mut cycles, &mut stall_mem),
                );
                let back = ((a & 15) << 8 | b) + 1;
                if back > out.len() {
                    return (out, cycles.max(0) as u32);
                }
                let mut disp = dest.wrapping_sub(back as u32);
                for _ in 0..(a >> 4) + 3 {
                    cycles += 10;
                    if width == 2 {
                        let src = disp & !1;
                        cycles += stall_mem(src, load_cost(self, src, 2));
                        if dest & 1 != 0 {
                            let target = dest ^ 1;
                            cycles += stall_mem(target, store_cost(self, target, 2));
                        }
                        cycles += 4;
                    } else {
                        cycles += stall_mem(disp, load_cost(self, disp, 1))
                            + stall_mem(dest, store_cost(self, dest, 1));
                    }
                    out.push(out[out.len() - back]);
                    disp = disp.wrapping_add(1);
                    dest = dest.wrapping_add(1);
                }
            }
        }
        out.truncate(size);
        (out, cycles.max(0) as u32)
    }

    fn unpack_runs(&mut self, mut from: u32, size: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(size);
        let mut next = |m: &Gba| { from += 1; m.u8(from - 1) };
        while out.len() < size {
            let flag = next(self) as usize;
            if flag & 0x80 != 0 {
                let v = next(self);
                out.resize(out.len() + (flag & 0x7F) + 3, v);
            } else {
                for _ in 0..=flag {
                    out.push(next(self));
                }
            }
        }
        out.truncate(size);
        out
    }
}

// ---------------------------------------------------------------- The comparison with the ROM

fn mix(a: u32, b: u32) -> u32 {
    let mut a = (a ^ b).wrapping_mul(0x9E37_79B1);
    a ^= a >> 15;
    a = a.wrapping_mul(0x85EB_CA77);
    a ^ a >> 13
}

/// What the original did with one set of inputs, and how far the port has followed it.
struct Replay {
    data: std::sync::Arc<Vec<u8>>,
    at: usize,
    number: u32,                 // of the test case
    lowest: u32,                 // the original's stack: from here to STACK
    known: Vec<bool>,            // memory that has a real value
    touched: Vec<usize>,
    before: std::collections::HashMap<usize, Option<u8>>, // what the port wrote since the last call, and the value from before
    stack: Vec<(u32, u32)>,      // a place on the original's stack, and the same thing on the port's
    look: RefCell<Look>,
    done: Vec<String>,           // for the message
    r3: u32,
    loose: bool,                 // the original read where nothing is
    wrong: RefCell<String>,
}

/// What reading does to the test.
#[derive(Default)]
struct Look {
    used: u64,
    polled: std::collections::HashMap<u32, u32>, // hardware registers: how often each one was read
    strange: Vec<u32>,                           // read by the port, never by the original
}

struct Stop;

impl Replay {
    fn next(&mut self) -> u32 {
        self.at += 4;
        u32::from_le_bytes(self.data[self.at - 4..self.at].try_into().unwrap())
    }
    fn ranges(&mut self) -> Vec<(u32, u8)> {
        let mut out = Vec::new();
        for _ in 0..self.next() {
            let (a, n) = (self.next(), self.next());
            out.extend((0..n).map(|i| (a + i, self.data[self.at + i as usize])));
            self.at += (n as usize + 3) & !3;
        }
        out
    }
    fn on_stack(&self, a: u32) -> bool { (self.lowest..STACK).contains(&a) }
    /// The port's address for a place on the original's stack.
    fn mine(&self, a: u32) -> Option<u32> { self.stack.iter().filter(|s| s.0 <= a).max_by_key(|s| s.0).map(|s| s.1 + (a - s.0)) }
}

impl Gba {
    fn wrong(&self, what: String) -> ! {
        let mut first = self.test.as_ref().unwrap().wrong.borrow_mut();
        if first.is_empty() {
            *first = what;
        }
        drop(first);
        resume_unwind(Box::new(Stop))
    }

    /// The same value, or both are the address of something on their own stack.
    fn equal(&self, original: u32, port: u32) -> bool {
        original == port || self.test.as_ref().unwrap().on_stack(original) && (self.sp..STACK).contains(&port)
    }

    fn peek(&self, a: u32, size: u32) -> u32 { place(a).map_or(0, |p| (0..size as usize).rev().fold(0, |v, i| v << 8 | self.byte(p + i) as u32)) }

    fn check_written(&mut self, original: Vec<(u32, u8)>) {
        let here: std::collections::HashMap<u32, u8> = original.iter().copied().collect();
        let word = |a: u32| (0..4).map(|i| here.get(&(a + i)).map(|b| (*b as u32) << (i * 8))).sum::<Option<u32>>();
        let show = |n: usize| if n > 1 { format!(" ({n} bytes in all)") } else { String::new() };
        let different: Vec<u32> = original.iter().filter(|(a, v)| self.peek(*a, 1) != *v as u32 && !word(a & !3).is_some_and(|w| self.equal(w, self.peek(a & !3, 4)))).map(|x| x.0).collect();
        let t = self.test.as_ref().unwrap();
        if let Some(&a) = different.first() {
            let missed = place(a).is_some_and(|p| !t.before.contains_key(&p));
            let (wide, size) = if word(a & !3).is_some() { (a & !3, 4) } else if here.contains_key(&(a & !1)) && here.contains_key(&(a | 1)) { (a & !1, 2) } else { (a, 1) };
            let want = (0..size).rev().fold(0u32, |v, i| v << 8 | here[&(wide + i)] as u32);
            let got = self.peek(wide, size);
            self.wrong(format!("The memory at 0x{wide:08x} differs{}: the original wrote 0x{want:0w$x}, the port {} 0x{got:0w$x}.", show(different.len()), if missed { "wrote nothing there. It is still" } else { "has" }, w = size as usize * 2));
        }
        let mut extra: Vec<(usize, Option<u8>)> = t.before.iter().map(|x| (*x.0, *x.1)).filter(|&(p, old)| {
            let a = address(p);
            Some(self.memory[p]) != old && !here.contains_key(&a) && !(self.sp..STACK).contains(&a)
        }).collect();
        extra.sort();
        if let Some(&(p, old)) = extra.first() {
            self.wrong(format!("The port writes to 0x{:08x}{}, the original does not: {} became 0x{:02x}.", address(p), show(extra.len()), old.map_or("something that the original never looks at".into(), |v| format!("0x{v:02x}")), self.memory[p]));
        }
        self.test.as_mut().unwrap().before.clear();
    }

    fn name(a: u32) -> String { if a < 256 { format!("the BIOS function 0x{a:x}") } else { format!("FUN_{a:08x}") } }

    fn expected(&mut self, kind: u32, doing: &str) {
        let t = self.test.as_mut().unwrap();
        let (at, got) = (t.at, t.next());
        if got == kind {
            return;
        }
        let next = match got {
            1 => format!("writes 0x{:x} to the hardware register 0x{:08x}", { t.at += 8; t.next() }, { t.at -= 12; t.next() }),
            2 => format!("calls {}", Gba::name(t.next())),
            _ => "is finished".into(),
        };
        t.at = at;
        self.wrong(format!("The port {doing} where the original {next}."));
    }

    fn check_hardware(&mut self, a: u32, size: u32, v: u32) {
        self.expected(1, &format!("writes 0x{v:x} to the hardware register 0x{a:08x}"));
        let t = self.test.as_mut().unwrap();
        t.look.borrow_mut().polled.remove(&a);
        let (wa, ws, wv) = (t.next(), t.next(), t.next());
        if (wa, ws) != (a, size) || !self.equal(wv, v) {
            self.wrong(format!("The port writes 0x{v:x} ({size} bytes) to the hardware register 0x{a:08x} where the original writes 0x{wv:x} ({ws} bytes) to 0x{wa:08x}."));
        }
    }

    /// pointed: called through a pointer, with all registers.
    fn check_call(&mut self, a: u32, arguments: &[u32], pointed: bool) -> u64 {
        let list = |x: &[u32]| x.iter().map(|v| format!("0x{v:x}")).collect::<Vec<_>>().join(", ");
        self.expected(2, &format!("calls {}({})", Gba::name(a), list(arguments)));
        let t = self.test.as_mut().unwrap();
        let target = t.next();
        if target != a {
            self.wrong(format!("The port calls {}({}) where the original calls {}.", Gba::name(a), list(arguments), Gba::name(target)));
        }
        let own = t.ranges();
        self.check_written(own);
        let t = self.test.as_mut().unwrap();
        let (n, counts) = (t.next(), t.next());
        let want: Vec<u32> = (0..n).map(|_| t.next()).collect();
        // Values in r4 to r11, for functions that were written by hand, stand behind the arguments.
        let mut want = want;
        let more: Vec<usize> = (4..12).filter(|r| counts >> (16 + r) & 1 != 0).collect();
        let usual = want.len() - more.len();
        for (i, (w, r)) in want.split_off(usual).into_iter().zip(more).enumerate() {
            // A random pointer can lead to such a function. Then a register that the port never set (0) is what its own caller left there, and says nothing.
            let unset = pointed && self.kept[r] == 0;
            if counts >> (usual + i) & 1 != 0 && !unset && !self.equal(w, self.kept[r]) {
                self.wrong(format!("The port calls {} with 0x{:x} in register r{r}, the original with 0x{w:x}.", Gba::name(a), self.kept[r]));
            }
        }
        let known = (self.ported)(self.number(a)).is_some() || a < 256;
        if known && arguments.len() < want.len() {
            self.wrong(format!("The port calls {} with {} arguments. It takes {}.", Gba::name(a), arguments.len(), want.len()));
        }
        for (i, (&w, &got)) in want.iter().zip(arguments).enumerate() {
            if counts >> i & 1 != 0 && !self.equal(w, got) {
                self.wrong(format!("The port calls {}({}) where the original gives it 0x{w:x} as argument {}.", Gba::name(a), list(arguments), i + 1));
            }
            let t = self.test.as_mut().unwrap();
            if t.on_stack(w) {
                t.stack.retain(|s| s.0 != w);
                t.stack.push((w, got));
            }
        }
        let t = self.test.as_mut().unwrap();
        let (seen, written) = (t.ranges(), t.ranges());
        let there: std::collections::HashMap<u32, u8> = seen.iter().copied().collect();
        for (at, v) in seen {
            let Some(mine) = self.test.as_ref().unwrap().mine(at) else { continue };
            let whole = (0..4).map(|i| there.get(&((at & !3) + i)).map(|b| (*b as u32) << (i * 8))).sum::<Option<u32>>();
            if self.peek(mine, 1) != v as u32 && !whole.is_some_and(|w| self.equal(w, self.peek(mine - (at & 3), 4))) {
                self.wrong(format!("The port calls {}({}) with a local variable that differs: byte {} has 0x{:02x}, in the original 0x{v:02x}.", Gba::name(a), list(arguments), self.offset(mine, arguments), self.peek(mine, 1)));
            }
        }
        for (at, v) in written {
            let to = if self.test.as_ref().unwrap().on_stack(at) { self.test.as_ref().unwrap().mine(at) } else { Some(at) };
            if let Some(p) = to.and_then(place) {
                self.memory[p] = v;
                let t = self.test.as_mut().unwrap();
                if !t.known[p] {
                    t.known[p] = true;
                    t.touched.push(p);
                }
            }
        }
        let t = self.test.as_mut().unwrap();
        let (mut r0, r1, r3) = (t.next(), t.next(), t.next());
        t.r3 = r3;
        self.flags = r3 & 15;
        for i in (0..13).filter(|i| a > 255 && r3 >> (4 + i) & 1 != 0) {
            self.kept[i] = self.test.as_mut().unwrap().next();
        }
        let t = self.test.as_mut().unwrap();
        if t.on_stack(r0) {
            r0 = t.mine(r0).unwrap_or(r0);
        }
        if t.done.len() < 12 {
            t.done.push(format!("{}({}) gave 0x{r0:x}", Gba::name(a), list(arguments)));
        }
        let at = t.at;
        if t.next() == 4 {
            resume_unwind(Box::new(Stop)); // this call never comes back
        }
        t.at = at;
        (r1 as u64) << 32 | r0 as u64
    }

    fn offset(&self, a: u32, arguments: &[u32]) -> String {
        arguments.iter().enumerate().filter(|x| *x.1 <= a && a - x.1 < 0x600).min_by_key(|x| a - x.1).map_or(format!("at 0x{a:08x}"), |(i, v)| format!("{} of argument {}", a - v, i + 1))
    }
}

/// The records of one card: every function with what the original does.
pub struct Check {
    rom: Vec<u8>,
    base: u32,
    records: Vec<u8>,
    ported: fn(u32) -> Option<Ported>,
    folder: std::path::PathBuf,
    overlays: Vec<(u32, Vec<u8>)>,
}

impl Check {
    pub fn new(rom: &str, base: u32, records: &str, ported: fn(u32) -> Option<Ported>) -> Check {
        let read = |p: &str| std::fs::read(p).unwrap_or_else(|e| panic!("{p}: {e}"));
        Check { rom: read(rom), base, records: read(records), ported, folder: std::path::Path::new(rom).with_file_name(""), overlays: Vec::new() }
    }

    /// With these overlays of a DS in memory. Their files are next to the program.
    pub fn overlays(mut self, numbers: &[u32]) -> Check {
        self.overlays = numbers.iter().map(|n| {
            let file = self.folder.join(format!("ov{n:03}.arm9"));
            (*n, std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display())))
        }).collect();
        self
    }

    /// Run the port with every set of inputs. `result` is how many bytes the function returns.
    pub fn run(self, name: &str, function: u32, result: u32, port: Ported) {
        let word = |at: usize| u32::from_le_bytes(self.records[at..at + 4].try_into().unwrap());
        let mut at = 0;
        while word(at) != function {
            at += 8 + word(at + 4) as usize;
        }
        let (mut from, cases, loose) = (16, word(at + 12), &self.records[at + 8..at + 12] == b"ROM2");
        let data = std::sync::Arc::new(self.records[at..at + 8 + word(at + 4) as usize].to_vec());
        assert!(cases > 0, "there are no records of {name}");
        let mut m = Gba::new(self.rom, self.base, self.ported);
        self.overlays.iter().for_each(|(n, file)| m.overlay(*n, file));
        let clean: Vec<u8> = if NDS { m.memory[..IO].to_vec() } else if self.base == 0x0200_0000 { m.memory[..EWRAM].to_vec() } else { Vec::new() };
        let mut known = vec![false; ALL];
        for case in 0..cases {
            let mut t = Replay { data: data.clone(), at: from, number: 0, lowest: 0, known, touched: Vec::new(), before: Default::default(), stack: Vec::new(), look: Default::default(), done: Vec::new(), r3: 0, loose, wrong: Default::default() };
            from += 4 + t.next() as usize;
            t.number = t.next();
            t.lowest = t.next();
            let arguments: Vec<u32> = (0..t.next()).map(|_| t.next()).collect();
            for (a, v) in t.ranges() {
                let p = place(a).unwrap();
                m.memory[p] = v;
                t.known[p] = true;
                t.touched.push(p);
            }
            m.sp = STACK;
            m.test = Some(Box::new(t));
            let end = catch_unwind(AssertUnwindSafe(|| {
                let got = port(&mut m, &arguments);
                m.expected(3, "is finished");
                let t = m.test.as_mut().unwrap();
                let (r0, r1) = (t.next(), t.next());
                let written = t.ranges();
                m.check_written(written);
                let mask = if result >= 4 { u32::MAX } else { (1u32 << (result * 8)) - 1 };
                if result > 0 && !(m.equal(r0 & mask, got as u32 & mask) && (result < 5 || r1 == (got >> 32) as u32)) {
                    let show = |v: u64| if result > 4 { format!("0x{v:x}") } else { format!("0x{:x}", v as u32 & mask) };
                    m.wrong(format!("Return value: the original gives {}, the port {}.", show((r1 as u64) << 32 | r0 as u64), show(got)));
                }
            }));
            let mut t = m.test.take().unwrap();
            if let Err(e) = end {
                let (wrong, strange) = (t.wrong.take(), t.look.take().strange);
                if !(e.is::<Stop>() && wrong.is_empty()) {
                    let inputs = arguments.iter().enumerate().map(|(i, v)| format!("param_{} = 0x{v:x}", i + 1)).collect::<Vec<_>>().join(", ");
                    let before = if t.done.is_empty() { String::new() } else { format!("\nCalls until then: {}", t.done.join("; ")) };
                    let odd = if strange.is_empty() { String::new() } else { format!("\nThe port reads these addresses, the original never does here: {}", strange.iter().map(|a| format!("0x{a:08x}")).collect::<Vec<_>>().join(", ")) };
                    let what = if wrong.is_empty() { "The port panicked (message above). The original did not fail here." } else { &wrong };
                    panic!("{name} differs from the original on test input {case} of {cases}.\n{what}\nInputs: {inputs}{before}{odd}");
                }
            }
            known = std::mem::take(&mut t.known);
            for p in t.touched {
                known[p] = false;
                m.memory[p] = if p < clean.len() { clean[p] } else { 0 };
            }
            for p in IO..PALETTE {
                m.memory[p] = 0;
            }
        }
    }
}
