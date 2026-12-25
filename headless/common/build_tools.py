"""What the four build.py scripts share: unpacking an emulator's source, and finding Visual Studio."""
import os
import shutil
import subprocess
import tarfile
import zipfile
from collections.abc import Callable
from pathlib import Path

ARCHIVES = Path(__file__).resolve().parents[1] / "archives"  # put the official source archives there. ../README.md says where they are


def unpack(archive: Path, source: Path, prepare: Callable[[Path], None] = lambda top: None) -> None:
    """Unpacks ARCHIVE, which holds one folder, as the folder SOURCE. PREPARE can check or complete it before it gets that name."""
    if not archive.is_file():
        raise SystemExit(f"{archive} is missing. {ARCHIVES.parent / 'README.md'} says where to get it")
    part = source.with_name(source.name + ".part")
    shutil.rmtree(part, ignore_errors=True)
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z:
            z.extractall(part)
    else:
        with tarfile.open(archive) as tar:  # the links are for tests on Linux, and Windows does not let everyone make them
            tar.extractall(part, (m for m in tar if not m.issym() and not m.islnk()), filter="data")
    (top,) = part.iterdir()  # such as mgba-0.10.5/
    prepare(top)
    top.rename(source)
    part.rmdir()


def visual_studio() -> tuple[Path, dict]:
    """Its Ninja, and the environment of its command prompt."""
    where = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    found = subprocess.run([where, "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"],
                           check=True, capture_output=True, text=True).stdout.strip()
    said = subprocess.run(f'cmd /s /c ""{found}\\VC\\Auxiliary\\Build\\vcvars64.bat" >nul && set"', check=True, capture_output=True, text=True).stdout
    ninja = Path(found) / "Common7/IDE/CommonExtensions/Microsoft/CMake/Ninja/ninja.exe"
    return ninja, dict(line.split("=", 1) for line in said.splitlines() if "=" in line[1:])
