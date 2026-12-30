"""Builds xbox-headless.exe and unpacks xbased, the emulator that it plays with.

python build.py [XBASED.zip]     the archive is only read when the xbased folder is not there yet

Needs Rust. xbased is the official program for Windows, not built here: ../README.md says where it is from."""
import hashlib
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "common"))
from build_tools import ARCHIVES  # noqa: E402

ARCHIVE = ARCHIVES / "xbased-1.4.11-windows-x64.zip"
XBASED_SHA256 = "6e3feb3431586a2fe1253b7a7ef2a75cca0c535f394eb4562a1279954dfbd429"
LEFT_OUT = ("mods/", "cheats/", "shaders/")  # so that a game is always played as it is


def unpack_xbased(archive: Path, folder: Path) -> None:
    if not archive.is_file():
        raise SystemExit(f"{archive} is missing. {HERE.parent / 'README.md'} says where to get it")
    if hashlib.sha256(archive.read_bytes()).hexdigest() != XBASED_SHA256:
        raise SystemExit(f"{archive} is not xbased 1.4.11 for Windows x64. xbox-headless reads that version's memory, so another one does not fit")
    part = folder.with_name(folder.name + ".part")
    shutil.rmtree(part, ignore_errors=True)
    with zipfile.ZipFile(archive) as z:
        z.extractall(part, [i for i in z.infolist() if not i.filename.replace("\\", "/").startswith(LEFT_OUT)])
    part.rename(folder)


def build() -> None:
    (HERE / "build").mkdir(exist_ok=True)
    # the program is public: no folder names of this PC in it
    subprocess.run(["rustc", "--edition", "2024", "-O", "-Cstrip=symbols", "-Ctarget-feature=+crt-static", f"--remap-path-prefix={HERE}=.",
                    HERE / "xbox-headless.rs", "-o", HERE / "build/xbox-headless.exe"], check=True)
    shutil.copy2(HERE / "build/xbox-headless.exe", HERE)
    print("Built", HERE / "xbox-headless.exe")


if __name__ == "__main__":
    if len(sys.argv) > 2 or any(a.startswith("-") for a in sys.argv[1:]):
        sys.exit(__doc__)
    if not (HERE / "xbased").is_dir():
        unpack_xbased(Path(sys.argv[1]) if len(sys.argv) > 1 else ARCHIVE, HERE / "xbased")
    build()
