"""Where things are on this PC, and small helpers. Change a location here and every command follows."""
import contextlib
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

from pipeline import leash

ROOT = Path(os.environ.get("ROM2RUST_ROOT") or Path(__file__).resolve().parents[1])  # the pipeline's folder. A run works with a copy of it, see `frozen`
TOOLS = Path(os.environ["ROM2RUST_TOOLS"]) if os.environ.get("ROM2RUST_TOOLS") else next((p / "tools" for p in (ROOT, *ROOT.parents) if (p / "tools/ghidra").is_dir()), ROOT / "tools")  # Ghidra, JADX, apktool
RUST_ANYTHING = Path(os.environ.get("RUST_ANYTHING") or shutil.which("rust-anything") or next((p for p in (TOOLS / "rust-anything/rust-anything.exe", TOOLS.parent / "MCPs/rust-anything/rust-anything.exe") if p.is_file()), TOOLS / "rust-anything/rust-anything.exe"))  # only `intake` of a source folder needs it
HEADLESS = ROOT / "headless"
EMULATORS = {".gba": HEADLESS / "gba/gba-headless.exe", ".nds": HEADLESS / "nds/nds-headless.exe",
             **dict.fromkeys((".iso", ".cso", ".pbp"), HEADLESS / "psp/psp-headless.exe"),
             **dict.fromkeys((".3ds", ".cci", ".cxi", ".3dsx"), HEADLESS / "3ds/3ds-headless.exe"),
             **dict.fromkeys((".chd", ".zso"), HEADLESS / "ps2/ps2-headless.exe")}  # they play without a window
OUTPUT = ROOT / "output"  # everything the pipeline writes by default

ANDROID_SDK = Path(os.environ.get("ANDROID_HOME") or Path(os.environ["LOCALAPPDATA"]) / "Android/Sdk")

PYTHON = [sys.executable, "-I", "-X", "utf8"]
POWERSHELL = ["powershell", "-NoProfile", "-File"]


def read_text(p):
    return p.read_text('utf-8-sig')


def read_json(p):
    return json.loads(read_text(p))


def rust_project(p):
    """The folder, when it is a Rust project."""
    p = p.resolve(strict=True)
    if not (p / 'Cargo.toml').is_file() or not (p / 'src').is_dir():
        raise ValueError(f'{p} is not a Rust project (no Cargo.toml and src).')
    return p


def clang():
    """The newest C compiler of the Android NDK."""
    found = (ANDROID_SDK / 'ndk').glob('*/toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe')
    if not (best := max(found, key=lambda p: [int(x) for x in re.findall(r'\d+', p.parts[-7])], default=None)):
        raise ValueError('No Android NDK clang was found on this PC.')
    return best


def digest(p):
    with p.open('rb') as fd:
        return hashlib.file_digest(fd, 'sha256').hexdigest()


def run(cmd, allow=(0,), cwd=ROOT):
    """Run a command and return its output. Raises when it fails."""
    proc = leash.output(cmd, cwd, 65)
    if proc.returncode not in allow:
        raise RuntimeError(proc.stdout[-1100:] or 'Command failed ' + str(proc.returncode))
    return proc.stdout.strip()


@contextlib.contextmanager
def frozen():
    """A copy of the pipeline for a run of hours. Each card starts new processes that read these files: without a copy, an edit in between
    would mix two versions in one run. With it the pipeline can be improved while it works."""
    with tempfile.TemporaryDirectory(prefix="rom2rust-run-", ignore_cleanup_errors=True) as tmp:
        for name in ("pipeline", "compare_engine", "rom_engine", "rom_files"):
            shutil.copytree(ROOT / name, Path(tmp, name), ignore=shutil.ignore_patterns("__pycache__"))
        for file in ("rom2rust.py", "platforms.json"):
            shutil.copy(ROOT / file, tmp)
        yield Path(tmp)
