
// `boost::serialization`: keeps objects with everything they point to. The bytes are not those of Boost: both ways
// go through this file, so what one version of the port wrote, that version can read.

/// Where an object is written to.
pub struct CppSaver {
    to: *mut CppStream,
    bytes: Vec<u8>,
    ids: std::collections::HashMap<(usize, std::any::TypeId), u32>,
    next: u32,
}

/// Where an object is read from.
pub struct CppLoader {
    from: *mut CppStream,
    objects: Vec<(usize, CppClass)>,
    /// What a shared pointer has to keep: it stands under the start of the object.
    kept: std::collections::HashMap<usize, std::sync::Arc<CppKept>>,
}

/// What has to be known about a class to find it again from a pointer to one of its parts.
#[derive(Clone, Copy)]
pub struct CppClass {
    id: std::any::TypeId,
    name: &'static str,
    save: unsafe fn(*mut (), &mut CppSaver),
    room: fn() -> *mut (),
    load: unsafe fn(*mut (), &mut CppLoader),
    parts: unsafe fn(*mut (), std::any::TypeId) -> *mut (),
    drop: unsafe fn(*mut ()),
    /// Its size, when it has `shared_from_this`.
    known: Option<usize>,
}

/// The classes that the program says it will keep through a pointer to a base class.
static CPP_CLASSES: std::sync::Mutex<Vec<CppClass>> = std::sync::Mutex::new(Vec::new());

/// Ask `cpp_parts` for these to get the whole object, or a function that says its class.
pub struct CppWhole;
pub struct CppWho;

pub trait CppSaved: Sized + 'static {
    const KNOWN: bool = false;
    unsafe fn save(at: *mut Self, to: &mut CppSaver);
    /// Fills an object that stands there already.
    unsafe fn load(at: *mut Self, from: &mut CppLoader);
    /// Makes an object in empty room, with what `before` wrote.
    unsafe fn make(at: *mut Self, from: &mut CppLoader);
    unsafe fn before(_at: *mut Self, _to: &mut CppSaver) {}
    unsafe fn whole(at: *mut Self) -> (*mut (), std::any::TypeId) {
        (at.cast(), std::any::TypeId::of::<Self>())
    }
    unsafe fn parts(at: *mut Self, id: std::any::TypeId) -> *mut () {
        if id == std::any::TypeId::of::<Self>() { at.cast() } else { std::ptr::null_mut() }
    }
    unsafe fn save_all(at: *mut Self, n: usize, to: &mut CppSaver) {
        for i in 0..n {
            unsafe { Self::save(at.add(i), to) }
        }
    }
    unsafe fn load_all(at: *mut Self, n: usize, from: &mut CppLoader) {
        for i in 0..n {
            unsafe { Self::load(at.add(i), from) }
        }
    }
}

impl CppClass {
    pub fn of<T: CppSaved>() -> Self {
        unsafe fn save<T: CppSaved>(at: *mut (), to: &mut CppSaver) {
            unsafe { T::before(at.cast(), to); T::save(at.cast(), to) }
        }
        unsafe fn load<T: CppSaved>(at: *mut (), from: &mut CppLoader) {
            unsafe { T::make(at.cast(), from); T::load(at.cast(), from) }
        }
        unsafe fn parts<T: CppSaved>(at: *mut (), id: std::any::TypeId) -> *mut () {
            unsafe { T::parts(at.cast(), id) }
        }
        fn room<T>() -> *mut () {
            // The object may already be pointed to while it is read.
            Box::into_raw(Box::<T>::new_zeroed()).cast()
        }
        Self {
            id: std::any::TypeId::of::<T>(), name: std::any::type_name::<T>(), save: save::<T>, room: room::<T>, load: load::<T>, parts: parts::<T>, drop: cpp_drop::<T>,
            known: T::KNOWN.then_some(std::mem::size_of::<T>().max(1)),
        }
    }
}

/// `BOOST_CLASS_EXPORT`
#[derive(Clone)]
pub struct CppExport<T>(std::marker::PhantomData<fn(T)>);

impl<T> Default for CppExport<T> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}
pub fn cpp_export<T: CppSaved>() {
    let mut all = CPP_CLASSES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let class = CppClass::of::<T>();
    if !all.iter().any(|c| c.id == class.id) {
        all.push(class);
    }
}

fn cpp_class_where(is: impl Fn(&CppClass) -> bool) -> Option<CppClass> {
    CPP_CLASSES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().copied().find(|c| is(c))
}

fn cpp_archive_fails(what: &str) -> ! {
    CppThrown::text(&["boost::archive::archive_exception", "std::exception"], what)
}

impl CppSaver {
    pub fn new(to: *mut CppStream) -> Self {
        Self { to, bytes: Vec::new(), ids: std::collections::HashMap::new(), next: 0 }
    }
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() > 1 << 20 {
            self.flush();
        }
    }
    pub fn flush(&mut self) {
        unsafe { (*self.to).write(&self.bytes) };
        self.bytes.clear();
    }
    /// An object that something later can point to.
    pub fn here<T: 'static>(&mut self, at: *mut T) {
        self.ids.insert((at as usize, std::any::TypeId::of::<T>()), self.next);
        self.next += 1;
    }
    pub unsafe fn pointer<T: CppSaved>(&mut self, at: *mut T) {
        if at.is_null() {
            return self.bytes(&0u32.to_le_bytes());
        }
        let (whole, id) = unsafe { T::whole(at) };
        if let Some(old) = self.ids.get(&(whole as usize, id)) {
            let old = old + 2;
            return self.bytes(&old.to_le_bytes());
        }
        self.bytes(&1u32.to_le_bytes());
        let own = id == std::any::TypeId::of::<T>();
        let Some(class) = (if own { Some(CppClass::of::<T>()) } else { cpp_class_where(|c| c.id == id) }) else { cpp_archive_fails("unregistered class") };
        let mut name = if own { String::new() } else { class.name.to_owned() };
        self.ids.insert((whole as usize, id), self.next);
        self.next += 1;
        unsafe { String::save(&mut name, self); (class.save)(whole, self) }
    }
}
impl Drop for CppSaver {
    fn drop(&mut self) {
        self.flush();
    }
}

impl CppLoader {
    pub fn new(from: *mut CppStream) -> Self {
        Self { from, objects: Vec::new(), kept: std::collections::HashMap::new() }
    }
    pub unsafe fn bytes(&mut self, to: *mut u8, n: usize) {
        unsafe {
            (*self.from).read(to.cast(), n as i64);
            if (*self.from).got() as usize != n {
                cpp_archive_fails("input stream error");
            }
        }
    }
    pub fn here<T: CppSaved>(&mut self, at: *mut T) {
        self.objects.push((at as usize, CppClass::of::<T>()));
    }
    /// What was read into one place now stands in another one.
    pub fn moved(&mut self, first: usize, old: usize, new: usize, size: usize) {
        for o in self.objects.get_mut(first..).into_iter().flatten().filter(|o| (old..old + size).contains(&o.0)) {
            o.0 = o.0 - old + new;
        }
    }
    fn keep(&mut self, whole: *mut (), class: &CppClass) -> std::sync::Arc<CppKept> {
        self.kept.entry(whole as usize).or_insert_with(|| {
            let kept = std::sync::Arc::new(CppKept { whole, drop: class.drop, known: std::sync::atomic::AtomicBool::new(class.known.is_some()) });
            if let Some(size) = class.known {
                cpp_known().insert(whole as usize, (size, std::sync::Arc::downgrade(&kept)));
            }
            kept
        }).clone()
    }
    /// The part of the object that is wanted, the whole object, and its class.
    unsafe fn pointer<T: CppSaved>(&mut self, shared: bool) -> Option<(*mut T, *mut (), CppClass)> {
        let mut code = 0u32;
        unsafe { u32::load(&mut code, self) };
        let (whole, class) = match code {
            0 => return None,
            1 => {
                let mut name = String::new();
                unsafe { String::load(&mut name, self) };
                let Some(class) = (if name.is_empty() { Some(CppClass::of::<T>()) } else { cpp_class_where(|c| c.name == name) }) else { cpp_archive_fails("unregistered class") };
                let whole = (class.room)();
                self.objects.push((whole as usize, class));
                if shared {
                    self.keep(whole, &class); // it may point to itself
                }
                unsafe { (class.load)(whole, self) };
                (whole, class)
            }
            n => match self.objects.get(n as usize - 2) {
                Some((at, class)) => (*at as *mut (), *class),
                None => cpp_archive_fails("invalid signature"),
            },
        };
        let at = unsafe { (class.parts)(whole, std::any::TypeId::of::<T>()) };
        if at.is_null() {
            cpp_archive_fails("class name mismatch");
        }
        Some((at.cast(), whole, class))
    }
    /// A value in room of its own. `moved` has to be told where it goes.
    unsafe fn value<T: CppSaved>(&mut self) -> (Box<T>, usize) {
        let first = self.objects.len();
        let mut room = Box::<T>::new_uninit();
        unsafe {
            T::make(room.as_mut_ptr(), self);
            T::load(room.as_mut_ptr(), self);
            (room.assume_init(), first)
        }
    }
    unsafe fn length(&mut self) -> usize {
        let mut n = 0u64;
        unsafe { u64::load(&mut n, self) };
        n as usize
    }
}

macro_rules! cpp_saved_plain {
    ($($t:ty)*) => { $(impl CppSaved for $t {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe { Self::save_all(at, 1, to) } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { unsafe { Self::load_all(at, 1, from) } }
        unsafe fn make(at: *mut Self, _from: &mut CppLoader) { unsafe { at.write(Default::default()) } }
        unsafe fn save_all(at: *mut Self, n: usize, to: &mut CppSaver) { to.bytes(unsafe { std::slice::from_raw_parts(at.cast::<u8>(), n * std::mem::size_of::<Self>()) }) }
        unsafe fn load_all(at: *mut Self, n: usize, from: &mut CppLoader) { unsafe { from.bytes(at.cast(), n * std::mem::size_of::<Self>()) } }
    })* };
}
cpp_saved_plain!(i8 u8 i16 u16 i32 u32 i64 u64 i128 u128 usize f32 f64);

impl CppSaved for bool {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        to.bytes(&[unsafe { *at } as u8]);
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        let mut byte = 0u8;
        unsafe { u8::load(&mut byte, from); *at = byte != 0 }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(false) }
    }
}

impl CppSaved for String {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { Vec::<u8>::save((*at).as_mut_vec(), to) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { Vec::<u8>::load((*at).as_mut_vec(), from) }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(String::new()) }
    }
}

impl<T: CppSaved> CppSaved for Vec<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe {
            let (all, n) = ((*at).as_mut_ptr(), (*at).len());
            to.bytes(&(n as u64).to_le_bytes());
            for i in 0..n { T::before(all.add(i), to) }
            T::save_all(all, n, to);
        }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe {
            let n = from.length();
            (*at).clear();
            // A broken file must not ask for all memory at once.
            (*at).reserve(n.min((1 << 28) / std::mem::size_of::<T>().max(1)));
            for i in 0..n {
                if i == (*at).capacity() { (*at).reserve(n - i) }
                T::make((*at).as_mut_ptr().add(i), from);
                (*at).set_len(i + 1);
            }
            T::load_all((*at).as_mut_ptr(), n, from);
        }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(Vec::new()) }
    }
}

impl<T: CppSaved, const N: usize> CppSaved for [T; N] {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { T::save_all(at.cast(), N, to) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { T::load_all(at.cast(), N, from) }
    }
    unsafe fn make(at: *mut Self, from: &mut CppLoader) {
        for i in 0..N {
            unsafe { T::make(at.cast::<T>().add(i), from) }
        }
    }
    unsafe fn before(at: *mut Self, to: &mut CppSaver) {
        for i in 0..N {
            unsafe { T::before(at.cast::<T>().add(i), to) }
        }
    }
}

impl<T: CppSaved> CppSaved for Option<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe {
            to.bytes(&[(*at).is_some() as u8]);
            if let Some(v) = &mut *at { T::before(v, to); T::save(v, to) }
        }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        let mut some = false;
        unsafe {
            bool::load(&mut some, from);
            *at = None;
            if some {
                let (value, first) = from.value::<T>();
                let old = &raw const *value as usize;
                *at = Some(*value);
                if let Some(v) = &*at { from.moved(first, old, v as *const T as usize, std::mem::size_of::<T>()) }
            }
        }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(None) }
    }
}

macro_rules! cpp_saved_tuple {
    ($($t:ident $i:tt)*) => { impl<$($t: CppSaved),*> CppSaved for ($($t,)*) {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe { $($t::save(&raw mut (*at).$i, to);)* } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { unsafe { $($t::load(&raw mut (*at).$i, from);)* } }
        unsafe fn make(at: *mut Self, from: &mut CppLoader) { unsafe { $($t::make(&raw mut (*at).$i, from);)* } }
        unsafe fn before(at: *mut Self, to: &mut CppSaver) { unsafe { $($t::before(&raw mut (*at).$i, to);)* } }
    } };
}
cpp_saved_tuple!(A 0);
cpp_saved_tuple!(A 0 B 1);
cpp_saved_tuple!(A 0 B 1 C 2);
cpp_saved_tuple!(A 0 B 1 C 2 D 3);
cpp_saved_tuple!(A 0 B 1 C 2 D 3 E 4);
cpp_saved_tuple!(A 0 B 1 C 2 D 3 E 4 F 5);

macro_rules! cpp_saved_atomic {
    ($($t:ident $of:ty)*) => { $(impl CppSaved for std::sync::atomic::$t {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe { <$of>::save(&mut (*at).load(std::sync::atomic::Ordering::SeqCst), to) } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { let mut v = <$of>::default(); unsafe { <$of>::load(&mut v, from); (*at).store(v, std::sync::atomic::Ordering::SeqCst) } }
        unsafe fn make(at: *mut Self, _from: &mut CppLoader) { unsafe { at.write(Self::new(Default::default())) } }
    })* };
}
cpp_saved_atomic!(AtomicBool bool AtomicI8 i8 AtomicU8 u8 AtomicI16 i16 AtomicU16 u16 AtomicI32 i32 AtomicU32 u32 AtomicI64 i64 AtomicU64 u64);

impl<T: CppSaved> CppSaved for *mut T {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { to.pointer(*at) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { *at = from.pointer::<T>(false).map_or(std::ptr::null_mut(), |p| p.0) }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(std::ptr::null_mut()) }
    }
}
impl<T: CppSaved> CppSaved for *const T {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { <*mut T>::save(at.cast(), to) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { <*mut T>::load(at.cast(), from) }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(std::ptr::null()) }
    }
}
impl<T: CppSaved> CppSaved for CppShared<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { to.pointer((*at).at) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe {
            *at = match from.pointer::<T>(true) {
                Some((place, whole, class)) => CppShared { at: place, keeps: Some(from.keep(whole, &class)) },
                None => CppShared::default(),
            }
        }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(Default::default()) }
    }
}
impl<T: CppSaved> CppSaved for CppWeak<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { CppShared::save(&mut (*at).lock(), to) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        let mut shared = CppShared::<T>::default();
        unsafe { CppShared::load(&mut shared, from); *at = shared.weak() }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(Default::default()) }
    }
}
impl<T: CppSaved> CppSaved for CppUnique<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { to.pointer((*at).at) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe {
            *at = match from.pointer::<T>(false) {
                Some((place, whole, class)) => CppUnique { at: place, whole, drop: class.drop },
                None => CppUnique::default(),
            }
        }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(Default::default()) }
    }
}

/// `$each` gives the elements, and `$put` says where one stands after it went in.
macro_rules! cpp_saved_list {
    ([$($of:tt)*] $t:ty, $e:ty, |$all:ident| $n:expr, $each:expr, |$to:ident, $v:ident| $put:expr) => { impl<$($of)*> CppSaved for $t {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe {
            let $all = &mut *at;
            to.bytes(&($n as u64).to_le_bytes());
            for e in $each { let e = e as *const $e as *mut $e; <$e>::before(e, to); <$e>::save(e, to); }
        } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { unsafe {
            let n = from.length();
            let $to = &mut *at;
            $to.clear();
            for _ in 0..n {
                let (value, first) = from.value::<$e>();
                let old = &raw const *value as usize;
                let $v = *value;
                let new = $put as *const $e as usize;
                from.moved(first, old, new, std::mem::size_of::<$e>());
            }
        } }
        unsafe fn make(at: *mut Self, _from: &mut CppLoader) { unsafe { at.write(Default::default()) } }
    } };
}
cpp_saved_list!([T: CppSaved] CppList<T>, T, |all| all.size(), all.each(), |to, v| to.push_back(v));
cpp_saved_list!([T: CppSaved + CppHolds<K>, K: 'static, C: CppOrder<K> + 'static, const MANY: bool] CppTree<T, K, C, MANY>, T, |all| all.size(), all.each(), |to, v| to.put(v).0.get());
cpp_saved_list!([T: CppSaved + CppHolds<K>, K: CppHash + 'static, const MANY: bool] CppTable<T, K, MANY>, T, |all| all.size(), all.each(), |to, v| to.put(v).0.get());

impl<T: CppSaved> CppSaved for std::collections::VecDeque<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe {
            to.bytes(&((*at).len() as u64).to_le_bytes());
            for e in &mut *at { T::before(e, to); T::save(e, to) }
        }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe {
            let n = from.length();
            (*at).clear();
            (*at).reserve(n.min((1 << 28) / std::mem::size_of::<T>().max(1)));
            for _ in 0..n {
                let (value, first) = from.value::<T>();
                let old = &raw const *value as usize;
                (*at).push_back(*value);
                if let Some(new) = (*at).back() { from.moved(first, old, new as *const T as usize, std::mem::size_of::<T>()) }
            }
        }
    }
    unsafe fn make(at: *mut Self, _from: &mut CppLoader) {
        unsafe { at.write(Default::default()) }
    }
}

macro_rules! cpp_saved_fields {
    ($([$($of:tt)*] $t:ty: ($($f:tt)*);)*) => { $(impl<$($of)*> CppSaved for $t {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe { $(CppSaved::save(&raw mut (*at).$f, to);)* } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { unsafe { $(CppSaved::load(&raw mut (*at).$f, from);)* } }
        unsafe fn make(at: *mut Self, _from: &mut CppLoader) { unsafe { at.write(Default::default()) } }
    })* };
}
cpp_saved_fields! {
    [T: CppSaved, C: 'static] CppHeap<T, C>: (all);
    [T: CppSaved + Default] CppRing<T>: (most all);
    [K: CppSaved + Default] CppSpan<K>: (lo hi);
    [K: CppSaved + Default + PartialOrd + Copy] CppSpans<K>: (all);
    [K: CppSaved + Default + PartialOrd + Copy, V: CppSaved] CppSpanMap<K, V>: (all);
    [R: CppSaved + Default, const N: i64, const D: i64] CppTime<R, N, D>: (0);
    [T: CppSaved + Default] CppWhen<T>: (0);
    [const N: usize, const W: usize] CppBits<N, W>: (0);
}

/// Reads value number `at`, or writes it.
macro_rules! cpp_saved_variant {
    ($($t:ident $i:tt)*) => { impl<$($t: CppSaved + Clone),*> CppSaved for CppVariant<($($t,)*)> where Self: Default {
        unsafe fn save(at: *mut Self, to: &mut CppSaver) { unsafe {
            let which = (*at).at;
            to.bytes(&(which as u64).to_le_bytes());
            $(if which == $i { $t::before((*at).value.cast(), to); $t::save((*at).value.cast(), to) })*
        } }
        unsafe fn load(at: *mut Self, from: &mut CppLoader) { unsafe {
            let which = from.length();
            $(if which == $i {
                let (value, first) = from.value::<$t>();
                let old = &raw const *value as usize;
                *at = Self::of($i, *value);
                from.moved(first, old, (*at).value as usize, std::mem::size_of::<$t>());
                return;
            })*
            cpp_archive_fails("unsupported version");
        } }
        unsafe fn make(at: *mut Self, _from: &mut CppLoader) { unsafe { at.write(Default::default()) } }
    } };
}
cpp_saved_variant!(A 0);
cpp_saved_variant!(A 0 B 1);
cpp_saved_variant!(A 0 B 1 C 2);
cpp_saved_variant!(A 0 B 1 C 2 D 3);
cpp_saved_variant!(A 0 B 1 C 2 D 3 E 4);
cpp_saved_variant!(A 0 B 1 C 2 D 3 E 4 F 5);
cpp_saved_variant!(A 0 B 1 C 2 D 3 E 4 F 5 G 6);
cpp_saved_variant!(A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7);

/// `boost::serialization::make_binary_object`
#[derive(Clone, Copy)]
pub struct CppBytes(pub *mut (), pub u64);

impl CppSaved for CppBytes {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { to.bytes(std::slice::from_raw_parts((*at).0.cast(), (*at).1 as usize)) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { from.bytes((*at).0.cast(), (*at).1 as usize) }
    }
    unsafe fn make(_at: *mut Self, _from: &mut CppLoader) {
        unreachable!()
    }
}
/// `boost::serialization::make_nvp`: the place of something, whose name does not count here.
impl<T: CppSaved> CppSaved for CppRef<T> {
    unsafe fn save(at: *mut Self, to: &mut CppSaver) {
        unsafe { T::save((*at).0, to) }
    }
    unsafe fn load(at: *mut Self, from: &mut CppLoader) {
        unsafe { T::load((*at).0, from) }
    }
    unsafe fn make(_at: *mut Self, _from: &mut CppLoader) {
        unreachable!()
    }
}

pub unsafe fn cpp_save<T: CppSaved>(to: *mut CppSaver, at: *const T) -> *mut CppSaver {
    unsafe { T::save(at.cast_mut(), &mut *to) };
    to
}
pub unsafe fn cpp_load<T: CppSaved>(from: *mut CppLoader, at: *const T) -> *mut CppLoader {
    unsafe { T::load(at.cast_mut(), &mut *from) };
    from
}
