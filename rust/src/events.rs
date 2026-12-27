//! rom2rust events: start every event of the game once, or several times with another story each time, and look for crashes. Many games share the work.
//!
//! Random play (`rom2rust swarm`) only meets the events that chance leads to. Here the project's own program has a list of all of them. What it must do, either
//! `examples/swarm.rs` or `examples/play.rs`:
//!   events list                    one line for each: NUMBER NAME. Then `piece NAME` for each part of a script that could run,
//!                                  and `missing NAME` for what the tables lead to and the port does not have
//!   events SEED ROUND FROM TO [FRAMES]   play those events one after the other, each from the same beginning. Round 0 leaves the story as it is.
//!                                  In later rounds what scripts ask about is chosen by chance; every third round (3, 6, ...) may do what no player could.
//!                                  It gives up an event after FRAMES frames (9,000 or so, long enough for most)
//! Let both play with the game's fastest texts and without its battle animations, if it has such settings: most of the time is waiting.
//! It prints `event NUMBER NAME` before each, `ran NAME ...`, `stuck NUMBER` before it gives up, `end` at the end, and crashes as in `swarm.rs`.
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::common::{Res, commas, plain, resolve_new, write_text};
use crate::compare::each;
use crate::source::re;
use crate::{json as python, swarm};

/// Games at once, and events for each.
pub const AT_ONCE: usize = 14;
const SIZE: usize = 25;
const LONG: usize = 60000;

fn run(exe: &Path, args: &[usize]) -> Res<String> {
    let args: Vec<String> = std::iter::once("events".into()).chain(args.iter().map(usize::to_string)).collect();
    swarm::play(exe, &args, 60, false)
}

/// All events, the pieces of their scripts, and what is missing, as the program prints them.
pub fn list(exe: &Path) -> Res<String> {
    swarm::play(exe, &["events".into(), "list".into()], 60, false)
}

/// The number of an event, what happened, and where.
type Crash = (usize, String, Vec<String>);

#[derive(Default)]
struct Share {
    played: usize,
    stuck: Vec<(usize, String)>,
    crashes: Vec<Crash>,
    ran: BTreeSet<String>,
    nulls: BTreeSet<String>,
}

/// The program names the event it gives up, and may say why.
fn stuck(line: &str) -> Option<(usize, &str)> {
    re!(STUCK, r"^stuck (\d+) ?(.*)");
    STUCK.captures(line).map(|m| (m[1].parse().unwrap_or(0), m.get(2).unwrap().as_str()))
}

fn ran<'a>(lines: &'a [&str]) -> impl Iterator<Item = String> + 'a {
    lines.iter().filter(|x| x.starts_with("ran ")).flat_map(|x| x.split_whitespace().skip(1)).map(str::to_owned)
}

fn wrong<'a>(lines: &[&'a str]) -> &'a str {
    swarm::failed(lines).unwrap_or("it ended without a word")
}

/// Play these events. After a crash, or an event that does not end, a new game goes on with the next one.
fn share(exe: &Path, seed: usize, round: usize, mut first: usize, last: usize) -> Res<Share> {
    re!(EVENT, r"^event (\d+)");
    let mut out = Share::default();
    while first < last {
        let text = run(exe, &[seed, round, first, last])?;
        let lines: Vec<&str> = text.split('\n').collect();
        let begun: Vec<usize> = lines.iter().filter_map(|x| EVENT.captures(x)?[1].parse().ok()).collect();
        out.ran.extend(ran(&lines));
        out.nulls.extend(lines.iter().filter(|x| x.starts_with("null at")).filter_map(|x| x.split_whitespace().last()).map(str::to_owned));
        out.stuck.extend(lines.iter().filter_map(|x| stuck(x)).map(|(n, how)| (n, how.to_owned())));
        out.played += begun.len();
        if !lines.contains(&"end") {
            let what = wrong(&lines);
            out.crashes.push((begun.last().copied().unwrap_or(first), what.into(), swarm::place(exe, &lines, what)?));
        }
        first = begun.last().copied().unwrap_or(first) + 1;
    }
    Ok(out)
}

/// One crash. In this order the simplest comes first.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Found {
    /// Only with answers that the game may never give.
    odd: bool,
    not_again: bool,
    round: usize,
    event: usize,
    what: String,
    place: Vec<String>,
}

/// The summary, and the numbers behind it.
pub fn look(project: &Path, rounds: usize, seed: usize, at_once: usize) -> Res<(String, Value)> {
    re!(NAMED, r"^(\d+) (.+)");
    if at_once == 0 {
        return Err("At least one game has to play at a time.".into());
    }
    let (project, began) = (resolve_new(project).unwrap_or_else(|_| plain(project)), Instant::now());
    let exe = swarm::build(&project)?.0;
    let listed = list(&exe)?;
    let names: IndexMap<usize, &str> = listed.split('\n').filter_map(|x| NAMED.captures(x)).map(|m| (m[1].parse().unwrap_or(0), m.get(2).unwrap().as_str())).collect();
    let pieces: BTreeSet<&str> = listed.split('\n').filter_map(|x| x.strip_prefix("piece ")).collect();
    if names.is_empty() {
        return Err("The project's program has no list of events yet. rust/src/events.rs in the pipeline says what it must print. Without a list, rom2rust swarm still plays at random.".into());
    }
    let name = |n: usize| names.get(&n).copied().ok_or(n.to_string());
    let (mut had, mut nulls, mut never, mut crashes, mut score, mut played): (BTreeSet<String>, BTreeSet<String>, IndexMap<usize, Vec<String>>, Vec<(usize, Crash)>, Vec<usize>, usize) = Default::default();
    for r in 0..rounds {
        for x in each(at_once, names.len().div_ceil(SIZE), |i| share(&exe, seed, r, i * SIZE, (i * SIZE + SIZE).min(names.len()))) {
            let x = x?;
            had.extend(x.ran.into_iter().filter(|p| pieces.contains(p.as_str())));
            nulls.extend(x.nulls);
            played += x.played;
            x.stuck.into_iter().for_each(|(n, how)| never.entry(n).or_default().push(how));
            crashes.extend(x.crashes.into_iter().map(|c| (r, c)));
        }
        score.push(had.len());
        println!("Round {r}: {} of {} pieces of scripts have run, {} crashes so far ({:.0} s)", commas(had.len()), commas(pieces.len()), crashes.len(), began.elapsed().as_secs_f64());
    }
    // An event that never ended may only be a long battle: once more, with much more time.
    let slow: Vec<usize> = never.iter().filter(|x| x.1.len() == rounds).map(|x| *x.0).collect();
    let mut always = vec![];
    for (n, text) in slow.iter().zip(each(at_once, slow.len(), |i| run(&exe, &[seed, 0, slow[i], slow[i] + 1, LONG]))) {
        let text = text?;
        let lines: Vec<&str> = text.split('\n').collect();
        had.extend(ran(&lines).filter(|p| pieces.contains(p.as_str())));
        if let Some((_, how)) = lines.iter().find_map(|x| stuck(x)) {
            never[n][0] = how.into();
            always.push(*n);
        } else if !lines.contains(&"end") {
            let what = wrong(&lines);
            crashes.push((0, (*n, what.into(), swarm::place(&exe, &lines, what)?)));
        }
    }
    // Does it happen again when nothing was played before it?
    let alone = each(at_once, crashes.len(), |i| {
        let (r, (n, ..)) = &crashes[i];
        let args: Vec<usize> = [seed, *r, *n, n + 1].into_iter().chain(slow.contains(n).then_some(LONG)).collect();
        run(&exe, &args).map(|text| swarm::failed(&text.split('\n').collect::<Vec<_>>()).is_some())
    });
    let mut kinds: IndexMap<String, Vec<Found>> = IndexMap::new();
    for ((round, (event, what, place)), again) in crashes.into_iter().zip(alone) {
        kinds.entry(place.first().unwrap_or(&what).clone()).or_default().push(Found { odd: round % 3 == 0 && round > 0, not_again: !again?, round, event, what, place });
    }
    kinds.values_mut().for_each(|x| x.sort());
    let mut order: Vec<_> = kinds.iter().collect();
    order.sort_by_key(|(_, all)| (all[0].odd, std::cmp::Reverse(all.len())));
    let mut out = vec![];
    for (key, all) in order {
        let x = &all[0];
        out.extend([format!("{} x {key}{}", all.len(), if x.odd { "   (only with answers that the game may never give)" } else { "" }), format!("   {}, in event {} {}", x.what, x.event, name(x.event)?),
            format!("   {}", x.place.iter().take(7).map(|x| x.as_str()).collect::<Vec<_>>().join(" < ")),
            format!("   again: {} events {seed} {} {} {}{}", exe.display(), x.round, x.event, x.event + 1, if x.not_again { "   (not by itself: something before it matters)" } else { "" }), String::new()]);
    }
    if !always.is_empty() {
        out.extend([format!("{} events never ended, for example: {}", always.len(), always.iter().take(12).map(|n| name(*n)).collect::<Res<Vec<_>>>()?.join(", ")), String::new()]);
    }
    if !nulls.is_empty() {
        let mut all = swarm::names(&exe, &nulls.into_iter().collect::<Vec<_>>())?;
        all.truncate(20);
        out.extend([format!("Null pointers used without harm: {}", all.join(", ")), String::new()]);
    }
    out.push(format!("{} events, {rounds} rounds, {} plays in {:.0} s: {} kinds of crash. {} of {} pieces of scripts ran ({:.1}%).", commas(names.len()), commas(played), began.elapsed().as_secs_f64(), kinds.len(),
        commas(had.len()), commas(pieces.len()), had.len() as f64 / pieces.len().max(1) as f64 * 100.0));
    let mut all = vec![];
    for (k, v) in &kinds {
        for x in v {
            all.push(json!({"place": k, "event": name(x.event)?, "round": x.round, "what": x.what, "path": x.place, "odd": x.odd, "again": format!("events {seed} {} {} {}", x.round, x.event, x.event + 1)}));
        }
    }
    let ended = always.iter().map(|n| Ok((format!("{n} {}", name(*n)?), never[n][0].clone().into()))).collect::<Res<Map<String, Value>>>()?;
    let facts = json!({"events": names.len(), "rounds": rounds, "played": played, "pieces": pieces.len(), "ran": had.len(), "after each round": score, "kinds of crash": kinds.len(), "never ended": ended,
        "never ran": pieces.iter().filter(|x| !had.contains(**x)).collect::<Vec<_>>(), "crashes": all});
    let target = project.join("target");
    std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
    write_text(&target.join("events.json"), &python::indented(&facts, 1, true))?;
    Ok((out.join("\n"), facts))
}
