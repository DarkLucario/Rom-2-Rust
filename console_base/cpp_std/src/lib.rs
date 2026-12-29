//! Lightweight Rust runtime bridge for common C++ STL types used in emulators.
//! Avoids transpiling MSVC/libc++ internal headers line-by-line.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, Ordering}};

pub type CppVec<T> = Vec<T>;
pub type CppString = String;
pub type CppStringView<'a> = &'a str;
pub type CppArray<T, const N: usize> = [T; N];
pub type CppSpan<'a, T> = &'a [T];
pub type CppOptional<T> = Option<T>;
pub type CppUniquePtr<T> = Option<Box<T>>;
pub type CppSharedPtr<T> = Option<Arc<T>>;
pub type CppMap<K, V> = BTreeMap<K, V>;
pub type CppUnorderedMap<K, V> = HashMap<K, V>;
pub type CppMutex<T> = Mutex<T>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CppError {
    pub message: String,
}

impl CppError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self { message: msg.into() }
    }
}

impl std::fmt::Display for CppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CppError {}

#[derive(Debug)]
pub struct CppAtomicBool(pub AtomicBool);
#[derive(Debug)]
pub struct CppAtomicI32(pub AtomicI32);
#[derive(Debug)]
pub struct CppAtomicU32(pub AtomicU32);
#[derive(Debug)]
pub struct CppAtomicI64(pub AtomicI64);
#[derive(Debug)]
pub struct CppAtomicU64(pub AtomicU64);

impl CppAtomicBool {
    pub fn new(v: bool) -> Self { Self(AtomicBool::new(v)) }
    pub fn load(&self) -> bool { self.0.load(Ordering::SeqCst) }
    pub fn store(&self, v: bool) { self.0.store(v, Ordering::SeqCst); }
}

impl CppAtomicU32 {
    pub fn new(v: u32) -> Self { Self(AtomicU32::new(v)) }
    pub fn load(&self) -> u32 { self.0.load(Ordering::SeqCst) }
    pub fn store(&self, v: u32) { self.0.store(v, Ordering::SeqCst); }
    pub fn fetch_add(&self, v: u32) -> u32 { self.0.fetch_add(v, Ordering::SeqCst) }
}

impl CppAtomicI32 {
    pub fn new(v: i32) -> Self { Self(AtomicI32::new(v)) }
    pub fn load(&self) -> i32 { self.0.load(Ordering::SeqCst) }
    pub fn store(&self, v: i32) { self.0.store(v, Ordering::SeqCst); }
    pub fn fetch_add(&self, v: i32) -> i32 { self.0.fetch_add(v, Ordering::SeqCst) }
}

impl CppAtomicU64 {
    pub fn new(v: u64) -> Self { Self(AtomicU64::new(v)) }
    pub fn load(&self) -> u64 { self.0.load(Ordering::SeqCst) }
    pub fn store(&self, v: u64) { self.0.store(v, Ordering::SeqCst); }
}

impl CppAtomicI64 {
    pub fn new(v: i64) -> Self { Self(AtomicI64::new(v)) }
    pub fn load(&self) -> i64 { self.0.load(Ordering::SeqCst) }
    pub fn store(&self, v: i64) { self.0.store(v, Ordering::SeqCst); }
}

/// FFI-safe buffer view for passing `std::string` / `std::vector<T>` across `compare_cpp`'s `extern "C"` boundary.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CppBufView {
    pub ptr: *const u8,
    pub len: usize,
}

impl CppBufView {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self { ptr: bytes.as_ptr(), len: bytes.len() }
    }

    /// # Safety
    /// Caller must ensure `ptr` is valid for `len` bytes for the duration of the borrow.
    pub unsafe fn as_bytes(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_primitives_and_buf_view() {
        let mut v: CppVec<i32> = CppVec::new();
        v.push(10);
        v.push(20);
        let s: CppString = "azahar".to_owned();
        let view = CppBufView::from_bytes(s.as_bytes());
        assert_eq!(unsafe { view.as_bytes() }, b"azahar");
        let a = CppAtomicU32::new(1);
        assert_eq!(a.fetch_add(4), 1);
        assert_eq!(a.load(), 5);
        assert_eq!(v.iter().sum::<i32>(), 30);
    }
}
