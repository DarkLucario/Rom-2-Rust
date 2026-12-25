//! The test game: it shows what it reads, so the tests can look at the picture. Built by test_headless.py.
#![no_std]
#![no_main]
#![no_builtins]
#![feature(asm_experimental_arch)]
use core::arch::global_asm;
use core::ptr::{addr_of_mut, write_volatile};

// How a PSP program names the system calls it wants: a list of libraries, each with numbers and with places for the console to fill in.
global_asm!(
    r#"
.set noreorder
.macro library id, name, count
  .section .rodata.names, "a"
  n_\id: .asciz "\name"
  .section .rodata.sceNid, "a"
  i_\id:
  .section .sceStub.text, "ax"
  s_\id:
  .section .lib.stub, "a"
  .4byte n_\id
  .2byte 0x11, 0x4001
  .byte 5, 0
  .2byte \count
  .4byte i_\id, s_\id
.endm
.macro call name, number
  .section .rodata.sceNid, "a"
  .4byte \number
  .section .sceStub.text, "ax"
  .globl \name
  \name: jr $ra
  nop
.endm
library display, sceDisplay, 2
call sceDisplaySetFrameBuf, 0x289D82FE
call sceDisplayWaitVblankStart, 0x984C27E7
library ctrl, sceCtrl, 2
call sceCtrlSetSamplingMode, 0x1F4011E6
call sceCtrlPeekBufferPositive, 0x3A622550
library exit, LoadExecForUser, 1
call sceKernelExitGame, 0x05572A5F
library io, IoFileMgrForUser, 4
call sceIoOpen, 0x109F50BC
call sceIoWrite, 0x42EC03AC
call sceIoClose, 0x810C4BC3
call sceIoGetstat, 0xACE946E8
library rtc, sceRtc, 1
call sceRtcGetCurrentClockLocalTime, 0xE7C27D1B
library utility, sceUtility, 4
call sceUtilitySavedataInitStart, 0x50C4CD57
call sceUtilitySavedataGetStatus, 0x8874DBE0
call sceUtilitySavedataUpdate, 0xD4B95FFB
call sceUtilitySavedataShutdownStart, 0x9790B33C
library ge, sceGe_user, 2
call sceGeListEnQueue, 0xAB49E76A
call sceGeDrawSync, 0xB287BD61
library audio, sceAudio, 2
call sceAudioChReserve, 0x5EC81C55
call sceAudioOutputBlocking, 0x136CAF51
library threads, ThreadManForUser, 2
call sceKernelCreateThread, 0x446D8DE6
call sceKernelStartThread, 0xF475845D

.section .rodata.sceModuleInfo, "a"
  .2byte 0, 0x101
  .asciz "HEADLESS TEST"
  .space 14
  .4byte 0, 0, 0, __stubs, __stubs_end

.text
.globl newThread  # the console takes the fifth and sixth value in registers, C for MIPS does not
newThread:
  lui $t0, 0x8000
  j sceKernelCreateThread
  move $t1, $zero
"#
);

unsafe extern "C" {
    fn sceDisplaySetFrameBuf(at: u32, stride: u32, format: u32, sync: u32) -> i32;
    fn sceDisplayWaitVblankStart() -> i32;
    fn sceCtrlSetSamplingMode(mode: u32) -> i32;
    fn sceCtrlPeekBufferPositive(pad: *mut Pad, count: i32) -> i32;
    fn sceKernelExitGame();
    fn sceIoOpen(name: *const u8, flags: u32, mode: u32) -> i32;
    fn sceIoWrite(file: i32, data: *const u8, size: u32) -> i32;
    fn sceIoClose(file: i32) -> i32;
    fn sceIoGetstat(name: *const u8, stat: *mut u32) -> i32;
    fn sceRtcGetCurrentClockLocalTime(to: *mut u32) -> i32;
    fn sceUtilitySavedataInitStart(p: *mut Save) -> i32;
    fn sceUtilitySavedataGetStatus() -> i32;
    fn sceUtilitySavedataUpdate(speed: i32) -> i32;
    fn sceUtilitySavedataShutdownStart() -> i32;
    fn sceGeListEnQueue(list: *const u32, stall: u32, callback: i32, arg: u32) -> i32;
    fn sceGeDrawSync(how: u32) -> i32;
    fn sceAudioChReserve(channel: i32, samples: i32, format: i32) -> i32;
    fn sceAudioOutputBlocking(channel: i32, volume: i32, data: *const [i16; 2]) -> i32;
    fn newThread(name: *const u8, start: extern "C" fn(), priority: i32, stack: i32) -> i32;
    fn sceKernelStartThread(thread: i32, size: i32, data: u32) -> i32;
}

#[repr(C)]
struct Pad {
    time: u32,
    keys: u32,
    stick: [u8; 2],
    rest: [u8; 6],
}

/// What sceUtilitySavedata wants, as numbers and bytes.
#[repr(C, align(16))]
struct Save([u32; 384]);

const SELECT: u32 = 1;
const START: u32 = 8;
const UP: u32 = 0x10;
const RIGHT: u32 = 0x20;
const DOWN: u32 = 0x40;
const L: u32 = 0x100;
const TRIANGLE: u32 = 0x1000;
const CIRCLE: u32 = 0x2000;
const CROSS: u32 = 0x4000;
const SQUARE: u32 = 0x8000;

const SCREEN: *mut u32 = 0x4400_0000 as _;
const SMALL: *mut u16 = 0x4410_0000 as _;
/// Read by the tests: frames, loaded byte, results of loading and saving, the clock, the date of note.txt.
const SHARED: *mut u32 = 0x0890_0000 as _;

static mut SAVE: Save = Save([0; 384]);
static mut DATA: [u8; 64] = [0; 64];
static mut LIST: [u32; 64] = [0; 64];
static mut CORNERS: [[u32; 3]; 5] = [[0; 3]; 5];
static mut SOUND: [[i16; 2]; 1024] = [[0; 2]; 1024];
static mut TONE: bool = false;

extern "C" fn sound() {
    unsafe {
        let channel = sceAudioChReserve(-1, 1024, 0);
        let mut at = 0;
        loop {
            for s in &mut *addr_of_mut!(SOUND) {
                at = (at + 440) % 44100;
                let v = if !addr_of_mut!(TONE).read_volatile() { 0 } else if at < 22050 { 8000 } else { -8000 };
                *s = [v, -v / 2];
            }
            sceAudioOutputBlocking(channel, 0x8000, addr_of_mut!(SOUND).cast());
        }
    }
}

unsafe fn text(at: usize, s: &[u8]) {
    unsafe {
        for (i, b) in s.iter().enumerate() {
            write_volatile(addr_of_mut!(SAVE).cast::<u8>().add(at + i), *b);
        }
    }
}

/// Modes: 0 loads and 1 saves without a word, 3 saves with the console's own screens.
unsafe fn start_save(mode: u32) {
    unsafe {
        let p = addr_of_mut!(SAVE).cast::<u32>();
        for i in 0..384 {
            write_volatile(p.add(i), 0);
        }
        for (i, v) in [(0, 1536), (1, 1), (2, 1), (3, 0x11), (4, 0x13), (5, 0x12), (6, 0x10), (12, mode), (14, 1), (29, addr_of_mut!(DATA) as u32), (30, 64), (31, 64)] {
            write_volatile(p.add(i), v);
        }
        text(60, b"TEST00001");
        text(76, b"SLOT");
        text(100, b"DATA.BIN");
        text(128, b"Headless test");
        text(256, b"Slot");
        text(1500, b"0123456789abcdef"); // the key that the data is locked with
        sceUtilitySavedataInitStart(addr_of_mut!(SAVE));
    }
}

/// A grey screen, and on it a triangle with a colour in each corner that moves to the right.
unsafe fn draw(n: u32) {
    unsafe {
        let x = 100 + n % 200;
        let place = |x: u32, y: u32| x | y << 16;
        *addr_of_mut!(CORNERS) = [
            [0xFF40_4040, place(0, 8), 0], [0xFF40_4040, place(480, 272), 0],
            [0xFF00_00FF, place(x, 40), 0], [0xFF00_FF00, place(x + 100, 200), 0], [0xFFFF_0000, place(x - 80, 200), 0],
        ];
        let corners = addr_of_mut!(CORNERS) as u32;
        let list = [
            0x9C00_0000, 0x9D04_0200, 0xD200_0003, 0xD400_0000, 0xD504_3DDF, 0x1500_0000, 0x1604_3DDF, 0x4C00_0000, 0x4D00_0000, // where to draw
            0x1C00_0000, 0x1D00_0000, 0x1E00_0000, 0x2100_0000, 0x2200_0000, 0x2300_0000, 0xD300_0000, 0xE700_0001, 0xE800_0000, 0xE900_0000, 0x5000_0001,
            0x1280_011C, 0x1000_0000 | corners >> 8 & 0xF_0000, 0x0100_0000 | corners & 0xFF_FFFF, 0x0406_0002, 0x0403_0003, 0x0F00_0000, 0x0C00_0000,
        ];
        for (i, v) in list.iter().enumerate() {
            write_volatile(addr_of_mut!(LIST).cast::<u32>().add(i), *v);
        }
        sceGeListEnQueue(addr_of_mut!(LIST).cast(), 0, -1, 0);
        sceGeDrawSync(0);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn start() {
    unsafe {
        sceCtrlSetSamplingMode(1);
        sceDisplaySetFrameBuf(SCREEN as u32, 512, 3, 1);
        sceKernelStartThread(newThread(c"sound".as_ptr().cast(), sound, 0x10, 0x4000), 0, 0);
        sceRtcGetCurrentClockLocalTime(SHARED.add(4));
        start_save(0);
        let (mut before, mut n, mut saving) = (0, 0u32, 0u32);
        loop {
            sceDisplayWaitVblankStart();
            let mut pad = Pad { time: 0, keys: 0, stick: [0; 2], rest: [0; 6] };
            sceCtrlPeekBufferPositive(&mut pad, 1);
            let new = pad.keys & !before;
            before = pad.keys;
            n += 1;
            SHARED.write_volatile(n);
            draw(n);
            SCREEN.write_volatile(pad.keys);
            SCREEN.add(1).write_volatile(pad.stick[0] as u32 | (pad.stick[1] as u32) << 8);
            match sceUtilitySavedataGetStatus() {
                2 => _ = sceUtilitySavedataUpdate(1),
                3 => {
                    SHARED.add(1).write_volatile(DATA[7] as u32);
                    SHARED.add(2 + saving as usize).write_volatile(addr_of_mut!(SAVE).cast::<u32>().add(7).read_volatile());
                    sceUtilitySavedataShutdownStart();
                    if saving == 1 {
                        sceIoWrite(1, b"sav".as_ptr(), 3);
                        sceIoWrite(1, b"ed\n".as_ptr(), 3);
                    }
                }
                _ => {}
            }
            if new & (CIRCLE | SQUARE) != 0 {
                saving = 1;
                DATA[7] = 0x42;
                start_save(if new & CIRCLE != 0 { 1 } else { 3 });
            }
            if new & CROSS != 0 {
                let file = sceIoOpen(c"host0:/note.txt".as_ptr().cast(), 0x602, 0o777);
                sceIoWrite(file, b"new".as_ptr(), 3);
                sceIoClose(file);
                let mut stat = [0; 22];
                sceIoGetstat(c"host0:/note.txt".as_ptr().cast(), stat.as_mut_ptr());
                for i in 0..4 {
                    SHARED.add(8 + i).write_volatile(stat[12 + i]); // when it was last written
                }
            }
            if new & START != 0 {
                addr_of_mut!(TONE).write_volatile(true);
            }
            if new & TRIANGLE != 0 {
                (0x10 as *mut u32).write_volatile(1);
            }
            if new & SELECT != 0 {
                sceKernelExitGame();
            }
            let format = match pad.keys {
                k if k == L | UP => 0,
                k if k == L | RIGHT => 1,
                k if k == L | DOWN => 2,
                _ => 3,
            };
            if format == 3 {
                sceDisplaySetFrameBuf(SCREEN as u32, 512, 3, 1);
            } else {
                for i in 0..512 * 272 {
                    SMALL.add(i).write_volatile(0x1234);
                }
                sceDisplaySetFrameBuf(SMALL as u32, 512, format, 1);
            }
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    unsafe {
        for i in 0..n {
            to.add(i).write_volatile(from.add(i).read());
        }
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut u8, v: i32, n: usize) -> *mut u8 {
    unsafe {
        for i in 0..n {
            to.add(i).write_volatile(v as u8);
        }
    }
    to
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
