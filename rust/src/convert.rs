//! rom2rust convert ROM: every step from a ROM to a tested Rust port, one after the other, without questions.
//!
//! Each step is one of the other commands, in a program of its own. What is finished is skipped, so the same command goes on after a stop.
//! What a step cannot do does not end the conversion when the next step can do without it. It is all in REPORT.md at the end.
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cards::{self, DATA};
use crate::common::{Res, any_text, ending, plain, resolve, resolve_new, stem, write_text};
use crate::leash::{Out, Program, own_exe, step_back};
use crate::source::re;
use crate::{cmd, flame, relatives};

const USAGE: &str = "convert ROM_OR_SOURCE [FOLDER] [--models FIRST,SECOND] [--cards N] [--no-apk] [--apk-anyway] [--no-apk-test]";
mod analysis;
mod gameplay;
mod probe;
mod profile;
mod regression;

/// Where everything of one conversion is.
struct Places {
    rom: PathBuf,
    cards: PathBuf,
    port: PathBuf,
    folder: PathBuf,
}

/// "Golden Sun - The Lost Age (USA, Europe).gba" -> "Golden-Sun-The-Lost-Age"
fn short_name(name: &str) -> String {
    re!(EXTRA, r"\([^)]*\)|\[[^\]]*\]");
    re!(ODD, r"[^A-Za-z0-9]+");
    let name = ODD
        .replace_all(&EXTRA.replace_all(name, " "), "-")
        .trim_matches('-')
        .to_owned();
    if name.is_empty() { "game".into() } else { name }
}

/// The .gba files of a project.
pub(crate) fn roms_in(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder.join("rom"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| ending(p) == ".gba")
        .collect()
}

/// A project that has this very ROM already: next to the new one, or one that was made before (`known`, a line for each).
fn earlier(data: &[u8], folder: &Path, known: &Path) -> Option<PathBuf> {
    let near = folder
        .parent()
        .and_then(|p| fs::read_dir(p).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    let before: Vec<PathBuf> = any_text(known)
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .collect();
    let same = |p: &PathBuf| {
        fs::metadata(p).is_ok_and(|m| m.len() == data.len() as u64)
            && fs::read(p).is_ok_and(|x| x == data)
    };
    std::iter::once(folder.to_path_buf())
        .chain(near)
        .chain(before)
        .find(|p| roms_in(p).iter().any(same))
}

/// The ROM as a file in the project. A folder that belongs to another ROM is left alone.
fn take_rom(given: &Path, folder: Option<&Path>, known: &Path) -> Res<Places> {
    let (name, data, platform) = relatives::open(given)?;
    if platform != "gba" {
        return Err(format!(
            "{name}: only Game Boy Advance ROMs go through every step by themselves. For this one: rom2rust split \"{}\"",
            given.display()
        ));
    }
    let short = short_name(&stem(Path::new(&name)));
    let named = folder.is_some();
    let folder = folder.map_or_else(|| PathBuf::from(format!("{short}-Rust")), Path::to_path_buf);
    let mut folder = resolve_new(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    match earlier(&data, &folder, known) {
        Some(old) if old == folder => println!("This ROM has a project already. Going on there."),
        Some(old) if named => {
            return Err(format!(
                "This ROM has a project already: {0}\nTo go on there: rom2rust convert \"{1}\" \"{0}\"",
                old.display(),
                given.display()
            ));
        }
        Some(old) => {
            println!("This ROM has a project already. Going on there.");
            folder = old;
        }
        None => println!("{name}: not converted before."),
    }
    let failed = |e: std::io::Error| format!("{}: {e}", folder.display());
    fs::create_dir_all(folder.join("rom")).map_err(failed)?;
    let had = roms_in(&folder);
    let rom = match had.as_slice() {
        [] => {
            let rom = folder.join("rom").join(format!("{short}.gba"));
            let half = rom.with_extension("part"); // a stop in the middle leaves no half ROM
            fs::write(&half, &data)
                .and_then(|()| fs::rename(&half, &rom))
                .map_err(failed)?;
            rom
        }
        [one] if fs::read(one).map_err(failed)? == data => one.clone(),
        _ => {
            return Err(format!(
                "{} belongs to another ROM. Name another folder: rom2rust {USAGE}",
                folder.display()
            ));
        }
    };
    let mut all = any_text(known).unwrap_or_default();
    if !all.lines().any(|x| Path::new(x) == folder) {
        all += &format!("{}\n", folder.display());
        known
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .map_err(failed)?;
        write_text(known, &all)?;
    }
    Ok(Places {
        rom,
        cards: folder.join("cards"),
        port: folder.join("port"),
        folder,
    })
}

/// Is any code left that did not have its turn?
fn code_left(dest: &Path) -> Res<bool> {
    let (data, status) = cards::load(dest)?;
    Ok(cards::pick(&data, &status, "").is_some_and(|c| c["kind"] != "data"))
}

/// The fingerprints of the pictures in a frames.tsv.
fn pictures(log: &str) -> Vec<&str> {
    log.lines()
        .skip(1)
        .filter_map(|l| l.split('\t').nth(2))
        .collect()
}

/// Supplementary distinct picture count. Only the ordered check can pass a replay.
fn alike(port: &[&str], original: &[&str]) -> (usize, usize) {
    let ours: HashSet<_> = port.iter().copied().collect();
    let theirs: HashSet<_> = original.iter().copied().collect();
    (ours.intersection(&theirs).count(), ours.len())
}

/// Whoever opens the project, a person or an AI, finds how to go on with it. A file that is there already is left alone.
fn how_to_go_on(root: &Path, rom: &Path, folder: &Path) -> Res<()> {
    let file = folder.join("AGENTS.md");
    if file.exists() {
        return Ok(());
    }
    let (root, rom, folder) = (root.display(), rom.display(), folder.display());
    write_text(
        &file,
        &format!(
            "# Rules for this project\n\nThe pipeline Rom-2-Rust makes this port. Read its rules first: `{root}\\AGENTS.md`\n\nTo start or go on, also after a repair of the pipeline (finished cards stay finished):\n\n```powershell\n& \"{root}\\rom2rust.cmd\" convert \"{rom}\" \"{folder}\"\n```\n\n\
- While it runs: do nothing here. `cards\\PROGRESS.html` shows how far it is.\n- When it has ended: read `REPORT.md`, and repair the pipeline, not single cards.\n- Never delete `cards` or `port`, and never cut the ROM again, because of a repair.\n"
        ),
    )
}

fn step(root: &Path, exe: &Path, name: &str, args: Vec<OsString>, folder: &Path) -> Res<()> {
    println!("\n== {name}");
    let playback = name == "Play the port";
    let mut command = Program::new(exe).folder(folder).env("ROM2RUST_ROOT", root);
    if playback {
        // Only an explicit --interp-fallback on the diagnostic replay can enable it.
        command = command.env("ROM2RUST_INTERP_FALLBACK", "0");
    }
    if playback || name == "Play the original" {
        let frames = args
            .windows(2)
            .find(|a| a[0] == "--frames")
            .and_then(|a| a[1].to_str()?.parse::<u64>().ok())
            .unwrap_or(3000);
        command = command.at_most(std::time::Duration::from_secs(600 + frames / 5));
    }
    let done = command
        .args(args)
        .out(if playback { Out::Kept } else { Out::Shown })
        .run()
        .map_err(|e| format!("{name} failed: {e}"))?;
    let errors = String::from_utf8_lossy(&done.err);
    if playback {
        print!("{}", String::from_utf8_lossy(&done.out));
        eprint!("{errors}");
    }
    if done.code == 0 {
        return Ok(());
    }
    let reason = errors
        .lines()
        .find(|line| line.contains("is not ported yet") || line.contains("FALLBACK: step limit") || line.contains("Unported interrupt callback at"))
        .unwrap_or("See the conversion log.");
    Err(format!("{name} ended with code {}. {reason}", done.code))
}

/// Manufacture a separate app. Preserve edited projects and use a stable package id.
fn apk(root: &Path, p: &Places) -> Res<(String, PathBuf)> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(fs::read(&p.rom).map_err(|e| e.to_string())?);
    let name = format!(
        "Gba-{}-{}",
        short_name(&stem(&p.rom)),
        &crate::bytes::hex(&digest)[..12]
    );
    let app = p.folder.join("android").join(&name);
    if !app.exists() {
        crate::game::android(root, &p.folder, &app)?;
    }
    let script = app.join("build.ps1");
    let template = crate::packed::folder(root)?.join("game_base/build.ps1");
    if any_text(&script)? != any_text(&template)? {
        return Err(
            "The Android build script differs from the pipeline template. Kept the app unchanged."
                .into(),
        );
    }
    if let Err(reason) = crate::game::refresh_android(&p.folder, &app) {
        eprintln!("Android template refresh skipped: {reason}");
    }
    if crate::pokemon::knows(&p.rom) {
        match crate::pokemon::install(root, &app) {
            Ok(done) => println!("{done}"),
            Err(reason) => eprintln!("Companion skipped: {reason}"),
        }
    }
    step(
        root,
        Path::new("powershell.exe"),
        "Build ARM64 APK",
        cmd!["-NoProfile", "-File", &script],
        &app,
    )?;
    let file = app.join("out").join(format!(
        "{}.apk",
        name.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("_")
    ));
    if !file.is_file() {
        return Err("APK output missing".into());
    }
    Ok((format!("Private ARM64 debug-signed APK: {}", file.display()), app))
}

/// Building the two apps takes most of a repeated run, and an app of a port that is wrong on the PC is wrong too.
fn worth_an_app(passed: bool, anyway: bool) -> bool {
    passed || anyway
}
const NO_APP: &str = "## The Android app\n\nNOT BUILT: the port did not pass its check on the PC, so the app and its test in the emulator were left out. An APK of an earlier run is as it was. The same command with --apk-anyway builds them all the same.";

fn verify(root: &Path, exe: &Path, p: &Places, models: &OsString) -> Res<gameplay::Outcome> {
    cards::doing(&p.cards, "Compare gameplay with the original")?;
    let mut run = gameplay::play(root, exe, p, None)?;
    let mut repaired = HashSet::new();
    for _ in 0..3 {
        let Some(a) = run.missing else { break };
        let a = probe::home(p, a)?;
        let Some(cid) = gameplay::affected(p, a)? else {
            run.text +=
                &format!("\nNo unique blocked owner for 0x{a:08x}. Completed cards preserved.");
            break;
        };
        if !repaired.insert(cid.clone()) || gameplay::retried(p, a) {
            break;
        }
        let guard = analysis::protect_repair(p)?;
        cards::doing(&p.cards, "Capture entry state and retry affected code")?;
        let captured = probe::focus(root, exe, p, a)?;
        if !gameplay::retry(p, &cid, a)? {
            break;
        }
        if let Some(g) = &guard {
            g.keep()?;
        }
        step(
            root,
            exe,
            "Retry affected code",
            cmd!["run", &p.cards, &p.port, "--models", models],
            &p.folder,
        )?;
        if code_left(&p.cards)? {
            return Err("Playback retry stopped before completion.".into());
        }
        step(
            root,
            exe,
            "Refresh the console",
            cmd!["console", &p.port],
            &p.folder,
        )?;
        let mut next = gameplay::play(root, exe, p, Some(&run))?;
        next.text += &format!(
            "\n\n## Before retrying {cid} at 0x{a:08x}\n\nEntry state available for retry: {captured}.\n\n{}",
            run.text
        );
        if let Some(g) = guard {
            next.text += &format!("\n\n{}", g.accept()?);
        }
        run = next;
    }
    run.diagnose(root, p);
    Ok(run)
}

fn convert_source(root: &Path, source: &Path, folder: Option<&Path>, models: &OsString, max_cards: usize, android: bool) -> Res<u32> {
    let base_name = if source.is_dir() {
        short_name(&crate::common::file_name(source))
    } else {
        short_name(&stem(source))
    };
    let folder = folder.map_or_else(|| PathBuf::from(format!("{base_name}-Rust")), Path::to_path_buf);
    let folder = resolve_new(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let p = Places {
        rom: source.to_path_buf(),
        cards: folder.join("cards"),
        port: folder.join("port"),
        folder: folder.clone(),
    };
    fs::create_dir_all(&p.folder).map_err(|e| format!("{}: {e}", p.folder.display()))?;
    println!("Source project: {}\nProgress map: {}", p.folder.display(), p.cards.join("PROGRESS.html").display());
    let exe = own_exe();
    step_back();

    if !p.port.join("Cargo.toml").is_file() {
        step(root, Path::new("cargo"), "Make the Rust project", cmd!["new", "--lib", "--vcs", "none", &p.port], &p.folder)?;
    }
    if !p.cards.join(DATA).join("cards.json").is_file() {
        let mut args = cmd!["split", &p.rom, &p.cards];
        if android {
            args.push("--auto-android".into());
        }
        step(root, &exe, "Split source and configure CMake", args, &p.folder)?;
    }
    let mut run_args = cmd!["run", &p.cards, &p.port, "--models", models];
    if max_cards > 0 {
        run_args.extend(cmd!["--cards", max_cards.to_string()]);
    }
    let run_res = step(root, &exe, "Draft and check source cards", run_args, &p.folder);
    let aside = cards::aside(&p.cards).unwrap_or_default();
    let progress = cards::progress(&p.cards).unwrap_or_default();
    let cpp_summary = fs::read_to_string(p.cards.join(DATA).join("cpp_run.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .map(|v| {
            format!(
                "\n## C++ pass summary\n\n- Drafted TUs: {}\n- Already drafted (skipped): {}\n- Blocked TUs: {}\n- External boundary skipped: {}\n- Items drafted: {}\n- Items deferred: {}\n- Harness-ready functions: {}\n- Units per round: {}\n- Peak parallel workers: {}\n- Clang cache hits: {}\n\n## All drafts compiled together\n\n{}",
                v["drafted_tus"], v["skipped_done"], v["blocked_tus"], v["boundary_skipped"],
                v["drafted_items"], v["deferred_items"], v["harness_ready_funcs"],
                v["round_size"], v["peak_workers"], v["cache_hits"],
                v["compiled"].as_str().unwrap_or("- Not done.\n")
            )
        })
        .unwrap_or_default();
    let status_note = match &run_res {
        Ok(()) => "Source conversion pass finished.".to_owned(),
        Err(e) => format!("Source conversion pass ended with problem: {e}"),
    };
    let report = p.folder.join("REPORT.md");
    write_text(
        &report,
        &format!(
            "# {}\n\n{status_note}\n{cpp_summary}\n```\n{progress}\n```\n\n## Cards set aside / blocked\n\n```\n{aside}\n```\n\n## Next parity check\n\nAfter wiring a runnable Rust emulator binary, compare against a headless oracle with:\n\n```powershell\nrom2rust emu-parity <BASE_RUN_DIR> <PORT_RUN_DIR> 0\n```\n\n## The app in an Android emulator\n\nNOT TESTED: a conversion of source code does not end in an Android app yet.\n",
            base_name
        ),
    )?;
    println!("Report: {}", plain(&report).display());
    Ok(run_res.is_err() as u32)
}

pub fn start(root: &Path, args: &[OsString]) -> Res<u32> {
    let (mut android, mut anyway, mut test) = (true, false, true);
    let mut max_cards = 0usize;
    let (mut given, mut models, mut rest) =
        (Vec::<PathBuf>::new(), OsString::from("none"), args.iter());
    while let Some(x) = rest.next() {
        match x.to_str() {
            Some("--no-apk") => android = false,
            Some("--apk-anyway") => anyway = true,
            Some("--no-apk-test") => test = false,
            Some("--models") => models = rest.next().ok_or(USAGE)?.clone(),
            Some("--cards") => {
                let raw = rest.next().ok_or(USAGE)?.to_string_lossy().into_owned();
                max_cards = raw.parse::<usize>().map_err(|_| format!("--cards needs a number, not {raw}"))?;
            }
            Some(x) if x.starts_with("--") => return Err(format!("I do not know {x}. {USAGE}")),
            _ => given.push(x.into()),
        }
    }
    let (rom, folder) = match given.as_slice() {
        [r] => (r, None),
        [r, f] => (r, Some(f.as_path())),
        _ => return Err(USAGE.into()),
    };
    let rom = resolve(rom).map_err(|e| format!("{}: {e}", rom.display()))?;
    if (rom.is_dir() && crate::cmake_graph::has_cmake(&rom))
        || (rom.is_file() && crate::archive::looks_like_source_archive(&rom))
    {
        return convert_source(root, &rom, folder, &models, max_cards, android);
    }
    let p = take_rom(&rom, folder, &flame::output(root).join("projects.txt"))?;
    println!(
        "Project: {}\nProgress map: {}",
        p.folder.display(),
        p.cards.join("PROGRESS.html").display()
    );
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p.folder.join(".convert.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|e| format!("Cannot lock this project for conversion. {e}"))?;
    analysis::recover(&p)?;
    how_to_go_on(root, &p.rom, &p.folder)?;
    let exe = own_exe();
    step_back();
    let mut problems: Vec<String> = vec![];
    let go = |name: &str, args: Vec<OsString>| {
        cards::doing(&p.cards, name)?;
        let done = step(root, &exe, name, args, &p.folder);
        cards::doing(&p.cards, "").and(done)
    };

    if !p.port.join("Cargo.toml").is_file() {
        step(
            root,
            Path::new("cargo"),
            "Make the Rust project",
            cmd!["new", "--lib", "--vcs", "none", &p.port],
            &p.folder,
        )?;
    }
    regression::check(root, &exe, &p)?;
    problems.extend(go("Identify the ROM", cmd!["identify", &p.rom]).err());
    let new = !p.cards.join(DATA).join("cards.json").is_file();
    if new {
        fs::create_dir_all(p.cards.join(DATA)).map_err(|e| e.to_string())?;
        cards::write_whole(
            &p.cards.join(DATA).join("analysis-route.json"),
            &gameplay::analysis_route(&p)?.to_string(),
        )?;
        cards::doing(&p.cards, "Capture original entry states and explore inputs")?;
        probe::gather(root, &exe, &p, &gameplay::analysis_route(&p)?)?;
        go("Cut it into cards", cmd!["split", &p.rom, &p.cards])?;
    }
    let upgrade = analysis::prepare(root, &exe, &p, new)?;
    if (new || upgrade.is_some())
        && let Err(e) = profile::publish(root, &p)
    {
        eprintln!("Could not publish recovery measurements. {e}");
    }
    // Finished cards that a newer pipeline would write differently. Without this a finished project would never get them.
    for changed in [cards::new_jumps(&p.cards)?, cards::new_arguments(&p.cards)?] {
        if !changed.is_empty() { println!("{changed}"); }
    }
    if code_left(&p.cards)? {
        go(
            "Write and compare the code",
            cmd!["run", &p.cards, &p.port, "--models", &models],
        )?;
        if code_left(&p.cards)? {
            // stopped by the user, or the drive is full: `run` has said why
            println!("\nNot finished. The same command goes on from here.");
            return Ok(1);
        }
    }
    if let Err(e) = go(
        "Take over the data",
        cmd!["work", &p.cards, "data", &p.port],
    ) {
        problems.push(e);
    }
    let record = p.cards.join(DATA).join("gameplay.json");
    let publish = |summary: &str| -> Res<()> {
        cards::write_whole(&record, &serde_json::json!({"summary":summary}).to_string())?;
        cards::draw_map(&p.cards).map(drop)
    };
    publish("Waiting for the current playback check.")?;
    let console = go("Put the console around it", cmd!["console", &p.port]);
    let available = console.is_ok();
    let mut passed = false;
    let mut result = match console.and_then(|()| verify(root, &exe, &p, &models)) {
        Ok(run) => {
            passed = run.ok;
            if !run.ok {
                problems
                    .push("Gameplay verification failed. See the replay evidence above.".into());
            }
            run.text
        }
        Err(e) => {
            publish(&format!("Gameplay verification could not finish. {e}"))?;
            problems.push(e);
            "Gameplay verification could not finish.".into()
        }
    };
    if let Some(upgrade) = upgrade {
        match upgrade.accept() {
            Ok(worse) if worse.is_empty() => {}
            Ok(worse) => result += &format!("\n\n{worse}"),
            Err(e) => problems.push(format!("Comparison with the version before: {e}")),
        }
    }
    if android && available && !worth_an_app(passed, anyway) {
        result += &format!("\n\n{NO_APP}");
        println!("\n{NO_APP}");
    } else if android && available {
        cards::doing(&p.cards, "Build the ARM64 Android app")?;
        match apk(root, &p) {
            Ok((made, app)) => {
                result += &format!("\n\n{made}\n\nPackaging alone does not verify gameplay.");
                if test {
                    cards::doing(&p.cards, "Test the app in an Android emulator")?;
                    let (text, wrong) = crate::android_test::after_build(root, &p.folder, &app);
                    result += &format!("\n\n{text}");
                    problems.extend(wrong);
                } else {
                    result += "\n\n## The app in an Android emulator\n\nNOT TESTED: left out with --no-apk-test.";
                }
            }
            Err(e) => problems.push(format!("Android build: {e}")),
        }
    }
    cards::doing(&p.cards, "")?;

    let aside = cards::aside(&p.cards)?;
    let list = if problems.is_empty() {
        "None.".into()
    } else {
        problems
            .iter()
            .map(|x| format!("- {x}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let report = p.folder.join("REPORT.md");
    write_text(
        &report,
        &format!(
            "# {}\n\n{result}\n\n```\n{}\n```\n\n## Steps with problems\n\n{list}\n\n## Cards set aside, the most common reason first\n\nEach reason counts distinct cards. A card can have several reasons.\n\n```\n{aside}\n```\n",
            stem(&p.rom),
            cards::progress(&p.cards)?
        ),
    )?;
    println!("\n{result}\nReport: {}", plain(&report).display());
    Ok(!problems.is_empty() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn names_of_folders() {
        for (given, made) in [
            (
                "Golden Sun - The Lost Age (USA, Europe)",
                "Golden-Sun-The-Lost-Age",
            ),
            ("a_b [!]", "a-b"),
            ("(USA)", "game"),
        ] {
            assert_eq!(short_name(given), made);
        }
    }

    #[test]
    fn a_zip_becomes_a_project_and_another_rom_does_not_get_in() {
        let t = tempfile::tempdir().unwrap();
        let pack = |name: &str, inside: &str, data: &[u8]| {
            let file = t.path().join(name);
            let mut zip = zip::ZipWriter::new(fs::File::create(&file).unwrap());
            zip.start_file(inside, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
            zip.finish().unwrap();
            file
        };
        let (one, two, folder) = (
            pack("1.zip", "Game One (USA).gba", &[1; 600]),
            pack("2.zip", "Two.gba", &[2; 600]),
            t.path().join("p"),
        );
        let known = t.path().join("list/projects.txt");
        let p = take_rom(&one, Some(&folder), &known).unwrap();
        assert!(p.rom.ends_with("rom/Game-One.gba") && fs::read(&p.rom).unwrap() == [1; 600]);
        assert_eq!(take_rom(&one, Some(&folder), &known).unwrap().rom, p.rom); // going on
        assert!(
            take_rom(&two, Some(&folder), &known)
                .err()
                .unwrap()
                .contains("another ROM")
        );
        assert_eq!(fs::read(&p.rom).unwrap(), [1; 600]);
        assert!(
            take_rom(
                &pack("3.zip", "c.nds", &[3; 600]),
                Some(&t.path().join("q")),
                &known
            )
            .err()
            .unwrap()
            .contains("only Game Boy Advance")
        );
        assert!(!t.path().join("q").exists());
        // The same ROM for another folder: next to it, and from the list when it is somewhere else.
        for other in ["other", "far/away"] {
            assert!(
                take_rom(&one, Some(&t.path().join(other)), &known)
                    .err()
                    .unwrap()
                    .contains("has a project already")
            );
            assert!(!t.path().join(other).exists());
        }
        let selected = t.path().join("isolated/selected");
        fs::create_dir_all(selected.join("rom")).unwrap();
        fs::copy(&p.rom, selected.join("rom/selected.gba")).unwrap();
        assert_eq!(
            take_rom(&one, Some(&selected), &known).unwrap().folder,
            resolve(&selected).unwrap()
        );
    }

    #[test]
    fn a_project_says_how_to_go_on() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("AGENTS.md");
        how_to_go_on(
            Path::new("C:\\pipe"),
            Path::new("C:\\p\\rom\\a.gba"),
            t.path(),
        )
        .unwrap();
        let text = any_text(&file).unwrap();
        assert!(
            text.contains("`C:\\pipe\\AGENTS.md`")
                && text.contains("rom2rust.cmd\" convert \"C:\\p\\rom\\a.gba\""),
            "{text}"
        );
        fs::write(&file, "mine").unwrap();
        how_to_go_on(Path::new("x"), Path::new("y"), t.path()).unwrap();
        assert_eq!(any_text(&file).unwrap(), "mine");
    }

    #[test]
    fn the_page_is_there_before_the_cards() {
        let t = tempfile::tempdir().unwrap();
        cards::doing(t.path(), "Cut it into cards").unwrap();
        assert!(
            any_text(&t.path().join("PROGRESS.html"))
                .unwrap()
                .contains("$('batchname').textContent='Running: '+step")
        );
        assert!(
            any_text(&t.path().join(DATA).join("now.js"))
                .unwrap()
                .contains("\"step\": \"Cut it into cards\"")
        );
        assert!(!t.path().join(DATA).join("cards.json").exists()); // else the cards would never be cut
    }

    #[test]
    fn a_port_that_is_wrong_on_the_pc_gets_an_app_only_when_asked() {
        assert!(worth_an_app(true, false) && worth_an_app(false, true) && !worth_an_app(false, false));
        assert!(NO_APP.contains("NOT BUILT") && NO_APP.contains("--apk-anyway"));
    }

    #[test]
    fn pictures_count_once_and_at_any_time() {
        assert_eq!(alike(&["a", "a", "b", "x"], &["b", "c", "a"]), (2, 3));
    }
}
