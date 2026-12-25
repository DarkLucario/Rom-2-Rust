"""rom2rust controller: copy the tested controller module into a Rust project. Never replaces a file the project has changed."""
from pathlib import Path

from pipeline import common

KIT = Path(__file__).resolve().parents[1] / "controller_files"
FILES = {"gamepad.rs": "src/gamepad.rs", "gamepad_android.rs": "src/gamepad_android.rs",
         "GamepadBridge.java": "android/java/rom2rust/input/GamepadBridge.java"}


def install(project: Path) -> str:
    project = common.rust_project(project)
    out = []
    for name, rel in FILES.items():
        target, new = project / rel, (KIT / name).read_bytes()
        if target.is_file():
            out.append(("Already there: " if target.read_bytes() == new else "Kept your own version: ") + rel)
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(new)
        out.append("Added: " + rel)
    return "\n".join(out) + """

1. In src/lib.rs add:  pub mod gamepad;
2. Choose ONE way in:
   Rust-only app: add  #[cfg(target_os = "android")] mod gamepad_android;  and call gamepad_android::feed for each event.
   Java or Kotlin app: use GamepadBridge.java and pass its four Sink calls to Rust.
3. Call Gamepads::poll once per frame. Use Profile::psp, Profile::gba, or Profile::empty with bind.
4. Run: cargo test gamepad"""
