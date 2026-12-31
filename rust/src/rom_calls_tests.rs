//! The recorder with small pieces of machine code, of which it is known what should come out.
use super::*;
use crate::made::{CRT, GBA, fill, halves, link, words};

#[allow(dead_code)]
#[path = "../../rom_files/gba.rs"]
mod gba;

/// Answers every missing function with the address it was asked for.
struct Asked;
impl gba::Beside for Asked {
    fn fallback(&mut self, _: u32) -> Option<gba::Fallback> { Some(|_, a, _| a as u64) }
    fn read(&self, _: &gba::Gba, _: u32) -> Option<u32> { None }
    fn written(&mut self, _: &mut gba::Gba, _: u32, _: u32, _: u32) {}
    fn turn(&mut self, _: &mut gba::Gba, _: bool) {}
    fn begin(&mut self, _: &mut gba::Gba) {}
    fn interrupt(&mut self, _: &mut gba::Gba) -> u16 { 0 }
    fn served(&mut self, _: &mut gba::Gba, _: u16) {}
    fn save_in(&mut self, _: &[u8]) {}
    fn save_out(&mut self) -> Option<u32> { None }
}

#[test]
fn the_fallback_gets_the_mode_of_a_missing_function() {
    // Thumb: 0x100 calls. 0x200 is ARM and calls too. 0x300 is a known Thumb function, 0x400 is unknown.
    fn direct(m: &mut gba::Gba, a: &[u32]) -> u64 { m.reach(m.sp, a[0], [0; 13], |_| &[]) }
    fn pointer(m: &mut gba::Gba, a: &[u32]) -> u64 { let to = m.real(a[0]); m.reach(m.sp, to, [0; 13], |_| &[]) }
    let mut m = gba::Gba::new(vec![0; 0x1000], 0x0800_0000, |a| match a {
        0x0800_0100 | 0x0800_0200 => Some(direct), 0x0800_0110 => Some(pointer), _ => None,
    });
    m.thumb = |a| match a { 0x0800_0100 | 0x0800_0110 | 0x0800_0300 => Some(true), 0x0800_0200 => Some(false), _ => None };
    m.beside = Some(Box::new(Asked));
    assert_eq!(m.call(0x0800_0300u32, &[]), 0x0800_0301);
    assert_eq!(m.call(0x0800_0100u32, &[0x0800_0400]), 0x0800_0401, "bl from Thumb");
    assert_eq!(m.call(0x0800_0200u32, &[0x0800_0400]), 0x0800_0400, "bl from ARM");
    assert_eq!(m.call(0x0800_0110u32, &[0x0800_0400]), 0x0800_0400, "a pointer names ARM");
    assert_eq!(m.call(0x0800_0110u32, &[0x0800_0401]), 0x0800_0401, "a pointer names Thumb");
}

struct StubBeside(bool);
impl gba::Beside for StubBeside {
    fn thumb_case(&self) -> Option<gba::Fallback> { Some(|_, a, _| a as u64) }
    fn read(&self, _: &gba::Gba, _: u32) -> Option<u32> { None }
    fn written(&mut self, _: &mut gba::Gba, _: u32, _: u32, _: u32) {}
    fn turn(&mut self, _: &mut gba::Gba, _: bool) {}
    fn begin(&mut self, _: &mut gba::Gba) {}
    fn interrupt(&mut self, _: &mut gba::Gba) -> u16 { std::mem::take(&mut self.0) as u16 }
    fn served(&mut self, _: &mut gba::Gba, _: u16) {}
    fn save_in(&mut self, _: &[u8]) {}
    fn save_out(&mut self) -> Option<u32> { None }
}

#[test]
fn thumb_computed_jump_keeps_thumb_state_for_even_table_entries() {
    let mut rom = vec![0; 256];
    rom[..4].copy_from_slice(&[0, 0x68, 0x87, 0x46]);
    let mut m = gba::Gba::new(rom, 0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    m.arm7_step(0x0800_0002,true,0x4687,0);
    assert_eq!(m.reach(m.sp, m.real(0x0800_0040), [0; 13], |_| &[]), 0x0800_0041);
}

#[test]
fn halt_preserves_the_event_mask() {
    let mut m = gba::Gba::new(vec![0; 256], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    assert_eq!(m.bios(2u32, &[11, 22, 33, 1]), [11, 22, 1]);
}

#[test]
fn arm7_fetch_bus_refill_and_internal_cycles() {
    let mut m = gba::Gba::new(vec![0;0x400],0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    m.set_raw(0x0400_0212,0xd00);
    let pc = 0x0800_0000;
    m.arm7_step(pc,true,0x2000,0);
    assert_eq!(m.clock.get(),3);
    m.arm7_step(pc+2,true,0x6800,0);
    m.load32(0x0200_0000u32);
    assert_eq!(m.clock.get(),3+5+6+1);
    m.arm7_step(pc+4,true,0x6000,0);
    m.store32(0x0300_0000u32,0u32);
    assert_eq!(m.clock.get(),15+5+1);
    m.arm7_step(pc+6,true,0xe001,0);
    m.arm7_step(pc+12,true,0x2000,0);
    assert_eq!(m.clock.get(),21+3+5+3+3);
    m.arm7_step(pc+16,false,0xe1a00000,0);
    assert_eq!(m.clock.get(),35+8+6+6);
    m.arm7_step(pc+20,false,0xe0000190,0xffffffff);
    m.arm7_step(pc+24,false,0xe0000190,0x01000000);
    assert_eq!(m.clock.get(),55+9+12);
    m.set_raw(0x0400_0204,0x18);
    m.arm7_step(pc+28,false,0xe1a00000,0);
    assert_eq!(m.clock.get(),76+4);
    m.arm7_step(0x0300_0000,true,0x2000,0);
    assert_eq!(m.clock.get(),80+3);
    m.store16(0x0400_0802u32,0x0e00u32);
    assert_eq!(m.load16(0x0400_0802u32),0xe00);
    let before = m.clock.get();
    m.arm7_step(0x0300_0002,true,0x6800,0);
    m.load32(0x0200_0000u32);
    assert_eq!(m.clock.get()-before,1+4+1);
}

#[test]
fn the_cartridge_reads_ahead_while_an_instruction_waits() {
    // ldrh r0,[r0] from the slow memory: one of 2 or 3 cycles to fetch it, 3 for the data, 1 inside.
    let took = |control: u32| {
        let mut m = gba::Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
        m.beside = Some(Box::new(StubBeside(false)));
        m.set_raw(0x0400_0212, 0xd00);
        m.set_raw(0x0400_0204, control);
        m.arm7_step(0x0800_0000, true, 0x8800, 0);
        m.load16(0x0200_0000u32);
        m.clock.get()
    };
    assert_eq!(took(0x0014), 2 + 3 + 1 + 2, "the next instruction is not in a row any more");
    assert_eq!(took(0x4014), 2, "it was read meanwhile");
}

#[test]
fn something_can_happen_between_the_halves_of_a_long_call() {
    struct When(std::sync::Arc<std::sync::Mutex<Vec<u64>>>);
    impl gba::Beside for When {
        fn read(&self, _: &gba::Gba, _: u32) -> Option<u32> { None }
        fn written(&mut self, _: &mut gba::Gba, _: u32, _: u32, _: u32) {}
        fn turn(&mut self, m: &mut gba::Gba, _: bool) { self.0.lock().unwrap().push(m.clock.get()); m.next = u64::MAX; }
        fn begin(&mut self, _: &mut gba::Gba) {}
        fn interrupt(&mut self, _: &mut gba::Gba) -> u16 { 0 }
        fn served(&mut self, _: &mut gba::Gba, _: u16) {}
        fn save_in(&mut self, _: &[u8]) {}
        fn save_out(&mut self) -> Option<u32> { None }
    }
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut m = gba::Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(When(seen.clone())));
    m.next = 1;
    m.arm7_step(0x0800_0000, true, 0xf000, 0);
    assert_eq!((seen.lock().unwrap().clone(), m.clock.get()), (vec![3], 6));
    m.arm7_step(0x0800_0100, true, 0x46c0, 0);
    assert_eq!(m.clock.get(), 6 + 8 + 3);
}

#[test]
fn restored_registers_that_nobody_uses_take_their_time() {
    let mut m = gba::Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    m.arm7_step(0x0300_0000, false, 0xe8bd_0030, 0); // ldmfd sp!,{r4,r5}
    m.arm7_step(0x0300_0004, false, 0xe1a0_0000, 0);
    assert_eq!(m.clock.get(), 1 + 3 + 1);
}

#[test]
fn a_copy_at_once_starts_three_cycles_after_its_instruction() {
    let mut m = gba::Gba::new(vec![0; 0x400], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    m.store32(0x0200_0000u32, 77u32);
    m.store32(0x0400_00d4u32, 0x0200_0000u32);
    m.store32(0x0400_00d8u32, 0x0300_0100u32);
    m.clock.set(0);
    m.arm7_step(0x0300_0000, true, 0x6081, 0);
    m.store32(0x0400_00dcu32, 0x8400_0001u32);
    m.arm7_step(0x0300_0002, true, 0x46c0, 0); // after two cycles: this one still runs first
    assert_eq!(m.raw(0x0300_0100), 0);
    m.arm7_step(0x0300_0004, true, 0x46c0, 0);
    assert_eq!(m.raw(0x0300_0100), 77);
}

/// The table of a copied function has addresses in the cartridge, so it goes on there, with the time of the cartridge.
#[test]
fn a_table_of_jumps_leaves_the_copy() {
    fn jumps(m: &mut gba::Gba, _: &[u32]) -> u64 {
        m.arm7_step(0x0800_1200, true, 0x6800, 0);
        m.load32(0x0800_0040u32);
        m.arm7_step(0x0800_1202, true, 0x4687, 0);
        m.arm7_step(0x0800_1220, true, 0x46c0, 0);
        let before = m.clock.get();
        m.arm7_step(0x0800_1222, true, 0x46c0, 0);
        m.clock.get() - before
    }
    fn ported(a: u32) -> Option<gba::Ported> { (a == 0x0800_1200).then_some(jumps) }
    let mut rom = vec![0u8; 0x2000];
    rom[0x40..0x44].copy_from_slice(&0x0800_1220u32.to_le_bytes());
    let code: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(5).wrapping_add(1)).collect();
    rom[0x1200..0x1228].copy_from_slice(&code);
    let mut m = gba::Gba::new(rom, 0x0800_0000, ported);
    m.beside = Some(Box::new(StubBeside(false)));
    for (i, b) in code.iter().enumerate() { m.set8(0x0300_7d38u32 + i as u32, *b as u32); }
    assert_eq!(m.call(0x0300_7d39u32, &[]), 3);
}

#[test]
fn interrupt_dispatches_to_dma_copied_handler_and_restores_stack() {
    fn handler(m: &mut gba::Gba, _: &[u32]) -> u64 {
        m.store32(0x0200_0000u32, m.sp);
        0
    }
    let mut m = gba::Gba::new(vec![0; 0x2000], 0x0800_0000,
        |a| (a == 0x0800_1000).then_some(handler));
    m.sp = 0x0300_7000;
    m.beside = Some(Box::new(StubBeside(false)));
    let (mut src, mut dst) = (0x0800_1000, 0x0300_2400);
    m.copy(&mut src, &mut dst, 0x38, 0x8400);
    m.store32(0x0300_7ffcu32, 0x0300_2400u32);
    m.beside = Some(Box::new(StubBeside(true)));
    m.store16(0x0400_0208u32, 1u32);
    assert_eq!(m.load32(0x0200_0000u32), 0x0300_6fc0);
    assert_eq!(m.sp, 0x0300_7000);
}

#[test]
fn runtime_dma_copied_rom_code_dispatches_to_ported_rom_address() {
    fn sample(_: &mut gba::Gba, a: &[u32]) -> u64 { a[0].wrapping_add(7) as u64 }
    fn ported(a: u32) -> Option<gba::Ported> { (a == 0x0800_1dc8).then_some(sample) }
    let mut m = gba::Gba::new(vec![0; 0x2000], 0x0800_0000, ported);
    m.beside = Some(Box::new(StubBeside(false)));
    let (mut src, mut dst) = (0x0800_1dc8u32, 0x0300_2400u32);
    m.copy(&mut src, &mut dst, 0x38, 0x8400);
    assert_eq!(m.call(0x0300_2400u32, &[5]), 12);
}

#[test]
fn runtime_cpu_copied_rom_code_dispatches_to_ported_rom_address() {
    fn sample(_: &mut gba::Gba, a: &[u32]) -> u64 { a[0].wrapping_add(19) as u64 }
    fn ported(a: u32) -> Option<gba::Ported> { (a == 0x0800_1e00).then_some(sample) }
    let mut rom = vec![0u8; 0x2000];
    let routine: Vec<u8> = (0..48u8).map(|i| i.wrapping_mul(3).wrapping_add(5)).collect();
    rom[0x1e00..0x1e30].copy_from_slice(&routine);
    let mut m = gba::Gba::new(rom, 0x0800_0000, ported);
    m.beside = Some(Box::new(StubBeside(false)));
    for (i, &b) in routine.iter().enumerate() {
        m.set8(0x0300_7d10u32 + i as u32, b as u32);
    }
    assert_eq!(m.call(0x0300_7d11u32, &[11]), 30);
    assert_eq!(m.call(0x0300_7d11u32, &[12]), 31);
    m.set8(0x0300_7d2fu32, 0);
    assert!(m.lookup_ported(0x0300_7d10).is_none());
    m.set8(0x0300_7d2fu32, routine[31] as u32);
    assert!(m.lookup_ported(0x0300_7d10).is_some());
}

#[test]
fn arm_ldr_bx_bridge_forwards_to_ram_target() {
    let base = 0x08000000;
    // ldr r4, [pc, #0x0c]; bx r4; nop; nop; nop; .word 0x03000100
    let code = words(&[0xE59F400C, 0xE12FFF14, 0, 0, 0, 0x03000100]);
    let m = gba::Gba::new(code, base, |_| None);
    assert_eq!(m.real(base), 0x03000100);
    // Caller in ARM bl's through the bridge to RAM helper (add r0, #9; bx lr).
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("arm_bridge.gba");
    let body = [
        words(&[0xE92D4010, 0xEB000001, 0xE8BD4010, 0xE12FFF1E]), // 0x08004000: push {r4,lr}; bl 0x08004010; pop {r4,lr}; bx lr
        words(&[0xE59F4004, 0xE12FFF14, 0, 0x03000100]),          // 0x08004010: ldr r4,[pc,#4]; bx r4; nop; .word 0x03000100
        words(&[0xE2800009, 0xE12FFF1E, 0, 0]),                   // 0x08004020: copied to 0x03000100
    ].concat();
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), body].concat()).unwrap();
    let known = list(vec![
        one(0x03000100, 0x03000107, "A", &["r0:4"], 4),
        one(0x08004000, 0x0800400F, "A", &["r0:4"], 4),
    ]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 16, copies: vec!["8004020,3000100,10".into()] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    let cols: Vec<&str> = rows[0].split('\t').collect();
    assert!(cols[1] != "0" && cols[2] == cols[3], "{rows:?}");
    let data = std::fs::read(t.path().join("08004000.rec")).unwrap();
    assert!(memchr::memmem::find(&data, &words(&[2, 0x03000100])).is_some());
}

#[test]
fn pointer_crosses_a_dual_mode_bridge() {
    let base = 0x08000000;
    let code = words(&[0x02004778, 0xE12FFF1E, 0xE2804778, 0xE12FFF1E]);
    let m = gba::Gba::new(code, base, |_| None);
    assert_eq!(m.real(base + 1), base + 4);
    assert_eq!(m.real(base + 8), base + 8);
    assert_eq!(m.real(base), base + 4);
}

/// A small game with the start of a real cartridge, and where its functions are.
fn game() -> &'static (Vec<u8>, BTreeMap<String, u32>) {
    static GAME: std::sync::OnceLock<(Vec<u8>, BTreeMap<String, u32>)> = std::sync::OnceLock::new();
    GAME.get_or_init(|| link(tempfile::tempdir().unwrap().path(), 0x08000000, &[("crt.s", CRT), ("game.c", include_str!("../tests/calls/game.c"))], GBA))
}

fn one(at: u64, last: u64, mode: &str, arguments: &[&str], result: i64) -> Function {
    Function { name: format!("FUN_{at:08x}"), address: at, thumb: mode == "T", ranges: format!("{at:08x}-{last:08x}"), arguments: arguments.iter().map(|x| vec![x.to_string()]).collect(), result, ..Default::default() }
}

fn list(all: Vec<Function>) -> Functions {
    all.into_iter().map(|f| (f.address, f)).collect()
}

/// What the recorder says about the first of these functions, and the kind of its file. The code lies at 0x08004000.
fn small(code: Vec<u8>, known: Vec<Function>) -> (Record, Vec<u8>) {
    small_runs(code, known, 4000)
}

#[test]
fn explores_small_selector_values_after_one_random_seed() {
    // cmp r0,#16; bne return; mov r0,#1; return: bx lr
    let code = halves(&[0x2810, 0xd100, 0x2001, 0x4770]);
    let got = small_runs(code, vec![one(0x08004000, 0x08004007, "T", &["r0:4"], 4)], 1);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

fn small_runs(code: Vec<u8>, known: Vec<Function>, runs: u32) -> (Record, Vec<u8>) {
    let (t, first) = (tempfile::tempdir().unwrap(), known[0].address);
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let got = record(&rom, 0x08000000, &list(known), &[first], t.path(), "", runs, &|| false).unwrap().swap_remove(&first).unwrap();
    let mark = std::fs::read(t.path().join(format!("{first:08x}.rec"))).unwrap_or_default().into_iter().take(4).collect();
    (got, mark)
}

fn all_reached(got: &(Record, Vec<u8>)) {
    assert!(got.0.cases > 0 && got.0.reached == got.0.all, "{got:?}");
}

#[test]
fn captured_entry_reads_its_own_memory_and_pointer() {
    let t=tempfile::tempdir().unwrap();
    let rom=t.path().join("entry.gba");
    // ldr r0,[r0] ; bx lr
    std::fs::write(&rom,[fill(game().0.clone(),0x4000,0),halves(&[0x6800,0x4770])].concat()).unwrap();
    let snapshot=t.path().join("before");
    for (name,size) in [("ewram",0x40000),("iwram",0x8000),("io",0x400),("palette",0x400),("vram",0x18000),("oam",0x400)] {
        std::fs::write(snapshot.with_extension(format!("{name}.bin")),vec![0u8;size]).unwrap();
    }
    let mut entry=vec![0u8;88+0x60c00+4];
    entry[..20].copy_from_slice(&words(&[0x31453252,0x08004001,1,4,0x02000010]));
    entry[88+16..88+20].copy_from_slice(&words(&[0x47681239]));
    std::fs::write(snapshot.with_extension("entry.bin"),entry).unwrap();
    let known=list(vec![one(0x08004000,0x08004003,"T",&["r0:4*"],4)]);
    let run=Recorder{program:engine().unwrap(),rom:&rom,base:0x08000000,known:&known,out:t.path(),snapshot:snapshot.to_str().unwrap(),runs:1,copies:vec![]};
    run.attempt(&[0x08004000],"0".into()).unwrap();
    let data=std::fs::read(t.path().join("08004000.rec")).unwrap();
    assert!(memchr::memmem::find(&data,&words(&[0x47681239])).is_some());
}

/// The end of a function that was jumped to, and that works on in the frame of the one before it: ldr r4,[sp,#4]; ldr r0,[r4]; str r0,[r4,#4]; add sp,#8; pop {r4}; pop {r3}; bx r3.
/// Only the state from real play has a pointer there, and the address to go back to.
#[test]
fn a_captured_state_has_the_frame_of_the_caller() {
    let run = |back: u32| {
        let t = tempfile::tempdir().unwrap();
        let rom = t.path().join("entry.gba");
        // behind it a call, `bl 0x08004000`, so that 0x08004015 is an address to come back to
        let code = halves(&[0x9C01, 0x6820, 0x6060, 0xB002, 0xBC10, 0xBC08, 0x4718, 0x46C0, 0xF7FF, 0xFFF6, 0x4770]);
        std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
        let snapshot = t.path().join("before");
        for (name, size) in [("ewram", 0x40000), ("iwram", 0x8000), ("io", 0x400), ("palette", 0x400), ("vram", 0x18000), ("oam", 0x400)] {
            std::fs::write(snapshot.with_extension(format!("{name}.bin")), vec![0u8; size]).unwrap();
        }
        let mut entry = vec![0u8; 88 + 0x60c00 + 4];
        entry[..16].copy_from_slice(&words(&[0x31453252, 0x08004001, 1, 4]));
        entry[17 * 4..18 * 4].copy_from_slice(&words(&[0x03007E00]));
        entry[88 + 16..88 + 20].copy_from_slice(&words(&[0x47681239]));
        entry[88 + 0x40000 + 0x7E00..88 + 0x40000 + 0x7E10].copy_from_slice(&words(&[7, 0x02000010, 9, back]));
        std::fs::write(snapshot.with_extension("entry.bin"), entry).unwrap();
        let known = list(vec![one(0x08004000, 0x0800400D, "T", &[], 0)]);
        let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: snapshot.to_str().unwrap(), runs: 1000, copies: vec![] };
        let said = run.attempt(&[0x08004000], "0".into()).unwrap();
        (said, std::fs::read(t.path().join("08004000.rec")).unwrap())
    };
    let (said, data) = run(0x08004015);
    assert!(said[0].split('\t').nth(1).unwrap().parse::<u32>().unwrap() > 0, "{said:?}");
    let has = |data: &[u8], what: &[u32]| memchr::memmem::find(data, &words(what)).is_some();
    assert!(has(&data, &[0x47681239]));
    assert!(!has(&data, &[2, 0x08004014]), "it goes back there, that is no call");
    let (said, data) = run(0x08004011);
    assert!(has(&data, &[2, 0x08004010]), "no call stands before that address, so it is other code that goes on: {said:?}");
}

#[test]
fn gameplay_samples_require_matching_entry_mode_and_real_execution() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("sample.gba");
    // adds r0, #1 ; bx lr
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), halves(&[0x3001, 0x4770])].concat()).unwrap();
    let snapshot = t.path().join("before");
    for (name, size) in [("ewram", 0x40000), ("iwram", 0x8000), ("io", 0x400), ("palette", 0x400), ("vram", 0x18000), ("oam", 0x400)] {
        std::fs::write(snapshot.with_extension(format!("{name}.bin")), vec![0u8;size]).unwrap();
    }
    let known = list(vec![one(0x08004000, 0x08004003, "T", &["r0:4"], 4)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: snapshot.to_str().unwrap(), runs: 1, copies: vec![] };
    for (key,expected) in [("08004000",false),("08004003",false),("08004001",true)] {
        std::fs::write(snapshot.with_extension("entries.tsv"),format!("{key}\t21345768{}\n","\t0".repeat(12))).unwrap();
        run.attempt(&[0x08004000], "0".into()).unwrap();
        let data = std::fs::read(t.path().join("08004000.rec")).unwrap();
        for v in [0x21345768,0x21345769] {
            assert_eq!(memchr::memmem::find(&data,&words(&[v])).is_some(),expected,"{key} {v:x}");
        }
    }
}

#[test]
fn immediate_dma_to_io_records_hardware_writes() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("dma_io.gba");
    let code = [
        halves(&[0x4802, 0x4903, 0x4a03, 0x4b04, 0xc00e, 0x4770]),
        words(&[0x040000d4, 0x03000100, 0x04000010, 0x84000004]),
    ].concat();
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let snapshot = t.path().join("before");
    for (name, size) in [("ewram", 0x40000), ("iwram", 0x8000), ("io", 0x400), ("palette", 0x400), ("vram", 0x18000), ("oam", 0x400)] {
        let mut data = vec![0u8; size];
        if name == "iwram" { data[0x100..0x110].copy_from_slice(&words(&[0x11223344, 0x55667788, 0x99aabbcc, 0xddeeff00])); }
        std::fs::write(snapshot.with_extension(format!("{name}.bin")), data).unwrap();
    }
    let known = list(vec![one(0x08004000, 0x0800400b, "T", &[], 0)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: snapshot.to_str().unwrap(), runs: 16, copies: vec![] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    assert_ne!(rows[0].split('\t').nth(1), Some("0"), "{rows:?}");
    let data = std::fs::read(t.path().join("08004000.rec")).unwrap();
    assert_eq!(&data[..4], b"ROM1");
    assert!(memchr::memmem::find(&data, &words(&[1, 0x04000010, 4, 0x11223344])).is_some());
}

#[test]
fn thumb_ip_call_returns_to_next_instruction() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("ip_call.gba");
    let code = [
        halves(&[0xb510, 0xf000, 0xf80d, 0x4b02, 0x46fc, 0x4718, 0x3005, 0xbd10]),
        words(&[0x03000100, 0, 0, 0]),
        halves(&[0x2007, 0x4770]),
        vec![0; 12],
        words(&[0xe2800003, 0xe28cc001, 0xe12fff1c, 0]),
    ].concat();
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let known = list(vec![
        one(0x03000100, 0x0300010b, "A", &["r0:4"], 4),
        one(0x08004000, 0x0800400f, "T", &[], 4),
        one(0x08004020, 0x08004023, "T", &[], 4),
    ]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 16, copies: vec!["8004030,3000100,10".into()] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    let cols: Vec<&str> = rows[0].split('\t').collect();
    assert!(cols[1] != "0" && cols[2] == cols[3], "{rows:?}");
    let data = std::fs::read(t.path().join("08004000.rec")).unwrap();
    assert_eq!(&data[..4], b"ROM1");
    // Expected return value is 7 + 3 + 5 = 15 (event 3, r0=15, r1=0).
    assert!(memchr::memmem::find(&data, &words(&[3, 15, 0])).is_some());
}

#[test]
fn immediate_dma_records_preconfigured_endpoints() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("dma.gba");
    // Write only DMA1CNT. Source and destination were set before entry.
    let code = [halves(&[0x4801, 0x4902, 0x6001, 0x4770]), words(&[0x040000c4, 0x84000001])].concat();
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let snapshot = t.path().join("before");
    for (name, size) in [("ewram", 0x40000), ("iwram", 0x8000), ("io", 0x400), ("palette", 0x400), ("vram", 0x18000), ("oam", 0x400)] {
        let mut data = vec![0u8; size];
        if name == "io" { data[0xbc..0xc4].copy_from_slice(&words(&[0x02000120, 0x03000100])); }
        std::fs::write(snapshot.with_extension(format!("{name}.bin")), data).unwrap();
    }
    let known = list(vec![one(0x08004000, 0x08004007, "T", &[], 0)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: snapshot.to_str().unwrap(), runs: 64, copies: vec![] };
    run.attempt(&[0x08004000], "0".into()).unwrap();
    let data = std::fs::read(t.path().join("08004000.rec")).unwrap();
    assert!(memchr::memmem::find(&data, &words(&[0x040000bc, 8, 0x02000120, 0x03000100])).is_some());
}

#[test]
fn repeated_reads_leave_room_for_a_later_pointer() {
    // Read the same status word 256 times, then dereference the next word.
    let code = halves(&[0x23c0, 0x049b, 0x21ff, 0x6818, 0x3901, 0xd2fc, 0x685b, 0x6818, 0x4770, 0x46c0]);
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("poll.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code, words(&[0x01000000])].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004011, "T", &[], 4)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 1, copies: vec!["8004014,3000004,4".into()] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    assert_ne!(rows[0].split('\t').nth(1), Some("0"), "{rows:?}");
}

#[test]
fn pointer_to_a_field_more_than_one_page_away() {
    // Read a pointer from internal RAM and load the word at pointer + 0x78f0.
    check_field(&[0x21f0, 0x01c9, 0x31f0, 0x5858]);
}

#[test]
fn pointer_to_a_field_before_the_base() {
    // sub r3,#12; ldr r0,[r3]; nop; nop
    check_field(&[0x3b0c, 0x6818, 0x46c0, 0x46c0]);
}

fn check_field(ops: &[u16]) {
    let code = [halves(&[0x23c0, 0x049b, 0x6ddb]), halves(ops), halves(&[0x4770])].concat();
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("field.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code, vec![0; 4]].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x0800400f, "T", &[], 4)]);
    // The first attempt must repair the base without waiting for a random mutation.
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 1, copies: vec!["8004010,300005c,4".into()] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    assert_ne!(rows[0].split('\t').nth(1), Some("0"), "{rows:?}");
    assert_eq!(&std::fs::read(t.path().join("08004000.rec")).unwrap()[..4], b"ROM1");
}

/// Code in RAM that takes its stack pointer from memory, on a way out when a list is full. It then seems to need a lot of stack, and the garbage of a larger stack must not lie over the code:
/// ldrb r1,[r0]; cmp r1,#128; ldrcs sp,[r0,#4]; bxcs lr; add r1,r1,#1; strb r1,[r0]; bx lr
#[test]
fn garbage_on_the_stack_stays_off_code_in_ram() {
    const CODE: [u32; 7] = [0xE5D01000, 0xE3510080, 0x2590D004, 0x212FFF1E, 0xE2811001, 0xE5C01000, 0xE12FFF1E];
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("ram.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), words(&CODE)].concat()).unwrap();
    let known = list(vec![one(0x03006800, 0x0300681B, "A", &["r0:4*"], 0)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 4000, copies: vec!["8004000,3006800,1c".into()] };
    let rows = run.attempt(&[0x03006800], "0".into()).unwrap();
    let file = std::fs::read(t.path().join("03006800.rec")).unwrap();
    let cases = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
    assert!(cases > 0 && file[..4] == *b"ROM1", "{rows:?}");
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let mut at = 8;
    for _ in 0..cases {
        assert!(word(at + 16 + word(at + 12) as usize * 4) > 0, "a run that never read its list was not this code: {rows:?}");
        at += 4 + word(at) as usize;
    }
}

/// The start of a game fills the whole stack area, also above the stack of the test. adr r0,data; ldmia r0!,{r1,r2,r3}; again: sub r2,#4; str r1,[r2]; cmp r2,r3; bgt again; bx lr
/// A function that takes something may not write there, as its address can be a random one: mov r0,#1; ldr r1,=0x03007F9C; str r0,[r1]; bx lr
#[test]
fn start_up_code_fills_the_stack_area() {
    let code = [halves(&[0xA003, 0xC80E, 0x3A04, 0x6011, 0x429A, 0xDCFB, 0x4770, 0x46C0]), words(&[0x4D435A33, 0x03007FA0, 0x03006C14])].concat();
    let got = small(code, vec![one(0x08004000, 0x0800400D, "T", &[], 0)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), halves(&[0x2001, 0x4902, 0x6008, 0x4770]), words(&[0, 0x03007F9C, 0])].concat()).unwrap();
    for (arguments, writes) in [(&[][..], true), (&["r2:4"], false)] {
        let known = list(vec![one(0x08004000, 0x08004007, "T", arguments, 0)]);
        let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 400, &|| false).unwrap().swap_remove(&0x08004000).unwrap();
        assert_eq!(got.cases > 0, writes, "{arguments:?} {got:?}");
    }
}

/// A sound driver written by hand: mov r12,lr; bl helper; strb r0,[r1]; bx r12. The helper (mov r0,#7; bx lr) leaves r1 alone, so it still has the address.
/// Only where lift.rs says that no way through the helper writes r1. With one that writes it (mov r1,#7) nobody may count on it.
#[test]
fn a_register_that_a_call_leaves_alone_is_still_there() {
    for (helper, says, works) in [(0x2007, true, true), (0x2007, false, false), (0x2107, false, false)] {
        let code = halves(&[0x46F4, 0xF000, 0xF803, 0x7008, 0x4760, 0x46C0, helper, 0x4770]);
        let mut other = one(0x0800400C, 0x0800400F, "T", &[], 4);
        if says { other.gives = vec!["r1".into()]; }
        let got = small(code, vec![one(0x08004000, 0x08004009, "T", &["r0:4", "r1:4*"], 0), other]);
        assert_eq!(got.0.cases > 0 && got.1 == b"ROM1", works, "{helper:x} {got:?}");
    }
}

/// ldr r0,=0x040000B0; ldr r0,[r0,#8]; bx lr. The lowest 5 bits of the control of the copying hardware read as 0, as in gba.rs.
#[test]
fn bits_of_the_copying_hardware_that_do_not_exist() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), halves(&[0x4801, 0x6880, 0x4770, 0x46C0]), words(&[0x040000B0])].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004005, "T", &[], 4)]);
    let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 400, &|| false).unwrap().swap_remove(&0x08004000).unwrap();
    let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let (mut at, mut results) = (8, vec![]);
    for _ in 0..got.cases {
        let inputs = at + 16 + word(at + 12) as usize * 4;
        let i = (0..word(inputs)).fold(inputs + 4, |i, _| i + 8 + ((word(i + 4) as usize + 3) & !3));
        assert_eq!(word(i), 3);
        results.push(word(i + 4));
        at += 4 + word(at) as usize;
    }
    assert!(results.iter().any(|x| *x != 0) && results.iter().all(|x| x & 0x1F_0000 == 0), "{results:x?}");
}

/// ldr r1,=0x0E001811; mov r0,#0; ldrsh r0,[r1,r0]; bx lr. The save chip has 8 wires and gets all bits of the address: the byte at the odd address, not the one before it.
#[test]
fn an_odd_address_in_the_save_memory() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), halves(&[0x4901, 0x2000, 0x5E08, 0x4770]), words(&[0x0E001811])].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004007, "T", &[], 4)]);
    record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 1000, &|| false).unwrap().swap_remove(&0x08004000).unwrap();
    let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let inputs = 8 + 16 + word(8 + 12) as usize * 4;
    assert_eq!((word(inputs), word(inputs + 4), word(inputs + 8)), (1, 0x0E001811, 1), "it looks at this byte");
    let (byte, end) = (file[inputs + 12] as i8, inputs + 16);
    assert_eq!((word(end), word(end + 4)), (3, byte as i32 as u32));
}

/// An object that removes itself. The first function keeps its stack pointer in memory and calls the second, which takes it back and goes on in the middle of the first:
/// `mov r4,#1` behind the call is passed over. The record says where it goes on, and with which registers.
#[test]
fn a_jump_that_throws_the_stack_away() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("small.gba");
    let code = words(&[
        0xE92D4010, 0xE59F1018, 0xE581D000, 0xE3A04000, // push {r4,lr}; ldr r1,=0x02001000; str sp,[r1]; mov r4,#0
        0xEB000004, 0xE3A04001, 0xE2840005, 0xE8BD4010, 0xE12FFF1E, 0x02001000, // bl second; mov r4,#1; HERE: add r0,r4,#5; pop {r4,lr}; bx lr
        0xE59F1008, 0xE3A04003, 0xE591D000, 0xEAFFFFF7, 0x02001000, // ldr r1,=0x02001000; mov r4,#3; ldr sp,[r1]; b HERE
    ]);
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let (first, second, here) = (0x08004000u64, 0x08004028u64, 0x08004018u32);
    let known = list(vec![one(first, 0x08004023, "A", &[], 4), one(second, 0x08004037, "A", &[], 0)]);
    let got = record(&rom, 0x08000000, &known, &[first, second], t.path(), "", 400, &|| false).unwrap();
    let read = |a: u64| {
        assert!(got[&a].cases > 0, "nothing for {a:x}");
        let file = std::fs::read(t.path().join(format!("{a:08x}.rec"))).unwrap();
        assert_eq!(&file[..4], b"ROM1");
        let words: Vec<u32> = file.chunks(4).map(|x| u32::from_le_bytes(x.try_into().unwrap())).collect();
        words[2..3 + words[2] as usize / 4].to_vec()
    };
    let case = read(first);
    let k = case.iter().position(|x| *x == here).expect("the place where it goes on");
    assert_eq!((case[k - 1] >> 20 & 1, case[k + 1], case[k + 2 + 4]), (1, 0b10000, 3), "marked, with r4 alone, since r1 had this value before: {case:x?}");
    assert_eq!(case[k + 15..k + 17], [3, 8], "then it ends by itself, with the result of the way over HERE: {case:x?}");
    let case = read(second);
    let k = case.iter().position(|x| *x == here).expect("the place where it goes on");
    assert_eq!((case[k - 2], case[k + 1], case[k + 2 + 4]), (5, 0b10010, 3), "it set r1 and r4: {case:x?}");
}

/// ldr r1,=0x02001000; mov r2,#0x80; lsl r2,r2,#8; again: strb r2,[r1]; sub r2,#1; bne again; bx lr. It calls nothing and works for long, but it does end.
#[test]
fn a_long_loop_ends() {
    let got = small([halves(&[0x4903, 0x2280, 0x0212, 0x700A, 0x3A01, 0xD1FC, 0x4770, 0x46C0]), words(&[0x02001000])].concat(), vec![one(0x08004000, 0x0800400D, "T", &[], 0)]);
    assert!(got.0.cases > 0, "{got:?}");
}

/// ldr r1,=0x03007FF0; str r0,[r1]; bx lr. The console keeps the address of the sound there: not a part of the stack.
#[test]
fn the_address_of_the_sound() {
    let got = small([halves(&[0x4901, 0x6008, 0x4770, 0x46C0]), words(&[0x03007FF0])].concat(), vec![one(0x08004000, 0x08004005, "T", &["r0:4"], 0)]);
    assert!(got.0.cases > 0, "{got:?}");
}

#[test]
fn calls_at_other_places_in_the_record() {
    let (rom, at) = game();
    let (t, shift) = (tempfile::tempdir().unwrap(), at["Shift"] as u64);
    let file = t.path().join("game.gba");
    std::fs::write(&file, rom).unwrap();
    let next = at.values().map(|x| *x as u64).filter(|x| *x > shift).min().unwrap();
    let got = record(&file, 0x08000000, &list(vec![one(shift, next - 1, "T", &["r0:4"], 4)]), &[shift], t.path(), "", 4000, &|| false).unwrap();
    assert!(got[&shift].cases > 0);
    assert_eq!(std::fs::read(t.path().join(format!("{shift:08x}.rec"))).unwrap()[..4], *b"ROM2"); // every strict case showed that r4 decides, so only the weaker comparison is left
}

/// Instead of the recorder: a program that crashes whenever it gets one certain function.
#[test]
fn a_crash_costs_one_function() {
    const CRASHES: &str = r#"fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(3).unwrap()).unwrap();
    let mine: Vec<&str> = text.lines().filter(|x| x.split('\t').nth(2) == Some("1")).map(|x| &x[..8]).collect();
    if mine.contains(&"08000130") { std::process::exit(0xC0000005u32 as i32); }
    for a in mine { println!("{a}\t1\t1\t1\t1\t1,0,0,0,0\t0\t0\t\t00000000 00000000"); }
}"#;
    let t = tempfile::tempdir().unwrap();
    let (source, program) = (t.path().join("a.rs"), t.path().join("a.exe"));
    std::fs::write(&source, CRASHES).unwrap();
    let done = Run::new("rustc").args(cmd![&source, "-o", &program]).out(Out::Kept).run().unwrap();
    assert_eq!(done.code, 0, "{}", String::from_utf8_lossy(&done.err));
    let known = list((0x08000100..0x08000200).step_by(16).map(|a| one(a, a + 7, "T", &["r0:4"], 4)).collect());
    let run = Recorder { program, rom: Path::new("none"), base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 1, copies: vec![] };
    let rows = run.attempt(&known.keys().copied().collect::<Vec<_>>(), "0".into()).unwrap();
    let failed: Vec<&str> = rows.iter().filter(|x| x.split('\t').nth(1) == Some("0")).map(|x| &x[..8]).collect();
    assert_eq!((rows.len(), failed), (16, vec!["08000130"]));
    let stopped = Record { ends: vec![0, 0, 0, 0, 0, 1], ..Default::default() };
    assert!(super::failed(&stopped).contains("recorder itself stopped"));
}

/// add r0,r0,r1; add r0,#7; bx lr
#[test]
fn code_that_was_copied_to_ram() {
    let t = tempfile::tempdir().unwrap();
    let rom = t.path().join("ram.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), words(&[0xE0800001, 0xE2800007, 0xE12FFF1E, 0])].concat()).unwrap();
    let known = list(vec![one(0x03000100, 0x0300010B, "A", &["r0:4", "r1:4"], 4)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 4000, copies: vec!["8004000,3000100,10".into()] };
    let rows = run.attempt(&[0x03000100], "0".into()).unwrap();
    let x: Vec<&str> = rows[0].split('\t').collect();
    assert!(x[1] != "0" && x[2] == x[3], "{rows:?}");
}

/// Both call a loop. The first one lets it run for ages, so the recorder skips it there. For the second one it is quick.
#[test]
fn the_function_before_does_not_count() {
    let code = words(&[0xE2500001, 0x1AFFFFFD, 0xE12FFF1E, 0xE52DE004, 0xE3E00102, 0xEBFFFFF9, 0xE49DE004, 0xE12FFF1E, 0xE52DE004, 0xE2000003, 0xE2800001, 0xEBFFFFF3, 0xE49DE004, 0xE12FFF1E]);
    let top = tempfile::tempdir().unwrap();
    let rom = top.path().join("order.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x0800400B, "A", &["r0:4"], 4), one(0x0800400C, 0x0800401F, "A", &[], 4), one(0x08004020, 0x08004037, "A", &["r0:4"], 4)]);
    let made = [&[0x08004020][..], &[0x0800400C, 0x08004020]].map(|wanted| {
        let t = tempfile::tempdir().unwrap();
        let run = Recorder { program: engine().unwrap(), rom: &rom, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 4000, copies: vec![] };
        run.attempt(wanted, "0".into()).unwrap(); // one process for both
        std::fs::read(t.path().join("08004020.rec")).unwrap()
    });
    assert!(made[0].len() > 100 && made[0] == made[1]);
}

/// It gives the interrupts a stack, then the program one, and leaves for a function whose end is the beginning of the program.
#[test]
fn start_up_code() {
    let code = words(&[0xE3A00092, 0xE121F000, 0xE59FD020, 0xE3A0001F, 0xE121F000, 0xE59FD018, 0xE3A00000, 0xE92D0001, 0xE28DD004, 0xE59FE00C, 0xE59FF00C, 0, 0x03007FA0, 0x03007E00, 0x08004048, 0x08004044, 0, 0xE12FFF1E, 0xEAFFFFFE, 0]);
    all_reached(&small(code, vec![one(0x08004000, 0x0800402B, "A", &[], 0), one(0x08004044, 0x08004047, "A", &[], 0), one(0x08004048, 0x0800404B, "A", &[], 0)]));
}

/// add r0,r0,r4; bx lr
#[test]
fn code_written_by_hand_takes_values_in_other_registers() {
    let (f, code) = (one(0x08004000, 0x08004007, "A", &["r0:4"], 4), words(&[0xE0800004, 0xE12FFF1E]));
    assert_eq!(small(code.clone(), vec![f.clone()]).1, b"ROM2"); // nobody said where r4 comes from: only good with what was left there
    let got = small(code, vec![Function { takes: vec!["r4".into()], ..f }]);
    assert_eq!((&got.1[..], got.0.unstable), (&b"ROM1"[..], 0));
    all_reached(&got);
    // ldr r0,[sp]; add r0,r0,r4; bx lr
    let mixed = one(0x08004000, 0x0800400b, "A", &["r0:4","r1:4","r2:4","r3:4","s0:4"], 4);
    let got = small(words(&[0xe59d0000,0xe0800004,0xe12fff1e]), vec![Function { takes: vec!["r4".into()], ..mixed }]);
    all_reached(&got);
    assert_eq!(got.0.unstable, 0);
}

/// push {lr}; ldr r1,[pc,#4]; bl helper; pop {pc}. helper: bx r1, with its own address in r1
#[test]
fn a_jump_to_itself_ends() {
    let code = [halves(&[0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0]), words(&[0x08004011]), halves(&[0x4708, 0x46C0])].concat();
    assert_eq!(small(code, vec![one(0x08004000, 0x08004009, "T", &["r0:4"], 4), one(0x08004010, 0x08004011, "T", &["r0:4"], 4)]).0.cases, 0);
}

/// It calls something that never ends and should fill in a number on the stack. The number is made up, so the rest can be compared.
/// push {lr}; sub sp,#4; mov r0,sp; bl endless; ldr r0,[sp]; add r0,#1; add sp,#4; pop {pc}. endless: b endless
#[test]
fn a_failed_call_without_a_pointer_does_not_own_local_padding() {
    // Load an unwritten local after an unrelated failed call, then clear all its bits.
    let with = |op| small(halves(&[0xb500,0xb081,0x2001,0xf000,0xf805,0x9800,op,0xb001,0xbd00,0xe7fe,0xe7fe]),
        vec![one(0x08004000,0x08004011,"T",&[],4), one(0x08004014,0x08004015,"T",&["r0:4"],4)]);
    let cleared = with(0x4040); // eor r0,r0
    assert!(cleared.0.cases > 0 && cleared.1 == b"ROM1", "{cleared:?}");
    let dependent = with(0x46c0);
    assert!(dependent.0.cases == 0 || dependent.1 == b"ROM2");
}

#[test]
fn a_result_that_a_failed_call_should_have_left() {
    let with = |second: u16| small(halves(&[0xB500, 0xB081, second, 0xF000, 0xF804, 0x9800, 0x3001, 0xB001, 0xBD00, 0xE7FE, 0xE7FE]), vec![one(0x08004000, 0x08004011, "T", &[], 4), one(0x08004012, 0x08004013, "T", &["r0:4"], 4)]);
    let got = with(0x4668);
    assert!(got.0.cases > 0, "{got:?}");
    // The same, but the call gets the number 1 and not the place on the stack. What is read there is a mistake of the program, and no result of the call.
    let got = with(0x2001);
    assert!(got.0.cases == 0 || got.1 == b"ROM2", "{got:?}");
}

/// The same with 256 bytes, which the hardware then copies to the screen's memory: far too many to make them up one number at a time.
#[test]
fn a_whole_buffer_that_a_failed_call_should_have_filled() {
    let code = [halves(&[0xB500, 0xB0C0, 0x4668, 0xF000, 0xF80A, 0x4905, 0x4668, 0x6008, 0x2006, 0x0600, 0x6048, 0x4803, 0x6088, 0xB040, 0xBD00, 0xE7FE]), words(&[0x040000D4, 0x84000040])].concat();
    let got = small(code, vec![one(0x08004000, 0x0800401D, "T", &[], 0), one(0x0800401E, 0x0800401F, "T", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

/// push {lr}; ldr r1,[pc,#8]; bl helper; pop {pc}. helper: bx r1. The address of a Thumb function without its lowest bit would run it as ARM code.
#[test]
fn an_indirect_jump_needs_a_code_pointer() {
    // bx r0, or movs r0,#0; bx r0. The only other function returns 7.
    for (first, valid) in [(0x46c0, true), (0x2000, false)] {
        let t = tempfile::tempdir().unwrap();
        let rom = t.path().join("callback.gba");
        let code = halves(&[first, 0x4700, 0x2007, 0x4770]);
        std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
        let known = list(vec![one(0x08004000, 0x08004003, "T", &["r0:4"], 4),
                              one(0x08004004, 0x08004007, "T", &[], 4)]);
        let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 32, &|| false).unwrap();
        let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
        assert_eq!(memchr::memmem::find(&file, &words(&[2, 0x08004004])).is_some(), valid);
        assert_eq!(got[&0x08004000].cases > 0, valid);
    }
}

#[test]
fn callback_from_ram_preserves_instruction_mode() {
    for mode in ["A", "T"] {
        let t = tempfile::tempdir().unwrap();
        let rom = t.path().join("slot.gba");
        // Load the callback from 0x03000000, then branch via r3.
        let caller = halves(&[0x23c0, 0x049b, 0x681b, 0x4718]);
        let target = if mode == "T" { halves(&[0x2007, 0x4770]) } else { words(&[0xe3a00007, 0xe12fff1e]) };
        let end = 0x08004008 + target.len() as u64 - 1;
        std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), caller, target].concat()).unwrap();
        let known = list(vec![one(0x08004000, 0x08004007, "T", &[], 4),
                              one(0x08004008, end, mode, &[], 4)]);
        let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 32, &|| false).unwrap();
        assert!(got[&0x08004000].cases > 0);
        let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
        assert!(memchr::memmem::find(&file, &words(&[2, 0x08004008])).is_some(), "{mode}");
    }
}

#[test]
fn a_known_function_in_the_wrong_mode() {
    for lowest in [1, 0] {
        let code = [halves(&[0xB500, 0x4902, 0xF000, 0xF804, 0xBD00, 0x46C0]), words(&[0x08004014 + lowest]), halves(&[0x4708, 0x46C0, 0x4770, 0x46C0])].concat();
        let got = small(code, [(0x08004000, 0x08004009), (0x08004010, 0x08004011), (0x08004014, 0x08004015)].map(|(a, b)| one(a, b, "T", &["r0:4"], 4)).into());
        assert_eq!(got.0.cases > 0, lowest == 1, "{got:?}");
    }
}

/// push {lr}; bl stub; pop {pc} with the stub ldr r4,[constant]; bx r4. The record names the function at its end, not the stub.
#[test]
fn a_stub_that_loads_the_address_is_no_function() {
    let t = tempfile::tempdir().unwrap();
    let code = [halves(&[0xB500, 0xF000, 0xF801, 0xBD00, 0x4C00, 0x4720]), words(&[0x08004011]), halves(&[0x3001, 0x4770])].concat();
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004007, "T", &["r0:4"], 4), one(0x08004010, 0x08004013, "T", &["r0:4"], 4)]);
    let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 4000, &|| false).unwrap().swap_remove(&0x08004000).unwrap();
    let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
    let calls = |at: u32| memchr::memmem::find(&file, &words(&[2, at])).is_some();
    assert!(got.cases > 0 && calls(0x08004010) && !calls(0x08004008), "{got:?}");
}

/// push {lr}; bl stub; pop {pc}. The stub jumps in ARM mode to 0x02004778, which is `bx pc` for Thumb code, and the function stands behind it.
#[test]
fn a_bridge_for_thumb_that_arm_code_enters() {
    let t = tempfile::tempdir().unwrap();
    let code = [halves(&[0xB500, 0xF000, 0xF801, 0xBD00, 0x4B00, 0x4718]), words(&[0x08004010, 0x02004778, 0xE2800001, 0xE12FFF1E])].concat();
    let rom = t.path().join("small.gba");
    std::fs::write(&rom, [fill(game().0.clone(), 0x4000, 0), code].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004007, "T", &["r0:4"], 4), one(0x08004014, 0x0800401B, "A", &["r0:4"], 4)]);
    let got = record(&rom, 0x08000000, &known, &[0x08004000], t.path(), "", 4000, &|| false).unwrap().swap_remove(&0x08004000).unwrap();
    let file = std::fs::read(t.path().join("08004000.rec")).unwrap();
    let calls = |at: u32| memchr::memmem::find(&file, &words(&[2, at])).is_some();
    assert!(got.cases > 0 && calls(0x08004014) && !calls(0x08004010), "{got:?}");
}

/// mov r1,#0; strh r1,[r0]; again: swi 2; ldrh r1,[r0]; cmp r1,#0; beq again; bx lr. Only an interrupt can end this.
#[test]
fn it_waits_for_an_interrupt() {
    let got = small(halves(&[0x2100, 0x8001, 0xDF02, 0x8801, 0x2900, 0xD0FB, 0x4770, 0x46C0]), vec![one(0x08004000, 0x0800400D, "T", &["r0:4*"], 0)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

/// str lr,[sp,#-4]!; add r0,r0,#1; ldr lr,[sp],#4; bx lr
#[test]
fn one_register_comes_back_from_the_stack() {
    let got = small(words(&[0xE52DE004, 0xE2800001, 0xE49DE004, 0xE12FFF1E]), vec![one(0x08004000, 0x0800400F, "A", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!((&got.1[..], got.0.unstable), (&b"ROM1"[..], 0));
}

/// ldr r1,=0x03000013; str r0,[r1]; ldrh r0,[r1]; bx lr. The console writes to 0x03000010, and turns the bytes that it reads.
#[test]
fn numbers_at_odd_addresses() {
    let got = small([halves(&[0x4901, 0x6008, 0x8808, 0x4770]), words(&[0x03000013])].concat(), vec![one(0x08004000, 0x08004007, "T", &["r0:4"], 4)]);
    all_reached(&got);
    assert_eq!(got.1, b"ROM1");
}

#[test]
fn special_ways_to_ask_the_bios() {
    let got = small(words(&[0xE3A00016, 0xEF120000, 0xE12FFF1E]), vec![one(0x08004000, 0x0800400B, "A", &["r0:4"], 0)]); // mov r0,#0x16; swi 0x120000; bx lr: the BIOS does not unpack itself
    assert!(got.0.cases > 0, "{got:?}");
    let got = small(halves(&[0xDFAB, 0xE7FE]), vec![one(0x08004000, 0x08004003, "T", &[], 0)]); // swi 171; again: b again
    assert!(got.0.cases > 0, "{got:?}");
}

#[test]
fn sound_bios_midi_key_2_freq_and_sound_bias() {
    // Gba::bios implements SWI 25 (SoundBias) as a no-op and SWI 31 (MidiKey2Freq) matching mGBA.
    let mut rom = vec![0u8; 0x200];
    rom[4..8].copy_from_slice(&44100u32.to_le_bytes());
    let mut m = gba::Gba::new(rom, 0x0800_0000, |_| None);
    assert_eq!(m.bios(25u32, &[0, 0, 0, 0]), [0, 0, 0]);
    assert_eq!(m.bios(25u32, &[1, 0, 0, 0]), [0, 0, 0]);
    assert_eq!(m.bios(31u32, &[0x0800_0000, 180, 0, 0])[0], 44100);
    assert_eq!(m.bios(31u32, &[0x0800_0000, 168, 0, 0])[0], 22050);
    // Recorder records both SoundBias (swi 0x19) and MidiKey2Freq (swi 0x1f).
    let got = small(halves(&[0xDF19, 0x4770]), vec![one(0x08004000, 0x08004003, "T", &["r0:4"], 0)]);
    assert!(got.0.cases > 0, "{got:?}");
    let got = small(halves(&[0xDF1F, 0x4770]), vec![one(0x08004000, 0x08004003, "T", &["r0:4", "r1:4", "r2:4"], 4)]);
    assert!(got.0.cases > 0, "{got:?}");
}

#[test]
fn indirect_call_preserves_outer_kept_registers() {
    fn callback(m: &mut gba::Gba, _: &[u32]) -> u64 {
        assert_eq!(m.kept[5], 0x0300_1484);
        0
    }
    fn callee(m: &mut gba::Gba, _: &[u32]) -> u64 {
        let cb = m.real(0x0800_4001);
        m.reach(m.sp, cb, [0, 0, 0, 0, 0, 0x0300_1484, 0, 0, 0, 0, 0, 0, 0], |_| &[]);
        1
    }
    fn dispatch(addr: u32) -> Option<gba::Ported> {
        match addr {
            0x0800_4000 => Some(callback),
            0x0800_4100 => Some(callee),
            _ => None,
        }
    }
    let mut m = gba::Gba::new(vec![0u8; 0x5000], 0x0800_0000, dispatch);
    m.kept[5] = 0x0300_0be2;
    assert_eq!(m.reach(m.sp, 0x0800_4100, [0u32; 13], |_| &[]), 1);
    assert_eq!(m.kept[5], 0x0300_0be2, "indirect call must not clobber outer kept[5]");
}

/// A function that pushes a register gives it back at its end. The slot for it was used for calls of its own in between.
/// In Metroid Fusion a menu got 1 instead of 0 from such a register and closed too early.
#[test]
fn a_pushed_register_comes_back_from_a_call() {
    fn callee(m: &mut gba::Gba, _: &[u32]) -> u64 {
        for r in 4..12 { m.kept[r] = 100 + r as u32; }
        0
    }
    let changed = |code: Vec<u8>, thumb: fn(u32) -> Option<bool>| {
        let mut rom = vec![0u8; 0x5000];
        rom[0x4000..0x4000 + code.len()].copy_from_slice(&code);
        let mut m = gba::Gba::new(rom, 0x0800_0000, |a| (a == 0x0800_4000).then_some(callee as gba::Ported));
        m.thumb = thumb;
        for r in 4..12 { m.kept[r] = r as u32; }
        m.reach(m.sp, 0x0800_4000, [0u32; 13], |_| &[]);
        (4..12).filter(|r| m.kept[*r] != *r as u32).collect::<Vec<_>>()
    };
    // push {r4-r6,lr}; mov r6,r9; mov r5,r8; push {r5,r6}; bl
    assert_eq!(changed(halves(&[0xB570, 0x464E, 0x4645, 0xB460, 0xF000, 0xF800]), |_| Some(true)), [7, 10, 11]);
    // stmdb sp!,{r4,r5,r10,lr}
    assert_eq!(changed(0xE92D_4430u32.to_le_bytes().to_vec(), |_| Some(false)), [6, 7, 8, 9, 11]);
    // add r6,#1; push {r4,lr}: what it changes without having pushed it is for the caller.
    assert_eq!(changed(halves(&[0x3601, 0xB510]), |_| Some(true)), [4, 5, 6, 7, 8, 9, 10, 11]);
}

/// lsl r0,r4,#1; lsr r0,#31; bx lr: a bit of r4 that both kinds of garbage have. The port has 0 there.
#[test]
fn garbage_that_agrees_by_chance() {
    assert_ne!(small(halves(&[0x0060, 0x0FC0, 0x4770, 0x46C0]), vec![one(0x08004000, 0x08004005, "T", &["r0:4"], 4)]).1, b"ROM1");
}

#[test]
fn brackets_show_what_c_does() {
    for (before, after) in [("x = a + (b & 7) >>/*u32*/ 3;", "x = (a + (b & 7)) >>/*u32*/ 3;"), ("v = b + (short)*p >> 2 & 1;", "v = ((b + (short)*p) >> 2) & 1;"), ("y = (int)-x << 3;", "y = (int)-x << 3;"), ("f(a + 1,*(short *)&D | c);", "f(a + 1,*(short *)&D | c);"),
        ("if (a & 1 && b * 2 + 1 & 3) return a ^ b + 1;", "if (a & 1 && (b * 2 + 1) & 3) return a ^ (b + 1);"), ("p(\"a + b >> 3\", '|');", "p(\"a + b >> 3\", '|');")] {
        assert_eq!(brackets(&format!("int f(void)\n{{ {before} }}")), format!("int f(void)\n{{ {after} }}"));
    }
}

#[test]
fn the_return_address_is_no_result() {
    assert_eq!(tidy("int F(void)\n{\n  int in_lr;\n  G(); /* it does not return */\n  return in_lr;\n}", 4), ("void F(void)\n{\n  G(); /* it does not return */\n  return;\n}".into(), 0));
    assert_eq!(tidy("undefined8 F(void)\n{\n  int in_lr;\n  return CONCAT44(in_lr,x);\n}", 8), ("undefined4 F(void)\n{\n  return x;\n}".into(), 4));
}

#[test]
fn released_local_requires_a_write_this_run() {
    let cases = |store| small(halves(&[0xb082,0x4669,0x202a,store,0xb002,0x6808,0x4770,0x46c0]),
        vec![one(0x08004000,0x0800400d,"T",&[],4)]).0.cases;
    assert_eq!(cases(0x46c0), 0);
    assert!(cases(0x9000) > 0);
}

#[test]
fn hardware_names_preserve_literal_types_and_source_slots() {
    let f=one(0x08000000,0x08000004,"T",&["r0:4"],4);
    let code=readable(&f,"    m.load16(0x4000130u32) + 0x4000130u32 + 0x4000131u32");
    assert_eq!(code.matches("const GBA_KEYINPUT: u32 = 0x4000130u32;").count(),1);
    assert!(code.contains("param_1 from r0:4") && code.contains("m.load16(GBA_KEYINPUT) + GBA_KEYINPUT + 0x4000131u32"));
}

#[test]
fn unnamed_bridge_into_body_is_lost() {
    let mut rom = halves(&[0x4902, 0xF000, 0xF80D, 0x4770, 0x2001, 0x4770, 0x4009, 0x0800]);
    rom.resize(0x30, 0);
    rom[0x20..0x22].copy_from_slice(&0x4708u16.to_le_bytes()); // bx r1 (not in functions.tsv)
    let (r, _) = small(rom, vec![one(0x08004000, 0x0800400B, "T", &[], 4)]);
    assert_eq!(r.cases, 0, "unnamed bridge into caller body must be rejected: {r:?}");
}

#[test]
fn tail_jump_with_stale_lr_ends_as_tail_call() {
    let mut rom = halves(&[0xF000, 0xF80E, 0x4801, 0x4687, 0x46C0, 0x46C0, 0x4041, 0x0800]);
    rom.resize(0x50, 0);
    rom[0x20..0x22].copy_from_slice(&0x4770u16.to_le_bytes()); // helper: bx lr
    rom[0x40..0x42].copy_from_slice(&0x4770u16.to_le_bytes()); // external tail: bx lr
    let t = tempfile::tempdir().unwrap();
    let rom_path = t.path().join("tail.gba");
    std::fs::write(&rom_path, [fill(game().0.clone(), 0x4000, 0), rom].concat()).unwrap();
    let known = list(vec![
        one(0x08004000, 0x08004009, "T", &[], 0),
        one(0x08004020, 0x08004021, "T", &[], 0),
    ]);
    let run = Recorder { program: engine().unwrap(), rom: &rom_path, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 16, copies: vec![] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    let cases: u32 = rows[0].split('\t').nth(1).unwrap().parse().unwrap();
    assert!(cases > 0, "tail jump with stale LR should record cleanly: {rows:?}");
    let rec = std::fs::read(t.path().join("08004000.rec")).unwrap();
    let tail_calls = rec.windows(4).filter(|w| *w == 0x08004040u32.to_le_bytes()).count();
    assert_eq!(tail_calls, cases as usize, "must call tail exactly once per case, not loop on stale LR");
}

#[test]
fn port_read_set_must_match_original() {
    let rom = halves(&[0x4903, 0x2C00, 0xD000, 0x3110, 0x7808, 0x2000, 0x4770, 0x46C0, 0x0100, 0x0200]);
    let (r, mark) = small(rom, vec![one(0x08004000, 0x0800400D, "T", &[], 4)]);
    assert_ne!(mark, b"ROM1", "different read address when r4 == 0 must fail strict ROM1 PORT stability: {r:?}");
}

#[test]
fn large_memory_write_fits_in_recorder() {
    let rom = halves(&[0x4804, 0x4905, 0x2200, 0x2300, 0xC00C, 0x3908, 0xDCFC, 0x2000, 0x4770, 0x46C0, 0x0000, 0x0200, 0x2000, 0x0002]);
    let t = tempfile::tempdir().unwrap();
    let rom_path = t.path().join("big_write.gba");
    std::fs::write(&rom_path, [fill(game().0.clone(), 0x4000, 0), rom].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x08004011, "T", &[], 4)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom_path, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 8, copies: vec![] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    let cases: u32 = rows[0].split('\t').nth(1).unwrap().parse().unwrap();
    assert!(cases > 0, "writing >128 KiB between calls must not hit recorder limit: {rows:?}");
}

#[test]
fn dma_clearing_iwram_up_to_03007e00_preserves_stack() {
    // push {lr}; mov r0, #0; sub sp, #4; str r0, [sp]; DMA3SAD=sp; DMA3DAD=0x03000000; DMA3CNT=0x85001f80 (clears 0x03000000..0x03007DFF); add sp, #4; pop {r0}; bx r0
    let rom = halves(&[
        0xB500, 0xB081, 0x2000, 0x9000, 0x4A05, 0x4669, 0x6011, 0x4905,
        0x6051, 0x4905, 0x6091, 0xB001, 0xBC01, 0x4700, 0x46C0, 0x46C0,
        0x00D4, 0x0400, 0x0000, 0x0300, 0x1F80, 0x8500,
    ]);
    let t = tempfile::tempdir().unwrap();
    let rom_path = t.path().join("dma_clear_iwram.gba");
    std::fs::write(&rom_path, [fill(game().0.clone(), 0x4000, 0), rom].concat()).unwrap();
    let known = list(vec![one(0x08004000, 0x0800401B, "T", &[], 0)]);
    let run = Recorder { program: engine().unwrap(), rom: &rom_path, base: 0x08000000, known: &known, out: t.path(), snapshot: "", runs: 8, copies: vec![] };
    let rows = run.attempt(&[0x08004000], "0".into()).unwrap();
    let cases: u32 = rows[0].split('\t').nth(1).unwrap().parse().unwrap();
    assert!(cases > 0, "DMA3 clearing 0x03000000..0x03007DFF must not wipe saved LR on SP0: {rows:?}");
}
#[test]
fn enabled_fifo_dma_does_not_restart_when_timing_bits_are_cleared() {
    let mut m = gba::Gba::new(vec![0; 128], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(StubBeside(false)));
    m.set32(0x03000000u32, 0x12345678u32);
    m.set32(0x040000bcu32, 0x03000000u32);
    m.set32(0x040000c0u32, 0x040000a0u32);
    m.set32(0x040000c4u32, 0xb6400004u32);
    m.set32(0x040000c4u32, 0x84400001u32);
    assert_eq!(m.raw(0x040000a0), 0);
    m.set16(0x040000c6u32, 0u32);
    m.set32(0x040000c4u32, 0x84400001u32);
    assert_eq!(m.raw(0x040000a0), 0x5678);
}

#[test]
fn timed_dma_advances_each_write_by_both_bus_costs() {
    let mut m = gba::Gba::new(vec![0; 512],0x08000000, |_|None);
    m.beside=Some(Box::new(StubBeside(false)));
    m.set_raw(0x04000212,0xd00);
    m.arm7_step(0x08000000,true,0x6081,0);
    let start=m.clock.get();
    let times=std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let got=times.clone();
    m.trace=Some(Box::new(move |_,_,_,_,_,t|got.lock().unwrap().push(t)));
    let (mut from, mut to) = (0x03000000, 0x02000000);
    m.copy(&mut from, &mut to, 3, 0x8500);
    assert_eq!(*times.lock().unwrap(),[start,start+7,start+14]);
    assert_eq!(m.clock.get(),start+23);
}

#[test]
fn timed_dma_io_write_observes_transfer_beat_without_clock_drift() {
    struct ClockLog {
        turns: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
        writes: std::sync::Arc<std::sync::Mutex<Vec<(u32, u64)>>>,
    }
    impl gba::Beside for ClockLog {
        fn read(&self, _: &gba::Gba, _: u32) -> Option<u32> { None }
        fn written(&mut self, m: &mut gba::Gba, a: u32, _: u32, _: u32) {
            self.writes.lock().unwrap().push((a, m.clock.get()));
        }
        fn turn(&mut self, m: &mut gba::Gba, _: bool) {
            self.turns.lock().unwrap().push(m.clock.get());
        }
        fn begin(&mut self, _: &mut gba::Gba) {}
        fn interrupt(&mut self, _: &mut gba::Gba) -> u16 { 0 }
        fn served(&mut self, _: &mut gba::Gba, _: u16) {}
        fn save_in(&mut self, _: &[u8]) {}
        fn save_out(&mut self) -> Option<u32> { None }
    }
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut m = gba::Gba::new(vec![0; 512], 0x0800_0000, |_| None);
    m.beside = Some(Box::new(ClockLog { turns: turns.clone(), writes: writes.clone() }));
    m.set_raw(0x0400_0212, 0x0d00);
    m.arm7_step(0x0800_0000, true, 0x6081, 0);
    let start = m.clock.get();
    m.next = 0; // something is always due
    let (mut from, mut to) = (0x0200_0000, 0x0400_0010);
    // 2 word transfers from EWRAM (3*2=6) to IO (1) -> beat advances by 7 per transfer, +2 internal at end.
    m.copy(&mut from, &mut to, 2, 0x8500);
    assert_eq!(*writes.lock().unwrap(), [(0x0400_0010, start), (0x0400_0014, start + 7)]);
    assert_eq!(*turns.lock().unwrap(), [start, start + 7, start + 15]); // and in the last cycle in which the bus is taken
    assert_eq!(m.clock.get(), start + 16);
}

#[test]
fn dma_wrapping_past_sp0_is_rejected() {
    // push {lr}; DMA3SAD=0x08000000; DMA3DAD=0x03007E00; DMA3CNT=0x85000090 (writes 0x03007E00..0x0300803F, past SP0+0x40); pop {r0}; bx r0
    let rom = halves(&[
        0xB500, 0x4A03, 0x4904, 0x6011, 0x4904, 0x6051, 0x4904, 0x6091,
        0xBC01, 0x4700, 0x46C0, 0x46C0,
        0x00D4, 0x0400, 0x0000, 0x0800, 0x7E00, 0x0300, 0x0090, 0x8500,
    ]);
    let (r, _) = small(rom, vec![one(0x08004000, 0x08004017, "T", &[], 0)]);
    assert_eq!(r.cases, 0, "DMA writing into SP0+ABOVE..0x03007FFC must be rejected: {r:?}");
}

#[test]
fn existing_port_signature_overrides_stale_tsv_arity() {
    let mut f = one(0x08001458, 0x08001460, "T", &["r0:4", "r1:4"], 4);
    f.name = "FUN_08001458".into();
    let known = list(vec![f]);
    let ported = BTreeMap::from([(0x08001458, "port_recovered_c_003".into())]);
    let src = "pub fn FUN_08001458(m: &mut Gba) {\n}\n";
    let existing = BTreeMap::from([(0x08001458, existing_call(src, "FUN_08001458", "port_recovered_c_003").unwrap())]);
    let text = calls_file_with_existing(&known, &ported, &[], &existing);
    assert!(text.contains("0x08001458 => |m, a| { crate::port_recovered_c_003::FUN_08001458(m); 0 },"), "{text}");
    let u64_src = "pub fn FUN_08001458(m: &mut Gba, param_1: u32, param_2: u64) -> u64 { 0 }\n";
    assert_eq!(
        existing_call(u64_src, "FUN_08001458", "port_x").as_deref(),
        Some("crate::port_x::FUN_08001458(m, a.get(0).copied().unwrap_or(0), a.get(1).copied().unwrap_or(0) as u64 | (a.get(2).copied().unwrap_or(0) as u64) << 32)")
    );
}

#[test]
fn the_table_of_calls_names_the_mode_of_each_function() {
    let text = calls_file(&list(vec![one(0x08001458, 0x08001460, "T", &[], 4), one(0x08002000, 0x08002008, "A", &[], 4)]), &BTreeMap::new());
    assert!(text.contains("        0x08001458 => Some(true),\n        0x08002000 => Some(false),\n        _ => None,"), "{text}");
}

#[test]
fn runtime_cpu_copied_rom_code_ignores_unported_duplicate_bytes() {
    fn sample(_: &mut gba::Gba, a: &[u32]) -> u64 { a[0].wrapping_add(23) as u64 }
    fn ported(a: u32) -> Option<gba::Ported> { (a == 0x0800_1200).then_some(sample) }
    let mut rom = vec![0u8; 0x3000];
    let routine: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(7).wrapping_add(3)).collect();
    rom[0x1200..0x1228].copy_from_slice(&routine);
    rom[0x2400..0x2428].copy_from_slice(&routine); // unported duplicate in ROM (e.g. bundled asset/copy)
    let mut m = gba::Gba::new(rom, 0x0800_0000, ported);
    m.beside = Some(Box::new(StubBeside(false)));
    for (i, &b) in routine.iter().enumerate() {
        m.set8(0x0300_7d38u32 + i as u32, b as u32);
    }
    assert_eq!(m.call(0x0300_7d39u32, &[19]), 42);
}

#[test]
fn dma3cnt_h_low_five_bits_read_as_zero() {
    fn none(_: &mut gba::Gba, _: &[u32]) -> u64 { 0 }
    let mut m = gba::Gba::new(vec![0u8; 0x100], 0x0800_0000, |_| Some(none));
    m.beside = Some(Box::new(StubBeside(false)));
    m.set32(0x0400_00dcu32, 0x0001_0000u32);
    assert_eq!(m.u8(0x0400_00deu32), 0);
    m.set16(0x0400_00deu32, 0x04ffu32);
    assert_eq!(m.u8(0x0400_00deu32), 0xe0);
}

#[test]
fn ram_copied_rom_code_uses_ram_bus_cycles() {
    fn timed_loop(m: &mut gba::Gba, _: &[u32]) -> u64 {
        for i in 0..8u32 { m.arm7_step(0x0800_1200 + i * 2, true, 0, 0); }
        0
    }
    fn ported(a: u32) -> Option<gba::Ported> { (a == 0x0800_1200).then_some(timed_loop) }
    let mut rom = vec![0u8; 0x2000];
    let routine: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(5).wrapping_add(1)).collect();
    rom[0x1200..0x1228].copy_from_slice(&routine);
    let mut m = gba::Gba::new(rom, 0x0800_0000, ported);
    m.beside = Some(Box::new(StubBeside(false)));
    m.clock.set(0);
    m.call(0x0800_1201u32, &[]);
    let rom_cycles = m.clock.get();
    for (i, &b) in routine.iter().enumerate() {
        m.set8(0x0300_7d38u32 + i as u32, b as u32);
    }
    m.clock.set(0);
    m.call(0x0300_7d39u32, &[]);
    let iwram_cycles = m.clock.get();
    assert!(iwram_cycles < rom_cycles, "IWRAM copy ({iwram_cycles}) should run faster than ROM ({rom_cycles})");
}

#[test]
fn lz77_uncomp_vram_advances_bios_stall_cycles() {
    fn none(_: &mut gba::Gba, _: &[u32]) -> u64 { 0 }
    let mut rom = vec![0u8; 0x100];
    // LZ10 header: 32-byte uncompressed output of all 0x55 bytes (1 literal + 2 back-refs)
    rom[0..4].copy_from_slice(&((32u32 << 8) | 0x10).to_le_bytes());
    rom[4] = 0b0110_0000;
    rom[5] = 0x55;
    rom[6..8].copy_from_slice(&[0xd0, 0x00]); // 16 bytes, disp 1
    rom[8..10].copy_from_slice(&[0xc0, 0x00]); // 15 bytes, disp 1
    let mut m = gba::Gba::new(rom, 0x0800_0000, |_| Some(none));
    m.beside = Some(Box::new(StubBeside(false)));
    m.set_raw(0x0400_0204, 0x05b4); // prefetch off
    m.arm7_step(0x0800_0020, true, 0xdf12, 0);
    m.clock.set(0);
    m.bios(18, &[0x0800_0000, 0x0600_0000]);
    let without_prefetch = m.clock.get();
    assert!(without_prefetch > 400, "LZ77UnCompVram must advance BIOS stall cycles, got {without_prefetch}");
    assert_eq!(m.u8(0x0600_0000), 0x55);
    assert_eq!(m.u8(0x0600_001f), 0x55);
    m.set_raw(0x0400_0204, 0x45b4); // prefetch on (matches mGBA GBAMemoryStall)
    m.arm7_step(0x0800_0020, true, 0xdf12, 0);
    m.clock.set(0);
    m.bios(18, &[0x0800_0000, 0x0600_0000]);
    let with_prefetch = m.clock.get();
    assert!(with_prefetch < without_prefetch, "prefetch should reduce LZ77 VRAM stall ({with_prefetch} vs {without_prefetch})");
}

/// A run that stopped before a card was finished leaves its Rust behind. After a repair of the writer that is out of date.
#[test]
fn what_an_older_pipeline_wrote_is_made_again() {
    let (t, card) = (tempfile::tempdir().unwrap(), json!({"id": "c-1"}));
    let kept = t.path().join(DATA).join("compare").join("c-1");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("stub.rs"), "").unwrap();
    let made = |recorder: Value| json!({"rom": true, "ask": compare::ASK, "recorder": recorder});
    assert!(crate::cards::written(t.path(), &made(json!(RECORDER)), &card));
    assert!(!crate::cards::written(t.path(), &made(json!(RECORDER - 1)), &card));
    assert!(!crate::cards::written(t.path(), &made(Value::Null), &card)); // from before this was noted
}

/// `bx r3` takes the lowest bit off, so the pointer that a port has then is even. In front of the function there can still be `ldr r3,[constant]; bx r3`.
#[test]
fn a_thumb_stub_is_followed_without_its_lowest_bit() {
    let mut rom = vec![0; 0x100];
    for (at, words, constant) in [(0x20, 0, 0x24), (0x32, 1, 0x38)] {
        rom[at..at + 4].copy_from_slice(&[words, 0x4B, 0x18, 0x47]); // ldr r3,[constant]; bx r3
        rom[constant..constant + 4].copy_from_slice(&0x0800_0081u32.to_le_bytes());
    }
    rom[0x40..0x44].copy_from_slice(&[0x00, 0x4B, 0x10, 0x47]); // ldr r3; bx r2: that goes elsewhere
    let m = gba::Gba::new(rom, 0x0800_0000, |_| None);
    for stub in [0x0800_0020, 0x0800_0032] {
        assert_eq!(m.real(stub + 1), 0x0800_0081);
        assert_eq!(m.real(stub), 0x0800_0081, "{stub:x}");
    }
    assert_eq!(m.real(0x0800_0040), 0x0800_0040);
}

#[test]
fn the_rust_of_a_function_shows_how_much_it_takes() {
    let src = "pub fn FUN_1(m: &mut Gba) {\n}\npub fn FUN_12(m: &mut Gba, param_1: u32, param_2: u64) -> u32 {\n}\n";
    assert_eq!((slots_of(src, "FUN_1"), slots_of(src, "FUN_12"), slots_of(src, "FUN_2")), (Some(0), Some(3), None));
}

#[test]
fn rust_that_would_be_written_in_another_way_now_is_found() {
    let src = "pub fn FUN_1(m: &mut Gba) {\n    0\n}\npub fn FUN_12(m: &mut Gba) -> u32 {\n    // Thumb entry\n    m.arm7_step(0x08000000, true, 0x0, 0);\n    let r = m.bios(6, &[r0]);\n    return m.gives(r[0], r[1]) as u32;\n}\n";
    let old = body_of(src, "FUN_12").unwrap();
    assert_eq!(does(old), ["let r = m.bios(6, &[r0]);", "return m.gives(r[0], r[1]) as u32;"]);
    assert_eq!(does(old), does("let r = m.bios(6, &[r0]);\n  m.arm7_step(0x08000000, true, 0xdf06, 0);\n  return m.gives(r[0], r[1]) as u32;\n"), "only the time is another");
    assert_ne!(does(old), does("let r = m.bios(6, &[r0]);\nm.kept[3] = r[2]; return m.gives(r[0], r[1]) as u32;\n"), "a caller can need r3");
    assert_eq!(body_of(src, "FUN_2"), None);
}

#[test]
fn rust_without_the_time_of_a_shared_jump_is_found() {
    let old = "m.arm7_step(0x08000000, true, 0xbc08, 0);\nr3 = m.load32(sp);\nlet to = r3;\n";
    let new = "m.arm7_step(0x08000000, true, 0xbc08, 0);\nr3 = m.load32(sp);\nm.arm7_step(0x08000002, true, 0x4718, 0);\nlet to = r3;\n";
    assert_eq!((skips(old, 0x0800_0000, 0x0800_0002), skips(new, 0x0800_0000, 0x0800_0002), skips("", 0x0800_0000, 0x0800_0002)), (true, false, false));
    assert_eq!((unknown("m.arm7_step(0x03005e98, false, 0x0, 0);"), unknown("m.arm7_step(0x03005e98, false, 0xe92d0ff0, 0);")), (true, false));
}
