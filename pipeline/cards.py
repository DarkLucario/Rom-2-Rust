"""Break a large program into small work cards a local model can finish one at a time. Never writes to the source."""
from __future__ import annotations

import collections
import contextlib
import datetime
import functools
import hashlib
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

from pipeline import common, features, flame, history, leash, real, rom_calls, rom_data, sources

BASE = Path(__file__).resolve().parents[1]
BUDGET = 5000  # tokens of original source per card
BYTES_PER_TOKEN = 3.2
DATA = ".rom2rust"  # kept apart so a model opens START-HERE.md, not the raw data
CLASS_LANGS = {".java", ".kt", ".cs", ".swift", ".php"}  # members sit one level inside a class
BRACE_LANGS = CLASS_LANGS | {".c", ".h", ".cpp", ".cc", ".cxx", ".hpp", ".hh", ".go", ".js", ".ts", ".mjs", ".inc"}
INDENT_LANGS = {".py", ".rb"}
RUST_ANYTHING = {".c": "c", ".go": "go", ".java": "java", ".kt": "kotlin", ".cs": "csharp", ".swift": "swift", ".php": "php",
                 ".py": "python", ".rb": "ruby", ".js": "js", ".mjs": "js", ".ts": "ts"}
SKIP = {".git", ".gradle", ".idea", "build", "target", "node_modules", "out", "dist", "__pycache__", "vendor", "third_party",
        "test", "tests", "androidTest", "tools", "docs"}
KEYWORDS = set("if for while switch return sizeof do else case catch synchronized new throw using lock foreach when defined".split())
PLATFORM = re.compile(
    r"\b(REG_\w+|Dma\w*Copy\w*|gMain\.vblank\w*|SetVBlankCallback|LoadPalette|sce(Gu|Ge|Ctrl|Audio|Display|Mpeg|Atrac|Power|Utility)\w*"
    r"|gl[A-Z]\w+|SDL_\w+|vk[A-Z]\w+|AudioTrack|SoundPool|MediaPlayer|SurfaceView|GLSurfaceView|Canvas|Bitmap|MotionEvent|KeyEvent"
    r"|D3D\w+|XInput\w+|Direct(Draw|Sound|Input)\w*|CreateWindow\w*|UnityEngine|SpriteBatch)\b|\bandroid\.(graphics|view|opengl|media|app|widget)\b")
STANDARD = re.compile(r"(U?(INT|LONG|LLONG|SHRT|CHAR|INTPTR|INTMAX)\d*|SCHAR|SIZE|FLT|DBL|SSIZE|RAND)_(MAX|MIN|EPSILON|BIT)|EXIT_(SUCCESS|FAILURE)")
WORD = re.compile(r"[A-Za-z_]\w+")


def _strip(text: str) -> str:
    """Blank out comments and strings, keeping every line in place."""
    def blank(m):
        return re.sub(r"[^\n]", " ", m[0])
    return re.sub(r'/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\'', blank, text, flags=re.S)


def segments(text: str, ext: str) -> list[tuple[int, int]]:
    """Line ranges (1-based, inclusive) that can be separated without cutting a function."""
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    out, start = [], 1
    if ext in INDENT_LANGS:
        for n, line in enumerate(lines, 1):
            if n > start and re.match(r"(    |\t)?(@|async def |def |class )", line) and not lines[n - 2].lstrip().startswith("@"):
                out.append((start, n - 1))
                start = n
    else:
        base, depth, parens = (1 if ext in CLASS_LANGS else 0), 0, 0
        for n, line in enumerate(_strip(text).split("\n")[:len(lines)], 1):
            if base == 0 and line.startswith("}"):  # #if/#else branches can unbalance the count: a closing brace in column 0 resets it
                depth, parens = 1, 0
            depth = max(0, depth + line.count("{") - line.count("}"))
            parens = max(0, parens + line.count("(") - line.count(")"))
            tail = line.rstrip()
            if depth <= base and parens == 0 and tail.endswith(("}", ";", "};")):
                out.append((start, n))
                start = n + 1
    if start <= len(lines):
        out.append((start, len(lines)))
    return out


def _defines(code: str, ext: str) -> set[str]:
    names = set(re.findall(r"^\s*#\s*define\s+(\w+)", code, re.M))
    names |= set(re.findall(r"\b(?:struct|class|enum|interface|union|object|trait|record)\s+([A-Za-z_]\w+)\s*(?:[:<({]|extends|implements|$)", code, re.M))
    for body in re.findall(r"\benum\b(?:\s*__attribute__\s*\(\(\w+\)\))?[^{};()]*\{([^{}]*)", code):
        names |= set(re.findall(r"(?:^|,)\s*([A-Za-z_]\w*)", re.sub(r"^\s*#.*$", "", body, flags=re.M)))
    if ext in INDENT_LANGS:
        return names | set(re.findall(r"^\s*(?:async )?def (?:self\.)?(\w+)", code, re.M)) | set(re.findall(r"^class (\w+)", code, re.M))
    names |= {m for m in re.findall(r"^[^\n=;(){}#]*?\b([A-Za-z_]\w+)\s*\([^;{}]*\)\s*(?:const|throws [\w., ]+|:\s*[\w<>?\[\]., ]+|->[^{]+)?\s*(?:\{|=[^=])", code, re.M)
              if m not in KEYWORDS}
    names |= set(re.findall(r"^(?:static |const |extern |EWRAM_DATA |IWRAM_DATA )*[A-Za-z_][\w \*]*?\b([A-Za-z_]\w+)(?:\[[^\]\n]*\])*\s*=", code, re.M))
    names |= {a or b for a, b in re.findall(r"^\s*typedef\b[^;{]*?\b(\w+)\s*;|^\}\s*(\w+)\s*;", code, re.M)}
    return names - KEYWORDS


INIT = re.compile(r"^\s*(?:\.\w+|\[[^\]\n]+\])\s*=|=\s*\{", re.M)
BODY = re.compile(r"\)\s*(?:const|throws [\w., ]+|:\s*[\w<>?]+)?\s*\{")
LITERAL = re.compile(r"(?<=[=,({&])(\s*)\((?:const\s+)?(?:struct\s+|union\s+)?\w+[\s*]*(?:\[[^\]\n]*\]\s*)?\)\s*\{")  # a list of values such as (const u16[]){1, 2}, not the start of a function
FUNCTION = re.compile(r"^[A-Za-z_][^\n;{}=#]*\([^;{}=]*\)\s*\{", re.M)
DECL = re.compile(r"\b(?:struct|enum|union|typedef|interface|import|package)\b|#\s*define\b")


def _kind(code: str, names: set[str], ext: str) -> str:
    if ext in (".c", ".h") and FUNCTION.search(re.sub(r"^[ \t]*#(?:\\\n|[^\n])*", "", code, flags=re.M)):
        ext = ".py"  # real functions: they must be ported, however many tables stand beside them
    if ext not in INDENT_LANGS:
        code = LITERAL.sub(r"\1{", code)
        bodies, filled = len(BODY.findall(code)), len(INIT.findall(code))
        if filled > 20 * bodies:  # tables, wherever they live: big games keep them in headers
            return "data" if bodies or filled >= 3 or filled >= len(DECL.findall(code)) else "types"
        if not bodies:
            return "types" if ext in (".h", ".hpp", ".hh") or DECL.search(code) else "data"
    hits = len(PLATFORM.findall(code))
    return "platform" if hits >= 3 and hits * 400 > len(code) else "logic"


def _files(root: Path):
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP and not d.startswith("."))
        for name in sorted(names):
            p = Path(folder, name)
            if p.suffix.lower() in BRACE_LANGS | INDENT_LANGS and ".min." not in name:
                yield p


def _order(cards: list[dict]) -> list[str]:
    """Dependencies first. Cards that need each other end up side by side (Tarjan, without recursion)."""
    deps = {c["id"]: c["needs"] for c in cards}
    index, low, on, stack, out = {}, {}, set(), [], []
    group = {}
    for root in deps:
        if root in index:
            continue
        todo = [(root, iter(deps[root]))]
        index[root] = low[root] = len(index)
        stack.append(root)
        on.add(root)
        while todo:
            node, it = todo[-1]
            for nxt in it:
                if nxt not in index:
                    index[nxt] = low[nxt] = len(index)
                    stack.append(nxt)
                    on.add(nxt)
                    todo.append((nxt, iter(deps[nxt])))
                    break
                if nxt in on:
                    low[node] = min(low[node], index[nxt])
            else:
                todo.pop()
                if todo:
                    low[todo[-1][0]] = min(low[todo[-1][0]], low[node])
                if low[node] == index[node]:
                    members = []
                    while True:
                        x = stack.pop()
                        on.discard(x)
                        members.append(x)
                        if x == node:
                            break
                    for x in reversed(members):
                        group[x] = node
                        out.append(x)
    for c in cards:
        c["group"] = group[c["id"]]
    return out


def _card(cid: str, rel: str, lines: list[str], a: int, b: int, limit: int, recovered: bool) -> tuple[dict, str]:
    ext, body = Path(rel).suffix.lower(), "\n".join(lines[a - 1:b])
    code = _strip(body) if ext in BRACE_LANGS else body
    names, raw = _defines(code, ext), len(body.encode())
    parts, start, used = [], a, 0  # one function bigger than the budget: read it in windows
    for n in range(a, b + 1):
        w = len(lines[n - 1].encode()) + 1
        if used and used + w > limit:
            parts.append([start, n - 1])
            start, used = n, 0
        used += w
    parts.append([start, b])
    return {"id": cid, "file": rel, "lines": [a, b], "read": parts, "tokens": round(raw / BYTES_PER_TOKEN), "kind": _kind(code, names, ext), "defines": sorted(names), "needs": [],
            "language": RUST_ANYTHING.get(ext), "recovered": recovered, "sha256": hashlib.sha256(body.encode()).hexdigest()}, code


def _cut(data: dict, c: dict, apart: set[str]) -> dict[str, bool]:
    """Turn one card into several, so that these functions stand on their own. Returns the new cards in order, True for those with the functions in `apart`.
    Empty when there is nothing else in the card."""
    root, (first, last) = Path(data["root"]), c["lines"]
    lines = (root / c["file"]).read_text("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n").split("\n")
    ext, runs = Path(c["file"]).suffix.lower(), []  # [first line, last line, set apart?]
    for a, b in segments("\n".join(lines), ext):
        if b < first or a > last:
            continue
        code = _strip("\n".join(lines[a - 1:b]))
        has = _defines(code, ext) if FUNCTION.search(re.sub(r"^[ \t]*#(?:\\\n|[^\n])*", "", code, flags=re.M)) else None
        away = bool(has & apart) if has else None  # variables and types go with the function before them
        if runs and (away is None or runs[-1][2] in (None, away)):
            runs[-1][1:] = [b, runs[-1][2] if away is None else away]
        else:
            runs.append([a, b, away])
    if {x[2] for x in runs} != {True, False} or runs[0][0] != first or runs[-1][1] != last or len(runs) > 26:
        return {}
    made, words = {}, {}
    for (a, b, away), letter in zip(runs, "abcdefghijklmnopqrstuvwxyz"):
        cid = c["id"] + letter
        made[cid], code = _card(cid, c["file"], lines, a, b, int(data.get("budget", BUDGET) * BYTES_PER_TOKEN), c.get("recovered", False))
        words[cid] = set(WORD.findall(code))
        made[cid] |= {"kind": c["kind"], "group": c["group"], **({"part": c["part"]} if "part" in c else {})}
    who = {n: k for k, v in made.items() for n in v["defines"]}
    for k, v in made.items():
        v["needs"] = sorted({*c["needs"], *(who[n] for n in words[k] if n in who)} - {k})
        if "missing" in c:
            v["missing"] = [n for n in c["missing"] if n in words[k]]
    for x in data["cards"]:
        if c["id"] in x["needs"]:
            text = _strip("\n".join((root / x["file"]).read_text("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n").split("\n")[x["lines"][0] - 1:x["lines"][1]]))
            x["needs"] = sorted({*x["needs"], *(who[n] for n in set(WORD.findall(text)) if n in who)} - {c["id"]})
    at = data["cards"].index(c)
    data["cards"][at:at + 1] = made.values()
    return {cid: bool(run[2]) for cid, run in zip(made, runs)}


def make_cards(root: Path, budget: int = BUDGET, recovered: bool = False) -> list[dict]:
    files = list(_files(root))
    if sum(p.suffix.lower() == ".c" for p in files) > 3 and (helpers := [p for p in files if p.suffix.lower() in INDENT_LANGS]):  # they build or maintain the program and never run inside it
        files = [p for p in files if p not in helpers]
        print(f"{len(helpers)} helper scripts of the build ({', '.join(sorted({p.relative_to(root).parts[0] for p in helpers}))}) get no cards: the program does not contain them.")
    cards, tokens, owner = [], {}, collections.defaultdict(list)
    limit = int(budget * BYTES_PER_TOKEN)
    for path in files:
        text = path.read_text("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")
        ext, rel = path.suffix.lower(), path.relative_to(root).as_posix()
        lines = text.split("\n")
        chunks, first, last, size = [], None, None, 0
        for a, b in segments(text, ext):
            n = sum(len(x.encode()) + 1 for x in lines[a - 1:b])
            if first is not None and size + n > limit:
                chunks.append((first, last))
                first, size = None, 0
            first, last, size = a if first is None else first, b, size + n
        if first is not None:
            chunks.append((first, last))
        stem = re.sub(r"[^A-Za-z0-9]+", "-", rel.rsplit(".", 1)[0]).strip("-") + "-" + ext[1:]
        for i, (a, b) in enumerate(chunks, 1):
            body = "\n".join(lines[a - 1:b])
            if not body.strip():
                continue
            cid = f"{stem}-{i:03}"
            card, code = _card(cid, rel, lines, a, b, limit, recovered)
            names = card["defines"]
            cards.append(card)
            tokens[cid] = set(WORD.findall(code))
            for name in names:
                owner[name].append(cid)
    file_of = {c["id"]: c["file"] for c in cards}
    kind_of = {c["id"]: c["kind"] for c in cards}
    for c in cards:
        needs = set()
        for name in tokens[c["id"]] - set(c["defines"]):
            who = owner.get(name, ())
            same = [x for x in who if file_of[x] == c["file"]]
            needs.update(same or (who if len(who) == 1 else ()))  # a name defined in many places tells us nothing
        if c["kind"] == "types":  # a declaration only needs other declarations, never the code behind them
            needs = {n for n in needs if kind_of[n] == "types"}
        c["needs"] = sorted(needs - {c["id"]})
        if not recovered and c["kind"] != "data" and Path(c["file"]).suffix.lower() in (".c", ".h", ".cpp", ".cc", ".cxx", ".hpp", ".hh"):
            c["missing"] = sorted(n for n in tokens[c["id"]] if n not in owner and not STANDARD.fullmatch(n) and re.fullmatch(r"[A-Z][A-Z0-9]*_[A-Z0-9_]+", n))
    rank = {cid: n for n, cid in enumerate(_order(cards))}
    cards.sort(key=lambda c: rank[c["id"]])
    return cards


def _processors_ready(ghidra: Path) -> None:
    """Unpacking Ghidra can date a processor's finished file a second before its source. Ghidra then rebuilds it, and fails
    because the file is read-only. Correct the date, but not when the source was really changed later."""
    for folder in ghidra.glob("Ghidra/Processors/*/data/languages"):
        newest = max((f.stat().st_mtime for f in folder.iterdir() if f.suffix in (".slaspec", ".sinc")), default=0)
        for sla in folder.glob("*.sla"):
            if 0 <= newest - sla.stat().st_mtime < 600:
                os.utime(sla, (newest + 1, newest + 1))


def _named(line: str, known: dict[int, str]) -> str:
    """A line of the plan for Ghidra, with the function's name when a related ROM has told it. Parts that share their addresses stay as they are."""
    what, *rest = line.split("\t")
    if what == "code" and rest[0] == "-" and rest[3] == "-":
        rest[3] = known.get(int(rest[1], 16), "-")
    return "\t".join([what, *rest])


def decompile(binary: Path, out: Path, minutes: int = 60) -> Path:
    """Recover pseudo-C from a readable binary with the installed Ghidra. Encrypted input is refused."""
    from pipeline import relatives, rom_data, roms
    from pipeline.intake import detect_platform, encrypted_program
    if reason := encrypted_program(binary):
        raise ValueError("There is nothing to split: " + reason)
    ghidra = common.TOOLS / "ghidra/support/analyzeHeadless.bat"
    if not ghidra.is_file():
        raise ValueError(f"Ghidra was not found in {common.TOOLS}.")
    _processors_ready(ghidra.parents[1])
    out.mkdir(parents=True, exist_ok=True)
    target, original = out / "recovered.c", binary
    with tempfile.TemporaryDirectory(prefix="rom2rust-ghidra-") as tmp:
        if binary.suffix.lower() in (".dol", ".rel", ".rso"):  # this loader opens a window asking for a symbol map unless it finds one
            binary = Path(shutil.copy(binary, Path(tmp, binary.name)))
            binary.with_suffix(".map").touch()
        platform = detect_platform(binary)[0]
        before, after, notes = [], ["-postScript", "AnalyzePs3Binary.java"] if platform == "ps3" else [], []
        if rom := roms.prepare(binary, platform, rom_data.memory(binary, out) if platform == "gba" else ""):
            known = relatives.names(binary) if platform in ("gba", "nds") else {}
            rom.plan = [_named(line, known) for line in rom.plan]
            binary, before, after = roms.ghidra_arguments(rom, binary.stem, Path(tmp))
            notes = rom.notes + ([f"{len(known)} functions have their names from the symbols of this ROM, or of a related one. `rom2rust identify` found them."] if known else [])
        cmd = [str(ghidra), tmp, "split", "-import", str(binary), "-scriptPath", str(BASE / "ghidra_scripts"), *before, *after,
               "-postScript", "ExportPseudoC.java", str(target), *(["rom"] if rom else []), "-deleteProject", "-analysisTimeoutPerFile", str(minutes * 60)]
        done = leash.output(cmd, timeout=minutes * 90)
    if not target.is_file() or "EXPORTED" not in done.stdout:
        if "OutOfMemoryError" in done.stdout:
            raise RuntimeError("Ghidra ran out of memory. Set GHIDRA_HEADLESS_MAXMEM to more than its usual 2G, for example 6G, and try again.")
        lines = [x[:300] for x in done.stdout.splitlines() if re.search(r"ERROR|Exception|No load spec|Unsupported", x)]
        raise RuntimeError("Ghidra could not recover this file: " + ("\n".join(lines[:5]) or done.stdout[-900:]))
    if rom:
        text = target.read_text("utf-8")
        good, junk = (int(re.search(rf"(\d+) {w}", done.stdout)[1]) for w in ("functions, ", "not code"))
        if junk:
            notes.append(f"{junk} places looked like functions but run into data. They are only named below, marked NOT CODE.")
        if junk > good:
            notes.append("Most of this program could not be read. It is probably packed, or unpacks itself when it starts: use an unpacked version.")
        target.write_text("".join(f"// {n}\n" for n in notes) + "\n" + text, "utf-8")
        print("\n".join(notes))
        if platform == "gba" and (out / "pcode.tsv").is_file():
            rom_data.scan(out, original)
    return out


def split(source: Path, dest: Path | None = None, budget: int = BUDGET) -> Path:
    source = source.resolve(strict=True)
    dest = dest or BASE / "output/work" / (re.sub(r"[^\w.-]+", "-", source.name)[:40] + "-" + hashlib.sha256(str(source).lower().encode()).hexdigest()[:8])
    dest = dest.resolve()
    if source.is_dir() and dest.resolve().is_relative_to(source):
        raise ValueError("Choose a work folder outside the original source.")
    (dest / DATA).mkdir(parents=True, exist_ok=True)
    recovered = source.is_file()
    root = decompile(source, dest / "recovered") if recovered else source
    cards = make_cards(root, budget, recovered)
    if recovered:
        rom_data.parts(root, source, cards)
    if not cards:
        raise ValueError("No source files in a known language were found there.")
    old = _load(dest)[1] if (dest / DATA / "status.json").is_file() else {}
    was = {c["sha256"] + c["file"]: c["id"] for c in _load(dest)[0]["cards"]} if (dest / DATA / "cards.json").is_file() else {}
    status = {c["id"]: old[was[k]] for c in cards if (k := c["sha256"] + c["file"]) in was and was[k] in old}
    was_data = _load(dest)[0] if (dest / DATA / "cards.json").is_file() else {}
    flags, prepare = was_data.get("flags", []), was_data.get("prepare")
    _write_whole(dest / DATA / "cards.json", json.dumps({"root": str(root), "source": str(source), "budget": budget, "flags": flags, **({"prepare": prepare} if prepare else {}), "cards": cards}, indent=1))
    (dest / "START-HERE.md").write_text(f"Run this to see the next card, and again after each one:\n\nrom2rust work \"{dest}\"\n\n"
        "Do not port from memory or read the whole source. A card counts only when its `done` command prints Done.\n", "utf-8")
    _save(dest, status)
    print(progress(dest))
    print("Work folder:", dest)
    print("Progress map for the user (updates itself):", dest / "PROGRESS.html")
    return dest


def _load(dest: Path) -> tuple[dict, dict]:
    if not (dest / DATA / "cards.json").is_file():
        raise ValueError(f"No cards in {dest}. Run: rom2rust split PATH")
    st = dest / DATA / "status.json"
    status = json.loads(st.read_text("utf-8")) if st.is_file() else {}
    for v in status.values():  # done means: everything in the card gave the same results as the original
        if v.get("state") == "done" and not v.get("proven"):
            v["state"] = "partial"
    return json.loads((dest / DATA / "cards.json").read_text("utf-8")), status


def _write_whole(file: Path, text: str) -> None:
    """Others read these files during a run: they must find the old one or the new one, never half of it."""
    tmp = file.with_name(file.name + ".tmp")
    tmp.write_text(text, "utf-8")
    os.replace(tmp, file)


def _save(dest: Path, status: dict) -> None:
    _write_whole(dest / DATA / "status.json", json.dumps(status, indent=1))
    try:
        draw_map(dest)  # from the first `split` on, so every project starts with its map
    except OSError:  # open in another program: the next change writes it again
        pass


def _log(dest: Path) -> list[dict]:
    file = dest / DATA / "log.jsonl"
    return [json.loads(x) for x in file.read_text("utf-8").splitlines() if x.strip()] if file.is_file() else []


def _note(dest: Path, cid: str, entry: dict, before: dict) -> bool:
    """Write down what really happened to a card. The map and `report` read this. Returns True when the card was done already."""
    again = before.get("state") == entry["state"] == "done"
    line = {"at": datetime.datetime.now().astimezone().isoformat(timespec="seconds"), "id": cid, "state": entry["state"], "again": again,
            "why": entry.get("reason") or entry.get("part", "")}
    with (dest / DATA / "log.jsonl").open("a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(line) + "\n")
    return again


def aside(dest: Path) -> str:
    """Why cards are not finished, the same reasons together: one repair of the pipeline often helps many cards."""
    data, status = _load(dest)
    why: dict[str, list[str]] = collections.defaultdict(list)
    for cid, v in status.items():
        if v.get("state") not in ("blocked", "partial"):
            continue
        drafts, state, found = dest / DATA / "compare" / cid / "drafts.json", dest / DATA / "run" / (cid + ".json"), False
        for name, said in (json.loads(drafts.read_text("utf-8"))["why"] if drafts.is_file() else {}).items():
            why["not written: " + said].append(f"{cid} {name}")
            found = True
        for name, said in (json.loads(state.read_text("utf-8")).get("wrong", {}) if state.is_file() else {}).items():
            line = next((x.strip() for x in said.split("\n") if re.match(r"\s*(error|Calls to|Global |Return value|The port |The original |The memory|attempt)", x)), said.strip().split("\n")[0])
            why["wrong: " + re.sub(r"0x[0-9a-f]+|\b\d+\b", "N", line)[:140]].append(f"{cid} {name}")
            found = True
        if not found:
            why[v.get("reason", v["state"])[:200]].append(cid)
    rows = sorted(why.items(), key=lambda x: -len(x[1]))
    return "\n".join(f"{len(who):4}  {reason}\n      " + ", ".join(who[:4]) + (" ..." if len(who) > 4 else "") for reason, who in rows) or "No card is set aside."


def _lines(c: dict, text: str) -> str:
    return hashlib.sha256("\n".join(text.split("\n")[c["lines"][0] - 1:c["lines"][1]]).encode()).hexdigest()


def _prepared(data: dict, clang: Path) -> dict[str, str]:
    """A fingerprint of what each card's lines are after the program's own prepare script."""
    from pipeline import compare as kit
    root, files, out = Path(data["root"]), collections.defaultdict(list), {}
    for c in data["cards"]:
        if c["language"] == "c" and c["kind"] != "data" and c["file"].endswith(".c") and not c["recovered"]:
            files[c["file"]].append(c)

    def one(file: str, work: Path) -> dict[str, str]:
        base = [clang, *kit.TARGET, "-w", "-iquote", (root / file).parent, *_flags(root, data.get("flags", [])), "-isystem", kit.BASE / "compat", f"-fmacro-prefix-map={root.as_posix()}/="]
        out = work / (_test_name(files[file][0]["id"]) + ".i")
        try:
            kit.ready(base, root / file, out, root, data["prepare"])
            text = out.read_text("utf-8")
        except (RuntimeError, subprocess.TimeoutExpired):
            return {}
        finally:
            for old in work.glob(out.stem + ".*"):
                old.unlink(missing_ok=True)
        rows, own, at = collections.defaultdict(str), False, 0
        for line in text.split("\n"):
            if m := re.match(r'# (\d+) "([^"]*)"', line):
                at, own = int(m[1]), m[2].replace("\\\\", "/").replace("\\", "/").endswith(file)
                continue
            if own and line.strip():
                rows[at] += " " + " ".join(line.split())
            at += 1
        return {c["id"]: hashlib.sha256("\n".join(rows[n] for n in range(c["lines"][0], c["lines"][1] + 1) if n in rows).encode()).hexdigest() for c in files[file]}

    with tempfile.TemporaryDirectory(prefix="rom2rust-prepared-") as t, ThreadPoolExecutor(max(2, (os.cpu_count() or 4) // 3)) as pool:
        for x in pool.map(lambda f: one(f, Path(t)), files):
            out |= x
        for f in files:  # a busy PC can make one too slow
            if files[f][0]["id"] not in out:
                out |= one(f, Path(t))
    return out


def new_rules(dest: Path) -> str:
    """After a change in the prepare script: the cards that it now reads differently are open again. One card may write what another reads, so both must follow
    the same rules. The script works on a copy while a card is compared, so the original's own lines do not show this."""
    from pipeline import common
    data, status = _load(dest)
    if not data.get("prepare") or not Path(data["prepare"]).is_file():
        return ""
    file, script = dest / DATA / "prepared.json", hashlib.sha256(Path(data["prepare"]).read_bytes()).hexdigest()
    was = json.loads(file.read_text("utf-8")) if file.is_file() else {}
    if was.get("script") == script:
        return ""
    now = _prepared(data, common.clang())
    missed = sorted({c["file"] for c in data["cards"] if c["id"] in was.get("cards", {}) and c["id"] not in now})
    again = [k for k, v in now.items() if k in was.get("cards", {}) and was["cards"][k] != v and status.pop(k, None)]
    if again:
        _save(dest, status)
    file.write_text(json.dumps({"script": "" if missed else script, "cards": was.get("cards", {}) | now}), "utf-8")
    return "\n".join([f"The prepare script reads {len(again)} finished cards differently now. They are open again: {', '.join(again)}"] * bool(again)
                     + [f"The prepare script no longer works for {', '.join(missed)}. Their cards stay as they are."] * bool(missed))


def changed(dest: Path) -> str:
    """After a repair inside the copy of the original, on the same lines: the cards with those lines are open again. The other cards stay as they are."""
    data, status = _load(dest)
    files: dict[str, list[dict]] = collections.defaultdict(list)
    for c in data["cards"]:
        files[c["file"]].append(c)
    again, moved = [], []
    for file, cards in files.items():
        src = Path(data["root"]) / file
        if not src.is_file():
            continue
        text = src.read_text("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")
        new = [(c, now) for c in cards if (now := _lines(c, text)) != c["sha256"]]
        if new and max(c["lines"][1] for c in cards) != len(text.split("\n")) - text.endswith("\n"):
            moved.append(file)
            continue
        for c, now in new:
            c["sha256"] = now
            status.pop(c["id"], None)
            again.append(c["id"])
    if again:
        _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
        _save(dest, status)
    return (f"{len(again)} cards are open again: {', '.join(again)}" if again else "No card's original changed.") + "".join(f"\nLeft alone, it has more or fewer lines than before: {x}. That needs a new `rom2rust split`." for x in moved)


def report(dest: Path) -> str:
    """What happened in the last stretch of work (no pause of two hours in it), from the log and not from anyone's memory."""
    data, status = _load(dest)
    tables = {c["id"] for c in data["cards"] if c["kind"] == "data"}  # the pipeline does those by itself
    log, part = [x for x in _log(dest) if x["id"] not in tables], []
    for x in reversed(log):
        if part and datetime.datetime.fromisoformat(part[-1]["at"]) - datetime.datetime.fromisoformat(x["at"]) > datetime.timedelta(hours=2):
            break
        part.append(x)
    last = {x["id"]: x for x in part[::-1]}
    fresh = [i for i in last if status.get(i, {}).get("state") == "done" and any(x["id"] == i and x["state"] == "done" and not x["again"] for x in part)]
    stuck = [i for i in last if status.get(i, {}).get("state") == "blocked"]
    half = [i for i in last if status.get(i, {}).get("state") == "partial"]
    old = [i for i in last if i not in fresh and i not in stuck and i not in half]
    says = lambda i: f"  {i}" + (f": {last[i]['why']}" if last[i]["why"] else "")
    few = lambda ids: [*map(says, ids[:15]), *([f"  and {len(ids) - 15} more"] if len(ids) > 15 else [])]
    since = f" since {part[-1]['at'][:16].replace('T', ' ')}" if part else ""
    return "\n".join([f"REPORT{since}", f"New cards done: {len(fresh)}", *few(fresh), f"Blocked: {len(stuck)}", *few(stuck), *([f"Not done, because not everything was compared with the original: {len(half)}", *few(half)] if half else []),
                      *([f"Checked again, already done before: {len(old)}", *few(old)] if old else []), "", progress(dest)])


def _area(c: dict) -> str:
    """The part of the program a card belongs to, for the map."""
    p = c["file"].replace("\\", "/").split("/")
    if "part" in c:  # a ROM has no file names, so rom_data.py worked it out
        return c["part"]
    if c["kind"] == "platform":
        return "Screen, sound and input"
    if c["kind"] == "data":
        name = p[2] if len(p) > 3 and p[1] == "data" else p[1] if len(p) > 2 else p[0]
        return name.replace("_", " ").capitalize() if len(p) > 2 and name != "data" else f"Tables in {'/'.join(p[:-1]) or 'the main folder'}"
    if c["file"].endswith(".h"):
        return "Header code"
    if len(p) > 2 or not c["file"].endswith(".c"):
        return p[0].replace("_", " ").capitalize()
    return re.split(r"[_\d.]", p[-1])[0].capitalize() or p[0]


def _categories(cards: list[dict]) -> dict[str, str]:
    """The category of each card as the map shows it: very small parts of the program are together in one."""
    areas, side = {c["id"]: _area(c) for c in cards}, lambda c: "data" if c["kind"] == "data" else "code"
    size = collections.Counter((side(c), areas[c["id"]]) for c in cards)
    small = max(1, len(cards) // 240) if len(cards) > 12 else 0
    return {c["id"]: areas[c["id"]] if size[side(c), areas[c["id"]]] > small else "Other " + side(c) for c in cards}


def _on_the_map(data: dict, status: dict) -> list[dict]:
    made = _made_types(data)
    return [c for c in data["cards"] if c["id"] not in made and status.get(c["id"], {}).get("state") != "unused"]


class Now:
    """What a run is doing at this moment, for the map: which cards, which step, and how much of it is behind them. A small file of its own, because it changes often."""
    STEPS = {"Writing the comparisons": (0, 40), "Building": (40, 60), "Comparing every function": (60, 95), "Finishing": (95, 100)}  # about how the time is spent, in percent
    file: Path | None = None
    cards: list[str] = []
    told = 0.0

    @classmethod
    def begin(cls, dest: Path, cards: list[str]) -> None:
        cls.file, cls.cards = dest / DATA / "now.js", cards
        cls.at("Writing the comparisons")

    @classmethod
    def at(cls, step: str, part: float = 0) -> None:
        if not cls.file or threading.current_thread() is not threading.main_thread() or part and time.time() - cls.told < 1:  # what goes on next to it is for later cards
            return
        cls.told, (a, b) = time.time(), cls.STEPS[step]
        cls._write({"cards": cls.cards, "step": step, "percent": round(a + (b - a) * min(part, 1))})

    @classmethod
    def end(cls) -> None:
        if cls.file:
            cls._write({"cards": [], "step": "", "percent": 0})
        cls.file = None

    @classmethod
    def _write(cls, what: dict) -> None:
        try:
            tmp = cls.file.with_name("now.js.tmp")
            tmp.write_text("now(" + json.dumps({"at": datetime.datetime.now().astimezone().isoformat()} | what).replace("</", "<\\/") + ")\n", "utf-8")
            os.replace(tmp, cls.file)
        except OSError:  # the page is reading it just now: the next step is told again
            pass


def _title(data: dict) -> str:
    """What is being ported: the folder with the source, or the program's own file when its code was recovered from that."""
    root, source = Path(data["root"]), Path(data.get("source") or data["root"])
    if source != root and source.suffix:
        return source.stem
    return root.parent.name if root.name.lower() in ("source", "src") else root.name


def draw_map(dest: Path) -> Path:
    """PROGRESS.html: one square per card, grouped by part of the program, and the feature map. The page reloads the data by itself."""
    data, status = _load(dest)
    cards = _on_the_map(data, status)
    areas = _categories(cards)
    state = {k: {"s": {"partial": "part"}.get(v["state"], v["state"]), "why": v.get("reason") or v.get("part", "")}
             for k, v in status.items() if v.get("state") in ("done", "blocked", "partial")}
    following = pick(data, status)
    out = {"at": datetime.datetime.now().astimezone().isoformat(), "name": _title(data),
           "next": following and following["id"], "status": state, "log": _log(dest)[-12:][::-1],
           "cards": [[c["id"], c["file"], c["kind"], areas[c["id"]], c["tokens"]] for c in cards], "features": features.of_project(dest, cards)}
    tmp = dest / DATA / "progress.js.tmp"
    tmp.write_text("show(" + json.dumps(out, separators=(",", ":")).replace("</", "<\\/") + ")\n", "utf-8")
    os.replace(tmp, dest / DATA / "progress.js")
    page, own = dest / "PROGRESS.html", Path(__file__).with_name("progress.html").read_bytes().replace(b"<!--FEATURES-->", features.page()).replace(b"<!--FLAME-->", flame.page())
    if not page.is_file() or page.read_bytes() != own:
        page.write_bytes(own)
    return page


def progress(dest: Path) -> str:
    data, status = _load(dest)
    rows, made = [], _made_types(data)
    if made:
        rows.append(f"types     nothing to do: the pipeline writes them ({len(made)} header cards skipped)")
    for kind in ("types", "logic", "platform", "data"):
        cs = [c for c in data["cards"] if c["kind"] == kind and c["id"] not in made and status.get(c["id"], {}).get("state") != "unused"]
        out = sum(c["kind"] == kind and status.get(c["id"], {}).get("state") == "unused" for c in data["cards"])
        if cs:
            done = sum(status.get(c["id"], {}).get("state") == "done" for c in cs)
            blocked = sum(status.get(c["id"], {}).get("state") == "blocked" for c in cs)
            part = sum(status.get(c["id"], {}).get("state") == "partial" for c in cs)
            rows.append(f"{kind:<9} {done}/{len(cs)} done (matches the original)" + (f", {part} not fully compared, so not done" if part else "") + (f", {blocked} blocked" if blocked else "") + (f", {out} more are not in this version of the program" if out else "") + f", about {sum(c['tokens'] for c in cs):,} tokens of source")
    return "\n".join(rows)


def _made_types(data: dict) -> set[str]:
    """Header cards nobody has to do: for C code `original` writes the types, constants and calls each card needs."""
    if not _c_program(data):
        return set()
    return {c["id"] for c in data["cards"] if c["kind"] == "types" and c["file"].endswith((".h", ".c", ".inc"))}


def _later(c: dict) -> bool:
    """In a C project, build scripts, assembly and helper programs come after the program's own code."""
    return not c["file"].endswith(".c") or c["file"].replace("\\", "/").split("/")[0].lower() in ("tools", "tool", "test", "tests", "experimental", "scripts")


BETTER = "needs a better pipeline"
ASIDE = "blocked"  # --group blocked: only what was set aside before and may work now
STUCK = "the local models could not finish it"
WAITING = "the first model did not manage it, the second will try"
REST = "the pipeline wrote what it could, the rest is for a model"


def pick(data: dict, status: dict, group: str = "") -> dict | None:
    """The next card whose needs are met. Data and platform code never hold up logic. With a group, only code cards of that group on the map, or with "blocked" those that were set aside before."""
    kinds = {c["id"]: c for c in data["cards"]}
    made = _made_types(data)
    from pipeline.compare import ASK, KIT
    settled = {k for k, v in status.items() if v.get("state") in ("done", "blocked", "partial", "unused") and not (v.get("reason", "").startswith(BETTER) and (v.get("kit", 0) < KIT or k in kinds and rom_calls.from_rom(data, kinds[k]) and v.get("recorder", 0) < rom_calls.RECORDER) or v.get("reason", "").startswith((STUCK, WAITING, REST)) and v.get("ask", 0) < ASK)} | made  # a newer pipeline may manage it
    for wanted in (("types", "logic"), ("platform",), ("data",)):
        open_cards = [c for c in data["cards"] if c["kind"] in wanted and c["id"] not in settled and (not group or c["kind"] != "data" and (status.get(c["id"], {}).get("state") == "blocked" if group.lower() == ASIDE else _area(c).lower() == group.lower()))]
        if made:
            open_cards.sort(key=_later)
            again = [c for c in open_cards if status.get(c["id"], {}).get("state") == "blocked"]
            if again:  # set aside before, and the pipeline has learned something since: now, not after hundreds of others
                open_cards = again
            elif open_cards and wanted != ("data",):  # the smallest category first, all of it before the next one. A card that was cut into pieces counts once, so the order stays the same
                own = lambda c: not _later(c | {"file": re.sub(r"\.h$", ".c", c["file"])})  # code in headers is the program's own too
                shown = _on_the_map(data, status)
                areas = _categories(shown)
                size = collections.Counter(areas[k] for k in {re.sub(r"(-\d+)[a-z]+$", r"\1", c["id"]): c["id"] for c in shown}.values())
                now = min((areas[c["id"]] for c in open_cards if own(c)), key=lambda a: (size[a], a), default="")
                open_cards = [c for c in open_cards if areas[c["id"]] == now and own(c)] or open_cards
        def waiting(c):
            return [n for n in c["needs"] if n not in settled and kinds[n]["kind"] in ("types", "logic")]
        for c in open_cards:
            if all(kinds[n]["group"] == c["group"] for n in waiting(c)):
                circle = [x for x in open_cards if x["group"] == c["group"]]  # code that calls itself in a ring: start where least is missing
                return min(circle, key=lambda x: len(waiting(x)))
        if open_cards:
            return open_cards[0]
    return None


HOW = {
    "types": "Write the matching Rust types and constants. Keep names, sizes, order and number widths.",
    "logic": "Port this logic with the same results, including overflow and error cases. Add tests with known inputs and outputs.",
    "platform": "This code talks to the screen, sound or input. Do not translate it line by line: write down what it must do, then build that in the Android layer. Take the picture's width from the screen, never as a fixed number: it gets wider later.",
    "data": "This is a data table. Do not retype it: write a small converter script that reads the original file, and test a few entries.",
}


def show(dest: Path, cid: str | None = None) -> str:
    data, status = _load(dest)
    by = {c["id"]: c for c in data["cards"]}
    if cid and cid not in by:
        raise ValueError("No card called " + cid)
    c = by[cid] if cid else pick(data, status)
    if not c:
        return progress(dest) + "\nEvery card is done or blocked. Run the whole-program checks next." \
            + f"\nThen make it fill the screen: rom2rust widescreen RUST_PROJECT \"{dest}\" PLATFORM"
    src = Path(data["root"], c["file"])
    if _carried(data, c):
        return f"{c['id']} is a data card. Nothing to write: the pipeline carries all tables over and proves every byte. Run this once: rom2rust work \"{dest}\" data RUST_PROJECT"
    if c["id"] in _made_types(data):
        return f"{c['id']} is a header card. Nothing to do: `rom2rust original` writes the types and constants that each logic card needs. Do not block it. Go on with the next logic card."
    made = data.get("generated", {}).get(c["id"])
    if c["kind"] in ("logic", "platform") and _from_c(data, c) and data.get("generated") and (made or c["id"] not in data.get("why_manual", {})):  # the stub says all the rest
        project = Path((made or list(data["generated"].values())[-1])["project"])
        port = project / "src" / ("port_" + re.sub(r"\W", "_", c["id"]) + ".rs")
        return "\n".join([f"CARD {c['id']}  ({c['kind']}, about {c['tokens']:,} tokens of C, {len(c['defines'])} names)"] + ([] if made else [f'1. Run: rom2rust original "{dest}" {c["id"]} "{project}"']) + [
            f"{2 - bool(made)}. Read all of {port}\n   " + (f"It has the decompiled C above every function, and the functions to call. The guide, with examples: {project / 'src' / 'GUIDE.md'}" if c["recovered"] else
                "It has the original C above every function, the constants, the macros, the globals and the functions to call. Do not search the C source."),
            f"{3 - bool(made)}. Translate the C above each function into it, one small edit for each todo! line. Do not write or edit tests or other files.",
            f'{4 - bool(made)}. Run: rom2rust work "{dest}" done {c["id"]}\n   It names every function that differs. Correct them and run it again. Only "Done: {c["id"]}" means finished.',
            f'Cannot be done: rom2rust work "{dest}" block {c["id"]} REASON'])
    out = [f"CARD {c['id']}  ({c['kind']}, about {c['tokens']:,} tokens)", HOW[c["kind"]], f"Read only: {src}"]
    windows = c["read"][:1] if c["kind"] == "data" else c["read"]  # one look at a table is enough to write its converter
    for a, b in windows:
        out.append(f"  offset {a}, limit {b - a + 1}")
    if not src.is_file() or hashlib.sha256("\n".join(src.read_text("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n").split("\n")[c["lines"][0] - 1:c["lines"][1]]).encode()).hexdigest() != c["sha256"]:
        out.append("STOP: the original changed since it was split. Run rom2rust split again; finished cards are kept.")
    if len(windows) > 1:
        out.append("One piece here is larger than a card. Port it in the windows above, in order.")
    if c["recovered"]:
        out.append("Recovered from a binary: names and types are guesses. Mark what you inferred and confirm it by observing the original.\n"
                   "DAT_02001234 is the value at address 0x02001234 of the original's memory: keep one named field for each address. FUN_ is a function at that address.")
    if c["defines"]:
        out.append("Defines: " + ", ".join(c["defines"][:25]) + (f" and {len(c['defines']) - 25} more" if len(c["defines"]) > 25 else ""))
    need = [f"{n} ({'written by the pipeline' if n in _made_types(data) else status.get(n, {}).get('state', 'not done')})" for n in c["needs"]]
    if need:
        out.append("Uses: " + ", ".join(need[:10]) + (f" and {len(need) - 10} more" if len(need) > 10 else ""))
    if c["kind"] == "logic" and any(status.get(n, {}).get("state") != "done" for n in c["needs"]):
        out.append("For anything it uses that is not done, declare the function signature and pass a small fake in the test. Do not port it here.")
    if c.get("missing"):
        out.append("NOT DEFINED in the split source: " + ", ".join(c["missing"][:12]) + (f" and {len(c['missing']) - 12} more" if len(c["missing"]) > 12 else "")
                   + ". Never invent a value. Find the file that defines them and finish with: done ID --values FILE -- cargo test NAME. If there is none, block the card.")
    if (c["language"] or _from_c(data, c)) and not c["recovered"] and c["kind"] in ("logic", "platform"):
        if _from_c(data, c):
            if made := data.get("generated", {}).get(c["id"]):
                out.append(f"The comparison with the original is already written. Fill in the bodies in {Path(made['project'], 'src', 'port_' + re.sub(chr(92) + 'W', '_', c['id']) + '.rs')}, nothing else.")
            else:
                out.append(f'FIRST run: rom2rust original "{dest}" {c["id"]} RUST_PROJECT')
                out.append("It writes the Rust function stubs, the types and a test that compares with the real original. Then you write only the bodies.")
        else:
            out.append(f"If the original builds and runs on this PC, rust-anything ({c['language']}) can record its real behaviour to test against.")
    out.append("Before finishing, compare your port with the original line by line: every variable name, constant and table entry.")
    check = f"cargo test --test {_test_name(c['id'])}" if c["kind"] in ("logic", "platform") and _from_c(data, c) else "cargo test NAME"
    out.append(f"Not finished until this prints Done: rom2rust work \"{dest}\" done {c['id']}" + ("" if c["id"] in data.get("generated", {}) else f" -- {check}    (run in the Rust project)"))
    out.append(f"Cannot be done: rom2rust work \"{dest}\" block {c['id']} REASON")
    return "\n".join(out)


COMPARE = """// Runs the ORIGINAL C and the Rust port on the same random inputs. Fill in the three TODOs, then delete the panic.
// Never change this test, or the inputs, to hide a difference: fix the port.
#![allow(non_snake_case, unused)]

// TODO 1: declare the original functions, with the same argument types. Prototypes from the C file:
{prototypes}
extern "C" {{
}}

struct Rng(u64);
impl Rng {{
    fn below(&mut self, max: u64) -> u64 {{ self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 11) % max }}
}}

/// Spare bytes on both sides, so a wrong offset shows up as a difference and not a crash.
const PAD: usize = 1 << 16;
/// `size` random bytes with the padding around them. Clone it to give each side its own copy.
fn buffer(rng: &mut Rng, size: usize) -> Vec<u8> {{ (0..size + 2 * PAD).map(|_| rng.below(256) as u8).collect() }}
/// The address of the real data inside such a buffer. Compare whole buffers afterwards.
fn data(buffer: &mut Vec<u8>) -> *mut u8 {{ unsafe {{ buffer.as_mut_ptr().add(PAD) }} }}

// Tip: write one #[test] function for each original function. Then a mistake in one does not hide the others.
#[test]
fn port_matches_original() {{
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..500 {{
        // TODO 2: make random but valid inputs for EVERY function above. Include 0, 1, the maximum and special values.
        // Buffers: let mut a = buffer(&mut rng, size); let mut b = a.clone(); then pass data(&mut a) and data(&mut b).
        // TODO 3: call the original on one copy and the port on the other. assert_eq! the results AND the whole
        // buffers, the inputs too, and print the inputs when they differ.
        panic!("this comparison is not written yet");
    }}
}}
"""


def _test_name(cid: str) -> str:
    return "original_" + re.sub(r"\W", "_", cid)


def _c_headers() -> list[str]:
    found = []
    for base, pattern in (("C:/Program Files/Microsoft Visual Studio", "*/*/VC/Tools/MSVC/*/include"), ("C:/Program Files (x86)/Windows Kits/10/Include", "*/ucrt")):
        hits = sorted(Path(base).glob(pattern)) if Path(base).is_dir() else []
        found += ["-isystem", str(hits[-1])] if hits else []
    return found


_HELD: set[Path] = set()


def _alone(step):
    """One step at a time per work folder: two chats that write the same files would spoil them. The lock ends with the process."""
    @functools.wraps(step)
    def run(dest: Path, *args, **kw):
        here = dest.resolve() / DATA
        if here in _HELD or not here.is_dir():
            return step(dest, *args, **kw)
        with (here / "lock").open("a+b") as f:
            for tries in range(1200):
                try:
                    f.seek(0)
                    if os.name == "nt":
                        import msvcrt
                        msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
                    else:
                        import fcntl
                        fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except OSError:
                    if not tries:
                        print("Another run is working on this project. Waiting for it...", file=sys.stderr, flush=True)
                    time.sleep(0.5)
            else:
                raise ValueError("Another run has been working on this project for ten minutes. Try again when it is done.")
            _HELD.add(here)
            try:
                return step(dest, *args, **kw)
            finally:
                _HELD.discard(here)
                f.seek(0)
                if os.name == "nt":
                    msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
    return run


def make_kit(job: dict) -> dict:
    """The slow part of a comparison: the original as a library for this PC, the test, the types, the empty port and what the pipeline can write of it.
    It reads the program and writes only the library, so several cards can do this at once (batch.py)."""
    from pipeline import compare as kit, draft
    root, dll, rules = Path(job["root"]), Path(job["dll"]), _rules(job["inputs"])
    _free(dll)
    with tempfile.TemporaryDirectory(prefix="rom2rust-compare-") as tmp:
        try:
            given = (Path(job["clang"]), job["flags"], root, job["file"], job["lines"], Path(tmp), dll, job["prepare"], kit.through(root, job["file"]), job["calls"], job["inputs"])
            plan = kit.build(*given)
            if plan.get("beside") and len(plan["beside"]) <= 300 and any(v.endswith("which is not part of this card") for v in plan["manual"].values()):
                first = plan
                try:
                    _free(dll)
                    plan = max(kit.build(*given, beside=plan["beside"]), plan, key=lambda p: -len(p["manual"]))
                except (RuntimeError, KeyError, StopIteration, subprocess.TimeoutExpired):
                    plan = first
                if plan is first:
                    _free(dll)
                    plan = kit.build(*given)
            stuck = {k for k, v in plan["manual"].items() if v.startswith("random inputs")}
            if stuck and real.of(job["inputs"]):  # start those from moments of the real game
                try:
                    _free(dll)
                    plan = max(kit.build(*given, wanted=stuck), plan, key=lambda p: -len(p["manual"]))
                except Exception as e:  # it is only a second chance: whatever goes wrong here, the first result stays
                    if os.environ.get("ROM2RUST_TIMES"):
                        print("  the real game did not help:", str(e)[:3000])
                    kit.build(*given)
            made = {"why": "; ".join(f"{k}: {v}" for k, v in plan["manual"].items()), "entry": None}
            if plan["auto"]:
                made |= {"test": kit.rust_test(plan, job["crate"], job["module"], dll.name, job["calls"]), "items": kit.shared_items(plan)}
        except (RuntimeError, KeyError, StopIteration, subprocess.TimeoutExpired) as e:
            return {"why": str(e)[:600] or type(e).__name__, "entry": None}
    if plan["auto"]:
        written, why = draft.drafts(plan)
        made |= {"stub": kit.rust_stubs(plan, job["file"]), "code": plan["code"], "drafts": {"written": written, "why": why},
                 "entry": {"compared": [n for _, n, _ in plan["auto"]], "not_compared": plan["manual"], "must": plan["must"], "exports": plan["exports"], "kit": kit.KIT, "ask": kit.ASK, "rules": rules, "coverage": plan["coverage"]}}
    return made


def _rules(inputs: str) -> str:
    """Which version of the folder `inputs` a comparison was written with."""
    usual = next((x / "usual.c" for x in Path(inputs).parents if x.name == "inputs"), None)
    return hashlib.sha256(b"\0".join(x.read_bytes() for x in (usual, Path(inputs)) if x and x.is_file())).hexdigest()[:16]


def _inputs(dest: Path, c: dict) -> str:
    return str(dest.resolve() / "inputs" / (c["file"] + ".c" * (not c["file"].endswith(".c"))))


def written(dest: Path, made: dict, c: dict | None) -> bool:
    """Is this card's comparison there, written by this pipeline and with the present rules for its inputs?"""
    from pipeline.compare import ASK
    return bool(c) and made.get("ask") == ASK and (dest / DATA / "compare" / c["id"] / "stub.rs").is_file() and ("rom" in made or made.get("rules") == _rules(_inputs(dest, c)))


def kit_job(dest: Path, data: dict, c: dict, project: Path, clang: Path) -> dict:
    """All that make_kit needs to know."""
    kept, calls = dest.resolve() / DATA / "compare" / c["id"], project / "src/c_calls.rs"  # the pipeline's own copy, so an edited test cannot pass
    kept.mkdir(parents=True, exist_ok=True)
    return {"root": data["root"], "file": c["file"], "lines": c["lines"], "clang": str(clang), "flags": _flags(Path(data["root"]), data.get("flags", [])), "prepare": data.get("prepare", ""), "inputs": _inputs(dest, c),
            "dll": str(kept / (_test_name(c["id"]) + ".dll")), "module": "port_" + re.sub(r"\W", "_", c["id"]), "calls": calls.read_text("utf-8") if calls.is_file() else "",
            "crate": re.search(r'^\s*name\s*=\s*"([^"]+)"', (project / "Cargo.toml").read_text("utf-8"), re.M)[1].replace("-", "_")}


def _generate(dest: Path, data: dict, c: dict, project: Path, clang: Path, made: dict | None = None) -> str | None:
    """Let the pipeline write the whole comparison. None when no function here can be tested with random inputs."""
    from pipeline import compare as kit
    cid, name = c["id"], _test_name(c["id"])
    job = kit_job(dest, data, c, project, clang)
    module, kept = job["module"], Path(job["dll"]).parent
    if rom_calls.from_rom(data, c):
        return _generate_rom(dest, data, c, project, kept, name, module, made)
    for made in ((made, None) if made else (None,)):
        made = made or make_kit(job)
        try:
            for file, items in made.get("items", {}).items():
                kit.add_items(project / "src" / file, items)
            break
        except RuntimeError as e:  # made at the same moment as another card's, both can have chosen one name: the second try knows of the first
            made = {"why": str(e)[:600], "entry": None}
    data.setdefault("why_manual", {})[cid] = made["why"]
    if not made["entry"]:
        return None
    stub = project / "src" / (module + ".rs")
    _modules(project, ("c_calls", "c_globals", "c_types", module))
    (kept / (name + ".rs")).write_text(made["test"], "utf-8", newline="\n")
    (kept / "stub.rs").write_text(made["stub"], "utf-8", newline="\n")
    (kept / "code.json").write_text(json.dumps(made["code"]), "utf-8")  # shown next to the port when a check fails
    (kept / "drafts.json").write_text(json.dumps(made["drafts"], indent=1), "utf-8")
    if not stub.is_file():
        shutil.copy(kept / "stub.rs", stub)
    data.setdefault("original", {})[cid] = "generated"
    same, old, build = {x["id"] for x in data["cards"] if x["file"] == c["file"]}, re.sub(r"\W", "_", c["file"]) + ".lib", project / "build.rs"
    if build.is_file() and not any(k in same and v == "ready" for k, v in data["original"].items()):  # an earlier try linked the original for a test by hand
        text = build.read_text("utf-8")
        if (left := re.sub(rf'\n[^\n]*rustc-link-arg-tests[^\n]*"{re.escape(old)}"\);', "", text)) != text:
            build.write_text(left, "utf-8", newline="\n")
            (project / "original" / old).unlink(missing_ok=True)
    data.setdefault("generated", {})[cid] = {"project": str(project), **made["entry"]}
    ported = {a: ("port_" + re.sub(r"\W", "_", k), f) for k, v in data["generated"].items() if v["project"] == str(project) for a, f in v.get("exports", {}).items()}
    kit.join_ports(project / "src/c_calls.rs", ported)
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
    _restore(dest, cid, project)
    out = [f"The comparison is written and ready: {len(made['entry']['compared'])} function(s), {kit.CASES} random inputs each.", f"Write only the Rust bodies in {stub}", "The C types are in src/c_types.rs. Do not write or edit a test for this card."]
    if (dest / DATA / "aside" / (module + ".rs")).is_file():
        out.append(f"An earlier try is in {dest / DATA / 'aside' / (module + '.rs')}. Do not trust it.")
    return "\n".join(out) + f'\nThen: rom2rust work "{dest}" done {cid}\nUse that command for every test run. It compiles, tests, and lists every function that differs, with the original C beside your port.'


def _generate_rom(dest: Path, data: dict, c: dict, project: Path, kept: Path, name: str, module: str, made: dict | None = None) -> str | None:
    """The same for a card that was recovered from a GBA ROM: the ROM's own functions are the original."""
    try:
        made = dict(made) if made else rom_calls.build(dest, data, c, project, kept, name, module)
    except (RuntimeError, OSError, KeyError, subprocess.TimeoutExpired) as e:
        data.setdefault("why_manual", {})[c["id"]] = f"{type(e).__name__}: {e}"[:600]
        return None
    data |= made.pop("whole", {})  # found out once for the whole ROM
    data.setdefault("why_manual", {})[c["id"]] = "; ".join(f"{k}: {v}" for k, v in made["not_compared"].items())
    if not made["compared"]:
        return None
    _modules(project, ("gba", "rom_calls", module))
    rom_calls.shared_files(project)
    file = project / "src" / (module + ".rs")
    if not file.is_file():
        shutil.copy(kept / "stub.rs", file)
    data.setdefault("original", {})[c["id"]] = "generated"
    data.setdefault("generated", {})[c["id"]] = made | {"project": str(project)}
    rom_calls.write_calls(data, project)
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
    _restore(dest, c["id"], project)
    low = "".join(f"\nNo input was found that reaches all of {n}: only {k}% of it is compared." for n, k in made["low"].items())
    return (f"The comparison with the ROM is ready: {len(made['compared'])} function(s), {made['coverage']}% of their code is reached.{low}\nWrite only the Rust bodies in {file}\n"
            f"How to write them is in src/GUIDE.md. Do not write or edit a test for this card.\nThen: rom2rust work \"{dest}\" done {c['id']}\n"
            "Use that command for every test run. It compiles, tests, and lists every function that differs, with the pseudo-C beside your port.")


def _modules(project: Path, names: tuple[str, ...]) -> None:
    """Declare these files in lib.rs."""
    lib = project / "src/lib.rs"
    text = lib.read_text("utf-8") if lib.is_file() else ""
    if add := [f"pub mod {m};" for m in names if not re.search(rf"^\s*pub mod {m};", text, re.M)]:
        head = re.match(r"(?:\s*(?://![^\n]*|#!\[[^\n]*\])\n)*", text)[0]  # crate notes must stay first
        lib.write_text(head + "\n".join(add) + "\n" + text[len(head):], "utf-8", newline="\n")


def _free(file: Path) -> None:
    """Make room for a new library. Windows does not let a library in use be replaced, but it can be renamed."""
    for old in file.parent.glob(file.stem + ".old*"):
        old.unlink(missing_ok=True) if os.access(old, os.W_OK) and not _in_use(old) else None
    if file.is_file() and _in_use(file):
        file.rename(file.with_name(f"{file.stem}.old{time.time_ns()}"))


def _in_use(file: Path) -> bool:
    try:
        with file.open("r+b"):
            return False
    except PermissionError:
        return True


def _restore(dest: Path, cid: str, project: Path) -> None:
    kept, name = dest / DATA / "compare" / cid, _test_name(cid)
    for file, folder in ((name + ".rs", project / "tests"), (name + (".rec" if (kept / (name + ".rec")).is_file() else ".dll"), project / "original")):
        folder.mkdir(exist_ok=True)
        if not (folder / file).is_file() or (folder / file).read_bytes() != (kept / file).read_bytes():
            _free(folder / file)
            shutil.copy(kept / file, folder / file)


def _options(extra: list[str]) -> tuple[list[str], str]:
    """The compiler's options, and the program's own prepare script (--prepare=FILE) that makes its sources ready for a normal compiler."""
    prepare = next((x[10:] for x in extra if x.startswith("--prepare=")), "")
    if prepare and not Path(prepare).is_file():
        raise ValueError("There is no such prepare script: " + prepare)
    return [x for x in extra if not x.startswith("--prepare=")], str(Path(prepare).resolve()) if prepare else ""


def _flags(root: Path, extra: list[str]) -> list[str]:
    return ["-iquote", str(root / "include"), "-I", str(root / "include"), "-I", str(root), *_c_headers(), *extra]


def _c_program(data: dict) -> bool:
    return any(c["language"] == "c" and c["kind"] == "logic" and c["file"].endswith(".c") and not c["recovered"] for c in data["cards"])


def _from_c(data: dict, c: dict) -> bool:
    """The pipeline can compare this card with the original: C source, or a GBA ROM."""
    return rom_calls.from_rom(data, c) or not c["recovered"] and (c["file"].endswith(".c") or c["file"].endswith(".h") and _c_program(data))


def _carried(data: dict, c: dict) -> bool:
    """Data cards that the pipeline does without a model."""
    return c["kind"] == "data" and c["file"].endswith((".c", ".h", ".inc")) and _c_program(data)


@_alone
def carry(dest: Path, project: Path, extra: list[str]) -> str:
    """Do all data cards of a C program: pack the tables, put them in the Rust project, and prove them against the linked original."""
    from pipeline import tables
    dest, project = dest.resolve(), common.rust_project(project)
    data, status = _load(dest)
    extra, prepare = _options(extra)
    if prepare:
        data["prepare"] = prepare
    if extra:
        data["flags"] = extra
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
    if rom_data.from_rom(data):
        began = datetime.datetime.now()
        for cid, entry in (made := rom_data.carry(data, project)).items():
            before, status[cid] = status.get(cid, {}), entry
            if before.get("state") != entry["state"]:
                _note(dest, cid, entry, before)
        _save(dest, status)
        count = collections.Counter(x["state"] for x in made.values())
        return f"Data: {count['done']} cards done: each piece is now a file in assets/ and stands for exactly the bytes of the ROM. {count['partial']} are not done, mostly because nobody knows yet what they are. ({(datetime.datetime.now() - began).seconds} s)\n{progress(dest)}"
    root, clang, keep = Path(data["root"]), common.clang(), dest / DATA / "data"
    cards, said, proof = {c["id"]: c for c in data["cards"] if _carried(data, c)}, {}, {}
    left, turn, made, numbers, began, nowhere = dict(cards), 0, set(), {}, datetime.datetime.now(), []
    # Every compiled file has tables, also those without a data card. Without them the port would run with empty tables.
    others = {c["file"] for c in data["cards"] if c["file"].endswith(".c") and not c["recovered"]} | set(sources.assembly(root))
    if not cards and not others:
        raise ValueError("There is nothing from C source here.")
    loose = {}
    while left or not turn:  # a header can be in several files: when the first one leaves it out, try the next
        units = collections.defaultdict(list)
        for cid, c in left.items():
            if len(where := sources.users(root, c["file"])) > turn:
                units[where[turn]].append(c)

        for unit in others if turn == 0 else ():
            units[unit]

        def one(unit: str):
            try:
                return unit, tables.make(clang, _flags(root, data.get("flags", [])), root, unit, units[unit], data.get("prepare", ""), keep, numbers), ""
            except tables.Later as e:
                return unit, None, e
            except (RuntimeError, KeyError, ValueError, subprocess.TimeoutExpired) as e:
                return unit, None, (str(e) or type(e).__name__)[:400]
        with ThreadPoolExecutor(5) as pool:
            done = list(pool.map(one, sorted(units, key=lambda u: -len(units[u]))))
            for _, result, _ in done:
                numbers.update(result["numbers"] if result else {})
            again = [u for u, r, e in done if isinstance(e, tables.Later) or r and u.endswith(".s") and numbers.keys() & set(r["outside"])]
            done = [x for x in done if x[0] not in again] + list(pool.map(one, again))
            for unit, result, error in done:
                if error and not units[unit]:
                    loose[unit] = str(error)
                for c in units[unit]:
                    if error:
                        said[c["id"]] = {"ok": False, "seen": True, "why": f"{unit}: {error}", "unit": unit}
                    elif c["id"] not in said or result["cards"][c["id"]]["seen"]:
                        said[c["id"]] = {**result["cards"][c["id"]], "unit": unit, "file": result["file"]}
                if result and result["file"]:
                    made.add(tables.unit_name(unit))
        turn += 1
        left = {k: c for k, c in left.items() if not said.get(k, {}).get("seen") and len(sources.users(root, c["file"])) > turn}
    for old in keep.glob("*.*"):
        if old.stem not in made:
            old.unlink()
    if made:
        tables.install(project, keep, nowhere)
        proof = tables.prove(project)
    count = collections.Counter()
    for cid in cards:
        r, before = said.get(cid, {"ok": True, "seen": False}), status.get(cid, {})
        wrong = "" if not r["seen"] or not r.get("file") else proof.get(tables.unit_name(r["unit"]), "its test did not run")
        if not r["seen"]:
            entry = {"state": "unused", "reason": "This version of the program leaves it out."}
        elif not r["ok"] or wrong:
            entry = {"state": "partial", "part": (r.get("why") or wrong)[:600]}
        else:
            entry = {"state": "done", "proven": True, "check": "cargo test --test original_data " + tables.unit_name(r["unit"]), "cwd": str(project), "passed": 1,
                     "note": f"{r['bytes']:,} bytes" if r["bytes"] else "no bytes of its own: only names, already worked into the tables that use them"}
        count[entry["state"]] += 1
        status[cid] = entry
        if before.get("state") != entry["state"]:
            _note(dest, cid, entry, before)
    _save(dest, status)
    lost = [f"  {u}: {e[:160]}" for u, e in sorted(loose.items())]
    bad = [f"  {k}: {status[k]['part']}" for k in cards if status[k]["state"] == "partial"]
    seconds = (datetime.datetime.now() - began).seconds
    return "\n".join([f"Data: {count['done']} cards done, all their bytes and pointers match the original. {count['unused']} are not in this version of the program. {count['partial']} not done. ({seconds} s)",
                      *bad[:15], *([f"  and {len(bad) - 15} more"] if len(bad) > 15 else []), *([f"Files without a data card whose tables could not be carried over: {len(lost)}", *lost[:12]] if lost else []),
                      *([f"The tables lead to {len(nowhere)} functions or variables that are not in the port. The program crashes when it uses one: {', '.join(nowhere[:40])}"] if nowhere else []), "The tables are in src/c_data.rs. Call c_data::connect() once when the program starts.", progress(dest)])


def protect(dest: Path, project: Path) -> None:
    """Tell OpenCode to refuse edits to the original, the cards and the comparisons. Only in a project folder of the pipeline's own, and only once: the file is the user's to change."""
    top = history.home(dest)
    if not top or (top / "opencode.json").exists() or (top / "opencode.jsonc").exists():
        return
    root = Path(_load(dest)[0]["root"])
    inside = [p.resolve().relative_to(top.resolve()).as_posix() for p in (root, dest, project) if p.resolve().is_relative_to(top.resolve())]
    if len(inside) < 3 or "." in inside:
        return
    source, cards_, port = inside
    never = [f"{source}/*", f"{cards_}/*", f"{port}/tests/original_*", f"{port}/original/*", *(f"{port}/src/{x}" for x in ("c_types.rs", "c_globals.rs", "c_calls.rs", "gba.rs", "rom_calls.rs"))]
    here = top.resolve().as_posix()
    rules = [{"action": "edit", "resource": x, "effect": "deny"} for n in never for x in (n, f"{here}/{n}")]
    (top / "opencode.json").write_text(json.dumps({"$schema": "https://opencode.ai/config.json", "permissions": rules}, indent=2) + "\n", "utf-8", newline="\n")


@_alone
def original(dest: Path, cid: str, project: Path, extra: list[str], made: dict | None = None) -> str:
    """Build the card's original C file for this PC and link it into a comparison test in the Rust project."""
    dest = dest.resolve()
    data, status = _load(dest)
    extra, prepare = _options(extra)
    if prepare:
        data["prepare"] = prepare
    if extra:  # options such as -DNAME=1 count for the whole program: remember them
        data["flags"] = extra
    extra = data.get("flags", [])
    c = next((c for c in data["cards"] if c["id"] == cid), None)
    if c and _carried(data, c):
        raise ValueError(f'Nothing to write for a data card. The pipeline does them all: rom2rust work "{dest}" data "{project}"')
    if not c or not _from_c(data, c):
        raise ValueError("This GBA ROM was split by an older version. Run rom2rust split again, then this." if Path(data["source"]).suffix.lower() in (".gba", ".agb") else "This works for cards from a C source file or a GBA ROM.")
    project = common.rust_project(project)
    from_rom = rom_calls.from_rom(data, c)  # its numbers wrap everywhere, as on the console
    if "[profile.test]" not in (settings := (project / "Cargo.toml").read_text("utf-8")):
        (project / "Cargo.toml").write_text(settings.rstrip("\n") + "\n\n[profile.test]\nopt-level = 1\ndebug-assertions = false  # C reads odd addresses. "
                                            f"Rust would end the test there, before anything is compared\noverflow-checks = {str(not from_rom).lower()}\n"
                                            + ("\n[profile.dev]\noverflow-checks = false\n" if from_rom and "[profile.dev]" not in settings else ""), "utf-8", newline="\n")
    _quick(project)
    root = Path(data["root"])
    protect(dest, project)
    clang = common.clang()
    name, folder = _test_name(cid), project / "original"
    folder.mkdir(exist_ok=True)
    alone = made is None  # otherwise the slow part was done before, together with other cards
    if made := _generate(dest, data, c, project, clang, made):
        if (left := data["generated"][cid]["not_compared"]) and status.get(cid, {}).get("state") != "done":  # it could never be finished, so do not let anyone try
            if parts := _divide(dest, cid, left):
                go_on = next(k for k, away in parts.items() if not away)
                return (f"This card is now {len(parts)} cards: {', '.join(parts)}. The pipeline cannot compare {', '.join(left)} yet, so {'those stand' if len(left) > 1 else 'that one stands'} apart and "
                        f"nobody has to port {'them' if len(left) > 1 else 'it'} now. The card {cid} is gone. Go on with {go_on}:\n" + (original(dest, go_on, project, []) if alone else ""))
            block(dest, cid, _why_not(left))
            return (f"This card is SET ASIDE. Do not port it and do not try it again: the pipeline cannot compare {', '.join(left)} yet, so it could never be done. "
                    f"It is on the list of cards that need a better pipeline. That is not your fault.\nTake the next card now: rom2rust work \"{dest}\" next")
        return made
    if not from_rom and c["language"] in ("c", None) and Path(c["file"]).suffix in (".h", ".c") and not data["why_manual"][cid]:  # its macros looked like functions, but the compiler found none
        c["kind"] = "types"
        _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
        if status.pop(cid, None):
            _save(dest, status)
        return f"This card has no functions, so there is nothing to port. The pipeline writes its types and constants where a card needs them.\nTake the next card now: rom2rust work \"{dest}\" next"
    if from_rom and data["why_manual"][cid]:  # the recorder tried it and says why not: an answer about this card, not a sign that something is broken
        block(dest, cid, f"{BETTER}: {data['why_manual'][cid]}")
        return f"This card is SET ASIDE. Do not port it: the pipeline cannot compare any of it yet ({data['why_manual'][cid]}).\nTake the next card now: rom2rust work \"{dest}\" next"
    if c["file"].endswith(".h") or from_rom:
        raise ValueError(f"The pipeline could not write the comparison for this card ({data['why_manual'][cid]}).")
    obj = folder / (re.sub(r"\W", "_", c["file"]) + ".obj")
    from pipeline.compare import TARGET
    cmd = [str(clang), *TARGET, "-O1", "-w", "-iquote", str(root / "include"), "-I", str(root / "include"), "-I", str(root),
           *_c_headers(), *extra, "-c", str(root / c["file"]), "-o", str(obj)]
    p = leash.output(cmd, root)
    if p.returncode == 0:  # as a library, only the test that calls the original gets it. An object file would go into every test.
        lib = obj.with_suffix(".lib")
        leash.run([str(clang.parent / "llvm-lib.exe"), "/NOLOGO", f"/OUT:{lib}", str(obj)], check=True, capture_output=True, timeout=60)
        obj.unlink()
        obj = lib
    tried = data.setdefault("original", {})
    tried[cid] = "ready" if p.returncode == 0 else "failed"
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
    if p.returncode:
        errors = "\n".join([x for x in p.stdout.splitlines() if "error" in x][:4])
        if why := data["why_manual"].get(cid):  # the plain build is only the second way, and has no prepare step: its errors would mislead
            return f"The pipeline could not write the comparison for this card ({why}), and without its help the original does not compile. Block the card."
        return ("The original does not compile on this PC:\n" + errors + "\nIf a generated header is missing, build the original project once, then try again. "
                "Options that the program's own build uses, such as -DNAME=1, can go after the project folder. They are remembered. Without this the card cannot be done.")
    build, line = project / "build.rs", 'println!("cargo:rustc-link-arg-tests={}/original/{}", env!("CARGO_MANIFEST_DIR"), "' + obj.name + '");'
    text = build.read_text("utf-8") if build.is_file() else "fn main() {\n}\n"
    if obj.name not in text:
        build.write_text(re.sub(r"fn main\(\)\s*\{", lambda m: m[0] + "\n    " + line, text, count=1), "utf-8")
    test = project / "tests" / (name + ".rs")
    if not test.is_file():
        test.parent.mkdir(exist_ok=True)
        a, b = c["lines"]
        body = _strip("\n".join((root / c["file"]).read_text("utf-8", "replace").replace("\r\n", "\n").split("\n")[a - 1:b]))
        protos = [re.sub(r"\s+", " ", m).strip() for m in re.findall(r"^(?!static\b)[A-Za-z_][^\n;{}=#]*\([^;{}]*\)(?=\s*\{)", body, re.M)]
        test.write_text(COMPARE.format(prototypes="\n".join("//   " + x + ";" for x in protos)), "utf-8")
    why = data.get("why_manual", {}).get(cid)
    return (f"The pipeline could not write this test itself ({why}).\n" if why else "") + f"The original is ready. Fill in the TODOs in {test}\nThen: rom2rust work \"{dest}\" done {cid} -- cargo test --test {name}"


def _compared(project: Path, cid: str, command: str) -> bool:
    """True only for the comparison test, when it really calls every original function it declares."""
    name = _test_name(cid)
    test = project / "tests" / (name + ".rs")
    if not re.search(r"--test[ =]" + name + r"\b", command) or not test.is_file():
        return False
    code = _strip(test.read_text("utf-8", "replace"))
    declared = set(re.findall(r"\bfn\s+(\w+)", "".join(re.findall(r'extern\s+\S*\s*\{([^}]*)\}', code))))
    if not declared or not re.search(r"\bassert", code):
        raise ValueError("Not done: the comparison test does not declare the original functions and assert that results match.")
    wanted = {m for m in re.findall(r"//   .*?\b(\w+)\(", test.read_text("utf-8", "replace"))}
    lost = {x for x in wanted | declared if x not in declared or len(re.findall(r"\b" + x + r"\b", code)) < 2}
    if lost:
        raise ValueError("Not done: the comparison test never calls the original " + ", ".join(sorted(lost)))
    return True


def _why(output: str) -> str:
    """The first real error. The end of a cargo log rarely says what went wrong."""
    output = re.sub(r"note: run with `RUST_BACKTRACE.*\n", "", output)
    if m := re.search(r"^.* differs from the original", output, re.M):  # with the panic message printed just before it
        start = output.rfind("panicked at", 0, output.rfind("panicked at", 0, m.start())) if "The port panicked" in output[m.start():m.start() + 2500] else m.start()
        return output[max(start, 0):][:2200]
    m = re.search(r"^error|panicked at", output, re.M)
    return output[m.start():m.start() + 3000] if m else output[-900:]


@_alone
def finish(dest: Path, cid: str, command: list[str], cwd: Path | None = None, values: Path | None = None, proof: dict | None = None) -> str:
    """Mark a card done only when a real check passes. `proof`: the results of exactly this check, which batch.py has just done for several cards in one build."""
    data, status = _load(dest)
    if cid not in {c["id"] for c in data["cards"]}:
        raise ValueError("No card called " + cid)
    if _carried(data, next(c for c in data["cards"] if c["id"] == cid)):
        raise ValueError(f'The pipeline does all data cards by itself: rom2rust work "{dest}" data RUST_PROJECT')
    missing = next(c for c in data["cards"] if c["id"] == cid).get("missing") or []
    if missing and data.get("original", {}).get(cid) != "generated":  # otherwise the compiler worked out every value
        if not values or not values.is_file():
            raise ValueError("Not done: this card uses values the source does not define (" + ", ".join(missing[:6]) + "). "
                             "Give the file that defines them with --values FILE, or block the card.")
        if values.resolve().is_relative_to((cwd or Path.cwd()).resolve()):
            raise ValueError("Not done: --values must be a file from the original program, not one in the Rust project.")
        absent = set(missing) - set(WORD.findall(values.read_text("utf-8", "replace")))
        if absent:
            raise ValueError("Not done: that file does not define " + ", ".join(sorted(absent)[:6]))
    made = data.get("generated", {}).get(cid) if data.get("original", {}).get(cid) == "generated" else None
    if made:
        from pipeline import compare as kit
        if made.get("kit") != kit.KIT or not (dest / DATA / "compare" / cid / (_test_name(cid) + (".rec" if made.get("rom") else ".dll"))).is_file():  # made by an older pipeline that compared less, or not in the history
            original(dest, cid, Path(made["project"]), [])
            data, status = _load(dest)
            made = data["generated"][cid]
        cwd = Path(made["project"])
        _restore(dest, cid, cwd)
        command = ["cargo", "test", "--offline", "--test", _test_name(cid)]
        module = _fresh_constants(cwd / "src" / ("port_" + re.sub(r"\W", "_", cid) + ".rs"), dest / DATA / "compare" / cid / "stub.rs")
        code = re.sub(r"/\*.*?\*/|//[^\n]*", " ", module, flags=re.S)
        fresh = dest / DATA / "compare" / cid / "stub.rs"
        heads = {m[1]: m[0] for m in re.finditer(r"^pub (?:unsafe extern \"C-unwind\" )?fn (?:r#)?(\w+)\(.*?^}\n", fresh.read_text("utf-8"), re.M | re.S)} if fresh.is_file() else {}
        if gone := [n for n in made["compared"] if n in heads and not re.search(rf"\bpub\b[^\n;{{]*\bfn\s+(r#)?{n}\b", code)]:
            if new := [n for n in gone if not re.search(rf"\bfn\s+(r#)?{n}\b", code)]:  # an older port left them out
                with (cwd / "src" / ("port_" + re.sub(r"\W", "_", cid) + ".rs")).open("a", encoding="utf-8", newline="\n") as f:
                    f.write("".join("\n" + heads[n] for n in new))
            raise ValueError("Not done: these functions of the original are compared too" + (". Their empty stubs are now at the end of the file, fill them in: " + ", ".join(new) if new else "")
                             + ("".join("\nChange the first line of " + n + " to: " + heads[n].split("\n")[0] for n in gone if n not in new)))
        if todo := [n for n in (*made["compared"], *made["not_compared"]) if re.search(r"\b(todo|unimplemented)!", _body(code, n))]:  # also in a branch that no test input reaches
            raise ValueError("Not done: still to write: " + ", ".join(todo))
        if made["not_compared"]:
            if absent := [n for n in made["not_compared"] if not re.search(rf"\bfn\s+(r#)?{n}\b", module)]:
                raise ValueError("Not done: port these too, in the same file: " + ", ".join(absent))
            if left := {f: gone for f, names in made.get("must", {}).items() if (gone := [n for n in names if not re.search(rf"\b{n}\b", _body(code, f))])}:
                raise ValueError("Not done: these ports leave out something the original uses. A comment is not a port. "
                                 + "; ".join(f"{f} does not use {', '.join(n)}" for f, n in left.items()))
    elif not command:
        raise ValueError("Give the check that proves it, after --")
    text = " ".join(command).lower()
    card, tried = next(c for c in data["cards"] if c["id"] == cid), data.get("original", {}).get(cid)
    compared = bool(made) or bool(tried == "ready" and _compared((cwd or Path.cwd()).resolve(), cid, " ".join(command)))
    if card["kind"] in ("logic", "platform") and _from_c(data, card) and not compared and "rust-anything" not in text and "ra.cmd" not in text:
        if tried is None:
            raise ValueError(f'Not done: tests you wrote yourself are not enough. First run: rom2rust original "{dest}" {cid} RUST_PROJECT')
        if tried == "ready":
            raise ValueError(f"Not done: compare with the original: cargo test --test {_test_name(cid)}")
    cargo = re.match(r"(\S*[\\/])?cargo(\.exe)?\s+test\b", text)
    ra = re.match(r"(\S*[\\/])?(rust-anything(\.exe)?|ra\.cmd)\s+(diff|gate)\b", text)
    if not (cargo or ra):
        raise ValueError("Give the check that proves it: cargo test NAME, or rust-anything diff or gate.")
    exe = shutil.which(command[0]) or command[0]
    if made and proof:
        if proof["port"] != module or set(made["compared"]) - set(proof["results"]) or not all(ok for ok, _ in proof["results"].values()):
            raise ValueError("Not done: this is not the port that was compared.")
        ok, said, wrong = True, "\n".join(out for _, out in proof["results"].values()), []
    else:
        ok, said, wrong = _side_by_side(exe, command, cwd, made["compared"]) if made else (None, "", [])
    if ok is None:
        p = leash.output([exe, *command[1:]], cwd, 900)
        ok, said = not p.returncode, p.stdout
    phone = _android(cwd) if ok and made and not proof else ""
    if phone:
        ok, said = False, phone
    if not ok:
        why, own = _why(said), "port_" + re.sub(r"\W", "_", cid) + ".rs"
        other = re.search(r"--> src[\\/](port_\w+\.rs)", why) if made else None
        note = f"The port of ANOTHER card does not compile: src/{other[1]}. Every card shares one Rust project, so repair that file first. This card is not the problem.\n" if other and other[1] != own else ""
        note += "It matches the original on this PC, but does not compile for Android.\n" if phone else ""
        if wrong:
            total = len(made["compared"])
            note += f"{total - len([n for n in wrong if n in made['compared']])} of {total} functions match. These do not yet: {', '.join(wrong[:40])}\n"
        if made and (guessed := _made_up(dest, cid, module)):
            note += f"These constants are not in the original's code for this card. Take them out, do not guess: {', '.join(guessed[:30])}. The ones the original uses are in {fresh}\n"
        raise RuntimeError("Not done: the check failed. " + note + "First error:\n" + why + (_beside(dest, cid, module, wrong) if made else ""))
    passed = sum(map(int, re.findall(r"(\d+) passed", said)))
    if cargo and not passed:
        raise RuntimeError("Not done: the check ran 0 tests.")
    before = status.get(cid, {})
    whole = bool(ra) or bool(made and not made["not_compared"])
    status[cid] = {"state": "done" if whole else "partial", "proven": whole, "check": " ".join(command), "cwd": str(cwd or Path.cwd()), "passed": passed or None}
    if not whole:
        status[cid]["part"] = (f"{len(made['compared'])} compared, not compared: " + "; ".join(f"{k} ({v})" for k, v in made["not_compared"].items()) if made
                               else "compared only by a test written by hand, which the pipeline cannot vouch for" if compared
                               else "only tests written by hand, nothing compared with the original")[:600]
    again = _note(dest, cid, status[cid], before)
    _save(dest, status)
    if made and not again:
        _snapshot(dest, f"{'Done' if whole else 'Partly compared'}: {cid}")
    if not whole:
        return f"NOT DONE: {cid}. The tests pass, but a card is done only when all of it was compared with the original.\n{status[cid]['part']}\nIt is set aside. Go on with the next card.\n" + progress(dest)
    return f"Done: {cid}, all of it matches the original.\n" + ("This card was done already. It does not count as a new card.\n" if again else "") + progress(dest)


_TOGETHER: list[str] | None = None


@contextlib.contextmanager
def one_snapshot(dest: Path):
    """Several cards that belong together get one snapshot, also when something goes wrong halfway."""
    global _TOGETHER
    _TOGETHER = []
    try:
        yield
    finally:
        said, _TOGETHER = _TOGETHER, None
        if said:
            _snapshot(dest, said[0] if len(said) == 1 else f"{len(said)} cards\n\n" + "\n".join(said))


def _snapshot(dest: Path, message: str) -> None:
    """A history that fails must not undo a finished card."""
    if _TOGETHER is not None:
        _TOGETHER.append(message)
        return
    try:
        history.snapshot(dest, message)
    except (RuntimeError, OSError, subprocess.TimeoutExpired) as e:
        print(f"The snapshot was not made: {e}", file=sys.stderr)


def _quick(project: Path) -> None:
    """Settings that change nothing in what the tests compare, but save most of the time of each build."""
    file = project / "Cargo.toml"
    was = text = file.read_text("utf-8")
    here = text.split("[profile.test]")[1].split("\n[")[0]
    for name, line in (("debug", 'debug = "line-tables-only"  # enough to name the line of a mistake, with a smaller and faster build'),
                       ("lto", 'lto = "off"  # otherwise every build improves small functions across all files again')):
        if not re.search(rf"^{name} *=", here, re.M):
            text = text.replace("[profile.test]\n", f"[profile.test]\n{line}\n")
    if "[lints" not in text:
        text = text.rstrip("\n") + ('\n\n# The ported code does these on purpose, and thousands of warnings take longer than the rest of a build.\n[lints.rust]\nunknown_lints = "allow"\n'
                                    'function_casts_as_integer = "allow"\nnon_upper_case_globals = "allow"\nunused_comparisons = "allow"\n')
    if text != was:
        file.write_text(text, "utf-8", newline="\n")


def _android(project: Path) -> str:
    """What stops this project from compiling for Android phones, or nothing. The comparison itself runs on this PC, where some types differ."""
    target, tools = "aarch64-linux-android", {"cwd": project, "stdin": subprocess.DEVNULL, "capture_output": True, "encoding": "utf8", "errors": "replace"}
    root = leash.run(["rustc", "--print", "sysroot"], **tools).stdout.strip()
    if not Path(root, "lib/rustlib", target).is_dir():
        return ""
    p = leash.run(["cargo", "check", "--offline", "--lib", "--target", target, "--target-dir", str(project / "target/phone")], timeout=900, **tools)  # a folder of its own: it runs next to the normal build
    return p.stderr if p.returncode and re.search(r"^\s*--> src[\\/]", p.stderr, re.M) else ""


def _fresh_constants(port: Path, stub: Path) -> str:
    """The port's text. Constants that the pipeline wrote get their present value: the original or its options may have changed since."""
    text = port.read_text("utf-8", "replace")
    row, mark = re.compile(r"^const (\w+): (\w+) = (.+);$", re.M), "// Constants of the original, worked out by the compiler. Do not change them.\n"
    if not stub.is_file():
        return text
    now = {m[1]: m[0] for m in row.finditer(stub.read_text("utf-8"))}
    value = {m[1]: m[3] for m in row.finditer(stub.read_text("utf-8"))}
    have = {m[1]: m[0] for m in row.finditer(text)}
    new = row.sub(lambda m: f"const {m[1]}: {m[2]} = {value.get(m[1], m[3])};", text)  # the port may have chosen a narrower type
    twice: set[str] = set()
    new = re.sub(r"^const (\w+): .*;\n", lambda m: "" if m[1] in now and (m[1] in twice or twice.add(m[1])) else m[0], new, flags=re.M)  # the first one stays
    if mark in new and (more := [x for n, x in now.items() if n not in have and re.search(rf"\b{n}\b", new)]):
        new = new.replace(mark, mark + "\n".join(more) + "\n", 1)
    if new != text:
        port.write_text(new, "utf-8", newline="\n")
    return new


def _beside(dest: Path, cid: str, code: str, wrong: list[str]) -> str:
    """The original C and the port of the first wrong functions, so that nobody has to go and look for them."""
    try:
        c = json.loads((dest / DATA / "compare" / cid / "code.json").read_text("utf-8"))
    except (OSError, ValueError):
        return ""
    out, room = [], 6000
    for name in wrong:
        body = re.search(rf"^[^\n/]*\bfn\s+(?:r#)?{re.escape(name)}\b(?:[^\n]*\}}[ \t]*$|.*?^}})", code, re.M | re.S)
        if name not in c or not body or (out and len(c[name][1]) + len(body[0]) > room):
            continue
        room -= len(c[name][1]) + len(body[0])
        place = f"decompiled C, address {c[name][0]:08x}" if len(c[name]) > 2 else f"original C, line {c[name][0]}"
        out.append(f"--- {name}: the {place} ---\n{c[name][1][:5000]}\n--- {name}: your port ---\n{body[0][:5000]}")
        if room < 0 or len(out) == 4:
            break
    return "\n".join(out) and "\n" + "\n".join(out) + "\nTranslate that C again, line by line. Do not calculate from the test's numbers.\n"


def _made_up(dest: Path, cid: str, code: str) -> list[str]:
    """Constants with a number that the original's code does not have."""
    kept = dest / DATA / "compare" / cid
    try:
        real = set(WORD.findall((kept / "stub.rs").read_text("utf-8") + (kept / "code.json").read_text("utf-8")))
    except OSError:
        return []
    return [m[1] for m in re.finditer(r"^const ([A-Z][A-Z0-9]*_\w+): \w+ = -?(?:0x)?[0-9a-fA-F_]+;", code, re.M) if m[1] not in real]


def _each(cargo: str, command: list[str], cwd: Path) -> tuple[str, dict[str, tuple[bool, str]] | None]:
    """The same comparison, with each function in its own process, several at a time: (compiler errors, {function: (is it the same, output)}). None when there is no test program."""
    p = leash.run([cargo, *command[1:], "--no-run", "--message-format=json"], cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf8", errors="replace", timeout=900)
    built = [json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")]
    exe = next((x["executable"] for x in built if x.get("executable") and x["target"]["name"] == command[-1]), None)
    if p.returncode:
        return "".join(x["message"]["rendered"] for x in built if x.get("reason") == "compiler-message" and x["message"]["level"] == "error") or p.stderr, None
    if not exe:
        return "", None
    return "", _compare_all({command[-1]: exe}, cwd)[command[-1]]


def _names_in(exe: str, cwd: Path) -> list[str]:
    """The tests in this program. A busy PC sometimes fails to start one: without this, an empty list would look as if nothing is wrong."""
    for wait in (0.5, 2, 5, 0):
        p = leash.run([exe, "--list"], cwd=cwd, stdout=subprocess.PIPE, encoding="utf8", timeout=60)
        if not p.returncode:
            return [x[:-6] for x in p.stdout.splitlines() if x.endswith(": test")]
        time.sleep(wait)
    raise RuntimeError(f"The test program {Path(exe).name} does not start: error {p.returncode:#x}.")


def _at_once(busy: bool = False) -> int:
    """How many functions are compared at the same time. Each is one busy thread and little memory; a part of the processor stays free. busy: the next cards are being prepared too."""
    return max(4, (os.cpu_count() or 4) * (3 if busy else 5) // 8)


def _compare_all(tests: dict[str, str], cwd: Path, busy: bool = False) -> dict[str, dict[str, tuple[bool, str]]]:
    """Run each function of these test programs in its own process, several at a time: {test: {function: (is it the same, output)}}."""
    names = {exe: _names_in(exe, cwd) for exe in dict.fromkeys(tests.values())}  # a program can hold the tests of many cards: `card::Function`
    every = [(t, exe, name) for t, exe in tests.items() for name in names[exe] if "::" not in name or name.startswith(t + "::")]

    def one(job: tuple[str, str, str]):
        t, exe, name = job
        try:
            q = leash.output([exe, "--exact", name], cwd, 600)
            q.stdout = q.stdout.replace(t + "::", "")
        except subprocess.TimeoutExpired:
            return False, f"{name} differs from the original.\nThe port did not finish within ten minutes."
        return q.returncode == 0 and "1 passed" in q.stdout, q.stdout
    found = {t: {} for t in tests}
    with ThreadPoolExecutor(_at_once(busy)) as pool:
        for i, ((t, _, name), got) in enumerate(zip(every, pool.map(one, every))):
            found[t][name.removeprefix(t + "::").removeprefix("r#")] = got
            Now.at("Comparing every function", (i + 1) / len(every))
    return found


def _side_by_side(cargo: str, command: list[str], cwd: Path, names: list[str]) -> tuple[bool | None, str, list[str]]:
    """Do they all match, the output, and the functions that differ. (None, "", []) when that is not possible."""
    errors, results = _each(cargo, command, cwd)
    if errors:
        return False, errors, []
    if results is None or set(names) - set(results):
        return None, "", []
    wrong = [n for n, (ok, _) in results.items() if not ok]
    return not wrong, results[wrong[0]][1] if wrong else "\n".join(out for _, out in results.values()), wrong


def _body(code: str, name: str) -> str:
    """The text of one Rust function, with the helpers in the same file that it calls."""
    parts = {m[1]: m[0] for m in re.finditer(r"\bfn\s+(?:r#)?(\w+).*?(?=\n[^\n]*\bfn\s|\Z)", code, re.S)}
    seen, queue = [], [name]
    while queue:
        n = queue.pop()
        if n in parts and n not in seen:
            seen.append(n)
            queue += WORD.findall(parts[n])
    return "\n".join(parts[n] for n in seen)


def _why_not(left: dict) -> str:
    return f"{BETTER}: {len(left)} function(s) cannot be compared yet: " + "; ".join(f"{k} ({v})" for k, v in left.items())


def _divide(dest: Path, cid: str, left: dict) -> dict[str, bool]:
    """Set apart only the functions that cannot be compared, and keep the rest of the card."""
    data, status = _load(dest)
    c = next(c for c in data["cards"] if c["id"] == cid)
    parts = _cut(data, c, set(left))
    if not parts:
        return {}
    if made := data.get("generated", {}).get(cid):
        _set_aside(dest, data, cid, Path(made["project"]))
    data.get("why_manual", {}).pop(cid, None)
    status.pop(cid, None)
    for card in data["cards"]:
        if parts.get(card["id"]):
            _blocked(status, card["id"], _why_not({k: v for k, v in left.items() if k in card["defines"]}))
            _note(dest, card["id"], status[card["id"]], {})
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))
    _save(dest, status)
    shutil.rmtree(dest / DATA / "compare" / cid, ignore_errors=True)
    return parts


def _blocked(status: dict, cid: str, reason: str) -> None:
    from pipeline.compare import ASK, KIT
    status[cid] = {"state": "blocked", "reason": reason.strip()[:300], **({"kit": KIT, "recorder": rom_calls.RECORDER} if reason.startswith(BETTER) else {"ask": ASK} if reason.startswith((STUCK, WAITING, REST)) else {})}


@_alone
def block(dest: Path, cid: str, reason: str) -> str:
    data, status = _load(dest)
    if cid not in {c["id"] for c in data["cards"]} or not reason.strip():
        raise ValueError("Give a card id and a reason.")
    before = status.get(cid, {})
    if before.get("state") == "done":
        raise ValueError(f"{cid} is done already. Go on with the next card.")
    _blocked(status, cid, reason)
    if made := data.get("generated", {}).get(cid):
        _set_aside(dest, data, cid, Path(made["project"]))
    _note(dest, cid, status[cid], before)
    _save(dest, status)
    _snapshot(dest, f"Blocked: {cid}")
    return f"Blocked: {cid}\n" + progress(dest)


def _set_aside(dest: Path, data: dict, cid: str, project: Path) -> None:
    """Take an unfinished port out of the Rust project, so that it cannot stop the other cards. The text is kept."""
    from pipeline import compare as kit
    module, name, lib = "port_" + re.sub(r"\W", "_", cid), _test_name(cid), project / "src/lib.rs"
    made = data["generated"].pop(cid)
    data.get("original", {}).pop(cid, None)
    (dest / DATA / "aside").mkdir(exist_ok=True)
    if (port := project / "src" / (module + ".rs")).is_file():
        shutil.move(port, dest / DATA / "aside" / port.name)
    for file in (project / "tests" / (name + ".rs"), project / "original" / (name + ".dll")):
        if file.is_file():
            _free(file)
            file.unlink(missing_ok=True)
    if lib.is_file():
        text = lib.read_text("utf-8")
        lib.write_text(re.sub(rf"^\s*pub mod {module};\n", "", text, flags=re.M), "utf-8", newline="\n")
    if (calls := project / "src/c_calls.rs").is_file():
        kit.part_ports(calls, module, made.get("exports", {}))
    if made.get("rom"):
        rom_calls.write_calls(data, project)  # it must not name a file that is gone
    _write_whole(dest / DATA / "cards.json", json.dumps(data, indent=1))


def work(args: list[str]) -> str:
    if not args:
        raise ValueError("work FOLDER [show ID | done ID -- CHECK | block ID REASON | data RUST_PROJECT | report | aside | changed | map]")
    dest, rest = Path(args[0]).resolve(), args[1:]
    if not rest:
        return progress(dest) + "\n\n" + show(dest)
    if rest == ["next"]:
        return show(dest)
    if rest == ["report"]:
        return report(dest)
    if rest == ["aside"]:
        return aside(dest)
    if rest == ["changed"]:
        return "\n".join(x for x in (changed(dest), new_rules(dest)) if x)
    if rest == ["map"]:
        return f"Open this page, it updates itself: {draw_map(dest)}"
    if rest[0] == "show" and len(rest) == 2:
        return show(dest, rest[1])
    if rest[0] == "done" and len(rest) >= 2:
        tail, values = rest[2:], None
        if tail[:1] == ["--values"] and len(tail) > 2:
            tail, values = tail[2:], Path(tail[1])
        return finish(dest, rest[1], tail[1:] if tail[:1] == ["--"] else tail, values=values)
    if rest[0] == "data" and len(rest) >= 2:
        return carry(dest, Path(rest[1]), rest[2:])
    if rest[0] == "block" and len(rest) > 2:
        return block(dest, rest[1], " ".join(rest[2:]))
    raise ValueError("work FOLDER [show ID | done ID -- CHECK | block ID REASON | report | aside | changed | map]")
