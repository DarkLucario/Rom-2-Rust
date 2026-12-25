# Android game base

The app around a converted game: picture, sound, touch, controller and saves. Your game is `src/game.rs`.

## Your game

```rust
impl Game for MyGame {
    fn setup() -> Setup { Setup::gba() }          // or psp(), or your own size, speed and buttons
    fn new(saves: &Saves) -> Self { ... }         // load the save here
    fn frame(&mut self, io: &mut Io) { ... }      // one frame of the original game
    fn pause(&mut self, saves: &Saves) { ... }    // the app may be stopped after this: save here
}
```

In `frame`:

| Use | For |
|---|---|
| `io.input.held`, `io.input.pressed` | The original console's own button bits |
| `io.input.stick`, `io.input.touch` | The left stick, and the touched game pixel |
| `io.screen.copy_555(&frame, width)` | A finished GBA or PSP 5551 frame, `width` pixels wide. `copy_565` for PSP 5650, or write `pixels` |
| `io.wide`, `io.screen.set_width(...)` | The width that fills this display, and the width you draw now |
| `io.sound.extend(...)` | Exactly `io.samples` stereo samples: left, right, left, right |
| `io.saves.write("slot1", &data)` | Saves at once. `read` gives the newest undamaged save |

## Widescreen

The picture starts as wide as the display: 284 pixels instead of 240 for a GBA game on 16:9. Draw all of it, using `io.screen.width`.

- At the start of each frame call `wide::set(io.screen.width, 240)`. Then write `240 + wide::extra()` where the original means its right edge.
- `wide::hud` places scores, `wide::visible` replaces off-screen checks, and `wide::camera` stops at the level's edges.
- For a GBA game on `src/gba/`, `picture::AROUND` says for each background how it goes on beside the original screen: its own map, its mirror image, a pattern again, or a frame or text box that gets longer (`Way` in `picture.rs`). Make a table with one entry for each screen. `picture::MOVED` moves sprites, such as counters that belong to an edge: set it when the sprite list goes to the screen.
- A screen that is not converted yet, such as a menu: `io.screen.set_width(240)` in each frame. It is shown in its own shape with black sides.
- `max_width` in `Setup` is the widest picture your game can draw. Set it to the original width to turn widescreen off.
- Press SELECT in the demo to compare both.

`rom2rust widescreen THIS_FOLDER ORIGINAL_SOURCE gba` lists the steps and the places in the original that need this.

## Commands

```powershell
cargo test
.\build.ps1
.\build.ps1 -Install
adb logcat -s game
```

`rom2rust swarm THIS_FOLDER` looks for crashes: many games at once, with random buttons. `rom2rust qa THIS_FOLDER` tests the whole game and writes `QA.md`.

The log shows speed and sound every five seconds. `gaps` counts the times the sound ran out, which can be heard.

## Files

| File | Job |
|---|---|
| `src/base/mod.rs` | The `Game` interface, and `Machine`, which runs a game on the PC or on Android |
| `src/base/screen.rs`, `gl.rs` | The picture: colours and size, and drawing it |
| `src/base/sound.rs`, `aaudio.rs` | The sound queue that prevents crackling, and Android's output |
| `src/base/touch.rs` | On-screen buttons. Change the layouts here |
| `src/base/saves.rs`, `clock.rs` | Safe save files, and the right speed on any display |
| `src/base/android.rs` | Window, events, pause and resume |
| `src/wide.rs` | Widescreen: the width, and where things go on a wider picture |
| `src/gamepad.rs` | Controllers. Change which button does what with `Profile::bind` |
| `android/AndroidManifest.xml` | The app's name and id. Change the id before you share the app |
| `examples/swarm.rs` | One of those games. Add what takes yours to other levels |

## Good to know

- 2D only: the game hands over a finished picture. A 3D game needs its own renderer.
- Saves stay when the app is updated and are deleted when it is uninstalled.
- `build.ps1` signs with Android's debug key. Use your own key for a release. An update must have the same key as the installed app.
- Needs Android 9 or newer on a 64-bit ARM device.
