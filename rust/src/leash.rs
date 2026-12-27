//! Starts other programs so that none of them can stay behind. Nothing else in this program may start one.
//!
//! Each program starts inside a Windows job of its own. Windows itself ends everything in that job when the job's last handle closes,
//! and it closes them all when the pipeline ends in ANY way: finished, crashed, or killed.
use std::ffi::{OsStr, OsString, c_void};
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_SUSPENDED, OpenThread, THREAD_TERMINATE, TerminateThread, WaitForSingleObject};

use crate::common::{Res, which};
use crate::record;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

struct Job(HANDLE);

impl Job {
    /// JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE is always on. `more` adds other limits.
    fn new(more: u32) -> io::Result<Job> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | more;
        let size = size_of_val(&limits) as u32;
        if unsafe { SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast::<c_void>(), size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// The program waits until it is inside the job, so nothing that it starts can slip out.
    fn start(&self, command: &mut Command, more: u32, ready: impl FnOnce(HANDLE)) -> io::Result<Child> {
        let mut child = command.creation_flags(CREATE_SUSPENDED | more).spawn()?;
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            return Err(error);
        }
        ready(self.0);
        unsafe { NtResumeProcess(child.as_raw_handle()) };
        Ok(child)
    }

    fn most_gb(&self) -> f64 {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size = size_of_val(&limits) as u32;
        let known = unsafe { QueryInformationJobObject(self.0, JobObjectExtendedLimitInformation, (&raw mut limits).cast(), size, std::ptr::null_mut()) };
        if known == 0 { 0.0 } else { limits.PeakJobMemoryUsed as f64 / (1u64 << 30) as f64 }
    }

    /// Ends the program and everything it started.
    fn end(self, child: &mut Child) {
        unsafe { TerminateJobObject(self.0, 1) };
        if !ended(child, Duration::from_secs(2)) {
            end_threads(child.id());
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Ctrl+C goes to every program in the window. Python ends by itself after its own clean-up, and this program waits for that.
/// A handler and not SetConsoleCtrlHandler(NULL, TRUE): other programs inherit that one, and then nothing could be stopped any more.
unsafe extern "system" fn let_the_other_decide(event: u32) -> i32 {
    (event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT) as i32
}

/// Runs a script that starts something which stays on after this program, such as the local model server: that is not on the leash.
/// It gets nothing of this program's, because it would keep a pipe open. Says whether it worked, within two minutes.
pub fn leave_on(script: &Path) -> bool {
    let Ok(mut child) = Command::new("powershell").args(["-NoProfile", "-File"]).arg(script).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let end = Instant::now() + Duration::from_secs(120);
    while Instant::now() < end {
        match child.try_wait() {
            Ok(Some(done)) => return done.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    false
}

/// Ctrl+C is for the program that this one started and waits for.
pub fn step_back() {
    unsafe { SetConsoleCtrlHandler(Some(let_the_other_decide), 1) };
}

/// Runs the Python version with the same arguments, in the same window, and gives its exit code.
///
/// It does not get ROM2RUST_ROOT: for Python that means that it is the copy a long run works with already. It finds its folder by itself.
/// Python ends when this program does. What Python starts is not in this job (that is the breakaway): pipeline/leash.py has jobs of its own for
/// those, and the local model server, which it starts without one, has to stay on.
pub fn pass_on(root: &Path, args: &[OsString]) -> Res<u32> {
    let python = which("python").ok_or("Python is missing from PATH. This command still needs it.")?;
    if std::env::var_os("ROM2RUST_TRACE").is_some() {
        eprintln!("passed on");
    }
    let failed = |e: io::Error| format!("Python did not start: {e}");
    let job = Job::new(JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK).map_err(failed)?;
    step_back();
    let mut child = job.start(Command::new(python).args(["-I", "-X", "utf8"]).arg(root.join("rom2rust.py")).args(args).env_remove("ROM2RUST_ROOT"), 0, |_| ()).map_err(failed)?;
    Ok(child.wait().map_err(failed)?.code().unwrap_or(1) as u32)
}

/// Where the program's text goes.
pub enum Out { Shown, Nothing, Kept, /** Errors go into the normal output. */ Together, /** The normal output, and the errors. */ Files(std::fs::File, std::fs::File) }

pub struct Done {
    pub code: u32,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    /// GB that it and all it started held at the same time, at most.
    pub most_gb: f64,
}

#[derive(Debug)]
pub enum Problem { TooSlow, NotFound(String), Other(io::Error) }

pub struct Program {
    exe: OsString,
    command: Command,
    input: Option<Vec<u8>>,
    out: Out,
    at_most: Option<Duration>,
    low: bool,
    wanted: Option<Box<dyn Fn() -> bool + Send>>,
}

impl Program {
    /// It gets no input and its text is shown, unless something else is asked for.
    pub fn new(exe: impl AsRef<OsStr>) -> Self {
        Program { exe: exe.as_ref().into(), command: Command::new(exe), input: None, out: Out::Shown, at_most: None, low: false, wanted: None }
    }

    pub fn args<S: AsRef<OsStr>>(mut self, a: impl IntoIterator<Item = S>) -> Self {
        self.command.args(a);
        self
    }

    pub fn folder(mut self, p: &Path) -> Self {
        self.command.current_dir(p);
        self
    }

    pub fn env(mut self, name: &str, value: impl AsRef<OsStr>) -> Self {
        self.command.env(name, value);
        self
    }

    /// Nothing of this program's own environment but these.
    pub fn only_env(mut self, all: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        self.command.env_clear().envs(all);
        self
    }

    pub fn input(self, bytes: Vec<u8>) -> Self {
        Program { input: Some(bytes), ..self }
    }

    pub fn out(self, out: Out) -> Self {
        Program { out, ..self }
    }

    pub fn at_most(self, t: Duration) -> Self {
        Program { at_most: Some(t), ..self }
    }

    /// Everything else on this PC goes first.
    pub fn low(self) -> Self {
        Program { low: true, ..self }
    }

    /// Asked every second. When the answer is not wanted any more, the program ends as if it had been too slow.
    pub fn while_wanted(self, f: impl Fn() -> bool + Send + 'static) -> Self {
        Program { wanted: Some(Box::new(f)), ..self }
    }

    pub fn run(self) -> Result<Done, Problem> {
        let Program { exe, mut command, input, out, at_most, low, wanted } = self;
        command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut together = None;
        match out {
            Out::Shown => {}
            Out::Nothing => { command.stdout(Stdio::null()).stderr(Stdio::null()); }
            Out::Kept => { command.stdout(Stdio::piped()).stderr(Stdio::piped()); }
            Out::Files(out, err) => { command.stdout(out).stderr(err); }
            Out::Together => {
                let (reader, writer) = io::pipe().map_err(Problem::Other)?;
                command.stdout(writer.try_clone().map_err(Problem::Other)?).stderr(writer);
                together = Some(reader);
            }
        }
        let watch = record::recorder();
        let note = watch.as_ref().map(|w| {
            let (told, note) = w.starts();
            command.env(record::VAR, told);
            note
        });
        let job = Job::new(0).map_err(Problem::Other)?;
        let mut child = job.start(&mut command, if low { BELOW_NORMAL_PRIORITY_CLASS } else { 0 }, |job| if let (Some(w), Some(n)) = (&watch, note) { w.began(job, n) }).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Problem::NotFound(exe.to_string_lossy().into_owned()),
            _ => Problem::Other(e),
        })?;
        drop(command); // it holds the other end of the pipe: reading would never come to an end

        if let (Some(bytes), Some(mut pipe)) = (input, child.stdin.take()) {
            thread::spawn(move || pipe.write_all(&bytes)); // a program does not have to read all of it
        }
        let out = together.map(collect).or_else(|| child.stdout.take().map(collect));
        let err = child.stderr.take().map(collect);

        let code = wait(&mut child, at_most, wanted.as_deref());
        let most_gb = job.most_gb();
        if let Some(w) = &watch {
            w.ended(job.0);
        }
        job.end(&mut child); // before the texts are complete: what it left running still holds the pipes
        let text = |t: Option<thread::JoinHandle<Vec<u8>>>| t.and_then(|t| t.join().ok()).unwrap_or_default();
        let (out, err) = (text(out), text(err));
        Ok(Done { code: code?, out, err, most_gb })
    }
}

fn collect(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut all = vec![];
        let _ = pipe.read_to_end(&mut all);
        all
    })
}

fn wait(child: &mut Child, at_most: Option<Duration>, wanted: Option<&(dyn Fn() -> bool + Send)>) -> Result<u32, Problem> {
    let began = Instant::now();
    loop {
        let left = at_most.map(|t| t.saturating_sub(began.elapsed()));
        let step = left.unwrap_or(Duration::MAX).min(Duration::from_secs(1));
        if ended(child, step) {
            return child.wait().map(|s| s.code().unwrap_or(1) as u32).map_err(Problem::Other);
        }
        if left.is_some_and(|t| t <= step) || wanted.is_some_and(|f| !f()) {
            return Err(Problem::TooSlow);
        }
    }
}

/// Whether it ends within this time.
fn ended(child: &Child, within: Duration) -> bool {
    unsafe { WaitForSingleObject(child.as_raw_handle(), within.as_millis() as u32) == WAIT_OBJECT_0 }
}

/// A program that hangs while it shuts down counts as ended already. Windows then refuses to end it, but its threads can still be ended.
fn end_threads(pid: u32) {
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if all == INVALID_HANDLE_VALUE {
            return;
        }
        let mut t = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(all, &mut t);
        while more != 0 {
            if t.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_TERMINATE, 0, t.th32ThreadID);
                if !thread.is_null() {
                    TerminateThread(thread, 1);
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(all, &mut t);
        }
        CloseHandle(all);
    }
}

// ---- The usual way to run a program ----

/// A command with its arguments, from texts and paths.
#[macro_export]
macro_rules! cmd {
    ($($x:expr),* $(,)?) => { ::std::vec::Vec::from([$(::std::ffi::OsString::from($x)),*]) };
}

/// Where this program itself is, when that is not the running one: a test says it here.
pub static OWN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// This program, to start a helper process.
pub fn own_exe() -> PathBuf {
    OWN.get().cloned().or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| "rom2rust".into())
}

pub struct Said {
    pub code: u32,
    /// Everything it said, errors too.
    pub text: String,
}

impl Said {
    /// The first lines with "error" in them.
    pub fn errors(&self) -> String {
        self.text.lines().filter(|x| x.contains("error")).take(4).collect::<Vec<_>>().join("\n")
    }
}

/// Windows, or its virus scanner, can hold on to a program that has only just ended. Building it again then fails, but not a moment later.
static LOCKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"LNK1104[^\n]*\.(?:exe|dll)|LNK1168|failed to (?:remove|write|open)[^\n]*\.(?:exe|dll|pdb)[\s\S]{0,300}os error (?:5|32)\b").unwrap());

/// Runs it without any input, for so many seconds at most, and gets all it says as one text. A build waits for a file that is still locked.
pub fn output(cmd: &[OsString], folder: &Path, seconds: u64) -> Res<Said> {
    let done = patient(cmd, folder, seconds, || Out::Together)?;
    Ok(Said { code: done.code, text: lines(&done.out) })
}

/// The same, with what it says and its errors apart.
pub fn apart(cmd: &[OsString], folder: &Path, seconds: u64) -> Res<Done> {
    patient(cmd, folder, seconds, || Out::Kept)
}

/// The text of a program, with the line ends of Rust.
pub fn lines(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n").replace('\r', "\n")
}

fn patient(cmd: &[OsString], folder: &Path, seconds: u64, out: fn() -> Out) -> Res<Done> {
    let exe = cmd[0].to_string_lossy().into_owned();
    let home = own_cargo(cmd, folder);
    let mut waits = [1, 3, 6].into_iter();
    loop {
        let mut p = Program::new(&cmd[0]).args(&cmd[1..]).folder(folder).out(out()).at_most(Duration::from_secs(seconds));
        if let Some(home) = &home {
            p = p.env("CARGO_HOME", home);
        }
        let done = p.run().map_err(|e| match e {
            Problem::TooSlow => format!("{exe} took more than {seconds} seconds."),
            Problem::NotFound(name) => format!("{name} was not found."),
            Problem::Other(e) => format!("{exe}: {e}"),
        })?;
        match waits.next() {
            Some(wait) if done.code != 0 && (LOCKED.is_match(&lines(&done.out)) || LOCKED.is_match(&lines(&done.err))) => thread::sleep(Duration::from_secs(wait)),
            _ => return Ok(done),
        }
    }
}

/// Whether another cargo holds the lock that every cargo on this computer shares.
fn taken(home: &Path) -> bool {
    [".package-cache", ".package-cache-mutate"].iter().any(|name| match std::fs::OpenOptions::new().read(true).write(true).open(home.join(name)) {
        Ok(f) => matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    })
}

/// Another program's build can hold cargo's shared lock for as long as it likes, and every check would wait for it.
/// If it stays taken, an offline cargo gets a folder of its own, with copies of the crates that this project uses.
fn own_cargo(cmd: &[OsString], folder: &Path) -> Option<PathBuf> {
    static USED: AtomicBool = AtomicBool::new(false);
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^source = "([^\n]*)"#).unwrap());
    static CRATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^name = "([^"]+)"\r?\nversion = "([^"]+)"\r?\nsource = "#).unwrap());
    if !crate::common::stem(Path::new(&cmd[0])).eq_ignore_ascii_case("cargo") || !cmd.iter().any(|x| x == "--offline") {
        return None;
    }
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".cargo")))?;
    for _ in 0..if USED.load(Relaxed) { 1 } else { 12 } { // wait for it only once
        if !taken(&home) {
            USED.store(false, Relaxed);
            return None;
        }
        thread::sleep(Duration::from_millis(250));
    }
    if ["config.toml", "config"].iter().any(|x| home.join(x).is_file()) { // its settings would be lost
        return None;
    }
    let text = std::fs::read_to_string(folder.join("Cargo.lock")).unwrap_or_default();
    if OTHER.captures_iter(&text).any(|m| !m[1].starts_with("registry+https://github.com/rust-lang/crates.io-index")) {
        return None;
    }
    let own = std::env::temp_dir().join("rom2rust-cargo");
    let mut indexes: Vec<String> = std::fs::read_dir(home.join("registry/index")).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("index.crates.io-")).collect();
    indexes.sort();
    for m in CRATE.captures_iter(&text) {
        let (name, low, index) = (&m[1], m[1].to_lowercase(), indexes.first()?);
        let near = match low.len() {
            n @ ..3 => format!("{n}/{low}"),
            3 => format!("3/{}/{low}", &low[..1]),
            _ => format!("{}/{}/{low}", &low[..2], &low[2..4]),
        };
        for part in [format!("registry/index/{index}/config.json"), format!("registry/index/{index}/.cache/{near}"), format!("registry/cache/{index}/{name}-{}.crate", &m[2])] {
            let (old, new) = (home.join(&part), own.join(&part));
            let age = std::fs::metadata(&old).and_then(|x| x.modified()).ok()?; // never downloaded: the real cargo has to say so
            if std::fs::metadata(&new).and_then(|x| x.modified()).is_ok_and(|x| x >= age) {
                continue;
            }
            let half = new.with_file_name(format!("{}.{}", crate::common::file_name(&new), std::process::id()));
            std::fs::create_dir_all(new.parent()?).ok()?;
            std::fs::copy(&old, &half).ok()?; // Windows keeps the time of the last change
            std::fs::rename(&half, &new).ok()?;
        }
    }
    std::fs::create_dir_all(&own).ok()?;
    USED.store(true, Relaxed);
    Some(own)
}
