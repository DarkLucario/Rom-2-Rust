//! The same random numbers as Python's `random.Random(seed)`, and the few other ways of Python to count that decide a result.
use indexmap::IndexMap;
use std::hash::Hash;

/// The Mersenne Twister.
pub struct Chance {
    state: [u32; 624],
    at: usize,
}

impl Chance {
    pub fn new(seed: u32) -> Chance {
        let mut s = [0u32; 624];
        s[0] = 19650218;
        for i in 1..624 {
            s[i] = 1812433253u32.wrapping_mul(s[i - 1] ^ s[i - 1] >> 30).wrapping_add(i as u32);
        }
        let mut i = 1;
        for _ in 0..624 {
            s[i] = (s[i] ^ (s[i - 1] ^ s[i - 1] >> 30).wrapping_mul(1664525)).wrapping_add(seed);
            i += 1;
            if i == 624 {
                s[0] = s[623];
                i = 1;
            }
        }
        for _ in 0..623 {
            s[i] = (s[i] ^ (s[i - 1] ^ s[i - 1] >> 30).wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i == 624 {
                s[0] = s[623];
                i = 1;
            }
        }
        s[0] = 0x8000_0000;
        Chance { state: s, at: 624 }
    }

    fn next(&mut self) -> u32 {
        if self.at == 624 {
            for i in 0..624 {
                let y = self.state[i] & 0x8000_0000 | self.state[(i + 1) % 624] & 0x7FFF_FFFF;
                self.state[i] = self.state[(i + 397) % 624] ^ y >> 1 ^ if y & 1 == 1 { 0x9908_B0DF } else { 0 };
            }
            self.at = 0;
        }
        let mut y = self.state[self.at];
        self.at += 1;
        y ^= y >> 11;
        y ^= y << 7 & 0x9D2C_5680;
        y ^= y << 15 & 0xEFC6_0000;
        y ^ y >> 18
    }

    /// From 0 up to, but not with, `n`.
    pub fn below(&mut self, n: usize) -> usize {
        let bits = usize::BITS - n.leading_zeros();
        loop {
            let r = (self.next() >> (32 - bits)) as usize;
            if r < n {
                return r;
            }
        }
    }

    /// Both ends are possible.
    pub fn from_to(&mut self, a: usize, b: usize) -> usize {
        a + self.below(b - a + 1)
    }

    pub fn one<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    /// `k` different ones.
    pub fn some<T: Clone>(&mut self, all: &[T], k: usize) -> Vec<T> {
        let n = all.len();
        let room = if k > 5 { 21 + 4usize.pow((((k * 3) as f64).ln() / 4f64.ln()).ceil() as u32) } else { 21 };
        if n <= room {
            let mut pool = all.to_vec();
            return (0..k).map(|i| { let j = self.below(n - i); let x = pool[j].clone(); pool[j] = pool[n - i - 1].clone(); x }).collect();
        }
        let mut taken = std::collections::HashSet::new();
        (0..k).map(|_| loop {
            let j = self.below(n);
            if taken.insert(j) {
                break all[j].clone();
            }
        }).collect()
    }
}

/// The sum of numbers with a fraction, with what each step loses added at the end.
pub fn sum(all: impl IntoIterator<Item = f64>) -> f64 {
    sum_and(all, &[])
}

/// The same with whole numbers at the end, for which Python does not count the loss.
pub fn sum_and(all: impl IntoIterator<Item = f64>, whole: &[f64]) -> f64 {
    let (mut total, mut lost) = (0.0f64, 0.0);
    for x in all {
        let t = total + x;
        lost += if total.abs() >= x.abs() { (total - t) + x } else { (x - t) + total };
        total = t;
    }
    for x in whole {
        total += x;
    }
    if lost != 0.0 && lost.is_finite() { total + lost } else { total }
}

/// How often each thing came, in the order in which they came first.
#[derive(Clone, Debug)]
pub struct Count<K: Hash + Eq>(pub IndexMap<K, f64>);

impl<K: Hash + Eq> Default for Count<K> {
    fn default() -> Self {
        Count(IndexMap::new())
    }
}

impl<K: Hash + Eq + Copy> Count<K> {
    pub fn of(all: impl IntoIterator<Item = K>) -> Self {
        let mut c = Count::default();
        all.into_iter().for_each(|x| c.add(x, 1.0));
        c
    }

    pub fn add(&mut self, k: K, n: f64) {
        *self.0.entry(k).or_default() += n;
    }

    pub fn get(&self, k: K) -> f64 {
        self.0.get(&k).copied().unwrap_or(0.0)
    }

    pub fn total(&self) -> f64 {
        sum(self.0.values().copied())
    }

    /// The most frequent first. Of equal ones the one that came first.
    pub fn most(&self) -> Vec<(K, f64)> {
        let mut all: Vec<(K, f64)> = self.0.iter().map(|(k, n)| (*k, *n)).collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        all
    }

    pub fn first(&self) -> Option<(K, f64)> {
        self.0.iter().map(|(k, n)| (*k, *n)).reduce(|a, b| if b.1 > a.1 { b } else { a })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_as_in_python() {
        let code = "import random\nfor s in (0, 1, 5):\n r = random.Random(s)\n print([r.randint(8, 70) for _ in range(700)], [r.choice(range(17)) for _ in range(9)], r.sample(range(30), 24), r.sample(range(5000), 200), r.sample(range(9), 4), r.sample(range(90), 5))";
        let done = crate::leash::Program::new("python").args(["-I", "-c", code]).out(crate::leash::Out::Kept).run().unwrap();
        let said: Vec<String> = String::from_utf8(done.out).unwrap().lines().map(str::to_owned).collect();
        let all = |n: usize| (0..n).collect::<Vec<_>>();
        for (s, line) in [0, 1, 5].into_iter().zip(&said) {
            let mut r = Chance::new(s);
            let a: Vec<usize> = (0..700).map(|_| r.from_to(8, 70)).collect();
            let b: Vec<usize> = (0..9).map(|_| r.one(&all(17))).collect();
            let mine = format!("{a:?} {b:?} {:?} {:?} {:?} {:?}", r.some(&all(30), 24), r.some(&all(5000), 200), r.some(&all(9), 4), r.some(&all(90), 5));
            assert_eq!(&mine, line);
        }
        assert_eq!(said.len(), 3);
        assert_eq!(sum([1e16, 1.0, -1e16]), 1.0);
        assert_eq!(Count::of("abcbc".chars()).first(), Some(('b', 2.0)));
    }
}
