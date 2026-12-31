//! rom2rust pokemon: puts the companion for the second display, battle hints, alerts and helpers into a Pokemon game's Android project.
//!
//! What it copies is in `pokemon_files/`: `shared/` for every game, `rom/` for apps that `android` or `convert` made from a ROM, `source/` for ports of the source code.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::common::{Res, read_text, rust_project};
use crate::packed;

/// The first three letters of the codes of the games that `rom/memory.rs` knows.
const GAMES: [&str; 5] = ["BPE", "BPR", "BPG", "AXV", "AXP"];
/// What the app of a ROM gets in its `game.rs`: each left side is there exactly once. Backwards it gives the usual app again.
const FRONT: [(&str, &str); 13] = [
    ("    save: Option<Vec<u8>>,\n}", "    save: Option<Vec<u8>>,\n    news: Vec<String>,\n    calm: bool,\n}"),
    ("    width: usize,\n}\n\npub struct MyGame {", "    width: usize,\n    still: bool, // the companion lies over the game\n}\n\npub struct MyGame {\n    layer: Shared,"),
    ("use converted::{console, gba::Gba, rom_calls};", "use crate::{base::menu::Row, pokemon::live::{lock, shared, Companion, Shared}};\nuse converted::{console, gba::Gba, rom_calls};"),
    ("output: SyncSender<Frame>, save: Vec<u8>) {", "output: SyncSender<Frame>, save: Vec<u8>, layer: Shared) {"),
    ("    viewport(request.width, &gba);\n    console::run_with_keys(", "    viewport(request.width, &gba);\n    let mut companion = Companion::new(ROM, layer);\n    console::run_with_keys("),
    ("            output.send(frame).ok()?;\n", "            frame.calm = companion.after(gba, &mut frame.news);\n            output.send(frame).ok()?;\n"),
    ("            request = input.recv().ok()?;\n", "            request = input.recv().ok()?;\n            while request.still {\n                let mut frame = std::mem::take(&mut request.frame);\n                frame.audio.clear();\n                frame.calm = companion.after(gba, &mut frame.news);\n                output.send(frame).ok()?;\n                request = input.recv().ok()?;\n            }\n"),
    ("        let save = saves.read(\"cartridge\").unwrap_or_default();\n", "        let save = saves.read(\"cartridge\").unwrap_or_default();\n        let layer = shared();\n        let theirs = layer.clone();\n"),
    (".spawn(move || play(input, output, save))", ".spawn(move || play(input, output, save, theirs))"),
    ("        Self {\n            input: Some(send),", "        Self {\n            layer,\n            input: Some(send),"),
    ("        for _ in 0..io.speed {\n", "        let keys = lock(&self.layer).before(io.input.held as u16);\n        for _ in 0..if self.frame.calm || keys.is_none() { 1 } else { io.speed } {\n"),
    ("                keys: io.input.held as u16,\n", "                keys: keys.unwrap_or(0),\n                still: keys.is_none(),\n"),
    ("        io.sound.append(&mut self.frame.audio);\n", "        lock(&self.layer).draw(io.screen);\n        io.news.append(&mut self.frame.news);\n        io.sound.append(&mut self.frame.audio);\n"),
];
const MORE: (&str, &str) = ("    fn pause(&mut self, saves: &Saves) {", "    fn rows(&self) -> Vec<Row> {\n        lock(&self.layer).rows()\n    }\n    fn choose(&mut self, key: &str, value: usize, _: &Saves) -> Result<(), &'static str> {\n        lock(&self.layer).choose(key, value).unwrap_or(Ok(()))\n    }\n\n    fn pause(&mut self, saves: &Saves) {");
const ACTIVITY: (&str, &str) = ("        super.onCreate(state);\n    }\n", "        super.onCreate(state);\n        second = new SecondScreen(this);\n    }\n\n    private SecondScreen second;\n    @Override protected void onResume() { super.onResume(); second.start(); }\n    @Override protected void onPause() { second.stop(); super.onPause(); }\n");

fn change(text: &str, all: impl Iterator<Item = (&'static str, &'static str)>) -> Option<String> {
    let mut text = text.to_string();
    for (old, new) in all {
        if text.matches(old).count() != 1 { return None }
        text = text.replacen(old, new, 1);
    }
    Some(text)
}
/// The app of a ROM with the companion in it.
pub fn front(plain: &str) -> Option<String> { change(plain, FRONT.into_iter().chain([MORE])) }
/// And without it again. None: it is not one that `front` made.
pub fn plain(front: &str) -> Option<String> { change(front, FRONT.into_iter().chain([MORE]).rev().map(|(a, b)| (b, a))) }

/// Is this ROM one of the games?
pub fn knows(rom: &Path) -> bool {
    use std::io::Read;
    let mut head = [0; 0xB0];
    fs::File::open(rom).and_then(|mut f| f.read_exact(&mut head)).is_ok() && GAMES.iter().any(|g| head[0xAC..0xAF] == *g.as_bytes())
}
fn hash(data: &[u8]) -> String { crate::bytes::hex(&Sha256::digest(data)) }

/// Copies the module. A file that somebody has changed since the last time stays: `files.txt` says what was copied.
fn copy(from: &Path, project: &Path, files: &[(String, String)], own: &str, said: &mut Vec<String>) -> Res<()> {
    let failed = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let list = project.join("src/pokemon/files.txt");
    let mut known: BTreeMap<String, String> = fs::read_to_string(&list).unwrap_or_default().lines().filter_map(|l| l.split_once(' ')).map(|(h, n)| (n.into(), h.into())).collect();
    for (name, to) in files {
        let source = from.join(name);
        let mut new = fs::read(&source).map_err(|e| failed(&source, e))?;
        if to == "src/pokemon/mod.rs" { new.extend(own.as_bytes()) }
        let target = project.join(to);
        if let Ok(old) = fs::read(&target) {
            if old == new { known.insert(to.clone(), hash(&new)); continue }
            if known.get(to) != Some(&hash(&old)) { said.push(format!("Kept your own version: {to}")); continue }
        }
        if let Some(folder) = target.parent() { fs::create_dir_all(folder).map_err(|e| failed(folder, e))?; }
        fs::write(&target, &new).map_err(|e| failed(&target, e))?;
        known.insert(to.clone(), hash(&new));
        said.push(format!("Copied: {to}"));
    }
    fs::write(&list, known.iter().map(|(n, h)| format!("{h} {n}\n")).collect::<String>()).map_err(|e| failed(&list, e))
}

pub fn install(root: &Path, project: &Path) -> Res<String> {
    let project = rust_project(project)?;
    let game = read_text(&project.join("src/game.rs")).map_err(|_| "This is no Android project of the pipeline: src/game.rs is missing. Make one with `rom2rust android` or `rom2rust game`.")?.replace("\r\n", "\n");
    let calls = fs::read_to_string(project.join("src/c_calls.rs")).unwrap_or_default();
    let (kind, own) = if game.contains("use converted::{console, gba::Gba, rom_calls};") { ("rom", "pub mod live;\npub mod memory;\n") }
        else if ["GetMonData2", "HealPlayerParty", "GetBagItemIdAndQuantity"].iter().all(|f| calls.contains(f)) { ("source", "pub mod ported;\n") }
        else { return Err("This is neither an app that was made from a Pokemon ROM nor a port of pokeemerald-expansion.".into()) };
    // Everything is looked at first, so that a project is changed completely or not at all.
    let mut changed = None;
    if kind == "rom" {
        let rom = game.split_once("include_bytes!(").and_then(|x| serde_json::Deserializer::from_str(x.1).into_iter::<String>().next()).and_then(|x| x.ok()).ok_or("src/game.rs does not say where the ROM is.")?;
        if !knows(Path::new(&rom)) { return Err("The companion knows Ruby, Sapphire, Emerald, FireRed and LeafGreen for the GBA. This ROM is another game.".into()) }
        if plain(&game).is_none() { changed = Some(front(&game).ok_or("src/game.rs was changed by hand, so the companion does not fit in. Nothing was done.")?) }
    }
    let lib = project.join("src/lib.rs");
    let lib_text = read_text(&lib)?;
    let activity = project.join("android/java/rom2rust/game/GameActivity.java");
    let activity_text = read_text(&activity)?.replace("\r\n", "\n");

    let files = packed::folder(root)?.join("pokemon_files");
    let mut all = vec![("android/SecondScreen.java".to_string(), "android/java/rom2rust/game/SecondScreen.java".to_string())];
    for folder in ["shared", kind] {
        let mut names: Vec<String> = fs::read_dir(files.join(folder)).map_err(|e| e.to_string())?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".rs")).collect();
        names.sort();
        all.extend(names.into_iter().map(|n| (format!("{folder}/{n}"), format!("src/pokemon/{n}"))));
    }
    // The features of the source port are the project's own from then on: they are only copied where there is none.
    let own_files: Vec<String> = if kind == "source" { all.extract_if(.., |x| x.0.starts_with("source/") && x.0 != "source/ported.rs").map(|x| x.0).collect() } else { vec![] };
    let mut said = vec![];
    let mut modules = vec!["pokemon".to_string()];
    for name in own_files {
        let file = name.trim_start_matches("source/");
        let to = format!("src/{file}");
        if !project.join(&to).exists() { said.push(crate::controller::add(&files.join(&name), &project, &to)?) }
        modules.push(file.trim_end_matches(".rs").into());
    }
    fs::create_dir_all(project.join("src/pokemon")).map_err(|e| e.to_string())?;
    copy(&files, &project, &all, own, &mut said)?;
    let write = |p: &Path, t: String| fs::write(p, t).map_err(|e| format!("{}: {e}", p.display()));
    modules.retain(|m| !lib_text.lines().any(|l| l.trim().trim_start_matches("pub ") == format!("mod {m};")));
    if !modules.is_empty() {
        let lines: String = modules.iter().map(|m| format!("pub mod {m};\n")).collect();
        write(&lib, format!("{}\n{lines}", lib_text.trim_end()))?;
        said.push(format!("Added to src/lib.rs: {}", modules.join(", ")));
    }
    if let Some(text) = changed { write(&project.join("src/game.rs"), text)?; said.push("Put the companion into src/game.rs".into()) }
    if !activity_text.contains("SecondScreen") {
        match change(&activity_text, [ACTIVITY].into_iter()) {
            Some(text) => { write(&activity, text)?; said.push("Put the second display into GameActivity.java".into()) }
            None => said.push("GameActivity.java is your own: call new SecondScreen(this) in onCreate, its start() in onResume and stop() in onPause.".into()),
        }
    }
    if said.is_empty() { said.push("Everything is up to date.".into()) }
    if kind == "source" { said.push(source(&files, &project, &game)?) }
    Ok(said.join("\n"))
}

/// A port of the source has its own `game.rs`, and the original's functions ask for some features. Both are for a person or a model: the list says what is done.
fn source(files: &Path, project: &Path, game: &str) -> Res<String> {
    let text = read_text(&files.join("source/STEPS.md"))?.replace("\r\n", "\n");
    let mut sources = String::new();
    for e in fs::read_dir(project.join("src")).map_err(|e| e.to_string())?.flatten() {
        if e.file_name().to_string_lossy().starts_with("port_") { sources += &fs::read_to_string(e.path()).unwrap_or_default() }
    }
    let mut open = 0;
    let out: Vec<String> = text.lines().map(|l| {
        // - [ ] what `what has to be in the code`
        let Some(rest) = l.strip_prefix("- [ ] ") else { return l.into() };
        let done = rest.split('`').nth(1).is_some_and(|c| sources.contains(c) || game.contains(c));
        open += !done as usize;
        format!("- [{}] {rest}", if done { 'x' } else { ' ' })
    }).collect();
    let list = project.join("POKEMON.md");
    fs::write(&list, out.join("\n") + "\n").map_err(|e| e.to_string())?;
    Ok(if open == 0 { "Every step in POKEMON.md is done.".into() } else { format!("{open} steps are left. They are in POKEMON.md. Run this again to tick them off.") })
}

#[cfg(test)]
mod tests {
    use super::*;
    const APP: &str = include_str!("../texts/android_rom.rs");
    #[test] fn the_companion_fits_into_the_app_and_comes_out_again() {
        let app = APP.replace("\r\n", "\n");
        let with = front(&app).expect("a changed android_rom.rs needs changes in FRONT too");
        assert_ne!(with, app);
        assert_eq!(plain(&with).as_deref(), Some(&app[..]));
        assert_eq!((front(&with), plain(&app)), (None, None));
    }
    #[test] fn the_second_display_fits_into_the_activity() {
        let java = include_str!("../../game_base/android/java/rom2rust/game/GameActivity.java").replace("\r\n", "\n");
        assert!(change(&java, [ACTIVITY].into_iter()).unwrap().contains("second.stop()"));
    }
    #[test] fn only_its_own_games() {
        let folder = tempfile::tempdir().unwrap();
        let rom = |code: &[u8]| { let mut d = vec![0; 0x100]; d[0xAC..0xB0].copy_from_slice(code); let p = folder.path().join("a.gba"); fs::write(&p, d).unwrap(); knows(&p) };
        assert_eq!((rom(b"BPEE"), rom(b"AXVD"), rom(b"BMXE")), (true, true, false));
        assert!(!knows(&folder.path().join("none")));
    }
}
