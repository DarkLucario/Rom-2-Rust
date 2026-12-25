"""Where every second and every gigabyte goes, as flame graphs in PROGRESS.html and on the start page. Always on.

Record  Twenty times a second, each process of the pipeline notes in which of its functions it is, and which programs it started are at work.
        It also adds up what they read and write. A process of the pipeline that another one starts notes its own part (`nested`).
Add up  The first process shares each moment between all that is at work then, so that the widths add up to the real time. What only waits
        for something else that is at work gets nothing. Every ten seconds the sums go to `.anyrust/flame/` in the project's work folder.
Show    `flame_draw.js` draws them. It is put into PROGRESS.html by cards.py.

Not counted as read or written: files that a program maps into its memory, which the Rust compiler and the linker do with some of theirs.
`rom2rust flame RUST_PROJECT` measures one build from nothing; `rom2rust flame WORK_FOLDER` looks again at what is on the drive."""
from __future__ import annotations

import atexit
import contextlib
import datetime
import json
import os
import re
import shutil
import sys
import threading
import time
import tomllib
from pathlib import Path

RATE = 20  # looks a second
ALIVE = 2 * RATE  # a process that says nothing for this long has ended
STALL = 30 * RATE  # but when it goes on within this time, it was only busy. After more, the PC was asleep
KEEP = 20000  # different places in the sums
HERE = Path(__file__).resolve().parent
VAR = "ANYRUST_FLAME"
TESTS = ("original_", "anyrust_together")  # what cards.py and batch.py call the programs that compare
WAIT, OTHERS = "waiting", "smaller ones"

if os.name == "nt":
    import ctypes
    from ctypes import wintypes as w
    _k, _nt = ctypes.WinDLL("kernel32", use_last_error=True), ctypes.WinDLL("ntdll")
    _k.OpenProcess.restype, _k.OpenProcess.argtypes = w.HANDLE, [w.DWORD, w.BOOL, w.DWORD]
    _k.CloseHandle.argtypes = [w.HANDLE]
    _k.GetProcessIoCounters.argtypes = [w.HANDLE, w.LPVOID]
    _k.QueryInformationJobObject.argtypes = [w.HANDLE, ctypes.c_int, w.LPVOID, w.DWORD, w.LPVOID]
    _k.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]
    _nt.NtQueryInformationProcess.argtypes = [w.HANDLE, ctypes.c_int, w.LPVOID, w.ULONG, w.LPVOID]


def _moved(handle: int) -> tuple[int, int]:
    """Bytes that a program read and wrote so far, also when it has ended."""
    io = (ctypes.c_uint64 * 6)()
    return (io[3], io[4]) if _k.GetProcessIoCounters(handle, io) else (0, 0)


def _command(handle: int) -> str:
    room = ctypes.create_string_buffer(65536)
    if _nt.NtQueryInformationProcess(handle, 60, room, len(room), None):
        return ""
    size, at = int.from_bytes(room[0:2], "little"), int.from_bytes(room[8:16], "little") - ctypes.addressof(room)
    return room[at:at + size].decode("utf-16-le", "replace") if 0 < at < len(room) else ""


def program(image: str, command: str) -> str:
    """What a program is called in the graph. Thousands of tests, one for each card, share a name."""
    path = Path(image)
    name = path.stem.lower() if path.suffix.lower() == ".exe" else path.name
    if name == "rustc":
        crate = re.search(r"--crate-name[ =]\"?(\w+)", command)
        return "rustc " + ("card tests" if crate and crate[1].startswith(TESTS) else crate[1] if crate else "")
    if name == "cargo":
        step = re.search(r"cargo(?:\.exe)?\"?(?: \+\S+)? +(\w+)", command)
        return "cargo " + step[1] if step else "cargo"
    if "target" in (x.lower() for x in path.parts):
        name = re.sub(r"-[0-9a-f]{16}$", "", path.stem)
        return "run card tests" if name.startswith(TESTS) else "run build scripts" if name.startswith("build-script") or name.startswith("build_script") else "run " + name
    return name


class _Program:
    """One that is at work. The open handle keeps its number from being given to another."""

    def __init__(self, pid: int):
        self.handle, self.parent, self.name = _k.OpenProcess(0x1000, False, pid), 0, "a program"
        self.had = (0, 0)
        if self.handle:
            size, image, basic = w.DWORD(1024), ctypes.create_unicode_buffer(1024), (ctypes.c_size_t * 6)()
            _k.QueryFullProcessImageNameW(self.handle, 0, image, ctypes.byref(size))
            if not _nt.NtQueryInformationProcess(self.handle, 0, basic, ctypes.sizeof(basic), None):
                self.parent = basic[5]
            self.name = program(image.value, _command(self.handle))

    def new(self) -> tuple[int, int]:
        now = _moved(self.handle) if self.handle else self.had
        more, self.had = (max(0, now[0] - self.had[0]), max(0, now[1] - self.had[1])), now
        return more

    def close(self) -> None:
        if self.handle:
            _k.CloseHandle(self.handle)
            self.handle = None


def _function(code) -> str:
    """'batch: kits', or nothing for what is not worth a line."""
    parts = [] if code.co_qualname.startswith("timed.") else [x for x in code.co_qualname.split(".") if not x.startswith("<")]  # that one only stands around others
    return f"{Path(code.co_filename).stem}: {'.'.join(parts)}" if parts else ""


class Recorder:
    def __init__(self, folder: Path, name: str, under: list[str]):
        self.folder, self.name, self.under, self.count = folder, name, under, 0
        self.lock, self.live, self.known, self.names = threading.RLock(), {}, {}, {}
        self.main, self.last, self.said = threading.main_thread().ident, None, 0
        self.own = _moved(-1) if os.name == "nt" else (0, 0)
        self.file = (folder / f"{name}.log").open("w", encoding="utf-8", newline="\n")  # Windows cannot delete it while it is open: so others see that this one is alive
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self._go, name="flame", daemon=True)

    # ---- what the pipeline itself is doing ----

    def threads(self) -> dict[int, tuple[list[str], bool]]:
        """For each thread: the functions it is in, and whether it only waits for another thread."""
        found = {}
        for ident, frame in sys._current_frames().items():
            if self.thread.ident == ident:
                continue
            stack, inner, below = [], "", None
            while frame:
                code = frame.f_code
                known = self.known.get(code)
                if known is None:
                    path = Path(code.co_filename)
                    ours = path.parent == HERE and path.name not in ("leash.py", "flame.py")
                    kind = _function(code) if ours else "" if path.parent == HERE or path.name == "rom2rust.py" else None
                    module = str(frame.f_globals.get("__name__") or path.stem)
                    known = self.known[code] = (kind, module)
                if known[0] is None:
                    if not stack:
                        inner = known[1]  # the one nearest to our own code stays
                elif known[0]:
                    if not stack or stack[-1] != known[0]:
                        stack.append(known[0])
                elif not stack and known[1].endswith("leash"):
                    below = known[1]
                frame = frame.f_back
            if stack or ident == self.main:
                found[ident] = (stack[::-1], inner, below)
        result, has = {}, {note["thread"] for note in self.live.values()}
        for ident, (stack, inner, below) in found.items():
            top = inner.split(".")[0]
            waits = top in ("concurrent", "threading", "queue") and not below
            result[ident] = (stack, waits, ("" if ident in has else "starting programs") if below else "" if waits or not top else "local model" if top in ("http", "urllib", "socket") else "Python " + top)
        main = result.get(self.main, ([], True, ""))
        placed = {}
        for ident, (stack, waits, inner) in result.items():
            before = []
            if ident != self.main and stack:  # a helper belongs to the one that waits for it
                outer = stack[0].rpartition(".")[0]
                boss = next((s for i, (s, wait, _) in result.items() if i != ident and wait and s and s[-1] == outer), None)
                before = boss if boss is not None else main[0] if main[1] else ["in the background"]
                if boss is not None and ident != self.main and boss is not main[0]:
                    before = [*(main[0] if main[1] else ["in the background"]), *boss]
                if before and before[-1] == stack[0]:
                    stack = stack[1:]
            placed[ident] = ([*self.under, *before, *stack, *([inner] if inner else [])], waits)
        return placed

    # ---- the programs it started, told by leash.py ----

    def starts(self, more: dict) -> tuple[dict, dict]:
        """Before a program starts: what leash.Popen gets, and what `began` has to know."""
        with self.lock:
            self.count += 1
            name = f"{self.name}-{self.count}"
        stack = self.threads().get(threading.get_ident(), (self.under, False))[0]
        stack = stack[:-1] if stack[-1] == "starting programs" else stack
        env = dict(more.get("env") or os.environ) | {VAR: json.dumps({"dir": str(self.folder), "name": name, "under": stack})}
        return more | {"env": env}, {"file": self.folder / f"{name}.log", "stack": stack, "thread": threading.get_ident(), "programs": {}, "own": False, "sum": [0, 0]}

    def began(self, job: int, note: dict) -> None:
        with self.lock:
            self.live[job] = note

    def ended(self, job: int) -> None:
        """Just before its job closes: what was too quick to be seen still counts."""
        with self.lock:
            note = self.live.pop(job, None)
            if not note:
                return
            for x in note["programs"].values():
                self._count(note, x)
                x.close()
            if not note["own"] and not note["file"].is_file():
                room = (ctypes.c_uint64 * 12)()  # 4 times, 4 half-size counts, 6 of reading and writing
                if _k.QueryInformationJobObject(job, 8, room, ctypes.sizeof(room), None):
                    rest = [max(0, room[9] - note["sum"][0]), max(0, room[10] - note["sum"][1])]
                    first = next(iter(note["programs"].values()), None)
                    self._data([*note["stack"], first.name if first else "quick programs"], rest)

    def _path(self, note: dict, x: _Program) -> list[str]:
        names, seen = [x.name], 0
        while (x := note["programs"].get(x.parent)) and seen < 20:
            names.append(x.name)
            seen += 1
        return [*note["stack"], *([n for n in names[::-1] if n != "rustup"] or names)]  # it only looks which cargo to start

    def _count(self, note: dict, x: _Program) -> None:
        more = x.new()
        if any(more):
            note["sum"][0] += more[0]
            note["sum"][1] += more[1]
            self._data(self._path(note, x), more)

    def _programs(self) -> list[list[str]]:
        found = []
        for job, note in self.live.items():
            if note["own"] or note["file"].is_file():  # one of the pipeline's own: it tells the rest itself
                for x in note["programs"].values():
                    x.close()
                note["own"], note["programs"] = True, {}
                continue
            room = (ctypes.c_size_t * 1025)()
            if not _k.QueryInformationJobObject(job, 3, room, ctypes.sizeof(room), None):
                continue
            pids, programs = list(room[1:1 + (room[0] >> 32)]), note["programs"]
            for pid in pids:
                if pid not in programs:
                    programs[pid] = _Program(pid)
            for x in programs.values():
                self._count(note, x)
            for pid in [p for p in programs if p not in pids]:
                programs.pop(pid).close()
            busy = {p: x for p, x in programs.items() if x.name != "conhost"}
            bosses = {x.parent for x in busy.values()}
            found.extend(self._path(note, x) for p, x in busy.items() if p not in bosses)
        return found

    # ---- the notes ----

    def _id(self, stack: list[str]) -> int:
        key = tuple(stack)
        if (n := self.names.get(key)) is None:
            n = self.names[key] = len(self.names)
            self.file.write(json.dumps({"s": stack}) + "\n")
        return n

    def _data(self, stack: list[str], more) -> None:
        if any(more):
            self.file.write(json.dumps({"d": [self._id(stack), *more]}) + "\n")

    def look(self) -> None:
        tick = int(time.monotonic() * RATE)
        with self.lock:
            threads = self.threads()
            busy, idle = [s for s, waits in threads.values() if not waits], [s for s, waits in threads.values() if waits]
            busy += self._programs()
            if os.name == "nt":
                now = _moved(-1)
                if now != self.own:
                    self._data((busy or idle or [self.under])[0] if threads.get(self.main, ([], True))[1] else threads[self.main][0], (now[0] - self.own[0], now[1] - self.own[1]))
                    self.own = now
            state = [sorted({self._id(s) for s in busy}), sorted({self._id(s) for s in idle})]
            if state != self.last or tick - self.said >= RATE:
                self.file.write(json.dumps([tick, *state]) + "\n")
                self.file.flush()
                self.last, self.said = state, tick

    def _go(self) -> None:
        while not self.stopping.wait(1 / RATE):
            with contextlib.suppress(Exception):  # measuring must never harm the work
                self.look()

    def close(self) -> None:
        self.stopping.set()
        if self.thread.is_alive():
            self.thread.join(5)
        with self.lock, contextlib.suppress(Exception):
            if not self.file.closed:
                self.look()
                self.file.write(json.dumps([int(time.monotonic() * RATE), None, None]) + "\n")
                self.file.close()


def nested() -> None:
    """A process of the pipeline that another one started."""
    from pipeline import leash
    try:
        what = json.loads(os.environ.pop(VAR))
        file = Path(what["dir"])
        if not file.is_dir() or (file / f"{what['name']}.log").exists():
            return
        leash.RECORDER = Recorder(file, what["name"], what["under"])
    except (OSError, ValueError, KeyError):
        return
    leash.RECORDER.thread.start()
    atexit.register(leash.RECORDER.close)


# ---- Adding up ----

class Sums:
    """Reads the notes of all processes while they grow."""

    def __init__(self, folder: Path):
        self.folder, self.files, self.at = folder, {}, None
        self.time: dict[tuple, float] = {}
        self.moved: dict[tuple, list[int]] = {}

    def _read(self) -> None:
        for path in self.folder.glob("*.log"):
            f = self.files.setdefault(path.name, {"pos": 0, "names": [], "states": [], "closed": False})
            if f["closed"]:
                continue
            with path.open("rb") as x:
                x.seek(f["pos"])
                data = x.read()
            data = data[:data.rfind(b"\n") + 1]
            f["pos"] += len(data)
            for line in data.splitlines():
                x = json.loads(line)
                if isinstance(x, list):
                    f["closed"] = x[1] is None
                    f["states"].append((x[0], None if x[1] is None else ([f["names"][i] for i in x[1]], [f["names"][i] for i in x[2]])))
                elif "s" in x:
                    f["names"].append(tuple(x["s"]))
                else:
                    was = self.moved.setdefault(f["names"][x["d"][0]], [0, 0])
                    was[0] += x["d"][1]
                    was[1] += x["d"][2]

    def add(self, final: bool = False) -> None:
        self._read()
        now = int(time.monotonic() * RATE)
        until = now + 1 if final else now - STALL - RATE  # before that, nothing new can come any more
        edges = []  # (when, file, what it does from then on)
        for name, f in self.files.items():
            states = f["states"]
            for i, (t, state) in enumerate(states):
                if t >= until:
                    break
                edges.append((t, name, state))
                after = states[i + 1][0] if i + 1 < len(states) else None
                if state is not None and (after is None or after - t > STALL):
                    edges.append((t + ALIVE, name, None))
        edges.sort(key=lambda e: e[0])
        active, last = {}, None
        for t, name, state in [*edges, (until, "", None)]:
            t = min(t, until)
            if last is not None and self.at is not None:
                last = max(last, self.at)
            if last is not None and t > last and active:
                self._share(list(active.values()), (t - last) / RATE)
            last = t
            if state is None:
                active.pop(name, None)
            else:
                active[name] = state
        self.at = until
        for f in self.files.values():  # the last one before `until` still goes on
            k = max((i for i, s in enumerate(f["states"]) if s[0] < until), default=0)
            f["states"] = f["states"][k:]

    def _share(self, states: list, seconds: float) -> None:
        for each in (0, 1):  # those that only wait count when nobody works
            stacks = {s for state in states for s in state[each]}
            if each:
                stacks = {(*s, WAIT) for s in stacks}
            if stacks:
                outer = {s[:i] for s in stacks for i in range(len(s))}
                stacks -= outer
                for s in stacks:
                    self.time[s] = self.time.get(s, 0) + seconds / len(stacks)
                return

    def plain(self) -> dict:
        return {"time": [[list(k), round(v, 3)] for k, v in self.time.items()], "moved": [[list(k), v] for k, v in self.moved.items()]}


def _add(total: dict, more: dict) -> None:
    for k, v in more.get("time", []):
        k = tuple(k)
        total["time"][k] = total["time"].get(k, 0) + v
    for k, v in more.get("moved", []):
        was = total["moved"].setdefault(tuple(k), [0, 0])
        was[0] += v[0]
        was[1] += v[1]
    total["commands"] += more.get("commands", 1)
    total["since"] = min(filter(None, (total["since"], more.get("since"))), default=None)


def _fewer(sums: dict, size) -> dict:
    """The smallest places go up to where they belong."""
    while len(sums) > KEEP:
        for k in sorted(sums, key=lambda k: size(sums[k]))[:KEEP // 4]:
            v = sums.pop(k)
            up = (*k[:-2], OTHERS) if k[-1] == OTHERS else (*k[:-1], OTHERS)
            sums[up] = [sums[up][0] + v[0], sums[up][1] + v[1]] if up in sums and isinstance(v, list) else sums.get(up, 0) + v if not isinstance(v, list) else v
    return sums


def _json(path: Path, otherwise):
    try:
        return json.loads(path.read_text("utf-8"))
    except (OSError, ValueError):
        return otherwise


def _write(path: Path, text: str) -> None:
    half = path.with_name(f"{path.name}.{os.getpid()}")
    half.write_text(text, "utf-8", newline="\n")
    for wait in (.05, .2, .5, 0):
        try:
            os.replace(half, path)
            return
        except PermissionError:  # the page is reading it
            time.sleep(wait)
    half.unlink(missing_ok=True)


@contextlib.contextmanager
def _alone(store: Path):
    """Two commands may work on one project."""
    with (store / "lock").open("a+b") as f:
        if os.name == "nt":
            import msvcrt
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_LOCK, 1)  # waits up to 10 seconds
        try:
            yield
        finally:
            if os.name == "nt":
                f.seek(0)
                msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)


def _total(store: Path) -> dict:
    total = {"time": {}, "moved": {}, "commands": 0, "since": None}
    if was := _json(store / "total.json", None):
        _add(total, was)
    return total


def _take(store: Path, folders: list[Path]) -> None:
    """The sums of commands that have ended go to the total."""
    total = _total(store)
    for folder in folders:
        if more := _json(folder / "sums.json", None):
            _add(total, more)
    _fewer(total["time"], lambda v: v)
    _fewer(total["moved"], sum)
    _write(store / "total.json", json.dumps({"since": total["since"], "commands": total["commands"], **{x: [[list(k), v] for k, v in total[x].items()] for x in ("time", "moved")}}, separators=(",", ":")))
    for folder in folders:
        shutil.rmtree(folder, ignore_errors=True)


def _ended(store: Path) -> list[Path]:
    """What a command left that was closed or lost power."""
    found = []
    for folder in store.glob("now-*"):
        try:
            (folder / "0.log").unlink(missing_ok=True)
            found.append(folder)
        except PermissionError:  # still at work
            pass
    return found


# ---- What is on the drive ----

def disk(places: list[Path]) -> dict[tuple, int]:
    """Bytes by folder. Files of cargo go by the name of the crate, and one that has two names counts once."""
    places = sorted({p.resolve() for p in places if p.is_dir()}, key=lambda p: len(p.parts))
    places = [p for i, p in enumerate(places) if not any(p.is_relative_to(q) for q in places[:i])]
    sizes, seen = {}, set()

    def walk(folder: str, stack: tuple, built: bool) -> None:
        try:
            entries = list(os.scandir(folder))
        except OSError:
            return
        for e in entries:
            try:
                if e.is_junction() or e.is_symlink():
                    continue
                name = re.sub(r"-[0-9a-z]{13,20}$", "", e.name) if built else e.name
                if e.is_dir():
                    if built:
                        name = "card tests" if name.startswith(TESTS) else "saved states" if re.match(r"s-\w{8,}-", e.name) else "" if re.fullmatch(r"[0-9a-f]{16}", name) else name
                    walk(e.path, (*stack, name) if name and len(stack) < 9 else stack, built or e.name == "target" or os.path.isfile(os.path.join(e.path, "CACHEDIR.TAG")))
                    continue
                size = e.stat().st_size
                if size > 1 << 20 and built:
                    st = os.stat(e.path)
                    if st.st_nlink > 1:
                        if (st.st_dev, st.st_ino) in seen:
                            continue
                        seen.add((st.st_dev, st.st_ino))
            except OSError:
                continue
            base, dot, end = e.name.partition(".") if built else e.name.rpartition(".")
            if built:
                base = re.sub(r"-[0-9a-f]{16}$", "", base).removeprefix("lib")
                key = (*stack, "card tests" if base.startswith(TESTS) else base or e.name, "." + end.rpartition(".")[2] if end else "no ending")
            else:
                key = (*stack, f"*.{end}" if dot and base else e.name)
            sizes[key] = sizes.get(key, 0) + size
    for p in places:
        walk(str(p), (f"{p.name} ({p.parent.name})",), p.name == "target")
    return sizes


# ---- For the page ----

BUILD = re.compile(r"(cargo|rustc|link|lld|rust-lld|ld|clang|clang\+\+|cl|cc1|ar|llvm-ar|run build scripts)( |$)|ld\.lld$")


def _kind(name: str, above: str) -> str:
    if name in (WAIT, OTHERS, "local model"):
        return "w" if name != OTHERS else above
    if BUILD.match(name) or name.startswith("rustc") or above == "b" and not name.startswith("run "):
        return "b"
    return "p" if ": " in name or name.startswith(("rom2rust", "anyrust", "Python ", "in the background", "starting programs")) else "r"


def tree(sums: dict[tuple, float | list], kind) -> list:
    """[name, kind, size, [more like this], [read, written]], the big ones first. What is too small to see becomes one block."""
    top = ["", "", 0, {}, [0, 0]]
    for stack, v in sums.items():
        size, parts = (sum(v), v) if isinstance(v, list) else (v, (0, 0))
        at = top
        for name in (None, *stack):
            if name is not None:
                at = at[3].setdefault(name, [name, kind(name, at[1]), 0, {}, [0, 0]])
            at[2] += size
            at[4][0] += parts[0]
            at[4][1] += parts[1]
    least = top[2] / 2500

    def plain(x: list) -> list:
        big = sorted((y for y in x[3].values() if y[2] >= least and y[0] != OTHERS), key=lambda y: -y[2])
        small = [y for y in x[3].values() if y[2] < least or y[0] == OTHERS]
        out = [plain(y) for y in big]
        if (rest := sum(y[2] for y in small)) >= least:
            out.append([OTHERS, x[1], rest, [], [sum(y[4][i] for y in small) for i in (0, 1)]])
        return [x[0], x[1], round(x[2], 2), out, x[4]]
    return plain(top)


def _builds(sums: dict) -> dict:
    """Only what cargo did, wherever in the pipeline that was."""
    found = {}
    for stack, v in sums.items():
        i = next((i for i, x in enumerate(stack) if x.split(" ")[0] == "cargo"), None)
        if i is not None:
            was = found.get(stack[i:])
            found[stack[i:]] = v if was is None else [was[0] + v[0], was[1] + v[1]] if isinstance(v, list) else was + v
    return found


def show(store: Path) -> str:
    """The sums so far, as the page reads them."""
    total = _total(store)
    for folder in store.glob("now-*"):
        if more := _json(folder / "sums.json", None):
            _add(total, more)
    drive = _json(store / "disk.json", {"at": None, "sizes": []})
    sizes = {tuple(k): v for k, v in drive["sizes"]}
    built = {k[i:]: 0 for k in sizes for i, x in enumerate(k) if x == "target"}
    for k, v in sizes.items():
        if "target" in k:
            built[k[k.index("target"):]] += v
    out = {"at": datetime.datetime.now().astimezone().isoformat(), "since": total["since"], "commands": total["commands"], "looked": drive["at"],
           "time": tree(total["time"], _kind), "moved": tree(total["moved"], _kind), "disk": tree(sizes, lambda n, above: "b" if above == "b" or n == "target" else "r"),
           "timeBuilds": tree(_builds(total["time"]), _kind), "movedBuilds": tree(_builds(total["moved"]), _kind), "diskBuilds": tree(built, lambda *_: "b")}
    return "flame(" + json.dumps(out, separators=(",", ":")).replace("</", "<\\/") + ")\n"


def page(numbers: str = "") -> bytes:
    """The drawing part, for a page that has <!--FLAME-->. `numbers` is for a page that does not read them again and again."""
    return b"<section id=\"flame\"%s></section>\n<script>\n" % (b' data-from="page"' if numbers else b"") + (HERE / "flame_draw.js").read_bytes() + numbers.encode() + b"</script>"


# ---- A command ----

def _project(args: list[str], output: Path) -> tuple[Path, list[Path]]:
    """Where the sums belong: with the work folder that the command names or that lies next to the Rust project. Otherwise with the pipeline."""
    places, work = [], None
    for x in args:
        p = Path(x)
        if len(x) < 2 or not p.is_dir():
            continue
        p = p.resolve()
        beside = [p] if (p / ".anyrust").is_dir() else [y.parent.parent for y in p.parent.glob("*/.anyrust/cards.json")] if (p / "Cargo.toml").is_file() else []
        if beside or (p / "Cargo.toml").is_file():
            places.append(p)
        if len(beside) == 1 and not work:
            work = beside[0]
    if not work:
        return output / "flame", places
    places.append(work)
    if source := _json(work / ".anyrust/cards.json", {}).get("root"):
        places.append(Path(source))
    return work / ".anyrust/flame", places


def _look_at_disk(store: Path, places: list[Path]) -> None:
    known = _json(store / "disk.json", {})
    places = list({str(p): p for p in [*places, *map(Path, known.get("places", []))]}.values())
    if places:
        sizes = disk(places)
        _write(store / "disk.json", json.dumps({"at": datetime.datetime.now().astimezone().isoformat(), "places": [str(p) for p in places], "sizes": [[list(k), v] for k, v in sizes.items()]}, separators=(",", ":")))


def _publish(store: Path) -> None:
    _write(store / "flame.js", show(store))


def command(main, action: str, args: list[str], output: Path) -> int:
    """Runs one command of rom2rust and writes down where its time and data went. Whatever goes wrong with that, the command goes on."""
    from pipeline import leash
    if os.name != "nt" or os.environ.get(VAR + "_OFF") or leash.RECORDER or action in ("home", "report", "flame") and not (action == "flame" and args):
        return main(action, args)
    recorder = sums = None
    began, since = time.monotonic(), datetime.datetime.now().astimezone().isoformat(timespec="seconds")
    try:
        store, places = _project(args, output)
        store.mkdir(parents=True, exist_ok=True)
        if not (store / ".gitignore").is_file():
            (store / ".gitignore").write_text("*\n", "utf-8")  # numbers that change all the time have no place in the project's history
        folder = store / f"now-{os.getpid()}-{time.time_ns()}"
        folder.mkdir()
        sums, recorder = Sums(folder), Recorder(folder, "0", ["rom2rust " + action])
        leash.RECORDER = recorder
        recorder.thread.start()
    except OSError:
        return main(action, args)
    done, scanned = threading.Event(), [_json(store / "disk.json", {}).get("at") and time.time() - (store / "disk.json").stat().st_mtime < 600 and began or 0]

    def write(final: bool = False) -> None:
        sums.add(final)
        if final and (known := _json(folder / "steps.json", None)):
            _split_steps(sums, known)
        _write(folder / "sums.json", json.dumps({"since": since, "commands": 1, **sums.plain()}, separators=(",", ":")))

    def keep_going() -> None:
        while not done.wait(10):
            with contextlib.suppress(Exception):
                write()
                if time.monotonic() - max(began, scanned[0]) > (600 if scanned[0] else 30):  # every ten minutes in a long run
                    scanned[0] = time.monotonic()
                    _look_at_disk(store, places)
                _publish(store)
    helper = threading.Thread(target=keep_going, name="flame sums", daemon=True)
    helper.start()
    try:
        return main(action, args)
    finally:
        done.set()
        with contextlib.suppress(Exception):
            helper.join(60)
            leash.RECORDER = None
            recorder.close()
            write(True)
            if time.monotonic() - began > 30 or action == "flame" or places and not (store / "disk.json").is_file():
                _look_at_disk(store, places)
            with _alone(store):
                _take(store, _ended(store))
                _publish(store)


# What the compiler calls its steps, those that do not overlap, and what they are. Linking is not here: the linker is a program of its own.
STEPS = {"expand_crate": "reading the source", "resolve_crate": "finding what each name means", "misc_checking_1": "checking types", "type_check_crate": "checking types",
         "MIR_borrow_checking": "checking borrows", "misc_checking_3": "checking borrows", "monomorphization_collector_graph_walk": "collecting functions",
         "codegen_to_LLVM_IR": "writing code for LLVM", "finish_ongoing_codegen": "LLVM makes machine code", "serialize_dep_graph": "notes for the next build"}


def steps(said: str) -> dict[str, float]:
    """How the compiler spent its time on the project itself, as parts of 1."""
    took = {name: float(t) for t, name in re.findall(r"^time:\s*([\d.]+);.*?\t(\w+)\s*$", said, re.M)}
    found = {}
    for name, what in STEPS.items():
        if took.get(name):
            found[what] = found.get(what, 0) + took[name]
    whole = max(took.get("total", 0) - took.get("run_linker", 0), sum(found.values()))
    return {k: v / whole for k, v in found.items()} if whole else {}


def _split_steps(sums: Sums, known: dict) -> None:
    for stack in [k for k in sums.time if k[-1] == known.get("crate")]:
        whole = sums.time.pop(stack)
        for what, part in known["steps"].items():
            sums.time[(*stack, what)] = whole * part
        sums.time[stack] = whole * max(0.0, 1 - sum(known["steps"].values()))


def flame(folder: Path, more: list[str], output: Path) -> str:
    """rom2rust flame: one build from nothing, or a new look at the drive. `command` does the measuring."""
    from pipeline import leash
    folder = folder.resolve(strict=True)
    store, _ = _project([str(folder)], output)
    where = output / "Start.html"
    if store.parent.name == ".anyrust":
        from pipeline import cards
        where = cards.draw_map(store.parent.parent)
    if (folder / "Cargo.toml").is_file():
        fresh = folder / "target/flame"
        shutil.rmtree(fresh, ignore_errors=True)
        try:
            print("Building from nothing, next to the project's own build...", flush=True)
            began = time.monotonic()
            about = tomllib.loads((folder / "Cargo.toml").read_text("utf-8"))
            name = (about.get("lib", {}).get("name") or about.get("package", {}).get("name", "")).replace("-", "_")
            options = ["--offline", "--target-dir", str(fresh), *(more or ["--release", *(["--lib"] if (folder / "src/lib.rs").is_file() else [])])]
            # This compiler says how long its steps took, but only when it is told that this one crate may use what is not finished yet.
            own = any("RUSTC_BOOTSTRAP" in (folder / ".cargo" / x).read_text("utf-8") for x in ("config.toml", "config") if (folder / ".cargo" / x).is_file())  # the project allows it already
            done = leash.run(["cargo", "rustc", *options, "--", "-Ztime-passes"], cwd=folder, env=os.environ | ({} if own else {"RUSTC_BOOTSTRAP": name}), stdin=leash.DEVNULL, stdout=leash.PIPE,
                             stderr=leash.STDOUT, encoding="utf8", errors="replace", timeout=7200)
            if done.returncode:  # it can only do that for one target, or not at all
                done = leash.output(["cargo", "build", *options], folder, 7200)
            elif leash.RECORDER and (parts := steps(done.stdout)):
                (leash.RECORDER.folder / "steps.json").write_text(json.dumps({"crate": f"rustc {name}", "steps": parts}), "utf-8")
            if done.returncode:
                raise ValueError("The project does not build:\n" + done.stdout[-2500:])
            size = sum(disk([fresh]).values())
            print(f"Built in {time.monotonic() - began:.0f} s. The files of this build take {size / 2**30:.2f} GB and are removed again.")
        finally:
            shutil.rmtree(fresh, ignore_errors=True)
    elif not (folder / ".anyrust").is_dir():
        raise ValueError(f"{folder} is neither a Rust project nor a work folder.")
    return f"The flame graphs are in {where}" + ("" if store.parent.name == ".anyrust" else ", made by: rom2rust home")
