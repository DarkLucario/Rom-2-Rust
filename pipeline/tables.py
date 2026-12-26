"""Data cards of a C program: the pipeline carries the tables over itself, and proves every byte and every pointer. No model is needed.

One original file (a unit) becomes one packed file, src/data/UNIT.bin. The test compares it with a copy that the linker, not this
module, put together from the original."""
from __future__ import annotations

import collections
import re
import struct
import sys
import tempfile
from pathlib import Path

from pipeline import compare as kit, leash

EXTERNAL = 0x80000000
RUNTIME = Path(__file__).with_name("c_data.rs")
CONSOLE_CPU = {"include/gba/io_reg.h": "armv4t-none-eabi"}  # what assembly files are written for


def unit_name(file: str) -> str:
    return re.sub(r"\W", "_", file)


# ---- reading what the compiler made

class Object:
    """An ELF file: sections, symbols, and the places that hold an address."""

    def __init__(self, raw: bytes):
        self.raw, self.wide = raw, 8 if raw[4] == 2 else 4
        big = self.wide == 8
        head = struct.unpack_from("<HHIQQQIHHHHHH" if big else "<HHIIIIIHHHHHH", raw, 16)
        shoff, shnum, shstr = head[5], head[11], head[12]
        shape = "<IIQQQQIIQQ" if big else "<IIIIIIIIII"
        self.sections = [struct.unpack_from(shape, raw, shoff + i * struct.calcsize(shape)) for i in range(shnum)]
        names = self.body(shstr)
        self.names = [self.text(names, s[0]) for s in self.sections]
        self.symbols = []
        for i, s in enumerate(self.sections):
            if s[1] == 2:
                strings, data = self.body(s[6]), self.body(i)
                for at in range(0, len(data), s[9]):
                    if big:
                        n, info, _, sec, value, size = struct.unpack_from("<IBBHQQ", data, at)
                    else:
                        n, value, size, info, _, sec = struct.unpack_from("<IIIBBH", data, at)
                    self.symbols.append((self.text(strings, n), sec, value, size, info & 15, info >> 4))

    def body(self, i: int) -> bytes:
        s = self.sections[i]
        return b"" if s[1] == 8 else self.raw[s[4]:s[4] + s[5]]

    @staticmethod
    def text(data: bytes, at: int) -> str:
        return data[at:data.index(b"\0", at)].decode("utf-8", "replace")

    def relocations(self, section: int):
        for i, s in enumerate(self.sections):
            if s[1] in (4, 9) and s[7] == section:
                data = self.body(i)
                for at in range(0, len(data), s[9]):
                    if self.wide == 8:
                        off, info, add = struct.unpack_from("<QQq", data, at)
                        yield off, info & 0xFFFFFFFF, info >> 32, add
                    else:
                        off, info = struct.unpack_from("<II", data, at)
                        yield off, info & 0xFF, info >> 8, None


class Later(RuntimeError):
    """This file uses numbers that another assembly file gives a name."""


def pack(obj: Object) -> tuple[bytes, dict]:
    """The tables of one file: its data sections, the names in them, and every pointer as (place, target)."""
    chunks, where, names, index = [], {}, [], {}
    for i, s in enumerate(obj.sections):
        if s[1] == 1 and s[2] & 2 and not s[2] & 4 and s[5] and not obj.names[i].startswith((".eh_frame", ".note", ".ARM")):
            where[i] = len(chunks)
            chunks.append(i)
    for name, sec, value, _, kind, bind in obj.symbols:
        if sec in where and name and kind != 3 and not name.startswith(("$", "rom2rust_c")):
            names.append((where[sec], value, name, bind == 0))
    out, bodies, links_n, outside = bytearray(), [], 0, set()
    out += struct.pack("<4sII", b"ARD1", obj.wide, len(chunks))
    for i in chunks:
        body, links = bytearray(obj.body(i)), []
        for off, kind, sym, add in obj.relocations(i):
            if obj.wide == 4 and obj.symbols[sym][1] == 0 and kind in (5, 8):  # too short for an address
                raise Later("nobody gives a number for " + obj.symbols[sym][0])
            if kind != (1 if obj.wide == 8 else 2):
                raise RuntimeError(f"{obj.names[i]} holds an address of a kind ({kind}) that the pipeline does not know")
            name, sec, value, _, _, _ = obj.symbols[sym]
            if add is None:
                add = struct.unpack_from("<i", body, off)[0]
            body[off:off + obj.wide] = bytes(obj.wide)
            if sec in where:
                target, add = where[sec], add + value
            else:  # code, a variable, or something in another file: by name
                if sec and not name:  # somewhere inside a variable
                    name, base = next(((n, v) for n, s2, v, size, k, _ in obj.symbols if s2 == sec and v <= add < v + max(size, 1) and n and k != 3), ("", 0))
                    add -= base
                if not name:
                    raise RuntimeError(f"{obj.names[i]}+{off:#x} points at something without a name")
                target = EXTERNAL | index.setdefault(name, len(index))
                outside.add(name)
            links.append((off, target, add))
        links_n += len(links)
        # The highest bit: the game may write to it (a variable with a first value). Constants with pointers can look so too, but have a name of their own.
        writes = obj.sections[i][2] & 1 and not obj.names[i].startswith((".data.rel.ro", ".rodata"))
        out += struct.pack("<III", obj.sections[i][8] | (0x8000_0000 if writes else 0), len(body), len(links)) + b"".join(struct.pack("<IIq", *x) for x in links)
        bodies.append(bytes(body))
    rows = [(EXTERNAL, 0, n, False) for n in index] + names
    out += struct.pack("<I", len(rows)) + b"".join(struct.pack("<IIBH", c, o, local, len(n.encode())) + n.encode() for c, o, n, local in rows)
    out += b"".join(bodies)
    return bytes(out), {"chunks": chunks, "outside": sorted(outside), "names": {n for _, _, n, _ in names}, "links": links_n, "bytes": sum(map(len, bodies))}


def linked(clang: Path, file: Path, obj: Object, info: dict, work: Path) -> bytes:
    """The same tables, put together by the linker: the address and the final bytes of every section, and the address given to every outside name."""
    undefined = sorted({n for n, sec, *_ in obj.symbols if n and sec == 0})
    given = {n: 0x10000000 + 16 * i for i, n in enumerate(undefined)}
    (work / "link.txt").write_text("\n".join(['--defsym="%s"=%#x' % x for x in given.items()]), "utf-8")
    p = leash.output([clang.parent / "ld.lld.exe", "-O0", "-static", "-e", "0", "--no-gc-sections", f"-Map={work / 'map.txt'}", "-o", work / "linked.elf", f"@{work / 'link.txt'}", file], work)
    if p.returncode:
        raise RuntimeError("The original does not link: " + p.stdout[:400])
    made = Object((work / "linked.elf").read_bytes())
    places = collections.defaultdict(list)
    for m in re.finditer(r"^\s*([0-9a-f]+)\s+[0-9a-f]+\s+([0-9a-f]+)\s+\d+\s+.*?:\((.+)\)$", (work / "map.txt").read_text("utf-8"), re.M):
        places[m[3]].append((int(m[1], 16), int(m[2], 16)))
    final = {n: value for n, sec, value, *_ in made.symbols if n}
    out = bytearray(struct.pack("<I", len(info["chunks"])))
    for i in info["chunks"]:
        size = obj.sections[i][5]
        spot = next((x for x in places[obj.names[i]] if x[1] == size), None)
        if not spot:
            raise RuntimeError("The linker left out " + obj.names[i])
        places[obj.names[i]].remove(spot)
        s = next(k for k in range(len(made.sections)) if made.sections[k][1] == 1 and made.sections[k][3] <= spot[0] and spot[0] + size <= made.sections[k][3] + made.sections[k][5])
        start = spot[0] - made.sections[s][3]
        out += struct.pack("<QI", spot[0], size) + made.body(s)[start:start + size]
    rows = [(n, given.get(n, final.get(n))) for n in info["outside"]]
    if lost := [n for n, at in rows if at is None]:
        raise RuntimeError("The linker does not know " + ", ".join(lost[:5]))
    return bytes(out + struct.pack("<I", len(rows)) + b"".join(struct.pack("<HQ", len(n.encode()), at) + n.encode() for n, at in rows))


# ---- which bytes belong to which card

MARK = re.compile(r'#\s*(?:line\s+)?(\d+)\s+"([^"]*)"[ \d]*$')
WORDS = re.compile(r'"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\'')


def declarations(text: str, cards: list[dict], root: Path) -> tuple[dict[str, list[tuple[str, str]]], set[str]]:
    """For each card, the top-level declarations that its lines are part of: (kind, text up to the value). Tables made of pieces in several files count for every piece."""
    want = collections.defaultdict(list)
    for c in cards:
        want[c["file"]].append((c["lines"][0], c["lines"][1], c["id"]))
        text_of = (root / c["file"]).read_text("utf-8", "replace").split("\n")[c["lines"][0] - 1:c["lines"][1]]
        says = [(i, int(m[1]), m[2]) for i, x in enumerate(text_of) if (m := re.match(r'\s*#\s*line\s+(\d+)(?:\s+"([^"]+)")?', x))]  # a generated file can name another file as its origin
        name, spans = "", {}
        for (i, first, other), after in zip(says, [*[x[0] for x in says[1:]], len(text_of)]):
            name = other or name
            if name:
                low, high = spans.get(name, (first, first))
                spans[name] = min(low, first), max(high, first + after - i)
        for name, (low, high) in spans.items():
            want[name].append((low, high, c["id"]))
    out, file, line = {c["id"]: [] for c in cards}, None, 0
    depth, head, hits, filled, body, names = 0, "", set(), False, False, set()

    def close(kind: str = "") -> None:
        nonlocal head, hits, filled, body
        clean = " ".join(head.split())
        if clean and hits:
            first = clean.split(" ", 1)[0]
            k = kind or ("none" if first in ("typedef", "extern", "_Static_assert", "__extension__") or not filled and re.match(r"(struct|union|enum)\b[^;=]*$", clean) and body
                         or not filled and ("(" in clean or re.fullmatch(r"(struct|union|enum) \w+", clean)) else "table" if filled else "variable")
            for h in hits:
                out[h].append((k, clean))
        head, hits, filled, body = "", set(), False, False

    for raw in text.split("\n"):
        if raw.startswith("#"):
            if m := MARK.match(raw.strip()):
                name = re.sub(r"\\+", "/", m[2]).removeprefix(root.as_posix() + "/").removeprefix("./")
                names.add(name)
                line, file = int(m[1]) - 1, want.get(name)
            continue
        line += 1
        if not raw.strip():
            continue
        if file:
            hits.update(i for a, b, i in file if a <= line <= b)
        for part in re.split(r"([{}();=])", WORDS.sub('""', raw)):
            if part in ("{", "("):
                if part == "{" and depth == 0:
                    body = True
                    if not filled and re.search(r"\)\s*(__attribute__.*)?$", head.strip()):
                        body = "code"
                elif part == "(" and not filled and not body:
                    head += " ("
                depth += 1
            elif part in ("}", ")"):
                depth -= 1
                if part == ")" and not filled and not body:
                    head += ") "
                if part == "}" and depth == 0 and body == "code":
                    close("code")
            elif depth and not filled and not body:
                head += part
            elif depth == 0:
                if part == ";":
                    close()
                    if file:
                        hits = set()
                elif part == "=":
                    filled = True
                elif not filled:
                    head += part
                if head.strip() and file and not hits:
                    hits.update(i for a, b, i in file if a <= line <= b)
    return out, names


def marked(text: str, cards: list[dict]) -> tuple[str, dict[str, list[tuple[str, str]]], set[str]]:
    """An assembly file with a label at both ends of every stretch that comes from a card."""
    want, spans, plain = collections.defaultdict(list), {c["id"]: [] for c in cards}, set()
    for c in cards:
        want[c["file"]].append((c["lines"][0], c["lines"][1], c["id"]))
    out, file, line, now, n, macro = [], None, 0, None, 0, 0
    for raw in text.split("\n"):
        low = raw.strip()
        here = next((i for a, b, i in file or () if a <= line <= b), None) if low else now
        if here != now and not macro:
            n += 1
            out.append(f"rom2rust_c{n}:")
            if now:
                spans[now][-1] = (spans[now][-1][0], f"rom2rust_c{n}")
            if here:
                spans[here].append((f"rom2rust_c{n}", ""))
            now = here
        out.append(raw)
        if here and not macro and re.match(r"[\w.]", low) and not re.match(r"\.(macro|set|equ)\b", low):
            plain.add(here)
        macro += bool(re.match(r"\.macro\b", low)) - bool(re.match(r"\.endm\b", low))
        if m := re.search(r'#\s*(\d+)\s+"([^"]*)"[ \d]*$', raw):
            line, file = int(m[1]), want.get(m[2].removeprefix("./"))
        else:
            line += 1
    if now:
        out.append(f"rom2rust_c{n + 1}:")
        spans[now][-1] = (spans[now][-1][0], f"rom2rust_c{n + 1}")
    return "\n".join([*out, ""]), spans, {c["id"] for c in cards if want[c["file"]] and c["file"] in text and c["id"] not in plain}


# ---- one file

def make(clang: Path, flags: list[str], root: Path, unit: str, cards: list[dict], prepare: str, keep: Path, numbers: dict[str, int] | None = None) -> dict:
    """Carry one original file over. Returns what happened to each of its cards."""
    name, main, said = unit_name(unit), root / unit, {}
    with tempfile.TemporaryDirectory(prefix="rom2rust-data-") as tmp:
        work, spans, found = Path(tmp), {}, {}
        obj = work / "unit.o"
        if unit.endswith(".c"):
            target = ["--target=x86_64-pc-windows-gnu-elf", *kit.TARGET[1:]]
            base = [clang, *target, "-w", "-iquote", main.parent, *flags, "-isystem", kit.BASE / "compat"]
            source = work / "unit.i"
            kit.ready(base, main, source, root, prepare)
            found, names = declarations((work / "unit.i").read_text("utf-8", "replace"), cards, root)
            (work / "all.c").write_text(f'#include "{source.as_posix()}"\n', "utf-8")
            p = leash.output([*base, "-O0", "-fdata-sections", "-fno-jump-tables", "-fkeep-static-consts", "-Xclang", "-fkeep-persistent-storage-variables", "-fno-asynchronous-unwind-tables", "-c", work / "all.c", "-o", obj], root)
        else:
            cpu = next((v for k, v in CONSOLE_CPU.items() if (root / k).is_file()), None)
            if not cpu:
                raise RuntimeError("The pipeline does not know which processor this assembly file is for.")
            source = main
            if prepare:
                p = leash.output([sys.executable, "-B", "-I", prepare, main, work / "unit.s", clang], root, 600)
                if p.returncode:
                    raise RuntimeError("The prepare step failed: " + p.stdout.strip()[-400:])
                source = work / "unit.s"
            text, spans, bare = marked(source.read_text("utf-8", "replace"), cards)
            (work / "all.s").write_text(text, "utf-8", newline="\n")
            p = leash.output([clang, "--target=" + cpu, "-c", work / "all.s", "-o", obj], root)
            if not p.returncode:  # numbers that another assembly file gives a name: the original's linker fills them in
                first = Object(obj.read_bytes())
                lost = {n for n, sec, *_ in first.symbols if n and sec == 0}
                if known := {n: v for n, v in (numbers or {}).items() if n in lost}:
                    (work / "all.s").write_text("".join(f".set {n}, {v}\n" for n, v in known.items()) + text, "utf-8", newline="\n")
                    p = leash.output([clang, "--target=" + cpu, "-c", work / "all.s", "-o", obj], root)
        if p.returncode:
            raise RuntimeError(kit.explain("\n".join([x for x in p.stdout.splitlines() if "error" in x][:4]) or p.stdout[:400]))
        made = Object(obj.read_bytes())
        packed, info = pack(made)
        proof = linked(clang, obj, made, info, work)
    place = {n: (sec, value) for n, sec, value, *_ in made.symbols if n}
    data = {i for i in info["chunks"]}
    empty = {n for n, (sec, _) in place.items() if 0 < sec < 0xFF00 and sec not in data and made.sections[sec][1] == 8}
    for c in cards:
        cid = c["id"]
        if unit.endswith(".s"):
            live = [(a, b) for a, b in spans[cid] if a in place]  # a label is missing when a condition in the program leaves that part out
            if any(b not in place for _, b in live):
                raise RuntimeError(f"{cid}: its end is not clear")
            size = sum(place[b][1] - place[a][1] for a, b in live if place[a][0] == place[b][0] and place[a][0] in data)
            code = any(made.sections[place[a][0]][2] & 4 and place[b][1] > place[a][1] for a, b in live)
            said[cid] = {"ok": not code, "bytes": size, "seen": bool(live) or cid in bare, "why": "it also holds machine code" if code else ""}
            continue
        rows, tables, lost = found[cid], [], []
        raw = "\n".join((root / c["file"]).read_text("utf-8", "replace").split("\n")[c["lines"][0] - 1:c["lines"][1]])
        for kind, text in rows if not any(k == "code" for k, _ in rows) else ():
            if kind in ("table", "variable"):
                words = [w for w in re.findall(r"[A-Za-z_]\w*", re.sub(r"__attribute__\s*\(.*?\)\)|\[.*?\]", " ", text))]
                hit = next((w for w in reversed(words) if w in info["names"]), None)
                if hit:
                    tables.append(hit)
                elif not any(w in empty or w in place for w in words):
                    lost.append(text[:80])
        code = 0  # a data card has no functions of its own. When it stands inside one, its tables are that function's private ones.
        if any(k == "code" for k, _ in rows):
            inside = {n.split(".")[1]: n for n in info["names"] if re.fullmatch(r"\w+\.\w+", n)}
            tables = [inside[w] for w in dict.fromkeys(re.findall(r"\b\w+\b", raw)) if w in inside]
            code = 0 if tables else 1
        size = sum(next((s for n, _, _, s, *_ in made.symbols if n == t), 0) for t in dict.fromkeys(tables))
        own = re.sub(r"/\*.*?\*/|//[^\n]*|^[ \t]*#(?:\\\n|[^\n])*", " ", raw, flags=re.S | re.M).strip()  # what is left without comments and macros
        said[cid] = {"ok": not lost and not code, "bytes": size, "seen": bool(rows) or not own and c["file"] in names, "tables": list(dict.fromkeys(tables))[:50],
                     "why": f"it also holds {code} function(s)" if code else "not found in the compiled file: " + "; ".join(lost[:3]) if lost else ""}
    if info["chunks"]:
        keep.mkdir(parents=True, exist_ok=True)
        (keep / (name + ".bin")).write_bytes(packed)
        (keep / (name + ".proof")).write_bytes(proof)
    return {"unit": unit, "cards": said, "bytes": info["bytes"], "links": info["links"], "file": bool(info["chunks"]), "outside": info["outside"],
            "numbers": {n: v for n, sec, v, *_ in made.symbols if sec == 0xFFF1 and n} if unit.endswith(".s") else {}}


# ---- the Rust side

def _outside(packed: bytes) -> tuple[set[str], set[str]]:
    """The names that a packed file needs from elsewhere, and those it gives to everybody."""
    (_, count), at, used = struct.unpack_from("<II", packed, 4), 12, set()
    for _ in range(count):
        links = struct.unpack_from("<III", packed, at)[2]
        used |= {t & 0x7FFFFFFF for i in range(links) if (t := struct.unpack_from("<I", packed, at + 16 + 16 * i)[0]) >> 31}
        at += 12 + 16 * links
    (count,), at, names = struct.unpack_from("<I", packed, at), at + 4, []
    for _ in range(count):
        chunk, _, local, size = struct.unpack_from("<IIBH", packed, at)
        names.append((packed[at + 11:at + 11 + size].decode("utf-8"), chunk >> 31, local))
        at += 11 + size
    return {names[i][0] for i in used}, {n for n, out, local in names if not out and not local}


def _code(project: Path, units: list[str], variables: set[str], lost: list[str] | None = None) -> list[str]:
    """`lost` gets the names that nothing in the port answers to: the tables hold a null pointer there.
    Where the tables' pointers to functions and variables lead in the port. Call this again when more functions have a port."""
    src, ports = project / "src", collections.defaultdict(list)
    for f in sorted(src.glob("port_*.rs")):
        text = f.read_text("utf-8")
        # Its first line in the original, from the comment above it: a private function is only for its own file.
        private = set(re.findall(r"^// The original, line \d+:\n//\s+(?=[^\n(]*\bstatic\b)[^\n(]*?(\w+)\(", text, re.M))
        for n in re.findall(r'^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\(', text, re.M):
            ports[n.removeprefix("r#")].append((f.stem, n, n.removeprefix("r#") in private))
    text = lambda name: (src / name).read_text("utf-8") if (src / name).is_file() else ""
    calls = set(re.findall(r"^// ITEM (\w+)\npub unsafe extern", text("c_calls.rs"), re.M))
    # The project's own files, and the console from `rom2rust console`, come first.
    by_hand = {n: f.parent.name if f.stem == "mod" else f.stem for f in [*sorted(src.glob("*/mod.rs")), *sorted(src.glob("*.rs"))] if not f.name.startswith(("port_", "c_")) for n in re.findall(r'^pub unsafe extern "C-unwind" fn (\w+)', f.read_text("utf-8"), re.M)}
    way = ways(project)
    packed = {u: _outside((src / "data" / (u + ".bin")).read_bytes()) for u in units}
    given, lines = set().union(*(x[1] for x in packed.values())), {}
    for unit, (used, _) in packed.items():
        for n in sorted(used - given):
            own = [x for x in ports[n] if re.fullmatch(rf"port_{re.escape(unit)}_\d+\w*", x[0])]
            others = ports[n] if len(ports[n]) == 1 else [x for x in ports[n] if not x[2]]
            at = f"{by_hand[n]}::{n}" if n in by_hand else f"{own[0][0]}::{own[0][1]}" if own else f"c_calls::{n}" if n in calls else f"{others[0][0]}::{others[0][1]}" if len(others) == 1 else ""
            if at.startswith("port_"):
                at = f"c_calls::{way[tuple(at.split('::'))]}" if tuple(at.split("::")) in way else at
            if at:
                who = f'"{unit}"' if own and n not in by_hand else "_"
                lines[who, n] = f'        ({who}, "{n}") => (crate::{at} as *const () as usize, 0),\n'
            elif n in variables:
                lines["_", n] = f'        (_, "{n}") => (crate::c_globals::{n}.get() as usize, long(crate::c_globals::{n}.get())),\n'
            elif lost is not None:
                lost.append(n + (f" (in {', '.join(x[0] for x in ports[n])}: which one?)" if ports[n] else ""))
    return [x for _, x in sorted(lines.items(), key=lambda x: (x[0][0] == "_", x[0]))]


def ways(project: Path) -> dict[tuple[str, str], str]:
    """The name in c_calls.rs of each function that other files call: by the file and name of its port."""
    calls = project / "src/c_calls.rs"
    text = calls.read_text("utf-8") if calls.is_file() else ""
    return {(m[2], m[3].removeprefix("r#")): m[1] for m in re.finditer(r'^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\([^{]*\{\n(?:(?!^\}).*\n)*?    crate::(port_\w+)::((?:r#)?\w+)\([^\n]*\n\}', text, re.M)}


def one_address(project: Path) -> int:
    """A function has one address: that of the way to it in c_calls.rs. Other files and the tables use that one. If its own file gave its real
    address, a program that looks for "the task that runs this function" would not find it. Returns how many files changed."""
    way, files = ways(project), 0
    for f in (project / "src").glob("port_*.rs"):
        text = f.read_text("utf-8")
        own = {n: way[f.stem, n] for n in re.findall(r'^pub unsafe extern "C-unwind" fn (?:r#)?(\w+)', text, re.M) if (f.stem, n) in way}
        if not own:
            continue
        one = lambda m: m[0] if m[1] not in own or "//" in m.string[m.string.rfind("\n", 0, m.start()) + 1:m.start()] else f"crate::c_calls::{own[m[1]]}{m[2]}"
        new = re.sub(r"(?<![\w:.#])(\w+)( as (?:\*const \(\) as )?usize\b)", one, text)
        if new != text:
            f.write_text(new, "utf-8", newline="\n")
            files += 1
    return files


def install(project: Path, keep: Path, lost: list[str] | None = None) -> list[str]:
    """Put the packed files, the reader and the test in the Rust project."""
    units = sorted(p.stem for p in keep.glob("*.bin"))
    crate = re.search(r'^\s*name\s*=\s*"([^"]+)"', (project / "Cargo.toml").read_text("utf-8"), re.M)[1].replace("-", "_")
    for folder in ("src/data", "original", "tests"):
        (project / folder).mkdir(parents=True, exist_ok=True)
    for u in units:
        for a, b in ((keep / (u + ".bin"), project / "src/data" / (u + ".bin")), (keep / (u + ".proof"), project / "original" / (u + ".proof"))):
            if not b.is_file() or b.read_bytes() != a.read_bytes():
                b.write_bytes(a.read_bytes())
    common, test = RUNTIME.read_text("utf-8").split("// ---- TEST ----\n")
    globals_ = project / "src/c_globals.rs"
    # a private variable whose name several files use says which file it is from
    names = dict(sorted((n, f"{unit_name(file)}:{own}" if file else n) for own, file, n in re.findall(r"^// ITEM \w+\n/// C: [^\n]*?(?:, (\w+) of ([\w/.-]+))?\npub static (\w+): Global<", globals_.read_text("utf-8"), re.M))) if globals_.is_file() else {}
    one_address(project)
    code = _code(project, units, set(names), lost)
    if not globals_.is_file():  # only tables so far, no variables. rom2rust console asks for them to be written again
        common = common.replace("crate::c_globals::room(c.bytes.len() + 16, 16, 1) as usize", "Box::leak(vec![0u128; c.bytes.len() / 16 + 1].into_boxed_slice()).as_mut_ptr() as usize")
    text = common + "\nstatic UNITS: &[(&str, &[u8])] = &[\n" + "".join(f'    ("{u}", include_bytes!("data/{u}.bin")),\n' for u in units) + "];\n"
    text += "\n/// Connect the variables of c_globals.rs to their starting values. Call this once, before the program starts.\npub fn connect() {\n" \
        + "".join(f'    if let Some(at) = find("{own}") {{ crate::c_globals::{n}.bind(at.cast()); }}\n' for n, own in ((n, own.replace("__", ".", 1) if own == n and "__" in own else own) for n, own in names.items())) + "}\n" \
        + "\n/// A function or variable of the port that a table leads to, and how long it is. A private function belongs to its own file.\n#[allow(unreachable_patterns)]\nfn code(unit: &str, name: &str) -> Option<(usize, usize)> {\n    Some(match (unit, name) {\n" + "".join(code) \
        + "        _ => return None,\n    })\n}\n"
    (project / "src/c_data.rs").write_text(text, "utf-8", newline="\n")
    (project / "tests/original_data.rs").write_text(test.replace("CRATE", crate) + "".join(f'\n#[test]\nfn {u}() {{ check("{u}", include_bytes!("../original/{u}.proof")); }}\n' for u in units), "utf-8", newline="\n")
    lib = project / "src/lib.rs"
    if "pub mod c_data;" not in (text := lib.read_text("utf-8")):
        head = re.match(r"(?:\s*(?://![^\n]*|#!\[[^\n]*\])\n)*", text)[0]
        lib.write_text(head + "pub mod c_data;\n" + text[len(head):], "utf-8", newline="\n")
    return units


def prove(project: Path) -> dict[str, str]:
    """Run the test. The result of each unit: "" when it matches."""
    p = leash.output(["cargo", "test", "--offline", "--test", "original_data"], project, 900)
    found = {m[1]: "" if m[2] == "ok" else "differs from the original" for m in re.finditer(r"^test (\w+) \.\.\. (ok|FAILED)", p.stdout, re.M)}
    if not found:
        raise RuntimeError("The data test did not run:\n" + "\n".join([x for x in p.stdout.splitlines() if x.startswith("error")][:5]) + p.stdout[-600:])
    for m in re.finditer(r"^---- (\w+) stdout ----\n(.*?)(?=^---- |\nfailures:)", p.stdout, re.M | re.S):
        found[m[1]] = " ".join(m[2].split())[:400]
    return found
