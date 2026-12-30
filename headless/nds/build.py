"""Builds nds-headless.exe. Needs CMake, Visual Studio's C++ tools (with its CMake part, for Ninja) and an Android NDK (for clang-cl).

python build.py [MELONDS_SOURCE.zip]     the zip is only read when the melonDS folder is not there yet"""
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES, unpack, visual_studio  # noqa: E402

SOURCE = HERE / "melonDS"
# melonDS 1.1 runs EORS with LSR by an odd number as ROR: one wrong name in its table of instructions. rust/tests/nds_cpu.rs found it.
TYPO = "A_EOR_REG_LSL_IMM_S, A_MLA, A_EOR_REG_ROR_IMM_S, A_UNK,", "A_EOR_REG_LSL_IMM_S, A_MLA, A_EOR_REG_LSR_IMM_S, A_UNK,"


if __name__ == "__main__":
    if not SOURCE.is_dir():
        unpack(Path(sys.argv[1]) if len(sys.argv) > 1 else ARCHIVES / "melonDS-1.1.zip", SOURCE)
    table = SOURCE / "src" / "ARM_InstrTable.h"
    text = table.read_bytes()
    wrong, right = (x.encode() for x in TYPO)
    if text.count(wrong) == 1:
        table.write_bytes(text.replace(wrong, right))
    elif text.count(right) != 1:
        sys.exit(f"{table} is not the one of melonDS 1.1")
    clangs = sorted(Path(os.environ["LOCALAPPDATA"]).glob("Android/Sdk/ndk/*/toolchains/llvm/prebuilt/windows-x86_64/bin/clang-cl.exe"))
    if not clangs:
        sys.exit("No Android NDK with clang-cl found")
    clang = clangs[-1].as_posix()
    ninja, env = visual_studio()
    build = HERE / "build"
    subprocess.run(["cmake", "-S", HERE, "-B", build, "-G", "Ninja", f"-DCMAKE_MAKE_PROGRAM={ninja.as_posix()}", "-DCMAKE_BUILD_TYPE=Release",
                    f"-DCMAKE_C_COMPILER={clang}", f"-DCMAKE_CXX_COMPILER={clang}", "-DCMAKE_LINKER=link.exe"], check=True, env=env)
    subprocess.run(["cmake", "--build", build, "--target", "nds-headless"], check=True, env=env)
    shutil.copy2(build / "nds-headless.exe", HERE)
    print("Built", HERE / "nds-headless.exe")
