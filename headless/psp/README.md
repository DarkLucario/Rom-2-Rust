# psp-headless

Plays a PSP game without a window or a sound device, and writes down what happened. Made from PPSSPP 2.0.2.
It is the PSP version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\psp-headless.exe game.iso --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

It plays discs (`.iso`, `.cso`) and homebrew (`EBOOT.PBP` in a folder of its own, `.elf`, `.prx`). `../gba/README.md` explains the options. Two differ:

- `--save` takes a folder, like `PSP/SAVEDATA` on a memory stick: one folder for each save. It is copied, never changed.
- There is no `--bios`. PPSSPP has its own replacement for the console's system.

Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed. When the game ends itself, the run ends there with exit code 0.
Keep `assets/` next to the program.

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
125 -
300 CROSS+RIGHT
400 STICK:255,128
410 SQUARE+STICK:128,0
```

Frames count from 1. Names: SELECT START UP RIGHT DOWN LEFT L R TRIANGLE CIRCLE CROSS SQUARE.
`STICK:x,y` goes from 0,0 (left, up) to 255,255 (right, down). It is 128,128 when a line does not name it.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, stick, and a hash of the picture |
| `000600.png`, `000600.sav/` | The picture, and the saves as a folder like `PSP/SAVEDATA`. No folder when there are no saves |
| `000600.main.bin`, `vram`, `scratchpad` | Memory at a checkpoint, with `--ram`. `main` starts at address 0x08000000 |
| `end.sav/` | The saves at the end |
| `sound.wav` | Stereo, 16 bits, 44100 Hz |
| `log.txt` | Frame, source, text: what the game prints (`game`), and PPSSPP's warnings and crashes (`PPSSPP`) |

In `frames.tsv` the buttons are one number, with the console's own bits: SELECT 1, START 8, UP 16, RIGHT 32, DOWN 64, LEFT 128, L 256, R 512, TRIANGLE 4096,
CIRCLE 8192, CROSS 16384, SQUARE 32768.
The picture hash is 64-bit FNV-1a over the 480 x 272 pixels as bytes R, G, B, as in the PNG. In Rust:

```rust
rgb.iter().fold(0xCBF29CE484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
```

## Good to know

- The same game, script, saves and clock give the same files, byte for byte. Settings of a PPSSPP on this PC are not read.
- The hash is equal only when the port's picture is equal in every pixel. Most PSP games draw 3D, so expect to compare the PNGs instead.
- It draws with PPSSPP's software renderer, at the PSP's own resolution.
- The console is set to English, and CROSS confirms.
- Every file on the memory stick has the date at which the clock started.
- The game sees a memory stick of its own that is removed at the end. A homebrew is copied to it with its whole folder, so its own files stay as they are.
  `log.txt` calls that memory stick `ms0:`.
- Not in it: `.chd` discs (make an `.iso`), PS1 games, online play, camera and achievements. Windows only.
- It was tested with a small game made for the tests, not yet with a game from a shop.

## Build and test

```powershell
python build.py
python tests/test_headless.py
```

`build.py` needs CMake and Visual Studio's C++ tools with its CMake part. It unpacks a PPSSPP source zip into `ppsspp/` when that folder is missing:
`../archives/ppsspp-2.0.2.zip`, or the one that you name. PPSSPP's own files are not changed: `CMakeLists.txt` leaves parts out, `stubs/` replaces them,
and two files are compiled from a changed copy (the saving screen waits for the disk, and file dates come from `--clock`).
The tests need a Rust nightly with `rust-src`, for the small PSP game. `../common` has the code that the emulators share.

PPSSPP's licence is GPL 2 or later (`ppsspp/LICENSE.TXT`). Anyone you give `psp-headless.exe` to must be able to get its source, this folder and `../common`, under the same licence.
