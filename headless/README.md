# Headless emulators

Each plays a game without a window: it reads a button script and writes pictures, sound and memory to files, the same every time.
The pipeline uses them through `pipeline/emulate.py`.

| Folder | Console | Made from | Unpacked in |
|---|---|---|---|
| `gba/` | Game Boy Advance | mGBA | `gba/mgba/` |
| `nds/` | Nintendo DS | melonDS | `nds/melonDS/` |
| `3ds/` | Nintendo 3DS | Azahar | `3ds/azahar/` |
| `psp/` | PSP | PPSSPP | `psp/ppsspp/` |

In each folder, our own files are `headless.c` or `headless.cpp`, `build.py`, the CMake files, `stubs/` or `shim/`, `tests/` and `README.md`.
The unpacked emulator is not ours and is not changed. `build/` can be deleted: `build.py` makes it again.

`common/` has what they share: `common.h` (arguments, button script, writing files), `build_tools.py` (unpacking, finding Visual Studio) and `checks.py` (for the tests).

## Source code

The programs here were built from these official sources. They are not changed, except where the README of a folder says how. `build.py` reads them from `archives/`:

| Archive | From | SHA-256 |
|---|---|---|
| `mgba-0.10.5.zip` | https://github.com/mgba-emu/mgba/releases/tag/0.10.5 | `c8cecb3d2e2f8f5d2e67c8c986863a53bf5efeaca75cebbd69ba9100bd732eca` |
| `melonDS-1.1.zip` | https://github.com/melonDS-emu/melonDS/releases/tag/1.1 | `3dea8817a48b0180392b58588fdf12c629b835a4467b643d00e10482cb588abc` |
| `ppsspp-2.0.2.zip` | https://github.com/hrydgard/ppsspp/releases/tag/v2.0.2 | `cb62e18d0b1de4edb5715f37dbfb58d6f659a218a3edaad8d2d7e820f7adcbae` |
| `azahar-unified-source-2127.1.1.tar.xz` | https://github.com/azahar-emu/azahar/releases/tag/2127.1.1 | `ec69549178fe097c26f9a9146f57585ae0134e57f9f3d7ccb2309168d2d6659e` |

Only mGBA's source is included, because the comparison with a GBA ROM compiles its processor. Its reference pictures (`cinema/`) are left out, as they come with ROM files.

| Program | Licence |
|---|---|
| `gba-headless.exe` | mGBA: MPL 2.0 |
| `nds-headless.exe` | melonDS: GPL 3 |
| `psp-headless.exe`, `psp/assets/` | PPSSPP: GPL 2 or later |
| `3ds-headless.exe` | Azahar: GPL 2 or later, some parts GPL 3 |

There are no games, BIOS files or keys here, and none are needed to build.
