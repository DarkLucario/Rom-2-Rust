# Headless emulators

Each plays a game without a window: it reads a button script and writes pictures, sound and memory to files, the same every time.
The pipeline uses them through `rust/src/emulate.rs`.

| Folder | Console | Made from | Unpacked in |
|---|---|---|---|
| `gba/` | Game Boy Advance | mGBA | `gba/mgba/` |
| `nds/` | Nintendo DS | melonDS | `nds/melonDS/` |
| `3ds/` | Nintendo 3DS | Azahar | `3ds/azahar/` |
| `psp/` | PSP | PPSSPP | `psp/ppsspp/` |
| `ps2/` | PlayStation 2 | PCSX2 | `ps2/pcsx2/`, `ps2/libs/` |
| `xbox/` | Xbox (the first one) | xbased | `xbox/xbased/` |

`xbox/` is different: xbased stays a program of its own, built with `xbox/xbased.patch`, which `xbox-headless.exe` starts.

In each folder, our own files are `headless.c` or `headless.cpp`, `build.py`, the CMake files, `stubs/` or `shim/`, `tests/` and `README.md`.
The unpacked emulator is not ours and is not changed. `build/` can be deleted: `build.py` makes it again.

`gba`, `nds` and `3ds` can follow the game's memory (`--follow`) and hold values in it (`--always`): `gba/README.md` explains both.

`common/` has what they share: `common.h` (arguments, button script, writing files, following memory), `build_tools.py` (unpacking, finding Visual Studio) and `checks.py` (for the tests).

## Source code

The programs here were built from these official sources. They are not changed, except where the README of a folder says how. `build.py` reads them from `archives/`:

| Archive | From | SHA-256 |
|---|---|---|
| `mgba-0.10.5.zip` | https://github.com/mgba-emu/mgba/releases/tag/0.10.5 | `c8cecb3d2e2f8f5d2e67c8c986863a53bf5efeaca75cebbd69ba9100bd732eca` |
| `melonDS-1.1.zip` | https://github.com/melonDS-emu/melonDS/releases/tag/1.1 | `3dea8817a48b0180392b58588fdf12c629b835a4467b643d00e10482cb588abc` |
| `ppsspp-2.0.2.zip` | https://github.com/hrydgard/ppsspp/releases/tag/v2.0.2 | `cb62e18d0b1de4edb5715f37dbfb58d6f659a218a3edaad8d2d7e820f7adcbae` |
| `azahar-unified-source-2127.1.1.tar.xz` | https://github.com/azahar-emu/azahar/releases/tag/2127.1.1 | `ec69549178fe097c26f9a9146f57585ae0134e57f9f3d7ccb2309168d2d6659e` |
| `pcsx2-2.8.2.zip` | https://github.com/PCSX2/pcsx2/releases/tag/v2.8.2 (source code) | `b1351f5fe5cb933a28fe570d642a01dcc70b036865717bc211d132c8c98c53d7` |
| `xbased-1.4.11.zip` | https://github.com/crazyriddler/xbased/releases/tag/v1.4.11 (source code) | `1e9967eb5d049d80317ea53e31591da01905bb9420621f2fbf5dbcede9b9e3b6` |
| `llvm-mingw-20261215-ucrt-x86_64.zip` | https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215. The compiler for xbased | `3a8a99a53ba23f48e8f9c41214e3170a97aeb1b0b7d9dd2eb4e2c514669a2797` |
| `zlib14.zip` | https://github.com/madler/zlib/releases/tag/v1.4. For xbased | `38bc7ed1c8ac3c870a159623deacf74a46c393ae1ad23f1dca1ed8e272deb058` |
| `ARMSX2-3.0.5.zip` | https://github.com/ARMSX2/ARMSX2/releases/tag/3.0.5 (source code). Only for the libraries of PCSX2 | `5e4dcdf9074116223a7fdf3c490ae1416ac107a4f767cfa39f5a2100ea7ef944` |

Only mGBA's source is included, because the comparison with a GBA ROM compiles its processor. Its reference pictures (`cinema/`) are left out, as they come with ROM files.

| Program | Licence |
|---|---|
| `gba-headless.exe` | mGBA: MPL 2.0 |
| `nds-headless.exe` | melonDS: GPL 3 |
| `psp-headless.exe`, `psp/assets/` | PPSSPP: GPL 2 or later |
| `3ds-headless.exe` | Azahar: GPL 2 or later, some parts GPL 3 |
| `xbox-headless.exe` | our own. xbased, which it starts, and `xbased.patch` are GPL 3 or later |
| `ps2-headless.exe`, `ps2/assets/` | PCSX2: GPL 3 or later. The fonts: Apache 2.0 and SIL OFL 1.1 |

There are no games, BIOS files or keys here, and none are needed to build. To play a game, `ps2-headless` needs the BIOS of your own PlayStation 2.
