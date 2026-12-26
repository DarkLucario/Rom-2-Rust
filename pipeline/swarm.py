"""rom2rust swarm: look for crashes in the whole program. Many copies of the game play at once, each with its own random buttons.

Cards are tested one by one, so they say nothing about a value that one card writes and another reads. This does.
The project's `examples/swarm.rs` plays one game: SEED FRAMES. An `examples/play.rs` with `roam SEED FRAMES` works too.
Games with an even seed get FAST=10 in the environment: play as the app does at ten times the speed, with sound in one frame of ten
(on a GBA `gba::sound::SKIP`). Emerald froze only then. A game that does not know FAST plays as always. What it must print:
  crash TEXT, the game hangs TEXT, or a panic     what went wrong
  at ADDRESS ADDRESS ...                          offsets in the program, the place of the crash first
  FRAME to PLACE, FRAME battle with ...           what it did, to know what came last
  stuck TEXT                                      it could not go on, which is not a crash
  null at ADDRESS                                 where a null pointer was used without harm
"""
import collections
import os
import re
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import common, leash

BAD = ("crash", ".*panicked at", "the game hangs", "the game stopped", "out of time")
LOW = getattr(subprocess, "BELOW_NORMAL_PRIORITY_CLASS", 0)
NOT_OURS = re.compile(r"rustc|[\\/]\.cargo[\\/]|c_calls\.rs|c_globals\.rs|c_types\.rs|examples[\\/]")


def build(project: Path) -> tuple[Path, list[str]]:
    name = next((n for n in ("swarm", "play") if (project / "examples" / f"{n}.rs").is_file()), None)
    if not name:
        raise ValueError("There is no examples/swarm.rs in that project. Copy it from game_base/ in the pipeline.")
    done = leash.output(["cargo", "build", "--offline", "--profile", "play", "--example", name], project, 900)
    if done.returncode:
        raise ValueError("The project does not build:\n" + "\n".join(x for x in done.stdout.split("\n") if "warning" not in x)[-3000:])
    return project / f"target/play/examples/{name}.exe", ["roam"] if name == "play" else []


def names(exe: Path, places: list[str]) -> list[str]:
    """file.rs:line for offsets in the program, only those in the project's own code."""
    if not places:
        return []
    tool = common.clang().parent / "llvm-symbolizer.exe"
    out = leash.run([str(tool), f"--obj={exe}", "--relative-address", "--no-demangle"], input="\n".join("0x" + p for p in places),
                    capture_output=True, text=True, encoding="utf8", errors="replace").stdout
    found = []
    for x in out.split("\n\n"):
        for line in x.strip().split("\n")[1::2]:  # a function and its place, by turns
            m = re.search(r"([\w-]+\.rs):(\d+)", line)
            if m and not NOT_OURS.search(line) and "src" in line:
                found.append(f"{m[1].removeprefix('port_src_')}:{m[2]}")
                break
    return found


def fast(seed: int) -> dict[str, str]:
    return {} if seed % 2 else {"FAST": "10"}


def play(exe: Path, first: list[str], seed: int, frames: int) -> str:
    # Into a file: what a game had already said is kept, also when it takes too long.
    with tempfile.TemporaryFile() as f:
        try:
            leash.run([str(exe), *first, str(seed), str(frames)], stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=45, creationflags=LOW, env={**os.environ, **fast(seed)})
            late = ""
        except subprocess.TimeoutExpired:
            late = "\nout of time"
        f.seek(0)
        return f.read().decode("utf8", "replace").replace("\r", "") + late


def look(project: Path, copies: int = 24, frames: int = 30000, seed: int = 1, at_once: int = 10) -> tuple[str, bool]:
    """The summary, and whether every game came through."""
    project = project.resolve()
    exe, first = build(project)
    kinds, nulls, ends = collections.defaultdict(list), set(), collections.Counter()
    with ThreadPoolExecutor(at_once) as pool:
        for s, text in zip(range(seed, seed + copies), pool.map(lambda s: play(exe, first, s, frames), range(seed, seed + copies))):
            lines = text.split("\n")
            nulls |= {x.split()[-1] for x in lines if x.startswith("null at")}
            what = next((x for k in BAD for x in lines if re.match(k, x)), None)
            ends["crashed" if what else "stuck" if any("stuck" in x for x in lines) else "fine"] += 1
            if not what:
                continue
            if "panicked" in what:
                where = [re.sub(r".*panicked at |src.|:$", "", what), next(iter(lines[lines.index(what) + 1:]), "")]
            else:
                where = names(exe, next((x.split()[1:] for x in lines if x.startswith("at ")), []))
            last = [x for x in lines if re.match(r"\d+ \w", x) and not x.endswith(" frames")][-1:]
            kinds[where[0] if where else what].append((s, what, last, where[:7]))
    out = []
    for key, all_ in sorted(kinds.items(), key=lambda k: -len(k[1])):
        s, what, last, where = all_[0]
        out += [f"{len(all_)} x {key}", f"   {what}" + (f", after: {last[0]}" if last else ""), "   " + " < ".join(where),
                f"   again: {''.join(f'{k}={v} ' for k, v in fast(s).items())}{exe} {' '.join([*first, str(s), str(frames)])}   (seeds {', '.join(str(a[0]) for a in all_[:8])})", ""]
    if nulls:
        out += ["Null pointers used without harm: " + ", ".join(names(exe, sorted(nulls))[:20]), ""]
    out.append(f"{copies} games of {frames} frames: " + ", ".join(f"{n} {k}" for k, n in ends.most_common()))
    return "\n".join(out), not ends["crashed"]
