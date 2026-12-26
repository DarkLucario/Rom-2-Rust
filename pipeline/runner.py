"""Does the cards by itself, with the local AI models: one function at a time, each compared with the original.

The model only ever sees the C of a function with what it needs to know, and only ever gives back the text of that function. This program puts the text in its
place, compiles it, compares it, and goes back with the difference. So a model cannot spoil a file, change a test, or say that something is done."""
from __future__ import annotations

import datetime
import functools
import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path
from urllib.error import HTTPError

from pipeline import batch, cards, common, history, leash, rom_calls, translate
from pipeline.cards import DATA, WORD
from pipeline.compare import ASK

FIRST = translate.FIRST
SECOND = "Qwen3.8-27B-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q4_K_M"  # slower, thinks first: for what the first one could not do
NONE, REST = "none", cards.REST  # `--models none`: only what needs no model
TRIES = (6, 4)  # for each function: the first model, the second
TEMPERATURE = 0.3
FREE = 10 << 30  # stop before the disk is full
BUILT = 8 << 30  # test programs of finished cards pile up, about 50 MB for each card
BATCH, LONG = 4500, 9000  # characters of C: what goes into one question, and what is written in parts
CARD_MINUTES = 60
WAITING = cards.WAITING
FORBIDDEN = re.compile(r"\bstd\s*::\s*(process|fs|net|env|os|io|thread)\b|\b(include|include_str|include_bytes|env|option_env|asm|global_asm)!|#\s*\[\s*(link|no_mangle|export_name|path)|\bextern\s+\"[^\"]*\"\s*\{|\b(todo|unimplemented)!")

SYSTEM = """You translate C functions of a game to Rust. Each function is then run next to the original C with thousands of inputs, and every byte must be the same.

How the Rust project works:
- A global variable is `gName.get()`: a raw pointer to it. Read a field with (*gMain.get()).field. When the global itself is a pointer, `*gName.get()` is the pointer it holds: (**gSaveBlock1Ptr.get()).money.
- Take one item of an array without indexing: *(gTasks.get() as *mut Task).add(i as usize). &gArray[i] in C is only an address, also one past the end.
- An array of arrays of the C is one flat array here: gGrid[a][b] with rows of 6 is *(gGrid.get() as *mut Item).add(a as usize * 6 + b as usize), and gGrid[a] alone, as an address, is (gGrid.get() as *mut Item).add(a as usize * 6).
- A type that is kept as raw bytes has positions, not fields: gShop.item.price, with item: usize inside such a type Shop, is (*((gShop.get() as *mut u8).add(Shop::item) as *mut Item)).price. A part inside it has its name in front: show->common.kind is *((show as *mut u8).add(TVShow::common_kind)), and an array there, show->common.data[i], is *((show as *mut u8).add(TVShow::common_data + i as usize)) for u8.
- memcpy(to, from, n) is std::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, n as usize). memset(to, v, n) is std::ptr::write_bytes(to as *mut u8, v as u8, n as usize).
- (*c_at(&raw const LIST, i as usize)) is item i of a list as in C, also past its end. Leave it where you find it.
- A Rust match never falls through to the next case. Where the C does (no break), repeat the code of the next case, or use a loop with if.
- A macro (#define) of the C does not exist in Rust. Write what it stands for. __FILE__ and __LINE__ become the text that is listed for it.
- A bit field is read with .name() and written with .set_name(value), both use i32. In a struct marked "Raw bytes" a field is a position: (p as *mut u8).add(Struct::field) as *mut u16, read and write it with read_unaligned and write_unaligned. Its bit fields: Struct::field.get(p), Struct::field.set(p, value).
- A function pointer is a usize. Store one with `Name as usize`, 0 is NULL. Call one with std::mem::transmute::<usize, unsafe extern "C-unwind" fn(u8)>(address)(argument), with its real argument types.
- C enums and bool values are plain numbers. FALSE is 0 and TRUE is 1.
- C fields called self, type, match and so on are self_ or r#type.
- Text is c"...".as_ptr().cast().

What the Rust compiler wants, and C does not:
- Every argument must have exactly the type of the function's first line. Constants are often i32: write FALSE as u8, FONT_NORMAL as u8, 0x214 as u16. Plain numbers such as 5 need no cast.
- An array global is a pointer to the whole array. Where a *mut u8 or *const u8 is wanted, write gStringVar1.get().cast(). A constant table the same: sTable.get().cast().
- An `if`, `else`, `while` or `for` always needs { }, also around one line. There is no `++`: write i = i.wrapping_add(1).
- Both sides of an operator need the same type: cast each side, for example (a as i32) >= MAX as i32.
- `return x as u8;` with the return type of the first line. Comparisons give a bool: (a == b) as u8.
- A local struct starts as std::mem::zeroed(). Its address is &raw mut x, or &mut x.
- An index in .add() is a usize.

C rules that Rust does not share:
- u8, i8, u16, i16 and bit fields become i32 BEFORE any maths, comparison or shift: write (x as i32), so a - b can be negative.
- u32 maths wraps: wrapping_add, wrapping_sub, wrapping_mul. i32 maths also overflows without an error: use the wrapping functions when numbers can be large.
- When one side is u32 and the other is int, both become u32, also in comparisons.
- Assigning to a smaller type cuts the value: use `as`. A right shift of an i32 keeps the sign.
- An argument cannot be changed in Rust. Begin with `let mut size = size;` when the C changes the argument size.
- p++ gives the OLD p and then moves it: `*p++ = a; *p-- = b;` writes a to item 0 and b to item 1, and p ends where it was. `*p++ != x` moves p also when it differs.
- `while (n-- != 0)` looks at the old n and subtracts every time, also the last: let old = n; n = n.wrapping_sub(1); if old == 0 { break; }
- A shift by more bits than the type has: use wrapping_shl and wrapping_shr.

An example. The C:
static bool8 PayAndShow(u8 taskId, u16 cost)
{
    struct Task *task = &gTasks[taskId];
    u8 *str = gStringVar4;

    if (gSaveBlock1Ptr->money < cost || !task->isActive)
        return FALSE;
    gSaveBlock1Ptr->money -= cost;
    task->data[1]++;
    if (gTasks[task->next].data[0] - cost > MAX_STEPS)
        *str++ = CHAR_SPACE;
    sWindowId = AddWindow(&sTemplates[cost % 4]);
    task->func = Task_Wait;
    return TRUE;
}
The Rust:
pub unsafe extern "C-unwind" fn PayAndShow(taskId: u8, cost: u16) -> u8 {
    let task = (gTasks.get() as *mut Task).add(taskId as usize);
    let mut str: *mut u8 = gStringVar4.get().cast();
    if (**gSaveBlock1Ptr.get()).money < cost as u32 || (*task).isActive == 0 {
        return FALSE as u8;
    }
    (**gSaveBlock1Ptr.get()).money = (**gSaveBlock1Ptr.get()).money.wrapping_sub(cost as u32);
    (*task).data[1] = (*task).data[1].wrapping_add(1);
    if (*(gTasks.get() as *mut Task).add((*task).next as usize)).data[0] as i32 - cost as i32 > MAX_STEPS as i32 {
        *str = CHAR_SPACE as u8;
        str = str.add(1);
    }
    *sWindowId.get() = AddWindow((sTemplates.get() as *const WindowTemplate).add((cost % 4) as usize)) as u8;
    (*task).func = Task_Wait as usize;
    TRUE as u8
}

Rules for the answer:
- Translate exactly the C you see, line by line, with its mistakes. Never work from the function's name.
- Keep the first line of each function exactly as given. The functions are unsafe: no unsafe blocks are needed.
- `<- YES in this program` beside an #if means: port that part. `<- NO` means: leave it out.
- Use the constants you are given by name. Never invent one, never copy a number from a test message.
- Call the functions that the C calls, in the same order and with the same arguments. They exist already.
- Answer with one ```rust block with the complete functions you were asked for, and nothing else. No `use` lines, no explanation, no tests."""


class Stop(Exception):
    """Ends the run. Everything so far is kept."""


# --- Rust text ---------------------------------------------------------------

def _mask(code: str) -> str:
    """The same text with comments, strings and characters blanked, so that brackets can be counted."""
    blank = lambda m: re.sub(r"[^\n]", " ", m[0])
    return re.sub(r'/\*.*?\*/|//[^\n]*|\b[bc]?r(#+)".*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\[^\n]{1,8}?|[^\'\\\n])\'', blank, code, flags=re.S)


ITEM = re.compile(r"(?:#\[[^\n]*\]\s*)*(?:pub(?:\([a-z ]+\))?\s+)?(?:(?:unsafe\s+|extern\s+|async\s+|const\s+)*(fn)|(static|const|use|type|struct|union|enum|impl|mod|trait|macro_rules!))\b\s*(?:mut\s+)?(?:r#)?(\w*)")


def items(code: str) -> list[tuple[str, str, str]]:
    """The top-level items of a Rust text: (kind, name, text). For functions, `text` is all of it."""
    mask, at, out = _mask(code), 0, []
    while m := ITEM.search(mask, at):
        k, depth, kind = m.end(), 0, m[1] or m[2]
        while k < len(mask):
            ch = mask[k]
            depth += (ch in "{([") - (ch in "})]")
            if ch == "}" and depth <= 0 and (kind == "fn" or mask[k + 1:].lstrip()[:1] != ";") or ch == ";" and depth <= 0:
                break
            k += 1
        else:
            break  # cut off
        out.append((kind, m[3], code[m.start():k + 1].strip()))
        at = k + 1
    return out


def _inside(text: str) -> str:
    """What is between the brackets of a function."""
    mask = _mask(text)
    depth = 0
    for k, ch in enumerate(mask):
        if ch == "{" and depth == 0 and mask.rfind("}") > k:
            return text[k + 1:mask.rindex("}")].strip("\n")
        depth += (ch in "([") - (ch in ")]")
    raise ValueError("not a function")


def _whole(text: str) -> bool:
    mask = _mask(text)
    return "{" in mask and mask.rstrip().endswith("}") and all(mask.count(a) == mask.count(b) for a, b in ("{}", "()", "[]"))


class Port:
    """The port file of one card: the stub, with the bodies written so far."""

    def __init__(self, stub: str):
        self.parts, at = [], 0  # text, or (name, comment with the C, first line)
        for m in re.finditer(r'((?:^//[^\n]*\n)*)^(pub (?:unsafe extern "C-unwind" )?fn (?:r#)?(\w+)\(.*?\{)\n    todo!\([^\n]*\)\n\}\n', stub, re.M | re.S):
            self.parts += [stub[at:m.start()], (m[3], m[1], m[2])]
            at = m.end()
        self.parts.append(stub[at:])
        self.head = self.parts[0]
        self.line = {p[0]: p[2] for p in self.parts if isinstance(p, tuple)}
        self.bodies: dict[str, str] = {}
        self.extra: dict[str, str] = {}
        self.globals = dict(re.findall(r"^//   (?:r#)?(\w+)\.get\(\): \*mut (.+?)(?:   // .*)?$", self.head, re.M))
        self.calls = set(re.findall(r"^//   (?:r#)?(\w+)\(", self.head, re.M))
        self.rom = "use crate::gba::" in self.head  # ported from a ROM: memory has addresses, not names
        if self.rom:
            self.calls = set(re.findall(r"^//   (\w+) is m\.", self.head, re.M))

    def tidy(self, body: str) -> str:
        """Stars and types in front of a global that can only be meant in one way, because its type is known."""
        if self.rom:  # a function of the ROM is called through m, also one of this file
            return re.sub(r"(?<![\w.])(?:crate::\w+::|self::)?(\w+)\(\s*m\s*(?:,\s*|(?=\)))", lambda x: f"m.{x[1]}(" if x[1] in self.calls else x[0], body)
        # case A: with a cast is no pattern in Rust: A as u8 | B as u8 => becomes it if it == A as u8 || it == B as u8 =>
        body = re.sub(r"(?m)^(\s*)(\(?\w+(?:::\w+)*\)? as \w+(?:\s*\|\s*\(?\w+(?:::\w+)*\)? as \w+)*)\s*=>",
                      lambda m: m[1] + "it if " + " || ".join(f"it == ({x.strip()})" for x in m[2].split("|")) + " =>", body)
        if not re.search(r"\braw\s*[:=,)]", body):  # &raw x is not Rust yet, &raw const x is
            body = re.sub(r"&raw (?!const\b|mut\b|as\b)(?=[\w(*])", "&raw const ", body)
        def fix(m):
            stars, name, after = m[1], m[2], m[3]
            t = self.globals.get(name)
            if not t:
                return m[0]
            row, pointer = re.fullmatch(r"\[(.+); \d+\]", t), t.startswith("*")
            if row and stars == "*" and after.startswith(")"):  # (*gList.get()).add(1)
                return f"{name}.get() as *mut {row[1]}{after}"
            if row and stars == "*" and after.startswith(" as *"):  # (*gList.get() as *mut Item)
                return f"{name}.get(){after}"
            if stars == "**" and pointer and after.startswith(")"):  # (**gPointer.get()).add(1)
                return f"*{name}.get(){after}"
            return m[0]
        body = re.sub(r"(?<=\()(\*{1,2})(\w+)\.get\(\)(\)\s*\.(?:add|offset|sub|cast|wrapping_add)\b| as \*(?:mut|const)\b)", fix, body)
        return re.sub(r"\*\*(\w+)\.get\(\)", lambda m: m[0][1:] if (t := self.globals.get(m[1])) and not t.startswith("*") else m[0], body)

    def text(self, bodies: dict[str, str] | None = None) -> tuple[str, dict[str, tuple[int, int]]]:
        """The file, and the lines of each function."""
        out, where, n, have = [], {}, 1, self.bodies if bodies is None else bodies
        for p in self.parts:
            if isinstance(p, tuple):
                name, note, line = p
                extra = self.extra.get(name, "").strip()
                body = have.get(name)
                t = (extra + "\n\n" if extra and body is not None else "") + note + line + "\n" + (f'    todo!("port {name}")' if body is None else body) + "\n}\n"
                where[name] = (n, n + t.count("\n"))
            else:
                t = p
            out.append(t)
            n += t.count("\n")
        return "".join(out), where

    def take(self, answer: str, wanted: list[str]) -> str:
        """Put the functions of an answer in their place. Returns what is wrong with it."""
        code = _code_in(answer)
        found = items(code)
        if bad := FORBIDDEN.search(_mask(code)):
            return f"Your answer has `{bad[0]}`. That is not allowed here: write the function itself, complete."
        have = {n: t for kind, n, t in found if kind == "fn" and n in wanted and _whole(t)}
        given = set(re.findall(r"^const (\w+):", self.head, re.M))
        own = [t for kind, n, t in found if n not in self.line and (kind == "fn" or kind in ("static", "const") and n not in given)]
        # A helper with the name of something that exists already would hide it.
        others = {n for x in self.extra.values() for kind, n, _ in items(x)}
        own = [t for t in own if items(t)[0][1] not in others or any(items(t)[0][1] in {n for _, n, _ in items(self.extra.get(w, ""))} for w in wanted)]
        for n, t in have.items():
            self.bodies[n] = self.tidy(_inside(t))
            self.extra[n] = ""
        if have and own:
            self.extra[next(iter(have))] = "\n\n".join(re.sub(r"^pub ", "", t) for t in own)
        lost = [n for n in wanted if n not in have]
        return "Your answer does not have " + ", ".join(lost) + ". Give the complete function, from its first line to its last }." if lost else ""

    def edit(self, answer: str, name: str) -> str:
        """Replace pieces of a long function."""
        body, pairs = self.bodies[name], re.findall(r"<<<<<<< OLD\n(.*?)\n=======\n(.*?)\n?>>>>>>> NEW", answer, re.S)
        if bad := FORBIDDEN.search(_mask("\n".join(new for _, new in pairs))):
            return f"Your answer has `{bad[0]}`. That is not allowed here."
        for old, new in pairs:
            rows, want = body.split("\n"), [x.strip() for x in old.strip("\n").split("\n")]
            at = [i for i in range(len(rows) - len(want) + 1) if [x.strip() for x in rows[i:i + len(want)]] == want]
            if len(at) != 1:
                return "This OLD text is not in the function exactly once, copy it from the Rust above:\n" + old[:600]
            body = "\n".join([*rows[:at[0]], new, *rows[at[0] + len(want):]])
        self.bodies[name] = self.tidy(body)
        return ""


# --- what the model needs to know --------------------------------------------

def _code_in(answer: str) -> str:
    """The Rust in a model's answer, without the talk around it."""
    return "\n".join(re.findall(r"```(?:rust|rs)?[^\n]*\n(.*?)(?:```|\Z)", answer, re.S)) or answer


def _plain(c: str) -> str:
    return re.sub(r"/\*.*?\*/|//[^\n]*", " ", c, flags=re.S)


def _names(c: str) -> set[str]:
    """The names in this C, also fields of one letter such as .x"""
    plain = _plain(c)
    return set(WORD.findall(plain)) | set(re.findall(r"(?:\.|->)\s*([A-Za-z])\b", plain))


def _field(name: str, words: set[str]) -> bool:
    """Whether the C uses this field. common_kind is the field kind of the part common."""
    if name in words or name.rstrip("_") in words:
        return True
    parts = name.split("_")
    return any("_".join(parts[i:]) in words and ("_".join(parts[:i]) in words or _field("_".join(parts[:i]), words)) for i in range(1, len(parts)))


def _known(word: str, words: set[str]) -> bool:
    return word in words or "__" in word and any(x in words for x in word.split("__") if x)


class Guide:
    """Finds the few lines of the shared files that a function needs."""

    def __init__(self, port: Port, code: dict, types: Path):
        self.port, self.code = port, code
        self.types = {m[1]: m[2].strip() for m in re.finditer(r"^// ITEM (\w+)\n(.*?)^// END", types.read_text("utf-8") if types.is_file() else "", re.M | re.S)}
        self.home = {w: k for k, t in self.types.items() for w in re.findall(r"^pub const (\w+):", t, re.M)}  # the type a constant belongs to
        self.rows = [x for x in port.head[port.head.find("use crate::"):].split("\n")[1:]]

    def c(self, name: str) -> str:
        return self.code[name][1] if name in self.code else ""

    def _type(self, name: str, words: set[str]) -> str:
        text = self.types[name]
        if len(text) < 500:
            return text
        rows, out, skipped, note = text.split("\n"), [], False, None
        for x in rows:
            field = re.match(r"(?:\s+pub (?:fn (?:set_)?|const )?|pub const )(?:r#)?(\w+)\b", x)
            if x.lstrip().startswith("///") and x.startswith("    "):
                note = x
                continue
            if field and not _field(field[1], words):
                skipped = True
            else:
                out += ([note] if note and field else []) + [x]
            note = None
        return "\n".join(out) + ("\n// (" + name + " has more fields, not used here)" if skipped else "")

    def about(self, names: list[str], c: str | None = None) -> str:
        words = _names(c if c is not None else "\n".join(self.c(n) for n in names))
        for _ in range(4):  # a macro uses other macros
            more = {w for x in self.rows if (m := re.match(r"//   #define (\w+)", x)) and m[1] in words for w in WORD.findall(x)}
            if more <= words:
                break
            words |= more
        flat = re.sub(r"\s+", " ", _plain(c if c is not None else "\n".join(self.c(n) for n in names)))
        calls = {x: m[2] for x in self.rows if (m := re.match(r"//   (\w+\(.*?\)) => (.+)", x)) and m[1] in flat}
        words |= {w for x in calls.values() for w in WORD.findall(x)}
        out = []
        for x in self.rows:
            if re.match(r"//   \w+\(.*?\) => ", x):
                if x not in calls:
                    continue
            elif m := re.match(r"const (\w+):|//   (?:r#)?(\w+)[.(\s]|// (.+) is -?\d+$", x):
                if not (all(w in words or w.isdigit() for w in WORD.findall(m[3])) if m[3] else _known(m[1] or m[2], words)):
                    continue
            elif x.startswith("// ") and len(x) > 300 and ": " in x:
                x = x[:x.rindex(": ") + 1] if len(x[:x.rindex(": ")]) < 300 else x[:300]
            if x or (out and out[-1]):
                out.append(x)
        out = [x for i, x in enumerate(out) if not (x.startswith("// ") and x.endswith(":") and (i + 1 == len(out) or not out[i + 1]))]
        if beside := [self.port.line[n].removesuffix(" {") for n in self.port.line if n in words and n not in names and not self.port.rom]:
            out += ["// Functions of the same file, call them:", *("//   " + x for x in beside)]
        seen, queue, room, kept = set(), sorted({self.home[w] for w in words if w in self.home}) + WORD.findall("\n".join([*out, *(self.port.line[n] for n in names)])), 14000, []
        while queue:
            n = queue.pop(0)
            if n in seen or n not in self.types:
                continue
            seen.add(n)
            t = self._type(n, words)
            if len(t) > room:
                continue
            room -= len(t)
            kept.append(t)
            queue += WORD.findall(t)
        return "\n".join(out).strip() + ("\n\n// Types, from c_types.rs:\n" + "\n".join(kept) if kept else "")


def pieces(c: str, limit: int = 5000) -> list[str]:
    """Cut a long C function where a statement, or a case of a switch, has ended. The brackets that are open there are also open in the Rust."""
    rows, plain = c.split("\n"), cards._strip(c).split("\n")
    open_, hidden, head, cuts = [], 0, "", {}  # cuts: row -> how deep
    for i, x in enumerate(plain):
        if re.match(r"\s*#", x):
            hidden += bool(re.match(r"\s*#\s*if", x)) - bool(re.match(r"\s*#\s*endif", x))
            continue
        for ch in x:
            if ch == "{":
                open_.append("switch" if re.search(r"\bswitch\b[^;{}]*$", head) else "=" if re.search(r"=\s*$", head) else "")
                head = ""
            elif ch == "}" and open_:
                open_.pop()
                head = "}"
            else:
                head = "" if ch == ";" else head + ch
        head += " "
        after = next((y.strip() for y in plain[i + 1:] if y.strip()), "")
        ends = x.rstrip().endswith((";", "}")) and not re.match(r"else\b|while\b|[;,)]", after) and not (x.rstrip().endswith(";") and head.strip())
        case = re.match(r"\s*(break|return\b[^;]*|continue);\s*$", x) and re.match(r"(case|default)\b", after)
        if open_ and not hidden and "=" not in open_ and "switch" not in open_[:-1] and (case if open_[-1] == "switch" else ends and "switch" not in open_):
            cuts[i + 1] = len(open_)
    size = [0]
    for y in rows:
        size.append(size[-1] + len(y) + 1)
    out, start = [], 0
    while start < len(rows):
        end = len(rows)
        if size[end] - size[start] > limit:
            fits = [k for k in cuts if k > start and size[k] - size[start] <= limit]
            good = [k for k in fits if size[k] - size[start] >= limit / 3] or fits or [k for k in cuts if k > start][:1]
            if good:
                end = max(good, key=lambda k: (-cuts[k], k))  # as far outside as possible, then as late as possible
        out.append("\n".join(rows[start:end]))
        start = end
    return out


# --- the models --------------------------------------------------------------

def ask_local(model: str, prompt: str, limit: int, temperature: float, system: str = "") -> tuple[str, bool]:
    """The answer, and whether it was cut off. Waits while the model is busy with something else, and starts the server again when it is gone."""
    waited, failed = 0, 0
    while True:
        try:
            return translate.request(model, prompt, limit, temperature, system or SYSTEM, 2400)
        except translate.Stop as busy:
            if "busy" not in str(busy) and "loading" not in str(busy) or waited > 6 * 3600:
                raise Stop(str(busy))
            if not waited:
                print("  The model is in use by somebody else. Waiting...", flush=True)
            waited += 20
            time.sleep(20)
            continue
        except HTTPError as problem:
            said = problem.read().decode("utf-8", "replace")[:600]
            print(f"  The model server says {problem.code}: {said}", flush=True)
            if problem.code < 500 or "Jinja" in said:  # asking again gives the same answer
                raise Stop(f"The model {model} cannot be used with its settings in {common.TOOLS / 'models.ini'}. The server says: {said}")
        except (OSError, ValueError, KeyError, IndexError, subprocess.TimeoutExpired) as problem:
            print(f"  The model server did not answer: {problem}", flush=True)
        failed += 1
        if failed > 4:
            raise Stop("The model server fails again and again. Look at its own messages, or start it again. The run goes on where it stopped.")
        time.sleep(15 * failed)


# --- one card ----------------------------------------------------------------

NUMBER = r"[iu](?:8|16|32|64|size)"


def _list_starts(m: dict, raw: bytes, file: str) -> list[tuple[int, int, bytes]]:
    """In C the name of a list is also the address of its first item, and adding 1 goes one item on. gList.get() is the address of
    the whole list, where adding 1 goes past all of it."""
    out, code = [], (m.get("code") or {}).get("code")
    for s in m["spans"]:
        if Path(s["file_name"]).name != file or s.get("expansion"):
            continue
        a, b = s["byte_start"], s["byte_end"]
        if code == "E0308" and (t := re.search(r"expected `\*(?:mut|const) (\w+)`, found `\*(?:mut|const) \[(\w+); \d+\]`", s.get("label") or "")) and t[1] == t[2]:
            if g := re.match(rb"\w+\.get\(\)(?=$|\.(?:add|sub|offset|wrapping_add|wrapping_sub|wrapping_offset)\()", raw[a:b]):
                out.append((a + g.end(), a + g.end(), f".cast::<{t[1]}>()".encode()))
        elif code == "E0658" and "array_ptr_get" in m["message"] and s["is_primary"] and (g := re.search(rb"\w+\.get\(\)(?=\.$)", raw[:a])):
            out.append((g.start(), g.end(), b"(*" + g[0] + b")"))
    return out


def _mend(messages: list[dict], raw: bytes, file: str, calls: set[str] = frozenset()) -> list[tuple[int, int, bytes]]:
    """Slips the compiler can put right by itself: (from, to, new text). Only what C does without a word when it stores, passes or returns a value,
    and what the compiler is sure of. A wrong type inside a calculation is never touched: there it changes the result."""
    out = []
    for m in messages:
        lists = _list_starts(m, raw, file)
        if lists:
            out += lists
            continue
        spans = [s for s in m["spans"] if s["is_primary"] and Path(s["file_name"]).name == file and not s.get("expansion")]
        if len(spans) != 1:
            continue
        s, labels = spans[0], " ".join(x.get("label") or "" for x in m["spans"])
        old, code = raw[s["byte_start"]:s["byte_end"]], (m.get("code") or {}).get("code")
        if code == "E0308" and "expected because this is" not in labels:
            if t := re.match(rf"expected `({NUMBER})`, found `(?:{NUMBER}|bool)`", s.get("label") or ""):
                out.append((s["byte_start"], s["byte_end"], b"((" + old + b") as " + t[1].encode() + b")"))
                continue
            if re.match(rf"expected `bool`, found `{NUMBER}`", s.get("label") or ""):
                out.append((s["byte_start"], s["byte_end"], b"((" + old + b") != 0)"))
                continue
        if code == "E0277" and "slice indices are of type `usize`" in labels:
            out.append((s["byte_start"], s["byte_end"], b"((" + old + b") as usize)"))
            continue
        if code == "E0425" and raw[s["byte_end"]:s["byte_end"] + 1] == b"(":  # GetData(a, b) is a macro for GetData2(a, b)
            depth, n, rest = 0, 1, _mask(raw[s["byte_end"]:s["byte_end"] + 3000].decode("utf-8", "replace"))
            for ch in rest:
                depth += (ch in "([{") - (ch in ")]}")
                n += ch == "," and depth == 1
                if not depth:
                    break
            if f"{old.decode()}{n}" in calls:
                out.append((s["byte_start"], s["byte_end"], old + str(n).encode()))
                continue
        if code == "E0609" and (c := next((c for c in m.get("children", []) if "raw pointer; try dereferencing" in c["message"] and c["spans"]), None)):  # p.field for (*p).field
            out += [(x["byte_start"], x["byte_end"], (x["suggested_replacement"] or "").encode()) for x in c["spans"] if Path(x["file_name"]).name == file]
            continue
        sure = [x for c in m.get("children", []) if c["spans"] and all(x.get("suggestion_applicability") == "MachineApplicable" and x.get("suggested_replacement") is not None for x in c["spans"]) for x in [c["spans"]]]
        if sure and (not code and re.search(r"start of generic arguments|cast cannot be followed", m["message"]) or code in ("E0384", "E0596", "E0609", "E0308", "E0600", "E0614")):
            if not re.search(r"unwrap|into\(", " ".join(x["suggested_replacement"] for x in sure[0])):
                out += [(x["byte_start"], x["byte_end"], x["suggested_replacement"].encode()) for x in sure[0] if Path(x["file_name"]).name == file]
    return out


def _past_the_end(line: str, col: int) -> str:
    """This line with the list access that starts at this column as C does it: without a stop at the end of the list. a[i].b becomes (*c_at(&raw const a, (i) as usize)).b"""
    plain, k, start = _mask(line), col, col
    ends = {"(": ")", "[": "]"}

    def close(k: int) -> int:
        depth = 0
        for j in range(k, len(plain)):
            depth += (plain[j] in "([{") - (plain[j] in ")]}")
            if not depth:
                return j + 1
        return -1
    out, done, first = "", 0, True
    while k < len(plain):
        if plain[k] in ends and (first or plain[k] == "[" or re.search(r"\w$", plain[:k])):
            if (e := close(k)) < 0:
                break
            inside = line[k + 1:e - 1]
            if plain[k] == "[" and not first:
                if ".." in plain[k:e]:
                    break
                out, done = f"(*c_at(&raw const {out + line[done:k] if done else line[start:k]}, ({inside}) as usize))", e
            k = e
        elif m := re.compile(r"\.?\w+(?:::\w+)*").match(plain, k):
            if not first and not m[0].startswith("."):
                break
            k = m.end()
        else:
            break
        first = False
    return line[:start] + out + line[done:] if done else line


def _own_arguments(port: Port, where: dict, messages: list[dict], file: str) -> bool:
    """A function in C may change its own arguments. In Rust it needs a copy that may change."""
    done = False
    for m in messages:
        if not (v := re.match(r"cannot (?:assign to immutable argument|borrow) `(\w+)`(?: as mutable, as it is not declared as mutable)?$", m["message"])):
            continue
        at = next((s["line_start"] for s in m["spans"] if s["is_primary"] and Path(s["file_name"]).name == file), 0)
        n = next((n for n, (a, b) in where.items() if a <= at < b and n in port.bodies), None)
        copy = f"    let mut {v[1]} = {v[1]};\n"
        if n and re.search(rf"[(,]\s*{v[1]}:", port.line[n]) and copy not in port.bodies[n]:
            port.bodies[n] = copy + port.bodies[n].lstrip("\n")
            done = True
    return done


def _apply(port: Port, raw: bytes, where: dict, edits: list[tuple[int, int, bytes]]) -> bool:
    """Put these edits into the functions they are in."""
    done, last = False, len(raw) + 1
    starts = [0]
    for row in raw.split(b"\n"):
        starts.append(starts[-1] + len(row) + 1)
    by: dict[str, list] = {}
    for a, b, new in sorted(set(edits), reverse=True):
        who = next((n for n, (x, y) in where.items() if starts[x - 1] <= a and b < starts[y - 1]), None)
        if who and b <= last:  # not one inside another
            by.setdefault(who, []).append((a, b, new))
            last = a
    for n, todo in by.items():
        if n not in port.bodies:
            continue
        x, y = where[n]
        part = raw[starts[x - 1]:starts[y - 1]]
        head = part.find((port.line[n] + "\n").encode()) + len(port.line[n].encode()) + 1
        body, extra = part[head:], part[:len(port.extra.get(n, "").strip().encode())]
        for a, b, new in todo:
            a, b = a - starts[x - 1], b - starts[x - 1]
            if a >= head:
                body = body[:a - head] + new + body[b - head:]
            elif b <= len(port.extra.get(n, "").strip().encode()):
                extra = extra[:a] + new + extra[b:]
            else:
                continue
            done = True
        port.bodies[n] = body.decode().removesuffix("\n}\n")
        port.extra[n] = extra.decode()
    return done


@cards._alone
def _check(dest: Path, cid: str, project: Path, port: Port, file: Path) -> tuple[dict[str, str], dict[str, str]]:
    """Compile and compare what is written so far: ({function: compiler errors}, {function: how it differs}). What does not compile is left out, so the rest can be compared."""
    broken: dict[str, str] = {}
    for turn in range(16):
        text, where = port.text({k: v for k, v in port.bodies.items() if k not in broken})
        if not file.is_file() or file.read_text("utf-8") != text:
            file.write_text(text, "utf-8", newline="\n")
        cargo = shutil.which("cargo") or "cargo"
        # Some errors only show up in the real build, such as a shift by too much or a division by zero.
        for what in (["check", "--lib"], ["test", "--no-run", "--test", cards._test_name(cid)]):
            if what[0] == "test":
                cards._restore(dest, cid, project)
            p = leash.run([cargo, *what, "--offline", "--message-format=json"], cwd=project, stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf8", errors="replace", timeout=900)
            if p.returncode:
                break
        if not p.returncode:
            break
        found, elsewhere = {}, []
        messages = [x["message"] for x in (json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")) if x.get("reason") == "compiler-message" and x["message"]["level"] == "error"]
        if turn < 10 and (_own_arguments(port, where, messages, file.name) or _apply(port, text.encode(), where, _mend(messages, text.encode(), file.name, port.calls))):
            continue
        for x in (json.loads(x) for x in p.stdout.splitlines() if x.startswith("{")):
            if x.get("reason") != "compiler-message" or x["message"]["level"] != "error" or not x["message"]["spans"]:
                continue
            span = next((s for s in x["message"]["spans"] if s["is_primary"]), x["message"]["spans"][0])
            who = next((n for n, (a, b) in where.items() if a <= span["line_start"] < b), None) if Path(span["file_name"]).name == file.name else None
            if who:
                found.setdefault(who, []).append(x["message"]["rendered"])
            else:
                elsewhere.append((span["file_name"], x["message"]["rendered"]))
        found = {k: v for k, v in found.items() if k in port.bodies and k not in broken}
        if not found:
            what = "\n".join(f"{a}: {b}" for a, b in elsewhere[:3]) or p.stderr[-1500:]
            raise Broken(what)
        for k, v in found.items():
            broken[k] = "It does not compile:\n" + "\n".join(v[:4])[:3500]
    cards._restore(dest, cid, project)
    errors, results = cards._each(cargo, ["cargo", "test", "--offline", "--test", cards._test_name(cid)], project)
    if errors or results is None:
        raise Broken(errors or "The comparison has no test program.")
    return broken, {n: _hint(cards._why(out)) for n, (ok, out) in results.items() if not ok and n in port.bodies and n not in broken}


def _hint(why: str) -> str:
    if re.search(r"attempt to \w+( \w+)? with overflow", why):
        why = "Rust stopped at a calculation that C lets wrap: use wrapping_add, wrapping_sub, wrapping_mul or wrapping_shl there, or make the values i32 first when C does.\n" + why
    if "E0618" in why:
        why = ("This is a variable that holds the address of a function. Read the address and call it with the types of its arguments, for example\n"
               "std::mem::transmute::<usize, unsafe extern \"C-unwind\" fn(u8, *mut u8) -> u16>(*gHook.get())(a, p)\n") + why
    return why


class Broken(Exception):
    """The project does not compile, and not because of this card."""


def _calls(port: Port, guide: Guide, name: str, apart: set[str]) -> list[str]:
    """The functions of this card that have no test of their own and are used by this one."""
    seen, queue = [], [name]
    while queue:
        n = queue.pop()
        for w in WORD.findall(_plain(guide.c(n))):
            if w in apart and w not in seen and w != name:
                seen.append(w)
                queue.append(w)
    return seen


def _question(port: Port, guide: Guide, names: list[str]) -> str:
    return (f"These are in scope already:\n```rust\n{guide.about(names)}\n```\n\n"
            + "\n\n".join(f"The C of {n}:\n```c\n{guide.c(n)}\n```\nIts first line in Rust:\n{port.line[n]}" for n in names)
            + f"\n\nTranslate {', '.join(names)} to Rust.")


def _write_long(ask, port: Port, guide: Guide, name: str) -> str:
    """A function that is too long for one answer, part by part."""
    parts, body = pieces(guide.c(name)), ""
    for i, part in enumerate(parts, 1):
        rows = body.split("\n")
        before = "" if not body else "The Rust so far" + (" starts with:\n```rust\n" + "\n".join(rows[:40]) + "\n```\nand ends with" if len(rows) > 80 else "") + ":\n```rust\n" + "\n".join(rows[-40:]) + "\n```\n\n"
        code = cards._strip(guide.c(name)[:sum(len(x) + 1 for x in parts[:i])])
        deep = 0 if i == len(parts) else code.count("{") - code.count("}")
        said = ""
        for _ in range(3):
            prompt = (f"These are in scope already:\n```rust\n{guide.about([name], part)}\n```\n\nThe function {name} is long, so you write it in {len(parts)} parts. Its first line is:\n{port.line[name]}\n\n{before}"
                      f"Now translate part {i} of {len(parts)}, only these lines of C:\n```c\n{part}\n```\n"
                      + ("Begin with the first line of the function.\n" if i == 1 else "Go on exactly where the Rust so far ends. Do not repeat it.\n")
                      + ("End with the last } of the function." if i == len(parts) else f"The function is not finished after this part: exactly {deep} open {{ must be left open at the end.") + said)
            answer, _ = ask(prompt, 1500 + len(part))
            code = _code_in(answer)
            whole = _mask(body + "\n" + code)
            if FORBIDDEN.search(_mask(code)):
                said = "\n\nWrite real code for every line. No todo!, no files, no processes."
            elif whole.count("{") - whole.count("}") != deep:
                said = f"\n\nYour last answer left {whole.count('{') - whole.count('}')} open {{ in the whole function. It must be {deep}."
            else:
                break
        else:
            return f"part {i} of {len(parts)} never fitted: {said.strip()}"
        body = (body + "\n" + code).strip("\n")
    return port.take(f"```rust\n{body}\n```", [name])


def _write(ask, port: Port, guide: Guide, names: list[str]) -> dict[str, str]:
    """First version of these functions. Returns what went wrong."""
    if len(names) == 1 and len(guide.c(names[0])) > LONG:
        said = _write_long(ask, port, guide, names[0])
        return {names[0]: said} if said else {}
    answer, cut = ask(_question(port, guide, names), 1500 + sum(len(guide.c(n)) for n in names))
    said = port.take(answer, names)
    return {n: "Your answer never ended." if cut else said for n in names if n not in port.bodies}


def _repair(ask, port: Port, guide: Guide, name: str, why: str, afresh: bool, apart: set[str]) -> str:
    helpers = [n for n in _calls(port, guide, name, apart) if n in port.bodies]
    names, body = [name, *helpers], port.bodies.get(name)
    if body is None:
        return "; ".join(_write(ask, port, guide, [name]).values())
    long = len(body) > 7000
    prompt = _question(port, guide, names)
    if afresh and not long:
        prompt += f"\n\nAn earlier translation was wrong:\n{why[:1500]}\n\nTranslate the C again from the start, line by line. Think about the type of every value."
    else:
        now = "\n\n".join(f"{port.extra.get(n, '')}\n{port.line[n]}\n{port.bodies[n]}\n}}".strip() for n in names)
        prompt = prompt.rsplit("\n\nTranslate ", 1)[0] + f"\n\nThe Rust so far:\n```rust\n{now}\n```\n\nIt is not right yet:\n{why[:3500]}\n\nCompare the Rust with the C line by line and find the cause. The numbers in the message come from random inputs: never write them into the code.\n"
        prompt += ("Answer with only the pieces that change, each like this, and copy OLD exactly from the Rust above:\n<<<<<<< OLD\nold lines\n=======\nnew lines\n>>>>>>> NEW" if long
                   else f"Answer with the corrected, complete {'functions' if helpers else 'function'} in one ```rust block. Leave out functions that do not change." if helpers else "Answer with the corrected, complete function in one ```rust block.")
    answer, cut = ask(prompt, 2500 + len(body) + sum(len(port.bodies[n]) for n in helpers))
    if cut:
        return "Your answer never ended."
    if long and "<<<<<<< OLD" in answer:
        return port.edit(answer, name)
    before = dict(port.bodies)
    said = port.take(answer, names)
    return "" if port.bodies != before or not said else said


def _batches(guide: Guide, names: list[str]) -> list[list[str]]:
    out, size = [], 0
    for n in names:
        long = len(guide.c(n))
        if not out or size + long > BATCH or len(out[-1]) == 6:
            out.append([])
            size = 0
        out[-1].append(n)
        size += long
    return out


class Card:
    """One card in work. All of it is on disk, so it can go on after the PC was off."""

    def __init__(self, dest: Path, cid: str, project: Path):
        data, _ = cards._load(dest)
        self.dest, self.cid, self.project = dest, cid, project
        self.made = data["generated"][cid]
        kept = dest / DATA / "compare" / cid
        self.file = project / "src" / ("port_" + re.sub(r"\W", "_", cid) + ".rs")
        self.port = Port((kept / "stub.rs").read_text("utf-8"))
        self.guide = Guide(self.port, json.loads((kept / "code.json").read_text("utf-8")), project / "src/c_types.rs")
        self.state = dest / DATA / "run" / (cid + ".json")
        self.state.parent.mkdir(exist_ok=True)
        self.good: set[str] = set()
        self.wrong: dict[str, str] = {}
        self.tries: dict[str, dict[str, int]] = {}
        if self.state.is_file():
            old = json.loads(self.state.read_text("utf-8"))
            self.port.bodies = {k: v for k, v in old["bodies"].items() if k in self.port.line}
            self.port.extra, self.tries = old["extra"], old["tries"] if old.get("ask") == ASK else {}
        elif self.file.is_file():  # somebody began it by hand
            text = self.file.read_text("utf-8")
            begun = {n: _inside(t) for kind, n, t in items(text) if kind == "fn" and n in self.port.line and _whole(t) and not re.search(r"\b(todo|unimplemented)!", _mask(t))}
            if begun and not FORBIDDEN.search(_mask(text.replace("todo!", ""))):
                self.port.bodies = begun
                own = [t for kind, n, t in items(text) if n not in self.port.line and (kind == "fn" or kind in ("static", "const") and n not in set(re.findall(r"^const (\w+):", self.port.head, re.M)))]
                self.port.extra = {next(iter(begun)): "\n\n".join(own)}
        self.drafts = json.loads((kept / "drafts.json").read_text("utf-8"))["written"] if (kept / "drafts.json").is_file() else {}
        self.apart = set(self.port.line) - set(self.made["compared"])  # compared only through the functions that call them

    def save(self) -> None:
        temp = self.state.with_suffix(".tmp")
        temp.write_text(json.dumps({"bodies": self.port.bodies, "extra": self.port.extra, "tries": self.tries, "ask": ASK, "wrong": {n: why if len(why) < 1500 else why[:500] + " ... " + why[-1000:] for n, why in self.wrong.items()}}), "utf-8")
        os.replace(temp, self.state)

    def check(self) -> None:
        for _ in range(8):
            broken, differs = _check(self.dest, self.cid, self.project, self.port, self.file)
            if not self._ends(broken, differs):
                break
        self.wrong = broken | differs
        self.good = {n for n in self.port.bodies if n not in self.wrong}
        self.save()

    def mend(self, messages: list[dict]) -> bool:
        """Put right what the compiler itself says how to put right."""
        text, where = self.port.text()
        return bool(_own_arguments(self.port, where, messages, self.file.name) or _apply(self.port, text.encode(), where, _mend(messages, text.encode(), self.file.name, self.port.calls)))

    def _ends(self, broken: dict[str, str], differs: dict[str, str]) -> bool:
        """C reads past the end of a list without a word, Rust stops. The random inputs do that where the program never would. Put it right without asking a model."""
        text, where = self.port.text({k: v for k, v in self.port.bodies.items() if k not in broken})  # what the compiler saw
        rows, done = text.split("\n"), False
        for why in differs.values():
            if not (m := re.search(re.escape(self.file.name) + r":(\d+):(\d+):\s*\n?index out of bounds", why)):
                continue
            row, col = int(m[1]), int(m[2]) - 1
            name = next((n for n, (a, b) in where.items() if a <= row < b and n in self.port.bodies), None)
            new = _past_the_end(rows[row - 1], col)
            if name and new != rows[row - 1] and self.port.bodies[name].count(rows[row - 1]) == 1:
                self.port.bodies[name] = self.port.bodies[name].replace(rows[row - 1], new)
                done = True
        return done

    def _turn(self) -> list[str]:
        """The functions to repair now. One that calls another wrong one waits for it, unless its own code does not even compile."""
        bad = [n for n in self.port.line if n not in self.good]
        first = [n for n in bad if self.wrong.get(n, "").startswith("It does not compile") or not any(w in bad and w != n for w in WORD.findall(_plain(self.guide.c(n))))]
        return first or bad

    def draft(self, say) -> bool:
        """Take the Rust that the pipeline wrote itself, from the compiler's reading of the C (draft.py). True when that is the whole card."""
        if not self.drafts:
            return False
        new = [n for n in self.port.line if n in self.drafts and n not in self.port.bodies]
        self.port.bodies |= {n: self.drafts[n] for n in new}
        self.check()
        if worse := [n for n in self.wrong if n in self.drafts and self.port.bodies.get(n) != self.drafts[n]]:  # what a model left behind
            self.port.bodies |= {n: self.drafts[n] for n in worse}
            for n in worse:
                self.port.extra.pop(n, None)
            self.check()
        say(f"  Written without a model: {len(self.drafts)} of {len(self.port.line)} functions. {len(self.good)} of the card's {len(self.port.line)} match now")
        return len(self.good) == len(self.port.line)

    def work(self, ask, model: str, tries: int, until: float, say) -> bool:
        """Write and repair until all of it is the same as the original. False when this model cannot do it."""
        mine = self.tries.setdefault(model, {})
        call = lambda prompt, limit, heat=TEMPERATURE: ask(model, prompt, limit, heat)
        told: dict[str, str] = {}
        if todo := [n for n in self.port.line if n not in self.port.bodies and not mine.get(n)]:
            for batch in _batches(self.guide, todo):
                if time.time() > until:
                    return False
                told |= _write(call, self.port, self.guide, batch)
                for n in batch:
                    mine[n] = 1
                self.save()
        self.check()
        while len(self.good) < len(self.port.line):
            what = lambda why: next((x.strip() for x in why.split("\n") if re.match(r"\s*(error|Calls to|Global |Returns|Return value|The port |The memory|attempt)", x)), why.strip().split("\n")[0])
            shown = "; ".join(f"{n}: {what(why)[:110]}" for n, why in list(self.wrong.items())[:3])
            say(f"  {len(self.good)} of {len(self.port.line)} functions match" + (f". {shown}" if shown else ""))
            turn = [n for n in self._turn() if mine.get(n, 0) < tries]
            if not turn or time.time() > until:
                return False
            for n in turn:
                mine[n] = mine.get(n, 0) + 1
                why = told.pop(n, "") or self.wrong.get(n, "")
                again = mine[n] in (4, 5) if tries > 4 else mine[n] == 3
                if said := _repair(lambda p, l: call(p, l, 0.7 if again else TEMPERATURE), self.port, self.guide, n, why, again, self.apart):
                    told[n] = said
                self.save()
                if time.time() > until:
                    break
            self.check()
        return True


# --- all cards ---------------------------------------------------------------

def _guard(dest: Path, project: Path, say) -> None:
    """The original and the shared files must be as the pipeline left them, and the drive must not fill up."""
    built = sum(f.stat().st_size for f in (project / "target/debug").rglob("*") if f.is_file()) if (project / "target/debug").is_dir() else 0
    if built > BUILT or built > BUILT / 8 and shutil.disk_usage(project).free < 2 * FREE:
        done = leash.run(["cargo", "clean", "--offline", "--profile", "dev"], cwd=project, stdin=subprocess.DEVNULL, capture_output=True, encoding="utf8", errors="replace", timeout=600)
        say(f"  Cleared {built / (1 << 30):.0f} GB of old test programs. Cargo builds them again when they are needed." if not done.returncode else f"  Could not clear old test programs: {done.stderr.strip()[:300]}")
    free = shutil.disk_usage(project).free
    if free < FREE:
        raise Stop(f"Only {free / (1 << 30):.0f} GB is free on this drive. Make room, then start the run again.")
    if not (top := history.home(dest)):
        return
    root = Path(cards._load(dest)[0]["root"]).resolve()
    if root.is_relative_to(top.resolve()) and (gone := history.take_back(top, "changed-source", [root.relative_to(top.resolve()).as_posix()])):
        say(f"Somebody changed the original source. It is back as it was ({len(gone)} files: {', '.join(gone[:5])}). The changes are kept in refs/tries/changed-source.")


def _heal(dest: Path, project: Path, what: str, say) -> bool:
    """A finished card, a shared file or a test no longer compiles: take the last good version."""
    if not history.home(dest):
        return False
    here = project.resolve().relative_to(history.home(dest).resolve()).as_posix()
    files = history.take_back(dest, "broken-project", [f"{here}/{x}" for x in ("src", "tests", "original", "build.rs", "Cargo.toml") if (project / x).exists()])
    if files:
        say(f"The project did not compile because of another file. The last good version is back ({len(files)} files). What was there is kept in refs/tries/broken-project.\n  {what.splitlines()[0][:200]}")
    return bool(files)


def _ready(dest: Path, cid: str, project: Path, say, made: dict | None = None) -> str:
    """Write the comparison, unless it is there. Returns nothing when the card can be ported now, or else blocked (nobody can) or cut (it is several cards now, or none)."""
    data, status = cards._load(dest)
    stub = dest / DATA / "compare" / cid / "stub.rs"
    if not cards.written(dest, data.get("generated", {}).get(cid, {}), next((c for c in data["cards"] if c["id"] == cid), None)):
        said = cards.original(dest, cid, project, [], made)
        data, status = cards._load(dest)
        if cid not in data.get("generated", {}):
            if any(c["id"] == cid and c["kind"] == "types" for c in data["cards"]):
                say("  " + said.split("\n")[0])
                return "cut"
            if any(c["id"] == cid for c in data["cards"]):  # also when it was set aside before: otherwise a newer pipeline gets it again and again
                cards.block(dest, cid, cards.BETTER + ": " + (data.get("why_manual", {}).get(cid) or said))
            say("  " + said.split("\n")[0][:300])
            return "blocked" if any(c["id"] == cid for c in data["cards"]) else "cut"
    return ""


def _left(dest: Path, cid: str) -> str:
    """The reason that a card is left for a model, with the functions that are not right yet."""
    file = dest / DATA / "run" / (cid + ".json")
    wrong = json.loads(file.read_text("utf-8")).get("wrong") or {} if file.is_file() else {}
    said = "; ".join(f"{n}: {' '.join(str(why).split(chr(10), 2)[1:2])}" for n, why in wrong.items())
    return REST + (f" ({said})" if said else "")


def _once_more(dest: Path, card: "Card", turns: dict[str, dict]) -> str:
    """A card that is not right yet. What the pipeline can repair by itself is repaired, and the card goes into the next build: `again`. When a second
    look finds nothing to repair, a model has to do it: `rest`. A card without results did not get as far as the comparison: `alone`."""
    if not getattr(card, "results", None) or set(card.made["compared"]) - set(card.results):
        return "alone"
    differs = {n: _hint(cards._why(out)) for n, (ok, out) in card.results.items() if not ok and n in card.port.bodies}
    before = turns.get(card.cid, {"turns": 0})
    better = card._ends({}, differs)
    card.wrong, card.good = differs, {n for n in card.port.bodies if n not in differs}
    card.save()
    if before["turns"] >= 8 or before["turns"] and not better:
        turns.pop(card.cid, None)
        return "rest"
    turns[card.cid] = {"turns": before["turns"] + 1, "bodies": dict(card.port.bodies)}
    return "again"


def _several(dest: Path, project: Path, chosen: list[str], most: int, say, stop, made: "batch.Ahead | None" = None, ahead=lambda left: None, turns: dict | None = None) -> list[tuple[str, str]]:
    """Several cards in one build, without a model: [(card, what became of it)]. A card that is not right at once comes back as `again`, `rest` or `alone`.
    made: the comparisons that were written already. ahead: starts with those of the next cards, as soon as this round only has to be compiled and compared."""
    turns = {} if turns is None else turns
    say(f"{len(chosen)} cards at once: {', '.join(chosen)}")
    batch.TOOK.clear()
    batch.TIMES.clear()
    cards.Now.begin(dest, chosen)
    data, _ = cards._load(dest)
    ready = made.take(data) if made else {}
    made, got, whole = ready | batch.kits(dest, data, [x for x in chosen if x not in ready], project, most), [], []
    with cards.one_snapshot(dest):  # nothing in here takes an older version back, which would lose the cards that are done and not in a snapshot yet
        for cid in chosen:
            if stop():
                return got
            tell = lambda x: say(f"  {cid}: {x.strip()}")
            try:
                if state := _ready(dest, cid, project, tell, made.get(cid)):
                    got.append((cid, state))
                    continue
                card = Card(dest, cid, project)
            except (RuntimeError, ValueError, KeyError, OSError, subprocess.TimeoutExpired) as e:  # on its own it gets another chance
                tell(f"It gets a turn alone: {type(e).__name__}: {str(e)[:300]}")
                got.append((cid, "alone"))
                continue
            if not batch.ready(card.made):
                got.append((cid, "alone"))
                continue
            card.port.bodies |= card.drafts  # before what a model left behind, which can still be wrong
            if cid in turns:
                card.port.bodies |= turns[cid]["bodies"]
            if len(card.port.bodies) == len(card.port.line):
                whole.append(card)
                continue
            card.save()  # a model goes on with this
            tell(f"Written without a model: {len(card.port.bodies)} of {len(card.port.line)} functions. The rest is for a model.")
            got.append((cid, "rest"))
        if stop():
            return got
        busy = ahead([c.cid for c in whole]) or (lambda: False)
        if not whole:
            return got
        card_functions = {c.cid: c.port.line for c in whole}
        right, alone = batch.compare(dest, whole, project, busy)
        of = {c.cid: c for c in whole}
        for cid, proof in right.items():
            try:
                say("  " + cards.finish(dest, cid, [], proof=proof).split("\n")[0].replace("all of it matches", f"all {len(card_functions[cid])} functions match"))
                got.append((cid, "done"))
                turns.pop(cid, None)
            except (RuntimeError, ValueError) as e:
                of[cid].left = str(e)
                alone.append(cid)
        for cid in alone:
            state = _once_more(dest, of[cid], turns)
            if state == "again":
                say(f"  {cid}: {len(of[cid].good)} of {len(of[cid].port.line)} functions match. It goes into the next build.")
            elif state == "rest":
                say(f"  {cid}: Written without a model: {len(of[cid].good)} of {len(of[cid].port.line)} functions match. The rest is for a model.")
            elif state == "alone":
                say(f"  {cid} gets a turn of its own: {' '.join(str(getattr(of[cid], "left", "")).split())[:400]}")
            got.append((cid, state))
    return got


def _do(dest: Path, cid: str, project: Path, model: str, ask, tries: int, minutes: float, say) -> str:
    """Returns done, rest (a model has to do what is left), failed (another model may try), blocked or cut (see _ready)."""
    if state := _ready(dest, cid, project, say):
        return state
    until = time.time() + minutes * 60
    for again in range(3):
        card = Card(dest, cid, project)
        if card.port.rom and not again:
            ask = functools.partial(ask, system=rom_calls.SYSTEM)
        try:
            whole = not again and card.draft(say)
            if not whole and model == NONE:
                return "rest"
            if not whole and not card.work(ask, model, tries, until, say):
                return "failed"
            card.file.write_text(card.port.text()[0], "utf-8", newline="\n")
            say("  " + cards.finish(dest, cid, []).split("\n")[0])
            return "done"
        except Broken as e:
            if not _heal(dest, project, str(e), say):
                raise Stop(f"The Rust project does not compile, and card {cid} is not the reason:\n{str(e)[:1500]}")
        except (RuntimeError, ValueError) as e:  # `done` looks at more: Android, and what no input reaches
            say("  " + str(e)[:300].replace("\n", " "))
            text, where = card.port.text()
            hit = {n for line in re.findall(re.escape(card.file.name) + r":(\d+)", str(e)) for n, (a, b) in where.items() if a <= int(line) < b} or {n for n in where if re.search(rf"\b{n}\b", str(e))}
            for n in hit:
                mine = card.tries.setdefault(model, {})
                mine[n] = mine.get(n, 0) + 1
                _repair(lambda p, l: ask(model, p, l, TEMPERATURE), card.port, card.guide, n, str(e), False, card.apart)
            card.save()
            if not hit:
                return "failed"
    return "failed"


def run(args: list[str], ask=ask_local) -> str:
    if not args or "--help" in args or "-h" in args:
        raise ValueError("run WORK_FOLDER [RUST_PROJECT] [--cards N] [--hours H] [--minutes PER_CARD] [--models FIRST,SECOND | none] [--at-once N] [--group NAME_ON_THE_MAP | blocked] [--after-reboot] | run WORK_FOLDER stop")
    dest, rest, o = Path(args[0]).resolve(strict=True), args[1:], {"cards": 0, "hours": 0.0, "minutes": float(CARD_MINUTES), "models": "", "group": "", "at-once": 0}
    data, _ = cards._load(dest)
    here = dest / DATA
    if rest == ["stop"]:
        (here / "stop").touch()
        return "The run stops after what it is doing now."
    reboot = "--after-reboot" in rest
    rest = [x for x in rest if x != "--after-reboot"]
    project = None
    while rest:
        x = rest.pop(0)
        if x.startswith("--") and x[2:] in o and rest:
            o[x[2:]] = type(o[x[2:]])(rest.pop(0))
        elif not x.startswith("--") and project is None:
            project = Path(x).resolve(strict=True)
        else:
            raise ValueError(f"I do not know {x}.")
    groups = {cards._area(c) for c in data["cards"] if c["kind"] != "data"}
    if o["group"] and o["group"].lower() not in {g.lower() for g in groups} | {cards.ASIDE}:
        raise ValueError(f"No group {o['group']}. The groups are: {', '.join(sorted(groups))[:1500]}")
    project = project or next((Path(v["project"]) for v in data.get("generated", {}).values()), None)
    if not project or not (project / "Cargo.toml").is_file():
        raise ValueError(f'Which Rust project? rom2rust run "{dest}" RUST_PROJECT')
    models = [x for x in o["models"].split(",") if x] or [FIRST]
    # The lock ends with the program, however it ends.
    with (here / "run.lock").open("a+b") as lock:
        try:
            lock.seek(0)
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError:
            raise ValueError("A run is working on this project already.")
        (here / "stop").unlink(missing_ok=True)
        entry = _after_reboot(dest, args) if reboot else None
        if os.name == "nt":  # everything it starts gets this too: the PC stays usable
            import ctypes
            ctypes.windll.kernel32.SetPriorityClass(ctypes.c_void_p(-1), 0x4000)
        out = _run(dest, project, models, o, ask)
        if entry:
            entry.unlink(missing_ok=True)  # it only had to survive a restart of the PC
        return out


def _after_reboot(dest: Path, args: list[str]) -> Path:
    """Only when asked for: a small file in the Startup folder, so that Windows goes on with the run. It is gone when the run ends."""
    folder = Path(os.environ["APPDATA"]) / "Microsoft/Windows/Start Menu/Programs/Startup"
    file = folder / ("rom2rust " + re.sub(r"[^\w-]+", "-", dest.parent.name) + ".cmd")
    file.write_text(f'@echo off\r\nstart "rom2rust run" /min cmd /k python -I -X utf8 "{common.ROOT / "rom2rust.py"}" run {subprocess.list2cmdline([str(dest), *args[1:]])}\r\n', "utf-8")
    return file


def _run(dest: Path, project: Path, models: list[str], o: dict, ask) -> str:
    here, began, counts, second = dest / DATA, time.time(), {"done": 0, "blocked": 0}, models[1] if len(models) > 1 else None
    ends = began + o["hours"] * 3600 if o["hours"] else float("inf")

    def say(text: str) -> None:
        line = f"{datetime.datetime.now():%m-%d %H:%M}  {text}"
        print(line, flush=True)
        with (here / "run.log").open("a", encoding="utf-8", newline="\n") as f:
            f.write(line + "\n")
    def waiting() -> list[str]:
        d, status = cards._load(dest)
        area = {c["id"]: cards._area(c).lower() for c in d["cards"]}
        return [k for k, v in status.items() if v.get("state") == "blocked" and v.get("reason") == WAITING and o["group"].lower() in ("", cards.ASIDE, area.get(k))]
    if said := cards.new_rules(dest):
        say(said)
    why, errors = "", 0
    again: list[str] = []  # not right yet: they go into the next build
    turns: dict[str, dict] = {}
    prepared: batch.Ahead | None = None
    if models[0] != NONE:  # what a run without a model left over
        data, status = cards._load(dest)
        if rest := [k for k, v in status.items() if v.get("reason", "").startswith(REST)]:
            cards._save(dest, {k: v for k, v in status.items() if k not in rest})
    say(f"Run: {'without a model' if models[0] == NONE else models[0]}" + (f", then {second}" if second else "") + (f". Only the group {o['group']}." if o["group"] else ""))
    try:
        while not why:
            data, status = cards._load(dest)
            left = waiting() if second else []
            nxt = cards.pick(data, status, o["group"])
            if nxt and nxt["kind"] == "data":
                cards.carry(dest, project, [])
                if (nxt := cards.pick(*cards._load(dest))) and nxt["kind"] == "data":
                    nxt = None
            if (here / "stop").exists():
                why = "You asked it to stop."
            elif time.time() > ends:
                why = "The time is up."
            elif o["cards"] and sum(counts.values()) + len(left) >= o["cards"] and not (second and left):
                why = f"{o['cards']} cards were asked for."
            elif not nxt and not again and not (second and left):
                why = "No cards are left."
            if why:
                break
            _guard(dest, project, say)
            if models[0] == NONE:
                stop = lambda: (here / "stop").exists() or time.time() > ends
                if not batch.wait_for_memory(say, stop):
                    why = "" if stop() else "Too little memory is free. Start it again when other programs need less."
                    continue
                most = batch.workers(o["at-once"])
                count = min(2 * most if o["at-once"] else max(batch.ROUND, 2 * most), o["cards"] - sum(counts.values()) if o["cards"] else 99)
                still = lambda x: any(c["id"] == x for c in data["cards"]) and status.get(x, {}).get("state") != "done"
                back = [x for x in again if still(x)]
                taken = status | {x: {"state": "done", "proven": True} for x in back}
                chosen = []
                if o["at-once"] != 1 and count > 1:
                    chosen = [x for x in prepared.chosen if still(x) and x not in back] if prepared else []
                    chosen = chosen or batch.choose(data, taken, o["group"], count)
                chosen = back + chosen
                if len(chosen) > 1 or back:
                    t, alone, nxt_ = time.time(), [], []

                    def ahead(whole: list[str]):
                        """While these are compiled: the comparisons of the cards after them."""
                        if o["cards"] and sum(counts.values()) + 2 * len(chosen) >= o["cards"]:
                            return None
                        d, s = cards._load(dest)
                        later = batch.choose(d, s | {x: {"state": "done", "proven": True} for x in whole}, o["group"], count)
                        if len(later) > 1:
                            nxt_.append(batch.Ahead(dest, d, later, project, batch.workers(o["at-once"], batch.ROOM + batch.build_room(project))))
                            return nxt_[0].busy
                    ready, prepared, again = prepared, None, []
                    for cid, got in _several(dest, project, chosen, most, say, stop, ready, ahead, turns):
                        if got == "alone":
                            alone.append(cid)
                        elif got == "again":
                            again.append(cid)
                        elif got == "rest":
                            cards.block(dest, cid, _left(dest, cid))
                            counts["blocked"] += 1
                        elif got != "cut":
                            counts[got] += 1
                    say(f"  {len(chosen) - len(alone) - len(again)} cards in {(time.time() - t) / 60:.1f} min" + (f", {len(alone)} more on their own" if alone else "") + "".join(f"{'. ' if not i else ', '}{k} {v:.0f} s{f' for {batch.TIMES[k]}' if batch.TIMES.get(k, 0) > 1 else ''}" for i, (k, v) in enumerate(batch.TOOK.items())))
                    prepared = nxt_[0] if nxt_ else None
                    singles = [(cid, NONE, 0) for cid in alone]
                else:
                    singles = []
                if (len(chosen) > 1 or back) and not singles:
                    continue
            else:
                singles = []
            full = bool(o["cards"]) and sum(counts.values()) + len(left) >= o["cards"]
            turn = second and left and (len(left) >= 8 or not nxt or full)  # changing models takes a minute: collect some first
            for cid, model, tries in singles or ([(k, second, TRIES[1]) for k in left] if turn else [(nxt["id"], models[0], TRIES[0])]):
                if (here / "stop").exists() or time.time() > ends:
                    break
                t = time.time()
                cards.Now.begin(dest, [cid])
                say(f"{cid} with {model.split('-')[0]}" if model != NONE else cid)
                try:
                    got = _do(dest, cid, project, model, ask, tries, o["minutes"], say)
                    errors = 0
                except (RuntimeError, ValueError, KeyError, OSError, subprocess.TimeoutExpired) as e:
                    say(f"  {type(e).__name__}: {str(e)[:500]}")
                    got, errors = "failed", errors + 1
                    if errors == 3:
                        raise Stop("Three cards in a row failed before anything could be compared. Something else is wrong: see the last lines of run.log.")
                    if model == NONE:
                        cards.block(dest, cid, f"{cards.BETTER}: {e}")
                        got = "blocked"
                if got == "rest":
                    cards.block(dest, cid, _left(dest, cid))
                    counts["blocked"] += 1
                elif got == "failed":
                    last = bool(turn)  # with one model only, the card waits for a run with both
                    state, total = here / "run" / (cid + ".json"), len(cards._load(dest)[0].get("generated", {}).get(cid, {}).get("exports", {}))
                    cards.block(dest, cid, WAITING if not last else f"{cards.STUCK}, see {state.name}: a person or a stronger model has to look at it ({total} functions)")
                    if last or not second:
                        counts["blocked"] += 1
                elif got != "cut":  # its parts are cards of their own
                    counts[got] += 1
                say(f"  {got}, {(time.time() - t) / 60:.0f} min")
    except Stop as e:
        why = str(e)
    except KeyboardInterrupt:
        why = "Stopped from the keyboard. The next run goes on with the same card."
    finally:
        cards.Now.end()
        batch.Ahead.halt()
    end = f"{why} This run: {counts['done']} done, {counts['blocked']} set aside, {(time.time() - began) / 3600:.1f} hours."
    if not cards.pick(*cards._load(dest)):
        end += "\nEvery card had its turn. When none is set aside any more, the last step of the pipeline is to test the whole program: see \"The last step\" in the README."
    say(end)
    return cards.progress(dest)
