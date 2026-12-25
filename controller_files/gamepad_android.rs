//! Connects `gamepad.rs` to an `android-activity` app (Rust-only apps, no Java).
//! Call [`feed`] for every input event. Call `release_all` on `MainEvent::LostFocus` and `MainEvent::Pause`.
//! `android-activity` does not report a pad being unplugged. If that matters, use `GamepadBridge.java` instead.

use crate::gamepad::{is_controller, Gamepads, AXES};
use android_activity::{input::{InputEvent, KeyAction, MotionAction}, InputStatus};

pub fn feed(pads: &mut Gamepads, event: &InputEvent) -> InputStatus {
    let used = match event {
        InputEvent::KeyEvent(e) if is_controller(u32::from(e.source()) as i32) => {
            let code = u32::from(e.key_code()) as i32;
            match e.action() {
                KeyAction::Down => pads.key(e.device_id(), code, true),
                KeyAction::Up => pads.key(e.device_id(), code, false),
                _ => false,
            }
        }
        InputEvent::MotionEvent(e) if is_controller(u32::from(e.source()) as i32) && e.action() == MotionAction::Move && e.pointer_count() > 0 => {
            let p = e.pointer_at_index(0);
            pads.axes(e.device_id(), AXES.map(|a| p.axis_value((a as u32).into())));
            true
        }
        _ => false,
    };
    if used { InputStatus::Handled } else { InputStatus::Unhandled }
}
