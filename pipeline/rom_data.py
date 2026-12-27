"""The data of a GBA ROM: pictures, maps, colours, sound, text and tables. No model and no knowledge of the game.

1. follow: from the code through all tables to every piece of data that is used.
2. watch: the emulator plays by itself and notes what the game does with each piece.
3. unpack: functions of the game that read pieces are tried on them. One that turns them into bigger, complete blocks is the game's unpacker, and then it unpacks all others.
4. name: pieces nobody saw in use get the kind of those that stand in the same place of the same sort of table, begin the same or look the same. What a function only reads
   gets its kind from that function: the notes of the music never reach the speaker, but the sound program reads them.
5. cards: the whole ROM behind the code is cut into ranges. A range that nobody understands is a card too: "unknown"."""
import bisect
import collections
import functools
import json
import math
import random
import re
import shutil
import struct
import subprocess
import tempfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import common, leash

READ, TILES, MAP, SPRITES, COLOURS, SOUND, PLACES, HARDWARE, MEMORY, COPIED = (1 << i for i in range(10))  # as in headless/gba/watch.h
KINDS = {TILES: "tiles", MAP: "maps", SPRITES: "sprites", COLOURS: "colours", SOUND: "sound", PLACES: "positions"}
GROUPS = {"tiles": "Backgrounds", "bitmap": "Backgrounds", "animation": "Animations", "maps": "Backgrounds", "sprites": "Sprites", "colours": "Colours", "sound": "Sound", "positions": "Positions", "text": "Text", "table": "Tables", "copied": "Code in fast memory", "unknown": "Unknown data"}
RUNS, FRAMES = 6, 14400  # how often the emulator plays, and how long: 4 minutes of the game each
STEPS = 3_000_000  # instructions that a trial call gets. A wrong guess often never ends
CARD = 0x4000  # bytes of the ROM in one card, unless one piece alone is bigger


class Rom:
    def __init__(self, folder: Path, rom: bytes, base: int = 0x08000000):
        self.rom, self.base, self.folder = rom, base, folder
        end = len(rom)
        while end and rom[end - 1] == rom[-1] and rom[-1] in (0, 255):
            end -= 1
        self.end = base + (end + 3 & ~3)  # what follows is empty
        self.words = struct.unpack(f"<{(self.end - base) // 4}I", rom[:self.end - base].ljust(self.end - base, b"\0"))
        self.code = sorted((int(a, 16), int(b, 16) + 1) for row in (folder / "functions.tsv").read_text("utf-8").splitlines() for a, b in (r.split("-") for r in row.split("\t")[3].split(",")) if int(a, 16) >= base)
        self.first = [a for a, _ in self.code]

    def word(self, a: int) -> int:
        return self.words[a - self.base >> 2]

    def inside(self, a: int) -> bool:
        return self.base <= a < self.end

    def is_code(self, a: int) -> bool:
        i = bisect.bisect_right(self.first, a) - 1
        return i >= 0 and a < self.code[i][1]

    def bytes(self, a: int, b: int) -> bytes:
        return self.rom[a - self.base:b - self.base]


def follow(r: Rom, packed: dict[int, int]) -> list[int]:
    """The first address of every piece. `packed`: {first: end} of blocks that are known to be packed: what looks like an address in there is none."""
    named = {int(x, 16) for x in re.findall(r"\b[cm]:(\w+):4\b", (r.folder / "pcode.tsv").read_text("utf-8")) if len(x) == 7}
    pool = {a for a in named if r.inside(a) and not r.is_code(a)}
    known = pool | {x for a in pool if a % 4 == 0 and r.inside(x := r.word(a)) and not r.is_code(x & ~1)}
    first = sorted(packed)
    def hidden(a):
        i = bisect.bisect_right(first, a) - 1
        return i >= 0 and first[i] < a < packed[first[i]]
    known = {a for a in known | set(packed) | {b for b in packed.values() if b < r.end and not r.is_code(b)} if not hidden(a)}  # what follows a packed block can hold addresses too
    todo = set(known)
    while todo:
        order, new = sorted(known), set()
        for a in todo - packed.keys():
            i = bisect.bisect_right(order, a)
            low, high = a + 3 & ~3, (order[i] if i < len(order) else r.end) & ~3
            values = r.words[low - r.base >> 2:high - r.base >> 2]
            at = {k for k, x in enumerate(values) if r.inside(x) and not r.is_code(x & ~1)}
            for k in at:  # in pictures and sound, one number of 500 looks like an address: believe it only in a table
                if len(at) * 6 >= len(values) or any(k + d in at and (k + 2 * d in at or k - d in at) or k - d in at and k - 2 * d in at for d in range(1, 17)):
                    if values[k] not in known and not hidden(values[k]):
                        new.add(values[k])
        known |= new
        todo = new
    return sorted(known)


# ---- With the emulator ----

def _buttons(seed: int) -> str:
    """Somebody who does not know the game: through the menus first, then around."""
    r, rows = random.Random(seed), []
    for at in range(300, 2400 + 600 * seed, 60):
        rows += [f"{at} {('START', 'A')[at // 60 % 2]}", f"{at + 6} -"]
    while (at := at + r.randint(8, 70)) < FRAMES:
        rows.append(f"{at} {r.choice(['LEFT', 'RIGHT', 'UP', 'DOWN', 'LEFT', 'RIGHT', 'UP', 'DOWN', 'A', 'A', 'B', 'L', 'R', 'A+RIGHT', 'B+LEFT', '-', 'START'])}")
    return "\n".join(rows)


def _play(rom: Path, out: Path, frames: int, *more, limit: float = 300) -> None:
    done = leash.output([common.EMULATORS[".gba"], rom, "--out", out, "--frames", frames, "--no-sound", *more], timeout=limit)
    if done.returncode not in (0, 3):  # 3: the game crashed, which still shows something
        raise RuntimeError("The emulator cannot play this ROM: " + done.stdout[-300:])


def watch(rom: Path, runs: int = RUNS, frames: int = FRAMES) -> list[tuple[int, int, int, set[int]]]:
    """(first, end, uses, instructions that read it) from several games played at the same time."""
    uses, readers = {}, collections.defaultdict(set)
    with tempfile.TemporaryDirectory(prefix="rom2rust-watch-") as tmp:
        def one(seed):
            keys = Path(tmp, f"{seed}.txt")
            keys.write_text(_buttons(seed), "utf-8")
            _play(rom, Path(tmp, str(seed)), frames, "--input", keys, "--watch")
            return (Path(tmp, str(seed), "watch.tsv")).read_text("utf-8").splitlines()
        with ThreadPoolExecutor(3) as pool:
            for rows in pool.map(one, range(runs)):
                for a, b, use, reader in (map(functools.partial(int, base=16), row.split("\t")) for row in rows):
                    for w in range(a, b, 4):
                        uses[w] = uses.get(w, 0) | use
                        readers[w].add(reader)
    out = []
    for a in sorted(uses):
        if out and out[-1][1] == a and out[-1][2] == uses[a] and out[-1][3] == readers[a]:
            out[-1][1] = a + 4
        else:
            out.append([a, a + 4, uses[a], readers[a]])
    return [tuple(x) for x in out]


def snapshot(rom: Path, to: Path) -> None:
    """The memory of the game after two minutes, in which somebody presses START and A in turns. The recorder starts functions from there: with empty memory many end at once or go astray. One that is there stays."""
    if any(to.glob("*.ewram.bin")):
        return
    with tempfile.TemporaryDirectory(prefix="rom2rust-snapshot-") as tmp:
        keys = Path(tmp, "keys.txt")
        keys.write_text("".join(f"{f} {'A' if f // 60 % 2 == 0 else 'START'}\n{f + 6} -\n" for f in range(300, 7200, 60)), "utf-8")
        _play(rom, Path(tmp, "out"), 7201, "--input", keys, "--ram", "--at", 7200)
        to.mkdir(parents=True, exist_ok=True)
        for file in Path(tmp, "out").glob("*.bin"):
            shutil.copy2(file, to)


def call(rom: Path, calls: list[tuple[int, ...]]) -> list[dict]:
    """What functions of the game do with chosen arguments, after the game has started."""
    by = collections.defaultdict(list)
    for c in calls:
        by[c[0]].append(c)
    if len(by) > 1:  # a function with senseless arguments can stop the emulator itself, for example by what it writes to the hardware. Then only that function is out
        def alone(own):
            try:
                return _call(rom, own, 30 + sum(c[5] for c in own) / 1_000_000)
            except subprocess.TimeoutExpired:
                return [{"ok": False, "read": (0, 0), "at": 0, "whole": False, "data": b""} for _ in own]
        with ThreadPoolExecutor(3) as pool:
            done = {f: iter(rows) for f, rows in zip(by, pool.map(alone, by.values()))}
        return [next(done[c[0]]) for c in calls]
    if len(calls) > 200:  # three emulators at the same time
        part = -(-len(calls) // 3)
        with ThreadPoolExecutor(3) as pool:
            return [x for some in pool.map(lambda i: _call(rom, calls[i:i + part]), range(0, len(calls), part)) for x in some]
    return _call(rom, calls) if calls else []


def _call(rom: Path, calls: list[tuple[int, ...]], limit: float = 300) -> list[dict]:
    with tempfile.TemporaryDirectory(prefix="rom2rust-try-") as tmp:
        Path(tmp, "calls.txt").write_text("\n".join(" ".join(f"{x:x}" for x in c) for c in calls), "utf-8")
        _play(rom, Path(tmp, "out"), 300, "--try", Path(tmp, "calls.txt"), limit=limit)
        data, at, out = Path(tmp, "out/tries.bin").read_bytes(), 0, []
        for row in Path(tmp, "out/tries.tsv").read_text("utf-8").splitlines():
            state, *numbers = row.split("\t")
            _, low, high, start, end, count, _ = (int(x, 16) for x in numbers)
            out.append({"ok": state == "ok", "read": (low, high), "at": start, "whole": count == end - start, "data": data[at:at + end - start]})
            at += end - start
    return out


def unpackers(r: Rom, rom: Path, pieces: list[int], seen, known: dict[int, dict]) -> list[dict]:
    """Which functions unpack, how they are called, and how a packed piece begins: {function, order, skip, size: place of the unpacked size or None, same: {place: number}}."""
    size = dict(zip(pieces, [*pieces[1:], r.end]))
    starts, by = sorted(known), collections.defaultdict(set)
    for a, b, use, readers in seen:
        i = bisect.bisect_right(pieces, a) - 1
        for pc in sorted(readers) if i >= 0 and size[pieces[i]] - pieces[i] >= 12 and use & MEMORY | use & TILES else ():
            k = bisect.bisect_right(starts, pc) - 1
            if k >= 0 and pc - starts[k] < 0x800:
                by[starts[k]].add(pieces[i])
    odd = lambda f: f | known[f]["thumb"]
    def attempt(ways, most, steps):
        tries = [(way, p) for way in ways for p in some[way[0]][:most]]
        results = call(rom, [(odd(f), *((0x02000000, p + skip) if order == 0 else (p + skip, 0x02000000)), 0, 0, steps) for (f, order, skip), p in tries])
        good = collections.defaultdict(list)
        for ((f, order, skip), p), x in zip(tries, results):
            fine = x["ok"] and x["whole"] and x["at"] == 0 and x["read"][0] in range(p + skip, p + skip + 4) and len(x["data"]) > x["read"][1] - p and len(x["data"]) >= 32
            good[f, order, skip].append((p, x if fine else None))
        return good
    some = {}
    for f, read in by.items():
        read = sorted(p for p in read if p % 4 == 0)
        if len(read) >= 3:
            some[f] = random.Random(1).sample(read, min(len(read), 24))
    first = attempt([(f, order, skip) for f in some for order in (0, 1) for skip in (0, 4, 8, 12)], 4, STEPS // 6)
    good = attempt([way for way, rows in first.items() if sum(bool(x) for _, x in rows) >= 2], 24, STEPS)
    found = []
    for (f, order, skip), rows in good.items():
        ok = [(p, x) for p, x in rows if x]
        if len(ok) < 3 or len(ok) * 10 < len(rows) * 6 or len({x["data"] for _, x in ok}) * 2 < len(ok):  # the same result for everything is no unpacking
            continue
        heads = [([r.word(p + i) for i in range(0, max(skip, 4), 4)], len(x["data"])) for p, x in ok]
        size = {(i, shift): [h for h, n in heads if h[i] >> shift == n] for i in range(len(heads[0][0])) for shift in (0, 8)}
        place, heads = max(size.items(), key=lambda x: len(x[1]))
        # A few pieces of something else can unpack to nonsense. Without the size, a wrong place cannot be told from a right one.
        # A game can also have a second kind of packed block, without a size (`unsized`): then many different sizes that are all exact are proof enough.
        exact = len(heads) >= 8 and len({h[place[0]] >> place[1] for h in heads}) >= 5 and len(heads) * 3 >= len(ok)
        if len(heads) < 3 or len(heads) * 10 < len(ok) * 7 and not exact:
            continue
        same = {i: heads[0][i] for i in range(len(heads[0])) if i != place[0] and len({h[i] for h in heads}) == 1}
        if place[1]:
            same[place[0]] = heads[0][place[0]] & 255
        found.append({"function": odd(f), "order": order, "skip": skip, "size": place[0], "shift": place[1], "same": same, "worked": len(heads)})
    return sorted(found, key=lambda u: -u["worked"])


def _with(r: Rom, packed: dict[int, dict]) -> list[int]:
    """The pieces when these are packed. What follows a packed block is a piece of its own."""
    pieces = {*follow(r, {p: x["end"] for p, x in packed.items()}), *(x["end"] for x in packed.values() if x["end"] < r.end)}
    return sorted(pieces - _strays(r, pieces - packed.keys()))


def _rows(pieces: set[int], least: int = 12) -> list[tuple[int, int, int]]:
    """Where many pieces of the same size lie end to end: (first, end, size). A few of them may be cut by another address."""
    order, out, done = sorted(pieces), [], 0
    sizes = [n for n, k in collections.Counter(b - a for a, b in zip(order, order[1:])).most_common(16) if n >= 64 and k >= least]
    for a, b in zip(order, order[1:]):
        if a >= done and b - a in sizes:
            end = a
            while end in pieces:
                end += b - a
            if (end - a) // (b - a) > least:
                done = end - (b - a)  # what begins at the last address can have any size
                out.append((a, done, b - a))
    return out


def _strays(r: Rom, pieces: set[int]) -> set[int]:
    """In a row of equal pieces, an address in the middle of one is a number that only looks like it: when it stands alone, not in a table, and the code does not name it."""
    order, out, at = sorted(pieces), set(), None
    for first, end, size in _rows(pieces):
        inner = [p for p in order[bisect.bisect_left(order, first):bisect.bisect_left(order, end)] if (p - first) % size]
        if not inner or len(inner) * 4 > (end - first) // size:
            continue
        if at is None:
            at = collections.defaultdict(list)
            for i, x in enumerate(r.words):
                if x in pieces:
                    at[x].append(i)
        near = lambda i: any(r.words[j] in pieces for j in range(max(0, i - 4), min(len(r.words), i + 5)) if j != i)
        out |= {p for p in inner if at[p] and not any(r.base + 4 * i < _behind(r) or near(i) for i in at[p])}
    return out


# ---- What needs no function of the game: the formats that the BIOS unpacks, and animation files ----

def _huffman(b: bytes, bits: int, size: int) -> tuple[bytes, int] | None:
    root, at, out, word, n = 5, 4 + (b[4] + 1) * 2, bytearray(), 0, 0
    tree, pos = at, root
    while len(out) < size:
        row = struct.unpack_from("<I", b, at)[0]
        at += 4
        for i in range(31, -1, -1):
            bit = row >> i & 1
            to = (pos & ~1) + (b[pos] & 63) * 2 + 2 + bit
            if to >= tree:
                return None
            if not b[pos] & (0x40 if bit else 0x80):
                pos = to
                continue
            if b[to] >> bits:
                return None
            word, n, pos = word | b[to] << n, n + bits, root
            if n == 32:
                out += struct.pack("<I", word)
                word = n = 0
                if len(out) >= size:
                    break
    return bytes(out[:size]), at


def _bios_once(b: bytes) -> tuple[bytes, int] | None:
    """One step of the BIOS: (what comes out, bytes that were read). None when this is no such block."""
    if len(b) < 8 or b[0] not in (0x10, 0x24, 0x28, 0x30, 0x81) or not 32 <= (size := int.from_bytes(b[1:4], "little")) <= 0x40000:
        return None
    at, out = 4, bytearray()
    try:
        if b[0] >> 4 == 2:
            return _huffman(b, b[0] & 15, size)
        if b[0] == 0x81:  # each byte is the difference from the one before
            last = 0
            for c in b[4:4 + size]:
                last = last + c & 255
                out.append(last)
            return (bytes(out), 4 + size) if len(out) == size else None
        while len(out) < size:
            flags = b[at]
            at += 1
            if b[0] == 0x30:
                n = (flags & 127) + (3 if flags & 128 else 1)
                out += b[at:at + 1] * n if flags & 128 else b[at:at + n]
                at += 1 if flags & 128 else n
                continue
            for i in range(7, -1, -1):
                if len(out) >= size:
                    break
                if flags >> i & 1:
                    n, back = (b[at] >> 4) + 3, ((b[at] & 15) << 8 | b[at + 1]) + 1
                    at += 2
                    if back > len(out):
                        return None
                    for _ in range(n):
                        out.append(out[-back])
                else:
                    out.append(b[at])
                    at += 1
    except (IndexError, struct.error):
        return None
    return (bytes(out[:size]), at) if at <= len(b) and (b[0] == 0x10 or len(out) == size) else None


def _bios(b: bytes) -> tuple[bytes, int] | None:
    """Everything the BIOS can unpack here. Games pack twice or more: what comes out is a block again, and it is whole."""
    if b[:1] == b"\x81" or not (first := _bios_once(b)):  # a difference alone proves nothing, any bytes have one
        return None
    data, end = first
    while (more := _bios_once(data)) and 0 <= len(data) - more[1] < 4:
        data = more[0]
    return data, end


def _animation(b: bytes) -> int:
    """The size of a FLIC file, or 0. Its frames say how long they are, and lead exactly to its end."""
    if len(b) < 134 or b[4:6] not in (b"\x11\xaf", b"\x12\xaf"):
        return 0
    size, _, frames, wide, high = struct.unpack_from("<I4H", b)
    at, n = 128, 0
    while at + 6 <= size <= len(b) and wide and high and b[at + 4:at + 6] == b"\xfa\xf1" and (step := int.from_bytes(b[at:at + 4], "little")) >= 6:
        at, n = at + step, n + 1
    return size if at == size and n and n in (frames, frames + 1) else 0  # one more leads back to the first


@functools.lru_cache(4)
def _known_format(r: Rom, kind: str) -> dict[int, dict]:
    """All blocks of this format that an address leads to. They prove themselves, so it does not matter where the address stands."""
    named, out = {*r.words, r.end}, {}
    for p in sorted(named):
        if p % 4 or r.is_code(p) or not r.inside(p):
            continue
        b = r.rom[p - r.base:min(r.end, p + 0x40000) - r.base] if kind == "bios" else r.rom[p - r.base:r.end - r.base]
        if kind == "animation":
            if n := _animation(b):
                out[p] = {"end": min(p + n + 3 & ~3, r.end), "data": b[:n]}
        elif (x := _bios(b)) and ((end := min(p + x[1] + 3 & ~3, r.end)) in named or _bios(r.rom[end - r.base:end - r.base + 0x40000])):
            out[p] = {"end": end, "data": x[0]}
    return out


def formats(r: Rom) -> list[dict]:
    """Which of these formats the game has, in the form of `unpackers`. A few blocks can be chance, many that end where the next address leads are not."""
    out = []
    for kind, least in (("animation", 1), ("bios", 8)):
        u = {"function": 0, "order": 0, "skip": 0, "size": None, "shift": 0, "same": {}, "format": kind}
        if len(found := _known_format(r, kind)) >= least:
            out.append(u | {"worked": len(found)})
    return out


def _named(r: Rom) -> set[int]:
    """The addresses that the code calculates, such as a place behind the start of a record. As a number they stand nowhere."""
    file = r.folder / "memory.tsv"
    return {int(x[2].split(":")[-1], 16) for row in file.read_text("utf-8").splitlines() if len(x := row.split("\t")) > 2 and re.fullmatch(r"(\w+::?)?[0-9a-f]{8}", x[2])} if file.is_file() else set()


def unpack_all(r: Rom, rom: Path, pieces: list[int], how: list[dict]) -> dict[int, dict]:
    """All packed blocks. Those that are known show where other pieces begin, and some of these are packed too."""
    out, tried, named = unpack(r, rom, pieces, how), set(pieces), _named(r)
    for _ in range(12 if out else 0):
        pieces = _with(r, out)
        new = [p for p in pieces if p not in tried]
        tried |= set(new)
        # A block can stand behind a header, and nothing points to the block itself. It begins like the others, has a size that they have, and ends where something else begins.
        sizes = {n for n, k in collections.Counter(len(x["data"]) for x in out.values()).items() if k > 2}
        inner = [p for a, b in zip(pieces, [*pieces[1:], r.end]) if a not in out and a >= _behind(r) for p in range((a + 3 & ~3) + 4, b - 12, 4) if p not in tried and any((n := _packed_size(r, u, p)) in sizes or n and p in named for u in how)]
        tried |= set(inner)
        more, behind = unpack(r, rom, new, how), unpack(r, rom, inner, how)
        begin = set(pieces) | more.keys() | behind.keys()
        found = more | {p: x for p, x in behind.items() if x["end"] in begin or x["end"] == r.end or p in named}
        if not found:
            break
        out |= found
        last = 0
        for p in sorted(out):
            if p < last:
                del out[p]
            else:
                last = out[p]["end"]
    return out


def unsized(r: Rom, rom: Path, packed: dict[int, dict], how: list[dict]) -> None:
    """Adds packed blocks whose head does not say how big they are: their end proves them, it is where the next piece begins. One alone can be chance, so all that begin the same way are looked at together.
    The heads: a count in 16 bits and 16 bits that are the same for all of them, or no head at all. Adds to both."""
    for u in [u for u in how if u["size"] is not None][:2]:
        def attempt(places: list[int], skip: int) -> dict[int, dict]:
            out = zip(places, call(rom, [(u["function"], *((0x02000000, p + skip) if u["order"] == 0 else (p + skip, 0x02000000)), 0, 0, STEPS // 10) for p in places]))
            return {p: {"end": x["read"][1] + 3 & ~3, "data": x["data"]} for p, x in out if x["ok"] and x["whole"] and x["at"] == 0 and len(x["data"]) >= 16 and x["read"][0] in range(p + skip, p + skip + 4)}
        def add(found: dict[int, dict], skip: int) -> None:
            if found:
                k = next((i for i, h in enumerate(how) if h["size"] is None and (h["function"], h["skip"]) == (u["function"], skip)), len(how))
                if k == len(how):
                    how.append({"function": u["function"], "order": u["order"], "skip": skip, "size": None, "shift": 0, "same": {}, "worked": 0})
                how[k]["worked"] += len(found)
                packed.update({p: x | {"how": k} for p, x in found.items()})
        tiles = lambda x: len(x["data"]) % 32 == 0
        begin, some, tried, sorts, speech, far = _behind(r), {}, set(), set(), set(), {}
        for _ in range(6):  # what lies in a packed block is no address any more, which moves the ends of others
            pieces = _with(r, packed)
            ends = dict(zip(pieces, [*pieces[1:], r.end]))
            new = [p for p in pieces if p >= begin and p % 4 == 0 and p not in packed and ends[p] - p >= 24 and 0 < r.word(p) & 0xFFFF < 0x400 and p not in tried]
            tried |= set(new)
            some |= attempt(new, 4)
            groups, found = collections.defaultdict(list), {}
            for p in sorted(tried):
                if p in ends and p not in packed:
                    groups[r.word(p) >> 16].append(p)
            # Lines of speech: a number, how it is packed, and who speaks. Few have the same speaker, so the third byte alone tells the sort, and that they can be read is the proof.
            for kind in {sort & 255 for sort in groups}:
                all_of = [p for sort, x in groups.items() if sort & 255 == kind for p in x]
                spoken = {p: some[p] for p in all_of if p in some and some[p]["end"] == ends[p] and _story(some[p]["data"])}
                if len(spoken) >= 20 and len(spoken) * 10 >= len(all_of) * 7:
                    found |= spoken
                    speech.add(kind)
            for sort, all_of in groups.items():
                good = [p for p in all_of if p in some and some[p]["end"] == ends[p]]
                whole = [p for p in good if tiles(some[p])]
                if len(good) >= 20 and len(good) * 10 >= len(all_of) * 9:
                    sorts.add((sort, False))
                elif len(whole) >= 20 and (len(good) - len(whole)) * 4 <= len(whole) * 3:  # small tables begin with a small number too, but only one of 16 or so ends up as whole tiles by chance: that is less than 5 of 100
                    sorts.add((sort, True))
                found |= {p: some[p] for p in good if (sort, False) in sorts or (sort, True) in sorts and tiles(some[p])}
            # Some lines have an address between their head and the text.
            behind = [p for p in sorted(tried) if speech and p in ends and p not in packed and p not in found and p not in far and r.inside(r.word(p + 4))]
            far |= dict.fromkeys(behind) | attempt(behind, 8)
            spoken = {p: x for p, x in far.items() if x and p in ends and p not in packed and p not in found and x["end"] == ends[p] and _story(x["data"])}
            add(spoken if len(spoken) >= 3 else {}, 8)
            if not found and not spoken:
                break
            add(found, 4)
        sort = lambda p: next((only for s, only in sorted(sorts) if s == r.word(p) >> 16 and r.word(p) & 0xFFFF), None)
        # Several in a row, of which only the first has an address: their heads are alike, and the last one ends with the piece, but for a few bytes.
        pieces = _with(r, packed)
        ends = dict(zip(pieces, [*pieces[1:], r.end]))
        rows = {p: [p] for p in pieces if p >= begin and p % 4 == 0 and p not in packed and ends[p] - p >= 48 and sort(p) is not None}
        parts, going = collections.defaultdict(dict), set(rows)
        for _ in range(200):
            if not going:
                break
            got = attempt([rows[p][-1] for p in sorted(going)], 4)
            for p in sorted(going):
                at, x = rows[p][-1], got.get(rows[p][-1])
                going.discard(p)
                if x and x["end"] <= ends[p] and (tiles(x) or not sort(p)):
                    parts[p][at] = x
                    after = next((a for a in range(x["end"], min(x["end"] + 12, ends[p] - 12), 4) if r.word(a) >> 16 == r.word(p) >> 16 and 0 < r.word(a) & 0xFFFF < 0x400), None)
                    if after:
                        rows[p].append(after)
                        going.add(p)
                    elif ends[p] - x["end"] > 24:
                        parts.pop(p)
                else:
                    parts.pop(p, None)
        add({at: x for of in parts.values() for at, x in of.items()}, 4)
        # Inside records: only of a sort that is nearly always packed.
        pieces = _with(r, packed)
        inside = {p: b for a, b in zip(pieces, [*pieces[1:], r.end]) if a >= begin and a not in packed for p in range((a + 3 & ~3) + 4, b - 12, 4) if r.word(p) & 0xFFFF and r.word(p) & 0xFFFF < 0x400 and sort(p) is False}
        got = {p: x for p, x in attempt(list(inside), 4).items() if x["end"] <= inside[p]}
        starts = set(pieces) | got.keys() | {r.end}
        add({p: x for p, x in got.items() if x["end"] in starts}, 4)
        # A line of speech behind a script.
        pieces = _with(r, packed)
        starts = {*pieces, r.end}
        inside = [p for a, b in zip(pieces, [*pieces[1:], r.end]) if speech and a >= begin and a not in packed for p in range((a + 3 & ~3) + 4, b - 12, 4) if r.word(p) >> 16 & 255 in speech and 0 < r.word(p) & 0xFFFF < 0x400]
        add({p: x for p, x in attempt(inside, 4).items() if x["end"] in starts and _story(x["data"])}, 4)
        # Without any head: whole tiles, much smaller when packed, and an exact end.
        pieces = _with(r, packed)
        ends = dict(zip(pieces, [*pieces[1:], r.end]))
        add({p: x for p, x in attempt([p for p in pieces if p >= begin and p % 4 == 0 and p not in packed and ends[p] - p >= 64 and not _addresses(r, p, ends[p]) and not _text(r.bytes(p, ends[p]))], 0).items() if x["end"] == ends[p] and tiles(x) and len(x["data"]) >= 2 * (ends[p] - p)}, 0)
        said = lambda p: p in packed and _story(packed[p]["data"])
        at = collections.defaultdict(list)
        for i, x in enumerate(r.words):
            if x in packed and speech and r.word(x) >> 16 & 255 == 0:
                at[x].append(i)
        for p, places in at.items():  # among lines of speech, what is no speech is a script that unpacks by chance
            near = [x for i in places for x in r.words[max(0, i - 8):i + 9] if x in packed and x != p]
            if how[packed[p]["how"]]["size"] is None and not said(p) and len(near) >= 3 and all(map(said, near)):
                del packed[p]
        last = 0
        for p in sorted(packed):  # a block inside another one is chance
            if p < last:
                del packed[p]
            else:
                last = packed[p]["end"]


def _addresses(r: Rom, a: int, b: int) -> bool:
    """Is this mostly a list of addresses? It can unpack to something by chance."""
    w = r.words[(a + 3 & ~3) - r.base >> 2:(b & ~3) - r.base >> 2]
    return sum(r.inside(x) for x in w) * 2 >= max(len(w), 1)


def _packed_size(r: Rom, u: dict, p: int) -> int:
    """How big this is when it is unpacked, or 0: it does not begin like something packed."""
    if p % 4 or p + u["skip"] + 4 > r.end or u["size"] is None:
        return 0
    head = [r.word(p + i) for i in range(0, max(u["skip"], 4), 4)]
    if any((head[i] & 255 if u["shift"] and i == u["size"] else head[i]) != v for i, v in u["same"].items()):
        return 0
    return head[u["size"]] >> u["shift"]


def unpack(r: Rom, rom: Path, pieces: list[int], how: list[dict], sizes: dict[int, int] | None = None) -> dict[int, dict]:
    """Every piece that begins like a packed one and really unpacks: {first: {end, data, how}}. sizes: of those whose head does not say it."""
    out = {}
    for n, u in enumerate(how):
        if "format" in u:
            out |= {p: x | {"how": n, "format": u["format"]} for p, x in _known_format(r, u["format"]).items() if p not in out and not sizes}
            continue
        begins = functools.partial(_packed_size, r, u) if u["size"] is not None else (sizes or {}).get if sizes else lambda p: 0
        some = [p for p in pieces if p not in out and 0 < begins(p) <= 0x3FF00]
        for p, x in zip(some, call(rom, [(u["function"], *((0x02000000, p + u["skip"]) if u["order"] == 0 else (p + u["skip"], 0x02000000)), 0, 0) for p in some])):
            if x["ok"] and x["whole"] and x["at"] == 0 and len(x["data"]) == begins(p) and x["read"][0] in range(p + u["skip"], p + u["skip"] + 4):
                out[p] = {"end": min(x["read"][1] + 3 & ~3, r.end), "data": x["data"], "how": n}
    last = 0
    for p in sorted(out):  # a block inside another one is chance
        if p < last:
            del out[p]
        else:
            last = out[p]["end"]
    return out


# ---- What each piece is ----

def _text(b: bytes) -> bool:
    if len(b) >= 10 and not any(b[1:20:2]) and any(b[:20:2]):  # two bytes for each letter
        c = [x for x, in struct.iter_unpack("<H", b[:len(b) & ~1]) if not x < 32]  # small numbers between the letters: colours and pauses
        return len(c) >= 4 and len(c) * 5 >= sum(map(bool, b[::2])) * 4 and sum(32 <= x < 0x180 for x in c) >= len(c) * .97 and sum(chr(x).isalpha() or x == 32 for x in c) >= len(c) * .6
    b = b.rstrip(b"\0")
    return len(b) >= 4 and sum(32 <= c < 127 or c in (0, 9, 10, 11, 13) for c in b) >= len(b) * .97 and sum(chr(c).isalpha() or c == 32 for c in b) >= len(b) * .6


def _story(b: bytes) -> bool:
    """Text in a packed block. Small pictures can have numbers that are letters too, but no words with spaces between them."""
    if len(b) < 32 or not _text(b):
        return False
    c = [x for x, in struct.iter_unpack("<H", b[:len(b) & ~1])] if not any(b[1:20:2]) else list(b)
    return len(set(c)) >= (16 if len(b) >= 64 else 12) and len(c) * .06 <= c.count(32) <= len(c) * .35


def _line(b: bytes) -> bool:
    """A line of speech behind a short head, such as its number and who speaks: from there on it can all be read, up to the zero at the end."""
    for head in (4, 8, 12, 16):
        line = b[head:].rstrip(b"\0")
        if len(line) >= 10 and len(b) > head + len(line) and 32 in line and all(32 <= c < 127 or c in (9, 10, 11, 13) for c in line) and _text(line):
            return True
    return False


def _readers(seen, pieces: list[int], ends: dict, packed, known: dict[int, dict]) -> dict[int, collections.Counter]:
    """{piece: {function: how many bytes of it that one read}}"""
    spans = sorted((int(a, 16), int(b, 16) + 9, at) for at, f in known.items() for a, b in (x.split("-") for x in f["ranges"].split(",")))  # the processor is up to 8 bytes ahead
    low, out = [x[0] for x in spans], collections.defaultdict(collections.Counter)
    def owner(pc):
        k = bisect.bisect_right(low, pc) - 1
        return spans[k][2] if k >= 0 and pc < spans[k][1] else None
    owners = functools.lru_cache(None)(owner)
    for a, b, _, who in seen:
        i = bisect.bisect_right(pieces, a) - 1
        if i >= 0 and pieces[i] not in packed and a < ends[pieces[i]]:
            for f in sorted({owners(pc) for pc in who} - {None}):
                out[pieces[i]][f] += b - a
    return out


def _sound_code(kinds: dict[int, str], reads: dict, known: dict[int, dict]) -> set[int]:
    """The functions of the sound program: what mixes the samples, and what only works with that. One of them reads the notes, which never reach the speaker themselves."""
    names = {f["name"]: a for a, f in known.items()}
    calls = {a: {names[n] for n in re.findall(r"\bFUN_\w+", f["c"]) if n in names} - {a} for a, f in known.items()}
    callers, by = collections.defaultdict(set), collections.defaultdict(collections.Counter)
    for a, x in calls.items():
        for b in x:
            callers[b].add(a)
    for p, c in reads.items():
        for f, n in c.items():
            by[f][kinds.get(p)] += n
    out = {f for f, c in by.items() if c["sound"] > 256 and c["sound"] * 2 > c.total()}
    for _ in range(6):
        up = {a for a, x in calls.items() if x & out and len(x & out) * 3 >= len(x)}
        if (more := out | up | {a for a, x in callers.items() if x <= out | up}) == out:
            break
        out = more
    return out


def _likeness(b: bytes) -> list[float]:
    """Numbers that differ between pictures, maps and the like."""
    size, b = len(b), b[:4096]
    n, c = len(b), collections.Counter(b)
    same = lambda d: 2 * sum(map(int.__eq__, b, b[d:])) / max(1, n - d)
    return [math.log2(size) / 4, 2 * c[0] / n, -sum(v / n * math.log2(v / n) for v in c.values()) / 3, *(same(d) for d in (1, 2, 4, 8, 32)),
            2 * sum(v for x, v in c.items() if x >> 4 == x & 15) / n, 2 * sum(v for x, v in c.items() if x < 32) / n, math.log2(len(set(b[1::2])) or 1) / 4, size % 64 == 0, size % 32 == 0]


def _wave(b: bytes) -> bool:
    """Sound that was recorded: each number is close to the one before it."""
    s = [x - 256 if x > 127 else x for x in b[:8192]]
    mean = sum(s) / len(s)
    s = [x - mean for x in s]
    return len(s) >= 512 and sum(map(float.__mul__, s, s[1:])) > .75 * sum(x * x for x in s) > 0


def _calm(b: bytes) -> bool | None:
    """A map: 16 bits for each place, and the upper half changes much less than the lower one. None: nearly empty, which shows nothing."""
    b = b[:0x2000]
    many = lambda x: -sum(n / len(x) * math.log2(n / len(x)) for n in collections.Counter(x).values())
    return None if len(b) % 2 or many(b[::2]) < .5 else many(b[1::2]) < .6 * many(b[::2])


def _memory(x: int) -> bool:
    """An address in the working memory. Dots of colours 2 and 3 can look like one, but they repeat."""
    return (0x02000000 <= x < 0x02040000 or 0x03000000 <= x < 0x03008000) and x % 4 == 0 and len(set(x.to_bytes(4, "little"))) >= 3


def _bitmap(b: bytes) -> bool:
    """One byte for each dot: the bytes at even and odd places are the same colours. In a map every second byte is of another sort."""
    even, odd = collections.Counter(b[::2]), collections.Counter(b[1::2])
    return len(set(b)) >= 4 and (even & odd).total() * 4 >= len(b)


def _drawn(b: bytes) -> bool:
    """A picture: put together from tiles, what is not background goes on in the line below more often than by chance."""
    b = b[:0x2000]
    for deep in (True, False) if len(b) >= 256 and len(b) % 32 == 0 else ():
        a = b if deep else bytes(n for c in b for n in (c & 15, c >> 4))
        count = collections.Counter(a)
        ink = [i for i in range(len(a) - 8) if i % 64 < 56 and a[i] != count.most_common(1)[0][0]]
        if len(ink) >= 32 and len(a) % 64 == 0 and sum(a[i] == a[i + 8] for i in ink) - sum(count[a[i]] for i in ink) / len(a) >= .17 * len(ink):
            return True
    return False


class _Habit:
    """How often one byte follows another in some data. Scripts, notes and records each have their own habits."""

    def __init__(self, parts: list[bytes]):
        self.one, self.two, self.all, self.after = collections.Counter(), collections.Counter(), 0, collections.Counter()
        self.kinds = collections.Counter()  # how many different bytes follow each byte
        for b in parts:
            self.one.update(b)
            for pair in zip(b, b[1:]):
                self.kinds[pair[0]] += pair not in self.two
                self.two[pair] += 1
                self.after[pair[0]] += 1
            self.all += len(b)

    def bits(self, b: bytes) -> float:
        """What a byte of this costs for one who knows the habit: 8 when it tells nothing."""
        cost = 0
        for x, y in zip(b, b[1:]):
            p = (self.one[y] + 4 / 256) / (self.all + 4)
            cost -= math.log2(.95 * ((self.two[x, y] + self.kinds[x] * p) / (self.after[x] + self.kinds[x]) if self.after[x] else p) + .05 / 256)  # what was never seen can still come
        return cost / max(1, len(b) - 1)


class _Guess:
    """What nobody saw in use, from what is known of others. Every rule only fills in what is still open, and says why. "values" are what the program calculates with."""
    OPEN = ("unknown", "table", None)

    def __init__(self, r: Rom, pieces: list[int], packed: dict, ends: dict, out: dict):
        self.r, self.pieces, self.packed, self.ends, self.out = r, [p for p in pieces if p >= _behind(r)], packed, ends, out
        self.at = collections.defaultdict(list)
        self.sure: list[int] = []  # what was seen in use, in order
        every = set(pieces)
        for i, x in enumerate(r.words):
            if x in every:
                self.at[x].append(i)

    def kind(self, p):
        return self.out[p][0] if p in self.out else None

    def among(self, p: int, sides=all) -> bool:
        """Sound lies together: the nearest pieces on both sides that were seen in use are sound too."""
        i = bisect.bisect_left(self.sure, p)
        near = self.sure[max(0, i - 1):i] + self.sure[i:i + 1]
        if near and sides(self.kind(q) == "sound" for q in near):
            return True
        from_ = [self.pieces[bisect.bisect_right(self.pieces, self.r.base + 4 * i) - 1] for i in self.at[p][:12] if self.r.base + 4 * i >= self.pieces[0]]  # at the edge of the sound: only sound leads there
        return bool(from_) and all(self.kind(q) == "sound" for q in from_)

    def put(self, found: dict[int, str], why: str, sides=all) -> int:
        found = {p: k for p, k in found.items() if k != "text" and self.fits(p, k) and (k != "sound" or self.among(p, sides))}  # text shows by itself, not by its place
        self.out.update({p: (k, why) for p, k in found.items()})
        return len(found)

    def grids(self) -> int:
        """Many pieces of the same size, end to end: what the game did with some of them, it does with all. That says more than their looks."""
        raw = {p for p in self.pieces if p not in self.packed}
        found = {}
        for first, end, _ in _rows(raw):
            row = [p for p in self.pieces if first <= p < end]
            seen = collections.Counter(self.kind(p) for p in row if p in self.out and self.out[p][1] == "seen in the running game")
            if seen.total() >= 2 and len(seen) == 1:
                found |= {p: next(iter(seen)) for p in row if p not in self.out or self.out[p][1] != "seen in the running game"}
        self.out.update({p: (k, "lies in a row of equal pieces, of which some were seen") for p, k in found.items()})
        return len(found)

    def tiled(self) -> int:
        """Pictures of 256 colours that the BIOS unpacks: a dot is like the one below it in its tile, much more than in any other order."""
        found = {}
        for p, x in self.packed.items():
            if self.kind(p) is None and x.get("format") == "bios" and len(b := x["data"]) >= 1024 and len(b) % 64 == 0 and len(set(b)) >= 16:
                other = lambda step: (n := [b[i] != b[i + step] for i in range(0, len(b) - 256, 3) if step != 8 or i % 64 < 56]) and sum(n) / len(n)
                if other(8) <= 0.8 and other(8) < 0.9 * min(map(other, (120, 128, 160, 240))):
                    found[p] = "tiles"
        return self.put(found, "a dot is like the one below it, as in tiles")

    def tracks(self) -> int:
        """The parts of a song lie end to end, and the song names them in that order."""
        found, words = {}, self.r.words
        for p in self.pieces:
            if self.kind(p) == "unknown" and p not in self.packed:
                for i in self.at[p][:12]:
                    if 0 < i < len(words) - 1 and self.kind(q := words[i - 1]) == "sound" and self.ends.get(q) == p and words[i + 1] == self.ends[p]:
                        found[p] = "sound"
        return self.put(found, "is the next part of a sound", any)

    def described(self) -> int:
        """What the record around an address says about it: numbers that fit exactly are no chance. Goes before everything that is only a guess."""
        if not self.pieces:
            return 0
        found, words = {}, self.r.words
        starts = {*self.pieces, self.r.end}
        def all_in(a, b):
            return self.pieces[bisect.bisect_left(self.pieces, a):bisect.bisect_left(self.pieces, b)]
        # Recorded sound: how long it is and how many times a second it changes, in one number. In a table of them the next one begins where this one ends.
        rows = collections.defaultdict(list)
        for p in self.pieces:
            for i in self.at[p][:12] if p not in self.packed else ():
                for d in (1, 2, 3):
                    x = words[i + d] if i + d < len(words) else 0
                    if 4000 <= x >> 16 <= 48000 and x & 0xFFFF >= 64 and p + (x & 0xFFFF) in starts:
                        rows[d].append((i, p, p + (x & 0xFFFF)))
        for x in rows.values():
            at = {i for i, _, _ in x}
            for i, a, b in x:
                if any(i + step in at and i + 2 * step in at or i - step in at and i + step in at or i - step in at and i - 2 * step in at for step in range(2, 9)):
                    found |= {p: ("sound", "its table says how long it is and how fast it plays") for p in all_in(a, b)}
        # A picture of an object: the middle, width and height in one byte each, then what the console wants to know. Both name the same size.
        shapes = {0x0: (8, 8), 0x4: (16, 16), 0x8: (32, 32), 0xC: (64, 64), 0x1: (16, 8), 0x5: (32, 8), 0x9: (32, 16), 0xD: (64, 32), 0x2: (8, 16), 0x6: (8, 32), 0xA: (16, 32), 0xE: (32, 64)}
        for p in self.pieces:
            for i in self.at[p][:12] if p not in self.packed else ():
                if i < 2:
                    continue
                head, place = words[i - 2].to_bytes(4, "little"), words[i - 1]
                w, h = head[2:]
                if head[0] and head[1] and head[0] <= w and head[1] <= h and not place & 0x1FFF1FFF and shapes.get(place >> 28 & 12 | place >> 14 & 3) == (w, h):
                    size = w * h >> (not place & 0x2000)
                    if p + size in starts:
                        found |= {q: ("sprites", "its record has the size of the picture") for q in all_in(p, p + size) if q not in self.packed}
        # Lists of 256 numbers that turn each byte into another, such as the colours of an object that was hit. A picture has more empty places.
        i, lists = 0, lambda p: p in self.at and p >= self.pieces[0] and p not in self.packed and self.ends[p] - p == 256 and not (b := self.r.bytes(p, p + 256))[0] and b.count(0) <= 8
        while i < len(words):
            first = i
            while i < len(words) and words[i] >= self.pieces[0] and lists(words[i]):
                i += 1
            if len(row := set(words[first:i])) >= 3 and sum(len(set(self.r.bytes(p, p + 256))) >= 24 for p in row) * 2 >= len(row):
                found |= {p: ("table", "turns each byte into another") for p in words[first:i]}
            i += 1
        found = {p: x for p, x in found.items() if "seen" not in self.out.get(p, ("", ""))[1]}
        self.out.update(found)
        return len(found)

    def beside(self) -> int:
        """What is still open among packed blocks: the record says how many tiles, several of one odd size stand in a row, or the one beside it has the same size and is known."""
        found, words = {}, self.r.words
        size = lambda p: len(self.packed[p]["data"]) if p in self.packed and p in self.at else 0
        for p in self.pieces:
            if self.kind(p) == "unknown" and size(p) and size(p) % 64 == 0 and _drawn(self.packed[p]["data"]) and any(words[i + 1:i + 2] == (size(p) // 64,) for i in self.at[p][:12]):
                found[p] = "tiles", "its record says how many tiles it has"
        i = 0
        while i < len(words):  # pictures that the program draws dot by dot need no whole tiles
            first, n = i, size(words[i])
            while i < len(words) and n and size(words[i]) == n:
                i += 1
            row = sorted(set(words[first:i]))
            if len(row) >= 4 and n % 32 and n >= 64 and sum(self.kind(p) == "unknown" for p in row) * 2 > len(row) and sum(_bitmap(self.packed[p]["data"]) for p in row) * 10 >= len(row) * 8:
                found |= {p: ("tiles", "is one of a row of small pictures of the same size") for p in row if p not in self.sure or self.kind(p) == "unknown" or "same place" in self.out[p][1]}
            i += i == first
        self.out.update(found)
        more = {}
        for p in self.pieces:
            if self.kind(p) == "unknown" and size(p):
                near = {self.kind(q) for i in self.at[p][:12] for d in (-1, 1) if 0 <= i + d < len(words) and size(q := words[i + d]) == size(p) and self.kind(q) != "unknown"}
                if len(near) == 1 and self.fits(p, k := near.pop()) and k not in (*self.OPEN, "text", "sound"):
                    more[p] = k, "stands beside one of the same size that is known"
        self.out.update(more)
        return len(found) + len(more)

    def fits(self, p: int, kind: str) -> bool:
        """Pictures are whole tiles, and maps have two bytes for each place. Animations and pictures in rows show by themselves, never by their place."""
        size = len(self.packed[p]["data"]) if p in self.packed else 0
        return kind not in ("bitmap", "animation") and (not size or not (kind in ("tiles", "sprites") and size % 32 or kind in ("maps", "colours", "positions") and size % 2))

    def slots(self) -> int:
        """Records of one sort share an address at the same place, such as that of a function. What has the same distance to it in all of them is of one kind."""
        words, sure, groups, found = self.r.words, set(self.sure), collections.defaultdict(dict), {}
        for p in self.pieces:
            for i in self.at[p][:12] if p in self.packed else ():
                for d in range(-12, 13):
                    if d and 0 <= i + d < len(words) and (x := words[i + d]) in self.at and x != p:
                        groups[d, x][p] = None
        tested = functools.lru_cache(None)(lambda p: _calm(self.packed[p]["data"]))
        for group in sorted(groups.values(), key=len, reverse=True):
            if len(group) < 20:
                break
            mine = [p for p in group if p not in found and len(self.packed[p]["data"]) >= 32]
            if not mine or len(mine) * 2 < len(group):
                continue
            seen = collections.Counter(self.kind(p) for p in group if p in sure and self.kind(p) not in self.OPEN)
            if seen.total() >= 3:
                kind = seen.most_common(1)[0][0] if seen.most_common(1)[0][1] * 10 >= seen.total() * 9 else None
            elif len(shown := [x for p in mine if (x := tested(p)) is not None]) < 8:
                kind = None
            elif sum(shown) * 10 >= len(shown) * 8:
                kind = "maps"
            else:
                votes = collections.Counter(k for p in group if (k := self.kind(p)) in ("tiles", "sprites"))
                whole = all(self.fits(p, "tiles") for p in group) and sum(shown) * 10 <= len(shown)
                kind = votes.most_common(1)[0][0] if whole and votes.total() * 2 >= len(group) and votes.most_common(1)[0][1] * 10 >= votes.total() * 6 else None
            if kind:
                found |= {p: kind for p in group if p not in found and p not in sure and self.fits(p, kind)}
        changed = {p: k for p, k in found.items() if k != self.kind(p)}
        self.out.update({p: (k, "stands in the same place of a record as others") for p, k in changed.items()})
        return len(changed)

    def alike(self) -> int:
        """Records of the same sort often begin with the same four bytes."""
        groups, found = collections.defaultdict(list), {}
        for p in self.pieces:
            if p not in self.packed and self.ends[p] - p >= 8 and len(set(head := self.r.bytes(p, p + 4))) > 1 and sum(map(bool, head)) > 1:
                groups[head].append(p)
        for group in groups.values():
            c = collections.Counter(k for p in group if (k := self.kind(p)) not in self.OPEN)
            if c.total() >= 2 and c.most_common(1)[0][1] * 10 >= c.total() * 9:
                found |= {p: c.most_common(1)[0][0] for p in group if self.kind(p) in (None, "unknown")}
        return self.put(found, "begins like others that are known")

    def rows(self, kind: str, sure: set) -> int:
        """Pointers side by side: when one leads to this kind and none surely to another, all do."""
        found, i, words = {}, 0, self.r.words
        while i < len(words):
            first = i
            while i < len(words) and words[i] in self.at and words[i] not in self.packed:
                i += 1
            row = words[first:i]
            if len(row) > 1 and any(p in sure and self.kind(p) == kind for p in row) and all(p not in sure or self.kind(p) == kind for p in row):
                found |= {p: kind for p in row if p not in sure}
            i += 1
        return self.put(found, "stands in a row with others that were read", any)

    def columns(self, weak: bool = False) -> int:
        """Tables have rows of the same length: what is above and below a pointer is of its kind. weak: also when that is only known to be a table."""
        found, words = {}, self.r.words
        nothing = ("unknown", None) if weak else self.OPEN
        for p in self.pieces:
            if self.kind(p) != "unknown":
                continue
            best = 0, ""
            for i in self.at[p][:12]:
                for step in range(1, 25):
                    c = collections.Counter(k for d in (-6, -5, -4, -3, -2, -1, 1, 2, 3, 4, 5, 6) if 0 <= (j := i + d * step) < len(words) and (x := words[j]) in self.at and x != p
                                            and (x in self.packed) == (p in self.packed) and (k := self.kind(x)) not in nothing)
                    if c.total() >= 2 and (n := c.most_common(1)[0])[1] >= (1 if c.total() < 4 else .8) * c.total() and n[1] > best[0]:
                        best = n[1], n[0]
            if best[1]:
                found[p] = best[1]
        return self.put(found, "stands in the same column of a table as others that are known")

    def looks(self) -> int:
        """Unpacked blocks are whole pictures or maps, which can be told apart by their contents."""
        groups, chance = collections.defaultdict(list), random.Random(1)
        for p in self.pieces:
            if p in self.packed and self.kind(p) not in (*self.OPEN, "text", "copied") and len(self.packed[p]["data"]) >= 64:
                groups[self.kind(p)].append(p)
        sizes = collections.defaultdict(collections.Counter)
        for k, x in groups.items():
            for p in x:
                sizes[len(self.packed[p]["data"])][k] += 1
        known = [(_likeness(self.packed[p]["data"]), k) for k, x in groups.items() for p in chance.sample(x, min(150, len(x)))]
        found = {}
        for p in self.pieces if len(known) >= 50 else ():
            if p in self.packed and self.kind(p) == "unknown" and len(self.packed[p]["data"]) >= 64:
                mine = _likeness(self.packed[p]["data"])
                near = sorted((sum((x - y) ** 2 for x, y in zip(mine, other)), k) for other, k in known)[:9]
                kind, n = collections.Counter(k for _, k in near).most_common(1)[0]
                if n >= 8 and near[4][0] < 1:
                    found[p] = kind
        for p in self.pieces:
            if p in self.packed and self.kind(p) == "unknown" and p not in found and (c := sizes[len(self.packed[p]["data"])]).total() >= 50 and c.most_common(1)[0][1] * 100 >= c.total() * 95:
                found[p] = c.most_common(1)[0][0]
        return self.put(found, "looks like others that are known")

    def numbers(self) -> int:
        """Tables that show by themselves: addresses at even distances, numbers that only rise or fall, and lists that turn one byte into another."""
        found = {}
        for p in self.pieces:
            if p in self.packed or self.kind(p) != "unknown" or self.ends[p] - p < 32:
                continue
            b, w = self.r.bytes(p, self.ends[p]), self.r.words[(p + 3 & ~3) - self.r.base >> 2:(self.ends[p] & ~3) - self.r.base >> 2]
            known = {i for i, x in enumerate(w) if self.r.inside(x) and x >= self.pieces[0]}
            even = any(len(rest := {i for i in known if i % step == at}) >= 3 and len(rest) * step * 10 >= len(w) * 8 for step in range(2, 9) for at in range(step))
            rises = False
            for size, form in ((2, "h"), (4, "i")):
                x = struct.unpack(f"<{len(b) // size}{form}", b[:len(b) // size * size])
                way = [(y > z) - (y < z) for y, z in zip(x, x[1:])]
                turns = sum(y != z for y, z in zip(way, way[1:]))
                rises |= len(set(x)) >= 32 and turns * 16 <= len(x)
            # One entry for each byte: the code names a list of just that length, in which nothing stays nothing.
            each = len(b) == 256 and not b[0] and sum(i == x for i, x in enumerate(b)) >= 3 and any(self.r.base + 4 * i < self.pieces[0] for i in self.at[p])
            # Numbers with a fraction, 64 bits each: neither huge nor tiny.
            parts = [x >> 20 & 0x7FF for x in w[1::2]]
            broken = len(parts) >= 8 and sum(0x380 <= x <= 0x440 for x in parts) * 10 >= len(parts) * 9
            half = {x for x, in struct.iter_unpack("<H", b[:len(b) & ~1])} - {0}  # tiles of an object, in order: nearly every number has the next one too
            chain = len(half) >= 24 and sum(x - 1 in half or x + 1 in half for x in half) * 10 >= len(half) * 8
            if even or rises or each or broken or chain or len(b) >= 128 and sum(i & 255 == x for i, x in enumerate(b)) * 2 >= len(b):
                found[p] = "table"
        self.out.update({p: ("table", "is a regular table") for p in found})
        return len(found)

    def colours(self) -> int:
        """A function names the colours of the console and this piece side by side, and it can be colours: 15 bits each."""
        found = {}
        for p in self.pieces:
            size = self.ends[p] - p
            if self.kind(p) == "unknown" and p not in self.packed and size % 32 == 0 and size <= 1024 and sum(x >= 0x8000 for x, in struct.iter_unpack("<H", self.r.bytes(p, p + size))) * 16 <= size:
                if any(self.r.word(self.r.base + 4 * i) and any(0x05000000 <= x < 0x05000400 for x in self.r.words[max(0, i - 6):i + 7]) for i in self.at[p] if self.r.base + 4 * i < self.pieces[0]):
                    found[p] = "colours"
        return self.put(found, "goes to the colours of the console")

    def reads(self, readers: dict[int, collections.Counter]) -> int:
        """What is still open is compared by its habits with what was seen in use. Values are of many sorts: those that the same functions read are one sort."""
        together, first = collections.Counter(), {}
        for p in self.pieces:
            if c := readers.get(p):
                together.update((a, b) for a in c for b in c if a < b)
        def head(f):
            while first.get(f, f) != f:
                f = first[f]
            return f
        for (a, b), n in together.items():
            if n >= 5:
                first[max(head(a), head(b))] = min(head(a), head(b))
        sure = set(self.sure)
        parts, sorts = collections.defaultdict(list), {}
        for p in self.pieces:
            c, size = readers.get(p), self.ends[p] - p
            k = self.kind(p)
            if p in self.packed:  # these do not show who read them, but what they are for
                if p in sure and k not in (*self.OPEN, "values"):
                    parts[k, 1].append(self.packed[p]["data"][:0x1000])
                continue
            if size >= 4 and c and (k == "values" or c.total() * 2 >= size and k in self.OPEN):  # also short ones: many scripts are
                parts["values", head(c.most_common(1)[0][0])].append(self.r.bytes(p, min(self.ends[p], p + 0x1000)))
            elif size >= 16 and k not in (*self.OPEN, "values") and p in sure:
                parts[k, 0].append(self.r.bytes(p, min(self.ends[p], p + 0x1000)))
        chance = random.Random(1)
        for key, x in parts.items():
            if len(x) >= 8 and sum(map(len, x)) >= 192:
                sorts[key] = chance.sample(x, min(len(x), 200))
        done = 0
        left = {p: self.packed[p]["data"][:0x800] if p in self.packed else self.r.bytes(p, min(self.ends[p], p + 0x800)) for p in self.pieces if self.kind(p) == "unknown"}
        for _ in range(6 if len({k for k, _ in sorts}) > 1 else 0):  # what was found teaches more of the habit
            habits, found = {key: _Habit(x) for key, x in sorts.items()}, {}
            for p, b in left.items():
                cost = sorted((habit.bits(b), key) for key, habit in habits.items())
                low, best = cost[0]
                picture = ("tiles", "sprites")  # both are pictures: the closer one will do
                other = next((x for x, key in cost if key[0] != best[0] and not (key[0] in picture and best[0] in picture)), 8)
                if self.fits(p, best[0]) and low < 6.5 and (other - low) * len(b) >= 32 and other - low >= .5:
                    found[p] = best
            for p, key in found.items():
                sorts[key].append(left.pop(p))
            self.out.update({p: (k, "has the habits of others that are known") for p, (k, _) in found.items() if k != "text"})
            done += len(found)
            if not found:
                break
        return done

    def pictures(self) -> int:
        """What is left and is drawn in tiles is of the kind of the pictures close to it."""
        known = [p for p in self.pieces if p in self.packed and self.kind(p) in ("tiles", "sprites")]
        found = {}
        for p in self.pieces:
            if p in self.packed and self.kind(p) == "unknown" and not _calm(b := self.packed[p]["data"]) and _drawn(b):
                i = bisect.bisect(known, p)
                near = collections.Counter(self.kind(q) for q in sorted(known[max(0, i - 5):i + 5], key=lambda q: abs(q - p))[:5] if abs(q - p) < 0x1000)
                if near and near.most_common(1)[0][1] * 10 >= near.total() * 6:
                    found[p] = near.most_common(1)[0][0]
        return self.put(found, "is a picture, and lies among others of this kind")

    def between(self) -> int:
        big = [p for p in self.pieces if self.kind(p) != "table" or self.ends[p] - p >= 64]  # a small table does not break up what it belongs to
        found = {p: k for a, p, b in zip(big, big[1:], big[2:]) if self.kind(p) == "unknown" and (k := self.kind(a)) == self.kind(b) and k not in self.OPEN}
        return self.put(found, "lies between two others of this kind")


def inside(r: Rom, a: int, b: int) -> set[int]:
    """Where texts and numbers with a fraction begin and end in a piece that nobody knows: libraries keep them in one block, and nothing points to each."""
    out, body, at, last = set(), r.bytes(a, b), a + 3 & ~3, a
    while at + 64 <= b:
        n = 0
        while at + 8 * n + 8 <= b and 0x380 <= r.word(at + 8 * n + 4) >> 20 & 0x7FF <= 0x440:
            n += 1
        if n >= 8:
            last = at + 8 * n
            out |= {at, last}
        at += 8 * n if n >= 8 else 4
    for m in re.finditer(rb"(?:[\x20-\x7e]{6,}\0+){3,}", body[last - a:]):
        if m.end() - m.start() >= 64:
            out |= {last + m.start(), last + m.end()}
    return {x for x in out if a < x < b}


def name(r: Rom, pieces: list[int], packed: dict[int, dict], seen, known: dict[int, dict] | None = None) -> dict[int, tuple[str, str]]:
    """{first: (kind, how it is known)}. known: the functions, to see which one reads a piece."""
    ends = dict(zip(pieces, [*pieces[1:], r.end]))
    votes, who = {p: collections.Counter() for p in pieces}, collections.defaultdict(collections.Counter)
    for a, b, use, readers in seen:
        i = bisect.bisect_right(pieces, a) - 1
        while 0 <= i < len(pieces) and pieces[i] < b:
            part = min(b, ends[pieces[i]]) - max(a, pieces[i])
            for pc in sorted(readers) if pieces[i] not in packed else ():  # what one instruction reads is usually one kind of data
                who[pieces[i]][pc] += part
            for bit, kind in KINDS.items():
                if use & bit:
                    votes[pieces[i]][kind] += part
            if use & (HARDWARE | COPIED) == COPIED:
                votes[pieces[i]]["copied"] += part / 2
            i += 1
    out, places = {}, collections.defaultdict(list)  # places: how the table looks around each address of the piece
    shape = lambda x: "z" if not x else "P" if x in packed else "p" if r.inside(x) else "s" if x < 0x1000 else "n"
    for p in pieces:
        if p not in packed:
            row = [shape(x) for x in r.words[(p + 3 & ~3) - r.base >> 2:(ends[p] & ~3) - r.base >> 2]]
            for i, c in enumerate(row):
                if c in "Pp":
                    places[r.words[((p + 3 & ~3) - r.base >> 2) + i]].append("".join(row[max(0, i - 4):i]).rjust(4, ".") + c + "".join(row[i + 1:i + 3]).ljust(2, "."))
    size = lambda p: len(packed[p]["data"]) if p in packed else 0
    for p in pieces:  # stray marks are normal: it counts when much of the piece went one way
        most = [*votes[p].most_common(2), ("", 0), ("", 0)]
        if most[0][1] * 8 >= min(ends[p] - p, 2048) and most[0][1] >= 2 * most[1][1]:
            out[p] = most[0][0], "seen in the running game"
    def keys(p):
        """From the closest likeness to the loosest."""
        near = list(dict.fromkeys(places[p]))[:8]
        if p not in packed:
            return near
        return [(s, size(p)) for s in near] + [(s[:5], size(p)) for s in near] + [(s[2:5], size(p)) for s in near] + near + [size(p)]
    learned = collections.defaultdict(collections.Counter)
    sure = lambda c, enough: c.total() >= enough and c.most_common(1)[0][1] * 10 >= c.total() * 7
    for p in pieces:
        for pc in who[p] if votes[p] else ():
            for kind, n in votes[p].items():
                learned[pc][kind] += min(n, 1024)
    for p in pieces:
        if p not in out and ends[p] - p >= 64 and sum(who[p].values()) * 8 >= min(ends[p] - p, 2048) and sure(learned[pc := who[p].most_common(1)[0][0]], 256):
            out[p] = learned[pc].most_common(1)[0][0], "read by the same instruction as others that were seen"
    # What never reaches the screen or the speaker itself can still have been read: by the sound program, or as values to calculate with.
    for p in pieces:
        if p not in packed and ends[p] - p >= 10 and out.get(p, ("",))[0] != "text" and (_text(r.bytes(p, ends[p])) or _line(r.bytes(p, ends[p]))) and "seen" not in out.get(p, ("", ""))[1]:
            out[p] = "text", "reads as text"
        if p in packed and out.get(p, ("",))[0] != "text" and "seen" not in out.get(p, ("", ""))[1] and _story(packed[p]["data"]):
            out[p] = "text", "reads as text"
    for p, x in packed.items():
        if _animation(x["data"]) == len(x["data"]):
            out[p] = "animation", "is a whole animation file"
        elif _screen(x["data"]):
            out[p] = "bitmap", "is a picture as big as the screen"
    guess = _Guess(r, pieces, packed, ends, out)
    guess.grids()
    guess.tiled()
    guess.described()
    reads = _readers(seen, pieces, ends, packed, known or {})
    sound = _sound_code({p: x[0] for p, x in out.items()}, reads, known or {})
    out.update({p: ("sound", "read by the sound program alone") for p in guess.pieces if p not in out and (c := reads.get(p)) and ends[p] - p >= 16 and c.keys() <= sound})
    out.update({p: ("sound" if c.most_common(1)[0][0] in sound else "values", "read by the program") for p in guess.pieces if p not in out and (c := reads.get(p)) and ends[p] - p >= 16 and c.total() * 8 >= min(ends[p] - p, 256)})
    heads = collections.defaultdict(list)  # a function that looks through many records reads only the head of most
    for p in guess.pieces:
        if p not in out and not votes[p] and ends[p] - p >= 16 and (c := reads.get(p)) and len(c) <= 3:
            heads[c.most_common(1)[0][0]].append(p)
    for f, x in heads.items():
        if len(x) >= 10 and f not in sound:
            out.update({p: ("values", "its head is read by the program, as in others") for p in x})
    guess.sure = sorted(p for p in out if p in ends and p >= _behind(r))
    guess.rows("sound", set(out))
    guess.alike()
    for p in pieces:
        for k in set(keys(p)) if (votes[p] or p in out) and out.get(p, ("",))[0] not in ("values", "text", "table", "bitmap", "animation") else ():
            for kind, n in ({out[p][0]: ends[p] - p} if p in out else votes[p]).items():
                learned[k][kind] += min(n, 1024)
    for p in pieces:
        if p in out:
            continue
        for k in keys(p):
            if (p in packed or ends[p] - p >= 64) and sure(learned[k], 64) and (learned[k].most_common(1)[0][0] != "sound" or guess.among(p)):
                out[p] = learned[k].most_common(1)[0][0], "stands in the same place as others that were seen"
                break
        else:
            b, w = r.bytes(p, ends[p]), r.words[(p + 3 & ~3) - r.base >> 2:(ends[p] & ~3) - r.base >> 2]
            memory = sum(map(_memory, w)) * 4 >= len(w)  # few of them are dots of a picture
            if p in packed:
                out[p] = "unknown", "unpacked, but nobody saw it in use"
            elif _text(b):
                out[p] = "text", "reads as text"
            elif len(b) < 64 or w and sum(x < 0x1000 or r.inside(x) or x >= 0xFFFFF000 or memory and _memory(x) for x in w) * 10 >= len(w) * 6:
                out[p] = "table", "addresses and small numbers"
            else:
                out[p] = "unknown", "nobody saw it in use"
    # What is not packed has no clear end. An unknown rest between two parts of the same kind belongs to them.
    raw = [p for p in pieces if p not in packed]
    for before, p, after in zip(raw, raw[1:], raw[2:]):
        if out[p][0] in ("unknown", "table") and out[before][0] == out[after][0] == "sound" and ends[before] == p and ends[p] == after:
            out[p] = "sound", "lies between parts of a sound"
    guess.put({p: "sound" for p in guess.pieces if p not in packed and out[p][0] == "unknown" and _wave(r.bytes(p, ends[p]))}, "is a recorded sound")
    guess.numbers()
    guess.colours()
    for more in (guess.looks, guess.alike, lambda: guess.reads(reads)):
        while guess.columns():
            pass
        more()
    while guess.columns():
        pass
    while guess.columns(weak=True):
        pass
    guess.between()
    while guess.slots():
        while guess.columns():
            pass
    guess.pictures()
    guess.beside()
    guess.tracks()
    return {p: ("table", why) if kind == "values" else (kind, why) for p, (kind, why) in out.items()}


def cut(r: Rom, pieces: list[int], kinds: dict[int, tuple[str, str]], start: int) -> list[tuple[int, int, str]]:
    """The ROM from `start` on in ranges of about one card: (first, end, kind). Pieces of the same table stay together: a table stands behind what it points to, or before it."""
    pieces = [p for p in pieces if p >= start]
    ends = dict(zip(pieces, [*pieces[1:], r.end]))
    rows = []  # small tables do not break up what they belong to
    for p in pieces:
        kind = GROUPS[kinds[p][0]]
        if rows and (rows[-1][2] == kind or kind == "Tables" and ends[p] - p < 0x400 and rows[-1][2] != "Text"):
            rows[-1][1] = ends[p]
        elif rows and rows[-1][2] == "Tables" and rows[-1][1] - rows[-1][0] < 0x400:
            rows[-1][1:] = ends[p], kind
        else:
            rows.append([p, ends[p], kind])
    if rows and rows[0][0] > start:
        rows.insert(0, [start, rows[0][0], "Unknown data"])
    i = 1
    while i < len(rows):  # a few bytes of another kind get no card of their own
        if rows[i][2] == rows[i - 1][2] or rows[i][1] - rows[i][0] < 0x200:
            rows[i - 1][1] = rows.pop(i)[1]
        else:
            i += 1
    out, tied = [], [0] * (len(pieces) + 1)
    for i, p in enumerate(pieces):  # do not cut between a table and what it points to
        for x in r.words[(p + 3 & ~3) - r.base >> 2:(ends[p] & ~3) - r.base >> 2] if kinds[p][0] == "table" and ends[p] - p < 0x400 else ():
            k = bisect.bisect_right(pieces, x) - 1
            if r.inside(x) and k >= 0 and pieces[k] == x and abs(k - i) < 200:
                for j in range(min(i, k), max(i, k)):
                    tied[j] += 1
    for a, b, kind in rows:
        while b - a > CARD:
            first, last = bisect.bisect_right(pieces, a + CARD // 2), bisect.bisect_right(pieces, a + CARD)
            here = min(range(first, last), key=lambda k: (tied[k - 1], -pieces[k]), default=0)
            c = pieces[here] if here and pieces[here] < b else min(b, next((p for p in pieces[last:last + 1]), b))
            out.append((a, c, kind))
            a = c
        if b > a:
            out.append((a, b, kind))
    return out


# ---- Files that a person can open, and back ----

def _png(w: int, h: int, pixels: bytes) -> bytes:
    part = lambda t, b: struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    ramp = b"".join(bytes([i, i, i]) for i in range(256))
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 3, 0, 0, 0)) + part(b"PLTE", ramp) + part(b"IDAT", zlib.compress(b"".join(b"\0" + pixels[y * w:y * w + w] for y in range(h)), 6)) + part(b"IEND", b"")


def _pixels(png: bytes) -> tuple[int, int, bytes]:
    w, h = struct.unpack(">II", png[16:24])
    at, body = 8, b""
    while at < len(png):
        n, kind = struct.unpack(">I4s", png[at:at + 8])
        body += png[at + 8:at + 8 + n] if kind == b"IDAT" else b""
        at += n + 12
    flat = zlib.decompress(body)
    return w, h, b"".join(flat[y * (w + 1) + 1:(y + 1) * (w + 1)] for y in range(h))


def _screen(b: bytes) -> bool:
    """240 x 160 dots of one byte, in rows: then a dot is like the one below it, more than in tiles."""
    if len(b) != 38400:
        return False
    rows = sum(b[i] == b[i + 240] for i in range(0, 38160, 7))
    return rows * 4 > 38160 // 7 and rows > sum(b[i] == b[i + 8] for i in range(0, 38160, 7) if i % 64 < 56) * 8 / 7


def _deep(b: bytes) -> bool:
    """Tiles with 256 colours, not 16: read the wrong way, neighbours differ more."""
    a = b[:8192]
    whole = sum(a[i] == a[i + 1] for i in range(len(a) - 1) if i % 8 < 7) / max(1, len(a) * 7 / 8)
    half = [n for c in a for n in (c & 15, c >> 4)]
    return whole >= sum(half[i] == half[i + 1] for i in range(len(half) - 1) if i % 8 < 7) / max(1, len(half) * 7 / 8) or max(a, default=0) < 16


def export(kind: str, b: bytes) -> tuple[str, bytes]:
    """The ending and the bytes of a file for this piece."""
    if kind in ("tiles", "sprites") and len(b) >= 32 and len(b) % 32 == 0:
        deep = len(b) % 64 == 0 and _deep(b)
        a = b if deep else bytes(n for c in b for n in (c & 15, c >> 4))
        count = len(a) // 64
        wide = next((w for w in (32, 30, 25, 20, 16, 8, 4, 2, 1) if count % w == 0 and w * w <= count * 2), 1)
        rows = b"".join(a[(t * wide + x) * 64 + y * 8:(t * wide + x) * 64 + y * 8 + 8] for t in range(count // wide) for y in range(8) for x in range(wide))
        return (".256.png" if deep else ".16.png"), _png(wide * 8, count // wide * 8, rows)
    if kind == "bitmap" and len(b) == 38400:
        return ".screen.png", _png(240, 160, b)
    if kind == "animation" and _animation(b) == len(b):
        return ".flc", b
    if kind == "sound" and len(b) >= 256:
        body = bytes(c ^ 128 for c in b)
        return ".wav", b"RIFF" + struct.pack("<I4s4sIHHIIHH4sI", 36 + len(body), b"WAVE", b"fmt ", 16, 1, 1, 16000, 16000, 1, 8, b"data", len(body)) + body
    if kind == "colours" and len(b) % 2 == 0:
        return ".colours.txt", "".join(f"{v:04x} #{(v & 31) * 255 // 31:02x}{(v >> 5 & 31) * 255 // 31:02x}{(v >> 10 & 31) * 255 // 31:02x}\n" for v, in struct.iter_unpack("<H", b)).encode()
    if kind == "maps" and len(b) % 2 == 0:
        v = [f"{x:04x}" for x, in struct.iter_unpack("<H", b)]
        return ".map.csv", "".join(",".join(v[i:i + 32]) + "\n" for i in range(0, len(v), 32)).encode()
    if kind == "text":
        return ".txt", "".join(chr(c) if 32 <= c < 127 and c != 92 else f"\\x{c:02x}" + ("\n" if c in (0, 10) else "") for c in b).encode()
    if kind == "table" and len(b) % 4 == 0:
        return ".words.txt", "".join(f"{x:08x}\n" for x, in struct.iter_unpack("<I", b)).encode()
    return ".bin", b


def back(ending: str, f: bytes) -> bytes:
    """The bytes that a file of `export` stands for."""
    if ending == ".screen.png":
        return _pixels(f)[2]
    if ending.endswith(".png"):
        w, h, p = _pixels(f)
        a = b"".join(p[(ty * 8 + y) * w + x:(ty * 8 + y) * w + x + 8] for ty in range(h // 8) for x in range(0, w, 8) for y in range(8))
        return a if ending == ".256.png" else bytes(a[i] | a[i + 1] << 4 for i in range(0, len(a), 2))
    if ending == ".wav":
        return bytes(c ^ 128 for c in f[44:])
    if ending in (".colours.txt", ".map.csv"):
        return b"".join(struct.pack("<H", int(x, 16)) for x in (re.findall(r"^\w+", f.decode(), re.M) if ending == ".colours.txt" else re.findall(r"\w+", f.decode())))
    if ending == ".txt":
        return re.sub(rb"\\x(..)", lambda m: bytes([int(m[1], 16)]), f.replace(b"\n", b""))
    if ending == ".words.txt":
        return b"".join(struct.pack("<I", int(x, 16)) for x in f.split())
    return f


# ---- The step in the pipeline ----

def memory(rom: Path, folder: Path) -> str:
    """The snapshot beside the recovered program, made now when there is none: its files without their endings. Empty when the game cannot be played."""
    beside = folder.parent / "snapshot"
    if folder.name == "recovered" and common.EMULATORS[".gba"].is_file():
        try:
            snapshot(rom, beside)
        except (RuntimeError, OSError, subprocess.TimeoutExpired):
            pass  # `scan` says it
    return str(files[-1])[:-10] if (files := sorted(beside.glob("*.ewram.bin"))) else ""


def scan(folder: Path, rom: Path, say=print) -> list[tuple[int, int, str]]:
    """Writes data/GROUP/data_ADDRESS.c for each card, pieces.tsv and unpackers.json into the folder of the recovered program."""
    from pipeline import rom_calls
    r = Rom(folder, rom.read_bytes())
    known = rom_calls.functions(folder)
    pieces, seen, how, packed = follow(r, {}), [], [], {}
    if common.EMULATORS[".gba"].is_file():
        try:
            if folder.name == "recovered":  # the work folder of `split`
                snapshot(rom, folder.parent / "snapshot")
            seen = watch(rom)
            how = unpackers(r, rom, pieces, seen, known)
            how += formats(r)
            packed = unpack_all(r, rom, pieces, how)
            unsized(r, rom, packed, how)
        except (RuntimeError, OSError, subprocess.TimeoutExpired) as e:
            say(f"The game could not be watched, so its data is only sorted by its looks: {str(e)[:300]}")
        pieces = _with(r, packed)
    else:
        say("The GBA emulator is missing, so nobody can see what the data is for.")
    pieces = sorted({*pieces, *(a for a in [_behind(r)] if r.inside(a))})  # the data begins there, also when nothing leads to it
    kinds = name(r, pieces, packed, seen, known)
    ends = dict(zip(pieces, [*pieces[1:], r.end]))
    if more := {x for p in pieces if p >= _behind(r) and p not in packed and kinds[p][0] == "unknown" for x in inside(r, p, ends[p])}:
        pieces = sorted({*pieces, *more})
        kinds = name(r, pieces, packed, seen, known)
    start = _behind(r)
    ranges = cut(r, pieces, kinds, start)
    ends = dict(zip(pieces, [*pieces[1:], r.end]))
    (folder / "pieces.tsv").write_text("".join(f"{p:08x}\t{ends[p]:08x}\t{kinds[p][0]}\t{len(packed[p]['data']) if p in packed else 0}\t{packed[p]['how'] if p in packed else '-'}\t{kinds[p][1]}\n" for p in pieces), "utf-8")
    (folder / "unpackers.json").write_text(json.dumps(how, indent=1), "utf-8")
    (folder / "watch.tsv").write_text("".join(f"{a:08x}\t{b:08x}\t{use:x}\t{','.join(f'{x:x}' for x in sorted(who))}\n" for a, b, use, who in seen), "utf-8")
    shutil.rmtree(folder / "data", ignore_errors=True)  # of an earlier split
    for a, b, group in ranges:
        file = folder / "data" / group.lower().replace(" ", "_") / f"data_{a:08x}.c"
        file.parent.mkdir(parents=True, exist_ok=True)
        rows = [p for p in pieces[bisect.bisect_left(pieces, a):bisect.bisect_left(pieces, b)]]
        file.write_text(f"// {group}: ROM {a:08x} to {b:08x}, {b - a:,} bytes, {len(rows)} pieces. Written by the pipeline, which also does this card.\nconst unsigned char data_{a:08x}[{b - a}] = {{\n"
                        + "".join(f"  [0x{p - a:x}] = {{ {kinds[p][0]}, {ends[p] - p}{f', unpacked {len(packed[p]["data"])}' if p in packed else ''} }},\n" for p in rows) + "};\n", "utf-8")
    count = collections.Counter()
    for a, b, group in ranges:
        count[group] += b - a
    say(f"Data: {len(pieces):,} pieces, {len(packed):,} of them packed ({sum(x['end'] - p for p, x in packed.items()):,} bytes, {sum(len(x['data']) for x in packed.values()):,} unpacked). "
        + ", ".join(f"{k} {v:,}" for k, v in count.most_common()) + " bytes.")
    return ranges


def _behind(r: Rom) -> int:
    """Where the code ends: the first long part without any function. Constants between functions belong to the code."""
    for (_, a), (b, _) in zip(r.code, [*r.code[1:], (r.end, 0)]):
        if b - a > 0x8000:
            return a + 3 & ~3
    return r.end


def from_rom(data: dict) -> bool:
    return Path(data["root"], "pieces.tsv").is_file()


def carry(data: dict, project: Path) -> dict[str, dict]:
    """Do all data cards of a ROM: a file for every piece in assets/, and proof that each stands for exactly the bytes of the game. Returns the state of each card."""
    folder, rom = Path(data["root"]), Path(data["source"])
    r, how = Rom(folder, rom.read_bytes()), json.loads((folder / "unpackers.json").read_text("utf-8"))
    for u in how:
        u["same"] = {int(k): v for k, v in u["same"].items()}
    rows = [x.split("\t") for x in (folder / "pieces.tsv").read_text("utf-8").splitlines()]
    pieces = [(int(a, 16), int(b, 16), kind, int(n)) for a, b, kind, n, _, _ in rows]
    open_ends = {int(x[0], 16): int(x[3]) for x in rows if x[4].isdigit() and how[int(x[4])]["size"] is None and "format" not in how[int(x[4])]}
    packed = unpack(r, rom, [a for a, _, _, n in pieces if n and a not in open_ends], how) | unpack(r, rom, list(open_ends), how, open_ends)
    first, out = [p[0] for p in pieces], {}
    for c in (c for c in data["cards"] if c["kind"] == "data" and c.get("recovered")):
        m = re.fullmatch(r"data/(\w+)/data_(\w{8})\.c", c["file"])
        text = (folder / c["file"]).read_text("utf-8") if m else ""
        if not m or not (span := re.search(r"ROM (\w+) to (\w+),", text)):
            continue
        a, b = int(span[1], 16), int(span[2], 16)
        to, wrong, unknown, files, at = project / "assets" / m[1] / m[2], [], 0, 0, a
        to.mkdir(parents=True, exist_ok=True)
        rows, whole = pieces[bisect.bisect_left(first, a):bisect.bisect_left(first, b)], []
        for p, end, kind, size in rows:  # small raw pieces side by side share a file
            if whole and not size and not whole[-1][3] and kind == whole[-1][2] and p == whole[-1][1] and kind not in ("tiles", "sprites"):
                whole[-1][1] = end
            else:
                whole.append([p, end, kind, size])
        for p, end, kind, size in whole:
            if p != at:
                wrong.append(f"{at:08x} to {p:08x} is in no piece")
            at = end
            if size and p not in packed:
                wrong.append(f"{p:08x} does not unpack any more")
                continue
            want = packed[p]["data"] if size else r.bytes(p, end)
            ending, made = export(kind, want)
            file = to / f"{p:08x}{ending}"
            file.write_bytes(made)
            files += 1
            if back(ending, file.read_bytes()) != want:
                wrong.append(f"{file.name} is not the same as the ROM")
            unknown += (end - p) * (kind == "unknown")
        if at != b:
            wrong.append(f"{at:08x} to {b:08x} is in no piece")
        if wrong:
            out[c["id"]] = {"state": "partial", "part": "; ".join(wrong)[:600]}
        elif unknown * 10 > b - a:
            out[c["id"]] = {"state": "partial", "part": f"Nobody knows yet what {unknown:,} of the {b - a:,} bytes are: no game that the pipeline played used them. The bytes themselves are in {to.relative_to(project).as_posix()}."}
        else:
            out[c["id"]] = {"state": "done", "proven": True, "check": "every file was read back and compared with the ROM", "cwd": str(project), "passed": files, "note": f"{b - a:,} bytes in {files} files: {to.relative_to(project).as_posix()}"}
    return out


# ---- What the code is for ----

HARDWARE_PARTS = ((0x000, 0x058, "Graphics"), (0x060, 0x0A8, "Sound"), (0x100, 0x110, "Timing"), (0x120, 0x130, "Link cable"), (0x130, 0x134, "Buttons"), (0x134, 0x160, "Link cable"), (0x200, 0x20C, "Timing"))
DATA_PARTS = {"tiles": "Backgrounds", "bitmap": "Backgrounds", "animation": "Graphics", "maps": "Backgrounds", "sprites": "Sprites", "positions": "Sprites", "colours": "Graphics", "sound": "Sound", "text": "Text"}


def parts(folder: Path, rom: Path, cards: list[dict]) -> None:
    """The part of the game that each code card belongs to, for the map: by names of source files left in the ROM, the hardware it uses, the data it uses, and what it calls."""
    if not (folder / "pieces.tsv").is_file():
        return
    r, rows = Rom(folder, rom.read_bytes()), [x.split("\t") for x in (folder / "pieces.tsv").read_text("utf-8").splitlines()]
    first, kind = [int(x[0], 16) for x in rows], [x[2] for x in rows]
    names, spans = {}, []
    for row in (folder / "functions.tsv").read_text("utf-8").splitlines():
        n, at, _, ranges, *_ = row.split("\t")
        names[int(at.split(":")[-1], 16)] = n
        spans += [(int(a, 16), int(b, 16) + 1, n) for a, b in (x.split("-") for x in ranges.split(","))]
    spans.sort()
    low = [x[0] for x in spans]
    points, calls, now = collections.defaultdict(collections.Counter), collections.defaultdict(set), ""
    source = re.compile(rb"(?:[\w .:-]+[\\/])+([\w-]+)\.(?:c|cc|cpp|cxx|h|hpp)\0")
    for line in (folder / "pcode.tsv").read_text("utf-8").splitlines():
        x = line.split("\t")
        if x[0] == "F":
            now = names.get(int(x[1], 16), "")
        elif x[0] == "P":
            if x[1] in ("CALL", "BRANCH") and (m := re.search(r"m:(\w+):4", line)) and (n := names.get(int(m[1], 16))) and n != now:
                calls[now].add(n)
            for a in (int(v, 16) for v in re.findall(r"\b[cm]:(\w{7,8}):4\b", line)):
                for v in (a, r.word(a) if a % 4 == 0 and r.inside(a) and not r.is_code(a) else 0):
                    if v >> 24 == 4:
                        for a0, b0, part in HARDWARE_PARTS:
                            points[now][part] += 3 * (a0 <= v & 0xFFFFFF < b0)
                    elif v >> 24 in (0x0D, 0x0E):
                        points[now]["Saving"] += 3
                    elif r.inside(v) and not r.is_code(v & ~1) and v >= first[0]:
                        i = bisect.bisect_right(first, v) - 1
                        if m := source.match(r.rom, v - r.base):
                            points[now][m[1].decode()] += 50
                        elif part := DATA_PARTS.get(kind[i]):
                            points[now][part] += 2
    for row in (folder / "watch.tsv").read_text("utf-8").splitlines():
        a, _, _, who = row.split("\t")
        i = bisect.bisect_right(first, int(a, 16)) - 1
        for pc in (int(x, 16) for x in who.split(",")):
            k = bisect.bisect_right(low, pc) - 1
            if i >= 0 and k >= 0 and pc < spans[k][1] + 8 and (part := DATA_PARTS.get(kind[i])) and points[spans[k][2]][part] < 6:
                points[spans[k][2]][part] += 1
    weight = {f: {k: float(v) for k, v in c.items() if v} for f, c in points.items()}
    for _ in range(2):  # what a function calls says something about it, but less
        new = {}
        for f in names.values():
            c = collections.Counter(weight.get(f, {}))
            for g in sorted(calls[f]):
                near = weight.get(g, {})
                for k, v in near.items():
                    c[k] += min(v, 3) / (2 * max(1, len(calls[f])))
            new[f] = dict(c)
        weight = new
    usual = {*DATA_PARTS.values(), *(x[2] for x in HARDWARE_PARTS), "Saving"}
    for c in cards:
        if c["kind"] != "data" and c.get("recovered"):
            total = collections.Counter()
            for n in c["defines"]:
                for k, v in weight.get(n, {}).items():
                    total[k] += min(v, 6 if k in usual else 50)  # a file name that the programmers left behind is worth more
            best = total.most_common(1)
            c["part"] = best[0][0] if best and best[0][1] * 4 >= len(c["defines"]) and best[0][1] * 10 >= total.total() * 4 else "Game logic"
