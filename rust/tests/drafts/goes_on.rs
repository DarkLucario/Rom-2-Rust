use port::{c_calls::*, c_globals::gRow, PORT::*};
#[test] fn the_console_goes_on() { unsafe {
    assert_eq!((Over(5, 0), Over(-5, 0), Over(0, 0), Over(7, -2)), (i32::MAX, i32::MIN, 0, -3));
    assert_eq!((Rest(5, 0), Rest(-5, 0), Rest(-7, 4), Bare(5, 0), Bare(0, 0)), (i32::MAX, i32::MIN, -3, u32::MAX, 0));
    assert_eq!((Up(5, 32), Up(5, 33), Up(1, 31), Down(-5, 40), Down(80, 4)), (0, 0, 1 << 31, 0, 21));
    assert_eq!(low_half(-2), 0xFFFE);
    let mut all = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    gRow.bind(all.as_mut_ptr().add(1).cast());
    assert_eq!((Item(u32::MAX), Item(0), Before(8 + 7)), (1, 2, 9));
} }
