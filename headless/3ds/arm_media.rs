// Called after condition evaluation. The byte difference comes from the
// pipeline's exhaustive comparison against the selected C++ source.
pub fn execute(word: u32, regs: &mut [u32; 16]) -> bool {
    let op = word & 0x0fff_03f0;
    if word >> 28 != 15 && matches!(op, 0x06cf_0070 | 0x06ef_0070 | 0x06ff_0070) {
        let rd = ((word >> 12) & 15) as usize;
        let rm = (word & 15) as usize;
        if rd == 15 || rm == 15 {return false;}
        let mask = match op {0x06cf_0070 => 0x00ff_00ff, 0x06ef_0070 => 0xff, _ => 0xffff};
        regs[rd] = regs[rm].rotate_right(((word >> 10) & 3) * 8) & mask;
        return true;
    }
    if word & 0x0ff0_00f0 != 0x0780_0010 || word >> 28 == 15 {
        return false;
    }
    let index = |shift: u32| ((word >> shift) & 15) as usize;
    let (rd, ra, rm, rn) = (index(16), index(12), index(8), index(0));
    if [rd, rm, rn].contains(&15) {
        return false;
    }
    let sum = regs[rn].to_le_bytes().into_iter().zip(regs[rm].to_le_bytes())
        .map(|(l,r)| u32::from(ARMul_UnsignedAbsoluteDifference(l,r))).sum::<u32>();
    regs[rd] = if ra == 15 { sum } else { sum.wrapping_add(regs[ra]) };
    true
}

#[test]
fn usad8_and_usada8() {
    let mut r = [0;16];
    r[1] = 0x0100_ff88;
    r[2] = 0x0001_0087;
    r[3] = u32::MAX;
    assert!(execute(0xe780_f211,&mut r));
    assert_eq!(r[0],258);
    assert!(execute(0xe781_3211,&mut r));
    assert_eq!(r[1],257);
    assert!(!execute(0xe1a0_0000,&mut r));
    r[1] = 0x1234_5678;
    assert!(execute(0xe6cf_1071,&mut r));
    assert_eq!(r[1],0x0034_0078);
    assert!(execute(0xe6ef_2871,&mut r));
    assert_eq!(r[2],0x34);
}
