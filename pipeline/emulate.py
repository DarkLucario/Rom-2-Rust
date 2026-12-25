"""Play the original GBA, DS, 3DS or PSP game without a window: the same buttons give the same pictures, sound and save every time."""
from pathlib import Path

from pipeline import common, leash


def emulate(args: list[str]) -> int:
    """ARGS are the ROM or disc first, then the options of the emulator for that console. Its README explains them and the files it writes."""
    program = common.EMULATORS.get(Path(args[0]).suffix.lower())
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
