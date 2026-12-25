"""Builds 3ds-headless.exe. Needs CMake and Visual Studio's C++ tools (with its CMake part, for Ninja).

python build.py [AZAHAR_SOURCE.tar.xz]     the archive is only read when the azahar folder is not there yet

It must be azahar-unified-source-2127.1.1.tar.xz from Azahar's release page. GitHub's own "Source code" zip lacks the libraries."""
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack, visual_studio  # noqa: E402

SOURCE = HERE / "azahar"
OFF = "SDL2 QT TESTS ROOM WEB_SERVICE SCRIPTING GDBSTUB CUBEB OPENAL LIBUSB OPENGL VULKAN BUILTIN_KEYBLOB".split()


def check(top: Path) -> None:
    if not (top / "externals/boost/boost/version.hpp").is_file():
        sys.exit("This archive lacks the libraries. Take azahar-unified-source-2127.1.1.tar.xz")


if __name__ == "__main__":
    if not SOURCE.is_dir():
        unpack(Path(sys.argv[1]) if len(sys.argv) > 1 else ARCHIVES / "azahar-unified-source-2127.1.1.tar.xz", SOURCE, check)
    ninja, env = visual_studio()
    build = HERE / "build"
    subprocess.run(["cmake", "-S", SOURCE, "-B", build, "-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={ninja.as_posix()}", "-DCMAKE_BUILD_TYPE=Release",
                    "-DCMAKE_C_COMPILER=cl", "-DCMAKE_CXX_COMPILER=cl", "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",  # the .exe needs no DLLs
                    f"-DCMAKE_PROJECT_citra_INCLUDE={(HERE / 'headless.cmake').as_posix()}",
                    "-DCLANG_FORMAT=none",  # or Azahar would download one
                    "-DCITRA_WARNINGS_AS_ERRORS=OFF", "-Wno-dev", *(f"-DENABLE_{name}=OFF" for name in OFF)], check=True, env=env)
    subprocess.run(["cmake", "--build", build, "--target", "3ds-headless", *sys.argv[2:]], check=True, env=env)
    shutil.copy2(next(build.rglob("3ds-headless.exe")), HERE)
    print("Built", HERE / "3ds-headless.exe")
