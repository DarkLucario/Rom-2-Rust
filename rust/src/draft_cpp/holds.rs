
// The containers of C++. What lies in them never moves, and a place in them (an iterator) stays good
// while its element is there, for programs keep both.

/// `<`, as `std::less` has it.
pub trait CppLess {
    fn cpp_less(&self, other: &Self) -> bool;
}

/// `std::hash` and `==`.
pub trait CppHash {
    fn cpp_hash(&self) -> u64;
    fn cpp_same(&self, other: &Self) -> bool;
}

/// What puts the keys in their order.
pub trait CppOrder<K> {
    fn first(a: &K, b: &K) -> bool;
}

/// `std::less` and `std::hash`, which C++ takes when nothing is said.
pub struct CppUsual;

/// `std::greater`
pub struct CppTurned;

impl<K: CppLess> CppOrder<K> for CppUsual {
    fn first(a: &K, b: &K) -> bool {
        a.cpp_less(b)
    }
}

impl<K: CppLess> CppOrder<K> for CppTurned {
    fn first(a: &K, b: &K) -> bool {
        b.cpp_less(a)
    }
}

fn cpp_mix(all: u64, one: u64) -> u64 {
    (all.rotate_left(5) ^ one).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

macro_rules! cpp_keys {
    ($($t:ty)*) => { $(
        impl CppLess for $t { fn cpp_less(&self, other: &Self) -> bool { self < other } }
        impl CppHash for $t {
            fn cpp_hash(&self) -> u64 { cpp_mix(0, *self as u64) }
            fn cpp_same(&self, other: &Self) -> bool { self == other }
        }
    )* };
}
cpp_keys!(bool u8 i8 u16 i16 u32 i32 u64 i64 usize isize);

macro_rules! cpp_floats {
    ($($t:ty)*) => { $(
        impl CppLess for $t { fn cpp_less(&self, other: &Self) -> bool { self < other } }
        impl CppHash for $t {
            // 0.0 and -0.0 are the same.
            fn cpp_hash(&self) -> u64 { cpp_mix(0, (*self + 0.0).to_bits() as u64) }
            fn cpp_same(&self, other: &Self) -> bool { self == other }
        }
    )* };
}
cpp_floats!(f32 f64);

macro_rules! cpp_pointers {
    ($($t:ty)*) => { $(
        impl<T> CppLess for $t { fn cpp_less(&self, other: &Self) -> bool { self.addr() < other.addr() } }
        impl<T> CppHash for $t {
            fn cpp_hash(&self) -> u64 { cpp_mix(0, self.addr() as u64) }
            fn cpp_same(&self, other: &Self) -> bool { self.addr() == other.addr() }
        }
    )* };
}
cpp_pointers!(*mut T *const T);

macro_rules! cpp_texts {
    ($($t:ty)*) => { $(
        impl CppLess for $t { fn cpp_less(&self, other: &Self) -> bool { self.as_bytes() < other.as_bytes() } }
        impl CppHash for $t {
            fn cpp_hash(&self) -> u64 { self.as_bytes().iter().fold(0, |h, b| cpp_mix(h, u64::from(*b))) }
            fn cpp_same(&self, other: &Self) -> bool { self.as_bytes() == other.as_bytes() }
        }
    )* };
}
cpp_texts!(String &'static str);

impl<T: CppLess> CppLess for [T] {
    fn cpp_less(&self, other: &Self) -> bool {
        for (a, b) in self.iter().zip(other) {
            if a.cpp_less(b) {
                return true;
            }
            if b.cpp_less(a) {
                return false;
            }
        }
        self.len() < other.len()
    }
}
impl<T: CppHash> CppHash for [T] {
    fn cpp_hash(&self) -> u64 {
        self.iter().fold(self.len() as u64, |h, v| cpp_mix(h, v.cpp_hash()))
    }
    fn cpp_same(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(a, b)| a.cpp_same(b))
    }
}
impl<T: CppLess> CppLess for Vec<T> {
    fn cpp_less(&self, other: &Self) -> bool {
        self[..].cpp_less(&other[..])
    }
}
impl<T: CppHash> CppHash for Vec<T> {
    fn cpp_hash(&self) -> u64 {
        self[..].cpp_hash()
    }
    fn cpp_same(&self, other: &Self) -> bool {
        self[..].cpp_same(&other[..])
    }
}
/// `std::unique_ptr` with a function that takes away what it holds.
pub struct CppHeld<T> {
    at: *mut T,
    end: Option<fn(*mut T)>,
}
impl<T> Default for CppHeld<T> {
    fn default() -> Self {
        Self { at: std::ptr::null_mut(), end: None }
    }
}
impl<T> Clone for CppHeld<T> {
    /// C++ only moves it, so nothing has to be made again.
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl<T> CppHeld<T> {
    pub fn new(at: *mut T, end: Option<fn(*mut T)>) -> Self {
        Self { at, end }
    }
    pub fn get(&self) -> *mut T {
        self.at
    }
    pub fn release(&mut self) -> *mut T {
        std::mem::replace(&mut self.at, std::ptr::null_mut())
    }
    pub fn reset(&mut self, new: *mut T) {
        let old = std::mem::replace(&mut self.at, new);
        if let (false, Some(end)) = (old.is_null(), self.end) {
            end(old);
        }
    }
}
impl<T> Drop for CppHeld<T> {
    fn drop(&mut self) {
        self.reset(std::ptr::null_mut());
    }
}
impl<T: CppLess, const N: usize> CppLess for [T; N] {
    fn cpp_less(&self, other: &Self) -> bool {
        self[..].cpp_less(&other[..])
    }
}
impl<T: CppHash, const N: usize> CppHash for [T; N] {
    fn cpp_hash(&self) -> u64 {
        self[..].cpp_hash()
    }
    fn cpp_same(&self, other: &Self) -> bool {
        self[..].cpp_same(&other[..])
    }
}

macro_rules! cpp_tuples {
    ($([$($n:tt $t:ident)+])*) => { $(
        impl<$($t: CppLess),+> CppLess for ($($t,)+) {
            fn cpp_less(&self, other: &Self) -> bool {
                $(
                    if self.$n.cpp_less(&other.$n) { return true; }
                    if other.$n.cpp_less(&self.$n) { return false; }
                )+
                false
            }
        }
        impl<$($t: CppHash),+> CppHash for ($($t,)+) {
            fn cpp_hash(&self) -> u64 { let h = 0; $(let h = cpp_mix(h, self.$n.cpp_hash());)+ h }
            fn cpp_same(&self, other: &Self) -> bool { $(self.$n.cpp_same(&other.$n))&&+ }
        }
    )* };
}
cpp_tuples!([0 A] [0 A 1 B] [0 A 1 B 2 C] [0 A 1 B 2 C 3 D]);

impl<T> CppLess for CppShared<T> {
    fn cpp_less(&self, other: &Self) -> bool {
        self.get().addr() < other.get().addr()
    }
}
impl<T> CppHash for CppShared<T> {
    fn cpp_hash(&self) -> u64 {
        self.get().cpp_hash()
    }
    fn cpp_same(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}
impl<T> CppLess for CppUnique<T> {
    fn cpp_less(&self, other: &Self) -> bool {
        self.get().addr() < other.get().addr()
    }
}

pub struct CppNode<T> {
    before: *mut CppNode<T>,
    after: *mut CppNode<T>,
    /// The end of a container has none.
    value: std::mem::MaybeUninit<T>,
}

/// A place in a list, a map or a set.
pub struct CppAt<T>(*mut CppNode<T>);

impl<T> Copy for CppAt<T> {}
impl<T> Clone for CppAt<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Default for CppAt<T> {
    fn default() -> Self {
        Self(std::ptr::null_mut())
    }
}
impl<T> PartialEq for CppAt<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
unsafe impl<T> Send for CppAt<T> {}
unsafe impl<T> Sync for CppAt<T> {}

impl<T> CppAt<T> {
    pub fn get(self) -> *mut T {
        unsafe { (&raw mut (*self.0).value).cast() }
    }
    pub fn next(self) -> Self {
        Self(unsafe { (*self.0).after })
    }
    pub fn prev(self) -> Self {
        Self(unsafe { (*self.0).before })
    }
    pub fn by(mut self, n: i64) -> Self {
        for _ in 0..n.unsigned_abs() {
            self = if n > 0 { self.next() } else { self.prev() };
        }
        self
    }
    /// How far it is to a later place.
    pub fn until(mut self, end: Self) -> i64 {
        let mut n = 0;
        while self != end {
            self = self.next();
            n += 1;
        }
        n
    }
}

/// `std::list`, and what the maps and sets keep their elements in.
pub struct CppList<T> {
    /// Made with the first element, so that an empty one costs nothing.
    end: std::cell::Cell<*mut CppNode<T>>,
    len: usize,
}

// As in C++, the program itself has to see to it that threads do not meet in the object.
unsafe impl<T> Send for CppList<T> {}
unsafe impl<T> Sync for CppList<T> {}

impl<T> CppList<T> {
    pub const fn new() -> Self {
        Self { end: std::cell::Cell::new(std::ptr::null_mut()), len: 0 }
    }
    pub fn end(&self) -> CppAt<T> {
        if self.end.get().is_null() {
            let end = Box::into_raw(Box::new(CppNode { before: std::ptr::null_mut(), after: std::ptr::null_mut(), value: std::mem::MaybeUninit::uninit() }));
            unsafe { ((*end).before, (*end).after) = (end, end) };
            self.end.set(end);
        }
        CppAt(self.end.get())
    }
    pub fn begin(&self) -> CppAt<T> {
        self.end().next()
    }
    pub fn size(&self) -> u64 {
        self.len as u64
    }
    pub fn empty(&self) -> bool {
        self.len == 0
    }
    /// Puts it before that place.
    pub fn insert(&mut self, at: CppAt<T>, value: T) -> CppAt<T> {
        let before = at.prev();
        let new = CppAt(Box::into_raw(Box::new(CppNode { before: before.0, after: at.0, value: std::mem::MaybeUninit::new(value) })));
        unsafe { ((*before.0).after, (*at.0).before) = (new.0, new.0) };
        self.len += 1;
        new
    }
    pub fn take(&mut self, at: CppAt<T>) -> T {
        let node = unsafe { Box::from_raw(at.0) };
        unsafe { ((*node.before).after, (*node.after).before) = (node.after, node.before) };
        self.len -= 1;
        unsafe { node.value.assume_init() }
    }
    pub fn erase(&mut self, at: CppAt<T>) -> CppAt<T> {
        let after = at.next();
        drop(self.take(at));
        after
    }
    pub fn erase_until(&mut self, mut at: CppAt<T>, end: CppAt<T>) -> CppAt<T> {
        while at != end {
            at = self.erase(at);
        }
        end
    }
    pub fn clear(&mut self) {
        if self.len > 0 {
            self.erase_until(self.begin(), self.end());
        }
    }
    pub fn push_back(&mut self, value: T) -> *mut T {
        self.insert(self.end(), value).get()
    }
    pub fn push_front(&mut self, value: T) -> *mut T {
        self.insert(self.begin(), value).get()
    }
    pub fn front(&self) -> *mut T {
        self.begin().get()
    }
    pub fn back(&self) -> *mut T {
        self.end().prev().get()
    }
    pub fn pop_back(&mut self) {
        self.erase(self.end().prev());
    }
    pub fn pop_front(&mut self) {
        self.erase(self.begin());
    }
    /// Moves the elements themselves, whose places stay good. `from` may be this list.
    pub unsafe fn splice(at: CppAt<T>, to: *mut Self, from: *mut Self, first: CppAt<T>, end: CppAt<T>) {
        if first == end || at == first || at == end {
            return;
        }
        unsafe {
            let n = first.until(end) as usize;
            let (last, before) = (end.prev(), first.prev());
            ((*before.0).after, (*end.0).before) = (end.0, before.0);
            let left = at.prev();
            ((*left.0).after, (*first.0).before) = (first.0, left.0);
            ((*last.0).after, (*at.0).before) = (at.0, last.0);
            (*from).len -= n;
            (*to).len += n;
        }
    }
    pub fn each(&self) -> impl Iterator<Item = &T> {
        let mut left = self.len;
        let mut at = if left > 0 { self.begin() } else { CppAt::default() };
        std::iter::from_fn(move || {
            left = left.checked_sub(1)?;
            let here = at;
            at = here.next();
            Some(unsafe { &*here.get() })
        })
    }
    pub fn remove_if(&mut self, mut test: impl FnMut(*mut T) -> bool) -> u64 {
        let (mut at, mut n) = (self.begin(), 0);
        while at != self.end() {
            if test(at.get()) {
                at = self.erase(at);
                n += 1;
            } else {
                at = at.next();
            }
        }
        n
    }
}

impl<T> Default for CppList<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T> Drop for CppList<T> {
    fn drop(&mut self) {
        self.clear();
        if !self.end.get().is_null() {
            drop(unsafe { Box::from_raw(self.end.get()) });
        }
    }
}
impl<T: Clone> Clone for CppList<T> {
    fn clone(&self) -> Self {
        self.each().cloned().collect()
    }
}
impl<T> FromIterator<T> for CppList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(all: I) -> Self {
        let mut new = Self::new();
        for v in all {
            new.push_back(v);
        }
        new
    }
}
impl<T, const N: usize> From<[T; N]> for CppList<T> {
    fn from(all: [T; N]) -> Self {
        all.into_iter().collect()
    }
}
impl<T: PartialEq> PartialEq for CppList<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.each().zip(other.each()).all(|(a, b)| a == b)
    }
}

/// How to find the key in what a container holds.
pub trait CppHolds<K> {
    fn cpp_key(&self) -> &K;
}
impl<K> CppHolds<K> for K {
    fn cpp_key(&self) -> &K {
        self
    }
}
impl<K, V> CppHolds<K> for (K, V) {
    fn cpp_key(&self) -> &K {
        &self.0
    }
}

pub type CppMap<K, V, C = CppUsual> = CppTree<(K, V), K, C, false>;
pub type CppMultiMap<K, V, C = CppUsual> = CppTree<(K, V), K, C, true>;
pub type CppSet<K, C = CppUsual> = CppTree<K, K, C, false>;
pub type CppMultiSet<K, C = CppUsual> = CppTree<K, K, C, true>;
pub type CppHashMap<K, V> = CppTable<(K, V), K, false>;
pub type CppHashMultiMap<K, V> = CppTable<(K, V), K, true>;
pub type CppHashSet<K> = CppTable<K, K, false>;
pub type CppHashMultiSet<K> = CppTable<K, K, true>;

/// The maps and sets that keep an order. `MANY` allows equal keys.
pub struct CppTree<T, K, C, const MANY: bool> {
    all: CppList<T>,
    order: Vec<CppAt<T>>,
    says: std::marker::PhantomData<fn(K, C)>,
}

impl<T: CppHolds<K>, K, C: CppOrder<K>, const MANY: bool> CppTree<T, K, C, MANY> {
    fn key<'k>(at: CppAt<T>) -> &'k K
    where
        T: 'k,
    {
        unsafe { (*at.get()).cpp_key() }
    }
    fn low(&self, key: &K) -> usize {
        self.order.partition_point(|at| C::first(Self::key(*at), key))
    }
    fn high(&self, key: &K) -> usize {
        self.order.partition_point(|at| !C::first(key, Self::key(*at)))
    }
    fn place(&self, i: usize) -> CppAt<T> {
        self.order.get(i).copied().unwrap_or_else(|| self.all.end())
    }
    pub fn lower_bound(&self, key: &K) -> CppAt<T> {
        self.place(self.low(key))
    }
    pub fn upper_bound(&self, key: &K) -> CppAt<T> {
        self.place(self.high(key))
    }
    pub fn equal_range(&self, key: &K) -> (CppAt<T>, CppAt<T>) {
        (self.lower_bound(key), self.upper_bound(key))
    }
    pub fn find(&self, key: &K) -> CppAt<T> {
        match self.order.get(self.low(key)) {
            Some(at) if !C::first(key, Self::key(*at)) => *at,
            _ => self.all.end(),
        }
    }
    pub fn count(&self, key: &K) -> u64 {
        (self.high(key) - self.low(key)) as u64
    }
    pub fn put(&mut self, value: T) -> (CppAt<T>, bool) {
        let i = self.high(value.cpp_key());
        if !MANY && i > 0 && !C::first(Self::key(self.order[i - 1]), value.cpp_key()) {
            return (self.order[i - 1], false);
        }
        let at = self.all.insert(self.place(i), value);
        self.order.insert(i, at);
        (at, true)
    }
    pub fn erase(&mut self, at: CppAt<T>) -> CppAt<T> {
        let mut i = self.low(Self::key(at));
        while self.order[i] != at {
            i += 1; // one of several with the same key
        }
        self.order.remove(i);
        self.all.erase(at)
    }
}

/// The maps and sets that find a key by its number. They keep the order in which the elements came.
pub struct CppTable<T, K, const MANY: bool> {
    all: CppList<T>,
    order: std::collections::HashMap<u64, Vec<CppAt<T>>>,
    says: std::marker::PhantomData<fn(K)>,
}

impl<T: CppHolds<K>, K: CppHash, const MANY: bool> CppTable<T, K, MANY> {
    fn key<'k>(at: CppAt<T>) -> &'k K
    where
        T: 'k,
    {
        unsafe { (*at.get()).cpp_key() }
    }
    pub fn find(&self, key: &K) -> CppAt<T> {
        if self.all.empty() {
            return self.all.end();
        }
        self.order.get(&key.cpp_hash()).and_then(|same| same.iter().find(|at| Self::key(**at).cpp_same(key))).copied().unwrap_or_else(|| self.all.end())
    }
    pub fn count(&self, key: &K) -> u64 {
        self.order.get(&key.cpp_hash()).map_or(0, |same| same.iter().filter(|at| Self::key(**at).cpp_same(key)).count() as u64)
    }
    /// Equal keys stand next to each other.
    pub fn equal_range(&self, key: &K) -> (CppAt<T>, CppAt<T>) {
        let first = self.find(key);
        (first, first.by(self.count(key) as i64))
    }
    pub fn put(&mut self, value: T) -> (CppAt<T>, bool) {
        let first = self.find(value.cpp_key());
        if !MANY && first != self.all.end() {
            return (first, false);
        }
        let hash = value.cpp_key().cpp_hash();
        let at = self.all.insert(first, value);
        self.order.entry(hash).or_default().insert(0, at);
        (at, true)
    }
    pub fn erase(&mut self, at: CppAt<T>) -> CppAt<T> {
        let hash = Self::key(at).cpp_hash();
        if let Some(same) = self.order.get_mut(&hash) {
            same.retain(|a| *a != at);
            if same.is_empty() {
                self.order.remove(&hash);
            }
        }
        self.all.erase(at)
    }
}

macro_rules! cpp_keyed {
    ([$($g:tt)*] [$($b:tt)*] $t:ty) => {
        impl<$($g)*> Default for $t {
            fn default() -> Self {
                Self { all: CppList::new(), order: Default::default(), says: std::marker::PhantomData }
            }
        }
        impl<$($g)*> $t {
            pub fn begin(&self) -> CppAt<T> { self.all.begin() }
            pub fn end(&self) -> CppAt<T> { self.all.end() }
            pub fn size(&self) -> u64 { self.all.size() }
            pub fn empty(&self) -> bool { self.all.empty() }
            pub fn each(&self) -> impl Iterator<Item = &T> { self.all.each() }
            pub fn clear(&mut self) { self.order.clear(); self.all.clear(); }
        }
        impl<$($g)*> $t where T: CppHolds<K>, $($b)* {
            pub fn erase_until(&mut self, mut at: CppAt<T>, end: CppAt<T>) -> CppAt<T> {
                while at != end { at = self.erase(at); }
                end
            }
            pub fn erase_key(&mut self, key: &K) -> u64 {
                let (from, to) = self.equal_range(key);
                let n = self.count(key);
                self.erase_until(from, to);
                n
            }
            pub fn erase_if(&mut self, mut test: impl FnMut(*mut T) -> bool) -> u64 {
                let (mut at, mut n) = (self.begin(), 0);
                while at != self.end() {
                    if test(at.get()) { at = self.erase(at); n += 1; } else { at = at.next(); }
                }
                n
            }
        }
        impl<$($g)*> FromIterator<T> for $t where T: CppHolds<K>, $($b)* {
            fn from_iter<I: IntoIterator<Item = T>>(all: I) -> Self {
                let mut new = Self::default();
                for v in all { new.put(v); }
                new
            }
        }
        impl<$($g)*, const N: usize> From<[T; N]> for $t where T: CppHolds<K>, $($b)* {
            fn from(all: [T; N]) -> Self { all.into_iter().collect() }
        }
        impl<$($g)*> Clone for $t where T: CppHolds<K> + Clone, $($b)* {
            fn clone(&self) -> Self { self.each().cloned().collect() }
        }
    };
}
cpp_keyed!([T, K, C, const MANY: bool] [C: CppOrder<K>] CppTree<T, K, C, MANY>);
cpp_keyed!([T, K, const MANY: bool] [K: CppHash] CppTable<T, K, MANY>);

impl<T: PartialEq, K, C, const MANY: bool> PartialEq for CppTree<T, K, C, MANY> {
    fn eq(&self, other: &Self) -> bool {
        self.all == other.all
    }
}

macro_rules! cpp_maps {
    ([$($g:tt)*] [$($b:tt)*] $t:ty) => {
        impl<$($g)*> $t where $($b)* {
            /// `map[key]`
            pub fn slot(&mut self, key: K, make: impl FnOnce() -> V) -> *mut V {
                let mut at = self.find(&key);
                if at == self.end() { at = self.put((key, make())).0; }
                unsafe { &raw mut (*at.get()).1 }
            }
            pub fn at(&self, key: &K) -> *mut V {
                let at = self.find(key);
                assert!(at != self.end(), "std::out_of_range: no such key");
                unsafe { &raw mut (*at.get()).1 }
            }
            /// Without a new element when the key is there.
            pub fn try_put(&mut self, key: K, make: impl FnOnce() -> V) -> (CppAt<(K, V)>, bool) {
                let at = self.find(&key);
                if at != self.end() { (at, false) } else { self.put((key, make())) }
            }
            pub fn put_over(&mut self, key: K, value: V) -> (CppAt<(K, V)>, bool) {
                let at = self.find(&key);
                if at == self.end() { return self.put((key, value)); }
                unsafe { (*at.get()).1 = value };
                (at, false)
            }
        }
    };
}
cpp_maps!([K, V, C] [C: CppOrder<K>] CppTree<(K, V), K, C, false>);
cpp_maps!([K, V] [K: CppHash] CppTable<(K, V), K, false>);

/// `std::priority_queue`
pub struct CppHeap<T, C = CppUsual> {
    all: Vec<T>,
    says: std::marker::PhantomData<fn(C)>,
}

impl<T, C> Default for CppHeap<T, C> {
    fn default() -> Self {
        Self { all: Vec::new(), says: std::marker::PhantomData }
    }
}
impl<T: Clone, C> Clone for CppHeap<T, C> {
    fn clone(&self) -> Self {
        Self { all: self.all.clone(), says: std::marker::PhantomData }
    }
}
impl<T, C: CppOrder<T>> CppHeap<T, C> {
    pub fn size(&self) -> u64 {
        self.all.len() as u64
    }
    pub fn empty(&self) -> bool {
        self.all.is_empty()
    }
    pub fn top(&self) -> *const T {
        &raw const self.all[0]
    }
    pub fn push(&mut self, value: T) {
        self.all.push(value);
        let mut i = self.all.len() - 1;
        while i > 0 && C::first(&self.all[(i - 1) / 2], &self.all[i]) {
            self.all.swap(i, (i - 1) / 2);
            i = (i - 1) / 2;
        }
    }
    pub fn pop(&mut self) {
        self.all.swap_remove(0);
        let mut i = 0;
        while 2 * i + 1 < self.all.len() {
            let (left, right) = (2 * i + 1, 2 * i + 2);
            let big = if right < self.all.len() && C::first(&self.all[left], &self.all[right]) { right } else { left };
            if !C::first(&self.all[i], &self.all[big]) {
                break;
            }
            self.all.swap(i, big);
            i = big;
        }
    }
}

/// A place in a `std::deque`.
pub struct CppDequeAt<T> {
    of: *mut std::collections::VecDeque<T>,
    at: i64,
}

impl<T> Copy for CppDequeAt<T> {}
impl<T> Clone for CppDequeAt<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Default for CppDequeAt<T> {
    fn default() -> Self {
        Self { of: std::ptr::null_mut(), at: 0 }
    }
}
impl<T> PartialEq for CppDequeAt<T> {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
    }
}
impl<T> PartialOrd for CppDequeAt<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.at.partial_cmp(&other.at)
    }
}
impl<T> CppDequeAt<T> {
    pub fn new(of: *mut std::collections::VecDeque<T>, at: usize) -> Self {
        Self { of, at: at as i64 }
    }
    pub fn get(self) -> *mut T {
        unsafe { &raw mut (&mut *self.of)[self.at as usize] }
    }
    pub fn next(self) -> Self {
        self.by(1)
    }
    pub fn prev(self) -> Self {
        self.by(-1)
    }
    pub fn by(self, n: i64) -> Self {
        Self { of: self.of, at: self.at + n }
    }
    pub fn until(self, end: Self) -> i64 {
        end.at - self.at
    }
    pub fn index(self) -> usize {
        self.at as usize
    }
}

/// A place that walks over something.
pub trait CppPlace: Copy + PartialEq {
    type Of;
    fn here(self) -> *mut Self::Of;
    fn after(self) -> Self;
    fn before(self) -> Self;
}
impl<T> CppPlace for CppAt<T> {
    type Of = T;
    fn here(self) -> *mut T {
        self.get()
    }
    fn after(self) -> Self {
        self.next()
    }
    fn before(self) -> Self {
        self.prev()
    }
}
impl<T> CppPlace for CppDequeAt<T> {
    type Of = T;
    fn here(self) -> *mut T {
        self.get()
    }
    fn after(self) -> Self {
        self.next()
    }
    fn before(self) -> Self {
        self.prev()
    }
}
impl<T> CppPlace for *mut T {
    type Of = T;
    fn here(self) -> *mut T {
        self
    }
    fn after(self) -> Self {
        self.wrapping_add(1)
    }
    fn before(self) -> Self {
        self.wrapping_sub(1)
    }
}
impl<T> CppPlace for *const T {
    type Of = T;
    fn here(self) -> *mut T {
        self.cast_mut()
    }
    fn after(self) -> Self {
        self.wrapping_add(1)
    }
    fn before(self) -> Self {
        self.wrapping_sub(1)
    }
}

/// Copies of all from `at` until `end`.
pub fn cpp_between<P: CppPlace>(mut at: P, end: P) -> impl Iterator<Item = P::Of>
where
    P::Of: Clone,
{
    std::iter::from_fn(move || {
        (at != end).then(|| {
            let here = at;
            at = at.after();
            unsafe { (*here.here()).clone() }
        })
    })
}
