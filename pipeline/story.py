"""The story scripts of Webfoot's Game Boy Advance games: a small stack language that two games of one maker share.

Both games number the commands alike. They differ in how a jump is stored, and the later one has one command more.
Command: a number, and for some an operand. 0 pushes a byte. 1 pushes a number of any size: 7 bits a byte, the highest first,
the highest bit says that more follows, and the lowest bit of the result is the sign. 2 calls the game's function with that
number, 3 and 21 to 26 change a variable, 17 ends, 18 jumps, 19 jumps when the top is zero, 28 loops back, 29 pushes several.
"""
from typing import NamedTuple

JUMPS = (18, 19, 28)
BYTE = (0, 2, 3, 21, 22, 23, 24, 25, 26)


class StoryError(ValueError):
    pass


class Dialect(NamedTuple):
    name: str
    wide_jumps: bool  # two bytes, highest first, counted from the operand's start. Otherwise one byte, counted from its end
    last: int         # the highest command number


SHORT = Dialect("short", False, 29)
WIDE = Dialect("wide", True, 30)


class Op(NamedTuple):
    code: int
    args: tuple = ()  # a jump holds the place of its target in the list


class Block(NamedTuple):
    next: int
    kind: int
    data: bytes


def _number(data: bytes, at: int) -> tuple[int, int]:
    value = 0
    while True:
        if at >= len(data):
            raise StoryError("the script is cut off inside a number")
        value = value << 7 | data[at] & 127
        at += 1
        if not data[at - 1] & 128:
            return (-(value >> 1) if value & 1 else value >> 1), at


def _packed(value: int) -> bytes:
    value = abs(value) << 1 | (value < 0)
    out = [value & 127]
    while value := value >> 7:
        out.insert(0, value & 127 | 128)
    return bytes(out)


def _one(data: bytes, at: int, dialect: Dialect) -> tuple[int, tuple, int]:
    """One command: its number, its operands (a jump's is the address it leads to), and where the next one starts."""
    need = lambda n: at + n <= len(data)
    if not need(1):
        raise StoryError(f"the script is cut off at byte {at}")
    code, start = data[at], at
    at += 1
    if code > dialect.last:
        raise StoryError(f"unknown command {code} at byte {start}")
    if code in BYTE:
        if not need(1):
            raise StoryError(f"command {code} at byte {start} is cut off")
        return code, (data[at],), at + 1
    if code == 1:
        value, at = _number(data, at)
        return code, (value,), at
    if code == 29:
        if not need(1):
            raise StoryError(f"command {code} at byte {start} is cut off")
        values, count = [], data[at]
        at += 1
        for _ in range(count):
            value, at = _number(data, at)
            values.append(value)
        return code, tuple(values), at
    if code in JUMPS:
        size = 2 if dialect.wide_jumps else 1
        if not need(size):
            raise StoryError(f"command {code} at byte {start} is cut off")
        distance = int.from_bytes(data[at:at + size], "big")
        origin = at if dialect.wide_jumps else at + size
        return code, (origin - distance if code == 28 else origin + distance,), at + size
    return code, (), at


def read_code(data: bytes, dialect: Dialect) -> tuple[list[Op], int]:
    """The commands in address order, and how many bytes they take. The code ends after the last command that can be reached."""
    found, todo = {}, [0]
    while todo:
        at = todo.pop()
        while at not in found:
            if at < 0:
                raise StoryError("a jump leads in front of the script")
            code, args, after = _one(data, at, dialect)
            found[at] = (code, args, after)
            if code in JUMPS:
                todo.append(args[0])
            if code in (17, 18):
                break
            at = after
    order, end, spans = sorted(found), 0, []
    for at in order:
        if at < end:
            raise StoryError(f"a jump leads into the middle of a command, at byte {at}")
        while end < at:  # never reached, but part of the script
            code, args, after = _one(data, end, dialect)
            if after > at:
                raise StoryError(f"a jump leads into the middle of a command, at byte {at}")
            spans.append((end, code, args))
            end = after
        spans.append((at, found[at][0], found[at][1]))
        end = found[at][2]
    place = {at: i for i, (at, _, _) in enumerate(spans)}
    try:
        return [Op(code, (place[args[0]],) if code in JUMPS else args) for _, code, args in spans], end
    except KeyError as e:
        raise StoryError(f"a jump leads into the middle of a command, at byte {e.args[0]}") from None


def write_code(ops: list[Op], dialect: Dialect) -> bytes:
    size = 2 if dialect.wide_jumps else 1
    parts = []
    for op in ops:
        if op.code > dialect.last:
            raise StoryError(f"command {op.code} does not exist in the {dialect.name} form")
        if op.code in JUMPS:
            parts.append(bytes([op.code]) + bytes(size))
        elif op.code == 1:
            parts.append(bytes([1]) + _packed(op.args[0]))
        elif op.code == 29:
            parts.append(bytes([29, len(op.args)]) + b"".join(map(_packed, op.args)))
        else:
            if any(not 0 <= a <= 255 for a in op.args):
                raise StoryError(f"command {op.code} cannot hold {op.args}")
            parts.append(bytes([op.code, *op.args]))
    starts = [0]
    for part in parts:
        starts.append(starts[-1] + len(part))
    for i, op in enumerate(ops):
        if op.code in JUMPS:
            origin = starts[i] + 1 + (0 if dialect.wide_jumps else size)
            distance = (origin - starts[op.args[0]]) if op.code == 28 else starts[op.args[0]] - origin
            if not 0 <= distance < 1 << 8 * size:
                raise StoryError(f"the jump at command {i} is too far for the {dialect.name} form: {distance} bytes")
            parts[i] = bytes([op.code]) + distance.to_bytes(size, "big")
    return b"".join(parts)


def unpack(data: bytes) -> tuple[bytes, int]:
    """Contents of a piece packed with JCALG1, and the bytes it takes. Its bits come in words of 32, highest first."""
    out, word, left, used = bytearray(), 0, 0, 0

    def bit() -> int:
        nonlocal word, left, used
        if not left:
            if used + 4 > len(data):
                raise StoryError("the packed piece is cut off")
            word, left, used = int.from_bytes(data[used:used + 4], "little"), 32, used + 4
        left -= 1
        return word >> left & 1

    def number(count: int) -> int:
        value = 0
        for _ in range(count):
            value = value << 1 | bit()
        return value

    def integer() -> int:
        value = 1
        while True:
            value = value << 1 | bit()
            if not bit():
                return value

    def repeat(back: int, count: int) -> None:
        if not 0 < back <= len(out):
            raise StoryError("the packed piece repeats something before its start")
        for _ in range(count):
            out.append(out[-back])

    last, base, letter, offset = 1, 8, 0, 0
    while True:
        if bit():
            out.append(number(letter) + offset & 255)
        elif bit():
            high = integer()
            if high == 2:
                repeat(last, integer())
                continue
            last = (high - 3 << base) + number(base)
            count = integer()
            count += 3 if last >= 0x10000 else 2 if last >= 0x37FF else 1 if last >= 0x27F else 4 if last <= 127 else 0
            repeat(last, count)
        elif bit():
            back = number(4) - 1
            if back == 0:
                out.append(0)
            elif back > 0:
                repeat(back, 1)
            elif bit():
                while True:
                    out.extend(number(8) for _ in range(256))
                    if not bit():
                        break
            else:
                letter = 7 + bit()
                offset = 0 if letter == 8 else number(8)
        else:
            back, count = number(7), 2 + number(2)
            if back:
                last = back
                repeat(back, count)
            elif count == 2:
                return bytes(out), used
            else:
                base = number(count + 1)


def pack(data: bytes) -> bytes:
    """A piece that `unpack` and the games read. Simple: letters as they are, and what stood up to 127 bytes earlier."""
    bits = ["001" "0000" "0" "1"]  # letters are 8 bits from here on
    at = 0
    while at < len(data):
        best = back = 0
        for b in range(1, min(127, at) + 1):
            n = 0
            while at + n < len(data) and data[at + n] == data[at + n - b]:
                n += 1
            if n > best:
                best, back = n, b
        if best >= 6:  # the general form, whose count is stored 4 smaller for near places
            bits.append("01" + _integer(3) + f"{back:08b}" + _integer(best - 4))
            at += best
        elif best >= 2:
            best = min(best, 5)
            bits.append(f"000{back:07b}{best - 2:02b}")
            at += best
        else:
            bits.append(f"1{data[at]:08b}")
            at += 1
    text = "".join(bits) + "000" "0000000" "00"
    text += "0" * (-len(text) % 32)
    return b"".join(int(text[i:i + 32], 2).to_bytes(4, "little") for i in range(0, len(text), 32))


def _integer(value: int) -> str:
    """At least 2: its bits behind the first, each followed by whether more come."""
    digits = f"{value:b}"[1:]
    return "".join(d + ("1" if i < len(digits) - 1 else "0") for i, d in enumerate(digits))
