"""rom2rust: turn any program into Rust, one checked piece at a time. Run it without a known command to see them all.

This file only reads the command line. The work is in pipeline/.
"""
import os
import sys
from pathlib import Path

if sys.stdout is None:  # started without a console, from the desktop shortcut
    sys.stdout = open(os.devnull, "w", encoding="utf8")
if sys.stderr is None:
    sys.stderr = sys.stdout
sys.path.insert(0, str(Path(__file__).resolve().parent))  # python -I leaves this folder out

from pipeline import common, flame, leash

HELP = """rom2rust COMMAND

Any program
  translate FILE [--yes | --no-run] [--lang NAME] [--cases FILE.jsonl] [--out FOLDER] [--model ID]
                                             one file in, a checked Rust project out (local models)
  intake FILE_OR_FOLDER                      identify it and write a plan
  identify ROM [ROMS_OR_FOLDERS ...]         GBA, DS or Game Boy: is it an unchanged game, which known ROM is it made from, and which names its functions get from that one
  platforms                                  list what can be recognised
  split SOURCE_OR_BINARY [WORK_FOLDER]       cut it into small cards (also GBA, DS, NES and Genesis ROMs)
  work FOLDER [show ID | done ID | block ID REASON | data RUST_PROJECT | report | aside | changed | map]
                                             progress, the next card, finish or block one, what was really done, why cards are set aside, which originals changed, a map of all cards
  original FOLDER CARD_ID RUST_PROJECT [COMPILER_OPTIONS]
                                             write the test that compares with the original C, or with a GBA ROM
  run FOLDER RUST_PROJECT [--cards N] [--hours H] [--minutes PER_CARD] [--models FIRST,SECOND | none] [--at-once N] [--after-reboot] | run FOLDER stop
                                             do the cards by itself (--models none: without a model), compare each, and set aside what they cannot do
  game NEW_FOLDER                            start an Android game: widescreen picture, sound, touch, controller, saves
  console RUST_PROJECT                       put the GBA around a ported game: screen, copying, clock, save chip, controller. Run it again after new ports
  swarm RUST_PROJECT [COPIES] [FRAMES] [FIRST_SEED] [AT_ONCE]
                                             look for crashes in the whole game: many copies at once, with random buttons (24 of 30000 frames)
  events RUST_PROJECT [ROUNDS] [SEED] [AT_ONCE]
                                             start every event of the game, each round with another story, and count which parts of scripts ran (4 rounds)
  qa RUST_PROJECT                            the last step: pictures against the original, random play, every event. Writes QA.md
  widescreen RUST_PROJECT [SOURCE_OR_WORK_FOLDER] [PLATFORM]
                                             steps and places to change so the port fills the whole screen
  controller RUST_PROJECT                    add gamepad support only
  history PROJECT [on]                       every finished card as a snapshot you can go back to (Git, only on this PC)
  emulate ROM --frames N [--input BUTTONS.txt] [--at 60,600] [--every N] [--ram] [--save SAVE] [--clock SECONDS] [--out FOLDER]
                                             play the original GBA, DS, 3DS, PSP or PS2 game without a window, and write down pictures, sound and save
  bench BASELINE.json RUST.json              compare speed and memory
  flame WORK_FOLDER | flame RUST_PROJECT [CARGO_OPTIONS]
                                             where every second and gigabyte went: a new look at the drive, or one build from nothing. The graphs are in PROGRESS.html

Setup
  doctor                                     check that every tool is installed and connected
  home                                       open the start page"""


def main(action: str, args: list[str]) -> int:
    count = len(args)
    if action == "intake" and count == 1:
        from pipeline.intake import intake
        intake(args[0])
    elif action == "identify" and count:
        from pipeline import relatives
        print(relatives.identify(Path(args[0]), [Path(a) for a in args[1:]]))
    elif action == "translate":
        from pipeline import translate
        return translate.translate(args)
    elif action == "platforms":
        from pipeline.project import list_platforms
        list_platforms()
    elif action == "split" and count in (1, 2):
        from pipeline import cards
        cards.split(Path(args[0]), Path(args[1]) if count == 2 else None)
    elif action == "work":
        from pipeline import cards
        print(cards.work(args))
    elif action == "original" and count >= 3:
        from pipeline import cards
        print(cards.original(Path(args[0]), args[1], Path(args[2]), args[3:]))
    elif action == "run" and count:
        if args[1:] == ["stop"] or os.environ.get("ROM2RUST_ROOT"):
            from pipeline import runner
            print(runner.run(args))
        else:
            with common.frozen() as copy:
                return leash.run([*common.PYTHON, "-B", str(copy / "rom2rust.py"), "run", *args], env=os.environ | {"ROM2RUST_ROOT": str(common.ROOT)}).returncode
    elif action == "game" and count == 1:
        from pipeline import game
        print(game.create(Path(args[0])))
    elif action == "console" and count == 1:
        from pipeline import console
        print(console.install(Path(args[0])))
    elif action == "swarm" and 1 <= count <= 5 and all(a.isdigit() for a in args[1:]):
        from pipeline import swarm
        text, fine = swarm.look(Path(args[0]), *map(int, args[1:]))
        print(text)
        return 0 if fine else 1
    elif action == "events" and 1 <= count <= 4 and all(a.isdigit() for a in args[1:]):
        from pipeline import events
        text, facts = events.look(Path(args[0]), *map(int, args[1:]))
        print(text)
        return 0 if not facts["kinds of crash"] else 1
    elif action == "qa" and count == 1:
        from pipeline import qa
        text, fine = qa.look(Path(args[0]))
        print(text)
        return 0 if fine else 1
    elif action == "widescreen" and count in (1, 2, 3):
        from pipeline import widescreen
        print(widescreen.prepare(Path(args[0]), *args[1:]))
    elif action == "controller" and count == 1:
        from pipeline import controller
        print(controller.install(Path(args[0])))
    elif action == "history" and (count == 1 or args[1:] == ["on"]):
        from pipeline import history
        print(history.enable(Path(args[0])) if count == 2 else history.show(Path(args[0]).resolve(strict=True)))
    elif action == "emulate" and count:
        from pipeline.emulate import emulate
        return emulate(args)
    elif action == "bench" and count == 2:
        from pipeline import bench
        return bench.compare(Path(args[0]), Path(args[1]))
    elif action == "flame" and count:
        print(flame.flame(Path(args[0]), args[1:], common.OUTPUT))
    elif action == "doctor":
        from pipeline.doctor import checks
        rows = list(checks())
        for row in rows:
            print(*row, sep=" | ")
        return int(any(row[0] == "CHECK" for row in rows))
    elif action in ("home", "report"):
        from pipeline import start_page
        page = start_page.make()
        if action == "home":
            os.startfile(page)
        print(page)
    else:
        sys.exit(HELP)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(flame.command(main, *(sys.argv[1:2] or ["home"]), sys.argv[2:], common.OUTPUT))
    except Exception as problem:
        print("Check failed:", str(problem)[:2500])
        sys.exit(1)
