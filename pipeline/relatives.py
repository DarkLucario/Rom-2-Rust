"""rom2rust identify: which ROM is this, and which known one is it made from?

Two ROMs of one family share functions, even when every one of them has moved. So each function gets a fingerprint of its code without the
places that it calls, and the ROMs are compared by these. When the relative has names (its .elf, .map or .sym is next to it), the functions
that are the same here get them too, in names.tsv.

What was seen before is kept in output/known: only fingerprints and names, nothing of the game itself.
"""
import bisect
import hashlib
import json
import re
import struct
import zipfile
from array import array
from collections import Counter
from pathlib import Path

from pipeline import common, intake, roms

KNOWN = common.OUTPUT / "known"
VERSION = 3  # of the fingerprints. Older ones are made again when their ROM is given
KINDS = (".gba", ".nds", ".gb", ".gbc")

# SHA-1 of the unchanged games that hacks are usually made from, as pret's disassemblies name them
ORIGINAL = {
    "f3ae088181bf583e55daf962a92bb46f4f1d07b7": "Pokemon Emerald (USA, Europe)",
    "41cb23d8dccc8ebd7c649cd8fbb58eeace6e2fdc": "Pokemon FireRed (USA)",
    "dd5945db9b930750cb39d00c84da8571feebf417": "Pokemon FireRed (USA, Europe) Rev 1",
    "574fa542ffebb14be69902d1d36f1ec0a4afd71e": "Pokemon LeafGreen (USA)",
    "7862c67bdecbe21d1d69ce082ce34327e1c6ed5e": "Pokemon LeafGreen (USA, Europe) Rev 1",
    "f28b6ffc97847e94a6c21a63cacf633ee5c8df1e": "Pokemon Ruby (USA, Europe)",
    "610b96a9c9a7d03d2bafb655e7560ccff1a6d894": "Pokemon Ruby (USA, Europe) Rev 1",
    "5b64eacf892920518db4ec664e62a086dd5f5bc8": "Pokemon Ruby (USA, Europe) Rev 2",
    "3ccbbd45f8553c36463f13b938e833f652b793e4": "Pokemon Sapphire (USA, Europe)",
    "4722efb8cd45772ca32555b98fd3b9719f8e60a9": "Pokemon Sapphire (USA, Europe) Rev 1",
    "89b45fb172e6b55d51fc0e61989775187f6fe63c": "Pokemon Sapphire (USA, Europe) Rev 2",
    "ea9bcae617fdf159b045185467ae58b2e4a48b9a": "Pokemon Red (USA, Europe)",
    "d7037c83e1ae5b39bde3c30787637ba1d4c48ce2": "Pokemon Blue (USA, Europe)",
    "cc7d03262ebfaf2f06772c1a480c7d9d5f4a38e1": "Pokemon Yellow (USA, Europe)",
    "d8b8a3600a465308c9953dfa04f0081c05bdcb94": "Pokemon Gold (USA, Europe)",
    "49b163f7e57702bc939d642a18f591de55d92dae": "Pokemon Silver (USA, Europe)",
    "f4cd194bdee0d04ca4eac29e09b8e4e9d818c133": "Pokemon Crystal (USA, Europe)",
    "f2f52230b536214ef7c9924f483392993e226cfb": "Pokemon Crystal (USA, Europe) Rev 1",
    "0862ec35b24de5c7e2dcb88c9eea0873110d755c": "Pokemon Platinum (USA)",
}


def _mark(data: bytes) -> str:
    return hashlib.blake2b(data, digest_size=8).hexdigest()


def _function(data: bytes, thumb: bool) -> tuple[str, int] | None:
    """The fingerprint of the code up to its first return, and how many bytes that is. Its calls are blanked, as these change when code moves."""
    code, body, i = array("H" if thumb else "I", data[:len(data) & ~3]), [], 0
    while i < len(code):
        h = code[i]
        i += 1
        if thumb:
            if h & 0xF800 == 0xF000 and i < len(code) and code[i] & 0xE800 == 0xE800:  # a call: two halves
                body += (0xF000, 0xF800)
                i += 1
                continue
            body.append(h)
            end = h & 0xFF00 == 0xBD00 or h & 0xFF87 == 0x4700  # pop {.., pc}, or bx
        else:
            body.append(h & 0xFF000000 if h & 0x0F000000 == 0x0B000000 or h & 0xFE000000 == 0xFA000000 else h)
            end = h & 0xFFFF8000 == 0xE8BD8000 or h & 0xFFFFFFF0 == 0xE12FFF10  # ldmfd sp!, {.., pc}, or bx
        if end:
            return (_mark(array(code.typecode, body).tobytes()), i * code.itemsize) if len(body) * code.itemsize >= 16 else None  # the smallest ones are the same everywhere
    return None


def pieces(data: bytes) -> set[str]:
    """Samples of pictures, text and the like. Where they start depends on the content, so they are found again when everything has moved."""
    found = (data[m.start():m.start() + 48] for m in re.finditer(rb"\xa7", data) if m.start() % 4 == 0)
    return {_mark(x) for x in found if len(set(x)) >= 12}


def game_boy(data: bytes) -> dict[int, tuple[str, int]]:
    """Pieces between two returns, with the places of calls and jumps blanked. The address is the place in the file."""
    found, at = {}, 0
    for m in re.finditer(rb"\xc9", data):
        body, start, at = data[at:m.end()], at, m.end()
        if 12 <= len(body) <= 2048:
            found[start] = _mark(re.sub(rb"([\xcd\xc3\xc4\xcc\xd4\xdc]).{2}", rb"\1", body, flags=re.S)), len(body)
    return found


def fingerprints(data: bytes, platform: str) -> dict[int, tuple[str, int]]:
    """{address: (fingerprint, bytes)}"""
    if platform == "gbc":
        return game_boy(data)
    if platform == "nds" and data[0x20:0x24] == b"\0\x40\0\0" and roms._entropy(data[0x4000:0x4800]) > 7.6:
        data = data[:0x4000] + bytes(0x800) + data[0x4800:]  # the encrypted start of the program. It is left out, not decrypted
    rom = roms.gba(data) if platform == "gba" else roms.nds(data)
    parts = {"-": (rom.base, bytes(rom.image)), **{name: (at, bytes(body)) for name, at, body, _ in rom.parts}}
    found = {}
    for line in rom.plan:
        what, *rest = line.split("\t")
        if what != "code":
            continue
        part, address, mode, _ = rest
        base, body = parts[part]
        place = int(address, 16)
        if mark := _function(body[place - base:place - base + 4096], mode == "T"):
            while place in found and found[place] != mark:  # parts of a DS game can share their addresses: the first one keeps it, the others only count
                place += 1 << 32
            found[place] = mark
    return found


def symbols(path: Path) -> dict[str, tuple[int, int, str]]:
    """{name: (address, bytes, "function", "object" or "")} of a 32-bit .elf, of a .sym file as pret publishes them, or of a linker's .map (without sizes)."""
    data, out = path.read_bytes(), {}
    if data[:5] == b"\x7fELF\x01":
        table, size, count = struct.unpack_from("<I", data, 0x20)[0], *struct.unpack_from("<2H", data, 0x2E)
        parts = [struct.unpack_from("<10I", data, table + i * size) for i in range(count)]
        for p in parts:
            if p[1] != 2:  # not a table of symbols
                continue
            names = parts[p[6]][4]
            for name, at, length, info, _, section in struct.iter_unpack("<3I2BH", data[p[4]:p[4] + p[5]]):
                if name and section and section < 0xFF00 and info & 15 < 3:
                    text = data[names + name:data.index(b"\0", names + name)].decode("ascii", "replace")
                    if text[0] not in "$.":
                        out.setdefault(text, (at & ~1 if info & 15 == 2 else at, length, ("", "object", "function")[info & 15]))
        return out
    text = data.decode("utf-8", "replace").replace("\r\n", "\n")
    for m in re.finditer(r"^([0-9a-f]{8}) [gl] ([0-9a-f]{8}) (\w+)$", text, re.M):
        out.setdefault(m[3], (int(m[1], 16), int(m[2], 16), ""))
    for m in re.finditer(r"^ +0x0*([0-9a-f]{7,8}) +([A-Za-z_]\w*)$", text, re.M):
        out.setdefault(m[2], (int(m[1], 16), 0, ""))
    return out


def symbols_of(rom: Path) -> Path | None:
    return next((p for s in (".elf", ".sym", ".map") if (p := rom.with_suffix(s)).is_file()), None)


def _open(path: Path) -> tuple[str, bytes, str]:
    """The ROM's name, content and platform. It may be the only ROM in a .zip."""
    name, data = path.name, None
    if path.suffix.lower() == ".zip":
        with zipfile.ZipFile(path) as z:
            inside = [n for n in z.namelist() if Path(n).suffix.lower() in KINDS]
            if len(inside) != 1:
                raise ValueError(f"{path.name} has {len(inside)} ROMs in it. Give one ROM.")
            if z.getinfo(inside[0]).file_size > 1 << 29:
                raise ValueError(f"{inside[0]} is too big for a ROM of this kind.")
            name, data = Path(inside[0]).name, z.read(inside[0])
    kind = Path(name).suffix.lower()
    if kind not in KINDS:
        raise ValueError(f"Only these can be compared: {' '.join(KINDS)}, also in a .zip. For other files use `rom2rust intake`.")
    return name, data if data is not None else path.read_bytes(), {".gba": "gba", ".nds": "nds"}.get(kind, "gbc")


def _header(data: bytes, platform: str) -> tuple[str, str, int]:
    """Title, game code and revision."""
    t, c, r = {"gba": (0xA0, 0xAC, 0xBC), "nds": (0, 0xC, 0x1E), "gbc": (0x134, 0x13F, 0x14C)}[platform]
    return intake._ascii(data[t:c]), intake._ascii(data[c:c + 4]), data[r] if len(data) > r else 0


def study(path: Path) -> dict:
    """What is known about this ROM. It is worked out once, and again when names have come next to it."""
    name, data, platform = _open(path)
    sha, sym = hashlib.sha1(data).hexdigest(), symbols_of(path)
    stamp = [sym.name, sym.stat().st_mtime_ns] if sym else None
    file = KNOWN / f"{sha}.json"
    if file.is_file():
        old = json.loads(file.read_text("utf-8"))
        if old["version"] == VERSION and (not stamp or old["symbols"] == stamp):
            return old
    title, code, revision = _header(data, platform)
    marks = fingerprints(data, platform)
    names = {}
    if sym:
        for text, (at, _, kind) in symbols(sym).items():
            if kind != "object" and at in marks:
                names.setdefault(at, text)
    known = {"version": VERSION, "sha1": sha, "file": name, "platform": platform, "title": title, "code": code, "revision": revision, "bytes": len(data), "symbols": stamp, "pieces": sorted(pieces(data)),
             "functions": [[at, mark, names.get(at, ""), size] for at, (mark, size) in sorted(marks.items())]}
    KNOWN.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps(known, separators=(",", ":")), "utf-8")
    return known


def _in_order(places: list[int]) -> list[int]:
    """Which of these go up, as many as possible. Two short functions can be the same by chance, but then they do not stand between the same neighbours."""
    ends, last, before = [], [], []
    for i, x in enumerate(places):
        n = bisect.bisect_left(ends, x)
        ends[n:n + 1], last[n:n + 1] = [x], [i]
        before.append(last[n - 1] if n else -1)
    out, i = [], last[-1] if last else -1
    while i >= 0:
        out.append(i)
        i = before[i]
    return out[::-1]


def compare(this: dict, other: dict) -> tuple[float, float, dict[int, str]]:
    """Which part of this ROM's functions the other has, which part of its pictures, text and other data, and names for this one."""
    a, b = Counter(f[1] for f in this["functions"]), Counter(f[1] for f in other["functions"])
    there = {f[1]: i for i, f in enumerate(other["functions"]) if b[f[1]] == 1 and a[f[1]] == 1}
    pairs = [(i, there[f[1]]) for i, f in enumerate(this["functions"]) if f[1] in there]
    pairs = [pairs[i] for i in _in_order([j for _, j in pairs])]
    # A short one also needs a neighbour that is the same: by itself it can be the same by chance.
    both = set(pairs)
    sure = [(i, j) for i, j in pairs if this["functions"][i][3] >= 48 or (i - 1, j - 1) in both or (i + 1, j + 1) in both]
    data = set(this["pieces"])
    return (sum(1 for m in a if m in b) / max(len(a), 1), len(data & set(other["pieces"])) / max(len(data), 1),
            {this["functions"][i][0]: name for i, j in sure if (name := other["functions"][j][2])})


def names(path: Path) -> dict[int, str]:
    """Names for this ROM's functions: from its own symbols, or else from the known ROM that has the most of them."""
    this = study(path)
    own = {at: name for at, _, name, _ in this["functions"] if name}
    file = KNOWN / f"{this['sha1']}.names.tsv"
    if own or not file.is_file():
        return own
    return {int(at, 16): name for at, name in (x.split("\t") for x in file.read_text("utf-8").splitlines())}


def identify(path: Path, places: list[Path] = ()) -> str:
    """PLACES are other ROMs, or folders with ROMs, to compare with as well."""
    this, said = study(path.resolve(strict=True)), []
    for place in places:
        for p in sorted(place.rglob("*")) if place.is_dir() else [place]:
            if p.is_file() and p.suffix.lower() in (*KINDS, ".zip"):
                try:
                    study(p.resolve())
                except (ValueError, OSError, zipfile.BadZipFile, struct.error) as e:
                    if p == place:
                        raise
                    said.append(f"Left out {p.name}: {e}")
    known = [json.loads(p.read_text("utf-8")) for p in KNOWN.glob("*.json") if p.stem != this["sha1"]]
    near = sorted(((*compare(this, k), k) for k in known if k["platform"] == this["platform"] and k["version"] == VERSION), key=lambda x: -x[0] - x[1])
    is_original = ORIGINAL.get(this["sha1"])
    out = [f"{this['title']} ({this['code']}, revision {this['revision']}), {this['bytes'] / 2**20:.1f} MB, SHA-1 {this['sha1']}",
           f"This is the unchanged {is_original}." if is_original else "Not one of the unchanged games in the list.",
           f"{len(this['functions']):,} functions have a fingerprint" + (f", {sum(1 for f in this['functions'] if f[2]):,} of them a name from its own symbols." if this["symbols"] else ".")]
    near = [n for n in near if max(n[:2]) >= 0.02]
    out += ["", "Closest known ROMs:" if near else "No known ROM shares more than 2% of its code or data. Give more of them: rom2rust identify ROM FOLDER"]
    for code, data, names, k in near[:5]:
        out.append(f"  {k['file']}: has {code:.0%} of this ROM's functions, and {data:.0%} of its pictures, text and other data" + (f". It names {len(names):,}" if names else ""))
    if near and near[0][1] > 0.2 > near[0][0]:
        out.append("  Much of the data is the same, but not the code: one of them was built again from source, with another compiler or many changes.")
    best = max(near, key=lambda n: len(n[2]), default=None)
    if best and best[2]:
        to = KNOWN / f"{this['sha1']}.names.tsv"
        to.write_text("".join(f"{at:x}\t{name}\n" for at, name in sorted(best[2].items())), "utf-8", newline="\n")
        out.append(f"Names from {best[3]['file']}: {to}")
    return "\n".join(out + said)
