//! Pure-Rust ARM7TDMI interpreter fallback for unported indirect branches and calls.
//!
//! Disabled by default so strict parity checks (`convert`, `headless`, `android_rom`) still report
//! missing functions immediately. Enable with `ROM2RUST_INTERP_FALLBACK=1` or
//! `headless --interp-fallback` (or `interp::set_enabled(true)`). The generated Android app always enables it.
//!
//! Uses `armv4t` + `cpu` + `exec` (derived from `JRickey/gba-recomp`, MIT OR Apache-2.0).
#![allow(clippy::all)]
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::gba::{Gba, Ported};
use super::armv4t::{self, Op, LR, PC, SP};
use super::cpu::{Cpu, FLAG_C, FLAG_N, FLAG_V, FLAG_Z};
use super::exec::{self, DecodeCache};

/// Sentinel return address outside every valid GBA memory region (4-byte aligned for both ARM and Thumb).
const RETURN_SENTINEL: u32 = 0xFFFF_FFFC;
/// Safety cap against runaway unported loops per fallback call.
const MAX_STEPS: u64 = 50_000_000;

static ENABLED: OnceLock<AtomicBool> = OnceLock::new();
static STATE: OnceLock<Mutex<InterpState>> = OnceLock::new();
static LOG: OnceLock<fn(&str)> = OnceLock::new();

#[derive(Default)]
struct InterpState {
    misses: BTreeMap<u32, u64>,
    cache: Option<DecodeCache>,
}

fn enabled_cell() -> &'static AtomicBool {
    ENABLED.get_or_init(|| {
        let on = std::env::var_os("ROM2RUST_INTERP_FALLBACK")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        AtomicBool::new(on)
    })
}

fn state() -> &'static Mutex<InterpState> {
    STATE.get_or_init(|| Mutex::new(InterpState::default()))
}

/// Returns whether the ARM7TDMI interpreter fallback is currently enabled.
pub fn is_enabled() -> bool {
    enabled_cell().load(Ordering::Relaxed)
}

/// Enable or disable the interpreter fallback at runtime.
pub fn set_enabled(on: bool) {
    enabled_cell().store(on, Ordering::Relaxed);
}

/// Send fallback messages here instead of stderr, which Android discards.
pub fn log_with(log: fn(&str)) {
    let _ = LOG.set(log);
}

fn note(text: &str) {
    match LOG.get() {
        Some(log) => log(text),
        None => eprintln!("{text}"),
    }
}

/// Snapshot of `(guest_entry_with_thumb_bit, hit_count)` for every fallback target executed.
pub fn misses() -> Vec<(u32, u64)> {
    state().lock().unwrap_or_else(|e| e.into_inner()).misses.iter().map(|(&a, &n)| (a, n)).collect()
}

/// Memory bus abstraction consumed by `super::exec` (aligned accesses only).
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn write8(&mut self, addr: u32, value: u8);

    fn read16(&mut self, addr: u32) -> u16 {
        let lo = self.read8(addr) as u16;
        let hi = self.read8(addr.wrapping_add(1)) as u16;
        lo | (hi << 8)
    }

    fn read32(&mut self, addr: u32) -> u32 {
        let lo = self.read16(addr) as u32;
        let hi = self.read16(addr.wrapping_add(2)) as u32;
        lo | (hi << 16)
    }

    fn write16(&mut self, addr: u32, value: u16) {
        self.write8(addr, value as u8);
        self.write8(addr.wrapping_add(1), (value >> 8) as u8);
    }

    fn write32(&mut self, addr: u32, value: u32) {
        self.write16(addr, value as u16);
        self.write16(addr.wrapping_add(2), (value >> 16) as u16);
    }

    fn hle_swi(&mut self, _cpu: &mut Cpu, _num: u32) -> bool { false }
    fn note_unhandled_swi(&mut self, _num: u32) -> bool { false }
    fn note_swi_returned(&mut self) {}
    fn note_fetch(&mut self, _pc: u32) {}
}

/// With the instruction that is read next, when `arm7_step` has counted that already: its address and its code.
struct GbaBus<'a>(&'a mut Gba, Option<(u32, u32)>);
impl GbaBus<'_> {
    fn fetched(&mut self, addr: u32) -> Option<u32> { self.1.take_if(|f| f.0 == addr).map(|f| f.1) }
}

impl Bus for GbaBus<'_> {
    fn read8(&mut self, addr: u32) -> u8 { self.0.u8(addr) }
    fn read16(&mut self, addr: u32) -> u16 { if let Some(op) = self.fetched(addr) { op as u16 } else { self.0.u16(addr) } }
    fn read32(&mut self, addr: u32) -> u32 { if let Some(op) = self.fetched(addr) { op } else { self.0.u32(addr) } }
    fn write8(&mut self, addr: u32, value: u8) { self.0.set8(addr, value); }
    fn write16(&mut self, addr: u32, value: u16) { self.0.set16(addr, value); }
    fn write32(&mut self, addr: u32, value: u32) { self.0.set32(addr, value); }

    fn hle_swi(&mut self, cpu: &mut Cpu, num: u32) -> bool {
        let supported = match num {
            0..=5 => self.0.beside.is_some(),
            6..=8 | 11 | 12 | 14 | 15 | 17..=24 | 171 => true,
            _ => false,
        };
        if !supported {
            return false;
        }
        let out = self.0.bios(num, &cpu.regs[..4]);
        cpu.regs[0] = out[0];
        cpu.regs[1] = out[1];
        cpu.regs[3] = out[2];
        true
    }

    fn note_unhandled_swi(&mut self, num: u32) -> bool {
        note(&format!("FALLBACK: unhandled SWI 0x{num:02x}, ignored (no BIOS image)"));
        true
    }
}

fn record_miss(entry: u32) {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let count = guard.misses.entry(entry).or_insert(0);
    *count += 1;
    if *count == 1 {
        let mode = if entry & 1 != 0 { "Thumb" } else { "ARM" };
        note(&format!("FALLBACK: unported target 0x{:08x} ({mode}), interpreting", entry & !1));
    }
}

fn take_cache() -> DecodeCache {
    state().lock().unwrap_or_else(|e| e.into_inner()).cache.take().unwrap_or_default()
}

fn put_cache(cache: DecodeCache) {
    state().lock().unwrap_or_else(|e| e.into_inner()).cache = Some(cache);
}

fn call_ported(m: &mut Gba, ported: Ported, cpu: &mut Cpu) {
    let r = m.from_cpu(ported, &cpu.regs);
    cpu.regs[0] = r as u32;
    cpu.regs[1] = (r >> 32) as u32;

}

/// Only the short, bank-switching IRQ dispatcher runs on the ARM core.
/// Crossing into a callback requires a native port even in strict mode.
pub fn ram_irq(m: &mut Gba, entry: u32, system_sp: u32) {
    let mut cpu = Cpu::new();
    cpu.regs[SP as usize] = system_sp;
    cpu.regs[4..13].copy_from_slice(&m.kept[4..13]);
    cpu.set_thumb(m.interrupted() & 1 != 0);
    cpu.enter_exception(super::cpu::Exception::Irq, RETURN_SENTINEL);
    cpu.branch = None;
    cpu.regs[PC as usize] = entry;
    // The BIOS saves r0-r3, r12 and lr before invoking the handler.
    cpu.regs[SP as usize] -= 24;
    for _ in 0..4096 {
        let pc = cpu.regs[PC as usize];
        if pc == RETURN_SENTINEL { return; }
        if cpu.thumb() || pc.wrapping_sub(entry) >= 512 {
            let ret = cpu.regs[LR as usize];
            if let Some(ported) = m.lookup_ported(pc) {
                call_ported(m, ported, &mut cpu);
            } else if is_enabled() {
                let saved = (m.sp, m.kept, m.flags);
                m.sp = cpu.regs[SP as usize];
                m.kept.copy_from_slice(&cpu.regs[..13]);
                let r = run(m, pc | cpu.thumb() as u32, &cpu.regs[..4]);
                (m.sp, m.kept, m.flags) = saved;
                cpu.regs[0] = r as u32;
                cpu.regs[1] = (r >> 32) as u32;
            } else {
                panic!("Unported interrupt callback at 0x{pc:08x}");
            }
            cpu.set_thumb(ret & 1 != 0);
            cpu.regs[PC as usize] = ret & !1;
            continue;
        }
        let op = m.raw(pc) | (m.raw(pc + 2) << 16);
        m.arm7_step(pc, false, op, cpu.regs[((op >> 8) & 15) as usize]);
        exec::step(&mut cpu, &mut IrqBus(m, pc, op));
    }
    panic!("IRQ dispatcher at 0x{entry:08x} exceeded its instruction budget");
}

// Fetch was already timed by arm7_step. Data accesses still use the guest bus.
struct IrqBus<'a>(&'a mut Gba, u32, u32);
impl Bus for IrqBus<'_> {
    fn read8(&mut self, a: u32) -> u8 { self.0.u8(a) }
    fn read16(&mut self, a: u32) -> u16 { self.0.u16(a) }
    fn read32(&mut self, a: u32) -> u32 {
        if a == self.1 { self.1 = u32::MAX; self.2 } else { self.0.u32(a) }
    }
    fn write8(&mut self, a: u32, v: u8) { self.0.set8(a, v as u32); }
    fn write16(&mut self, a: u32, v: u16) { self.0.set16(a, v as u32); }
    fn write32(&mut self, a: u32, v: u32) { self.0.set32(a, v); }
}

/// Interpret an unported guest function at `entry` (bit 0 = Thumb).
/// `m.beside` remains attached so IO, interrupts, timers, sound, saves, and ported callees work.
pub fn run(m: &mut Gba, entry: u32, arguments: &[u32]) -> u64 {
    record_miss(entry);
    execute(m, entry, arguments, RETURN_SENTINEL)
}

pub fn thumb_case(m: &mut Gba, entry: u32, arguments: &[u32]) -> u64 {
    execute(m, entry | 1, arguments, crate::gba::in_lr)
}

fn execute(m: &mut Gba, entry: u32, arguments: &[u32], ret_address: u32) -> u64 {

    let mut cpu = Cpu::new();
    cpu.set_thumb(entry & 1 != 0);
    cpu.regs[PC as usize] = entry & !1;
    cpu.regs[LR as usize] = ret_address;
    cpu.regs[4..13].copy_from_slice(&m.kept[4..13]);

    let old_sp = m.sp;
    let mut sp = old_sp & !3;
    // Place arguments[4..] on the guest stack when called via Gba::call with >4 args.
    if arguments.len() > 4 {
        let extra = (arguments.len() - 4) as u32 * 4;
        sp = sp.wrapping_sub(extra);
        for (i, &arg) in arguments[4..].iter().enumerate() {
            m.set32(sp.wrapping_add(i as u32 * 4), arg);
        }
    }
    cpu.regs[SP as usize] = sp;
    for (i, &arg) in arguments.iter().take(4).enumerate() {
        cpu.regs[i] = arg;
    }

    let mut cache = take_cache();
    let mut step = 0;
    let mut frame = m.trace_frame;
    let mut pair = false; // the second half of a long Thumb call comes next
    loop {
        // A switch can continue in the main loop indefinitely. Keep the
        // runaway guard per frame for those continuations.
        if ret_address == crate::gba::in_lr && m.trace_frame != frame {
            step = 0;
            frame = m.trace_frame;
        }
        step += 1;
        let pc = cpu.regs[PC as usize];
        if pc & !1 == ret_address & !1 {
            break;
        }
        if step == MAX_STEPS {
            put_cache(cache);
            let insn = if cpu.thumb() {
                armv4t::decode_thumb(m.u16(pc & !1), pc & !1).disasm()
            } else {
                armv4t::decode_arm(m.u32(pc & !3), pc & !3).disasm()
            };
            panic!("FALLBACK: step limit ({MAX_STEPS}) hit in 0x{:08x} at pc=0x{pc:08x} ({insn})", entry & !1);
        }
        // An interrupt during this instruction puts its own things below the stack of this code.
        m.sp = cpu.regs[SP as usize];
        // It takes as long as the same code in Rust.
        let fetched = (m.timed() && m.beside.is_some()).then(|| {
            let thumb = cpu.thumb();
            let at = pc & if thumb { !1 } else { !3 };
            let op = if thumb { m.quiet32(at & !3) >> ((at & 2) * 8) & 0xFFFF } else { m.quiet32(at) };
            let by = if thumb { op & 7 } else { op >> 8 & 15 };
            if !std::mem::replace(&mut pair, thumb && op & 0xF800 == 0xF000) { m.arm7_step(at, thumb, op, cpu.regs[by as usize]); }
            (at, op)
        });
        let instr = exec::step_hle_cached(&mut cpu, &mut GbaBus(m, fetched), &mut cache);
        // When interpreted code calls a function that IS already ported, jump back to native Rust.
        // BX through a register can tail-call Rust. BX LR returns to the caller.
        let call = match instr.op {
            Op::Branch { link: true, .. } | Op::ThumbBlLow { .. } => true,
            Op::Bx { rm } => rm != LR && cpu.regs[PC as usize] != ret_address & !1,
            _ => false,
        };
        if call && exec::cond_passed(&cpu, instr.cond) {
            let next_pc = cpu.regs[PC as usize] & !1;
            if let Some(ported) = m.lookup_ported(next_pc) {
                let ret = cpu.regs[LR as usize];
                call_ported(m, ported, &mut cpu);
                cpu.set_thumb(ret & 1 != 0);
                cpu.regs[PC as usize] = ret & !1;
            }
        }
    }
    put_cache(cache);

    m.sp = old_sp;
    m.kept[4..13].copy_from_slice(&cpu.regs[4..13]);
    m.flags = (cpu.flag(FLAG_N) as u32) << 3
        | (cpu.flag(FLAG_Z) as u32) << 2
        | (cpu.flag(FLAG_C) as u32) << 1
        | cpu.flag(FLAG_V) as u32;
    u64::from(cpu.regs[0]) | (u64::from(cpu.regs[1]) << 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_case_uses_existing_stack_and_saved_registers() {
        let mut rom = vec![0; 256];
        // mov r0,r4; pop {pc}
        rom[..4].copy_from_slice(&[0x20,0x46,0x00,0xbd]);
        let mut m = test_gba(rom);
        m.sp -= 4;
        m.set32(m.sp, crate::gba::in_lr);
        m.kept[4] = 73;
        assert_eq!(thumb_case(&mut m, 0x08000000, &[]) as u32, 73);
    }

    fn test_gba(rom: Vec<u8>) -> Gba {
        let ported: fn(u32) -> Option<Ported> = |a| {
            if a == 0x0800_0200 { Some(|_, args| u64::from(args[0].wrapping_mul(3))) } else { None }
        };
        Gba::new(rom, 0x0800_0000, ported)
    }

    /// Gives the stack that an interrupt would use now.
    struct Stack;
    impl crate::gba::Beside for Stack {
        fn fallback(&mut self, entry: u32) -> Option<crate::gba::Fallback> {
            assert_eq!(entry & 1, 1, "direct call lost its Thumb caller at {entry:08x}");
            Some(run)
        }
        fn read(&self, m: &Gba, _: u32) -> Option<u32> { Some(m.sp & 0xffff) }
        fn written(&mut self, _: &mut Gba, _: u32, _: u32, _: u32) {}
        fn turn(&mut self, _: &mut Gba, _: bool) {}
        fn begin(&mut self, _: &mut Gba) {}
        fn interrupt(&mut self, _: &mut Gba) -> u16 { 0 }
        fn served(&mut self, _: &mut Gba, _: u16) {}
        fn save_in(&mut self, _: &[u8]) {}
        fn save_out(&mut self) -> Option<u32> { None }
    }
    #[test]
    fn nested_thumb_calls_keep_mode_stack_and_registers() {
        let mut rom = vec![0; 0x300];
        // BL into Rust, then a direct BL to an unidentified Thumb routine.
        for (i, h) in [0xb500u16, 0xf000, 0xf8fd, 0xbd00].iter().enumerate() {
            rom[i*2..i*2+2].copy_from_slice(&h.to_le_bytes());
        }
        rom[0x40..0x44].copy_from_slice(&[0x07, 0x30, 0x70, 0x47]); // adds r0,#7; bx lr
        let mut m = Gba::new(rom, 0x08000000, |a| (a == 0x08000200).then_some(|m: &mut Gba, args: &[u32]| {
            assert_eq!(&m.kept[4..13], &[4,5,6,7,8,9,10,11,12]);
            m.reach(m.sp, 0x08000040, [args[5]], |_| &[])
        }));
        m.thumb = |a| (a == 0x08000200).then_some(true);
        m.beside = Some(Box::new(Stack));
        m.kept[4..13].copy_from_slice(&[4,5,6,7,8,9,10,11,12]);
        let before = (m.sp, m.kept);
        assert_eq!(run(&mut m, 0x08000001, &[0,1,2,3,35]) as u32, 42);
        assert_eq!((m.sp, m.kept), before);
    }

    #[test]
    fn an_interrupt_leaves_the_stack_of_interpreted_code_alone() {
        let mut rom = vec![0; 256];
        // push {r4,lr}; ldrh r0,[r0]; pop {r4,pc}
        for (i, h) in [0xb510u16, 0x8800, 0xbd10].iter().enumerate() { rom[i * 2..i * 2 + 2].copy_from_slice(&h.to_le_bytes()); }
        let mut m = test_gba(rom);
        let before = m.sp;
        m.beside = Some(Box::new(Stack));
        assert_eq!(run(&mut m, 0x0800_0001, &[0x0400_0006]) as u32, (before - 8) & 0xffff);
        assert_eq!(m.sp, before);
    }

    #[test]
    fn interpreted_code_takes_as_long_as_the_same_code_in_rust() {
        // ldr r1,[pc,#4]; muls r1,r0; strh r1,[r2]; bx lr
        const CODE: [u16; 4] = [0x4901, 0x4341, 0x8011, 0x4770];
        let mut rom = vec![0; 256];
        for (i, h) in CODE.iter().enumerate() { rom[i * 2..i * 2 + 2].copy_from_slice(&h.to_le_bytes()); }
        rom[8] = 3;
        for control in [0, 0x4317] {
            let mut m = test_gba(rom.clone());
            m.beside = Some(Box::new(Stack));
            m.set_raw(0x0400_0204, control);
            let begin = |m: &mut Gba| { m.clock.set(0); m.arm7_step(0x0800_0040, true, 0x4687, 0); };
            begin(&mut m);
            execute(&mut m, 0x0800_0001, &[500, 0, 0x0200_0000], crate::gba::in_lr);
            let interpreted = m.clock.get();
            assert_eq!(m.u16(0x0200_0000), 1500);
            m.clock.set(0);
            let mut n = test_gba(rom.clone());
            n.beside = Some(Box::new(Stack));
            n.set_raw(0x0400_0204, control);
            begin(&mut n);
            n.arm7_step(0x0800_0000, true, 0x4901, 0);
            n.arm7_data(0x0800_0008, 4, true);
            n.arm7_step(0x0800_0002, true, 0x4341, 3);
            n.arm7_step(0x0800_0004, true, 0x8011, 0);
            n.arm7_data(0x0200_0000, 2, false);
            n.arm7_step(0x0800_0006, true, 0x4770, 0);
            assert_eq!(interpreted, n.clock.get(), "{control:x}");
        }
    }

    #[test]
    fn executes_arm_thumb_swi_and_ported_bridge() {
        let mut rom = vec![0u8; 0x300];
        // 0x0800_0000 (ARM): add r0, r0, r1; bx lr
        for (i, w) in [0xE080_0001u32, 0xE12F_FF1E].iter().enumerate() {
            rom[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        // 0x0800_0040 (Thumb): adds r0, r0, #7; bx lr
        for (i, h) in [0x3007u16, 0x4770].iter().enumerate() {
            let at = 0x40 + i * 2;
            rom[at..at + 2].copy_from_slice(&h.to_le_bytes());
        }
        // 0x0800_0080 (ARM): swi 0x060000 (GBA BIOS Div: r0=20, r1=6 -> r0=3, r1=2); bx lr
        for (i, w) in [0xEF06_0000u32, 0xE12F_FF1E].iter().enumerate() {
            let at = 0x80 + i * 4;
            rom[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        // 0x0800_00C0 (ARM): str r1, [r0]; bx lr
        for (i, w) in [0xE580_1000u32, 0xE12F_FF1E].iter().enumerate() {
            let at = 0xC0 + i * 4;
            rom[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        // 0x0800_0100 (ARM): push {lr}; bl 0x0800_0200 (ported: r0*3); pop {pc}
        for (i, w) in [0xE92D_4000u32, 0xEB00_003D, 0xE8BD_8000].iter().enumerate() {
            let at = 0x100 + i * 4;
            rom[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }

        // Thumb push {lr}; bl 0x08000200; pop {pc}. The target has no ROM body.
        for (i,h) in [0xb500u16,0xf000,0xf83d,0xbd00].iter().enumerate() {
            let at = 0x180 + i * 2;
            rom[at..at+2].copy_from_slice(&h.to_le_bytes());
        }
        // Thumb BX r3 tail call. The ROM body at the target would just return.
        rom[0x190..0x192].copy_from_slice(&0x4718u16.to_le_bytes());
        rom[0x200..0x202].copy_from_slice(&0x4770u16.to_le_bytes());
        let mut gba = test_gba(rom);
        assert_eq!(run(&mut gba, 0x0800_0191, &[7,0,0,0x0800_0201]) as u32, 21);
        assert_eq!(run(&mut gba, 0x0800_0181, &[11]) as u32, 33);
        assert_eq!(run(&mut gba, 0x0800_0000, &[10, 32]) as u32, 42);
        assert_eq!(run(&mut gba, 0x0800_0041, &[5]) as u32, 12);
        let div = run(&mut gba, 0x0800_0080, &[20, 6]);
        assert_eq!((div as u32, (div >> 32) as u32), (3, 2));
        run(&mut gba, 0x0800_00C0, &[0x0200_0010, 0xCAFE_BABE]);
        assert_eq!(gba.u32(0x0200_0010), 0xCAFE_BABE);
        assert_eq!(run(&mut gba, 0x0800_0100, &[14]) as u32, 42);

        let recorded = misses();
        assert!(recorded.iter().any(|&(a, _)| a == 0x0800_0000));
        assert!(recorded.iter().any(|&(a, _)| a == 0x0800_0041));
    }
}
