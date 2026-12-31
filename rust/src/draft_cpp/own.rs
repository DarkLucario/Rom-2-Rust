// What `shared_ptr`, `weak_ptr` and `unique_ptr` are here. As in C++, a pointer can show only a part
// of the object that it keeps alive, and the whole object is what goes away in the end.

/// An object that a shared pointer keeps alive.
pub struct CppKept {
    whole: *mut (),
    drop: unsafe fn(*mut ()),
    known: std::sync::atomic::AtomicBool,
}

/// Where the objects with `shared_from_this` stand: start -> size and object.
static CPP_KNOWN: std::sync::Mutex<std::collections::BTreeMap<usize, (usize, std::sync::Weak<CppKept>)>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn cpp_known() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<usize, (usize, std::sync::Weak<CppKept>)>> {
    CPP_KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Drop for CppKept {
    fn drop(&mut self) {
        if *self.known.get_mut() {
            cpp_known().remove(&(self.whole as usize));
        }
        unsafe { (self.drop)(self.whole) }
    }
}

unsafe fn cpp_drop<T>(at: *mut ()) {
    drop(unsafe { Box::from_raw(at.cast::<T>()) });
}

/// The part of a class that C++ calls `enable_shared_from_this`. `CPP_KNOWN` does the work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CppKnown;

pub struct CppShared<T> {
    at: *mut T,
    keeps: Option<std::sync::Arc<CppKept>>,
}

pub struct CppWeak<T> {
    at: *mut T,
    keeps: std::sync::Weak<CppKept>,
}

pub struct CppUnique<T> {
    at: *mut T,
    whole: *mut (),
    drop: unsafe fn(*mut ()),
}

// As in C++, the program itself has to see to it that threads do not meet in the object.
unsafe impl Send for CppKept {}
unsafe impl Sync for CppKept {}
unsafe impl<T> Send for CppShared<T> {}
unsafe impl<T> Sync for CppShared<T> {}
unsafe impl<T> Send for CppWeak<T> {}
unsafe impl<T> Sync for CppWeak<T> {}
unsafe impl<T> Send for CppUnique<T> {}
unsafe impl<T> Sync for CppUnique<T> {}

impl<T> CppShared<T> {
    pub fn placed(make: impl FnOnce(*mut T) -> T) -> Self {
        Self::from_raw(cpp_new(make))
    }
    pub fn make(value: T) -> Self {
        Self::from_raw(Box::into_raw(Box::new(value)))
    }
    pub fn from_raw(at: *mut T) -> Self {
        CppUnique::from_raw(at).shared()
    }
    pub fn get(&self) -> *mut T {
        self.at
    }
    pub fn use_count(&self) -> i32 {
        self.keeps.as_ref().map_or(0, |k| std::sync::Arc::strong_count(k) as i32)
    }
    /// Another place, with the same object behind it.
    pub fn to<U>(&self, at: *mut U) -> CppShared<U> {
        CppShared { at, keeps: self.keeps.clone() }
    }
    /// A part of the object, or the object of which this is a part.
    pub fn part<U>(self, of: impl FnOnce(*mut T) -> *mut U) -> CppShared<U> {
        CppShared { at: if self.at.is_null() { std::ptr::null_mut() } else { of(self.at) }, keeps: self.keeps }
    }
    pub fn weak(&self) -> CppWeak<T> {
        CppWeak { at: self.at, keeps: self.keeps.as_ref().map_or_else(std::sync::Weak::new, std::sync::Arc::downgrade) }
    }
    /// For a class with `shared_from_this`.
    pub fn known(self) -> Self {
        if let Some(k) = &self.keeps {
            k.known.store(true, std::sync::atomic::Ordering::SeqCst);
            cpp_known().insert(k.whole as usize, (std::mem::size_of::<T>().max(1), std::sync::Arc::downgrade(k)));
        }
        self
    }
    /// `shared_from_this()`. `at` can be a part of what a pointer keeps.
    pub fn from_this(at: *mut T) -> Self {
        let place = at as usize;
        let keeps = cpp_known().range(..=place).next_back().filter(|(start, (size, _))| place - **start < *size).and_then(|(_, (_, k))| k.upgrade());
        assert!(keeps.is_some(), "bad_weak_ptr");
        Self { at, keeps }
    }
}

impl<T> CppWeak<T> {
    pub fn lock(&self) -> CppShared<T> {
        let keeps = self.keeps.upgrade();
        CppShared { at: if keeps.is_some() { self.at } else { std::ptr::null_mut() }, keeps }
    }
    pub fn expired(&self) -> bool {
        self.keeps.strong_count() == 0
    }
}

impl<T> CppUnique<T> {
    pub fn placed(make: impl FnOnce(*mut T) -> T) -> Self {
        Self::from_raw(cpp_new(make))
    }
    pub fn make(value: T) -> Self {
        Self::from_raw(Box::into_raw(Box::new(value)))
    }
    pub fn from_raw(at: *mut T) -> Self {
        Self { at, whole: at.cast(), drop: cpp_drop::<T> }
    }
    pub fn get(&self) -> *mut T {
        self.at
    }
    pub fn release(&mut self) -> *mut T {
        self.whole = std::ptr::null_mut();
        std::mem::replace(&mut self.at, std::ptr::null_mut())
    }
    pub fn part<U>(mut self, of: impl FnOnce(*mut T) -> *mut U) -> CppUnique<U> {
        let (whole, drop) = (self.whole, self.drop);
        let at = self.release();
        CppUnique { at: if at.is_null() { std::ptr::null_mut() } else { of(at) }, whole, drop }
    }
    pub fn shared(mut self) -> CppShared<T> {
        let (whole, drop) = (self.whole, self.drop);
        let at = self.release();
        CppShared { at, keeps: (!whole.is_null()).then(|| std::sync::Arc::new(CppKept { whole, drop, known: false.into() })) }
    }
}

impl<T> Drop for CppUnique<T> {
    fn drop(&mut self) {
        if !self.whole.is_null() {
            unsafe { (self.drop)(self.whole) }
        }
    }
}

impl<T> Default for CppShared<T> {
    fn default() -> Self {
        Self { at: std::ptr::null_mut(), keeps: None }
    }
}

impl<T> Default for CppWeak<T> {
    fn default() -> Self {
        Self { at: std::ptr::null_mut(), keeps: std::sync::Weak::new() }
    }
}

impl<T> Default for CppUnique<T> {
    fn default() -> Self {
        Self::from_raw(std::ptr::null_mut())
    }
}

impl<T> Clone for CppShared<T> {
    fn clone(&self) -> Self {
        self.to(self.at)
    }
}

impl<T> Clone for CppWeak<T> {
    fn clone(&self) -> Self {
        Self { at: self.at, keeps: self.keeps.clone() }
    }
}

/// C++ has no copy of these. A struct with one can still be moved.
impl<T> Clone for CppUnique<T> {
    fn clone(&self) -> Self {
        assert!(self.at.is_null(), "copy of a unique_ptr");
        Self::default()
    }
}

impl<T> PartialEq for CppShared<T> {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
    }
}
impl<T> Eq for CppShared<T> {}
impl<T> PartialOrd for CppShared<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for CppShared<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.at.cmp(&other.at)
    }
}
impl<T> std::hash::Hash for CppShared<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.at.hash(state);
    }
}

/// What `throw` throws: the names of its class and of all that is made of, the object and its text.
pub struct CppThrown {
    kinds: &'static [&'static str],
    what: std::ffi::CString,
    object: *mut (),
}

unsafe impl Send for CppThrown {}

impl CppThrown {
    pub fn object<T>(kinds: &'static [&'static str], object: T) -> ! {
        std::panic::resume_unwind(Box::new(Self { kinds, what: std::ffi::CString::default(), object: Box::into_raw(Box::new(object)).cast() }))
    }
    pub fn text(kinds: &'static [&'static str], what: &str) -> ! {
        let what = std::ffi::CString::new(what.split('\0').next().unwrap_or_default()).unwrap_or_default();
        std::panic::resume_unwind(Box::new(Self { kinds, what, object: std::ptr::null_mut() }))
    }
    /// Whether `catch (kind)` takes it. A library that stopped in Rust threw something of `std` in C++,
    /// but what is not translated yet is no error of the original.
    #[allow(clippy::borrowed_box)]
    pub fn is(err: &Box<dyn std::any::Any + Send>, kind: &str) -> bool {
        if let Some(thrown) = err.downcast_ref::<Self>() {
            return kind == "..." || thrown.kinds.contains(&kind);
        }
        let said = err.downcast_ref::<String>().map(String::as_str).or_else(|| err.downcast_ref::<&str>().copied()).unwrap_or_default();
        !said.starts_with("not implemented") && (kind == "..." || kind.starts_with("std::"))
    }
    #[allow(clippy::borrowed_box)]
    pub fn get<T>(err: &Box<dyn std::any::Any + Send>) -> *mut T {
        err.downcast_ref::<Self>().map_or(std::ptr::null_mut(), |t| t.object.cast())
    }
    #[allow(clippy::borrowed_box)]
    pub fn what_of(err: &Box<dyn std::any::Any + Send>) -> std::ffi::CString {
        err.downcast_ref::<Self>().map_or_else(|| std::ffi::CString::from(c"error of a library"), |t| t.what.clone())
    }
}

// Where an object will stand. In C++ a constructor runs at that place, so that it can hand out the address of what
// it makes. Here the caller says the place and the constructor works there. What it gives back is only a copy: threads
// that it started may already have changed the object, so `cpp_settle` lets go of a copy of what stands there.
thread_local!(static CPP_PLACE: std::cell::Cell<(*mut (), &'static str)> = const { std::cell::Cell::new((std::ptr::null_mut(), "")) });

thread_local!(static CPP_MADE: std::cell::Cell<(*mut (), &'static str)> = const { std::cell::Cell::new((std::ptr::null_mut(), "")) });

/// The end of a constructor: its object, and where it stands.
///
/// # Safety
/// The object is whole.
pub unsafe fn cpp_made<T>(this: *mut T) -> T {
    CPP_MADE.set((this.cast(), std::any::type_name::<T>()));
    unsafe { std::ptr::read(this) }
}

/// Puts an object at its place, unless its constructor made it right there.
///
/// # Safety
/// There is room at `at`.
pub unsafe fn cpp_settle<T>(at: *mut T, value: T) {
    let (made, what) = CPP_MADE.replace((std::ptr::null_mut(), ""));
    if made == at.cast() && what == std::any::type_name::<T>() { std::mem::forget(value) } else { unsafe { at.write(value) } }
}

/// The constructor that is called next makes its object there.
pub fn cpp_place<T>(at: *mut T) {
    CPP_MADE.set((std::ptr::null_mut(), ""));
    CPP_PLACE.set((at.cast(), std::any::type_name::<T>()));
}

/// The last argument of that constructor: nothing else is calculated after it.
pub fn cpp_with<V, T>(value: V, at: *mut T) -> V {
    cpp_place(at);
    value
}

/// The place that the caller said, or this room when it said none.
pub fn cpp_here<T>(room: &mut std::mem::MaybeUninit<T>) -> *mut T {
    let (at, what) = CPP_PLACE.replace((std::ptr::null_mut(), ""));
    if !at.is_null() && what == std::any::type_name::<T>() { at.cast() } else { room.as_mut_ptr() }
}

/// `new T(…)`
pub fn cpp_new<T>(make: impl FnOnce(*mut T) -> T) -> *mut T {
    let at = Box::into_raw(Box::<T>::new_uninit()).cast::<T>();
    let value = make(at);
    unsafe { cpp_settle(at, value) };
    at
}

/// The letters of a text with a zero behind them, as C++ always has it. Everything that hands out a place in the text
/// comes through here, so that the letters lie still after the first time.
pub fn cpp_letters(of: &String) -> *const i8 {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock();
    let all = unsafe { (*(&raw const *of).cast_mut()).as_mut_vec() };
    cpp_ended(all).cast()
}

/// The same for the wider letters.
pub fn cpp_wide<T: Copy + Default>(of: &Vec<T>) -> *const T {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock();
    cpp_ended(unsafe { &mut *(&raw const *of).cast_mut() })
}

fn cpp_ended<T: Copy + Default>(all: &mut Vec<T>) -> *const T {
    if all.capacity() == all.len() {
        all.reserve(1);
    }
    unsafe { all.as_mut_ptr().add(all.len()).write(T::default()) };
    all.as_ptr()
}

/// A text as something that only shows it.
pub fn cpp_view(of: &String) -> &'static str {
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(cpp_letters(of).cast(), of.len())) }
}

/// How many letters there are before the zero.
pub fn cpp_length<T: Copy + Default + PartialEq>(at: *const T) -> usize {
    let mut n = 0;
    while unsafe { *at.add(n) } != T::default() {
        n += 1;
    }
    n
}
