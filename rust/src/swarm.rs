//! rom2rust swarm: look for crashes in the whole program. Many copies of the game play at once, each with its own random buttons.
//!
//! Cards are tested one by one, so they say nothing about a value that one card writes and another reads. This does.
//! The project's `examples/swarm.rs` plays one game: SEED FRAMES. An `examples/play.rs` with `roam SEED FRAMES` works too.
//! Games with an even seed get FAST=10 in the environment: play as the app does at ten times the speed, with sound in one frame of ten
//! (on a GBA `gba::sound::SKIP`). Emerald froze only then. A game that does not know FAST plays as always. What it must print:
//!   crash TEXT, the game hangs TEXT, or a panic     what went wrong
//!   at ADDRESS ADDRESS ...                          offsets in the program, the place of the crash first
//!   FRAME to PLACE, FRAME battle with ...           what it did, to know what came last
//!   stuck TEXT                                      it could not go on, which is not a crash
//!   null at ADDRESS                                 where a null pointer was used without harm
use std::collections::BTreeSet;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;

use crate::cmd;
use crate::common::{Res, clang, plain, resolve_new, tail};
use crate::compare::each;
use crate::leash::{self, Out, Problem, Program};
use crate::source::re;

/// The line that says what went wrong. Some words weigh more than others.
pub fn failed<'a>(lines: &[&'a str]) -> Option<&'a str> {
    let bad: [fn(&str) -> bool; 5] = [|x| x.starts_with("crash"), |x| x.contains("panicked at"), |x| x.starts_with("the game hangs"), |x| x.starts_with("the game stopped"), |x| x.starts_with("out of time")];
    bad.iter().find_map(|f| lines.iter().copied().find(|x| f(x)))
}

pub fn build(project: &Path) -> Res<(PathBuf, Vec<&'static str>)> {
    let name = ["swarm", "play"].into_iter().find(|n| project.join("examples").join(format!("{n}.rs")).is_file()).ok_or("There is no examples/swarm.rs in that project. Copy it from game_base/ in the pipeline.")?;
    let done = leash::output(&cmd!["cargo", "build", "--offline", "--profile", "play", "--example", name], project, 900)?;
    if done.code != 0 {
        return Err(format!("The project does not build:\n{}", tail(&done.text.split('\n').filter(|x| !x.contains("warning")).collect::<Vec<_>>().join("\n"), 3000)));
    }
    Ok((project.join("target").join("play").join("examples").join(format!("{name}.exe")), if name == "play" { vec!["roam"] } else { vec![] }))
}

/// file.rs:line for offsets in the program, only those in the project's own code.
pub fn names<S: AsRef<str>>(exe: &Path, places: &[S]) -> Res<Vec<String>> {
    re!(NOT_OURS, r"rustc|[\\/]\.cargo[\\/]|c_calls\.rs|c_globals\.rs|c_types\.rs|examples[\\/]");
    re!(PLACE, r"([\w-]+\.rs):(\d+)");
    if places.is_empty() {
        return Ok(vec![]);
    }
    let input = places.iter().map(|p| format!("0x{}", p.as_ref())).collect::<Vec<_>>().join("\n");
    let done = Program::new(clang()?.with_file_name("llvm-symbolizer.exe")).args([format!("--obj={}", exe.display()).as_str(), "--relative-address", "--no-demangle"]).input(input.into_bytes()).out(Out::Kept).run()
        .map_err(|e| format!("llvm-symbolizer: {e}"))?;
    // A function and its place, by turns.
    Ok(leash::lines(&done.out).split("\n\n").filter_map(|x| x.trim().split('\n').skip(1).step_by(2).find_map(|line| {
        let m = PLACE.captures(line).filter(|_| !NOT_OURS.is_match(line) && line.contains("src"))?;
        Some(format!("{}:{}", m[1].strip_prefix("port_src_").unwrap_or(&m[1]), &m[2]))
    })).collect())
}

/// Where it went wrong, the place of the crash first.
pub fn place(exe: &Path, lines: &[&str], what: &str) -> Res<Vec<String>> {
    re!(NOISE, r".*panicked at |src.|:$");
    if what.contains("panicked") {
        let next = lines.iter().position(|x| *x == what).and_then(|i| lines.get(i + 1)).copied().unwrap_or("");
        return Ok(vec![NOISE.replace_all(what, "").into(), next.into()]);
    }
    names(exe, &lines.iter().find(|x| x.starts_with("at ")).map_or(vec![], |x| x.split_whitespace().skip(1).collect::<Vec<_>>()))
}

/// What the game says, also when it takes too long: then its last line is "out of time".
pub fn play(exe: &Path, args: &[String], seconds: u64, fast: bool) -> Res<String> {
    let failed = |e: std::io::Error| format!("{}: {e}", exe.display());
    let mut said = tempfile::tempfile().map_err(failed)?; // what it had already said is kept
    let mut program = Program::new(exe).args(args).low().out(Out::Files(said.try_clone().map_err(failed)?, said.try_clone().map_err(failed)?)).at_most(Duration::from_secs(seconds));
    if fast {
        program = program.env("FAST", "10");
    }
    let late = match program.run() {
        Ok(_) => "",
        Err(Problem::TooSlow) => "\nout of time",
        Err(e) => return Err(format!("{} did not start: {e}", exe.display())),
    };
    let mut text = vec![];
    said.rewind().and_then(|()| said.read_to_end(&mut text)).map_err(failed)?;
    Ok(String::from_utf8_lossy(&text).replace('\r', "") + late)
}

struct Crash<'a> {
    seed: usize,
    what: &'a str,
    last: Option<&'a str>,
    place: Vec<String>,
}

/// The summary, and whether every game came through.
pub fn look(project: &Path, copies: usize, frames: usize, seed: usize, at_once: usize) -> Res<(String, bool)> {
    re!(DID, r"^\d+ \w");
    if at_once == 0 {
        return Err("At least one game has to play at a time.".into());
    }
    let project = resolve_new(project).unwrap_or_else(|_| plain(project));
    let (exe, first) = build(&project)?;
    let args = |s: usize| -> Vec<String> { first.iter().map(|x| x.to_string()).chain([s.to_string(), frames.to_string()]).collect() };
    let games = each(at_once, copies, |i| play(&exe, &args(seed + i), 45, (seed + i).is_multiple_of(2))).into_iter().collect::<Res<Vec<_>>>()?;
    let (mut kinds, mut nulls, mut ends): (IndexMap<String, Vec<Crash>>, BTreeSet<&str>, IndexMap<&str, usize>) = Default::default();
    for (i, text) in games.iter().enumerate() {
        let lines: Vec<&str> = text.split('\n').collect();
        nulls.extend(lines.iter().filter(|x| x.starts_with("null at")).filter_map(|x| x.split_whitespace().last()));
        let what = failed(&lines);
        *ends.entry(if what.is_some() { "crashed" } else if lines.iter().any(|x| x.contains("stuck")) { "stuck" } else { "fine" }).or_default() += 1;
        let Some(what) = what else { continue };
        let mut place = place(&exe, &lines, what)?;
        let last = lines.iter().rev().copied().find(|x| DID.is_match(x) && !x.ends_with(" frames"));
        let key = place.first().cloned().unwrap_or(what.into());
        place.truncate(7);
        kinds.entry(key).or_default().push(Crash { seed: seed + i, what, last, place });
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1.len()));
    let mut out = vec![];
    for (key, all) in &kinds {
        let c = &all[0];
        let seeds = all.iter().take(8).map(|x| x.seed.to_string()).collect::<Vec<_>>().join(", ");
        out.extend([format!("{} x {key}", all.len()), format!("   {}{}", c.what, c.last.map_or(String::new(), |x| format!(", after: {x}"))), format!("   {}", c.place.join(" < ")),
            format!("   again: {}{} {}   (seeds {seeds})", if c.seed.is_multiple_of(2) { "FAST=10 " } else { "" }, exe.display(), args(c.seed).join(" ")), String::new()]);
    }
    if !nulls.is_empty() {
        let mut all = names(&exe, &nulls.into_iter().collect::<Vec<_>>())?;
        all.truncate(20);
        out.extend([format!("Null pointers used without harm: {}", all.join(", ")), String::new()]);
    }
    ends.sort_by(|_, a, _, b| b.cmp(a));
    out.push(format!("{copies} games of {frames} frames: {}", ends.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", ")));
    Ok((out.join("\n"), !ends.contains_key("crashed")))
}
