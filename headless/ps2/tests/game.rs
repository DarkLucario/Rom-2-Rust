//! The test game. It takes the place of Sony's BIOS, so it runs without one: both processors start at its first instruction.
//! The IOP reads the controller, the clock and the memory card, the main processor (EE) shows them. Built by test_headless.py.
#![no_std]
#![no_main]
#![no_builtins]
#![feature(asm_experimental_arch)]
use core::arch::global_asm;
use core::ptr::{read_volatile, write_volatile};

global_asm!(
    r#"
.set noreorder
.set noat
.section .start, "ax"
.globl start
start:
  mfc0 $t0, $15          # which processor is this?
  nop
  srl $t0, $t0, 8
  lui $sp, 0xA010        # both have their memory here
  beq $t0, $zero, 1f
  nop
  la $t1, ee
  jr $t1
  nop
1: la $t1, iop
  jr $t1
  nop
"#
);

unsafe fn r32(at: u32) -> u32 { unsafe { read_volatile(at as *const u32) } }
unsafe fn w32(at: u32, v: u32) { unsafe { write_volatile(at as *mut u32, v) } }
unsafe fn w16(at: u32, v: u16) { unsafe { write_volatile(at as *mut u16, v) } }
unsafe fn r8(at: u32) -> u8 { unsafe { read_volatile(at as *const u8) } }
unsafe fn w8(at: u32, v: u8) { unsafe { write_volatile(at as *mut u8, v) } }

/// Words in the memory of the IOP that both use: question, answer, buttons, sticks, clock (2), card.
const WORDS: u32 = 0x1000;
const L3: u32 = 1 << 1;
const TRIANGLE: u32 = 1 << 12;
const CIRCLE: u32 = 1 << 13;
const CROSS: u32 = 1 << 14;
const SQUARE: u32 = 1 << 15;

// ---- IOP ----

const BUFFER: u32 = 0xA000_2000;

/// Sends SIZE bytes from BUFFER to the controller or the card, and puts the answer there.
unsafe fn exchange(size: u32) {
    unsafe {
        w32(0xBF80_8200, size << 8 | size << 18);
        w32(0xBF80_8204, 0);
        for i in 0..size { w8(0xBF80_8260, r8(BUFFER + i)); }
        w32(0xBF80_8268, 1);
        for i in 0..size { w8(BUFFER + i, r8(0xBF80_8264)); }
        w32(0xBF80_8280, 1);
    }
}

unsafe fn send(bytes: &[u8]) {
    unsafe {
        for (i, b) in (0..).zip(bytes) { w8(BUFFER + i, *b); }
        exchange(bytes.len() as u32);
    }
}

/// 128 bytes in page 0x1000 of the card, a free one: 0x43 reads, 0x42 writes the numbers from FIRST.
unsafe fn card(command: u8, first: u8) {
    unsafe {
        send(&[0x81, if command == 0x42 { 0x22 } else { 0x23 }, 0, 0x10, 0, 0, 0x10, 0, 0]);
        w8(BUFFER, 0x81);
        w8(BUFFER + 1, command);
        w8(BUFFER + 2, 128);
        for i in 0..131 { w8(BUFFER + 3 + i, if i < 128 { first.wrapping_add(i as u8) } else { 0 }); }
        exchange(134);
    }
}

/// A tone: 14 samples up, 14 down. The right side is half as loud.
unsafe fn tone() {
    const CORE1: u32 = 0xBF90_0400;
    const PLACE: u16 = 0x5000;
    unsafe {
        w16(CORE1 + 0x19A, 0xC000);
        w16(CORE1 + 0x1A8, 0);
        w16(CORE1 + 0x1AA, PLACE);
        w16(CORE1 + 0x19A, 0xC010);
        for v in [0x0700u16, 0x2222, 0x2222, 0x2222, 0x2222, 0xEE22, 0xEEEE, 0xEEEE] {
            // one block: 2 bytes of head and 28 samples of 4 bits
            w16(CORE1 + 0x1AC, v);
        }
        w16(CORE1 + 0x19A, 0xC000);
        for (at, v) in [(0u32, 0x3FFFu16), (2, 0x1FFF), (4, 0x1000), (6, 0x00FF), (8, 0x1FC0), (0x1C0, 0), (0x1C2, PLACE), (0x198, 0x0C00), (0x188, 1), (0x190, 1)] {
            w16(CORE1 + at, v);
        }
        w16(0xBF90_0788, 0x3FFF);
        w16(0xBF90_078A, 0x3FFF);
        w16(CORE1 + 0x1A0, 1);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn iop() -> ! {
    let words = 0xA000_0000 + WORDS;
    unsafe {
        for i in 0..8 { w32(words + i * 4, 0); }
        send(&[1, 0x43, 0, 1, 0]); // the controller: with sticks
        send(&[1, 0x44, 0, 1, 3, 0, 0, 0, 0]);
        send(&[1, 0x43, 0, 0, 0, 0, 0, 0, 0]);
        w8(0xBF40_2016, 8); // the clock
        for i in 0..8 { w8(words + 16 + i, r8(0xBF40_2018)); }
        let mut before = 0;
        loop {
            let question = r32(words);
            if question == r32(words + 4) { continue; }
            send(&[1, 0x42, 0, 0, 0, 0, 0, 0, 0]);
            let keys = !(r8(BUFFER + 3) as u32 | (r8(BUFFER + 4) as u32) << 8) & 0xFFFF;
            w32(words + 8, keys);
            for (i, from) in [7, 8, 5, 6].into_iter().enumerate() { w8(words + 12 + i as u32, r8(BUFFER + from)); }
            let new = keys & !before;
            before = keys;
            if new & CROSS != 0 { tone(); }
            if new & CIRCLE != 0 { card(0x42, 0x40); }
            if new & SQUARE != 0 {
                card(0x43, 0);
                for i in 0..4 { w8(words + 24 + i, r8(BUFFER + 4 + i)); }
            }
            w32(words + 4, question);
        }
    }
}

// ---- EE ----

const PACKET: u32 = 0x0030_0000;
/// What the tests look at in main.bin.
const SHARED: u32 = 0xA020_0000;

unsafe fn gs(at: u32, low: u32, high: u32) {
    unsafe {
        w32(0xB200_0000 + at, low);
        w32(0xB200_0004 + at, high);
    }
}

struct List(u32);
impl List {
    /// One register of the GS.
    unsafe fn set(&mut self, register: u32, low: u32, high: u32) {
        unsafe {
            for v in [low, high, register, 0] {
                w32(0xA000_0000 + self.0, v);
                self.0 += 4;
            }
        }
    }
}

/// Three bands of 80 lines, each in one colour, straight into the picture.
unsafe fn draw(colours: [u32; 3]) {
    unsafe {
        let mut list = List(PACKET);
        list.set(0, 0, 0); // room for the head
        list.set(0x4C, 10 << 16, 0); // FRAME: 640 wide, 32 bits
        list.set(0x18, 0, 0); // XYOFFSET
        list.set(0x40, 639 << 16, 447 << 16); // SCISSOR
        list.set(0x47, 0x3_0000, 0); // TEST: no depth
        list.set(0x4E, 0x1_0000, 1); // ZBUF: not written
        for (i, c) in (0u32..).zip(colours) {
            list.set(0, 6, 0); // PRIM: sprite
            list.set(1, c & 0xFF_FFFF | 0x8000_0000, 0);
            list.set(5, i * 80 * 16 << 16, 0);
            list.set(5, 640 * 16 | ((i + 1) * 80 * 16) << 16, 0);
        }
        let count = (list.0 - PACKET) / 16 - 1;
        List(PACKET).set(0xE, count | 0x8000, 1 << 28); // the head: COUNT registers, each with its own number
        w32(0xB000_A010, PACKET);
        w32(0xB000_A020, count + 1);
        w32(0xB000_A000, 0x101);
        while r32(0xB000_A000) & 0x100 != 0 {}
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ee() -> ! {
    let words = 0xBC00_0000 + WORDS;
    unsafe {
        w32(0xB000_E000, 1); // DMA on
        gs(0x1000, 0x200, 0); // GS reset
        gs(0x00, 0xFF61, 0); // PMODE: circuit 1
        gs(0x20, 0, 0); // SMODE2: not interlaced
        gs(0x70, 10 << 9, 0); // DISPFB1
        gs(0x80, 636 | 50 << 12 | 3 << 23, 2559 | 239 << 12); // DISPLAY1
        let (mut frame, mut before) = (0u32, 0u32);
        w32(0xB000_F000, 4);
        loop {
            while r32(0xB000_F000) & 4 == 0 {} // the vertical blank
            w32(0xB000_F000, 4);
            frame += 1;
            w32(words, frame);
            while r32(words + 4) != frame {}
            let (keys, sticks) = (r32(words + 8), r32(words + 12));
            for (i, v) in (0..).zip([frame, keys, sticks, r32(words + 16), r32(words + 20), r32(words + 24)]) { w32(SHARED + i * 4, v); }
            draw([keys, sticks & 0xFFFF, sticks >> 16]);
            let new = keys & !before;
            before = keys;
            if new & L3 != 0 { for b in b"hello from the game\n" { w8(0xB000_F180, *b); } }
            if new & TRIANGLE != 0 { w32(SHARED + 32, r32(0x5000_0000)); }
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
