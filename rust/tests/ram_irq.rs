#![allow(dead_code, unused_imports)]
#[path = "../../console_base/rom/armv4t/mod.rs"]
mod armv4t;
#[path = "../../console_base/rom/cpu.rs"]
mod cpu;
#[path = "../../console_base/rom/exec.rs"]
mod exec;
#[path = "../../rom_files/gba.rs"]
mod gba;
#[path = "../../console_base/rom/interp.rs"]
mod interp;

#[test]
fn irq_banks_the_stack_and_calls_a_native_thumb_callback() {
    let mut m = gba::Gba::new(vec![0; 512], 0x08000000, |a| {
        (a == 0x08000100).then_some(|m: &mut gba::Gba, _: &[u32]| {
            m.set32(0x02000000u32, m.sp);
            0
        })
    });
    let start = 0x03000000u32;
    // Save IRQ LR, switch to System, call a Thumb routine, switch back, return.
    for (i, op) in [
        0xe1a0400eu32,
        0xe3a0301f,
        0xe129f003,
        0xe59f0010,
        0xe1a0e00f,
        0xe12fff10,
        0xe3a03092,
        0xe129f003,
        0xe12fff14,
        0x08000101,
    ]
    .iter()
    .enumerate()
    {
        m.set32(start + 4 * i as u32, *op);
    }
    interp::ram_irq(&mut m, start, 0x03007100);
    assert_eq!(m.u32(0x02000000u32), 0x03007100);

    // Repeat with the same dispatcher, this time with an unfinished Thumb callback.
    let mut rom = vec![0; 512];
    rom[0x100..0x104].copy_from_slice(&[0x01, 0x20, 0x70, 0x47]); // movs r0,#1; bx lr
    let mut guest = gba::Gba::new(rom, 0x08000000, |_| None);
    for i in 0..10 {
        guest.set32(start + 4 * i, m.u32(start + 4 * i));
    }
    let saved = (guest.sp, guest.kept, guest.flags);
    interp::set_enabled(true);
    interp::ram_irq(&mut guest, start, 0x03007100);
    interp::set_enabled(false);
    assert_eq!((guest.sp, guest.kept, guest.flags), saved);
    assert!(interp::misses().contains(&(0x08000101, 1)));
}
