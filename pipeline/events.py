"""rom2rust events: start every event of the game once, or several times with another story each time, and look for crashes. Many games share the work.

Random play (`rom2rust swarm`) only meets the events that chance leads to. Here the project's own program has a list of all of them. What it must do, either
`examples/swarm.rs` or `examples/play.rs`:
  events list                    one line for each: NUMBER NAME. Then `piece NAME` for each part of a script that could run,
                                 and `missing NAME` for what the tables lead to and the port does not have
  events SEED ROUND FROM TO [FRAMES]   play those events one after the other, each from the same beginning. Round 0 leaves the story as it is.
                                 In later rounds what scripts ask about is chosen by chance; every third round (3, 6, ...) may do what no player could.
                                 It gives up an event after FRAMES frames (9,000 or so, long enough for most)
Let both play with the game's fastest texts and without its battle animations, if it has such settings: most of the time is waiting.
It prints `event NUMBER NAME` before each, `ran NAME ...`, `stuck NUMBER` before it gives up, `end` at the end, and crashes as in `swarm.py`.
"""
import collections
import json
import re
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from pipeline import leash, swarm


def _run(exe: Path, *args) -> str:
    with tempfile.TemporaryFile() as f:
        try:
            leash.run([str(exe), "events", *map(str, args)], stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=60, creationflags=swarm.LOW)
            late = ""
        except subprocess.TimeoutExpired:
            late = "\nout of time"
        f.seek(0)
        return f.read().decode("utf8", "replace").replace("\r", "") + late


def _failed(lines: list[str]) -> str | None:
    return next((x for k in swarm.BAD for x in lines if re.match(k, x)), None)


def _where(exe: Path, lines: list[str], what: str) -> list[str]:
    if "panicked" in what:
        return [re.sub(r".*panicked at |src.|:$", "", what), next(iter(lines[lines.index(what) + 1:]), "")]
    return swarm.names(exe, next((x.split()[1:] for x in lines if x.startswith("at ")), []))


def share(exe: Path, seed: int, round_: int, first: int, last: int) -> dict:
    """Play these events. After a crash, or an event that does not end, a new game goes on with the next one."""
    out = {"played": 0, "stuck": [], "crashes": [], "ran": set(), "nulls": set()}
    while first < last:
        lines = _run(exe, seed, round_, first, last).split("\n")
        begun = [int(x.split()[1]) for x in lines if re.match(r"event \d", x)]
        for x in lines:
            if x.startswith("ran "):
                out["ran"] |= set(x.split()[1:])
            elif x.startswith("null at"):
                out["nulls"].add(x.split()[-1])
        out["stuck"] += [(int(m[1]), m[2]) for x in lines if (m := re.match(r"stuck (\d+) ?(.*)", x))]
        out["played"] += len(begun)
        if "end" not in lines:
            what = _failed(lines) or "it ended without a word"
            out["crashes"].append((begun[-1] if begun else first, what, _where(exe, lines, what)))
        first = begun[-1] + 1 if begun else first + 1
    return out


def look(project: Path, rounds: int = 4, seed: int = 1, at_once: int = 14, size: int = 25) -> tuple[str, dict]:
    """The summary, and the numbers behind it."""
    project, began = project.resolve(), time.time()
    exe, _ = swarm.build(project)
    listed = _run(exe, "list").split("\n")
    names = {int(m[1]): m[2] for x in listed if (m := re.match(r"(\d+) (.+)", x))}
    pieces = {x[6:] for x in listed if x.startswith("piece ")}
    if not names:
        raise ValueError("The project's program has no list of events yet. pipeline/events.py says what it must print. Without a list, rom2rust swarm still plays at random.")
    ran, nulls, stuck, crashes, score, played = set(), set(), collections.defaultdict(list), [], [], 0
    with ThreadPoolExecutor(at_once) as pool:
        for r in range(rounds):
            for x in pool.map(lambda a: share(exe, seed, r, a, min(a + size, len(names))), range(0, len(names), size)):
                ran |= x["ran"] & pieces
                nulls |= x["nulls"]
                played += x["played"]
                for n, how in x["stuck"]:
                    stuck[n].append(how)
                crashes += [(r, *c) for c in x["crashes"]]
            score.append(len(ran))
            print(f"Round {r}: {len(ran):,} of {len(pieces):,} pieces of scripts have run, {len(crashes)} crashes so far ({time.time() - began:.0f} s)", flush=True)
        # An event that never ended may only be a long battle: once more, with much more time.
        always = []
        for n, text in zip(slow := [n for n, how in stuck.items() if len(how) == rounds], pool.map(lambda n: _run(exe, seed, 0, n, n + 1, 60000), slow)):
            lines = text.split("\n")
            ran |= {x for y in lines if y.startswith("ran ") for x in y.split()[1:]} & pieces
            if m := next((m for x in lines if (m := re.match(r"stuck \d+ ?(.*)", x))), None):
                stuck[n][0] = m[1]
                always.append(n)
            elif "end" not in lines:
                what = _failed(lines) or "it ended without a word"
                crashes.append((0, n, what, _where(exe, lines, what)))
        # Does it happen again when nothing was played before it?
        alone = list(pool.map(lambda c: _failed(_run(exe, seed, c[0], c[1], c[1] + 1, *([60000] if c[1] in slow else [])).split("\n")) is not None, crashes))
    kinds = collections.defaultdict(list)
    for (r, n, what, where), again in zip(crashes, alone):
        kinds[where[0] if where else what].append((r % 3 == 0 and r > 0, not again, r, n, what, where))
    out = []
    for key, all_ in sorted(kinds.items(), key=lambda k: (min(x[0] for x in k[1]), -len(k[1]))):
        odd, not_again, r, n, what, where = min(all_)
        out += [f"{len(all_)} x {key}" + ("   (only with answers that the game may never give)" if odd else ""), f"   {what}, in event {n} {names[n]}", "   " + " < ".join(where[:7]),
                f"   again: {exe} events {seed} {r} {n} {n + 1}" + ("   (not by itself: something before it matters)" if not_again else ""), ""]
    if always:
        out += [f"{len(always)} events never ended, for example: " + ", ".join(names[n] for n in always[:12]), ""]
    if nulls:
        out += ["Null pointers used without harm: " + ", ".join(swarm.names(exe, sorted(nulls))[:20]), ""]
    out.append(f"{len(names):,} events, {rounds} rounds, {played:,} plays in {time.time() - began:.0f} s: {len(kinds)} kinds of crash. {len(ran):,} of {len(pieces):,} pieces of scripts ran ({len(ran) / max(len(pieces), 1):.1%}).")
    facts = {"events": len(names), "rounds": rounds, "played": played, "pieces": len(pieces), "ran": len(ran), "after each round": score, "kinds of crash": len(kinds),
             "never ended": {f"{n} {names[n]}": stuck[n][0] for n in always}, "never ran": sorted(pieces - ran),
             "crashes": [{"place": k, "event": names[x[3]], "round": x[2], "what": x[4], "path": x[5], "odd": x[0], "again": f"events {seed} {x[2]} {x[3]} {x[3] + 1}"} for k, v in kinds.items() for x in sorted(v)]}
    (project / "target").mkdir(exist_ok=True)
    (project / "target/events.json").write_text(json.dumps(facts, indent=1), "utf-8")
    return "\n".join(out), facts
