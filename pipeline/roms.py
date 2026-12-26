"""Cartridge ROMs for Ghidra: where the code goes in memory, and where functions start.

Ghidra knows these processors but not these files. `prepare` returns what to import and a plan that
ghidra_scripts/PrepareRom.java carries out. Encrypted programs are refused, never decrypted.
"""
import bisect
import collections
import math
import re
import struct
from array import array
from dataclasses import dataclass, field
from pathlib import Path


@dataclass
class Rom:
    image: bytes          # the main program, as it is in memory
    base: int             # where it is in memory
    processor: str        # Ghidra's name for the processor
    plan: list = field(default_factory=list)   # lines for PrepareRom.java
    notes: list = field(default_factory=list)  # what the reader of the result must know
    parts: list = field(default_factory=list)  # (name, address, bytes, True when it shares its addresses with other parts)
    writable: bool = False                     # the program runs from RAM

    def ram(self, name, start, size, kind="rwx"):
        self.plan.append(f"block\t{name}\t{start:x}\t{size:x}\t{kind}")

    def label(self, start, *names):
        """Names for a row of 16-bit registers. An empty name is a gap."""
        self.plan += [f"label\t{start + 2 * i:x}\t{n}" for i, n in enumerate(names) if n]

    def code(self, address, mode="-", name="-", part="-"):
        self.plan.append(f"code\t{part}\t{address:x}\t{mode}\t{name}")


# ---------------------------------------------------------------- ARM (GBA and DS)

def _loaded(half, at: int) -> bool:
    """Is this a constant that Thumb code before it loads? Constants follow the end of a function, just as the next function does."""
    return at % 4 == 0 and any(half[k] & 0xF800 == 0x4800 and (k * 2 + 4 & ~3) + (half[k] & 0xFF) * 4 == at for k in range(max(0, (at >> 1) - 514), (at >> 1) - 1))


def arm_functions(parts, spaces) -> set:
    """Function starts as (part, address, mode). A start is somewhere that is called or pointed to, and that saves the
    return address first, or, when only pointed to, comes right after the end of another function.
    Graphics and sound contain numbers that look like calls and pointers: see `close`.
    `parts` is [(name, base, bytes)] and `spaces` the parts each part may call."""
    found, pointed = set(), set()
    views = {n: (base, array("H", data[:len(data) & ~3]), array("I", data[:len(data) & ~3])) for n, base, data in parts}

    def after_end(half, i):  # bx or pop {.., pc}, with or without a filler
        def ends(h):
            return h & 0xFF87 == 0x4700 or h & 0xFF00 == 0xBD00
        return i > 1 and not _loaded(half, i * 2) and (ends(half[i - 1]) or half[i - 1] in (0, 0x46C0) and ends(half[i - 2])) and half[i] != 0

    def add(source, target, thumb, pointer=False):
        for name in spaces[source]:
            base, half, word = views[name]
            at = target - base
            if not 0 <= at < len(half) * 2:
                continue
            if thumb and at % 2 == 0 and (half[at >> 1] & 0xFF00 == 0xB500 or pointer and after_end(half, at >> 1)):
                (pointed if pointer else found).add((name, target, "T"))
            elif not thumb and at % 4 == 0 and word[at >> 2] & 0xFFFF4000 == 0xE92D4000:
                (pointed if pointer else found).add((name, target, "A"))

    for name, (base, half, word) in views.items():
        for i in [i for i, h in enumerate(half) if h & 0xF800 == 0xF000]:
            if i + 1 >= len(half) or half[i + 1] & 0xE800 != 0xE800:
                continue
            low, pc = half[i + 1], base + i * 2 + 4
            off = ((half[i] & 0x7FF) ^ 0x400) - 0x400
            target = pc + (off << 12) + ((low & 0x7FF) << 1)
            if low & 0x1000:
                add(name, target, True)
            elif not low & 1:
                add(name, target & ~3, False)
        for i, w in enumerate(word):
            if w >> 24 == 0xEB or w >> 25 == 0x7D:  # bl, and blx to Thumb
                off = ((w & 0xFFFFFF) ^ 0x800000) - 0x800000
                thumb = w >> 25 == 0x7D
                add(name, base + i * 4 + 8 + off * 4 + (2 if thumb and w >> 24 & 1 else 0), thumb)
            elif 0x01000000 <= w < 0x0A000000:
                add(name, w & ~1, bool(w & 1), True)
    # Random data has a call that seems to lead to a function about every 150 KB. Followed, each of those turns into thousands of
    # junk instructions. Real code is dense: other called functions are always close by.
    def close(starts, name, at):
        return bisect.bisect_left(starts[name], at + 0x4000) - bisect.bisect_right(starts[name], at - 0x4000)

    def by_part(starts):
        out = collections.defaultdict(list)
        for name, at, _ in sorted(starts):
            out[name].append(at)
        return out

    large = {n for n, (_, half, _) in views.items() if len(half) >= 0x20000}  # 256 KB
    called = by_part(found)
    found = {x for x in found if x[0] not in large or close(called, *x[:2]) > 4}  # itself and four more
    called = by_part(found)
    found |= {x for x in pointed if x[0] not in large or close(called, *x[:2])}
    return found


GBA_IO = {0x04000000: "REG_DISPCNT  REG_DISPSTAT REG_VCOUNT REG_BG0CNT REG_BG1CNT REG_BG2CNT REG_BG3CNT REG_BG0HOFS REG_BG0VOFS REG_BG1HOFS REG_BG1VOFS REG_BG2HOFS REG_BG2VOFS REG_BG3HOFS REG_BG3VOFS",
          0x04000040: "REG_WIN0H REG_WIN1H REG_WIN0V REG_WIN1V REG_WININ REG_WINOUT REG_MOSAIC  REG_BLDCNT REG_BLDALPHA REG_BLDY",
          0x040000B0: "REG_DMA0SAD  REG_DMA0DAD  REG_DMA0CNT  REG_DMA1SAD  REG_DMA1DAD  REG_DMA1CNT  REG_DMA2SAD  REG_DMA2DAD  REG_DMA2CNT  REG_DMA3SAD  REG_DMA3DAD  REG_DMA3CNT",
          0x04000100: "REG_TM0CNT_L REG_TM0CNT_H REG_TM1CNT_L REG_TM1CNT_H REG_TM2CNT_L REG_TM2CNT_H REG_TM3CNT_L REG_TM3CNT_H",
          0x04000130: "REG_KEYINPUT REG_KEYCNT", 0x04000200: "REG_IE REG_IF REG_WAITCNT  REG_IME"}


def _copied_later(data: bytes, memory: str) -> list[tuple[int, int, int]]:
    """The same for code that the program itself copies, with whatever it has for that: what stands in the memory of the running game (`memory`: the files of the snapshot, without their
    endings) just as in the ROM. There must be the start and the end of an ARM function in it, and the program must know the place."""
    out, known = [], set(array("I", data[:len(data) & ~3]))
    for name, base in (("iwram", 0x03000000), ("ewram", 0x02000000)):
        file = Path(f"{memory}.{name}.bin")
        if not file.is_file():
            continue
        ram = file.read_bytes()
        end = 0
        for i, w in enumerate(array("I", ram[:len(ram) & ~3])):
            if (at := i * 4) < end or w >> 16 != 0xE92D or (there := data.find(ram[at:at + 32])) < 0 or there % 4:
                continue
            first = last = 0
            while at + last + 4 <= len(ram) and ram[at + last:at + last + 4] == data[there + last:there + last + 4]:
                last += 4
            while at - first - 4 >= end and there >= first + 4 and ram[at - first - 4:at - first] == data[there - first - 4:there - first]:
                first += 4
            end = at + last
            while first and base + at - first not in known:  # what stands before the code is the same by chance
                first -= 4
            words = array("I", ram[at - first:end])
            if base + at - first in known and any(x == 0xE12FFF1E or x & 0xFFFF8000 == 0xE8BD8000 for x in words):
                out.append((0x08000000 + there - first, base + at - first, first + last))
    return out


def copied(data: bytes, memory: str = "") -> list[tuple[int, int, int]]:
    """Code that the start of a GBA cartridge copies to RAM, where it runs faster: [(address in the ROM, address in RAM, bytes)].
    The start-up code keeps the two addresses and the length side by side. Data is copied the same way, so there must be the start and the end of an ARM function in it."""
    head, out = struct.unpack(f"<{min(len(data), 0x400) // 4}I", data[:min(len(data), 0x400) & ~3]), []
    for source, target, size in zip(head, head[1:], head[2:]):
        size &= ~3
        room = {2: 0x40000, 3: 0x8000}.get(target >> 24, 0) - (target & 0xFFFFFF)
        at = source - 0x08000000
        if source % 4 or target % 4 or not 0 < at < len(data) or not 32 <= size <= min(room, len(data) - at):
            continue
        words = struct.unpack_from(f"<{size // 4}I", data, at)
        if any(w >> 16 == 0xE92D for w in words) and any(w == 0xE12FFF1E or w & 0xFFFF8000 == 0xE8BD8000 for w in words):
            out.append((source, target, size))
    for source, target, size in _copied_later(data, memory) if memory else ():
        if not any(target < to + n and to < target + size for _, to, n in out):
            out.append((source, target, size))
    return out


def _starts_in_ram(data: bytes, parts, called: set) -> set:
    """Functions in copied code that the ROM only points to. Many save no registers, so `arm_functions` does not see them. Such a pointer lies among the ROM's own code,
    and before the function is the end of another one, or a number that is no instruction. One that saves registers right after the end of another needs no pointer: the ROM may calculate its place."""
    near = sorted({at >> 12 for _, at, _ in called if at >> 24 == 8})
    pages = {p + d for p in near for d in (-1, 0, 1)}
    found = set()
    for name, base, body, _ in parts:
        words = array("I", body[:len(body) & ~3])
        found |= {(name, base + i * 4, "A") for i, w in enumerate(words) if i and w >> 16 == 0xE92D and (words[i - 1] == 0xE12FFF1E or words[i - 1] & 0xFFFF8000 == 0xE8BD8000)}
    for i, w in enumerate(array("I", data[:len(data) & ~3])):
        if w % 4 or not 0x02000000 <= w < 0x04000000 or (0x08000000 + i * 4) >> 12 not in pages:
            continue
        for name, base, body, _ in parts:
            if not 0 <= (at := w - base) < len(body) - 3:
                continue
            here, before = struct.unpack_from("<I", body, at)[0], struct.unpack_from("<I", body, at - 4)[0] if at else 0
            if here >> 28 == 0xE and (before >> 28 != 0xE or before == 0xE12FFF1E or before & 0xFFFF8000 == 0xE8BD8000 or before >> 24 == 0xEA):
                found.add((name, w, "A"))
    return found


def _adapters(data: bytes, base: int) -> set:
    """C++ with several parents: a few ARM instructions that move `this` and go on in the real function, whose distance follows them. Only class tables name them."""
    words, found = array("I", data[:len(data) & ~3]), set()
    for i in range(len(words) - 4):
        # ldr r12,[pc,#8]; sub or add r0,r0,#n; add r12,pc,r12; bx r12
        if words[i] == 0xE59FC008 and words[i + 1] & 0xFFFFF000 in (0xE2400000, 0xE2800000) and words[i + 2] == 0xE08FC00C and words[i + 3] == 0xE12FFF1C:
            found.add(("-", base + i * 4, "A"))
            at = (base + i * 4 + 16 + words[i + 4]) & 0xFFFFFFFF
            if at & 1 and base <= at < base + len(data) - 2:
                found.add(("-", at - 1, "T"))
    return found


def _offset_tables(data: bytes, base: int, called: set) -> set:
    """Functions in tables that hold distances instead of addresses. Some C++ compilers write virtual functions so: the program adds the start of the table to the number.
    Lists of start-up functions may count from the number's own place. Neither Ghidra nor `arm_functions` sees an address there."""
    pages = {p + d for p in {at >> 12 for _, at, _ in called} for d in (-1, 0, 1)}
    words, half = array("I", data[:len(data) & ~3]), array("H", data[:len(data) & ~3])

    def ends(h):
        return h & 0xFF87 == 0x4700 or h & 0xFF00 == 0xBD00

    def begins(at, sure=False):
        """Is this the first instruction of a function? The end of another one is before it, or a constant that the code before it loads."""
        i = at >> 1
        if not sure and _loaded(half, at):  # numbers can look like the instruction that loads a constant, so the other functions of a table count more
            return False
        if half[i] & 0xFF00 == 0xB500 or half[i - 1] & 0xF800 == 0xE000 or ends(half[i - 1]) or half[i - 1] in (0, 0x46C0) and (ends(half[i - 2]) or half[i - 2] & 0xF800 == 0xE000):
            return True
        return _loaded(half, at - 4)

    def target(origin, w):
        """The place at this distance, when it is odd (Thumb code) and among the program's code."""
        far = (w ^ 0x80000000) - 0x80000000
        at = origin + far - base
        return at - 1 if at & 1 and abs(far) >= 0x40 and 4 <= at < len(half) * 2 and (base + at) >> 12 in pages else None

    def take(row, sure=False):
        """sure: the code points to this table. Then some of its functions may begin in a way that `begins` does not know."""
        good = [at for at in row if begins(at)]
        if len(good) < 2 or len(good) < (.5 if sure and len(row) > 3 else .8) * len(row):
            return set()
        return {("-", base + at, "T") for at in row if begins(at, True)}

    found, row = set(), []
    tables = sorted({w - base >> 2 for i, w in enumerate(words) if w % 4 == 0 and base <= w < base + len(words) * 4 and (base + i * 4) >> 12 in pages})
    good, short = set(), []  # the first and last place of the tables that were believed, and the tables with a single function
    for first, after in zip(tables, [*tables[1:], len(words)]):
        # A table may begin with a number or two, and pure virtual functions leave gaps. The next one often follows directly.
        row, empty = [], 0
        for i in range(first, min(after, first + 256)):
            if (at := target(base + first * 4, words[i])) is not None:
                row.append(at)
                empty = 0
            elif (empty := empty + 1) > 2:
                break
        more = take(row, True)
        found |= more
        if more:
            good |= {first, after}
        elif len(row) == after - first == 1 and begins(row[0]):
            short.append((first, after, row[0]))
    found |= {("-", base + at, "T") for first, after, at in short if first in good or after in good}  # one number alone can be chance, but not directly beside a table
    row = []
    for i, w in enumerate(words):
        if (at := target(base + i * 4, w)) is not None:
            row.append(at)
        elif row:
            found |= take(row) if len(row) > 2 else set()
            row = []
    return found


def gba(data: bytes, memory: str = "") -> Rom:
    if len(data) < 0xC4:
        raise ValueError("This file is too small for a GBA program.")
    data = data.rstrip(b"\xff" if data[-1:] == b"\xff" else b"\0")  # empty space at the end of the cartridge
    data += b"\0" * (-len(data) % 4)
    # A program sent over the link cable runs from RAM. Its own addresses show which kind this is.
    cart = ram = 0
    if len(data) <= 0x40000:
        words = array("I", data)
        cart = sum(0x08000000 <= w < 0x08000000 + len(data) for w in words)
        ram = sum(0x02000000 <= w < 0x02000000 + len(data) for w in words)
    base = 0x02000000 if ram > cart else 0x08000000
    rom = Rom(data, base, "ARM:LE:32:v4t", writable=base == 0x02000000)
    if rom.writable:
        rom.notes.append("This program runs from RAM (sent over the link cable).")
        if len(data) < 0x40000:
            rom.ram("EWRAM", base + len(data), 0x40000 - len(data))
    else:
        for source, target, size in copied(data, memory):
            rom.parts.append((("ewram" if target >> 24 == 2 else "iwram") + "_code" + str(len(rom.parts) or ""), target, data[source - base:source - base + size], False))
            rom.notes.append(f"The program copies {size} bytes of code from 0x{source:08x} to 0x{target:08x}. Its functions are shown where they run.")
        rom.ram("EWRAM", 0x02000000, 0x40000)
    rom.ram("IWRAM", 0x03000000, 0x8000)
    rom.ram("IO", 0x04000000, 0x400, "rwv")
    rom.ram("PALETTE", 0x05000000, 0x400, "rw")
    rom.ram("VRAM", 0x06000000, 0x18000, "rw")
    rom.ram("OAM", 0x07000000, 0x400, "rw")
    rom.ram("SAVE", 0x0E000000, 0x10000, "rwv")
    for start, names in GBA_IO.items():
        rom.label(start, *names.split(" "))
    rom.code(base, "A", "entry")
    if rom.writable:
        rom.code(base + 0xC0, "A", "multiboot_entry")
    parts = [("-", base, data)] + [(n, to, body) for n, to, body, _ in rom.parts]
    names = [n for n, _, _ in parts]
    starts = arm_functions(parts, {n: names for n in names})
    if rom.parts:
        starts |= _starts_in_ram(data, rom.parts, starts)
    starts |= _offset_tables(data, base, {x for x in starts if x[0] == "-"})
    starts |= _adapters(data, base)
    for part, address, mode in sorted(starts):
        rom.code(address, mode, part=part)
    return rom


def unpack(data: bytes) -> bytes:
    """Undo the DS's own compression of programs, which works from the end. This is packing, not protection."""
    if len(data) < 8:
        return data
    size, more = struct.unpack("<II", data[-8:])
    head, size = size >> 24, size & 0xFFFFFF
    if not more:
        return data
    if not 8 <= head <= size <= len(data) or more > 0x1000000:
        raise ValueError("The packed program in this file is damaged.")
    out = bytearray(data + bytes(more))
    source, to, stop = len(data) - head, len(out), len(data) - size
    while source > stop:
        source -= 1
        flags = out[source]
        for bit in range(7, -1, -1):
            if source <= stop:
                break
            if flags >> bit & 1:
                source -= 2
                if source < stop:
                    raise ValueError("The packed program in this file is damaged.")
                pair = out[source + 1] << 8 | out[source]
                far = (pair & 0xFFF) + 3
                for _ in range((pair >> 12) + 3):
                    to -= 1
                    if to < stop or to + far >= len(out):
                        raise ValueError("The packed program in this file is damaged.")
                    out[to] = out[to + far]
            else:
                source, to = source - 1, to - 1
                if to < source:
                    raise ValueError("The packed program in this file is damaged.")
                out[to] = out[source]
    return bytes(out)


def _entropy(data: bytes) -> float:
    return -sum(n / len(data) * math.log2(n / len(data)) for n in collections.Counter(data).values()) if data else 0.0


def nds(data: bytes) -> Rom:
    if len(data) < 0x200:
        raise ValueError("This file is too small for a DS program.")
    offset, entry, base, size = struct.unpack("<4I", data[0x20:0x30])
    fat, fat_size, table, table_size = struct.unpack("<4I", data[0x48:0x58])
    if not size or offset + size > len(data) or not 0x01FF8000 <= base < 0x03000000 or not base <= entry < base + size:
        raise ValueError("The DS header does not describe a program. The file may be damaged or cut off.")
    if data[0x12] & 2 and data[0x1C] & 2:
        raise ValueError("There is nothing to split: this DSi program is encrypted. The pipeline does not decrypt it.")
    if offset == 0x4000 and _entropy(data[0x4000:0x4800]) > 7.6:
        raise ValueError("There is nothing to split: the start of this DS program is encrypted. The pipeline does not decrypt it.")
    main = data[offset:offset + size]
    rom = Rom(b"", base, "ARM:LE:32:v5t", writable=True)
    # The table that Nintendo's start-up code uses: what is packed, and which parts it copies elsewhere.
    mark = main.find(b"\x21\x06\xc0\xde\xde\xc0\x06\x21")
    copies = None
    if mark >= 28 and mark % 4 == 0:
        first, last, start, _, _, packed = struct.unpack("<6I", main[mark - 28:mark - 4])
        if packed:
            if not base < packed <= base + size:
                raise ValueError("The packed program in this file is damaged.")
            main = unpack(main[:packed - base])
            rom.notes.append("The main program was packed. Addresses are those after unpacking.")
        copies = (first - base, last - base, start - base)
    if copies and 0 <= copies[0] <= copies[1] <= len(main) and 0 <= copies[2] <= len(main) and (copies[1] - copies[0]) % 12 == 0:
        at = copies[2]
        for i, (to, length, clear) in enumerate(struct.iter_unpack("<3I", main[copies[0]:copies[1]])):
            if at + length > len(main):
                break
            if length:
                rom.parts.append((f"copied{i}", to, main[at:at + length], False))
            if clear:
                rom.ram(f"copied{i}_bss", to + length, clear)
            at += length
    rom.image = main + b"\0" * (-len(main) % 4)
    left_out = 0
    for i in range(table_size // 32 if table and table + table_size <= len(data) else 0):
        number, to, length, _, _, _, file, flags = struct.unpack("<8I", data[table + i * 32:table + i * 32 + 32])
        if file * 8 + 8 > fat_size:
            left_out += 1
            continue
        a, b = struct.unpack("<II", data[fat + file * 8:fat + file * 8 + 8])
        body = data[a:b]
        if flags >> 24 & 1:
            body = unpack(body[:flags & 0xFFFFFF])
        if body and length:
            rom.parts.append((f"ov{number:03}", to, body[:length], True))
    if left_out:
        rom.notes.append(f"{left_out} overlays had no file and were left out.")
    overlays = [p[0] for p in rom.parts if p[3]]
    if overlays:
        rom.notes.append(f"{len(overlays)} overlays: code that takes turns at the same addresses. Their functions have the overlay's name in front.")
    rom.notes.append("Only the main processor's program. The second one (ARM7: sound, touch, wireless) was left out: replace it, do not port it.")
    rom.ram("IO", 0x04000000, 0x2000, "rwv")
    rom.ram("PALETTE", 0x05000000, 0x800, "rw")
    rom.ram("VRAM", 0x06000000, 0x8A4000, "rw")
    rom.ram("OAM", 0x07000000, 0x800, "rw")
    rom.ram("MAIN_RAM", 0x02000000, 0x400000)
    for start, names in {0x04000000: "REG_DISPCNT  REG_DISPSTAT REG_VCOUNT", 0x04000130: "REG_KEYINPUT REG_KEYCNT", 0x04000208: "REG_IME    REG_IE  REG_IF"}.items():
        rom.label(start, *names.split(" "))
    rom.code(entry & ~1, "T" if entry & 1 else "A", "entry")
    always = ["-"] + [p[0] for p in rom.parts if not p[3]]
    parts = [("-", base, rom.image)] + [(n, to, body) for n, to, body, _ in rom.parts]
    spaces = {n: always + ([n] if n in overlays else []) for n, _, _ in parts}
    for part, address, mode in sorted(arm_functions(parts, spaces)):
        rom.code(address, mode, part=part)
    return rom


# ---------------------------------------------------------------- 6502 (NES)

def nes(data: bytes) -> Rom:
    if data[:4] != b"NES\x1a" or len(data) < 16:
        raise ValueError("This NES file has no iNES header, so its memory layout is unknown.")
    mapper = data[6] >> 4 | data[7] & 0xF0
    start = 16 + (512 if data[6] & 4 else 0)
    prg = data[start:start + data[4] * 0x4000]
    if not prg or len(prg) != data[4] * 0x4000:
        raise ValueError("This NES file is shorter than its header says.")
    whole = {0, 3} | ({mapper} if len(prg) <= 0x8000 else set())  # no switching of code
    bank = {1: 0x4000, 2: 0x4000, 4: 0x2000, 7: 0x8000, 11: 0x8000, 34: 0x8000, 66: 0x8000, 71: 0x4000, 206: 0x2000}
    if mapper in whole and len(prg) <= 0x8000:
        fixed, size, banks = prg, 0, []
    elif mapper in bank:
        size = bank[mapper]
        keep = 0x8000 if size == 0x8000 else 0x4000
        fixed, rest = prg[-keep:], prg[:-keep]
        banks = [rest[i:i + size] for i in range(0, len(rest), size)]
    else:
        raise ValueError(f"This game switches its code with mapper {mapper}, which this pipeline does not know. Known: 0, 3, {', '.join(map(str, sorted(bank)))}.")
    rom = Rom(fixed, 0x10000 - len(fixed), "6502:LE:16:default")
    rom.parts = [(f"bank{i:02}", 0x8000, b, True) for i, b in enumerate(banks)]
    rom.notes.append("NES games were written in assembly. Expect rough pseudo-C: compare every function with the running game.")
    if banks:
        rom.notes.append(f"Mapper {mapper}: {len(banks)} switched banks. All are shown at 8000" + (", but some may run at A000 or C000. Their jumps then look wrong." if size == 0x2000 else ". A call from one bank to another is not resolved."))
    rom.ram("RAM", 0, 0x800)
    rom.ram("PPU", 0x2000, 8, "rwv")
    rom.ram("APU_IO", 0x4000, 0x20, "rwv")
    rom.ram("SAVE", 0x6000, 0x2000)
    for i, n in enumerate("PPUCTRL PPUMASK PPUSTATUS OAMADDR OAMDATA PPUSCROLL PPUADDR PPUDATA".split()):
        rom.plan.append(f"label\t{0x2000 + i:x}\t{n}")
    for at, n in {0x4014: "OAMDMA", 0x4015: "APU_STATUS", 0x4016: "JOY1", 0x4017: "JOY2"}.items():
        rom.plan.append(f"label\t{at:x}\t{n}")
    def vectors(body, part="-"):
        for name, at in zip(("nmi", "reset", "irq"), struct.unpack("<3H", body[-6:])):
            if at >= 0x8000 and at - (0x10000 - len(body)) in range(len(body)):
                rom.code(at, name=name, part=part)
    vectors(fixed)
    if size == 0x8000:
        for name, _, body, _ in rom.parts:
            vectors(body, name)

    def calls(body, at, part):
        """Targets of JSR that come right after the end of another routine."""
        hits = set()
        for m in re.finditer(rb"(?=\x20(..))", body, re.S):
            to = struct.unpack("<H", m[1])[0] - at
            if 3 <= to < len(body) and (body[to - 1] in (0x60, 0x40) or body[to - 3] in (0x4C, 0x6C)):
                hits.add(to + at)
        for h in sorted(hits):
            rom.code(h, part=part)
    calls(fixed, rom.base, "-")
    for name, at, body, _ in rom.parts:
        calls(body, at, name)
    return rom


# ---------------------------------------------------------------- 68000 (Genesis / Mega Drive)

def genesis(data: bytes, interleaved: bool = False) -> Rom:
    if interleaved:  # .smd: a 512-byte header, then blocks of 8 KB odd bytes and 8 KB even bytes
        body, out = data[512:], bytearray()
        for i in range(0, len(body) - 0x3FFF, 0x4000):
            block = bytearray(0x4000)
            block[1::2], block[0::2] = body[i:i + 0x2000], body[i + 0x2000:i + 0x4000]
            out += block
        data = bytes(out)
    if len(data) < 0x202 or b"SEGA" not in data[0x100:0x110]:
        raise ValueError("This is not a Genesis ROM: there is no SEGA text at 0x100.")
    data = data[:0x400000]
    data += b"\0" * (len(data) & 1)
    rom = Rom(data, 0, "68000:BE:32:default")
    rom.notes.append("The game's RAM shows up as ffff0000 to ffffffff, and sometimes as 00ff0000 to 00ffffff: both are the same memory.")
    rom.ram("RAM", 0xFFFF0000, 0x10000)
    rom.ram("RAM_24BIT", 0xFF0000, 0x10000)
    rom.ram("Z80_RAM", 0xA00000, 0x10000, "rwv")
    rom.ram("IO", 0xA10000, 0x2000, "rwv")
    rom.ram("VDP", 0xC00000, 0x20, "rwv")
    for at, n in {0xC00000: "VDP_DATA", 0xC00004: "VDP_CTRL", 0xA10003: "JOY1_DATA", 0xA10005: "JOY2_DATA", 0xA11100: "Z80_BUSREQ", 0xA11200: "Z80_RESET"}.items():
        rom.plan.append(f"label\t{at:x}\t{n}")
    names = {1: "reset", 2: "bus_error", 3: "address_error", 4: "illegal", 26: "irq2_external", 28: "irq4_hblank", 30: "irq6_vblank"}
    vectors = struct.unpack(">64I", data[:256])
    seen = set()
    for i in list(names) + [n for n in range(5, 48) if n not in names]:
        at = vectors[i]
        if 0x200 <= at < len(data) and at % 2 == 0 and at not in seen:
            seen.add(at)
            rom.code(at, name=names.get(i, "-"))
    words = array("H", data)
    words.byteswap()

    def starts(at):  # right after the end of another routine, or it saves registers first
        if not 0x200 <= at < len(data) or at % 2:
            return False
        i = at >> 1
        return words[i - 1] in (0x4E75, 0x4E73) or words[i - 2] in (0x6000, 0x4EFA) or words[i - 3] == 0x4EF9 or words[i] in (0x48E7, 0x4E56)
    for i in range(0x100, len(words) - 2):
        w = words[i]
        if w == 0x4EB9:
            at = words[i + 1] << 16 | words[i + 2]
        elif w in (0x4EBA, 0x6100):
            at = i * 2 + 2 + ((words[i + 1] ^ 0x8000) - 0x8000)
        elif w >> 8 == 0x61 and w & 0xFF and w & 0xFF != 0xFF:
            at = i * 2 + 2 + ((w & 0xFF ^ 0x80) - 0x80)
        else:
            continue
        if at not in seen and starts(at):
            seen.add(at)
            rom.code(at)
    return rom


def prepare(path: Path, platform: str, memory: str = "") -> Rom | None:
    """What Ghidra needs to open this ROM, or None when Ghidra can open the file itself. `memory`: the running game, see `_copied_later`."""
    if platform == "gba":
        return gba(path.read_bytes(), memory)
    if platform == "genesis":
        data = path.read_bytes()
        return genesis(data, path.suffix.lower() == ".smd" and b"SEGA" not in data[0x100:0x110])
    reader = {"nds": nds, "nes": nes}.get(platform)
    return reader(path.read_bytes()) if reader else None


def ghidra_arguments(rom: Rom, name: str, folder: Path) -> tuple[Path, list[str], list[str]]:
    """Write the files for PrepareRom.java. Returns the file to import, the import options and the scripts."""
    image, plan = folder / (re.sub(r"[^\w.-]", "_", name) + ".rom"), folder / "plan.txt"
    image.write_bytes(rom.image)
    lines = ["main\t" + ("ram" if rom.writable else "rom")]
    for part, at, body, shared in rom.parts:
        (folder / part).write_bytes(body)
        lines.append(f"part\t{part}\t{at:x}\t{folder / part}\t{'shared' if shared else 'own'}")
    plan.write_text("\n".join(lines + rom.plan) + "\n", "utf-8")
    return image, ["-loader", "BinaryLoader", "-loader-baseAddr", f"0x{rom.base:x}", "-processor", rom.processor, "-preScript", "PrepareRom.java", str(plan)], ["-postScript", "FinishRom.java"]
