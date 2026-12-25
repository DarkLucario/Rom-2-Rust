"""What can be learned from a C program's source files without compiling them."""
from __future__ import annotations

import collections
import functools
import os
import re
from pathlib import Path

SKIP = {".git", "build", "tools", "test", "tests", "target", "node_modules"}


def _files(root: Path, *ends: str) -> list[Path]:
    out = []
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP)
        out += [Path(folder, n) for n in sorted(names) if n.endswith(ends)]
    return out


@functools.lru_cache(2)
def _includers(root: Path) -> dict[str, list[str]]:
    """Who includes each file."""
    by_end, out = collections.defaultdict(list), collections.defaultdict(list)
    files = [p.relative_to(root).as_posix() for p in _files(root, ".c", ".h", ".inc", ".s")]
    known = set(files)
    for p in files:
        by_end[p.rsplit("/", 1)[-1]].append(p)
    for p in files:
        for n in re.findall(r'^\s*(?:#\s*|\.)include\s+"([^"]+)"', (root / p).read_text("utf-8", "replace"), re.M):
            tries = [os.path.normpath(os.path.join(os.path.dirname(p), n)).replace(os.sep, "/"), "include/" + n, n]  # as the compiler looks for it
            found = next((x for x in tries if x in known), None)
            short = re.sub(r"^(\.{1,2}/)+", "", n)
            for name in [found] if found else [x for x in by_end.get(short.rsplit("/", 1)[-1], ()) if x == short or x.endswith("/" + short)]:
                out[name].append(p)
    return out


@functools.lru_cache(None)
def users(root: Path, file: str) -> list[str]:
    """The files that get compiled and contain this one, nearest first."""
    if file.endswith((".c", ".s")):
        return [file]
    ends, by = (".c",) if file.endswith(".h") else (".s", ".c"), _includers(root)
    todo, seen, out = [file], set(), []
    while todo:
        for other in by.get(todo.pop(0), ()):
            if other not in seen:
                seen.add(other)
                (out if other.endswith(ends) else todo).append(other)
    return out


def assembly(root: Path) -> list[str]:
    """Assembly files of the program itself."""
    return sorted(p.relative_to(root).as_posix() for p in _files(root, ".s"))


@functools.lru_cache(2)
def private_names(root: Path) -> set[str]:
    """Private (static) variables whose name is used in more than one file. Each needs a name of its own in the Rust port."""
    seen = collections.defaultdict(set)
    for p in _files(root, ".c", ".h"):
        for n in re.findall(r"^(?:[A-Z_]+ )?static\b[^\n;(){}=]*?\b(\w+)\s*(?:\[[^\n;=]*)?(?:=|;)", p.read_text("utf-8", "replace"), re.M):
            seen[n].add(p)
    return {n for n, files in seen.items() if len(files) > 1}
