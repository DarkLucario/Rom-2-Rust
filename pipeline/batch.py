"""Several cards at once, for a run without a model.

Most of a card's time is compiling, and the whole project is compiled for each one. Here the comparisons of several cards are written at the
same time, each in a process of its own. Then all their ports are compiled in one build and compared in one go. A card that is not
completely right is taken out and handled on its own, exactly as in a run with one card at a time, so nothing is easier to pass here."""
import contextlib
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import cards, common, compare as kit, leash, rom_calls
from pipeline.cards import DATA
from pipeline.compare import ASK, KIT

MOST, ROOM, EACH = 10, 2.5, 1.2  # comparisons at the same time; GB of memory that stay free for the rest of the PC; GB for each comparison
BUILD = 4.0  # GB for a build that goes on at the same time, until one has been measured
SAME = 4  # cards of one file that one process does, one after the other
ROUND = 48  # cards in one build. Memory limits how many comparisons are written at the same time, not this: the project itself takes nearly all the time of a build, a card adds about a second
TOGETHER = "rom2rust_together"  # the program with the comparisons of all cards of a round
WORKER = "import sys; sys.path.insert(0, sys.argv[1]); from pipeline import batch; batch.work(sys.argv[2], sys.argv[3])"


TOOK: dict[str, float] = {}  # seconds in the last round, for the log
TIMES: dict[str, int] = {}  # and how often each step ran: every mistake that the compiler finds costs one more build


def timed(what: str):
    def wrap(step):
        def run(*a, **k):
            began = time.time()
            try:
                return step(*a, **k)
            finally:
                if threading.current_thread() is threading.main_thread():  # what goes on next to it does not hold anything up
                    TOOK[what] = TOOK.get(what, 0) + time.time() - began
                    TIMES[what] = TIMES.get(what, 0) + 1
        return run
    return wrap


def free_memory() -> float:
    """GB that programs can still get."""
    if os.name != "nt":
        return os.sysconf("SC_AVPHYS_PAGES") * os.sysconf("SC_PAGE_SIZE") / 2**30

    class Status(ctypes.Structure):
        _fields_ = [("size", ctypes.c_uint32), ("load", ctypes.c_uint32), *((x, ctypes.c_uint64) for x in ("total", "free", "a", "b", "c", "d", "e"))]
    s = Status(size=ctypes.sizeof(Status))
    ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(s))
    return s.free / 2**30


def build_room(project: Path, used: float = 0) -> float:
    """GB that this project's build and its check for Android need together. Without that much, both they and the comparisons come to a crawl."""
    kept = project / "target/rom2rust-memory-of-a-build.txt"
    try:
        known = float(kept.read_text("utf-8"))
    except (OSError, ValueError):
        known = 0.0
    if used > known:
        kept.parent.mkdir(exist_ok=True)
        kept.write_text(f"{used:.1f}", "utf-8")
    return 1.6 * max(used, known) or BUILD  # the check for Android reads the same files, but makes no program of them


def workers(most: int = 0, room: float = ROOM) -> int:
    """How many comparisons can be written at the same time now. Memory decides: a model or another build may be using most of it."""
    return max(1, min(most or MOST, (os.cpu_count() or 4) // 3, int((free_memory() - room) / EACH)))


def work(jobs: str, out: str) -> None:
    """What each process does: cards of one file, so that the file is read only once. Every answer is a file of its own: a card that brings
    the process down does not take the finished ones with it."""
    from pipeline import compare as kit
    with contextlib.suppress(AttributeError, OSError):  # the build and the comparing of the batch before this one go first: everything waits for those
        ctypes.windll.kernel32.SetPriorityClass(ctypes.c_void_p(-1), 0x4000)
    jobs = json.loads(Path(jobs).read_text("utf-8"))
    for i, job in enumerate(jobs):
        kit.HELD_ON[:] = [1] if i + 1 < len(jobs) else []
        made = cards.make_kit(job)
        Path(f"{out}{i}.part").write_text(json.dumps(made), "utf-8")
        os.replace(f"{out}{i}.part", f"{out}{i}")


def together(todo: list[dict], places: int) -> list[list[dict]]:
    """Cards of the same file go to the same process, but never so many that the others have to wait for it."""
    most, files = max(1, -(-len(todo) // max(1, places))), {}
    for c in todo:
        files.setdefault(c["file"], []).append(c)
    parts = [x[i:i + min(most, SAME)] for x in files.values() for i in range(0, len(x), min(most, SAME))]
    return sorted(parts, key=len, reverse=True)


def choose(data: dict, status: dict, group: str, count: int) -> list[str]:
    """The next cards: the rest of the smallest category, and room that is left goes to the category after it. One that needs another of them may come along: the comparison puts a stand-in for every function of another card."""
    chosen, status = [], dict(status)
    while len(chosen) < count and (c := cards.pick(data, status, group)):
        if c["kind"] == "data" or not cards._from_c(data, c):
            break
        chosen.append(c["id"])
        status[c["id"]] = {"state": "done", "proven": True}
    return chosen


@timed("comparisons")
def kits(dest: Path, data: dict, chosen: list[str], project: Path, most: int, over=lambda: False) -> dict[str, dict]:
    """Write the comparisons at the same time. A card that is missing in the answer gets its turn alone."""
    have, made = data.get("generated", {}), {}
    todo = [c for c in data["cards"] if c["id"] in chosen and not cards.written(dest, have.get(c["id"], {}), c)]
    if rom := [c for c in todo if rom_calls.from_rom(data, c)]:
        made = rom_calls.several(dest, data, rom, project, over)
        todo = [c for c in todo if c not in rom]
    if len(todo) < 2 and most < 2 or not todo:
        return made
    clang = common.clang()
    share = os.environ | {"ROM2RUST_PROBES": str(max(3, (os.cpu_count() or 4) * 3 // 4 // min(most, len(todo))))}  # a quarter of the processor stays free
    with tempfile.TemporaryDirectory(prefix="rom2rust-batch-", ignore_cleanup_errors=True) as tmp:
        def one(part: list[dict]) -> dict[str, dict]:
            if over():
                return {}
            job, out = Path(tmp, part[0]["id"] + ".job"), Path(tmp, part[0]["id"] + ".made")
            job.write_text(json.dumps([cards.kit_job(dest, data, c, project, clang) for c in part]), "utf-8")
            try:
                leash.run([sys.executable, "-I", "-X", "utf8", "-B", "-c", WORKER, str(cards.BASE), str(job), str(out)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL, timeout=900 * len(part), env=share, over=over)
            except subprocess.TimeoutExpired:
                pass
            return {c["id"]: json.loads(f.read_text("utf-8")) for i, c in enumerate(part) if (f := Path(f"{out}{i}")).is_file()}
        with ThreadPoolExecutor(most) as pool:
            for got in pool.map(one, together(todo, most)):
                made |= got
                cards.Now.at("Writing the comparisons", len(made) / len(todo))
    return made


class Ahead:
    """The comparisons of the next round, written while this round is compiled and compared. Nothing in the project changes here: each is
    used only when its card's turn comes, and only if that card is still the same."""

    def __init__(self, dest: Path, data: dict, chosen: list[str], project: Path, most: int):
        self.chosen, self.lines, self.made = chosen, {c["id"]: c["lines"] for c in data["cards"]}, {}
        self.thread = threading.Thread(target=self._write, args=(dest, data, chosen, project, most), daemon=True)
        self.halted, Ahead.now = False, self
        self.thread.start()

    now: "Ahead | None" = None

    @classmethod
    def halt(cls) -> None:
        """The run ends: what is being written now has no use any more."""
        if cls.now:
            cls.now.halted = True
            cls.now.thread.join()
            cls.now = None

    def _write(self, *given) -> None:
        try:
            self.made = kits(*given, over=lambda: self.halted)
        except Exception as e:  # then they are written when their turn comes, which also says what is wrong
            print(f"The next comparisons could not be prepared: {type(e).__name__}: {e}", file=sys.stderr)

    def busy(self) -> bool:
        return self.thread.is_alive()

    @timed("comparisons")
    def take(self, data: dict) -> dict[str, dict]:
        self.thread.join()
        same = {c["id"] for c in data["cards"] if c["lines"] == self.lines.get(c["id"])}
        return {k: v for k, v in self.made.items() if k in same}


WIDE = "use crate::{c_calls::*, c_globals::*, c_types::*};"
OWN = r"^pub(?:\([^)]*\))? [^=;{(]*?\b(?:fn|const|static mut|static|struct|type|enum|union|mod) (?:r#)?(\w+)"
KEYWORDS = {"as", "async", "await", "box", "dyn", "fn", "gen", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "trait", "try", "type", "unsafe", "use", "where", "yield"}


def narrow(project: Path, keep: set[str]) -> dict[str, str]:
    """Finished ports import the names that they use, not all there are: with a thousand files that each import ten thousand names, the compiler spends
    most of its time and memory on names. Not the files in `keep`, which can still change. {file: what it was}."""
    was, names = {}, {}
    for file in sorted((project / "src").glob("port_*.rs")):
        if file.name in keep or WIDE not in (text := file.read_text("utf-8")) or "todo!(" in text:  # somebody still has to write that one
            continue
        if not names:
            for m in ("c_calls", "c_globals", "c_types"):
                names[m] = set(re.findall(OWN, (project / "src" / f"{m}.rs").read_text("utf-8"), re.M)) - KEYWORDS
        code = re.sub(r"//[^\n]*", "", text)
        used = set(re.findall(r"\w+", code)) - set(re.findall(r"^(?:pub(?:\([^)]*\))? )?(?:(?:unsafe|const|extern \"C(?:-unwind)?\") )*(?:fn|const|static mut|static|struct|type|enum|union|mod) (?:r#)?(\w+)", code, re.M))
        lists = [f"{m}::{{{', '.join(sorted(has))}}}" for m in names if (has := names[m] & used)]
        was[file.name] = text
        file.write_text(text.replace(WIDE, f"use crate::{{{', '.join(lists)}}};" if lists else ""), "utf-8", newline="\n")
    return was


def widen(project: Path, bad: dict[str, str], was: dict[str, str], keep: set[str]) -> bool:
    """A finished port that no longer compiles gets all names again. False when that cannot be what is wrong."""
    done = False
    for name in set(bad) - keep:
        file = project / "src" / name
        if name.startswith("port_") and file.is_file() and WIDE not in (text := file.read_text("utf-8")):
            new = was.get(name) or re.sub(r"^use crate::\{c_\w+::\{[^\n]*\}\};$", WIDE, text, count=1, flags=re.M)
            if new != text:
                file.write_text(new, "utf-8", newline="\n")
                done = True
    return done


class Bad(dict):
    """{file: its errors}, and all that the compiler said about them."""
    messages: list[dict] = []


@timed("build")
def _build(project: Path, tests: list[str]) -> tuple[dict[str, str], dict[str, str]]:
    """One build for all these tests: ({test: program}, {file: its errors}). They become parts of one program: each program holds the whole project,
    and putting that together once for every card takes more memory and time than all the rest."""
    whole, all_ = project / "tests" / f"{TOGETHER}.rs", tests
    if len(tests) > 1:
        whole.write_text("// Written by the pipeline for one build.\n" + "".join(f'#[path = "{t}.rs"]\nmod {t};\n' for t in tests), "utf-8", newline="\n")
        tests = [TOGETHER]
    try:
        return _built(project, tests, all_)
    finally:
        whole.unlink(missing_ok=True)


def _built(project: Path, tests: list[str], all_: list[str]) -> tuple[dict[str, str], dict[str, str]]:
    p = leash.run([shutil.which("cargo") or "cargo", "test", "--no-run", "--offline", "--message-format=json", *(x for t in tests for x in ("--test", t))], cwd=project,
                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf8", errors="replace", timeout=1800)
    build_room(project, getattr(p, "most", 0.0))
    rows = [json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")]
    if not p.returncode:
        made = {x["target"]["name"]: x["executable"] for x in rows if x.get("executable") and x["target"]["name"] in tests}
        return {t: made[TOGETHER] for t in all_} if TOGETHER in made else made, {}
    bad = Bad()
    bad.messages = [x["message"] for x in rows if x.get("reason") == "compiler-message" and x["message"]["level"] == "error"]
    for m in bad.messages:
        if m["level"] == "error" and m["spans"]:
            for s in m["spans"]:
                if s["is_primary"]:
                    bad.setdefault(Path(s["file_name"].replace("\\", "/")).name, m["rendered"][:600])
    return {}, bad or {"": p.stderr[-600:]}


def compare(dest: Path, chosen: list, project: Path, busy=lambda: False) -> tuple[dict[str, dict], list[str]]:
    """Compile and compare complete cards together: ({card: proof for cards.finish}, the cards that have to be handled alone)."""
    apart: dict[str, dict] = {}
    try:
        mine = {c.file.name for c in chosen}
        return _compare(dest, chosen, project, apart, busy, (narrow(project, mine), mine))
    finally:  # alone, such a card meets the same mistake again and is told about it
        if apart:
            kit.join_ports(project / "src/c_calls.rs", {a: x for v in apart.values() for a, x in v.items()})


def _apart(c, project: Path, apart: dict) -> None:
    """Calls from other cards do not go to this port for now: its mistake is in how they fit together."""
    if c.made.get("rom"):  # rom_calls.rs calls by address, and the empty port takes and gives the same
        return
    module, exports = c.file.stem, c.made.get("exports", {})
    kit.part_ports(project / "src/c_calls.rs", module, exports)
    apart[c.cid] = {a: (module, f) for a, f in exports.items()}


def _compare(dest: Path, chosen: list, project: Path, apart: dict, busy, before: tuple) -> tuple[dict[str, dict], list[str]]:
    left, alone, changed = {c.cid: c for c in chosen}, [], []

    def out(cid: str, why: str = "") -> None:  # its place is taken by the empty port, so that it cannot stop the others
        c = left.pop(cid)
        c.left = why
        changed.append(cid)
        c.file.write_text((dest / DATA / "compare" / cid / "stub.rs").read_text("utf-8"), "utf-8", newline="\n")
        alone.append(cid)
    texts = {}
    for cid, c in left.items():
        c.file.write_text(c.port.text()[0], "utf-8", newline="\n")
        texts[cid] = cards._fresh_constants(c.file, dest / DATA / "compare" / cid / "stub.rs")
        cards._restore(dest, cid, project)
    programs: dict[str, str] = {}
    turns: dict[str, int] = {}
    while left:
        changed.clear()
        mended: list[str] = []
        cards.Now.at("Building")
        phone = _Next(cards._android, project)  # the check for Android reads the same files, at the same time
        programs, bad = _build(project, [cards._test_name(x) for x in left])
        if not programs:
            phone.result()  # nothing may change under it
        if programs:
            break
        if widen(project, bad, *before):
            continue
        guilty = [cid for cid, c in left.items() if c.file.name in bad or cards._test_name(cid) + ".rs" in bad]
        for cid in list(guilty):  # what the compiler can say how to put right stays in this build
            c = left[cid]
            if turns.get(cid, 0) < 6 and c.port.text()[0] == texts[cid] and c.mend(getattr(bad, "messages", [])):
                turns[cid] = turns.get(cid, 0) + 1
                texts[cid] = c.port.text()[0]
                c.file.write_text(texts[cid], "utf-8", newline="\n")
                guilty.remove(cid)
                mended.append(cid)
        shared = [cid for cid, c in left.items() if cid not in mended and any(re.search(rf"\b{c.file.stem}\b", x) for x in bad.values())]  # a file that all cards share does not fit this card's functions
        for cid in shared:
            _apart(left[cid], project, apart)
        if not guilty and not shared and not mended and len(left) > 1:  # nobody is named: the half without the mistake is still done together
            cards_, right, middle = list(left.values()), {}, (len(left) + 1) // 2
            for cid in list(left):
                out(cid)
            alone = []
            for part in (cards_[:middle], cards_[middle:]):
                got, rest = _compare(dest, part, project, apart, busy, before)
                right |= got
                alone += rest
            return right, alone
        for cid in dict.fromkeys(guilty + shared) or ([] if mended else list(left)):
            own = [bad.get(left[cid].file.name), bad.get(cards._test_name(cid) + ".rs")]
            out(cid, next((x for x in own if x), "") or next((x for x in bad.values() if re.search(rf"\b{left[cid].file.stem}\b", x)), "") or next(iter(bad.values())))
    found = timed("compare")(cards._compare_all)(programs, project, busy()) if left else {}
    cards.Now.at("Finishing")
    said = timed("Android")(phone.result)() if left else ""
    for cid in list(left):
        got = found.get(cards._test_name(cid), {})
        if set(left[cid].made["compared"]) - set(got) or not got or not all(ok for ok, _ in got.values()):
            left[cid].results = got
            out(cid, "no answer from " + ", ".join(sorted(set(left[cid].made["compared"]) - set(got))[:3]))
    while left:
        if changed:  # what was checked must be exactly what stays
            changed.clear()
            said = timed("Android")(cards._android)(project)
        if not said:
            break
        guilty = [cid for cid, c in left.items() if re.search(rf"--> src[\\/]{re.escape(c.file.name)}:", said)]
        for cid in guilty or list(left):
            out(cid, "for Android: " + said)
    return {cid: {"port": texts[cid], "results": found[cards._test_name(cid)]} for cid in left}, alone


class _Next:
    """Something that runs next to the rest."""

    def __init__(self, what, *given):
        self.pool = ThreadPoolExecutor(1)
        self.job = self.pool.submit(what, *given)
        self.pool.shutdown(wait=False)

    def result(self):
        return self.job.result()


def ready(made: dict) -> bool:
    return made.get("ask") == ASK and made.get("kit") == KIT


def wait_for_memory(say, stop, limit: float = 1800) -> bool:
    """A build that finds no memory can bring down other programs. False when there is still too little after half an hour."""
    began, told = time.time(), False
    while free_memory() < ROOM:
        if stop() or time.time() - began > limit:
            return False
        if not told:
            say(f"  Only {free_memory():.1f} GB of memory is free. Waiting until other programs need less.")
            told = True
        time.sleep(5)
    return True
