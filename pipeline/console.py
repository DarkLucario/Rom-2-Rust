"""rom2rust console: put the GBA around a ported game, so that the whole program runs: screen, sound, interrupts, copying, its ROM's functions, clock, save chip and controller.

console_base/gba/ is copied each time. The links that belong to the game (`src/gba_links.rs`), Nintendo's music player (`src/music.rs`, for games that have it) and the app (`src/game.rs`) are written once and then left alone.
Run it again after the pipeline has written any port: the changes in the ports are only added where they are missing.
The port of a ROM without source gets console_base/rom/ instead."""
import re
import tomllib
from pathlib import Path

from pipeline import common, compare, game

BASE = Path(__file__).resolve().parents[1] / "console_base"
ITEM = re.compile(r'(// ITEM (\w+)\npub unsafe extern "C-unwind" fn (?:r#)?\w+\((.*)\)( -> .*)? \{\n    if let Some.*\n.*\n    \}\n)(.*)(\n\}\n// END)')
OWN = re.compile(r'^pub unsafe extern "C-unwind" fn (\w+)', re.M)
CHIP = re.compile(r"Flash|Sram|SiiRtc")  # Nintendo's own code for the cartridge: ported it would wait for a chip that is not there
IO = r"\(\(?IO_REGS\.get\(\) as \*mut u8\)\.add\(0x(?:ba|c6|d2|de|b8|c4|d0|dc)\) as \*mut u(?:16|32)\)"
STARTS_COPY = re.compile(rf"^( *(?:\*dmaRegs(?:_\d+)?\.wrapping_add\([25]\)|\*{IO}) = .*;)$", re.M)
WAITS = re.compile(r"^( *)while ([^\n]*) \{\n\1\}$", re.M)
NOTHING = re.compile(r"\.(?:get|add|cast|read_unaligned|read_volatile|wrapping_add|wrapping_offset|is_null)(?:::<[^>]*>)?\(")

LINKS = '''//! What belongs to this game in the GBA around it. Written once by `rom2rust console`; it is yours to change.
#![allow(unused, static_mut_refs)]
use crate::{{c_globals::*, gba}};

/// The console's own memory is ready: the ported code uses the same.
pub unsafe fn bind(io: *mut u8, colours: *mut u8, video: *mut u8, sprites: *mut u8, save: *mut u8) {{
{binds}}}
/// Before the game starts: its tables, and whatever else must be there.
pub unsafe fn prepare() {{{tables}}}
/// Where the original starts after its assembly.
pub unsafe fn main() {{ {main} }}
/// The function for an interrupt: 1 the picture is done, 2 a line is done, 4 the line the game asked for, 0x40 the timer of the link cable, 0x80 a word from it. 0: none.
pub unsafe fn interrupt(bit: u16) -> usize {{
{interrupt}}}
/// After the interrupt that follows every picture. For widescreen: set `gba::picture::BESIDE` (a map) or `AROUND` (any other screen) here.
pub unsafe fn after_picture() {{}}
'''
TABLE = '''    // The order of this table is the game's own. Look it up where the original fills it, or in its assembly (crt0.s).
    let which = match bit { 0x80 => 1, 0x40 => 2, 4 => 0, 2 => 3, 1 => 4, _ => return 0 };
    *(gIntrTable.get() as *const usize).add(which)
'''
STATES = '''
// ---- For saved states (gba/states.rs)
/// What changes besides the variables in `c_globals`: a `static mut` in a port, for example. Where it is, and its size.
pub unsafe fn more() -> Vec<(*mut u8, usize)> { vec![] }
/// A state has been put back. The program has moved by this many bytes since then, 0 in the same run: pointers are right again, but not what holds only a part of one.
pub unsafe fn again(_moved: usize) {}
'''
# The main loop waits for the next picture here. Nothing of the game lies on its stack then, so a state can be taken.
RESTS = re.compile(r"^(pub unsafe extern \"C-unwind\" fn (?:AgbMain|agbmain|main)\w*\(.*?^\})", re.M | re.S)
REST = re.compile(r"^( +)((?:\w+::)*(?:\w+__)?(?:WaitForVBlank|VBlankIntrWait|WaitVBlank)\w*\(\);)\n(\1?(?: {4})*\}|(?=    \}))", re.M)
NO_TABLE = "    0 // TODO: how the original finds the function for an interrupt is in its assembly (crt0.s)\n"


def _write(path: Path, old: str, new: str) -> bool:
    if new != old:
        path.write_text(new, "utf-8", newline="\n")
    return new != old


def lead(text: str, ours: set[str], src: Path, module: str = "gba") -> tuple[str, set[str]]:
    """Calls to the console's functions go to gba/. A game's own version is kept, unless it only talks to a chip on the cartridge."""
    led, own = set(), {}

    def one(m: re.Match) -> str:
        name, body = m[2], m[5]
        if name not in ours:
            return m[0]
        to = re.match(r" *crate::(\w+)::(?:r#)?(\w+)\(", body)
        if to and to[1] != module:
            if to[1].startswith("port_"):
                if not CHIP.search(name):
                    return m[0]
            else:  # written by hand for this project
                if to[1] not in own:
                    own[to[1]] = set(OWN.findall((src / f"{to[1]}.rs").read_text("utf-8"))) if (src / f"{to[1]}.rs").is_file() else {to[2]}
                if to[2] in own[to[1]]:
                    return m[0]
        led.add(name)
        given = ", ".join(x.split(":")[0].strip() + " as _" for x in re.findall(r"(?:r#)?\w+: ", m[3]))
        return f"{m[1]}    crate::{module}::{name}({given}){' as _' if m[4] else ''}{m[6]}"
    return ITEM.sub(one, text), led


def hook(text: str) -> str:
    """Time passes in a loop that only looks, and a write that starts a copy does the copy."""
    text = re.sub(r"\n *crate::gba::line_passes\(\);$", "", text, flags=re.M)  # so that this can run again, also with better rules
    text = STARTS_COPY.sub(r"\1 crate::gba::dma();", re.sub(r"(?: crate::(?:gba|hardware)::dma\(\);)+$", "", text, flags=re.M))

    def wait(m: re.Match) -> str:
        # Not a condition that calls something or that counts: such a loop goes on by itself.
        if "{" in m[2] or re.search(r"\w\(", NOTHING.sub(".", m[2])) or ".get" not in NOTHING.sub(lambda x: x[0].replace("(", " "), m[2]):
            return m[0]
        return f"{m[1]}while {m[2]} {{\n{m[1]}    crate::gba::line_passes();\n{m[1]}}}"
    return WAITS.sub(wait, text)


SONG = re.compile(r"^( *)(let (?:mut )?song: \*const Song = songTable\.wrapping_add\((\w+) as usize\);)$", re.M)


def songs(text: str) -> str:
    """Nintendo's functions that start and stop a song take any number. One behind the end of the table does nothing on the console: `no_song` in m4a.rs."""
    return SONG.sub(lambda m: f"{m[1]}if crate::music::no_song({m[3]}) {{ return; }}\n{m[0]}", re.sub(r"^ *if crate::music::no_song\(\w+\) \{ return; \}\n", "", text, flags=re.M))


def _start(src: Path) -> str | None:
    for name in ("AgbMain", "agbmain", "main"):
        for f in sorted(src.glob("port_*.rs")):
            if re.search(rf'^pub unsafe extern "C-unwind" fn {name}\(\)', f.read_text("utf-8"), re.M):
                return f"let _ = crate::{f.stem}::{name}();"
    return None


def music(src: Path, calls: str) -> tuple[str, str | None]:
    """Nintendo's music player has its inner part in assembly (m4a_1.s), so no card has it. If this game's C has the rest, write that part for it."""
    at, types = src / "music.rs", (src / "c_types.rs").read_text("utf-8")
    pitch = next((f.stem for f in sorted(src.glob("port_*.rs")) if re.search(r"^pub unsafe extern \"C-unwind\" fn MidiKeyToFreq\(", f.read_text("utf-8"), re.M)), None)
    missing = {m[2] for m in ITEM.finditer(calls) if "is not ported yet" in m[5]}
    if at.is_file():
        return lead(calls, missing & set(OWN.findall(at.read_text("utf-8"))), src, "music")[0], None
    if "SoundMain" not in missing or not pitch or not all(re.search(rf"^pub struct {x}\b", types, re.M) for x in ("SoundInfo", "SoundChannel", "MusicPlayerTrack")):
        return calls, None
    text = (BASE / "m4a.rs").read_text("utf-8").replace("port_src_m4a_c_001a", pitch)
    at.write_text(text, "utf-8", newline="\n")
    return lead(calls, missing & set(OWN.findall(text)), src, "music")[0], "Written: src/music.rs, Nintendo's music player with its mixer. Set music::SONGS where the game's table of songs is made. Listen to a song and compare it with the original: gba-headless --hear"


def rest(text: str) -> str:
    """Before and after the main loop waits for the next picture, it says so: gba/states.rs."""
    if "states::resting(" in text:
        return text
    return RESTS.sub(lambda f: REST.sub(r"\1crate::gba::states::resting(true);\n\1\2\n\1crate::gba::states::resting(false);\n\3", f[0]) if "loop {" in f[0] or "while true" in f[0] else f[0], text)


def _rom(project: Path) -> str:
    """The console around the port of a ROM. There is nothing to lead: such a port keeps all memory where the original has it, and asks `gba.rs` for everything."""
    src = project / "src"
    cargo = tomllib.loads((project / "Cargo.toml").read_text("utf-8"))
    crate = cargo.get("lib", {}).get("name") or cargo["package"]["name"].replace("-", "_")
    program = (BASE / "rom/headless.rs").read_text("utf-8").replace("use port::", f"use {crate}::")
    files = {src / "gba.rs": BASE.parent / "rom_files/gba.rs", src / "console/mod.rs": BASE / "rom/mod.rs", src / "console/picture.rs": BASE / "gba/picture.rs", src / "console/sound.rs": BASE / "gba/sound.rs"}
    for to, text in [*((to, f.read_text("utf-8")) for to, f in files.items()), (src / "bin/headless.rs", program)]:
        to.parent.mkdir(exist_ok=True)
        _write(to, to.read_text("utf-8") if to.is_file() else "", text)
    lib = src / "lib.rs"
    text = lib.read_text("utf-8")
    if not re.search(r"^\s*pub mod console;", text, re.M):
        lib.write_text(text.rstrip("\n") + "\npub mod console;\n", "utf-8", newline="\n")
    said = ["Written: src/console/, the GBA around the port, and src/bin/headless.rs, which plays it without a window.",
            f'Play: cargo run --release --bin headless -- game.gba --out port --frames 3000 --input keys.txt   (in "{project}")',
            "The original, with the same files: rom2rust emulate game.gba --out original --frames 3000 --input keys.txt"]
    if missing := (src / "rom_calls.rs").read_text("utf-8").count("is not ported yet"):
        said.append(f"To do: {missing} functions are not ported yet. The game stops where it needs one: rom2rust run")
    return "\n".join(said)


def install(project: Path) -> str:
    project = common.rust_project(project)
    src = project / "src"
    calls = src / "c_calls.rs"
    if (src / "rom_calls.rs").is_file() and not calls.is_file():
        return _rom(project)
    if not calls.is_file():
        raise ValueError("This needs a project whose C the pipeline has ported (src/c_calls.rs is missing). Do its cards first: rom2rust run")
    if not (src / "c_data.rs").is_file():
        raise ValueError(f'The tables, texts and pictures of the game are not in the project yet. First: rom2rust work WORK_FOLDER data "{project}"')
    if "c_globals::room(" not in (src / "c_data.rs").read_text("utf-8"):
        raise ValueError(f'The tables in the project are from an older pipeline. First: rom2rust work WORK_FOLDER data "{project}"')
    said, todo = [], []
    variables, head = (src / "c_globals.rs").read_text("utf-8"), re.compile(r"^(?:/// Every variable that exists[^\n]*\n)?(?:static MADE|pub struct Global<).*?^impl<T> Global<T> \{.*?^\}\n", re.M | re.S)
    if "pub fn room(" not in variables:  # from an older pipeline
        (src / "c_globals.rs").write_text(head.sub(lambda _: head.search(compare.HEADS["c_globals.rs"])[0], variables, count=1), "utf-8", newline="\n")
    (src / "gba").mkdir(exist_ok=True)
    ours = set()
    for f in (BASE / "gba").glob("*.rs"):
        text = f.read_text("utf-8")
        ours |= set(OWN.findall(text))
        old = (src / "gba" / f.name).read_text("utf-8") if (src / "gba" / f.name).is_file() else ""
        _write(src / "gba" / f.name, old, text)
    links = src / "gba_links.rs"
    if not links.is_file():
        there = set(re.findall(r"^pub static (\w+): Global<", (src / "c_globals.rs").read_text("utf-8"), re.M))
        binds = "".join(f"    {name}.bind({what}.cast());\n" for name, what in (("IO_REGS", "io"), ("PALETTE_RAM", "colours"), ("VIDEO_RAM", "video"), ("SPRITE_RAM", "sprites"), ("SAVE_RAM", "save")) if name in there)
        start = _start(src)
        if not start:
            todo.append("say in src/gba_links.rs where the game starts (no AgbMain was found)")
        if "gIntrTable" not in there:
            todo.append("say in src/gba_links.rs how the game finds the function for an interrupt")
        links.write_text(LINKS.format(binds=binds, tables=" crate::c_data::connect(); ", main=start or 'todo!("call the first function of the game")',
                                      interrupt=TABLE if "gIntrTable" in there else NO_TABLE), "utf-8", newline="\n")
        said.append("Written: src/gba_links.rs. Check it once: it holds what belongs to this game.")
    text = links.read_text("utf-8")
    _write(links, text, text if "pub unsafe fn more" in text else text + STATES)
    text = calls.read_text("utf-8")
    new, led = lead(text, ours, src)
    if "pub fn places()" not in new:  # from an older pipeline, or a game that never cuts a pointer
        item = "// ITEM to_32\n" + compare.LOW + "\n// END"
        new = re.sub(r"// ITEM to_32\n.*?\n// END", lambda _: item, new, count=1, flags=re.S) if "// ITEM to_32\n" in new else new + "\n" + item + "\n"
    # A number that no pointer got from to_32 can be the address of a script or a table from assembly.
    new = new.replace("{ 0 => v as *mut T, place =>", "{ 0 => { let told = crate::c_data::real(low as u32); if told.is_null() { v as *mut T } else { told.cast() } } place =>")
    new, told = music(src, new)
    if told:
        said.append(told)
    _write(calls, text, new)
    said.append(f"{len(led)} functions of the console are led to src/gba/.")
    changed, player = 0, (src / "music.rs").is_file() and "pub fn no_song(" in (src / "music.rs").read_text("utf-8")
    for f in src.glob("port_*.rs"):
        text = f.read_text("utf-8")
        changed += _write(f, text, rest(songs(hook(text)) if player else hook(text)))
    said.append(f"{changed} ports changed: copies are done when they start, and time passes in loops that wait.")
    lib = src / "lib.rs"
    text = lib.read_text("utf-8")
    missing = [m for m in ("gba", "gba_links", *(["music"] if told else [])) if not re.search(rf"^\s*pub mod {m};", text, re.M)]
    if missing:
        at = m.start() if (m := re.search(r"^(?:pub )?mod ", text, re.M)) else len(text)
        lib.write_text(text[:at] + "".join(f"pub mod {x};\n" for x in missing) + text[at:], "utf-8", newline="\n")
    app, demo = src / "game.rs", (game.BASE / "src/game.rs").read_text("utf-8")
    if (src / "base/mod.rs").is_file() and (not app.is_file() or app.read_text("utf-8") == demo):
        app.write_text((BASE / "game.rs").read_text("utf-8"), "utf-8", newline="\n")
        said.append("Written: src/game.rs, the app: controller and touch, picture, save file.")
    elif not (src / "base/mod.rs").is_file():
        todo.append("for the Android app, make a project with `rom2rust game` and port into that")
    nobody = [m[2] for m in ITEM.finditer(new) if "is not ported yet" in m[5]]
    if nobody:
        todo.append(f"{len(nobody)} functions that the game calls exist nowhere yet, mostly from assembly: {', '.join(nobody[:12])}{' ...' if len(nobody) > 12 else ''}")
    return "\n".join([*said, *(f"To do: {x}" for x in todo), "Then look for crashes in the whole game: rom2rust swarm " + str(project)])
