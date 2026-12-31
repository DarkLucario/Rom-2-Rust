
// What programs use of Crypto++: digests, codes that need a key, and AES with its modes.

/// A digest: `N` is 1 for SHA-1, 2 for SHA-256 and 5 for MD5.
#[derive(Clone)]
pub struct CppDigest<const N: u8> {
    state: [u32; 8],
    rest: Vec<u8>,
    len: u64,
}

impl<const N: u8> Default for CppDigest<N> {
    fn default() -> Self {
        let state = if N == 2 {
            [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19]
        } else {
            [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0, 0, 0, 0]
        };
        Self { state, rest: Vec::new(), len: 0 }
    }
}

/// The first 32 bits behind the point of the roots of the first primes: `k`-th root of the `n`-th prime.
const fn cpp_primes() -> [u32; 64] {
    let (mut out, mut n, mut p) = ([0u32; 64], 0, 2u128);
    while n < 64 {
        let (mut d, mut prime) = (2, true);
        while d * d <= p {
            if p % d == 0 {
                prime = false;
            }
            d += 1;
        }
        if prime {
            // The largest `r` with `r³ <= p * 2^96` has 32 bits behind the point.
            let (mut low, mut high) = (0u128, 1u128 << 36);
            while high - low > 1 {
                let r = (low + high) / 2;
                if r * r * r <= p << 96 { low = r; } else { high = r; }
            }
            out[n] = low as u32;
            n += 1;
        }
        p += 1;
    }
    out
}

static CPP_SHA256: [u32; 64] = cpp_primes();

impl<const N: u8> CppDigest<N> {
    pub const SIZE: usize = match N { 1 => 20, 2 => 32, _ => 16 };

    fn block(&mut self, b: &[u8]) {
        let word = |i: usize| { let w = [b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]; if N == 5 { u32::from_le_bytes(w) } else { u32::from_be_bytes(w) } };
        let old = self.state;
        let mut s = old;
        match N {
            2 => {
                let mut w = [0u32; 64];
                for i in 0..64 {
                    w[i] = if i < 16 { word(i) } else {
                        let (x, y) = (w[i - 15], w[i - 2]);
                        w[i - 16].wrapping_add(x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3)).wrapping_add(w[i - 7]).wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10))
                    };
                    let [a, b, c, d, e, f, g, h] = s;
                    let one = h.wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25)).wrapping_add((e & f) ^ (!e & g)).wrapping_add(CPP_SHA256[i]).wrapping_add(w[i]);
                    let two = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add((a & b) ^ (a & c) ^ (b & c));
                    s = [one.wrapping_add(two), a, b, c, d.wrapping_add(one), e, f, g];
                }
            }
            1 => {
                let mut w = [0u32; 80];
                for i in 0..80 {
                    w[i] = if i < 16 { word(i) } else { (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1) };
                    let [a, b, c, d, e, ..] = s;
                    let (f, k) = match i / 20 { 0 => ((b & c) | (!b & d), 0x5a82_7999), 1 => (b ^ c ^ d, 0x6ed9_eba1), 2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc), _ => (b ^ c ^ d, 0xca62_c1d6u32) };
                    let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(w[i]);
                    s = [t, a, b.rotate_left(30), c, d, 0, 0, 0];
                }
            }
            _ => {
                for i in 0..64usize {
                    let [a, b, c, d, ..] = s;
                    let (f, g) = match i / 16 { 0 => ((b & c) | (!b & d), i), 1 => ((d & b) | (!d & c), (5 * i + 1) % 16), 2 => (b ^ c ^ d, (3 * i + 5) % 16), _ => (c ^ (b | !d), (7 * i) % 16) };
                    let k = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
                    let by = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21u32]][i / 16][i % 4];
                    let t = a.wrapping_add(f).wrapping_add(k).wrapping_add(word(g)).rotate_left(by);
                    s = [d, b.wrapping_add(t), b, c, 0, 0, 0, 0];
                }
            }
        }
        for i in 0..if N == 2 { 8 } else if N == 1 { 5 } else { 4 } {
            self.state[i] = old[i].wrapping_add(s[i]);
        }
    }

    pub fn feed(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.rest.is_empty() {
            let n = data.len().min(64 - self.rest.len());
            self.rest.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.rest.len() < 64 {
                return;
            }
            let full = std::mem::take(&mut self.rest);
            self.block(&full);
        }
        let mut blocks = data.chunks_exact(64);
        for b in &mut blocks {
            self.block(b);
        }
        self.rest.extend_from_slice(blocks.remainder());
    }

    /// The digest. After that a new one begins.
    pub fn done(&mut self) -> Vec<u8> {
        let bits = self.len * 8;
        self.feed(&[0x80]);
        while self.rest.len() != 56 {
            self.feed(&[0]);
        }
        self.feed(&if N == 5 { bits.to_le_bytes() } else { bits.to_be_bytes() });
        let out = self.state.iter().flat_map(|w| if N == 5 { w.to_le_bytes() } else { w.to_be_bytes() }).take(Self::SIZE).collect();
        *self = Self::default();
        out
    }
}

const fn cpp_double(x: u8) -> u8 {
    (x << 1) ^ (if x & 0x80 != 0 { 0x1b } else { 0 })
}

/// How AES swaps bytes, and the way back.
static CPP_BOX: ([u8; 256], [u8; 256]) = {
    let (mut to, mut back) = ([0u8; 256], [0u8; 256]);
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p = p ^ cpp_double(p);
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 9;
        }
        to[p as usize] = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        if p == 1 {
            break;
        }
    }
    to[0] = 0x63;
    let mut i = 0;
    while i < 256 {
        back[to[i] as usize] = i as u8;
        i += 1;
    }
    (to, back)
};

/// The keys of AES, one for every round.
#[derive(Clone, Default)]
pub struct CppAes(Vec<[u8; 16]>);

impl CppAes {
    pub fn new(key: &[u8]) -> Self {
        let n = key.len() / 4;
        assert!(matches!(key.len(), 16 | 24 | 32), "a key of {} bytes", key.len());
        let mut w: Vec<[u8; 4]> = key.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
        let mut by = 1u8;
        for i in n..4 * (n + 7) {
            let mut t = w[i - 1];
            if i % n == 0 {
                t = [t[1], t[2], t[3], t[0]].map(|b| CPP_BOX.0[b as usize]);
                t[0] ^= by;
                by = cpp_double(by);
            } else if n == 8 && i % 8 == 4 {
                t = t.map(|b| CPP_BOX.0[b as usize]);
            }
            for (a, b) in t.iter_mut().zip(w[i - n]) {
                *a ^= b;
            }
            w.push(t);
        }
        Self(w.chunks_exact(4).map(|c| std::array::from_fn(|i| c[i / 4][i % 4])).collect())
    }

    fn key(&self, s: &mut [u8; 16], round: usize) {
        for (a, b) in s.iter_mut().zip(self.0[round]) {
            *a ^= b;
        }
    }

    pub fn lock(&self, mut s: [u8; 16]) -> [u8; 16] {
        self.key(&mut s, 0);
        for round in 1..self.0.len() {
            s = std::array::from_fn(|i| CPP_BOX.0[s[(i + 4 * (i % 4)) % 16] as usize]);
            if round + 1 < self.0.len() {
                for c in s.chunks_exact_mut(4) {
                    let (a, all) = (c[0], c[0] ^ c[1] ^ c[2] ^ c[3]);
                    let next = [c[1], c[2], c[3], a];
                    for i in 0..4 {
                        c[i] ^= all ^ cpp_double(c[i] ^ next[i]);
                    }
                }
            }
            self.key(&mut s, round);
        }
        s
    }

    pub fn open(&self, mut s: [u8; 16]) -> [u8; 16] {
        for round in (1..self.0.len()).rev() {
            self.key(&mut s, round);
            if round + 1 < self.0.len() {
                for c in s.chunks_exact_mut(4) {
                    let (u, v) = (cpp_double(cpp_double(c[0] ^ c[2])), cpp_double(cpp_double(c[1] ^ c[3])));
                    for i in 0..4 {
                        c[i] ^= if i % 2 == 0 { u } else { v };
                    }
                    let (a, all) = (c[0], c[0] ^ c[1] ^ c[2] ^ c[3]);
                    let next = [c[1], c[2], c[3], a];
                    for i in 0..4 {
                        c[i] ^= all ^ cpp_double(c[i] ^ next[i]);
                    }
                }
            }
            s = std::array::from_fn(|i| CPP_BOX.1[s[(i + 16 - 4 * (i % 4)) % 16] as usize]);
        }
        self.key(&mut s, 0);
        s
    }
}

/// AES over more than one block. `MODE`: 0 counts (both ways are the same), 1 locks and 2 opens a chain.
#[derive(Clone, Default)]
pub struct CppCipher<const MODE: u8> {
    aes: CppAes,
    start: [u8; 16],
    now: [u8; 16],
    /// How far the program is in what the counter gives.
    at: u64,
}

impl<const MODE: u8> CppCipher<MODE> {
    pub fn set(&mut self, key: &[u8], iv: &[u8]) {
        self.aes = CppAes::new(key);
        self.again(iv);
    }

    pub fn again(&mut self, iv: &[u8]) {
        self.start = std::array::from_fn(|i| iv.get(i).copied().unwrap_or(0));
        (self.now, self.at) = (self.start, 0);
    }

    pub fn seek(&mut self, to: u64) {
        assert!(MODE == 0, "only a counter can be moved");
        self.at = to;
    }

    /// `to` and `from` can be the same place.
    ///
    /// # Safety
    /// Both have to have `len` bytes.
    pub unsafe fn run(&mut self, to: *mut u8, from: *const u8, len: usize) {
        if MODE == 0 {
            let (first, mut pad) = (u128::from_be_bytes(self.start), [0u8; 16]);
            for i in 0..len {
                let part = (self.at % 16) as usize;
                if part == 0 || i == 0 {
                    pad = self.aes.lock(first.wrapping_add(u128::from(self.at / 16)).to_be_bytes());
                }
                unsafe { *to.add(i) = *from.add(i) ^ pad[part] };
                self.at += 1;
            }
            return;
        }
        assert!(len % 16 == 0, "a chain of blocks with {len} bytes");
        for i in (0..len).step_by(16) {
            let mut block = unsafe { from.add(i).cast::<[u8; 16]>().read() };
            if MODE == 1 {
                for (a, b) in block.iter_mut().zip(self.now) {
                    *a ^= b;
                }
                block = self.aes.lock(block);
                self.now = block;
            } else {
                let next = block;
                block = self.aes.open(block);
                for (a, b) in block.iter_mut().zip(self.now) {
                    *a ^= b;
                }
                self.now = next;
            }
            unsafe { to.add(i).cast::<[u8; 16]>().write(block) };
        }
    }
}

/// HMAC with a digest.
#[derive(Clone, Default)]
pub struct CppHmac<const N: u8> {
    key: Vec<u8>,
    inside: CppDigest<N>,
    begun: bool,
}

impl<const N: u8> CppHmac<N> {
    pub const SIZE: usize = CppDigest::<N>::SIZE;

    pub fn set(&mut self, key: &[u8]) {
        self.key = if key.len() > 64 { let mut d = CppDigest::<N>::default(); d.feed(key); d.done() } else { key.to_vec() };
        self.key.resize(64, 0);
        (self.inside, self.begun) = (CppDigest::default(), false);
    }

    fn pad(&self, by: u8) -> Vec<u8> {
        (0..64).map(|i| self.key.get(i).copied().unwrap_or(0) ^ by).collect()
    }

    pub fn feed(&mut self, data: &[u8]) {
        if !self.begun {
            self.inside = CppDigest::default();
            let pad = self.pad(0x36);
            self.inside.feed(&pad);
            self.begun = true;
        }
        self.inside.feed(data);
    }

    pub fn done(&mut self) -> Vec<u8> {
        self.feed(&[]);
        self.begun = false;
        let inside = self.inside.done();
        let mut out = CppDigest::<N>::default();
        out.feed(&self.pad(0x5c));
        out.feed(&inside);
        out.done()
    }
}

/// CMAC with AES.
#[derive(Clone, Default)]
pub struct CppCmac {
    aes: CppAes,
    now: [u8; 16],
    rest: Vec<u8>,
}

impl CppCmac {
    pub const SIZE: usize = 16;

    pub fn set(&mut self, key: &[u8]) {
        *self = Self { aes: CppAes::new(key), ..Self::default() };
    }

    fn step(&mut self, block: &[u8]) {
        self.now = self.aes.lock(std::array::from_fn(|i| self.now[i] ^ block[i]));
    }

    pub fn feed(&mut self, data: &[u8]) {
        self.rest.extend_from_slice(data);
        // The last block is a special one, so it waits.
        let ready = self.rest.len().saturating_sub(1) / 16 * 16;
        let blocks: Vec<u8> = self.rest.drain(..ready).collect();
        for b in blocks.chunks_exact(16) {
            self.step(b);
        }
    }

    pub fn done(&mut self) -> Vec<u8> {
        let twice = |b: [u8; 16]| { let n = u128::from_be_bytes(b); ((n << 1) ^ if n >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes() };
        let mut by = twice(self.aes.lock([0; 16]));
        let mut last = std::mem::take(&mut self.rest);
        if last.len() < 16 {
            by = twice(by);
            last.push(0x80);
            last.resize(16, 0);
        }
        let last: Vec<u8> = last.iter().zip(by).map(|(a, b)| a ^ b).collect();
        self.step(&last);
        std::mem::take(&mut self.now).to_vec()
    }
}

/// The bytes that C++ gives as a place and a length.
///
/// # Safety
/// There have to be `len` bytes at `at`.
pub unsafe fn cpp_bytes<'a>(at: *const u8, len: usize) -> &'a [u8] {
    if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(at, len) } }
}

/// Puts the first bytes of a digest to `to`.
///
/// # Safety
/// There has to be room for `len` bytes.
pub unsafe fn cpp_digest_to(to: *mut u8, digest: &[u8], len: usize) {
    unsafe { std::ptr::copy_nonoverlapping(digest.as_ptr(), to, len.min(digest.len())) };
}

/// Bytes that nobody can guess.
#[derive(Clone, Default)]
pub struct CppSecret;

impl CppSecret {
    pub fn fill(&self, to: &mut [u8]) {
        for part in to.chunks_mut(32) {
            let mut d = CppDigest::<2>::default();
            for _ in 0..4 {
                // Every state of a hash map begins with other keys, that come from the system.
                let seed = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), std::time::Instant::now());
                d.feed(&seed.to_ne_bytes());
            }
            let bytes = d.done();
            part.copy_from_slice(&bytes[..part.len()]);
        }
    }
}
