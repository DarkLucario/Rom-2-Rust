// Ranges of numbers, sets and maps of them as Boost's interval library has them, and walking backwards.

/// From `lo` up to, but without, `hi`.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct CppSpan<K> {
    pub lo: K,
    pub hi: K,
}

impl<K: PartialOrd + Copy> CppSpan<K> {
    /// `bounds` are the numbers that Boost gives them. Only 2, with its first and without its last number, is here.
    pub fn bound(lo: K, hi: K, bounds: u8) -> Self {
        assert!(bounds == 2, "a range with other bounds");
        Self { lo, hi }
    }
    pub fn empty(&self) -> bool {
        self.hi <= self.lo
    }
    pub fn both(&self, other: &Self) -> Self {
        let lo = if self.lo < other.lo { other.lo } else { self.lo };
        let hi = if other.hi < self.hi { other.hi } else { self.hi };
        if hi <= lo { Self { lo: hi, hi } } else { Self { lo, hi } }
    }
    pub fn holds(&self, at: &K) -> bool {
        self.lo <= *at && *at < self.hi
    }
    pub fn covers(&self, other: &Self) -> bool {
        other.empty() || self.lo <= other.lo && other.hi <= self.hi
    }
}

/// Ranges that meet somewhere count as the same key.
pub struct CppApart;
impl<K: PartialOrd> CppOrder<CppSpan<K>> for CppApart {
    fn first(a: &CppSpan<K>, b: &CppSpan<K>) -> bool {
        a.hi <= b.lo
    }
}

/// `boost::icl::interval_set`: ranges that touch become one.
pub struct CppSpans<K> {
    all: CppSet<CppSpan<K>, CppApart>,
}

impl<K> Default for CppSpans<K> {
    fn default() -> Self {
        Self { all: Default::default() }
    }
}
impl<K: PartialOrd + Copy> Clone for CppSpans<K> {
    fn clone(&self) -> Self {
        Self { all: self.all.clone() }
    }
}
impl<K: PartialOrd + Copy> PartialEq for CppSpans<K> {
    fn eq(&self, other: &Self) -> bool {
        self.all == other.all
    }
}
impl<K: PartialOrd + Copy> From<CppSpan<K>> for CppSpans<K> {
    fn from(one: CppSpan<K>) -> Self {
        let mut new = Self::default();
        new.add(one);
        new
    }
}

impl<K: PartialOrd + Copy> CppSpans<K> {
    pub fn begin(&self) -> CppAt<CppSpan<K>> { self.all.begin() }
    pub fn end(&self) -> CppAt<CppSpan<K>> { self.all.end() }
    pub fn empty(&self) -> bool { self.all.empty() }
    pub fn clear(&mut self) { self.all.clear(); }
    /// How many ranges there are.
    pub fn count(&self) -> u64 { self.all.size() }
    pub fn each(&self) -> impl Iterator<Item = &CppSpan<K>> { self.all.each() }
    pub fn find(&self, of: &CppSpan<K>) -> CppAt<CppSpan<K>> { self.all.find(of) }
    /// The range in which this number is.
    pub fn find_one(&self, at: &K) -> CppAt<CppSpan<K>> {
        let (mut i, end) = (self.begin(), self.end());
        while i != end && !unsafe { (*i.get()).holds(at) } { i = i.next(); }
        i
    }
    pub fn lower_bound(&self, of: &CppSpan<K>) -> CppAt<CppSpan<K>> { self.all.lower_bound(of) }
    pub fn upper_bound(&self, of: &CppSpan<K>) -> CppAt<CppSpan<K>> { self.all.upper_bound(of) }
    pub fn equal_range(&self, of: &CppSpan<K>) -> (CppAt<CppSpan<K>>, CppAt<CppSpan<K>>) { self.all.equal_range(of) }
    pub fn erase_at(&mut self, at: CppAt<CppSpan<K>>) -> CppAt<CppSpan<K>> { self.all.erase(at) }
    pub fn add(&mut self, mut of: CppSpan<K>) -> CppAt<CppSpan<K>> {
        if of.empty() { return self.end(); }
        let (mut from, mut to) = self.equal_range(&of);
        if from != self.begin() && unsafe { (*from.prev().get()).hi == of.lo } { from = from.prev(); }
        if to != self.end() && unsafe { (*to.get()).lo == of.hi } { to = to.next(); }
        if from != to {
            let (a, b) = unsafe { (*from.get(), *to.prev().get()) };
            if from.next() == to && a.covers(&of) { return from; }
            if a.lo < of.lo { of.lo = a.lo; }
            if of.hi < b.hi { of.hi = b.hi; }
            self.all.erase_until(from, to);
        }
        self.all.put(of).0
    }
    pub fn take(&mut self, of: &CppSpan<K>) {
        if of.empty() { return; }
        let (from, to) = self.equal_range(of);
        if from == to { return; }
        let (a, b) = unsafe { (*from.get(), *to.prev().get()) };
        self.all.erase_until(from, to);
        for rest in [CppSpan { lo: a.lo, hi: of.lo }, CppSpan { lo: of.hi, hi: b.hi }] {
            if !rest.empty() { self.all.put(rest); }
        }
    }
    pub fn add_all(&mut self, of: &Self) {
        for one in of.each().copied().collect::<Vec<_>>() { self.add(one); }
    }
    pub fn take_all(&mut self, of: &Self) {
        for one in of.each().copied().collect::<Vec<_>>() { self.take(&one); }
    }
    pub fn both(&self, of: &CppSpan<K>) -> Self {
        let mut new = Self::default();
        for one in self.each() { new.add(one.both(of)); }
        new
    }
    pub fn both_all(&self, of: &Self) -> Self {
        let mut new = Self::default();
        for one in of.each() { new.add_all(&self.both(one)); }
        new
    }
    pub fn covers(&self, of: &CppSpan<K>) -> bool {
        of.empty() || { let at = self.find(of); at != self.end() && unsafe { (*at.get()).covers(of) } }
    }
    pub fn covers_all(&self, of: &Self) -> bool {
        of.each().all(|one| self.covers(one))
    }
    pub fn meets(&self, of: &CppSpan<K>) -> bool {
        !of.empty() && self.find(of) != self.end()
    }
}

/// `boost::icl::interval_map`, which keeps no value that is like a new one.
pub struct CppSpanMap<K, V> {
    all: CppMap<CppSpan<K>, V, CppApart>,
}

impl<K, V> Default for CppSpanMap<K, V> {
    fn default() -> Self {
        Self { all: Default::default() }
    }
}
impl<K: PartialOrd + Copy, V: Clone> Clone for CppSpanMap<K, V> {
    fn clone(&self) -> Self {
        Self { all: self.all.clone() }
    }
}

impl<K: PartialOrd + Copy, V: Clone + Default + CppHash> CppSpanMap<K, V> {
    pub fn begin(&self) -> CppAt<(CppSpan<K>, V)> { self.all.begin() }
    pub fn end(&self) -> CppAt<(CppSpan<K>, V)> { self.all.end() }
    pub fn empty(&self) -> bool { self.all.empty() }
    pub fn clear(&mut self) { self.all.clear(); }
    pub fn count(&self) -> u64 { self.all.size() }
    pub fn each(&self) -> impl Iterator<Item = &(CppSpan<K>, V)> { self.all.each() }
    pub fn find(&self, of: &CppSpan<K>) -> CppAt<(CppSpan<K>, V)> { self.all.find(of) }
    pub fn find_one(&self, at: &K) -> CppAt<(CppSpan<K>, V)> {
        let (mut i, end) = (self.begin(), self.end());
        while i != end && !unsafe { (*i.get()).0.holds(at) } { i = i.next(); }
        i
    }
    pub fn lower_bound(&self, of: &CppSpan<K>) -> CppAt<(CppSpan<K>, V)> { self.all.lower_bound(of) }
    pub fn upper_bound(&self, of: &CppSpan<K>) -> CppAt<(CppSpan<K>, V)> { self.all.upper_bound(of) }
    pub fn equal_range(&self, of: &CppSpan<K>) -> (CppAt<(CppSpan<K>, V)>, CppAt<(CppSpan<K>, V)>) { self.all.equal_range(of) }
    pub fn erase_at(&mut self, at: CppAt<(CppSpan<K>, V)>) -> CppAt<(CppSpan<K>, V)> { self.all.erase(at) }
    /// Puts a range where nothing is, and makes it one with a neighbour that has the same value.
    fn put(&mut self, mut of: CppSpan<K>, value: V) {
        if of.empty() || value.cpp_same(&V::default()) { return; }
        let next = self.all.lower_bound(&of);
        if next != self.end() && unsafe { (*next.get()).0.lo == of.hi && (*next.get()).1.cpp_same(&value) } {
            of.hi = unsafe { (*next.get()).0.hi };
            self.all.erase(next);
        }
        let next = self.all.lower_bound(&of);
        if next != self.begin() && unsafe { (*next.prev().get()).0.hi == of.lo && (*next.prev().get()).1.cpp_same(&value) } {
            of.lo = unsafe { (*next.prev().get()).0.lo };
            self.all.erase(next.prev());
        }
        self.all.put((of, value));
    }
    /// Takes out what is in the range, cut to it.
    fn cut(&mut self, of: &CppSpan<K>) -> Vec<(CppSpan<K>, V)> {
        if of.empty() { return Vec::new(); }
        let (from, to) = self.equal_range(of);
        let had: Vec<(CppSpan<K>, V)> = cpp_between(from, to).collect();
        self.all.erase_until(from, to);
        for (at, value) in &had {
            for rest in [CppSpan { lo: at.lo, hi: of.lo }, CppSpan { lo: of.hi, hi: at.hi }] {
                if !rest.empty() { self.all.put((rest, value.clone())); }
            }
        }
        had.into_iter().map(|(at, value)| (at.both(of), value)).collect()
    }
    pub fn take(&mut self, of: &CppSpan<K>) {
        self.cut(of);
    }
    pub fn set(&mut self, of: CppSpan<K>, value: V) {
        self.cut(&of);
        self.put(of, value);
    }
    /// `with` puts the new value to the one that is there.
    pub fn add(&mut self, of: CppSpan<K>, value: V, with: impl Fn(&mut V, &V)) {
        if of.empty() || value.cpp_same(&V::default()) { return; }
        let mut lo = of.lo;
        for (at, mut had) in self.cut(&of) {
            self.put(CppSpan { lo, hi: at.lo }, value.clone());
            with(&mut had, &value);
            self.put(at, had);
            lo = at.hi;
        }
        self.put(CppSpan { lo, hi: of.hi }, value);
    }
    pub fn covers(&self, of: &CppSpan<K>) -> bool {
        if of.empty() { return true; }
        let (mut at, end) = self.equal_range(of);
        let mut lo = of.lo;
        while at != end {
            let here = unsafe { (*at.get()).0 };
            if lo < here.lo { return false; }
            lo = here.hi;
            at = at.next();
        }
        of.hi <= lo
    }
    pub fn meets(&self, of: &CppSpan<K>) -> bool {
        !of.empty() && self.find(of) != self.end()
    }
}

/// `std::reverse_iterator`: shows what lies before the place it keeps.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct CppBack<P>(pub P);

impl<P: CppPlace> CppBack<P> {
    pub fn get(self) -> *mut P::Of {
        self.0.before().here()
    }
    pub fn next(self) -> Self {
        Self(self.0.before())
    }
    pub fn prev(self) -> Self {
        Self(self.0.after())
    }
    pub fn by(mut self, n: i64) -> Self {
        for _ in 0..n.unsigned_abs() {
            self = if n > 0 { self.next() } else { self.prev() };
        }
        self
    }
    pub fn until(mut self, end: Self) -> i64 {
        let mut n = 0;
        while self != end {
            self = self.next();
            n += 1;
        }
        n
    }
}
impl<P: CppPlace> CppPlace for CppBack<P> {
    type Of = P::Of;
    fn here(self) -> *mut P::Of {
        self.get()
    }
    fn after(self) -> Self {
        self.next()
    }
    fn before(self) -> Self {
        self.prev()
    }
}

/// `boost::iterator_range`
#[derive(Clone, Copy, Default, PartialEq)]
pub struct CppRange<P>(pub P, pub P);

/// `std::bitset<N>` in `W` parts.
#[derive(Clone, Copy, PartialEq)]
pub struct CppBits<const N: usize, const W: usize>(pub [u64; W]);

/// One bit of it, as `bits[i]` gives it.
#[derive(Clone, Copy)]
pub struct CppBit(*mut u64, u32);

impl<const N: usize, const W: usize> Default for CppBits<N, W> {
    fn default() -> Self {
        Self([0; W])
    }
}
impl<const N: usize, const W: usize> CppBits<N, W> {
    pub fn new(of: u64) -> Self {
        let mut new = Self([0; W]);
        if W > 0 { new.0[0] = of; }
        new.cut()
    }
    fn cut(mut self) -> Self {
        if N % 64 != 0 { self.0[N / 64] &= (1 << (N % 64)) - 1; }
        self
    }
    pub fn test(&self, i: u64) -> bool {
        assert!(i < N as u64, "std::out_of_range: no such bit");
        self.0[i as usize / 64] >> (i % 64) & 1 != 0
    }
    pub fn put(&mut self, i: u64, on: bool) {
        assert!(i < N as u64, "std::out_of_range: no such bit");
        CppBit::of(self, i).put(on);
    }
    pub fn all(on: bool) -> Self {
        Self([if on { u64::MAX } else { 0 }; W]).cut()
    }
    pub fn count(&self) -> u64 {
        self.0.iter().map(|w| w.count_ones() as u64).sum()
    }
    pub fn with(&self, other: &Self, how: impl Fn(u64, u64) -> u64) -> Self {
        Self(std::array::from_fn(|i| how(self.0[i], other.0[i]))).cut()
    }
    pub fn turned(&self) -> Self {
        self.with(self, |a, _| !a)
    }
    pub fn moved(&self, by: i64) -> Self {
        let mut new = Self([0; W]);
        for i in 0..N as i64 {
            if (0..N as i64).contains(&(i - by)) && self.test((i - by) as u64) { new.put(i as u64, true); }
        }
        new
    }
}
impl CppBit {
    pub fn of<const N: usize, const W: usize>(bits: *mut CppBits<N, W>, i: u64) -> Self {
        Self(unsafe { (&raw mut (*bits).0).cast::<u64>().add(i as usize / 64) }, (i % 64) as u32)
    }
    pub fn get(&self) -> bool {
        unsafe { *self.0 >> self.1 & 1 != 0 }
    }
    pub fn put(&self, on: bool) {
        unsafe { *self.0 = *self.0 & !(1 << self.1) | (on as u64) << self.1 }
    }
}
impl Default for CppBit {
    fn default() -> Self {
        Self(std::ptr::null_mut(), 0)
    }
}
