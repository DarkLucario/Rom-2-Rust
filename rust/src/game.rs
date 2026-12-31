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

/// The Android frontend needs a console with the interpreter fallback.
fn has_fallback(port: &Path) -> Res<()> {
    let console = fs::read_to_string(port.join("src/console/interp.rs")).unwrap_or_default();
    if console.contains("pub fn log_with") { return Ok(()); }
    Err("The port has an older console. Run `rom2rust console` on it, or repeat convert.".into())
}

/// Upgrade only unchanged generated files. Older projects have no template
/// manifest, so recognize the last fixed-width release by its normalized hashes.
pub fn refresh_android(project: &Path, app: &Path) -> Res<String> {
    use sha2::{Digest, Sha256};
    let roms = crate::convert::roms_in(project);
    let [rom] = roms.as_slice() else { return Err("Expected one GBA ROM".into()) };
    let literal = serde_json::to_string(rom.to_str().ok_or("Invalid ROM path")?).map_err(|e| e.to_string())?;
    let mut changed = Vec::new();
    for (name, legacy, template) in [
        ("game.rs", "e465a13f2e36ebfd5ae858abf5929fd732d5dce8a028799fd18fa64796ab51a2", include_str!("../texts/android_rom.rs")),
        ("base/clock.rs", "2133ad41e48e7d70ce6664e077fa387da504f331ef4dfafaed263aeba7ba5efe", include_str!("../../game_base/src/base/clock.rs")),
        ("base/android.rs", "cb48e0f502a75bebed2488eeaee26cde58fd48c6a16286480b5790c7d41e2bbf", include_str!("../../game_base/src/base/android.rs")),
        ("base/sound.rs", "4cbd8f50882d9e2dbfe6e64626e2132c52068e390cfe8be586d71b202797c896", include_str!("../../game_base/src/base/sound.rs")),
    ] {
        let path = app.join("src").join(name);
        let mut current = read_text(&path)?.replace("\r\n", "\n").replace(&literal, "ROM_PATH");
        // With the companion in it: compared without it, and written with it again.
        let companion = if name == "game.rs" { crate::pokemon::plain(&current) } else { None };
        let with = companion.is_some();
        if let Some(plain) = companion { current = plain; }
        if current == template.replace("\r\n", "\n") { continue; }
        let previous: &[&str] = match name {
            "base/android.rs" => &["ce205652042b4359ebc277e943bf2d4bb044797dd3fd39bc15fca3c0213d6155"],
            "base/sound.rs" => &["c54748c0bdd7dfcddf8c677565b65ba5e043baa9bc341e3c467d814b3e813fa4"],
            "game.rs" => &[
                "2b5835aaad1e83cf913af94276d3b915fc39690e277bbcaad9c9c9184b29abb8",
                "ce639553a6b111e6b6ba39bce7d8b189f6441e0825834f34b974c194277c318c", // before the interpreter fallback
            ],
            _ => &[],
        };
        let hash = crate::bytes::hex(&Sha256::digest(current.as_bytes()));
        if hash != legacy && !previous.iter().any(|p| hash.eq_ignore_ascii_case(p)) {
            return Err(format!("Unrecognized Android source {name}. Kept project unchanged."));
        }
        if name == "game.rs" { has_fallback(&project.join("port"))?; }
        let new = if with { crate::pokemon::front(&template.replace("\r\n", "\n")).ok_or("The companion does not fit into the new template.")? } else { template.into() };
        changed.push((path, new.replace("ROM_PATH", &literal)));
    }
    for (path, source) in &changed { fs::write(path, source).map_err(|e| e.to_string())?; }
    Ok(format!("Updated {} generated Android files.", changed.len()))
}

/// Attach an Android frontend to a ROM conversion without editing the port or its cards.
pub fn android(root: &Path, project: &Path, app: &Path) -> Res<String> {
    use crate::common::{resolve, toml_text};
    let project = resolve(project).map_err(|e| e.to_string())?;
    let port = project.join("port");
    let roms = crate::convert::roms_in(&project);
    let [rom] = roms.as_slice() else { return Err("Expected one .gba in the conversion's rom folder.".into()) };
    if rom.metadata().map_err(|e| e.to_string())?.len() < 4 { return Err("Missing GBA entry point.".into()); }
    for path in ["src/console/mod.rs", "src/rom_calls.rs", "src/gba.rs", "src/lib.rs"] {
        if !port.join(path).is_file() { return Err(format!("Missing port/{path}. Finish the console step of convert first.")); }
    }
    has_fallback(&port)?;
    let cargo = read_text(&port.join("Cargo.toml"))?;
    let package = toml_text(&cargo, "package", "name").ok_or("Missing port package name")?;
    let quote = |p: &Path| -> Res<String> {
        serde_json::to_string(p.to_str().ok_or("Android build paths must be Unicode")?).map_err(|e| e.to_string())
    };
    let dependency = format!("\n[dependencies.converted]\npackage = {}\npath = {}\n", serde_json::to_string(&package).unwrap(), quote(&port)?);
    let source = include_str!("../texts/android_rom.rs").replace("ROM_PATH", &quote(rom)?);
    let app = resolve_new(app).map_err(|e| e.to_string())?;
    create(root, &app)?;
    let manifest = app.join("Cargo.toml");
    fs::write(&manifest, read_text(&manifest)? + &dependency).map_err(|e| e.to_string())?;
    fs::write(app.join("src/game.rs"), source).map_err(|e| e.to_string())?;
    Ok(format!("Created {}. Build with its build.ps1 after each port update. The APK contains the local ROM. Missing functions run in the interpreter and are logged as FALLBACK.", app.display()))
}
