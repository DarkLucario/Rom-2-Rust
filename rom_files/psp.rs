//! The PSP for ported functions: its memory, and the comparison of a port with the original machine code. Written by the pipeline, do not change it.
//!
//! A port keeps every value at the address where the original has it: `m.u32(0x08b12340)`. Other functions of the game are called with `m.call`.
//! In the comparison the original runs in `Cpu`, the port runs with the same memory and arguments, and both must do the same: the same calls with
//! the same arguments in the same order, the same result, and the same memory at the end. A call gets an invented answer, the same one on both sides.
#![allow(dead_code, clippy::all)]
use std::collections::{BTreeMap, HashMap};

/// The console's main memory, with the program in it.
pub const RAM: u32 = 0x0800_0000;
pub const RAM_SIZE: u32 = 0x0200_0000;
/// Behind it: memory for invented objects, and the stack of a comparison.
pub const ROOM: u32 = 0x0A00_0000;
const ROOM_SIZE: u32 = 0x0020_0000;
/// The stack pointer at the start of a comparison.
pub const STACK: u32 = 0x0A1F_0000;
/// So much of the stack below that belongs to the function itself. Nobody looks at it afterwards.
const OWN: u32 = 0x8_0000;
/// And of so much it is remembered which bytes were written.
const NEAR: u32 = 0x1_0000;
const PAGE: u32 = 0x1000;
/// Where a function goes back to when it is over. No code is there.
const BACK: u32 = 0x0FFF_FFF0;
/// What stands in registers that a call may change, and in arguments that nobody gave.
pub const LEFT: u32 = 0xDEAD_BEE4;

/// What a function gives back: v0, v1 and f0. Which of them mean something depends on the function.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Answer { pub v0: u32, pub v1: u32, pub f0: u32 }

impl Answer {
    pub fn long(self) -> u64 { self.v0 as u64 | (self.v1 as u64) << 32 }
    pub fn float(self) -> f32 { f32::from_bits(self.f0) }
}

/// A call that the function made: where to, and its arguments. a: a0 to a3 and t0 to t3. f: f12 to f19.
/// stack: for each argument that is a place in the function's own stack, the bytes there. None: nobody wrote that byte.
/// v: the registers of the vector processor that the other function reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Call { pub to: u32, pub a: Vec<u32>, pub f: Vec<u32>, pub v: Vec<u32>, pub stack: Vec<Vec<Option<u8>>> }

impl Call {
    /// Whether a port made the same call as the original. The original also keeps other things on its stack, so a byte that only it wrote
    /// counts for the first one alone, and a byte that both wrote always.
    fn same(&self, original: &Call) -> bool {
        self.to == original.to && self.a == original.a && self.f == original.f && self.v == original.v && self.stack.len() == original.stack.len() && self.stack.iter().zip(&original.stack).all(|(p, o)| {
            p.iter().zip(o).enumerate().all(|(i, (p, o))| match (p, o) { (Some(p), Some(o)) => p == o, (None, Some(_)) => i > 0, _ => true })
        })
    }
}

/// All functions of the program, and how many arguments each takes: numbers, and floating point numbers.
pub type Takes = BTreeMap<u32, (u8, u8)>;
/// The registers of the vector processor, as bits, that functions read from their caller, and those that they change.
pub type Vectors = BTreeMap<u32, (u128, u128)>;

pub struct Psp {
    /// Pages that were touched, as they are now. All others are as in `base`.
    pages: HashMap<u32, Box<[u8; PAGE as usize]>>,
    last: (u32, *mut u8),
    base: std::sync::Arc<Base>,
    seed: u64,
    pub sp: u32,
    /// Where the console keeps what belongs to the running thread.
    pub k0: u32,
    pub fcr31: u32,
    /// The registers of the vector processor.
    pub v: Vector,
    pub calls: Vec<Call>,
    written: Vec<bool>,
    /// The next write to this address puts away a register of the caller. It is nothing that the function tells others.
    private: u32,
    /// The first address that is no memory, or does not fit the size.
    pub fault: Option<u32>,
}

/// The memory that all runs begin with.
#[derive(Default)]
pub struct Base {
    pub ram: std::sync::Arc<Vec<u8>>,
    /// From here to there are the variables of the program: a run may find other values in them.
    pub variables: Vec<(u32, u32)>,
    /// Numbers that the code compares with.
    pub numbers: Vec<u32>,
    pub takes: Takes,
    pub vectors: Vectors,
}

/// All that is "not a number" is the same: which of them it is depends on the order that a compiler chose.
fn number_or_not(f: u32) -> u32 { if f32::from_bits(f).is_nan() { 0x7FC0_0000 } else { f } }

fn mix(mut x: u64) -> u64 {
    x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ x >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ x >> 31
}

/// A value that a game could have there: a small number, a pointer to an object, a floating point number. Each seed has a taste of its own.
fn invent(base: &Base, seed: u64, what: u64) -> u32 {
    let r = mix(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ mix(what.wrapping_add(0x1234_5678)));
    let (kind, v) = ((r & 0xFF) as u32, (r >> 16) as u32);
    let taste = mix(seed ^ 0x55AA);
    let pointers = 50 + (taste & 63) as u32;
    let zeros = pointers + 10 + (taste >> 8 & 31) as u32;
    let small = zeros + 45;
    if kind < pointers { ROOM + 0x1000 + (v % 0x1000) * 0x100 }
    else if kind < zeros { 0 }
    else if kind < small { v % if v >> 30 == 0 { 256 } else { 9 } }
    else if kind < small + 30 { [0.0f32, 1.0, -1.0, 0.5, 2.0, 100.0, (v % 2000) as f32 / 16.0 - 60.0, (v % 7) as f32][(v >> 24) as usize & 7].to_bits() }
    else if kind < small + 55 && !base.numbers.is_empty() { base.numbers[v as usize % base.numbers.len()].wrapping_add([0, 0, 1, u32::MAX][(v >> 28) as usize & 3]) }
    else if kind < small + 65 { u32::MAX - v % 4 }
    else { v }
}

impl Psp {
    pub fn new(base: std::sync::Arc<Base>, seed: u64) -> Psp {
        let mut m = Psp { pages: HashMap::new(), last: (u32::MAX, std::ptr::null_mut()), base, seed, sp: STACK, k0: ROOM + 0x100, fcr31: 0, v: Vector::new(), calls: vec![], written: vec![], private: u32::MAX, fault: None };
        m.other_vectors(u128::MAX, 0);
        m
    }

    /// Invented numbers in these registers of the vector processor.
    fn other_vectors(&mut self, which: u128, what: u64) {
        for i in (0..128).filter(|i| which >> i & 1 == 1) { self.v.r[i] = (((mix(self.seed ^ mix(what << 8 | i as u64 | 1 << 63)) % 4001) as f32 - 2000.0) / 16.0).to_bits() }
    }

    fn page(&mut self, at: u32) -> Option<*mut u8> {
        let page = at / PAGE;
        if self.last.0 == page { return Some(self.last.1) }
        let (base, seed, start) = (&self.base, self.seed, page * PAGE);
        if !self.pages.contains_key(&page) {
            let mut new = Box::new([0u8; PAGE as usize]);
            let inside = |w: u32| ((start + w * 4) as u64, w as usize * 4);
            if (ROOM..ROOM + ROOM_SIZE).contains(&start) {
                for w in 0..PAGE / 4 { let (a, i) = inside(w); new[i..i + 4].copy_from_slice(&invent(base, seed, a).to_le_bytes()); }
            } else if start >= RAM && ((start - RAM) as usize) < base.ram.len() {
                let from = (start - RAM) as usize;
                let n = (base.ram.len() - from).min(PAGE as usize);
                new[..n].copy_from_slice(&base.ram[from..from + n]);
                for v in base.variables.iter().filter(|v| seed % 4 != 0 && start < v.1 && start + PAGE > v.0) {
                    for w in 0..PAGE / 4 {
                        let (a, i) = inside(w);
                        if a >= v.0 as u64 && a + 4 <= v.1 as u64 && mix(seed ^ a << 20) % 4 < seed % 4 { new[i..i + 4].copy_from_slice(&invent(base, seed, a).to_le_bytes()); }
                    }
                }
            } else {
                return None;
            }
            self.pages.insert(page, new);
        }
        self.last = (page, self.pages.get_mut(&page).unwrap().as_mut_ptr());
        Some(self.last.1)
    }

    #[inline]
    fn at<const N: usize>(&mut self, address: u32) -> Option<*mut u8> {
        let a = address & 0x3FFF_FFFF; // the same memory without the cache
        let place = if a as usize % N == 0 { self.page(a) } else { None };
        if place.is_none() && self.fault.is_none() { self.fault = Some(address) }
        place.map(|p| unsafe { p.add((a % PAGE) as usize) })
    }

    fn get<const N: usize>(&mut self, a: u32) -> [u8; N] { self.at::<N>(a).map_or([0; N], |p| unsafe { p.cast::<[u8; N]>().read_unaligned() }) }
    fn put<const N: usize>(&mut self, a: u32, v: [u8; N]) {
        if (STACK - NEAR..STACK).contains(&a) {
            self.written.resize(NEAR as usize, false);
            self.written[(a - (STACK - NEAR)) as usize..][..N].fill(a != self.private);
        }
        if let Some(p) = self.at::<N>(a) { unsafe { p.cast::<[u8; N]>().write_unaligned(v) } }
    }

    pub fn u8(&mut self, a: u32) -> u8 { self.get::<1>(a)[0] }
    pub fn u16(&mut self, a: u32) -> u16 { u16::from_le_bytes(self.get(a)) }
    pub fn u32(&mut self, a: u32) -> u32 { u32::from_le_bytes(self.get(a)) }
    pub fn i8(&mut self, a: u32) -> i8 { self.u8(a) as i8 }
    pub fn i16(&mut self, a: u32) -> i16 { self.u16(a) as i16 }
    pub fn i32(&mut self, a: u32) -> i32 { self.u32(a) as i32 }
    pub fn f32(&mut self, a: u32) -> f32 { f32::from_bits(self.u32(a)) }
    /// Writes the lower byte of a number, its lower two, or all four.
    pub fn set8(&mut self, a: u32, v: u32) { self.put(a, [v as u8]) }
    pub fn set16(&mut self, a: u32, v: u32) { self.put(a, (v as u16).to_le_bytes()) }
    pub fn set32(&mut self, a: u32, v: u32) { self.put(a, v.to_le_bytes()) }
    pub fn set_f32(&mut self, a: u32, v: f32) { self.set32(a, v.to_bits()) }

    /// Parts of a word at an odd address: lwl, lwr, swl, swr.
    pub fn load_left(&mut self, a: u32, old: u32) -> u32 { let (w, s) = (self.u32(a & !3), (a & 3) * 8); (old & (0x00FF_FFFF >> s)) | w << (24 - s) }
    pub fn load_right(&mut self, a: u32, old: u32) -> u32 { let (w, s) = (self.u32(a & !3), (a & 3) * 8); if s == 0 { w } else { (old & !(u32::MAX >> s)) | w >> s } }
    pub fn store_left(&mut self, a: u32, v: u32) { let (w, s) = (self.u32(a & !3), (a & 3) * 8); self.set32(a & !3, v >> (24 - s) | if s == 24 { 0 } else { w & (0xFFFF_FF00 << s) }) }
    pub fn store_right(&mut self, a: u32, v: u32) { let (w, s) = (self.u32(a & !3), (a & 3) * 8); self.set32(a & !3, v << s | w & !(u32::MAX << s)) }

    /// Calls the function at this address. `a`: its arguments for a0 to a3 and t0 to t3. `f`: those for f12 to f19.
    pub fn call(&mut self, to: u32, a: &[u32], f: &[f32]) -> Answer { self.call_bits(to, a, &f.iter().map(|x| x.to_bits()).collect::<Vec<_>>()) }

    pub fn call_bits(&mut self, to: u32, a: &[u32], f: &[u32]) -> Answer {
        let (n, k) = self.base.takes.get(&to).copied().unwrap_or((8, 8));
        let fill = |x: &[u32], n: u8| (0..n as usize).map(|i| x.get(i).copied().unwrap_or(LEFT)).collect();
        let (reads, changes) = self.base.vectors.get(&to).copied().unwrap_or((0, 0));
        if self.calls.len() < 5000 {
            let (a, f): (Vec<u32>, Vec<u32>) = (fill(a, n), fill(f, k));
            let stack = a.iter().filter(|x| (STACK - NEAR..STACK).contains(x)).map(|&x| {
                (x..STACK.min(x.saturating_add(64))).map(|at| self.written.get((at - (STACK - NEAR)) as usize).is_some_and(|w| *w).then(|| self.u8(at))).collect()
            }).collect();
            self.calls.push(Call { to, a, f: f.into_iter().map(number_or_not).collect(), v: self.v.those(reads), stack })
        }
        let what = (self.calls.len() as u64) << 32 | to as u64;
        self.other_vectors(changes, what);
        let number = |i: u64| invent(&self.base, self.seed, what ^ i << 60);
        Answer { v0: number(1), v1: number(2), f0: (((mix(self.seed ^ what) % 4001) as f32 - 2000.0) / 16.0).to_bits() }
    }
}

// ---- What single instructions do. The ports use these too ----

pub fn rotr(v: u32, by: u32) -> u32 { v.rotate_right(by & 31) }
pub fn sra(v: u32, by: u32) -> u32 { ((v as i32) >> (by & 31)) as u32 }
pub fn mult(a: u32, b: u32) -> u64 { (a as i32 as i64).wrapping_mul(b as i32 as i64) as u64 }
pub fn multu(a: u32, b: u32) -> u64 { a as u64 * b as u64 }
/// The rest in the upper half, the result in the lower one. The PSP does not stop at a division by 0.
pub fn div(a: u32, b: u32) -> u64 {
    let (x, y) = (a as i32, b as i32);
    let (lo, hi) = if y == 0 { (if x < 0 { 1 } else { -1 }, x) } else { (x.wrapping_div(y), x.wrapping_rem(y)) };
    lo as u32 as u64 | (hi as u32 as u64) << 32
}
pub fn divu(a: u32, b: u32) -> u64 {
    let (lo, hi) = if b == 0 { (if a <= 0xFFFF { 0xFFFF } else { u32::MAX }, a) } else { (a / b, a % b) };
    lo as u64 | (hi as u64) << 32
}
pub fn ext(v: u32, pos: u32, size: u32) -> u32 { v >> pos & (u32::MAX >> (32 - size)) }
pub fn ins(old: u32, v: u32, pos: u32, size: u32) -> u32 { let m = (u32::MAX >> (32 - size)) << pos; old & !m | v << pos & m }
pub fn seb(v: u32) -> u32 { v as i8 as u32 }
pub fn seh(v: u32) -> u32 { v as i16 as u32 }
pub fn wsbh(v: u32) -> u32 { (v & 0xFF00_FF00) >> 8 | (v & 0x00FF_00FF) << 8 }
pub fn fl(v: u32) -> f32 { f32::from_bits(v) }
/// A floating point number as a whole one. Too large: the largest, as the PSP does.
fn whole(x: f32, rounded: f32) -> u32 { if x.is_nan() { 0x7FFF_FFFF } else { rounded as i32 as u32 } }
pub fn round_w(x: f32) -> u32 { whole(x, x.round_ties_even()) }
pub fn trunc_w(x: f32) -> u32 { whole(x, x.trunc()) }
pub fn ceil_w(x: f32) -> u32 { whole(x, x.ceil()) }
pub fn floor_w(x: f32) -> u32 { whole(x, x.floor()) }
/// With the way of rounding that the program has chosen.
pub fn cvt_w(x: f32, fcr31: u32) -> u32 { match fcr31 & 3 { 0 => round_w(x), 1 => trunc_w(x), 2 => ceil_w(x), _ => floor_w(x) } }
/// The comparisons of the PSP: bit 0 also when they cannot be compared, bit 1 equal, bit 2 less.
pub fn compare(kind: u32, a: f32, b: f32) -> bool { if a.is_nan() || b.is_nan() { kind & 1 != 0 } else { kind & 2 != 0 && a == b || kind & 4 != 0 && a < b } }

// ---- The vector processor ----

/// Registers of the vector processor by their names. The digits are the matrix, the column and the row, as in the PSP's own names.
/// S: a single one. C: a column. R: a row. M: a matrix. E: a matrix on its side.
#[allow(non_snake_case)]
pub const fn S(n: u32) -> u32 { n / 100 << 2 | n / 10 % 10 | n % 10 << 5 }
#[allow(non_snake_case)]
pub const fn C(n: u32) -> u32 { n / 100 << 2 | n / 10 % 10 | if n % 10 > 0 { 0x40 } else { 0 } }
#[allow(non_snake_case)]
pub const fn R(n: u32) -> u32 { n / 100 << 2 | n % 10 | 0x20 | if n / 10 % 10 > 0 { 0x40 } else { 0 } }
#[allow(non_snake_case)]
pub const fn M(n: u32) -> u32 { C(n) }
#[allow(non_snake_case)]
pub const fn E(n: u32) -> u32 { R(n) }

/// The name of a register that `n` numbers begin at. `whole`: a matrix.
fn register(n: u32, r: u32, whole: bool) -> String {
    let (m, c, side) = (r >> 2 & 7, r & 3, r >> 5 & 1 == 1);
    if n == 1 { return format!("S({m}{c}{})", r >> 5 & 3) }
    let from = if n == 3 { r >> 6 & 1 } else { r >> 5 & 2 };
    match side { false => format!("{}({m}{c}{from})", if whole { "M" } else { "C" }), true => format!("{}({m}{from}{c})", if whole { "E" } else { "R" }) }
}

/// The places of `n` numbers that belong together.
fn places(n: u32, r: u32) -> [usize; 4] {
    let (m, c, side) = (r & 0x1C, r & 3, n > 1 && r >> 5 & 1 == 1);
    let from = match n { 1 => r >> 5 & 3, 3 => r >> 6 & 1, _ => r >> 5 & 2 };
    std::array::from_fn(|i| { let k = from + i as u32 & 3; (if side { m | k | c << 5 } else { m | c | k << 5 }) as usize })
}

/// One column (or row) of a matrix.
fn part(r: u32, i: u32) -> u32 { r & !3 | (r & 3) + i & 3 }

const NAN: u32 = 0x7F80_0001;
const ONE: u32 = 0x3F80_0000;
const INF: u32 = 0x7F80_0000;
const SIGN: u32 = 0x8000_0000;
/// No change of what goes in.
const AS_IS: u32 = 0xE4;
type Four = [u32; 4];

fn bits(x: f32) -> u32 { if x.is_nan() { NAN } else { x.to_bits() } }
fn tiny(x: u32) -> bool { x & INF == 0 }
fn four(f: impl FnMut(usize) -> u32) -> Four { std::array::from_fn(f) }
/// The order that vmin and vmax use: tiny numbers are 0, and what is no number is larger than all others.
fn order(x: u32) -> i32 { if tiny(x) { 0 } else if x & SIGN != 0 { -((x & !SIGN) as i32) } else { x as i32 } }
fn least(a: u32, b: u32) -> u32 { if order(a) < order(b) { a } else { b } }
fn most(a: u32, b: u32) -> u32 { if order(a) > order(b) { a } else { b } }
fn limit(x: u32, low: f32, high: f32) -> u32 { let v = fl(x); if v >= high { high.to_bits() } else if v <= low { low.to_bits() } else { x } }

/// The sum of four products as the PSP makes it: 26 bits of each product, moved to the largest exponent and cut off there.
fn dot(a: Four, b: Four) -> u32 {
    let (mut inf, mut top, mut terms) = (0u32, 0, [(0u32, 0u32, false); 4]);
    for i in 0..4 {
        let (x, y) = (a[i], b[i]);
        let (ex, ey, minus) = (x >> 23 & 255, y >> 23 & 255, (x ^ y) & SIGN != 0);
        if ex == 255 || ey == 255 {
            if fl(x).is_nan() || fl(y).is_nan() || ex == 0 || ey == 0 { return NAN }
            inf |= if minus { 2 } else { 1 };
        }
        if ex == 0 || ey == 0 { continue }
        let v = (x & 0x7F_FFFF | 0x80_0000) as u64 * (y & 0x7F_FFFF | 0x80_0000) as u64;
        terms[i] = (ex + ey, (v >> 21) as u32 | (v & 0x1F_FFFF != 0) as u32, minus);
        top = top.max(ex + ey);
    }
    match inf { 0 => {} 1 => return INF, 2 => return INF | SIGN, _ => return NAN }
    let sum: i32 = terms.iter().map(|t| { let v = (t.1 >> (top - t.0).min(31)) as i32; if t.2 { -v } else { v } }).sum();
    let size = ((sum.unsigned_abs() >> 2) as f64 * 2f64.powi(top as i32 - 254 - 23)) as f32;
    (if size < f32::MIN_POSITIVE { 0 } else { size.to_bits() }) | if sum < 0 { SIGN } else { 0 }
}

/// The PSP gives 22 bits for these, and cuts off the rest. It works with tables, so its last bits can be others than here.
fn cut(x: f64) -> u32 {
    let near = x as f32;
    let r = if (near as f64).abs() > x.abs() { near.to_bits() - 1 } else { near.to_bits() };
    if x.is_nan() { NAN } else if tiny(r) { r & SIGN } else { r & !3 }
}
fn rcp(x: u32) -> u32 { if fl(x).is_nan() { x & SIGN | NAN } else if tiny(x) { x & SIGN | INF } else { cut(1.0 / fl(x) as f64) } }
fn rsqrt(x: u32) -> u32 { if tiny(x) { x & SIGN | INF } else if x & SIGN != 0 { NAN | SIGN } else { cut(1.0 / (fl(x) as f64).sqrt()) } }
fn root(x: u32) -> u32 { if tiny(x) { 0 } else if x & SIGN != 0 { NAN } else { cut((fl(x) as f64).sqrt()) } }
/// Angles are in quarters of a turn.
fn wave(x: f64) -> u32 {
    if !x.is_finite() { return NAN }
    let x = steps(x, 23);
    let (quarter, rest) = (x.rem_euclid(4.0).floor(), x.rem_euclid(1.0));
    let v = if quarter as u32 & 1 == 0 { rest } else { 1.0 - rest };
    let v = if v == 1.0 { 1.0 } else { steps((v * std::f64::consts::FRAC_PI_2).sin(), 28) };
    cut(v) | if quarter >= 2.0 { SIGN } else { 0 }
}
fn sin(x: u32) -> u32 { if x & SIGN != 0 { wave(-fl(x) as f64) ^ SIGN } else { wave(fl(x) as f64) } }
fn cos(x: u32) -> u32 { wave(steps(fl(x).abs() as f64 % 4.0, 23) + 1.0) }
fn exp2(x: u32) -> u32 { let v = fl(x) as f64; if tiny(x) { ONE } else if v <= -126.0 { 0 } else if v >= 128.0 { INF } else { cut(v.exp2()) } }
fn log2(x: u32) -> u32 { if tiny(x) { INF | SIGN } else if x & SIGN != 0 { NAN } else { let e = (x >> 23) as i32 - 127; cut(steps((fl(x) as f64).log2(), if e < 0 { 15 } else { 22 - e.max(1).ilog2() as i32 })) } }
/// Without what is smaller than 2 to the power of -`n`.
fn steps(x: f64, n: i32) -> f64 { let k = 2f64.powi(n); (x * k).trunc() / k }
fn asin(x: u32) -> u32 { let v = fl(x) as f64; if v.abs() > 1.0 { NAN ^ x & SIGN } else { cut(steps(steps(v.abs(), 23).asin() / std::f64::consts::FRAC_PI_2, 30)) | x & SIGN } }

fn from_half(h: u32) -> u32 {
    let (sign, e, m) = ((h & 0x8000) << 16, h >> 10 & 31, h & 0x3FF);
    sign | match e { 0 => 0, 31 => INF | m, _ => e + 112 << 23 | m << 13 }
}
fn to_half(x: u32) -> u32 {
    let (sign, e, m) = (x >> 16 & 0x8000, x >> 23 & 255, x & 0x7F_FFFF);
    sign | match e { 255 => 0x7C00 | m & 0x3FF, 0..=112 => 0, 143.. => 0x7C00, _ => e - 112 << 10 | m >> 13 }
}

/// The registers of the vector processor. A port keeps them here, as the original does, and calls the instructions by their names:
/// `m.v.vadd(4, C(000), C(010), C(020))` adds four numbers of column 010 and column 020 and puts them into column 000.
/// The first number says how many belong together, then comes where the result goes, then what goes in.
#[derive(Clone, Debug, PartialEq)]
pub struct Vector {
    pub r: [u32; 128],
    /// How the next instruction changes what goes into it, and its result.
    s: u32, t: u32, d: u32,
    /// The answers of vcmp: x, y, z, w, any of them, all of them.
    cc: u32,
    /// Something was asked that no compiler makes, and that is not done here.
    pub odd: bool,
    /// Registers that were read and written.
    pub read: u128, pub set: u128,
}

macro_rules! each { ($($name:ident $s:ident => $x:expr;)*) => { $(pub fn $name(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s); self.put(n, d, a.map(|$s| $x)) })* } }
/// Only the last number of these looks at the changes. With more than one number no compiler asks for them.
macro_rules! special { ($($name:ident $s:ident => $x:expr;)*) => { $(pub fn $name(&mut self, n: u32, d: u32, s: u32) { if n > 1 { self.no_changes() } let a = self.first(n, s); self.put(n, d, a.map(|$s| $x)) })* } }
macro_rules! two { ($($name:ident $s:ident $t:ident => $x:expr;)*) => { $(pub fn $name(&mut self, n: u32, d: u32, s: u32, t: u32) { let (a, b) = (self.first(n, s), self.second(n, t)); self.put(n, d, four(|i| { let ($s, $t) = (a[i], b[i]); $x })) })* } }

impl Vector {
    pub fn new() -> Vector { Vector { r: [0; 128], s: AS_IS, t: AS_IS, d: 0, cc: 0, odd: false, read: 0, set: 0 } }

    pub fn get(&mut self, r: u32) -> u32 { self.read |= 1 << r; self.r[r as usize] }
    pub fn f32(&mut self, r: u32) -> f32 { fl(self.get(r)) }
    /// What stands in these registers.
    fn those(&self, which: u128) -> Vec<u32> { (0..128).filter(|i| which >> i & 1 == 1).map(|i| self.r[i]).collect() }
    /// One register, whatever the changes say.
    pub fn put1(&mut self, r: u32, v: u32) { self.set |= 1 << r; self.r[r as usize] = v }

    fn all(&mut self, n: u32, r: u32) -> Four {
        let at = places(n, r);
        four(|i| if i < n as usize { self.get(at[i] as u32) } else { 0 })
    }
    fn change(&mut self, n: u32, how: u32, v: Four) -> Four {
        if how == AS_IS { return v }
        four(|i| {
            if i >= n as usize { return 0 }
            let (k, abs, fixed, minus) = (how >> i * 2 & 3, how >> 8 + i & 1, how >> 12 + i & 1, how >> 16 + i & 1);
            self.odd |= fixed == 0 && k >= n;
            let x = if fixed == 1 { [0.0, 1.0, 2.0, 0.5, 3.0, 1.0 / 3.0, 0.25, 1.0 / 6.0f32][(k + abs * 4) as usize].to_bits() } else { v[k as usize] & !(abs << 31) };
            x ^ minus << 31
        })
    }
    fn first(&mut self, n: u32, r: u32) -> Four { let v = self.all(n, r); self.change(n, self.s, v) }
    fn second(&mut self, n: u32, r: u32) -> Four { let v = self.all(n, r); self.change(n, self.t, v) }
    /// For instructions whose changes work in a way of their own, which no game was seen to use.
    fn no_changes(&mut self) { self.odd |= (self.s, self.t, self.d) != (AS_IS, AS_IS, 0) }
    fn done(&mut self) { (self.s, self.t, self.d) = (AS_IS, AS_IS, 0) }
    /// Writes numbers. `limits`: whether they can be held between 0 or -1 and 1.
    fn write(&mut self, n: u32, r: u32, v: Four, limits: bool) {
        let at = places(n, r);
        for i in 0..n as usize {
            if self.d >> 8 + i & 1 == 1 { continue }
            self.put1(at[i] as u32, match self.d >> i * 2 & 3 { 1 if limits => limit(v[i], 0.0, 1.0), 3 if limits => limit(v[i], -1.0, 1.0), _ => v[i] });
        }
        self.done();
    }
    fn put(&mut self, n: u32, r: u32, v: Four) { self.write(n, r, v, true) }

    /// Changes for the next instruction: another order, abs, fixed numbers, minus.
    pub fn vpfxs(&mut self, how: u32) { self.s = how }
    pub fn vpfxt(&mut self, how: u32) { self.t = how }
    /// Limits for the result of the next instruction, and which numbers of it are not written.
    pub fn vpfxd(&mut self, how: u32) { self.d = how & 0xFFF }
    /// What bvf and bvt look at.
    pub fn flag(&self, k: u32) -> bool { self.cc >> k & 1 == 1 }
    pub fn control(&self, k: u32) -> u32 { [self.s, self.t, self.d, self.cc][k as usize] }
    pub fn set_control(&mut self, k: u32, v: u32) { match k { 0 => self.s = v & 0xF_FFFF, 1 => self.t = v & 0xF_FFFF, 2 => self.d = v & 0xFFF, _ => self.cc = v & 0x3F } }

    two! {
        vadd a b => bits(fl(a) + fl(b));
        vsub a b => bits(fl(a) - fl(b));
        vmul a b => bits(fl(a) * fl(b));
        vmin a b => least(a, b);
        vmax a b => most(a, b);
        vsge a b => if fl(a) >= fl(b) { ONE } else { 0 };
        vslt a b => if fl(a) < fl(b) { ONE } else { 0 };
        vscmp a b => { let (a, b) = if fl(a).is_nan() || fl(b).is_nan() || a == b { (order(a), order(b)) } else { ((fl(a) > fl(b)) as i32, (fl(a) < fl(b)) as i32) }; ((a > b) as i32 as f32 - (a < b) as i32 as f32).to_bits() };
    }
    pub fn vdiv(&mut self, n: u32, d: u32, s: u32, t: u32) {
        if n > 1 { self.no_changes() }
        let (a, b) = (self.first(n, s), self.second(n, t));
        self.put(n, d, four(|i| bits(fl(a[i]) / fl(b[i]))))
    }
    each! {
        vmov a => a;
        vsat0 a => limit(a, 0.0, 1.0);
        vsgn a => if tiny(a) { 0 } else { a & SIGN | ONE };
    }
    special! {
        vrcp a => rcp(a);
        vrsq a => rsqrt(a);
        vsin a => sin(a);
        vcos a => cos(a);
        vexp2 a => exp2(a);
        vlog2 a => log2(a);
        vsqrt a => root(a);
        vasin a => asin(a);
        vnrcp a => rcp(a) ^ SIGN;
        vnsin a => sin(a) ^ SIGN;
        vrexp2 a => exp2(a ^ SIGN);
    }
    pub fn vsat1(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s); self.write(n, d, a.map(|x| if fl(x) < -1.0 { ONE | SIGN } else if fl(x) > 1.0 { ONE } else { x }), false) }
    pub fn vabs(&mut self, n: u32, d: u32, s: u32) { self.s |= 0xF00; self.vmov(n, d, s) }
    pub fn vneg(&mut self, n: u32, d: u32, s: u32) { self.s |= 0xF_0000; self.vmov(n, d, s) }
    /// 1 - x
    pub fn vocp(&mut self, n: u32, d: u32, s: u32) { self.odd |= self.t != AS_IS; self.s |= 0xF_0000; let a = self.first(n, s); self.put(n, d, a.map(|x| bits(1.0 + fl(x)))) }
    /// 1 - x and x, between 0 and 1. From one number come two, from two come four.
    pub fn vsocp(&mut self, n: u32, d: u32, s: u32) {
        self.no_changes();
        self.odd |= n > 2;
        let a = self.all(n, s);
        self.put((n * 2).min(4), d, four(|i| { let x = fl(a[i / 2]); limit(bits(if i & 1 == 0 { 1.0 - x } else { x + 0.0 }), 0.0, 1.0) }))
    }

    fn single(&mut self, d: u32, x: u32) { self.put(1, d, [x, 0, 0, 0]) }
    /// Reads fewer than four as if zeros stood behind them.
    fn wide(&mut self, n: u32, s: u32, how: u32) -> Four { let v = self.all(n, s); self.change(4, how, v) }
    pub fn vdot(&mut self, n: u32, d: u32, s: u32, t: u32) { let (a, b) = (self.wide(n, s, self.s), self.wide(n, t, self.t)); self.single(d, dot(a, b)) }
    /// As vdot, with 1 for the last number of `s`.
    pub fn vhdp(&mut self, n: u32, d: u32, s: u32, t: u32) { self.odd |= self.s != AS_IS; let (mut a, b) = (self.all(n, s), self.wide(n, t, self.t)); a[n as usize - 1] = ONE; self.single(d, dot(a, b)) }
    pub fn vdet(&mut self, n: u32, d: u32, s: u32, t: u32) { self.odd |= n != 2 || (self.s, self.t) != (AS_IS, AS_IS); let (a, b) = (self.all(2, s), self.all(2, t)); self.single(d, dot([a[0], a[1] ^ SIGN, 0, 0], [b[1], b[0], 0, 0])) }
    /// The sum of all.
    pub fn vfad(&mut self, n: u32, d: u32, s: u32) { self.odd |= self.t != AS_IS; let a = self.wide(n, s, self.s); self.single(d, dot(a, [ONE; 4])) }
    pub fn vavg(&mut self, n: u32, d: u32, s: u32) { self.odd |= self.t != AS_IS; let a = self.wide(n, s, self.s); self.single(d, dot(a, [[0.0, 0.5, 1.0 / 3.0, 0.25f32][n as usize - 1].to_bits(); 4])) }
    /// All times one number.
    pub fn vscl(&mut self, n: u32, d: u32, s: u32, t: u32) {
        self.odd |= self.t >> 12 & 15 != 0;
        let a = self.first(n, s);
        let b = [self.get(t); 4];
        let b = if self.t == AS_IS { b } else { self.change(4, self.t & 0xF_0F00 | AS_IS, b) };
        self.put(n, d, four(|i| bits(fl(a[i]) * fl(b[i]))))
    }
    /// Half of a cross product.
    pub fn vcrs(&mut self, n: u32, d: u32, s: u32, t: u32) { self.odd |= n != 3 || (self.s, self.t) != (AS_IS, AS_IS); let (a, b) = (self.all(3, s), self.all(3, t)); self.put(3, d, four(|i| bits(fl(a[(i + 1) % 3]) * fl(b[(i + 2) % 3])))) }
    pub fn vcrsp(&mut self, d: u32, s: u32, t: u32) {
        self.no_changes();
        let (a, [x, y, z, _]) = (self.all(3, s), self.all(3, t));
        self.put(3, d, [dot(a, [0, z, y ^ SIGN, 0]), dot(a, [z ^ SIGN, 0, x, 0]), dot(a, [y, x ^ SIGN, 0, z]), 0])
    }
    pub fn vqmul(&mut self, d: u32, s: u32, t: u32) {
        self.no_changes();
        let (a, [x, y, z, w], m) = (self.all(4, s), self.all(4, t), SIGN);
        self.put(4, d, [dot(a, [w, z, y ^ m, x]), dot(a, [z ^ m, w, x, y]), dot(a, [y, x ^ m, w, z]), dot(a, [x ^ m, y ^ m, z ^ m, w])])
    }

    /// Two at a time go into their order.
    fn sort(&mut self, n: u32, d: u32, s: u32, other: [usize; 4], up: [bool; 4], mine: bool) {
        self.odd |= n != 4 || self.t != AS_IS;
        let (a, b) = (self.first(4, s), self.all(4, s));
        self.put(4, d, four(|i| { let (x, y) = if up[i] == mine { (a[i], b[other[i]]) } else { (b[other[i]], a[i]) }; if up[i] { most(x, y) } else { least(x, y) } }))
    }
    pub fn vsrt1(&mut self, n: u32, d: u32, s: u32) { self.sort(n, d, s, [1, 0, 3, 2], [false, true, false, true], true) }
    pub fn vsrt2(&mut self, n: u32, d: u32, s: u32) { self.sort(n, d, s, [3, 2, 1, 0], [false, false, true, true], true) }
    pub fn vsrt3(&mut self, n: u32, d: u32, s: u32) { self.sort(n, d, s, [1, 0, 3, 2], [true, false, true, false], true) }
    pub fn vsrt4(&mut self, n: u32, d: u32, s: u32) { self.sort(n, d, s, [3, 2, 1, 0], [true, true, false, false], true) }
    /// x + y, x - y, z + w, z - w
    pub fn vbfy1(&mut self, n: u32, d: u32, s: u32) { self.no_changes(); self.odd |= n & 1 != 0; let a = self.all(n, s).map(fl); self.put(n, d, [a[0] + a[1], a[0] - a[1], a[2] + a[3], a[2] - a[3]].map(bits)) }
    /// x + z, y + w, x - z, y - w
    pub fn vbfy2(&mut self, n: u32, d: u32, s: u32) { self.no_changes(); self.odd |= n != 4; let a = self.all(4, s).map(fl); self.put(4, d, [a[0] + a[2], a[1] + a[3], a[0] - a[2], a[1] - a[3]].map(bits)) }

    pub fn vzero(&mut self, n: u32, d: u32) { self.odd |= self.s != AS_IS; self.put(n, d, [0; 4]) }
    pub fn vone(&mut self, n: u32, d: u32) { self.odd |= self.s != AS_IS; self.put(n, d, [ONE; 4]) }
    /// One column of the matrix that changes nothing: which one says the number of the register.
    pub fn vidt(&mut self, n: u32, d: u32) { self.odd |= self.s != AS_IS; let one = d as usize & if n > 2 { 3 } else { 1 }; self.put(n, d, four(|i| if i == one { ONE } else { 0 })) }
    pub fn vcst(&mut self, n: u32, d: u32, which: u32) {
        use std::f64::consts::*;
        let all = [0.0, f32::MAX as f64, SQRT_2, FRAC_1_SQRT_2, FRAC_2_SQRT_PI, FRAC_2_PI, FRAC_1_PI, FRAC_PI_4, FRAC_PI_2, PI, std::f64::consts::E, LOG2_E, LOG10_E, LN_2, LN_10, TAU, FRAC_PI_6, LOG10_2, LOG2_10, 0.75f64.sqrt()];
        // The PSP's own number for 2 / sqrt(pi) ends one lower than the nearest.
        self.put(n, d, [(all.get(which as usize).copied().unwrap_or(0.0) as f32).to_bits() - (which == 4) as u32; 4])
    }
    pub fn viim(&mut self, d: u32, v: i32) { self.single(d, (v as f32).to_bits()) }
    pub fn vfim(&mut self, d: u32, half: u32) { self.single(d, from_half(half)) }

    /// 0 never, 1 ==, 2 <, 3 <=, 4 always, 5 !=, 6 >=, 7 >, 8 is 0, 9 is no number, 10 is infinite, 11 one of both, 12 to 15 not 8 to 11.
    pub fn vcmp(&mut self, n: u32, kind: u32, s: u32, t: u32) {
        let (a, b) = (self.first(n, s), self.second(n, t));
        let mut c = 0;
        for i in 0..n as usize {
            let (x, y) = (fl(a[i]), fl(b[i]));
            c |= (match kind { 0 => false, 1 => x == y, 2 => x < y, 3 => x <= y, 4 => true, 5 => x != y, 6 => x >= y, 7 => x > y, 8 => x == 0.0, 9 => x.is_nan(), 10 => x.is_infinite(), 11 => !x.is_finite(), 12 => x != 0.0, 13 => !x.is_nan(), 14 => !x.is_infinite(), _ => x.is_finite() } as u32) << i;
        }
        let all = (1 << n) - 1;
        self.cc = self.cc & !(all | 0x30) | c | ((c != 0) as u32) << 4 | ((c == all) as u32) << 5;
        self.done()
    }
    /// Takes the numbers of `s` when the answer `k` of vcmp is `want`. k 6: each number looks at its own answer.
    pub fn vcmov(&mut self, n: u32, d: u32, s: u32, k: u32, want: u32) {
        let (a, b) = (self.first(n, s), self.second(n, d));
        let cc = self.cc;
        self.put(n, d, four(|i| if cc >> (if k == 6 { i as u32 } else { k }) & 1 == want { a[i] } else { b[i] }))
    }

    fn to_whole(&mut self, n: u32, d: u32, s: u32, shift: u32, round: fn(f64) -> f64) { let a = self.first(n, s); self.write(n, d, a.map(|x| if fl(x).is_nan() { 0x7FFF_FFFF } else { round((fl(x) * (1u32 << shift) as f32) as f64) as i32 as u32 }), false) }
    /// Whole numbers, times 2 to the power of `shift`: the nearest, without the fraction, up, down.
    pub fn vf2in(&mut self, n: u32, d: u32, s: u32, shift: u32) { self.to_whole(n, d, s, shift, f64::round_ties_even) }
    pub fn vf2iz(&mut self, n: u32, d: u32, s: u32, shift: u32) { self.to_whole(n, d, s, shift, f64::trunc) }
    pub fn vf2iu(&mut self, n: u32, d: u32, s: u32, shift: u32) { self.to_whole(n, d, s, shift, f64::ceil) }
    pub fn vf2id(&mut self, n: u32, d: u32, s: u32, shift: u32) { self.to_whole(n, d, s, shift, f64::floor) }
    pub fn vi2f(&mut self, n: u32, d: u32, s: u32, shift: u32) { let a = self.first(n, s); self.put(n, d, a.map(|x| (x as i32 as f32 / (1u32 << shift) as f32).to_bits())) }
    /// Two numbers of 16 bits in one.
    pub fn vh2f(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s); self.put(if n == 1 { 2 } else { 4 }, d, four(|i| from_half(a[i / 2] >> (i & 1) * 16 & 0xFFFF))) }
    pub fn vf2h(&mut self, n: u32, d: u32, s: u32) { let a = self.wide(n, s, self.s).map(to_half); self.put(if n < 3 { 1 } else { 2 }, d, [a[0] | a[1] << 16, a[2] | a[3] << 16, 0, 0]) }
    /// Four bytes, or 16 bits twice, become whole numbers with the value at the top.
    pub fn vuc2i(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s)[0]; self.put(4, d, four(|i| (a >> i * 8 & 255).wrapping_mul(0x0101_0101) >> 1)) }
    pub fn vc2i(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s)[0]; self.put(4, d, four(|i| (a >> i * 8 & 255) << 24)) }
    pub fn vus2i(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s); self.put(if n == 1 { 2 } else { 4 }, d, four(|i| (a[i / 2] >> (i & 1) * 16 & 0xFFFF) << 15)) }
    pub fn vs2i(&mut self, n: u32, d: u32, s: u32) { let a = self.first(n, s); self.put(if n == 1 { 2 } else { 4 }, d, four(|i| (a[i / 2] >> (i & 1) * 16 & 0xFFFF) << 16)) }
    /// And back.
    pub fn vi2uc(&mut self, n: u32, d: u32, s: u32) { let a = self.wide(n, s, self.s); self.single(d, (0..4).fold(0, |r, i| r | (a[i] as i32).max(0) as u32 >> 23 << i * 8)) }
    pub fn vi2c(&mut self, n: u32, d: u32, s: u32) { let a = self.wide(n, s, self.s); self.single(d, (0..4).fold(0, |r, i| r | a[i] >> 24 << i * 8)) }
    pub fn vi2us(&mut self, n: u32, d: u32, s: u32) { let a = self.wide(n, s, self.s).map(|x| (x as i32).max(0) as u32 >> 15); self.put(if n < 3 { 1 } else { 2 }, d, [a[0] | a[1] << 16, a[2] | a[3] << 16, 0, 0]) }
    pub fn vi2s(&mut self, n: u32, d: u32, s: u32) { let a = self.wide(n, s, self.s).map(|x| x >> 16); self.put(if n < 3 { 1 } else { 2 }, d, [a[0] | a[1] << 16, a[2] | a[3] << 16, 0, 0]) }
    fn color(&mut self, n: u32, d: u32, s: u32, how: fn(u32) -> u32) { let a = self.first(4, s).map(how); self.put(if n == 1 { 1 } else { 2 }, d, [a[0] | a[1] << 16, a[2] | a[3] << 16, 0, 0]) }
    /// Colors with 8 bits for each part become smaller ones.
    pub fn vt4444(&mut self, n: u32, d: u32, s: u32) { self.color(n, d, s, |c| c >> 4 & 0xF | c >> 8 & 0xF0 | c >> 12 & 0xF00 | c >> 16 & 0xF000) }
    pub fn vt5551(&mut self, n: u32, d: u32, s: u32) { self.color(n, d, s, |c| c >> 3 & 0x1F | c >> 6 & 0x3E0 | c >> 9 & 0x7C00 | c >> 16 & 0x8000) }
    pub fn vt5650(&mut self, n: u32, d: u32, s: u32) { self.color(n, d, s, |c| c >> 3 & 0x1F | c >> 5 & 0x7E0 | c >> 8 & 0xF800) }

    // Matrices with n columns of n numbers.
    fn matrix(&mut self, n: u32, r: u32) -> [Four; 4] { self.no_changes(); std::array::from_fn(|i| if i < n as usize { self.all(n, part(r, i as u32)) } else { [0; 4] }) }
    fn put_matrix(&mut self, n: u32, r: u32, v: [Four; 4]) { self.no_changes(); for i in 0..n { self.put(n, part(r, i), v[i as usize]) } }
    pub fn vmmov(&mut self, n: u32, d: u32, s: u32) { let a = self.matrix(n, s); self.put_matrix(n, d, a) }
    pub fn vmidt(&mut self, n: u32, d: u32) { self.put_matrix(n, d, std::array::from_fn(|i| four(|k| if i == k { ONE } else { 0 }))) }
    pub fn vmzero(&mut self, n: u32, d: u32) { self.put_matrix(n, d, [[0; 4]; 4]) }
    pub fn vmone(&mut self, n: u32, d: u32) { self.put_matrix(n, d, [[ONE; 4]; 4]) }
    pub fn vmmul(&mut self, n: u32, d: u32, s: u32, t: u32) { let (a, b) = (self.matrix(n, s), self.matrix(n, t)); self.put_matrix(n, d, std::array::from_fn(|i| four(|k| if i.max(k) < n as usize { dot(a[k], b[i]) } else { 0 }))) }
    pub fn vmscl(&mut self, n: u32, d: u32, s: u32, t: u32) { let (a, x) = (self.matrix(n, s), fl(self.get(t))); self.put_matrix(n, d, a.map(|c| c.map(|v| bits(fl(v) * x)))) }
    /// A matrix with n columns times a vector of `given` numbers. When one is missing it is 1.
    pub fn vtfm(&mut self, n: u32, given: u32, d: u32, s: u32, t: u32) {
        self.odd |= given != n && given + 1 != n;
        let (a, mut b) = (self.matrix(n, s), self.all(n, t));
        if given < n { b[n as usize - 1] = ONE }
        self.put(n, d, a.map(|c| dot(c, b)))
    }
    /// A line of a matrix that turns by `s` quarters: where the sine stands and where the cosine, and whether the sine is negative.
    pub fn vrot(&mut self, n: u32, d: u32, s: u32, how: u32) {
        self.no_changes();
        let (sine, cosine, angle) = (how as usize >> 2 & 3, how as usize & 3, self.get(s));
        let wave = sin(angle) ^ (how >> 4 & 1) << 31;
        let mut v = four(|i| if i == sine || sine == cosine { wave } else { 0 });
        // Where the result covers the angle itself, the cosine is that of what is there by then.
        let over = places(n, d)[..n as usize].iter().position(|p| *p as u32 == s);
        v[cosine] = cos(over.map_or(angle, |i| v[i]));
        self.put(n, d, v)
    }
    pub fn vmfvc(&mut self, d: u32, k: u32) { self.put1(d, self.control(k)) }
    pub fn vmtvc(&mut self, k: u32, s: u32) { let v = self.get(s); self.set_control(k, v) }
}

/// An instruction of the vector processor that needs neither memory nor other registers: does it, and gives its Rust. None: it is unknown.
/// With `on` it is done, and the text stays empty.
pub fn vector(w: u32, on: Option<&mut Vector>) -> Option<String> {
    let (n, d, s, t, k) = (1 + (w >> 7 & 1) + (w >> 15 & 1) * 2, w & 127, w >> 8 & 127, w >> 16 & 127, w >> 16 & 31);
    // First the plain numbers, then the registers with their sizes (0: a matrix of n), then plain numbers again.
    macro_rules! go { ($name:ident $($a:expr),*; $($size:expr => $r:expr),*; $($b:expr),*) => {
        match on {
            Some(v) => { v.$name($($a,)* $($r,)* $($b,)*); Some(String::new()) }
            None => {
                let mut all: Vec<String> = vec![];
                $(all.push($a.to_string());)*
                $(all.push(if $size == 0 { register(n, $r, true) } else { register($size, $r, false) });)*
                $(all.push($b.to_string());)*
                Some(format!("m.v.{}({})", stringify!($name), all.join(", ")))
            }
        }
    } }
    macro_rules! three { ($name:ident) => { go!($name n; n => d, n => s, n => t; ) } }
    macro_rules! to_one { ($name:ident) => { go!($name n; 1 => d, n => s, n => t; ) } }
    macro_rules! pair { ($name:ident) => { go!($name n; n => d, n => s; ) } }
    macro_rules! sizes { ($name:ident $to:expr) => { go!($name n; $to => d, n => s; ) } }
    let (double, half) = (if n == 1 { 2 } else { 4 }, if n < 3 { 1 } else { 2 });
    match (w >> 26, w >> 23 & 7) {
        (24, 0) => three!(vadd), (24, 1) => three!(vsub), (24, 7) => three!(vdiv),
        (25, 0) => three!(vmul), (25, 1) => to_one!(vdot), (25, 2) => go!(vscl n; n => d, n => s, 1 => t; ), (25, 4) => to_one!(vhdp), (25, 5) => three!(vcrs), (25, 6) => to_one!(vdet),
        (27, 0) => go!(vcmp n, w & 15; n => s, n => t; ), (27, 2) => three!(vmin), (27, 3) => three!(vmax), (27, 5) => three!(vscmp), (27, 6) => three!(vsge), (27, 7) => three!(vslt),
        (55, 0 | 1) => go!(vpfxs w & 0xF_FFFF; ; ), (55, 2 | 3) => go!(vpfxt w & 0xF_FFFF; ; ), (55, 4 | 5) => go!(vpfxd w & 0xFFF; ; ),
        (55, 6) => go!(viim ; 1 => t; w as i16 as i32), (55, _) => go!(vfim ; 1 => t; w & 0xFFFF),
        (52, _) => match (w >> 21 & 31, k) {
            (0, 0) => pair!(vmov), (0, 1) => pair!(vabs), (0, 2) => pair!(vneg), (0, 3) => go!(vidt n; n => d; ), (0, 4) => pair!(vsat0), (0, 5) => pair!(vsat1), (0, 6) => go!(vzero n; n => d; ), (0, 7) => go!(vone n; n => d; ),
            (0, 16) => pair!(vrcp), (0, 17) => pair!(vrsq), (0, 18) => pair!(vsin), (0, 19) => pair!(vcos), (0, 20) => pair!(vexp2), (0, 21) => pair!(vlog2), (0, 22) => pair!(vsqrt), (0, 23) => pair!(vasin), (0, 24) => pair!(vnrcp), (0, 26) => pair!(vnsin), (0, 28) => pair!(vrexp2),
            (1, 18) => sizes!(vf2h half), (1, 19) => sizes!(vh2f double), (1, 24) => sizes!(vuc2i 4), (1, 25) => sizes!(vc2i 4), (1, 26) => sizes!(vus2i double), (1, 27) => sizes!(vs2i double), (1, 28) => sizes!(vi2uc 1), (1, 29) => sizes!(vi2c 1), (1, 30) => sizes!(vi2us half), (1, 31) => sizes!(vi2s half),
            (2, 0) => pair!(vsrt1), (2, 1) => pair!(vsrt2), (2, 2) => pair!(vbfy1), (2, 3) => pair!(vbfy2), (2, 4) => pair!(vocp), (2, 5) => sizes!(vsocp double), (2, 6) => sizes!(vfad 1), (2, 7) => sizes!(vavg 1), (2, 8) => pair!(vsrt3), (2, 9) => pair!(vsrt4), (2, 10) => pair!(vsgn),
            (2, 16) if s < 4 => go!(vmfvc ; 1 => d; s), (2, 17) if d < 4 => go!(vmtvc d; 1 => s; ),
            (2, 25) => go!(vt4444 n; if n == 1 { 1 } else { 2 } => d, 4 => s; ), (2, 26) => go!(vt5551 n; if n == 1 { 1 } else { 2 } => d, 4 => s; ), (2, 27) => go!(vt5650 n; if n == 1 { 1 } else { 2 } => d, 4 => s; ),
            (3, _) if k < 20 => go!(vcst n; n => d; k),
            (16, _) => go!(vf2in n; n => d, n => s; k), (17, _) => go!(vf2iz n; n => d, n => s; k), (18, _) => go!(vf2iu n; n => d, n => s; k), (19, _) => go!(vf2id n; n => d, n => s; k), (20, _) => go!(vi2f n; n => d, n => s; k),
            (21, _) => go!(vcmov n; n => d, n => s; w >> 16 & 7, 1 - (w >> 19 & 1)),
            _ => None,
        },
        (60, 0) => go!(vmmul n; 0 => d, 0 => s, 0 => t; ),
        (60, i @ 1..=3) => go!(vtfm i + 1, n; i + 1 => d, 0 => s, i + 1 => t; ).map(|x| if i + 1 == n { x } else { format!("m.v.vtfm({}, {n}, {}, {}, {})", i + 1, register(i + 1, d, false), register(i + 1, s, true), register(i + 1, t, false)) }),
        (60, 4) => go!(vmscl n; 0 => d, 0 => s, 1 => t; ),
        (60, 5) if n == 3 => go!(vcrsp ; 3 => d, 3 => s, 3 => t; ), (60, 5) if n == 4 => go!(vqmul ; 4 => d, 4 => s, 4 => t; ),
        (60, 7) if w >> 21 & 3 == 0 => match k & 15 { 0 => go!(vmmov n; 0 => d, 0 => s; ), 3 => go!(vmidt n; 0 => d; ), 6 => go!(vmzero n; 0 => d; ), 7 => go!(vmone n; 0 => d; ), _ => None },
        (60, 7) if w >> 21 & 3 == 1 => go!(vrot n; n => d, 1 => s; k),
        (63, _) if w >> 16 == 0xFFFF => Some(String::new()), // waits until it is done
        _ => None,
    }
}

impl Psp {
    /// Loads and stores of the vector processor: one number, or four at an address that 16 divides.
    pub fn lv_s(&mut self, r: u32, a: u32) { let v = self.u32(a); self.v.put1(r, v) }
    pub fn sv_s(&mut self, r: u32, a: u32) { let v = self.v.get(r); self.set32(a, v) }
    pub fn lv_q(&mut self, r: u32, a: u32) { let v = self.get::<16>(a); for (i, p) in places(4, r).into_iter().enumerate() { self.v.put1(p as u32, u32::from_le_bytes(v[i * 4..][..4].try_into().unwrap())) } }
    pub fn sv_q(&mut self, r: u32, a: u32) { let v = self.v.all(4, r); let mut b = [0; 16]; for i in 0..4 { b[i * 4..][..4].copy_from_slice(&v[i].to_le_bytes()) } self.put(a, b) }
    /// The part of four numbers that lies before or behind such an address.
    pub fn lvl_q(&mut self, r: u32, a: u32) { for i in 0..=a >> 2 & 3 { self.lv_s(places(4, r)[3 - i as usize] as u32, a.wrapping_sub(i * 4)) } }
    pub fn lvr_q(&mut self, r: u32, a: u32) { for i in 0..4 - (a >> 2 & 3) { self.lv_s(places(4, r)[i as usize] as u32, a.wrapping_add(i * 4)) } }
    pub fn svl_q(&mut self, r: u32, a: u32) { for i in 0..=a >> 2 & 3 { self.sv_s(places(4, r)[3 - i as usize] as u32, a.wrapping_sub(i * 4)) } }
    pub fn svr_q(&mut self, r: u32, a: u32) { for i in 0..4 - (a >> 2 & 3) { self.sv_s(places(4, r)[i as usize] as u32, a.wrapping_add(i * 4)) } }
}

/// A load or store of the vector processor: its name, its register, how many numbers, and whether it stores.
pub fn vector_memory(w: u32) -> Option<(&'static str, u32, u32, bool)> {
    let (one, many) = (w >> 16 & 31 | (w & 3) << 5, w >> 16 & 31 | (w & 1) << 5);
    Some(match (w >> 26, w >> 1 & 1) {
        (50, _) => ("lv_s", one, 1, false), (58, _) => ("sv_s", one, 1, true),
        (54, _) => ("lv_q", many, 4, false), (62, _) => ("sv_q", many, 4, true),
        (53, 0) => ("lvl_q", many, 4, false), (53, _) => ("lvr_q", many, 4, false), (61, 0) => ("svl_q", many, 4, true), (61, _) => ("svr_q", many, 4, true),
        _ => return None,
    })
}
pub fn vector_register(n: u32, r: u32) -> String { register(n, r, false) }

// ---- The original ----

/// The console's processor, for one function at a time.
#[derive(Clone, Debug)]
pub struct Cpu { pub r: [u32; 32], pub f: [u32; 32], pub hi: u32, pub lo: u32, pub yes: bool, pub pc: u32, vague: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Back,
    Fault(u32),
    Endless,
    Unknown(u32, u32),
    /// It read the registers of its caller from where it had put them away: past the end of a list of its own, for example. No port has those.
    Private(u32),
    /// It calculated with something that is "not a number". Which bits come out then depends on the order that a compiler chose.
    Vague,
}

/// What an instruction does with the order of the code.
enum Flow { On, To(u32), Skip, Call(u32, u32) }

impl Cpu {
    pub fn new() -> Cpu { Cpu { r: [LEFT; 32], f: [LEFT; 32], hi: LEFT, lo: LEFT, yes: false, pc: 0, vague: false } }

    fn set(&mut self, n: u32, v: u32) { if n != 0 { self.r[n as usize] = v } }

    /// Everything but jumps. False: it does not know this instruction.
    pub fn plain(&mut self, m: &mut Psp, w: u32) -> bool {
        let (s, t, d, k) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, w >> 6 & 31);
        let (a, b, low) = (self.r[s as usize], self.r[t as usize], w & 0xFFFF);
        let i = low as i16 as u32;
        let at = a.wrapping_add(i);
        let long = self.lo as u64 | (self.hi as u64) << 32;
        let mut both = |x: u64| { self.lo = x as u32; self.hi = (x >> 32) as u32; };
        match w >> 26 {
            0 => {
                let v = match w & 63 {
                    0 => b << k,
                    2 if s == 1 => rotr(b, k),
                    2 if s == 0 => b >> k,
                    3 => sra(b, k),
                    4 => b << (a & 31),
                    6 if k == 1 => rotr(b, a),
                    6 if k == 0 => b >> (a & 31),
                    7 => sra(b, a),
                    10 => if b == 0 { a } else { return true },
                    11 => if b != 0 { a } else { return true },
                    15 => return true, // sync
                    16 => self.hi,
                    17 => { self.hi = a; return true }
                    18 => self.lo,
                    19 => { self.lo = a; return true }
                    22 => a.leading_zeros(),
                    23 => a.leading_ones(),
                    24 => { both(mult(a, b)); return true }
                    25 => { both(multu(a, b)); return true }
                    26 => { both(div(a, b)); return true }
                    27 => { both(divu(a, b)); return true }
                    28 => { both(long.wrapping_add(mult(a, b))); return true }
                    29 => { both(long.wrapping_add(multu(a, b))); return true }
                    32 | 33 => a.wrapping_add(b),
                    34 | 35 => a.wrapping_sub(b),
                    36 => a & b,
                    37 => a | b,
                    38 => a ^ b,
                    39 => !(a | b),
                    42 => ((a as i32) < b as i32) as u32,
                    43 => (a < b) as u32,
                    44 => (a as i32).max(b as i32) as u32,
                    45 => (a as i32).min(b as i32) as u32,
                    46 => { both(long.wrapping_sub(mult(a, b))); return true }
                    47 => { both(long.wrapping_sub(multu(a, b))); return true }
                    _ => return false,
                };
                self.set(d, v);
            }
            8 | 9 => self.set(t, at),
            10 => self.set(t, ((a as i32) < i as i32) as u32),
            11 => self.set(t, (a < i) as u32),
            12 => self.set(t, a & low),
            13 => self.set(t, a | low),
            14 => self.set(t, a ^ low),
            15 => self.set(t, low << 16),
            17 => return self.float(w),
            18 => match (s, w & 0xFF) { // between the vector processor and here
                (3, r @ 0..=127) => { let v = m.v.get(r); self.set(t, v) }
                (3, r @ 128..=131) => { let v = m.v.control(r - 128); self.set(t, v) }
                (7, r @ 0..=127) => m.v.put1(r, b),
                (7, r @ 128..=131) => m.v.set_control(r - 128, b),
                _ => return false,
            },
            24..=27 | 52 | 55 | 60 | 63 => return vector(w, Some(&mut m.v)).is_some() && !m.v.odd,
            31 => {
                let v = match (w & 63, k) {
                    (0, _) if d + k < 32 => return { self.set(t, ext(a, k, d + 1)); true },
                    (4, _) if d >= k => return { self.set(t, ins(b, a, k, d - k + 1)); true },
                    (32, 2) => wsbh(b),
                    (32, 3) => b.swap_bytes(),
                    (32, 16) => seb(b),
                    (32, 20) => b.reverse_bits(),
                    (32, 24) => seh(b),
                    _ => return false,
                };
                self.set(d, v);
            }
            32 => { let v = m.i8(at) as u32; self.set(t, v) }
            33 => { let v = m.i16(at) as u32; self.set(t, v) }
            34 => { let v = m.load_left(at, b); self.set(t, v) }
            35 => { let v = m.u32(at); self.set(t, v) }
            36 => { let v = m.u8(at) as u32; self.set(t, v) }
            37 => { let v = m.u16(at) as u32; self.set(t, v) }
            38 => { let v = m.load_right(at, b); self.set(t, v) }
            40 => m.set8(at, b),
            41 => m.set16(at, b),
            42 => m.store_left(at, b),
            43 => m.set32(at, b),
            46 => m.store_right(at, b),
            47 => {} // the cache
            49 => self.f[t as usize] = m.u32(at),
            57 => m.set32(at, self.f[t as usize]),
            _ => {
                let Some((name, r, ..)) = vector_memory(w) else { return false };
                let at = a.wrapping_add(i & !3);
                match name { "lv_s" => m.lv_s(r, at), "sv_s" => m.sv_s(r, at), "lv_q" => m.lv_q(r, at), "sv_q" => m.sv_q(r, at), "lvl_q" => m.lvl_q(r, at), "lvr_q" => m.lvr_q(r, at), "svl_q" => m.svl_q(r, at), _ => m.svr_q(r, at) }
            }
        }
        true
    }

    /// Remembers where the registers of the caller are put away. False: this reads one of them as if it were something else.
    fn private(&self, away: &mut HashMap<u32, u32>, m: &mut Psp, w: u32) -> bool {
        let (kind, s, t) = (w >> 26, w >> 21 & 31, w >> 16 & 31);
        if let Some((_, _, n, stores)) = vector_memory(w) {
            let at = self.r[s as usize].wrapping_add(w as i16 as u32) & if n == 4 { !15 } else { !3 };
            let mut all = (0..n).map(|k| at.wrapping_add(k * 4));
            if !stores { return !all.any(|a| away.contains_key(&a)) }
            for a in all { away.remove(&a); }
            m.private = u32::MAX;
            return true;
        }
        if !matches!(kind, 32..=38 | 40..=43 | 46 | 49 | 57) { return true }
        let at = self.r[s as usize].wrapping_add(w as i16 as u32) & !3;
        let register = if kind == 49 || kind == 57 { 32 + t } else { t };
        if matches!(kind, 32..=38 | 49) { return away.get(&at).is_none_or(|r| matches!(kind, 35 | 49) && *r == register) }
        let callers = matches!(register, 16..=23 | 28 | 30 | 31 | 52..=63);
        let still = match register { 31 => self.r[31] == BACK, 52..=63 => self.f[t as usize] == LEFT, _ => self.r[t as usize] == LEFT };
        m.private = u32::MAX;
        if matches!(kind, 43 | 57) && s == 29 && callers && still { away.insert(at, register); m.private = at; } else { away.remove(&at); }
        true
    }

    fn float(&mut self, w: u32) -> bool {
        let (kind, t, s, d) = (w >> 21 & 31, w >> 16 & 31, w >> 11 & 31, (w >> 6 & 31) as usize);
        let (x, y) = (fl(self.f[s as usize]), fl(self.f[t as usize]));
        self.vague |= kind == 16 && match w & 63 { 0 => x + y, 1 => x - y, 2 => x * y, 3 => x / y, 4 => x.sqrt(), _ => 0.0 }.is_nan();
        match (kind, w & 63) {
            (0, _) => self.set(t, self.f[s as usize]),
            (4, _) => self.f[s as usize] = self.r[t as usize],
            (16, 48..) => self.yes = compare(w & 15, x, y),
            (16, n) => self.f[d] = match n {
                0 => (x + y).to_bits(),
                1 => (x - y).to_bits(),
                2 => (x * y).to_bits(),
                3 => (x / y).to_bits(),
                4 => x.sqrt().to_bits(),
                5 => self.f[s as usize] & 0x7FFF_FFFF,
                6 => self.f[s as usize],
                7 => self.f[s as usize] ^ 0x8000_0000,
                12 => round_w(x),
                13 => trunc_w(x),
                14 => ceil_w(x),
                15 => floor_w(x),
                36 => round_w(x),
                _ => return false,
            },
            (20, 32) => self.f[d] = (self.f[s as usize] as i32 as f32).to_bits(),
            _ => return false,
        }
        true
    }

    /// Where an instruction goes on. None: it is no jump.
    fn flow(&self, v: &Vector, w: u32, pc: u32) -> Option<Flow> {
        let (s, t) = (self.r[(w >> 21 & 31) as usize], self.r[(w >> 16 & 31) as usize]);
        let near = pc.wrapping_add(4).wrapping_add((w as i16 as i32 as u32) << 2);
        let far = pc & 0xF000_0000 | (w & 0x03FF_FFFF) << 2;
        let next = pc.wrapping_add(8);
        let (yes, likely) = match (w >> 26, w >> 16 & 31, w & 63) {
            (0, _, 8) => return Some(Flow::To(s)),
            (0, _, 9) => return Some(Flow::Call(s, w >> 11 & 31)),
            (1, k @ (0 | 2), _) => ((s as i32) < 0, k == 2),
            (1, k @ (1 | 3), _) => (s as i32 >= 0, k == 3),
            (1, 17, _) if w >> 21 & 31 == 0 => return Some(Flow::Call(near, 31)),
            (2, ..) => return Some(Flow::To(far)),
            (3, ..) => return Some(Flow::Call(far, 31)),
            (4 | 20, ..) => (s == t, w >> 26 == 20),
            (5 | 21, ..) => (s != t, w >> 26 == 21),
            (6 | 22, ..) => (s as i32 <= 0, w >> 26 == 22),
            (7 | 23, ..) => (s as i32 > 0, w >> 26 == 23),
            (17, k @ 0..=3, _) if w >> 21 & 31 == 8 => (self.yes == (k & 1 == 1), k >= 2),
            (18, k, _) if w >> 21 & 31 == 8 => (v.flag(k >> 2) == (k & 1 == 1), k & 2 != 0),
            _ => return None,
        };
        Some(if yes { Flow::To(near) } else if likely { Flow::Skip } else { Flow::To(next) })
    }

    /// Runs the function at `pc` until it goes back. `seen` gets the places that it went through. `goes_away` says which addresses belong to other functions.
    pub fn run(&mut self, m: &mut Psp, most: u32, goes_away: &dyn Fn(u32) -> bool, seen: &mut dyn FnMut(u32)) -> End {
        self.r[31] = BACK;
        self.r[29] = m.sp;
        self.r[26] = m.k0;
        let mut away = HashMap::new();
        for _ in 0..most {
            let pc = self.pc;
            seen(pc);
            let w = m.u32(pc);
            if let Some(a) = m.fault { return End::Fault(a) }
            let Some(flow) = self.flow(&m.v, w, pc) else {
                if !self.private(&mut away, m, w) { return End::Private(pc) }
                if !self.plain(m, w) { return End::Unknown(pc, w) }
                if let Some(a) = m.fault { return End::Fault(a) }
                self.pc = pc + 4;
                continue;
            };
            if let Flow::Call(_, link) = flow { self.set(link, pc + 8) }
            if !matches!(flow, Flow::Skip) {
                let beside = m.u32(pc + 4);
                if !self.private(&mut away, m, beside) { return End::Private(pc + 4) }
                if self.flow(&m.v, beside, pc + 4).is_some() || !self.plain(m, beside) { return End::Unknown(pc + 4, beside) }
                if let Some(a) = m.fault { return End::Fault(a) }
            }
            match flow {
                Flow::On | Flow::Skip => self.pc = pc + 8,
                Flow::To(to) if to == BACK => return End::Back,
                Flow::To(to) if goes_away(to) => { // the other function goes back to where this one would
                    self.call(m, to);
                    return if self.r[31] == BACK { End::Back } else { End::Unknown(pc, w) };
                }
                Flow::To(to) => self.pc = to,
                Flow::Call(to, _) => { self.call(m, to); self.pc = pc + 8; }
            }
        }
        End::Endless
    }

    fn call(&mut self, m: &mut Psp, to: u32) {
        let answer = m.call_bits(to, &self.r[4..12], &self.f[12..20]);
        for n in (1..16).chain([24, 25]) { self.r[n] = LEFT }
        self.f[..20].fill(LEFT);
        (self.hi, self.lo) = (LEFT, LEFT);
        (self.r[2], self.r[3], self.f[0]) = (answer.v0, answer.v1, answer.f0);
    }
}

// ---- The comparison ----

/// What a run left behind.
#[derive(Debug, PartialEq)]
pub struct Left { pub answer: Answer, pub calls: Vec<Call>, pub memory: BTreeMap<u32, u8>, pub vectors: Vec<u32> }

/// Which parts of the answer count: v0, v1, f0, and which registers of the vector processor.
pub type Gives = (bool, bool, bool, u128);

fn left(m: &mut Psp, a: Answer, gives: Gives) -> Left {
    let mut fresh = Psp::new(m.base.clone(), m.seed);
    let mut memory = BTreeMap::new();
    for (page, now) in &m.pages {
        let start = page * PAGE;
        let was = fresh.page(start).unwrap();
        let was = unsafe { std::slice::from_raw_parts(was, PAGE as usize) };
        if was != &now[..] {
            memory.extend((0..PAGE).filter(|i| was[*i as usize] != now[*i as usize]).map(|i| (start + i, now[i as usize])).filter(|x| !(STACK - OWN..STACK).contains(&x.0)));
        }
    }
    Left { answer: Answer { v0: if gives.0 { a.v0 } else { 0 }, v1: if gives.1 { a.v1 } else { 0 }, f0: if gives.2 { number_or_not(a.f0) } else { 0 } }, calls: std::mem::take(&mut m.calls), memory, vectors: m.v.those(gives.3) }
}

/// The arguments of a run.
pub fn arguments(base: &Base, seed: u64) -> ([u32; 8], [u32; 8]) {
    let float = |i: u64| { let r = mix(seed ^ i << 40); match r % 5 { 0 => 0.0, 1 => 1.0, _ => ((r >> 8) % 4001) as f32 / 16.0 - 125.0 } };
    (std::array::from_fn(|i| invent(base, seed, 0xA000_0000_0000 + i as u64)), std::array::from_fn(|i| float(i as u64 + 1).to_bits()))
}

/// Runs the original with the inputs of this seed. An error says why this cannot be compared.
pub fn original(base: &std::sync::Arc<Base>, address: u32, takes: (u8, u8), gives: Gives, seed: u64, goes_away: &dyn Fn(u32) -> bool, seen: &mut dyn FnMut(u32)) -> Result<Left, End> {
    let (mut m, mut cpu) = (Psp::new(base.clone(), seed), Cpu::new());
    let (a, f) = arguments(base, seed);
    cpu.r[0] = 0;
    cpu.r[4..4 + takes.0 as usize].copy_from_slice(&a[..takes.0 as usize]);
    cpu.f[12..12 + takes.1 as usize].copy_from_slice(&f[..takes.1 as usize]);
    cpu.pc = address;
    let before = cpu.clone();
    match cpu.run(&mut m, 200_000, goes_away, seen) {
        End::Back if cpu.vague => return Err(End::Vague),
        End::Back => {}
        other => return Err(other),
    }
    let kept = |n: usize| cpu.r[n] == if n == 29 { STACK } else { before.r[n] };
    if !(16..24).chain([28, 29, 30]).all(kept) || cpu.f[20..] != before.f[20..] { return Err(End::Unknown(address, 0)) } // it changes what belongs to its caller
    Ok(left(&mut m, Answer { v0: cpu.r[2], v1: cpu.r[3], f0: cpu.f[0] }, gives))
}

/// One function and the inputs that it is compared with, as psp_calls.rs of the pipeline wrote them down.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan { pub address: u32, pub takes: (u8, u8), pub gives: Gives, pub numbers: Vec<u32>, pub seeds: Vec<u64> }

/// The plans of a card, and what they share: the file with the memory, the variables in it, the other functions and what these take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plans { pub ram: String, pub variables: Vec<(u32, u32)>, pub takes: Takes, pub vectors: Vectors, pub plans: Vec<Plan> }

impl Plans {
    pub fn text(&self) -> String {
        let list = |x: Vec<String>| x.join(" ");
        let mut out = format!("ram\t{}\nvariables\t{}\n", self.ram, list(self.variables.iter().map(|v| format!("{} {}", v.0, v.1)).collect()));
        out += &format!("takes\t{}\n", list(self.takes.iter().map(|(a, t)| format!("{a} {} {}", t.0, t.1)).collect()));
        out += &format!("vectors\t{}\n", list(self.vectors.iter().map(|(a, v)| format!("{a} {} {}", v.0, v.1)).collect()));
        for p in &self.plans {
            let bits = p.gives.0 as u32 | (p.gives.1 as u32) << 1 | (p.gives.2 as u32) << 2;
            out += &format!("function\t{} {} {} {bits} {}\nnumbers\t{}\nseeds\t{}\n", p.address, p.takes.0, p.takes.1, p.gives.3, list(p.numbers.iter().map(u32::to_string).collect()), list(p.seeds.iter().map(u64::to_string).collect()));
        }
        out
    }

    pub fn read(text: &str) -> Plans {
        let mut all = Plans::default();
        for (kind, rest) in text.lines().filter_map(|x| x.split_once('\t')) {
            let n: Vec<u128> = if kind == "ram" { vec![] } else { rest.split_whitespace().map(|x| x.parse().unwrap()).collect() };
            match kind {
                "ram" => all.ram = rest.into(),
                "variables" => all.variables = n.chunks(2).map(|x| (x[0] as u32, x[1] as u32)).collect(),
                "takes" => all.takes = n.chunks(3).map(|x| (x[0] as u32, (x[1] as u8, x[2] as u8))).collect(),
                "vectors" => all.vectors = n.chunks(3).map(|x| (x[0] as u32, (x[1], x[2]))).collect(),
                "function" => all.plans.push(Plan { address: n[0] as u32, takes: (n[1] as u8, n[2] as u8), gives: (n[3] & 1 != 0, n[3] & 2 != 0, n[3] & 4 != 0, n[4]), ..Plan::default() }),
                "numbers" => all.plans.last_mut().unwrap().numbers = n.iter().map(|x| *x as u32).collect(),
                "seeds" => all.plans.last_mut().unwrap().seeds = n.iter().map(|x| *x as u64).collect(),
                _ => panic!("the record has an odd line: {kind}"),
            }
        }
        all
    }
}

pub struct Check { base: std::sync::Arc<Base>, plan: Plan }

impl Check {
    pub fn new(record: &str, address: u32) -> Check {
        let read = |x: &str| std::fs::read(x).unwrap_or_else(|e| panic!("{x}: {e}"));
        let all = Plans::read(&String::from_utf8(read(record)).unwrap());
        let plan = all.plans.into_iter().find(|p| p.address == address).expect("the record does not have this function");
        assert!(!plan.seeds.is_empty(), "the record has no inputs for this function");
        Check { base: std::sync::Arc::new(Base { ram: read(&all.ram).into(), variables: all.variables, numbers: plan.numbers.clone(), takes: all.takes, vectors: all.vectors }), plan }
    }

    /// Compares the port with the original for all these seeds.
    pub fn run(&self, name: &str, port: impl Fn(&mut Psp, &[u32; 8], &[f32; 8]) -> Answer) {
        let Plan { address, takes, gives, .. } = self.plan;
        for &seed in &self.plan.seeds {
            let want = original(&self.base, address, takes, gives, seed, &|a| a != address && self.base.takes.contains_key(&a), &mut |_| {}).unwrap_or_else(|e| panic!("{name}, seed {seed}: the original does not run any more: {e:?}"));
            let mut m = Psp::new(self.base.clone(), seed);
            let (a, f) = arguments(&self.base, seed);
            let answer = port(&mut m, &a, &f.map(f32::from_bits));
            if let Some(at) = m.fault { panic!("{name}, seed {seed}: the port uses the address 0x{at:08x}, where there is no memory. Arguments {a:x?}") }
            let got = left(&mut m, answer, gives);
            assert!(m.sp == STACK, "{name}, seed {seed}: the port does not put m.sp back");
            if got == want { continue }
            for (i, (g, w)) in got.calls.iter().zip(&want.calls).enumerate() {
                assert!(g.same(w), "{name}, seed {seed}: call {} differs. The port: {g:x?}, the original: {w:x?}", i + 1);
            }
            assert!(got.calls.len() == want.calls.len(), "{name}, seed {seed}: the port makes {} calls, the original {}", got.calls.len(), want.calls.len());
            assert!(got.answer == want.answer, "{name}, seed {seed}: the port gives {:x?}, the original {:x?}. Arguments {a:x?}", got.answer, want.answer);
            for (i, (g, w)) in got.vectors.iter().zip(&want.vectors).enumerate().filter(|x| x.1.0 != x.1.1) {
                let r = (0..128).filter(|r| gives.3 >> r & 1 == 1).nth(i).unwrap();
                panic!("{name}, seed {seed}: {} of the vector processor differs. The port: {g:x}, the original: {w:x}", register(1, r, false));
            }
            let Some(at) = got.memory.keys().chain(want.memory.keys()).filter(|k| got.memory.get(k) != want.memory.get(k)).min() else { continue };
            panic!("{name}, seed {seed}: the memory at 0x{at:08x} differs. The port: {:x?}, the original: {:x?} (None: not changed). Arguments {a:x?}", got.memory.get(at), want.memory.get(at));
        }
    }
}
