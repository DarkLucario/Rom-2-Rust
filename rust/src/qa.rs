//! rom2rust qa: the last step. The whole program against the original and against chance, in one report, QA.md in the project.
//!
//! 1  Everything that the tables lead to is there.
//! 2  Pictures: the original in an emulator and the port, with the same buttons, picture by picture.
//!    Memory: in the same two runs, what the game has in memory: party, bag, place, ... (memory.rs says how). One wrong number is found here
//!    long before it is seen on the screen.
//! 3  Random play: `rom2rust swarm`.
//! 4  Every event of the game: `rom2rust events`, when the project's program has a list of them.
//!
//! A step that the project cannot do yet says so in the report: it does not count as passed.
//!
//! The project's `qa.json` says what belongs to this game. Everything in it is optional:
//!   rom, frames, buttons, clock   what the emulator plays, how long, with which button file, and the time of its clock
//!   bios                          the BIOS file. A PlayStation 2 game needs one
//!   lag                           so many pictures the original is behind. When it is not there, the first look at the buttons tells it
//!   always                        for the emulator: a list for its --always, for example ["03005044+14:7=3"], the game's own instant text speed
//!   settings                      for the port's program: the same as environment variables, for example {"TEXT": "3"}. With both, a longer run gets much further
//!   memory                        what to compare: {"party": "gParties", "options": "*gSaveBlock2Ptr", "money": "gSaveBlock1Ptr->money"}, by the names in the C
//!   chance, with_chance           names from `memory`: the random numbers, and plain data that is made from them. See memory.rs
//!   memory_same                   in so many steps each of them was the same at best. Written here, like `same`
//!   same                          so many pictures were the same at best. Fewer is a step back. A better result is written down here
//!   games, game_frames, rounds    how much to play
//!   known                         crashes, and events that never end, with an explanation: [{"place": "file.rs", "why": "..."}]. They are listed, and do not count. `place` is part of a line of the path or of the event
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::common::{Res, commas, plain, resolve_new, stem, write_plain, write_text};
use crate::emulate::emulator_for;
use crate::leash::{self, Out, Program};
use crate::{clock, events, json as python, memory, swarm};

/// Whether it passed, or None when it could not be done, and what to say about it.
type Result = (Option<bool>, String);
type Wants = Map<String, Value>;

/// A number in qa.json. It may be written as text.
fn whole(wants: &Wants, name: &str, usual: i64) -> Res<i64> {
    let Some(v) = wants.get(name) else { return Ok(usual) };
    v.as_i64().or_else(|| v.as_f64().map(|x| x as i64)).or_else(|| v.as_str()?.trim().parse().ok()).ok_or_else(|| format!("`{name}` in qa.json has to be a number, not {v}"))
}

fn count(wants: &Wants, name: &str, usual: i64) -> Res<usize> {
    whole(wants, name, usual)?.try_into().map_err(|_| format!("`{name}` in qa.json cannot be less than 0"))
}

fn text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

fn texts(wants: &Wants, name: &str) -> Vec<String> {
    wants.get(name).and_then(Value::as_array).into_iter().flatten().map(text).collect()
}

/// A text that is there and not empty.
fn given<'a>(wants: &'a Wants, name: &str) -> Option<&'a str> {
    wants.get(name)?.as_str().filter(|x| !x.is_empty())
}

fn read(file: &Path) -> Res<String> {
    std::fs::read(file).map(|x| leash::lines(&x)).map_err(|e| format!("{}: {e}", file.display()))
}

/// The hash of every picture. Where it stands depends on the console: there are also columns for touch and stick, and the DS has two pictures.
fn hashes(file: &Path) -> Res<Vec<String>> {
    let all = read(file)?;
    let mut rows = all.split('\n').filter(|x| !x.is_empty()).map(|x| x.split('\t').collect::<Vec<_>>());
    let names = rows.next().ok_or_else(|| format!("{} is empty", file.display()))?;
    let mut at: Vec<usize> = names.iter().enumerate().filter(|(_, x)| ["picture", "top", "bottom"].contains(x)).map(|x| x.0).collect();
    if at.is_empty() {
        at.push(2);
    }
    Ok(rows.map(|row| at.iter().map(|i| row.get(*i).copied().unwrap_or("")).collect::<Vec<_>>().join("\t")).collect())
}

/// What both runs left behind.
struct Played {
    lag: i64,
    one: Vec<String>,
    two: Vec<String>,
    memory: Option<Result>,
}

/// Whether as many pictures as ever are the same, and what to say about it. The second one is the same about the memory.
fn pictures(root: &Path, project: &Path, exe: &Path, wants: &mut Wants) -> Res<(Result, Option<Result>)> {
    let not = |why: String| Ok(((None, format!("Not done: {why}")), None));
    let Some(rom) = given(wants, "rom") else { return not("`qa.json` does not say where the original ROM is.".into()) };
    let (rom, frames): (std::path::PathBuf, _) = (project.join(rom).components().collect(), count(wants, "frames", 3600)?);
    let Some(emulator) = emulator_for(root, &rom).filter(|x| rom.is_file() && x.is_file()) else { return not(format!("there is no ROM at {}, or no emulator for it.", rom.display())) };
    if stem(exe) != "play" {
        return not("this project has no `examples/play.rs` that writes its pictures.".into());
    }
    let t = tempfile::Builder::new().prefix("rom2rust-qa-").tempdir().map_err(|e| e.to_string())?;
    let played = match play(root, project, exe, wants, [&rom, &emulator, t.path()], frames)? {
        Ok(x) => x,
        Err(e) => return Ok(((Some(false), format!("One of the two did not play: {e}")), None)),
    };
    let Played { lag, one, two, memory } = played;
    let n = two.len().min((one.len() as i64 - lag).max(0) as usize);
    let other: Vec<usize> = (0..n).filter(|i| two[*i] != one[(*i as i64 + lag) as usize]).map(|i| i + 1).collect();
    let mut runs: Vec<(usize, usize)> = vec![];
    for i in &other {
        match runs.last_mut() {
            Some(last) if last.1 + 1 == *i => last.1 = *i,
            _ => runs.push((*i, *i)),
        }
    }
    let (same, best) = (n - other.len(), count(wants, "same", 0)?);
    let mut said = format!("{} of {} pictures are the same", commas(same), commas(n));
    if !runs.is_empty() {
        said += &format!(". Different: {}{}", runs.iter().take(12).map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(", "), if runs.len() > 12 { " and more" } else { "" });
    }
    if n < frames {
        return Ok(((Some(false), format!("{said}. Only {} of {} were played.", commas(n), commas(frames))), memory));
    }
    if same < best {
        return Ok(((Some(false), format!("{said}. It was {} before: something got worse.", commas(best))), memory));
    }
    if same > best {
        wants.insert("same".into(), same.into());
    }
    if best == 0 && !other.is_empty() {
        said += ". This is the first time: look at the different ones, then run this again.";
    }
    Ok(((Some(other.is_empty() || best > 0), said), memory))
}

/// The original in the emulator, and then the port. The inner error: one of them left no pictures.
fn play(root: &Path, project: &Path, exe: &Path, wants: &mut Wants, [rom, emulator, t]: [&Path; 3], frames: usize) -> Res<std::result::Result<Played, String>> {
    let (time, buttons) = (wants.get("clock").map_or("1766650000".into(), text), given(wants, "buttons").map(|x| project.join(x)));
    let follows = wants.get("memory").and_then(Value::as_object).filter(|x| !x.is_empty()).cloned();
    let (mut follow, mut lost, mut told) = (vec![], vec![], String::new());
    if let Some(all) = &follows {
        let sizes = memory::port_sizes(exe)?;
        let (found, from) = memory::places(root, rom, all)?;
        told = from;
        (follow, lost) = memory::arguments(all, &found, &sizes);
    }
    // The first LAG frames are the original's own, and the buttons come that much later too.
    let original = |out: &str, count: usize, lag: i64| -> Res<String> {
        let mut cmd = vec![emulator.into(), rom.into(), "--frames".into(), (count as i64 + lag).to_string().into(), "--clock".into(), time.clone().into(), "--out".into(), t.join(out).into_os_string()];
        if let Some(bios) = given(wants, "bios") {
            cmd.extend(["--bios".into(), project.join(bios).into()]);
        }
        if let Some(buttons) = &buttons {
            let mut keys = String::new();
            for line in read(buttons)?.lines().filter(|x| !x.trim().is_empty() && !x.starts_with('#')) {
                let line = line.trim_start();
                let (at, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                let at: i64 = at.parse().map_err(|_| format!("{} has a line without a frame: {line}", buttons.display()))?;
                keys += &format!("{} {}\n", at + lag, if rest.trim_start().is_empty() { "-" } else { rest.trim_start() });
            }
            write_text(&t.join("buttons.txt"), &keys)?;
            cmd.extend(["--input".into(), t.join("buttons.txt").into()]);
        }
        cmd.extend(texts(wants, "always").into_iter().flat_map(|a| ["--always".into(), a.into()]));
        cmd.extend(follow.iter().map(|x| x.into()));
        leash::output(&cmd, project, 600)?;
        read(&t.join(out).join("frames.tsv"))
    };
    let lag = match wants.get("lag").filter(|x| !x.is_null()) {
        Some(_) => whole(wants, "lag", 0)?,
        None => match original("first", 600, 0) {
            Ok(x) => memory::steps(&x).first().map_or(0, |x| x - 1),
            Err(e) => return Ok(Err(e)),
        },
    };
    let asked: Vec<i64> = match original("original", frames, lag) {
        Ok(x) => memory::steps(&x).into_iter().filter(|x| *x > lag).collect(),
        Err(e) => return Ok(Err(e)),
    };
    let one = hashes(&t.join("original").join("frames.tsv"))?;
    let list = |x: Vec<i64>| x.iter().map(i64::to_string).collect::<Vec<_>>().join(" ");
    let mut port = Program::new(exe).args([t.join("port").as_os_str(), frames.to_string().as_ref(), time.as_ref()]).folder(project).out(Out::Together).at_most(Duration::from_secs(600));
    if let Some(buttons) = &buttons {
        port = port.args([buttons]);
    }
    for (name, value) in wants.get("settings").and_then(Value::as_object).into_iter().flatten() {
        port = port.env(name, text(value));
    }
    if !asked.is_empty() {
        write_text(&t.join("steps.txt"), &list(asked.iter().map(|x| x - lag).collect()))?;
        port = port.env("STEPS", t.join("steps.txt"));
    }
    let done: Vec<i64> = asked.iter().map(|x| x - 1).filter(|x| *x > lag).collect();
    if !follow.is_empty() {
        port = port.env("FOLLOW", "1");
        let chance = texts(wants, "chance");
        if !done.is_empty() && !chance.is_empty() {
            write_text(&t.join("same.txt"), &[lag.to_string(), t.join("original").join("memory.tsv").display().to_string(), chance.join(" "), texts(wants, "with_chance").join(" "), list(done.clone())].join("\n"))?;
            port = port.env("SAME", t.join("same.txt"));
        }
    }
    if let Err(e) = port.run() {
        return Ok(Err(format!("{}: {e:?}", exe.display())));
    }
    let two = match hashes(&t.join("port").join("frames.tsv")) {
        Ok(x) => x,
        Err(e) => return Ok(Err(e)),
    };
    let mut about = None;
    if follows.is_some() {
        let [a, b] = ["original", "port"].map(|x| t.join(x).join("memory.tsv"));
        about = Some(if !follow.is_empty() && a.is_file() && b.is_file() {
            let empty = Map::new();
            let every = if done.is_empty() { (lag + 1..=frames as i64 + lag).collect() } else { done };
            let (fine, said, best) = memory::compare(&memory::history(&read(&a)?)?, &memory::history(&read(&b)?)?, &every, lag, wants.get("memory_same").and_then(Value::as_object).unwrap_or(&empty));
            wants.insert("memory_same".into(), best.into());
            let chance = read(&t.join("port").join("same.tsv")).map_or(0, |x| x.lines().count());
            let mut lines = vec![format!("The places are known from {told}. In {} steps the port got the original's random numbers.", commas(chance)), String::new(), said];
            lines.extend(lost.iter().map(|x| format!("- {x}")));
            (Some(fine && lost.is_empty()), lines.join("\n"))
        } else {
            (None, format!("Not done: {}", [lost.join("; "), told, "the port's program does not write memory.tsv.".into()].into_iter().find(|x| !x.is_empty()).unwrap()))
        });
    }
    Ok(Ok(Played { lag, one, two, memory: about }))
}

/// The steps so far.
#[derive(Default)]
struct Report {
    lines: Vec<String>,
    /// Those that did not pass.
    left: Vec<String>,
}

impl Report {
    fn step(&mut self, name: &str, (ok, text): Result) {
        let how = match ok { Some(true) => "passed", Some(false) => "NOT passed", None => "not done" };
        if ok != Some(true) {
            self.left.push(name.into());
        }
        self.lines.extend([format!("## {name}: {how}"), String::new(), text.trim().into(), String::new()]);
        println!("{name}: {how}");
    }
}

pub fn look(root: &Path, project: &Path) -> Res<(String, bool)> {
    let project = resolve_new(project).unwrap_or_else(|_| plain(project));
    let settings = project.join("qa.json");
    let mut wants: Wants = if settings.is_file() { serde_json::from_str(&read(&settings)?).map_err(|e| format!("{}: {e}", settings.display()))? } else { Map::new() };
    if let Some(all) = wants.get("memory").and_then(Value::as_object) {
        memory::prepare(&project, all)?; // before the program is built: it is a part of it
    }
    let was = python::dumps(&Value::Object(wants.clone()));
    let exe = swarm::build(&project)?.0;
    let known: Vec<(String, String)> = wants.get("known").and_then(Value::as_array).into_iter().flatten().map(|k| Some((k["place"].as_str()?.to_owned(), k["why"].as_str()?.to_owned())))
        .collect::<Option<_>>().ok_or("Each entry of `known` in qa.json needs `place` and `why`")?;
    let why = |texts: &[&str]| known.iter().find(|k| texts.iter().any(|x| x.contains(&k.0))).map(|k| k.1.as_str());
    let mut report = Report::default();

    let listed = events::list(&exe)?;
    let has_list = listed.split('\n').any(|x| x.starts_with(|c: char| c.is_ascii_digit()));
    let lost: Vec<&str> = listed.split('\n').filter_map(|x| x.strip_prefix("missing ")).filter(|x| why(&[x]).is_none()).collect();
    report.step("Nothing is missing", (has_list.then_some(lost.is_empty()), if !lost.is_empty() { format!("The tables lead to these, and they are not in the port: {}", lost.join(", ")) }
        else if has_list { "Everything that the tables lead to is there.".into() } else { "The project's program has no `events list` yet, which also says what is missing.".into() }));
    let (seen, about) = pictures(root, &project, &exe, &mut wants)?;
    report.step("Pictures", seen);
    if let Some(about) = about {
        report.step("Memory", about);
    }

    let text = swarm::look(&project, count(&wants, "games", 24)?, count(&wants, "game_frames", 30000)?, 1, 10)?.0;
    let blocks: Vec<&str> = text.split("\n\n").filter(|b| b.split('\n').next().unwrap().contains(" x ")).collect();
    let mut new: Vec<String> = blocks.iter().filter(|b| why(&[b]).is_none()).map(|x| x.to_string()).collect();
    let bad = new.len();
    new.push(text.rsplit('\n').next().unwrap().into());
    if blocks.len() > bad {
        new.push(format!("{} known kinds of crash.", blocks.len() - bad));
    }
    report.step("Random play", (Some(bad == 0), new.join("\n\n")));

    if has_list {
        let (text, facts) = events::look(&project, count(&wants, "rounds", 4)?, 1, events::AT_ONCE)?;
        report.step("Every event", every_event(&text, &facts, &why));
    } else {
        report.step("Every event", (None, "The project's program has no list of events. `rust/src/events.rs` in the pipeline says what it must print.".into()));
    }

    if python::dumps(&Value::Object(wants.clone())) != was {
        write_plain(&settings, &(python::indented(&Value::Object(wants), 1, true) + "\n"))?;
    }
    let fine = report.left.is_empty();
    let told = format!("Written by `rom2rust qa`. {}", if fine { "Everything passed.".into() } else { format!("Not finished: {}.", report.left.join(", ")) });
    let file = project.join("QA.md");
    write_plain(&file, &[format!("# Test of the whole program, {}\n\n{told}\n", clock::now().minute()), report.lines.join("\n")].join("\n"))?;
    Ok((format!("{told}\nThe report: {}", file.display()), fine))
}

fn every_event<'a>(text: &str, facts: &Value, why: &dyn Fn(&[&str]) -> Option<&'a str>) -> Result {
    let part = |c: &Value, x: &str| c[x].as_str().unwrap_or_default().to_owned();
    let path = |c: &Value| c["path"].as_array().into_iter().flatten().filter_map(|x| Some(x.as_str()?.to_owned())).collect::<Vec<_>>();
    let (mut new, mut old): (BTreeMap<(bool, String), Vec<&Value>>, IndexMap<&str, usize>) = Default::default();
    for c in facts["crashes"].as_array().into_iter().flatten() { // each one by itself: a known place can hide another event that crashes there too
        let mut all = vec![part(c, "place"), part(c, "event")];
        all.extend(path(c));
        match why(&all.iter().map(|x| x.as_str()).collect::<Vec<_>>()) {
            Some(because) => *old.entry(because).or_default() += 1,
            None => new.entry((c["odd"] == true, part(c, "place"))).or_default().push(c),
        }
    }
    let bad = new.keys().any(|k| !k.0);
    let never = facts["never ended"].as_object().unwrap();
    let waits: Vec<_> = never.iter().filter(|x| why(&[x.0]).is_none()).collect(); // not a crash, but a player would sit there too
    let mut lines = vec![text.rsplit('\n').next().unwrap().to_owned(), String::new()];
    for ((odd, place), v) in &new {
        let c = v[0];
        lines.push(format!("- {} x `{place}`: {}, in event {}{}\n  - path: {}\n  - again: `play {}`", v.len(), part(c, "what"), part(c, "event"), if *odd { " (only with answers that the game may never give)" } else { "" },
            path(c).iter().take(7).cloned().collect::<Vec<_>>().join(" < "), part(c, "again")));
    }
    if !old.is_empty() {
        lines.extend([String::new(), "With an explanation:".into()]);
        lines.extend(old.iter().map(|(because, n)| format!("- {n} x {because}")));
    }
    lines.push(String::new());
    if !waits.is_empty() {
        lines.push("These never ended. Does the game wait for something that never comes, or for an answer that random buttons do not give?".into());
        lines.extend(waits.iter().map(|(n, how)| format!("- {n}: {}", how.as_str().unwrap_or_default())));
        lines.push(String::new());
    }
    lines.push(format!("{} more never ended and have an explanation. {} pieces of scripts never ran. Both lists are in `target/events.json`.", never.len() - waits.len(), commas(facts["never ran"].as_array().map_or(0, Vec::len))));
    (Some(!bad && waits.is_empty()), lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pictures_of_every_console_are_found() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("frames.tsv");
        for columns in ["keys picture", "keys touch top bottom", "keys stick picture", "keys touch stick picture", "keys stick rstick picture"] {
            let names: Vec<&str> = columns.split(' ').collect();
            let play = |keys: &str, last: &str| {
                let row = |n: usize, last: &str| format!("{n}\t{keys}{}\t{last}\n", "\t0".repeat(names.len() - 2));
                std::fs::write(&file, format!("frame\t{}\n{}{}", names.join("\t"), row(1, "0"), row(2, last))).unwrap();
                hashes(&file).unwrap()
            };
            let one = play("0", "0");
            assert_eq!((one.len(), play("9", "0") == one), (2, true), "{columns}: buttons are no picture");
            let other = play("0", "f");
            assert!(other[0] == one[0] && other[1] != one[1], "{columns}");
        }
    }
}
