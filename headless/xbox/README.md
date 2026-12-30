# xbox-headless

Plays an original Xbox game on this PC without showing a window, and writes down what happened. Made with xbased 1.4.11.
It is the Xbox version of `gba-headless`: the same options, button script and kinds of files.

```powershell
.\xbox-headless.exe game.iso --out run1 --frames 3600 --input keys.txt --at 60,600,3600 --ram
```

It plays disc images (`.iso`, `.xiso`), whole or only the game's part. No BIOS or other file of the console is needed. `../gba/README.md` explains the options. These differ:

- `--save` takes a folder: the data drive (E:) with `UDATA` and `TDATA` in it. It is copied, never changed.
- `--limit` and `--hang` are seconds after which a run is stopped.

Exit code: 0 done, 1 wrong arguments or files, 3 the game stopped, hangs or took too long, or xbased crashed. When the game ends itself, the run ends there with exit code 0.

## How it works

`xbased/` has our own build of xbased, with `xbased.patch`. The official program does not work here. With the patch, and only when `XBASED_SIM` names a file with orders,

- time is what the game has done: its processor's instructions, at 733 MHz. The PC's clock is never read,
- one of xbased's threads runs at a time, and they change places only where one waits (`native/compat/win/sim.c`),
- the graphics chip is waited for wherever the game could see how far it is,
- file times, free space, controllers and random numbers do not come from the PC.

`xbox-headless.exe` writes the orders, starts xbased on a Windows desktop that is never shown, and turns the results into the files below.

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
| `000600.png` | The picture, in the game's own size |
| `sound.wav` | The sound, 48000 Hz stereo. Not with `--no-sound` |
| `000600.main.bin` | Memory at a checkpoint, with `--ram`: 64 MB, by physical address. |
| `end.sav/` | The data drive at the end |
| `log.txt` | What xbased says. Without frame numbers, unlike the other emulators |

In `frames.tsv` the buttons are one number, in the order of the names above: UP 1, DOWN 2, LEFT 4, and so on to R 32768.
The picture hash is the same as that of the other emulators: 64-bit FNV-1a over the pixels as bytes R, G, B.

## Good to know

- **Two runs are the same, byte for byte**: pictures, memory and sound. Checked with two games, for about 30 seconds each from the start, also when the game starts itself again.
  That is on one PC. Another graphics chip or driver can give other pixels.
- AMD's driver for Windows (26.10.32) sometimes loses the counts that a game asks for to see what is hidden. The official xbased can hang on that when it starts. Here such a count is waited for, then taken as "seen", and the run says `NOT SURE TO BE THE SAME NEXT TIME`.
- Files on the data drive that are dated 2010 or later all have the date 1 January 2001 for the game.
- Several runs can go on at once. Each has its own folder in `xbased/runs` until it ends.
- xbased puts itself in Windows' list of games (`HKCU\System\GameConfigStore`), once for its folder.
- It needs a graphics chip with Vulkan.

## Build and test

```powershell
python build.py
python tests/test_headless.py
python tests/test_headless.py game.iso
```

`build.py` needs Rust, CMake, Git and Visual Studio, and three files in `../archives/` (`../README.md` names them). The first time, it gets xbased's libraries with Git.
After a change of `xbased.patch` it builds xbased again. `python build.py runner` builds only `xbox-headless.exe`.
The tests use a stand-in for xbased. The last line also plays ten seconds of a real game, twice, and compares everything.

xbased's licence is GPL 3 or later (`xbased/COPYING`), and so is that of `xbased.patch`. `xbased/` is not part of this repository. Anyone you give it to must be able to get its source: the official archive and the patch.
