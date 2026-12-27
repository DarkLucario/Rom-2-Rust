"""The feature map in PROGRESS.html: what the program can do, how much of each feature is done, and which features need each other.

A feature is found by the names of the files, code and tables together. For a ROM, which has no file names, it is what rom_data.py found out about each part.
Names that no rule knows become a feature of their own when enough cards share the first word, or when they have a lot of code. WORK_FOLDER/inputs/features.txt gives better names, one line each:
    What you play / Flying: src/fly*.c FUN_0801* recovered-c-012
`features_draw.js` draws it."""
from __future__ import annotations

import collections
import fnmatch
import functools
import re
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLAY, SEE, KEEP, OWN = "What you play", "What you see and hear", "What keeps it going", "Only in this program"
LARGE = 8000  # tokens of source that make a feature of its own, however few cards it has
SMALL, LOGIC, UNKNOWN = "Small parts", "Game logic", "Not understood yet"
# The first rule that fits counts. Each looks at the words of a name: `src/battle_main.c` is "battle main".
RULES = [(group, name, re.compile(rf"\b(?:{words})\b")) for group, name, words in (
    (KEEP, UNKNOWN, "unknown data"),
    (PLAY, "Computer opponents", "ai"),
    (PLAY, "Battles", "battles?|combat|fight(?:ing)?|attacks?|boss(?:es)?|enem(?:y|ies)|trainers?|weapons?|damage"),
    (KEEP, "Saving", r"saves?|saving|agb flash|sram|eeprom|checkpoints?"),
    (KEEP, "Playing together", "links?|librfu|rfu|wireless|multiplayer|multiboot|net|network|lobby|online|union room|trade|cable club|mystery (?:gift|event)|wonder news|record mixing"),
    (SEE, "Sound and music", "sounds?|music|audio|songs?|m4a|voicegroups?|sfx|cry|cries"),
    (SEE, "Title, intro and credits", "title|intro|credits|splash|ending|hall of fame|hof"),
    (PLAY, "Story and events", "scripts?|scrcmd|quests?|story|cutscenes?|scenes?|events?(?! objects?)|npcs?|byte code"),
    (PLAY, "Characters", "object events?|event objects?|players?|characters?|actors?|avatars?|followers?|units?|party"),
    (PLAY, "Items and shops", "items?|shops?|stores?|bag|inventory|money|coins?|loot|equipment|decorations?"),
    (PLAY, "Puzzles and small games", "mini ?games?|slot machine|roulette|puzzles?|lottery"),
    (SEE, "Text and dialogue", "texts?|strings?|messages?|dialog(?:ue)?s?|fonts?|naming|easy chat|braille"),
    (SEE, "Menus and settings", "menus?|options?|settings?|windows?|gui|ui|hud|config"),
    (PLAY, "World and maps", "maps?|overworld|ow|field|fieldmap|fldeff|tilesets?|weather|world|levels?|regions?|metatile|layouts?|landmark|doors?|areas?|positions?"),
    (KEEP, "Buttons and touch", "input|keys?|gamepads?|controllers?|touch|joypad|mouse|keyboard"),
    (KEEP, "Time", "clock|rtc|siirtc|timers?|timing|time|datetime|calendar"),
    (SEE, "Pictures and animation", "graphics|gfx|sprites?|backgrounds?|bg|palettes?|colou?rs?|render(?:er|ing)?|draw(?:ing)?|anims?|animations?|images?|shaders?|scanline|blit|gpu|decompress|tiles?|textures?|camera|icons?"),
    (KEEP, "Inner workings", "utils?|main|malloc|memory|math|tasks?|random|global|debug|common|helpers?|libc|dma3?|syscall|tables?|code in fast memory|macros"),
)]


@functools.lru_cache(None)
def _words(name: str) -> str:
    return re.sub(r"[\W_]+", " ", re.sub(r"(?<=[a-z])(?=[A-Z])", " ", name)).lower().strip()


@functools.lru_cache(None)
def _known(file: str, part: str, data: bool) -> tuple[str, str, bool]:
    """(group, feature, whether a rule knows it) of a card by where it is."""
    if part == LOGIC:
        return PLAY, LOGIC, True
    path = file.replace("\\", "/")
    stem = path.split("/")[-1].rsplit(".", 1)[0]
    # The name of the file says most. A table often only says it with its folder.
    for name in [part] if part else [stem, *(path.split("/")[-2::-1] if data else ())]:
        words = _words(name)
        if words in ("data", "src", "source"):
            continue
        for group, feature, rule in RULES:
            if rule.search(words):
                return group, feature, True
    folder = next((x for x in path.split("/")[2:-1] if x != "data"), "") if data else ""
    return OWN, _words(part or folder or stem) or "code", False


def _own_rules(text: str) -> list[tuple[str, str, list[str]]]:
    out = []
    for line in text.splitlines():
        name, colon, wanted = line.partition(":")
        if colon and name.strip() and not name.lstrip().startswith("#"):
            group, slash, short = name.partition("/")
            out.append((group.strip(), short.strip(), wanted.split()) if slash else (OWN, name.strip(), wanted.split()))
    return out


def find(cards: list[dict], rules: str = "") -> dict:
    """{"list": every feature with its group, "of": the number of the feature of each card, "links": [feature, a feature that it needs, by how many cards]}"""
    mine, places = _own_rules(rules), []
    for c in cards:
        names = [c["file"], c["id"], *c["defines"]] if mine else ()
        place = next(((g, f, True) for g, f, wanted in mine if any(fnmatch.fnmatchcase(n, w) for w in wanted for n in names)), None)
        places.append(place or _known(c["file"], c.get("part", ""), c["kind"] == "data"))
    few, own, called = max(3, len(cards) // 400), collections.defaultdict(list), {}
    for c, (_, name, sure) in zip(cards, places):
        if not sure:
            own[name.split()[0]].append((name.split(), c["tokens"]))
    for first, some in own.items():  # `dodrio berry picking` alone, but `contest` for `contest ai` and `contest link`
        same = next((i for i, w in enumerate(zip(*(x for x, _ in some))) if len(set(w)) > 1), min(len(x) for x, _ in some))
        called[first] = " ".join(some[0][0][:same]).capitalize() if len(some) >= few or sum(n for _, n in some) >= LARGE else SMALL
    places = [(g, f) if sure else (g, called[f.split()[0]]) for g, f, sure in places]
    size = collections.Counter(places)
    order = {g: i for i, g in enumerate((PLAY, SEE, KEEP, OWN))}
    found = sorted(size, key=lambda p: (order.get(p[0], -1), p[0], p[1] in (SMALL, LOGIC, UNKNOWN), -size[p], p[1]))
    number = {p: i for i, p in enumerate(found)}
    of = [number[p] for p in places]
    home, links = {c["id"]: i for c, i in zip(cards, of)}, collections.Counter()
    for c, i in zip(cards, of):
        links.update((i, j) for j in {home[n] for n in c["needs"] if n in home} - {i})
    return {"list": [{"group": g, "name": f} for g, f in found], "of": of, "links": [[a, b, n] for (a, b), n in sorted(links.items())]}


def of_project(dest: Path, cards: list[dict]) -> dict:
    file = dest / "inputs/features.txt"
    return find(cards, file.read_text("utf-8-sig", "replace") if file.is_file() else "")


def page() -> bytes:
    """The drawing part, for a page that has <!--FEATURES-->."""
    return b'<section id="features" hidden></section>\n<script>\n' + (HERE / "features_draw.js").read_bytes() + b"</script>"
