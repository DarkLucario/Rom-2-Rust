/// `_Float16`: ten bits after the point, five for the exponent.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct CppHalf(pub u16);
impl CppHalf {
    pub fn real(self) -> f32 {
        let (sign, exponent, rest) = (f32::from_bits(u32::from(self.0 >> 15) << 31 | 0x3f80_0000), self.0 >> 10 & 31, u32::from(self.0 & 1023));
        match exponent {
            0 => sign * rest as f32 / 16_777_216.0,
            31 => f32::from_bits(u32::from(self.0 >> 15) << 31 | 0x7f80_0000 | rest << 13),
            e => f32::from_bits(u32::from(self.0 >> 15) << 31 | (u32::from(e) + 112) << 23 | rest << 13),
        }
    }
    /// The nearest one, and of two that are as near the even one.
    pub fn of(value: f64) -> Self {
        let sign = ((value.to_bits() >> 63) as u16) << 15;
        let size = value.abs();
        if size.is_nan() {
            return Self(sign | 0x7e00);
        }
        if size >= 65520.0 {
            return Self(sign | 0x7c00);
        }
        let exponent = ((size.to_bits() >> 52) as i32 - 1023).max(-14);
        let steps = (size * 2f64.powi(10 - exponent)).round_ties_even() as u16; // 1024 and more for one that is not tiny
        Self(sign | if steps < 1024 { steps } else { (((exponent + 14) as u16) << 10) + steps })
    }
}
