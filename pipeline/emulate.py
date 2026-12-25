"""Play the original GBA, DS, 3DS, PSP or PlayStation 2 game without a window: the same buttons give the same pictures, sound and save every time."""
import struct
import zlib
from pathlib import Path

from pipeline import common, leash


def disc_system(path: Path) -> bytes:
    """The console that a disc says it is for: b"PSP GAME" or b"PLAYSTATION". An .iso has that at 0x8008, a .cso in its compressed block 16."""
    try:
        with path.open("rb") as f:
            head = f.read(24)
            if head[:4] == b"CISO":
                block, shift = struct.unpack_from("<I", head, 16)[0], head[21]
                if not 0x800 <= block <= 0x100000:
                    return b""
                f.seek(24 + 0x8000 // block * 4)
                start, end = struct.unpack("<2I", f.read(8))
                f.seek((start & 0x7FFFFFFF) << shift)
                data = f.read(((end & 0x7FFFFFFF) << shift) - f.tell())
                if not start >> 31:
                    data = zlib.decompressobj(-15).decompress(data, block)
                data = data[0x8000 % block:]
            else:
                f.seek(0x8000)
                data = f.read(40)
    except (OSError, struct.error, zlib.error, ValueError):
        return b""
    return data[8:40].strip() if data[1:6] == b"CD001" else b""


def emulator_for(game: Path) -> Path | None:
    if game.suffix.lower() in (".iso", ".cso") and disc_system(game) == b"PLAYSTATION":
        return common.EMULATORS[".chd"]
    return common.EMULATORS.get(game.suffix.lower())


def emulate(args: list[str]) -> int:
    """ARGS are the ROM or disc first, then the options of the emulator for that console. Its README explains them and the files it writes."""
    program = emulator_for(Path(args[0]))
    if not program:
        raise ValueError(f"Give the ROM first. It can be a file with one of these endings: {' '.join(common.EMULATORS)}")
    if not program.is_file():
        raise FileNotFoundError(f"{program} is missing. Make it with: python {program.parent / 'build.py'}")
    if "--out" not in args:
        out = common.OUTPUT / "emulate" / Path(args[0]).stem
        out.parent.mkdir(parents=True, exist_ok=True)
        args = [*args, "--out", str(out)]
        print("Results:", out, flush=True)
    return leash.run([program, *args]).returncode
