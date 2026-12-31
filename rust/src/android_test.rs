//! rom2rust android-test: the finished app in an Android emulator without a window, against the same game on the PC.
//!
//! It works for every app that is made from game_base/. A test build of the app is made in a folder of its own (`android-test/` in the project), so the
//! app for players is never touched. The same button script plays on the PC, in the original's emulator and, by frame number, in the app.
mod device;
mod judge;
mod report;
mod stage;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::common::{self, Res, any_text, ending, file_name, tail, write_plain};
use crate::{cmd, emulate, leash};
use device::{Device, FOLDER, Wants};
use judge::{Frames, Picture};
use report::{Report, Shot, State};
pub use judge::{listen, pairs, wav};
pub use stage::{HARNESS, lighter, stage};

pub const USAGE: &str = "android-test PROJECT [APP] [--input KEYS.txt] [--input-after KEYS.txt] [--late SAVE.sav] [--input-late KEYS.txt] [--frames N] [--at 60,600] [--pc FOLDER] [--original FOLDER] [--abi x86_64|arm64-v8a] [--avd NAME] [--screen 1080x1920]";

/// What differs between the consoles' button scripts, so that the app can get neutral ones.
struct Console {
    endings: &'static [&'static str],
    name: &'static str,
    /// Where the touched screen begins in the picture.
    touch: [i32; 2],
    /// The stick's middle and how far it goes. Negative: up is a higher number.
    stick: Option<(f32, [f32; 2])>,
}
const CONSOLES: [Console; 6] = [
    Console { endings: &[".gba"], name: "Game Boy Advance", touch: [0, 0], stick: None },
    Console { endings: &[".nds", ".srl", ".dsi"], name: "Nintendo DS", touch: [0, 192], stick: None },
    Console { endings: &[".3ds", ".cci", ".cxi", ".3dsx"], name: "Nintendo 3DS", touch: [40, 240], stick: Some((0.0, [154.0, -154.0])) },
    Console { endings: &[".chd", ".zso"], name: "PlayStation 2", touch: [0, 0], stick: Some((127.0, [128.0, 128.0])) },
    Console { endings: &[".xiso"], name: "Xbox", touch: [0, 0], stick: Some((128.0, [128.0, 128.0])) },
    Console { endings: &[".iso", ".cso", ".pbp"], name: "PSP", touch: [0, 0], stick: Some((128.0, [128.0, 128.0])) },
];
fn console(rom: &Path) -> Option<&'static Console> {
    let mut end = ending(rom);
    if end == ".iso" && emulate::is_xbox_disc(rom) { end = ".xiso".into() }
    if end == ".iso" && emulate::disc_system(rom) == b"PLAYSTATION" { end = ".chd".into() }
    CONSOLES.iter().find(|c| c.endings.contains(&end.as_str()))
}

/// A button script as the app gets it: the same lines, with places in the app's own terms. An error names the line.
fn neutral(script: &str, console: Option<&Console>) -> Res<String> {
    let (mut out, mut last) = (String::new(), 0);
    for line in script.lines() {
        let plain = line.split('#').next().unwrap_or("").trim();
        if plain.is_empty() { continue }
        let wrong = |why: &str| format!("The button script has a line that {why}: {line}");
        let (frame, names) = plain.split_once(char::is_whitespace).ok_or_else(|| wrong("names no buttons"))?;
        let frame: u32 = frame.parse().map_err(|_| wrong("does not begin with a frame"))?;
        if frame == 0 || frame < last { return Err(wrong("is not in order (frames count from 1)")) }
        last = frame;
        let mut parts = vec![];
        for part in names.trim().split('+').map(str::trim) {
            let place = |t: &str| t.split_once(',').and_then(|(x, y)| Some([x.trim().parse::<i32>().ok()?, y.trim().parse::<i32>().ok()?])).ok_or_else(|| wrong("has no place X,Y"));
            parts.push(if let Some(at) = part.strip_prefix("TOUCH:") {
                let ([x, y], [left, top]) = (place(at)?, console.map_or([0, 0], |c| c.touch));
                format!("TOUCH:{},{}", x + left, y + top)
            } else if let Some(at) = part.strip_prefix("STICK:") {
                let (middle, [right, down]) = console.and_then(|c| c.stick).ok_or_else(|| wrong("moves a stick, which this console does not have"))?;
                let [x, y] = place(at)?.map(|v| v as f32 - middle);
                format!("STICK:{},{}", (x / right).clamp(-1.0, 1.0), (y / down).clamp(-1.0, 1.0))
            } else if part.contains(':') {
                return Err(wrong("the app cannot play yet"));
            } else { part.to_owned() });
        }
        out += &format!("{frame} {}\n", parts.join("+"));
    }
    Ok(out)
}

struct Options { project: PathBuf, app: Option<PathBuf>, input: Option<PathBuf>, after: Option<PathBuf>, late: Option<PathBuf>, keys_late: Option<PathBuf>, frames: u32, at: Vec<u32>, pc: Option<PathBuf>, original: Option<PathBuf>, abi: String, avd: Option<String>, screen: String }

fn options(args: &[OsString]) -> Res<Options> {
    let mut o = Options { project: PathBuf::new(), app: None, input: None, after: None, late: None, keys_late: None, frames: 0, at: vec![], pc: None, original: None, abi: "x86_64".into(), avd: None, screen: "1080x1920".into() };
    let (mut folders, mut words) = (vec![], args.iter());
    while let Some(w) = words.next() {
        let word = w.to_string_lossy();
        if !word.starts_with("--") { folders.push(common::resolve(Path::new(w)).map_err(|e| format!("{word}: {e}"))?); continue }
        let value = words.next().ok_or_else(|| format!("{word} needs a value.\nrom2rust {USAGE}"))?;
        let text = value.to_string_lossy().into_owned();
        let there = || common::resolve(Path::new(value)).map(Some).map_err(|e| format!("{text}: {e}"));
        let number = |t: &str| t.trim().parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| format!("{word} needs numbers from 1, not {t}"));
        match &*word {
            "--input" => o.input = there()?,
            "--input-after" => o.after = there()?,
            "--late" => o.late = there()?,
            "--input-late" => o.keys_late = there()?,
            "--pc" => o.pc = there()?,
            "--original" => o.original = there()?,
            "--frames" => o.frames = number(&text)?,
            "--at" => o.at = text.split(',').map(number).collect::<Res<_>>()?,
            "--abi" => o.abi = text,
            "--avd" => o.avd = Some(text),
            "--screen" if text.split_once('x').is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok()) => o.screen = text,
            _ => return Err(format!("What is {word} {text}?\nrom2rust {USAGE}")),
        }
    }
    let mut folders = folders.into_iter();
    o.project = folders.next().ok_or_else(|| format!("rom2rust {USAGE}"))?;
    o.app = folders.next();
    if folders.next().is_some() { return Err(format!("rom2rust {USAGE}")) }
    if stage::triple(&o.abi).is_none() { return Err(format!("The emulator does not run {}. Choose x86_64 or arm64-v8a.", o.abi)) }
    // The project's route has its own length. A script is played to its end, and two seconds more.
    if o.frames == 0 {
        let usual = |name: &str| Some(o.project.join("android-test").join(name)).filter(|p| p.is_file());
        let first = o.input.clone().or_else(|| usual("keys.txt"));
        let own = if first.is_none() { route(&o.project)?.map_or(0, |r| r.0) } else { 0 };
        let scripts = [first, o.after.clone().or_else(|| usual("keys-after.txt")), o.keys_late.clone().or_else(|| usual("keys-late.txt"))];
        let last = scripts.iter().flatten().filter_map(|p| any_text(p).ok()?.lines().filter_map(|l| l.split_whitespace().next()?.parse::<u32>().ok()).max()).max();
        o.frames = if own > 0 { own.max(last.map_or(0, |n| n + 120)) } else { last.map_or(1800, |n| (n + 120).max(1800)) };
    }
    o.at.extend([o.frames]);
    if o.at.len() == 1 { o.at.extend((1..12).map(|i| o.frames * i / 12).filter(|n| *n > 0)) }
    o.at.sort();
    o.at.dedup();
    if o.at.last() > Some(&o.frames) { return Err(format!("--at asks for a frame after the last one, {}.", o.frames)) }
    Ok(o)
}

fn is_app(folder: &Path) -> bool { folder.join("src/base/android.rs").is_file() && folder.join("build.ps1").is_file() }

/// The project's own route, which `convert` plays too: how long, the buttons, and those after a restart.
fn route(project: &Path) -> Res<Option<(u32, String, String)>> {
    let file = project.join("gameplay.json");
    if !file.is_file() { return Ok(None) }
    let all: serde_json::Value = serde_json::from_str(&any_text(&file)?).map_err(|e| format!("{}: {e}", file.display()))?;
    let text = |k: &str| all[k].as_str().unwrap_or_default().to_owned();
    Ok(Some((all["frames"].as_u64().unwrap_or(3000) as u32, text("input"), text("resume"))))
}

/// The app of a project. A console whose conversion does not end in an app is an error, and never a pass.
fn find_app(project: &Path, rom: Option<&Path>) -> Res<PathBuf> {
    if is_app(project) { return Ok(project.into()) }
    let found: Vec<PathBuf> = fs::read_dir(project.join("android")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_app(p)).collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(match rom.and_then(console) {
            Some(c) if c.name == "Game Boy Advance" => format!("NOT TESTED: {} has no Android app yet. Make it with: rom2rust android", project.display()),
            Some(c) => format!("NOT TESTED: the pipeline cannot make an APK of a {} game yet. This test needs an app that is made from game_base.", c.name),
            None => format!("NOT TESTED: there is no Android app from game_base in {}.", project.display()),
        }),
        many => Err(format!("There is more than one app. Name one after the project: {}", many.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))),
    }
}

fn find_rom(project: &Path) -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(project.join("rom")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && console(p).is_some()).collect();
    if all.len() == 1 { all.pop() } else { None }
}

/// One player on the PC: the port or the original, with the arguments that all of them share.
/// `store`: where its files are kept for the next run. Only the original has one, because the port changes.
struct Player { exe: PathBuf, before: Vec<OsString>, folder: PathBuf, rom: PathBuf, store: Option<PathBuf> }
impl Player {
    fn play(&self, out: &Path, keys: &Path, frames: u32, at: &[u32], save: Option<&Path>) -> Res<Frames> {
        let at = at.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let kept = self.store.as_ref().and_then(|store| {
            let files: Vec<&Path> = [&*self.exe, &*self.rom, keys].into_iter().chain(save).collect();
            let options: Vec<OsString> = self.before.iter().cloned().chain(cmd![frames.to_string(), &at]).collect();
            emulate::kept::Kept::new(store, &files, &options).ok()
        });
        if kept.as_ref().is_some_and(|k| k.take(out)) { return Frames::read(&out.join("frames.tsv")) }
        let mut all = cmd![&self.exe];
        all.extend(self.before.iter().cloned());
        all.extend(cmd![&self.rom, "--out", out, "--frames", frames.to_string(), "--at", at, "--input", keys]);
        if let Some(save) = save { all.extend(cmd!["--save", save]) }
        let done = leash::output(&all, &self.folder, 3600)?;
        if done.code != 0 { return Err(format!("{} ended with code {}: {}", file_name(&self.exe), done.code, tail(done.text.trim(), 900))) }
        if let Some(k) = kept && let Err(e) = k.put(out) { eprintln!("The original's playback was not kept for the next time. {e}") }
        Frames::read(&out.join("frames.tsv"))
    }
}

/// The ports have the sound as the console mixes it. mGBA smooths it, unless it is told not to.
fn unsmoothed(player: &Path) -> Vec<OsString> { if file_name(player).starts_with("gba-headless") { cmd!["--raw-sound"] } else { vec![] } }

/// What the test run needs in many places.
struct Test<'a> { device: Device, package: String, activity: String, folder: &'a Path, frames: u32, report: Report }

struct Played { frames: Frames, pictures: Vec<(u32, Picture)>, sound: Vec<judge::Pair>, saves: Vec<(String, Vec<u8>)> }

impl Test<'_> {
    fn orders(&self, script: &str, at: &[u32]) -> String { format!("frames {}\nat {}\n{script}", self.frames, at.iter().map(u32::to_string).collect::<Vec<_>>().join(",")) }
    fn clear(&self) -> Res<()> { self.device.shell(&format!("pm clear {}", self.package)).map(drop) }

    /// Everything that the app wrote, also after a crash.
    fn collect(&self, name: &str, at: &[u32]) -> Res<Played> {
        let folder = self.folder.join(name);
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let file = |path: String| self.device.file(&self.package, &path);
        let list = file(format!("{FOLDER}/frames.tsv"))?;
        fs::write(folder.join("frames.tsv"), &list).map_err(|e| e.to_string())?;
        let mut pictures = vec![];
        for n in at {
            let raw = file(format!("{FOLDER}/{n:06}.raw"))?;
            if raw.is_empty() { continue }
            let picture = Picture::from_raw(&raw)?;
            fs::write(folder.join(format!("{n:06}.png")), picture.png()).map_err(|e| e.to_string())?;
            pictures.push((*n, picture));
        }
        let sound = file(format!("{FOLDER}/sound.raw"))?;
        fs::write(folder.join("sound.raw"), &sound).map_err(|e| e.to_string())?;
        let mut saves = vec![];
        for name in self.device.shell(&format!("run-as {} ls -1 files/saves 2>/dev/null || true", self.package))?.lines().map(str::trim).filter(|n| n.ends_with(".sav") && *n != "settings.sav") {
            let data = file(format!("files/saves/{name}"))?;
            fs::write(folder.join(name), &data).map_err(|e| e.to_string())?;
            saves.push((name.to_owned(), data));
        }
        Ok(Played { frames: Frames::parse(&leash::lines(&list)), pictures, sound: judge::pairs(&sound), saves })
    }

    /// Crash messages of a part of the test. Its whole log is kept. False: there were some.
    fn crashes(&mut self, name: &str) -> bool {
        let log = match self.device.log() { Ok(log) => log, Err(e) => { self.report.add(format!("Crashes, {name}"), State::NotTested, format!("Android's log could not be read: {e}")); return false } };
        let _ = write_plain(&self.folder.join(format!("{}.log.txt", name.replace(' ', "-"))), &log);
        let found = judge::crashes(&log, &self.package);
        let missing = log.lines().filter(|l| l.contains("FALLBACK: unported")).count();
        if missing > 0 { self.report.note(format!("{name}: {missing} functions without Rust ran in the interpreter.")) }
        if let Some(pace) = log.lines().rfind(|l| l.contains(" steps/s, ")) { self.report.note(format!("{name}, the app's last five seconds: {}", pace.split_once(": ").map_or(pace, |p| p.1))) }
        self.report.add(format!("Crashes, {name}"), if found.is_empty() { State::Passed } else { State::Failed }, if found.is_empty() { "None in Android's log.".into() } else { found[..found.len().min(12)].join("\n") });
        found.is_empty()
    }

    /// The app's frames against another player's. The first wrong frame, if there is one.
    fn against(&mut self, name: &str, app: &Played, folder: &Path, other: &Frames, at: &[u32]) -> Option<u32> {
        let mut wrong = vec![];
        let mut chosen = 0;
        for n in at {
            let Ok(expected) = Picture::read(&folder.join(format!("{n:06}.png"))) else { continue };
            let Some((_, shown)) = app.pictures.iter().find(|p| p.0 == *n) else { wrong.push(format!("The app gave no picture of frame {n}.")); continue };
            if shown.width < expected.width { wrong.push(format!("Frame {n}: the app's picture is narrower than the original's screen.")); continue }
            chosen += 1;
            match shown.middle(expected.width).difference(&expected) {
                Ok((0, _)) => {}
                Ok((count, _)) => wrong.push(format!("Frame {n}: {count} of {} pixels differ.", expected.width * expected.height)),
                Err(e) => wrong.push(format!("Frame {n}: {e}.")),
            }
        }
        if chosen == 0 && wrong.is_empty() {
            self.report.add(name, State::NotTested, "The other player wrote no pictures to compare with.");
            return None;
        }
        let mut first = None;
        let mut text = format!("{} of {chosen} chosen pictures are equal, pixel by pixel.", chosen - wrong.iter().filter(|w| w.contains("pixels differ") || w.contains("sizes")).count());
        match judge::kind(folder, other, at) {
            Some(column) => {
                let all = judge::compare(&app.frames, column, other, self.frames as usize);
                text += &format!(" Every frame: {} equal, {} different, {} missing.", all.same, all.different, all.missing);
                if let Some(n) = all.first { text += &format!(" The first different one is {n}.") }
                if all.different + all.missing > 0 { wrong.push(String::new()) }
                if !judge::same_buttons(&app.frames, other) { wrong.push("The buttons were not the same in every frame.".into()) }
                first = all.first;
            }
            None => text += " The other player's frame list has another kind of number, so the frames in between were not compared.",
        }
        if !app.frames.in_order() || app.frames.len() != self.frames as usize { wrong.push(format!("The app played {} of {} frames.", app.frames.len(), self.frames)) }
        let state = if wrong.is_empty() { State::Passed } else { State::Failed };
        self.report.add(name, state, [vec![text], wrong].concat().join("\n"));
        first
    }

    /// The sound that the game gave to the app, sample by sample, against the PC's.
    fn sound(&mut self, name: &str, app: &Played, pc: &Path) {
        let (state, text) = sound(&app.sound, judge::wav(&pc.join("sound.wav")).as_deref(), self.frames as usize);
        self.report.add(name, state, text);
    }

    /// Plays the script to its end. What happened is also collected when it did not work.
    fn script(&mut self, name: &str, script: &str, at: &[u32], during: impl FnOnce(&mut Self) -> Res<()>) -> Res<Played> {
        println!("In the emulator: {name}");
        self.device.launch(&self.package, &self.activity, &self.orders(script, at))?;
        let ended = during(self).and_then(|()| self.device.wait(&self.package, |e| e.count("done") > 0));
        let played = self.collect(&name.replace(' ', "-"), at);
        if let Err(e) = &ended { self.report.add(format!("The whole script, {name}"), State::Failed, e.clone()) }
        self.crashes(name);
        let slow = played.as_ref().map(|p| judge::longer(&p.frames, 2.0)).unwrap_or_default();
        if !slow.is_empty() { self.report.note(format!("{name}: frame {} took more than two seconds. A device that is as slow as this shows PORT STOPPED there. The test build waits longer.", slow[..slow.len().min(5)].iter().map(u32::to_string).collect::<Vec<_>>().join(", "))) }
        played
    }

    /// The home button in the middle of the script, a pause, and back into the app.
    fn home(&mut self) -> Res<()> {
        let third = self.frames / 3;
        let playing = self.device.wait(&self.package, |e| e.frame() >= third)?;
        let before = self.device.process(&self.package)?;
        self.device.shell("input keyevent KEYCODE_HOME")?;
        let paused = self.device.wait(&self.package, |e| e.paused_since(&playing))?;
        let at = paused.last("pause").map_or(0, |p| p[1].parse().unwrap_or(0));
        sleep(Duration::from_secs(3));
        let still = self.device.events(&self.package)?;
        self.device.front(&self.package, &self.activity)?;
        let same = self.device.process(&self.package)? == before;
        let (state, text) = if at >= self.frames { (State::NotTested, format!("The script was over before the app left the screen. Give a longer one: --frames {}", self.frames * 3)) }
            else if still.frame() != at || still.0.len() != paused.0.len() { (State::Failed, format!("The game went on behind the home screen, from frame {at} to {}.", still.frame())) }
            else if !same { (State::Failed, "Android ended the app while the home screen was open.".into()) }
            else { (State::Passed, format!("The game stood still at frame {at} for three seconds and went on in the same process.")) };
        self.report.add("Home button and back", state, text);
        Ok(())
    }

    /// Every on-screen control, with real touches, on a game that runs freely.
    fn touch(&mut self) -> Res<()> {
        println!("In the emulator: touch buttons");
        self.clear()?;
        self.device.launch(&self.package, &self.activity, "watch\n")?;
        let events = self.device.wait(&self.package, |e| e.frame() >= 120)?;
        let size = self.device.size()?;
        let taps = device::taps(&events, size);
        if taps.is_empty() { self.report.add("Touch buttons", State::NotTested, "The app has no on-screen controls."); return Ok(()) }
        let (mut good, mut bad, mut again) = (vec![], vec![], vec![]);
        for t in &taps {
            let before = self.device.events(&self.package)?.0.len();
            let press = format!("input touchscreen swipe {:.0} {:.0} {:.0} {:.0} 250", t.from[0], t.from[1], t.to[0], t.to[1]);
            self.device.shell(&press)?;
            let fine = if t.wants == Wants::Menu {
                sleep(Duration::from_secs(1));
                let open = self.device.events(&self.package)?.frame();
                self.shot("The quick menu, opened by touch");
                sleep(Duration::from_secs(1));
                let rests = self.device.events(&self.package)?.frame() == open;
                self.device.shell(&press)?;
                rests && self.device.wait(&self.package, |e| e.frame() > open + 10).is_ok()
            } else {
                // A busy PC can lose a touch. If nothing at all came of it, it is tried once more, and the report says so.
                let mut twice = false;
                loop {
                    let end = Instant::now() + Duration::from_secs(5);
                    let (came, nothing) = loop {
                        let events = self.device.events(&self.package)?;
                        let came = device::got(&events, before, &t.wants);
                        if came.is_some() || Instant::now() > end { break (came, !events.0.iter().skip(before).any(|e| e[0] == "held")) }
                        sleep(Duration::from_millis(100));
                    };
                    if twice || !nothing { break came == Some(true) }
                    twice = true;
                    again.push(t.name.as_str());
                    self.device.shell(&press)?;
                }
            };
            if fine { good.push(t.name.clone()) } else {
                let seen = self.device.events(&self.package)?.0.iter().skip(before).filter(|e| e[0] == "held").map(|e| e[1..].join(" ")).collect::<Vec<_>>();
                bad.push(format!("{} (frame, buttons, stick: {})", t.name, seen.join("; ")));
            }
        }
        self.shot("The game with its touch buttons");
        if !again.is_empty() { self.report.note(format!("Touched twice, because nothing came of the first touch: {}.", again.join(", "))) }
        self.report.add("Touch buttons", if bad.is_empty() { State::Passed } else { State::Failed },
            format!("Arrived in the game, alone and only while touched: {}.{}", good.join(", "), if bad.is_empty() { String::new() } else { format!("\nNOT as they should: {}.", bad.join(", ")) }));
        Ok(())
    }

    fn shot(&mut self, what: &str) {
        let name = format!("screen-{}.png", self.report.screens.len() + 1);
        match self.device.screenshot(&self.folder.join(&name)) { Ok(()) => self.report.screens.push((what.into(), name)), Err(e) => self.report.note(format!("No screenshot ({what}): {e}")) }
    }
}

/// What there is to say about the app's sound. `frames`: in how many the app has asked for it.
fn sound(app: &[judge::Pair], pc: Option<&[judge::Pair]>, frames: usize) -> (State, String) {
    let Some(pc) = pc else { return (State::NotTested, "The PC version wrote no sound.wav with 16 bits and two sides.".into()) };
    let silent = |s: &[judge::Pair]| s.iter().all(|p| *p == s[0]);
    if app.is_empty() { return if silent(pc) { (State::NotTested, "Neither the app nor the PC version has any sound.".into()) } else { (State::Failed, "The game gave the app no sound. The PC version has some.".into()) } }
    let h = judge::listen(app, pc);
    // Waiting for the first frame's end, and a sample now and then. More than that can be heard.
    let each = app.len() / frames.max(1);
    let most = each + app.len() / 1000;
    let mut text = format!("{} of {} samples are the PC's, in the same order. {} came again because the next one was not there yet, and {} were left at the end.", h.same, app.len(), h.again, h.left);
    if let Some(first) = h.first { text += &format!("\n{} are different, the first one in frame {}.", h.different, first / each.max(1) + 1) }
    if h.again > most || h.left > most { text += &format!("\nMore than {most} came again or are missing: that can be heard.") }
    let state = if h.different > 0 || h.again > most || h.left > most { State::Failed } else if silent(pc) { text += " But there was only silence."; State::NotTested } else { State::Passed };
    (state, text)
}

/// The pictures of one chosen frame, next to each other.
fn shots(folder: &Path, app: &Played, at: &[u32]) -> Vec<Shot> {
    at.iter().map(|n| {
        let file = |f: &str| { let name = format!("{f}/{n:06}.png"); folder.join(&name).is_file().then_some(name) };
        let mut shot = Shot { frame: *n, app: file("script"), pc: file("pc"), original: file("original"), difference: None, count: None };
        let shown = app.pictures.iter().find(|p| p.0 == *n);
        if let (Some((_, shown)), Some(pc)) = (shown, &shot.pc)
            && let Ok(expected) = Picture::read(&folder.join(pc))
            && let Ok((count, picture)) = shown.middle(expected.width).difference(&expected)
        {
            let name = format!("script/{n:06}.difference.png");
            shot.count = Some(count);
            if count > 0 && fs::write(folder.join(&name), picture.png()).is_ok() { shot.difference = Some(name) }
        }
        shot
    }).collect()
}

/// Copies a player's files that were made before into the report's folder.
fn take(from: &Path, to: &Path) -> Res<Frames> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in fs::read_dir(from).map_err(|e| format!("{}: {e}", from.display()))?.flatten() {
        if e.path().is_file() { fs::copy(e.path(), to.join(e.file_name())).map_err(|x| format!("{}: {x}", e.path().display()))?; }
    }
    Frames::read(&to.join("frames.tsv"))
}

pub fn start(root: &Path, args: &[OsString]) -> Res<u32> { run(root, args).map(|r| r.0) }

/// For `convert`, after it has built the app: what belongs into REPORT.md, and what is wrong, if something is.
/// Something that could not be tested is said, and is not a failure of the conversion.
pub fn after_build(root: &Path, project: &Path, app: &Path) -> (String, Option<String>) { told(run(root, &cmd![project, app])) }

fn told(ended: Res<(u32, String, PathBuf)>) -> (String, Option<String>) {
    let (text, wrong) = match ended {
        Ok((code, text, page)) => (format!("```\n{text}\n```\n\nPictures and details: {}", common::plain(&page).display()), (code == 1).then(|| "The app failed its test in the Android emulator. See above.".to_owned())),
        Err(e) if e.contains("NOT TESTED") => (e, None),
        Err(e) => (format!("NOT TESTED: the test did not come to its end. {e}"), Some(format!("Test in the Android emulator: {e}"))),
    };
    (format!("## The app in an Android emulator\n\n{text}"), wrong)
}

/// The exit code, the result in words, and the page.
fn run(root: &Path, args: &[OsString]) -> Res<(u32, String, PathBuf)> {
    let mut o = options(args)?;
    let rom = find_rom(&o.project);
    let app = match &o.app { Some(a) if is_app(a) => a.clone(), Some(a) => return Err(format!("NOT TESTED: {} is not an app that is made from game_base.", a.display())), None => find_app(&o.project, rom.as_deref())? };
    let kind = rom.as_deref().and_then(console);
    let work = o.project.join("android-test");
    let begun = crate::clock::now().iso();
    let folder = work.join(format!("run-{}", begun[..19].replace(':', "").replace('T', "-")));
    fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;

    // The same buttons for everybody.
    let usual = |name: &str| Some(work.join(name)).filter(|p| p.is_file());
    let read = |p: &Option<PathBuf>| p.as_ref().map_or(Ok(String::new()), |p| any_text(p).map(|t| t.to_uppercase()));
    let first = o.input.clone().or_else(|| usual("keys.txt"));
    let after = o.after.clone().or_else(|| usual("keys-after.txt"));
    let own = if first.is_none() { route(&o.project)? } else { None };
    let keys = match &own { Some(r) => r.1.to_uppercase(), None => read(&first)? };
    let own_after = own.map(|r| r.2.to_uppercase()).filter(|t| !t.trim().is_empty());
    let (keys_after, other_after) = match (&after, own_after) { (Some(_), _) => (read(&after)?, true), (None, Some(t)) => (t, true), _ => (keys.clone(), false) };
    let (script, script_after) = (neutral(&keys, kind)?, neutral(&keys_after, kind)?);
    let (file, file_after) = (folder.join("keys.txt"), folder.join("keys-after.txt"));
    write_plain(&file, &keys)?;
    write_plain(&file_after, &keys_after)?;

    // A save from far into the game, and the buttons that load it.
    let late = o.late.clone().or_else(|| usual("late.sav"));
    let script_late = match (&late, o.keys_late.clone().or_else(|| usual("keys-late.txt"))) {
        (Some(_), Some(k)) => { let k = read(&Some(k))?; write_plain(&folder.join("keys-late.txt"), &k)?; Some(neutral(&k, kind)?) }
        (Some(_), None) => return Err("The late save needs the buttons that load it: --input-late KEYS.txt, or android-test/keys-late.txt in the project.".into()),
        (None, Some(_)) if o.keys_late.is_some() => return Err("--input-late needs a save: --late SAVE.sav".into()),
        _ => None,
    };

    // On the PC: the port, and the original.
    let port = o.project.join("port");
    let ported = rom.as_ref().filter(|_| port.join("src/bin/headless.rs").is_file()).map(|rom| Player { exe: "cargo".into(), before: cmd!["run", "--release", "--bin", "headless", "--"], folder: port.clone(), rom: rom.clone(), store: None });
    let real = rom.as_ref().and_then(|rom| emulate::emulator_for(root, rom).filter(|e| e.is_file()).map(|exe| Player { before: unsmoothed(&exe), exe, folder: folder.clone(), rom: rom.clone(), store: Some(work.join("originals")) }));
    let (pc_folder, original_folder) = (folder.join("pc"), folder.join("original"));
    println!("On the PC: the port and the original, {} frames", o.frames);
    let play = |given: &Option<PathBuf>, player: &Option<Player>, to: &Path| match (given, player) {
        (Some(folder), _) => take(folder, to).map(Some),
        (None, Some(p)) => p.play(to, &file, o.frames, &o.at, None).map(Some),
        _ => Ok(None),
    };
    let (pc, original) = std::thread::scope(|s| {
        let original = s.spawn(|| play(&o.original, &real, &original_folder));
        (play(&o.pc, &ported, &pc_folder), original.join().unwrap_or_else(|_| Err("The original's player stopped.".into())))
    });
    let (pc, original) = (pc?, original?);

    println!("Test build for {}. The first one takes many minutes", o.abi);
    let built = stage::build(&app, &work, &o.abi)?;
    let sdk = common::android_sdk()?;
    let device = Device::start(&sdk, o.avd.as_deref(), &o.screen, &folder)?;
    device.install(&built.apk)?;
    let mut report = Report::new(file_name(&app), format!("{begun}. {} build, {} frames, {}.", o.abi, o.frames, kind.map_or("unknown console", |c| c.name)));
    if !stage::lighter(&o.abi).is_empty() { report.note("The test app was built with quicker settings than the app for players. --abi arm64-v8a tests it with the same ones.") }
    if keys.trim().is_empty() { report.note("There was no button script, so the scripted part pressed nothing. Give one with --input.") }
    let mut t = Test { device, package: built.package, activity: built.activity, folder: &folder, frames: o.frames, report };

    // 1. The script, from nothing.
    t.clear()?;
    let mut played = t.script("script", &script, &o.at, |_| Ok(()))?;
    t.shot("After the script's last frame");
    let mut wrong = None;
    match &pc {
        Some(pc) => wrong = t.against("Pictures: app and PC", &played, &pc_folder, pc, &o.at),
        None => t.report.add("Pictures: app and PC", State::NotTested, "There is no PC version to compare with: neither port/src/bin/headless.rs with one ROM in rom/, nor --pc FOLDER."),
    }
    match &original {
        Some(original) => { let first = t.against("Pictures: app and original", &played, &original_folder, original, &o.at); wrong = wrong.or(first) }
        None => t.report.add("Pictures: app and original", State::NotTested, "There is no original to compare with."),
    }
    t.sound("Sound: app and PC", &played, &pc_folder);
    // Not a fault of the app: `convert` compares these two. Here it says how far the PC's sound can be trusted.
    if let (Some(pc), Some(original)) = (judge::wav(&pc_folder.join("sound.wav")), judge::wav(&original_folder.join("sound.wav"))) {
        let (count, first) = judge::unlike(&pc, &original);
        t.report.note(format!("Sound, PC and original: {count} of {} samples are different{}.", pc.len().max(original.len()), first.map_or(String::new(), |n| format!(", the first one is number {n}"))));
    }
    t.report.speed = judge::speed(&played.frames);

    // 2. The save it made, and a new start with it.
    let last = pc_folder.join(format!("{:06}.sav", o.frames));
    let save = match played.saves.as_slice() {
        [] => { t.report.add("Save", State::NotTested, "The game saved nothing during the script. Give one that saves with --input."); None }
        [(name, data)] => match (judge::save_data(data), fs::read(&last)) {
            (None, _) => { t.report.add("Save", State::Failed, format!("{name} is damaged.")); None }
            (Some(own), Ok(pc)) => {
                let same = own == pc;
                t.report.add("Save", if same { State::Passed } else { State::Failed }, format!("{name}: {} bytes, {} the PC's save after the last frame.", own.len(), if same { "equal to" } else { "NOT equal to" }));
                Some(own.to_vec())
            }
            (Some(own), Err(_)) => { t.report.add("Save", State::NotTested, format!("{name} has {} bytes. The PC version wrote no save to compare it with.", own.len())); Some(own.to_vec()) }
        },
        many => { t.report.add("Save", State::NotTested, format!("{} save files. The test compares only games with one.", many.len())); None }
    };
    match (save, &ported) {
        (Some(save), Some(p)) if o.pc.is_none() => {
            let file = folder.join("app.sav");
            fs::write(&file, save).map_err(|e| e.to_string())?;
            let with = p.play(&folder.join("pc-after"), &file_after, o.frames, &o.at, Some(&file))?;
            let without = if other_after { p.play(&folder.join("pc-without"), &file_after, o.frames, &o.at, None)? } else { pc.clone().unwrap_or_default() };
            let depends = judge::compare(&with, "picture", &without, o.frames as usize).different;
            t.device.shell(&format!("am force-stop {}", t.package))?;
            let again = t.script("restart", &script_after, &o.at, |_| Ok(()))?;
            t.against("After a restart with the save: app and PC", &again, &folder.join("pc-after"), &with, &o.at);
            t.sound("Sound after a restart: app and PC", &again, &folder.join("pc-after"));
            // The port may have the same fault on the PC and in the app. The original does not.
            match &real {
                Some(real) if o.original.is_none() => {
                    let to = folder.join("original-after");
                    let expected = real.play(&to, &file_after, o.frames, &o.at, Some(&file))?;
                    t.against("After a restart with the save: app and original", &again, &to, &expected, &o.at);
                }
                _ => t.report.add("After a restart with the save: app and original", State::NotTested, "There is no original to compare with."),
            }
            t.report.add("Loading shows in the pictures", if depends > 0 { State::Passed } else { State::NotTested },
                if depends > 0 { format!("With the save, {depends} frames look different from a start without one. So equal pictures prove that it was loaded.") }
                else { "The pictures are the same with and without this save, so they do not prove that it was loaded. Give a script that opens it with --input-after.".into() });
        }
        _ => t.report.add("Restart and load", State::NotTested, "This needs a save from the script and the port's own PC version."),
    }

    // The same with a save that was made elsewhere. The app's own save told the name of the file.
    if let (Some(late), Some(script)) = (&late, &script_late) {
        let name = "With a late save";
        match (played.saves.as_slice(), &ported) {
            ([(file, _)], Some(p)) if o.pc.is_none() => {
                let (keys, to) = (folder.join("keys-late.txt"), folder.join("pc-late"));
                let with = p.play(&to, &keys, o.frames, &o.at, Some(late))?;
                let without = p.play(&folder.join("pc-late-without"), &keys, o.frames, &o.at, None)?;
                t.device.shell(&format!("am force-stop {}", t.package))?;
                t.device.put(&t.package, &format!("files/saves/{file}"), &judge::save_file(&fs::read(late).map_err(|e| format!("{}: {e}", late.display()))?))?;
                let app = t.script("late", script, &o.at, |_| Ok(()))?;
                t.against(&format!("{name}: app and PC"), &app, &to, &with, &o.at);
                t.sound(&format!("{name}, sound: app and PC"), &app, &to);
                match &real {
                    Some(real) if o.original.is_none() => {
                        let to = folder.join("original-late");
                        let expected = real.play(&to, &keys, o.frames, &o.at, Some(late))?;
                        t.against(&format!("{name}: app and original"), &app, &to, &expected, &o.at);
                    }
                    _ => t.report.add(format!("{name}: app and original"), State::NotTested, "There is no original to compare with."),
                }
                let depends = judge::compare(&with, "picture", &without, o.frames as usize).different;
                t.report.add(format!("{name}: loading shows"), if depends > 0 { State::Passed } else { State::NotTested }, format!("{depends} frames look different from the same buttons without the save."));
                t.shot("After the script with the late save");
            }
            _ => t.report.add(name, State::NotTested, "This needs the port's own PC version, and one save that the app made itself in the first script."),
        }
    }

    // 3. Home and back in the middle. A frame that was wrong before gets its picture here.
    let mut more = o.at.clone();
    more.extend(wrong.filter(|n| !o.at.contains(n)));
    more.sort();
    t.clear()?;
    let away = t.script("home and back", &script, &more, Test::home)?;
    match &pc {
        Some(pc) => {
            t.against("Pictures after home and back: app and PC", &away, &pc_folder, pc, &o.at);
            t.sound("Sound after home and back: app and PC", &away, &pc_folder);
        }
        None => t.report.add("Pictures after home and back", if judge::compare(&away.frames, "picture", &played.frames, o.frames as usize).same == o.frames as usize { State::Passed } else { State::Failed }, "Compared with the app's own run without a pause."),
    }
    if let Some(n) = wrong.filter(|n| !o.at.contains(n)) {
        for (player, name) in [(&ported, "pc"), (&real, "original")] {
            let given = if name == "pc" { &o.pc } else { &o.original };
            if let (Some(p), None) = (player, given) && let Err(e) = p.play(&folder.join(name), &file, o.frames, &more, None) { t.report.note(format!("No picture of frame {n} from {name}: {e}")) }
        }
        if let Some(p) = away.pictures.iter().find(|p| p.0 == n) {
            let _ = fs::write(folder.join(format!("script/{n:06}.png")), p.1.png());
            played.pictures.push(p.clone());
        }
        o.at = more;
    }

    // 4. Fingers.
    if let Err(e) = t.touch() { t.report.add("Touch buttons", State::Failed, e) }
    t.crashes("touch");
    t.report.shots = shots(&folder, &played, &o.at);

    let Test { device, report, .. } = t;
    drop(device);
    let page = report.write(&folder)?;
    println!("{}\nReport: {}", report.text(), page.display());
    Ok((report.code(), report.text(), page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_get_the_apps_own_terms() {
        let by = |end: &str| CONSOLES.iter().find(|c| c.endings.contains(&end));
        assert_eq!(neutral("# x\n3 A+RIGHT # y\n\n9 -\n", by(".gba")).unwrap(), "3 A+RIGHT\n9 -\n");
        assert_eq!(neutral("1 X+TOUCH:20,30", by(".nds")).unwrap(), "1 X+TOUCH:20,222\n");
        assert_eq!(neutral("1 STICK:0,154", by(".3ds")).unwrap(), "1 STICK:0,-1\n");
        assert_eq!(neutral("1 STICK:255,0", by(".pbp")).unwrap(), "1 STICK:0.9921875,-1\n");
        for wrong in ["A", "x A", "0 A", "5 A\n3 B", "1 STICK:1,1", "1 TOUCH:7", "1 RSTICK:1,1"] { assert!(neutral(wrong, by(".gba")).is_err(), "{wrong}") }
    }

    #[test]
    fn a_pause_while_the_app_starts_is_not_the_home_button() {
        let of = device::Events::parse;
        let playing = of("started\npause\t41\nat\t140\n");
        assert!(!of("started\npause\t41\nat\t140\nat\t150\n").paused_since(&playing));
        assert!(of("started\npause\t41\nat\t140\nat\t150\npause\t157\n").paused_since(&playing));
    }

    #[test]
    fn a_console_without_an_app_is_not_a_pass() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("rom")).unwrap();
        fs::write(t.path().join("rom/x.nds"), "x").unwrap();
        let said = start(t.path(), &cmd![t.path()]).unwrap_err();
        assert!(said.contains("NOT TESTED") && said.contains("Nintendo DS"), "{said}");
        fs::rename(t.path().join("rom/x.nds"), t.path().join("rom/x.gba")).unwrap();
        assert!(start(t.path(), &cmd![t.path()]).unwrap_err().contains("rom2rust android"));
        assert!(!t.path().join("android-test").exists());
    }

    #[test]
    fn convert_tells_what_was_found() {
        let of = |code, text: &str| told(Ok((code, text.into(), "x/report.html".into())));
        assert!({ let (text, wrong) = of(0, "PASSED"); text.contains("PASSED") && text.contains("report.html") && wrong.is_none() });
        assert!({ let (text, wrong) = of(1, "FAILED\n  one"); text.contains("FAILED\n  one") && wrong.is_some() });
        assert!({ let (text, wrong) = of(2, "INCOMPLETE"); text.contains("INCOMPLETE") && wrong.is_none() });
        assert!({ let (text, wrong) = told(Err("NOT TESTED: no virtual device".into())); text.contains("NOT TESTED: no virtual device") && !text.contains("PASSED") && wrong.is_none() });
        assert!({ let (text, wrong) = told(Err("adb broke".into())); text.contains("NOT TESTED") && wrong.unwrap().contains("adb broke") });
    }

    #[test]
    fn the_projects_route_is_used() {
        let t = tempfile::tempdir().unwrap();
        let frames = |more: &[&str]| options(&[cmd![t.path()], more.iter().map(OsString::from).collect()].concat()).unwrap().frames;
        assert_eq!((frames(&[]), route(t.path())), (1800, Ok(None)));
        fs::write(t.path().join("gameplay.json"), r#"{"frames":700,"input":"3 a\n9 -","resume":"5 START"}"#).unwrap();
        assert_eq!(route(t.path()), Ok(Some((700, "3 a\n9 -".into(), "5 START".into()))));
        assert_eq!((frames(&[]), frames(&["--frames", "20"])), (700, 20));
        fs::create_dir(t.path().join("android-test")).unwrap();
        fs::write(t.path().join("android-test/keys.txt"), "# x\n30 A\n2500 -\n").unwrap();
        assert_eq!(frames(&[]), 2620);
        fs::write(t.path().join("gameplay.json"), "{").unwrap();
        assert!(route(t.path()).is_err());
    }

    #[test]
    fn wrong_sound_is_a_failure() {
        let pc: Vec<judge::Pair> = (0..6000i32).map(|i| [(i * 31 % 977) as i16, 5]).collect();
        assert_eq!(sound(&pc, Some(&pc), 10).0, State::Passed);
        let mut wrong = pc.clone();
        wrong[1300] = [-1, 5];
        let (state, text) = sound(&wrong, Some(&pc), 10);
        assert!(state == State::Failed && text.contains("frame 3"), "{text}");
        assert_eq!(sound(&[], Some(&pc), 10).0, State::Failed);
        assert_eq!(sound(&pc[..4000], Some(&pc), 10).0, State::Failed);
        assert_eq!(sound(&vec![[0, 0]; 6000], Some(&pc), 10).0, State::Failed);
        assert_eq!(sound(&vec![[0, 0]; 6000], Some(&vec![[0, 0]; 6000]), 10).0, State::NotTested);
        assert_eq!(sound(&pc, None, 10).0, State::NotTested);
    }

    #[test]
    fn options_are_checked() {
        let t = tempfile::tempdir().unwrap();
        let o = |more: &[&str]| options(&[cmd![t.path()], more.iter().map(OsString::from).collect()].concat());
        assert_eq!(o(&["--frames", "120"]).unwrap().at, [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]);
        assert_eq!(o(&["--frames", "120", "--at", "7"]).unwrap().at, [7, 120]);
        for wrong in [&["--at", "9999"][..], &["--frames", "0"], &["--abi", "mips"], &["--frames"], &["--else", "1"], &["--screen", "big"]] { assert!(o(wrong).is_err(), "{wrong:?}") }
    }
}
