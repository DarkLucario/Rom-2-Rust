// Written by the pipeline: runs the ORIGINAL C and your Rust on the same random inputs and compares every byte.
// Do not edit: it is written again before every check. When something differs, fix the Rust in src/@module@.rs.
#![allow(non_snake_case, non_camel_case_types, unused)]
use ::@crate@::{c_calls, c_globals, c_types, @module@ as code};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::{Mutex, PoisonError};
use std::panic::{catch_unwind, AssertUnwindSafe};
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(library: *mut c_void, name: *const c_char) -> *mut c_void;
}
type Port = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
fn original(name: &CStr) -> *mut c_void {
    unsafe {
        let library = LoadLibraryA(concat!(env!("CARGO_MANIFEST_DIR"), "/original/@dll@\0").as_ptr().cast());
        assert!(!library.is_null(), "original/@dll@ is missing. Run the rom2rust original command for this card again.");
        let found = GetProcAddress(library, name.as_ptr());
        assert!(!found.is_null());
        found
    }
}
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(()); // the original keeps its globals in one place
fn connect() {
    let global: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe { std::mem::transmute(original(c"rom2rust_global")) };
    let fake: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe { std::mem::transmute(original(c"rom2rust_fake")) };
    let named: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe { std::mem::transmute(original(c"rom2rust_named_at")) };
    let pair: unsafe extern "C" fn(usize, *mut c_void) = unsafe { std::mem::transmute(original(c"rom2rust_pair")) };
    unsafe {
        c_calls::connect("", std::ptr::null_mut()); // from now on this is a test
@binds@
    }
}
fn compare(which: c_int, cases: c_int, port: Port) {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    connect();
    let mut report = vec![0u8; 3000];
    let run: unsafe extern "C" fn(c_int, c_int, Port, *mut u8, c_int, *mut c_int) -> c_int = unsafe { std::mem::transmute(original(c"rom2rust_run")) };
    let compared = unsafe { run(which, cases, port, report.as_mut_ptr(), 3000, std::ptr::null_mut()) };
    let text = CStr::from_bytes_until_nul(&report).unwrap().to_string_lossy();
    assert!(compared >= 0, "{text}");
    assert!(compared >= @enough@, "too few inputs were compared: {compared}");
    println!("{compared} inputs compared, all the same");
}
@sizes@@tests@