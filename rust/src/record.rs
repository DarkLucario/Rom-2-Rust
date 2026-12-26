//! Notes what the pipeline does. Twenty times a second each of its processes writes down which steps it is in, and which programs it started are at work.
//! Also what they read and write. A process of the pipeline that another one starts writes its own part (`nested`). `flame.rs` adds it all up.
//!
//! Steps are named by hand: `let _step = record::step("batch: kits");`
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io::Write;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::json;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
use windows_sys::Win32::System::Threading::{GetProcessIoCounters, IO_COUNTERS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};

use crate::{clock, json};

/// Looks a second.
pub const RATE: i64 = 20;
pub const VAR: &str = "ROM2RUST_FLAME";
/// What the pipeline calls the programs that compare.
pub const TESTS: [&str; 2] = ["original_", "rom2rust_together"];

pub type Stack = Vec<String>;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(process: HANDLE, class: i32, out: *mut c_void, size: u32, needed: *mut u32) -> i32;
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- Which steps each thread is in ----

#[derive(Default)]
struct Steps {
    stack: Stack,
    waits: usize,
}

static THREADS: Mutex<BTreeMap<u64, Steps>> = Mutex::new(BTreeMap::new());
static MAIN: AtomicU64 = AtomicU64::new(0);

fn me() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local!(static ID: Cell<u64> = const { Cell::new(0) });
    ID.with(|id| {
        if id.get() == 0 {
            id.set(NEXT.fetch_add(1, Ordering::Relaxed));
        }
        id.get()
    })
}

/// Puts back what was there before.
pub struct Step {
    long: usize,
    waits: bool,
}

impl Drop for Step {
    fn drop(&mut self) {
        let mut all = lock(&THREADS);
        if let Some(t) = all.get_mut(&me()) {
            t.stack.truncate(self.long);
            t.waits -= self.waits as usize;
            if t.stack.is_empty() && t.waits == 0 {
                all.remove(&me());
            }
        }
    }
}

fn enter(names: &[String], waits: bool) -> Step {
    let mut all = lock(&THREADS);
    let t = all.entry(me()).or_default();
    let long = t.stack.len();
    for name in names {
        if t.stack.last() != Some(name) {
            t.stack.push(name.clone());
        }
    }
    t.waits += waits as usize;
    Step { long, waits }
}

/// From here until the value is dropped, this thread is in the step.
#[must_use]
pub fn step(name: &str) -> Step {
    enter(&[name.to_owned()], false)
}

/// This thread only waits for other threads.
#[must_use]
pub fn waiting() -> Step {
    enter(&[], true)
}

/// The steps that this thread is in, for `within` in a thread that helps it.
pub fn steps() -> Stack {
    lock(&THREADS).get(&me()).map(|t| t.stack.clone()).unwrap_or_default()
}

/// What a helping thread does belongs to the steps of the one that waits for it.
#[must_use]
pub fn within(steps: &[String]) -> Step {
    enter(steps, false)
}

// ---- Programs ----

/// Bytes that a program read and wrote so far, also when it has ended.
fn moved(handle: HANDLE) -> [u64; 2] {
    let mut io = IO_COUNTERS::default();
    if unsafe { GetProcessIoCounters(handle, &mut io) } == 0 { [0, 0] } else { [io.ReadTransferCount, io.WriteTransferCount] }
}

fn command(handle: HANDLE) -> String {
    let mut room = vec![0u64; 8192];
    let size = size_of_val(room.as_slice());
    unsafe {
        if NtQueryInformationProcess(handle, 60, room.as_mut_ptr().cast(), size as u32, std::ptr::null_mut()) != 0 {
            return String::new();
        }
        let bytes = std::slice::from_raw_parts(room.as_ptr().cast::<u8>(), size);
        let long = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        let at = (room[1] as usize).wrapping_sub(room.as_ptr() as usize);
        let text: Vec<u16> = bytes.get(at..at.saturating_add(long)).unwrap_or_default().as_chunks::<2>().0.iter().map(|x| u16::from_le_bytes(*x)).collect();
        String::from_utf16_lossy(&text)
    }
}

pub fn is_test(name: &str) -> bool {
    TESTS.iter().any(|t| name.starts_with(t))
}

/// What a program is called in the graph. Thousands of tests, one for each card, share a name.
pub fn program(image: &str, command: &str) -> String {
    static CRATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"--crate-name[ =]"?(\w+)"#).unwrap());
    static STEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"cargo(?:\.exe)?"?(?: \+\S+)? +(\w+)"#).unwrap());
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-[0-9a-f]{16}\z").unwrap());
    let path = Path::new(image);
    let text = |x: Option<&std::ffi::OsStr>| x.unwrap_or_default().to_string_lossy().into_owned();
    let stem = text(path.file_stem());
    let name = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) { stem.to_lowercase() } else { text(path.file_name()) };
    if name == "rustc" {
        let of = CRATE.captures(command).map(|c| c[1].to_owned()).unwrap_or_default();
        return format!("rustc {}", if is_test(&of) { "card tests" } else { &of });
    }
    if name == "cargo" {
        return STEP.captures(command).map_or(name, |c| format!("cargo {}", &c[1]));
    }
    if path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target")) {
        let name = NUMBER.replace(&stem, "").into_owned();
        return if is_test(&name) {
            "run card tests".into()
        } else if name.starts_with("build-script") || name.starts_with("build_script") {
            "run build scripts".into()
        } else {
            format!("run {name}")
        };
    }
    name
}

/// One that is at work. The open handle keeps its number from being given to another.
struct Running {
    handle: HANDLE,
    parent: u32,
    name: String,
    had: [u64; 2],
}

unsafe impl Send for Running {} // a handle belongs to the process, not to a thread

impl Running {
    fn new(pid: u32) -> Running {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        let mut found = Running { handle, parent: 0, name: "a program".into(), had: [0, 0] };
        if !handle.is_null() {
            let (mut image, mut size, mut basic) = ([0u16; 1024], 1024u32, [0usize; 6]);
            unsafe {
                if QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut size) == 0 {
                    size = 0;
                }
                if NtQueryInformationProcess(handle, 0, basic.as_mut_ptr().cast(), size_of_val(&basic) as u32, std::ptr::null_mut()) == 0 {
                    found.parent = basic[5] as u32;
                }
            }
            found.name = program(&OsString::from_wide(&image[..size as usize]).to_string_lossy(), &command(handle));
        }
        found
    }

    fn more(&mut self) -> [u64; 2] {
        if self.handle.is_null() {
            return [0, 0];
        }
        let now = moved(self.handle);
        let more = [now[0].saturating_sub(self.had[0]), now[1].saturating_sub(self.had[1])];
        self.had = now;
        more
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { CloseHandle(self.handle) };
        }
    }
}

/// A program that `leash` started, and all that it started.
pub struct Note {
    file: PathBuf,
    stack: Stack,
    programs: IndexMap<u32, Running>,
    /// One of the pipeline's own: it tells the rest itself.
    own: bool,
    sum: [u64; 2],
}

impl Note {
    fn path(&self, pid: u32) -> Stack {
        let (mut names, mut at) = (vec![], self.programs.get(&pid));
        while let Some(x) = at.filter(|_| names.len() < 21) {
            names.push(x.name.clone());
            at = self.programs.get(&x.parent);
        }
        names.reverse();
        if names.iter().any(|n| n != "rustup") {
            names.retain(|n| n != "rustup"); // it only looks which cargo to start
        }
        self.stack.iter().cloned().chain(names).collect()
    }

    /// What its programs moved since the last look.
    fn count(&mut self) -> Vec<(Stack, [u64; 2])> {
        let mut found = vec![];
        for i in 0..self.programs.len() {
            let more = self.programs[i].more();
            if more != [0, 0] {
                self.sum = [self.sum[0] + more[0], self.sum[1] + more[1]];
                found.push((self.path(*self.programs.get_index(i).unwrap().0), more));
            }
        }
        found
    }
}

fn job_facts<const N: usize>(job: HANDLE, class: i32) -> Option<[u64; N]> {
    let mut room = [0u64; N];
    (unsafe { QueryInformationJobObject(job, class, room.as_mut_ptr().cast(), size_of_val(&room) as u32, std::ptr::null_mut()) } != 0).then_some(room)
}

// ---- The notes ----

struct State {
    file: Option<File>,
    count: usize,
    live: IndexMap<usize, Note>,
    names: HashMap<Stack, usize>,
    last: Option<(Vec<usize>, Vec<usize>)>,
    said: i64,
    own: [u64; 2],
}

pub struct Recorder {
    pub folder: PathBuf,
    name: String,
    under: Stack,
    state: Mutex<State>,
    stop: (Mutex<bool>, Condvar),
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

static RECORDER: RwLock<Option<Arc<Recorder>>> = RwLock::new(None);

pub fn recorder() -> Option<Arc<Recorder>> {
    RECORDER.read().unwrap_or_else(PoisonError::into_inner).clone()
}

const SELF: HANDLE = -1isize as HANDLE;

impl State {
    fn say(&mut self, line: &str) {
        if let Some(f) = &mut self.file {
            let _ = f.write_all(format!("{line}\n").as_bytes()); // measuring must never harm the work
        }
    }

    fn id(&mut self, stack: Stack) -> usize {
        if let Some(n) = self.names.get(&stack) {
            return *n;
        }
        let n = self.names.len();
        self.say(&json::dumps(&json!({"s": stack})));
        self.names.insert(stack, n);
        n
    }

    fn data(&mut self, stack: Stack, more: [u64; 2]) {
        if more != [0, 0] {
            let id = self.id(stack);
            self.say(&json::dumps(&json!({"d": [id, more[0], more[1]]})));
        }
    }

    fn programs(&mut self) -> Vec<Stack> {
        let (mut busy, mut data) = (vec![], vec![]);
        for (job, note) in &mut self.live {
            if note.own || note.file.is_file() {
                note.own = true;
                note.programs.clear();
                continue;
            }
            let Some(room) = job_facts::<1025>(*job as HANDLE, 3) else { continue };
            let pids: Vec<u32> = room[1..].iter().take((room[0] >> 32) as usize).map(|x| *x as u32).collect();
            for pid in &pids {
                note.programs.entry(*pid).or_insert_with(|| Running::new(*pid));
            }
            data.extend(note.count());
            note.programs.retain(|p, _| pids.contains(p));
            let bosses: BTreeSet<u32> = note.programs.values().filter(|x| x.name != "conhost").map(|x| x.parent).collect();
            busy.extend(note.programs.iter().filter(|(p, x)| x.name != "conhost" && !bosses.contains(p)).map(|(p, _)| note.path(*p)));
        }
        data.into_iter().for_each(|(stack, more)| self.data(stack, more));
        busy
    }
}

impl Recorder {
    /// Windows cannot delete the file while it is open: so others see that this one is alive.
    pub fn start(folder: &Path, name: &str, under: Stack) -> std::io::Result<Arc<Recorder>> {
        let file = File::options().write(true).create(true).truncate(true).share_mode(3).open(folder.join(format!("{name}.log")))?;
        let state = State { file: Some(file), count: 0, live: IndexMap::new(), names: HashMap::new(), last: None, said: 0, own: moved(SELF) };
        let new = Arc::new(Recorder { folder: folder.into(), name: name.into(), under, state: Mutex::new(state), stop: Default::default(), thread: Mutex::new(None) });
        MAIN.store(me(), Ordering::Relaxed);
        *RECORDER.write().unwrap_or_else(PoisonError::into_inner) = Some(new.clone());
        let looks = new.clone();
        *lock(&new.thread) = Some(std::thread::spawn(move || {
            let mut stop = lock(&looks.stop.0);
            while !*stop {
                stop = looks.stop.1.wait_timeout(stop, Duration::from_millis(1000 / RATE as u64)).map_or_else(|e| e.into_inner().0, |x| x.0);
                if !*stop {
                    looks.look();
                }
            }
        }));
        Ok(new)
    }

    /// The steps of each thread, and whether it only waits. The main thread is always there, and comes first.
    fn threads(&self) -> Vec<(Stack, bool)> {
        let all = lock(&THREADS);
        let main = MAIN.load(Ordering::Relaxed);
        let whole = |t: &Steps| (self.under.iter().chain(&t.stack).cloned().collect(), t.waits > 0);
        let first = all.get(&main).map_or_else(|| (self.under.clone(), false), whole);
        std::iter::once(first).chain(all.iter().filter(|(id, _)| **id != main).map(|(_, t)| whole(t))).collect()
    }

    pub fn look(&self) {
        let tick = (clock::monotonic() * RATE as f64) as i64;
        let mut state = lock(&self.state);
        let threads = self.threads();
        let (mut busy, mut idle): (Vec<Stack>, Vec<Stack>) = (vec![], vec![]);
        for (stack, waits) in &threads {
            if *waits { &mut idle } else { &mut busy }.push(stack.clone());
        }
        busy.extend(state.programs());
        let now = moved(SELF);
        if now != state.own {
            let place = if threads[0].1 { busy.first().or(idle.first()).unwrap_or(&self.under) } else { &threads[0].0 };
            let more = [now[0].saturating_sub(state.own[0]), now[1].saturating_sub(state.own[1])];
            state.data(place.clone(), more);
            state.own = now;
        }
        let mut ids = |stacks: Vec<Stack>| stacks.into_iter().map(|s| state.id(s)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let at = (ids(busy), ids(idle));
        if state.last.as_ref() != Some(&at) || tick - state.said >= RATE {
            state.say(&json::dumps(&json!([tick, at.0, at.1])));
            state.last = Some(at);
            state.said = tick;
        }
    }

    /// Before a program starts: what it finds in its environment, and what `began` has to know.
    pub fn starts(&self) -> (String, Note) {
        let mut state = lock(&self.state);
        state.count += 1;
        let name = format!("{}-{}", self.name, state.count);
        let stack: Stack = self.under.iter().cloned().chain(steps()).collect();
        let told = json::dumps(&json!({"dir": self.folder.to_string_lossy(), "name": name, "under": stack}));
        (told, Note { file: self.folder.join(format!("{name}.log")), stack, programs: IndexMap::new(), own: false, sum: [0, 0] })
    }

    pub fn began(&self, job: HANDLE, note: Note) {
        lock(&self.state).live.insert(job as usize, note);
    }

    /// Just before its job closes: what was too quick to be seen still counts.
    pub fn ended(&self, job: HANDLE) {
        let mut state = lock(&self.state);
        let Some(mut note) = state.live.shift_remove(&(job as usize)) else { return };
        for (stack, more) in note.count() {
            state.data(stack, more);
        }
        if note.own || note.file.is_file() {
            return;
        }
        if let Some(room) = job_facts::<12>(job, 8) {
            let first = note.programs.values().next().map_or("quick programs", |x| &x.name).to_owned();
            // 4 times, 4 half-size counts, 6 of reading and writing
            let rest = [room[9].saturating_sub(note.sum[0]), room[10].saturating_sub(note.sum[1])];
            state.data(note.stack.iter().cloned().chain([first]).collect(), rest);
        }
    }

    pub fn close(&self) {
        *lock(&self.stop.0) = true;
        self.stop.1.notify_all();
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
        self.look();
        let mut state = lock(&self.state);
        state.say(&json::dumps(&json!([(clock::monotonic() * RATE as f64) as i64, null, null])));
        state.file = None;
        *RECORDER.write().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// A process of the pipeline that another one started.
pub fn nested() -> Option<Arc<Recorder>> {
    let what: serde_json::Value = serde_json::from_str(&std::env::var(VAR).ok()?).ok()?;
    unsafe { std::env::remove_var(VAR) }; // only called before there are other threads
    let (folder, name) = (PathBuf::from(what["dir"].as_str()?), what["name"].as_str()?);
    if !folder.is_dir() || folder.join(format!("{name}.log")).exists() {
        return None;
    }
    let under = what["under"].as_array()?.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
    Recorder::start(&folder, name, under).ok()
}

/// Opens a file or folder as a double click does.
pub fn open(path: &Path) {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe { windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), std::ptr::null(), wide.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
}
