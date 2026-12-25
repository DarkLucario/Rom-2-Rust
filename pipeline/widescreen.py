"""rom2rust widescreen: the steps and the list of places that make a ported program fill an Android screen.

Every platform in platforms.json has `screen` (original size or null), `shape` (as a player saw it) and `wide` (which steps below).
"""
import json
import os
import re
from pathlib import Path

from pipeline import cards, common

ROOT = Path(__file__).resolve().parents[1]
KIT = ROOT / "widescreen_files/wide.rs"
PLATFORMS = {p["id"]: p for p in json.loads((ROOT / "platforms.json").read_text("utf-8"))["platforms"]}

STEPS = {
    "tiles": """This is a 2D machine. The game has to draw more columns of its world.
1. Renderer: draw `io.screen.width` columns, not the original number. The world starts `wide::side()` pixels further left.
2. Background maps: the original loads only the columns that were visible, and its map memory wraps around (256 or 512 pixels).
   Load the extra columns on both sides, and use a map buffer wider than the picture. Otherwise the level repeats at the sides.
3. Sprites: add `wide::side()` to the x of everything in the world. Use `wide::visible` in every check that skips or removes things off screen.
4. Camera: use `wide::camera`, so the view stops at the level's edges.
5. Score, life bars and text: `wide::hud` with Left, Center or Right.
6. Line effects, windows and fades must cover the full width.
7. Full-screen pictures, such as titles and menus, have no extra art. Draw them at the original width with `set_width`, or repeat or extend their border.
8. Enemies that start when they come into view would now start earlier. Keep the original distance for that rule, and only draw further.""",
    "3d": """This is a 3D machine. The camera has to see further to the left and right. The height stays the same.
1. Projection: `wide::projection` for each camera, or `wide::projection_rows` for GameCube and Wii. Do not stretch the finished picture.
2. Viewport and scissor: the full display width. If the original moves the centre of the screen by a fixed number, use half the new width.
3. Culling: whatever decides what is in view needs the wider angle, `wide::angle`. Otherwise objects vanish near the sides.
4. 2D parts drawn over the 3D picture: keep their shape, and place them with `wide::hud`. Full-screen fades must cover the full width.
5. Render targets, shadows and post effects: make them for the new width.
6. Films and still pictures keep their own shape.
7. Cutscenes may show things that were hidden beside the picture. Check each one, and keep the original shape for those that break.
8. If the game has its own widescreen option, port it and use it before you change anything else.
`rom2rust game` draws 2D only. A 3D port needs its own renderer.""",
    "app": """This program had no fixed screen, or had a list of sizes.
1. Take the size from the display each time it changes. Remove fixed window sizes, resolution lists and 4:3 checks.
2. Android manifest: `resizeableActivity="true"`, no `maxAspectRatio`, and draw beside the camera hole.
3. Layouts: let the content grow. Do not scale the whole window. On a wide screen, put panels next to each other.
4. If it has a 3D camera: `wide::projection`, and `wide::angle` for culling. If it is a 2D game: draw more of the world, with `wide::side` and `wide::camera`.""",
    "flash": """Flash draws shapes, so it can show more without losing sharpness.
1. Use the stage's height for the scale. The extra room is left and right of the stage.
2. Things that wait beside the stage become visible. Hide them until they enter, or extend the background.
3. Place buttons and scores with `wide::hud`.
4. If the background ends at the stage's edge, extend it with its own colour or pattern.""",
}

CHECKS = """Check, in this order:
- [ ] WIDE-01 At the original width everything is still the same: run every comparison with the original again. `wide::set` is never called there.
- [ ] WIDE-02 On a 16:9 and on a 20:9 display, gameplay fills the screen. Nothing is stretched, missing or repeated at the sides.
- [ ] WIDE-03 Nothing appears or vanishes in view at the sides. Scores and menus are in the right place.
WIDE-02 and WIDE-03 need a person or a screenshot from a real run. Compiling is no proof."""

NAMED = re.compile(
    r"\b(?:DISPLAY|SCREEN|SCR|VIEWPORT|LCD|STAGE|FB|FRAMEBUFFER)_?(?:WIDTH|XSIZE|SIZE_X)\b|\b[sg]_?(?:screen|display|viewport)_?width\b"
    r"|\b(?:gluPerspective|glFrustum|glOrtho|glViewport|glScissor|sceG[a-z]+(?:Perspective|Ortho)|sceGu(?:Viewport|Scissor|Offset|DispBuffer)"
    r"|gu(?:Perspective|Frustum|Ortho)F?|C?_?MTX(?:Light)?(?:Perspective|Frustum|Ortho)|GXSet(?:Viewport|Scissor|DispCopySrc)\w*|gs?DPSetScissor|gs?SPViewport"
    r"|SetGeom(?:Offset|Screen)|SetDef(?:Draw|Disp)Env|D3DX?Matrix(?:Perspective|Ortho)\w*|XMMatrix(?:Perspective|Ortho)\w*|perspectiveM|frustumM|orthoM"
    r"|setRequestedOrientation|(?:max|screen)?_?aspect_?(?:ratio)?|screenOrientation|resizeableActivity|scaleMode)\b", re.I)
NAMED_WORDS = ("width", "xsize", "size_x", "perspective", "frustum", "ortho", "viewport", "scissor", "sceguoffset", "scegudispbuffer", "dispcopysrc",
               "setgeom", "setdefd", "orientation", "aspect", "resizeable", "scalemode")
# 4/3, 16/9 and the PSP's shape: as a division, a decimal number, or the bits of a float in recovered code
SHAPE = re.compile(r"(?<![\w.])(?:1\.33+\d*|1\.77+[78]?|1\.7647\d*|(?:4|16)(?:\.0*)?f?\s*/\s*(?:3|9)(?:\.0*)?)f?(?![\w.])|0x3faaaaa[ab]|0x3fe38e3[89]|0x3fe1e1e2", re.I)
SHAPE_WORDS = ("1.33", "1.77", "1.76", "/", "0x3faaaaa", "0x3fe38e3", "0x3fe1e1e2")
NEAR = re.compile(r"screen|scr_|width|clip|cull|view|camera|scroll|window|\bWIN\d|\bbounds?\b|visible|(?:^|[^a-z])(?:x|pos_?x|x_?pos|x2?|right|left)(?:[^a-z]|$)|x\d?\s*[<>=+-]", re.I)
CAMERA = re.compile(r"camera|viewport|parallax|frustum|cull|tilemap|scroll", re.I)
MORE = {".xml", ".as"}  # read as they are: no C comments


def _find(text: str, low: str, words, pattern) -> set[int]:
    """The numbers of the lines where `pattern` is found. Only lines with one of `words` are tried, which is far quicker."""
    begins = set()
    for word in words:
        at = low.find(word)
        while at >= 0:
            begins.add(low.rfind("\n", 0, at) + 1)
            end = low.find("\n", at)
            at = low.find(word, end) if end >= 0 else -1
    good, line, last = set(), 1, 0
    for begin in sorted(begins):
        line, last = line + text.count("\n", last, begin), begin
        end = text.find("\n", begin)
        if pattern(text[begin:end if end >= 0 else len(text)]):
            good.add(line)
    return good


def scan(root: Path, platform: dict) -> list[tuple[str, list[int], list[int]]]:
    """(file, lines that are about the screen's width, lines that may be), the busiest file first. Reads only."""
    screen, number, words = platform["screen"], None, []
    if screen:
        w = screen[0]
        words = sorted({str(n) for n in (w, w - 1, w + 1, w // 2)} | {f"{n:x}" for n in (w, w - 1, w // 2)})
        number = re.compile(r"(?<![\w.])(?:" + "|".join(str(n) for n in (w, w - 1, w + 1, w // 2)) + "|0x0*(?:" + "|".join(f"{n:x}" for n in (w, w - 1, w // 2)) + r"))(?:u|l|\.0*f?)?(?![\w.])", re.I)
    found = []
    for path in _sources(root):
        text = path.read_text("utf-8", "replace").replace("\r\n", "\n")
        if path.suffix.lower() not in MORE:
            text = cards._strip(text)
        low = text.lower()
        if len(low) != len(text):  # a few letters change length in lower case
            low = text
        sure = _find(text, low, NAMED_WORDS, NAMED.search)
        maybe = _find(text, low, words, lambda line: number.search(line) and NEAR.search(line)) if number else set()
        if platform["wide"] != "tiles":
            maybe |= _find(text, low, SHAPE_WORDS, SHAPE.search)
        name = path.relative_to(root).as_posix()
        if sure or maybe or CAMERA.search(path.stem):
            found.append((name, sorted(sure), sorted(maybe - sure)))
    return sorted(found, key=lambda f: (-len(f[1]), -len(f[2]), f[0]))


def _sources(root: Path):
    yield from cards._files(root)
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in cards.SKIP and not d.startswith("."))
        yield from (Path(folder, n) for n in sorted(names) if Path(n).suffix.lower() == ".as" or n == "AndroidManifest.xml")


def _platform(project: Path, given: str | None) -> dict:
    if not given and (project / "port.toml").is_file():
        import tomllib
        given = tomllib.loads((project / "port.toml").read_text("utf-8")).get("project", {}).get("platform")
    if given not in PLATFORMS:
        raise ValueError(("Unknown platform: " + given if given else "Name the original platform at the end of the command") + ". Choose one of: " + ", ".join(PLATFORMS))
    return PLATFORMS[given]


def _lines(numbers: list[int], most: int = 40) -> str:
    return ", ".join(map(str, numbers[:most])) + (f" and {len(numbers) - most} more" if len(numbers) > most else "")


def guide(platform: dict, source: Path | None) -> str:
    size, shape = platform["screen"], platform["shape"]
    out = [f"# Widescreen: {platform['name']}", "", "Widescreen shows more of the world. It never stretches the picture. First finish the exact port, then do this.", ""]
    if size:
        out.append(f"Original picture: {size[0]} x {size[1]}, seen as {shape:.4g} : 1." + (f" {platform['wide_note']}" if platform.get("wide_note") else ""))
        out.append(f"In `setup()`: `width: {size[0]}, height: {size[1]}, shape: {shape:.7g}`, and `max_width` as the widest picture the game can draw.")
    elif platform.get("wide_note"):
        out.append(platform["wide_note"])
    out += ["", "## Steps", "", STEPS[platform["wide"]], "",
            "In the ported code, write `240 + wide::extra()` where the original has 240 and means the right edge. `extra()` is 0 in every comparison test, so those keep passing.",
            "At the start of each frame: `wide::set(width_now, original_width);`", "", "## Checks", "", CHECKS]
    if source:
        found = scan(source, platform)
        camera = [f[0] for f in found if CAMERA.search(Path(f[0]).stem) and Path(f[0]).suffix.lower() not in (".h", ".hpp")]
        named = [f for f in found if f[1]]
        maybe = [f for f in found if f[2] and not f[1]]
        out += ["", "## Places in the original", "", f"Source: {source}", "",
                "Do one file at a time in the port, then run its comparison again. Tick it here. `sure` is about the screen's shape. `look` has a number that may be: check what it means first.", ""]
        if camera:
            out += ["Read these first. Their names say that they move or fill the view, and they may load the world in tiles instead of pixels: " + ", ".join(camera[:20]) + (f" and {len(camera) - 20} more" if len(camera) > 20 else ""), ""]
        out += [f"- [ ] {n} | sure: {_lines(a)}" + (f" | look: {_lines(b)}" if b else "") for n, a, b in named]
        out += [f"- [ ] {n} | look: {_lines(b)}" for n, a, b in maybe[:80]]
        if len(maybe) > 80:
            out.append(f"\n{len(maybe) - 80} more files only have numbers to look at.")
        if not found:
            out.append("Nothing found. The size may be computed or in a data file. Search for where the picture is drawn.")
    return "\n".join(out) + "\n"


def install(project: Path) -> str:
    target = project / "src/wide.rs"
    if target.is_file():
        return ("Already there: " if target.read_bytes() == KIT.read_bytes() else "Kept your own version: ") + "src/wide.rs"
    target.write_bytes(KIT.read_bytes())
    return "Added: src/wide.rs"


def prepare(project: Path, *more: str) -> str:
    """`more` is a source or work folder, a platform id, or both."""
    project = common.rust_project(project)
    given = [m for m in more if m in PLATFORMS]
    folders = [m for m in more if m not in PLATFORMS]
    if len(given) > 1 or len(folders) > 1:
        raise ValueError("Give at most one source or work folder and one platform.")
    source = None
    if folders:
        source = Path(folders[0])
        if not source.is_dir():
            raise ValueError(f"No such folder or platform: {folders[0]}. A program file must go through rom2rust split first; then give its work folder.")
        source = source.resolve()
        if (source / cards.DATA / "cards.json").is_file():
            source = Path(cards._load(source)[0]["root"])
    platform = _platform(project, given[0] if given else None)
    note = project / "WIDESCREEN.md"
    done = [install(project)]
    if note.is_file():
        done.append("Kept WIDESCREEN.md with its ticks. Rename it to get a new one.")
    else:
        text = guide(platform, source)
        note.write_text(text, "utf-8", newline="\n")
        done.append("Wrote: WIDESCREEN.md" + (f", with {text.count('- [ ] ') - 3} files of the original to look at" if source else ". Add the source or work folder to the command to also list the places to change."))
    has_mod = (project / "src/lib.rs").is_file() and re.search(r"^\s*pub mod wide;", (project / "src/lib.rs").read_text("utf-8"), re.M)
    if not has_mod:
        done.append("In src/lib.rs add:  pub mod wide;")
    return "\n".join(done) + "\nNext: read WIDESCREEN.md and follow its steps. Then run: cargo test"
