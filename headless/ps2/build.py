"""Builds ps2-headless.exe. Needs CMake 3.24 or newer and Visual Studio's C++ tools (with its CMake part, for Ninja).

python build.py [PCSX2_SOURCE.zip ARMSX2_SOURCE.zip]     the zips are only read when the pcsx2 and libs folders are not there yet

PCSX2's zip does not have the libraries it needs. ARMSX2, PCSX2 for phones, does have them in its zip, so libs/ is made from that."""
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack, visual_studio  # noqa: E402

LIBS = ("libpng", "libjpeg-turbo", "zstd", "lz4", "libwebp", "sdl3", "freetype", "plutovg", "plutosvg", "rapidyaml")
ASSETS = ("GameIndex.yaml", "shaders/common", "shaders/dx11", "fonts/Roboto-Regular.ttf", "fonts/RobotoMono-Medium.ttf", "fonts/fa-solid-900.ttf", "fonts/promptfont.otf",
          "fonts/Roboto-Regular-copyright", "fonts/promptfont-license")


def unpack_libraries(archive: Path) -> None:
    if not archive.is_file():
        raise SystemExit(f"{archive} is missing. {HERE.parent / 'README.md'} says where to get it")
    part = HERE / "libs.part"
    shutil.rmtree(part, ignore_errors=True)
    with zipfile.ZipFile(archive) as z:
        for info in z.infolist():
            name = info.filename.partition("/platforms/android/app/src/main/cpp/3rdparty/")[2]
            if name.split("/")[0] in LIBS and not info.is_dir():
                info.filename = name
                z.extract(info, part)
    (part / "libjpeg-turbo/release/installer.nsi.in").touch()  # its CMake file asks for this one, which ARMSX2 does not have
    part.rename(HERE / "libs")


if __name__ == "__main__":
    given = [Path(a) for a in sys.argv[1:3]] or [ARCHIVES / "pcsx2-2.8.2.zip", ARCHIVES / "ARMSX2-3.0.5.zip"]
    if len(given) != 2:
        sys.exit(__doc__)
    if not (HERE / "pcsx2").is_dir():
        unpack(given[0], HERE / "pcsx2")
    if not (HERE / "libs").is_dir():
        unpack_libraries(given[1])
    ninja, env = visual_studio()
    build = HERE / "build"
    subprocess.run(["cmake", "-S", HERE / "pcsx2", "-B", build, "-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={ninja.as_posix()}", "-DCMAKE_BUILD_TYPE=Release",
                    "-DCMAKE_C_COMPILER=cl", "-DCMAKE_CXX_COMPILER=cl", f"-DCMAKE_PROJECT_TOP_LEVEL_INCLUDES={(HERE / 'libraries.cmake').as_posix()}",
                    "-DCMAKE_POLICY_DEFAULT_CMP0077=NEW", "-DBUILD_SHARED_LIBS=OFF", "-DENABLE_QT_UI=OFF", "-DENABLE_TESTS=OFF", "-DUSE_VULKAN=OFF", "-DUSE_OPENGL=OFF"],
                   check=True, env=env)
    subprocess.run(["cmake", "--build", build, "--target", "ps2-headless"], check=True, env=env)
    shutil.copy2(build / "ps2-headless.exe", HERE)
    for name in ASSETS:
        source, to = HERE / "pcsx2/bin/resources" / name, HERE / "assets" / name
        to.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source, to, dirs_exist_ok=True) if source.is_dir() else shutil.copy2(source, to)
    print("Built", HERE / "ps2-headless.exe")
