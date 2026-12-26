//! Android's own sound output (AAudio, in the system since Android 8).

use super::sound::Queue;
use std::{ffi::c_void, ptr::null_mut, sync::{atomic::Ordering::Relaxed, Arc}};

#[link(name = "aaudio")]
extern "C" {
    fn AAudio_createStreamBuilder(builder: *mut *mut c_void) -> i32;
    fn AAudioStreamBuilder_setFormat(b: *mut c_void, format: i32);
    fn AAudioStreamBuilder_setChannelCount(b: *mut c_void, count: i32);
    fn AAudioStreamBuilder_setPerformanceMode(b: *mut c_void, mode: i32);
    fn AAudioStreamBuilder_setUsage(b: *mut c_void, usage: i32);
    fn AAudioStreamBuilder_setDataCallback(b: *mut c_void, f: extern "C" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> i32, user: *mut c_void);
    fn AAudioStreamBuilder_setErrorCallback(b: *mut c_void, f: extern "C" fn(*mut c_void, *mut c_void, i32), user: *mut c_void);
    fn AAudioStreamBuilder_openStream(b: *mut c_void, stream: *mut *mut c_void) -> i32;
    fn AAudioStreamBuilder_delete(b: *mut c_void) -> i32;
    fn AAudioStream_getSampleRate(s: *mut c_void) -> i32;
    fn AAudioStream_getFramesPerBurst(s: *mut c_void) -> i32;
    fn AAudioStream_setBufferSizeInFrames(s: *mut c_void, frames: i32) -> i32;
    fn AAudioStream_getXRunCount(s: *mut c_void) -> i32;
    fn AAudioStream_requestStart(s: *mut c_void) -> i32;
    fn AAudioStream_close(s: *mut c_void) -> i32;
}

/// What the callbacks read. The queue is set after the stream has told us its rate.
struct Shared { queue: std::sync::OnceLock<Arc<Queue>> }

extern "C" fn data(_: *mut c_void, user: *mut c_void, out: *mut c_void, frames: i32) -> i32 {
    // SAFETY: `user` lives until the stream is closed, and AAudio gives room for `frames` stereo i16 frames.
    let (shared, out) = unsafe { (&*(user as *const Shared), std::slice::from_raw_parts_mut(out as *mut i16, frames.max(0) as usize * 2)) };
    match shared.queue.get() { Some(q) => q.fill(out), None => out.fill(0) }
    0 // continue
}
extern "C" fn error(_: *mut c_void, user: *mut c_void, _: i32) {
    // SAFETY: as above. The stream may not be closed from here, so the main loop does it.
    if let Some(q) = unsafe { &*(user as *const Shared) }.queue.get() { q.lost.store(true, Relaxed) }
}

pub struct Output { stream: *mut c_void, shared: *mut Shared, pub rate: u32, /** So many samples it takes at once. */ pub burst: u32 }
impl Output {
    /// Opens the output. Nothing is heard until [`Output::start`].
    pub fn open() -> Result<Self, i32> {
        let shared = Box::into_raw(Box::new(Shared { queue: Default::default() }));
        let (mut b, mut stream) = (null_mut(), null_mut());
        // SAFETY: plain AAudio calls, in the documented order. `shared` is freed in Drop, or below when opening fails.
        unsafe {
            let mut result = AAudio_createStreamBuilder(&mut b);
            if result == 0 {
                AAudioStreamBuilder_setFormat(b, 1); // 16-bit
                AAudioStreamBuilder_setChannelCount(b, 2);
                // The low-latency mode wakes the processor several hundred times a second. The normal one takes large pieces: less power, and nothing is ever late.
                AAudioStreamBuilder_setPerformanceMode(b, 10);
                AAudioStreamBuilder_setUsage(b, 14); // game
                AAudioStreamBuilder_setDataCallback(b, data, shared.cast());
                AAudioStreamBuilder_setErrorCallback(b, error, shared.cast());
                result = AAudioStreamBuilder_openStream(b, &mut stream);
                AAudioStreamBuilder_delete(b);
            }
            if result != 0 { drop(Box::from_raw(shared)); return Err(result) }
            let burst = AAudioStream_getFramesPerBurst(stream);
            AAudioStream_setBufferSizeInFrames(stream, burst * 2);
            Ok(Self { stream, shared, rate: AAudioStream_getSampleRate(stream) as u32, burst: burst.max(1) as u32 })
        }
    }
    pub fn start(&self, queue: Arc<Queue>) -> bool {
        // SAFETY: both pointers are valid until Drop.
        unsafe { let _ = (*self.shared).queue.set(queue); AAudioStream_requestStart(self.stream) == 0 }
    }
    /// Times Android itself was late.
    pub fn late(&self) -> i32 { unsafe { AAudioStream_getXRunCount(self.stream) } }
}
impl Drop for Output {
    // SAFETY: close waits for the callbacks to end, so `shared` is no longer used.
    fn drop(&mut self) { unsafe { AAudioStream_close(self.stream); drop(Box::from_raw(self.shared)) } }
}
