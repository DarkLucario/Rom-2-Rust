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

## 7. A game of which you only have the ROM

This works by itself for **Game Boy Advance** games. It needs Ghidra and Java.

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
- A port from a ROM runs on the PC, without a window. The Android app of step 5 is only made by itself for games with C source code.
- ROMs of the DS, NES and Genesis are recovered and cut into cards too, but the tests for their cards have to be written by hand.
- Do not share the port of a game that is not yours. It contains the game's pictures, sound and text.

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
| `running scripts is disabled on this system` at `build.ps1` | `powershell -ExecutionPolicy Bypass -File .\build.ps1` |
| the drive gets full | delete the folder `target` in the Rust project. Cargo makes it again, which takes a while |
