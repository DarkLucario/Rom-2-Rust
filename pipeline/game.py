"""rom2rust game: start an Android game project from game_base/, with the controller module added."""
import re
import shutil
from pathlib import Path

from pipeline import controller, widescreen

BASE = Path(__file__).resolve().parents[1] / "game_base"


def create(folder: Path) -> str:
    folder = folder.resolve()
    if folder.exists() and any(folder.iterdir()):
        raise ValueError("That folder is not empty. Choose a new one.")
    words = re.findall(r"[a-z0-9]+", folder.name.lower())
    if not words or not words[0][0].isalpha():
        raise ValueError("The folder name becomes the app's name, so it must start with a letter.")
    title = folder.name.replace('"', "").replace("&", "and").replace("<", "").replace(">", "")
    shutil.copytree(BASE, folder, dirs_exist_ok=True, ignore=shutil.ignore_patterns("target", "out"))
    for name, changes in {
        "Cargo.toml": {'name = "game-base"': f'name = "{"-".join(words)}"'},
        "Cargo.lock": {'name = "game-base"': f'name = "{"-".join(words)}"'},
        "examples/swarm.rs": {"use game_base::": f"use {'_'.join(words)}::"},
        "android/AndroidManifest.xml": {"com.rom2rust.gamebase": "com.rom2rust." + "".join(words), '"Game Base"': f'"{title}"', '"game_base"': f'"{"_".join(words)}"'},
    }.items():
        text = (folder / name).read_text("utf-8")
        for old, new in changes.items():
            if text.count(old) != 1:
                raise ValueError(f"game_base/{name} no longer has {old} exactly once.")
            text = text.replace(old, new)
        (folder / name).write_text(text, "utf-8", newline="\n")
    controller.install(folder)
    widescreen.install(folder)
    return f"""Made {folder}

Your game goes in src/game.rs. It starts as a small demo that uses everything. README.md explains each part.
In that folder:
  cargo test             test on this PC
  .\\build.ps1            build the APK
  rom2rust swarm FOLDER   look for crashes: many games at once, with random buttons
  .\\build.ps1 -Install   build it, then start it on the connected device"""
