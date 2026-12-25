"""Builds gba-headless.exe. Needs CMake and Visual Studio's C++ tools.

python build.py [MGBA_SOURCE.zip]     the zip is only read when the mgba folder is not there yet"""
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack  # noqa: E402

SOURCE = HERE / "mgba"


if __name__ == "__main__":
    if not SOURCE.is_dir():
        unpack(Path(sys.argv[1]) if len(sys.argv) > 1 else ARCHIVES / "mgba-0.10.5.zip", SOURCE)
    build = HERE / "build"
    subprocess.run(["cmake", "-S", HERE, "-B", build, "-A", "x64"], check=True)
    subprocess.run(["cmake", "--build", build, "--config", "Release", "--target", "gba-headless", "--parallel"], check=True)
    shutil.copy2(build / "Release/gba-headless.exe", HERE)
    print("Built", HERE / "gba-headless.exe")
