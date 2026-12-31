"""Builds xbox-headless.exe, and xbased, the emulator that it plays with.

python build.py            both. xbased only when it is not there yet, or xbased.patch has changed
python build.py runner     only xbox-headless.exe

Needs Rust, CMake, Git, Visual Studio (for Ninja), and three archives: ../README.md says which. The first time it gets xbased's libraries with Git.
xbased is built with a compiler of its own (llvm-mingw), as its makers do."""
import hashlib
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack, visual_studio  # noqa: E402

BUILD = HERE / "build"
PATCH = HERE / "xbased.patch"
SOURCE = "xbased-1.4.11.zip", "1e9967eb5d049d80317ea53e31591da01905bb9420621f2fbf5dbcede9b9e3b6"
COMPILER = "llvm-mingw-20261215-ucrt-x86_64.zip", "3a8a99a53ba23f48e8f9c41214e3170a97aeb1b0b7d9dd2eb4e2c514669a2797"
ZLIB = "zlib14.zip", "38bc7ed1c8ac3c870a159623deacf74a46c393ae1ad23f1dca1ed8e272deb058"
# xbased's tools/fetch_deps.sh, without the libraries that only its menus and disc drives need. A commit's name is also its checksum.
LIBRARIES = {
    "SDL3": ("https://github.com/libsdl-org/SDL.git", "4efb4a0d95e8187a77f2574d197e6843e483c5bf"),
    "zydis": ("https://github.com/zyantific/zydis.git", "a2278f1d254e492f6a6b39f6cb5d1f5d515659dc"),
    "zydis/dependencies/zycore": ("https://github.com/zyantific/zycore-c.git", "0b2432ced0884fd152b471d97ecf0258ff4d859f"),
    "libslirp": ("https://gitlab.freedesktop.org/slirp/libslirp.git", "26be815b86e8d49add8c9a8b320239b9594ff03d"),
    "xxhash": ("https://github.com/Cyan4973/xxHash.git", "e626a72bc2321cd320e953a0ccf1584cad60f363"),
    "volk": ("https://github.com/zeux/volk.git", "0b17a763ba5643e32da1b2152f8140461b3b7345"),
    "glslang": ("https://github.com/KhronosGroup/glslang.git", "b5782e52ee2f7b3e40bb9c80d15b47016e008bc9"),
    "spirv_reflect": ("https://github.com/KhronosGroup/SPIRV-Reflect.git", "ef913b3ab3da1becca3cf46b15a10667c67bebe5"),
    "Vulkan-Headers": ("https://github.com/KhronosGroup/Vulkan-Headers.git", "9a0f3099c8a9607a7c0f3127d8abfdc19a93e8c5"),
    "root/subprojects/nv2a_vsh_cpu": ("https://github.com/xemu-project/nv2a_vsh_cpu.git", "1115255708c10c4841b65dcd2223262e7a316598"),
}


def archive(name: str, sha256: str) -> Path:
    path = ARCHIVES / name
    if not path.is_file():
        raise SystemExit(f"{path} is missing. {HERE.parent / 'README.md'} says where to get it")
    with path.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != sha256:
            raise SystemExit(f"{path} is not the one that {HERE.parent / 'README.md'} names")
    return path


def fetch(folder: Path, url: str, commit: str) -> None:
    def git(*args: str) -> str:
        return subprocess.run(["git", "-C", folder, *args], check=True, capture_output=True, text=True).stdout.strip()

    if (folder / ".git").exists() and git("rev-parse", "HEAD") == commit:
        return
    print("Getting", url)
    folder.mkdir(parents=True, exist_ok=True)
    git("init", "-q")
    git("fetch", "-q", "--depth", "1", url, commit)
    git("-c", "core.autocrlf=false", "checkout", "-q", "-f", commit)


def patched(top: Path) -> None:
    # Git would look for the files in this repository otherwise
    subprocess.run(["git", "apply", "--whitespace=nowarn", PATCH], cwd=top, check=True, env=os.environ | {"GIT_CEILING_DIRECTORIES": str(top.parent)})


def build_xbased(mark: str) -> None:
    compiler = BUILD / Path(COMPILER[0]).stem
    if not compiler.is_dir():
        unpack(archive(*COMPILER), compiler)
    if not (BUILD / "zlib-source").is_dir():
        unpack(archive(*ZLIB), BUILD / "zlib-source")
    for name, (url, commit) in LIBRARIES.items():
        fetch(BUILD / "deps" / name, url, commit)
    source = BUILD / "source"
    shutil.rmtree(source, ignore_errors=True)
    unpack(archive(*SOURCE), source, patched)

    ninja, _ = visual_studio()
    env = os.environ | {"PATH": f"{compiler / 'bin'}{os.pathsep}{os.environ['PATH']}"}
    zlib = BUILD / "zlib"

    def cmake(source: Path, build: Path, target: str, *more: str) -> None:
        subprocess.run(["cmake", "-S", source, "-B", build, "-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={ninja.as_posix()}", "-DCMAKE_BUILD_TYPE=Release",
                        "-DCMAKE_C_COMPILER=x86_64-w64-mingw32-clang", "-DCMAKE_CXX_COMPILER=x86_64-w64-mingw32-clang++", *more], check=True, env=env, stdout=subprocess.DEVNULL)
        subprocess.run(["cmake", "--build", build, "--target", target], check=True, env=env)

    if not (zlib / "include/zlib.h").is_file():
        cmake(BUILD / "zlib-source", BUILD / "zlib-build", "install", "-DZLIB_BUILD_SHARED=OFF", "-DZLIB_BUILD_TESTING=OFF", f"-DCMAKE_INSTALL_PREFIX={zlib.as_posix()}")
    shutil.copy2(zlib / "lib/libzs.a", zlib / "lib/libz.a")  # the name that xbased looks for
    include = f"-I{(zlib / 'include').as_posix()}"
    cmake(source / "native", BUILD / "xbased", "xbased", f"-DNC_DEPS={(BUILD / 'deps').as_posix()}", "-DXBASED_LTO=OFF",
          f"-DCMAKE_C_FLAGS={include}", f"-DCMAKE_CXX_FLAGS={include}", f"-DCMAKE_EXE_LINKER_FLAGS=-L{(zlib / 'lib').as_posix()}")

    part = HERE / "xbased.part"
    shutil.rmtree(part, ignore_errors=True)
    shutil.copytree(source / "native/app/ui/fonts", part / "fonts")
    shutil.copytree(source / "licenses", part / "licenses")
    for file in (source / "COPYING", source / "LICENSE", BUILD / "xbased/xbased.exe"):
        shutil.copy2(file, part)
    (part / "patch.sha256").write_text(mark)
    if (HERE / "xbased").is_dir():
        shutil.rmtree(HERE / "xbased")
    part.rename(HERE / "xbased")
    print("Built", HERE / "xbased/xbased.exe")


def build_runner() -> None:
    BUILD.mkdir(exist_ok=True)
    # the program is public: no folder names of this PC in it
    subprocess.run(["rustc", "--edition", "2024", "-O", "-Cstrip=symbols", "-Ctarget-feature=+crt-static", f"--remap-path-prefix={HERE}=.",
                    HERE / "xbox-headless.rs", "-o", BUILD / "xbox-headless.exe"], check=True)
    shutil.copy2(BUILD / "xbox-headless.exe", HERE)
    print("Built", HERE / "xbox-headless.exe")


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["runner"]):
        sys.exit(__doc__)
    build_runner()
    mark = hashlib.sha256(PATCH.read_bytes()).hexdigest()
    there = HERE / "xbased/patch.sha256"
    if len(sys.argv) == 1 and not (there.is_file() and there.read_text() == mark):
        build_xbased(mark)
