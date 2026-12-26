"""The fifth look of `rom2rust qa`: the same memory in the original and in the port, frame by frame.

A picture shows only what is on the screen. The Pokemon, the bag or a counter can be wrong for hours before anyone sees it.
`memory` in qa.json names what to follow, with the names from the C code: {"party": "gParties", "options": "*gSaveBlock2Ptr", "money": "gSaveBlock1Ptr->money"}. A star means: all that this pointer leads to.
Something that holds addresses is longer in the port, so it cannot be followed as a whole: name its fields. Fields need the ROM's .elf, and the
debugger of the ARM compiler in tools/.

`chance` names the places of the random numbers. The real processor's speed decides where they start, and they go on while it works, so a port
cannot have the same ones by itself. In a step where they differ, or where the console was late and they went on in the middle of its work, the port gets the original's values there, and in the places of `with_chance`:
those that hold what was made from random numbers, such as the save. Name only plain data there, nothing that belongs together with other memory.
The report says how often that was. A port that asks for more or fewer random numbers than the original shows up there, and all other differences are real.

The console sometimes needs more than one frame for its work. The emulator writes down in which frames the game asked for the buttons (`asked`),
and the port's N-th look at them waits for the frame of the original's N-th look (`steps`). So both have done the same work after the same frame.

Where that is in the original comes from the ROM's symbols (.elf, .sym or .map next to it), or for the known games without any from rom_files/places.json.
In the port, `prepare` writes examples/parts/memory.rs. The project's examples/play.rs calls it after every frame:
    #[path = "parts/memory.rs"] mod memory;
    let mut follow = memory::Follow::new(out);      // once, when FOLLOW is set
    follow.frame(f);                                // after frame f, before anything else looks at it
`play memory` prints `memory::sizes()`. STEPS=FILE has the frames of the original's looks at the buttons: `hardware::STEPS` gets them, and the function
that reads the buttons calls `hardware::asked()` first.
"""
import json
import re
from pathlib import Path

from pipeline import common, leash, relatives

PLACES = common.ROOT / "rom_files/places.json"
RUST = '''// Written by `rom2rust qa` from qa.json. Do not edit.
use std::io::{BufRead, Write};

/// What is followed: its name, where it is now (null when it is not there), and how many bytes.
#[allow(unused_unsafe)]
fn places() -> Vec<(&'static str, *const u8, usize)> {
    unsafe { vec![
%s    ] }
}

/// Writes how this memory changes to memory.tsv, in the same way as the emulators do with --follow.
/// SAME=FILE: how it went in the original, see `Original`.
pub struct Follow { to: std::io::BufWriter<std::fs::File>, was: Vec<Option<Vec<u8>>>, original: Option<Original> }

/// The file's lines: how many frames the original is behind, its memory.tsv, the names that chance decides,
/// those that change with them, and the frames after which it had finished its work.
/// When one of the first names differs after such a frame, or the console was late in this step (its random numbers went on in the middle of the work), all of them get the bytes that they have in the original, and same.tsv says so.
struct Original { lag: u32, lines: std::io::Lines<std::io::BufReader<std::fs::File>>, next: Option<(u32, String, usize, Vec<u8>)>, chance: Vec<String>, with: Vec<String>, done: std::collections::VecDeque<u32>, last: u32, now: std::collections::HashMap<String, Vec<u8>>, others: std::fs::File }
impl Original {
    fn new(file: &str, out: &std::path::Path) -> Self {
        let text = std::fs::read_to_string(file).unwrap();
        let x: Vec<&str> = text.lines().collect();
        let mut lines = std::io::BufReader::new(std::fs::File::open(x[1]).unwrap()).lines();
        lines.next();
        let mut new = Self { lag: x[0].parse().unwrap(), lines, next: None, chance: x[2].split(' ').map(String::from).collect(), with: x[3].split(' ').map(String::from).collect(), done: x[4].split(' ').map(|n| n.parse().unwrap()).collect(), last: 0, now: Default::default(), others: std::fs::File::create(out.join("same.tsv")).unwrap() };
        new.read();
        new
    }
    fn read(&mut self) {
        self.next = self.lines.next().map(|line| {
            let line = line.unwrap();
            let x: Vec<&str> = line.split('\\t').collect();
            (x[0].parse().unwrap(), x[1].into(), usize::from_str_radix(x[2], 16).unwrap_or(usize::MAX), (0..x[3].len() / 2).map(|i| u8::from_str_radix(&x[3][2 * i..2 * i + 2], 16).unwrap()).collect())
        });
    }
    fn frame(&mut self, frame: u32) {
        while let Some((_, name, at, bytes)) = self.next.take_if(|x| x.0 <= frame + self.lag) {
            if at == usize::MAX { self.now.remove(&name); } else {
                let now = self.now.entry(name).or_default();
                if now.len() < at + bytes.len() { now.resize(at + bytes.len(), 0); }
                now[at..at + bytes.len()].copy_from_slice(&bytes);
            }
            self.read();
        }
        while self.done.front().is_some_and(|x| *x < frame + self.lag) { self.last = self.done.pop_front().unwrap(); }
        if self.done.front() != Some(&(frame + self.lag)) { return; }
        let late = self.last + 1 < frame + self.lag;
        let here: Vec<_> = places().into_iter().filter(|x| !x.1.is_null()).filter_map(|(name, at, size)| self.now.get(name).filter(|x| x.len() == size).map(|x| (name, at, x))).collect();
        // Safety: the game's thread waits between two frames.
        let other: Vec<&str> = here.iter().filter(|x| self.chance.iter().any(|c| c == x.0) && unsafe { std::slice::from_raw_parts(x.1, x.2.len()) } != &x.2[..]).map(|x| x.0).collect();
        if other.is_empty() && !late { return; }
        writeln!(self.others, "{frame}\\t{}\\t{}", if late { "late" } else { "" }, other.join(" ")).unwrap();
        for (_, at, to) in here.iter().filter(|x| self.chance.iter().chain(&self.with).any(|c| c == x.0)) { unsafe { std::ptr::copy_nonoverlapping(to.as_ptr(), *at as *mut u8, to.len()); } }
    }
}

impl Follow {
    pub fn new(out: &std::path::Path) -> Self {
        let mut to = std::io::BufWriter::new(std::fs::File::create(out.join("memory.tsv")).unwrap());
        writeln!(to, "frame\\tname\\toffset\\tbytes").unwrap();
        Self { to, was: places().iter().map(|_| None).collect(), original: std::env::var("SAME").ok().map(|f| Original::new(&f, out)) }
    }
    pub fn frame(&mut self, frame: u32) {
        if let Some(x) = &mut self.original { x.frame(frame); }
        for ((name, at, size), was) in places().into_iter().zip(&mut self.was) {
            if at.is_null() {
                if was.take().is_some() { writeln!(self.to, "{frame}\\t{name}\\t-\\t").unwrap(); }
                continue;
            }
            // Safety: the game's thread waits between two frames.
            let now = unsafe { std::slice::from_raw_parts(at, size) };
            let mut a = 0;
            while a < size {
                let b = match was { None => size, Some(was) => a + now[a..].iter().zip(&was[a..]).take_while(|(x, y)| x != y).count() };
                if b > a {
                    write!(self.to, "{frame}\\t{name}\\t{a:x}\\t").unwrap();
                    for x in &now[a..b] { write!(self.to, "{x:02x}").unwrap(); }
                    writeln!(self.to).unwrap();
                }
                a = b + 1;
            }
            match was { Some(was) => was.copy_from_slice(now), None => *was = Some(now.to_vec()) }
        }
    }
}
impl Drop for Follow { fn drop(&mut self) { let _ = self.to.flush(); } }

/// For `play memory`: how many bytes each one has.
pub fn sizes() {
%s}

fn size_of<T>(_: &port::c_globals::Global<T>) -> usize { std::mem::size_of::<T>() }
fn size_to<T>(_: &port::c_globals::Global<*mut T>) -> usize { std::mem::size_of::<T>() }
/// The size of a field. Nothing is read.
unsafe fn size_at<T, F>(_: *mut T, field: unsafe fn(*const T) -> *const F) -> usize { let _ = field; std::mem::size_of::<F>() }
'''


def _parts(name: str, what: str) -> tuple[bool, str, str, str]:
    """What qa.json wants to follow: with a star or not, the variable, "->", "." or nothing, and the field."""
    m = re.fullmatch(r"(\*?)([A-Za-z_]\w*)(?:(->|\.)([A-Za-z_][\w.]*))?", what)
    if not re.fullmatch(r"[\w-]+", name) or not m or m[1] and m[3]:
        raise ValueError(f'"memory" in qa.json needs names like "party": "gParties", "options": "*gSaveBlock2Ptr" or "money": "gSaveBlock1Ptr->money", not {name}: {what}')
    return bool(m[1]), m[2], m[3] or "", m[4] or ""


def _debugger() -> Path | None:
    return next(iter(sorted(common.TOOLS.glob("arm-gnu-*/bin/arm-none-eabi-gdb.exe"), reverse=True)), None)


def fields(elf: Path, wants: dict[str, str]) -> dict[str, tuple[int, int]]:
    """{name: (offset, bytes)} of fields, and of what a pointer leads to, from what the compiler wrote into the .elf for its debugger."""
    gdb = _debugger()
    if not gdb or not wants:
        return {}
    ask = []
    for name, what in wants.items():
        star, c, arrow, field = _parts(name, what)
        at = f"(int)&{c}{arrow}{field} - (int){'' if arrow == '->' else '&'}{c}" if arrow else "0"
        ask += ["-ex", f'printf "%s %d %d\\n", "{name}", {at}, (int)sizeof({"*" if star else ""}{c}{arrow}{field})']
    said = leash.run([str(gdb), "-nx", "-batch", *ask, str(elf)], capture_output=True, text=True, errors="replace", timeout=120).stdout
    return {m[1]: (int(m[2]), int(m[3])) for m in re.finditer(r"^([\w-]+) (\d+) (\d+)$", said, re.M)}


def prepare(project: Path, wants: dict) -> bool:
    """Writes the port's side. False when its player program does not use it."""
    play, to = project / "examples/play.rs", project / "examples/parts/memory.rs"
    if not wants or not play.is_file() or "parts/memory.rs" not in play.read_text("utf-8"):
        return False
    rows, sizes = "", ""
    for name, what in wants.items():
        star, c, arrow, field = _parts(name, what)
        x = f"port::c_globals::{c}"
        here = f"*{x}.get() as *const u8" if star else f"port::c_globals::{c}.get() as *const u8"
        size = f"size_{'to' if star else 'of'}(&{x})"
        if arrow:  # `field` of a null pointer is never touched: only its address is taken, and only its type is asked for
            here = f"{{ let p = *{x}.get(); if p.is_null() {{ std::ptr::null() }} else {{ &raw const (*p).{field} as *const u8 }} }}" if arrow == "->" else f"&raw const (*{x}.get()).{field} as *const u8"
            size = f"size_at({'*' if arrow == '->' else ''}{x}.get(), |p| &raw const (*p).{field})"
        rows += f'        ("{name}", {here}, {size}),\n'
        sizes += f'    println!("{name} {{:x}}", unsafe {{ {size} }});\n'
    text = RUST % (rows, sizes)
    to.parent.mkdir(exist_ok=True)
    if not to.is_file() or to.read_text("utf-8") != text:
        to.write_text(text, "utf-8", newline="\n")
    return True


def places(rom: Path, wants: dict) -> tuple[dict[str, tuple[str, int]], str]:
    """{name: (ADDRESS or POINTER+OFFSET as --follow wants it, bytes or 0 when not known)} in the original, and where that is known from."""
    file, out = relatives.symbols_of(rom), {}
    if not file:
        sha = relatives.study(rom)["sha1"]
        game = next((g for g in json.loads(PLACES.read_text("utf-8"))["games"] if sha in g["sha1"]), None)
        if not game:
            return {}, "There are no symbols next to the ROM, and it is not one of the games in rom_files/places.json."
        return {n: (game["places"][w], 0) for n, w in wants.items() if w in game["places"]}, "rom_files/places.json"
    table = relatives.symbols(file)
    inside = fields(file, {n: w for n, w in wants.items() if not re.fullmatch(r"\w+", w)}) if file.suffix == ".elf" else {}
    for name, what in wants.items():
        star, c, arrow, _ = _parts(name, what)
        if c not in table or (star or arrow) and name not in inside:
            continue
        at, size, _ = table[c]
        offset, size = inside.get(name, (0, size))
        out[name] = (f"{at:x}+{offset:x}" if star or arrow == "->" else f"{at + offset:x}", size)
    return out, file.name


def arguments(wants: dict, found: dict, sizes: dict[str, int]) -> tuple[list[str], list[str]]:
    """The emulator's --follow options, and what had to be left out."""
    out, lost = [], []
    for name, what in wants.items():
        if name not in found:
            lost.append(f"{name}: {what} was not found in the original")
        elif name not in sizes:
            lost.append(f"{name}: not in the port")
        elif found[name][1] and found[name][1] != sizes[name]:
            lost.append(f"{name}: {found[name][1]} bytes in the original and {sizes[name]} in the port. It holds addresses, which are longer there, or the original's compiler made its parts longer (often to a multiple of 4): name its fields")
        else:
            out += ["--follow", f"{name}={found[name][0]}:{sizes[name]:x}"]
    return out, lost


def port_sizes(exe: Path) -> dict[str, int]:
    said = leash.run([str(exe), "memory"], capture_output=True, text=True, timeout=60).stdout
    return {n: int(s, 16) for n, s in (x.split(" ") for x in said.splitlines() if re.fullmatch(r"[\w-]+ [0-9a-f]+", x))}


def history(file: Path) -> dict[str, list[tuple[int, bytes | None]]]:
    """{name: [(frame, content since then)]}, each one different from the one before."""
    now, out, last = {}, {}, {}
    for line in file.read_text("ascii").split("\n")[1:]:
        if line.count("\t") != 3:
            continue
        frame, name, at, data = line.split("\t")
        if at == "-":
            now[name] = None
        elif now.get(name) is None:
            now[name] = bytearray.fromhex(data)
        else:
            a, data = int(at, 16), bytes.fromhex(data)
            now[name][a:a + len(data)] = data
        content = bytes(now[name]) if now[name] is not None else None
        rows = out.setdefault(name, [])
        if last.get(name) == frame:  # the same frame changes more than one place
            rows[-1] = (int(frame), content)
        else:
            rows.append((int(frame), content))
            last[name] = frame
    return out


def steps(file: Path) -> list[int]:
    """From the original's frames.tsv: the frames in which the game looked at the buttons. Its work for the time before is done then."""
    names, *rows = [x.split("\t") for x in file.read_text("utf-8").split("\n") if x]
    return [int(r[0]) for r in rows if r[names.index("asked")] == "1"] if "asked" in names else []


def compare(one: dict, two: dict, done: list[int], lag: int, best: dict[str, int]) -> tuple[bool, str, dict[str, int]]:
    """ONE and TWO are the histories of the original and the port. Whether each place is the same as long as ever, what to say about it, and the new best of each."""
    out, new, fine = [], {}, bool(done)
    for name, was in one.items():
        now, i, j, same, first, ends = two.get(name, []), -1, -1, 0, None, False
        for frame in done:
            while i + 1 < len(was) and was[i + 1][0] <= frame:
                i += 1
            while j + 1 < len(now) and now[j + 1][0] <= frame - lag:
                j += 1
            x, y = was[i][1] if i >= 0 else None, now[j][1] if j >= 0 else None
            ends = x == y
            same += ends
            if not ends and first is None:
                first = (frame, x, y)
        new[name] = max(same, best.get(name, 0))
        if first is None:
            out.append(f"- {name}: the same in all {len(done):,} steps. It changed {len(was) - 1:,} times")
            continue
        frame, x, y = first
        text = f"- {name}: the same in {same:,} of {len(done):,} steps. The first other one is frame {frame:,} (port: {frame - lag:,})"
        other = [k for k in range(min(len(x), len(y))) if x[k] != y[k]] if x is not None and y is not None else []
        if other:
            a = other[0] & ~3
            text += f": {len(other)} bytes from {other[0]:x}. At {a:x} it has {x[a:a + 8].hex(' ')}, the port {y[a:a + 8].hex(' ')}"
        else:
            text += f": it is there only in the {'port' if x is None else 'original'}"
        text += ". At the end they are the same" if ends else ". At the end they differ"
        if same < best.get(name, 0):
            fine = False
            text += f". It was {best[name]:,} before: something got worse"
        elif name not in best:
            fine = False
            text += ". This is the first time: look at it, then run this again"
        out.append(text)
    for name in best.keys() - one.keys():
        fine = False
        out.append(f"- {name}: not followed any more")
    return fine, "\n".join(out) or "Nothing was followed.", new
