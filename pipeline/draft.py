"""Writes the Rust of a C function without any model, from the compiler's own reading of it (clang's syntax tree). There every hidden conversion, sign and pointer step
is spelled out: just what language models get wrong. What this cannot express raises Unsupported and is left to the model. The comparison judges the result like any other port."""
import contextlib
import os
import re
import struct
import traceback

from pipeline.compare import _any_number, _walk, apart, ident, shared_items, signature, Types, Unsupported

INT, BOOL, VOID = ("int", 4, 1), ("bool",), ("void",)
SIZE, FAR = ("int", 8, 0), ("int", 8, 1)
# How tightly a piece of Rust holds together. Lower ones need brackets inside higher ones.
ATOM, UNARY, AS, MUL, ADD, SHIFT, AND, XOR, OR, COMPARE, BOTH, EITHER, LOOSE = 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0
LEVEL = {"*": MUL, "/": MUL, "%": MUL, "+": ADD, "-": ADD, "<<": SHIFT, ">>": SHIFT, "&": AND, "^": XOR, "|": OR}
WRAP = {"+": "wrapping_add", "-": "wrapping_sub", "*": "wrapping_mul", "/": "wrapping_div", "%": "wrapping_rem", "<<": "wrapping_shl", ">>": "wrapping_shr"}


class Jump(Unsupported):
    """A goto that needs `steps`."""


class E:
    """A value: its Rust text, its type, and what is known about its size."""

    whole = None  # for a number that is an address: the pointer it was made from

    def __init__(self, text: str, t: tuple, level: int = ATOM, val: int | None = None, name: tuple | None = None, span: tuple | None = None):
        self.text, self.t, self.level, self.val, self.name = text, t, level, val, name  # name: (constant, its own type)
        self.span = (val, val) if val is not None else span

    def at(self, level: int) -> str:
        return self.text if self.level >= level else f"({self.text})"


class P:
    """A place in memory that can be read, written or pointed to."""

    def __init__(self, text: str, t: tuple, level: int = ATOM, ptr: E | None = None, const: bool = False, bit: tuple | None = None, part: tuple | None = None):
        self.text, self.t, self.level, self.ptr, self.const = text, t, level, ptr, const
        self.bit = bit  # a bit field: (how to read it, how to write it, the type that these use)
        self.part = part  # inside a struct that is kept as raw bytes: (its name in Rust, its C name, the way there)

    def at(self, level: int) -> str:
        return self.text if self.level >= level else f"({self.text})"


def _closed(text: str) -> str:
    """What stands before a `<` or `<<`. After `a + b as i32` Rust would take that for the start of a type's arguments."""
    return f"({text})" if re.search(r" as [\w:]+$", text) else text


def _limits(t: tuple) -> tuple[int, int]:
    if t[0] == "bool":
        return 0, 1
    bits = 8 * t[1]
    return (-(1 << bits - 1), (1 << bits - 1) - 1) if t[2] else (0, (1 << bits) - 1)


NAMELESS_LIST = re.compile(r"\((?:unnamed|anonymous) .*:\d+:\d+\) ?\[\d+\]$")


def _cut(v: int, t: tuple) -> int:
    bits = 8 * t[1]
    v &= (1 << bits) - 1
    return v - (1 << bits) if t[2] and v >> (bits - 1) else v


def _kids(x: dict) -> list[dict]:
    return [k for k in x.get("inner", []) if not k.get("kind", "").endswith(("Comment", "Attr"))]


class Draft:
    def __init__(self, plan: dict, types: Types, src, names: set[str], places: dict[str, str]):
        self.plan, self.types, self.src = plan, types, src
        self.names = names  # constants that the Rust file can use
        self.places = places  # the Rust type of each global
        self.fields: dict[str, dict] = {}

    # --- types ---
    def type(self, x: dict) -> tuple:
        t = x["type"] if "type" in x else x
        if node := self.src.nameless(t["qualType"]):  # a struct without a name has one in Rust, made from the variable or field it belongs to
            if key := next((k for k, v in (*self.src.records.items(), *self.src.enums.items()) if v is node), None):
                t = {"qualType": re.sub(r"\b(struct|union|enum) \((?:unnamed|anonymous) .*?:\d+:\d+\)", key, t["qualType"])}
        try:
            got = self.types.resolve(t["qualType"])
        except Unsupported:
            if "desugaredQualType" not in t:
                raise
            got = self.types.resolve(t["desugaredQualType"])
        return self.usable(got)

    def usable(self, t: tuple) -> tuple:
        inner = t
        while inner[0] in ("ptr", "arr"):
            inner = inner[1]
        if inner[0] == "enum" and self.plan is not None and self.plan.get("sizes") is not None and inner[1] not in self.plan["sizes"]:  # declared inside the function: only a number there
            number = ("int", 4, int(any(v < 0 for _, v in self.types._enum(inner[1]))))
            swap = lambda x: number if x is inner else (x[0], swap(x[1]), *x[2:])
            return swap(t)
        if inner[0] in ("rec", "enum") and self.plan is not None and self.plan.get("sizes") is not None and inner[1] not in self.plan["sizes"]:
            raise Unsupported("the type " + inner[1])
        return t

    def under(self, t: tuple) -> tuple:
        """An enum as the number it is."""
        if t[0] != "enum":
            return t
        values = [v for _, v in self.types._enum(t[1])]
        size = (self.plan or {}).get("sizes", {}) or {}
        return ("int", size.get(t[1], 4), int(any(v < 0 for v in values)))

    def rust(self, t: tuple) -> str:
        return self.types.rust(t)

    def same(self, a: tuple, b: tuple) -> bool:
        plain = lambda t: self.rust(self.under(t))
        return plain(a) == plain(b)

    # --- values ---
    def number(self, v: int, t: tuple) -> E:
        text = str(v) if abs(v) < 1024 or v < 0 else hex(v) if v % 10 and v > 9999 else str(v)
        return E(text, t, UNARY if v < 0 else ATOM, val=v)

    def exact(self, e: E) -> str:
        """The text with its type visible: Rust needs that where nothing else tells it."""
        if e.val is not None and not e.name and re.fullmatch(r"-?\w+", e.text):
            return e.text + self.rust(self.under(e.t)) if e.val >= 0 else f"({e.text}{self.rust(self.under(e.t))})"
        return e.at(ATOM)

    def to(self, e: E, t: tuple) -> E:
        a, b = self.under(e.t), self.under(t)
        if b[0] == "void":
            return E(e.text, VOID, e.level)
        if b[0] == "int" and (e.whole or a[0] == "fn"):  # `(uintptr_t)p` that then goes into 32 bits: to_32 must see the whole address
            p = e.whole or E(f"{e.at(AS)} as *const u8", ("ptr", ("int", 1, 0), 1), AS)
            if b[1] < 8:
                return self.to(p, t)
            e = E(e.text, t, e.level) if self.rust(a) == self.rust(b) else E(f"{e.at(AS)} as {self.rust(b)}", t, AS)
            e.whole = p
            return e
        if e.val is not None and b[0] == "int" and a[0] in ("int", "bool"):
            v = _cut(e.val, b)
            if e.name:
                own = self.under(e.name[1])
                if self.rust(own) == self.rust(b):
                    return E(e.name[0], t, ATOM, v, e.name)
                return E(f"{e.name[0]} as {self.rust(b)}", t, AS, v, e.name)
            return self.number(v, t)
        if a[0] == b[0] == "int" and a == b or self.rust(a) == self.rust(b):
            return E(e.text, t, e.level, e.val, e.name, e.span)
        if b[0] == "bool":
            return E(self.truth(e), t, LOOSE)
        if e.text in ("core::ptr::null()", "core::ptr::null_mut()") and b[0] in ("ptr", "fn", "int"):  # `(void *)0`: Rust cannot cast a pointer to nothing in particular
            return self.nothing(t)
        if b[0] == "fn" or a[0] == "fn":
            if a[0] in ("ptr", "fn", "int") and b[0] in ("ptr", "fn", "int"):
                middle = f"{e.at(AS)} as {self.rust(b)}" if a[0] == "fn" and (b[0] == "ptr" or b[0] == "int") or a[0] == "ptr" or a[0] == "int" else e.text
                return E(middle, t, AS)
        if a[0] == "ptr" and b[0] == "int":
            if b[1] < 8:
                return E(f"to_32({e.text})" + ("" if b == ("int", 4, 0) else f" as {self.rust(b)}"), t, ATOM if b == ("int", 4, 0) else AS)
            number = E(f"{e.at(AS)} as usize as {self.rust(b)}", t, AS)
            number.whole = e
            return number
        if a[0] == "int" and b[0] == "ptr":
            if e.val is not None and (known := self.console(e.val)):
                place, off, items = known
                base = E(f"{place}.get()", ("ptr", items, 0))
                if off:
                    base = E(f"({place}.get() as *mut u8).add({off:#x})", ("ptr", ("int", 1, 0), 0))
                return self.to(base, t)
            if e.val == 0:
                return self.nothing(t)
            if a[1] < 8 and e.val is None:
                return E(f"from_32::<{self.rust(b[1]) if b[1][0] != 'void' else 'core::ffi::c_void'}>({e.at(AS)} as usize)" + (f" as {self.rust(b)}" if b[2] else ""), t, AS if b[2] else ATOM)
            return E(f"{e.at(AS)} as usize as {self.rust(b)}" if self.under(a) != SIZE else f"{e.at(AS)} as {self.rust(b)}", t, AS)
        if a[0] in ("int", "float", "bool", "ptr") and b[0] in ("int", "float", "ptr"):
            if a[0] == "bool" and b[0] == "float":
                return E(f"{e.at(AS)} as u8 as {self.rust(b)}", t, AS)
            if a[0] == "float" and b[0] == "int" and b[1] < 4 and e.val is None:  # C keeps the low bits of a number that is too big, Rust would take the biggest that fits
                return E(f"{e.at(AS)} as i32 as {self.rust(b)}", t, AS)
            span = None
            if b[0] == "int" and a[0] in ("int", "bool"):
                low, high = e.span or _limits(a)
                if _limits(b)[0] <= low and high <= _limits(b)[1]:
                    span = (low, high)
            return E(f"{self.exact(e) if e.val is not None else e.at(AS)} as {self.rust(b)}", t, AS, span=span)
        raise Unsupported(f"a conversion from {self.rust(a)} to {self.rust(b)}")

    def nothing(self, t: tuple) -> E:
        t_ = self.under(t)
        if t_[0] == "ptr":
            return E("core::ptr::null()" if t_[2] else "core::ptr::null_mut()", t)
        if t_[0] == "fn" or t_[0] == "int":
            return E("0", t, val=0) if t_[0] == "int" else E("0", t)
        if t_[0] == "bool":
            return E("false", t)
        if t_[0] == "float":
            return E("0.0", t)
        return E("core::mem::zeroed()", t)

    def console(self, address: int):
        for place, (at, size, _) in self.src.fixed.items():
            if at <= address < at + size and place in (self.plan or {}).get("globals", {place: 1}):
                return place, address - at, ("arr", ("int", 2, 0), size // 2)
        return None

    def truth(self, e: E) -> str:
        t = self.under(e.t)
        if t[0] == "bool":
            return e.text
        if t[0] == "ptr":
            return f"!{e.at(ATOM)}.is_null()"
        if t[0] == "float":
            return f"{e.at(COMPARE + 1)} != 0.0"
        if e.val is not None and not e.name:
            return "true" if e.val else "false"
        return f"{e.at(COMPARE + 1)} != 0"

    def cond(self, x: dict) -> E:
        """A condition, as a Rust bool."""
        while x["kind"] in ("ParenExpr", "ConstantExpr") or x["kind"] == "ImplicitCastExpr" and x.get("castKind") == "IntegralToBoolean" or x["kind"] == "UnaryOperator" and x["opcode"] == "__extension__":
            x = _kids(x)[0]
        k = x["kind"]
        if k == "UnaryOperator" and x["opcode"] == "!":
            y = _kids(x)[0]
            e = self.cond(y)
            if m := re.fullmatch(r"(.+) (!=|==) 0", e.text, re.S):
                if e.level == COMPARE:
                    return E(f"{m[1]} {'==' if m[2] == '!=' else '!='} 0", BOOL, COMPARE)
            if e.text.startswith("!") and e.level == UNARY:
                return E(e.text[1:], BOOL, ATOM)
            return E(f"!{e.at(UNARY)}", BOOL, UNARY)
        if k == "BinaryOperator" and x["opcode"] in ("&&", "||"):
            level = BOTH if x["opcode"] == "&&" else EITHER
            a, b = (self.cond(y) for y in _kids(x))
            # Rust refuses to mix the two without brackets being clear to the reader, so && inside || gets them.
            put = lambda e: e.at(level) if e.level != BOTH or level == BOTH else f"({e.text})"
            return E(f"{put(a)} {x['opcode']} {put(b)}", BOOL, level)
        if k == "BinaryOperator" and x["opcode"] in ("==", "!=", "<", ">", "<=", ">="):
            a, b = (self.value(y) for y in _kids(x))
            if self.under(a.t)[0] == "ptr" and self.under(b.t)[0] == "ptr":
                for one, other in ((a, b), (b, a)):
                    if other.text in ("core::ptr::null()", "core::ptr::null_mut()") and x["opcode"] in ("==", "!="):
                        return E(f"{'!' if x['opcode'] == '!=' else ''}{one.at(ATOM)}.is_null()", BOOL, UNARY if x["opcode"] == "!=" else ATOM)
                if self.rust(a.t) != self.rust(b.t):
                    b = self.to(b, a.t)
            if x["opcode"] in ("==", "!="):  # a table that never changes holds the function of the original, and so does a variable that was set from one: in a test that is another place than the function of the port
                for one, other in ((a, b), (b, a)):
                    if (m := re.fullmatch(r"((?:r#)?\w+) as usize", other.text)) and self.under(other.t)[0] == "fn" and self.under(one.t)[0] == "fn":
                        return E(f"{'!' if x['opcode'] == '!=' else ''}crate::c_calls::is_it({one.text}, \"{m[1]}\", {other.text})", BOOL, UNARY if x["opcode"] == "!=" else ATOM)
            a, b = self.smaller(a, b)
            if a.val is not None and b.val is not None and not a.name and not b.name:
                a = E(self.exact(a), a.t)
            left = a.at(COMPARE + 1)
            if x["opcode"] == "<" and a.level == AS:
                left = f"({a.text})"
            return E(f"{_closed(left) if x['opcode'] == '<' else left} {x['opcode']} {b.at(COMPARE + 1)}", BOOL, COMPARE)
        e = self.value(x)
        t = self.under(e.t)
        return E(self.truth(e), BOOL, e.level if t[0] == "bool" else UNARY if t[0] == "ptr" else ATOM if e.val is not None and not e.name else COMPARE)

    def smaller(self, a: E, b: E) -> tuple[E, E]:
        """C compares small numbers as int. A comparison with a constant that fits reads better in the small type, and gives the same."""
        for one, other, turn in ((a, b, False), (b, a, True)):
            m = re.fullmatch(r"(.+) as (i32|u32)", one.text, re.S) if one.level == AS and one.name is None else None
            if m and other.val is not None and getattr(one, "was", None) is not None:
                was = one.was
                low, high = _limits(self.under(was.t)) if self.under(was.t)[0] == "int" else (0, 0)
                if low < 0 and m[2] == "u32":  # `x > 6u` with x = -6: C compares a huge number
                    continue
                if self.under(was.t)[0] == "int" and low <= other.val <= high:
                    one, other = was, self.to(other, was.t)
                    return (other, one) if turn else (one, other)
        return a, b

    def value(self, x: dict) -> E:
        k = x["kind"]
        if k in ("ParenExpr", "ConstantExpr", "GenericSelectionExpr", "ChooseExpr"):
            kids = _kids(x)
            if k == "GenericSelectionExpr" or k == "ChooseExpr":
                raise Unsupported("a choice made by the compiler")
            return self.value(kids[0])
        if k == "UnaryOperator" and x["opcode"] == "__extension__":
            return self.value(_kids(x)[0])
        e = getattr(self, "_" + k, None)
        if not e:
            raise Unsupported("C of the kind " + k)
        e = e(x)
        if k == "BinaryOperator" and self.loose and e.val is not None and not self.console(e.val):  # the distance between two addresses is just a number
            self.loose -= {y.get("id") for y in _walk(x)}
        return e

    def _OffsetOfExpr(self, x: dict) -> E:
        """offsetof(struct, field): clang's listing does not say which field."""
        a, b = x["range"]["begin"], x["range"]["end"]
        a, b = a.get("expansionLoc", a), b.get("expansionLoc", b)
        text = " ".join(self.src.text[a["offset"]:b["offset"] + b["tokLen"]].decode("utf-8", "replace").split())
        m = re.fullmatch(r"\w+ ?\( ?([\w ]+?|(?:__)?typeof(?:__)? ?\( ?\* ?(\w+) ?\)) ?, ?(\w+(?: ?\. ?\w+| ?\[ ?\d+ ?\])*) ?\)", text)
        kind = m[1] if m else ""
        if m and m[2]:  # typeof(*name): what this pointer points to
            kinds = {z["type"]["qualType"] for z in self.nodes if z["kind"] == "DeclRefExpr" and (z.get("referencedDecl") or {}).get("name") == m[2]}
            kind = re.sub(r"\bconst\b ?| ?\*$", "", kinds.pop()) if len(kinds) == 1 else ""
        if not kind:
            raise Unsupported("the place of a field in a special struct")
        t, sums = self.types.resolve(kind), []
        for item, name in re.findall(r"\[ ?(\d+) ?\]|(\w+)", m[3]):
            if item:
                if t[0] != "arr":
                    raise Unsupported("the place of a field in a special struct")
                t = t[1]
                sums.append(f"{item} * core::mem::size_of::<{self.rust(t)}>()")
                continue
            fields = self.types.c.get(t[1]) if t[0] == "rec" else None
            row = next((f for f in (fields[1] if fields[0] == "bytes" else fields) if f[0] == name), None) if fields else None
            raw = bool(fields) and fields[0] == "bytes"
            if not row or row[2] or not row[1] and not raw:
                raise Unsupported("the place of a field in a special struct")
            sums.append(f"{self.types.name(t[1])}::{ident(name)}" if raw else f"core::mem::offset_of!({self.rust(t)}, {ident(name)})")
            t = row[1] if not raw else self.types.resolve(row[1]) if row[1] else ("none",)  # a union without a name has a place, what is in it is not looked up here
        return E(f"({' + '.join(sums)}) as u64" if len(sums) > 1 else f"{sums[0]} as u64", self.type(x), AS, span=(0, 1 << 32))

    def _IntegerLiteral(self, x: dict) -> E:
        t = self.type(x)
        e = self.number(int(x["value"]), t)
        if self.console(int(x["value"])):
            self.loose.add(x["id"])
        if name := self.macro(x, int(x["value"])):
            return E(name, t, ATOM, int(x["value"]), (name, self.names_types.get(name, INT))) if self.rust(self.names_types.get(name, INT)) == self.rust(t) else E(f"{name} as {self.rust(t)}", t, AS, int(x["value"]), (name, self.names_types.get(name, INT)))
        return e

    def macro(self, x: dict, value: int) -> str | None:
        return None

    def spelled(self, x: dict) -> str:
        """The C of this node."""
        a, b = x["range"]["begin"], x["range"]["end"]
        a, b = a.get("expansionLoc", a), b.get("expansionLoc", b)
        return " ".join(self.src.text[a["offset"]:b["offset"] + b["tokLen"]].decode("utf-8", "replace").split()) if "offset" in a and "offset" in b else ""

    def _TypeTraitExpr(self, x: dict) -> E:
        """__builtin_types_compatible_p(typeof(name), type): clang's listing does not give the answer."""
        text = self.spelled(x)
        m = re.fullmatch(r"__builtin_types_compatible_p ?\( ?(?:__)?typeof(?:__)? ?\( ?(.+?) ?\) ?, ?([^()]+?) ?\)", text)
        kinds = {z["type"]["qualType"] for z in self.nodes if z["kind"] in ("DeclRefExpr", "MemberExpr", "ArraySubscriptExpr", "UnaryOperator", "CompoundLiteralExpr") and self.spelled(z) == m[1]} if m else set()
        if len(kinds) != 1:
            raise Unsupported("a question about types")
        kind = kinds.pop()
        same = "[" not in kind and self.types.resolve(kind) == self.types.resolve(m[2])
        return self.number(int(same), self.type(x))

    def _CharacterLiteral(self, x: dict) -> E:
        return self.number(int(x["value"]), self.type(x))

    def _FloatingLiteral(self, x: dict) -> E:
        t, v = self.type(x), float(x["value"])
        if t[1] == 4:
            v = float(f"{struct.unpack('f', struct.pack('f', v))[0]:.9g}")
        text = repr(v)
        if not re.fullmatch(r"\d+\.\d+(e-?\d+)?|\d+e-?\d+", text):
            raise Unsupported("a special number")
        return E(text + self.rust(t), t)

    def _StringLiteral(self, x: dict) -> E:
        raise Unsupported("a text that is used as a list")

    def text(self, x: dict) -> E:
        s = x["value"]
        if not s.startswith('"'):
            raise Unsupported("a special text")
        out, i, s = "", 0, s[1:-1]
        simple = {"n": "\\n", "t": "\\t", "r": "\\r", "\\": "\\\\", '"': '\\"', "'": "'", "a": "\\x07", "b": "\\x08", "f": "\\x0c", "v": "\\x0b", "?": "?"}
        while i < len(s):
            if s[i] != "\\":
                out, i = out + s[i], i + 1
            elif m := re.compile(r"\\([0-7]{1,3})").match(s, i):
                if not int(m[1], 8):
                    raise Unsupported("a text with a zero inside")
                out, i = out + f"\\x{int(m[1], 8):02x}", m.end()
            elif m := re.compile(r"\\x([0-9a-fA-F]{1,2})").match(s, i):
                out, i = out + f"\\x{int(m[1], 16):02x}", m.end()
            elif s[i + 1] in simple:
                out, i = out + simple[s[i + 1]], i + 2
            else:
                raise Unsupported("a special text")
        return E(f'c"{out}".as_ptr() as *mut i8', ("ptr", ("int", 1, 1), 0), AS)

    def _DeclRefExpr(self, x: dict) -> E:
        ref = x["referencedDecl"]
        if ref["kind"] == "EnumConstantDecl":
            if ref["id"] in self.near:  # an enum inside this function: another function can use the same name for another value
                return self.number(_cut(self.near[ref["id"]], self.under(self.type(x))), self.type(x))
            return self.constant(ref["name"], self.type(x))
        if ref["kind"] == "FunctionDecl":
            return self.function(ref["name"])
        return self.read(self.place(x))

    def worked_out(self, x: dict) -> int | None:
        """The value of a whole number that is made of constants only."""
        k, inner = x["kind"], _kids(x)
        if re.fullmatch(r"-?\d+", str(x.get("value"))) and k in ("ConstantExpr", "IntegerLiteral", "CharacterLiteral"):
            return int(x["value"])
        if k == "DeclRefExpr" and x["referencedDecl"]["kind"] == "EnumConstantDecl":
            ref = x["referencedDecl"]
            return self.near[ref["id"]] if ref["id"] in self.near else self.enums.get(ref["name"], (None,))[0]
        if k == "DeclRefExpr" and x["referencedDecl"]["kind"] == "VarDecl":  # `int p = 50;` that nothing changes later
            d = next((y for y in self.nodes if y["kind"] == "VarDecl" and y["id"] == x["referencedDecl"]["id"]), None)
            t = self.under(self.type(x))
            if not d or not d.get("init") or d.get("storageClass") or t[0] != "int" or self.changed(d["id"]):
                return None
            v = self.worked_out(_kids(d)[-1])
            return None if v is None else _cut(v, t)
        if k in ("ConstantExpr", "ParenExpr", "ImplicitCastExpr", "CStyleCastExpr") and inner:
            v, t = self.worked_out(inner[0]), self.under(self.type(x))
            return v if v is None or t[0] != "int" else _cut(v, t)
        if k == "CallExpr" and len(inner) == 1:  # `static inline int Chance(void) { return 50; }`
            y = inner[0]
            while y["kind"] in ("ImplicitCastExpr", "ParenExpr") and _kids(y):
                y = _kids(y)[0]
            f = self.src.bodies.get((y.get("referencedDecl") or {}).get("name"))
            does = _kids(next(z for z in f["inner"] if z["kind"] == "CompoundStmt")) if f and f.get("inline") else []
            if len(does) == 1 and does[0]["kind"] == "ReturnStmt" and _kids(does[0]) and all(z["kind"] != "DeclRefExpr" or z["referencedDecl"]["kind"] == "EnumConstantDecl" for z in _walk(_kids(does[0]))):
                return self.worked_out(_kids(does[0])[0])
        if k == "UnaryOperator" and x["opcode"] in ("-", "+", "~", "!"):
            v, t = self.worked_out(inner[0]), self.under(self.type(x))
            return None if v is None or t[0] != "int" else _cut({"-": -v, "+": v, "~": ~v, "!": int(not v)}[x["opcode"]], t)
        if k == "ConditionalOperator" and (v := self.worked_out(inner[0])) is not None:
            return self.worked_out(inner[1 if v else 2])
        if k == "BinaryOperator" and x["opcode"] in ("==", "!=", "<", ">", "<=", ">="):
            a, b = self.worked_out(inner[0]), self.worked_out(inner[1])
            return None if a is None or b is None else int({"==": a == b, "!=": a != b, "<": a < b, ">": a > b, "<=": a <= b, ">=": a >= b}[x["opcode"]])
        if k == "BinaryOperator" and x["opcode"] in ("+", "-", "*", "|", "&", "^", "<<", ">>"):
            a, b, t = self.worked_out(inner[0]), self.worked_out(inner[1]), self.under(self.type(x))
            if a is None or b is None or t[0] != "int" or x["opcode"] in ("<<", ">>") and not 0 <= b < 64:
                return None
            return _cut({"+": lambda: a + b, "-": lambda: a - b, "*": lambda: a * b, "|": lambda: a | b, "&": lambda: a & b, "^": lambda: a ^ b, "<<": lambda: a << b, ">>": lambda: a >> b}[x["opcode"]](), t)
        return None

    def changed(self, own: str) -> bool:
        """Whether the function writes to this variable of its own, or gives its address away."""
        def there(y: dict) -> bool:
            while y["kind"] in ("ParenExpr", "ImplicitCastExpr") and _kids(y):
                y = _kids(y)[0]
            return y["kind"] == "DeclRefExpr" and y["referencedDecl"]["id"] == own
        return any(there(_kids(y)[0]) for y in self.nodes if _kids(y) and (
            y["kind"] == "CompoundAssignOperator" or y["kind"] == "BinaryOperator" and y["opcode"] == "=" or y["kind"] == "UnaryOperator" and y["opcode"] in ("++", "--", "&")))

    def constant(self, name: str, t: tuple) -> E:
        if name not in self.enums:
            raise Unsupported("the constant " + name)
        value, own = self.enums[name]
        if name not in self.names:
            return self.number(_cut(value, self.under(t)), t)
        own = self.names_types.get(name, own or INT)
        e = E(ident(name), own, ATOM, value, (ident(name), own))
        return self.to(e, t)

    def function(self, name: str) -> E:
        name = self.callee(name)
        return E(f"{name} as usize", ("fn", "void (*)(void)"), AS)

    def callee(self, name: str) -> str:
        if name in self.plan["variants"]:
            raise Unsupported("a function with any number of arguments")
        if name in self.plan["own_functions"]:
            return ident(name)
        if name in self.plan["elsewhere"] or name in self.plan["fakes"]:
            return ident(self.plan["alias"].get(name, name))
        raise Unsupported("the function " + name)

    def read(self, p: P) -> E:
        if p.bit:
            return E(p.bit[0], p.bit[2])
        if p.part or p.t[0] == "arr":
            raise Unsupported("a part of a struct as a value")
        return E(p.text, p.t, p.level)

    def _MemberExpr(self, x: dict) -> E:
        return self.read(self.place(x))

    _ArraySubscriptExpr = _MemberExpr

    def cast(self, x: dict) -> E:
        kind, y, t = x["castKind"], _kids(x)[0], self.type(x)
        if kind == "LValueToRValue":
            e = self.to(self.read(self.place(y)), t)
            return E(f"low_half({e.text})", INT) if x.get("id") in self.lower and self.under(t) == ("int", 2, 1) else e
        if kind == "ArrayToPointerDecay":
            z = y
            while z["kind"] in ("ParenExpr", "PredefinedExpr") or z["kind"] == "UnaryOperator" and z["opcode"] == "__extension__":
                z = _kids(z)[0]
            if z["kind"] == "StringLiteral":
                return self.to(self.text(z), t)
            return self.to(self.first(self.place(y)), t)
        if kind == "FunctionToPointerDecay":
            z = y
            while z["kind"] == "ParenExpr":
                z = _kids(z)[0]
            if z["kind"] == "UnaryOperator" and z["opcode"] == "*":
                return self.value(_kids(z)[0])
            return E(self.value(y).text, ("fn", ""), AS)
        if kind == "NullToPointer":
            return self.nothing(t)
        if kind == "ToVoid":
            return E(self.effect(y), VOID, LOOSE)
        if kind in ("IntegralToBoolean", "PointerToBoolean", "FloatingToBoolean"):
            e = self.cond(y)
            return E(e.text, BOOL, e.level)
        if kind == "IntegralToPointer" and self.src.fixed:
            self.halves(y)
        if kind == "FloatingToIntegral" or kind in ("IntegralCast", "NoOp", "BitCast", "IntegralToPointer", "PointerToIntegral", "IntegralToFloating", "FloatingCast", "BooleanToSignedIntegral"):
            was = self.value(y)
            if was.t[0] == "rec" and t[0] == "rec":
                return was
            if was.t[0] == "fn" and kind == "PointerToIntegral" and self.under(t)[1] < 8:
                was = E(f"{was.at(AS)} as *const u8", ("ptr", ("int", 1, 0), 1), AS)
            if kind == "BitCast" and was.t[0] == t[0] == "ptr" and self.under(was.t[1])[0] in ("ptr", "fn") and self.under(t[1])[0] == "int" and self.under(t[1])[1] == 4:
                raise Unsupported("half of an address: this reads or writes a pointer as a 32-bit number, and Android's have 64")
            if kind == "IntegralToPointer":
                spots = {z["id"]: self.console(int(z["value"])) for z in _walk(y) if z["kind"] == "IntegerLiteral" and self.console(int(z["value"]))}
                self.loose -= set(spots)
                if was.val is None and spots:  # the console's memory and a distance that is worked out
                    if len({s[0] for s in spots.values()}) > 1 or self.under(was.t)[1] not in (4, 8):
                        raise Unsupported("an address made of two others")
                    place, at = next(iter(spots.values()))[0], self.src.fixed[next(iter(spots.values()))[0]][0]
                    far = E(f"{self.exact(was)}.wrapping_sub({at:#x}) as i{8 * self.under(was.t)[1]} as isize", FAR, AS)
                    return self.to(E(f"({place}.get() as *mut u8).wrapping_offset({far.text})", ("ptr", ("int", 1, 0), 0)), t)
                if was.val is None and self.under(was.t)[1] < 8 and self.under(t)[0] == "fn":
                    return E(f"from_32::<u8>({was.at(AS)} as usize) as usize", t, AS)
                if was.val is not None and was.val >= 0x10000 and not self.console(was.val):
                    raise Unsupported("a fixed address")
            e = self.to(was, t)
            if kind == "IntegralCast" and e.text != was.text:
                e.was = was
            return e
        raise Unsupported("the conversion " + kind)

    def halves(self, x: dict) -> None:
        """`(low | high << 16)` as an address: the lower half without its sign. On the console that half is small by chance, here it can be anything."""
        def bare(z: dict) -> dict:
            while z["kind"] in ("ParenExpr", "ImplicitCastExpr", "CStyleCastExpr") and z.get("castKind") != "LValueToRValue":
                z = _kids(z)[0]
            return z
        x = bare(x)
        if x["kind"] == "BinaryOperator" and x["opcode"] in ("|", "+"):
            for low, high in (_kids(x), _kids(x)[::-1]):
                h = bare(high)
                if h["kind"] == "BinaryOperator" and h["opcode"] == "<<" and bare(_kids(h)[1]).get("value") == "16":
                    self.lower.add(bare(low)["id"])

    _ImplicitCastExpr = _CStyleCastExpr = cast

    def _UnaryExprOrTypeTraitExpr(self, x: dict) -> E:
        if x["name"] not in ("sizeof", "__alignof", "_Alignof", "alignof"):
            raise Unsupported(x["name"])
        if "argType" in x:
            t = self.type(x["argType"])
        else:
            y = _kids(x)[0]
            while y["kind"] == "ParenExpr":
                y = _kids(y)[0]
            said, at = y["type"]["qualType"], y
            while at["kind"] in ("ArraySubscriptExpr", "ImplicitCastExpr", "ParenExpr"):
                at = _kids(at)[0]
            if x["name"] == "sizeof" and at["kind"] == "MemberExpr" and (m := NAMELESS_LIST.search(at["type"]["qualType"])) and (self.src.nameless(said) or {}).get("kind") == "RecordDecl":
                return self.number(self.nameless_size(said) * (int(re.search(r"\d+", m[0].rsplit("[", 1)[1])[0]) if y is at else 1), self.type(x))
            if y["kind"] == "StringLiteral":
                t = self.type(y)
            else:
                try:
                    p = self.place(y)
                    t = p.t
                    if p.part:
                        raise Unsupported("the size of a part of a struct")
                except Unsupported:
                    t = self.type(y)
        if self.types._flat(t)[0][0] in ("void", "opaque"):
            raise Unsupported("the size of an unknown type")
        flat, n = self.types._flat(t)
        want = self.type(x)
        if flat[0] in ("int", "float", "bool"):
            return self.number(self.types.size(t, {}), want) if x["name"] == "sizeof" else self.number(self.types.size(flat, {}), want)
        return E(f"core::mem::{'size' if x['name'] == 'sizeof' else 'align'}_of::<{self.rust(t)}>() as u64", want, AS, span=(0, 1 << 32))

    # --- calculations ---
    def math(self, op: str, a: E, b: E, t: tuple) -> E:
        """a op b, where both already have the type of the result (not for shifts)."""
        n = self.under(t)
        if n[0] == "float":
            return E(f"{a.at(LEVEL[op])} {op} {b.at(LEVEL[op] + 1)}", t, LEVEL[op])
        if n[0] == "bool":
            raise Unsupported("maths with bool")
        low, high = _limits(n)
        la, ha = a.span or (_limits(self.under(a.t)) if self.under(a.t)[0] in ("int", "bool") else (low, high))
        lb, hb = b.span or (_limits(self.under(b.t)) if self.under(b.t)[0] in ("int", "bool") else (low, high))
        if a.val is not None and b.val is not None and not (a.name or b.name) and not (op in "/%" and not b.val):
            c, d = a.val, b.val
            quotient = lambda: (abs(c) // abs(d)) * (1 if (c < 0) == (d < 0) else -1)
            v = {"+": lambda: c + d, "-": lambda: c - d, "*": lambda: c * d, "/": quotient, "%": lambda: c - quotient() * d, "&": lambda: c & d, "|": lambda: c | d, "^": lambda: c ^ d,
                 "<<": lambda: c << d, ">>": lambda: c >> d}[op]() if op not in ("<<", ">>") or 0 <= d < 64 else None
            if v is not None:
                return self.number(_cut(v, n), t)
        span, level, plain = None, LEVEL[op], True
        if op in "/%" and self.src.fixed and (b.val == 0 or b.val is None and lb <= 0 <= hb):  # a console goes on after a division by 0
            return E(f"{'arm_div' if op == '/' else 'arm_rem'}({self.exact(a) if a.val is not None else a.text}, {b.text})", t)
        if op in "+-*":
            ends = [la + lb, ha + hb] if op == "+" else [la - hb, ha - lb] if op == "-" else [i * j for i in (la, ha) for j in (lb, hb)]
            plain = low <= min(ends) and max(ends) <= high
            span = (min(ends), max(ends)) if plain else None
        elif op in ("/", "%"):
            plain = not n[2] or b.val not in (None, -1) or la > low
            if lb > 0 and la >= 0:
                span = (0, ha // lb) if op == "/" else (0, min(ha, hb - 1))
        elif op == "&":
            span = (0, min([h for l, h in ((la, ha), (lb, hb)) if l >= 0])) if la >= 0 or lb >= 0 else None
        elif op in "|^" and la >= 0 and lb >= 0:
            span = (0, (1 << max(ha.bit_length(), hb.bit_length())) - 1)
        elif op in ("<<", ">>"):
            plain = 0 <= lb and hb < 8 * n[1]
            if plain and op == ">>" and la >= 0:
                span = (0, ha >> lb)
            if plain and op == "<<" and la >= 0 and ha << hb <= high:
                span = (0, ha << hb)
        if plain:
            left = a.at(level)
            if a.val is not None and op in ("<<", ">>"):
                left = self.exact(a)
            if op == "<<":
                left = _closed(left)
            if op in "&|^" and (a.level in (AND, XOR, OR) or b.level in (AND, XOR, OR, SHIFT, ADD, MUL) or a.level in (SHIFT, ADD, MUL)):  # Rust's order is known to few: show it
                left = a.at(level if a.level == level else AS)
                return E(f"{left} {op} {b.at(AS)}", t, level, span=span)
            return E(f"{left} {op} {b.at(level + 1)}", t, level, span=span)
        if op in ("<<", ">>") and self.src.fixed and n[1] in (4, 8) and b.val is None:
            return E(f"arm_sh{'l' if op == '<<' else 'r'}({self.exact(a) if a.val is not None else a.text}, {b.text})", t)
        return E(f"{self.exact(a)}.{WRAP[op]}({b.text})", t, span=span)

    def shift(self, op: str, a: E, b: E, t: tuple) -> E:
        u32 = ("int", 4, 0)
        return self.math(op, a, b if b.val is not None and b.val >= 0 and not b.name else self.to(b, u32), t)

    def step(self, p: E, i: E, back: bool = False) -> E:
        """A pointer moved by a number of items."""
        inner, t = p.t[1], p.t
        if inner[0] in ("void", "fn", "opaque"):
            bytes_ = ("ptr", ("int", 1, 0), p.t[2])
            return self.to(self.step(self.to(p, bytes_), i, back), t) if inner[0] != "fn" else self._step(p, i, back)
        return self._step(p, i, back)

    def _step(self, p: E, i: E, back: bool) -> E:
        low = (i.span or _limits(self.under(i.t)))[0]
        if i.val == 0 and not i.name:
            return p
        if i.val is not None and i.val < 0:
            i, back, low = self.number(-i.val, i.t), not back, 0
        if low >= 0 and self.src.fixed and self.under(i.t) == ("int", 4, 0) and (i.span or _limits(self.under(i.t)))[1] >= 1 << 31:
            # On a console with 32-bit addresses number 0xFFFFFFFF is the item before the first one. Below 2^31 this is the same as `as usize`.
            how, n = "wrapping_offset", f"{i.at(AS)} as i32 as isize"
            n = f"-({n})" if back else n
        elif low >= 0:
            how, n = "wrapping_sub" if back else "wrapping_add", self.index(i)
        else:
            n = f"{i.at(AS)} as isize"
            how, n = "wrapping_offset", f"-({n})" if back else n
        return E(f"{p.at(ATOM)}.{how}({n})", p.t)

    def index(self, i: E) -> str:
        if i.val is not None and not i.name:
            return str(i.val)
        was = getattr(i, "was", None)
        while was is not None and self.under(was.t)[0] == "int" and not self.under(was.t)[2] and not self.under(i.t)[2] and self.under(was.t)[1] <= self.under(i.t)[1]:
            i, was = was, getattr(was, "was", None)
        if was is not None and self.under(was.t)[0] == "int" and not self.under(was.t)[2] and self.under(was.t)[1] < self.under(i.t)[1]:
            i = was
        return f"{i.at(AS)} as usize"

    def _BinaryOperator(self, x: dict) -> E:
        op, (y, z), t = x["opcode"], _kids(x), self.type(x)
        if op == "=":
            return self.assign(x, True)
        if op == ",":
            b = self.value(z)
            return E(f"{{ {self.effect(y)}; {b.text} }}", b.t, LOOSE)
        if op in ("&&", "||", "==", "!=", "<", ">", "<=", ">="):
            e = self.cond(x)
            return E(f"{e.at(AS) if e.level != LOOSE else '(' + e.text + ')'} as {self.rust(t)}", t, AS, span=(0, 1))
        a, b = self.value(y), self.value(z)
        if a.t[0] == "ptr" and b.t[0] == "ptr" and op == "-":
            inner = a.t[1]
            size = "" if inner[0] in ("void", "opaque") or inner[0] == "int" and inner[1] == 1 else f" / {self.types.size(inner, {})}" if inner[0] in ("int", "float", "ptr", "fn") else f" / core::mem::size_of::<{self.rust(inner)}>() as i64"
            far = f"(({a.at(AS)} as usize as i64) - ({b.at(AS)} as usize as i64))"
            return self.to(E(far + size, FAR, MUL if size else ATOM), t)
        if a.t[0] == "ptr" or b.t[0] == "ptr":
            p, i = (a, b) if a.t[0] == "ptr" else (b, a)
            return self.to(self.step(p, i, op == "-"), t)
        if op in ("<<", ">>"):
            return self.shift(op, a, b, t)
        if op in "|&":  # a flag, such as the one for 32 bits in CpuSet. Addresses are added.
            for w in (y, z):
                while w["kind"] in ("ParenExpr", "ImplicitCastExpr", "CStyleCastExpr"):
                    w = _kids(w)[0]
                self.loose.discard(w["id"])
        return self.math(op, a, b, t)

    def _UnaryOperator(self, x: dict) -> E:
        op, y, t = x["opcode"], _kids(x)[0], None
        if op == "&":
            z = y
            while z["kind"] == "ParenExpr":
                z = _kids(z)[0]
            if z["kind"] == "DeclRefExpr" and z["referencedDecl"]["kind"] == "FunctionDecl":
                return E(self.value(z).text, ("fn", ""), AS)
            return self.to(self.address(self.place(y)), self.type(x)) if not self.place(y).part else self.address(self.place(y))
        if op == "*":
            return self.read(self.place(x))
        t = self.type(x)
        if op == "!":
            e = self.cond(x)
            return E(f"{e.at(AS)} as {self.rust(t)}", t, AS, span=(0, 1))
        if op in ("++", "--"):
            return self.count(x, True)
        e = self.value(y)
        if op == "+":
            return e
        if op == "-":
            if self.under(t)[0] == "float":
                return E(f"-{e.at(UNARY)}", t, UNARY)
            if e.val is not None and not e.name:
                return self.number(_cut(-e.val, self.under(t)), t)
            low, high = e.span or _limits(self.under(e.t))
            if _limits(self.under(t))[0] <= -high and -low <= _limits(self.under(t))[1] and self.under(t)[2]:
                return E(f"-{e.at(UNARY)}", t, UNARY, span=(-high, -low))
            return E(f"{self.exact(e)}.wrapping_neg()", t)
        if op == "~":
            if e.val is not None and not e.name:
                return self.number(_cut(~e.val, self.under(t)), t)
            return E(f"!{e.at(UNARY)}", t, UNARY)
        raise Unsupported("the operator " + op)

    def _ConditionalOperator(self, x: dict) -> E:
        c, a, b = _kids(x)
        c, t = self.cond(c), self.type(x)
        a, b = self.value(a), self.value(b)
        if t[0] != "void":
            a, b = self.to(a, t), self.to(b, t)
        span = None
        if self.under(t)[0] == "int":
            (la, ha), (lb, hb) = a.span or _limits(self.under(a.t)), b.span or _limits(self.under(b.t))
            span = (min(la, lb), max(ha, hb))
            if a.val is not None and b.val is not None and not a.name and not b.name:
                a = E(self.exact(a), t)
        return E(f"if {c.text} {{ {a.text} }} else {{ {b.text} }}", t, LOOSE, span=span)

    def _BinaryConditionalOperator(self, x: dict) -> E:
        kids, t = _kids(x), self.type(x)
        a, b, name = self.to(self.value(kids[0]), t), self.to(self.value(kids[-1]), t), self.fresh("first")
        return E(f"{{ let {name}: {self.rust(t)} = {a.text}; if {self.truth(E(name, t))} {{ {name} }} else {{ {b.text} }} }}", t, LOOSE)

    def _StmtExpr(self, x: dict) -> E:
        body = _kids(_kids(x)[0])
        t = self.type(x)
        if t[0] == "void":
            return E("{ " + " ".join(self.statements(body)) + " }", t, LOOSE)
        last = body[-1]
        with_ = self.statements(body[:-1])
        e = self.to(self.value(last), t)
        return E("{\n" + "\n".join([*with_, e.text]) + "\n}", t, LOOSE)

    def _InitListExpr(self, x: dict) -> E:
        t = self.type(x)
        if t[0] not in ("rec", "arr"):
            return self.to(self.value(_kids(x)[0]), t) if _kids(x) else self.nothing(t)
        name = self.fresh("made")
        return E("{\n" + "\n".join([f"let mut {name}: {self.rust(t)} = core::mem::zeroed();", *self.fill(P(name, t), x), name]) + "\n}", t, LOOSE)

    def _CompoundLiteralExpr(self, x: dict) -> E:
        return self.value(_kids(x)[0])

    def _ImplicitValueInitExpr(self, x: dict) -> E:
        return self.nothing(self.type(x))

    def fill(self, p: P, x: dict) -> list[str]:
        """Assignments that give a zeroed place its first value."""
        while x["kind"] in ("ParenExpr", "ConstantExpr", "CompoundLiteralExpr"):
            x = _kids(x)[0]
        if x["kind"] == "ImplicitValueInitExpr":
            return []
        if x["kind"] != "InitListExpr":
            if x["kind"] == "StringLiteral":
                raise Unsupported("a text that is used as a list")
            return [self.put(p, self.value(x)) + ";"]
        if "array_filler" in x:
            kids = [k for k in x["array_filler"][1:]]
            if x["array_filler"][0]["kind"] != "ImplicitValueInitExpr":
                raise Unsupported("a list with a special filling")
        else:
            kids = _kids(x)
        out = []
        if p.t[0] == "arr":
            for i, k in enumerate(kids):
                out += self.fill(P(f"{p.at(ATOM)}[{i}]", p.t[1]), k)
            return out
        if p.t[0] == "rec" or p.part:
            if "field" in x:
                return self.within(p, x)
            if self.types.c[p.t[1]] and self.types.c[p.t[1]][0] == "bytes" or p.part:
                if self.empty(x):  # it is all zero already
                    return []
                return self.within(p, x)
            names = [f[0] for f in self.types.c[p.t[1]]]
            if len(kids) > len(names):
                raise Unsupported("a list of values")
            for name, k in zip(names, kids):
                out += self.fill(self.member(p, name), k)
            return out
        return self.fill(p, kids[0]) if kids else []

    # --- places ---
    def place(self, x: dict) -> P:
        k = x["kind"]
        if k == "ParenExpr" or k == "UnaryOperator" and x["opcode"] == "__extension__" or k == "ImplicitCastExpr" and x.get("castKind") == "NoOp":
            return self.place(_kids(x)[0])
        if k == "DeclRefExpr":
            return self.variable(x["referencedDecl"], x)
        if k == "MemberExpr":
            y = _kids(x)[0]
            if x.get("isArrow"):
                p = self.value(y)
                base = self.behind(p)
            elif self.is_place(y):
                base = self.place(y)
            else:
                e = self.value(y)
                base = P(e.text, e.t, e.level, const=True)
                if e.t[0] == "rec" and self.types.c[e.t[1]][0] == "bytes":
                    name = self.fresh("held")
                    self.tops.append(f"let mut {name}: {self.rust(e.t)} = core::mem::zeroed();")
                    base = P(f"{{ {name} = {e.text}; {name} }}", e.t, LOOSE, ptr=E(f"{{ {name} = {e.text}; &raw mut {name} }}", ("ptr", e.t, 0), LOOSE))
            return self.member(base, x.get("name", ""))
        if k == "ArraySubscriptExpr":
            a, b = _kids(x)
            z = a
            while z["kind"] == "ParenExpr":
                z = _kids(z)[0]
            i = self.value(b)
            if z["kind"] == "ImplicitCastExpr" and z.get("castKind") == "ArrayToPointerDecay" and i.val is not None:  # a fixed item of a list: no pointer needed
                y = _kids(z)[0]
                while y["kind"] == "ParenExpr":
                    y = _kids(y)[0]
                if y["kind"] != "StringLiteral" and not NAMELESS_LIST.search(y["type"]["qualType"]):
                    p = self.place(y)
                    if p.t[0] == "arr" and 0 <= i.val < p.t[2] and not p.part and not p.text.startswith("*"):
                        return P(f"{p.at(ATOM)}[{i.text if not i.name else i.at(AS) + ' as usize'}]", p.t[1], const=p.const)
            y = _kids(z)[0] if z["kind"] == "ImplicitCastExpr" else z
            if y["kind"] == "MemberExpr" and NAMELESS_LIST.search(y["type"]["qualType"]):
                return self.nameless_item(self.place(y), y["type"]["qualType"], i)
            p = self.value(a)
            if p.t[0] != "ptr":
                p, i = i, p
            return self.behind(self.step(p, i))
        if k == "UnaryOperator" and x["opcode"] == "*":
            p = self.value(_kids(x)[0])
            return self.behind(p)
        if k == "CompoundLiteralExpr":
            t, name = self.type(x), self.fresh("made")
            self.tops.append(f"let mut {name}: {self.rust(t)} = core::mem::zeroed();")
            fill = " ".join([f"{name} = core::mem::zeroed();", *self.fill(P(name, t), _kids(x)[0])])
            return P(f"{{ {fill} {name} }}", t, LOOSE, ptr=E(f"{{ {fill} &raw mut {name} }}", ("ptr", t, 0), LOOSE))
        if k == "StmtExpr" or k == "CallExpr" or k == "ConditionalOperator" or k in ("BinaryOperator", "CompoundAssignOperator"):
            e = self.value(x)
            return P(e.text, e.t, e.level, const=True)
        raise Unsupported("a place of the kind " + k)

    def nameless_size(self, text: str) -> int:
        """The bytes of one struct without a name."""
        size, widest = 0, 1
        for f in (self.src.nameless(text) or {}).get("inner", []):
            if f["kind"] == "FieldDecl":
                t, n = self.under(self.types.resolve(f["type"]["qualType"])), 1
                while t[0] == "arr":
                    t, n = self.under(t[1]), n * t[2]
                one = {"bool": 1, "ptr": 8, "fn": 8}.get(t[0]) or (t[1] if t[0] in ("int", "float") else 0)
                if not one or f.get("isBitfield"):
                    raise Unsupported("a list of nameless structs")
                size, widest = -(-size // one) * one + one * n, max(widest, one)
        if not size:
            raise Unsupported("a list of nameless structs")
        return -(-size // widest) * widest

    def nameless_item(self, p: P, text: str, i: E) -> P:
        """`sMenu->actions[i]`, where the items are structs without a name: the first one has its fields in Rust, and the others stand behind it."""
        if not p.part or not p.part[2].endswith("["):
            raise Unsupported("a list of nameless structs")
        size = self.nameless_size(text)
        base = self.address(p)
        way = "*const" if base.t[2] else "*mut"
        at = E(f"({base.at(AS)} as {way} u8).wrapping_offset({i.at(AS)} as isize * {size}) as {self.rust(base.t)}", base.t, AS)
        return P(f"*{at.at(UNARY)}", p.t, UNARY, ptr=at, const=p.const, part=(*p.part[:2], p.part[2] + "0]."))

    @staticmethod
    def is_place(x: dict) -> bool:
        return x.get("valueCategory") == "lvalue"

    def behind(self, p: E) -> P:
        if p.t[0] != "ptr":
            raise Unsupported("a pointer that is not one")
        if p.t[1][0] in ("void", "opaque"):
            raise Unsupported("a look into an unknown type")
        if p.text.startswith("&raw ") and p.level == UNARY:
            return P(re.sub(r"^&raw (mut|const) ", "", p.text), p.t[1], getattr(p, "inner_level", UNARY), const=bool(p.t[2]), ptr=p)
        return P(f"*{p.at(UNARY)}", p.t[1], UNARY, ptr=p, const=bool(p.t[2]))

    def address(self, p: P) -> E:
        if p.bit:
            raise Unsupported("the address of a bit field")
        if p.ptr:
            return p.ptr
        if getattr(p, "fixed", None) and p.t[0] in ("arr", "rec"):  # a list inside a function that never changes: it keeps one place, as in C
            if p.fixed not in self.kept:
                name = self.kept[p.fixed] = self.fresh("kept")
                self.tops += [f"static mut {name}: {self.rust(p.t)} = unsafe {{ core::mem::zeroed() }};", f"{name} = {p.text};"]
            return E(f"&raw const {self.kept[p.fixed]}", ("ptr", p.t, 1), UNARY)
        e = E(f"&raw {'const' if p.const else 'mut'} {p.at(UNARY)}", ("ptr", p.t, int(p.const)), UNARY)
        e.inner_level = p.level
        return e

    def within(self, p: P, x: dict) -> list[str]:
        """The values of a union, or of a struct with one inside. What sits in a part without a name counts as a field of `p` itself."""
        kids = _kids(x)
        if "field" in x:
            pairs = [(x["field"], kids[0])] if kids else []
        else:
            node = self.src.nameless(x["type"]["qualType"].replace("(anonymous at ", "(anonymous part at ")) or (None if p.part else self.src.records.get(p.t[1]))
            fields = [f for f in (node or {}).get("inner", []) if f["kind"] == "FieldDecl" and (f.get("name") or not f.get("isBitfield"))]
            if len(fields) < len(kids) or "array_filler" in x:
                raise Unsupported("a list of values for a struct with a union")
            pairs = list(zip(fields, kids))
        out = []
        for f, k in pairs:
            if f.get("name"):
                out += self.fill(self.member(p, f["name"]), k)
            elif k["kind"] == "InitListExpr":
                out += self.within(p, k)
            elif not self.empty(k):
                raise Unsupported("a list of values for a struct with a union")
        return out

    def empty(self, x: dict) -> bool:
        """`{0}`, also with more of that inside."""
        if x["kind"] == "ImplicitValueInitExpr":
            return True
        if x["kind"] == "InitListExpr":
            return all(self.empty(k) for k in (x["array_filler"] if "array_filler" in x else _kids(x)))
        return x["kind"] in ("ImplicitCastExpr", "ParenExpr", "IntegerLiteral", "ConstantExpr") and self.worked_out(x) == 0

    def first(self, p: P) -> E:
        """A list as the address of its first item."""
        if p.text in self.rooms:
            return E(p.text, p.t)
        if p.t[0] != "arr":
            raise Unsupported("a list that is not one")
        a = self.address(p)
        return E(f"{a.at(AS)} as {self.rust(('ptr', p.t[1], a.t[2]))}", ("ptr", p.t[1], a.t[2]), AS)

    def member(self, p: P, name: str) -> P:
        if p.t[0] != "rec":
            raise Unsupported("a field of something else")
        key = p.t[1]
        made = self.types.c.get(key)
        if not made:
            raise Unsupported("the type " + key)
        if made[0] != "bytes":
            field = next((f for f in made if f[0] == name), None)
            if not field:
                raise Unsupported(f"the field {name}")
            _, t, bits = field
            if not bits:
                return P(f"{p.at(ATOM)}.{ident(name)}", t, const=p.const)
            given = BOOL if t[0] == "bool" else INT if bits < 32 else t
            low, high = (0, (1 << bits) - 1) if t[0] != "int" or not t[2] else (-(1 << bits - 1), (1 << bits - 1) - 1)
            q = P("", t, bit=(f"{p.at(ATOM)}.{ident(name)}()", lambda v: f"{p.at(ATOM)}.set_{name}({v})", given))
            q.span = (low, high)
            return q
        way = (p.part or (None, None, ""))[2]
        if not name:
            return P(p.text, p.t, p.level, p.ptr, p.const, part=(key, key, way))
        full = way + name
        row = next((r for r in made[1] if r[0] == full), None)
        if not row:
            raise Unsupported(f"the field {full}")
        _, text, bits, sign = row
        base, spot = self.address(p), f"{self.types.name(key)}::{ident(re.sub(r'\W+', '_', full))}"
        if bits:
            return P("", ("int", 4, int(sign)), bit=(f"{spot}.get({base.text})", lambda v: f"{spot}.set({base.text}, {v})", INT))
        if not text:
            node = self.src.records.get(key)
            if any(r[0].startswith(full + "[") for r in made[1]):
                return P(p.text, p.t, p.level, p.ptr, p.const, part=(key, key, full + "["))
            return P(p.text, p.t, p.level, p.ptr, p.const, part=(key, key, full + "."))
        t = self.usable(self.types.resolve(text) if not text.endswith("[]") else ("arr", self.types.resolve(text[:-2].strip()), 0))  # `steps[]`: as many as there is room for
        here = E(f"({base.at(AS)} as {'*const' if base.t[2] else '*mut'} u8).add({spot}) as {self.rust(('ptr', t, base.t[2]))}", ("ptr", t, base.t[2]), AS)
        return self.behind(here)

    def known(self, name: str) -> int | None:
        """The value of a whole number outside the functions that never changes."""
        if any(name == a for a, _ in self.locals.values()):
            return None
        for o in self.src.named.get(name, ()):
            if o["kind"] == "VarDecl" and o.get("init") and re.fullmatch(r"(static )?const [\w ]+", o["type"]["qualType"]) and self.under(self.type(o))[0] == "int":
                x = _kids(o)[-1]
                while x["kind"] in ("ImplicitCastExpr", "CStyleCastExpr", "ParenExpr", "ConstantExpr"):
                    x = _kids(x)[-1]
                sizes = [z for z in _kids(x) if z["kind"] == "ParenExpr" or z.get("name") == "sizeof"] if x["kind"] == "BinaryOperator" and x["opcode"] == "/" else []
                if len(sizes) == 2 and all(z.get("name") == "sizeof" and _kids(z) for z in sizes):  # how many items a list has: the size of an item is not needed for that
                    whole, item = (self.type(_kids(z)[0]) for z in sizes)
                    return whole[2] if whole[0] == "arr" and whole[1] == item else None
                return self.to(self.value(_kids(o)[-1]), self.type(o)).val
        return None

    def variable(self, ref: dict, x: dict) -> P:
        if ref["id"] in self.locals:
            name, t = self.locals[ref["id"]]
            return P(name, t)
        name = ref["name"]
        if (self.now, name) in self.statics:
            name = self.statics[(self.now, name)]
        elif ref["id"] not in self.src.globals:
            if ref["id"] in self.fixed_values:
                t, init = self.fixed_values[ref["id"]]
                e = self.to(self.value(init), t)
                p = P(e.text, t, e.level, const=True)
                p.fixed = ref["id"]
                return p
            raise Unsupported("the variable " + name)
        elif name not in self.plan["globals"]:
            g = self.src.globals[ref["id"]]
            init = next((k for o in self.src.named.get(name, ()) if o.get("init") for k in _kids(o)[-1:]), None)
            t = self.type(g)
            if init is None or self.under(t)[0] not in ("int", "bool", "float"):
                raise Unsupported("the value of " + name)
            e = self.to(self.value(init), t)
            return P(e.text, t, e.level, const=True)
        t = self.plan["globals"][name]
        text = re.sub(r"\[\]", "[0]", t[2], count=1)
        whole = self.usable(self.types.resolve(text))
        spot = self.plan["rename"].get(name, name)
        ptr = E(f"{ident(spot)}.get()", ("ptr", whole, 0))
        if self.places.get(spot) != self.rust(whole) or whole[0] == "ptr" and whole[1][0] == "opaque":  # another file can know what is behind it
            ptr = E(f"{ident(spot)}.get() as {self.rust(ptr.t)}", ptr.t, AS)
        return P(f"*{ptr.at(UNARY)}", whole, UNARY, ptr=ptr)

    # --- changes ---
    def put(self, p: P, e: E) -> str:
        if p.bit:
            t = p.bit[2]
            value = self.to(self.to(e, p.t), t).text
            if re.search(r"&raw mut|\.set_", value) and ".set_" in p.bit[1](""):  # `ctx.flag = Ask(&ctx)`: Rust wants the answer before it opens the record for writing
                name = self.fresh("new")
                return f"{{ let {name} = {value}; {p.bit[1](name)}; }}"
            return p.bit[1](value)
        return f"{p.text} = {self.to(e, p.t).text}"

    def busy(self, x: dict) -> bool:
        """Does this do anything besides giving a value?"""
        return any(y["kind"] in ("CallExpr", "CompoundAssignOperator", "StmtExpr") or y["kind"] == "UnaryOperator" and y["opcode"] in ("++", "--") or y["kind"] == "BinaryOperator" and y["opcode"] == "=" for y in _walk(x))

    def assign(self, x: dict, wanted: bool) -> E:
        y, z = _kids(x)
        e, p = self.value(z), self.place(y)
        if y["kind"] != "DeclRefExpr" and "volatile" in y["type"].get("desugaredQualType", y["type"]["qualType"]):  # `dma[1] = VRAM`: the hardware gets this number, no memory is reached through it
            self.loose -= {w.get("id") for w in _walk(z)}
        if not wanted:
            return E(self.put(p, e), VOID, LOOSE)
        t = self.type(x)
        if p.bit:
            name = self.fresh("new")
            return self.to(E(f"{{ let {name} = {self.to(e, p.t).text}; {p.bit[1](self.to(E(name, p.t), p.bit[2]).text)}; {p.bit[0]} }}", p.bit[2], LOOSE), t)
        if not self.busy(y):
            return self.to(E(f"{{ {self.put(p, e)}; {p.text} }}", p.t, LOOSE), t)
        a, new = self.fresh("at"), self.fresh("new")
        return self.to(E(f"{{ let {new}: {self.rust(p.t)} = {self.to(e, p.t).text}; let {a} = {self.address(p).text}; *{a} = {new}; {new} }}", p.t, LOOSE), t)

    def steady(self, y: dict, p: P) -> tuple[str, P]:
        """A place that is read and written, `list[next()].count += 1`: what finds it runs once."""
        name = self.fresh("at")
        if not p.bit:
            return f"let {name} = {self.address(p).text}; ", P(f"*{name}", p.t, UNARY, ptr=E(name, ("ptr", p.t, 0)))
        while y["kind"] == "ParenExpr":
            y = _kids(y)[0]
        if y["kind"] != "MemberExpr":
            raise Unsupported("the address of a bit field")
        z = _kids(y)[0]
        base = self.behind(self.value(z)) if y.get("isArrow") else self.place(z)
        return f"let {name} = {self.address(base).text}; ", self.member(P(f"*{name}", base.t, UNARY, ptr=E(name, ("ptr", base.t, 0)), part=base.part), y.get("name", ""))

    def _CompoundAssignOperator(self, x: dict) -> E:
        return self.change(x, True)

    def change(self, x: dict, wanted: bool) -> E:
        y, z = _kids(x)
        op, before, p, b = x["opcode"][:-1], "", self.place(y), self.value(z)
        if self.busy(z):
            name = self.fresh("by")
            before, b = f"let {name}: {self.rust(b.t)} = {b.text}; ", E(name, b.t)
        if self.busy(y):
            first, p = self.steady(y, p)
            before += first
        now = self.read(p)
        if p.bit:
            now = self.to(now, p.t)
        if p.t[0] == "ptr":
            new = self.step(now, b, op == "-")
        else:
            middle = self.type(x["computeLHSType"])
            a = self.to(now, middle)
            new = self.shift(op, a, b, middle) if op in ("<<", ">>") else self.math(op, a, self.to(b, middle), middle)
        text = before + self.put(p, new)
        if wanted:
            return self.to(E(f"{{ {text}; {self.read(p).text} }}", self.read(p).t, LOOSE), self.type(x))
        return E(f"{{ {text}; }}" if before else text, VOID, LOOSE)

    def count(self, x: dict, wanted: bool) -> E:
        """x++ and its kin."""
        y, t = _kids(x)[0], self.type(x)
        p, before = self.place(y), ""
        if self.busy(y):
            before, p = self.steady(y, p)
        now, op = self.read(p), x["opcode"][0]
        if p.t[0] == "ptr":
            new = self.step(now, self.number(1, INT), op == "-")
        else:
            n = self.under(p.t)
            if n[0] == "bool":
                raise Unsupported("counting with bool")
            now_ = self.to(now, p.t)
            new = self.math(op, now_, self.number(1, p.t), p.t) if n[0] == "int" else E(f"{now_.at(ADD)} {op} 1.0", p.t, ADD)
        text = self.put(p, new)
        if not wanted:
            return E(f"{{ {before}{text}; }}" if before else text, VOID, LOOSE)
        if x.get("isPostfix"):
            old = self.fresh("old")
            return self.to(E(f"{{ {before}let {old} = {now.text}; {text}; {old} }}", now.t, LOOSE), t)
        return self.to(E(f"{{ {before}{text}; {self.read(p).text} }}", now.t, LOOSE), t)

    def _CallExpr(self, x: dict) -> E:
        head, *given = _kids(x)
        t = self.type(x)
        y = head
        while y["kind"] in ("ImplicitCastExpr", "ParenExpr"):
            y = _kids(y)[0]
        ref = y.get("referencedDecl") or {}
        if ref.get("kind") == "FunctionDecl":
            name = ref["name"]
            if name.startswith("__builtin_") or name not in self.plan["own_functions"] and name not in self.plan["elsewhere"] and name not in self.plan["fakes"]:
                return self.builtin(name.removeprefix("__builtin_"), given, t)
            node = self.src.protos.get(name) or self.src.bodies[name]
            if name in self.plan["variants"]:
                shape = tuple(re.sub(r"\[\d*\]$", " *", a["type"]["qualType"]) for a in given)
                sig = signature(self.types, node, shape)
                takes = [t_ for _, t_, _ in sig[0]]  # not the C text: `u32` and `unsigned int` are one type
                f = next((n for n, s in self.plan["variants"][name].items() if [t_ for _, t_, _ in s[0]] == takes), None)
                if not f:
                    raise Unsupported("a function with any number of arguments")
            else:
                if name in self.plan["own_functions"] and _any_number(self.src.bodies.get(name, {})):  # the other arguments go into a list, 8 bytes for each
                    sig = signature(self.types, self.src.bodies[name])
                    takes, given_ = [t_ for _, t_, _ in sig[0][:-1]], [self.value(a) for a in given]
                    if len(given_) < len(takes) or any(self.under(a.t)[0] in ("float", "rec", "arr") for a in given_[len(takes):]):
                        raise Unsupported("a call with another number of arguments")
                    more = self.fresh("more")
                    args = ", ".join([*(self.to(a, t_).text for a, t_ in zip(given_, takes)), f"{more}.as_ptr() as *mut i8"])
                    return self.to(E(f"{{ let {more} = [{', '.join([f'{self.exact(a) if a.val is not None else a.at(AS)} as u64' for a in given_[len(takes):]] + ['0u64'])}]; {ident(self.callee(name))}({args}) }}", sig[1], LOOSE), t) if t[0] != "void" else E(f"{{ let {more} = [{', '.join([f'{self.exact(a) if a.val is not None else a.at(AS)} as u64' for a in given_[len(takes):]] + ['0u64'])}]; {ident(self.callee(name))}({args}) }}", VOID)
                sig, f = signature(self.types, node), self.callee(name)
            if len(sig[0]) != len(given):
                raise Unsupported("a call with another number of arguments")
            takes = [t_ for _, t_, _ in sig[0]]
            args = [self.to(self.value(a), t_).text for a, t_ in zip(given, takes)]
            if name in self.plan["elsewhere"]:  # in a test this one is the original. What it keeps or compares must be a function of the original too
                args = [f'crate::c_calls::theirs("{m[1]}", {a})' if self.under(t_)[0] == "fn" and (m := re.fullmatch(r"((?:r#)?\w+) as usize", a)) else a for a, t_ in zip(args, takes)]
            args = ", ".join(args)
            return self.to(E(f"{ident(f) if not f.startswith('r#') else f}({args})", sig[1]), t) if t[0] != "void" else E(f"{f}({args})", VOID)
        f = self.value(head)
        shape = None
        for key in ("qualType", "desugaredQualType"):
            text = head["type"].get(key, "")
            try:
                r = self.types.resolve(text)
                if r[0] == "fn":
                    shape = r[1]
                    break
            except Unsupported:
                continue
        m = re.fullmatch(r"(.*?)\(\*\)\((.*)\)", shape or "")
        if not m or "(" in m[1] or "..." in m[2]:
            raise Unsupported("a special function pointer")
        takes = [] if m[2].strip() in ("void", "") else [self.usable(self.types.resolve(a.strip())) for a in apart(m[2])]
        if not m[2].strip():  # `void (*f)()`: any arguments, and clang has already made them as wide as C does
            takes = [self.usable(self.value(a).t) for a in given]
        if len(takes) != len(given):
            raise Unsupported("a call with another number of arguments")
        args = ", ".join(self.to(self.value(a), t_).text for a, t_ in zip(given, takes))
        back = "" if t[0] == "void" else " -> " + self.rust(t)
        return E(f"core::mem::transmute::<usize, unsafe extern \"C-unwind\" fn({', '.join(self.rust(a) for a in takes)}){back}>({f.text})({args})", t)

    def builtin(self, name: str, given: list, t: tuple) -> E:
        if name == "return_address":
            return self.nothing(t)
        if name in ("__va_start", "va_start"):  # see _any_number in compare.py
            return E(f"*{self.value(given[0]).at(UNARY)} = rom2rust_more as _", VOID)
        if name == "frame_address":  # a place in this function's part of the stack
            here = self.fresh("here")
            self.tops.append(f"let mut {here}: u64 = 0;")
            return self.to(E(f"&raw mut {here}", ("ptr", ("int", 8, 0), 0), UNARY), t)
        if name == "expect":
            return self.to(self.value(given[0]), t)
        u8 = ("int", 1, 0)
        if name == "constant_p":  # only decides which of two ways to the same result is faster
            return self.to(self.number(int(self.worked_out(given[0]) is not None), INT), t)
        if name == "alloca":  # room until the function ends, also when a loop asks for more
            held = self.fresh("room")
            self.tops.append(f"let mut {held}: Vec<Vec<u128>> = Vec::new();")
            return self.to(E(f"{{ {held}.push(vec![0; {self.index(self.value(given[0]))} / 16 + 1]); {held}.last_mut().unwrap().as_mut_ptr() as *mut u8 }}", ("ptr", u8, 0), LOOSE), t)
        if name in ("memcpy", "memmove", "memset"):
            to, b, n = (self.value(g) for g in given)
            keep = self.fresh("to")
            how = "copy" if name != "memset" else "write_bytes"
            second = self.to(b, ("ptr", u8, 1)).text if name != "memset" else self.to(b, u8).text
            count = self.index(n)
            if how == "copy":
                return self.to(E(f"{{ let {keep} = {self.to(to, ('ptr', u8, 0)).text}; core::ptr::copy({second}, {keep}, {count}); {keep} }}", ("ptr", u8, 0), LOOSE), t)
            return self.to(E(f"{{ let {keep} = {self.to(to, ('ptr', u8, 0)).text}; core::ptr::write_bytes({keep}, {second}, {count}); {keep} }}", ("ptr", u8, 0), LOOSE), t)
        if name in ("strcmp", "strcpy", "strlen"):
            text = lambda g: f"core::ffi::CStr::from_ptr({self.to(self.value(g), ('ptr', u8, 1)).at(AS)} as *const core::ffi::c_char)"
            if name == "strcmp":
                return self.to(E(f"{text(given[0])}.cmp({text(given[1])}) as i32", INT, AS), t)
            if name == "strlen":
                return self.to(E(f"{text(given[0])}.to_bytes().len() as u64", ("int", 8, 0), AS), t)
            keep, word = self.fresh("to"), self.fresh("text")
            return self.to(E(f"{{ let {keep} = {self.to(self.value(given[0]), ('ptr', u8, 0)).text}; let {word} = {text(given[1])}.to_bytes_with_nul(); core::ptr::copy({word}.as_ptr(), {keep}, {word}.len()); {keep} }}", ("ptr", u8, 0), LOOSE), t)
        if name in ("abs", "labs", "llabs"):
            return self.to(E(f"{self.exact(self.value(given[0]))}.wrapping_abs()", self.value(given[0]).t), t)
        if name in ("popcount", "clz", "ctz", "bswap32", "bswap16"):
            e = self.to(self.value(given[0]), ("int", 4, 0) if name != "bswap16" else ("int", 2, 0))
            f = {"popcount": "count_ones", "clz": "leading_zeros", "ctz": "trailing_zeros"}.get(name, "swap_bytes")
            return self.to(E(f"{self.exact(e)}.{f}()", ("int", 4, 0) if name != "bswap16" else ("int", 2, 0)), t)
        raise Unsupported("the function " + name)

    # --- statements ---
    def fresh(self, name: str) -> str:
        self.made = getattr(self, "made", 0) + 1
        return f"{name}_{self.made}"

    def effect(self, x: dict) -> str:
        """An expression whose value nobody wants."""
        while x["kind"] in ("ParenExpr", "ConstantExpr") or x["kind"] in ("CStyleCastExpr", "ImplicitCastExpr") and x.get("castKind") == "ToVoid":
            x = _kids(x)[0]
        k = x["kind"]
        if k == "BinaryOperator" and x["opcode"] == "=":
            return self.assign(x, False).text
        if k == "BinaryOperator" and x["opcode"] == ",":
            a, b = _kids(x)
            return f"{self.effect(a)}; {self.effect(b)}"
        if k == "CompoundAssignOperator":
            return self.change(x, False).text
        if k == "UnaryOperator" and x["opcode"] in ("++", "--"):
            return self.count(x, False).text
        if k == "ConditionalOperator":
            c, a, b = _kids(x)
            return f"if {self.cond(c).text} {{ {self.effect(a)}; }} else {{ {self.effect(b)}; }}"
        if not self.busy(x):
            return "()"
        e = self.value(x)
        return e.text if e.t[0] == "void" or k == "CallExpr" else f"let _ = {e.text}"

    def statements(self, items: list[dict]) -> list[str]:
        """Statements in a row, with the labels that goto needs."""
        labels = {}
        for i, s in enumerate(items):
            y = s
            while y.get("kind") == "LabelStmt":
                labels[y["declId"]] = (i, y["name"])
                y = _kids(y)[0]
        jumps = {}
        for i, s in enumerate(items):
            for y in _walk(s):
                if y["kind"] == "GotoStmt" and y["targetLabelDeclId"] in labels:
                    jumps.setdefault(y["targetLabelDeclId"], []).append(i)
        blocks = []  # (first statement, the one after the last, text in front, text behind)
        for d, (at, name) in labels.items():
            clean = re.sub(r"\W", "_", name).lower()
            ahead, back = [i for i in jumps.get(d, []) if i < at], [i for i in jumps.get(d, []) if i >= at]
            if ahead:
                blocks.append([min(ahead), at, f"'{clean}: {{", "}", d, False])
            if back:
                blocks.append([at, max(back) + 1, f"'{clean}_again: loop {{", "break;\n}", d, True])
        if blocks:
            for _ in range(len(blocks) ** 2):  # a jump forward may begin earlier, so that the blocks lie inside each other
                for a in blocks:
                    for b in blocks:
                        if a is not b and a[0] < b[0] < a[1] < b[1] and not b[5]:
                            b[0] = a[0]
            for a in blocks:
                for b in blocks:
                    if a is not b and a[0] < b[0] < a[1] < b[1]:
                        raise Jump("goto across blocks")
            for s in items:
                for y in _walk(s):
                    if y["kind"] == "VarDecl":
                        self.early.add(y["id"])
        out, forward, again = [], dict(self.goto), []
        for i in range(len(items) + 1):
            for b in sorted([b for b in blocks if b[1] == i], key=lambda b: -b[0]):
                out.append(b[3])
            if i == len(items):
                break
            for b in sorted([b for b in blocks if b[0] == i], key=lambda b: -b[1]):
                out.append(b[2])
            for d, (at, name) in labels.items():
                clean = re.sub(r"\W", "_", name).lower()
                self.goto[d] = f"break '{clean};" if i < at else f"continue '{clean}_again;"
            s = items[i]
            while s.get("kind") == "LabelStmt":
                s = _kids(s)[0]
            out += self.statement(s)
        self.goto = forward
        return out

    def block(self, x: dict) -> str:
        inner = self.statements(_kids(x) if x["kind"] == "CompoundStmt" else [x])
        return "{\n" + "\n".join(inner) + "\n}" if inner else "{}"

    def statement(self, x: dict) -> list[str]:
        k = x.get("kind")
        if not k or k == "NullStmt":
            return []
        if k == "AttributedStmt":
            return self.statement(_kids(x)[-1])
        if k == "CompoundStmt":
            return [self.block(x)]
        if k == "DeclStmt":
            return [line for d in _kids(x) for line in self.declare(d)]
        if k == "ReturnStmt":
            kids = _kids(x)
            if not kids:
                return ["return;"]
            if self.back[0] == "void":
                return [self.effect(kids[0]) + ";", "return;"]
            return [f"return {self.to(self.value(kids[0]), self.back).text};"]
        if k == "IfStmt":
            kids = _kids(x)
            c = self.cond(kids[0])
            if c.text == "true" and len(kids) > 1:
                return self.statement(kids[1]) if kids[1]["kind"] != "DeclStmt" else [self.block(kids[1])]
            if c.text == "false":
                return self.statement(kids[2]) if len(kids) > 2 else []
            out = f"if {c.text} {self.block(kids[1])}"
            if len(kids) > 2:
                other = self.block(kids[2]) if kids[2]["kind"] != "IfStmt" else "\n".join(self.statement(kids[2]))
                out += " else " + (other if other.startswith(("{", "if ")) else "{\n" + other + "\n}")
            return [out]
        if k in ("ForStmt", "WhileStmt", "DoStmt"):
            return self.loop(x)
        if k == "SwitchStmt":
            return self.switch(x)
        if k == "BreakStmt":
            if not self.exits:
                raise Unsupported("a break outside of a loop")
            self.exits[-1]["left"] = True
            if "out" in self.exits[-1]:
                return [self.exits[-1]["out"]]
            return [f"break {self.exits[-1]['name']};"]
        if k == "ContinueStmt":
            spot = next(e for e in reversed(self.exits) if e["loop"])
            spot["again"] = True
            return [spot["next"]]
        if k == "GotoStmt":
            if x["targetLabelDeclId"] not in self.goto:
                raise Jump("goto into a block")
            return [self.goto[x["targetLabelDeclId"]]]
        if k in ("CaseStmt", "DefaultStmt", "LabelStmt"):
            raise Jump("a label inside a block")
        text = self.effect(x)
        return [] if text == "()" else [text + ";" if not text.endswith("}") or text.startswith(("let ", "*", "(")) or not text.startswith(("{", "if ")) else text]

    def loop(self, x: dict) -> list[str]:
        k, kids = x["kind"], [y for y in x.get("inner", []) if not y.get("kind", "").endswith("Comment")]
        name = f"'loop_{self.fresh('n').split('_')[1]}"
        start, cond, step = [], None, None
        if k == "ForStmt":
            first, _, cond, step, body = kids
            if first.get("kind") == "DeclStmt":
                start = self.statement(first)
            elif first.get("kind"):
                start = [self.effect(first) + ";"]
        elif k == "WhileStmt":
            cond, body = kids[-2:]
        else:
            body, cond = kids
        spot = {"name": name, "loop": True, "left": False, "again": False, "next": f"continue {name};"}
        inner_name = name + "_next"
        if step and step.get("kind") or k == "DoStmt":
            spot["next"] = f"break {inner_name};"
        self.exits.append(spot)
        inside = self.statements(_kids(body) if body.get("kind") == "CompoundStmt" else [body])
        self.exits.pop()
        if spot["again"] and spot["next"].startswith("break"):
            inside = [f"{inner_name}: {{", *inside, "}"]
        if step and step.get("kind"):
            inside.append(self.effect(step) + ";")
        c = self.cond(cond).text if cond and cond.get("kind") else "true"
        if k == "DoStmt":
            inside.append("break;" if c == "false" else f"if !({c}) {{ break; }}" if c != "true" else "")
            head = "loop"
        else:
            head = "loop" if c == "true" else f"while {c}"
        label = f"{name}: " if spot["left"] or spot["again"] and spot["next"].startswith("continue") else ""
        text = [f"{label}{head} {{", *[i for i in inside if i], "}"]
        if k == "DoStmt" and c == "false" and not label:
            text = ["{", *[i for i in inside[:-1] if i], "}"]
        return ["{", *start, *text, "}"] if any(s.startswith("let ") for s in start) else [*start, *text]

    def steps(self, items: list[dict]) -> list[str]:
        """Statements with jumps that Rust has no words for: into another block, or crossing each other. They become numbered steps in a loop.
        Only what a jump leads into is taken apart. Everything else stays as it is."""
        wanted = {y["targetLabelDeclId"] for s in items for y in _walk(s) if y["kind"] == "GotoStmt"}
        for s in items:
            self.early |= {y["id"] for y in _walk(s) if y["kind"] == "VarDecl"}
        step, run, parts, outer = self.fresh("step"), "'" + self.fresh("run"), [[]], dict(self.goto)
        jump = lambda to: f"{{ {step} = {to}; continue {run}; }}"
        places, names = {}, {}

        def new() -> str:
            names[n := f"\0{len(names)}\0"] = None  # its number is known when it begins
            return n

        def begin(n: str) -> None:
            last = parts[-1][-1] if parts[-1] else ""
            if not last.startswith("return") and (last.startswith("if ") or not last.endswith((f"continue {run};", f"continue {run}; }}"))):
                parts[-1].append(f"{step} = {n};")
            parts.append([])
            names[n] = str(len(parts) - 1)
        for d in wanted:
            places[d] = new()
            self.goto[d] = jump(places[d])

        def inside(s: dict) -> bool:
            return any(y["kind"] == "LabelStmt" and y["declId"] in wanted for y in _walk(s))

        def write(s: dict) -> None:
            if not s.get("kind"):
                return
            if s["kind"] == "LabelStmt":
                if s["declId"] in wanted:
                    begin(places[s["declId"]])
                return write(_kids(s)[0])
            if s["kind"] == "AttributedStmt":
                return write(_kids(s)[-1])
            if not inside(s):
                parts[-1].extend(self.statement(s))
                return None
            kids = _kids(s)
            if s["kind"] == "CompoundStmt":
                for y in kids:
                    write(y)
            elif s["kind"] == "IfStmt":
                other, after = new(), new()
                parts[-1].append(f"if !({self.cond(kids[0]).text}) {jump(other)}")
                write(kids[1])
                if len(kids) > 2:
                    parts[-1].append(jump(after))
                begin(other)
                if len(kids) > 2:
                    write(kids[2])
                begin(after)
            elif s["kind"] in ("ForStmt", "WhileStmt", "DoStmt"):
                kids, first, cond, change = [y for y in s.get("inner", []) if not y.get("kind", "").endswith("Comment")], None, None, None
                if s["kind"] == "ForStmt":
                    first, _, cond, change, body = kids
                elif s["kind"] == "WhileStmt":
                    cond, body = kids[-2:]
                else:
                    body, cond = kids
                if first and first.get("kind"):
                    parts[-1].extend(self.statement(first))
                top, again, out = new(), new(), new()
                begin(top)
                if s["kind"] != "DoStmt" and cond and cond.get("kind"):
                    parts[-1].append(f"if !({self.cond(cond).text}) {jump(out)}")
                self.exits.append({"name": run, "loop": True, "left": False, "again": False, "next": jump(again), "out": jump(out)})
                write(body)
                self.exits.pop()
                begin(again)
                if change and change.get("kind"):
                    parts[-1].append(self.effect(change) + ";")
                parts[-1].append(f"if {self.cond(cond).text} {jump(top)}" if s["kind"] == "DoStmt" else jump(top))
                begin(out)
            elif s["kind"] == "SwitchStmt":
                value, groups, heads, other = self.choices(s)
                out, at = new(), [new() for _ in groups]
                parts[-1] += [f"{step} = match {value} {{", *(f"{heads[i]} => {at[i]}," for i in range(len(groups)) if i != other and heads[i]), f"_ => {at[other] if other is not None else out},", "};", f"continue {run};"]
                self.exits.append({"name": run, "loop": False, "left": False, "out": jump(out)})
                for n, (_, body) in zip(at, groups):
                    begin(n)
                    for y in body:
                        write(y)
                self.exits.pop()
                begin(out)
            else:
                raise Unsupported("a label inside " + s["kind"])
        for s in items:
            write(s)
        self.goto = outer
        parts[-1].append(f"break {run};")
        text = "\n".join([f"let mut {step} = 0;", f"{run}: loop {{", f"match {step} {{", *(f"{i if i < len(parts) - 1 else '_'} => {{\n" + "\n".join(p) + "\n}" for i, p in enumerate(parts)), "}", "}"])
        return [re.sub("\0\\d+\0", lambda m: names[m[0]], text)]

    def switch(self, x: dict) -> list[str]:
        value, groups, heads, other = self.choices(x)
        name = f"'choice_{self.fresh('n').split('_')[1]}"
        spot = {"name": name, "loop": False, "left": False}
        self.exits.append(spot)
        ends = [self.ends(inside) for _, inside in groups]
        simple = all(ends[:-1])
        texts = []
        for tests, inside in groups:
            cut = inside[:-1] if simple and inside and inside[-1].get("kind") == "BreakStmt" else inside
            if simple and len(cut) == 1 and cut[0].get("kind") == "CompoundStmt" and _kids(cut[0]) and _kids(cut[0])[-1].get("kind") == "BreakStmt":
                cut = [{**cut[0], "inner": _kids(cut[0])[:-1]}]
            texts.append(self.statements(cut))
        self.exits.pop()
        out = []
        if simple:
            out = [f"match {value} {{"]
            order = [i for i in range(len(groups)) if i != other] + ([other] if other is not None else [])
            for i in order:
                out += [f"{'_' if i == other else heads[i]} => {{", *texts[i], "}"]
            out += ([] if other is not None else ["_ => {}"]) + ["}"]
            return [f"{name}: {{", *out, "}"] if spot["left"] else out
        spots = [f"{name}_{i + 1}" for i in range(len(groups))]
        out = [f"{name}: {{"] + [f"{s}: {{" for s in reversed(spots)] + [f"match {value} {{"]
        out += [f"{heads[i]} => break {spots[i]}," for i in range(len(groups)) if i != other and heads[i]]
        out += [f"_ => break {spots[other] if other is not None else name},", "}"]
        for text in texts:
            out += ["}", *text]
        return out + ["}"]

    def choices(self, x: dict) -> tuple[str, list, list[str], int | None]:
        """A switch: its value, the statements behind each group of cases, the cases as Rust patterns, and which group is the default."""
        cond, body = _kids(x)[-2:]
        groups, items = [], _kids(body) if body["kind"] == "CompoundStmt" else [body]
        for s in items:
            tests, y, labels = [], s, []
            while y.get("kind") in ("CaseStmt", "DefaultStmt", "LabelStmt"):
                inner = _kids(y)
                if y["kind"] == "LabelStmt":
                    labels.append(y)
                    y = inner[-1]
                    continue
                if y["kind"] == "DefaultStmt":
                    tests.append(None)
                else:
                    tests.append(tuple(inner[:2]) if y.get("isGNURange") else (inner[0],))
                y = inner[-1]
            for z in reversed(labels):  # a label in front of a case belongs to what comes after it
                y = {**z, "inner": [y]}
            if tests:
                groups.append((tests, []))
            elif not groups:
                if s["kind"] == "DeclStmt":
                    self.tops += [f"let mut {self.name_local(d)}: {self.rust(self.locals[d['id']][1])} = {self.nothing(self.locals[d['id']][1]).text};" for d in _kids(s) if d["kind"] == "VarDecl"]
                continue
            if y.get("kind"):
                groups[-1][1].append(y)
        for _, inside in groups:
            for s in inside:
                if s.get("kind") == "DeclStmt":
                    for d in _kids(s):
                        self.early.add(d["id"])
        value = self.value(cond)
        was = getattr(value, "was", None)
        def fixed(y: dict) -> E:  # also where the parts have no number in Rust, such as two enums that are added
            e = self.value(y)
            v = self.worked_out(y) if e.val is None else None
            return e if v is None else self.number(_cut(v, self.under(e.t)), e.t)
        rows = [[None if c is None else [fixed(y) for y in c] for c in tests] for tests, _ in groups]
        flat = [e for row in rows for c in row if c for e in c]
        if was is not None and self.under(was.t)[0] == "int" and all(e.val is not None and _limits(self.under(was.t))[0] <= e.val <= _limits(self.under(was.t))[1] for e in flat):
            value = was
        kind = self.rust(self.under(value.t))

        def test(e: E) -> str:
            if e.name and self.rust(self.under(e.name[1])) == kind:
                return e.name[0]
            return str(e.val) + (f" /* {e.name[0]} */" if e.name else "")
        for e in flat:
            if e.val is None:
                raise Unsupported("a case that is not a number")
        heads = [" | ".join(test(c[0]) if len(c) == 1 else f"{c[0].val}..={c[1].val}" for c in row if c) for row in rows]
        other = next((i for i, row in enumerate(rows) if None in row), None)
        return value.text, groups, heads, other

    def ends(self, inside: list[dict]) -> bool:
        """Does nothing go on after these statements?"""
        if not inside:
            return False
        x = inside[-1]
        k = x.get("kind")
        if k == "CompoundStmt":
            return self.ends(_kids(x))
        if k == "IfStmt":
            kids = _kids(x)
            return len(kids) > 2 and self.ends([kids[1]]) and self.ends([kids[2]])
        return k in ("BreakStmt", "ReturnStmt", "ContinueStmt", "GotoStmt")

    def name_local(self, d: dict) -> str:
        if d["id"] not in self.locals:
            t, name = self.type(d), ident(d["name"])
            if name in self.taken_names or name in self.names:
                n = 2
                while f"{d['name']}_{n}" in self.taken_names:
                    n += 1
                name = f"{d['name']}_{n}"
            self.taken_names.add(name)
            self.locals[d["id"]] = (name, t)
        return self.locals[d["id"]][0]

    def declare(self, d: dict) -> list[str]:
        if d["kind"] != "VarDecl":
            if d["kind"] in ("RecordDecl", "EnumDecl", "TypedefDecl", "StaticAssertDecl", "EmptyDecl", "FunctionDecl"):
                return []
            raise Unsupported("a declaration of the kind " + d["kind"])
        init = _kids(d)[-1] if d.get("init") and _kids(d) else None
        if d.get("storageClass") == "static":
            if (self.now, d["name"]) not in self.statics:
                if init is None:
                    raise Unsupported("the static variable " + d["name"])
                self.fixed_values[d["id"]] = (self.type(d), init)
            return []
        if d.get("storageClass") == "extern":
            return []
        m = re.fullmatch(r"([^()\[\]]+)\[([A-Za-z_]\w*)\]", d["type"]["qualType"])
        if m and init is None and (n := self.known(m[2])):  # its length is a variable that always has the same value
            d, m = {**d, "type": {"qualType": f"{m[1]}[{n}]"}}, None
        if m:  # its length is a variable
            sizes = {x["id"]: x for x in self.nodes if x["kind"] in ("ParmVarDecl", "VarDecl") and x.get("name") == m[2] and x["id"] in self.locals}
            if len(sizes) != 1 or init is not None or d["id"] in self.early:
                raise Unsupported("a list of any length")
            size, t = self.locals[next(iter(sizes))], ("ptr", self.types.resolve(m[1]), 0)
            self.taken_names.add(d["name"])
            name, room = self.fresh(d["name"]), self.fresh("room")
            self.locals[d["id"]] = (name, t)
            self.rooms.add(name)
            return [f"let mut {room}: Vec<u128> = vec![0; {self.index(E(size[0], size[1]))} * core::mem::size_of::<{self.rust(t[1])}>() / 16 + 1];", f"let {name}: {self.rust(t)} = {room}.as_mut_ptr() as {self.rust(t)};"]
        t = self.type(d)
        flat = self.types._flat(t)[0]
        if flat[0] in ("void", "opaque"):
            raise Unsupported("a variable of an unknown type")
        value = None
        if init is not None and init["kind"] != "InitListExpr":
            value = self.to(self.value(init), t) if t[0] != "arr" else None  # before the name exists: it may mean another variable
            if value is None:
                raise Unsupported("a list with a special first value")
        elif init is not None and t[0] not in ("arr", "rec"):
            value = self.to(self.value(init), t)
        early = d["id"] in self.early
        name = self.name_local(d)
        if early:
            self.tops.append(f"let mut {name}: {self.rust(t)} = {self.nothing(t).text};")
            out = [f"{name} = {value.text};"] if value else []
            if init is not None and not value:
                out = [f"{name} = core::mem::zeroed();"]
        else:
            out = [f"let mut {name}: {self.rust(t)} = {(value or self.nothing(t)).text};"]
        if init is not None and not value:
            out += self.fill(P(name, t), init)
        return out

    def body(self, name: str, node: dict) -> str:
        """The Rust between the braces of this function."""
        with self.inner_types(node) as inner:
            return "\n".join([*inner, self._body(name, node)])

    def packed_bits(self, all_: list) -> tuple[list[str], list[str]]:
        """The fields of a struct without room between them, and functions for its bit fields. Bit fields must fill whole numbers of one type: only then
        do all C compilers put them in the same place."""
        fields, ways, row, at, kind = [], [], None, 0, None
        for n, t, bits in [*all_, (None, None, None)]:
            if row is not None and (not bits or t != kind) and at != 8 * kind[1]:
                raise Unsupported("a special struct inside a function")
            if not n:
                break
            if not bits:
                fields.append(f"{ident(n)}: {self.rust(self.usable(t))}")
                row = None
                continue
            if t[0] != "int":
                raise Unsupported("a special struct inside a function")
            if row is None or t != kind or at == 8 * t[1]:
                row, at, kind, unit = f"bits_{len(fields)}", 0, t, f"u{8 * t[1]}"
                fields.append(f"{row}: {unit}")
            if at + bits > 8 * t[1]:
                raise Unsupported("a special struct inside a function")
            gives, mask = "i32" if bits < 32 else self.rust(t), (1 << bits) - 1
            get = f"((self.{row} as i64) << {64 - at - bits} >> {64 - bits}) as {gives}" if t[2] else f"(self.{row} >> {at} & {mask}) as {gives}"
            ways += [f"fn {ident(n)}(&self) -> {gives} {{ {get} }}", f"fn set_{n}(&mut self, v: {gives}) {{ self.{row} = self.{row} & !({mask} << {at}) | (v as {unit} & {mask}) << {at}; }}"]
            at += bits
        return fields, ways

    @contextlib.contextmanager
    def inner_types(self, node: dict):
        """Structs that are declared inside the function are declared inside it in Rust too."""
        src, types, lines, named = self.src, self.types, [], [x for s in _walk(node["inner"]) if s["kind"] == "DeclStmt" for x in _kids(s) if x["kind"] in ("RecordDecl", "TypedefDecl")]
        owner = {}  # `struct { s16 speed; } *cmd = ...`: a struct without a name gets that of its variable
        for s in _walk(node["inner"]):
            kids = _kids(s) if s["kind"] == "DeclStmt" else []
            for x, d in zip(kids, kids[1:]):
                if x["kind"] == "RecordDecl" and not x.get("name") and d["kind"] == "VarDecl":
                    owner[id(x)] = d["name"][:1].upper() + d["name"][1:]
        kept, order = [(d, dict(d)) for d in (src.records, src.typedefs, src.tags, src.enums, types.c, self.plan["sizes"])], list(types.order)
        try:
            for x in _walk(node["inner"]):
                if x["kind"] == "EnumDecl" and x.get("name") and "enum " + x["name"] not in types.c:
                    src.enums["enum " + x["name"]] = x
            for x in named:
                src._top(x)
            for x in named:
                key = x["name"] if x["kind"] == "TypedefDecl" else f"{x.get('tagUsed', 'struct')} {x.get('name')}"
                if x["kind"] == "RecordDecl" and not x.get("name"):
                    if id(x) not in owner:
                        continue  # its typedef comes next
                    key = "struct " + owner[id(x)]
                    while key in src.records or key in types.c:
                        key += "_"
                    src.records[key] = x
                types.c.pop(key, None)  # a type of the whole program with the same name is another one
                t = types.resolve(key)
                if t != ("rec", key):
                    continue
                body = x if x["kind"] == "RecordDecl" else {}
                packed = types.c[key][0] == "bytes" and body.get("tagUsed") == "struct" and any(k["kind"] == "PackedAttr" for k in body.get("inner", []))
                if packed:  # the arguments of a script command: no room between the fields, and Rust can do that too
                    types.c[key] = types._fields(key, body | {"inner": [k for k in body["inner"] if k["kind"] != "PackedAttr"]})
                if types.c[key][0] == "bytes" or not packed and any(bits for _, _, bits in types.c[key]):
                    raise Unsupported("a special struct inside a function")
                fields, ways = self.packed_bits(types.c[key])
                self.plan["sizes"][key] = 0  # known from here on. The size itself is asked from Rust.
                lines += ["#[repr(C, packed)]" if packed else "#[repr(C)]", "#[derive(Clone, Copy)]", f"struct {types.name(key)} {{ {', '.join(fields)} }}", *([f"impl {types.name(key)} {{", *("    " + w for w in ways), "}"] if ways else [])]
            yield [_indent(lines)] if lines else []
        finally:
            for d, was in kept:
                d.clear()
                d.update(was)
            types.order[:] = order

    def _body(self, name: str, node: dict, steps: bool = False) -> str:
        self.now, self.locals, self.taken_names, self.tops, self.early, self.exits, self.goto, self.made = name, {}, set(), [], set(), [], {}, 0
        self.fixed_values, self.kept, self.loose, self.rooms, self.lower = {}, {}, set(), set(), set()
        params, self.back, _ = signature(self.types, node)
        self.nodes = nodes = list(_walk(node["inner"]))
        self.near = {c["id"]: v for x in nodes if x["kind"] == "EnumDecl" for c, v in _values(x)}
        changed = set()
        for x in nodes:
            if x["kind"] in ("CompoundAssignOperator",) or x["kind"] == "BinaryOperator" and x["opcode"] == "=" or x["kind"] == "UnaryOperator" and x["opcode"] in ("++", "--", "&"):
                y = _kids(x)[0]
                while y["kind"] in ("ParenExpr", "MemberExpr", "ArraySubscriptExpr", "ImplicitCastExpr"):
                    if y["kind"] == "MemberExpr" and y.get("isArrow"):
                        break
                    y = _kids(y)[0]
                changed.add((y.get("referencedDecl") or {}).get("id"))
        head = []
        for p, (pname, t, _) in zip([x for x in node["inner"] if x["kind"] == "ParmVarDecl"], params):
            self.locals[p["id"]] = (ident(pname), t)
            self.taken_names.add(ident(pname))
            if p["id"] in changed or t[0] == "rec":
                head.append(f"let mut {ident(pname)} = {ident(pname)};")
        items = _kids(next(x for x in node["inner"] if x["kind"] == "CompoundStmt"))
        if steps:
            lines = self.steps(items) + ([self.nothing(self.back).text] if self.back[0] != "void" else [])
        else:
            try:
                lines = self.statements(items)
            except Jump:
                return self._body(name, node, True)
        if steps:
            pass
        elif self.back[0] != "void" and lines:
            if m := re.fullmatch(r"return (.*);", lines[-1], re.S):
                lines[-1] = m[1]
            elif not re.match(r"(if|match|loop|while|'|\{|\})", lines[-1]) or not self.ends(_kids(node["inner"][-1])):
                lines.append(self.nothing(self.back).text)  # C lets a function end without a value
        elif self.back[0] == "void" and lines and lines[-1] == "return;":
            lines.pop()
        if self.loose:
            raise Unsupported("an address of the console that is used as a number")
        return _indent([*head, *self.tops, *lines])


def _indent(lines: list[str]) -> str:
    out, depth = [], 1
    for line in "\n".join(lines).split("\n"):
        line = line.strip()
        if not line:
            continue
        bare = re.sub(r'c?"(?:\\.|[^"\\])*"|/\*.*?\*/', "", line)
        lead = len(re.match(r"[})\s]*", bare)[0].replace(" ", ""))
        out.append("    " * max(1, depth - (1 if lead else 0)) + line)
        depth += bare.count("{") - bare.count("}")
    return "\n".join(out)


def drafts(plan: dict) -> tuple[dict[str, str], dict[str, str]]:
    """({function: its Rust}, {function: why there is none})."""
    types, src, items = plan["types"], plan["src"], shared_items(plan)
    given = set(re.findall(r"^pub const (?:r#)?(\w+):", "\n".join(items["c_types.rs"].values()), re.M))
    names = given | {n for n, _, _ in plan["constants"] if n.isidentifier()}
    places = {n: m[1] for n, x in items["c_globals.rs"].items() if (m := re.search(r": Global<(.*)> =", x))}
    plan = {**plan, "sizes": plan["shape"][0], "own_functions": {n for _, n, _ in plan["auto"]} | set(plan["heads"])}
    maker = Draft(plan, types, src, names, places)
    _enums(maker)
    kinds = {f"{s}{8 * n}": ("int", n, int(s == "i")) for s in "iu" for n in (1, 2, 4, 8)}
    maker.names_types = {n: kinds.get(t, INT) for n, t, _ in plan["constants"] if n not in given}
    out, why = {}, {}
    for name in [*(n for _, n, _ in plan["auto"]), *plan["heads"]]:
        try:
            out[name] = maker.body(name, src.bodies[name])
        except Unsupported as e:
            why[name] = str(e)
        except (KeyError, IndexError, ValueError, StopIteration, TypeError, AttributeError) as e:
            why[name] = f"{type(e).__name__}: {e}"
            if os.environ.get("ROM2RUST_DRAFTS"):
                traceback.print_exc()
    return out, why


def _values(node: dict) -> list[tuple[dict, int]]:
    """The names in an enum with their values."""
    out, value = [], -1
    for c in node.get("inner", []):
        if c["kind"] == "EnumConstantDecl":
            given = next((x["value"] for x in _walk(c.get("inner", [])) if x["kind"] == "ConstantExpr" and "value" in x), None)
            value = int(given) if given is not None else value + 1
            out.append((c, value))
    return out


def _enums(maker: Draft) -> None:
    src, types = maker.src, maker.types
    maker.enums, maker.names_types, maker.statics = {}, {}, {(f, v): g for g, (f, v, _) in src.kept.items()}
    for node in src.tags.values():
        if node["kind"] != "EnumDecl":
            continue
        key = "enum " + node["name"] if node.get("name") else next((k for k in types.order if k in src.typedefs and src.typedefs[k][1] == node["id"]), None)
        key = key if key in types.order else next((k for k in types.order if k in src.typedefs and src.typedefs[k][1] == node["id"]), None)
        for c, value in _values(node):
            maker.enums[c["name"]] = (value, ("enum", key) if key else None)


def reach(types: Types, src, name: str) -> None:
    """Makes known every type that this function works with, so that the Rust project gets them all."""
    for x in _walk(src.bodies[name]["inner"]):
        for t in (x.get("type"), x.get("argType"), x.get("computeLHSType")):
            if not t:
                continue
            for text in dict.fromkeys((t["qualType"], t.get("desugaredQualType", t["qualType"]))):
                try:
                    mark = len(types.order)
                    types.desc(types._flat(types.resolve(text))[0])
                    break
                except Unsupported:
                    for k in types.order[mark:]:
                        types.c.pop(k, None)
                    del types.order[mark:]
