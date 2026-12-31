
// Semaphores, shared values of any kind, numbers in texts, dates, and what puts things at the end of a list.

/// `std::counting_semaphore`
#[derive(Default)]
pub struct CppCount {
    left: std::sync::Mutex<i64>,
    more: std::sync::Condvar,
}

impl Clone for CppCount {
    fn clone(&self) -> Self {
        Self::new(*self.get())
    }
}

impl CppCount {
    pub fn new(n: i64) -> Self {
        Self { left: std::sync::Mutex::new(n), more: std::sync::Condvar::new() }
    }
    fn get(&self) -> std::sync::MutexGuard<'_, i64> {
        self.left.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn acquire(&self) {
        let mut left = self.more.wait_while(self.get(), |n| *n <= 0).unwrap_or_else(std::sync::PoisonError::into_inner);
        *left -= 1;
    }
    pub fn try_acquire(&self) -> bool {
        self.try_for(std::time::Duration::ZERO)
    }
    pub fn try_for(&self, time: std::time::Duration) -> bool {
        let (mut left, _) = self.more.wait_timeout_while(self.get(), time, |n| *n <= 0).unwrap_or_else(std::sync::PoisonError::into_inner);
        let there = *left > 0;
        *left -= i64::from(there);
        there
    }
    pub fn release(&self, n: i64) {
        *self.get() += n;
        self.more.notify_all();
    }
}

/// `std::atomic` of something that the processor has no own kind for. The methods are those of Rust's `AtomicU32`.
pub struct CppAtomic<T> {
    busy: std::sync::atomic::AtomicBool,
    held: std::cell::UnsafeCell<T>,
}

unsafe impl<T> Send for CppAtomic<T> {}
unsafe impl<T> Sync for CppAtomic<T> {}

impl<T: Copy> CppAtomic<T> {
    pub const fn new(value: T) -> Self {
        Self { busy: std::sync::atomic::AtomicBool::new(false), held: std::cell::UnsafeCell::new(value) }
    }
    fn with<R>(&self, does: impl FnOnce(&mut T) -> R) -> R {
        while self.busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::thread::yield_now();
        }
        let gives = does(unsafe { &mut *self.held.get() });
        self.busy.store(false, std::sync::atomic::Ordering::SeqCst);
        gives
    }
    pub fn load(&self, _: std::sync::atomic::Ordering) -> T {
        self.with(|v| *v)
    }
    pub fn store(&self, value: T, _: std::sync::atomic::Ordering) {
        self.with(|v| *v = value);
    }
    pub fn swap(&self, value: T, _: std::sync::atomic::Ordering) -> T {
        self.with(|v| std::mem::replace(v, value))
    }
    pub fn compare_exchange(&self, old: T, new: T, _: std::sync::atomic::Ordering, _: std::sync::atomic::Ordering) -> Result<T, T> where T: PartialEq {
        self.with(|v| if *v == old { Ok(std::mem::replace(v, new)) } else { Err(*v) })
    }
}

impl<T: Copy> Clone for CppAtomic<T> {
    fn clone(&self) -> Self {
        Self::new(self.with(|v| *v))
    }
}

impl<T: Copy> Default for CppAtomic<T> {
    /// What C++ keeps in one is plain bytes, and it starts with zeros.
    fn default() -> Self {
        Self::new(unsafe { std::mem::zeroed() })
    }
}

/// `std::reference_wrapper`
pub struct CppRef<T>(pub *mut T);

impl<T> Clone for CppRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for CppRef<T> {}

/// `std::back_insert_iterator`: what is written there goes to the end of that container.
pub struct CppPush<C>(pub *mut C);

impl<C> Clone for CppPush<C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for CppPush<C> {}

/// The number at the start of a text as `strtoll` reads it, and how many letters that took. 0 letters: there is none.
pub fn cpp_number(text: &[u8], base: i32) -> (i128, usize) {
    let mut at = text.iter().take_while(|b| matches!(b, b' ' | 9..=13)).count();
    let minus = text.get(at) == Some(&b'-');
    at += usize::from(matches!(text.get(at), Some(b'-' | b'+')));
    let digit = |i: usize, base: i32| text.get(i).and_then(|b| (*b as char).to_digit(36)).filter(|d| (*d as i32) < base);
    let hex = text.get(at) == Some(&b'0') && matches!(text.get(at + 1), Some(b'x' | b'X')) && digit(at + 2, 16).is_some();
    let base = match base {
        0 if hex => 16,
        0 if text.get(at) == Some(&b'0') => 8,
        0 => 10,
        b => b,
    };
    at += if base == 16 && hex { 2 } else { 0 };
    let (from, mut value) = (at, 0i128);
    while let Some(d) = digit(at, base) {
        value = value.saturating_mul(base as i128).saturating_add(d as i128);
        at += 1;
    }
    if at == from { (0, 0) } else { (if minus { -value } else { value }, at) }
}

/// The same for a number with a point.
pub fn cpp_real_in(text: &[u8]) -> (f64, usize) {
    let skip = text.iter().take_while(|b| matches!(b, b' ' | 9..=13)).count();
    let end = skip + text[skip..].iter().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-')).count();
    (skip + 1..=end).rev().find_map(|to| Some((std::str::from_utf8(&text[skip..to]).ok()?.parse().ok()?, to))).unwrap_or((0.0, 0))
}

/// `std::stoi` and its family: a number between `low` and `high`, or an error of C++.
pub fn cpp_read(text: &[u8], used: *mut u64, base: i32, low: i128, high: i128) -> i128 {
    let (value, n) = cpp_number(text, base);
    assert!(n > 0, "std::invalid_argument");
    // Without a sign, C++ takes `-1` as the highest number.
    let value = if low == 0 && value < 0 && -value <= high { value + high + 1 } else { value };
    assert!((low..=high).contains(&value), "std::out_of_range");
    if !used.is_null() {
        unsafe { *used = n as u64 };
    }
    value
}

/// `strtol` and its family, which give the nearest number that there is.
pub unsafe fn cpp_strto(text: *const i8, end: *mut *mut i8, base: i32, low: i128, high: i128) -> i128 {
    let (value, n) = cpp_number(unsafe { std::ffi::CStr::from_ptr(text) }.to_bytes(), base);
    if !end.is_null() {
        unsafe { *end = text.add(n).cast_mut() };
    }
    if low == 0 && value < 0 && -value <= high { value + high + 1 } else if low == 0 && value < 0 { high } else { value.clamp(low, high) }
}

/// `sscanf`. Every place comes with its size.
pub unsafe fn cpp_scan(text: *const i8, says: *const i8, to: &[(*mut u8, usize)]) -> i32 {
    let (text, says) = unsafe { (std::ffi::CStr::from_ptr(text).to_bytes(), std::ffi::CStr::from_ptr(says).to_bytes()) };
    let (mut at, mut i, mut done, mut to) = (0, 0, 0, to.iter());
    let blank = |b: &u8| matches!(b, b' ' | 9..=13);
    let blanks = |at: usize| at + text[at..].iter().take_while(|b| blank(b)).count();
    while i < says.len() {
        if says[i] != b'%' {
            if blank(&says[i]) {
                at = blanks(at);
            } else if text.get(at) == Some(&says[i]) {
                at += 1;
            } else {
                break;
            }
            i += 1;
            continue;
        }
        i += 1;
        let skip = says.get(i) == Some(&b'*');
        i += usize::from(skip);
        let digits = says[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        let wide = std::str::from_utf8(&says[i..i + digits]).ok().and_then(|n| n.parse::<usize>().ok());
        i += digits;
        i += says[i..].iter().take_while(|b| matches!(b, b'h' | b'l' | b'j' | b'z' | b't' | b'L')).count();
        let Some(&kind) = says.get(i) else { break };
        i += 1;
        if kind == b'%' {
            at = blanks(at);
            if text.get(at) != Some(&b'%') { break }
            at += 1;
            continue;
        }
        if kind == b'n' {
            if let Some((place, size)) = to.next() {
                unsafe { std::ptr::copy_nonoverlapping((at as u64).to_le_bytes().as_ptr(), *place, (*size).min(8)) };
            }
            continue;
        }
        if !matches!(kind, b'c' | b'[') {
            at = blanks(at);
        }
        if at >= text.len() {
            return if done == 0 { -1 } else { done };
        }
        let part = &text[at..wide.map_or(text.len(), |w| text.len().min(at + w))];
        let (bytes, n): (Vec<u8>, usize) = match kind {
            b'd' | b'u' | b'i' | b'x' | b'X' | b'p' | b'o' => {
                let (v, n) = cpp_number(part, match kind { b'd' | b'u' => 10, b'i' => 0, b'o' => 8, _ => 16 });
                ((v as u64).to_le_bytes().to_vec(), n)
            }
            b'f' | b'g' | b'e' | b'a' => {
                let (v, n) = cpp_real_in(part);
                (if to.as_slice().first().is_some_and(|(_, size)| *size == 8) { v.to_le_bytes().to_vec() } else { (v as f32).to_le_bytes().to_vec() }, n)
            }
            b'c' => (part[..part.len().min(wide.unwrap_or(1))].to_vec(), part.len().min(wide.unwrap_or(1))),
            b's' => {
                let n = part.iter().take_while(|b| !blank(b)).count();
                ([&part[..n], &[0]].concat(), n)
            }
            b'[' => {
                let not = says.get(i) == Some(&b'^');
                let from = i + usize::from(not);
                let end = from + 1 + says[(from + 1).min(says.len())..].iter().take_while(|b| **b != b']').count();
                let set = &says[from..end.min(says.len())];
                i = end + 1;
                let inside = |b: u8| (0..set.len()).any(|k| set[k] == b || k + 2 < set.len() && set[k + 1] == b'-' && (set[k]..=set[k + 2]).contains(&b));
                let n = part.iter().take_while(|b| inside(**b) != not).count();
                ([&part[..n], &[0]].concat(), n)
            }
            _ => break,
        };
        if n == 0 {
            break;
        }
        at += n;
        if !skip && let Some((place, size)) = to.next() {
            let n = if matches!(kind, b's' | b'[' | b'c') { bytes.len() } else { bytes.len().min(*size) };
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), *place, n) };
            done += 1;
        }
    }
    done
}

/// `struct tm`
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CppDate {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
    // Only some systems have these.
    pub tm_gmtoff: i64,
    pub tm_zone: *const i8,
}
impl Default for CppDate {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

/// The same with room for what some systems keep behind it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CppDateRoom(CppDate, [u64; 4]);

// The clock of the system knows where it is, Rust's does not.
unsafe extern "C" {
    #[cfg_attr(windows, link_name = "_mktime64")]
    fn mktime(date: *mut CppDateRoom) -> i64;
    fn strftime(to: *mut i8, room: usize, says: *const i8, date: *const CppDateRoom) -> usize;
    #[cfg(windows)]
    fn _localtime64_s(to: *mut CppDateRoom, time: *const i64) -> i32;
    #[cfg(windows)]
    fn _gmtime64_s(to: *mut CppDateRoom, time: *const i64) -> i32;
    #[cfg(not(windows))]
    fn localtime_r(time: *const i64, to: *mut CppDateRoom) -> *mut CppDateRoom;
    #[cfg(not(windows))]
    fn gmtime_r(time: *const i64, to: *mut CppDateRoom) -> *mut CppDateRoom;
}

/// The date at a time, here or in Greenwich. False when there is none.
pub unsafe fn cpp_date(time: *const i64, to: *mut CppDate, here: bool) -> bool {
    let mut room = CppDateRoom::default();
    #[cfg(windows)]
    let done = unsafe { if here { _localtime64_s(&mut room, time) == 0 } else { _gmtime64_s(&mut room, time) == 0 } };
    #[cfg(not(windows))]
    let done = unsafe { !if here { localtime_r(time, &mut room) } else { gmtime_r(time, &mut room) }.is_null() };
    if done {
        unsafe { *to = room.0 };
    }
    done
}

/// The same in a place that the next call uses again.
pub unsafe fn cpp_date_of(time: *const i64, here: bool) -> *mut CppDate {
    thread_local!(static DATE: std::cell::UnsafeCell<CppDate> = const { std::cell::UnsafeCell::new(unsafe { std::mem::zeroed() }) });
    let to = DATE.with(|d| d.get());
    if unsafe { cpp_date(time, to, here) } { to } else { std::ptr::null_mut() }
}

pub unsafe fn cpp_time_of(date: *mut CppDate) -> i64 {
    let mut room = CppDateRoom(unsafe { *date }, [0; 4]);
    let time = unsafe { mktime(&mut room) };
    unsafe { *date = room.0 };
    time
}

pub unsafe fn cpp_date_text(to: *mut i8, room: u64, says: *const i8, date: *const CppDate) -> u64 {
    unsafe { strftime(to, room as usize, says, &CppDateRoom(*date, [0; 4])) as u64 }
}
