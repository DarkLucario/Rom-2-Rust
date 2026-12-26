"""rom2rust qa: the last step. The whole program against the original and against chance, in one report, QA.md in the project.

1  Everything that the tables lead to is there.
2  Pictures: the original in an emulator and the port, with the same buttons, picture by picture.
   Memory: in the same two runs, what the game has in memory: party, bag, place, ... (pipeline/memory.py says how). One wrong number is found here
   long before it is seen on the screen.
3  Random play: `rom2rust swarm`.
4  Every event of the game: `rom2rust events`, when the project's program has a list of them.
A step that the project cannot do yet says so in the report: it does not count as passed.

The project's `qa.json` says what belongs to this game. Everything in it is optional:
  rom, frames, buttons, clock   what the emulator plays, how long, with which button file, and the time of its clock
  bios                          the BIOS file. A PlayStation 2 game needs one
  lag                           so many pictures the original is behind. When it is not there, the first look at the buttons tells it
  always                        for the emulator: a list for its --always, for example ["03005044+14:7=3"], the game's own instant text speed
  settings                      for the port's program: the same as environment variables, for example {"TEXT": "3"}. With both, a longer run gets much further
  memory                        what to compare: {"party": "gParties", "options": "*gSaveBlock2Ptr", "money": "gSaveBlock1Ptr->money"}, by the names in the C
  chance, with_chance           names from `memory`: the random numbers, and plain data that is made from them. See pipeline/memory.py
  memory_same                   in so many steps each of them was the same at best. Written here, like `same`
  same                          so many pictures were the same at best. Fewer is a step back. A better result is written down here
  games, game_frames, rounds    how much to play
  known                         crashes, and events that never end, with an explanation: [{"place": "file.rs", "why": "..."}]. They are listed, and do not count. `place` is part of a line of the path or of the event
"""
import datetime
import json
import os
import subprocess
import tempfile
from pathlib import Path

from pipeline import common, events, leash, memory, swarm
from pipeline.emulate import emulator_for


def _pictures(path: Path) -> list[str]:
    """The hash of every picture. Where it stands depends on the console: there are also columns for touch and stick, and the DS has two pictures."""
    names, *rows = [x.split("\t") for x in (path / "frames.tsv").read_text("utf-8").split("\n") if x]
    at = [i for i, name in enumerate(names) if name in ("picture", "top", "bottom")] or [2]
    return ["\t".join(row[i] for i in at) for row in rows]


def pictures(project: Path, exe: Path, wants: dict, more: list | None = None) -> tuple[bool | None, str]:
    """Whether as many pictures as ever are the same, and what to say about it. MORE gets the same two about the memory."""
    rom, frames = Path(wants.get("rom", "")), int(wants.get("frames", 3600))
    if not wants.get("rom"):
        return None, "Not done: `qa.json` does not say where the original ROM is."
    rom = rom if rom.is_absolute() else project / rom
    emulator = emulator_for(rom)
    if not rom.is_file() or not emulator or not emulator.is_file():
        return None, f"Not done: there is no ROM at {rom}, or no emulator for it."
    if exe.stem != "play":
        return None, "Not done: this project has no `examples/play.rs` that writes its pictures."
    clock, buttons = str(wants.get("clock", 1766650000)), project / wants["buttons"] if wants.get("buttons") else None
    follow, lost, env, told = [], [], {}, ""
    if wants.get("memory") and more is not None:
        sizes = memory.port_sizes(exe)
        found, told = memory.places(rom, wants["memory"])
        follow, lost = memory.arguments(wants["memory"], found, sizes)

    def original(out: str, count: int, lag: int):
        """Play it. The first LAG frames are its own, and the buttons come that much later too."""
        keys = []
        if buttons:
            lines = [x.split(maxsplit=1) for x in buttons.read_text("utf-8").splitlines() if x.strip() and not x.startswith("#")]
            (Path(t) / "buttons.txt").write_text("".join(f"{int(x[0]) + lag} {x[1] if len(x) > 1 else '-'}\n" for x in lines), "utf-8")
            keys = ["--input", t + "/buttons.txt"]
        return leash.output([str(emulator), str(rom), "--frames", str(count + lag), "--clock", clock, "--out", out, *(["--bios", str(project / wants["bios"])] if wants.get("bios") else []), *keys, *(x for a in wants.get("always", []) for x in ("--always", a)), *follow], project, 600)

    with tempfile.TemporaryDirectory(prefix="rom2rust-qa-") as t:
        lag = wants.get("lag")
        try:
            if lag is None:
                original(t + "/first", 600, 0)
                lag = next((x - 1 for x in memory.steps(Path(t) / "first/frames.tsv")), 0)
            lag = int(lag)
            a = original(t + "/original", frames, lag)
            one, asked = _pictures(Path(t) / "original"), [x for x in memory.steps(Path(t) / "original/frames.tsv") if x > lag]
            if asked:
                (Path(t) / "steps.txt").write_text(" ".join(str(x - lag) for x in asked), "utf-8")
                env["STEPS"] = t + "/steps.txt"
            done = [x - 1 for x in asked if x - 1 > lag]
            if follow:
                env["FOLLOW"] = "1"
                if done and wants.get("chance"):
                    (Path(t) / "same.txt").write_text("\n".join([str(lag), t + "/original/memory.tsv", " ".join(wants["chance"]), " ".join(wants.get("with_chance", [])), " ".join(map(str, done))]), "utf-8")
                    env["SAME"] = t + "/same.txt"
            b = leash.run([str(exe), t + "/port", str(frames), clock, *([str(buttons)] if buttons else [])], cwd=project, env={**os.environ, **wants.get("settings", {}), **env}, timeout=600,
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf8", errors="replace")
            two = _pictures(Path(t) / "port")
        except OSError as e:
            return False, f"One of the two did not play: {e}"
        if wants.get("memory") and more is not None:
            if follow and (Path(t) / "original/memory.tsv").is_file() and (Path(t) / "port/memory.tsv").is_file():
                fine, text, best = memory.compare(memory.history(Path(t) / "original/memory.tsv"), memory.history(Path(t) / "port/memory.tsv"), done or list(range(lag + 1, frames + lag + 1)), lag, wants.get("memory_same", {}))
                wants["memory_same"] = best
                same = Path(t) / "port/same.tsv"
                chance = len(same.read_text("utf-8").splitlines()) if same.is_file() else 0
                more += [fine and not lost, "\n".join([f"The places are known from {told}. In {chance:,} steps the port got the original's random numbers.", "", text, *(f"- {x}" for x in lost)])]
            else:
                more += [None, "Not done: " + ("; ".join(lost) or told or "the port's program does not write memory.tsv.")]
    n = min(len(two), len(one) - lag)
    other = [i + 1 for i in range(n) if two[i] != one[i + lag]]
    runs = []
    for i in other:
        if runs and runs[-1][1] == i - 1:
            runs[-1][1] = i
        else:
            runs.append([i, i])
    same, best = n - len(other), int(wants.get("same", 0))
    said = f"{same:,} of {n:,} pictures are the same" + (f". Different: {', '.join(f'{a}-{b}' if a != b else str(a) for a, b in runs[:12])}" + (" and more" if len(runs) > 12 else "") if runs else "")
    if n < frames:
        return False, said + f". Only {n:,} of {frames:,} were played."
    if same < best:
        return False, said + f". It was {best:,} before: something got worse."
    if same > best:
        wants["same"] = same
    return (not other or best > 0), said + ("" if best or not other else ". This is the first time: look at the different ones, then run this again.")


def look(project: Path) -> tuple[str, bool]:
    project = project.resolve()
    settings = project / "qa.json"
    wants = json.loads(settings.read_text("utf-8")) if settings.is_file() else {}
    if wants.get("memory"):
        memory.prepare(project, wants["memory"])  # before the program is built: it is a part of it
    was, exe = json.dumps(wants), swarm.build(project)[0]
    report, results, known = [], [], wants.get("known", [])

    def why(*texts) -> str | None:
        return next((k["why"] for k in known if any(k["place"] in x for x in texts)), None)

    def step(name: str, ok: bool | None, text: str) -> None:
        results.append((name, ok))
        report.extend([f"## {name}: {'passed' if ok else 'not done' if ok is None else 'NOT passed'}", "", text.strip(), ""])
        print(f"{name}: {'passed' if ok else 'not done' if ok is None else 'NOT passed'}", flush=True)

    listed = events._run(exe, "list").split("\n")
    has_list = any(x[:1].isdigit() for x in listed)
    lost = [x[8:] for x in listed if x.startswith("missing ") and not why(x[8:])]
    step("Nothing is missing", (not lost) if has_list else None, "The tables lead to these, and they are not in the port: " + ", ".join(lost) if lost else
         "Everything that the tables lead to is there." if has_list else "The project's program has no `events list` yet, which also says what is missing.")
    about_memory = []
    step("Pictures", *pictures(project, exe, wants, about_memory))
    if about_memory:
        step("Memory", *about_memory)

    text, _ = swarm.look(project, int(wants.get("games", 24)), int(wants.get("game_frames", 30000)))
    blocks = [b for b in text.split("\n\n") if " x " in b.split("\n")[0]]
    new = [b for b in blocks if not why(b)]
    step("Random play", not new, "\n\n".join([*new, text.split("\n")[-1], *([f"{len(blocks) - len(new)} known kinds of crash."] if len(blocks) > len(new) else [])]))

    if has_list:
        text, facts = events.look(project, int(wants.get("rounds", 4)))
        new, old = {}, {}
        for c in facts["crashes"]:  # each one by itself: a known place can hide another event that crashes there too
            because = why(c["place"], c["event"], *c["path"])
            if because:
                old[because] = old.get(because, 0) + 1
            else:
                new.setdefault((c["odd"], c["place"]), []).append(c)
        bad = [k for k in new if not k[0]]
        new = [f"- {len(v)} x `{k[1]}`: {v[0]['what']}, in event {v[0]['event']}" + (" (only with answers that the game may never give)" if k[0] else "") + f"\n  - path: {' < '.join(v[0]['path'][:7])}\n  - again: `play {v[0]['again']}`" for k, v in sorted(new.items())]
        old = [f"- {n} x {because}" for because, n in old.items()]
        waits = {n: how for n, how in facts["never ended"].items() if not why(n)}  # not a crash, but a player would sit there too
        never = facts["never ran"]
        step("Every event", not bad and not waits, "\n".join([text.split("\n")[-1], "", *new, *(["", "With an explanation:", *old] if old else []), "",
             *(["These never ended. Does the game wait for something that never comes, or for an answer that random buttons do not give?", *(f"- {n}: {how}" for n, how in waits.items()), ""] if waits else []),
             f"{len(facts['never ended']) - len(waits)} more never ended and have an explanation. {len(never):,} pieces of scripts never ran. Both lists are in `target/events.json`."]))
    else:
        step("Every event", None, "The project's program has no list of events. `pipeline/events.py` says what it must print.")

    if json.dumps(wants) != was:
        settings.write_text(json.dumps(wants, indent=1) + "\n", "utf-8", newline="\n")
    fine = all(ok for _, ok in results)
    head = [f"# Test of the whole program, {datetime.datetime.now():%Y-%m-%d %H:%M}", "", "Written by `rom2rust qa`. " + ("Everything passed." if fine else "Not finished: " + ", ".join(n for n, ok in results if not ok) + "."), ""]
    (project / "QA.md").write_text("\n".join(head + report), "utf-8", newline="\n")
    return "\n".join(head[2:3] + [f"The report: {project / 'QA.md'}"]), fine
