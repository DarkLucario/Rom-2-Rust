"""Version history for a project, on this PC only. Every finished card becomes a snapshot, and a failed try can be taken back without losing it.

It uses Git, and only in folders where `rom2rust history FOLDER on` was run: nobody's own repository ever gets a commit from here.
Nothing here can send anything anywhere: there is no push, and no remote is ever set."""
from __future__ import annotations

import datetime
import os
import re
import time
from pathlib import Path

from pipeline import leash

MARK = "rom2rust.snapshots"
IGNORE = """# written by `rom2rust history`: what can be made again
target/
/source/build/
/output/
/out/
__pycache__/
*.dll
*.rec
*.ewram.bin
*.iwram.bin
*.vram.bin
*.pdb
*.obj
*.lib
*.exp
*.old[0-9]*
.rom2rust/lock
HANDOFF*.md
"""


def _git(folder: Path, *args: str, check: bool = True, text: str | None = None, env: dict | None = None) -> str:
    # The bytes stay as they are, no hooks run, and no window or editor can open.
    cmd = ["git", "-c", "core.autocrlf=false", "-c", "core.safecrlf=false", "-c", "core.longpaths=true", "-c", "core.hooksPath=" + os.devnull, "-c", "commit.gpgsign=false",
           "-c", "user.name=rom2rust", "-c", "user.email=rom2rust@localhost", *args]
    p = leash.run(cmd, cwd=folder, input=text, capture_output=True, encoding="utf8", errors="replace", timeout=1800, env=os.environ | {"GIT_TERMINAL_PROMPT": "0"} | (env or {}))
    if check and p.returncode:
        raise RuntimeError("Git: " + (p.stderr or p.stdout).strip()[-600:])
    return p.stdout.rstrip() if not p.returncode else ""


def home(path: Path) -> Path | None:
    """The project folder with a history that this path belongs to. None when there is none, or when it is somebody's own repository."""
    try:
        if _git(path, "config", "--local", "--get", MARK, check=False) == "true":
            return Path(_git(path, "rev-parse", "--show-toplevel"))
    except (OSError, NotADirectoryError):  # no Git on this PC, or no such folder
        pass
    return None


def enable(folder: Path) -> str:
    folder = folder.resolve(strict=True)
    if home(folder) and _git(folder, "rev-parse", "-q", "--verify", "HEAD", check=False):
        return f"{folder} has a history already.\n" + show(folder)
    if not home(folder) and (owner := _git(folder, "rev-parse", "--show-toplevel", check=False)):
        raise ValueError(f"{owner} is a Git repository of your own. The pipeline does not make commits in it.")
    _git(folder, "init", "-q", "-b", "main")
    ignore = folder / ".gitignore"
    old = ignore.read_text("utf-8") if ignore.is_file() else ""
    if IGNORE not in old:
        ignore.write_text(old + ("\n" if old else "") + IGNORE, "utf-8", newline="\n")
    if not (folder / ".gitattributes").is_file():
        (folder / ".gitattributes").write_text("* -text\n", "utf-8", newline="\n")
    _git(folder, "config", "--local", MARK, "true")
    _git(folder, "config", "--local", "gc.auto", "1500")
    snapshot(folder, "Start of the history")
    return f"{folder} has a history now. It stays on this PC.\n" + show(folder)


def _unlock(top: Path) -> None:
    """A Git that was stopped half-way leaves its lock behind. Git never needs it for long, so an old one is left over."""
    lock = top / ".git/index.lock"
    if lock.is_file() and time.time() - lock.stat().st_mtime > 2100:  # longer than any Git command from here may run
        lock.unlink(missing_ok=True)


def changed(path: Path, *parts: str) -> list[str]:
    top = home(path)
    return [x[3:].strip('"') for x in _git(top, "status", "--porcelain", "-uall", "--", *parts).splitlines()] if top else []


def snapshot(path: Path, message: str) -> str | None:
    """Keep everything as it is now. None when there is no history here, or nothing changed."""
    if not (top := home(path)):
        return None
    _unlock(top)
    _git(top, "add", "-A")
    if not _git(top, "status", "--porcelain"):
        return None
    _git(top, "commit", "-q", "--no-verify", "-F", "-", text=message)
    return _git(top, "rev-parse", "--short", "HEAD")


def take_back(path: Path, name: str, parts: list[str]) -> list[str]:
    """Bring these folders back to the last snapshot. What was there is kept first, as refs/tries/NAME/NUMBER. Returns the files that changed."""
    if not (top := home(path)):
        raise ValueError(f"{path} has no history. Run: rom2rust history FOLDER on")
    _unlock(top)
    files = changed(top, *parts)
    if not files:
        return []
    name = re.sub(r"[^\w.-]+", "-", name).strip(".-") or "try"
    _git(top, "add", "-A", "--", *parts)
    commit = _git(top, "commit-tree", _git(top, "write-tree"), "-p", "HEAD", "-F", "-", text=f"Not finished: {name}, {datetime.datetime.now():%Y-%m-%d %H:%M}")
    n = len(_git(top, "for-each-ref", "--format=%(refname)", f"refs/tries/{name}").splitlines()) + 1
    _git(top, "update-ref", f"refs/tries/{name}/{n}", commit)
    _git(top, "restore", "--source=HEAD", "--staged", "--worktree", "--", *parts)  # files that are new since the snapshot go too: they are in the kept try
    return files


def show(path: Path, lines: int = 15) -> str:
    if not (top := home(path)):
        return f"{path} has no history. Start one with: rom2rust history \"{path}\" on"
    out = [_git(top, "log", f"-{lines}", "--format=%h  %ad  %s", "--date=format:%Y-%m-%d %H:%M"), _git(top, "count-objects", "-vH").replace("\n", ", ")]
    if tries := _git(top, "for-each-ref", "--sort=-committerdate", "--count=10", "--format=%(refname)  %(contents:subject)", "refs/tries"):
        out.append("Tries that were taken back, still here:\n" + tries)
    return "\n".join([*out, f"See a change:      git -C \"{top}\" show NUMBER", f"Get one file back: git -C \"{top}\" restore --source NUMBER -- FILE"])
