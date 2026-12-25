"""Values from the real game, for functions that random inputs do not get through.

The folder WORK_FOLDER/inputs/game holds the original program built from the same source, with its types (`game.elf`), and the memory of it at some moments:
one folder for each, or for a whole play-through, as `rom2rust emulate game.gba --ram --out WORK_FOLDER/inputs/game/NAME --at 600,3600` writes them.
The debugger that comes with the compiler of the old console (`gdb.txt` holds its path) prints the variables. Its text is almost C, so the comparison can start from it:
the C compiler for this PC then puts everything in its place, also where addresses have 8 bytes instead of 4."""
import copy
import re
import struct
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import leash

AREAS = {"ewram": 0x02000000, "iwram": 0x03000000}
ROUNDS, ROOMS, MOST, LONGEST, MOMENTS = 5, 80, 400_000, 8192, 12  # how deep pointers are followed, how many of them, the longest value in characters, the longest list in bytes
TOKEN = re.compile(r'\s*(?:(?P<text>"(?:[^"\\]|\\.)*"(?:\.\.\.)?)|(?P<at>(?:\([^()]*(?:\([^()]*\)[^()]*)*\) )?@?0x[0-9a-f]+)(?: <(?P<name>[^<>]*)>)?(?: (?P<said>u?"(?:[^"\\]|\\.)*"(?:\.\.\.)?))?'
                   r"|(?P<number>-?\d+(?:\.\d+)?(?:e[-+]?\d+)?)(?: '(?:[^'\\]|\\.)+')?|(?P<odd>\((?:\w+ \| )*unknown: 0x[0-9a-f]+\)|\((?:\w+(?: \| )?)+\))|(?P<word>\w+)(?P<is> = )?|(?P<sign>[{},]))")


def moments(folder: Path) -> list[Path]:
    """The memory of the game at some moments: the beginnings of the names, such as FOLDER/title/000600."""
    return sorted({p.with_name(p.name[:-len(".ewram.bin")]) for p in folder.rglob("*.ewram.bin")})


def of(inputs: str) -> Path | None:
    """The folder with the real game, when there is one."""
    folder = next((x / "game" for x in Path(inputs).parents if x.name == "inputs"), None) if inputs else None
    return folder if folder and all((folder / n).is_file() for n in ("game.elf", "gdb.txt")) and moments(folder) else None


def _file(moment: Path, out: Path) -> Path:
    """The memory as a program file, which is what the debugger reads."""
    parts = [(n, at, moment.with_name(f"{moment.name}.{n}.bin").read_bytes()) for n, at in AREAS.items() if moment.with_name(f"{moment.name}.{n}.bin").is_file()]
    names = b"\0" + b"".join(b"." + n.encode() + b"\0" for n, _, _ in parts) + b".names\0"
    body, rows, at = b"", [bytes(40)], 52
    for n, where, data in parts:
        rows.append(struct.pack("<10I", names.index(b"." + n.encode()), 1, 3, where, at + len(body), len(data), 0, 0, 4, 0))
        body += data
    rows.append(struct.pack("<10I", names.index(b".names"), 3, 0, 0, at + len(body), len(names), 0, 0, 1, 0))
    body += names + bytes(-len(names) % 4)
    out.write_bytes(b"\x7fELF\1\1\1".ljust(16, b"\0") + struct.pack("<HHIIIIIHHHHHH", 2, 40, 1, 0, 0, at + len(body), 0x05000000, 52, 32, 0, 40, len(rows), len(rows) - 1) + body + b"".join(rows))
    return out


def tree(text: str):
    """What the debugger printed, as lists of (field or None, value). A value is a list, a number, a text, or an address: ("at", number, name)."""
    at, root, stack, field = 0, [], [], None
    here = root
    while at < len(text):
        m = TOKEN.match(text, at)
        if not m or m.end() == at:
            raise ValueError("cannot read " + text[at:at + 60])
        at = m.end()
        if m["is"]:
            field = m["word"]
            continue
        if m["sign"] == "{":
            new = []
            here.append((field, new))
            stack.append(here)
            here, field = new, None
            continue
        if m["sign"] == "}":
            here = stack.pop()
            continue
        if m["sign"]:
            continue
        if m["at"]:
            value = ("at", int(m["at"].split("0x")[-1], 16), m["name"] or "")
        elif m["odd"]:
            value = re.sub(r"unknown: ", "", m["odd"])
        else:
            value = (m["text"] or "").removesuffix("...") or m["number"] or m["word"]
        here.append((field, value))
        field = None
    if len(root) != 1:
        raise ValueError("not one value")
    return root[0][1]


class Real:
    def __init__(self, folder: Path, work: Path, functions: set[str], variables: dict[str, bool], words: set[str]):
        """What the C file knows: its functions, its variables (and whether each is a list), and all words in it."""
        self.elf, self.work, self.functions, self.variables, self.words = folder / "game.elf", work, functions, variables, words
        self.gdb = (folder / "gdb.txt").read_text("utf-8").strip()
        self.moments = [_file(m, work / f"moment{i}.elf") for i, m in enumerate(moments(folder)[:MOMENTS])]

    def ask(self, moment: Path, questions: list[str]) -> list[str]:
        """What the debugger says to each. An error is an empty answer."""
        lines = ["set confirm off", "set width 0", "set print elements unlimited", "set print repeats unlimited", "set max-value-size unlimited",
                 f'exec-file "{moment.as_posix()}"', f'add-symbol-file "{self.elf.as_posix()}"']
        for k, q in enumerate(questions):
            lines += [f"echo \\n@@{k}\\n", q]
        p = leash.run([self.gdb, "-nx", "-q"], input="\n".join([*lines, "echo \\n@@end\\n", ""]), capture_output=True, encoding="utf-8", errors="replace", timeout=120)
        out = [""] * len(questions)
        for part in p.stdout.split("\n@@")[1:]:
            k, _, text = part.partition("\n")
            if k.strip().isdigit():
                out[int(k)] = text.replace("(gdb) ", "").strip()
        return out

    def _value(self, v, path: str, found: list) -> str:
        """The C text of a value. Addresses that are not constants stay 0 there and are added to `found`."""
        if isinstance(v, list):
            out, named = [], any(f for f, _ in v)
            for i, (field, x) in enumerate(v):
                inside = f"{path}.{field}" if field else path if named else f"{path}[{i}]"  # a union without a name belongs to the struct around it
                out.append((f".{field} = " if field else "") + self._value(x, inside, found))
            return "{" + ", ".join(out) + "}"
        if isinstance(v, tuple):
            if v[1] and v[2] in self.functions:
                return v[2]
            if v[1]:
                found.append((path, v[1], v[2]))
            return "0"
        if v in ("true", "false"):
            return str(int(v == "true"))
        return v if not re.match(r"[A-Za-z_(]", v) or all(w in self.words or w.startswith("0x") for w in re.findall(r"\w+", v)) else "0"

    def moment(self, k: int, wanted: list[str]) -> dict[str, str]:
        """C statements that give these variables the values they have at this moment."""
        out, seen, rooms = {}, {}, 0
        asked = [(g, g, f"output {g}") for g in wanted]
        for depth in range(ROUNDS):
            next_, found = [], []
            for (g, path, _), said in zip(asked, self.ask(self.moments[k], [q for _, _, q in asked])):
                try:
                    v = tree(said) if said and len(said) < MOST else None
                except ValueError:
                    v = None
                if v is None:
                    continue
                places: list = []
                if depth == 0:
                    text = self._value(v, path, places)
                    out[g] = f"{{ static const __typeof__({g}) v = {text}; memcpy((void *)&{g}, &v, sizeof v); }}"
                else:
                    raw, n = path.startswith("("), len(v) if isinstance(v, list) else self.sizes[path]
                    text = self._value(v, path, places)
                    one = "unsigned char" if raw else f"__typeof__(*{path})"
                    at = self.owner[path]
                    out[g] += f"\n{{ static const {one} v[{n}] = {text}; void *p = rom2rust_room(sizeof v); memcpy(p, v, sizeof v); *(void **)&{at} = p; }}"
                found += [(g, *x) for x in places]
            if not found or depth == ROUNDS - 1:
                break
            new = []
            for g, path, at, name in found:
                base, _, off = name.partition("+")
                if at in seen:
                    out[g] += f"\n*(void **)&{path} = *(void **)&{seen[at]};" if seen[at].partition(".")[0].partition("[")[0].partition("-")[0] == path.partition(".")[0].partition("[")[0].partition("-")[0] else ""
                elif base in self.variables and (not off or self.variables[base]):
                    new.append((g, path, at, base, int(off or 0)))
                elif rooms < ROOMS:
                    rooms += 1
                    seen[at] = path
                    new.append((g, path, at, "", 0))
            questions = [q for _, path, at, base, _ in new for q in ([f"output sizeof({base}[0])", "echo", "echo"] if base else
                         [f"ptype {path}", f"output sizeof(*{path})", f"output/u (*(unsigned short *){at - 14:#x} == 0xa3a3) * *(unsigned int *){at - 12:#x}"])]
            answers = iter(self.ask(self.moments[k], questions))
            self_sizes, self_owner = {}, {}
            for g, path, at, base, off in new:
                kind, size, heap = next(answers), next(answers), next(answers)
                if base:
                    if not off:
                        out[g] += f"\n*(void **)&{path} = (void *)&{base};"
                    elif kind.isdigit() and off % int(kind) == 0:
                        out[g] += f"\n*(void **)&{path} = (void *)&{base}[{off // int(kind)}];"
                    continue
                if not size.isdigit() or not int(size) or re.match(r"type = [^{]*\(\*", kind):  # a function that this file does not know
                    continue
                size, heap = int(size), int(heap) if heap.isdigit() else 0
                n = max(1, min(LONGEST, heap) // size) if heap else 64 if size == 1 else 1
                raw = bool(re.search(r"\bvoid \*$", kind))
                to = f"(unsigned char *){at:#x}" if raw else path
                self_sizes[to], self_owner[to] = n, path
                next_.append((g, to, f"output *({to})@{n}"))
            self.sizes, self.owner = self_sizes, self_owner
            asked = next_
            if not asked:
                break
        return out

    def functions_with(self, names: dict[str, list[str]]) -> tuple[str, set[str]]:
        """For each function, given with the variables it uses: C that starts it from one of the moments, or now and then from random values as before."""
        wanted = sorted({g for used in names.values() for g in used})
        with ThreadPoolExecutor(6) as pool:
            said = list(pool.map(lambda k: Real.moment(copy.copy(self), k, wanted), range(len(self.moments))))
        text = [f"static void rom2rust_real{k}_{g}(void) {{ {body} }}" for k, all_ in enumerate(said) for g, body in all_.items()]
        done = set()
        for f, used in names.items():
            ways = [" ".join(f"rom2rust_real{k}_{g}();" for g in used if g in all_) for k, all_ in enumerate(said)]
            if any(ways):
                done.add(f)
                text.append(f"static void rom2rust_real_{f}(void) {{ switch (rom2rust_below({len(ways) + 1})) {{ " + " ".join(f"case {k}: {way} break;" for k, way in enumerate(ways)) + " } }")
        return "\n".join(text) + "\n", done
