//! Where every second and every gigabyte goes, as flame graphs in PROGRESS.html and on the start page. Always on.
//!
//! `record.rs` writes the notes. The first process shares each moment between all that is at work then, so that the widths add up to the real time.
//! What only waits for something else that is at work gets nothing. Every ten seconds the sums go to `.rom2rust/flame/` in the project's work folder.
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde_json::{Value, json};
use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx};
use windows_sys::Win32::System::IO::OVERLAPPED;

use crate::common::resolve;
use crate::record::{self, RATE, Recorder, Stack, is_test};
use crate::{clock, json as text};

/// A process that says nothing for this long has ended.
const ALIVE: i64 = 2 * RATE;
/// But when it goes on within this time, it was only busy. After more, the PC was asleep.
const STALL: i64 = 30 * RATE;
/// Different places in the sums.
const KEEP: usize = 20000;
const WAIT: &str = "waiting";
const OTHERS: &str = "smaller ones";

// ---- Adding up ----

type Both = (Vec<Stack>, Vec<Stack>);

#[derive(Default)]
struct Notes {
    pos: u64,
    names: Vec<Stack>,
    states: Vec<(i64, Option<Both>)>,
    closed: bool,
}

/// Reads the notes of all processes while they grow.
pub struct Sums {
    folder: PathBuf,
    files: IndexMap<String, Notes>,
    at: Option<i64>,
    pub time: IndexMap<Stack, f64>,
    pub moved: IndexMap<Stack, [u64; 2]>,
}

impl Sums {
    pub fn new(folder: &Path) -> Sums {
        Sums { folder: folder.into(), files: IndexMap::new(), at: None, time: IndexMap::new(), moved: IndexMap::new() }
    }

    fn read(&mut self) -> Option<()> {
        for entry in fs::read_dir(&self.folder).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".log") {
                continue;
            }
            let f = self.files.entry(name).or_default();
            if f.closed {
                continue;
            }
            let (mut file, mut data) = (fs::File::open(entry.path()).ok()?, vec![]);
            file.seek(SeekFrom::Start(f.pos)).ok()?;
            file.read_to_end(&mut data).ok()?;
            data.truncate(data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1));
            f.pos += data.len() as u64;
            for line in data.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                let x: Value = serde_json::from_slice(line).ok()?;
                if let Some(state) = x.as_array() {
                    let stacks = |v: &Value| v.as_array().into_iter().flatten().filter_map(|i| f.names.get(i.as_u64()? as usize).cloned()).collect::<Vec<_>>();
                    f.closed = state[1].is_null();
                    f.states.push((state[0].as_i64()?, (!f.closed).then(|| (stacks(&state[1]), stacks(&state[2])))));
                } else if let Some(s) = x["s"].as_array() {
                    f.names.push(s.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect());
                } else {
                    let was = self.moved.entry(f.names.get(x["d"][0].as_u64()? as usize)?.clone()).or_default();
                    was[0] += x["d"][1].as_u64()?;
                    was[1] += x["d"][2].as_u64()?;
                }
            }
        }
        Some(())
    }

    pub fn add(&mut self, last_time: bool) {
        self.read();
        let now = (clock::monotonic() * RATE as f64) as i64;
        let until = if last_time { now + 1 } else { now - STALL - RATE }; // before that, nothing new can come any more
        let mut edges: Vec<(i64, usize, Option<Both>)> = vec![]; // when, which file, what it does from then on
        for (n, f) in self.files.values().enumerate() {
            for (i, (t, state)) in f.states.iter().enumerate().take_while(|(_, s)| s.0 < until) {
                edges.push((*t, n, state.clone()));
                if state.is_some() && f.states.get(i + 1).is_none_or(|after| after.0 - t > STALL) {
                    edges.push((t + ALIVE, n, None));
                }
            }
        }
        edges.sort_by_key(|e| e.0);
        edges.push((until, usize::MAX, None));
        let (mut active, mut last): (IndexMap<usize, Both>, Option<i64>) = (IndexMap::new(), None);
        for (t, n, state) in edges {
            let t = t.min(until);
            if let Some(l) = last.map(|l| l.max(self.at.unwrap_or(l)))
                && t > l
                && !active.is_empty()
            {
                share(&mut self.time, active.values(), (t - l) as f64 / RATE as f64);
            }
            last = Some(t);
            match state {
                Some(state) => { active.insert(n, state); }
                None => { active.shift_remove(&n); }
            }
        }
        self.at = Some(until);
        for f in self.files.values_mut() {
            let k = f.states.iter().rposition(|s| s.0 < until).unwrap_or(0); // the last one before `until` still goes on
            f.states.drain(..k);
        }
    }

    pub fn plain(&self) -> Value {
        json!({"time": self.time.iter().map(|(k, v)| json!([k, (v * 1000.0).round() / 1000.0])).collect::<Vec<_>>(), "moved": self.moved.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>()})
    }
}

/// Those that only wait count when nobody works.
fn share<'a>(time: &mut IndexMap<Stack, f64>, states: impl Iterator<Item = &'a Both>, seconds: f64) {
    let (mut busy, mut idle) = (IndexSet::new(), IndexSet::new());
    for state in states {
        busy.extend(state.0.iter().cloned());
        idle.extend(state.1.iter().map(|s| s.iter().cloned().chain([WAIT.to_owned()]).collect::<Stack>()));
    }
    let stacks = if busy.is_empty() { idle } else { busy };
    let outer: HashSet<&[String]> = stacks.iter().flat_map(|s| (0..s.len()).map(|i| &s[..i])).collect();
    let inner: Vec<&Stack> = stacks.iter().filter(|s| !outer.contains(s.as_slice())).collect();
    for s in &inner {
        *time.entry((*s).clone()).or_default() += seconds / inner.len() as f64;
    }
}

#[derive(Default)]
struct Total {
    time: IndexMap<Stack, f64>,
    moved: IndexMap<Stack, [f64; 2]>,
    commands: u64,
    since: Option<String>,
}

fn rows(v: &Value) -> impl Iterator<Item = (Stack, &Value)> {
    v.as_array().into_iter().flatten().filter_map(|row| Some((row[0].as_array()?.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(), &row[1])))
}

fn pair(v: &Value) -> [f64; 2] {
    [v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0)]
}

impl Total {
    fn add(&mut self, more: &Value) {
        for (k, v) in rows(&more["time"]) {
            *self.time.entry(k).or_default() += v.as_f64().unwrap_or(0.0);
        }
        for (k, v) in rows(&more["moved"]) {
            let (was, v) = (self.moved.entry(k).or_default(), pair(v));
            *was = [was[0] + v[0], was[1] + v[1]];
        }
        self.commands += more["commands"].as_u64().unwrap_or(1);
        let since = more["since"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        self.since = [self.since.take(), since].into_iter().flatten().min();
    }

    fn of(store: &Path) -> Total {
        let mut total = Total::default();
        if let Some(was) = read(&store.join("total.json")) {
            total.add(&was);
        }
        total
    }
}

/// The smallest places go up to where they belong.
fn fewer<V: Copy>(sums: &mut IndexMap<Stack, V>, keep: usize, size: impl Fn(V) -> f64, plus: impl Fn(V, V) -> V) {
    while sums.len() > keep {
        let mut order: Vec<(f64, Stack)> = sums.iter().map(|(k, v)| (size(*v), k.clone())).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, k) in order.into_iter().take(keep / 4) {
            let Some(v) = sums.shift_remove(&k) else { continue };
            let up = k.len().saturating_sub(if k.last().is_some_and(|x| x == OTHERS) { 2 } else { 1 });
            let up: Stack = k[..up].iter().cloned().chain([OTHERS.to_owned()]).collect();
            let v = sums.get(&up).map_or(v, |was| plus(*was, v));
            sums.insert(up, v);
        }
    }
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Whole or not at all. The page may be reading it.
pub fn write(path: &Path, text: &str) -> io::Result<()> {
    let half = path.with_file_name(format!("{}.{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    fs::write(&half, text)?;
    for wait in [50, 200, 500, 0] {
        match fs::rename(&half, path) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(wait)),
            done => return done,
        }
    }
    let _ = fs::remove_file(half);
    Ok(())
}

/// Two commands may work on one project. The lock ends with the value.
pub struct Alone(fs::File);

impl Alone {
    /// Waits up to ten seconds. The same byte that Python's msvcrt.locking takes.
    pub fn new(file: &Path) -> io::Result<Alone> {
        Alone::wait(file, 10, Duration::from_secs(1), || ())
    }

    /// Tries it so many times. `held`: what to do when somebody else has it.
    pub fn wait(file: &Path, tries: u32, pause: Duration, held: impl FnOnce()) -> io::Result<Alone> {
        let mut held = Some(held);
        let f = fs::File::options().read(true).append(true).create(true).open(file)?;
        for wait in (0..tries).rev() {
            let mut at = OVERLAPPED::default();
            if unsafe { LockFileEx(f.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &mut at) } != 0 {
                return Ok(Alone(f));
            }
            if let Some(held) = held.take() {
                held();
            }
            if wait > 0 {
                std::thread::sleep(pause);
            }
        }
        Err(io::Error::last_os_error())
    }
}

impl Drop for Alone {
    fn drop(&mut self) {
        let mut at = OVERLAPPED::default();
        unsafe { UnlockFileEx(self.0.as_raw_handle(), 0, 1, 0, &mut at) };
    }
}

/// The sums of commands that have ended go to the total.
fn take(store: &Path, folders: &[PathBuf]) -> io::Result<()> {
    let mut total = Total::of(store);
    folders.iter().filter_map(|f| read(&f.join("sums.json"))).for_each(|more| total.add(&more));
    fewer(&mut total.time, KEEP, |v| v, |a, b| a + b);
    fewer(&mut total.moved, KEEP, |v| v[0] + v[1], |a, b| [a[0] + b[0], a[1] + b[1]]);
    let out = json!({"since": total.since, "commands": total.commands, "time": total.time.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
                     "moved": total.moved.iter().map(|(k, v)| json!([k, v.map(number)])).collect::<Vec<_>>()});
    write(&store.join("total.json"), &text::compact(&out))?;
    for f in folders {
        let _ = fs::remove_dir_all(f);
    }
    Ok(())
}

/// A whole number without ".0".
fn number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9e15 { json!(x as i64) } else { json!(x) }
}

fn now_folders(store: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(store).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("now-")).map(|e| e.path()).collect();
    found.sort();
    found
}

/// What a command left that was closed or lost power.
fn ended(store: &Path) -> Vec<PathBuf> {
    let gone = |f: &PathBuf| fs::remove_file(f.join("0.log")).map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |()| true); // else it is still at work
    now_folders(store).into_iter().filter(gone).collect()
}

// ---- What is on the drive ----

/// Bytes by folder. Files of cargo go by the name of the crate, and one that has two names counts once.
pub fn disk(places: &[PathBuf]) -> IndexMap<Stack, u64> {
    let mut places: Vec<PathBuf> = places.iter().filter(|p| p.is_dir()).filter_map(|p| resolve(p).ok()).collect::<BTreeSet<_>>().into_iter().collect();
    places.sort_by_key(|p| p.components().count());
    let mut drive = Drive::default();
    for (i, p) in places.iter().enumerate() {
        if !places[..i].iter().any(|q| p.starts_with(q)) {
            let name = |p: Option<&Path>| p.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
            let own = name(Some(p));
            drive.walk(p, vec![format!("{own} ({})", name(p.parent()))], own == "target");
        }
    }
    drive.sizes
}

#[derive(Default)]
struct Drive {
    sizes: IndexMap<Stack, u64>,
    seen: HashSet<(u32, u32, u32)>,
}

fn pattern(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

impl Drive {
    fn walk(&mut self, folder: &Path, stack: Stack, built: bool) {
        static LONG: LazyLock<Regex> = LazyLock::new(|| pattern(r"-[0-9a-z]{13,20}\n?\z"));
        static HASH: LazyLock<Regex> = LazyLock::new(|| pattern(r"-[0-9a-f]{16}\n?\z"));
        static STATE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\As-\w{8,}-"));
        static ONLY: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A[0-9a-f]{16}\z"));
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(about) = e.metadata() else { continue }; // of the link itself, not of where it leads
            if about.file_type().is_symlink() {
                continue;
            }
            let real = e.file_name().to_string_lossy().into_owned();
            if about.is_dir() {
                let mut name = if built { LONG.replace(&real, "").into_owned() } else { real.clone() };
                if built {
                    name = if is_test(&name) { "card tests".into() } else if STATE.is_match(&real) { "saved states".into() } else if ONLY.is_match(&name) { String::new() } else { name };
                }
                let mut below = stack.clone();
                if !name.is_empty() && stack.len() < 9 {
                    below.push(name);
                }
                self.walk(&e.path(), below, built || real == "target" || e.path().join("CACHEDIR.TAG").is_file());
                continue;
            }
            let size = about.len();
            if size > 1 << 20 && built && self.counted(&e.path()) {
                continue;
            }
            let mut key = stack.clone();
            if built {
                let (base, end) = real.split_once('.').unwrap_or((&real, ""));
                let base = HASH.replace(base, "");
                let base = base.strip_prefix("lib").unwrap_or(&base);
                key.push(if is_test(base) { "card tests" } else if base.is_empty() { &real } else { base }.to_owned());
                key.push(if end.is_empty() { "no ending".into() } else { format!(".{}", end.rsplit('.').next().unwrap_or(end)) });
            } else {
                key.push(match real.rsplit_once('.') {
                    Some((base, end)) if !base.is_empty() => format!("*.{end}"),
                    _ => real,
                });
            }
            *self.sizes.entry(key).or_default() += size;
        }
    }

    /// Whether this file has more than one name, and was seen under another.
    fn counted(&mut self, file: &Path) -> bool {
        let mut about = BY_HANDLE_FILE_INFORMATION::default();
        let Ok(f) = fs::File::options().access_mode(0).open(file) else { return true };
        let known = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut about) } != 0;
        known && about.nNumberOfLinks > 1 && !self.seen.insert((about.dwVolumeSerialNumber, about.nFileIndexHigh, about.nFileIndexLow))
    }
}

// ---- For the page ----

fn kind(name: &str, above: &str) -> String {
    static BUILD: LazyLock<Regex> = LazyLock::new(|| pattern(r"\A(?:(?:cargo|rustc|link|lld|rust-lld|ld|clang|clang\+\+|cl|cc1|ar|llvm-ar|run build scripts)(?: |\n?\z)|ld\.lld\n?\z)"));
    if name == OTHERS {
        above
    } else if name == WAIT || name == "local model" {
        "w"
    } else if BUILD.is_match(name) || name.starts_with("rustc") || above == "b" && !name.starts_with("run ") {
        "b"
    } else if name.contains(": ") || ["rom2rust", "Python ", "in the background", "starting programs"].iter().any(|x| name.starts_with(x)) {
        "p"
    } else {
        "r"
    }
    .to_owned()
}

#[derive(Default)]
struct Block {
    name: String,
    kind: String,
    size: f64,
    inside: IndexMap<String, Block>,
    parts: [f64; 2],
}

impl Block {
    fn plus(&mut self, size: f64, parts: [f64; 2]) {
        self.size += size;
        self.parts = [self.parts[0] + parts[0], self.parts[1] + parts[1]];
    }

    fn plain(&self, least: f64) -> Value {
        let (mut big, small): (Vec<&Block>, Vec<&Block>) = self.inside.values().partition(|y| y.size >= least && y.name != OTHERS);
        big.sort_by(|a, b| b.size.total_cmp(&a.size));
        let mut out: Vec<Value> = big.iter().map(|y| y.plain(least)).collect();
        let rest: f64 = small.iter().map(|y| y.size).sum::<f64>() + 0.0;
        if rest >= least {
            let part = |i: usize| number(small.iter().map(|y| y.parts[i]).sum::<f64>() + 0.0);
            out.push(json!([OTHERS, self.kind, number(rest), [], [part(0), part(1)]]));
        }
        let size: f64 = format!("{:.2}", self.size).parse().unwrap_or(self.size);
        json!([self.name, self.kind, number(size), out, self.parts.map(number)])
    }
}

/// [name, kind, size, [more like this], [read, written]], the big ones first. What is too small to see becomes one block.
fn tree<'a>(sums: impl Iterator<Item = (&'a [String], f64, [f64; 2])>, kind: impl Fn(&str, &str) -> String) -> Value {
    let mut top = Block::default();
    for (stack, size, parts) in sums {
        let mut at = &mut top;
        at.plus(size, parts);
        for name in stack {
            let above = at.kind.clone();
            at = at.inside.entry(name.clone()).or_insert_with(|| Block { name: name.clone(), kind: kind(name, &above), ..Default::default() });
            at.plus(size, parts);
        }
    }
    top.plain(top.size / 2500.0)
}

/// Only what cargo did, wherever in the pipeline that was.
fn builds<V: Copy>(sums: &IndexMap<Stack, V>, plus: impl Fn(V, V) -> V) -> IndexMap<Stack, V> {
    let mut found: IndexMap<Stack, V> = IndexMap::new();
    for (stack, v) in sums {
        if let Some(i) = stack.iter().position(|x| x.split(' ').next() == Some("cargo")) {
            found.entry(stack[i..].to_vec()).and_modify(|was| *was = plus(*was, *v)).or_insert(*v);
        }
    }
    found
}

/// The sums so far, as the page reads them.
pub fn show(store: &Path) -> String {
    let mut total = Total::of(store);
    now_folders(store).iter().filter_map(|f| read(&f.join("sums.json"))).for_each(|more| total.add(&more));
    graph(store, total)
}

fn graph(store: &Path, total: Total) -> String {
    let drive = read(&store.join("disk.json")).unwrap_or(Value::Null);
    let sizes: IndexMap<Stack, f64> = rows(&drive["sizes"]).map(|(k, v)| (k, v.as_f64().unwrap_or(0.0))).collect();
    let mut built: IndexMap<Stack, f64> = sizes.keys().flat_map(|k| k.iter().enumerate().filter(|(_, x)| *x == "target").map(|(i, _)| (k[i..].to_vec(), 0.0))).collect();
    for (k, v) in &sizes {
        if let Some(i) = k.iter().position(|x| x == "target") {
            *built.entry(k[i..].to_vec()).or_default() += v;
        }
    }
    let time = |sums: &IndexMap<Stack, f64>| tree(sums.iter().map(|(k, v)| (k.as_slice(), *v, [0.0; 2])), kind);
    let moved = |sums: &IndexMap<Stack, [f64; 2]>| tree(sums.iter().map(|(k, v)| (k.as_slice(), v[0] + v[1], *v)), kind);
    let files = |sums: &IndexMap<Stack, f64>, all: bool| {
        tree(sums.iter().map(|(k, v)| (k.as_slice(), *v, [0.0; 2])), |n, above| if all || above == "b" || n == "target" { "b" } else { "r" }.to_owned())
    };
    let out = json!({"at": clock::now().iso_micros(), "since": total.since, "commands": total.commands, "looked": drive["at"], "time": time(&total.time), "moved": moved(&total.moved),
                     "disk": files(&sizes, false), "timeBuilds": time(&builds(&total.time, |a, b| a + b)), "movedBuilds": moved(&builds(&total.moved, |a, b| [a[0] + b[0], a[1] + b[1]])),
                     "diskBuilds": files(&built, true)});
    format!("flame({})\n", text::compact(&out).replace("</", "<\\/"))
}

/// The drawing part, for a page that has <!--FLAME-->. `numbers` is for a page that does not read them again and again.
pub fn page(numbers: &str) -> String {
    let from = if numbers.is_empty() { "" } else { " data-from=\"page\"" };
    format!("<section id=\"flame\"{from}></section>\n<script>\n{}{numbers}</script>", include_str!("../texts/flame_draw.js"))
}

// ---- A command ----

/// Where the sums belong: with the work folder that the command names or that lies next to the Rust project. Otherwise with the pipeline.
pub fn project(args: &[PathBuf], output: &Path) -> (PathBuf, Vec<PathBuf>) {
    let (mut places, mut work): (Vec<PathBuf>, Option<PathBuf>) = (vec![], None);
    for p in args {
        if p.as_os_str().len() < 2 || !p.is_dir() {
            continue;
        }
        let Ok(p) = resolve(p) else { continue };
        let crate_ = p.join("Cargo.toml").is_file();
        let beside: Vec<PathBuf> = if p.join(".rom2rust").is_dir() {
            vec![p.clone()]
        } else if crate_ {
            let next = p.parent().and_then(|above| fs::read_dir(above).ok()).into_iter().flatten().flatten().map(|e| e.path());
            next.filter(|x| x.join(".rom2rust").join("cards.json").exists()).collect()
        } else {
            vec![]
        };
        if !beside.is_empty() || crate_ {
            places.push(p);
        }
        if let (1, None) = (beside.len(), &work) {
            work = beside.into_iter().next();
        }
    }
    let Some(work) = work else { return (output.join("flame"), places) };
    places.push(work.clone());
    if let Some(source) = read(&work.join(".rom2rust").join("cards.json")).and_then(|x| x["root"].as_str().map(PathBuf::from)) {
        places.push(source);
    }
    (work.join(".rom2rust").join("flame"), places)
}

fn look_at_disk(store: &Path, places: &[PathBuf]) -> io::Result<()> {
    let known = read(&store.join("disk.json")).unwrap_or(Value::Null);
    let before = known["places"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(PathBuf::from));
    let places: Vec<PathBuf> = places.iter().cloned().chain(before).collect::<IndexSet<_>>().into_iter().collect();
    if places.is_empty() {
        return Ok(());
    }
    let sizes: Vec<Value> = disk(&places).iter().map(|(k, v)| json!([k, v])).collect();
    let out = json!({"at": clock::now().iso_micros(), "places": places.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(), "sizes": sizes});
    write(&store.join("disk.json"), &text::compact(&out))
}

fn publish(store: &Path) -> io::Result<()> {
    write(&store.join("flame.js"), &show(store))
}

/// One measured command.
struct Measured {
    store: PathBuf,
    places: Vec<PathBuf>,
    folder: PathBuf,
    since: String,
    sums: Sums,
}

impl Measured {
    fn start(action: &str, args: &[PathBuf], output: &Path) -> io::Result<(Measured, std::sync::Arc<Recorder>)> {
        let (store, places) = if action == "pipeline-build" {
            (output.join("pipeline-build"), args.to_vec())
        } else { project(args, output) };
        fs::create_dir_all(&store)?;
        if !store.join(".gitignore").is_file() {
            fs::write(store.join(".gitignore"), "*\r\n")?; // numbers that change all the time have no place in the project's history
        }
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let folder = store.join(format!("now-{}-{nanos}", std::process::id()));
        fs::create_dir(&folder)?;
        let recorder = Recorder::start(&folder, "0", vec![format!("rom2rust {action}")])?;
        Ok((Measured { store, places, sums: Sums::new(&folder), folder, since: clock::now().iso() }, recorder))
    }

    fn write(&mut self, last_time: bool) -> io::Result<()> {
        self.sums.add(last_time);
        let mut out = json!({"since": self.since, "commands": 1});
        if let (Value::Object(out), Value::Object(more)) = (&mut out, self.sums.plain()) {
            out.extend(more);
        }
        write(&self.folder.join("sums.json"), &text::compact(&out))
    }

    fn looked_lately(&self) -> bool {
        let file = self.store.join("disk.json");
        let age = fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        age.is_some_and(|a| a.as_secs() < 600) && read(&file).is_some_and(|x| x["at"].is_string())
    }

    fn latest(&self) -> io::Result<()> {
        let Some(snapshot) = read(&self.folder.join("sums.json")) else { return Ok(()) };
        let mut total = Total::default();
        total.add(&snapshot);
        write(&self.store.join("latest.js"), &graph(&self.store, total))
    }
}

/// Runs one command of rom2rust and writes down where its time and data went. Whatever goes wrong with that, the command goes on.
pub fn command<T>(action: &str, args: &[PathBuf], output: &Path, main: impl FnOnce() -> T) -> T {
    if std::env::var_os(format!("{}_OFF", record::VAR)).is_some_and(|x| !x.is_empty()) || record::recorder().is_some() || matches!(action, "home" | "report" | "convert") || action == "flame" && args.is_empty() {
        return main();
    }
    let began = clock::monotonic();
    let Ok((measured, recorder)) = Measured::start(action, args, output) else { return main() };
    let mut scanned = measured.looked_lately().then_some(began);
    let measured = Mutex::new(measured);
    let lock = || measured.lock().unwrap_or_else(PoisonError::into_inner);
    let (done, wait) = mpsc::channel::<()>();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            while let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_secs(10)) {
                let mut m = lock();
                let _ = m.write(false);
                if clock::monotonic() - scanned.unwrap_or(began) > if scanned.is_some() { 600.0 } else { 30.0 } {
                    scanned = Some(clock::monotonic()); // every ten minutes in a long run
                    let _ = look_at_disk(&m.store, &m.places);
                }
                if action == "pipeline-build" { let _ = m.latest(); }
                let _ = publish(&m.store);
            }
        });
        let _done = done; // also when the command panics
        main()
    });
    recorder.close();
    let mut m = lock();
    let _ = m.write(true);
    if clock::monotonic() - began > 30.0 || matches!(action, "flame" | "pipeline-build") || !m.places.is_empty() && !m.store.join("disk.json").is_file() {
        let _ = look_at_disk(&m.store, &m.places);
    }
    if action == "pipeline-build" { let _ = m.latest(); }
    if let Ok(_alone) = Alone::new(&m.store.join("lock")) {
        let _ = take(&m.store, &ended(&m.store)).and_then(|()| publish(&m.store));
    }
    result
}

pub fn output(root: &Path) -> PathBuf {
    root.join("output")
}


#[cfg(test)]
mod tests {
    use super::*;

    fn s(names: &[&str]) -> Stack {
        names.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn latest_build_excludes_older_measurements() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().to_owned();
        let folder = store.join("now-test");
        fs::create_dir(&folder).unwrap();
        let m = Measured { store, places: vec![], sums: Sums::new(&folder), folder, since: String::new() };
        fs::write(m.store.join("total.json"), r#"{"commands":3,"time":[[["cargo build"],40]]}"#).unwrap();
        let snapshot = json!({"commands":1,"time":[[["cargo build","link"],2]],"moved":[[["cargo build"],[11,13]]]});
        fs::write(m.folder.join("sums.json"), snapshot.to_string()).unwrap();
        m.latest().unwrap();
        let script = fs::read_to_string(m.store.join("latest.js")).unwrap();
        let d: Value = serde_json::from_str(script.trim().strip_prefix("flame(").unwrap().strip_suffix(')').unwrap()).unwrap();
        assert_eq!(d["commands"], 1);
        assert_eq!(d["timeBuilds"][2], 2);
        assert_eq!(d["movedBuilds"][4], json!([11,13]));
        assert_eq!(Total::of(&m.store).commands, 3);
    }

    fn sums(files: &[(&str, &str)]) -> IndexMap<Stack, f64> {
        let t = tempfile::tempdir().unwrap();
        files.iter().for_each(|(name, text)| fs::write(t.path().join(name), text).unwrap());
        let mut sums = Sums::new(t.path());
        sums.add(true);
        sums.time
    }

    #[test]
    fn every_moment_is_shared() {
        let a = "{\"s\":[\"a\"]}\n{\"s\":[\"a\",\"x\"]}\n{\"s\":[\"a\",\"y\"]}\n[0,[0],[]]\n[20,[0,1],[]]\n[40,[1,2],[]]\n[60,[],[0]]\n[80,null,null]\n";
        let b = "{\"s\":[\"a\",\"y\",\"z\"]}\n[40,[0],[]]\n[60,null,null]\n";
        let time = sums(&[("0.log", a), ("0-1.log", b)]);
        let right = IndexMap::from([(s(&["a"]), 1.0), (s(&["a", "x"]), 1.5), (s(&["a", "y", "z"]), 0.5), (s(&["a", WAIT]), 1.0)]);
        assert_eq!(time, right); // who waits for another gets nothing
    }

    #[test]
    fn the_hours_that_the_pc_slept_do_not_count() {
        let time = sums(&[("0.log", "{\"s\":[\"a\"]}\n[0,[0],[]]\n[720000,[0],[]]\n[720020,null,null]\n")]);
        assert!((time[&s(&["a"])] - (ALIVE as f64 / RATE as f64 + 1.0)).abs() < 1e-6);
    }

    #[test]
    fn too_many_places_are_put_together() {
        let mut all: IndexMap<Stack, f64> = (1..21).map(|i| (s(&["a", &i.to_string()]), i as f64)).collect();
        fewer(&mut all, 8, |v| v, |a, b| a + b);
        assert!(all.len() <= 8);
        assert_eq!(all.values().sum::<f64>(), 210.0);
    }

    #[test]
    fn the_graph() {
        let all = [(s(&["rom2rust run", "batch: build", "cargo test", "rustc port"]), 90.0), (s(&["rom2rust run", "batch: build", "cargo test", "rustc port", "link"]), 10.0), (s(&["rom2rust run", "tiny"]), 0.001)];
        let tree = tree(all.iter().map(|(k, v)| (k.as_slice(), *v, [0.0; 2])), kind);
        let run = &tree[3][0];
        assert_eq!((&tree[2], &run[0], &run[1], run[3].as_array().unwrap().len()), (&json!(100), &json!("rom2rust run"), &json!("p"), 1));
        let cargo = &run[3][0][3][0];
        assert_eq!((&cargo[0], &cargo[1]), (&json!("cargo test"), &json!("b")));
        assert_eq!(cargo[3][0][3][0].as_array().unwrap()[..3], [json!("link"), json!("b"), json!(10)]);
        let parts = IndexMap::from([(s(&["x", "cargo test", "rustc a"]), 1), (s(&["y", "z", "cargo test", "rustc a"]), 2), (s(&["x"]), 4)]);
        assert_eq!(builds(&parts, |a, b| a + b), IndexMap::from([(s(&["cargo test", "rustc a"]), 3)]));
    }

    #[test]
    fn files_of_cargo_go_by_their_crate() {
        let t = tempfile::tempdir().unwrap();
        let port = t.path().join("port");
        let deps = port.join("target/debug/deps");
        fs::create_dir_all(&deps).unwrap();
        fs::write(port.join("target/CACHEDIR.TAG"), "").unwrap();
        fs::write(port.join("a.txt"), [0; 10]).unwrap();
        fs::write(deps.join("libserde-0123456789abcdef.rlib"), [0; 100]).unwrap();
        fs::write(deps.join("original_src_a_001-0123456789abcdef.exe"), vec![0; 3 << 20]).unwrap();
        fs::hard_link(deps.join("original_src_a_001-0123456789abcdef.exe"), port.join("target/debug/port.exe")).unwrap();
        let sizes = disk(&[port, deps]);
        assert_eq!(sizes.values().sum::<u64>(), (3 << 20) + 110); // two names of one file, and a folder inside another, count once
        assert_eq!(sizes.iter().find(|(k, _)| k[1..] == s(&["target", "debug", "deps", "serde", ".rlib"])).unwrap().1, &100);
    }

    #[test]
    fn names_of_programs() {
        for (image, command, name) in [
            (r"C:\x\rustc.exe", "rustc --crate-name port --edition=2021", "rustc port"),
            (r"C:\x\rustc.exe", "rustc --crate-name original_src_a", "rustc card tests"),
            (r"C:\x\cargo.exe", r#""C:\x\cargo.exe" test --no-run"#, "cargo test"),
            (r"C:\p\target\debug\deps\original_a-0123456789abcdef.exe", "", "run card tests"),
            (r"C:\p\target\play\examples\swarm.exe", "", "run swarm"),
            (r"C:\x\clang.exe", "", "clang"),
        ] {
            assert_eq!(record::program(image, command), name);
        }
    }

    #[test]
    fn the_numbers_go_to_the_project_next_door() {
        let t = tempfile::tempdir().unwrap();
        let top = resolve(t.path()).unwrap();
        fs::create_dir_all(top.join("cards/.rom2rust")).unwrap();
        fs::create_dir(top.join("port")).unwrap();
        fs::write(top.join("port/Cargo.toml"), "").unwrap();
        fs::write(top.join("cards/.rom2rust/cards.json"), r#"{"root": "C:\\source"}"#).unwrap();
        let (store, places) = project(&[top.join("port")], &top.join("output"));
        assert_eq!(store, top.join("cards").join(".rom2rust").join("flame"));
        assert_eq!(places, [top.join("port"), top.join("cards"), "C:\\source".into()]);
        assert_eq!(project(&["5".into()], &top.join("output")).0, top.join("output").join("flame"));
    }

    /// This test program once more, for the test below only.
    fn another(what: &str, file: &Path) {
        let done = crate::leash::Program::new(std::env::current_exe().unwrap()).args(["--exact", "flame::tests::another_process", "--ignored"]).env("ROM2RUST_TEST_PART", what).env("ROM2RUST_TEST_FILE", file).out(crate::leash::Out::Kept).run().unwrap();
        assert_eq!(done.code, 0);
    }

    #[test]
    #[ignore = "only as a process of the next test"]
    fn another_process() {
        let (Ok(what), Some(file)) = (std::env::var("ROM2RUST_TEST_PART"), std::env::var_os("ROM2RUST_TEST_FILE")) else { return };
        if what == "writes" {
            fs::write(file, vec![0; 30 << 20]).unwrap();
            return std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let part = record::nested().unwrap();
        let end = clock::monotonic() + 1.5;
        while clock::monotonic() < end {
            let _s = record::step("common: digest");
            assert_eq!(fs::read(&file).unwrap().len(), 30 << 20);
        }
        part.close();
    }

    /// Programs, helpers and another process of the pipeline at the same time. In a process of its own: Windows counts the bytes of a whole process, so what the
    /// tests beside this one write would count too.
    #[test]
    fn a_command_with_helpers_and_programs() {
        let done = crate::leash::Program::new(std::env::current_exe().unwrap()).args(["--exact", "flame::tests::a_command_alone", "--ignored"]).out(crate::leash::Out::Kept).run().unwrap();
        let said = String::from_utf8_lossy(&done.out);
        assert!(done.code == 0 && said.contains("1 passed"), "{said}");
    }

    #[test]
    #[ignore = "only as a process of the test before this one"]
    fn a_command_alone() {
        let t = tempfile::tempdir().unwrap();
        let top = resolve(t.path()).unwrap();
        fs::create_dir_all(top.join("cards/.rom2rust")).unwrap();
        let began = clock::monotonic();
        let code = command("work", &[top.join("cards")], &top.join("output"), || {
            let _s = record::step("batch: kits");
            std::thread::scope(|scope| {
                let steps = record::steps();
                for i in 0..2 {
                    let (steps, file) = (steps.clone(), top.join(i.to_string()));
                    scope.spawn(move || {
                        let _s = record::within(&steps);
                        another("writes", &file);
                    });
                }
                let _w = record::waiting();
            });
            another("reads", &top.join("0"));
            7
        });
        let took = clock::monotonic() - began;
        assert_eq!(code, 7);
        assert!(record::recorder().is_none());
        let store = top.join("cards/.rom2rust/flame");
        assert_eq!(now_folders(&store), Vec::<PathBuf>::new());
        let total = Total::of(&store);
        let seconds: f64 = total.time.values().sum();
        assert!((seconds - took).abs() < 0.8, "{seconds} {took}"); // two at the same time do not count twice
        let inside: Vec<&Stack> = total.time.keys().filter(|k| k.iter().any(|x| x == "common: digest")).collect();
        assert!(!inside.is_empty() && inside[0][..2] == s(&["rom2rust work", "batch: kits"]), "{:?}", total.time); // the other process told what it did itself
        let wrote: f64 = total.moved.values().map(|v| v[1]).sum();
        assert!(((60 << 20) as f64..(70 << 20) as f64).contains(&wrote), "{wrote}");
        let page = fs::read_to_string(store.join("flame.js")).unwrap();
        assert!(page.starts_with("flame({\"at\":") && page.contains("\"commands\":1"));
    }
}
