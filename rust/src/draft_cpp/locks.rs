
// What programs use of Crypto++ beyond digests and AES: large numbers, RSA, a curve, CCM, and what data runs through.

fn cpp_crypto_error(kind: &'static [&'static str], what: &str) -> ! {
    CppThrown::text(kind, what)
}

const CPP_CRYPTO: &[&str] = &["CryptoPP::Exception", "std::exception"];
const CPP_CRYPTO_ARGUMENT: &[&str] = &["CryptoPP::InvalidArgument", "CryptoPP::Exception", "std::exception"];

/// `CryptoPP::Integer` as far as it is not below zero: the lowest part is the first one, and the last one is not 0.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct CppBig(Vec<u64>);

impl PartialOrd for CppBig {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) }
}

impl Ord for CppBig {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.len().cmp(&other.0.len()).then_with(|| self.0.iter().rev().cmp(other.0.iter().rev()))
    }
}

impl From<u64> for CppBig {
    fn from(n: u64) -> Self { Self(vec![n]).short() }
}

impl CppBig {
    fn short(mut self) -> Self {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
        self
    }

    /// From bytes with the highest one first.
    pub fn read(all: &[u8]) -> Self {
        Self(all.rchunks(8).map(|c| c.iter().fold(0, |n, b| n << 8 | u64::from(*b))).collect()).short()
    }

    /// `order` is that of Crypto++: 0 has the lowest byte first.
    pub fn read_as(all: &[u8], order: i32) -> Self {
        if order == 0 { Self::read(&all.iter().rev().copied().collect::<Vec<_>>()) } else { Self::read(all) }
    }

    /// The lowest bytes, the highest one of them first.
    pub fn write(&self, to: &mut [u8]) {
        for (i, b) in to.iter_mut().rev().enumerate() {
            *b = (self.0.get(i / 8).copied().unwrap_or(0) >> (i % 8 * 8)) as u8;
        }
    }

    pub fn bits(&self) -> usize {
        self.0.last().map_or(0, |n| self.0.len() * 64 - n.leading_zeros() as usize)
    }

    pub fn bytes(&self) -> usize { self.bits().div_ceil(8) }

    pub fn zero(&self) -> bool { self.0.is_empty() }

    fn bit(&self, i: usize) -> bool { self.0.get(i / 64).is_some_and(|n| n >> (i % 64) & 1 == 1) }

    pub fn odd(&self) -> bool { self.bit(0) }

    pub fn plus(&self, other: &Self) -> Self {
        let mut over = 0u128;
        let mut out: Vec<u64> = (0..self.0.len().max(other.0.len())).map(|i| {
            over += u128::from(self.0.get(i).copied().unwrap_or(0)) + u128::from(other.0.get(i).copied().unwrap_or(0));
            let n = over as u64;
            over >>= 64;
            n
        }).collect();
        out.push(over as u64);
        Self(out).short()
    }

    /// `other` is not larger.
    pub fn minus(&self, other: &Self) -> Self {
        let mut out = self.clone();
        out.take(&other.0);
        out.short()
    }

    fn take(&mut self, other: &[u64]) {
        let mut less = false;
        for (i, n) in self.0.iter_mut().enumerate() {
            let (a, x) = n.overflowing_sub(other.get(i).copied().unwrap_or(0));
            let (b, y) = a.overflowing_sub(u64::from(less));
            (*n, less) = (b, x || y);
        }
        assert!(!less, "a number below zero");
    }

    pub fn times(&self, other: &Self) -> Self {
        let mut out = vec![0u64; self.0.len() + other.0.len()];
        for (i, a) in self.0.iter().enumerate() {
            let mut over = 0u128;
            for (j, b) in other.0.iter().enumerate() {
                over += u128::from(*a) * u128::from(*b) + u128::from(out[i + j]);
                out[i + j] = over as u64;
                over >>= 64;
            }
            out[i + other.0.len()] = over as u64;
        }
        Self(out).short()
    }

    pub fn less_bits(&self, by: usize) -> Self {
        let (far, by) = (by / 64, by % 64);
        let all = self.0.get(far..).unwrap_or(&[]);
        Self(all.iter().enumerate().map(|(i, n)| if by == 0 { *n } else { n >> by | all.get(i + 1).copied().unwrap_or(0) << (64 - by) }).collect()).short()
    }

    /// What is left after a division.
    pub fn rest(&self, by: &Self) -> Self {
        if by.zero() {
            cpp_crypto_error(&["CryptoPP::Integer::DivideByZero", "CryptoPP::Exception", "std::exception"], "Integer: division by zero");
        }
        if self < by {
            return self.clone();
        }
        let mut now = Self(vec![0; by.0.len() + 1]);
        for i in (0..self.bits()).rev() {
            let mut low = u64::from(self.bit(i));
            for n in &mut now.0 {
                (*n, low) = (*n << 1 | low, *n >> 63);
            }
            let more = now.0[by.0.len()] > 0 || now.0[..by.0.len()].iter().rev().cmp(by.0.iter().rev()).is_ge();
            if more {
                now.take(&by.0);
            }
        }
        now.short()
    }

    /// `self ^ to % by`
    pub fn power(&self, to: &Self, by: &Self) -> Self {
        let mut out = Self::from(1).rest(by);
        if !by.odd() {
            let mut now = self.rest(by);
            for i in 0..to.bits() {
                if to.bit(i) {
                    out = out.times(&now).rest(by);
                }
                now = now.times(&now).rest(by);
            }
            return out;
        }
        // Montgomery: every number stands there times 2^(64 n).
        let n = by.0.len();
        let mut turn = by.0[0];
        for _ in 0..5 {
            turn = turn.wrapping_mul(2u64.wrapping_sub(by.0[0].wrapping_mul(turn)));
        }
        let turn = turn.wrapping_neg();
        let mul = |a: &[u64], b: &[u64]| -> Vec<u64> {
            let mut t = vec![0u64; n + 2];
            for x in a {
                let mut over = 0u128;
                for j in 0..n {
                    over += u128::from(*x) * u128::from(b[j]) + u128::from(t[j]);
                    t[j] = over as u64;
                    over >>= 64;
                }
                over += u128::from(t[n]);
                (t[n], t[n + 1]) = (over as u64, (over >> 64) as u64);
                let m = t[0].wrapping_mul(turn);
                let mut over = (u128::from(m) * u128::from(by.0[0]) + u128::from(t[0])) >> 64;
                for j in 1..n {
                    over += u128::from(m) * u128::from(by.0[j]) + u128::from(t[j]);
                    t[j - 1] = over as u64;
                    over >>= 64;
                }
                over += u128::from(t[n]);
                t[n - 1] = over as u64;
                t[n] = t[n + 1] + (over >> 64) as u64;
            }
            t.truncate(n + 1);
            let mut t = Self(t);
            if t.0[n] > 0 || t.0[..n].iter().rev().cmp(by.0.iter().rev()).is_ge() {
                t.take(&by.0);
            }
            t.0.truncate(n);
            t.0
        };
        let large = |of: &Self| {
            let mut all = vec![0; n];
            all.extend(&of.0);
            let mut out = Self(all).short().rest(by).0;
            out.resize(n, 0);
            out
        };
        let (now, mut all) = (large(&self.rest(by)), large(&out));
        for i in (0..to.bits()).rev() {
            all = mul(&all, &all);
            if to.bit(i) {
                all = mul(&all, &now);
            }
        }
        let mut one = vec![0; n];
        one[0] = 1;
        Self(mul(&all, &one)).short()
    }

    /// `1 / self % by` for a prime `by`.
    fn turned(&self, by: &Self) -> Self { self.power(&by.minus(&Self::from(2)), by) }

    /// Any number from 1 up to the one before `end`.
    fn any_below(end: &Self) -> Self {
        let mut raw = vec![0u8; end.bytes()];
        loop {
            CppSecret.fill(&mut raw);
            raw[0] &= 0xff >> ((8 - end.bits() % 8) % 8);
            let n = Self::read(&raw);
            if !n.zero() && n < *end {
                return n;
            }
        }
    }
}

/// RSA with PKCS #1 v1.5 and SHA-256: a key, and what signs or checks with it.
#[derive(Clone, Default)]
pub struct CppRsa {
    n: CppBig,
    e: CppBig,
    d: CppBig,
}

impl CppRsa {
    pub fn set(&mut self, n: &CppBig, e: &CppBig) {
        *self = Self { n: n.clone(), e: e.clone(), d: CppBig::default() };
    }

    pub fn set_all(&mut self, n: &CppBig, e: &CppBig, d: &CppBig) {
        if !(n.odd() && e.odd() && d.odd()) {
            cpp_crypto_error(CPP_CRYPTO_ARGUMENT, "InvertibleRSAFunction: input is not a valid RSA private key");
        }
        *self = Self { n: n.clone(), e: e.clone(), d: d.clone() };
    }

    /// How long a signature is.
    pub fn size(&self) -> usize {
        if self.n.zero() { 0 } else { self.n.minus(&CppBig::from(1)).bytes() }
    }

    /// The digest as it gets signed.
    fn padded(&self, message: &[u8]) -> Vec<u8> {
        let bits = self.n.bits().saturating_sub(1);
        const SAYS: [u8; 19] = [0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20];
        if bits < 8 * (32 + SAYS.len() + 10) {
            cpp_crypto_error(&["CryptoPP::PK_SignatureScheme::KeyTooShort", "CryptoPP::InvalidDataFormat", "CryptoPP::Exception", "std::exception"], "PK_Signer: key too short for this signature scheme");
        }
        let mut digest = CppDigest::<2>::default();
        digest.feed(message);
        let mut out = vec![1];
        out.resize(bits / 8 - 32 - SAYS.len() - 1, 0xff);
        out.push(0);
        out.extend(SAYS);
        out.extend(digest.done());
        out
    }

    fn sound(&self) {
        let one = CppBig::from(1);
        if !(self.n > one && self.n.odd() && self.e > one && self.e.odd() && self.e < self.n) {
            cpp_crypto_error(&["CryptoPP::CryptoMaterial::InvalidMaterial", "CryptoPP::InvalidDataFormat", "CryptoPP::Exception", "std::exception"], "CryptoMaterial: this object contains invalid values");
        }
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        let what = CppBig::read(&self.padded(message));
        self.sound();
        let done = what.power(&self.d, &self.n);
        if done.power(&self.e, &self.n) != what {
            cpp_crypto_error(CPP_CRYPTO, "InvertibleRSAFunction: computational error during private key operation");
        }
        let mut out = vec![0; self.size()];
        done.write(&mut out);
        out
    }

    pub fn check(&self, message: &[u8], signature: &[u8]) -> bool {
        let what = CppBig::read(&self.padded(message));
        self.sound();
        CppBig::read(signature).power(&self.e, &self.n) == what
    }
}

/// A polynomial over two elements: `CryptoPP::PolynomialMod2`, up to 233 of them.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CppPoly([u64; 4]);

impl CppPoly {
    pub fn read(all: &[u8]) -> Self {
        let n = CppBig::read(all);
        assert!(n.0.len() <= 4, "a polynomial of {} bits", n.bits());
        Self(std::array::from_fn(|i| n.0.get(i).copied().unwrap_or(0)))
    }

    pub fn write(&self, to: &mut [u8]) { CppBig(self.0.to_vec()).write(to); }

    fn number(&self) -> CppBig { CppBig(self.0.to_vec()).short() }

    fn plus(self, other: Self) -> Self { Self(std::array::from_fn(|i| self.0[i] ^ other.0[i])) }

    /// Both are parts of the field, and so is this.
    fn times(self, other: Self) -> Self {
        let mut rows = [[0u64; 4]; 16];
        for i in 1..16usize {
            let (half, one) = (rows[i / 2], i % 2 == 1);
            rows[i] = std::array::from_fn(|j| half[j] << 1 | if j > 0 { half[j - 1] >> 63 } else { 0 });
            if one {
                rows[i] = std::array::from_fn(|j| rows[i][j] ^ other.0[j]);
            }
        }
        let mut all = [0u64; 8];
        for part in (0..16).rev() {
            for (i, a) in self.0.iter().enumerate() {
                for (to, n) in all[i..].iter_mut().zip(rows[(a >> (4 * part) & 15) as usize]) {
                    *to ^= n;
                }
            }
            for j in (0..8).rev().filter(|_| part > 0) {
                all[j] = all[j] << 4 | if j > 0 { all[j - 1] >> 60 } else { 0 };
            }
        }
        Self::folded(all)
    }

    /// x^233 is x^74 + 1.
    fn folded(mut all: [u64; 8]) -> Self {
        for i in (4..8).rev() {
            let t = all[i];
            all[i - 4] ^= t << 23;
            all[i - 3] ^= t >> 41 ^ t << 33;
            all[i - 2] ^= t >> 31;
        }
        let t = all[3] >> 41;
        Self([all[0] ^ t, all[1] ^ t << 10, all[2], all[3] ^ t << 41])
    }

    /// `self * self`: a 0 comes between any two bits.
    fn square(self) -> Self {
        let wide = |n: u64| [(16, 0x0000_ffff_0000_ffff), (8, 0x00ff_00ff_00ff_00ff), (4, 0x0f0f_0f0f_0f0f_0f0f), (2, 0x3333_3333_3333_3333), (1, 0x5555_5555_5555_5555u64)].iter().fold(n & 0xffff_ffff, |n, (by, on)| (n | n << by) & on);
        Self::folded(std::array::from_fn(|i| wide(self.0[i / 2] >> (i % 2 * 32))))
    }

    /// `1 / self`, which is `self ^ (2^233 - 2)`.
    fn turned(self) -> Self {
        // `out` is `self ^ (2^n - 1)`.
        let (mut out, mut n) = (self, 1);
        for bit in (0..7).rev() {
            out = (0..n).fold(out, |o, _| o.square()).times(out);
            n *= 2;
            if 232 >> bit & 1 == 1 {
                out = out.square().times(self);
                n += 1;
            }
        }
        out.square()
    }
}

/// `CryptoPP::EC2NPoint`. The one that is nowhere has `identity`.
#[derive(Clone, Copy, Debug)]
pub struct CppPoint {
    pub identity: bool,
    pub x: CppPoly,
    pub y: CppPoly,
}

impl Default for CppPoint {
    fn default() -> Self { Self { identity: true, x: CppPoly::default(), y: CppPoly::default() } }
}

impl PartialEq for CppPoint {
    fn eq(&self, other: &Self) -> bool { self.identity == other.identity && (self.identity || (self.x, self.y) == (other.x, other.y)) }
}

/// The curve sect233r1, the only one here: y² + xy = x³ + x² + b.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CppCurve;

impl CppCurve {
    const B: CppPoly = CppPoly([0x81fe115f7d8f90ad, 0x213b333b20e9ce42, 0x332c7f8c0923bb58, 0x00000066647ede6c]);
    const START: CppPoint = CppPoint {
        identity: false,
        x: CppPoly([0xf8f8eb7371fd558b, 0x5fef65bc391f8b36, 0x8313bb2139f1bb75, 0x000000fac9dfcbac]),
        y: CppPoly([0x36716f7e01f81052, 0xbf8a0beff867a7ca, 0x03350678e58528be, 0x000001006a08a419]),
    };
    /// Bytes of a part of a point, and of a number.
    pub const SIZE: usize = 30;

    pub fn order(&self) -> &'static CppBig {
        static ORDER: std::sync::LazyLock<CppBig> = std::sync::LazyLock::new(|| CppBig(vec![0x22031d2603cfe0d7, 0x0013e974e72f8a69, 0x0000000000000000, 0x0000010000000000]));
        &ORDER
    }

    pub fn has(&self, p: &CppPoint) -> bool {
        let small = |v: CppPoly| v.0[3] >> 41 == 0;
        let square = p.x.square();
        p.identity || small(p.x) && small(p.y) && p.y.square().plus(p.x.times(p.y)) == square.times(p.x).plus(square).plus(Self::B)
    }

    pub fn sum(&self, a: &CppPoint, b: &CppPoint) -> CppPoint {
        if a.identity || b.identity {
            return if a.identity { *b } else { *a };
        }
        let one = CppPoly([1, 0, 0, 0]);
        let (x, y);
        if a.x == b.x {
            if a.y != b.y || a.x == CppPoly::default() {
                return CppPoint::default();
            }
            let s = a.x.plus(a.y.times(a.x.turned()));
            x = s.square().plus(s).plus(one);
            y = a.x.square().plus(s.plus(one).times(x));
        } else {
            let s = a.y.plus(b.y).times(a.x.plus(b.x).turned());
            x = s.square().plus(s).plus(a.x).plus(b.x).plus(one);
            y = s.times(a.x.plus(x)).plus(x).plus(a.y);
        }
        CppPoint { identity: false, x, y }
    }

    pub fn many(&self, p: &CppPoint, n: &CppBig) -> CppPoint {
        let mut out = CppPoint::default();
        for i in (0..n.bits()).rev() {
            out = self.sum(&out, &out);
            if n.bit(i) {
                out = self.sum(&out, p);
            }
        }
        out
    }

    /// A point as bytes: both parts, or without `whole` only the first.
    pub fn encoded(&self, p: &CppPoint, whole: bool) -> Vec<u8> {
        let mut out = vec![0; if whole { 1 + 2 * Self::SIZE } else { Self::SIZE }];
        if whole {
            // The one that is nowhere is all 0.
            if !p.identity {
                out[0] = 4;
                p.x.write(&mut out[1..=Self::SIZE]);
                p.y.write(&mut out[1 + Self::SIZE..]);
            }
        } else {
            p.x.write(&mut out);
        }
        out
    }

    /// What two that only know the other's open key have in common. None when that key is no good.
    pub fn agree(&self, secret: &[u8], other: &[u8]) -> Option<Vec<u8>> {
        let p = CppPoint { identity: false, x: CppPoly::read(other.get(1..=Self::SIZE)?), y: CppPoly::read(other.get(1 + Self::SIZE..1 + 2 * Self::SIZE)?) };
        if other[0] != 4 || !self.has(&p) || !self.many(&p, self.order()).identity {
            return None;
        }
        let at = self.many(&p, &CppBig::read(secret));
        (!at.identity).then(|| self.encoded(&at, false))
    }
}

/// The secret key of a curve, which signs with SHA-256.
#[derive(Clone, Default)]
pub struct CppCurveKey {
    pub x: CppBig,
}

/// The open key of a curve, which checks such signatures.
#[derive(Clone, Default)]
pub struct CppCurveOpen {
    pub at: CppPoint,
}

fn cpp_curve_digest(message: &[u8]) -> CppBig {
    let mut digest = CppDigest::<2>::default();
    digest.feed(message);
    CppBig::read(&digest.done()).less_bits(256 - 233)
}

impl CppCurveKey {
    pub fn any(&mut self) { self.x = CppBig::any_below(CppCurve.order()); }

    pub fn sound(&self) -> bool { !self.x.zero() && self.x < *CppCurve.order() }

    pub fn open(&self) -> CppCurveOpen { CppCurveOpen { at: CppCurve.many(&CppCurve::START, &self.x) } }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        if !self.sound() {
            cpp_crypto_error(&["CryptoPP::CryptoMaterial::InvalidMaterial", "CryptoPP::InvalidDataFormat", "CryptoPP::Exception", "std::exception"], "CryptoMaterial: this object contains invalid values");
        }
        let (q, e) = (CppCurve.order(), cpp_curve_digest(message));
        loop {
            let k = CppBig::any_below(q);
            let r = CppCurve.many(&CppCurve::START, &k).x.number().rest(q);
            let s = k.turned(q).times(&self.x.times(&r).plus(&e)).rest(q);
            if !r.zero() && !s.zero() {
                let mut out = vec![0; 2 * CppCurve::SIZE];
                r.write(&mut out[..CppCurve::SIZE]);
                s.write(&mut out[CppCurve::SIZE..]);
                return out;
            }
        }
    }
}

impl CppCurveOpen {
    pub fn check(&self, message: &[u8], signature: &[u8]) -> bool {
        if signature.len() < 2 * CppCurve::SIZE {
            cpp_crypto_error(&["CryptoPP::InvalidDataFormat", "CryptoPP::Exception", "std::exception"], "DL_VerifierBase: signature length is not valid.");
        }
        if self.at.identity || !CppCurve.has(&self.at) {
            cpp_crypto_error(&["CryptoPP::CryptoMaterial::InvalidMaterial", "CryptoPP::InvalidDataFormat", "CryptoPP::Exception", "std::exception"], "CryptoMaterial: this object contains invalid values");
        }
        let q = CppCurve.order();
        let (r, s) = (CppBig::read(&signature[..CppCurve::SIZE]), CppBig::read(&signature[CppCurve::SIZE..2 * CppCurve::SIZE]));
        if r.zero() || s.zero() || r >= *q || s >= *q {
            return false;
        }
        let w = s.turned(q);
        let p = CppCurve.sum(&CppCurve.many(&CppCurve::START, &cpp_curve_digest(message).times(&w).rest(q)), &CppCurve.many(&self.at, &r.times(&w).rest(q)));
        !p.identity && p.x.number().rest(q) == r
    }
}

/// AES with CCM. `TAG` is the length of the code. All of them lie the same way in memory, so a place says enough.
#[repr(C)]
#[derive(Clone)]
#[allow(non_snake_case)]
pub struct CppCcm<const TAG: usize> {
    tag: usize,
    key: CppAes,
    /// The first block that counts: how long the length is, and the nonce.
    first: [u8; 16],
    now: [u8; 16],
    rest: Vec<u8>,
    count: CppCipher<0>,
    /// 0 nothing, 1 the beginning is set, 2 in the message.
    state: u8,
    header: u64,
    seen: [u64; 2],
    pub m_messageLength: u64,
}

impl<const TAG: usize> Default for CppCcm<TAG> {
    fn default() -> Self {
        Self { tag: TAG, key: CppAes::default(), first: [0; 16], now: [0; 16], rest: vec![], count: CppCipher::default(), state: 0, header: 0, seen: [0; 2], m_messageLength: 0 }
    }
}

impl<const TAG: usize> CppCcm<TAG> {
    pub fn set(&mut self, key: &[u8], nonce: &[u8]) {
        if !(7..=13).contains(&nonce.len()) {
            cpp_crypto_error(CPP_CRYPTO_ARGUMENT, &format!("AES/CCM: IV length {} is not a valid length", nonce.len()));
        }
        *self = Self { tag: self.tag, key: CppAes::new(key), state: 1, ..Self::default() };
        self.first[0] = 14 - nonce.len() as u8;
        self.first[1..=nonce.len()].copy_from_slice(nonce);
        self.count.set(key, &self.first);
        self.count.seek(16);
    }

    pub fn lengths(&mut self, header: u64, message: u64) {
        if self.state != 1 {
            cpp_crypto_error(CPP_CRYPTO, "AES/CCM: SpecifyDataLengths was called before or after State_IVSet");
        }
        (self.header, self.m_messageLength) = (header, message);
        let own = 15 - self.first[0] as usize;
        let mut b = [0; 16];
        b[8..].copy_from_slice(&message.to_be_bytes());
        b[..own].copy_from_slice(&self.first[..own]);
        b[0] = 64 * u8::from(header > 0) + 8 * ((self.tag as u8 - 2) / 2) + self.first[0];
        (self.now, self.rest) = (self.key.lock(b), vec![]);
        if header > 0 {
            if header < 0xff00 {
                self.rest.extend((header as u16).to_be_bytes());
            } else if header < 1 << 32 {
                self.rest.extend([0xff, 0xfe]);
                self.rest.extend((header as u32).to_be_bytes());
            } else {
                self.rest.extend([0xff, 0xff]);
                self.rest.extend(header.to_be_bytes());
            }
        }
    }

    fn mix(&mut self, data: &[u8]) {
        self.rest.extend_from_slice(data);
        let all = std::mem::take(&mut self.rest);
        let mut blocks = all.chunks_exact(16);
        for b in &mut blocks {
            self.now = self.key.lock(std::array::from_fn(|i| self.now[i] ^ b[i]));
        }
        self.rest = blocks.remainder().to_vec();
    }

    fn full(&mut self) {
        if !self.rest.is_empty() {
            let more = 16 - self.rest.len();
            self.mix(&[0; 16][..more]);
        }
    }

    /// Bytes that everyone can read, but nobody can change.
    pub fn seen(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        match self.state {
            0 => cpp_crypto_error(CPP_CRYPTO, "AES/CCM: Update was called before setting key and IV"),
            1 => { self.mix(data); self.seen[0] += data.len() as u64; }
            _ => cpp_crypto_error(CPP_CRYPTO_ARGUMENT, "AES/CCM: additional authenticated data (AAD) cannot be input after data to be encrypted or decrypted"),
        }
    }

    fn header_done(&mut self) {
        if self.header != self.seen[0] {
            cpp_crypto_error(CPP_CRYPTO_ARGUMENT, "AES/CCM: header length doesn't match that given in SpecifyDataLengths");
        }
        self.full();
        self.state = 2;
    }

    pub fn run(&mut self, data: &[u8], lock: bool) -> Vec<u8> {
        if self.state == 0 {
            cpp_crypto_error(CPP_CRYPTO, "AES/CCM: ProcessData was called before setting key and IV");
        }
        if self.state == 1 {
            self.header_done();
        }
        self.seen[1] += data.len() as u64;
        let mut out = vec![0; data.len()];
        unsafe { self.count.run(out.as_mut_ptr(), data.as_ptr(), data.len()) };
        self.mix(if lock { data } else { &out });
        out
    }

    pub fn done(&mut self) -> Vec<u8> {
        if self.state == 0 {
            cpp_crypto_error(CPP_CRYPTO, "AES/CCM: TruncatedFinal was called before setting key and IV");
        }
        if self.state == 1 {
            self.header_done();
        }
        if self.m_messageLength != self.seen[1] {
            cpp_crypto_error(CPP_CRYPTO_ARGUMENT, "AES/CCM: message length doesn't match that given in SpecifyDataLengths");
        }
        self.full();
        self.count.seek(0);
        let mut out = vec![0; self.tag];
        unsafe { self.count.run(out.as_mut_ptr(), self.now.as_ptr(), self.tag) };
        self.state = 0;
        out
    }
}

/// `CryptoPP::NameValuePairs`: settings with their names. A place is its address.
#[derive(Clone, Default)]
pub struct CppNames(Vec<(String, u64)>);

impl CppNames {
    /// # Safety
    /// `name` is a text that ends with 0.
    pub unsafe fn with(mut self, name: *const i8, value: u64) -> Self {
        self.0.push((unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_string_lossy().into_owned(), value));
        self
    }

    pub fn get(&self, name: &str) -> Option<u64> { self.0.iter().rev().find(|n| n.0 == name).map(|n| n.1) }
}

#[derive(Clone, Copy, Default)]
enum CppPipeKind {
    /// Keeps all until somebody asks for it.
    #[default]
    Keep,
    Text(*mut String),
    Bytes(*mut Vec<u8>),
    Room(*mut u8, usize),
    /// Bits of a character.
    Letters(u32),
    /// Bits of a character, the characters, the one that fills up, and how long a line is.
    Written(u32, *const u8, Option<u8>, usize),
    Lock(*mut CppCcm<0>),
    Open(*mut CppCcm<0>, bool),
    Other(*mut CppPipe),
}

const CPP_HEX: &[u8; 16] = b"0123456789ABCDEF";
const CPP_64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `CryptoPP::BufferedTransformation`: takes bytes, does something with them and gives them to the next one, which it owns.
pub struct CppPipe {
    kind: CppPipeKind,
    next: *mut CppPipe,
    held: Vec<u8>,
    /// What may still be the code at the end of the message.
    held_back: Vec<u8>,
    bits: (u32, u32),
    count: usize,
    line: usize,
    fine: bool,
}

impl Default for CppPipe {
    fn default() -> Self {
        Self { kind: CppPipeKind::Keep, next: std::ptr::null_mut(), held: vec![], held_back: vec![], bits: (0, 0), count: 0, line: 0, fine: false }
    }
}

impl Clone for CppPipe {
    fn clone(&self) -> Self { panic!("a copy of a CryptoPP::BufferedTransformation") }
}

impl Drop for CppPipe {
    fn drop(&mut self) {
        if !self.next.is_null() {
            drop(unsafe { Box::from_raw(self.next) });
        }
    }
}

impl CppPipe {
    fn of(kind: CppPipeKind, next: *mut CppPipe) -> Self {
        let mut this = Self::default();
        (this.kind, this.next) = (kind, next);
        this
    }

    pub fn text(to: *mut String) -> Self { Self::of(CppPipeKind::Text(to), std::ptr::null_mut()) }

    pub fn bytes(to: *mut Vec<u8>) -> Self { Self::of(CppPipeKind::Bytes(to), std::ptr::null_mut()) }

    pub fn room(to: *mut u8, len: usize) -> Self { Self::of(CppPipeKind::Room(to, len), std::ptr::null_mut()) }

    pub fn other(to: *mut CppPipe) -> Self { Self::of(CppPipeKind::Other(to), std::ptr::null_mut()) }

    /// `bits`: 4 reads and writes base 16, 6 base 64.
    pub fn letters(bits: u32, next: *mut CppPipe) -> Self { Self::of(CppPipeKind::Letters(bits), next) }

    pub fn written(bits: u32, lines: usize, next: *mut CppPipe) -> Self {
        Self::of(if bits == 4 { CppPipeKind::Written(4, CPP_HEX.as_ptr(), None, lines) } else { CppPipeKind::Written(6, CPP_64.as_ptr(), Some(b'='), lines) }, next)
    }

    pub fn lock<const TAG: usize>(by: *mut CppCcm<TAG>, next: *mut CppPipe) -> Self { Self::of(CppPipeKind::Lock(by.cast()), next) }

    pub fn open<const TAG: usize>(by: *mut CppCcm<TAG>, next: *mut CppPipe, flags: u32) -> Self {
        assert!(flags & !16 == 0, "a filter that opens with {flags}");
        Self::of(CppPipeKind::Open(by.cast(), flags & 16 != 0), next)
    }

    /// `StringSource(data, true, next)`: all of it runs through at once.
    ///
    /// # Safety
    /// `next` came from a `Box`, or is null.
    pub unsafe fn source(data: &[u8], all: bool, next: *mut CppPipe) -> Self {
        let mut this = Self::of(CppPipeKind::Keep, next);
        assert!(all, "a source that does not give all at once");
        if next.is_null() { this.held = data.to_vec(); } else { unsafe { (*next).put(data); (*next).end(); } }
        this
    }

    pub fn set(&mut self, by: &CppNames) {
        if let CppPipeKind::Written(6, ..) = self.kind {
            let letters = by.get("EncodingLookupArray").map_or(CPP_64.as_ptr(), |at| std::ptr::with_exposed_provenance(at as usize));
            let lines = if by.get("InsertLineBreaks") == Some(0) { 0 } else { by.get("MaxLineLength").unwrap_or(72) as usize };
            self.kind = CppPipeKind::Written(6, letters, (by.get("Pad") != Some(0)).then(|| by.get("PaddingByte").map_or(b'=', |b| b as u8)), lines);
        }
        (self.bits, self.count, self.line) = ((0, 0), 0, 0);
        self.held.clear();
    }

    /// # Safety
    /// `next` came from a `Box`, or is null.
    pub unsafe fn attach(&mut self, next: *mut CppPipe) {
        if !self.next.is_null() {
            drop(unsafe { Box::from_raw(self.next) });
        }
        self.next = next;
    }

    fn give(&mut self, data: &[u8]) {
        if self.next.is_null() { self.held.extend_from_slice(data); } else { unsafe { (*self.next).put(data) } }
    }

    fn give_end(&mut self) {
        if !self.next.is_null() {
            unsafe { (*self.next).end() };
        }
    }

    pub fn put(&mut self, data: &[u8]) {
        match self.kind {
            CppPipeKind::Keep => self.held.extend_from_slice(data),
            CppPipeKind::Text(to) => unsafe { (*to).as_mut_vec().extend_from_slice(data) },
            CppPipeKind::Bytes(to) => unsafe { (*to).extend_from_slice(data) },
            CppPipeKind::Room(to, len) => {
                let n = data.len().min(len - self.count);
                unsafe { std::ptr::copy(data.as_ptr(), to.add(self.count), n) };
                self.count += n;
            }
            CppPipeKind::Other(to) => unsafe { (*to).put(data) },
            CppPipeKind::Letters(bits) => {
                let mut out = Vec::new();
                for b in data {
                    let value = match b {
                        _ if bits == 4 => (*b as char).to_digit(16),
                        _ => CPP_64.iter().position(|c| c == b).map(|v| v as u32),
                    };
                    let Some(value) = value else { continue };
                    self.bits = (self.bits.0 << bits | value, self.bits.1 + bits);
                    if self.bits.1 >= 8 {
                        self.bits.1 -= 8;
                        out.push((self.bits.0 >> self.bits.1) as u8);
                        self.bits.0 &= (1 << self.bits.1) - 1;
                    }
                }
                self.give(&out);
            }
            CppPipeKind::Written(bits, letters, _, lines) => {
                let mut out = Vec::new();
                for b in data {
                    self.bits = (self.bits.0 << 8 | u32::from(*b), self.bits.1 + 8);
                    while self.bits.1 >= bits {
                        self.bits.1 -= bits;
                        out.push(unsafe { *letters.add((self.bits.0 >> self.bits.1) as usize) });
                        self.bits.0 &= (1 << self.bits.1) - 1;
                        self.count += 1;
                    }
                }
                self.write_lines(&out, lines);
            }
            CppPipeKind::Lock(by) => {
                let out = unsafe { (*by).run(data, true) };
                self.give(&out);
            }
            CppPipeKind::Open(by, _) => {
                // The last bytes are the code.
                self.held_back.extend_from_slice(data);
                let ready = self.held_back.len().saturating_sub(unsafe { (*by).tag });
                if ready > 0 {
                    let part: Vec<u8> = self.held_back.drain(..ready).collect();
                    let out = unsafe { (*by).run(&part, false) };
                    self.give(&out);
                }
            }
        }
    }

    fn write_lines(&mut self, all: &[u8], lines: usize) {
        if lines == 0 {
            return self.give(all);
        }
        let mut out = Vec::new();
        for b in all {
            if self.line == lines {
                out.push(b'\n');
                self.line = 0;
            }
            out.push(*b);
            self.line += 1;
        }
        self.give(&out);
    }

    /// Bytes that only count for the code of the message.
    pub fn put_seen(&mut self, data: &[u8]) {
        match self.kind {
            CppPipeKind::Lock(by) | CppPipeKind::Open(by, _) => unsafe { (*by).seen(data) },
            _ => cpp_crypto_error(CPP_CRYPTO, "BufferedTransformation: this object doesn't support multiple channels"),
        }
    }

    pub fn end(&mut self) {
        match self.kind {
            CppPipeKind::Other(to) => return unsafe { (*to).end() },
            CppPipeKind::Letters(_) => self.bits = (0, 0),
            CppPipeKind::Written(bits, letters, fill, lines) => {
                let mut out = Vec::new();
                if self.bits.1 > 0 {
                    out.push(unsafe { *letters.add((self.bits.0 << (bits - self.bits.1)) as usize) });
                    self.count += 1;
                }
                while let Some(b) = fill && self.count % if bits == 6 { 4 } else { 2 } != 0 {
                    out.push(b);
                    self.count += 1;
                }
                self.write_lines(&out, lines);
                if lines > 0 {
                    self.give(b"\n");
                }
                (self.bits, self.count, self.line) = ((0, 0), 0, 0);
            }
            CppPipeKind::Lock(by) => {
                let out = unsafe { (*by).done() };
                self.give(&out);
            }
            CppPipeKind::Open(by, throws) => {
                let real = unsafe { (*by).done() };
                self.fine = std::mem::take(&mut self.held_back) == real;
                if !self.fine && throws {
                    cpp_crypto_error(&["CryptoPP::HashVerificationFilter::HashVerificationFailed", "CryptoPP::Exception", "std::exception"], "HashVerificationFilter: message hash or MAC not valid");
                }
            }
            _ => {}
        }
        self.give_end();
    }

    /// If the last message was what somebody with the key had sent.
    pub fn fine(&self) -> bool { self.fine }

    pub fn ready(&self) -> usize { self.held.len() }

    pub fn get(&mut self, to: &mut [u8]) -> usize {
        let n = to.len().min(self.held.len());
        for (a, b) in to.iter_mut().zip(self.held.drain(..n)) {
            *a = b;
        }
        n
    }
}
