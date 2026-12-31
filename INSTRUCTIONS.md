# Instructions

Step by step, from an empty PC to your first game in Rust. Every command here is typed into PowerShell. More detail about each part is in [README.md](README.md), and [RESULTS.md](RESULTS.md) shows four finished conversions.

No games are included. Use only games that you may use.

## 1. Install what it needs

Windows only.

| What | Where from | Needed for |
|---|---|---|
| Git | [git-scm.com](https://git-scm.com) | getting this repository |
| Rust, a recent version | [rustup.rs](https://rustup.rs) | everything |
| Visual Studio with "Desktop development with C++" | [visualstudio.microsoft.com](https://visualstudio.microsoft.com) | everything. The free Community edition is enough |
| Android Studio, and in its SDK Manager under "SDK Tools": "NDK (Side by side)" | [developer.android.com/studio](https://developer.android.com/studio) | everything: the NDK contains the C compiler that the pipeline uses |
| Java (JDK) 21 | [adoptium.net](https://adoptium.net) | ROMs and the Android app |
| Ghidra | [its releases on GitHub](https://github.com/NationalSecurityAgency/ghidra/releases) | ROMs and other programs without source code |

Then two more parts for Android:

```powershell
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

## 2. Get it and build it

```powershell
git clone https://github.com/DarkLucario/Rom-2-Rust
cd Rom-2-Rust
cargo build --release --manifest-path rust/Cargo.toml
```

The build takes one to a few minutes.

Unpack Ghidra to `tools\ghidra` inside this folder, so that `tools\ghidra\support\analyzeHeadless.bat` exists. If you keep it elsewhere, as in `D:\my-tools\ghidra`, name the folder around it instead:

```powershell
setx ROM2RUST_TOOLS "D:\my-tools"
```

That counts in every PowerShell window that you open afterwards.

## 3. Check it

```powershell
.\rom2rust doctor
```

| Row starts with | Meaning |
|---|---|
| `OK` | found |
| `CHECK` | missing, and the pipeline needs it. The row says where it looked |
| `INFO` | missing, but only some commands use it. You can go on |

A `CHECK` for Ghidra does not matter for step 4, which starts from C code.

## 4. First try: the small game in `example`

`example/game.c` is a tiny Game Boy Advance game in C: a ball that you move, a sound and a bar. These commands turn it into Rust. They make two new folders next to this one.

```powershell
.\rom2rust game ..\my-game
.\rom2rust split example ..\my-work
.\rom2rust run ..\my-work ..\my-game --models none
.\rom2rust work ..\my-work data ..\my-game
.\rom2rust console ..\my-game
```

| Command | What it does |
|---|---|
| `game` | makes the Android project that the game goes into |
| `split` | cuts the C code into small pieces, the cards |
| `run` | writes the Rust for each card and compares it with the original. `--models none`: without an AI model |
| `work ... data` | brings over the game's tables, pictures and other data |
| `console` | puts a GBA around the game: screen, sound, buttons, saves |

`run` should say `Done: game-c-001, all of it matches the original.` It also sets one card aside, `include-gba-io-reg-h-001`. That is right: this file only holds names for the hardware, and `console` brings its own.

Now look at the map of all cards:

```powershell
start ..\my-work\PROGRESS.html
```

Green squares are done. Below the map you see where the time and the data went.

## 5. Play it on Android

```powershell
cd ..\my-game
.\build.ps1
```

The app is then `out\my_game.apk`. With a device on USB, where USB debugging is switched on, this installs and starts it:

```powershell
.\build.ps1 -Install
```

It needs Android 9 or newer on a 64-bit ARM device. Yellow warnings during the build are harmless.
If it says that there is no debug key, build any app once in Android Studio.

## 6. Your own C project

The same commands, with your folder instead of `example`. For a GBA game do all of step 4. For any other C code a plain Rust project is enough:

```powershell
cargo new --lib --vcs none ..\my-port
.\rom2rust split C:\path\to\source ..\my-work
.\rom2rust run ..\my-work ..\my-port --models none
```

Without a model the pipeline writes what it can by itself and sets the rest aside. For the rest see step 8.

### C++ source batches

For new Azahar/Citra projects with the Android JNI tree and bundled dependencies, `convert` selects the Android NDK (arm64-v8a, API 29). Install an NDK under the Android SDK, CMake and Ninja. This profile includes the emulator's Dynarmic adapters, ARM64 shader compiler, Vulkan and OpenGL ES paths and caches, Cubeb and JNI input. Third-party JIT implementations remain native dependencies. Kotlin sources are inventoried separately from C++ drafts. ARM64 drafts require device verification. Source conversion does not package an APK.

Use `convert SOURCE NEW_FOLDER --no-apk` for the headless host profile. Existing projects resume their saved graph. Use a separate new folder to change targets. For a standalone inventory only, use `split SOURCE NEW_CARDS --android-arm64`. An Android configuration failure stops the split to avoid falling back to a host scan.

For a CMake source archive, this command processes one round of up to 48 C++ translation units.

```powershell
.\rom2rust convert C:\path\to\source.tar.xz ..\my-project --cards 48 --models none
```

Use `work CARDS map` to refresh the draft inventory from existing statuses and files without converting again. `work CARDS map --frames REPORT.csv` records the counts and SHA-256 of a two-screen RGB comparison report for the tested build. Rows must start at frame 1 and be consecutive. A matching pair has equal native and candidate peaks and zero differing pixels and maximum delta on both screens. Importing a report replaces the previous runtime summary and leaves all card verdicts intact.

The dashboard distinguishes draft files, cards with draft items and no recorded deferrals, syntax errors or failed checks, individual function results and whole-card verification. Shared modules contribute their checks once. Drafts can still fail type checking or behave incorrectly.

On the same unchanged source snapshot, `run CARDS PORT --keep-drafts --models none` also keeps older drafts with items and no recorded issues. Normal runs reconsider older generator versions. Missing outputs and failed comparisons are retried. Reuse never upgrades a verdict or changes the recorded generator version. Use a fresh project for a different build target.

C++ uses the ROM runner's round size. Here each unit is one source file and may cover several cards. Omit `--cards` to continue through subsequent rounds. To limit concurrency explicitly on an existing project, use `.\rom2rust run ..\my-project\cards ..\my-project\port --cards 48 --at-once 2 --models none`.

The runner reserves 2.5 GiB for other programs when scheduling workers. Each parallel worker and its Clang processes share a Windows job limit of at most 3 GiB. After an allocation failure the runner can retry that unit alone, using up to 8 GiB within the same available memory budget.

Ghidra waits for memory too: for its heap (2 GB, or what `GHIDRA_HEADLESS_MAXMEM` says), 1 GB for the rest of it, and the 2.5 GB that stay free. After half an hour it gives up and says how much is missing. If other programs take the memory while it runs, it starts once more.

The project keeps up to 3 GiB of compressed Clang listings in `cards\.rom2rust\cpp-ast`. A retry checks the compiler, flags, source and preprocessed headers before reuse. A cache hit still runs the current Rust translator. See `REPORT.md` for worker and cache counts.

At the end all drafts are compiled together. A draft that compiles is not proven: only a comparison with the original does that. To look at one file, or to compile again without a new conversion:

```powershell
.\rom2rust check-cpp ..\my-project\cards src\folder\file.cpp draft.rs
.\rom2rust compile-cpp ..\my-project
```

What the translator cannot write yet keeps its name and signature, and stops the program with "not translated yet" and the reason when something uses it. `REPORT.md` counts those apart.

## 7. A game of which you only have the ROM

This works by itself for **Game Boy Advance** games. It needs Ghidra and Java.

One command does everything, with a `.gba` file or a `.zip` that has one in it:

```powershell
.\rom2rust convert "C:\path\to\game.zip" ..\my-game-rust
```

It looks whether this ROM has a project already, unpacks and identifies it, cuts it into cards, writes and compares the Rust, takes over the data, adds the console, and plays the port against the original. No AI model is used unless you add `--models`. What it cannot do is set aside, and everything that is left is in `REPORT.md` at the end. After a stop, the same command goes on. `cards\PROGRESS.html` in the new folder shows how far it is once the cards are cut.

The same steps one by one:

```powershell
cargo new --lib --vcs none ..\my-port
.\rom2rust identify C:\path\to\game.gba
.\rom2rust split C:\path\to\game.gba ..\my-work
.\rom2rust run ..\my-work ..\my-port --models none
.\rom2rust work ..\my-work data ..\my-port
.\rom2rust console ..\my-port
```

Then let the port play without a window. It writes pictures, the sound and the save into the folder `played`:

```powershell
cd ..\my-port
cargo run --release --bin headless -- C:\path\to\game.gba --out ..\played --frames 3000 --every 100
```

To compare, let the original play too, from the folder `Rom-2-Rust`:

```powershell
.\rom2rust emulate C:\path\to\game.gba --out ..\original --frames 3000 --every 100
```

To press buttons, write them into a text file and add `--input keys.txt` to both. Each line is a frame and the buttons that are held from then on; `-` lets go:

```
120 START
125 -
300 A+RIGHT
```

Good to know:

- "Matches the original" is about each function and the inputs that were tried. Play the port as far as you can: it can stop at a function that nobody found, and then says at which address.
- The automatic playback check runs on the PC without a window. To make an Android app from the same port, follow the steps below.
- ROMs of the DS, 3DS, NES and Genesis are recovered and cut into cards too, but the tests for their cards have to be written by hand.
- Do not share the port of a game that is not yours. It contains the game's pictures, sound and text.

### Automatic gameplay checks

Each conversion replays the original and port using the same input script. The default smoke test runs 3,000 frames without buttons and checks boot at frame 1. See the seven milestones in `cards/PROGRESS.html`. An unconfigured milestone has no evidence. A successful smoke test alone does not prove a game is playable.

To test a longer route, put `gameplay.json` in the conversion folder next to `port`. Use the original player's `frames.tsv` and inspect the corresponding pictures to label scenes. This example shows the format with illustrative hashes. Replace them with the 16 hexadecimal digits from the original's picture column at each chosen frame.

```json
{
  "frames": 9000,
  "input": "121 START\n126 -\n200 A\n205 -\n600 RIGHT\n650 -\n1200 START\n1205 -",
  "boot": [1, "0000000000000001"],
  "title": [120, "0000000000000002"],
  "menu": [180, "0000000000000003"],
  "new_game": [450, "0000000000000004"],
  "gameplay": [720, "0000000000000005"],
  "save": [1800, "0000000000000006"],
  "resume": "121 START\n126 -\n180 A\n185 -",
  "reload": [400, "0000000000000007"],
  "ending": [9000, "0000000000000008"]
}
```

Use increasing frame numbers for the main route. Omit scenes you have yet to identify. Each input line sets the held buttons from that frame until the next change. Combine buttons with `+` and release with `-`. Supply save and reload together. The reload frame counts from a separate restart with each player's own matching save. Use a known route that loads that save. Menu, new game and gameplay each require an observed button press and a picture change since the preceding checkpoint. Ending requires all preceding milestones on the same route.

The report links the run to `replays/run-*/`. Each run retains both players' frame logs, pictures, checkpoint memory and sound, plus the Rust player's recent calls. Keep these files private. The files of the original's player are kept in `replays/originals` too. When the ROM, buttons, save and player are the same in the next run, they are checked and used again, and only the port is played. The first detected difference includes exact frame order, button masks and polls, checkpoint memory, save bytes or stereo PCM samples. Audio sample positions convert to approximate frame numbers. Timing and hardware register differences can fail strict checks even with visually similar output.

Repeating the conversion checks the best matching prefix and previously verified milestones for the same ROM and route. A missing function with a unique blocked owner gets one automatic retry per address and recorder version. The pipeline reruns playback after that attempt. Unknown addresses, completed cards and ambiguous owners stay unchanged.

### Android from a GBA conversion

By default `convert` builds a private debug-signed ARM64 APK under `android` when the port has passed its gameplay check on the PC. Otherwise it leaves out the app and its emulator test, says so in `REPORT.md`, and keeps an APK of an earlier run as it was. `--apk-anyway` builds them all the same, so an incomplete port can still package successfully. Check `REPORT.md` for the exact path and gameplay failures. For desktop-only conversion, clear **Build private Android APK (ARM64)** in the launcher or pass `--no-apk`. The pipeline does not install or launch the app on a device.

For a separate Android project after the console step, choose a new folder with a distinct name for each app. The first path is the conversion folder containing `rom` and `port`. Use the Android tools from step 1.

```powershell
.\rom2rust android "C:\Games\My-Game-Rust" "C:\Games\My-Game-Android"
& "C:\Games\My-Game-Android\build.ps1"
```

The signed APK in the app's `out` folder targets Android 9 or later on ARM64 handhelds such as the AYN Thor. Keep it private because it includes the local ROM. Keep the conversion folder in place. After a port update, run only the second command. To upgrade an unmodified older ROM frontend, first run `.\rom2rust android-refresh "C:\Games\My-Game-Rust" "C:\Games\My-Game-Android"`. Conversion also checks for this upgrade automatically. Custom Android sources are preserved. The app reads the port and ROM directly at build time.

Generated GBA apps request the display width automatically. On a 16:9 display, a compatible 512-pixel tile background can show 284 × 160 pixels. Narrow tile maps and bitmap scenes retain the original 240 × 160 view to avoid wrapping text and scenery. The desktop comparison stays at 240 × 160. Use the D-pad or left stick, south and east buttons for A and B, and L1 and R1 for the shoulders. Touch controls are also available. Saves use the ROM console's EEPROM support. The app runs a missing function in an interpreter, straight from the ROM, and logs its address once: `adb logcat -s game` shows `FALLBACK: unported target`. The desktop comparison keeps this off, so missing code still fails there. `headless --interp-fallback` turns it on for a manual run, and `--wide 284` writes the pictures as wide as the app shows them. A wait longer than two seconds for a frame, or a fault in the interpreted code, shows `PORT STOPPED`.

### Test the app in an emulator

`convert` does this by itself after it has built the APK, and writes the result into `REPORT.md`. It plays the route in `gameplay.json`, or the scripts in `android-test`. `--no-apk-test` leaves it out. The x86_64 test app has quicker build settings than the ARM64 app for players. `--abi arm64-v8a` tests with exactly the settings of that app, more slowly. By hand:

Once: `rustup target add x86_64-linux-android`, and in Android Studio's Device Manager a virtual device with an x86_64 image. Then:

```powershell
.\rom2rust android-test "C:\Games\My-Game-Rust" --input keys.txt --frames 3000 --at 600,1500,3000
```

It needs no window and leaves other devices alone: it starts its own emulator, speaks only to that one, and closes it. The virtual device itself is not changed. The first test build takes many minutes, later ones only what changed. The test build waits 45 seconds for a frame instead of two, so that a slow PC does not end the game. The report names frames over two seconds. Only one test runs at a time on a PC, the next one waits. The emulator needs 5 GB of free memory, and 14 GB that Windows can still give out (Task Manager, Performance, Memory: the difference between the two numbers under Committed). The test waits half an hour for it, then it says `NOT TESTED`. Do not run it while `convert` works on the same project.

| Option | Meaning |
|---|---|
| `--input FILE` | The button script, as for `rom2rust emulate`: `120 START`, `125 -`. Without it: `android-test\keys.txt` in the project, or no buttons |
| `--input-after FILE` | The script after the restart, to open the save. Without it: `android-test\keys-after.txt`, or the first script again |
| `--late SAVE.sav`, `--input-late FILE` | One more run, from a save that was made far into the game, and the buttons that load it. Without them: `android-test\late.sav` and `keys-late.txt`, or no such run. The save is the original's own file. It is only copied into the test app |
| `--frames N` | How long. Without it: to the end of the longest script, at least 1800, or as long as the route in `gameplay.json` |
| `--at 60,600` | The frames whose pictures are compared pixel by pixel and shown in the report. Without it: twelve, evenly spread. The first wrong frame is added |
| `--pc FOLDER`, `--original FOLDER` | Results that were made before, instead of playing on the PC now |
| `--abi arm64-v8a` | Test the ARM64 code instead. The emulator translates it, which is slower |
| `--avd NAME`, `--screen 1080x1920` | Another virtual device, another screen |

The project is a conversion with `rom`, `port` and `android`, or an app from `rom2rust game`. With more than one app, name its folder after the project. A console other than the GBA works as soon as its project has an app from `game_base` and a `port/src/bin/headless.rs` with the usual options. Until then the command ends with `NOT TESTED` and an error.

`android-test\run-*\report.html` shows each check, the pictures of app, PC and original side by side, the different pixels, and the whole screen. `result.json` has the same for programs, and Android's logs lie next to it. Exit code: 0 passed, 1 failed, 2 nothing failed but something was not tested. These files are private: they show the game, and the test APK contains the ROM.

What it does not tell:

- Sound: every sample that the game gives to the app is compared with the port on the PC. What Android and the loudspeaker make of it is not. A game that makes its sound on a thread of its own (`Game::music`) is `not tested`.
- A script can prove saving and loading only when the game saves in it, and looks different afterwards.
- A game with a clock chip reads the real time, so pictures that depend on the time of day can differ.
- The graphics chip, the speed and the controller of a real device.

## 8. With a local AI model (optional)

For cards that the pipeline cannot write by itself, it can ask a model on your own PC. Start a [llama.cpp](https://github.com/ggml-org/llama.cpp) server, tell the pipeline its address, and name the model as the server does:

```powershell
$env:ROM2RUST_MODELS = "http://127.0.0.1:8080"
.\rom2rust run ..\my-work ..\my-port --models NAME_OF_THE_MODEL
```

This can take hours or days for a big game. `--hours 2` or `--cards 5` sets a limit.

With a model there is also a quick way for one single file, in many languages:

```powershell
.\rom2rust translate C:\path\to\script.py
```

## 9. Stop, go on, and look

| You want to | Do this |
|---|---|
| stop a run | press Ctrl+C, or type `.\rom2rust run ..\my-work stop` in another window |
| go on | the same `run` command again. It continues where it stopped |
| see how far it is | open `PROGRESS.html` in the work folder, or `.\rom2rust work ..\my-work` |
| see why cards were set aside | `.\rom2rust work ..\my-work aside` |
| look for crashes in a game with C source | `.\rom2rust swarm ..\my-game`: many games at once with random buttons |
| test the whole game | `.\rom2rust qa ..\my-game`, see "The last step" in the README |
| see all commands | `.\rom2rust --help` |

## 10. Update

Not while a `run` is working:

```powershell
git pull
cargo build --release --manifest-path rust/Cargo.toml
```

## When something goes wrong

| It says | Do this |
|---|---|
| `rom2rust is not built yet` | step 2, the `cargo build` line |
| `CHECK \| Ghidra \| Missing` | step 2: the folder must be named `ghidra`, with `support` directly in it. After `setx`, open a new PowerShell window |
| `CHECK \| Android compiler \| Missing` or `No Android NDK clang was found` | install "NDK (Side by side)" in Android Studio's SDK Manager. If your SDK is in an unusual place, set `ANDROID_HOME` to it |
| `No local model server answers` | add `--models none`, or start your server and set `ROM2RUST_MODELS` (step 8) |
| `cargo build` cannot replace `rom2rust.exe` | a `run` is still working. Stop it first |
| `running scripts is disabled on this system` at `build.ps1` | `Check the script and follow your Windows script policy. Use the direct Cargo build for Rom2Rust.` |
| the drive gets full | delete the folder `target` in the Rust project. Cargo makes it again, which takes a while |
