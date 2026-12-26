# 3ds-headless

Plays a 3DS game without a window or a sound device, and writes down what happened. Made from Azahar 2127.1.1.
It is the 3DS version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\3ds-headless.exe game.cci --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

It plays `.cci`, `.3ds`, `.cxi` and `.app` games, which must be decrypted, and homebrew (`.3dsx`, `.elf`, `.axf`). `../gba/README.md` explains the options. Three differ:

- `--save` takes a folder like the SD card, for example an earlier `end.sav`. It is copied, never changed.
- `--ram` writes 262 MB at each checkpoint, so use it with `--at` and not with a small `--every`.
- `--follow` and `--always` take the addresses that the game itself uses, such as 00100000 for the start of its program.
- There is no `--bios`. Azahar has its own replacement for the console's system.

Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed. When the game ends itself, the run ends there with exit code 0.

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
125 -
300 A+RIGHT
400 TOUCH:160,120
410 B+STICK:0,154
```

Frames count from 1. Names: A B X Y L R ZL ZR START SELECT UP DOWN LEFT RIGHT.
`TOUCH:x,y` goes from 0,0 to 319,239 on the bottom screen. `STICK:x,y` is the circle pad, from -154,-154 (left, down) to 154,154 (right, up).
It is 0,0 when a line does not name it.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, touch, stick, and a hash of the picture |
| `000600.png` | The picture, 400 x 480: the top screen, and below it the bottom screen in the middle, with 40 black pixels on both sides |
| `000600.sav/` | Everything on the SD card, saves included. No folder when it is empty |
| `000600.main.bin`, `vram`, `dsp` | Memory at a checkpoint, with `--ram`. They start at the console's physical addresses 0x20000000, 0x18000000 and 0x1FF00000 |
| `end.sav/` | The SD card at the end |
| `sound.wav` | Stereo, 16 bits, 32728 Hz |
| `log.txt` | Frame, source, text: what the game prints (`game`), and Azahar's warnings and crashes |

In `frames.tsv` the buttons are one number: A 1, B 2, SELECT 4, START 8, RIGHT 16, LEFT 32, UP 64, DOWN 128, R 256, L 512, X 1024, Y 2048, ZL 16384, ZR 32768.
The picture hash is 64-bit FNV-1a over the 400 x 480 pixels as bytes R, G, B, as in the PNG. In Rust:

```rust
rgb.iter().fold(0xCBF29CE484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
```

## Good to know

- The same game, script, saves and clock give the same files, byte for byte. Settings and saves of an Azahar on this PC are not read or changed.
- The hash is equal only when the port's picture is equal in every pixel. Most 3DS games draw 3D, so expect to compare the PNGs instead.
- It draws with Azahar's software renderer, at the 3DS's own resolution. That is slow: a big game ran at 12 to 40 frames a second, where the console shows 60.
  Two runs at the same time work.
- The console is a New 3DS, set to English.
- The game sees an SD card of its own that is removed at the end. `log.txt` calls the console's folder `3ds:/`. Warnings about missing system files there are normal.
- When a game asks for the console's keyboard or Mii chooser, Azahar gives a standard answer itself.
- Not in it: `.cia` files (they need installing first), encrypted games, the 3D effect, C-stick, HOME menu, online play, camera, microphone and motion. Windows only.
- Tested with a small program made for the tests, and with the start of a few games.

## Build and test

```powershell
python build.py
python tests/test_headless.py
```

Keep this folder at a short path, as Windows allows only 260 characters. `build.py` needs CMake and Visual Studio's C++ tools with its CMake part. It unpacks Azahar's source into `azahar/` when that folder is missing:
`../archives/azahar-unified-source-2127.1.1.tar.xz`, or the one that you name. GitHub's own "Source code" zip lacks the libraries.
Azahar's own files are not changed: `target.cmake` compiles a few from a changed copy, so that clock and chance are the same in every run, the network stays unused,
and the picture is not one pixel off. `stubs/` has the replacements.
The tests need the Android NDK's compiler, for the small 3DS program. `../common` has the code that the emulators share.

Azahar's licence is GPL 2 or later, with some parts GPL 3 (`azahar/LICENSE.txt`). Anyone you give `3ds-headless.exe` to must be able to get its source, this folder and `../common`, under the same licence.
