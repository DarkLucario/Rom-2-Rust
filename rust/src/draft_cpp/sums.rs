/// What XXH3 mixes in when nothing else is said.
const CPP_XXH3: [u8; 192] = [
    0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad, 0x1c,
    0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3, 0x67, 0x1f,
    0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc, 0xff, 0x72, 0x21,
    0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6, 0x81, 0x3a, 0x26, 0x4c,
    0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65, 0x8b, 0x1b, 0x53, 0x2e, 0xa3,
    0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19, 0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8,
    0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9, 0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d,
    0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31, 0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64,
    0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb, 0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb,
    0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0, 0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e,
    0x2b, 0x16, 0xbe, 0x58, 0x7d, 0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce,
    0x45, 0xcb, 0x3a, 0x8f, 0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
];
/// `XXH3_64bits`, as xxHash defines it.
pub fn cpp_xxh3(all: &[u8]) -> u64 {
    const P: [u64; 5] = [0x9E3779B185EBCA87, 0xC2B2AE3D27D4EB4F, 0x165667B19E3779F9, 0x85EBCA77C2B2AE63, 0x27D4EB2F165667C5];
    let four = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64;
    let eight = |b: &[u8], i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let key = |i: usize| eight(&CPP_XXH3, i);
    let fold = |a: u64, b: u64| { let all = a as u128 * b as u128; all as u64 ^ (all >> 64) as u64 };
    let end = |mut h: u64| { h ^= h >> 37; h = h.wrapping_mul(0x165667919E3779F9); h ^ h >> 32 };
    let old_end = |mut h: u64| { h ^= h >> 33; h = h.wrapping_mul(P[1]); h ^= h >> 29; h = h.wrapping_mul(P[2]); h ^ h >> 32 };
    let mix = |at: usize, by: usize| fold(eight(all, at) ^ key(by), eight(all, at + 8) ^ key(by + 8));
    let len = all.len();
    match len {
        0 => old_end(key(56) ^ key(64)),
        1..=3 => old_end(((all[0] as u64) << 16 | (all[len >> 1] as u64) << 24 | all[len - 1] as u64 | (len as u64) << 8) ^ four(&CPP_XXH3, 0) ^ four(&CPP_XXH3, 4)),
        4..=8 => {
            let mut h = (four(all, len - 4) + (four(all, 0) << 32)) ^ key(8) ^ key(16);
            h ^= h.rotate_left(49) ^ h.rotate_left(24);
            h = h.wrapping_mul(0x9FB21C651E98DF25);
            h ^= (h >> 35) + len as u64;
            h = h.wrapping_mul(0x9FB21C651E98DF25);
            h ^ h >> 28
        }
        9..=16 => {
            let (low, high) = (eight(all, 0) ^ key(24) ^ key(32), eight(all, len - 8) ^ key(40) ^ key(48));
            end((len as u64).wrapping_add(low.swap_bytes()).wrapping_add(high).wrapping_add(fold(low, high)))
        }
        17..=128 => {
            let mut sum = (len as u64).wrapping_mul(P[0]);
            for i in 0..=(len - 1) / 32 {
                sum = sum.wrapping_add(mix(16 * i, 32 * i)).wrapping_add(mix(len - 16 * (i + 1), 32 * i + 16));
            }
            end(sum)
        }
        129..=240 => {
            let first = (0..8).fold((len as u64).wrapping_mul(P[0]), |s, i| s.wrapping_add(mix(16 * i, 16 * i)));
            end((8..len / 16).fold(end(first).wrapping_add(mix(len - 16, 136 - 17)), |s, i| s.wrapping_add(mix(16 * i, 16 * (i - 8) + 3))))
        }
        _ => {
            let mut sums = [0xC2B2AE3D, P[0], P[1], P[2], P[3], 0x85EBCA77, P[4], 0x9E3779B1];
            let add = |sums: &mut [u64; 8], at: usize, by: usize| for lane in 0..8 {
                let value = eight(all, at + lane * 8);
                let mixed = value ^ key(by + lane * 8);
                sums[lane ^ 1] = sums[lane ^ 1].wrapping_add(value);
                sums[lane] = sums[lane].wrapping_add((mixed & 0xFFFF_FFFF).wrapping_mul(mixed >> 32));
            };
            for row in 0..(len - 1) / 64 {
                add(&mut sums, row * 64, row % 16 * 8);
                if row % 16 == 15 {
                    for (lane, s) in sums.iter_mut().enumerate() {
                        *s = (*s ^ *s >> 47 ^ key(128 + lane * 8)).wrapping_mul(0x9E3779B1);
                    }
                }
            }
            add(&mut sums, len - 64, 192 - 64 - 7);
            end((0..4).fold((len as u64).wrapping_mul(P[0]), |s, i| s.wrapping_add(fold(sums[2 * i] ^ key(11 + 16 * i), sums[2 * i + 1] ^ key(19 + 16 * i)))))
        }
    }
}

/// `boost::crc<Bits, Poly, Init, Xor, Reflect, Reflect>`
pub fn cpp_crc(all: &[u8], bits: u32, by: u64, first: u64, last: u64, turn_in: bool, turn_out: bool) -> u64 {
    let (top, mask) = (1u64 << (bits - 1), u64::MAX >> (64 - bits));
    let mut sum = first;
    for b in all {
        let b = if turn_in { b.reverse_bits() } else { *b };
        for i in (0..8).rev() {
            let one = (sum & top != 0) != (b >> i & 1 != 0);
            sum = sum << 1 & mask ^ if one { by } else { 0 };
        }
    }
    (if turn_out { sum.reverse_bits() >> (64 - bits) } else { sum } ^ last) & mask
}

/// Sorts with C's own question "does a come after b". Rust's sort may stop the program when the answers do not fit together.
pub fn cpp_ordered<T: Copy>(all: &mut [T], after: &mut dyn FnMut(T, T) -> bool) {
    if all.len() < 2 {
        return;
    }
    let half = all.len() / 2;
    cpp_ordered(&mut all[..half], after);
    cpp_ordered(&mut all[half..], after);
    let (a, b) = (all[..half].to_vec(), all[half..].to_vec());
    let (mut i, mut j) = (0, 0);
    for to in all.iter_mut() {
        if j == b.len() || (i < a.len() && !after(a[i], b[j])) {
            *to = a[i];
            i += 1;
        } else {
            *to = b[j];
            j += 1;
        }
    }
}
