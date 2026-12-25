# ps2-headless

Plays a PlayStation 2 game without a window or a sound device, and writes down what happened. Made from PCSX2 2.8.2.
It is the PlayStation 2 version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\ps2-headless.exe game.iso --bios scph39001.bin --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

It plays discs (`.iso`, `.chd`, `.cso`, `.zso`) and programs (`.elf`). `../gba/README.md` explains the options. Two differ:

- `--bios` is needed: the BIOS file of a PlayStation 2, of your own. There is no replacement for it. `.rom1`, `.rom2` and `.erom` files with the same name next to it are used too.
  Use the same BIOS for runs that you compare: another one starts games a little earlier or later.
- `--save` takes a memory card as PCSX2 has it, a `.ps2` file. It is copied, never changed. Without it the game finds an empty, formatted card of 8 MB.

Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed (used an address where there is no memory).
Keep `assets/` next to the program.

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
125 -
300 CROSS+RIGHT
400 STICK:255,127
410 R2+STICK:127,0+RSTICK:0,127
```

Frames count from 1. Names: UP RIGHT DOWN LEFT TRIANGLE CIRCLE CROSS SQUARE SELECT START L1 L2 R1 R2 L3 R3.
`STICK:x,y` is the left stick and `RSTICK:x,y` the right one, from 0,0 (left, up) to 255,255 (right, down). Each is 127,127 when a line does not name it.
Buttons are pressed all the way: there is no half pressure.

A frame is one picture of the television signal, about 59.94 in a second (50 for European games). Many games draw a new picture only every second one.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, left stick, right stick, and a hash of the picture |
| `000600.png`, `000600.ps2` | The picture, and the memory card. No card when the game has not changed it |
| `000600.main.bin`, `scratchpad`, `iop`, `vram` | Memory at a checkpoint, with `--ram`: 32 MB from address 0, 16 KB from 0x70000000, 2 MB of the second processor, 4 MB of the graphics chip |
| `end.ps2` | The memory card at the end, when the game has changed it |
| `sound.wav` | Stereo, 16 bits, 48000 Hz |
| `log.txt` | Frame, source, text: what the game prints (`game`, and `game-iop` from the second processor), and PCSX2's warnings and crashes (`PCSX2`) |

In `frames.tsv` the buttons are one number, in the order of the names above: UP 1, RIGHT 2, DOWN 4, LEFT 8, TRIANGLE 16, CIRCLE 32, CROSS 64, SQUARE 128, SELECT 256, START 512,
L1 1024, L2 2048, R1 4096, R2 8192, L3 16384, R3 32768. Games see them in another order.
The picture hash is 64-bit FNV-1a over the pixels as bytes R, G, B, as in the PNG. In Rust:

```rust
rgb.iter().fold(0xCBF29CE484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
```

## Good to know

- The same game, BIOS, script, card and clock give the same files, byte for byte. Settings of a PCSX2 on this PC are not read.
- The hash is equal only when the port's picture is equal in every pixel. Most games draw 3D, so expect to compare the PNGs instead.
- It draws with PCSX2's software renderer at the console's own resolution, and Windows' own software shows the result, so the graphics card does not matter.
  A game can change its picture size while it runs. Pictures are not stretched to the shape of a television.
- Discs start directly, without the console's own opening. The clock is that of Japan, as in every PlayStation 2: 9 hours after `--clock`.
- PCSX2's list of settings for games (`assets/GameIndex.yaml`) is used. Its cheats and patches are not.
- `log.txt` always starts with two lines about missing NVRAM and MEC files: every run starts with new console settings.
- Not in it: a second controller or card, online play, the hard disk and USB devices. Windows only, and PCSX2 needs a processor with SSE4.1.
- It was tested with a small game made for the tests, and with one from a shop: menus, films, a race, and saving and loading. That ran at 70 to 150 frames in a second.

## Build and test

```powershell
python build.py
python tests/test_headless.py
```

`build.py` needs CMake 3.24 or newer and Visual Studio's C++ tools with its CMake part. It unpacks two source zips when `pcsx2/` and `libs/` are missing:
`../archives/pcsx2-2.8.2.zip` and `../archives/ARMSX2-3.0.5.zip`, or the two that you name. The second one is only there for the libraries that PCSX2 needs and its own zip does not have.
PCSX2's own files are not changed: `libraries.cmake` gives it the libraries and leaves parts out, and `headless.cpp` takes the place of its window, its video recorder and its error window.
The tests need a Rust nightly with `rust-src`. Their small game also takes the place of the BIOS, so nothing of Sony is needed. `../common` has the code that the emulators share.

PCSX2's licence is GPL 3 or later (`pcsx2/COPYING.GPLv3`). Anyone you give `ps2-headless.exe` to must be able to get its source, this folder and `../common`, under the same licence.
