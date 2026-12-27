/// Where the chip of the GBA goes on, a PC stops or gives another answer. Division by 0 gives the biggest number there is (the smallest for a negative one),
/// also for the remainder: that is what the library of the GBA's compiler answers. Shifting by 32 or more leaves nothing, or only the sign.
/// The original in a test runs on a PC, so there shifts and halves are those of the PC.
pub trait Whole: Copy { fn over(self, by: Self) -> Self; fn rest(self, by: Self) -> Self; fn left(self, by: u32) -> Self; fn right(self, by: u32) -> Self; }
macro_rules! whole { ($($t:ty: $past:expr),*) => { $(impl Whole for $t {
    #[inline] fn over(self, by: Self) -> Self { if by != 0 { self.wrapping_div(by) } else if self > 0 { <$t>::MAX } else if self == 0 { 0 } else { <$t>::MIN } }
    #[inline] fn rest(self, by: Self) -> Self { if by != 0 { self.wrapping_rem(by) } else { self.over(by) } }
    #[inline] fn left(self, by: u32) -> Self { if by < <$t>::BITS { self << by } else if testing() { self.wrapping_shl(by) } else { self.checked_shl(by & 255).unwrap_or(0) } }
    #[inline] fn right(self, by: u32) -> Self { if by < <$t>::BITS { self >> by } else if testing() { self.wrapping_shr(by) } else { self.checked_shr(by & 255).unwrap_or_else(|| $past(self)) } }
})* } }
whole!(u32: |_| 0, u64: |_| 0, i32: |x: i32| x >> 31, i64: |x: i64| x >> 63);
pub fn arm_div<T: Whole>(a: T, by: T) -> T { a.over(by) }
pub fn arm_rem<T: Whole>(a: T, by: T) -> T { a.rest(by) }
pub fn arm_shl<T: Whole>(a: T, by: u32) -> T { a.left(by) }
pub fn arm_shr<T: Whole>(a: T, by: u32) -> T { a.right(by) }
/// The lower half of an address, kept in a number with a sign. Only a small half (as the GBA has by chance) survives the sign, so it goes.
pub fn low_half(v: i16) -> i32 { if testing() { v as i32 } else { v as u16 as i32 } }