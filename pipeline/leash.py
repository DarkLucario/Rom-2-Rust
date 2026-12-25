"""Starts other programs so that none of them can stay behind.

Use run() and Popen() from here instead of subprocess. On Windows each program starts inside a job of its own. Windows itself ends
everything in that job, also what the program started, when the program is done, takes too long, or when the pipeline ends in ANY way:
finished, crashed, or killed. There is one exception: the local AI's router has to stay on. It is started with plain subprocess."""
import os, re, shutil, subprocess, tempfile, time
from pathlib import Path
from subprocess import DEVNULL, PIPE, STDOUT, CalledProcessError, CompletedProcess, TimeoutExpired

RECORDER = None  # flame.py, while a command is measured

if os.name == "nt":
    import ctypes
    from ctypes import wintypes as w
    _k, _nt = ctypes.WinDLL("kernel32", use_last_error=True), ctypes.WinDLL("ntdll")
    for name, result, takes in (("CreateJobObjectW", w.HANDLE, [w.LPVOID, w.LPCWSTR]), ("SetInformationJobObject", w.BOOL, [w.HANDLE, ctypes.c_int, w.LPVOID, w.DWORD]),
                                ("AssignProcessToJobObject", w.BOOL, [w.HANDLE, w.HANDLE]), ("TerminateJobObject", w.BOOL, [w.HANDLE, w.UINT]), ("CloseHandle", w.BOOL, [w.HANDLE]), ("QueryInformationJobObject", w.BOOL, [w.HANDLE, ctypes.c_int, w.LPVOID, w.DWORD, w.LPVOID]),
                                ("CreateToolhelp32Snapshot", w.HANDLE, [w.DWORD, w.DWORD]), ("Thread32First", w.BOOL, [w.HANDLE, w.LPVOID]), ("Thread32Next", w.BOOL, [w.HANDLE, w.LPVOID]),
                                ("OpenThread", w.HANDLE, [w.DWORD, w.BOOL, w.DWORD]), ("TerminateThread", w.BOOL, [w.HANDLE, w.DWORD]), ("TerminateProcess", w.BOOL, [w.HANDLE, w.UINT])):
        f = getattr(_k, name)
        f.restype, f.argtypes = result, takes
    _nt.NtResumeProcess.argtypes = [w.HANDLE]

    class _Limits(ctypes.Structure):  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION
        _fields_ = [("times", ctypes.c_int64 * 2), ("flags", w.DWORD), ("sizes", ctypes.c_size_t * 2), ("active", w.DWORD), ("affinity", ctypes.c_size_t), ("classes", w.DWORD * 2),
                    ("io", ctypes.c_uint64 * 6), ("memory", ctypes.c_size_t * 4)]

    class _Thread(ctypes.Structure):  # THREADENTRY32
        _fields_ = [("size", w.DWORD), ("usage", w.DWORD), ("id", w.DWORD), ("owner", w.DWORD), ("rest", w.LONG * 2), ("flags", w.DWORD)]

    def _job() -> int:
        job, limits = _k.CreateJobObjectW(None, None), _Limits(flags=0x2000)  # end everything in it when the last handle closes, which Windows does when this process ends
        if not job or not _k.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
            raise ctypes.WinError(ctypes.get_last_error())
        return job

    def _end_threads(pid: int) -> None:
        """A program that hangs while it shuts down counts as ended already. Windows then refuses to end it, but its threads can still be ended."""
        shot, t = _k.CreateToolhelp32Snapshot(4, 0), _Thread(size=ctypes.sizeof(_Thread))
        more = _k.Thread32First(shot, ctypes.byref(t))
        while more:
            if t.owner == pid and (h := _k.OpenThread(1, False, t.id)):
                _k.TerminateThread(h, 1)
                _k.CloseHandle(h)
            more = _k.Thread32Next(shot, ctypes.byref(t))
        _k.CloseHandle(shot)

    class Popen(subprocess.Popen):
        def __init__(self, *args, creationflags: int = 0, **more):
            self._leash, self._watch, note = _job(), RECORDER, None
            if self._watch:
                more, note = self._watch.starts(more)
            try:
                super().__init__(*args, creationflags=creationflags | 4, **more)  # it waits until it is inside the job, so nothing it starts can slip out
            except BaseException:
                self._let_go()
                raise
            if not _k.AssignProcessToJobObject(self._leash, int(self._handle)):
                error = ctypes.WinError(ctypes.get_last_error())
                _k.TerminateProcess(int(self._handle), 1)
                raise error
            if note:
                self._watch.began(self._leash, note)
            _nt.NtResumeProcess(int(self._handle))

        def _let_go(self) -> None:
            job, self._leash = getattr(self, "_leash", None), None
            if job:
                if self._watch:
                    self._watch.ended(job)
                _k.CloseHandle(job)

        def most(self) -> float:
            """GB that it and all it started held at the same time, at most."""
            limits = _Limits()
            return limits.memory[3] / 2**30 if self._leash and _k.QueryInformationJobObject(self._leash, 9, ctypes.byref(limits), ctypes.sizeof(limits), None) else 0.0

        def end(self) -> None:
            """End the program and everything it started."""
            if getattr(self, "_leash", None):
                _k.TerminateJobObject(self._leash, 1)
            if getattr(self, "_child_created", False):
                try:
                    self.wait(2)
                except TimeoutExpired:
                    _end_threads(self.pid)
            self._let_go()

        kill = terminate = end

        def __exit__(self, *error):
            try:
                super().__exit__(*error)
            finally:
                self.end()

        def __del__(self, **more):
            self._let_go()
            super().__del__(**more)
else:
    import signal

    class Popen(subprocess.Popen):
        def __init__(self, *args, **more):
            super().__init__(*args, start_new_session=True, **more)

        def most(self) -> float:
            return 0.0

        def end(self) -> None:
            try:
                os.killpg(self.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass

        kill = terminate = end

        def __exit__(self, *error):
            try:
                super().__exit__(*error)
            finally:
                self.end()


# Windows, or its virus scanner, can hold on to a program that has only just ended. Building it again then fails, but not a moment later.
LOCKED = re.compile(r"LNK1104[^\n]*\.(?:exe|dll)|LNK1168|failed to (?:remove|write|open)[^\n]*\.(?:exe|dll|pdb)[\s\S]{0,300}os error (?:5|32)\b")


def _taken(home: Path) -> bool:
    """Whether another cargo holds the lock that every cargo on this computer shares."""
    if os.name != "nt":
        return False
    import msvcrt
    for name in (".package-cache", ".package-cache-mutate"):
        try:
            with (home / name).open("r+b") as f:
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
                f.seek(0)
                msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
        except FileNotFoundError:
            pass
        except OSError:
            return True
    return False


def _own_cargo(cmd, more: dict) -> dict:
    """Another program's build can hold cargo's shared lock for as long as it likes, and every check would wait for it.
    If it stays taken, an offline cargo gets a folder of its own, with copies of the crates that this project uses."""
    if not isinstance(cmd, (list, tuple)) or Path(str(cmd[0])).stem.lower() != "cargo" or "--offline" not in cmd:
        return more
    env = dict(more.get("env") or os.environ)
    home = Path(env.get("CARGO_HOME") or Path.home() / ".cargo")
    for _ in range(1 if _own_cargo.used else 12):  # wait for it only once
        if not _taken(home):
            _own_cargo.used = False
            return more
        time.sleep(.25)
    if any((home / x).is_file() for x in ("config.toml", "config")):  # its settings would be lost
        return more
    lock = Path(more.get("cwd") or ".") / "Cargo.lock"
    text = lock.read_text("utf-8") if lock.is_file() else ""
    if re.search(r'^source = "(?!registry\+https://github\.com/rust-lang/crates\.io-index")', text, re.M):
        return more
    own = Path(tempfile.gettempdir()) / "rom2rust-cargo"
    index = next(iter(sorted((home / "registry/index").glob("index.crates.io-*"))), None)
    for name, version in re.findall(r'^name = "([^"]+)"\nversion = "([^"]+)"\nsource = ', text, re.M):
        low = name.lower()
        near = f"{len(low)}/{low}" if len(low) < 3 else f"3/{low[0]}/{low}" if len(low) == 3 else f"{low[:2]}/{low[2:4]}/{low}"
        for part in (f"registry/index/{index.name}/config.json", f"registry/index/{index.name}/.cache/{near}", f"registry/cache/{index.name}/{name}-{version}.crate") if index else ("",):
            old, new = home / part, own / part
            if not old.is_file():  # never downloaded: the real cargo has to say so
                return more
            if not new.is_file() or new.stat().st_mtime < old.stat().st_mtime:
                new.parent.mkdir(parents=True, exist_ok=True)
                half = new.with_name(f"{new.name}.{os.getpid()}")
                shutil.copy2(old, half)
                os.replace(half, new)
    own.mkdir(exist_ok=True)
    _own_cargo.used = True
    return more | {"env": env | {"CARGO_HOME": str(own)}}


_own_cargo.used = False


def run(cmd, **more) -> CompletedProcess:
    """The same as subprocess.run, but nothing stays behind, and a build waits for a file that is still locked."""
    more = _own_cargo(cmd, more)
    for wait in (1, 3, 6, 0):
        done = _run(cmd, **more)
        said = "".join(x if isinstance(x, str) else x.decode("utf-8", "replace") for x in (done.stdout, done.stderr) if x) if done.returncode and wait else ""
        if not LOCKED.search(said):
            return done
        time.sleep(wait)


def output(cmd: list, cwd=None, timeout: float = 120) -> CompletedProcess:
    """Run it without any input, and get all it says (errors too) as one text."""
    return run([str(x) for x in cmd], cwd=cwd, stdin=DEVNULL, stdout=PIPE, stderr=STDOUT, encoding="utf8", errors="replace", timeout=timeout)


def _run(cmd, *, input=None, capture_output: bool = False, timeout: float | None = None, check: bool = False, over=None, **more) -> CompletedProcess:
    """over: asked every second whether the answer is still wanted. When it is not, the program ends as if it had been too slow."""
    if capture_output:
        more |= {"stdout": PIPE, "stderr": PIPE}
    if input is not None:
        more["stdin"] = PIPE
    with Popen(cmd, **more) as p:
        try:
            began = time.monotonic()
            while True:
                try:
                    out, err = p.communicate(input, timeout=1 if over else timeout)
                    break
                except TimeoutExpired:
                    if not over or over() or timeout and time.monotonic() - began > timeout:
                        raise
        except BaseException:  # too slow, or somebody pressed Ctrl+C
            p.end()
            raise
        code, most = p.returncode, p.most()
    if check and code:
        raise CalledProcessError(code, cmd, out, err)
    done = CompletedProcess(cmd, code, out, err)
    done.most = most  # GB of memory
    return done


if os.environ.get("ROM2RUST_FLAME"):  # this process was started by one that is measured
    from pipeline import flame
    flame.nested()
