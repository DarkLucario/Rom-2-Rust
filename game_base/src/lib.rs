//! Your game is in `game.rs`. `base/` is the shared part; most games do not need to change it.

pub mod base;
pub mod game;
pub mod gamepad;
pub mod wide;
#[cfg(target_os = "android")]
mod gamepad_android;

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) { base::android::run::<game::MyGame>(app) }
