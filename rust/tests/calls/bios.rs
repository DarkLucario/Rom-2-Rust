#[test]
fn bios() {
    let mut m = Gba::new(vec![], 0x0800_0000, |_| None);
    let bytes = |m: &Gba, a: u32, n: u32| (0..n).map(|i| m.u8(a + i)).collect::<Vec<_>>();
    assert_eq!(m.bios(6, &[-7i32 as u32, 2]), [-3i32 as u32, -1i32 as u32, 3]);
    assert_eq!(m.bios(7, &[2, 9])[0], 4);
    assert_eq!(m.bios(8, &[99])[0], 9);
    for (i, b) in [0x10u8, 10, 0, 0, 0b0010_0000, b'a', b'b', 0x40, 0x01, b'!', 0].iter().enumerate() { m.set8(0x0200_0000 + i as u32, *b); }
    m.bios(17, &[0x0200_0000, 0x0200_0100]);
    assert_eq!(bytes(&m, 0x0200_0100, 11), b"ababababa!\0");
    m.bios(18, &[0x0200_0000, 0x0600_0000]);
    assert_eq!(bytes(&m, 0x0600_0000, 10), b"ababababa!");
    for (i, b) in [0x30u8, 6, 0, 0, 0x81, 7, 1, 8, 9].iter().enumerate() { m.set8(0x0200_0000 + i as u32, *b); }
    m.bios(20, &[0x0200_0000, 0x0200_0200]);
    assert_eq!(bytes(&m, 0x0200_0200, 7), [7, 7, 7, 7, 8, 9, 0]);
    m.bios(11, &[0x0200_0200, 0x0200_0300, 3]);
    assert_eq!(bytes(&m, 0x0200_0300, 7), [7, 7, 7, 7, 8, 9, 0]);
    m.bios(12, &[0x0200_0200, 0x0200_0400, 1 << 24 | 8]);
    assert_eq!(bytes(&m, 0x0200_0400, 33), [[7u8; 32].to_vec(), vec![0]].concat());
    // An own size and no turn: the numbers of the matrix are the size itself.
    for (i, v) in [0x100u32, 0x80, 0].iter().enumerate() { m.set16(0x0200_0500 + i as u32 * 2, *v); }
    m.bios(15, &[0x0200_0500, 0x0700_0006, 1, 8]);
    assert_eq!([6, 14, 22, 30].map(|a| m.u16(0x0700_0000 + a)), [0x100, 0, 0, 0x80]);
    // A copy that starts at once, numbers at an odd address (byte by byte), and memory that shows up twice.
    m.set32(0x0400_00D4, 0x0200_0200); m.set32(0x0400_00D8, 0x0300_0000); m.set32(0x0400_00DC, 0x8400_0001u32);
    assert_eq!((m.u32(0x0300_0000), m.u16(0x0400_00DE)), (0x0707_0707, 0x0400));
    m.set32(0x0300_0004, 0x4433_2211);
    assert_eq!((m.u32(0x0300_0005), m.u32(0x0300_8004), shl(1, 32), asr(-8, 40)), (0x0044_3322, 0x4433_2211, 0, -1));
    m.set16(0x0300_0005, 0xAABB);
    assert_eq!((m.u32(0x0300_0004), m.i16(0x0300_0005)), (0x44AA_BB11, 0xAABBu16 as i16));
    for (i, b) in [0x81u8, 4, 0, 0, 5, 1, 0xFF, 2].iter().enumerate() { m.set8(0x0200_0640 + i as u32, *b); }
    m.bios(22, &[0x0200_0640, 0x0200_0740]); m.bios(23, &[0x0200_0640, 0x0600_0100]);
    assert_eq!((bytes(&m, 0x0200_0740, 5), bytes(&m, 0x0600_0100, 4)), (vec![5, 6, 5, 7, 0], vec![5, 6, 5, 7]));
    m.bios(24, &[0x0200_0640, 0x0200_0750]);
    assert_eq!((m.u16(0x0200_0750), m.u16(0x0200_0752)), (0x0105, 0x0404));
    // Huffman with 8 bits: 0 is 'a', 10 is 'b', 11 is 'c'. The tree: its size, the root (left ends), 'a', a node (both end), 'b', 'c'.
    for (i, b) in [0x28u8, 8, 0, 0, 3, 0x80, b'a', 0xC0, b'b', b'c', 0, 0].iter().enumerate() { m.set8(0x0200_0600 + i as u32, *b); }
    m.set32(0x0200_060C, 0b0_10_11_0_11_10_0_10u32 << 19);
    m.bios(19, &[0x0200_0600, 0x0200_0700]);
    assert_eq!(bytes(&m, 0x0200_0700, 9), b"abcacbab\0");
    assert_eq!((m.load32(0x0300_0004), m.load32(0x0300_0005), m.load32(0x0300_0007)), (0x44AA_BB11, 0x1144_AABB, 0xAABB_1144));
    assert_eq!((m.load16(0x0300_0004), m.load16(0x0300_0005), m.load16s(0x0300_0004), m.load16s(0x0300_0005)), (0xBB11, 0x1100_00BB, 0xFFFF_BB11, 0xFFFF_FFBB));
    m.store32(0x0300_000B, 0x1234_5678); m.store16(0x0300_000B, 0xAABB);
    assert_eq!(m.u32(0x0300_0008), 0xAABB_5678);
    m.bios(18, &[0x16, 0x0300_0008]);
    assert_eq!(m.u32(0x0300_0008), 0xAABB_5678);
}
