# xbox-headless

Plays an original Xbox game on this PC without showing a window, and writes down what happened. Made with xbased 1.4.11.
It is the Xbox version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\xbox-headless.exe game.iso --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

It plays disc images (`.iso`, `.xiso`), whole or only the game's part. No BIOS or other file of the console is needed. `../gba/README.md` explains the options. These differ:

- `--save` takes a folder: the data drive (E:) with `UDATA` and `TDATA` in it. It is copied, never changed.
- `--limit` and `--hang` are seconds after which a run is stopped.
- There is no sound file yet. `--no-sound` is accepted and does nothing.

Exit code: 0 done, 1 wrong arguments or files, or it did not start, 3 the game crashed, stopped or hangs. When the game ends itself, the run ends there with exit code 0.

## How it works

Unlike the other folders, the emulator is not built into the program. `xbased/` has the official `xbased.exe`, unchanged. `xbox-headless.exe`

- starts it on a Windows desktop of its own, which is never shown,
- gives it buttons and asks for pictures with xbased's own commands (`XBASED_AUTO_CMD`),
- reads the game's clock and memory from outside: xbased keeps them at the console's own addresses. These places are those of version 1.4.11, so `build.py` refuses another one.

## The button script

```
# FRAME BUTTONS: held from that frame until the next line
120 START
130 -
300 A+RIGHT
400 STICK:255,128
410 R+STICK:128,0+RSTICK:0,128
```

Frames count from 1. Names: UP DOWN LEFT RIGHT START BACK L3 R3 A B X Y BLACK WHITE L R (the last two are the triggers).
`STICK:x,y` is the left stick and `RSTICK:x,y` the right one, from 0,0 (left, up) to 255,255 (right, down). Each is 128,128 when a line does not name it.
A frame is 1/60 second of the console's own clock, not a picture that the game finished.

## What it writes

| File | Content |
|---|---|
| `frames.tsv` | For every frame: number, buttons, left stick, right stick (both as the console sees them, -32767 to 32767, up above zero), and a hash of the picture. The hash is only there for frames with a picture, else `-` |
| `000600.png` | The picture, 640 x 480 |
| `000600.main.bin` | Memory at a checkpoint, with `--ram`: 64 MB, by physical address. The game stands still while it is read |
| `end.sav/` | The data drive at the end |
| `log.txt` | What xbased says. Without frame numbers, unlike the other emulators |

In `frames.tsv` the buttons are one number, in the order of the names above: UP 1, DOWN 2, LEFT 4, and so on to R 32768.
The picture hash is the same as that of the other emulators: 64-bit FNV-1a over the pixels as bytes R, G, B.

## Good to know

- **Two runs are not the same, byte for byte.** xbased follows the PC's clock. The other emulators here can prove that a port is equal, this one can only show what to compare it with.
- **Buttons and pictures come a little late**, usually less than 10 frames: xbased looks for commands ten times a second. The program says how late the latest picture was.
  Changes of the buttons are at least 9 frames apart; shorter ones are stretched.
- A run takes as long as the game would. Only one runs at a time, a second one waits.
- xbased sometimes stands still while it starts, mostly the first time, when it has no shaders of its own yet. That is before the game does anything, so the program starts it again, up to 6 times.
  The shaders stay in `xbased/run/hle`.
- xbased puts itself in Windows' list of games (`HKCU\System\GameConfigStore`), once for its folder.
- It needs a graphics chip with Vulkan. Another one can give other pixels.

## Build and test

```powershell
python build.py
python tests/test_headless.py
python tests/test_headless.py game.iso
```

`build.py` needs Rust. It unpacks `../archives/xbased-1.4.11-windows-x64.zip`, or the archive that you name, into `xbased/`, without the mods and cheats that come with it.
The tests use a stand-in for xbased. The last line also plays a real game for ten seconds.

xbased's licence is GPL 3 or later (`xbased/COPYING`). `xbased/` is not part of this repository. Anyone you give it to must be able to get its source.
