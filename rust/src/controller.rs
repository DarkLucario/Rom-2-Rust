//! rom2rust controller: copies the tested controller module into a Rust project. Never replaces a file that the project has changed.
use std::fs;
use std::path::Path;

use crate::common::{Res, rust_project};
use crate::packed;

const FILES: [(&str, &str); 3] = [
    ("gamepad.rs", "src/gamepad.rs"),
    ("gamepad_android.rs", "src/gamepad_android.rs"),
    ("GamepadBridge.java", "android/java/rom2rust/input/GamepadBridge.java"),
];

const NEXT: &str = r#"

1. In src/lib.rs add:  pub mod gamepad;
2. Choose ONE way in:
   Rust-only app: add  #[cfg(target_os = "android")] mod gamepad_android;  and call gamepad_android::feed for each event.
   Java or Kotlin app: use GamepadBridge.java and pass its four Sink calls to Rust.
3. Call Gamepads::poll once per frame. Use Profile::psp, Profile::gba, or Profile::empty with bind.
4. Run: cargo test gamepad"#;

/// Copies one file into the project, if there is none yet. Says what it did.
pub fn add(from: &Path, project: &Path, to: &str) -> Res<String> {
    let failed = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let (target, new) = (project.join(to), fs::read(from).map_err(|e| failed(from, e))?);
    if target.is_file() {
        let old = fs::read(&target).map_err(|e| failed(&target, e))?;
        return Ok(format!("{}{to}", if old == new { "Already there: " } else { "Kept your own version: " }));
    }
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder).map_err(|e| failed(folder, e))?;
    }
    fs::write(&target, new).map_err(|e| failed(&target, e))?;
    Ok(format!("Added: {to}"))
}

pub fn install(root: &Path, project: &Path) -> Res<String> {
    let project = rust_project(project)?;
    let files = packed::folder(root)?;
    let said: Vec<String> = FILES.iter().map(|(name, to)| add(&files.join("controller_files").join(name), &project, to)).collect::<Res<_>>()?;
    Ok(said.join("\n") + NEXT)
}
