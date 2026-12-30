# nds-headless

Plays a Nintendo DS ROM without a window or a sound device, and writes down what happened. Made from melonDS 1.1.
It is the DS version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\nds-headless.exe game.nds --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

`../gba/README.md` explains the options. `--follow` and `--always` read and write what the main processor sees: the big memory and its two small ones.
Only `--bios` differs: it takes a folder with `bios9.bin`, `bios7.bin` and, if there is one, `firmware.bin`.
Without it, melonDS's own replacements are used. The console's menu is skipped either way.

Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed (the main processor touched memory that it may not use).
When the game switches the console off, the run ends there with exit code 0.

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
125 -
300 A+RIGHT
400 TOUCH:128,96
410 X+TOUCH:20,30
```

Frames count from 1. Names: A B X Y SELECT START RIGHT LEFT UP DOWN R L. `TOUCH:x,y` is a place on the bottom screen, from 0,0 to 255,191.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, touched place, a hash of the top and of the bottom picture, and whether the game looked at the buttons (`asked`) |
| `000600.png`, `000600.sav` | Both screens, one above the other, and the save. No `.sav` when the cartridge has no save chip |
| `000600.main.bin`, `wram`, `arm7`, `itcm`, `dtcm`, `palette`, `vram`, `oam` | Memory at a checkpoint, with `--ram`. `vram` has the banks A to I one after the other |
| `end.sav` | The save at the end |
| `sound.wav` | Stereo, 16 bits, 32768 Hz |
| `log.txt` | Frame, source, text: what the game prints through the NO$GBA debug port, warnings, and crashes |

In `frames.tsv` the buttons are one number: bits 0 to 9 as on the GBA, X is 1024 and Y is 2048.
The picture hash is 64-bit FNV-1a over the 256 x 192 pixels of one screen as bytes R, G, B, as in the PNG. The DS has 6 bits for each colour, and melonDS spreads
them over 8. In Rust:

```rust
rgb.iter().fold(0xCBF29CE484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
```

## Good to know

- The same ROM, script, save and clock give the same files, byte for byte. Settings of a melonDS on this PC are not read.
- The hash is equal only when the port's picture is equal in every pixel. A port that draws 3D with the graphics card will not match, so compare the PNGs there.
- It uses melonDS's plain interpreter and software 3D. A big commercial game ran at 180 to 300 frames a second.
- The save chip is chosen by the game code in the ROM's header, as in melonDS. Homebrew gets none.
- No wireless, microphone, camera or GBA slot. DSi-only games are refused. Windows only.

## Build and test

```powershell
python build.py
python tests/test_headless.py
```

`build.py` needs CMake, Visual Studio's C++ tools with its CMake part, and an Android NDK: melonDS needs Clang, and the NDK has one. It unpacks
`../archives/melonDS-1.1.zip` into `melonDS/` when that folder is missing. It changes one word of melonDS: `EORS` with `LSR` by an odd number ran as `ROR` (`TYPO` in `build.py`).
The tests build a small cartridge for both processors. `../common` has the code that both emulators share.

melonDS's licence is GPL 3 (`melonDS/LICENSE`). Anyone you give `nds-headless.exe` to must be able to get its source, this folder and `../common`, under the same licence.
