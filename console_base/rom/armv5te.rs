//! The Nintendo DS's main processor (ARM946E-S, ARMv5TE).
//!
//! It runs everything the GBA's processor runs, so `armv4t` decodes and `exec` executes most of it. Here is what ARMv5TE adds,
//! and what it does otherwise: loads into PC may switch to Thumb, halfwords at odd addresses, and block transfers of their own base.
//! `rust/tests/nds_cpu.rs` compares it with melonDS.
use super::armv4t::{bit, bits, decode_arm, decode_thumb, Cond, Instr, MemOffset, MemWidth, Op, Reg, Shift, LR, PC};
use super::cpu::{Cpu, FLAG_N, FLAG_V, FLAG_Z, FLAG_C};
use super::exec::{cond_passed, exec};
use super::interp::Bus;

/// Set when a saturating or accumulating instruction overflowed. Only MSR clears it.
pub const FLAG_Q: u32 = 1 << 27;

/// What the main processor needs besides memory.
pub trait Bus9: Bus {
    /// MRC p15: `None` is a register that the processor does not have.
    fn cp15_read(&mut self, _crn: u8, _crm: u8, _op2: u8) -> Option<u32> { None }
    /// MCR p15. `false`: the processor does not have this register.
    fn cp15_write(&mut self, _crn: u8, _crm: u8, _op2: u8, _value: u32) -> bool { false }
    /// Where the exception vectors are (control register, bit 13).
    fn vectors(&self) -> u32 { 0xFFFF_0000 }
    /// Whether a load into PC may switch to Thumb (control register, bit 15 is clear).
    fn loads_switch(&self) -> bool { true }
}

/// What ARMv5TE adds to `armv4t::Op`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op9 {
    /// BLX to an address: always changes between ARM and Thumb.
    BlxTo { target: u32 },
    /// Second half of a Thumb BLX pair.
    BlxLow { off: u32 },
    BlxReg { rm: Reg },
    Clz { rd: Reg, rm: Reg },
    /// QADD, QSUB, QDADD, QDSUB.
    Saturate { double: bool, sub: bool, rd: Reg, rm: Reg, rn: Reg },
    /// SMLAxy, SMULxy: `top_m` and `top_s` choose the upper halves.
    MulHalf { acc: bool, rd: Reg, rn: Reg, rs: Reg, rm: Reg, top_m: bool, top_s: bool },
    /// SMLAWy, SMULWy.
    MulWide { acc: bool, rd: Reg, rn: Reg, rs: Reg, rm: Reg, top_s: bool },
    /// SMLALxy.
    MulHalfLong { hi: Reg, lo: Reg, rs: Reg, rm: Reg, top_m: bool, top_s: bool },
    /// LDRD, STRD.
    Double { load: bool, rd: Reg, rn: Reg, offset: MemOffset, pre: bool, up: bool, writeback: bool },
    /// PLD: only a hint.
    Preload,
    /// MCR, MRC with the system control coprocessor.
    Cp15 { read: bool, rd: Reg, crn: u8, crm: u8, op2: u8 },
    /// The same as on ARMv4T.
    Old(Op),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instr9 {
    pub addr: u32,
    pub cond: Cond,
    pub op: Op9,
    pub thumb: bool,
}

pub fn decode_thumb9(h: u16, addr: u32) -> Instr9 {
    let w = h as u32;
    let old = decode_thumb(h, addr);
    let op = if w & 0xFF87 == 0x4780 {
        Op9::BlxReg { rm: bits(w, 3, 6) as Reg }
    } else if w & 0xF801 == 0xE800 {
        Op9::BlxLow { off: bits(w, 0, 10) << 1 }
    } else {
        Op9::Old(old.op)
    };
    Instr9 { addr, cond: old.cond, op, thumb: true }
}

pub fn decode_arm9(w: u32, addr: u32) -> Instr9 {
    let cond = Cond::from_bits((w >> 28) as u8);
    if cond == Cond::Nv {
        let op = if bits(w, 25, 27) == 0b101 {
            let off = ((w << 8) as i32 >> 6) as u32 | (bit(w, 24) as u32) << 1;
            Op9::BlxTo { target: addr.wrapping_add(8).wrapping_add(off) }
        } else if w & 0xFD70_F000 == 0xF550_F000 {
            Op9::Preload
        } else {
            Op9::Old(Op::Undefined { raw: w })
        };
        return Instr9 { addr, cond: Cond::Al, op, thumb: false };
    }
    let (r16, r12, r8, r0) = (bits(w, 16, 19) as Reg, bits(w, 12, 15) as Reg, bits(w, 8, 11) as Reg, bits(w, 0, 3) as Reg);
    let op = if w & 0x0FFF_FFF0 == 0x012F_FF30 {
        Op9::BlxReg { rm: r0 }
    } else if w & 0x0FFF_0FF0 == 0x016F_0F10 {
        Op9::Clz { rd: r12, rm: r0 }
    } else if w & 0x0F90_0FF0 == 0x0100_0050 {
        Op9::Saturate { double: bit(w, 22), sub: bit(w, 21), rd: r12, rm: r0, rn: r16 }
    } else if w & 0x0F90_0090 == 0x0100_0080 {
        let (top_m, top_s) = (bit(w, 5), bit(w, 6));
        match bits(w, 21, 22) {
            0 => Op9::MulHalf { acc: true, rd: r16, rn: r12, rs: r8, rm: r0, top_m, top_s },
            1 => Op9::MulWide { acc: !top_m, rd: r16, rn: r12, rs: r8, rm: r0, top_s },
            2 => Op9::MulHalfLong { hi: r16, lo: r12, rs: r8, rm: r0, top_m, top_s },
            _ => Op9::MulHalf { acc: false, rd: r16, rn: r12, rs: r8, rm: r0, top_m, top_s },
        }
    } else if w & 0x0E10_00D0 == 0x0000_00D0 && r12 & 1 == 0 {
        let offset = if bit(w, 22) { MemOffset::Imm((bits(w, 8, 11) << 4 | bits(w, 0, 3)) as u16) } else { MemOffset::Reg { rm: r0, shift: Shift::NONE } };
        Op9::Double { load: !bit(w, 5), rd: r12, rn: r16, offset, pre: bit(w, 24), up: bit(w, 23), writeback: bit(w, 21) }
    } else if w & 0x0FE0_0F10 == 0x0E00_0F10 {
        Op9::Cp15 { read: bit(w, 20), rd: r12, crn: r16, crm: r0, op2: bits(w, 5, 7) as u8 }
    } else {
        Op9::Old(decode_arm(w, addr).op)
    };
    Instr9 { addr, cond, op, thumb: false }
}

/// Fetch, decode and execute one instruction.
pub fn step<B: Bus9>(cpu: &mut Cpu, bus: &mut B) -> Instr9 {
    let (pc, thumb) = (cpu.regs[PC as usize], cpu.thumb());
    bus.note_fetch(pc | thumb as u32);
    let i = if thumb { decode_thumb9(bus.read16(pc & !1), pc & !1) } else { decode_arm9(bus.read32(pc & !3), pc & !3) };
    if cond_passed(cpu, i.cond) {
        run(cpu, bus, &i);
    }
    cpu.regs[PC as usize] = match cpu.branch.take() {
        Some(to) => to & if cpu.thumb() { !1 } else { !3 },
        None => i.addr.wrapping_add(if thumb { 2 } else { 4 }),
    };
    i
}

fn jump(cpu: &mut Cpu, target: u32) {
    cpu.set_thumb(target & 1 != 0);
    cpu.branch = Some(target);
}

fn half(value: u32, top: bool) -> i32 {
    if top { value as i32 >> 16 } else { value as i16 as i32 }
}

fn note(cpu: &mut Cpu, (value, overflow): (i32, bool)) -> u32 {
    if overflow {
        cpu.set_flag(FLAG_Q, true);
    }
    value as u32
}

fn run<B: Bus9>(cpu: &mut Cpu, bus: &mut B, i: &Instr9) {
    let next = i.addr.wrapping_add(if i.thumb { 3 } else { 4 }); // with the Thumb bit
    let reg = |cpu: &Cpu, r: Reg| if r == PC { i.addr.wrapping_add(if i.thumb { 4 } else { 8 }) } else { cpu.regs[r as usize] };
    match i.op {
        Op9::BlxTo { target } => {
            cpu.regs[LR as usize] = next;
            jump(cpu, target | 1);
        }
        Op9::BlxLow { off } => {
            let target = cpu.regs[LR as usize].wrapping_add(off) & !3;
            cpu.regs[LR as usize] = next;
            jump(cpu, target);
        }
        Op9::BlxReg { rm } => {
            let target = reg(cpu, rm);
            cpu.regs[LR as usize] = next;
            jump(cpu, target);
        }
        Op9::Clz { rd, rm } => cpu.regs[rd as usize] = reg(cpu, rm).leading_zeros(),
        Op9::Saturate { double, sub, rd, rm, rn } => {
            let (a, mut b) = (reg(cpu, rm) as i32, reg(cpu, rn) as i32);
            if double {
                b = note(cpu, (b.saturating_mul(2), b.checked_mul(2).is_none())) as i32;
            }
            let out = if sub { (a.saturating_sub(b), a.checked_sub(b).is_none()) } else { (a.saturating_add(b), a.checked_add(b).is_none()) };
            cpu.regs[rd as usize] = note(cpu, out);
        }
        Op9::MulHalf { acc, rd, rn, rs, rm, top_m, top_s } => {
            let product = half(reg(cpu, rm), top_m).wrapping_mul(half(reg(cpu, rs), top_s));
            cpu.regs[rd as usize] = if acc { let n = reg(cpu, rn) as i32; note(cpu, product.overflowing_add(n)) } else { product as u32 };
        }
        Op9::MulWide { acc, rd, rn, rs, rm, top_s } => {
            let product = ((reg(cpu, rm) as i32 as i64 * half(reg(cpu, rs), top_s) as i64) >> 16) as i32;
            cpu.regs[rd as usize] = if acc { let n = reg(cpu, rn) as i32; note(cpu, product.overflowing_add(n)) } else { product as u32 };
        }
        Op9::MulHalfLong { hi, lo, rs, rm, top_m, top_s } => {
            let product = half(reg(cpu, rm), top_m).wrapping_mul(half(reg(cpu, rs), top_s)) as i64;
            let sum = ((cpu.regs[hi as usize] as u64) << 32 | cpu.regs[lo as usize] as u64).wrapping_add(product as u64);
            cpu.regs[lo as usize] = sum as u32;
            cpu.regs[hi as usize] = (sum >> 32) as u32;
        }
        Op9::Double { load, rd, rn, offset, pre, up, writeback } => {
            let (addr, moved) = address(cpu, i, rn, offset, pre, up);
            let addr = addr & !3;
            if load {
                let (a, b) = (bus.read32(addr), bus.read32(addr.wrapping_add(4)));
                if !pre || writeback {
                    cpu.regs[rn as usize] = moved;
                }
                cpu.regs[rd as usize] = a;
                if rd + 1 == PC { load_pc(cpu, bus, b) } else { cpu.regs[rd as usize + 1] = b }
            } else {
                let (a, b) = (cpu.regs[rd as usize], if rd + 1 == PC { i.addr.wrapping_add(12) } else { cpu.regs[rd as usize + 1] });
                bus.write32(addr, a);
                bus.write32(addr.wrapping_add(4), b);
                if !pre || writeback {
                    cpu.regs[rn as usize] = moved;
                }
            }
        }
        Op9::Preload => {}
        Op9::Cp15 { read: true, rd, crn, crm, op2 } => match bus.cp15_read(crn, crm, op2) {
            Some(v) if rd == PC => {
                for f in [FLAG_N, FLAG_Z, FLAG_C, FLAG_V] {
                    cpu.set_flag(f, v & f != 0);
                }
            }
            Some(v) => cpu.regs[rd as usize] = v,
            None => old(cpu, bus, i, Op::Undefined { raw: 0 }),
        },
        Op9::Cp15 { read: false, rd, crn, crm, op2 } => {
            let v = reg(cpu, rd);
            if !bus.cp15_write(crn, crm, op2, v) {
                old(cpu, bus, i, Op::Undefined { raw: 0 });
            }
        }
        Op9::Old(Op::Mem { load: true, width: MemWidth::Half, signed, rd, rn, offset, pre, up, writeback }) => {
            // The lowest address bit does not count here. The GBA's processor turns the value instead.
            let (addr, moved) = address(cpu, i, rn, offset, pre, up);
            let v = bus.read16(addr & !1);
            if !pre || writeback {
                cpu.regs[rn as usize] = moved;
            }
            let v = if signed { v as i16 as u32 } else { v as u32 };
            if rd == PC { load_pc(cpu, bus, v) } else { cpu.regs[rd as usize] = v }
        }
        Op9::Old(Op::BlockMem { load, rn, rlist, pre, up, s_bit, writeback }) => block(cpu, bus, i, load, rn, rlist, pre, up, s_bit, writeback),
        Op9::Old(Op::Swi { imm }) if { let n = if i.thumb { imm } else { imm >> 16 }; bus.hle_swi(cpu, n) } => bus.note_swi_returned(),
        Op9::Old(op) => old(cpu, bus, i, op),
    }
}

fn old<B: Bus9>(cpu: &mut Cpu, bus: &mut B, i: &Instr9, op: Op) {
    exec(cpu, bus, &Instr { addr: i.addr, cond: i.cond, op, thumb: i.thumb });
    match op {
        Op::Mem { load: true, rd: PC, .. } => {
            if let Some(to) = cpu.branch {
                load_pc(cpu, bus, to);
            }
        }
        Op::Swi { .. } | Op::Undefined { .. } => cpu.branch = cpu.branch.map(|v| v | bus.vectors()),
        _ => {}
    }
}

fn load_pc<B: Bus9>(cpu: &mut Cpu, bus: &B, to: u32) {
    if bus.loads_switch() { jump(cpu, to) } else { cpu.branch = Some(to) }
}

/// The address of a transfer, and what the base becomes when it is written back.
fn address(cpu: &Cpu, i: &Instr9, rn: Reg, offset: MemOffset, pre: bool, up: bool) -> (u32, u32) {
    let base = if rn == PC { i.addr.wrapping_add(8) } else { cpu.regs[rn as usize] };
    let off = match offset {
        MemOffset::Imm(v) => v as u32,
        MemOffset::Reg { rm, .. } => cpu.regs[rm as usize], // halfwords and doubles have no shift
    };
    let moved = if up { base.wrapping_add(off) } else { base.wrapping_sub(off) };
    (if pre { moved } else { base }, moved)
}

/// LDM and STM. An empty list moves only the base, by 64. A stored base is always the old one.
#[allow(clippy::too_many_arguments)]
fn block<B: Bus9>(cpu: &mut Cpu, bus: &mut B, i: &Instr9, load: bool, rn: Reg, rlist: u16, pre: bool, up: bool, s_bit: bool, writeback: bool) {
    let base = cpu.regs[rn as usize];
    let size = if rlist == 0 { 64 } else { rlist.count_ones() * 4 };
    let moved = if up { base.wrapping_add(size) } else { base.wrapping_sub(size) };
    let mut at = if up { base } else { moved };
    if pre == up {
        at = at.wrapping_add(4);
    }
    let user = s_bit && !(load && bit(rlist as u32, 15));
    for r in (0..16u8).filter(|&r| bit(rlist as u32, r as u32)) {
        if !load {
            let v = if r == PC { i.addr.wrapping_add(12) } else if user { cpu.user_reg(r) } else { cpu.regs[r as usize] };
            bus.write32(at & !3, v);
        } else {
            let v = bus.read32(at & !3);
            if user {
                cpu.set_user_reg(r, v);
            } else if r != PC {
                cpu.regs[r as usize] = v;
            } else if s_bit {
                let saved = cpu.spsr(); // return from an exception
                cpu.set_cpsr(saved);
                cpu.branch = Some(v);
            } else {
                load_pc(cpu, bus, v);
            }
        }
        at = at.wrapping_add(4);
    }
    // A loaded base keeps the loaded value in Thumb. In ARM only when it is the last of several.
    let own = 1u16 << rn;
    let keeps = load && rlist & own != 0 && (i.thumb || rlist != own && rlist >> rn == 1);
    if writeback && !keeps {
        cpu.regs[rn as usize] = moved;
    }
}
