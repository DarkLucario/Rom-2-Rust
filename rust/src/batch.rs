//! Several cards at once, for a run without a model.
//!
//! Most of a card's time is compiling, and the whole project is compiled for each one. Here the comparisons of several cards are written at the
//! same time, each in a process of its own. Then all their ports are compiled in one build and compared in one go. A card that is not
//! completely right is taken out and handled on its own, exactly as in a run with one card at a time, so nothing is easier to pass here.
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};

use crate::cards::{BESIDE, DATA, Now, card, cards, file, from_c, id, list, pick, read_json, strs, test_name, text, threads, write_whole};
use crate::common::{Res, any_text, clang, file_name, head, stem, tail, which, write_plain};
use crate::compare::{ASK, KIT, each};
use crate::finish::{Proof, Results, android, compare_all, deep, fresh_constants, kit_job, messages, restore};
use crate::leash::{Out, Program, own_exe};
use crate::runner::Card;
use crate::source::re;
use crate::{cards as work, cmd, json as python, kit, leash, rom_calls, slim, stubs};

/// Comparisons at the same time; GB of memory that stay free for the rest of the PC; GB for each comparison.
const MOST: usize = 10;
pub const ROOM: f64 = 2.5;
const EACH: f64 = 1.2;
/// GB for a build that goes on at the same time, until one has been measured.
const BUILD: f64 = 4.0;
/// Cards of one file that one process does, one after the other.
const SAME: usize = 4;
/// Cards in one build. Memory limits how many comparisons are written at the same time, not this: the project itself takes nearly all the time of a build, a card adds about a second.
pub const ROUND: usize = 48;
/// Seconds for one build. A PC that does other work too can be many times slower, and that is no reason to end a run.
pub const SLOWEST: u64 = 7200;
/// The program with the comparisons of all cards of a round.
const TOGETHER: &str = "rom2rust_together";

/// Seconds in the last round for the log, and how often each step ran: every mistake that the compiler finds costs one more build.
pub static TOOK: Mutex<Vec<(&str, f64, usize)>> = Mutex::new(vec![]);

/// What goes on next to the run does not hold anything up, so it does not count.
fn timed<R>(what: &'static str, step: impl FnOnce() -> R) -> R {
    let began = Instant::now();
    let done = step();
    if !BESIDE.get() {
        let mut took = TOOK.lock().unwrap_or_else(|e| e.into_inner());
        let i = took.iter().position(|x| x.0 == what).unwrap_or_else(|| { took.push((what, 0.0, 0)); took.len() - 1 });
        took[i] = (what, took[i].1 + began.elapsed().as_secs_f64(), took[i].2 + 1);
    }
    done
}

/// GB that programs can still get.
pub fn free_memory() -> f64 { memory().0 }
/// GB that Windows can still promise to programs, with its page file. At zero, programs fail although memory is free.
pub fn free_promise() -> f64 { memory().1 }
fn memory() -> (f64, f64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut s = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut s) };
    let gb = |n: u64| n as f64 / (1u64 << 30) as f64;
    (gb(s.ullAvailPhys), gb(s.ullAvailPageFile))
}

/// GB that this project's build and its check for Android need together. Without that much, both they and the comparisons come to a crawl.
pub fn build_room(project: &Path, used: f64) -> f64 {
    let kept = project.join("target").join("rom2rust-memory-of-a-build.txt");
    let known = std::fs::read_to_string(&kept).ok().and_then(|x| x.trim().parse().ok()).unwrap_or(0.0);
    if used > known {
        let _ = std::fs::create_dir(project.join("target"));
        let _ = std::fs::write(&kept, format!("{used:.1}"));
    }
    if used.max(known) > 0.0 { 1.6 * used.max(known) } else { BUILD } // the check for Android reads the same files, but makes no program of them
}

/// How many comparisons can be written at the same time now. Memory decides: a model or another build may be using most of it.
pub fn workers(most: usize, room: f64) -> usize {
    fitting(most, free_memory() - room)
}

fn fitting(most: usize, free: f64) -> usize {
    let fit = (free / EACH).max(0.0) as usize;
    (if most > 0 { most } else { MOST }).min(threads() / 3).min(fit).max(1)
}

/// What each helper process does: cards of one file. Every answer is a file of its own: a card that brings the process down does not take the finished ones with it.
pub fn kits_here(args: &[OsString]) -> Res<()> {
    lower_priority(); // the build and the comparing of the batch before this one go first: everything waits for those
    let [jobs, out] = args else { return Err("--kits JOBS OUT".into()) };
    for (i, job) in read_json(Path::new(jobs))?.as_array().into_iter().flatten().enumerate() {
        let made = deep(|| kit::make_kit(job));
        write_whole(Path::new(&format!("{}{i}", out.to_string_lossy())), &python::dumps(&made))?;
    }
    Ok(())
}

/// Everything it starts gets this too: the PC stays usable.
pub fn lower_priority() {
    use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass};
    unsafe { SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS) };
}

/// Cards of the same file go to the same process, but never so many that the others have to wait for it.
fn together<'a>(todo: &[&'a Value], places: usize) -> Vec<Vec<&'a Value>> {
    let most = todo.len().div_ceil(places.max(1)).clamp(1, SAME);
    let mut files: IndexMap<&str, Vec<&Value>> = IndexMap::new();
    todo.iter().for_each(|c| files.entry(file(c)).or_default().push(c));
    let mut parts: Vec<Vec<&Value>> = files.values().flat_map(|x| x.chunks(most).map(<[_]>::to_vec)).collect();
    parts.sort_by_key(|x| std::cmp::Reverse(x.len()));
    parts
}

/// The next cards: the rest of the smallest category, and room that is left goes to the category after it. One that needs another of them may come along: the comparison puts a stand-in for every function of another card.
pub fn choose(data: &Value, status: &Value, group: &str, count: usize) -> Vec<String> {
    let (mut chosen, mut status) = (vec![], status.clone());
    while chosen.len() < count && let Some(c) = pick(data, &status, group) {
        if c["kind"] == "data" || !from_c(data, c) {
            break;
        }
        chosen.push(id(c).to_owned());
        status[id(c)] = json!({"state": "done", "proven": true});
    }
    chosen
}

type Kits = IndexMap<String, Value>;

/// Writes the comparisons at the same time. A card that is missing in the answer gets its turn alone.
pub fn kits(dest: &Path, data: &mut Value, chosen: &[String], project: &Path, most: usize, over: &Arc<AtomicBool>) -> Res<Kits> {
    timed("comparisons", || {
        let todo: Vec<Value> = cards(data).iter().filter(|c| chosen.iter().any(|x| x == id(c)) && !work::written(dest, &data["generated"][id(c)], c)).cloned().collect();
        let (rom, todo): (Vec<Value>, Vec<Value>) = todo.into_iter().partition(|c| rom_calls::from_rom(data, c));
        let mut made = Kits::new();
        if !rom.is_empty() {
            made = rom_calls::several(dest, data, &rom, project, &|| over.load(Ordering::Relaxed))?;
        }
        if todo.len() < 2 && most < 2 || todo.is_empty() {
            return Ok(made);
        }
        let (clang, share) = (clang()?, (threads() * 3 / 4 / most.min(todo.len())).max(3).to_string()); // a quarter of the processor stays free
        let tmp = tempfile::Builder::new().prefix("rom2rust-batch-").tempdir().map_err(|e| e.to_string())?;
        let (parts, done, beside, data) = (together(&todo.iter().collect::<Vec<_>>(), most), AtomicUsize::new(0), BESIDE.get(), &*data);
        let got = each(most, parts.len(), |i| -> Res<Kits> {
            BESIDE.set(beside);
            let part = &parts[i];
            if over.load(Ordering::Relaxed) {
                return Ok(Kits::new());
            }
            let (job, out) = (tmp.path().join(format!("{}.job", id(part[0]))), tmp.path().join(format!("{}.made", id(part[0]))));
            let jobs = part.iter().map(|c| kit_job(dest, data, c, project, &clang)).collect::<Res<Vec<_>>>()?;
            write_plain(&job, &python::dumps(&jobs.into()))?;
            let halted = over.clone();
            let _ = Program::new(own_exe()).args(cmd!["--kits", &job, &out]).env("ROM2RUST_PROBES", &share).out(Out::Nothing).at_most(Duration::from_secs(900 * part.len() as u64))
                .while_wanted(move || !halted.load(Ordering::Relaxed)).run();
            let own: Kits = part.iter().enumerate().filter_map(|(i, c)| Some((id(c).to_owned(), read_json(Path::new(&format!("{}{i}", out.display()))).ok()?))).collect();
            Now::at("Writing the comparisons", done.fetch_add(own.len(), Ordering::Relaxed) as f64 / todo.len() as f64);
            Ok(own)
        });
        for x in got {
            made.extend(x?);
        }
        Ok(made)
    })
}

/// The comparisons of the next round, written while this round is compiled and compared. Nothing in the project changes here: each is
/// used only when its card's turn comes, and only if that card is still the same. When nobody wants them any more, the work stops.
pub struct Ahead {
    pub chosen: Vec<String>,
    lines: HashMap<String, Value>,
    halted: Arc<AtomicBool>,
    thread: Option<JoinHandle<Kits>>,
}

impl Ahead {
    pub fn new(dest: &Path, mut data: Value, chosen: Vec<String>, project: &Path, most: usize) -> Ahead {
        let (lines, halted) = (cards(&data).iter().map(|c| (id(c).to_owned(), c["lines"].clone())).collect(), Arc::new(AtomicBool::new(false)));
        let (dest, project, mine, over) = (dest.to_path_buf(), project.to_path_buf(), chosen.clone(), halted.clone());
        let thread = std::thread::spawn(move || {
            BESIDE.set(true);
            kits(&dest, &mut data, &mine, &project, most, &over).unwrap_or_else(|e| { // then they are written when their turn comes, which also says what is wrong
                eprintln!("The next comparisons could not be prepared: {e}");
                Kits::new()
            })
        });
        Ahead { chosen, lines, halted, thread: Some(thread) }
    }

    pub fn busy(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub fn take(mut self, data: &Value) -> Kits {
        timed("comparisons", || {
            let made = self.thread.take().and_then(|t| t.join().ok()).unwrap_or_default();
            made.into_iter().filter(|(k, _)| card(data, k).is_some_and(|c| self.lines.get(k) == Some(&c["lines"]))).collect()
        })
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.halted.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

const WIDE: &str = "use crate::{c_calls::*, c_globals::*, c_types::*};";
const KEYWORDS: [&str; 24] = ["as", "async", "await", "box", "dyn", "fn", "gen", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "trait", "try", "type", "unsafe", "use", "where", "yield"];

/// Finished ports import the names that they use, not all there are: with a thousand files that each import ten thousand names, the compiler spends
/// most of its time and memory on names. Not the files in `keep`, which can still change. {file: what it was}.
fn narrow(project: &Path, keep: &HashSet<String>) -> Res<IndexMap<String, String>> {
    re!(OWN, r"(?m)^pub(?:\([^)]*\))? [^=;{(]*?\b(?:fn|const|static mut|static|struct|type|enum|union|mod) (?:r#)?(\w+)");
    re!(NOTES, r"//[^\n]*");
    re!(WORDS, r"\w+");
    re!(MADE, r#"(?m)^(?:pub(?:\([^)]*\))? )?(?:(?:unsafe|const|extern "C(?:-unwind)?") )*(?:fn|const|static mut|static|struct|type|enum|union|mod) (?:r#)?(\w+)"#);
    let src = project.join("src");
    let (mut was, mut names): (_, Vec<(&str, HashSet<String>)>) = (IndexMap::new(), vec![]);
    let mut ports: Vec<_> = std::fs::read_dir(&src).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| file_name(p).starts_with("port_") && file_name(p).ends_with(".rs") && !keep.contains(&file_name(p))).collect();
    ports.sort();
    for file in ports {
        let text = any_text(&file)?;
        if !text.contains(WIDE) || text.contains("todo!(") { // somebody still has to write that one
            continue;
        }
        if names.is_empty() {
            for m in ["c_calls", "c_globals", "c_types"] {
                let whole = any_text(&src.join(format!("{m}.rs")))?;
                names.push((m, OWN.captures_iter(&whole).map(|m| m[1].to_owned()).filter(|x| !KEYWORDS.contains(&x.as_str())).collect()));
            }
        }
        let code = NOTES.replace_all(&text, "");
        let made: HashSet<&str> = MADE.captures_iter(&code).map(|m| m.get(1).unwrap().as_str()).collect();
        let mut used: Vec<&str> = WORDS.find_iter(&code).map(|m| m.as_str()).filter(|x| !made.contains(x)).collect();
        used.sort();
        used.dedup();
        let lists: Vec<String> = names.iter().map(|(m, all)| (m, used.iter().copied().filter(|x| all.contains(*x)).collect::<Vec<_>>())).filter(|x| !x.1.is_empty()).map(|(m, has)| format!("{m}::{{{}}}", has.join(", "))).collect();
        write_plain(&file, &text.replace(WIDE, &if lists.is_empty() { String::new() } else { format!("use crate::{{{}}};", lists.join(", ")) }))?;
        was.insert(file_name(&file), text);
    }
    Ok(was)
}

/// A finished port that no longer compiles gets all names again. False when that cannot be what is wrong.
fn widen(project: &Path, bad: &Bad, was: &IndexMap<String, String>, keep: &HashSet<String>) -> Res<bool> {
    re!(NARROW, r"(?m)^use crate::\{c_\w+::\{[^\n]*\}\};$");
    let mut done = false;
    for name in bad.files.keys().filter(|x| x.starts_with("port_") && !keep.contains(*x)) {
        let file = project.join("src").join(name);
        let Some(text) = file.is_file().then(|| any_text(&file)).transpose()?.filter(|x| !x.contains(WIDE)) else { continue };
        let new = was.get(name).cloned().unwrap_or_else(|| NARROW.replacen(&text, 1, WIDE).into_owned());
        if new != text {
            write_plain(&file, &new)?;
            done = true;
        }
    }
    Ok(done)
}

/// {file: its errors}, and all that the compiler said about them.
#[derive(Default)]
pub struct Bad {
    files: IndexMap<String, String>,
    messages: Vec<Value>,
}

/// One build for all these tests: {test: program}, or what is wrong. They become parts of one program: each program holds the whole project, and
/// putting that together once for every card takes more memory and time than all the rest.
pub fn build(project: &Path, tests: &[String]) -> Res<Result<IndexMap<String, String>, Bad>> {
    timed("build", || {
        let whole = project.join("tests").join(format!("{TOGETHER}.rs"));
        let one = tests.len() == 1;
        if !one {
            write_plain(&whole, &("// Written by the pipeline for one build.\n".to_owned() + &tests.iter().map(|t| format!("#[path = \"{t}.rs\"]\nmod {t};\n")).collect::<String>()))?;
        }
        let name = if one { &tests[0] } else { TOGETHER };
        let p = leash::apart(&cmd![which("cargo").unwrap_or("cargo".into()), "test", "--no-run", "--offline", "--message-format=json", "--test", name], project, SLOWEST);
        let _ = std::fs::remove_file(&whole);
        let p = p?;
        build_room(project, p.most_gb);
        let rows = messages(&p.out);
        if p.code == 0 {
            let exe = rows.iter().rfind(|x| x["target"]["name"] == name && x["executable"].is_string()).and_then(|x| x["executable"].as_str());
            return Ok(match exe {
                Some(exe) => Ok(tests.iter().map(|t| (t.clone(), exe.to_owned())).collect()),
                None => Err(Bad { files: [(String::new(), "The build made no program.".into())].into(), messages: vec![] }),
            });
        }
        let mut bad = Bad { files: IndexMap::new(), messages: rows.into_iter().filter(|x| x["reason"] == "compiler-message" && x["message"]["level"] == "error").map(|mut x| x["message"].take()).collect() };
        for m in &bad.messages {
            for s in list(m, "spans").iter().filter(|s| s["is_primary"] == true) {
                bad.files.entry(file_name(Path::new(text(s, "file_name")))).or_insert_with(|| head(text(m, "rendered"), 600).into());
            }
        }
        if bad.files.is_empty() {
            bad.files.insert(String::new(), tail(&leash::lines(&p.err), 600).into());
        }
        Ok(Err(bad))
    })
}

pub type Proofs = IndexMap<String, Proof>;

/// Compiles and compares complete cards together: ({card: proof for finish}, the cards that have to be handled alone).
pub fn compare(dest: &Path, all: &mut IndexMap<String, Card>, chosen: &[String], project: &Path, busy: &dyn Fn() -> bool) -> Res<(Proofs, Vec<String>)> {
    let keep: HashSet<String> = chosen.iter().map(|x| file_name(&all[x].file)).collect();
    let mut round = Round { dest, project, busy, was: narrow(project, &keep)?, keep, apart: stubs::Ported::new() };
    let done = round.compare(all, chosen);
    if !round.apart.is_empty() { // alone, such a card meets the same mistake again and is told about it
        stubs::join_ports(&project.join("src").join("c_calls.rs"), &round.apart)?;
    }
    done
}

struct Round<'a> {
    dest: &'a Path,
    project: &'a Path,
    busy: &'a dyn Fn() -> bool,
    was: IndexMap<String, String>,
    keep: HashSet<String>,
    apart: stubs::Ported,
}

impl Round<'_> {
    /// Where these cards are compiled: a port from a ROM does not need the finished ones for that.
    fn place(&self, all: &IndexMap<String, Card>, left: &[String]) -> Res<PathBuf> {
        if left.iter().all(|x| all[x].made["rom"] == true) { slim::make(self.dest, self.project, left) } else { Ok(self.project.into()) }
    }

    /// Calls from other cards do not go to this port for now: its mistake is in how they fit together.
    fn part(&mut self, c: &Card) -> Res<()> {
        if c.made["rom"] == true { // rom_calls.rs calls by address, and the empty port takes and gives the same
            return Ok(());
        }
        let (module, exports) = (stem(&c.file), crate::finish::exports(&c.made));
        stubs::part_ports(&self.project.join("src").join("c_calls.rs"), &module, &exports)?;
        self.apart.extend(exports.into_iter().map(|(a, f)| (a, (module.clone(), f))));
        Ok(())
    }

    /// Takes a card out: its place is taken by the empty port, so that it cannot stop the others.
    fn out(&self, c: &mut Card, left: &mut Vec<String>, alone: &mut Vec<String>, why: &str) -> Res<()> {
        left.retain(|x| *x != c.cid);
        c.left = why.into();
        write_plain(&c.file, &any_text(&self.dest.join(DATA).join("compare").join(&c.cid).join("stub.rs"))?)?;
        alone.push(c.cid.clone());
        Ok(())
    }

    fn compare(&mut self, all: &mut IndexMap<String, Card>, chosen: &[String]) -> Res<(Proofs, Vec<String>)> {
        let (dest, project) = (self.dest, self.project);
        let (mut left, mut alone, mut texts, mut turns) = (chosen.to_vec(), vec![], IndexMap::<String, String>::new(), HashMap::<String, usize>::new());
        for cid in &left {
            let c = &all[cid];
            write_plain(&c.file, &c.port.text().0)?;
            texts.insert(cid.clone(), fresh_constants(&c.file, &dest.join(DATA).join("compare").join(cid).join("stub.rs"))?);
            restore(dest, cid, project)?;
        }
        let names = |c: &Card, x: &str| Regex::new(&format!(r"\b{}\b", stem(&c.file))).unwrap().is_match(x);
        let (mut found, mut said, mut changed) = (IndexMap::<String, Results>::new(), String::new(), false);
        while !left.is_empty() {
            Now::at("Building", 0.0);
            let at = self.place(all, &left)?;
            // The check for Android reads the same files, at the same time if there is memory for both.
            let both = free_memory().min(free_promise()) > build_room(&at, 0.0);
            let tests: Vec<String> = left.iter().map(|x| test_name(x)).collect();
            let step = std::thread::scope(|s| -> Res<Option<Bad>> {
                let phone = both.then(|| s.spawn(|| android(&at)));
                let phone_said = || phone.map_or_else(|| android(&at), |p| p.join().unwrap_or_else(|_| Err("The check for Android failed.".into())));
                match build(&at, &tests) {
                    Ok(Ok(programs)) => {
                        let got = timed("compare", || compare_all(&programs, project, (self.busy)()));
                        Now::at("Finishing", 0.0);
                        said = timed("Android", phone_said)?;
                        found = got?;
                        Ok(None)
                    }
                    other => { // nothing may change under it
                        if both { let _ = phone_said(); }
                        other.map(|x| x.err())
                    }
                }
            })?;
            let Some(bad) = step else { break };
            if widen(project, &bad, &self.was, &self.keep)? {
                continue;
            }
            let (mut guilty, mut mended) = (vec![], vec![]);
            for cid in &left { // what the compiler can say how to put right stays in this build
                let c = &mut all[cid];
                if !bad.files.contains_key(&file_name(&c.file)) && !bad.files.contains_key(&format!("{}.rs", test_name(cid))) {
                    continue;
                }
                let turn = turns.entry(cid.clone()).or_default();
                if *turn < 6 && c.port.text().0 == texts[cid] && c.mend(&bad.messages) {
                    *turn += 1;
                    texts[cid] = c.port.text().0;
                    write_plain(&c.file, &texts[cid])?;
                    mended.push(cid.clone());
                } else {
                    guilty.push(cid.clone());
                }
            }
            // A file that all cards share does not fit this card's functions.
            let shared: Vec<String> = left.iter().filter(|x| !mended.contains(x) && bad.files.values().any(|t| names(&all[*x], t))).cloned().collect();
            for cid in &shared {
                self.part(&all[cid])?;
            }
            if guilty.is_empty() && shared.is_empty() && mended.is_empty() && left.len() > 1 { // nobody is named: the half without the mistake is still done together
                let (whole, mut right, mut alone) = (left.clone(), Proofs::new(), vec![]);
                for cid in &whole {
                    self.out(&mut all[cid], &mut left, &mut vec![], "")?;
                }
                let (a, b) = whole.split_at(whole.len().div_ceil(2));
                for part in [a, b] {
                    let (got, rest) = self.compare(all, part)?;
                    right.extend(got);
                    alone.extend(rest);
                }
                return Ok((right, alone));
            }
            let mut gone = guilty;
            gone.extend(shared.into_iter().filter(|x| !gone.contains(x)).collect::<Vec<_>>());
            if gone.is_empty() && mended.is_empty() {
                gone = left.clone();
            }
            for cid in gone {
                let c = &mut all[&cid];
                let own = [file_name(&c.file), format!("{}.rs", test_name(&cid))].iter().find_map(|x| bad.files.get(x)).or_else(|| bad.files.values().find(|x| names(c, x))).or(bad.files.values().next()).cloned().unwrap_or_default();
                self.out(c, &mut left, &mut alone, &own)?;
            }
        }
        for cid in left.clone() {
            let (c, got) = (&mut all[&cid], found.get(&test_name(&cid)).cloned().unwrap_or_default());
            let mut lost: Vec<String> = strs(&c.made, "compared").into_iter().filter(|x| !got.contains_key(x)).collect();
            if !lost.is_empty() || got.is_empty() || got.values().any(|x| !x.0) {
                c.results = Some(got);
                lost.sort();
                lost.truncate(3);
                self.out(c, &mut left, &mut alone, &format!("no answer from {}", lost.join(", ")))?;
                changed = true;
            }
        }
        while !left.is_empty() {
            if std::mem::take(&mut changed) { // what was checked must be exactly what stays
                let at = self.place(all, &left)?;
                said = timed("Android", || android(&at))?;
            }
            if said.is_empty() {
                break;
            }
            let mut guilty: Vec<String> = left.iter().filter(|x| Regex::new(&format!(r"--> src[\\/]{}:", regex::escape(&file_name(&all[*x].file)))).unwrap().is_match(&said)).cloned().collect();
            if guilty.is_empty() {
                guilty = left.clone();
            }
            for cid in guilty {
                self.out(&mut all[&cid], &mut left, &mut alone, &format!("for Android: {said}"))?;
                changed = true;
            }
        }
        Ok((left.iter().map(|cid| (cid.clone(), Proof { port: texts[cid].clone(), results: found[&test_name(cid)].clone() })).collect(), alone))
    }
}

pub fn ready(made: &Value) -> bool {
    made["ask"] == ASK && made["kit"] == KIT
}

/// A build that finds no memory can bring down other programs. False when there is still too little after half an hour.
pub fn wait_for_memory(say: &dyn Fn(&str), stop: &dyn Fn() -> bool) -> bool {
    let (began, mut told) = (Instant::now(), false);
    while free_memory() < ROOM {
        if stop() || began.elapsed().as_secs() > 1800 {
            return false;
        }
        if !std::mem::replace(&mut told, true) {
            say(&format!("  Only {:.1} GB of memory is free. Waiting until other programs need less.", free_memory()));
        }
        std::thread::sleep(Duration::from_secs(5));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_ports_import_only_what_they_use() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("narrow");
        let cargo = |args: &[&str], at: &Path| std::process::Command::new("cargo").args(args).current_dir(at).output().unwrap();
        assert!(cargo(&["new", "--lib", "--vcs", "none", "narrow"], t.path()).status.success());
        let file = |name: &str| root.join("src").join(name);
        let port = format!("#![allow(non_snake_case, unused)]\n{WIDE}\n// Spare is only mentioned\npub unsafe extern \"C-unwind\" fn Own(i: Item) -> Kind {{ Pick(BIG) + (i.a + gOn) as Kind }}\n");
        let open = format!("{WIDE}\npub fn Later() {{ todo!(\"port Later\") }}\n");
        for (name, text) in [("c_types.rs", "pub type Kind = u32;\npub const BIG: Kind = 7;\n#[derive(Clone, Copy)]\npub struct Item { pub a: i32 }\npub const Spare: i32 = 1;\n"), ("c_globals.rs", "pub static mut gOn: i32 = 4;\npub static mut gOff: i32 = 5;\n"),
            ("c_calls.rs", "use crate::c_types::*;\npub unsafe extern \"C-unwind\" fn Pick(k: Kind) -> Kind { k }\npub unsafe extern \"C-unwind\" fn Own() {}\n"), ("port_one.rs", &port), ("port_two.rs", &port), ("port_open.rs", &open),
            ("lib.rs", "#![allow(static_mut_refs)]\npub mod c_types; pub mod c_globals; pub mod c_calls; pub mod port_one; pub mod port_two; pub mod port_open;\n")] {
            std::fs::write(file(name), text).unwrap();
        }
        let keep = HashSet::from(["port_two.rs".to_owned()]);
        let was = narrow(&root, &keep).unwrap();
        assert_eq!(was.keys().collect::<Vec<_>>(), ["port_one.rs"]);
        assert!(any_text(&file("port_one.rs")).unwrap().contains("use crate::{c_calls::{Pick}, c_globals::{gOn}, c_types::{BIG, Item, Kind}};"));
        assert!(cargo(&["check", "--offline"], &root).status.success());
        let bad = |name: &str| Bad { files: [(name.to_owned(), "error".to_owned())].into_iter().collect(), ..Default::default() };
        assert!(!widen(&root, &bad("port_two.rs"), &was, &keep).unwrap());
        assert!(widen(&root, &bad("port_one.rs"), &IndexMap::new(), &HashSet::new()).unwrap());
        assert_eq!(any_text(&file("port_one.rs")).unwrap(), port);
    }

    #[test]
    fn memory_decides() {
        assert_eq!([(0, 2.5), (1, 2.5), (0, 0.5), (0, -9.0)].map(|(most, each)| fitting(most, each * EACH)), [2, 1, 1, 1]);
        assert!(!wait_for_memory(&|_| (), &|| true) || free_memory() >= ROOM); // a run that is stopped does not wait
    }
}
