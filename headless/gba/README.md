# gba-headless

Plays a GBA ROM without a window or a sound device, and writes down what happened. Made from mGBA 0.10.5.
It is the "original" side of the last step of Rom-2-Rust: the same button presses from the start, then compare picture, sound and save.

```powershell
.\gba-headless.exe game.gba --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

| Option | Meaning |
|---|---|
| `--input FILE` | The button script |
| `--at 60,600` / `--every 300` | Checkpoints: write the picture and the save after these frames |
| `--ram` | Also write the console's memory at each checkpoint |
| `--save FILE.sav` | Start with this save. The file itself is never changed |
| `--clock SECONDS` | The cartridge clock at the start, in seconds since 1970. It runs with the frames, not with the PC |
| `--bios FILE` | A real BIOS instead of mGBA's replacement. The start-up logo is skipped either way |
| `--no-sound` | No `sound.wav` |
| `--raw-sound` | `sound.wav` has the pairs exactly as the console mixes them, 32,768 in a second, without mGBA's own filter. For comparing with a converted ROM |
| `--hear 1234AB` | Only these sound channels: 1 and 2 tones, 3 wave, 4 noise, A and B samples. For comparing a port's sound channel by channel |
| `--always AT:MASK=VALUE` | Before every frame, set these bits of a byte in the game's memory, all in hexadecimal. `03005044+14:7=3` means: 14 after the place that the pointer at 03005044 holds. For settings that save time, such as a game's own instant text speed. Up to 32 times |
| `--follow NAME=AT:SIZE` | Write to `memory.tsv` how these bytes change, frame by frame. `money=03005D8C+490:4` means: 4 bytes, 490 after the place that the pointer at 03005D8C holds, wherever it moves. Up to 64 times |
| `--watch` | Also write `watch.tsv`: what the game did with each part of the ROM. The game itself runs exactly as without it |
| `--try FILE` | After the last frame, call functions of the game, each from the same moment. Lines of `FUNCTION R0 R1 R2 R3 STEPS`, all hexadecimal, an odd address for Thumb code |

Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed (jumped to an invalid address).

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
125 -
300 A+RIGHT
```

Frames count from 1. Names: A B SELECT START RIGHT LEFT UP DOWN R L.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, a hash of the picture, and whether the game looked at the buttons (`asked`). A frame with 0 there is one in which the console was still busy |
| `memory.tsv` | With `--follow`: frame, name, offset, bytes. First all of it, then only what is new. The offset `-`: it is not there any more |
| `000600.png`, `000600.sav` | Picture and save at a checkpoint. No `.sav` when the game has not used one yet |
| `000600.ewram.bin`, `iwram`, `io`, `palette`, `vram`, `oam` | Memory at a checkpoint, with `--ram` |
| `000600.leftover.bin` | With `--ram` and `--watch` (or `--writes`): for each byte of `iwram`, 1 when it was on a stack and the stack pointer is above it again, 2 when it belongs to a register that a function has pushed and not yet taken back |
| `end.sav` | The save at the end |
| `sound.wav` | Stereo, 16 bits, 32768 Hz |
| `watch.tsv` | With `--watch`: first address, end, uses, the instruction that read it first (1: DMA). Uses, added up: 1 read, 2 background tiles, 4 background map, 8 sprite tiles, 10 colours, 20 sound, 40 sprite positions, 80 other hardware, 100 memory, 200 DMA (hexadecimal). A good guess, no proof: `watch.h` says how |
| `tries.tsv`, `tries.bin` | With `--try`: `ok` or `stuck`, r0, ROM read from and to, work memory written from and to, how many bytes, writes elsewhere. The `.bin` has the written bytes, one call after the other |
| `log.txt` | Frame, source, text: what the game prints through mGBA's debug port, warnings, and crashes |

The buttons, the colours and the sound rate are those of the pipeline's `game_base`. The picture hash is 64-bit FNV-1a over the 240 x 160 pixels as
little-endian `u16`, red in the low five bits and bit 15 clear: the frame that a port gives to `copy_555`. In Rust:

```rust
frame.iter().flat_map(|p| (p & 0x7FFF).to_le_bytes()).fold(0xCBF29CE484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001B3))
```

## Good to know

- The same ROM, script, save and clock give the same files, byte for byte. Settings of an mGBA on this PC are not read.
- A port has no loading time, so its frames can be a few earlier or later than the console's. Compare at checkpoints, or look for the same hash nearby.
- Do not expect equal sound samples from a port. Compare loudness or notes.
- The save type and the clock chip are chosen by the game code in the ROM's header, as in mGBA. A game with the code `BPEE` gets 128 KB flash and the clock.
- No link cable, and Windows only.

## Build and test

```powershell
python build.py
python tests/test_headless.py
```

`build.py` needs CMake and Visual Studio's C++ tools. It unpacks `../archives/mgba-0.10.5.zip` into `mgba/` when that folder is missing. mGBA itself is not changed.
The tests build a small cartridge with the NDK's clang. With mGBA's whole source archive unpacked they also compare with its own reference pictures. `../common` has the code that both emulators share. mGBA's licence is MPL 2.0 (`mgba/LICENSE`).
