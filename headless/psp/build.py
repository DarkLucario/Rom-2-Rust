"""Builds psp-headless.exe. Needs CMake and Visual Studio's C++ tools (with its CMake part, for Ninja).

python build.py [PPSSPP_SOURCE.zip]     the zip is only read when the ppsspp folder is not there yet

GitHub's zip has no zstd, which PPSSPP needs to open its fonts. It is copied once from Cargo's download folder (crate zstd-sys)."""
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack, visual_studio  # noqa: E402

SOURCE = HERE / "ppsspp"
ASSETS = ("compat.ini", "langregion.ini", "knownfuncs.ini", "ppge_atlas.zim", "ppge_atlas.meta", "flash0", "lang/en_US.ini")  # what games can need


def add_zstd(top: Path) -> None:
    zstd = top / "ext/zstd"
    if not (zstd / "lib/zstd.h").is_file():
        cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
        found = sorted(cargo.glob("registry/src/*/zstd-sys-*/zstd"))
        if not found:
            sys.exit("zstd is missing. Build any Rust project that uses the zstd crate, then Cargo has it")
        shutil.copytree(found[-1], zstd, dirs_exist_ok=True)


if __name__ == "__main__":
    if not SOURCE.is_dir():
        unpack(Path(sys.argv[1]) if len(sys.argv) > 1 else ARCHIVES / "ppsspp-2.0.2.zip", SOURCE, add_zstd)
    ninja, env = visual_studio()
    build = HERE / "build"
    subprocess.run(["cmake", "-S", HERE, "-B", build, "-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={ninja.as_posix()}", "-DCMAKE_BUILD_TYPE=Release",
                    "-DCMAKE_C_COMPILER=cl", "-DCMAKE_CXX_COMPILER=cl"], check=True, env=env)
    subprocess.run(["cmake", "--build", build, "--target", "psp-headless", *sys.argv[2:]], check=True, env=env)
    shutil.copy2(build / "psp-headless.exe", HERE)
    for name in ASSETS:
        source, to = SOURCE / "assets" / name, HERE / "assets" / name
        to.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source, to, dirs_exist_ok=True) if source.is_dir() else shutil.copy2(source, to)
    print("Built", HERE / "psp-headless.exe")
