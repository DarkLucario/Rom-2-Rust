//! rom2rust game: starts an Android game project from game_base/, with the controller module added.
use std::fs;
use std::path::Path;

use crate::common::{Res, read_text, resolve_new};
use crate::{controller, packed};

pub fn create(root: &Path, folder: &Path) -> Res<String> {
    let folder = resolve_new(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    if folder.exists() && fs::read_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?.next().is_some() {
        return Err("That folder is not empty. Choose a new one.".into());
    }
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let low = name.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit()).filter(|w| !w.is_empty()).collect();
    if !words.first().is_some_and(|w| w.starts_with(|c: char| c.is_ascii_lowercase())) {
        return Err("The folder name becomes the app's name, so it must start with a letter.".into());
    }
    let title = name.replace('"', "").replace('&', "and").replace(['<', '>'], "");
    copy(&packed::folder(root)?.join("game_base"), &folder)?;

    let package = ("name = \"game-base\"", format!("name = \"{}\"", words.join("-")));
    let changes = [
        ("Cargo.toml", vec![package.clone()]),
        ("Cargo.lock", vec![package]),
        ("examples/swarm.rs", vec![("use game_base::", format!("use {}::", words.join("_")))]),
        ("android/AndroidManifest.xml", vec![
            ("com.rom2rust.gamebase", format!("com.rom2rust.{}", words.concat())),
            ("\"Game Base\"", format!("\"{title}\"")),
            ("\"game_base\"", format!("\"{}\"", words.join("_"))),
        ]),
    ];
    for (file, changes) in changes {
        let path = folder.join(file);
        let mut text = read_text(&path)?;
        for (old, new) in changes {
            if text.matches(old).count() != 1 {
                return Err(format!("game_base/{file} no longer has {old} exactly once."));
            }
            text = text.replace(old, &new);
        }
        fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    controller::install(root, &folder)?;
    controller::add(&packed::folder(root)?.join("widescreen_files").join("wide.rs"), &folder, "src/wide.rs")?;
    Ok(format!(
        r"Made {}

Your game goes in src/game.rs. It starts as a small demo that uses everything. README.md explains each part.
In that folder:
  cargo test             test on this PC
  .\build.ps1            build the APK
  rom2rust swarm FOLDER   look for crashes: many games at once, with random buttons
  .\build.ps1 -Install   build it, then start it on the connected device",
        folder.display()
    ))
}

/// The whole folder, without what was built in it.
fn copy(from: &Path, to: &Path) -> Res<()> {
    let failed = |e: std::io::Error| format!("{}: {e}", from.display());
    fs::create_dir_all(to).map_err(failed)?;
    for entry in fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let (name, path) = (entry.file_name(), entry.path());
        if name == "target" || name == "out" {
            continue;
        }
        if path.is_dir() { copy(&path, &to.join(name))? } else { fs::copy(&path, to.join(name)).map(drop).map_err(failed)? }
    }
    Ok(())
}
