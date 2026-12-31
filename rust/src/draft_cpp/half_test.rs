//! `half.rs` against its definition.
#![allow(dead_code)]
include!("half.rs");

#[test]
fn a_number_of_two_bytes_is_the_nearest() {
    for bits in 0..=u16::MAX {
        let half = CppHalf(bits);
        assert!(half.real().is_nan() || CppHalf::of(f64::from(half.real())).0 == bits, "{bits:04x}");
    }
    for (value, bits) in [(1.0, 0x3c00), (-2.0, 0xc000), (65504.0, 0x7bff), (65519.9, 0x7bff), (65520.0, 0x7c00), (0.1, 0x2e66), (5.960464477539063e-8, 1), (1.00048828125, 0x3c00), (1.00146484375, 0x3c02)] {
        assert_eq!(CppHalf::of(value).0, bits, "{value}");
    }
}
