//! Widescreen: show more of the world, never a stretched picture.
//!
//! The extra width is 0 until [`set`] is called. Tests that compare with the original never call it, so they keep
//! checking the exact original behaviour. Write `240 + wide::extra()` where the original has `240`.

use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

#[cfg(not(test))]
fn shared<R>(f: impl FnOnce(&AtomicI32) -> R) -> R {
    static EXTRA: AtomicI32 = AtomicI32::new(0);
    f(&EXTRA)
}
/// Tests run at the same time. Each has a width of its own, or one would change the picture of another.
#[cfg(test)]
fn shared<R>(f: impl FnOnce(&AtomicI32) -> R) -> R {
    thread_local! { static EXTRA: AtomicI32 = const { AtomicI32::new(0) } }
    EXTRA.with(f)
}

/// Call at the start of a frame with the width being drawn now and the original width.
pub fn set(width: usize, original: usize) { shared(|e| e.store((width as i32 - original as i32).max(0), Relaxed)) }
/// Pixels more than the original, both sides together. Always even with [`width`].
pub fn extra() -> i32 { shared(|e| e.load(Relaxed)) }
/// Pixels more on each side. Add this to the x of everything in the world.
pub fn side() -> i32 { extra() / 2 }

/// The width that fills the display while every pixel keeps its shape. `shape` is the original picture's width divided by
/// its height as a player saw it: 1.5 for GBA, 4/3 for a console on a TV, even when its pixels were not square.
pub fn width(original: usize, shape: f32, display: [f32; 2], max: usize) -> usize {
    let wider = display[0] / display[1] / shape;
    if !wider.is_finite() || wider < 1.02 { return original } // the last 2 percent is not worth a change
    let extra = (original as f32 * (wider - 1.0) / 2.0).round() as usize * 2;
    (original + extra).min(original + max.saturating_sub(original) / 2 * 2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hud { Left, Center, Right }
/// Where a score, a life bar or a text box goes. `x` is its original position.
pub fn hud(x: i32, to: Hud) -> i32 { x + match to { Hud::Left => 0, Hud::Center => side(), Hud::Right => extra() } }

/// Is something at the original screen position `x` still in view? For the checks that skip, stop or remove things off screen.
pub fn visible(x: i32, w: i32, original: i32) -> bool { x + w > -side() && x < original + side() }

/// The left edge of the view, from the original camera's left edge. It stays inside a level `level` pixels wide.
/// A level narrower than the view is centred, and the result is negative.
pub fn camera(x: i32, original: i32, level: i32) -> i32 {
    let spare = level - (original + extra());
    if spare < 0 { spare / 2 } else { (x - side()).clamp(0, spare) }
}

/// 3D: widen a projection matrix from one shape to another, such as 4/3 to 16/9. The height stays the same.
/// For matrices stored as OpenGL, Direct3D, PSP and N64 do.
pub fn projection(m: &mut [f32; 16], from: f32, to: f32) { for i in [0, 4, 8, 12] { m[i] *= from / to } }
/// The same for matrices stored in rows, as GameCube and Wii do.
pub fn projection_rows(m: &mut [f32; 16], from: f32, to: f32) { for v in &mut m[..4] { *v *= from / to } }
/// 3D: the wider horizontal angle in radians, for code that decides what is in view.
pub fn angle(horizontal: f32, from: f32, to: f32) -> f32 { ((horizontal / 2.0).tan() * to / from).atan() * 2.0 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn the_width_fills_common_displays() {
        assert_eq!(width(240, 1.5, [1920.0, 1080.0], 480), 284);
        assert_eq!(width(240, 1.5, [2400.0, 1080.0], 480), 356);
        assert_eq!(width(480, 480.0 / 272.0, [1920.0, 1080.0], 700), 480, "PSP is already 16:9");
        assert_eq!(width(256, 4.0 / 3.0, [1920.0, 1080.0], 512), 342, "SNES pixels are not square");
        assert_eq!(width(240, 1.5, [1080.0, 1920.0], 480), 240, "never narrower than the original");
        assert_eq!(width(240, 1.5, [2400.0, 1080.0], 301), 300);
        assert_eq!(width(240, 1.5, [2400.0, 1080.0], 0), 240);
        assert_eq!(width(240, 1.5, [0.0, 0.0], 480), 240);
    }
    #[test] fn nothing_changes_at_the_original_width() {
        assert_eq!((extra(), side(), hud(200, Hud::Right), hud(9, Hud::Center), camera(30, 240, 1000)), (0, 0, 200, 9, 30));
        assert!(visible(239, 8, 240) && !visible(240, 8, 240) && visible(-7, 8, 240) && !visible(-8, 8, 240));
        set(284, 240);
        assert_eq!((extra(), side()), (44, 22));
        assert_eq!((hud(4, Hud::Left), hud(100, Hud::Center), hud(200, Hud::Right)), (4, 122, 244));
        assert!(visible(261, 8, 240) && !visible(262, 8, 240) && visible(-29, 8, 240) && !visible(-30, 8, 240));
        assert_eq!((camera(0, 240, 1000), camera(100, 240, 1000), camera(760, 240, 1000)), (0, 78, 716));
        assert_eq!((camera(0, 240, 284), camera(0, 240, 240)), (0, -22));
        set(200, 240);
        assert_eq!(extra(), 0);
    }
    #[test] fn a_wider_projection_keeps_the_height() {
        let (from, to) = (4.0 / 3.0, 16.0 / 9.0);
        let mut columns = [0.0; 16];
        (columns[0], columns[5], columns[8], columns[11]) = (1.5, 2.0, 0.1, -1.0);
        let mut rows = [0.0; 16];
        for r in 0..4 { for c in 0..4 { rows[r * 4 + c] = columns[c * 4 + r] } }
        let old = columns;
        projection(&mut columns, from, to);
        projection_rows(&mut rows, from, to);
        for r in 0..4 { for c in 0..4 { assert_eq!(rows[r * 4 + c], columns[c * 4 + r]) } }
        assert!((columns[0] - 1.125).abs() < 1e-6 && (columns[8] - 0.075).abs() < 1e-6);
        assert_eq!((columns[5], columns[11]), (old[5], old[11]));
        let half = (angle(1.0, from, to) / 2.0).tan() / 0.5f32.tan();
        assert!((half - 4.0 / 3.0).abs() < 1e-5);
    }
}
