"""Writes the Rust of a ROM's functions without any model, from the exact meaning of every machine instruction (Ghidra's p-code, exported as pcode.tsv).

The registers become local variables, and each stretch of code without a jump becomes one arm of a `match`. What nobody reads, such as most processor flags, is left out.
Memory, calls and the stack go through `Gba`, as in ports that are written by hand, so both kinds call each other. The comparison with the ROM judges the result.
Nothing in here is about one game. What belongs to one processor is in `PROCESSORS`; registers, sizes and byte order come from the export."""
import functools
import re
from dataclasses import dataclass, field
from pathlib import Path

# Which registers hold arguments and results, the stack and the return address. `several` is the address when many registers are read at once. `flags`: some functions answer with them.
# `free`: these too. `kept`: what a function must leave as it was. `call`: the text of an instruction that calls, even where Ghidra takes it for a jump.
# `back` is what a function gets as its return address: `in_lr` in gba.rs.
PROCESSORS = {"ARM": {"all": [f"r{i}" for i in range(13)], "arguments": ["r0", "r1", "r2", "r3"], "result": ["r0", "r1"], "sp": "sp",
                      "link": "lr", "back": 0x0FF1, "code": 1, "ignore": {"setISAMode"}, "system": "software_interrupt", "several": "mult_addr",
                      "flags": ["ng", "zr", "cy", "ov"], "free": ["r1", "r2", "r3", "r12"], "kept": [f"r{i}" for i in range(4, 12)], "call": re.compile(r"bl ")}}
MOST = 160  # letters of an expression that is put where it is used, instead of into a variable


class Unsupported(Exception):
    """Something in this function has no certain translation."""


@dataclass
class Op:
    at: int                 # address of the instruction
    name: str
    out: tuple | None       # (space, offset, bytes)
    into: list


@dataclass
class Code:
    """The operations of one function in order, where each instruction begins, and what comes after it."""
    ops: list = field(default_factory=list)
    first: dict = field(default_factory=dict)   # address -> number of its first operation
    after: dict = field(default_factory=dict)   # address -> address of the next instruction, or None
    jumps: dict = field(default_factory=dict)   # address -> where its computed jump can go


@dataclass
class Program:
    processor: dict
    big: bool
    registers: list         # (offset, bytes, name)
    functions: dict         # address -> Code
    same: dict              # a function that only goes on to another one -> that one
    via: dict               # a function that only jumps to the address in a register -> name of the register
    tells: dict = field(default_factory=dict)  # functions that answer with the processor's flags or other registers that are free after a call: `answers`
    wants: dict = field(default_factory=dict)  # functions written by hand that take something in registers that no compiler uses for it: which
    leaves: dict = field(default_factory=dict)  # and those that give something in them


def _number(text: str) -> int:
    return int(text.split(":")[-1], 16)


def load(folder: Path) -> Program:
    registers, functions, same, via, code, at, big, kind, text = [], {}, {}, {}, None, 0, False, "", ""
    jumps = []

    def place(x):
        if x == "-":
            return None
        space, offset, size = x.split(":")
        return space, int(offset, 16), int(size)
    with (folder / "pcode.tsv").open(encoding="utf-8") as lines:
        for line in lines:
            what, *x = line.rstrip("\n").split("\t")
            if what == "P":
                code.ops.append(Op(at, x[0], place(x[1]), [place(v) for v in x[2:]]))
                if x[0] == "BRANCH":
                    jumps.append((code, len(code.ops) - 1, text))
                elif x[0] == "INT_LEFT" and re.match(r"mrs\w*\s+\w+,\s*cpsr", text) and x[1][0] == "r":  # Ghidra leaves out the mode, and games run in System mode
                    code.ops.append(Op(at, "INT_OR", place(x[1]), [place(x[1]), ("c", 0x1F, 4)]))
            elif what == "I":
                at, text = _number(x[0]), x[2]
                code.first[at] = len(code.ops)
                code.after[at] = None if x[1] == "-" else _number(x[1])
            elif what == "J":
                code.jumps[at] = [_number(v) for v in x]
            elif what == "F":
                code = functions[_number(x[0])] = Code()
            elif what == "R":
                registers.append((int(x[0], 16), int(x[1]), x[2].lower()))
            elif what == "T":
                same[_number(x[0])] = _number(x[1])
            elif what == "V":
                via[_number(x[0])] = int(x[1], 16)
            elif what == "E":
                big, kind = x[0] == "big", x[1].split(":")[0]
    if kind not in PROCESSORS:
        raise Unsupported(f"the writer does not know yet how programs for the processor {kind} pass arguments: add it to PROCESSORS in lift.py")
    for a, c in functions.items():  # a bridge to code of another kind, such as `bx pc`: calls go to its other end
        to = [x for places in c.jumps.values() for x in places]
        if len(to) == 1 and to[0] not in c.first and len(c.first) <= 3 and not any(o.name in ("LOAD", "STORE", "CALL", "CALLIND", "CBRANCH", "RETURN") for o in c.ops):
            same.setdefault(a, to[0])
    cpu, names = PROCESSORS[kind], {o: n for o, _, n in registers}
    for c, n, text in jumps:
        op = c.ops[n]
        if cpu["call"].match(text) and (op.into[0][1] in functions or op.into[0][1] not in c.first):
            op.name = "CALL"
            if c.after[op.at] is None and (after := min((a for a in c.first if a > op.at), default=0)) - op.at <= 4 and after:
                c.after[op.at] = after
    program = Program(cpu, big, sorted(registers), functions, same, {a: names[o] for a, o in via.items()})
    for a, c in functions.items():
        written, maybe, saved, used = set(), set(), set(), set()
        perhaps = None  # an instruction that only works under a condition (`ldreq r6,[r1]`): what it writes may still be the caller's
        for op in c.ops:
            if op.name == "CBRANCH":
                perhaps = op.at
            for i, v in enumerate(op.into):
                if v[0] == "r" and (x := names.get(v[1])) in cpu["kept"] and x not in written:
                    (saved if op.name == "COPY" or op.name == "STORE" and i == 2 else used).add(x)
            if op.out and op.out[0] == "r" and names.get(op.out[1]) in cpu["kept"]:
                (maybe if op.at == perhaps else written).add(names[op.out[1]])
        written |= maybe
        if used:
            program.wants[a] = used
        if written - (saved - used):  # `mov r11,r8` alone does not mean that it keeps r8 for later
            program.leaves[a] = written - (saved - used)
    return program


# ---------------------------------------------------------------- Expressions

@dataclass
class E:
    """Rust text. Numbers of up to 4 bytes are a u32 with zeros in front, those of 8 bytes a u64. `yes` marks a condition (bool)."""
    text: str
    size: int = 4
    yes: bool = False
    value: int | None = None
    reads: frozenset = frozenset()  # the variables in it
    memory: bool = False            # it reads memory
    half: str = ""                  # it is the 16-bit number at this address, and nothing else

    def number(self) -> str:
        return f"({self.text}) as u32" if self.yes else self.text

    def inner(self) -> str:
        """As part of something larger."""
        t = self.number()
        return t if re.fullmatch(r"\w+|[\w.:]+\([^()]*\)", t) else f"({t})"

    def condition(self) -> str:
        return self.text if self.yes else f"{self.inner()} != 0"


def constant(v: int, size: int) -> E:
    v &= (1 << size * 8) - 1
    return E((str(v) if v < 10 else f"0x{v:x}") + ("u64" if size == 8 else "u32"), size, value=v)


def _signed(e: E) -> str:
    return e.inner() + {1: " as u8 as i8 as i32", 2: " as u16 as i16 as i32", 4: " as i32", 8: " as i64"}[e.size]


def _cut(text: str, size: int) -> str:
    return text if size in (4, 8) else f"({text}) & 0x{(1 << size * 8) - 1:x}"


def calculate(name: str, size: int, a: list[E]) -> E:
    """One operation on numbers."""
    if any(x.size not in (1, 2, 4, 8) for x in a) or size not in (1, 2, 4, 8):
        raise Unsupported(f"{name} with numbers of an unusual size")
    x = a[0]
    y = a[1] if len(a) > 1 else None
    wide = 64 if x.size == 8 else 32
    done = functools.partial(E, size=size, reads=frozenset().union(*(i.reads for i in a)), memory=any(i.memory for i in a))
    if all(i.value is not None for i in a) and (v := _fold(name, size, a)) is not None:
        return constant(v, size)
    if name == "COPY":
        return E(x.text, size, x.yes, x.value, x.reads, x.memory, x.half)
    compare = {"INT_EQUAL": "==", "INT_NOTEQUAL": "!=", "INT_LESS": "<", "INT_LESSEQUAL": "<="}
    if name in compare:
        if y.value is not None and x.yes and name in ("INT_EQUAL", "INT_NOTEQUAL") and y.value < 2:
            return done(x.text if (name == "INT_EQUAL") == bool(y.value) else f"!({x.text})", yes=True)
        return done(f"{x.inner()} {compare[name]} {y.inner()}", yes=True)
    if name in ("INT_SLESS", "INT_SLESSEQUAL"):
        return done(f"({_signed(x)}) {'<' if name == 'INT_SLESS' else '<='} ({_signed(y)})", yes=True)
    if name in ("BOOL_AND", "BOOL_OR", "BOOL_XOR"):
        return done(f"({x.condition()}) {dict(BOOL_AND='&', BOOL_OR='|', BOOL_XOR='^')[name]} ({y.condition()})", yes=True)
    if name == "BOOL_NEGATE":
        return done(f"!({x.condition()})", yes=True)
    if name in ("INT_ADD", "INT_SUB", "INT_MULT"):
        if name != "INT_MULT" and y.value == 0:
            return E(x.number(), size, reads=x.reads, memory=x.memory)
        return done(_cut(f"{x.inner()}.wrapping_{dict(INT_ADD='add', INT_SUB='sub', INT_MULT='mul')[name]}({y.number()})", size))
    if name in ("INT_AND", "INT_OR", "INT_XOR"):
        return done(f"{x.inner()} {dict(INT_AND='&', INT_OR='|', INT_XOR='^')[name]} {y.inner()}")
    if name in ("INT_NEGATE", "INT_2COMP"):
        return done(_cut(f"!{x.inner()}" if name == "INT_NEGATE" else f"0{'u64' if size == 8 else 'u32'}.wrapping_sub({x.number()})", size))
    if name in ("INT_LEFT", "INT_RIGHT", "INT_SRIGHT"):
        if y.value is not None and y.value < x.size * 8:
            n = str(y.value)
            if name == "INT_LEFT":
                return done(_cut(f"{x.inner()} << {n}", size))
            return done(f"{x.inner()} >> {n}" if name == "INT_RIGHT" else _cut(f"(({_signed(x)}) >> {n}) as u{wide}", size))
        by = y.inner() + ("" if y.size < 8 else ".min(255) as u32")
        if name == "INT_SRIGHT":
            return done(_cut(f"(({_signed(x)}) >> ({by}).min({x.size * 8 - 1})) as u{wide}", size))
        return done(_cut(f"{x.inner()}.checked_{'shl' if name == 'INT_LEFT' else 'shr'}({by}).unwrap_or(0)", size))
    if name == "INT_ZEXT":
        return done(f"{x.inner()} as u64" if size == 8 and x.size < 8 else x.number())
    if name == "INT_SEXT" and x.half and size == 4:
        return done(f"m.load16s({x.half})")
    if name == "INT_SEXT":
        return done(f"({_signed(x)}) as i64 as u64" if size == 8 else _cut(f"({_signed(x)}) as u32", size))
    if name == "INT_CARRY":
        return done(f"{x.inner()}.checked_add({y.number()}).is_none()" if x.size > 3 else f"{x.inner()} + {y.inner()} > 0x{(1 << x.size * 8) - 1:x}", size=1, yes=True)
    if name in ("INT_SCARRY", "INT_SBORROW") and x.size > 3:
        return done(f"({_signed(x)}).checked_{'add' if name == 'INT_SCARRY' else 'sub'}({_signed(y)}).is_none()", size=1, yes=True)
    if name in ("INT_DIV", "INT_REM", "INT_SDIV", "INT_SREM") and x.size > 3:
        one, two = (f"({_signed(i)})" if name[4] == "S" else i.inner() for i in a)
        return done(f"{one}.wrapping_{'div' if name.endswith('DIV') else 'rem'}({two}) as u{wide}")
    if name == "SUBPIECE":
        shifted = f"{x.inner()} >> {y.value * 8}" if y.value else x.number()
        return done(f"({shifted}) as u32" if x.size == 8 and size == 4 else shifted if size == x.size - y.value else _cut(f"({shifted}) as u32", size))
    if name == "PIECE" and size == 8:
        return done(f"({x.inner()} as u64) << {y.size * 8} | {y.inner()} as u64")
    if name == "PIECE":
        return done(f"{x.inner()} << {y.size * 8} | {y.inner()}")
    if name in ("POPCOUNT", "LZCOUNT"):
        return done(f"{x.inner()}.count_ones()" if name == "POPCOUNT" else f"{x.inner()}.leading_zeros() - {wide - x.size * 8}")
    raise Unsupported(f"the operation {name}")


def _fold(name: str, size: int, a: list[E]) -> int | None:
    x, y = a[0].value, a[1].value if len(a) > 1 else 0
    bits = a[0].size * 8
    s = lambda v: v - (1 << bits) if v >> (bits - 1) else v
    plain = {"COPY": lambda: x, "INT_ZEXT": lambda: x, "INT_SEXT": lambda: s(x), "INT_EQUAL": lambda: x == y, "INT_NOTEQUAL": lambda: x != y, "INT_LESS": lambda: x < y, "INT_LESSEQUAL": lambda: x <= y,
             "INT_SLESS": lambda: s(x) < s(y), "INT_SLESSEQUAL": lambda: s(x) <= s(y), "BOOL_AND": lambda: x & y, "BOOL_OR": lambda: x | y, "BOOL_XOR": lambda: x ^ y, "BOOL_NEGATE": lambda: x ^ 1,
             "INT_ADD": lambda: x + y, "INT_SUB": lambda: x - y, "INT_MULT": lambda: x * y, "INT_AND": lambda: x & y, "INT_OR": lambda: x | y, "INT_XOR": lambda: x ^ y, "INT_NEGATE": lambda: ~x, "INT_2COMP": lambda: -x,
             "INT_LEFT": lambda: x << y if y < bits else 0, "INT_RIGHT": lambda: x >> y if y < bits else 0, "INT_SRIGHT": lambda: s(x) >> min(y, bits - 1), "SUBPIECE": lambda: x >> y * 8}
    return int(plain[name]()) if name in plain else None


# ---------------------------------------------------------------- One function

class _Writer:
    def __init__(self, program: Program, f: dict, known: dict, rom, strict=False):
        self.p, self.f, self.known, self.rom = program, f, known, rom
        self.strict = strict  # leave out what is only passed on because nobody knows whether it is needed
        self.cpu = program.processor
        if f["address"] not in program.functions:
            raise Unsupported("its instructions were not exported: split the ROM again")
        self.code = program.functions[f["address"]]
        self.ops = self.code.ops
        if not self.ops:
            raise Unsupported("it has no instructions")
        self.sizes, self.ends = {name: size for _, size, name in program.registers}, {}
        goal = self.place(f["address"])
        if goal[0] != "op":
            raise Unsupported("it has no instructions")
        self.start = goal[1]
        self.tells = program.tells.get(f["address"], set())
        self.pushes = set()
        self.asks = None  # `overlooked` sets this: the arguments that each function was seen to read
        self.mine = program.leaves.get(f["address"], set())
        self.sends = any(op.name == "LOAD" and op.out[0] == "r" and op.into[1][0] == "c" and self.variable(op.out)[0] == self.cpu["link"] for op in self.ops)  # it chooses itself where the next function returns to

    # Variables. A register that is used in parts is one variable.
    def variable(self, v) -> tuple[str, int, int]:
        """Name, bytes, and how many bits the wanted part is above the bottom."""
        space, offset, size = v
        if space == "u":
            name = f"t_{offset:x}" + ("" if size in (4, 1) else f"_{size}") + ("b" if size == 1 else "")
            self.sizes[name] = size
            return name, size, 0
        for at, whole, name in self.p.registers:
            if at <= offset and offset + size <= at + whole:
                if whole not in (1, 2, 4, 8):
                    break
                self.sizes[name] = whole
                above = whole - size - (offset - at) if self.p.big else offset - at
                return name, whole, above * 8
        raise Unsupported(f"the register at 0x{offset:x} with {size} bytes")

    def read(self, v, known: dict) -> E:
        space, offset, size = v
        if space == "c":
            return constant(offset, size)
        if space == "m":
            return self.memory(constant(offset, 4), size)
        name, whole, up = self.variable(v)
        e = known.get(name) or E(name, whole, reads=frozenset([name]))
        return e if whole == size else calculate("SUBPIECE", size, [e, constant(up // 8, 4)])

    def memory(self, a: E, size: int) -> E:
        if size not in (1, 2, 4):
            raise Unsupported(f"reading {size} bytes at once")
        if a.value is not None and a.value % size == 0 and (v := self.rom(a.value, size)) is not None:
            return constant(v, size)
        return E(f"m.u8({a.number()}) as u32" if size == 1 else f"m.load{size * 8}({a.number()})", size, reads=a.reads, memory=True, half=a.number() if size == 2 else "")

    # The way through the code
    def goal(self, op: Op, number: int, v):
        """Where a jump goes: ("op", its number), or ("away", address) for another function."""
        if v[0] == "c":  # so many operations further, inside this instruction
            to = number + ((v[1] ^ 0x80000000) - 0x80000000)
            return self.next(op.at) if to >= self.end(op.at) else ("op", to)
        return self.place(v[1])

    def place(self, address: int):
        for _ in range(1000):  # an instruction that does nothing has no operations: go on to the one after it
            if address not in self.code.first or self.end(address) > self.code.first[address]:
                break
            if (address := self.code.after[address]) is None:
                return "nowhere", 0
        return ("op", self.code.first[address]) if address in self.code.first else ("away", address)

    def end(self, address: int) -> int:
        """The number of the first operation after this instruction."""
        if address not in self.ends:
            n = self.code.first[address]
            while n < len(self.ops) and self.ops[n].at == address:
                n += 1
            self.ends[address] = n
        return self.ends[address]

    def next(self, address: int):
        after = self.code.after[address]
        return ("nowhere", 0) if after is None else self.place(after)

    def follow(self, number: int):
        """What comes after this operation when it does not jump."""
        return ("op", number + 1) if number + 1 < self.end(self.ops[number].at) else self.next(self.ops[number].at)

    def blocks(self) -> list[tuple[int, int]]:
        starts = {self.start}
        for n, op in enumerate(self.ops):
            if op.name in ("BRANCH", "CBRANCH"):
                goal = self.goal(op, n, op.into[0])
                if goal[0] == "op":
                    starts.add(goal[1])
            if op.name in ("BRANCH", "CBRANCH", "BRANCHIND", "RETURN"):
                starts.add(n + 1)
            if self.follow(n) != ("op", n + 1):
                starts.add(n + 1)
                if self.follow(n)[0] == "op":
                    starts.add(self.follow(n)[1])
            if op.name == "BRANCHIND":
                starts |= {goal[1] for a in self.code.jumps.get(op.at, []) if (goal := self.place(a))[0] == "op"}
        cuts = sorted(s for s in starts if s < len(self.ops))
        return [(a, b) for a, b in zip(cuts, [*cuts[1:], len(self.ops)])]

    def called(self, op: Op):
        """The function that a call reaches: ("at", address) or ("in", register)."""
        a = op.into[0][1]
        for _ in range(20):
            if a in self.p.via:
                return "in", self.p.via[a]
            if a not in self.p.same:
                break
            a = self.p.same[a]
        return "at", a

    def takes(self, target) -> list[str]:
        """The registers that a call reads."""
        if self.asks is not None:
            return sorted(self.asks.get(target[1], ())) if target[0] == "at" else []
        if self.strict:
            return []  # often only what was left there: Ghidra counts too many arguments rather than too few
        f = self.known.get(target[1]) if target[0] == "at" else None
        if not f:
            return self.cpu["all"] if target[0] == "in" else self.cpu["arguments"]
        slots = [x.split(":")[0] for p in f["arguments"] for x in p]
        return [x for x in slots if x in self.cpu["all"]]

    def uses(self, n: int) -> tuple[set, set]:
        """The variables that an operation reads, and those that it sets as a whole."""
        op, reads, sets = self.ops[n], set(), set()
        for i, v in enumerate(op.into):
            if v[0] in "ru" and not (self.asks is not None and op.name == "STORE" and i == 2 and op.at in self.pushes):  # `push {r3, lr}` only makes room
                reads.add(self.variable(v)[0])
        if op.out and op.out[0] in "ru":
            name, whole, _ = self.variable(op.out)
            (sets if whole == op.out[2] else reads).add(name)
        cpu = self.cpu
        every = {cpu["sp"]} if self.strict else {*cpu["all"], cpu["sp"]}
        end = {cpu["link"], *self.tells, *self.mine}  # what counts when this function is over
        if op.name == "CALL":
            target = self.called(op)
            reads |= {*self.takes(target), cpu["sp"]} | ({target[1]} if target[0] == "in" else set()) | self.p.wants.get(target[1], set())
            sets |= {*cpu["result"], *cpu["flags"]} | self.p.leaves.get(target[1], set()) | self.p.tells.get(target[1], set())
        elif op.name == "CALLIND":
            reads |= every
            sets |= {*cpu["result"], *cpu["flags"]}
        elif op.name == "BRANCHIND":
            reads |= every | end
        elif op.name == "RETURN":
            reads = {*(cpu["result"][:(self.f["result"] + 3) // 4] if self.strict else cpu["result"])} | end - {cpu["link"]}  # the address is known: back to the caller
        elif op.name == "CALLOTHER " + cpu["system"]:
            which = op.into[1][1] if self.asks is not None else 0
            which = which >> 16 if which > 0xFFFF else which
            reads |= {*(cpu["arguments"] if self.asks is None else cpu["arguments"][:BIOS_TAKES[which] if which < len(BIOS_TAKES) else 0]), cpu["sp"]}
        if self.asks is not None and op.name in ("CALL", "CALLIND"):
            sets |= set(cpu["arguments"])  # a call leaves nothing in these
        for goal in [self.goal(op, n, op.into[0])] if op.name in ("BRANCH", "CBRANCH") else []:
            if goal[0] == "away":
                reads |= every | end
        return reads, sets

    def leaves(self, last: int) -> set:
        """What is read when the code goes on in another function after this block, without a jump."""
        kind = "" if self.ops[last].name in ("BRANCH", "BRANCHIND", "RETURN") else self.follow(last)[0]
        every = {self.cpu["sp"], self.cpu["link"], *self.tells, *self.mine, *([] if self.strict else self.cpu["all"])}
        return every if kind == "away" else every - {self.cpu["link"]} if kind == "nowhere" else set()

    def after(self, last: int) -> list[int]:
        """The operations that can come after the last one of a block."""
        op, out = self.ops[last], []
        if op.name in ("BRANCH", "CBRANCH"):
            out.append(self.goal(op, last, op.into[0]))
        if op.name == "BRANCHIND":
            out += [self.place(a) for a in self.code.jumps.get(op.at, [])]
        if op.name not in ("BRANCH", "BRANCHIND", "RETURN"):
            out.append(self.follow(last))
        return [n for kind, n in out if kind == "op"]

    def restores(self, op: Op) -> bool:
        """One of several registers that are read together, as at the end of a function. When nobody needs it, it can go."""
        return op.into[1][0] == "r" and self.variable(op.into[1])[0] == self.cpu.get("several")

    WORK = re.compile("STORE|BRANCH|CBRANCH|BRANCHIND|CALL.*|RETURN")

    def needed(self, blocks) -> tuple[list[bool], dict]:
        """Which operations somebody reads the result of, and what is still read after each block."""
        uses = [self.uses(n) for n in range(len(self.ops))]
        hardware = [bool(self.WORK.fullmatch(op.name)) or op.name == "LOAD" and not self.restores(op) for op in self.ops]  # reading a hardware register can do something
        start_of = {a: k for k, (a, _) in enumerate(blocks)}
        goes = [[start_of[n] for n in self.after(b - 1) if n in start_of] for _, b in blocks]
        live_in, changed = [set() for _ in blocks], True
        always = [{self.cpu["sp"]} | self.leaves(b - 1) for _, b in blocks]

        def back(k, mark=None):
            live = always[k].union(*(live_in[i] for i in goes[k]))
            for n in range(blocks[k][1] - 1, blocks[k][0] - 1, -1):
                reads, sets = uses[n]
                op = self.ops[n]
                must = hardware[n] or bool(op.out and op.out[0] == "m") or bool(op.out and op.out[0] in "ru" and self.variable(op.out)[0] in live)
                if mark is not None:
                    mark[n] = must
                if must:
                    live = (live - sets) | reads
            return live
        while changed:
            changed = False
            for k in range(len(blocks) - 1, -1, -1):
                if (now := back(k)) != live_in[k]:
                    live_in[k], changed = now, True
        mark = [False] * len(self.ops)
        for k in range(len(blocks)):
            back(k, mark)
        return mark, {k: always[k].union(*(live_in[i] for i in goes[k])) for k in range(len(blocks))}

    def asked(self, blocks, need, live_out) -> set:
        """The variables that are read before anything is in them."""
        k = next(k for k, (a, _) in enumerate(blocks) if a == self.start)
        live = set(live_out[k])
        for n in range(blocks[k][1] - 1, blocks[k][0] - 1, -1):
            if need[n]:
                reads, sets = self.uses(n)
                live = (live - sets) | reads
        return live

    # Text
    def list_of(self, wanted, known) -> str:
        have = set(wanted)
        return "[" + ", ".join((known[r].number() if r in known else r) if r in have else "0" for r in self.cpu["all"]) + "]"

    def write(self) -> str:
        if self.cpu["link"] not in {n for _, _, n in self.p.registers}:
            raise Unsupported("the return address of this processor is not in a register")
        blocks = self.blocks()
        need, live_out = self.needed(blocks)
        asked = self.asked(blocks, need, live_out)
        number = {a: k for k, (a, _) in enumerate(blocks)}
        reached, todo = set(), [number[self.start]]
        while todo:
            if (k := todo.pop()) not in reached:
                reached.add(k)
                todo += [number[n] for n in self.after(blocks[k][1] - 1)]
        order = sorted(reached)
        short = {k: i for i, k in enumerate(order)}
        self.number = {a: short[k] for a, k in number.items() if k in short}
        arms = [self.block(*blocks[k], need, live_out[k]) for k in order]
        body = "\n".join(line for arm in arms for line in arm)
        cpu, given, k = self.cpu, {}, 0
        for i, p in enumerate(self.f["arguments"], 1):
            for j, x in enumerate(p):
                given[x.split(":")[0]] = f"(param_{i}{' >> 32' if j else ''}) as u32" if len(p) == 2 else f"param_{i}"
        out = []
        for name in sorted({n for n in self.sizes if re.search(rf"\b{n}\b", body)} | {cpu["sp"]}, key=lambda n: (n[:2] == "t_", len(n), n)):
            start = f"m.left_over({cpu['all'].index(name)})" if name in cpu["arguments"] and name not in given and name in asked else "m.sp" if name == cpu["sp"] else "in_lr" if name == cpu["link"] else given.get(name, "0")
            out.append(f"    let mut {name}: {'u64' if self.sizes.get(name) == 8 else 'u32'} = {start};")
        for place, value in given.items():
            if place[0] == "s" and place[1:].isdigit():
                out.append(f"    m.argument({int(place[1:])}, {value});")
        first = self.number[self.start]
        out = [re.sub(rf"(let mut ({'|'.join(self.p.wants[self.f['address']])}): u32) = 0;", lambda x: f"{x[1]} = m.kept[{cpu['all'].index(x[2])}];", line) for line in out] if self.f["address"] in self.p.wants else out
        if len(arms) == 1 and "continue" not in body:
            return "\n".join(out + ["    " + x for x in arms[0]])
        out += [f"    let mut at = {first};", "    loop {", "        match at {"]
        for i, arm in enumerate(arms):
            out += [f"            {i} => {{"] + ["                " + x for x in arm] + ["            }"]
        return "\n".join(out + ["            _ => unreachable!(),", "        }", "    }"])

    def give(self, known, tells=True) -> str:
        """Return. `gives` also remembers both registers, for callers that use a result which the pseudo-C knows nothing of."""
        flags = " | ".join(f"({known[r].number() if r in known else r}) << {3 - i}" for i, r in enumerate(self.cpu["flags"]) if r in self.tells)
        flags = f"m.flags = {flags}; " if self.tells & set(self.cpu["flags"]) and tells else ""
        flags += "".join(f"m.kept[{i}] = {known[r].number() if r in known else r}; " for i, r in enumerate(self.cpu["all"]) if r in self.mine | self.tells and tells)
        low, high = (known[r].number() if r in known else r for r in self.cpu["result"])
        size = self.f["result"]
        return flags + (f"return m.gives({low}, {high}){'' if size > 4 else ' as u32'};" if size else f"m.gives({low}, {high}); return;")

    def leave(self, target: str, known) -> list[str]:
        """Go on in another function, whose end is also the end of this one."""
        lines = [f"let r = m.reach(sp, {target}, {self.list_of(self.cpu['all'], known)}, crate::rom_calls::takes);"]
        if self.sends:  # start-up code: it says where that function goes on, which is another one
            link = known[self.cpu["link"]].number() if self.cpu["link"] in known else self.cpu["link"]
            lines.append(f"if {link} & !{self.cpu['code']} != in_lr & !{self.cpu['code']} {{ let next = m.real({link}); m.reach(sp, next, [r as u32, (r >> 32) as u32{', 0' * (len(self.cpu['all']) - 2)}], crate::rom_calls::takes); }}")
        return lines + [self.give(dict(zip(self.cpu["result"], (E("r as u32"), E("(r >> 32) as u32")))), False)]

    def go(self, goal, known) -> list[str]:
        if goal[0] == "op":
            return [f"at = {self.number[goal[1]]}; continue;"]
        if goal[0] == "away":
            a = goal[1]
            for _ in range(20):
                a = self.p.same.get(a, a)
            if a in self.p.via:
                return self.computed(known.get(self.p.via[a]) or E(self.p.via[a]), known)
            return self.leave(f"0x{a:08x}", known)
        return [self.give(known)]

    def computed(self, t: E, known, places=()) -> list[str]:
        """A jump to an address that is calculated: back to the caller, to a place in this function, or to another one."""
        lines = [f"let to = {t.number()};", f"if to & !{self.cpu['code']} == in_lr & !{self.cpu['code']} {{ {self.give(known)} }}"]
        inside = [a for a in places if self.place(a)[0] == "op"]
        if inside:
            lines += [f"match to & !{self.cpu['code']} {{"] + [f"    0x{a:08x} => {{ {self.go(self.place(a), known)[0]} }}" for a in inside] + ["    _ => {}", "}"]
        return lines + self.leave("m.real(to)", known)

    def block(self, first: int, end: int, need, live_out) -> list[str]:
        """The Rust of one stretch. `known` has values that are put where they are used: constants, and what is read only once.
        At most one of them reads memory, so everything is read in the original's order."""
        out, known, cpu = [], {}, self.cpu
        mine = [n for n in range(first, end) if need[n]]
        uses = {n: self.uses(n) for n in mine}

        def settle(which):
            """Write these into their variables after all."""
            for name in [k for k, e in known.items() if which(k, e)]:
                out.append(f"{name} = {known.pop(name).number()};")

        def often(name, later) -> int:
            """How often this value is read. 9 stands for: also after this block."""
            count = 0
            for n in later:
                direct = sum(v[0] in "ru" and self.variable(v)[0] == name for v in self.ops[n].into)
                count += max(direct, name in uses[n][0]) + (direct > 0 and self.ops[n].name in ("CALLIND", "BRANCHIND", "CBRANCH") and name in cpu["all"])
                if name in uses[n][1]:
                    return count
            return count + 9 * (name in live_out)

        for i, n in enumerate(mine):
            op = self.ops[n]
            word = op.name.partition(" ")[2]
            if word in cpu["ignore"]:
                continue
            reads, sets = uses[n]
            get = lambda v: self.read(v, known)
            if self.WORK.fullmatch(op.name) or op.name == "LOAD" or op.out[0] == "m" or any(v[0] == "m" for v in op.into):
                settle(lambda k, e: e.memory and k not in reads)
            if op.name == "LOAD" or not self.WORK.fullmatch(op.name):
                e = self.memory(get(op.into[1]), op.out[2]) if op.name == "LOAD" else calculate(op.name, op.out[2], [get(v) for v in op.into])
                if op.out[0] == "m":
                    out.append(f"m.{'set' if op.out[2] == 1 else 'store'}{op.out[2] * 8}(0x{op.out[1]:x}u32, {e.number()});")
                else:
                    name, whole, up = self.variable(op.out)
                    if whole != op.out[2]:
                        old = known.get(name) or E(name, whole, reads=frozenset([name]))
                        mask = ((1 << op.out[2] * 8) - 1) << up
                        e = E(f"{old.inner()} & !0x{mask:x} | {e.inner()} << {up}", whole, reads=e.reads | old.reads, memory=e.memory or old.memory)
                    for k in [k for k, x in known.items() if k in reads and x.value is None]:
                        known.pop(k)
                    known.pop(name, None)
                    settle(lambda k, x: name in x.reads)
                    count = often(name, mine[i + 1:])
                    if name == cpu["sp"]:
                        out += [f"{name} = {e.number()};", f"m.lowest({name});"]
                    elif not count:
                        out += [f"{e.number()};"] if e.memory else []
                    elif e.value is not None and count < 9 or count == 1 and len(e.text) < MOST:
                        known[name] = e
                    else:
                        out.append(f"{name} = {e.number()};")
                    continue
            elif op.name == "STORE":
                a, v = get(op.into[1]), get(op.into[2])
                if v.size not in (1, 2, 4):
                    raise Unsupported(f"writing {v.size} bytes at once")
                out.append(f"m.{'set' if v.size == 1 else 'store'}{v.size * 8}({a.number()}, {v.number()});")
            elif op.name in ("CALL", "CALLIND") or op.name.startswith("CALLOTHER"):
                settle(lambda k, e: k not in reads and e.reads & sets)
                if op.name.startswith("CALLOTHER"):
                    if word != cpu["system"] or op.into[1][0] != "c":
                        raise Unsupported(f"{word or 'an operation of the processor'} at 0x{op.at:08x}")
                    which = op.into[1][1]
                    which = which >> 16 if which > 0xFFFF else which
                    out.append(f"let r = m.bios({which}, &[{', '.join(known[r].number() if r in known else r for r in cpu['arguments'])}]);")
                    given = ("r0", "r1", "r3")[:3 if which < 8 else 1] if 6 <= which <= 10 else ()
                    texts = ("r[0]", "r[1]", "r[2]")
                else:
                    wanted = cpu["all"]
                    if op.name == "CALLIND":
                        to = f"m.real({get(op.into[0]).number()})"
                    else:
                        target = self.called(op)
                        wanted = self.takes(target)
                        to = f"0x{target[1]:08x}" if target[0] == "at" else f"m.real({(known.get(target[1]) or E(target[1])).number()})"
                        out += [f"m.kept[{j}] = {known[x].number() if x in known else x};" for j, x in enumerate(cpu["all"]) if x in self.p.wants.get(target[1], ())]
                    out.append(f"let r = m.reach(sp, {to}, {self.list_of(wanted, known)}, crate::rom_calls::takes);")
                    asked = [x for x in cpu["flags"] if often(x, mine[i + 1:])]
                    left = [x for x in cpu["all"] if op.name == "CALL" and x not in cpu["result"] and x in self.p.leaves.get(target[1], set()) | self.p.tells.get(target[1], set())]
                    given = [*cpu["result"], *asked, *left]
                    texts = ["r as u32", "(r >> 32) as u32", *(f"m.flags >> {3 - cpu['flags'].index(x)} & 1" for x in asked), *(f"m.kept[{cpu['all'].index(x)}]" for x in left)]
                for k in [k for k, x in known.items() if k in reads and x.value is None]:
                    known.pop(k)
                for k, text in zip(given, texts):
                    known.pop(k, None)
                    settle(lambda _, x: k in x.reads)
                    if often(k, mine[i + 1:]):
                        out.append(f"{k} = {text};")
            elif op.name == "CBRANCH":
                goal = self.goal(op, n, op.into[0])
                if goal[0] != "op":  # the values must be there in both cases
                    out.append(f"let yes = {get(op.into[1]).condition()};")
                    settle(lambda k, e: e.value is None and k != self.variable(op.into[1])[0] if op.into[1][0] in "ru" else e.value is None)
                    out.append(f"if yes {{ {' '.join(self.go(goal, known))} }}")
                else:
                    out.append(f"if {get(op.into[1]).condition()} {{ {' '.join(self.go(goal, known))} }}")
            elif op.name == "BRANCH":
                return out + self.go(self.goal(op, n, op.into[0]), known)
            elif op.name == "BRANCHIND":
                return out + self.computed(get(op.into[0]), known, self.code.jumps.get(op.at, []))
            else:
                return out + [self.give(known)]
            for k in [k for k, x in known.items() if k in reads and x.value is None]:
                known.pop(k)
        return out + self.go(self.follow(end - 1), known)


def answers(program: Program, known: dict) -> dict[int, list[str]]:
    """Find the functions whose callers look at the processor's flags after the call, or at registers that no compiler gives anything back in.
    They must say what is in them: helpers that compare or divide large numbers do."""
    cpu = program.processor
    changed, names = set(known), {o: n for o, _, n in program.registers}

    def changes(a) -> set:
        """The registers and flags that a function may change. One that calls or goes on elsewhere may change all of them."""
        c = program.functions.get(a)
        if c is None or not c.ops or any(op.name in ("CALL", "CALLIND", "BRANCHIND") or op.name in ("BRANCH", "CBRANCH") and op.into[0][0] != "c" and op.into[0][1] not in c.first for op in c.ops):
            return {*cpu["flags"], *cpu["free"]}
        return {names.get(op.out[1]) for op in c.ops if op.out and op.out[0] == "r"}

    while changed:
        todo, changed = changed, set()
        for a in todo:
            if a not in program.functions or not program.functions[a].ops:
                continue
            w = _Writer(program, known[a], known, lambda *_: None, strict=True)
            for n, op in enumerate(w.ops):  # it goes on in another function, whose end is also its own
                if w.tells and op.name in ("BRANCH", "CBRANCH") and (goal := w.goal(op, n, op.into[0]))[0] == "away" and not w.tells <= program.tells.setdefault(goal[1], set()):
                    program.tells[goal[1]] |= w.tells
                    changed |= {goal[1]} & set(known)
            if not any(op.name == "CALL" for op in w.ops):
                continue
            blocks = w.blocks()
            need, live = w.needed(blocks)
            for k, (first, end) in enumerate(blocks):
                now = live[k]
                for n in range(end - 1, first - 1, -1):
                    if not need[n]:
                        continue
                    reads, sets = w.uses(n)
                    if w.ops[n].name == "CALL" and (target := w.called(w.ops[n]))[0] == "at" and target[1] in known:
                        usual = set(cpu["result"][:(known[target[1]]["result"] + 3) // 4])
                        told = program.tells.setdefault(target[1], set())
                        if new := now & {*cpu["flags"], *cpu["free"]} & changes(target[1]) - usual - told:
                            told |= new
                            changed |= {target[1], a}
                    now = (now - sets) | reads
    program.tells = {a: x for a, x in program.tells.items() if x and a in known}
    return {a: sorted(x) for a, x in program.tells.items()}


BIOS_TAKES = (0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2)  # arguments of each function of the console's own, as in record.c


def overlooked(program: Program, known: dict) -> dict[int, int]:
    """Argument registers that a function reads although Ghidra gave it no such argument: {address: a bit for each}.
    It misses them when the function only hands them on, to the console's own functions or through a bridge to ARM code."""
    names, asks, callers = program.processor["arguments"], {}, {}
    todo = {a for a in known if a in program.functions and program.functions[a].ops}
    while todo:
        again = set()
        for a in sorted(todo):
            w = _Writer(program, known[a], known, lambda *_: None, strict=True)
            w.asks = asks
            w.pushes = {op.at for op in w.ops if op.out and op.out[0] == "r" and op.into[0][0] == "r" and op.name == "COPY" and w.variable(op.out)[0] == w.cpu.get("several") and w.variable(op.into[0])[0] == w.cpu["sp"]}
            for op in w.ops:
                if op.name == "CALL" and (target := w.called(op))[0] == "at":
                    callers.setdefault(target[1], set()).add(a)
            blocks = w.blocks()
            need, live = w.needed(blocks)
            if not (now := w.asked(blocks, need, live) & set(names)) <= asks.get(a, set()):
                asks[a] = asks.get(a, set()) | now
                again |= callers.get(a, set())
        todo = again
    return {a: bits for a, x in asks.items() if (bits := sum(1 << names.index(r) for r in x - {s.split(":")[0] for p in known[a]["arguments"] for s in p}))}


def lift(program: Program, f: dict, known: dict, rom) -> str:
    """The body of the Rust function for `f`, as rom_calls.functions describes it. `rom(address, bytes)` gives a constant of the ROM, or None."""
    return _Writer(program, f, known, rom).write()


def reader(rom: bytes, base: int):
    """Constants in read-only memory."""
    def read(address, size):
        at = address - base
        return int.from_bytes(rom[at:at + size], "little") if base == 0x08000000 and 0 <= at and at + size <= len(rom) else None
    return read
