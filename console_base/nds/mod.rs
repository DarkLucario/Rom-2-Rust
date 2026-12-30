//! A Nintendo DS in Rust: both processors, memory, interrupts, timers, copying, touch screen, clock, cartridge and the two screens (`video.rs`).
//! Written from the documented behaviour of the hardware. `rust/tests/nds_console.rs` compares it with melonDS, picture by picture.
//!
//! Both processors are interpreted here. The second one always will be: a port has only the main processor's program.
//! Not there yet: 3D, sound, wireless, the GBA slot, and running the ported functions in place of the main processor's code.
pub mod chips;
pub mod video;
use super::armv4t::{decode_arm, decode_thumb, PC};
use super::armv5te::{self, Bus9};
use super::cpu::{Cpu, Exception, FLAG_I};
use super::exec::{cond_passed, exec};
use super::interp::Bus;
use chips::{Clock, Save, Spi};
use video::Video;

/// Cycles of the 33.5 MHz clock.
const LINE: u64 = 355 * 6;
const HBLANK: u64 = 1584;
const LINES: u32 = 263;
/// So long one processor runs before the other gets its turn.
const SLICE: u64 = 64;
const MAIN: usize = 0;
const SECOND: usize = 1;

pub mod irq {
    pub const VBLANK: u32 = 1;
    pub const HBLANK: u32 = 2;
    pub const VCOUNT: u32 = 4;
    pub const TIMER: u32 = 8;
    pub const DMA: u32 = 0x100;
    pub const SYNC: u32 = 1 << 16;
    pub const FIFO_EMPTY: u32 = 1 << 17;
    pub const FIFO_FULL: u32 = 1 << 18;
    pub const CARD: u32 = 1 << 19;
    pub const QUEUE: u32 = 1 << 21;
    pub const SPI: u32 = 1 << 23;
}

/// The interrupt handlers that the DS has in its own ROM, written anew: save registers, call the program's handler, come back.
/// The program keeps the address of its handler at the end of the fast memory (main) or of the second processor's own memory.
const ENTRY9: [u32; 8] = [0xE92D_500F, 0xEE19_0F11, 0xE1A0_0620, 0xE1A0_0600, 0xE280_0901, 0xE28F_E000, 0xE510_F004, 0xE8BD_500F];
const ENTRY7: [u32; 5] = [0xE92D_500F, 0xE3A0_0301, 0xE28F_E000, 0xE510_F004, 0xE8BD_500F];
const BACK: u32 = 0xE25E_F004; // subs pc, lr, #4

#[derive(Clone, Copy, Default)]
struct Timer { reload: u16, control: u16, from: u64, value: u32 }
impl Timer {
    fn on(&self) -> bool { self.control & 0x80 != 0 }
    fn cascade(&self, n: usize) -> bool { n > 0 && self.control & 4 != 0 }
    fn shift(&self) -> u32 { [0, 6, 8, 10][self.control as usize & 3] }
    fn now(&self, n: usize, t: u64) -> u32 {
        if !self.on() || self.cascade(n) { return self.value }
        self.value + (t.saturating_sub(self.from) >> self.shift()) as u32
    }
}

#[derive(Clone, Copy, Default)]
struct Copy { from: u32, to: u32, control: u32, at_from: u32, at_to: u32 }

#[derive(Default)]
struct Ipc { sync: u16, control: u16, queue: std::collections::VecDeque<u32>, last: u32, error: bool }

/// A transfer from the cartridge.
#[derive(Default)]
struct Card { control: u32, spi: u16, left: u32, at: u32, id: bool, ready_at: u64, ready: bool }

pub struct Nds {
    pub ram: Vec<u8>,
    pub shared: Vec<u8>,
    pub own7: Vec<u8>,
    pub itcm: Vec<u8>,
    pub dtcm: Vec<u8>,
    pub video: Video,
    pub save: Save,
    pub clock: Clock,
    rom: Vec<u8>,
    bios9: Vec<u8>,
    bios7: Vec<u8>,
    spi: Spi,
    io: [Vec<u8>; 2],
    /// Time at the start of this slice, and of the processor that runs.
    now: u64,
    t: u64,
    line_from: u64,
    line: u32,
    in_hblank: bool,
    ime: [bool; 2],
    enabled: [u32; 2],
    raised: [u32; 2],
    halted: [bool; 2],
    waiting: [bool; 2],
    timers: [[Timer; 4]; 2],
    copies: [[Copy; 4]; 2],
    ipc: [Ipc; 2], // what each processor sends
    card: Card,
    control: u32, // of the main processor: CP15 c1
    itcm_size: u32,
    dtcm_at: (u32, u32),
    cp15: std::collections::HashMap<(u8, u8, u8), u32>,
    shared_for: u8,
    math_from: u64,
    /// Buttons as the console numbers them: A B SELECT START RIGHT LEFT UP DOWN R L X Y. Set: pressed.
    pub keys: u16,
    pub touch: Option<(u8, u8)>,
    /// What the program prints through the debug port of NO$GBA.
    pub text: Vec<String>,
    /// Why the console stopped: switched off, or a crash.
    pub stopped: Option<String>,
    /// What a program asked for and this console does not have yet, each once.
    pub missing: std::collections::BTreeSet<String>,
}

pub struct Console { pub cpu: [Cpu; 2], ahead: [u64; 2], pub nds: Nds }

fn get(from: &[u8], at: usize, size: u32) -> u32 {
    match size { 1 => from[at] as u32, 2 => u16::from_le_bytes([from[at], from[at + 1]]) as u32, _ => u32::from_le_bytes(from[at..at + 4].try_into().unwrap()) }
}
fn put(to: &mut [u8], at: usize, size: u32, v: u32) { to[at..at + size as usize].copy_from_slice(&v.to_le_bytes()[..size as usize]) }
fn word(from: &[u8], at: usize) -> u32 { get(from, at, 4) }

impl Console {
    /// `time`: seconds since 1970. `save`: None is an empty chip of `save_size` bytes.
    pub fn new(rom: Vec<u8>, save: Option<Vec<u8>>, save_size: usize, time: u64) -> Result<Console, String> {
        if rom.len() < 0x200 { return Err("this is not a Nintendo DS ROM".into()) }
        for part in [0x20, 0x30] {
            if word(&rom, part) as u64 + word(&rom, part + 12) as u64 > rom.len() as u64 { return Err("this ROM is cut off".into()) }
        }
        let (mut bios9, mut bios7) = (vec![0; 0x1000], vec![0; 0x4000]);
        for (bios, entry) in [(&mut bios9, &ENTRY9[..]), (&mut bios7, &ENTRY7[..])] {
            for (i, w) in entry.iter().chain(&[BACK]).enumerate() { put(bios, 0x40 + i * 4, 4, *w); }
            put(bios, 0x18, 4, 0xEA00_0000 | (0x40 - 0x18 - 8) / 4);
            for at in [0, 4, 8, 12, 16] { put(bios, at, 4, 0xEAFF_FFFE); }
        }
        let mut nds = Nds {
            ram: vec![0; 0x40_0000], shared: vec![0; 0x8000], own7: vec![0; 0x1_0000], itcm: vec![0; 0x8000], dtcm: vec![0; 0x4000],
            video: Video::new(), save: Save::new(save, save_size), clock: Clock::new(time), bios9, bios7, spi: Spi::new(), io: [vec![0; 0x2000], vec![0; 0x2000]],
            now: 0, t: 0, line_from: 0, line: 0, in_hblank: false, ime: [false; 2], enabled: [0; 2], raised: [0; 2], halted: [false; 2], waiting: [false; 2],
            timers: Default::default(), copies: Default::default(), ipc: Default::default(), card: Card::default(), control: 0x12078,
            itcm_size: 0, dtcm_at: (0, 0), cp15: Default::default(), shared_for: 3, math_from: 0, keys: 0, touch: None, text: vec![], stopped: None, missing: Default::default(), rom,
        };
        // What the console's own menu leaves behind before it starts a cartridge.
        for part in [0x20, 0x30] {
            let (from, to, n) = (word(&nds.rom, part) as usize, word(&nds.rom, part + 8), word(&nds.rom, part + 12) as usize);
            let core = (part == 0x30) as usize;
            for i in 0..n { let b = nds.rom[from + i]; nds.write(core, to + i as u32, 1, b as u32); }
        }
        let head: Vec<u8> = nds.rom[..0x170].to_vec();
        nds.ram[0x3F_FE00..0x3F_FF70].copy_from_slice(&head);
        let id = nds.chip_id();
        for base in [0x3F_F800, 0x3F_FC00] {
            put(&mut nds.ram, base, 4, id);
            put(&mut nds.ram, base + 4, 4, id);
            put(&mut nds.ram, base + 8, 2, get(&head, 0x15E, 2));
            put(&mut nds.ram, base + 10, 2, get(&head, 0x6C, 2));
        }
        for (at, v) in [(0x3F_F850, 0x5835), (0x3F_FC10, 0x5835), (0x3F_FC30, 0xFFFF), (0x3F_FC40, 1)] { put(&mut nds.ram, at, 2, v); }
        let settings = nds.spi.settings();
        nds.ram[0x3F_FC80..0x3F_FC80 + settings.len()].copy_from_slice(&settings);
        nds.cp15_write(9, 1, 0, 0x0300_000A);
        nds.cp15_write(9, 1, 1, 0x20);
        put(&mut nds.io[MAIN], 0x304, 2, 0x820F);
        put(&mut nds.io[SECOND], 0x304, 2, 1);
        nds.io[MAIN][0x300] = 1;
        nds.io[SECOND][0x300] = 1;
        put(&mut nds.io[SECOND], 0x504, 2, 0x200);
        let mut cpu = [Cpu::new(), Cpu::new()];
        for (c, entry, tops) in [(MAIN, 0x24, [0x0300_2F7C, 0x0300_3F80, 0x0300_3FC0]), (SECOND, 0x34, [0x0380_FD80, 0x0380_FF80, 0x0380_FFC0])] {
            let entry = word(&nds.rom, entry);
            for (mode, sp) in [0x1F, 0x12, 0x13].into_iter().zip(tops) { cpu[c].set_cpsr(mode); cpu[c].regs[13] = sp; }
            cpu[c].set_cpsr(0x1F);
            (cpu[c].regs[12], cpu[c].regs[14], cpu[c].regs[15]) = (entry, entry, entry & !1);
            cpu[c].set_thumb(entry & 1 != 0);
        }
        Ok(Console { cpu, ahead: [0; 2], nds })
    }

    /// Plays until the picture is complete. False: the console has stopped.
    pub fn frame(&mut self) -> bool {
        let mut done = false;
        while !done && self.nds.stopped.is_none() {
            let next = self.nds.next_event();
            let idle = self.nds.halted[0] && self.nds.halted[1];
            let until = if idle { next } else { next.min(self.nds.now + SLICE) };
            for c in [MAIN, SECOND] { self.run(c, until); }
            self.nds.now = until;
            self.nds.t = until;
            done = self.nds.events();
        }
        self.nds.stopped.is_none()
    }

    fn run(&mut self, c: usize, until: u64) {
        let (cpu, nds) = (&mut self.cpu[c], &mut self.nds);
        nds.t = nds.now + self.ahead[c];
        while nds.t < until && nds.stopped.is_none() {
            if nds.halted[c] {
                nds.t = until;
                break;
            }
            if nds.ime[c] && nds.enabled[c] & nds.raised[c] != 0 && cpu.cpsr & FLAG_I == 0 {
                cpu.enter_exception(Exception::Irq, cpu.regs[15].wrapping_add(4));
                cpu.regs[15] = cpu.branch.take().unwrap() | if c == MAIN { nds.vectors() } else { 0 };
            }
            if c == MAIN {
                armv5te::step(cpu, &mut Bus0(nds));
                nds.t += 1;
            } else {
                step7(cpu, &mut Bus1(nds));
                nds.t += 2;
            }
        }
        self.ahead[c] = nds.t.saturating_sub(until);
    }
}

fn step7(cpu: &mut Cpu, bus: &mut Bus1) {
    let (pc, thumb) = (cpu.regs[PC as usize], cpu.thumb());
    let i = if thumb { decode_thumb(bus.read16(pc) as u16, pc) } else { decode_arm(bus.read32(pc), pc) };
    if cond_passed(cpu, i.cond) {
        match i.op {
            super::armv4t::Op::Swi { imm } if bus.hle_swi(cpu, if thumb { imm } else { imm >> 16 }) => {}
            _ => exec(cpu, bus, &i),
        }
    }
    cpu.regs[PC as usize] = match cpu.branch.take() {
        Some(to) => to & if cpu.thumb() { !1 } else { !3 },
        None => pc.wrapping_add(if thumb { 2 } else { 4 }),
    };
}

struct Bus0<'a>(&'a mut Nds);
struct Bus1<'a>(&'a mut Nds);
macro_rules! bus { ($t:ident, $c:expr) => { impl Bus for $t<'_> {
    fn read8(&mut self, a: u32) -> u8 { self.0.read($c, a, 1) as u8 }
    fn read16(&mut self, a: u32) -> u16 { self.0.read($c, a & !1, 2) as u16 }
    fn read32(&mut self, a: u32) -> u32 { self.0.read($c, a & !3, 4) }
    fn write8(&mut self, a: u32, v: u8) { self.0.write($c, a, 1, v as u32) }
    fn write16(&mut self, a: u32, v: u16) { self.0.write($c, a & !1, 2, v as u32) }
    fn write32(&mut self, a: u32, v: u32) { self.0.write($c, a & !3, 4, v) }
    fn hle_swi(&mut self, cpu: &mut Cpu, n: u32) -> bool { self.0.service($c, cpu, n); true }
} } }
bus!(Bus0, MAIN);
bus!(Bus1, SECOND);
impl Bus9 for Bus0<'_> {
    fn cp15_read(&mut self, n: u8, m: u8, op: u8) -> Option<u32> { self.0.cp15_read(n, m, op) }
    fn cp15_write(&mut self, n: u8, m: u8, op: u8, v: u32) -> bool { self.0.cp15_write(n, m, op, v) }
    fn vectors(&self) -> u32 { self.0.vectors() }
    fn loads_switch(&self) -> bool { self.0.control & 1 << 15 == 0 }
}

impl Nds {
    fn chip_id(&self) -> u32 { 0xC2 | ((self.rom.len().next_power_of_two() >> 20).max(1) as u32 - 1) << 8 }
    fn vectors(&self) -> u32 { if self.control & 1 << 13 != 0 { 0xFFFF_0000 } else { 0 } }

    fn cp15_read(&self, n: u8, m: u8, op: u8) -> Option<u32> {
        Some(match (n, m, op) {
            (0, 0, 1) => 0x0F0D_2112,
            (0, 0, 2) => 0x0014_0180,
            (0, 0, _) => 0x4105_9461,
            (1, 0, 0) => self.control,
            _ => self.cp15.get(&(n, m, op)).copied().unwrap_or(0),
        })
    }
    fn cp15_write(&mut self, n: u8, m: u8, op: u8, v: u32) -> bool {
        match (n, m, op) {
            (1, 0, 0) => self.control = v & 0x000F_F085 | 0x78,
            (7, 0, 4) | (7, 8, 2) => self.halted[MAIN] = self.enabled[MAIN] & self.raised[MAIN] == 0,
            _ => { self.cp15.insert((n, m, op), v); }
        }
        let size = |v: u32| (0x200u64 << (v >> 1 & 31)).min(1 << 32);
        let (d, i) = (self.cp15_read(9, 1, 0).unwrap(), self.cp15_read(9, 1, 1).unwrap());
        self.dtcm_at = if self.control & 1 << 16 != 0 { (d & 0xFFFF_F000, (size(d) - 1) as u32) } else { (1, 0) };
        self.itcm_size = if self.control & 1 << 18 != 0 { size(i).min(0x0200_0000) as u32 } else { 0 };
        true
    }

    // ---- Memory ----

    /// The shared 32 KB: where this processor sees address `a`.
    fn shared_at(&self, c: usize, a: u32) -> Option<usize> {
        let a = a as usize;
        match (self.shared_for, c) { (0, MAIN) | (3, SECOND) => Some(a & 0x7FFF), (1, MAIN) | (2, SECOND) => Some(0x4000 | a & 0x3FFF), (2, MAIN) | (1, SECOND) => Some(a & 0x3FFF), _ => None }
    }

    pub fn read(&mut self, c: usize, a: u32, size: u32) -> u32 {
        if c == MAIN {
            if a < self.itcm_size { return get(&self.itcm, a as usize & 0x7FFF, size) }
            if a & !self.dtcm_at.1 == self.dtcm_at.0 { return get(&self.dtcm, a as usize & 0x3FFF, size) }
        }
        match a >> 24 {
            2 => get(&self.ram, a as usize & 0x3F_FFFF, size),
            3 => match self.shared_at(c, a) {
                Some(at) if c == MAIN || a < 0x0380_0000 => get(&self.shared, at, size),
                _ if c == SECOND => get(&self.own7, a as usize & 0xFFFF, size),
                _ => 0,
            },
            4 => self.io_read(c, a, size),
            5 if c == MAIN => get(&self.video.colours, a as usize & 0x7FF, size),
            6 => self.video.read(c == SECOND, a, size),
            7 if c == MAIN => get(&self.video.sprites, a as usize & 0x7FF, size),
            8..=0xA => if c == (self.io[MAIN][0x204] >> 7) as usize { 0xFFFF_FFFFu32 >> (32 - size * 8) } else { 0 },
            0xFF if c == MAIN && a >= 0xFFFF_0000 => if a & 0xF000 == 0 { get(&self.bios9, a as usize & 0xFFF, size) } else { 0 },
            0 if c == SECOND && a < 0x4000 => get(&self.bios7, a as usize, size),
            _ => 0,
        }
    }

    pub fn write(&mut self, c: usize, a: u32, size: u32, v: u32) {
        if c == MAIN {
            if a < self.itcm_size { return put(&mut self.itcm, a as usize & 0x7FFF, size, v) }
            if a & !self.dtcm_at.1 == self.dtcm_at.0 { return put(&mut self.dtcm, a as usize & 0x3FFF, size, v) }
        }
        match a >> 24 {
            2 => put(&mut self.ram, a as usize & 0x3F_FFFF, size, v),
            3 => match self.shared_at(c, a) {
                Some(at) if c == MAIN || a < 0x0380_0000 => put(&mut self.shared, at, size, v),
                _ if c == SECOND => put(&mut self.own7, a as usize & 0xFFFF, size, v),
                _ => {}
            },
            4 => self.io_write(c, a, size, v),
            5 if c == MAIN && size > 1 => put(&mut self.video.colours, a as usize & 0x7FF, size, v),
            6 if size > 1 || c == SECOND => self.video.write(c == SECOND, a, size, v),
            7 if c == MAIN && size > 1 => put(&mut self.video.sprites, a as usize & 0x7FF, size, v),
            _ => {}
        }
    }

    /// What the program wrote into the registers of one of the two engines.
    pub fn io_byte(&self, screen: u32, r: usize) -> u8 {
        let upper = self.io[MAIN][0x305] & 0x80 != 0; // the first engine draws the upper screen
        self.io[MAIN][r + if (screen == 0) == upper { 0 } else { 0x1000 }]
    }

    // ---- Registers ----

    fn io_read(&mut self, c: usize, a: u32, size: u32) -> u32 {
        let r = a & 0xFF_FFFF;
        match r & !3 {
            0x10_0000 => return self.receive(c) >> ((r & 3) * 8),
            0x10_0010 => return self.card_word() >> ((r & 3) * 8),
            _ if r >= 0x2000 => return 0,
            _ => {}
        }
        match size {
            4 => self.reg(c, r) | self.reg(c, r + 2) << 16,
            2 => self.reg(c, r),
            _ => self.reg(c, r & !1) >> ((r & 1) * 8) & 0xFF,
        }
    }

    /// 16 bits of a register.
    fn reg(&mut self, c: usize, r: u32) -> u32 {
        let kept = get(&self.io[c], r as usize, 2);
        match r {
            4 => {
                let vblank = (192..262).contains(&self.line);
                let hblank = self.t >= self.line_from + HBLANK;
                let want = kept >> 8 | (kept & 0x80) << 1;
                kept & 0xFFB8 | vblank as u32 | (hblank as u32) << 1 | ((want == self.line) as u32) << 2
            }
            6 => self.line,
            0xB0..=0xDF if (r - 0xB0) % 12 >= 8 => self.copies[c][(r - 0xB0) as usize / 12].control >> ((r - 0xB0) % 12 - 8) * 8 & 0xFFFF,
            0x100..=0x10F => { let (n, t) = ((r as usize >> 2) & 3, self.t); if r & 2 == 0 { self.timers[c][n].now(n, t) & 0xFFFF } else { self.timers[c][n].control as u32 } }
            0x130 => !(self.keys as u32) & 0x3FF,
            0x136 if c == SECOND => 0x7F & !(self.keys as u32 >> 10 & 3) & !((self.touch.is_some() as u32) << 6),
            0x138 if c == SECOND => self.clock.read() as u32,
            0x180 => (self.ipc[c].sync & 0x4F00) as u32 | (self.ipc[c ^ 1].sync >> 8 & 15) as u32,
            0x184 => {
                let (out, back) = (&self.ipc[c], &self.ipc[c ^ 1].queue);
                (out.control & 0x8404) as u32 | out.queue.is_empty() as u32 | (out.queue.len() as u32 >> 4) << 1 | (back.is_empty() as u32) << 8 | (back.len() as u32 >> 4) << 9 | (out.error as u32) << 14
            }
            0x1A0 => self.card.spi as u32,
            0x1A2 => self.save.out as u32,
            0x1A4 => self.card.control & 0xFFFF,
            0x1A6 => (self.card.control >> 16) & 0xFF7F | (self.card.ready as u32) << 7,
            0x1C0 if c == SECOND => self.spi.control as u32 | ((self.t < self.spi.busy) as u32) << 7,
            0x1C2 if c == SECOND => self.spi.out as u32,
            0x204 if c == SECOND => kept & 0x7F | get(&self.io[MAIN], 0x204, 2) & 0xFF80,
            0x208 => self.ime[c] as u32,
            0x210 => self.enabled[c] & 0xFFFF,
            0x212 => self.enabled[c] >> 16,
            0x214 => self.raised[c] & 0xFFFF,
            0x216 => self.raised[c] >> 16,
            0x240 if c == SECOND => self.video.banks_of_second() | (self.shared_for as u32) << 8,
            0x240..=0x249 => if r == 0x246 { (self.shared_for as u32) << 8 } else { 0 },
            0x280 | 0x2B0 if c == MAIN => kept & 0x7FFF | ((self.t < self.math_from) as u32) << 15,
            0x602 if c == MAIN => kept & 0xC000 | 0x0600, // the 3D part is idle and its queue empty
            0x320..=0x6A3 if c == MAIN => 0,
            _ => kept,
        }
    }

    fn io_write(&mut self, c: usize, a: u32, size: u32, v: u32) {
        let r = a & 0xFF_FFFF;
        if r & !3 == 0x188 {
            if size == 4 { self.send(c, v) }
            return;
        }
        if r >= 0x2000 {
            if c == MAIN && r == 0xFF_FA14 || r == 0xFF_FA18 && c == MAIN {
                let bytes: Vec<u8> = (0..1024).map(|i| self.read(MAIN, v + i, 1) as u8).take_while(|b| *b != 0).collect();
                self.text.push(String::from_utf8_lossy(&bytes).trim_end_matches('\n').to_owned());
            }
            return;
        }
        match size {
            4 => { self.set(c, r, v & 0xFFFF, 0xFFFF); self.set(c, r + 2, v >> 16, 0xFFFF) }
            2 => self.set(c, r, v, 0xFFFF),
            _ => { let s = (r & 1) * 8; self.set(c, r & !1, v << s, 0xFF << s) }
        }
    }

    /// Writes those bits of a 16-bit register that are in `mask`.
    fn set(&mut self, c: usize, r: u32, v: u32, mask: u32) {
        let old = get(&self.io[c], r as usize, 2);
        let new = old & !mask | v & mask;
        put(&mut self.io[c], r as usize, 2, new);
        let t = self.t;
        match r {
            0x28..=0x2F | 0x38..=0x3F | 0x1028..=0x102F | 0x1038..=0x103F if c == MAIN => self.video.reference(r as usize, &self.io[MAIN]),
            0xB0..=0xDF => {
                let (n, part) = ((r - 0xB0) as usize / 12, (r - 0xB0) % 12);
                let one = &mut self.copies[c][n];
                let whole = |old: u32| if part & 2 == 0 { old & 0xFFFF_0000 | new } else { old & 0xFFFF | new << 16 };
                match part { 0 | 2 => one.from = whole(one.from), 4 | 6 => one.to = whole(one.to), _ => {
                    let before = one.control;
                    one.control = whole(one.control);
                    if one.control & !before & 1 << 31 != 0 {
                        (one.at_from, one.at_to) = (one.from, one.to);
                        let mode = if c == MAIN { one.control >> 27 & 7 } else { one.control >> 28 & 3 };
                        if mode == 0 { self.copy(c, n) }
                        else if self.card.ready && (c == MAIN && mode == 5 || c == SECOND && mode == 2) { self.copy(c, n) }
                        else if c == MAIN && matches!(mode, 4 | 6 | 7) { self.missing.insert(format!("copying that starts by {}", ["the main memory display", "", "the GBA slot", "the 3D queue"][mode as usize - 4])); if mode == 7 { self.copy(c, n) } }
                    }
                } }
            }
            0x100..=0x10F => {
                let n = (r as usize >> 2) & 3;
                let one = &mut self.timers[c][n];
                if r & 2 == 0 { one.reload = new as u16 } else {
                    let (on, value) = (one.on(), one.now(n, t));
                    one.value = value;
                    one.from = t;
                    one.control = new as u16;
                    if one.on() && !on { one.value = one.reload as u32 }
                }
            }
            0x138 if c == SECOND => self.clock.write(new as u8),
            0x180 => {
                self.ipc[c].sync = new as u16 & 0x4F00;
                if new & 0x2000 & mask != 0 && self.ipc[c ^ 1].sync & 0x4000 != 0 { self.raise(c ^ 1, irq::SYNC) }
            }
            0x184 => {
                let before = self.ipc[c].control;
                if v & mask & 8 != 0 { self.ipc[c].queue.clear(); self.ipc[c].last = 0 }
                if v & mask & 0x4000 != 0 { self.ipc[c].error = false }
                self.ipc[c].control = new as u16 & 0x8404;
                let up = new as u16 & !before;
                if up & 4 != 0 && self.ipc[c].queue.is_empty() { self.raise(c, irq::FIFO_EMPTY) }
                if up & 0x400 != 0 && !self.ipc[c ^ 1].queue.is_empty() { self.raise(c, irq::FIFO_FULL) }
            }
            0x1A0 => self.card.spi = new as u16 & 0xE043,
            0x1A2 => if self.card.spi & 0xA000 == 0xA000 && mask & 0xFF != 0 { let hold = self.card.spi & 0x40 != 0; self.save.byte(new as u8, hold) },
            0x1A4 => self.card.control = self.card.control & 0xFFFF_0000 | new,
            0x1A6 => {
                let start = v & mask & 0x8000 != 0 && self.card.control >> 31 == 0;
                self.card.control = self.card.control & 0x8000_FFFF | (new & 0x7FFF) << 16;
                if start { self.card_start(c) }
            }
            0x1C0 if c == SECOND => { if new & 0x8000 == 0 { self.spi.end() } self.spi.control = new as u16 & 0xCF03 }
            0x1C2 if c == SECOND => if self.spi.control & 0x8000 != 0 && mask & 0xFF != 0 {
                if self.spi.byte(new as u8, self.touch) { self.stopped = Some("switched off".into()) }
                self.spi.busy = t + (64 << (self.spi.control & 3));
            },
            0x208 => self.ime[c] = new & 1 != 0,
            0x210 => self.enabled[c] = self.enabled[c] & 0xFFFF_0000 | new,
            0x212 => self.enabled[c] = self.enabled[c] & 0xFFFF | new << 16,
            0x214 => self.raised[c] &= !(v & mask),
            0x216 => { self.raised[c] &= !((v & mask) << 16); self.queue_has_room() }
            0x602 if c == MAIN => self.queue_has_room(),
            0x240..=0x249 if c == MAIN => for i in 0..2 {
                let (b, at) = ((new >> (i * 8)) as u8, r - 0x240 + i);
                if mask >> (i * 8) & 0xFF != 0 { match at { 7 => self.shared_for = b & 3, 0..=6 => self.video.bank(at as usize, b), 8 | 9 => self.video.bank(at as usize - 1, b), _ => {} } }
            },
            0x280..=0x29F if c == MAIN => self.divide(),
            0x2B0..=0x2BF if c == MAIN => self.root(),
            0x300 if c == SECOND && mask & 0xFF00 != 0 => match new >> 14 { 2 | 3 => self.halted[c] = true, _ => {} },
            0x400..=0x4FF if c == SECOND && r & 15 == 2 && new & 0x8000 != 0 => {
                self.missing.insert("sound".into());
                if new >> 11 & 3 != 1 { put(&mut self.io[c], r as usize, 2, new & 0x7FFF) } // a sound that ends by itself: over at once
            }
            0x320..=0x6A3 if c == MAIN && r != 0x600 && r != 0x602 && new != 0 => { self.missing.insert("3D".into()); }
            _ => {}
        }
    }

    /// The 3D queue is always empty here: who asked to hear about room in it hears it at once.
    fn queue_has_room(&mut self) { if matches!(self.io[MAIN][0x603] >> 6, 1 | 2) { self.raise(MAIN, irq::QUEUE) } }

    pub fn raise(&mut self, c: usize, which: u32) {
        self.raised[c] |= which;
        if self.enabled[c] & self.raised[c] != 0 { self.halted[c] = false }
    }

    fn send(&mut self, c: usize, v: u32) {
        let one = &mut self.ipc[c];
        if one.control & 0x8000 == 0 { return }
        if one.queue.len() == 16 { one.error = true; return }
        one.queue.push_back(v);
        if one.queue.len() == 1 && self.ipc[c ^ 1].control & 0x400 != 0 { self.raise(c ^ 1, irq::FIFO_FULL) }
    }

    fn receive(&mut self, c: usize) -> u32 {
        let on = self.ipc[c].control & 0x8000 != 0;
        let from = &mut self.ipc[c ^ 1];
        if !on { return from.queue.front().copied().unwrap_or(from.last) }
        match from.queue.pop_front() {
            Some(v) => {
                from.last = v;
                if from.queue.is_empty() && from.control & 4 != 0 { self.raise(c ^ 1, irq::FIFO_EMPTY) }
                v
            }
            None => { let last = from.last; self.ipc[c].error = true; last }
        }
    }

    fn divide(&mut self) {
        let io = &self.io[MAIN];
        let long = |at: usize| (word(io, at) as u64 | (word(io, at + 4) as u64) << 32) as i64;
        let mode = io[0x280] & 3;
        let (a, b) = (if mode == 0 { long(0x290) as i32 as i64 } else { long(0x290) }, if mode == 2 { long(0x298) } else { long(0x298) as i32 as i64 });
        let (mut q, r) = if b == 0 { (if a < 0 { 1 } else { -1 }, a) } else { (a.wrapping_div(b), a.wrapping_rem(b)) };
        if mode == 0 && (b == 0 || a == i32::MIN as i64 && b == -1) { q = if b == 0 { q ^ !0xFFFF_FFFFi64 } else { q & 0xFFFF_FFFF } } // the upper half comes out wrong in the console too
        let flag = (long(0x298) == 0) as u8;
        let io = &mut self.io[MAIN];
        io[0x281] = io[0x281] & !0x40 | flag << 6;
        for (at, v) in [(0x2A0, q), (0x2A8, r)] { io[at..at + 8].copy_from_slice(&v.to_le_bytes()); }
        self.math_from = self.t + if mode == 0 { 18 } else { 34 };
    }

    fn root(&mut self) {
        let io = &mut self.io[MAIN];
        let v = if io[0x2B0] & 1 == 0 { word(io, 0x2B8) as u64 } else { word(io, 0x2B8) as u64 | (word(io, 0x2BC) as u64) << 32 };
        put(io, 0x2B4, 4, v.isqrt() as u32);
        self.math_from = self.t + 13;
    }

    // ---- Copying ----

    fn copy(&mut self, c: usize, n: usize) {
        let one = self.copies[c][n];
        let control = one.control;
        let mode = if c == MAIN { control >> 27 & 7 } else { control >> 28 & 3 };
        let card = c == MAIN && mode == 5 || c == SECOND && mode == 2;
        let mask = if c == MAIN { 0x1F_FFFF } else if n == 3 { 0xFFFF } else { 0x3FFF };
        let whole = match control & mask { 0 => mask + 1, x => x };
        let size = if control & 1 << 26 != 0 { 4 } else { 2 };
        let step = |way: u32| match way { 1 => (size as i32).wrapping_neg() as u32, 2 => 0, _ => size };
        let (to_step, from_step) = (step(control >> 21 & 3), step(control >> 23 & 3));
        let (mut from, mut to) = (one.at_from & !(size - 1), one.at_to & !(size - 1));
        let again = control & 1 << 25 != 0 && mode != 0;
        let mut left = whole;
        while left > 0 && !(card && !self.card.ready) {
            let v = self.read(c, from, size);
            self.write(c, to, size, v);
            (from, to, left) = (from.wrapping_add(from_step), to.wrapping_add(to_step), left - 1);
            self.t += 1;
            if card {
                self.card_next();
                if left == 0 && again && self.card.ready { left = whole }
            }
        }
        let one = &mut self.copies[c][n];
        (one.at_from, one.at_to) = (from, if again && control >> 21 & 3 == 3 { one.to } else { to });
        if card && self.card.left > 0 { return } // it goes on with the next words
        if !again { one.control &= 0x7FFF_FFFF }
        if control & 1 << 30 != 0 { self.raise(c, irq::DMA << n) }
    }

    fn copies_at(&mut self, main: u32, second: Option<u32>) {
        for (c, mode) in [(MAIN, Some(main)), (SECOND, second)] {
            for n in 0..4 {
                let k = self.copies[c][n].control;
                if k >> 31 != 0 && Some(if c == MAIN { k >> 27 & 7 } else { k >> 28 & 3 }) == mode { self.copy(c, n) }
            }
        }
    }

    // ---- Cartridge ----

    fn card_start(&mut self, c: usize) {
        let head: Vec<u8> = self.io[c][0x1A8..0x1B0].to_vec();
        let size = match self.card.control >> 24 & 7 { 0 => 0, 7 => 4, n => 0x100 << n };
        self.card.left = size;
        self.card.id = head[0] != 0xB7;
        self.card.at = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
        self.card.control |= 1 << 31;
        self.card.ready = false;
        // The command is 8 bytes long, then the first gap.
        self.card.ready_at = self.t + self.card_byte() * (8 + 4 + (self.card.control & 0x1FFF) as u64);
        if size == 0 { self.card_end() }
    }

    fn card_byte(&self) -> u64 { if self.card.control & 1 << 27 != 0 { 8 } else { 5 } }

    fn card_end(&mut self) {
        self.card.control &= 0x7FFF_FFFF;
        self.card.ready = false;
        let c = (self.io[MAIN][0x205] >> 3 & 1) as usize;
        if self.card.spi & 0x4000 != 0 { self.raise(c, irq::CARD) }
    }

    /// The word that waits. Reading it lets the next one come.
    fn card_word(&mut self) -> u32 {
        if !self.card.ready { return 0 }
        let v = if self.card.id { self.chip_id() } else {
            let mut at = self.card.at as usize;
            if at < 0x8000 { at = 0x8000 + (at & 0x1FF) } // the start cannot be read any more
            if at + 4 <= self.rom.len() { word(&self.rom, at) } else { 0xFFFF_FFFF }
        };
        self.card.at = self.card.at & !0xFFF | (self.card.at + 4) & 0xFFF;
        self.card.left -= 4;
        self.card.ready = false;
        // A second gap after each 512 bytes.
        let gap = if self.card.left & 0x1FF == 0 { self.card.control as u64 >> 16 & 0x3F } else { 0 };
        self.card.ready_at = self.t + self.card_byte() * (4 + gap);
        if self.card.left == 0 { self.card_end() }
        v
    }

    /// Copying waits for the next word.
    fn card_next(&mut self) { if self.card.left > 0 { self.t = self.t.max(self.card.ready_at); self.card.ready = true } }

    // ---- Time ----

    fn next_event(&self) -> u64 {
        let mut next = self.line_from + if self.in_hblank { LINE } else { HBLANK };
        for c in 0..2 { for n in 0..4 {
            let one = &self.timers[c][n];
            if one.on() && !one.cascade(n) { next = next.min(one.from + ((0x1_0000 - one.value as u64) << one.shift())) }
        } }
        if self.card.left > 0 && !self.card.ready { next = next.min(self.card.ready_at) }
        if self.spi.control & 0x4000 != 0 && self.spi.busy > self.now { next = next.min(self.spi.busy) }
        next.max(self.now + 1)
    }

    /// Everything that happens at this moment. True: the picture is complete.
    fn events(&mut self) -> bool {
        for c in 0..2 { self.timers_at(c) }
        if self.spi.control & 0x4000 != 0 && self.spi.busy != 0 && self.spi.busy <= self.now { self.spi.busy = 0; self.raise(SECOND, irq::SPI) }
        if self.card.left > 0 && !self.card.ready && self.card.ready_at <= self.now {
            self.card.ready = true;
            self.copies_at(5, Some(2));
        }
        if !self.in_hblank && self.now >= self.line_from + HBLANK {
            self.in_hblank = true;
            if self.line < 192 { self.video.line(self.line as usize, &mut self.io[MAIN]) }
            for c in 0..2 { if self.io[c][4] & 0x10 != 0 { self.raise(c, irq::HBLANK) } }
            if self.line < 192 { self.copies_at(2, None) }
        }
        if self.now < self.line_from + LINE { return false }
        self.line_from += LINE;
        self.in_hblank = false;
        self.line = (self.line + 1) % LINES;
        self.video.begin(self.line, &self.io[MAIN]);
        for c in 0..2 {
            let kept = get(&self.io[c], 4, 2);
            if kept & 0x20 != 0 && kept >> 8 | (kept & 0x80) << 1 == self.line { self.raise(c, irq::VCOUNT) }
            if self.line == 192 && kept & 8 != 0 { self.raise(c, irq::VBLANK) }
        }
        if self.line == 192 {
            self.video.vblank(&mut self.io[MAIN]);
            self.copies_at(1, Some(1));
        }
        if self.line == 0 { self.clock.pass(LINE * LINES as u64) }
        self.line == 0
    }

    fn timers_at(&mut self, c: usize) {
        let mut carry = false;
        for n in 0..4 {
            let now = self.now;
            let one = &mut self.timers[c][n];
            if !one.on() { carry = false; continue }
            let mut over = 0;
            if one.cascade(n) {
                if carry { one.value += 1; if one.value > 0xFFFF { one.value = one.reload as u32; over = 1 } }
            } else {
                while one.now(n, now) > 0xFFFF {
                    one.from += (0x1_0000 - one.value as u64) << one.shift();
                    one.value = one.reload as u32;
                    over += 1;
                }
            }
            carry = over > 0;
            if carry && one.control & 0x40 != 0 { self.raise(c, irq::TIMER << n) }
        }
    }

    // ---- The functions in the console's own ROM ----

    fn service(&mut self, c: usize, cpu: &mut Cpu, n: u32) {
        let (a, b, k) = (cpu.regs[0], cpu.regs[1], cpu.regs[2]);
        match n {
            3 => self.t += a as u64 * 2,
            4 | 5 => {
                let (first, want) = if n == 5 { (true, 1) } else { (a != 0, b) };
                let flags = if c == MAIN { self.dtcm_at.0.wrapping_add(0x3FF8) } else { 0x0380_FFF8 };
                let seen = self.read(c, flags, 4);
                self.ime[c] = true;
                if (self.waiting[c] || !first) && seen & want != 0 {
                    self.write(c, flags, 4, seen & !want);
                    self.waiting[c] = false;
                    return;
                }
                if !self.waiting[c] { self.write(c, flags, 4, seen & !want) }
                self.waiting[c] = true;
                self.halted[c] = self.enabled[c] & self.raised[c] == 0;
                cpu.branch = Some(cpu.regs[15]); // and look again
            }
            6 | 7 => self.halted[c] = true,
            8 if c == SECOND => put(&mut self.io[SECOND], 0x504, 2, if a != 0 { 0x200 } else { 0 }),
            9 => {
                let (x, y) = (a as i32, b as i32);
                if y != 0 { (cpu.regs[0], cpu.regs[1], cpu.regs[3]) = (x.wrapping_div(y) as u32, x.wrapping_rem(y) as u32, x.wrapping_div(y).unsigned_abs()) }
            }
            0xB | 0xC => {
                let (size, count) = if n == 0xC { (4, (k & 0x1F_FFFF).next_multiple_of(8)) } else { (if k & 1 << 26 != 0 { 4 } else { 2 }, k & 0x1F_FFFF) };
                let (mut from, mut to) = (a & !(size - 1), b & !(size - 1));
                for _ in 0..count {
                    let v = self.read(c, from, size);
                    self.write(c, to, size, v);
                    to = to.wrapping_add(size);
                    if k & 1 << 24 == 0 { from = from.wrapping_add(size) }
                }
                self.t += count as u64 * 2;
            }
            0xD => cpu.regs[0] = a.isqrt(),
            0xE => {
                let mut crc = a & 0xFFFF;
                for i in 0..k { crc ^= self.read(c, b.wrapping_add(i), 1); for _ in 0..8 { crc = crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 } } }
                cpu.regs[0] = crc;
                self.t += k as u64 * 4;
            }
            0xF => cpu.regs[0] = 0,
            0x10 => self.unpack_bits(c, a, b, k),
            0x11 | 0x14 => {
                let head = self.read(c, a, 4);
                let bytes = self.unpack(c, a.wrapping_add(4), head >> 8, n == 0x11);
                for (i, v) in bytes.iter().enumerate() { self.write(c, b.wrapping_add(i as u32), 1, *v as u32) }
                self.t += bytes.len() as u64 * 4;
            }
            0x1F if c == SECOND => self.halted[c] = true,
            _ => { self.missing.insert(format!("function {n:#x} of the console's own ROM, {} processor", ["main", "second"][c])); }
        }
    }

    fn unpack_bits(&mut self, c: usize, from: u32, to: u32, info: u32) {
        let (n, small, big, offset) = (self.read(c, info, 2), self.read(c, info + 2, 1), self.read(c, info + 3, 1), self.read(c, info + 4, 4));
        let (mut out, mut filled, mut to) = (0u32, 0, to);
        for i in 0..n {
            let b = self.read(c, from + i, 1);
            for s in (0..8).step_by(small.max(1) as usize) {
                let v = b >> s & ((1 << small) - 1);
                let v = if v != 0 || offset >> 31 != 0 { v.wrapping_add(offset & 0x7FFF_FFFF) } else { 0 };
                out |= v << filled;
                filled += big;
                if filled >= 32 { self.write(c, to, 4, out); (out, filled, to) = (0, 0, to + 4) }
            }
        }
    }

    fn unpack(&mut self, c: usize, mut at: u32, size: u32, lz: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(size as usize);
        let mut next = |s: &mut Self| { let v = s.read(c, at, 1); at = at.wrapping_add(1); v };
        while (out.len() as u32) < size {
            let flags = next(self);
            if lz {
                for bit in (0..8).rev() {
                    if out.len() as u32 >= size { break }
                    if flags >> bit & 1 == 0 { out.push(next(self) as u8); continue }
                    let (x, y) = (next(self), next(self));
                    let back = ((x & 15) << 8 | y) as usize + 1;
                    for _ in 0..(x >> 4) + 3 { let v = out.len().checked_sub(back).map_or(0, |i| out[i]); out.push(v) }
                }
            } else if flags & 0x80 != 0 {
                let v = next(self) as u8;
                out.extend(std::iter::repeat_n(v, (flags & 0x7F) as usize + 3));
            } else {
                for _ in 0..flags + 1 { let v = next(self) as u8; out.push(v) }
            }
        }
        out.truncate(size as usize);
        out
    }
}
