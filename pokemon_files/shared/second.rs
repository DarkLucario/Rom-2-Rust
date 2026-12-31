//! The second display: `SecondScreen.java` gives its surface and what is touched there, and the pages are drawn on it. On the PC there is none.
use crate::base::screen::Screen;
use std::sync::{atomic::{AtomicU32, Ordering::Relaxed}, Mutex};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Touch { Tap(i32, i32), Drag(i32) }
static TOUCHES: Mutex<Vec<Touch>> = Mutex::new(vec![]);
/// Width and height in pixels, 0 without a second display.
static SIZE: AtomicU32 = AtomicU32::new(0);

/// How many pixels of the display one of the pages takes, and how large the pages are then.
pub fn layout(w: usize, h: usize) -> (usize, usize, usize) { let by = (w / 270).min(h / 230).max(1); (by, w.div_ceil(by), h.div_ceil(by)) }
pub fn size() -> Option<(usize, usize)> { let s = SIZE.load(Relaxed); (s != 0).then(|| { let (_, w, h) = layout((s >> 16) as usize, (s & 0xFFFF) as usize); (w, h) }) }
pub fn touches() -> Vec<Touch> { std::mem::take(&mut TOUCHES.lock().unwrap_or_else(|e| e.into_inner())) }

/// A finger: down, moved, up. Android tells it on its own thread, in pixels of the display.
pub struct Finger { from: [f32; 2], last: f32, moved: bool }
pub fn finger(f: &mut Option<Finger>, what: i32, x: f32, y: f32, by: f32) -> Option<Touch> {
    match what {
        0 => { *f = Some(Finger { from: [x, y], last: y, moved: false }); None }
        2 => { let f = f.as_mut()?; f.moved |= (x - f.from[0]).abs().max((y - f.from[1]).abs()) > 8.0 * by; if !f.moved { return None } let d = ((f.last - y) / by) as i32; f.last -= d as f32 * by; (d != 0).then_some(Touch::Drag(d)) }
        1 => { let f = f.take()?; (!f.moved).then_some(Touch::Tap((x / by) as i32, (y / by) as i32)) }
        _ => { *f = None; None }
    }
}

#[cfg(not(target_os = "android"))]
pub fn show(_: &Screen) {}

#[cfg(target_os = "android")]
pub use android::show;
#[cfg(target_os = "android")]
mod android {
    use super::*;
    use std::ffi::c_void;
    #[repr(C)] struct Rect { left: i32, top: i32, right: i32, bottom: i32 }
    #[repr(C)] struct Buffer { width: i32, height: i32, stride: i32, format: i32, bits: *mut c_void, reserved: [u32; 6] }
    #[link(name = "android")]
    extern "C" {
        fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
        fn ANativeWindow_release(w: *mut c_void);
        fn ANativeWindow_setBuffersGeometry(w: *mut c_void, width: i32, height: i32, format: i32) -> i32;
        fn ANativeWindow_lock(w: *mut c_void, out: *mut Buffer, dirty: *mut Rect) -> i32;
        fn ANativeWindow_unlockAndPost(w: *mut c_void) -> i32;
    }
    const RGBA: i32 = 1;
    struct Window { at: *mut c_void, by: usize }
    // SAFETY: Android's window may be used on any thread, by one at a time. The lock around it sees to that.
    unsafe impl Send for Window {}
    impl Drop for Window { fn drop(&mut self) { unsafe { ANativeWindow_release(self.at) } } }
    static WINDOW: Mutex<Option<Window>> = Mutex::new(None);
    static FINGER: Mutex<Option<Finger>> = Mutex::new(None);

    /// Only when the picture is a new one. Each pixel of the pages becomes a square.
    pub fn show(s: &Screen) {
        let window = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = window.as_ref() else { return };
        // SAFETY: Android fills in the buffer, and every write stays inside its width, height and stride.
        unsafe {
            let mut b: Buffer = std::mem::zeroed();
            if ANativeWindow_lock(w.at, &mut b, std::ptr::null_mut()) != 0 { return }
            if b.format == RGBA && !b.bits.is_null() {
                for y in 0..b.height as usize {
                    let line = std::slice::from_raw_parts_mut((b.bits as *mut u32).add(y * b.stride as usize), b.width as usize);
                    let from = (y / w.by).min(s.height - 1) * s.width;
                    let row = &s.pixels[from..from + s.width];
                    for (part, p) in line.chunks_mut(w.by).zip(row) { part.fill(*p) }
                }
            }
            ANativeWindow_unlockAndPost(w.at);
        }
    }
    /// The surface is there, has another size, or (null) goes away. When this returns, nothing draws on the old one any more.
    #[no_mangle]
    pub extern "system" fn Java_rom2rust_game_SecondScreen_surface(env: *mut c_void, _: *mut c_void, surface: *mut c_void, w: i32, h: i32) {
        let mut window = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        SIZE.store(0, Relaxed);
        *window = None;
        if surface.is_null() || !(1..0x7FFF).contains(&w) || !(1..0x7FFF).contains(&h) { return }
        // SAFETY: called by Java with its own environment and a living surface.
        unsafe {
            let at = ANativeWindow_fromSurface(env, surface);
            if at.is_null() { return }
            ANativeWindow_setBuffersGeometry(at, w, h, RGBA);
            *window = Some(Window { at, by: layout(w as usize, h as usize).0 });
        }
        SIZE.store((w as u32) << 16 | h as u32, Relaxed);
        crate::base::android::log(&format!("second display {w} x {h}"));
    }
    #[no_mangle]
    pub extern "system" fn Java_rom2rust_game_SecondScreen_touch(_: *mut c_void, _: *mut c_void, what: i32, x: f32, y: f32) {
        let s = SIZE.load(Relaxed);
        if s == 0 { return }
        let by = layout((s >> 16) as usize, (s & 0xFFFF) as usize).0 as f32;
        if let Some(t) = finger(&mut FINGER.lock().unwrap_or_else(|e| e.into_inner()), what, x, y, by) { let mut all = TOUCHES.lock().unwrap_or_else(|e| e.into_inner()); if all.len() < 64 { all.push(t) } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn whole_pixels_on_known_displays() { assert_eq!((layout(1240, 1080), layout(640, 480), layout(100, 100)), ((4, 310, 270), (2, 320, 240), (1, 100, 100))) }
    #[test] fn a_tap_and_a_drag() {
        let mut f = None;
        assert_eq!((finger(&mut f, 0, 40.0, 80.0, 4.0), finger(&mut f, 2, 44.0, 82.0, 4.0), finger(&mut f, 1, 44.0, 82.0, 4.0)), (None, None, Some(Touch::Tap(11, 20))));
        finger(&mut f, 0, 40.0, 200.0, 4.0);
        assert_eq!((finger(&mut f, 2, 40.0, 100.0, 4.0), finger(&mut f, 1, 40.0, 100.0, 4.0)), (Some(Touch::Drag(25)), None));
        assert_eq!(finger(&mut f, 1, 1.0, 1.0, 4.0), None);
    }
}
