"""Write the comparison test for a C card: the pipeline makes the types, the function stubs and the inputs; the model writes only Rust bodies."""
from __future__ import annotations

import contextlib
import copy
import hashlib
import json
import math
import os
import re
import subprocess
import struct
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import leash, real as real_game
from pipeline.sources import private_names, users

BASE = Path(__file__).resolve().parents[1] / "compare_engine"
CASES = 3000
# The original is built with GCC's rules for structs and bit fields, like the old consoles, Linux and Android. Windows' own rules pack them differently.
TARGET = ["--target=x86_64-pc-windows-gnu", "-mno-ms-bitfields", "-fms-extensions", "-fms-compatibility", "-fms-compatibility-version=19.40", "-D_M_X64=100", "-D_M_AMD64=100", "-D_WIN64", "-fno-auto-import",
          "-Wno-error=incompatible-function-pointer-types", "-Wno-error=int-conversion", "-Wno-error=implicit-function-declaration", "-Wno-error=implicit-int"]  # GCC only warns about these
STEPS = re.compile(r"\(\*const\s*\[\d*\]\)\(")  # the type of a constant list of functions
KIT = 34  # raise this when a comparison made before must be made again
ASK = 39  # raise this when the stubs tell more than before: what the local models could not do gets another turn
# Memory that a console has at fixed addresses. The marker file in the source tells which console it is.
CONSOLES = {"include/gba/io_reg.h": {"IO_REGS": (0x4000000, 0x400, "REG_..."), "PALETTE_RAM": (0x5000000, 0x400, "PLTT"), "VIDEO_RAM": (0x6000000, 0x18000, "VRAM"),
                                     "SPRITE_RAM": (0x7000000, 0x400, "OAM"), "SAVE_RAM": (0xE000000, 0x10000, "the save chip"), "CART_PORT": (0x80000C0, 0x10, "GPIO_PORT"),
                                     "DEBUG_PORT": (0x4FFF600, 0x200, "REG_DEBUG_...")}}  # what the emulator mGBA adds for messages
DEVICES = {"CART_PORT"}  # a chip behind a port answers something else at every read, so plain memory is no test
DEVICE_CASES = 400  # every access stops the program for a moment
ENOUGH = 60  # inputs the original must accept before a comparison means anything
INTS = {"char": (1, 1), "signed char": (1, 1), "unsigned char": (1, 0), "short": (2, 1), "unsigned short": (2, 0), "int": (4, 1), "unsigned int": (4, 0),
        "long": (4, 1), "unsigned long": (4, 0), "long long": (8, 1), "unsigned long long": (8, 0), "wchar_t": (2, 0),
        "__int64": (8, 1), "unsigned __int64": (8, 0)}
RUST_WORDS = set("as async await box break const continue crate dyn else enum extern false final fn for if impl in let loop match mod move mut priv pub ref return static struct trait true type unsafe use virtual where while yield try macro abstract become do override typeof unsized union gen".split())


class Unsupported(Exception):
    pass


def ident(name: str) -> str:
    return "r#" + name if name in RUST_WORDS else name + "_" if name in ("self", "Self", "super", "crate") else name  # Rust never allows these four, even with r#


def _walk(node):
    """Every node, in the order clang printed them. Clang names a file or line only when it changes, so the order matters."""
    where, told, stack = ["", 0], [None, 0], [node]  # told: the place a `# line` note gives, for a file that was prepared first
    while stack:
        x = stack.pop()
        if isinstance(x, list):
            stack.extend(reversed(x))
        elif isinstance(x, dict):
            if "offset" in x and "tokLen" in x:
                where[0], where[1] = x.get("file", where[0]), x.get("line", where[1])
                told[0], told[1] = x.get("presumedFile", told[0]), x.get("presumedLine", told[1])
                x["_at"] = (told[0], told[1]) if told[0] else (where[0], where[1])
            else:
                if "kind" in x:
                    yield x
                stack.extend(reversed([v for v in x.values() if isinstance(v, (dict, list))]))


def _at(node: dict, end: bool = False) -> tuple[str, int]:
    loc = (node.get("range", {}).get("end", {}) if end else node.get("loc", {}))
    loc = loc.get("expansionLoc", loc)
    return loc.get("_at", ("", 0))


class Source:
    """What clang knows about one C file."""

    def __init__(self, ast: dict, main: Path, root: Path):
        self.private = set()  # variables that only this file can see
        self.fixed = next((v for k, v in CONSOLES.items() if (Path(root) / k).is_file()), {})
        self.root = str(root).lower().replace("\\", "/")
        self.lines, self.shapes = [1, 1 << 30], {}  # the lines of this card; argument types of calls to functions that take any number of them
        self.numbered: set[str] | None = None
        self.kept: dict[str, tuple[str, str, str]] = {}  # static variables inside functions
        self.unmade: dict[str, dict] = {}  # those in code that is switched off (`if (0)`): the C compiler leaves them out. Where their values stand
        self.tables: set[str] = set()  # constant tables that the code uses
        self.passed: set[str] = set()  # those whose address it passes on
        self.records, self.enums, self.typedefs, self.bodies, self.globals, self.protos = {}, {}, {}, {}, {}, {}
        self.tags, self.named = {}, {}  # all declarations of a global, by name
        self.unnamed: dict[tuple, dict] = {}  # structs and enums without a name, by where they are written
        some = [n for n in _walk(ast) if n["kind"] in ("RecordDecl", "EnumDecl") and not n.get("name") or n["kind"] == "TypedefDecl" or n["kind"] == "VarDecl" and n.get("storageClass") == "extern" or n["kind"] == "FunctionDecl" and "name" in n]
        for n in [n for n in some if n["kind"] in ("RecordDecl", "EnumDecl")]:  # the walk also fills in every location
            loc = n.get("loc", {}).get("expansionLoc", n.get("loc", {}))
            self.unnamed[(*loc.get("_at", ("", 0)), loc.get("col"))] = n
        for n in ast["inner"]:
            self._top(n)
        inner, self.hidden = {}, {}  # what only one function knows: `typedef u16 (*Special)(void); extern const Special gSpecials[];`
        for n in some:
            if n["kind"] in ("FunctionDecl", "VarDecl"):  # a later walk through that function alone does not know the file any more
                n = {**n, "loc": copy.deepcopy(n.get("loc", {}))}
            if n["kind"] == "TypedefDecl" and n["name"] not in self.typedefs:
                inner.setdefault(n["name"], []).append(n)
            elif n["kind"] == "FunctionDecl":
                self.protos.setdefault(n["name"], n)
            elif n["kind"] == "VarDecl" and n["id"] not in self.globals:
                if n["name"] not in self.named:
                    self.hidden[n["name"]] = n["type"]["qualType"]
                self._top(n)
        self.near = {k: v[0]["type"]["qualType"] for k, v in inner.items() if len({n["type"]["qualType"] for n in v}) == 1 and not self._owned(v[0])}
        self.typedefs |= {k: (v, None) for k, v in self.near.items()}
        for name, n in [(k, v) for k, v in self.protos.items() if k not in self.bodies]:  # a second name for a function: it does nothing but call that one
            other = next((self.bodies.get(c.get("aliasee")) for c in n.get("inner", []) if c["kind"] == "AliasAttr"), None)
            if other:
                back, takes = other["type"]["qualType"].split("(")[0].strip(), [c for c in other["inner"] if c["kind"] == "ParmVarDecl"]
                callee = {"kind": "DeclRefExpr", "id": name + " callee", "type": other["type"], "referencedDecl": {"kind": "FunctionDecl", "name": other["name"], "type": other["type"]}}
                given = [{"kind": "ImplicitCastExpr", "castKind": "LValueToRValue", "type": c["type"], "inner": [{"kind": "DeclRefExpr", "id": f"{name} {c.get('name')}", "type": c["type"], "valueCategory": "lvalue",
                          "referencedDecl": {k: c[k] for k in ("id", "kind", "name", "type") if k in c}}]} for c in takes]
                call = {"kind": "CallExpr", "id": name + " call", "type": {"qualType": back}, "inner": [callee, *given]}
                if back != "void":
                    call = {"kind": "ReturnStmt", "id": name + " return", "inner": [call]}
                self.bodies[name] = self.protos[name] = {**other, "name": name, "inner": [*(c for c in other["inner"] if c["kind"] == "ParmVarDecl"), {"kind": "CompoundStmt", "inner": [call]}]}
        self.main = str(main).lower().replace("\\", "/")

    def _top(self, n: dict) -> None:
        k, name = n["kind"], n.get("name")
        if k == "RecordDecl":
            self.tags[n["id"]] = n
            if name and n.get("completeDefinition"):
                self.records["struct " + name if n.get("tagUsed") != "union" else "union " + name] = n
        elif k == "EnumDecl":
            self.tags[n["id"]] = n
            if name:
                self.enums["enum " + name] = n
        elif k == "TypedefDecl":
            self.typedefs[name] = (n["type"]["qualType"], self._owned(n))
        elif k == "VarDecl":
            self.globals[n["id"]] = n
            self.named.setdefault(name, []).append(n)
        elif k == "FunctionDecl":
            self.protos[name] = n
            if any(c.get("kind") == "CompoundStmt" for c in n.get("inner", [])):
                self.bodies[name] = n

    @staticmethod
    def _owned(n):
        for x in _walk(n.get("inner", [])):
            for key in ("ownedTagDecl", "decl"):
                if key in x and x[key].get("kind") in ("RecordDecl", "EnumDecl"):
                    return x[key]["id"]
        return None

    def nameless(self, text: str) -> dict | None:
        """The struct or enum that clang calls `struct (unnamed struct at FILE:LINE:COLUMN)`."""
        m = re.search(r"\((?:unnamed|anonymous) \w+ at (.*):(\d+):(\d+)\)", text)
        if not m:
            return None
        name, line, col = Path(m[1]).name.lower(), int(m[2]), int(m[3])
        return next((n for (f, l, c), n in self.unnamed.items() if (l, c) == (line, col) and Path(f).name.lower() == name), None)

    def inside(self, node: dict) -> bool:
        return _at(node)[0].lower().replace("\\", "/").startswith(self.root)

    def here(self, name: str) -> bool:
        """Whether this function belongs to the card."""
        where, line = _at(self.bodies[name]) if name in self.bodies else ("", 0)
        return where.lower().replace("\\", "/") == self.main and self.lines[0] <= line <= self.lines[1]

    def names(self, name: str, seen: set | None = None) -> list[str]:
        """Everything of the program that this one function mentions. A port that lacks one of them left something out.
        A private helper of the same file may be written into its caller, so what the helper uses counts and not its name."""
        out, seen = {}, seen or set()
        seen.add(name)
        for x in _walk(self.bodies[name]["inner"]):
            ref = x.get("referencedDecl") or {}
            if x["kind"] == "DeclRefExpr" and (ref.get("kind") == "VarDecl" and ref["id"] in self.globals and self.inside(self.globals[ref["id"]])
                                               or ref.get("kind") == "FunctionDecl" and not ref["name"].startswith("__builtin_") and self.inside(self.protos.get(ref["name"], ref))):
                if ref["name"] in self.bodies and self.bodies[ref["name"]].get("storageClass") == "static":
                    out.update(dict.fromkeys(self.names(ref["name"], seen) if ref["name"] not in seen else []))
                else:
                    out[ref["name"]] = 1
        return list(out)

    def uses(self, name: str, found: dict | None = None, listed: bool = False) -> dict:
        """The globals and other-file functions this function reaches. Raises Unsupported when random inputs cannot test it.
        With `listed` it never does: then it only lists what a hand-tested port needs."""
        found = found if found is not None else {"seen": {}, "globals": {}, "calls": {}, "named": {}, "elsewhere": {}, "told": {}, "own": set()}
        if name in found["seen"]:
            return found
        found["seen"][name] = 1
        mine = self.here(name)
        nodes, called_at = list(_walk(self.bodies[name]["inner"])), set()
        parent = {id(k): x for x in nodes for k in x.get("inner", []) if isinstance(k, dict)}
        for x in nodes:
            if x["kind"] == "CallExpr":
                y = x["inner"][0]
                while y["kind"] in ("ImplicitCastExpr", "ParenExpr") and y.get("inner"):
                    y = y["inner"][0]
                called_at.add(y["id"])
                f = self.protos.get((y.get("referencedDecl") or {}).get("name"))
                if f and f.get("variadic") and self.inside(f):
                    kinds = tuple(re.sub(r"\[\d*\]$", " *", a["type"]["qualType"]) for a in x["inner"][1:])
                    if mine:
                        self.shapes.setdefault(f["name"], {})[kinds] = 1
        # `Show(&small)`: somebody gets its address, so it must be a real variable, as a table is.
        shown = {y["referencedDecl"]["id"] for x in nodes if x["kind"] == "UnaryOperator" and x["opcode"] == "&" for y in x["inner"] if y["kind"] == "DeclRefExpr"}
        off = {y["id"] for x in nodes if x["kind"] == "IfStmt" and (part := _switched_off(x)) for y in _walk([part]) if y["kind"] == "VarDecl"}
        for x in nodes:
            if listed and x["kind"] in ("GCCAsmStmt", "MSAsmStmt"):
                continue
            if x["kind"] == "VarDecl" and x.get("storageClass") == "static" and (not self._constant(x) or mine and ("[" in x["type"]["qualType"] or x["id"] in shown)):  # compared like a global, under a name of its own
                fixed = self._constant(x)
                same = [o for o in nodes if o["kind"] == "VarDecl" and o.get("storageClass") == "static" and o["name"] == x["name"]]
                if len(same) > 1 or "unnamed" in x["type"]["qualType"]:
                    if listed or fixed:
                        continue
                    raise Unsupported(f"{name} has more than one static variable {x['name']}" if len(same) > 1 else f"the static variable {x['name']} has a type without a name")
                alias = f"{name}__{x['name']}"
                self.kept[alias] = (name, x["name"], x["type"]["qualType"])
                if fixed:
                    self.tables.add(alias)
                if x["id"] in off and x.get("init"):
                    self.unmade[alias] = next(y["range"] for y in reversed(x["inner"]) if y["kind"].endswith(("Expr", "Literal")))
                found["globals"][alias] = ({**x, "name": alias}, True)
                if mine:
                    found["own"].add(alias)
                continue
            if x["kind"] in ("GCCAsmStmt", "MSAsmStmt"):
                raise Unsupported(f"{name} contains assembly")
            if x["kind"] == "IntegerLiteral" and self.fixed and (n := int(x["value"])) >= 0x1000000:
                for place, (at, size, _) in self.fixed.items():
                    if at <= n < at + size:
                        found["globals"][place] = ({"name": place, "type": {"qualType": f"unsigned short [{size // 2}]"}}, True)
                        if mine:
                            found["own"].add(place)
            ref = x.get("referencedDecl") or {}
            if x["kind"] != "DeclRefExpr":
                continue
            if ref.get("kind") == "VarDecl" and ref["id"] in self.globals:
                g = self.globals[ref["id"]]
                same = self.named[g["name"]]
                defined = any(o.get("init") or o.get("storageClass") != "extern" for o in same)
                if any(o.get("storageClass") == "static" for o in same):
                    self.private.add(g["name"])
                if self._constant(g) and defined:
                    self._steps(same, found, listed)
                if not self._constant(g) or not defined:
                    best = max(same, key=lambda o: (bool(re.search(r"\[\d+\]", o["type"]["qualType"])), bool(o.get("init"))))
                    found["globals"][g["name"]] = (best, defined)
                    if mine:
                        found["own"].add(g["name"])
                elif (passed := self._address(x, parent)) or mine and re.search(r"\[|\*|\b(struct|union) ", g["type"].get("desugaredQualType", g["type"]["qualType"])):
                    # A table that is passed on must be the same one on both sides. One that is only read may hold addresses, or be too long to copy.
                    self.tables.add(g["name"])
                    if passed:
                        self.passed.add(g["name"])
                    if "[" not in g["type"]["qualType"]:  # `struct Weather *const gWeatherPtr = &gWeather;`: the variable behind it counts too
                        for w in _walk([k for o in same if o.get("init") for k in o.get("inner", [])[-1:]]):
                            to = self.globals.get((w.get("referencedDecl") or {}).get("id")) if w["kind"] == "DeclRefExpr" else None
                            if to and not self._constant(to):
                                all_ = self.named[to["name"]]
                                if any(o.get("storageClass") == "static" for o in all_):
                                    self.private.add(to["name"])
                                found["globals"][to["name"]] = (max(all_, key=lambda o: (bool(re.search(r"\[\d+\]", o["type"]["qualType"])), bool(o.get("init")))), any(o.get("init") or o.get("storageClass") != "extern" for o in all_))
                                if mine:
                                    found["own"].add(to["name"])
                    found["globals"][g["name"]] = (max(same, key=lambda o: bool(o.get("init"))), defined)
                    if mine:
                        found["own"].add(g["name"])
            elif ref.get("kind") == "FunctionDecl" and not ref["name"].startswith(("__builtin_", "__va_start")):
                called = ref["name"]
                ours = called in self.bodies and self.inside(self.bodies[called]) or called in self.protos and self.inside(self.protos[called])
                if ours and x["id"] not in called_at:
                    found["told"][called] = 1
                    if called in self.bodies:
                        found["named"][called] = 1
                if ours and called in self.bodies and not self.here(called) and mine:
                    found["elsewhere"][called] = 1
                if called in self.bodies:
                    self.uses(called, found, listed)
                elif ours:
                    found["calls"][called] = self.protos[called]
                    if mine:
                        found["own"].add(called)
        return found

    def _steps(self, same: list[dict], found: dict, listed: bool) -> None:
        """The functions in a short table of functions, `sSteps[task->state](task)`: what they need must be there too, or no input gets past them."""
        kids = [k for o in same if o.get("init") for k in o.get("inner", [])[-1:]]
        steps = {x["referencedDecl"]["name"]: 1 for x in _walk(kids) if x["kind"] == "DeclRefExpr" and x["referencedDecl"]["kind"] == "FunctionDecl"} if kids and kids[0]["kind"] == "InitListExpr" else {}
        if len(steps) > 40:
            return
        for f in steps:
            if f in self.bodies and f not in found["seen"]:
                more = {k: set(v) if isinstance(v, set) else dict(v) for k, v in found.items()}
                try:
                    self.uses(f, more, listed)
                except Unsupported:  # inputs that lead there do not count, as before
                    continue
                for k, v in more.items():
                    if k != "own" and k != "elsewhere":
                        found[k].update(v)

    @staticmethod
    def _address(x: dict, parent: dict) -> bool:
        """Whether the code uses the place of this table, and does not only read values from it."""
        while up := parent.get(id(x)):
            if up["kind"] == "ImplicitCastExpr" and up.get("castKind") == "LValueToRValue" or up["kind"] == "UnaryExprOrTypeTraitExpr":
                return False
            if up["kind"] not in ("ImplicitCastExpr", "ParenExpr", "MemberExpr") and not (up["kind"] == "ArraySubscriptExpr" and up["inner"][0] is x):
                return True
            x = up
        return True

    def _by_number(self) -> set[str]:
        """The tables that are read somewhere with a plain number, `sChecks[2]()`: the C compiler calls that function without looking, so the table must hold the real ones."""
        if self.numbered is None:
            self.numbered = set()
            for f in self.bodies.values():
                for x in _walk(f["inner"]):
                    if x["kind"] != "ArraySubscriptExpr":
                        continue
                    table, at = x["inner"]
                    while table["kind"] in ("ImplicitCastExpr", "ParenExpr"):
                        table = table["inner"][0]
                    while at["kind"] in ("ImplicitCastExpr", "ParenExpr"):
                        at = at["inner"][0]
                    if table["kind"] == "DeclRefExpr" and (at["kind"] in ("IntegerLiteral", "ConstantExpr") or (at.get("referencedDecl") or {}).get("kind") == "EnumConstantDecl"):
                        self.numbered.add(table["referencedDecl"]["name"])
        return self.numbered

    def written(self, place: dict) -> str:
        """The C that stands there."""
        a, b = (x.get("expansionLoc", x) for x in (place["begin"], place["end"]))
        return self.text[a["offset"]:b["offset"] + b["tokLen"]].decode("utf-8", "replace")

    def _constant(self, v: dict) -> bool:
        t = v["type"]["qualType"]
        if re.search(r"\(\*const\s*\[1\]\)\(", t):  # a list with one function: the C compiler calls that one without looking
            return True
        if re.search(r"\(\*const\s*\[\d+\]\)\(", t) and v["name"] in self._by_number():
            return True
        t = re.sub(r"\[[^\]]*\]", "", t).strip()
        return t.endswith("const") if "*" in t else bool(re.search(r"\bconst\b", t))


def _switched_off(x: dict) -> dict | None:
    """The part of this `if` that never runs, because its condition is a plain number."""
    parts = [y for y in x.get("inner", []) if y.get("kind")]
    if not parts or x.get("hasInit") or x.get("hasVar"):
        return None
    y = parts[0]
    while y["kind"] in ("ImplicitCastExpr", "ParenExpr", "ConstantExpr") and y.get("inner"):
        y = y["inner"][-1]
    if y["kind"] != "IntegerLiteral":
        return None
    at = 2 if int(y["value"]) else 1
    return parts[at] if at < len(parts) else None


C_AT = """/// Item `i` of a list as C finds it: also past the end, where Rust would stop.
pub unsafe fn c_at<T, const N: usize>(list: *const [T; N], i: usize) -> *mut T { (list as *mut T).wrapping_add(i) }"""
BITS = """/// `n` bits that start at bit `at`.
pub fn bits_get(bytes: &[u8], at: usize, n: usize) -> u64 {
    let mut v = 0u128;
    for i in at / 8..=(at + n - 1) / 8 { v |= (bytes[i] as u128) << ((i - at / 8) * 8); }
    (v >> (at % 8)) as u64 & (!0u64 >> (64 - n))
}
pub fn bits_set(bytes: &mut [u8], at: usize, n: usize, v: u64) {
    for i in 0..n { let (byte, bit) = ((at + i) / 8, (at + i) % 8); bytes[byte] = bytes[byte] & !(1 << bit) | (((v >> i & 1) as u8) << bit); }
}
/// A bit field of a struct that is kept as raw bytes: its first bit, its width, and whether it can be negative.
#[derive(Clone, Copy)]
pub struct BitField(pub usize, pub usize, pub bool);
impl BitField {
    unsafe fn bytes<'a, T>(self, p: *const T) -> &'a mut [u8] { std::slice::from_raw_parts_mut((p as *mut u8).add(self.0 / 8), (self.0 % 8 + self.1 + 7) / 8) }
    pub unsafe fn get<T>(self, p: *const T) -> i32 { let v = bits_get(self.bytes(p), self.0 % 8, self.1); if self.2 { ((v << (64 - self.1)) as i64 >> (64 - self.1)) as i32 } else { v as i32 } }
    pub unsafe fn set<T>(self, p: *mut T, v: i32) { bits_set(self.bytes(p), self.0 % 8, self.1, v as u64); }
}"""


class Types:
    """Turns C types into the engine's descriptions and Rust types."""

    def __init__(self, src: Source):
        self.given: list[str] = []  # C names for types that have none
        self.plain: dict[str, str] = {}  # descriptions of types without a name
        self.fns: dict[str, int] = {}  # function pointer types, for which the engine has stand-ins
        self.src, self.c, self.order, self.busy, self.aligned = src, {}, [], set(), set()  # order: record or enum key, in the order made

    def named(self, text: str, place: str, key: str) -> str:
        """The type text, with a name in place of a struct that has none. `place` is C code for a value of the whole type."""
        node = self.src.nameless(text)
        if not node:
            return text
        for _ in range(text.count("*")):
            place = f"(*{place})"
        for _ in range(text.count("[")):
            place = f"({place})[0]"
        if key not in self.src.records and key not in self.src.enums:
            (self.src.enums if node["kind"] == "EnumDecl" else self.src.records)[key] = node
            self.given.append(f"typedef __typeof__((0, {place})) {key};")
        return re.sub(r"\b(struct|union|enum) \((?:unnamed|anonymous) .*?:\d+:\d+\)", key, text)

    def resolve(self, text: str, tag: str | None = None):
        """-> ('int', size, sign) | ('float', size) | ('bool',) | ('void',) | ('ptr', inner, const) | ('arr', inner, n) | ('rec', key) | ('enum', key)"""
        t = re.sub(r"\b(volatile|restrict|__restrict|__unaligned)\b", " ", text)
        t = re.sub(r"\s+", " ", t).strip()
        if m := re.fullmatch(r"[^()]*\(\*\s*(?:const)?\s*(?:\[(\d+)\])?\)\(.*\)", t):
            fn = ("fn", re.sub(r"\(\*[^)]*\)", "(*)", t, count=1))
            return ("arr", fn, int(m[1])) if m[1] else fn
        if m := re.fullmatch(r"([^()]*)\((\*[* const]*?) ?\*(?: ?const)?\)(\(.*\))", t):  # a pointer to a function pointer, or to a pointer to one
            return ("ptr", self.resolve(f"{m[1]}({m[2]}){m[3]}", tag), m[2].endswith("const"))
        if m := re.fullmatch(r"([^()]*)\((\*[* const]*?) ?((?:\[\d+\])+)\)(\(.*\))", t):  # a table of those
            return self._table(self.resolve(f"{m[1]}({m[2]}){m[4]}", tag), m[3])
        if m := re.fullmatch(r"([^()]*)\((\*[* const]*?) ?((?:\[\d+\])+)\)((?:\[\d*\])+)", t):  # a table of pointers to tables
            return self._table(self.resolve(f"{m[1]}({m[2]}){m[4]}", tag), m[3])
        if m := re.fullmatch(r"([^()]*)\((\*[* const]*?) ?\*(?: ?const)?\)((?:\[\d*\])+)", t):  # a pointer to a pointer to a table
            return ("ptr", self.resolve(f"{m[1]}({m[2]}){m[3]}", tag), m[2].endswith("const"))
        if m := re.fullmatch(r"([^()]*)\(\*(?: ?const)?\)((?:\[\d*\])+)", t):  # a pointer to a table
            return ("ptr", self.resolve(m[1].strip() + m[2].replace("[]", "").replace("[0]", ""), tag), "const" in m[1])
        if "(" in t and "(unnamed" not in t and "(anonymous" not in t:
            raise Unsupported("the type " + text)
        if m := re.fullmatch(r"(.*?)((?:\[\d+\])+)", t):
            return self._table(self.resolve(m[1], tag), m[2])
        t = re.sub(r"\*\s*const$", "*", t).strip()
        if t.endswith("*"):
            inner = t[:-1].strip()
            const = bool(re.match(r"const\b", inner)) and "*" not in inner or inner.endswith("const")
            return ("ptr", self.resolve(inner, tag), const)
        t = re.sub(r"\bconst\b", "", t).strip()
        t = re.sub(r"\s+", " ", t)
        if t == "void":
            return ("void",)
        if t in ("_Bool", "bool"):
            return ("bool",)
        if t in INTS:
            return ("int", *INTS[t])
        if t in ("float", "double"):
            return ("float", 4 if t == "float" else 8)
        if t in self.src.typedefs:
            under, owned = self.src.typedefs[t]
            node = self.src.tags.get(owned) if owned else None
            if node and node.get("completeDefinition", node["kind"] == "EnumDecl") and not node.get("name") and "*" not in under and "[" not in under:
                return self._tag(t, node)
            return self.resolve(under, owned)
        if t in self.src.records:
            return self._tag(t, self.src.records[t])
        if t in self.src.enums:
            return self._tag(t, self.src.enums[t])
        if t.startswith(("struct ", "union ")) and "(" not in t:
            return ("opaque", t)
        if t.startswith("enum (") and (node := self.src.nameless(t)):  # written inside a function: only a number there
            low = [int(x["value"]) for c in node.get("inner", []) for x in _walk(c.get("inner", [])) if x["kind"] == "ConstantExpr" and "value" in x]
            return ("int", 4, int(any(v < 0 for v in low)))
        raise Unsupported("the type " + text)

    @staticmethod
    def _table(inner, sizes: str):
        for n in reversed(re.findall(r"\d+", sizes)):
            inner = ("arr", inner, int(n))
        return inner

    def _tag(self, key: str, node: dict):
        if node["kind"] == "EnumDecl":
            if key not in self.c:
                self.c[key] = None
                self.order.append(key)
            return ("enum", key)
        if key in self.c or key in self.busy:
            return ("rec", key)
        self.busy.add(key)
        mark = len(self.order)
        try:
            if node.get("tagUsed") == "union":
                raise Unsupported("a union")
            self.c[key] = self._fields(key, node)
        except Unsupported:  # keep it as raw bytes with named positions
            for k in self.order[mark:]:
                del self.c[k]
            del self.order[mark:]
            self.c[key] = ("bytes", self._places(node))
        finally:
            self.busy.discard(key)
        self.order.append(key)
        return ("rec", key)

    def _places(self, node: dict, start: str = "") -> list:
        """The fields of a record that is kept as raw bytes, also those in records without a name: (how C reaches it, its type, width in bits, signed)."""
        out, inside = [], {}
        for f in node.get("inner", []):
            if f["kind"] in ("RecordDecl", "EnumDecl"):
                inside = f
                if f.get("name"):
                    self.src._top(f)
            elif f["kind"] == "FieldDecl" and not f.get("name"):
                out += self._places(inside, start) if inside.get("kind") == "RecordDecl" else []
            elif f["kind"] == "FieldDecl":
                text = f["type"]["qualType"]
                nameless, t = "unnamed" in text or "anonymous" in text, None
                if not nameless:
                    try:  # the port gets the types of the fields too
                        mark = len(self.order)
                        t = self.resolve(text)
                        self.desc(self._flat(t)[0])
                    except Unsupported:
                        for k in self.order[mark:]:
                            self.c.pop(k, None)
                        del self.order[mark:]
                bits = int(next(x["value"] for x in _walk(f["inner"]) if x["kind"] in ("ConstantExpr", "IntegerLiteral"))) if f.get("isBitfield") else 0
                out.append((start + f["name"], "" if nameless else text, bits, bool(t and t[0] == "int" and t[2])))
                if nameless and inside.get("kind") == "RecordDecl" and "(*" not in text:
                    out += self._places(inside, start + f["name"] + "[0]" * text.count("[") + ".")
        return out

    def _fields(self, key: str, node: dict) -> list:
        fields = []
        for f in node.get("inner", []):
            if f["kind"] == "RecordDecl" and f.get("name"):
                self.src._top(f)
                continue
            if f["kind"] == "EnumDecl":
                self.src._top(f)
                continue
            if f["kind"] == "AlignedAttr":  # it only says where the struct may stand, its fields are as always
                self.aligned.add(key)
                continue
            if f["kind"] != "FieldDecl" and not f["kind"].endswith("Comment"):
                raise Unsupported("a special struct")
            if f["kind"] != "FieldDecl":
                continue
            if any(a["kind"] in ("PackedAttr", "AlignedAttr") for a in f.get("inner", [])) or not f.get("name"):
                raise Unsupported("a special field")
            t = self.resolve(self.named(f["type"]["qualType"], f"(({key} *)0)->{f['name']}", re.sub(r"\W", "_", key.split(" ")[-1]) + "_" + f["name"]))
            if self._flat(t)[0][0] in ("void", "opaque"):
                raise Unsupported("an unfinished type")
            bits = None
            if f.get("isBitfield"):
                bits = int(next(x["value"] for x in _walk(f["inner"]) if x["kind"] in ("ConstantExpr", "IntegerLiteral")))
                if t[0] not in ("int", "enum", "bool"):
                    raise Unsupported("a special bit field")
            fields.append((f["name"], t, bits))
        if not fields:
            raise Unsupported("an empty struct")
        return fields

    # --- C side ---
    def tag(self, key: str) -> str:
        return "T_" + re.sub(r"\W", "_", key)

    def _kept(self, text: str) -> str:
        """The engine tells kinds of buffers apart by the address of their description. So each one exists once, and never on the stack."""
        return "&" + self.plain.setdefault(text, f"TP_{len(self.plain)}")

    def desc(self, t) -> str:
        if t[0] == "int":
            return self._kept(f"{{K_INT,{t[1]},{t[2]}}}")
        if t[0] == "float":
            return self._kept(f"{{K_FLOAT,{t[1]},1}}")
        if t[0] == "bool":
            return self._kept("{K_BOOL,1,0}")
        if t[0] == "fn":
            if t[1] not in self.fns:
                self.fns[t[1]] = len(self.fns)
            return self._kept(f"{{K_FN,8,0,0,0,0,0,KL_{self.fns[t[1]]}}}")
        if t[0] == "ptr":
            inner = "0" if t[1][0] in ("void", "opaque") else self.desc(self._flat(t[1])[0])
            return self._kept(f"{{K_PTR,8,{int(bool(t[2]))},{inner}}}")
        if t[0] in ("rec", "enum"):
            return "&" + self.tag(t[1])
        raise Unsupported("a " + t[0])

    @staticmethod
    def _flat(t):
        n = 1
        while t[0] == "arr":
            n, t = n * t[2], t[1]
        return t, n

    def fields(self, fields, ctype: str) -> tuple[str, str]:
        rows, setters = [], []
        for name, t, bits in fields:
            one, n = self._flat(t)
            if bits:
                fn = f"set_{re.sub(r'\W', '_', ctype)}_{name}"
                setters.append(f"static void {fn}(void *p, unsigned long long v) {{ (({ctype} *)p)->{name} = v; }}")
                rows.append(f'{{"{name}",0,{self.desc(one)},1,{bits},{fn}}}')
            else:
                rows.append(f'{{"{name}",offsetof({ctype},{name}),{self.desc(one)},{n}}}')
        return ", ".join(rows), "\n".join(setters)

    def _pointers(self, k: str) -> list[str]:
        """The fields of a struct of raw bytes that hold addresses. They are filled after the bytes: random bytes are no address."""
        rows = []
        for n, text, bits, _ in self.c[k][1]:
            if bits or not text or "." in n:
                continue
            try:
                one, count = self._flat(self.resolve(re.sub(r"\[\]", "[0]", text, count=1)))
            except Unsupported:
                continue
            if one[0] == "ptr":
                to = self._flat(one[1])[0]
                if to[0] in ("rec", "enum") and to[1] not in self.c:  # not a type that this card works with: any memory does
                    one = ("ptr", ("int", 1, 0), one[2])
            elif one[0] != "fn" and (one[0] != "rec" or one[1] not in self.c):
                continue
            rows.append(f'{{"{n}",offsetof({k},{n}),{self.desc(one)},{count}}}')
        return rows

    def c_tables(self) -> str:
        byte, out = self.desc(("int", 1, 0)), []
        for k in self.order:
            if self.c[k] is None:
                out.append(f"static const Ty {self.tag(k)} = {{K_INT, sizeof({k}), 1, 0, 0, 0, \"{k}\"}};")
            elif self.c[k][0] == "bytes":
                put = lambda n: f"put_{self.tag(k)}_" + re.sub(r"\W+", "_", n)
                out += [f"static void {put(n)}(void *p, unsigned long long v) {{ (({k} *)p)->{n} = v; }}" for n, _, bits, _ in self.c[k][1] if bits]
                inside = self._pointers(k)
                out += [f"static const Fld F{self.tag(k)}[] = {{" + ", ".join(f'{{"{n}",0,{byte},0,{bits},{put(n)}}}' if bits else f'{{"{n}",offsetof({k},{n}),{byte},0}}' for n, _, bits, _ in self.c[k][1]) + ("" if self.c[k][1] else "{0}") + f", {{\"bytes\",0,(const Ty[]){{{{K_INT,1,0}}}},sizeof({k})}}{''.join(', ' + x for x in inside)}}};",
                        f"static const Ty {self.tag(k)} = {{K_REC, sizeof({k}), 0, 0, F{self.tag(k)}, {len(self.c[k][1]) + (1 if self.c[k][1] else 2) + len(inside)}, \"{k}\"}};"]
            else:
                rows, setters = self.fields(self.c[k], k)
                out += [setters, f"static const Fld F{self.tag(k)}[] = {{{rows}}};",
                        f"static const Ty {self.tag(k)} = {{K_REC, sizeof({k}), 0, 0, F{self.tag(k)}, {len(self.c[k])}, \"{k}\"}};"]
        out = self.given + [f"static const Ty {self.tag(k)};" for k in self.order] + [f"static const Ty {name} = {text};" for text, name in self.plain.items()] + out
        out.append("const Ty *const rom2rust_types[] = {" + ", ".join("&" + self.tag(k) for k in self.order) + ("" if self.order else "0") + "};")
        out.append("const int rom2rust_aligns[] = {" + ", ".join(f"_Alignof({k})" for k in self.order) + ("" if self.order else "0") + "};")
        out.append(f"const int rom2rust_ntypes = {len(self.order)};")
        return "\n".join(x for x in out if x)

    # --- Rust side ---
    @staticmethod
    def name(key: str) -> str:
        return ident(key.split(" ")[-1])

    def rust(self, t, path: str = "") -> str:
        if t[0] == "int":
            return ("i" if t[2] else "u") + str(t[1] * 8)
        if t[0] == "float":
            return "f" + str(t[1] * 8)
        if t[0] == "bool":
            return "bool"
        if t[0] == "fn":
            return "usize"
        if t[0] in ("void", "opaque"):
            return "core::ffi::c_void"
        if t[0] == "ptr":
            return ("*const " if t[2] else "*mut ") + self.rust(t[1], path)
        if t[0] == "arr":
            return f"[{self.rust(t[1], path)}; {t[2]}]"
        return path + self.name(t[1])

    def size(self, t, sizes: dict[str, int]) -> int:
        return t[1] if t[0] in ("int", "float") else 1 if t[0] == "bool" else 8 if t[0] in ("ptr", "fn") else t[2] * self.size(t[1], sizes) if t[0] == "arr" else sizes[t[1]]

    def rust_items(self, sizes: dict[str, int], aligns: dict[str, int], offsets: dict[str, list[int]], bit_at: dict[str, list[int]]) -> dict[str, str]:
        out = {}
        for k in self.order:
            name = self.name(k)
            if self.c[k] is None:
                values = list(self._enum(k))  # an enum without negative values is unsigned, as GCC does it
                kind = ("i" if any(v < 0 for _, v in values) else "u") + str(sizes[k] * 8)
                consts = "".join(f"\npub const {ident(n)}: {name} = {v};" for n, v in values)
                out[name] = f"pub type {name} = {kind};{consts}"
                continue
            if self.c[k][0] == "bytes":
                rows, bitty = {}, any(bits for _, _, bits, _ in self.c[k][1])
                for (n, text, bits, sign), at, bit in zip(self.c[k][1], offsets[k], bit_at[k]):
                    about = f"    /// {text}\n" if text and not bits else ""
                    rows.setdefault(re.sub(r"\W+", "_", n), about + "    pub const NAME: " + (f"BitField = BitField({bit}, {bits}, {str(sign).lower()});" if bits else f"usize = {at};"))
                places = "\n".join(row.replace("NAME", ident(n), 1) for n, row in rows.items())
                if bitty:
                    out["bits"] = BITS
                out[name] = (f"/// Raw bytes: it holds a union or special layout. Reach a field with its position: (p as *mut u8).add({name}::FIELD) as *mut TYPE\n"
                             + (f"/// Reach a bit field with {name}::FIELD.get(p) and {name}::FIELD.set(p, value), where p points to the {name}.\n" if bitty else "") +
                             f"#[repr(C, align({aligns[k]}))]\n#[derive(Clone, Copy)]\npub struct {name}(pub [u8; {sizes[k]}]);\n#[allow(non_upper_case_globals)]\nimpl {name} {{\n{places}\n}}")
                continue
            body, access, end, run = [], [], 0, None  # end: the first byte after the last plain field; run: the bytes a row of bit fields shares
            for j, (fname, t, bits) in enumerate(self.c[k]):
                if not bits:
                    body.append(f"    pub {ident(fname)}: {self.rust(t)},")
                    end, run = offsets[k][j] + self.size(t, sizes), None
                    continue
                if not run:
                    stop = next((offsets[k][n] for n in range(j, len(self.c[k])) if not self.c[k][n][2]), sizes[k])
                    run = f"bits_{len(body)}"
                    body.append(f"    /// Holds the bit fields below. Use their functions.\n    pub {run}: [u8; {stop - end}],")
                size, at = self.size(t, sizes), bit_at[k][j] - end * 8
                sign = t[0] == "int" and t[2] or t[0] == "enum" and any(v < 0 for _, v in self._enum(t[1]))
                # C turns a bit field narrower than int into a signed int before any maths
                ret = "bool" if t[0] == "bool" else "i32" if bits < 32 else self.rust(t)
                raw = f"bits_get(&self.{run}, {at}, {bits})"
                raw = f"((({raw} << {64 - bits}) as i64) >> {64 - bits})" if sign else raw
                get = f"{raw} != 0" if ret == "bool" else f"{raw} as {ret}"
                access.append(f"    pub fn {ident(fname)}(&self) -> {ret} {{ {get} }}\n    pub fn set_{fname}(&mut self, v: {ret}) {{ bits_set(&mut self.{run}, {at}, {bits}, v as u64); }}")
            impl = f"\nimpl {name} {{\n" + "\n".join(access) + "\n}" if access else ""
            if access:
                out["bits"] = BITS
            out[name] = f"#[repr(C{f', align({aligns[k]})' if access or k in self.aligned else ''})]\n#[derive(Clone, Copy)]\npub struct {name} {{\n" + "\n".join(body) + "\n}" + impl
        return out

    def _enum(self, key: str):
        node = self.src.enums.get(key) or self.src.tags[self.src.typedefs[key][1]]
        value = -1
        for c in node.get("inner", []):
            if c["kind"] == "EnumConstantDecl":
                given = next((x["value"] for x in _walk(c.get("inner", [])) if x["kind"] == "ConstantExpr" and "value" in x), None)
                value = int(given) if given is not None else value + 1
                yield c["name"], value


def _gives(text: str) -> str:
    """What a function with this type gives back: `u32 (*(void))(int)` is a function that gives a pointer to a function, `u32 (*)(int)`."""
    if not re.match(r"[^()]*\(\*", text):
        return text[:text.index("(")].strip()
    at = text.index("(") + 1
    while text[at] in "* ":
        at += 1
    end, depth = at, 0
    while True:  # its own arguments
        depth += {"(": 1, ")": -1}.get(text[end], 0)
        end += 1
        if not depth:
            return (text[:at] + text[end:]).strip()


def _any_number(node: dict) -> bool:
    """Whether this is a function, with its code, that takes any number of arguments."""
    return bool(node.get("variadic")) and any(x["kind"] == "CompoundStmt" for x in node.get("inner", []))


def signature(types: Types, node: dict, more: tuple = ()):
    text = node["type"]["qualType"]
    params = []
    for i, p in enumerate(x for x in node.get("inner", []) if x["kind"] == "ParmVarDecl"):
        t = types.resolve(p["type"]["qualType"])
        params.append((p.get("name") or f"arg{i}", t, p["type"]["qualType"]))
    if node.get("variadic") and (not params or params[-1][1][0] != "ptr" or params[-1][1][1] != ("int", 1, 1)):
        raise Unsupported("a changing number of arguments without a format text")
    params += [(f"more{i}", types.resolve(k), k) for i, k in enumerate(more[len(params):], 1) if more]
    if _any_number(node):  # the function itself, not a call of it: where the other arguments stand, 8 bytes for each
        params.append(("rom2rust_more", ("ptr", ("int", 1, 1), 0), "char *"))
    ret_text = _gives(text)
    ret = types.resolve(ret_text)
    if ret[0] in ("arr", "opaque") or any(t[0] in ("void", "opaque") for _, t, _ in params):
        raise Unsupported("the type " + ret_text)
    return params, ret, ret_text


def _param(text: str) -> str:
    """A parameter's type as C passes it: a table arrives as a pointer."""
    return text if "(*" in text else re.sub(r"\[\d*\]", "*", text, count=1)


def _plain(text: str) -> str:
    return text if "*" in text else re.sub(r"\bconst\b", "", text).strip()


def _unsized(text: str) -> bool:
    """A list whose length this file does not know. `u16 (*)[][32]` is one pointer, not a list of them."""
    return "[]" in re.sub(r"\(\*(?: ?const)?\)(?:\[\d*\])+", "", text)


def _taken_for(src: Source, names: list[str], types: Types) -> dict[str, dict]:
    """Functions that return `void *`, and the kind of struct that these callers use the answer as: `struct Menu *menu = GetPart(3);`.
    -> {function: {None: type}}, or {function: {"3": type, "PART_LIST": type}} when that depends on a fixed first argument."""
    found: dict[str, dict] = {}
    for name in names:
        for x in _walk(src.bodies[name]["inner"]):
            if x["kind"] not in ("ImplicitCastExpr", "CStyleCastExpr") or x.get("castKind") != "BitCast" or not x.get("inner"):
                continue
            y = x["inner"][0]
            while y["kind"] in ("ParenExpr", "ImplicitCastExpr") and y.get("inner"):
                y = y["inner"][0]
            if y["kind"] != "CallExpr" or not re.fullmatch(r"(const )?void \*", y["type"]["qualType"]):
                continue
            to = next((z["referencedDecl"]["name"] for z in _walk(y["inner"][:1]) if z["kind"] == "DeclRefExpr" and "name" in z.get("referencedDecl", {})), "")
            try:
                t = types.resolve(x["type"]["qualType"])
            except Unsupported:
                t = ("void",)
            first = y["inner"][1] if len(y["inner"]) > 1 else {"kind": ""}
            while first["kind"] in ("ParenExpr", "ImplicitCastExpr", "ConstantExpr") and first.get("inner"):
                first = first["inner"][0]
            ref = first.get("referencedDecl", {})
            key = first["value"] if first["kind"] == "IntegerLiteral" else ref["name"] if ref.get("kind") == "EnumConstantDecl" else ""
            found.setdefault(to, {}).setdefault(key, set()).add(t if t[0] == "ptr" and t[1][0] == "rec" else None)
    out = {}
    for f, by in found.items():
        every = set().union(*by.values())
        if len(every) == 1 and None not in every:
            out[f] = {None: every.pop()}
        elif each := {k: next(iter(t)) for k, t in by.items() if k and len(t) == 1 and None not in t}:
            out[f] = each
    return out


def _global(types: Types, decl: dict, defined: bool, lines: list[int], src: Source):
    """-> (type of one item, how many, C type, defined in this file, declared as)"""
    text = decl["type"]["qualType"]
    if src.nameless(text):
        text = types.named(text, decl["name"], decl["name"] + "_Type")
    t = types.resolve(re.sub(r"\[\]", "[0]", text, count=1))
    one, n = types._flat(t)
    if one[0] in ("void", "opaque"):
        raise Unsupported(f"the global variable {decl['name']} of an unknown type")
    types.desc(one)
    if _unsized(text):
        n = 256 * max(1, types._flat(t[1])[1])
        return one, n, text, defined, text
    return one, n, text, defined, text


def _windows(flags: list[str]) -> list[str]:
    """The compiler's own headers plus the Windows ones, for the engine only."""
    out = []
    for x in flags:
        if "Windows Kits" in x or "Visual Studio" in x:
            out += ["-isystem", x]
            if x.endswith("ucrt"):
                out += ["-isystem", x[:-4] + "um", "-isystem", x[:-4] + "shared"]
    return out


def _linker(flags: list[str]) -> list[str]:
    """Visual Studio's linker with its library folders. A plain `link` can be a different program."""
    msvc = next(Path(x).parent for x in flags if x.endswith("include") and "MSVC" in x)
    ucrt = next(Path(x) for x in flags if x.endswith("ucrt") and "Windows Kits" in x)  # .../10/Include/VERSION/ucrt
    lib = ucrt.parents[2] / "Lib" / ucrt.parent.name
    return [str(msvc / "bin/Hostx64/x64/link.exe"), "/NOLOGO", "/DLL", "/INCREMENTAL:NO", "/BASE:0x12000000", "/DYNAMICBASE:NO", "/IGNORE:4281", "/NODEFAULTLIB:libclang_rt.ubsan_standalone-x86_64.a", f"/LIBPATH:{msvc / 'lib/x64'}", f"/LIBPATH:{lib / 'ucrt/x64'}", f"/LIBPATH:{lib / 'um/x64'}",
            "msvcrt.lib", "ucrt.lib", "vcruntime.lib", "kernel32.lib"]


PROBE_SECONDS = 30  # of the processor's time, so that a busy PC gives the same answers
# The helper ends itself too. Otherwise it would run on, and keep the file locked, when the pipeline is stopped early.
PROBE = """import ctypes,sys,json,re,time
d=ctypes.CDLL(sys.argv[1]); i=int(sys.argv[2]); d.rom2rust_end_after(%d)
""" % PROBE_SECONDS + """
if i<0: print(json.dumps([[d.rom2rust_size(k),d.rom2rust_align(k),[d.rom2rust_offset(k,j) for j in range(n)],[d.rom2rust_bit(k,j) for j in range(n)]] for k,n in enumerate(json.loads(sys.argv[3]))]))
else:
 r=ctypes.create_string_buffer(3000); m=ctypes.c_int(); n=d.rom2rust_self(i,int(sys.argv[3]),r,3000,ctypes.byref(m)); e=ctypes.create_string_buffer(1<<22); d.rom2rust_edges(e,1<<22); p=d.rom2rust_place(i)
 raw=e.raw; print(json.dumps([n,m.value,r.value.decode("utf8","replace"),[x.start()-p for x in re.finditer(b"\\x01",raw)],time.process_time()]))"""


def apart(takes: str) -> list[str]:
    """The arguments of `(int, int (*)(int, char))`, where one is a function itself."""
    parts, deep = [""], 0
    for ch in takes:
        deep += (ch == "(") - (ch == ")")
        if ch == "," and not deep:
            parts.append("")
        else:
            parts[-1] += ch
    return parts


def _plain_signature(types: Types, node: dict) -> bool:
    try:
        signature(types, node)
        return True
    except Unsupported:
        return False


def _narrow(base: list, main: Path, source: Path, root: Path, lines: list[int], console: bool) -> list[int]:
    """Lines that squeeze a pointer into 32 bits or make one from 32 bits. Right on the old machine, a crash on 64-bit Android.
    With fixed console memory (console), a pointer made from a number is one of its addresses, which has a name of its own already."""
    p = leash.output([*[x for x in base if x != "-w"], "-fsyntax-only", "-Wno-everything", "-Wpointer-to-int-cast", *([] if console else ["-Wint-to-pointer-cast"]), source], root)
    here = {int(n) for f, n in re.findall(r"^(.*?):(\d+):\d+: warning:.*cast", p.stdout, re.M) if Path(f).name == main.name}
    return sorted(n for n in here if lines[0] <= n <= lines[1])


def _numbers(base: list, root: Path, work: Path, prepare: str, rows: list[tuple[str, str]]) -> list[tuple[int, int] | None]:
    """The value of each pair of C expressions, or None where they are no numbers. The compiler works them out."""
    probe, bad = work / "constants.c", set()
    for last in (False, True):
        probe.write_text("\n".join([f'#include "{(work / "constants_unit.h").as_posix()}"', *("" if i in bad else f"const int rom2rust_s{i} = {a}; const long long rom2rust_k{i} = {b};" for i, (a, b) in enumerate(rows))]), "utf-8")
        if not last:
            ready(base, probe, work / "constants_.i", root, prepare)
        if last:  # the same prepared text, without the rows that are no numbers
            text = (work / "constants_.i").read_text("utf-8")
            (work / "constants_.i").write_text(re.sub(r"^const int rom2rust_s(\d+) =.*$", lambda m: "" if int(m[1]) in bad else m[0], text, flags=re.M), "utf-8")
        p = leash.output([*base, "-ferror-limit=0", *(["-S", "-emit-llvm", "-o", work / "constants.ll"] if last else ["-fsyntax-only"]), work / "constants_.i"], root)
        bad |= {int(n) - 2 for n in re.findall(r"constants\.c:(\d+):\d+: error", p.stdout)}
    if p.returncode:
        return [None] * len(rows)
    ir = (work / "constants.ll").read_text("utf-8")
    kind, value = ({int(i): int(v) for i, v in re.findall(rf"^@rom2rust_{k}(\d+) = .*?constant i\d+ (-?\d+)", ir, re.M)} for k in "sk")
    return [(kind[i], value[i]) if i in kind and i in value else None for i in range(len(rows))]


def _taken_back(main: Path, lines: list[int]) -> dict[str, str]:
    """Macros that the file takes back later (#undef), with what they mean in these lines: name -> its #define."""
    whole = main.read_text("utf-8", "replace").replace("\r\n", "\n")
    rows, out = whole.split("\n"), {}
    made = [(whole.count("\n", 0, m.start()), m[1], re.sub(r"\s+", " ", re.sub(r"\\\n|/\*.*?\*/|//[^\n]*", " ", m[0], flags=re.S)).strip()) for m in re.finditer(r"^[ \t]*#[ \t]*define[ \t]+(\w+)(?:\\\n|[^\n])*", whole, re.M)]
    for w in dict.fromkeys(re.findall(r"^[ \t]*#[ \t]*undef[ \t]+(\w+)", whole, re.M)):
        used = next((n for n in range(lines[0] - 1, min(lines[1], len(rows))) if re.search(rf"\b{w}\b", rows[n]) and not re.match(r"\s*#", rows[n])), lines[1])
        if m := [text for at, name, text in made if name == w and at < used]:
            out[w] = re.sub(r"^# ?define ", "#define ", m[-1])
    return out


def _places(base: list, root: Path, work: Path, prepare: str, names: list[str], fixed: dict) -> list[str]:
    """What names such as REG_IME or VRAM are in Rust: which item of the console's memory. Uses the unit that _constants made."""
    at = lambda x: f"(long long)(unsigned long long)(__SIZE_TYPE__)({x})"
    got = iter(_numbers(base, root, work, prepare, [pair for n in names for pair in ((f"sizeof({n})", at(f"&({n})")), (f"sizeof(*({n}))", at(f"&*({n})")), ("0", at(n)))]))
    out = []
    for n in names:
        item, pointer, number = next(got), next(got), next(got)
        size, where = item or pointer or number or (0, 0)
        for place, (start, length, _) in fixed.items():
            if start <= where < start + length:
                one, step = ({1: "u8", 2: "u16", 4: "u32"}.get(size), size) if item or pointer else ("u8", 1)
                if one is None or (where - start) % step:
                    one, step = "u8", 1
                spot = f"({place}.get() as *mut {one}).add({hex((where - start) // step)})"
                out.append(f"{n} of the C is " + (f"*{spot}" if item and one != "u8" or item and size == 1 else f"the address {spot}" if item or pointer else f"{spot} where it is used as an address"))
    return out


def _constants(base: list, main: Path, unit: Path, root: Path, lines: list[int], work: Path, prepare: str) -> list[tuple[str, str, int]]:
    """The macros and enum names in these lines that are plain numbers: (text, Rust type, value). The compiler works them out."""
    code = "\n".join(main.read_text("utf-8", "replace").replace("\r\n", "\n").split("\n")[lines[0] - 1:lines[1]])
    code = re.sub(r"/\*.*?\*/|//[^\n]*|(\")(?:\\.|[^\"\\\n])*\"|^[ \t]*#(?:\\\n|[^\n])*", lambda m: m[1] or " ", code, flags=re.S | re.M)  # a text leaves its mark: a call with text in it is no number
    words = dict.fromkeys(re.findall(r"\b[A-Z][A-Za-z0-9]*(?:_+[A-Za-z0-9]+)*_*\b(?!\s*\()", code))
    calls = dict.fromkeys(re.sub(r"\s+", " ", x) for x in re.findall(r"\b[A-Z][A-Z0-9_]+\([^()\n\"]*\)", code))
    wanted = [w for w in (*words, *calls) if len(w) > 1 and w not in ("NULL", "EWRAM_DATA")]
    given = {w: m[1] for w, text in _taken_back(main, lines).items() if w in words and (m := re.match(r"#define \w+ (.+)", text))}
    (work / "constants_unit.h").write_text(f'#include "{unit.as_posix()}"\n' + "".join(f"#undef {w}\n#define {w} {v}\n" for w, v in given.items()), "utf-8")
    out = []
    for w, got in zip(wanted, _numbers(base, root, work, prepare, [(f"_Generic(({w}), unsigned: 1, unsigned long: 1, unsigned long long: 2, default: 0)", f"(long long)({w})") for w in wanted])):
        if got:
            kind, v = got
            out.append((w, "u32" if kind == 1 else "u64" if kind == 2 else "i32" if -1 << 31 <= v < 1 << 31 else "i64", v % (1 << 64) if kind == 2 else v))
    return out


def _c_code(main: Path, src, names: list[str]) -> dict[str, tuple[int, str]]:
    """The C text of these functions, as the programmer wrote it: name -> (first line, text)."""
    rows, out = main.read_text("utf-8", "replace").replace("\r\n", "\n").split("\n"), {}
    for n in names:
        first, last = _at(src.bodies[n])[1], _at(src.bodies[n], True)[1]
        while first > 1 and re.match(r"[\w ,*()]+$", rows[first - 2]) and not re.search(rf"\b{re.escape(n)}\b", rows[first - 1]):
            first -= 1
        if 0 < first <= last <= len(rows):
            out[n] = (first, "\n".join(rows[first - 1:last]).rstrip())
    return out


def _switches(base: list, unit: Path, root: Path, work: Path, code: dict[str, tuple[int, str]]) -> None:
    """Say beside every #if in this code whether the program is built with that part. Nobody can see that from the code itself."""
    row, end, asked = re.compile(r"^[ \t]*#[ \t]*(if|ifdef|ifndef|elif)\b[ \t]*([^\n]*?)[ \t]*$", re.M), {"ifdef": "defined({})", "ifndef": "!defined({})"}, {}
    for _, text in code.values():
        for m in row.finditer(text):
            asked.setdefault(end.get(m[1], "{}").format(re.sub(r"/[/*].*", "", m[2]).strip()), len(asked))
    if not asked:
        return
    (work / "switches.c").write_text(f'#include "{unit.as_posix()}"\n' + "".join(f"#if {x}\nROM2RUST_YES {n}\n#endif\n" for x, n in asked.items()), "utf-8")
    p = leash.output([*base, "-E", "-P", work / "switches.c"], root)
    if p.returncode:
        return
    yes = {int(x) for x in re.findall(r"^ROM2RUST_YES (\d+)", p.stdout, re.M)}
    for name, (line, text) in code.items():
        code[name] = (line, row.sub(lambda m: m[0] + ("   <- YES in this program" if asked[end.get(m[1], "{}").format(re.sub(r"/[/*].*", "", m[2]).strip())] in yes else "   <- NO in this program: skip this part"), text))


def _macros(base: list, unit: Path, root: Path, code: str, given: set[str], here: dict[str, str]) -> list[str]:
    """The short macros this code uses that are not plain numbers, so that nobody has to look for them or guess."""
    text = leash.output([*base, "-E", "-dM", unit], root).stdout
    made = {m[1]: m[0] for m in re.finditer(r"^#define (\w+).*$", text, re.M)} | here
    out, queue, size = [], re.findall(r"\b[A-Za-z_]\w+\b", re.sub(r"/\*.*?\*/|//[^\n]*|\"(?:\\.|[^\"\\\n])*\"", " ", code, flags=re.S)), 0
    seen = {*given, "NULL", "TRUE", "FALSE", "bool8", "bool32", "bool16"}
    while queue and size < 5000:
        w = queue.pop(0)
        if w in seen or w not in made:
            continue
        seen.add(w)
        value = made[w].split(" ", 2)[-1] if " " in made[w][8:] else ""
        if len(made[w]) > 400 or not value or re.fullmatch(r"#define \w+ \(?-?(0[xX][0-9a-fA-F]+|\d+)[uUlL]*\)?", made[w]) or w.startswith("__"):
            continue
        out.append(made[w])
        size += len(made[w])
        queue += re.findall(r"\b[A-Za-z_]\w+\b", value)
    return out


def _written_out(base: list, root: Path, work: Path, main: Path, code: dict[str, tuple[int, str]], macros: list[str]) -> list[tuple[str, str]]:
    """The macro calls in this code that glue names together with ##, directly or in a macro they use, such as CpuFill32(0, p, 8).
    The compiler writes them out, numbers, file name and line and all: (call, what it means). Uses the unit that _constants made."""
    made = {m[1]: m[2] for x in macros if (m := re.match(r"#define (\w+)\([^)]*\) (.*)", x))}
    glue = {n for n, x in made.items() if re.search(r"\w\s*##|##\s*\w|\b__(FILE|LINE)__", x.replace("##__VA_ARGS__", ""))}
    while more := {n for n, x in made.items() if n not in glue and glue & set(re.findall(r"\w+", x))}:
        glue |= more
    calls = []
    for first, text in code.values():
        plain = re.sub(r"/\*.*?\*/|//[^\n]*|^[ \t]*#[^\n]*", lambda m: re.sub(r"[^\n]", " ", m[0]), text, flags=re.S | re.M)
        for m in re.finditer(r"\b(\w+)\(", plain):
            if m[1] in glue:
                depth, k = 1, m.end()
                while depth and k < len(plain):
                    depth += (plain[k] == "(") - (plain[k] == ")")
                    k += 1
                calls.append((first + plain.count("\n", 0, m.start()), plain[m.start():k]))
    calls = calls[:60]
    if not calls:
        return []
    name = str(main.relative_to(root) if main.is_relative_to(root) else main).replace("\\", "\\\\")
    (work / "written_out.c").write_text('#include "constants_unit.h"\n' + "".join(f'ROM2RUST_CALL {i}\n#line {at} "{name}"\n{x}\nROM2RUST_END\n' for i, (at, x) in enumerate(calls)), "utf-8")
    p = leash.output([*base, "-E", "-P", work / "written_out.c"], root)
    out: dict[tuple[str, str], None] = {}
    for m in re.finditer(r"ROM2RUST_CALL (\d+)(.*?)ROM2RUST_END", p.stdout, re.S):
        call = re.sub(r"\s+", " ", calls[int(m[1])][1])
        text = re.sub(r"\s+", " ", re.sub(r"_Static_assert\s*\([^\"]*\"[^\"]*\"\s*\)\s*;", " ", m[2])).strip()
        while w := re.fullmatch(r"do \{ (.*) \} while ?\(0\);?", text):
            text = re.sub(r"\} ?;$", "}", w[1].strip())
        text = re.sub(r'(?<!\\)" "', "", text)  # "a" "b" is "ab"
        # A loop that can only run once is an if: for (int go = X; go && (Say(), 1); go = 0) { ... }
        if w := re.fullmatch(r"for \(\w+ (\w+) = (.+?); \1 && \((.+), 1\); \1 = 0\)", text):
            text = f"if ({w[2]}) {{ {w[3]}; and then, also only in this case, the block that follows }}"
        if text and len(text) < 900 and text != call:
            out[call, text] = None
    return list(out)


def _ready_calls(text: str, variants: dict[str, dict]) -> str:
    """In a macro that is written out: calls of functions like Print(text, ...) with the name and the arguments they have in Rust."""
    for f, kinds in variants.items():
        at = 0
        while m := re.compile(rf"\b{re.escape(f)}\(").search(text, at):
            args, depth, k = [""], 1, m.end()
            for part in re.finditer(r'"(?:\\.|[^"\\])*"|.', text[m.end():]):
                x = part[0]
                depth += (x in "([{") - (x in ")]}")
                if not depth:
                    break
                k = m.end() + part.end()
                if x == "," and depth == 1:
                    args.append("")
                else:
                    args[-1] += x
            args = [x.strip() for x in args]
            fits = [n for n, sig in kinds.items() if len(sig[0]) == len(args)]
            if len(fits) > 1 and (form := next((x for x in args if x.startswith('"') and "%" in x), "")):  # "%s: %d" says what comes after it
                tail = "".join("p" if x in "sSp" else "i4" for x in re.findall(r"%[-+ 0-9.]*(\w)", form.replace("%%", "")))
                fits = [n for n in fits if n.endswith(tail)]
            at = m.end()
            if len(fits) != 1 or depth:
                continue
            for i, x in enumerate(args):
                if x.startswith("__builtin_return_address("):
                    args[i] = "std::ptr::null()"
                elif re.fullmatch(r'"(?:\\[\\"nrt]|\\x[0-9a-fA-F]{2}|[^"\\])*"', x):
                    args[i] = f"c{x}.as_ptr().cast::<i8>().cast_mut()"
            new = f"{fits[0]}({', '.join(args)}"
            text, at = text[:m.start()] + new + text[k:], m.start() + len(new)
    return text


def through(root: Path, file: str) -> str:
    """The C file that includes this header, directly or through other headers. Empty for a C file."""
    if file.endswith(".c"):
        return ""
    if found := users(root, file):
        return found[0]
    raise RuntimeError("No C file includes " + file)


ASM = re.compile(r"\b(?:asm|__asm__|__asm)\b(?:\s*(?:volatile|__volatile__|__volatile|inline|goto)\b)*\s*\(")


def _no_machine_code(text: str) -> str:
    """Assembly of the old processor cannot be compiled for this PC. A stop takes its place; functions with assembly are not compared anyway."""
    out, at = [], 0
    for m in ASM.finditer(text):
        if m.start() < at:
            continue
        depth, k, quote = 1, m.end(), False
        while depth and k < len(text):
            c = text[k]
            if c == "\\":
                k += 1
            elif c == '"':
                quote = not quote
            elif not quote:
                depth += (c == "(") - (c == ")")
            k += 1
        lines = "\n" * text.count("\n", m.start(), k)
        name = re.search(r"[\w*\]]\s*$", text[max(0, m.start() - 80):m.start()]) and not re.search(r"\b(else|do)\s*$", text[max(0, m.start() - 80):m.start()])
        out.append(text[at:m.start()] + ("" if name else '__asm__("int3")') + lines)  # after a name it only says which register or symbol to use
        at = k
    return "".join(out) + text[at:]


def ready(base: list, source: Path, out: Path, root: Path, prepare: str) -> None:
    """Expand the file's macros and let the program's own prepare step, if there is one, fill in graphics and text."""
    raw = out.with_suffix(".raw.i")
    p = leash.output([*base, "-E", source, "-o", raw], root)
    if p.returncode:
        raise RuntimeError("\n".join([x for x in p.stdout.splitlines() if "error" in x][:4]))
    if prepare:
        p = leash.output([sys.executable, "-B", "-I", prepare, raw, out], root, 600)
        if p.returncode:
            raise RuntimeError("The prepare step failed: " + p.stdout.strip()[-400:])
        raw = out
    out.write_text(_no_machine_code(raw.read_text("utf-8", "replace")), "utf-8", newline="\n")


WAITS = re.compile(r"VBlankIntrWait|IntrWait|Halt")  # in the ROM of a GBA: wait for the next picture. A main loop does that forever
NEVER = re.compile(r"NoReturnAttr|noreturn|_Noreturn")  # a function that shows an error and stays there
SIZES = re.compile(r"negative size|static assertion failed|static_assert")


ANSWER = re.compile(r"^ANSWER\((\w+)\)\s*(\{[^\n]*\}[ \t]*$|\{.*?^\})", re.M | re.S)

IDLE = re.compile(r"^IDLE\((\w+)\)[ \t]*$", re.M)  # `IDLE(FindBonus)`: the options of the program switch off all that this function does. It is still compared


def idle(inputs: str) -> set[str]:
    """The functions that never do anything, by what WORK_FOLDER/inputs says."""
    return set(IDLE.findall(Path(inputs).read_text("utf-8"))) if inputs and Path(inputs).is_file() else set()


def shapes(inputs: str, names: dict[str, set[str]], real: tuple[str, set[str]] = ("", set())) -> tuple[str, set[str]]:
    """What WORK_FOLDER/inputs says about valid inputs for these functions, given with the globals they use: the C text, and the functions it is for.
    `USUAL(gCount) { gCount = 1 + rom2rust_below(4); }` in inputs/usual.c is for every function that uses gCount, in all cards.
    `real`: values from the real game, which come first (real.py)."""
    if not inputs:
        return "", set()
    usual = next((x / "usual.c" for x in Path(inputs).parents if x.name == "inputs"), None)
    always = dict(re.findall(r"^USUAL\((\w+)\)\s*(\{[^\n]*\}[ \t]*$|\{.*?^\})", usual.read_text("utf-8"), flags=re.M | re.S)) if usual and usual.is_file() else {}
    always = {g: body for g, body in always.items() if any(g in used for used in names.values())}
    text, found = IDLE.sub("", ANSWER.sub(lambda m: "\n" * m[0].count("\n"), Path(inputs).read_text("utf-8"))) if Path(inputs).is_file() else "", set()

    whole = {x for x in re.findall(r"^INPUT\((\w+)\)", text, re.M)}

    def one(m: re.Match) -> str:
        if "*" in m[1]:  # INPUT(Step_*) is for every function with such a name that has no rule of its own
            own = [n for n in names if n not in whole | found and re.fullmatch(m[1].replace("*", r"\w*"), n)]
            found.update(own)
            body = m[0][m[0].index(")") + 1:]
            flat = re.sub(r"\s*\n\s*", " ", re.sub(r"//[^\n]*", "", body))
            return " ".join(f"static void rom2rust_given_{n}(A_{n} *a)" + flat for n in own) + "\n" * m[0].count("\n")
        if m[1] in names:
            found.add(m[1])
            return f"static void rom2rust_given_{m[1]}(A_{m[1]} *a)" + m[0][m[0].index(")") + 1:]
        return "\n" * m[0].count("\n")
    text = re.sub(r"^INPUT\(([\w*]+)\)\s*(?:\{[^\n]*\}[ \t]*$|\{.*?^\})", one, text, flags=re.M | re.S)
    given, found = found, found | {f for f, used in names.items() if used & set(always)} | real[1]
    both = "".join(f"INPUT({f}) {{ {f'rom2rust_real_{f}(); ' if f in real[1] else ''}{' '.join(f'rom2rust_usual_{g}();' for g in always if g in names[f])}{f' rom2rust_given_{f}(a);' if f in given else ''} }}\n" for f in sorted(found))
    return "".join(f"static void rom2rust_usual_{g}(void) {body}\n" for g, body in always.items()) + f'#line 1 "{Path(inputs).name}"\n{text}\n#line 1 "real.c"\n{real[0]}{both}', found


def answers(inputs: str) -> dict[str, str]:
    """What WORK_FOLDER/inputs says about the answers of functions outside a card: `ANSWER(FindEnd) { *r = p0 + 3; }`. For the C file of the card, or in usual.c for all."""
    out = {}
    for file in ((next((x / "usual.c" for x in Path(inputs).parents if x.name == "inputs"), None), Path(inputs)) if inputs else ()):
        if file and file.is_file():
            text = file.read_text("utf-8")
            out |= {m[1]: f'\n#line {text.count(chr(10), 0, m.start(2)) + 1} "{file.name}"\n{m[2]}' for m in ANSWER.finditer(text)}
    return out


def explain(error: str) -> str:
    return error + ("\nThis is a size check of the original that fails because pointers have 64 bits on Android. Do not remove it: make the room bigger where the original sets it (in the copy of the source)."
                    if SIZES.search(error) else "")


LONG_TABLE = 10_000  # bytes of clang's listing. The values of a longer table are left out
WIDTH = re.compile(rb'\n( +)"kind": "ConstantExpr",.*?\n\1"value": "-?\d+",\r?\n\1"inner": \[', re.S)
NEXT, END = re.compile(rb"\n    \{"), re.compile(rb"\n      \]")  # much faster than bytes.find, which stops at the beginning of every line


PLACES = (b'"file": ', b'"line": ', b'"presumedFile": ', b'"presumedLine": ')


def _last_places(cut: bytes, said: dict[bytes, bytes]) -> None:
    """Clang names a file or a line only when it changes. A piece that is left out leaves its last ones behind, or everything after it would seem to be somewhere else."""
    for key in PLACES:
        at = cut.rfind(key)
        while at >= 0 and key == PLACES[0] and cut[max(0, at - 80):at].rstrip().endswith(b'"includedFrom": {'):
            at = cut.rfind(key, 0, at)
        if at >= 0:
            said[key] = cut[at:cut.index(b"\n", at)].rstrip().rstrip(b",")


def _stand_in(said: dict[bytes, bytes]) -> bytes:
    return b'{"id": "0x0", "kind": "LeftOut", "loc": {"offset": 0, ' + b"".join(said[k] + b", " for k in PLACES if k in said) + b'"tokLen": 0}}'


def _widths(part: bytes) -> bytes:
    """A struct without the calculations behind the widths of its bit fields: the result is in the line before."""
    out, at = [], 0
    while m := WIDTH.search(part, at):
        end = re.compile(rb"\n" + m[1] + rb"\]").search(part, m.end()).start()
        _last_places(part[m.end():end + 1], said := {})
        out += [part[at:m.end()], _stand_in(said)]
        at = end
    return b"".join([*out, part[at:]])


def lean(blocks):
    """Clang's listing, while clang writes it, without the values of long tables. Nothing here reads those: tables.py carries them over from the compiled program.
    They can be most of it. One file with the statistics of a game's creatures gave 4.8 GB, which took two minutes to read and all the memory; 0.1 GB is left of it."""
    buf, at, seen, said = bytearray(), 0, 0, None  # at: where the declaration that is being read begins; seen: so far it was searched; said: not None inside a table

    def table(z: int) -> int:
        """Where the values of this declaration begin, when it is a table. 0 when it is something else."""
        head = buf[at:min(z, at + 8000)]
        few = re.search(rb'"qualType": "[^"{}]*\[(\d+)\]"', head)
        if few and int(few[1]) <= 40 and b"struct " not in few[0] and z - at < 40 * LONG_TABLE:  # a short table of functions: which ones they are matters
            return 0
        kind = re.search(rb'\n      "type": \{\s*"(?:desugaredQualType": "[^"]*",\s*")?qualType": "([^"]*)"', head)
        if kind and b"[" not in kind[1] and re.fullmatch(rb"(?:(?:static|const|volatile|unsigned|signed|struct) )*\w+", kind[1]) and z - at < 40 * LONG_TABLE:  # one number: how long a table is, for example. Or one struct: it can name functions
            return 0
        if re.search(rb'\n      "kind": "VarDecl"', head[:400]) and re.search(rb'\n      "init": "', head) and (m := re.search(rb'\n      "inner": \[', head)):
            return at + m.end()
        return 0
    for block in blocks:
        del buf[:at]  # without copying the rest, which can be a struct of 400 MB
        buf += block
        at, seen = 0, seen - at
        while True:
            if said is not None:
                end = m.start() if (m := END.search(buf, seen)) else -1
                stop = end if end >= 0 else buf.rfind(b"\n", at, max(at, len(buf) - 500))  # a line and the one before it must stay together
                while end < 0 and stop > at and buf[stop - 1:stop] == b"{":  # the name of a file belongs to the line before it
                    stop = buf.rfind(b"\n", at, stop)
                if stop > at:
                    _last_places(buf[at:stop + 1], said)
                    at = stop
                seen = max(at, len(buf) - 20)
                if end < 0:
                    break
                yield _stand_in(said)
                said, at, seen = None, end, end
            z = m.start() if (m := NEXT.search(buf, max(seen, at + 1))) else -1
            if (z if z >= 0 else len(buf)) - at > LONG_TABLE and (begins := table(z if z >= 0 else len(buf))):
                yield buf[at:begins]
                said, at, seen = {}, begins, begins
                continue
            if z < 0:
                seen = max(at + 1, len(buf) - 20)
                break
            part = buf[at:z]
            yield _widths(part) if len(part) > LONG_TABLE and re.search(rb'\n      "kind": "RecordDecl"', part[:400]) else part
            at = seen = z
    yield buf[at:]


KEPT = 3 << 30  # bytes of listings that stay on disk, for all projects together
OWN = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()  # another version of this file may keep other parts of a listing


def kept_listing(cmd: list, source: Path, root: Path, work: Path) -> dict:
    """The listing of this file, from disk when exactly the same text was read before with the same compiler and options. A big file has many cards,
    and reading it takes half of the time of each."""
    clang = Path(cmd[0]).stat()
    what = json.dumps([OWN, clang.st_size, clang.st_mtime_ns, str(root), ["SOURCE" if x == source else str(x) for x in cmd]])
    folder = Path(tempfile.gettempdir()) / "rom2rust-listings"
    file = folder / hashlib.sha256(what.encode() + source.read_bytes()).hexdigest()
    busy, until = file.with_suffix(".busy"), time.monotonic() + 200
    try:
        folder.mkdir(exist_ok=True)
        while not file.is_file():
            try:
                busy.touch(exist_ok=False)
                break
            except FileExistsError:  # another process is reading the same file now
                try:
                    if time.monotonic() > until or time.time() - busy.stat().st_mtime > 200:
                        busy.unlink(missing_ok=True)
                        until = time.monotonic() + 200
                except FileNotFoundError:
                    continue
                time.sleep(.2)
        if file.is_file():
            os.utime(file)
            with file.open("rb") as f:
                told, text = f.read(64), f.read()
            if hashlib.sha256(text).hexdigest().encode() == told:
                return json.loads(text)
    except OSError:  # no room, or somebody clears the folder: it only costs time
        pass
    try:
        text = listing(cmd, root, work)
        try:
            half = file.with_suffix(f".{os.getpid()}")
            with half.open("wb") as f:
                f.write(hashlib.sha256(text).hexdigest().encode())
                f.write(text)
            os.replace(half, file)
            room = KEPT
            for old in sorted((x for x in folder.iterdir() if not x.suffix), key=lambda x: -x.stat().st_mtime):
                if (room := room - old.stat().st_size) < 0:
                    old.unlink(missing_ok=True)
        except OSError:
            pass
        return json.loads(text)
    finally:
        busy.unlink(missing_ok=True)


def listing(cmd: list, root: Path, work: Path) -> bytes:
    """What clang knows about a file. Clang writes it into a file, several times faster than into a pipe, and it is read at the same time."""
    until, errors = time.monotonic() + 180, work / "listing.txt"
    with (work / "ast.json").open("wb") as out, errors.open("wb") as said, leash.Popen([str(x) for x in cmd], cwd=root, stdin=subprocess.DEVNULL, stdout=out, stderr=said) as p:
        def blocks():
            with (work / "ast.json").open("rb") as f:
                while True:
                    ended = p.poll() is not None  # asked before reading: what was written until then is there now
                    if block := f.read(1 << 22):
                        yield block
                    elif ended:
                        return
                    elif time.monotonic() > until:
                        raise subprocess.TimeoutExpired(cmd[0], 180)
                    else:
                        time.sleep(.01)
        try:
            text = b"".join(lean(blocks()))
        except BaseException:
            p.kill()
            raise
    (work / "ast.json").unlink()
    if p.returncode:
        raise RuntimeError(explain("\n".join([x for x in errors.read_text("utf-8", "replace").splitlines() if "error" in x][:4])))
    return text


def _name_lines(found: list, start, tool: list, compile_: list, root: Path, work: Path) -> None:
    """Which line of the C stops most inputs. That says what valid inputs need, without looking for it by hand."""
    told = [(i, int(m[1])) for i, got in enumerate(found) if got and (m := re.search(r"@(-?\d+)$", got[2]))]
    if not told:
        return
    said, thing = [], work / "lines.obj"
    if not leash.output([*compile_[:-1], thing, "-gdwarf-4", "-gline-tables-only"], root).returncode:  # the same code, with the numbers of its lines
        said = leash.output([*tool, f"--obj={thing}", "--functions=none", "--no-inlines", "--output-style=GNU", *(hex(max(0, start(i) + at)) for i, at in told)], root).stdout.splitlines()
    for k, (i, at) in enumerate(told):
        where, line = "", said[k] if len(said) == len(told) else ""
        if (m := re.match(r"(.*):(\d+)", line)) and int(m[2]) and (file := Path(root, m[1])).is_file() and file.suffix in (".c", ".h", ".inc") and file.name != "shim.c":
            code = file.read_text("utf-8", "replace").splitlines()[int(m[2]) - 1:int(m[2])]
            where = f", in {file.name} line {m[2]}: {code[0].strip()[:120]}" if code else ""
        found[i][2] = re.sub(r"@-?\d+$", lambda _: where, found[i][2])


HELD: dict = {}  # the last file that was read. Reading takes a quarter of the time, and a long file has many cards
HELD_ON: list = []  # batch.py puts something in here when one process does several cards of a file


def build(clang: Path, flags: list[str], root: Path, file: str, lines: list[int], work: Path, dll: Path, prepare: str = "", through: str = "", calls: str = "", inputs: str = "", wanted: set[str] = frozenset(), beside: tuple = ()) -> dict:
    """Compile the original with the engine. Returns what can be compared; raises RuntimeError when the original does not compile."""
    main, begun = root / file, time.monotonic()
    unit = root / (through or file)  # a header is compiled through a file that includes it

    def tick(what: str) -> None:
        if os.environ.get("ROM2RUST_TIMES"):
            print(f"  {time.monotonic() - begun:6.1f} s so far: {what}", flush=True)

    base = [clang, *TARGET, "-w", "-iquote", unit.parent, *flags, "-isystem", BASE / "compat", f"-fmacro-prefix-map={root.as_posix()}/="]
    source = work / "unit.i"
    key = (str(unit), str(root), tuple(flags), prepare)
    if HELD.get("key") == key:  # the card before this one was cut from the same file
        source.write_bytes(HELD["text"])
        tree = HELD["tree"]
    else:
        HELD.clear()  # before the next one is read: two of them can take gigabytes
        ready(base, unit, source, root, prepare)
        tick("prepared")
        tree = kept_listing([*base, "-fsyntax-only", "-Xclang", "-ast-dump=json", source], source, root, work)
        if HELD_ON:
            HELD.update(key=key, text=source.read_bytes(), tree=tree)
    tick("loaded")
    src = Source(tree, main, root)
    tick("walked")
    src.lines, src.text = lines, source.read_bytes()
    types, chosen, manual, globals_, fakes = Types(src), [], {}, {}, {}
    named, elsewhere, own, inner, empty = {}, {}, set(), {}, set()  # inner: private helpers, with the functions that reach them
    mine = [n for n in src.bodies if src.here(n) and n != "main"]
    for name in mine:
        node = src.bodies[name]
        try:
            used = src.uses(name)
            sig = signature(types, node)
            more_globals = {}
            for g, v in list(used["globals"].items()):
                if g not in globals_:
                    try:
                        more_globals[g] = _global(types, *v, lines, src)
                    except Unsupported:
                        if g not in src.tables or g in src.passed:
                            raise
                        del used["globals"][g]  # a table with a type that Rust cannot share: the port writes down the values it needs
                        used["own"].discard(g)
            more_fakes = {f: signature(types, v) for f, v in used["calls"].items() if f not in fakes}
            others = {f: signature(types, src.bodies[f]) for f in used["elsewhere"]}
            for t in [x for p, _, _ in (*more_fakes.values(), *others.values()) for _, x, _ in p] + [x for _, x, _ in sig[0]]:
                types.desc(types._flat(t)[0])
            globals_ |= more_globals
            fakes |= more_fakes
            elsewhere |= others
            named |= used["named"]
            own |= used["own"]
            chosen.append((name, sig, used, sorted({int(x["value"]) for x in _walk(node["inner"]) if x["kind"] == "IntegerLiteral" and int(x["value"]) < 1 << 63})[:200]))
            if not any(x.get("inner") for x in node["inner"] if x["kind"] == "CompoundStmt"):
                empty.add(name)
        except Unsupported as e:
            manual[name] = str(e)
    tick("chosen")
    from pipeline import draft
    for name in mine:
        draft.reach(types, src, name)
    if not chosen:
        return {"auto": [], "manual": manual, "must": {}, "coverage": None, "low": {}}
    must = {name: src.names(name) for name in manual}
    for name in manual:  # not compared, but the port still needs what the original uses
        try:
            used = src.uses(name, listed=True)
        except Unsupported:
            continue
        for kind, have, make in (("globals", globals_, lambda v: _global(types, *v, lines, src)), ("calls", fakes, lambda v: signature(types, v))):
            for n, v in used[kind].items():
                try:
                    if n not in have:
                        made = make(v)
                        for t in [made[0]] if kind == "globals" else [x for _, x, _ in made[0]]:
                            types.desc(types._flat(t)[0])
                        have[n] = made
                    own.add(n)
                except Unsupported:
                    must[name] = [x for x in must[name] if x != n]
    for f in beside:  # functions of other cards that are only reached through a table: they are written down like the ones that are called by name
        if f not in fakes and f not in src.bodies and f in src.protos and not src.protos[f].get("variadic"):
            with contextlib.suppress(Unsupported):
                made = signature(types, src.protos[f])
                for _, t, _ in made[0]:
                    types.desc(types._flat(t)[0])
                fakes[f] = made
    known_fns = list(dict.fromkeys([*named, *elsewhere]))
    kept = [g for g in globals_ if g in src.kept]
    # The note on every variable stops the compiler from removing or shrinking the private ones, so they can be reached by name.
    shim = ['#pragma clang attribute push(__attribute__((annotate("keep"))), apply_to = variable(is_global))', f'#include "{source.as_posix()}"', "#pragma clang attribute pop",
            *(f"typedef __typeof__({t}) {k};" for k, t in src.near.items()), *(f"extern __typeof__({src.hidden[g]}) {g};" for g in globals_ if g in src.hidden),
            *(f'__asm__(".globl {g}\\n.set {g}, {src.kept[g][0]}.{src.kept[g][1]}");\nextern __typeof__({src.kept[g][2]}) {g};' if g not in src.unmade else f"extern __typeof__({src.kept[g][2]}) {g};\n__typeof__({src.kept[g][2]}) {g} = {src.written(src.unmade[g])};" for g in kept), "#undef offsetof\n#define offsetof __builtin_offsetof", '#include "engine.h"', "TABLES"]
    gnames, fnames = list(globals_), list(fakes)
    for g, (t, n, ctype, defined, _) in globals_.items():
        if not defined:
            shim.append(f"__attribute__((weak)) __typeof__({g}[0]) {g}[256];" if _unsized(ctype) else f"__attribute__((weak)) __typeof__({g}) {g};")
    shim.append("const Ref rom2rust_globals[] = {" + "".join(f'{{"{g}", (void *){hex(src.fixed[g][0]) if g in src.fixed else "&" + g}, {types.desc(t)}, {f"(int)(sizeof {g} / sizeof {g}[0]) * {n // 256}" if "[]" in text and "(*" not in text and defined else n}, {(1 + bool(defined)) * bool(STEPS.search(text))}}}, ' for g, (t, n, text, defined, _) in globals_.items()) + "{0}};")

    told_answers, says = answers(inputs), []

    def stand_in(k, head: str, params, ret, ret_text, more: bool = False, more_: dict | None = None, kinds_: dict | None = None, tell: str = "") -> str:
        n = len(params)
        takes = [f"__typeof__({_param(text)}) p{i}" for i, (_, _, text) in enumerate(params)]
        answer = "rom2rust_stops();" if NEVER.search(json.dumps(more_)) else "" if ret[0] == "void" else f"__typeof__({_plain(ret_text)}) r; rom2rust_answer(&r, {types.desc(ret)}); return r;"
        if kinds_ and answer.startswith("__typeof__"):  # another struct for every fixed argument
            answer = answer.replace("rom2rust_answer(", "".join(f"if (p0 == ({k})) rom2rust_answer(&r, {types.desc(t)}); else " for k, t in kinds_.items()) + "rom2rust_answer(", 1)
        if tell and not answer.startswith("rom2rust_stops"):  # the folder inputs says what a sensible answer is
            say = f"rom2rust_say_{tell}({', '.join(['&r' if answer else '(void *)0', *(f'p{i}' for i in range(n))])});"
            answer = answer.replace(" return r;", f" {say} return r;") or say
            rule = f"static void rom2rust_say_{tell}({', '.join([(f'__typeof__({_plain(ret_text)})' if ret[0] != 'void' else 'void') + ' *r', *takes])})"
            shim.append(rule + ";")
            says.append(f"{rule} {told_answers[tell]}")
        if src.fixed and re.search(rf"\b(?:{WAITS.pattern})\b", head):
            answer = "rom2rust_waits(); " + answer
        kinds = ", ".join(types.desc(types._flat(t)[0]) for _, t, _ in params) or "0"
        return (f"__attribute__((noinline)) {head}({', '.join(takes + ['...'] * more) or 'void'}) {{ {f'__builtin_va_list v; __builtin_va_start(v, p{n - 1}); ' if more else ''}rom2rust_called{'_more' if more else ''}({k}, {n}, (const void *const[]){{{', '.join(f'&p{i}' for i in range(n)) or '0'}}}, "
                f"(const int[]){{{', '.join(f'sizeof p{i}' for i in range(n)) or '0'}}}, (const Ty *const[]){{{kinds}}}{f', p{n - 1}, v' if more else ''}); {answer} }}")

    seen_as = _taken_for(src, list(dict.fromkeys([*(name for name, *_ in chosen), *(f for _, _, used, _ in chosen for f in used["seen"] if f in src.bodies and src.inside(src.bodies[f]))])), types)
    for k, f in enumerate(fnames):
        params, ret, ret_text = fakes[f]
        if ret[0] == "ptr" and ret[1][0] == "void" and f in seen_as:
            ret = seen_as[f].get(None, ret)
        shim.append(stand_in(k, f"__typeof__({ret_text if ret[0] == 'rec' else _plain(ret_text)}) ({f})", params, ret, ret_text, bool(src.protos[f].get("variadic")), {k: v for k, v in src.protos[f].items() if k in ("type", "inner")}, {k: v for k, v in seen_as.get(f, {}).items() if k and ret[0] == "ptr" and ret[1][0] == "void"}, f if f in told_answers else ""))
    rows, uses = [], {name: set(used["globals"]) for name, _, used, _ in chosen}
    from_game = ("", set())
    if wanted:
        lists = {g: "[" in decls[-1]["type"]["qualType"] for g, decls in src.named.items()}
        known = {g for g, (_, _, text, _, _) in globals_.items() if "[]" not in text}
        from_game = real_game.Real(real_game.of(inputs), work, set(src.bodies) | set(src.protos), lists, set(re.findall(r"\w+", src.text.decode("utf-8", "replace")))).functions_with(
            {f: sorted(uses[f] & known - set(src.tables)) for f in uses if f in wanted})
    shaping, shaped = shapes(inputs, uses, from_game)
    shaping += "\n".join(says)
    for name, (params, ret, ret_text), used, lits in chosen:
        ptypes = [_param(text) for _, _, text in params]
        shim.append(f"typedef struct {{ {' '.join(f'__typeof__({t}) {f};' for (f, _, _), t in zip(params, ptypes)) or 'char none;'} }} A_{name};")
        fields, _ = types.fields([(f, t, None) for f, t, _ in params], f"A_{name}")
        shim.append(f"static const Fld AF_{name}[] = {{{fields or '{0}'}}};\nstatic const Ty AT_{name} = {{K_REC, sizeof(A_{name}), 0, 0, AF_{name}, {len(params)}}};")
        shim.append(f"static __typeof__({name}) *volatile P_{name} = {name};")  # so that the compiler cannot work out the answer beforehand
        call = f"P_{name}({', '.join(f'a->{f}' if f != 'rom2rust_more' else ', '.join(f'((unsigned long long *)a->{f})[{i}]' for i in range(8)) for f, _, _ in params)})"
        keep = f"__typeof__({call}) v = {call}; __builtin_memcpy(ret, &v, sizeof v);" if ret[0] != "void" else call + ";"
        shim.append(f"static void C_{name}(void *args, void *ret) {{ A_{name} *a = args; {keep} }}")
        shim.append(f"static const long long L_{name}[] = {{{', '.join(f'{x}ll' for x in lits) or '0'}}};")
        size = "0" if ret[0] == "void" else f"sizeof(__typeof__({_plain(ret_text)}))"
        shim.append(f"static const short U_{name}[] = {{{', '.join(str(gnames.index(g)) for g in used['globals'] if g not in src.tables) or '0'}}};")
        rows.append(f'{{"{name}", C_{name}, &AT_{name}, {size}, L_{name}, {len(lits)}, U_{name}, {len([g for g in used["globals"] if g not in src.tables])}, {f"(void (*)(void *))rom2rust_shape_{name}" if name in shaped else 0}}}')
    shim.append(shaping)
    chip = next((g for g in gnames if g in DEVICES and g in src.fixed), None)
    shim.append(f"void *const rom2rust_device = (void *){hex(src.fixed[chip][0]) if chip else 0};")
    shim.append("const Fn rom2rust_fns[] = {" + ",\n".join(rows) + f"}};\nconst int rom2rust_nfns = {len(rows)};")
    shim.append("const Ref rom2rust_named[] = {" + "".join(f'{{"{f}", (void *){f}}}, ' for f in known_fns) + f"{{0}}}};\nconst int rom2rust_nnamed = {len(known_fns)};")
    # Function pointers in the inputs point to stand-ins that write down how they are called. Describing one type can bring up more of them.
    made, heads, rows, told = {}, [], [], {}
    for f in dict.fromkeys(f for _, _, used, _ in chosen for f in used["told"]):
        try:
            if not src.protos[f].get("variadic"):
                takes, back, _ = signature(types, src.protos[f])
                told[f] = ([x for _, x, _ in takes], back)
        except Unsupported:
            pass
    types.c_tables()
    while todo := [t for t in types.fns if t not in made]:
        for t in todo:
            n, made[t] = types.fns[t], True
            back, takes = re.fullmatch(r"(.*?)\(\*\)\((.*)\)", t).groups()
            back, takes = back.strip(), [] if takes.strip() in ("void", "") else [x.strip() for x in apart(takes)]
            real = []
            try:
                if "(" in back or "..." in t:
                    raise Unsupported("a special function pointer")
                params, ret = [("", types.resolve(x), x) for x in takes], types.resolve(back)
                if ret[0] in ("opaque", "arr") or any(x[0] in ("opaque", "void") for _, x, _ in params):
                    raise Unsupported("a special function pointer")
                bodies = [stand_in(len(fnames) + 3 * n + j, f"static {back} KF_{n}_{j}", params, ret, back) for j in range(3)]
                heads += [x[x.index("static"):x.index(" { ")] + ";" for x in bodies]
                real = [f for f, (takes_, back_) in told.items() if takes_ == [x for _, x, _ in params] and back_ == ret][:40]
                shim += bodies
            except Unsupported:
                heads += [f"static void KF_{n}_{j}(void);" for j in range(3)]
                shim += [f"void rom2rust_outside(void); extern const char *rom2rust_missing;\nstatic void KF_{n}_{j}(void) {{ rom2rust_missing = \"a function behind a pointer\"; rom2rust_outside(); }}" for j in range(3)]
            heads.append(f"static void *const KL_{n}[] = {{{', '.join([*(f'(void *)KF_{n}_{j}' for j in range(3)), *(f'(void *){f}' for f in real), '0'])}}};")
        types.c_tables()
    rows = [f'{{"{f}", (void *){f}}}' for f in fnames] + [f'{{"function {j + 1}", (void *)KF_{n}_{j}}}' for n in range(len(types.fns)) for j in range(3)]
    shim.append("const Ref rom2rust_fakes[] = {" + ", ".join([*rows, "{0}"]) + f"}};\nconst int rom2rust_nfakes = {len(rows)};")
    shim[shim.index("TABLES")] = "\n".join(heads) + "\n" + types.c_tables()
    (work / "shim.c").write_text("\n".join(shim), "utf-8")
    # A variable without a first value starts as zero, as it usually does in Rust. Otherwise the original would not give the same result twice.
    checks = ["-fstack-protector-strong", "-ftrivial-auto-var-init=zero", "-fno-inline", "-fsanitize-coverage=trace-pc,trace-cmp", "-fsanitize=signed-integer-overflow,shift-exponent,integer-divide-by-zero,null,array-bounds", "-fsanitize-trap=all", "-fno-strict-aliasing", "-fno-finite-loops", "-fno-delete-null-pointer-checks"]  # the last: a null pointer plus an index is an address like any other, for the port too
    jobs = [[*base, "-I", BASE, *checks, "-O1", "-Dmain=rom2rust_original_main", "-c", work / "shim.c", "-o", work / "shim.obj"],
            [clang, "--target=x86_64-pc-windows-msvc", "-w", *_windows(flags), "-I", BASE, "-O2", "-c", BASE / "engine.c", "-o", work / "engine.obj"]]
    with ThreadPoolExecutor(2) as pool:
        for r in pool.map(lambda c: leash.output(c, root), jobs):
            if r.returncode:
                raise RuntimeError("\n".join([x for x in r.stdout.splitlines() if "error" in x][:4]))
    # Things the file only mentions, in functions that are not compared here: stand-ins that stop the call.
    # The program's variables get a part of the library for themselves: when an input makes the original run off the end of one, the engine survives.
    raw = bytearray((work / "shim.obj").read_bytes())
    for i in range(struct.unpack_from("<H", raw, 2)[0]):
        at = 20 + 40 * i
        raw[at:at + 8] = {b".data\0\0\0": b".gdata\0\0", b".bss\0\0\0\0": b".gbss\0\0\0"}.get(bytes(raw[at:at + 8]), raw[at:at + 8])
    (work / "shim.obj").write_bytes(raw)
    # Each branch of the original reports itself with a call: count them for every function.
    marks = sorted(int(x, 16) + 4 for x in re.findall(r"^([0-9a-f]+) \S+\s+__sanitizer_cov_trace_pc\b", leash.output([clang.parent / "llvm-objdump.exe", "-r", work / "shim.obj"], root).stdout, re.M))
    raw = (work / "shim.obj").read_bytes()
    heads_ = [struct.unpack_from("<8s8xII", raw, 20 + 40 * i) for i in range(struct.unpack_from("<H", raw, 2)[0])]
    text = next(at for name, _, at in heads_ if name.rstrip(b"\0") == b".text")
    marks = [m for m in marks if not raw[text + m:text + m + 4].startswith((b"\x0f\x0b", b"\x0f\xb9", b"\x67\x0f\xb9"))]  # not the checks that end in a trap
    starts = sorted((int(a, 16), n) for a, n in re.findall(r"^([0-9a-f]+) [tT] (\S+)", leash.output([clang.parent / "llvm-nm.exe", work / "shim.obj"], root).stdout, re.M))
    begin = {n: a for a, n in starts}

    def branches(name: str) -> set[int]:
        if name not in begin:
            return set()
        stop = next((a for a, _ in starts if a > begin[name]), 1 << 40)
        return {m for m in marks if begin[name] < m <= stop}
    of = {n: branches(n) for n in mine}
    tick("compiled")
    nm = leash.output([clang.parent / "llvm-nm.exe", "-u", work / "shim.obj"], root).stdout
    wanted_ = {x.split()[-1] for x in nm.splitlines() if x.strip()}
    lines_ = ["void rom2rust_outside(void); extern const char *rom2rust_missing;"]
    known = {g["name"]: g for g in src.globals.values() if g.get("name")}
    for w in sorted(wanted_):
        if w in globals_ or w in fakes:
            continue
        if w in known and src.inside(known[w]):
            lines_.append(f"char {w}[65536];")
        elif w not in known and w in src.protos and src.inside(src.protos[w]):
            lines_.append(f'void {w}(void) {{ rom2rust_missing = "{w}"; rom2rust_outside(); }}')
    (work / "stubs.c").write_text("\n".join(lines_), "utf-8")
    for _ in range(2):  # the second time with whatever the linker still missed
        r = leash.output([clang, "--target=x86_64-pc-windows-msvc", "-w", "-fno-builtin", "-c", work / "stubs.c", "-o", work / "stubs.obj"], root)
        if not r.returncode:
            r = leash.output([*_linker(flags), "/ENTRY:rom2rust_start", "/OUT:" + str(dll), work / "shim.obj", work / "engine.obj", work / "stubs.obj"], work)
        lost = set(re.findall(r"unresolved external symbol (\w+)", r.stdout))
        if not r.returncode or not lost:
            break
        with (work / "stubs.c").open("a", encoding="utf-8") as f:
            f.writelines(f'\nvoid {x}(void) {{ rom2rust_missing = "{x}"; rom2rust_outside(); }}' for x in sorted(lost))
    if r.returncode:
        raise RuntimeError("\n".join([x.strip() for x in r.stdout.splitlines() if "error" in x or "unresolved" in x][:4]))

    tick("built")
    took, fell = {}, {}

    def probe(i: int, n: int):
        start = time.monotonic()
        try:
            q = leash.output([sys.executable, "-I", "-c", PROBE, dll, i, n], work, PROBE_SECONDS * 5)
            if q.returncode == 3:  # its own watchdog
                raise subprocess.TimeoutExpired(name, PROBE_SECONDS)
            if q.returncode:
                fell[i] = f"the comparison itself fell over, error {q.returncode & 0xFFFFFFFF:#x}"
            got = json.loads(q.stdout) if not q.returncode else None
            if i >= 0 and got:
                took[i] = got.pop()
            return got
        except subprocess.TimeoutExpired:
            took[i] = PROBE_SECONDS + 1
            fell[i] = f"the comparison took longer than {PROBE_SECONDS} seconds"
        except ValueError:
            fell[i] = "the comparison itself gave no answer"
        finally:
            took.setdefault(i, time.monotonic() - start)
            if os.environ.get("ROM2RUST_TIMES"):
                print(f"  {took[i]:.1f} s {chosen[i][0] if i >= 0 else 'types'} {n if i >= 0 else ''}", flush=True)

    cases = [DEVICE_CASES if DEVICES & set(used["globals"]) else CASES for _, _, used, _ in chosen]
    with ThreadPoolExecutor(int(os.environ.get("ROM2RUST_PROBES") or max(4, (os.cpu_count() or 4) // 3))) as pool:  # batch.py shares them out
        shape_ = pool.submit(probe, -1, json.dumps([0 if types.c[k] is None else len(types.c[k][1] if types.c[k][0] == "bytes" else types.c[k]) for k in types.order]))
        found = list(pool.map(lambda i: probe(i, cases[i]), range(len(chosen))))
        slow = [i for i, got in enumerate(found) if not got and took[i] > PROBE_SECONDS and cases[i] > DEVICE_CASES]  # it works on a lot of memory: fewer inputs also tell a lot
        for i, got in zip(slow, pool.map(lambda i: probe(i, DEVICE_CASES), slow)):
            if got:
                found[i], cases[i] = got, DEVICE_CASES
        rare = [i for i, got in enumerate(found) if got and got[0] >= 0 and got[1] < ENOUGH and cases[i] == CASES and chosen[i][0] not in empty and took[i] < 2]  # hard to reach: try many more inputs
        for i, got in zip(rare, pool.map(lambda i: probe(i, CASES * 10), rare)):
            if got and got[1] > found[i][1]:
                found[i], cases[i] = got, CASES * 10
        shape = shape_.result()
    tick("tried")
    _name_lines(found, lambda i: begin.get(f"C_{chosen[i][0]}", 0), [clang.parent / "llvm-symbolizer.exe"], jobs[0], root, work)
    auto, seen, inside = [], set(), set()
    ran = [{h + begin[f"C_{name}"] for h in got[3]} if got else set() for (name, *_), got in zip(chosen, found)]
    for i, ((name, sig, used, _), got) in enumerate(zip(chosen, found)):
        if got and got[0] < 0:
            manual[name] = "the original does not give the same result twice"
            if os.environ.get("ROM2RUST_TIMES"):
                print("  " + got[2])
        elif not got or got[0] < ENOUGH:
            manual[name] = "random inputs do not get through the original" + (f": {got[2]}" if got and got[2] else f": {fell[i]}" if not got and i in fell else "")
        elif "stops with its own error" in got[2] and len(of[name] & ran[i]) < .9 * len(of[name]):  # hardly anything behind the error was compared
            manual[name] = f"random inputs do not get through the original: {got[2]}. Describe valid ones in the folder inputs, see the README"
        elif not got[1] and name not in empty and name not in idle(inputs) and not of[name] <= ran[i]:  # doing nothing is right when every branch was tried
            manual[name] = "random inputs never made the original do anything"
        else:
            auto.append((i, name, sig))
            inside |= set(used["seen"])
            seen |= ran[i]
    for name in list(manual):  # a private helper counts as compared when a compared function runs it
        if src.bodies[name].get("storageClass") == "static" and name in inside and (not of[name] or of[name] & seen):
            inner[name] = manual.pop(name)
    tried = of
    every_mark = set().union(*tried.values()) if tried else set()
    low = {n: round(100 * len(m & seen) / len(m)) for n, m in tried.items() if m and n not in manual and len(m & seen) < len(m)}
    must = {name: must[name] if name in must else src.names(name) for name in manual}
    stem = re.sub(r"\W", "_", Path(file).stem)
    # The Rust name of each function that lives outside this card. Private ones of another card get the file's name in front: two files can use the same one.
    home = lambda f: re.sub(r"\W", "_", Path(_at(src.bodies[f])[0]).stem)  # a private function in a header belongs to the header
    alias = {f: f"{home(f)}__{f}" if src.bodies[f].get("storageClass") == "static" else f for f in elsewhere}
    # A function that takes any number of arguments becomes one Rust function for each kind of call, such as Print__ppi4.
    kinds = lambda sig: "".join({"ptr": "p", "int": "i", "enum": "i4", "float": "f"}.get(t[0], "x") + (str(t[1]) if t[0] == "int" else "") for _, t, _ in sig[0])
    variants, used_as = {}, {m[1]: re.findall(r": ([^:]+?)(?:, |$)", m[2].replace("::", "\0")) for m in re.finditer(r"^pub [^\n]*?\bfn (\w+__\w+)\(([^\n]*?)\)(?: ->[^\n]*)? \{$", calls, re.M)}
    for f in fakes:
        for sig in [signature(types, src.protos[f], shape) for shape in src.shapes.get(f, {})] if src.protos[f].get("variadic") else ():
            takes = [types.rust(t).replace("::", "\0") for _, t, _ in sig[0]]
            for i in range(1, 99):  # *mut i8 and *const u8 are both a p: the second one gets a number. Other cards may have used the name already.
                name = f"{f}__{kinds(sig)}" + (f"_{i}" if i > 1 else "")
                if used_as.setdefault(name, takes) == takes:
                    break
            variants.setdefault(f, {})[name] = sig
        if src.protos[f].get("variadic"):
            variants.setdefault(f, {})
    words = list(dict.fromkeys(x["value"] for n in mine for x in _walk(src.bodies[n]["inner"]) if x["kind"] == "StringLiteral" and x["value"].startswith('"')))
    rename = {g: f"{g}__{stem}" for g in globals_ if g in src.private and g in private_names(root)}
    must = {f: [rename.get(n, n) for n in names] for f, names in must.items()}
    constants, code = _constants(base, main, unit, root, lines, work, prepare), _c_code(main, src, mine)
    _switches(base, unit, root, work, code)
    macros = _macros(base, unit, root, "\n".join(x for _, x in code.values()), {w for w, _, _ in constants}, _taken_back(main, lines))
    written = _written_out(base, root, work, main, code, macros)
    places = []
    if own & set(src.fixed):
        said = "\n".join([re.sub(r"/\*.*?\*/|//[^\n]*|\"(?:\\.|[^\"\\\n])*\"", " ", x, flags=re.S) for _, x in code.values()] + [m.split(" ", 2)[-1] for m in macros])
        plain = {m[1] for m in (re.match(r"#define (\w+) ", x) for x in macros) if m} | {w for w, _, _ in constants if w.isidentifier()}
        names = [w for w in dict.fromkeys(re.findall(r"\b[A-Za-z_]\w+\b", said)) if w in plain]
        names += [w for w in dict.fromkeys(re.sub(r"\s+", " ", x) for x in re.findall(r"\b[A-Z][A-Z0-9_]+\([A-Za-z0-9_ +*-]*\)", said.split("#define")[0])) if any(m.startswith(f"#define {w.split('(')[0]}(") for m in macros)]
        places = _places(base, root, work, prepare, names, src.fixed)
    return {"beside": sorted(w for w in wanted_ if w not in fakes and w in src.protos), "src": src, "code": code, "places": places, "macros": macros, "written": written, "auto": auto, "rename": rename, "unit": unit.relative_to(root).as_posix(), "manual": manual, "inner": inner, "must": must, "cases": {i: cases[i] for i, *_ in auto}, "named": known_fns, "elsewhere": elsewhere, "alias": alias, "variants": variants, "own": own, "kept": {g: src.kept[g] for g in kept}, "words": words,
            "all": mine, "exports": {f"{stem}__{f}" if src.bodies[f].get("storageClass") == "static" else f: f for f in mine}, "heads": {n: signature(types, src.bodies[n]) for n in (*manual, *inner) if _plain_signature(types, src.bodies[n])}, "narrow": _narrow(base, main, source, root, lines, bool(src.fixed)), "types": types,
            "shape": [{k: v[j] for k, v in zip(types.order, shape or [])} for j in range(4)], "globals": globals_, "tables": src.tables, "constants": constants, "fakes": fakes, "fixed": src.fixed,
            "coverage": round(100 * len(every_mark & seen) / len(every_mark)) if every_mark else None, "low": low}


TEST = """// Written by the pipeline: runs the ORIGINAL C and your Rust on the same random inputs and compares every byte.
// Do not edit: it is written again before every check. When something differs, fix the Rust in src/{module}.rs.
#![allow(non_snake_case, non_camel_case_types, unused)]
use ::{crate}::{{c_calls, c_globals, c_types, {module} as code}};
use std::ffi::{{c_char, c_int, c_void, CStr}};
use std::sync::{{Mutex, PoisonError}};
use std::panic::{{catch_unwind, AssertUnwindSafe}};
unsafe extern "system" {{
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(library: *mut c_void, name: *const c_char) -> *mut c_void;
}}
type Port = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
fn original(name: &CStr) -> *mut c_void {{
    unsafe {{
        let library = LoadLibraryA(concat!(env!("CARGO_MANIFEST_DIR"), "/original/{dll}\\0").as_ptr().cast());
        assert!(!library.is_null(), "original/{dll} is missing. Run the rom2rust original command for this card again.");
        let found = GetProcAddress(library, name.as_ptr());
        assert!(!found.is_null());
        found
    }}
}}
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(()); // the original keeps its globals in one place
fn connect() {{
    let global: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe {{ std::mem::transmute(original(c"rom2rust_global")) }};
    let fake: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe {{ std::mem::transmute(original(c"rom2rust_fake")) }};
    let named: unsafe extern "C" fn(c_int) -> *mut c_void = unsafe {{ std::mem::transmute(original(c"rom2rust_named_at")) }};
    let pair: unsafe extern "C" fn(usize, *mut c_void) = unsafe {{ std::mem::transmute(original(c"rom2rust_pair")) }};
    unsafe {{
        c_calls::connect("", std::ptr::null_mut()); // from now on this is a test
{binds}
    }}
}}
fn compare(which: c_int, cases: c_int, port: Port) {{
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    connect();
    let mut report = vec![0u8; 3000];
    let run: unsafe extern "C" fn(c_int, c_int, Port, *mut u8, c_int, *mut c_int) -> c_int = unsafe {{ std::mem::transmute(original(c"rom2rust_run")) }};
    let compared = unsafe {{ run(which, cases, port, report.as_mut_ptr(), 3000, std::ptr::null_mut()) }};
    let text = CStr::from_bytes_until_nul(&report).unwrap().to_string_lossy();
    assert!(compared >= 0, "{{text}}");
    assert!(compared >= {enough}, "too few inputs were compared: {{compared}}");
    println!("{{compared}} inputs compared, all the same");
}}
{sizes}{tests}"""


def rust_test(plan: dict, crate: str, module: str, dll: str, calls: str = "") -> str:
    """calls: the text of c_calls.rs."""
    types, tests, checks = plan["types"], [], []
    for i, k in enumerate(types.order):
        name = "c_types::" + types.name(k)
        checks.append(f'    assert_eq!(std::mem::size_of::<{name}>() as c_int, size({i}), "size of {types.name(k)}");')
        for j, (f, _, bits) in enumerate([] if types.c[k] is None or types.c[k][0] == "bytes" else types.c[k]):
            if not bits:
                checks.append(f'    assert_eq!(std::mem::offset_of!({name}, {ident(f)}) as c_int, offset({i}, {j}), "position of {types.name(k)}.{f}");')
    sizes = ""
    if checks:
        sizes = ('#[test]\nfn types_match_the_original() {\n    let size: unsafe extern "C" fn(c_int) -> c_int = unsafe { std::mem::transmute(original(c"rom2rust_size")) };\n'
                 '    let offset: unsafe extern "C" fn(c_int, c_int) -> c_int = unsafe { std::mem::transmute(original(c"rom2rust_offset")) };\n    unsafe {\n' + "\n".join("    " + x for x in checks) + "\n    }\n}\n")
    for i, name, (params, ret, _) in plan["auto"]:
        fields = " ".join(f"{ident(p)}: {types.rust(t, 'c_types::')}," for p, t, _ in params)
        keep = f"(ret as *mut {types.rust(ret, 'c_types::')}).write_unaligned(v);" if ret[0] != "void" else ""
        kind = "" if ret[0] == "void" else ": " + types.rust(ret, "c_types::")
        more = " let more = *(a.rom2rust_more as *const [u64; 8]);" if any(p == "rom2rust_more" for p, _, _ in params) else ""  # on the stack, where C keeps them
        tests.append(f"""#[test]
fn {ident(name)}() {{
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Args {{ {fields} }}
    unsafe extern "C" fn call(args: *mut c_void, ret: *mut c_void) -> c_int {{
        let done = catch_unwind(AssertUnwindSafe(|| unsafe {{
            let a = *(args as *const Args);{more}
            let v{kind} = code::{ident(name)}({', '.join('a.' + ident(p) if p != 'rom2rust_more' else 'more.as_ptr() as *mut i8' for p, _, _ in params)});
            {keep}
        }}));
        done.is_err() as c_int
    }}
    compare({i}, {plan["cases"][i]}, call);
}}
""")
    alias = lambda f: ident(plan["alias"].get(f, f))
    binds = [f"        c_globals::{ident(plan["rename"].get(g, g))}.bind(global({i}).cast());" for i, g in enumerate(plan["globals"]) if g in plan["own"]]
    for i, f in enumerate(plan["fakes"]):
        if f in plan["own"]:
            for x in plan["variants"].get(f, [alias(f)]):
                binds += [f"        c_calls::connect(\"{x}\", fake({i}));", f"        pair(c_calls::{x} as *const () as usize, fake({i}));"]
    for i, f in enumerate(plan["named"]):
        if f in plan["elsewhere"]:
            binds += [f"        c_calls::connect(\"{alias(f)}\", named({i}));", f"        pair(c_calls::{alias(f)} as *const () as usize, named({i}));"]
        elif f in plan["all"]:
            binds += [f"        c_calls::connect(\"={ident(f)}\", named({i}));", f"        pair(code::{ident(f)} as *const () as usize, named({i}));"]  # with `=` it is only for is_it: calls go to the port
            if m := re.search(rf'^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\([^{{]*\{{\n(?:(?!^\}}).*\n)*?    crate::{module}::{re.escape(ident(f))}\(', calls, re.M):  # other files call it here, and tables.one_address uses this too
                binds.append(f"        pair(c_calls::{m[1]} as *const () as usize, named({i}));")
    return TEST.format(binds="\n".join(binds), enough=ENOUGH, crate=crate, module=module, dll=dll, sizes=sizes, tests="".join(tests))


STUB_HEAD = """//! Port of FILE. The original C of each function stands above it. Translate exactly that C, one function after the other, and replace
//! one todo! line at a time. Never write this file again as a whole, never work from a function's name, and never make up a constant:
//! every constant the C uses is listed below. Keep each name, argument and return type: the comparison calls them.
//! You may add your own safe functions and call them from these.
//!
//! C rules that Rust does not share:
//! - u8, i8, u16, i16 and bit fields become i32 BEFORE any maths, comparison or shift. Write (x as i32), so a - b can be negative.
//! - Only u32 and u64 maths is unsigned, and it wraps: use wrapping_add, wrapping_sub, wrapping_mul.
//! - (u32)(x << n) >> m is a shift without sign: ((x << n) as u32 >> m) as i32.
//! - Assigning to a smaller type cuts it: use `as`.
//! - A function pointer is a usize here. Store one with `Name as usize`. Call one with
//!   std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u8)>(address)(argument), with its real argument types.
//! - &gArray[i] is only an address in C, even when i is one past the end. Write (gArray.get() as *mut Item).add(i as usize), never [i].
#![allow(non_snake_case, non_camel_case_types, unsafe_op_in_unsafe_fn, unused)]
use crate::{c_calls::*, c_globals::*, c_types::*};
"""


def _place(name: str, item: str) -> str:
    """One line about a global: its Rust type, and what is different from the C."""
    if not (m := re.search(r": Global<(.*)> =", item)):
        return ""
    c, notes = re.match(r"/// C: (.*)", item)[1], []
    if was := re.search(r", (\w+) of \S+$", c):
        notes.append(f"{was[1]} in the C")
    if len(sizes := re.findall(r"\[(\d*)\]", c)) > 1 and all(sizes[1:]) and m[1].startswith("["):
        at = "abcdefgh"[:len(sizes)]
        steps = [str(math.prod(map(int, sizes[i + 1:]))) for i in range(len(sizes) - 1)]
        notes.append(f"one flat array here: item {''.join(f'[{x}]' for x in at)} of the C is number " + " + ".join([*(f"{x} * {s}" for x, s in zip(at, steps)), at[-1]]))
    return f"//   {name}.get(): *mut {m[1]}" + (f"   // {'; '.join(notes)}" if notes else "")


def rust_stubs(plan: dict, file: str) -> str:
    types, out, items = plan["types"], [STUB_HEAD.replace("FILE", file)], shared_items(plan)
    alias = lambda f: ident(plan["alias"].get(f, f))
    if own := [g for g in plan["globals"] if g not in plan["tables"] and g in plan["own"]]:
        out.append("// Globals of the original: use gName.get(), a pointer to the value. Here: " + ", ".join(plan["rename"].get(g, g) for g in own))
        out += [x for g in own for n in [plan["rename"].get(g, g)] if (x := _place(n, items["c_globals.rs"].get(n, "")))]
        out.append("")
    for g in plan["own"] & set(plan["fixed"]):
        at, _, name = plan["fixed"][g]
        out.append(f"// The console's memory at {at:#x} ({name}) is {g} in c_globals.rs, as 16-bit items. Never use the address itself: it does not exist on Android.\n")
    if plan["places"]:
        out[-1] = out[-1].rstrip("\n")
        out += [f"//   {x}" for x in plan["places"]] + [""]
    for g, (f, v, _) in plan["kept"].items():
        if g in plan["own"]:
            out.append(f"// The static variable {v} inside {f} is {g} in c_globals.rs. Keep it there, not in a Rust static.\n")
    if plan["tables"] & plan["own"]:
        out.append("// Constant tables of the original. Use sName.get(), never make your own copy: " + ", ".join(sorted(plan["rename"].get(g, g) for g in plan["tables"] & plan["own"])))
        out += [x for n in sorted(plan["rename"].get(g, g) for g in plan["tables"] & plan["own"]) if (x := _place(n, items["c_globals.rs"].get(n, "")))]
        out.append("")
    given = "\n".join(items["c_types.rs"].values())
    if rows := [(w, t, v) for w, t, v in plan["constants"] if not re.search(rf"\bpub const {re.escape(w)}:", given)]:
        out.append("// Constants of the original, worked out by the compiler. Do not change them.")
        out += [f"const {w}: {t} = {v};" if w.isidentifier() else f"// {w} is {v}" for w, t, v in rows]
        out.append("")
    if plan["narrow"]:
        out.append(f"// 32-BIT POINTERS: line {', '.join(map(str, plan['narrow']))} of the original keeps a pointer in 32 bits. Android's pointers have 64.\n"
                   "// Use to_32(pointer), which gives a u32, and from_32::<Item>(value as usize), which gives the pointer back. They remember the full address.\n"
                   "// A pointer made from an i32 repeats the sign bit: write from_32::<Item>((value as i32) as usize), not (value as u32) as usize.\n")
    if calls := [x for f in (*plan["fakes"], *plan["elsewhere"]) if f in plan["own"] or f in plan["elsewhere"] for x in plan["variants"].get(f, [alias(f)])]:
        out.append("// Functions from other files or cards: call them by name, they are in c_calls.rs. Do not port them here: " + ", ".join(calls))
        out += [f"//   {m[1]}" for x in calls if (m := re.search(r"\bfn (.*) \{", items["c_calls.rs"].get(x.removeprefix("r#"), "")))]
        out.append("// They are ready to call, also when their own card is not done. In the test they give the same answers as in the original.\n")
    if plan["written"]:
        out.append("// What these macro calls of the original mean, written out by the compiler. Use exactly these numbers:")
        out += [f"//   {k} => {_ready_calls(v, plan['variants'])}" for k, v in plan["written"]] + [""]
    if plan["macros"]:
        out.append("// Macros of the original that are used here:")
        out += [f"//   {x}" for x in plan["macros"]] + [""]
    if plan["words"]:
        out.append("// Text the original passes on, exactly. Use it as c\"...\".as_ptr().cast(), because Android has another type for text than this PC: " + ", ".join(plan["words"][:20]) + "\n"
                   "// Where the original passes __builtin_return_address(0), pass std::ptr::null().\n")

    def original(name: str) -> str:
        line, text = plan["code"].get(name, (0, ""))
        return f"// The original, line {line}:\n" + "".join(f"//   {x}".rstrip() + "\n" for x in text.split("\n")) if text else ""
    for _, name, (params, ret, _) in plan["auto"]:
        args = ", ".join(f"{ident(p)}: {types.rust(t)}" for p, t, _ in params)
        out.append(f"{original(name)}pub unsafe extern \"C-unwind\" fn {ident(name)}({args}){'' if ret[0] == 'void' else ' -> ' + types.rust(ret)} {{\n    todo!(\"port {name}\")\n}}\n")
    for name, (params, ret, _) in plan["heads"].items():
        args = ", ".join(f"{ident(p)}: {types.rust(t)}" for p, t, _ in params)
        why = f"NOT COMPARED with the original: {plan['manual'][name]}. Port every line and test it yourself." if name in plan["manual"] else "Compared through the functions that call it."
        out.append(f"// {why}\n{original(name)}"
                   f"pub unsafe extern \"C-unwind\" fn {ident(name)}({args}){'' if ret[0] == 'void' else ' -> ' + types.rust(ret)} {{\n    todo!(\"port {name}\")\n}}\n")
    return "\n".join(out)


THEIRS = """/// The function `name`, which is at `own` here, for a function that a test runs in the original. In the real program there is only this one.
pub fn theirs(name: &str, own: usize) -> usize { stand_in(name).or_else(|| stand_in(&format!("={name}"))).unwrap_or(own) }"""
IS_IT = """/// Is this place the function `name`, which is at `own` here? In a test, a table of the original holds the place of the original function.
pub fn is_it(place: usize, name: &str, own: usize) -> bool { place == own || stand_in(name) == Some(place) || stand_in(&format!("={name}")) == Some(place) }"""
LOW = """/// The original keeps some pointers in 32 bits. Here they have 64. Every 16 MB of our memory that such a pointer leads to gets a number of its own, 0x10 to 0xFF,
/// which takes the place of the upper bits, so two places never look the same. In a test the original only cuts them off, so there these two only convert.
static PLACES: [std::sync::atomic::AtomicUsize; 256] = [const { std::sync::atomic::AtomicUsize::new(0) }; 256];
pub fn testing() -> bool { !STAND_INS.read().unwrap().is_empty() }
const OWN: usize = 0xE000_0000;
/// For a saved state.
pub fn places() -> &'static [std::sync::atomic::AtomicUsize; 256] { &PLACES }
pub fn to_32<T>(p: *const T) -> u32 {
    use std::sync::atomic::Ordering::*;
    let at = p as usize;
    if at <= u32::MAX as usize || testing() { return at as u32; }
    // The program itself is at another place each time it runs, so a number that is in a saved state counts from its beginning.
    let (begin, long) = crate::c_globals::program();
    if at.wrapping_sub(begin) < long && long < OWN { return (OWN + at - begin) as u32; }
    let place = at >> 24;
    let mut i = 0x10;
    while i < OWN >> 24 {
        let there = PLACES[i].load(Acquire);
        if there == place { return (i << 24 | at & 0xFF_FFFF) as u32; }
        if there == 0 {
            // The next one too, because the program may go on from here.
            if PLACES[i].compare_exchange(0, place, AcqRel, Acquire).is_ok() { let _ = PLACES[i + 1].compare_exchange(0, place + 1, AcqRel, Acquire); }
            continue;
        }
        i += 1;
    }
    panic!("too many places in memory for 32-bit addresses")
}
pub fn from_32<T>(v: usize) -> *mut T {
    let low = v as u32 as usize;
    if low >> 12 == 0 || testing() { return v as *mut T; }
    if low >= OWN { let (begin, long) = crate::c_globals::program(); if low - OWN < long { return (begin + low - OWN) as *mut T; } }
    match PLACES[low >> 24].load(std::sync::atomic::Ordering::Acquire) { 0 => v as *mut T, place => (place << 24 | low & 0xFF_FFFF) as *mut T }
}"""

ARM = """/// Where the chip of the GBA goes on, a PC stops or gives another answer. Division by 0 gives the biggest number there is (the smallest for a negative one),
/// also for the remainder: that is what the library of the GBA's compiler answers. Shifting by 32 or more leaves nothing, or only the sign.
/// The original in a test runs on a PC, so there shifts and halves are those of the PC.
pub trait Whole: Copy { fn over(self, by: Self) -> Self; fn rest(self, by: Self) -> Self; fn left(self, by: u32) -> Self; fn right(self, by: u32) -> Self; }
macro_rules! whole { ($($t:ty: $past:expr),*) => { $(impl Whole for $t {
    #[inline] fn over(self, by: Self) -> Self { if by != 0 { self.wrapping_div(by) } else if self > 0 { <$t>::MAX } else if self == 0 { 0 } else { <$t>::MIN } }
    #[inline] fn rest(self, by: Self) -> Self { if by != 0 { self.wrapping_rem(by) } else { self.over(by) } }
    #[inline] fn left(self, by: u32) -> Self { if by < <$t>::BITS { self << by } else if testing() { self.wrapping_shl(by) } else { self.checked_shl(by & 255).unwrap_or(0) } }
    #[inline] fn right(self, by: u32) -> Self { if by < <$t>::BITS { self >> by } else if testing() { self.wrapping_shr(by) } else { self.checked_shr(by & 255).unwrap_or_else(|| $past(self)) } }
})* } }
whole!(u32: |_| 0, u64: |_| 0, i32: |x: i32| x >> 31, i64: |x: i64| x >> 63);
pub fn arm_div<T: Whole>(a: T, by: T) -> T { a.over(by) }
pub fn arm_rem<T: Whole>(a: T, by: T) -> T { a.rest(by) }
pub fn arm_shl<T: Whole>(a: T, by: u32) -> T { a.left(by) }
pub fn arm_shr<T: Whole>(a: T, by: u32) -> T { a.right(by) }
/// The lower half of an address, kept in a number with a sign. Only a small half (as the GBA has by chance) survives the sign, so it goes.
pub fn low_half(v: i16) -> i32 { if testing() { v as i32 } else { v as u16 as i32 } }"""


HEADS = {
    "c_types.rs": "//! C types written by the pipeline, with the exact layout of the original. Do not edit.\n#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals, unused)]\n",
    "c_globals.rs": """//! The original's global variables, written by the pipeline. Do not edit.
//! `gName.get()` points to the value. It starts as zeros here; a test connects it to the original's own memory.
#![allow(non_snake_case, non_upper_case_globals, unused)]
use crate::c_types::*;
use std::sync::atomic::{AtomicPtr, Ordering};
/// Every variable that exists: where it is, its room, and its `Global`.
static MADE: std::sync::Mutex<Vec<(usize, usize, usize)>> = std::sync::Mutex::new(Vec::new());
/// When the console restarts: these variables are zeros again. Nobody may use one meanwhile.
pub unsafe fn fresh() { for (at, size, _) in MADE.lock().unwrap().iter() { unsafe { std::ptr::write_bytes(*at as *mut u8, 0, *size); } } }

/// Variables (0) and the original's tables (1) lie at these places, so that a saved state of the game also fits when the program runs again.
pub const PLACES: [usize; 2] = [0x10_0000_0000, 0x10_4000_0000];
const MOST: usize = 0x1000_0000;
const STEP: usize = 1 << 20;
/// Where it is (1: somewhere else was free, not here), how much is used, and how much is open for use.
static ROOMS: std::sync::Mutex<[(usize, usize, usize); 2]> = std::sync::Mutex::new([(0, 0, 0); 2]);
#[cfg(windows)]
unsafe fn hold(at: usize, open: usize) -> bool {
    unsafe extern "system" { fn VirtualAlloc(at: usize, size: usize, how: u32, access: u32) -> usize; }
    unsafe { if open == 0 { VirtualAlloc(at, MOST, 0x2000, 1) == at } else { VirtualAlloc(at, open, 0x1000, 4) != 0 } }
}
#[cfg(not(windows))]
unsafe fn hold(at: usize, open: usize) -> bool {
    unsafe extern "C" { fn mmap(at: usize, size: usize, access: i32, how: i32, file: i32, from: i64) -> usize; fn munmap(at: usize, size: usize) -> i32; }
    if open != 0 { return true; }
    // New memory that costs nothing until it is used, only if nothing is there.
    let got = unsafe { mmap(at, MOST, 3, 0x10_4022, -1, 0) };
    if got != at && got != usize::MAX { unsafe { munmap(got, MOST); } }
    got == at
}
/// New room, all zeros, that is never given back.
pub fn room(size: usize, align: usize, which: usize) -> *mut u8 {
    let mut all = ROOMS.lock().unwrap();
    let r = &mut all[which];
    if r.0 == 0 { r.0 = if unsafe { hold(PLACES[which], 0) } { PLACES[which] } else { 1 }; }
    let to = r.1 + (size.max(1) + 15 & !15);
    if r.0 > 1 && align <= 16 && to <= MOST && opened(r, to) {
        let at = r.0 + r.1;
        r.1 = to;
        return at as *mut u8;
    }
    r.0 = 1;
    drop(all);
    let layout = std::alloc::Layout::from_size_align(size.max(1), align.max(16)).unwrap();
    // Safety: the size is not 0.
    let new = unsafe { std::alloc::alloc_zeroed(layout) };
    if new.is_null() { std::alloc::handle_alloc_error(layout) }
    new
}
fn opened(r: &mut (usize, usize, usize), to: usize) -> bool {
    if to <= r.2 { return true; }
    let end = to.next_multiple_of(STEP);
    if !unsafe { hold(r.0 + r.2, end - r.2) } { return false; }
    r.2 = end;
    true
}
/// How much of the two places is used. None: one of them was taken, so nothing has a fixed place.
pub fn used() -> Option<[usize; 2]> { let r = ROOMS.lock().unwrap(); (r[0].0 > 1 && r[1].0 != 1).then_some([r[0].1, r[1].1]) }
/// Which variables exist, for a saved state.
pub fn made() -> Vec<(usize, usize, usize)> { MADE.lock().unwrap().clone() }
/// From now on only these variables exist, in the first `used` bytes. The others are made anew when they are asked for. Nobody may use one meanwhile.
pub unsafe fn remade(list: Vec<(usize, usize, usize)>, used: usize) -> bool {
    let mut rooms = ROOMS.lock().unwrap();
    if rooms[0].0 <= 1 || used > MOST || !opened(&mut rooms[0], used) { return false; }
    let before = std::mem::replace(&mut rooms[0].1, used);
    let mut now = MADE.lock().unwrap();
    // Safety: each of these is a `Global`, which is only a pointer, and the memory behind the used part is ours.
    unsafe {
        if before > used { std::ptr::write_bytes((rooms[0].0 + used) as *mut u8, 0, before - used); }
        for m in now.iter() { (*(m.2 as *const AtomicPtr<u8>)).store(std::ptr::null_mut(), Ordering::Release); }
        for m in &list { (*(m.2 as *const AtomicPtr<u8>)).store(m.0 as *mut u8, Ordering::Release); }
    }
    *now = list;
    true
}
/// Where this program itself is in memory: its beginning and its length. That is another place each time it runs.
pub fn program() -> (usize, usize) {
    static IT: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    *IT.get_or_init(|| unsafe {
        #[cfg(windows)]
        {
            unsafe extern "system" { fn GetModuleHandleW(name: *const u16) -> usize; }
            let at = GetModuleHandleW(std::ptr::null());
            let head = at + *((at + 0x3C) as *const u32) as usize;
            (at, *((head + 0x50) as *const u32) as usize)
        }
        #[cfg(not(windows))]
        {
            #[repr(C)] struct Found { file: *const i8, at: usize, name: *const i8, there: usize }
            unsafe extern "C" { fn dladdr(at: usize, to: *mut Found) -> i32; }
            let mut f = Found { file: std::ptr::null(), at: 0, name: std::ptr::null(), there: 0 };
            if dladdr(program as *const () as usize, &mut f) == 0 { return (0, 0); }
            let parts = f.at + *((f.at + 0x20) as *const u64) as usize;
            let (each, count) = (*((f.at + 0x36) as *const u16) as usize, *((f.at + 0x38) as *const u16) as usize);
            let end = (0..count).map(|i| parts + i * each).filter(|p| *(*p as *const u32) == 1).map(|p| (*((p + 0x10) as *const u64) + *((p + 0x28) as *const u64)) as usize).max();
            (f.at, end.unwrap_or(0))
        }
    })
}

#[repr(transparent)]
pub struct Global<T>(AtomicPtr<T>);
impl<T> Global<T> {
    /// C programs read and write past the end of their lists, like item 255 for "none" of a list with 64. On the console that reached other memory without harm.
    /// Here larger variables have room of their own behind them for that.
    const ROOM: usize = { let n = size_of::<T>(); if n < 256 { n } else if n < 0x8000 { 4 * n } else { n + 0x18000 } };
    pub const fn new() -> Self { Self(AtomicPtr::new(std::ptr::null_mut())) }
    pub fn bind(&self, at: *mut T) { self.0.store(at, Ordering::Release) }
    pub fn get(&self) -> *mut T {
        let at = self.0.load(Ordering::Acquire);
        if !at.is_null() { return at; }
        // These are plain C values, for which all zeros is what C starts with.
        let new = room(Self::ROOM, align_of::<T>(), 0).cast::<T>();
        match self.0.compare_exchange(std::ptr::null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => { MADE.lock().unwrap().push((new as usize, Self::ROOM, self as *const Self as usize)); new }
            Err(other) => other,
        }
    }
}
""",
    "c_calls.rs": """//! Functions the ported code calls in other files, written by the pipeline. Do not edit.
//! A test connects them to stand-ins. In the real program they call the finished port.
#![allow(non_snake_case, unsafe_op_in_unsafe_fn, unused)]
use crate::c_types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::RwLock;
static STAND_INS: RwLock<BTreeMap<&'static str, usize>> = RwLock::new(BTreeMap::new());
pub fn connect(name: &'static str, to: *mut c_void) { STAND_INS.write().unwrap().insert(name, to as usize); }
fn stand_in(name: &str) -> Option<usize> { STAND_INS.read().unwrap().get(name).copied() }
""",
}


def shared_items(plan: dict) -> dict[str, dict[str, str]]:
    types, calls, found = plan["types"], {}, {}
    for g, (t, n, text, defined, _) in plan["globals"].items():
        if g not in plan["own"]:
            continue
        kind = types.rust(t) if n == 1 and ("[" not in text or "(*" in text and not _unsized(text)) else f"[{types.rust(t)}; {256 if _unsized(text) else n}]"  # 256: only the file that defines it knows the length
        own = plan["rename"].get(g, g)
        found[own] = f"/// C: {text}{f', {g} of ' + plan['unit'] if own != g else ''}\npub static {ident(own)}: Global<{kind}> = Global::new();"
    for f, (params, ret, _) in [*(kv for k, v in plan["fakes"].items() if k in plan["own"] for kv in plan["variants"].get(k, {k: v}).items()), *plan["elsewhere"].items()]:
        f = plan["alias"].get(f, f)
        kinds, names = [types.rust(t) for _, t, _ in params], [ident(p) for p, _, _ in params]
        back = "" if ret[0] == "void" else " -> " + types.rust(ret)
        calls[f] = (f"pub unsafe extern \"C-unwind\" fn {ident(f)}({', '.join(f'{n}: {k}' for n, k in zip(names, kinds))}){back} {{\n"
                    f"    if let Some(at) = stand_in(\"{f}\") {{\n        return std::mem::transmute::<usize, unsafe extern \"C\" fn({', '.join(kinds)}){back}>(at)({', '.join(names)});\n    }}\n"
                    f"    panic!(\"{f} is not ported yet\") // PORT {f}({', '.join(names)})\n}}")
    return {"c_types.rs": types.rust_items(*plan["shape"]) | {"c_at": C_AT}, "c_globals.rs": found, "c_calls.rs": calls | {"to_32": LOW, "is_it": IS_IT, "theirs": THEIRS} | ({"arm_div": ARM} if plan["fixed"] else {})}


NUMBERS = {f"{a}{b}" for a in "iu" for b in (8, 16, 32, 64)}
HEAD_OF = re.compile(r'^pub unsafe extern "C-unwind" fn ((?:r#)?\w+)\(([^\n]*)\)(?: -> ([^\n{]+?))? \{', re.M)


def _types_of(takes: str) -> list[str]:
    """Of `a: u8, b: *mut Task`: u8 and *mut Task."""
    return [x.split(": ", 1)[-1] for x in re.split(r", (?=(?:mut )?(?:r#)?\w+: )", takes) if x]


def join_ports(path: Path, ported: dict[str, tuple[str, str]]) -> None:
    """Point calls to functions that now have a port at that port."""
    text, files = path.read_text("utf-8"), {}

    def takes(module: str, name: str) -> tuple[list[str], str]:
        if module not in files:
            file = path.with_name(module + ".rs")
            files[module] = {m[1]: (_types_of(m[2]), m[3] or "") for m in HEAD_OF.finditer(file.read_text("utf-8"))} if file.is_file() else {}
        return files[module].get(ident(name), ([], ""))

    def join(m: re.Match) -> str:
        if (own := m[1].rpartition("__")[0]) in ported and m[1] not in ported:  # one kind of call to a function that takes any number of arguments
            module, name = ported[own]
            wants, given = takes(module, name)[0], [x for x in m[2].split(", ") if x]
            if len(wants) > len(given) + 1 or not re.search(rf"\bfn {re.escape(ident(name))}\([^\n]*\brom2rust_more: ", path.with_name(module + ".rs").read_text("utf-8")):
                return m[0]
            n = len(wants) - 1
            return f"    {{ let more = [{', '.join([f'{x} as u64' for x in given[n:]] + ['0'])}]; crate::{module}::{ident(name)}({', '.join([*given[:n], 'more.as_ptr() as *mut i8'])}) }} // PORT {m[1]}({m[2]})"
        if m[1] not in ported:
            return m[0]
        module, name = ported[m[1]]
        (wants, gives), given = takes(module, name), [x for x in m[2].split(", ") if x]
        head = next(iter(HEAD_OF.finditer(text, text.rfind("\n// ITEM ", 0, m.start()), m.start())), None)
        have, back = (_types_of(head[2]), head[3] or "") if head else ([], "")
        if len(given) == len(wants) == len(have):  # one file says `s8 Index();` and the function itself is a u8: C turns one into the other
            given = [f"{x} as {b}" if a != b and {a, b} <= NUMBERS else x for x, a, b in zip(given, have, wants)]
        return f"    crate::{module}::{ident(name)}({', '.join(given)})" + (f" as {back}" if back != gives and {back, gives} <= NUMBERS else "")
    new = re.sub(r'^    panic!\("\w+ is not ported yet"\) // PORT (\w+)\((.*)\)$', join, text, flags=re.M)
    if new != text:
        path.write_text(new, "utf-8", newline="\n")


def part_ports(path: Path, module: str, exports: dict[str, str]) -> None:
    """The opposite of join_ports, for a port that is taken out."""
    text = new = path.read_text("utf-8")
    for alias, name in exports.items():
        new = re.sub(rf"^    \{{ let more = .*; crate::{module}::{re.escape(ident(name))}\(.*\) \}} // PORT (\w+)(\(.*\))$", r'    panic!("\1 is not ported yet") // PORT \1\2', new, flags=re.M)
        new = re.sub(rf"^    crate::{module}::{re.escape(ident(name))}\((.*)\)(?: as \w+)?$", lambda m: f'    panic!("{alias} is not ported yet") // PORT {alias}({re.sub(" as [iu][0-9]+", "", m[1])})', new, flags=re.M)
    if new != text:
        path.write_text(new, "utf-8", newline="\n")


def _any_length(declaration: str) -> str:
    """`extern struct Task gTasks[]` and `struct Task gTasks[16]` are the same array."""
    return re.sub(r"\s*\[\d*\]", "[]", declaration, count=1)


def _unnamed(item: str) -> str:
    """A function without the names of its parameters: one file may call it `u8 Step(u32);` and another `u8 Step(u32 idx)`."""
    head = re.search(r"^pub [^\n]*?\bfn (?:r#)?\w+\(([^\n]*)\)", item, re.M)
    for i, name in enumerate(re.findall(r"(?:^|, )(?:mut )?((?:r#)?\w+): ", head[1]) if head else ()):
        item = re.sub(rf"(?<![\w#]){re.escape(name)}\b", f"p{i}_", item)
    return item


def _unseen(item: str) -> str:
    """A global that is one pointer to a struct, without saying to which. The line above it, `/// C: ...`, has that."""
    return re.sub(r"(: Global<\*mut )(?:core::ffi::)?\w+(?=> =)", r"\1_", item) if item.startswith("/// C: struct ") else item


def add_items(path: Path, items: dict[str, str]) -> None:
    text = path.read_text("utf-8") if path.is_file() else HEADS[path.name]
    for name, item in items.items():
        if name == "rom2rust_real" and (path.parent / "c_data.rs").is_file():  # what a 32-bit pointer of a script stands for
            item = re.sub(r'panic!\("rom2rust_real is not ported yet"\).*', lambda _: "crate::c_data::real(" + re.search(r"fn rom2rust_real\((\w+)", item)[1] + ").cast()", item)
        if m := re.search(rf"^// ITEM {re.escape(name)}\n(.*?)\n// END\n", text, re.M | re.S):
            old, new = (x.split("\n")[0] for x in (m[1], item))
            if old != new and old.startswith("/// C: ") and _any_length(old) == _any_length(new) and "[]" in old + new:
                if "[]" not in new:  # this file knows the length
                    text = text[:m.start(1)] + item + text[m.end(1):]
            elif name == "bits" or old == new and ("[]" in new or old.startswith("/// Raw bytes") and re.findall(r"pub struct .*", m[1]) == re.findall(r"pub struct .*", item)):
                text = text[:m.start(1)] + item + text[m.end(1):]
            elif old.startswith("/// Raw bytes") and new.startswith("#[repr(C"):  # an older pipeline did not know the fields yet
                text = text[:m.start(1)] + item + text[m.end(1):]
            elif old != new and old.startswith("/// C: ") and new.startswith("/// C: ") and m[1].split("\n")[1:] == item.split("\n")[1:]:
                pass  # `void (*gNext)(void);` in one header and `Callback gNext;` in another
            elif old == new and _unseen(m[1]) == _unseen(item):  # a pointer to a struct that only one of the two files can look into
                if "c_void" not in item:
                    text = text[:m.start(1)] + item + text[m.end(1):]
            elif name in ("to_32", "is_it", "theirs", "arm_div"):  # not from the original but the pipeline's own. The whole program may have led it to its own parts: that stays
                if m[1] != item and "crate::" not in m[1]:
                    text = text[:m.start(1)] + item + text[m.end(1):]
            elif _unnamed(m[1]) != _unnamed(item) and "crate::port_" not in m[1]:
                raise RuntimeError(f"Two different C declarations are called {name}.")
        else:
            text += f"\n// ITEM {name}\n{item}\n// END\n"
    if not path.is_file() or path.read_text("utf-8") != text:
        path.write_text(text, "utf-8", newline="\n")
